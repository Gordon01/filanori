use std::{
    collections::HashSet,
    fmt,
    io::IsTerminal,
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use clap::{Args, ValueEnum};
use dialoguer::Select;
use indicatif::{HumanBytes, MultiProgress, ProgressBar, ProgressState, ProgressStyle};
use serde::{Deserialize, Serialize};
use tokio::{
    fs::FileTimes,
    io::{AsyncReadExt, AsyncWriteExt},
};
use wft::{Overwrite, Stat};

use crate::{
    endpoint::{Connection, Endpoint, SourceMissing, join, resolve_local, validate_name},
    picker::{Picker, Role},
    session::{DirectoryEntry, FileEntry, FileState, Session},
};

#[derive(Debug)]
struct DestinationExists;

impl fmt::Display for DestinationExists {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Destination appeared after the session started")
    }
}

impl std::error::Error for DestinationExists {}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Conflict {
    Ask,
    Fail,
    Skip,
    Replace,
}

#[derive(Debug, Default, Args)]
pub struct CopyArgs {
    /// Source file or directory: a local path or /PHONE-IP[:PORT]/storage-relative-path.
    pub source: Option<String>,
    /// Destination directory: a local path or /PHONE-IP[:PORT]/storage-relative-path.
    pub destination: Option<String>,
    /// Source phone storage root (defaults to internal storage).
    #[arg(long)]
    pub source_storage: Option<String>,
    /// Destination phone storage root (defaults to internal storage).
    #[arg(long)]
    pub destination_storage: Option<String>,
    /// Conflict policy; interactive terminals default to ask, scripts to fail.
    #[arg(long, value_enum)]
    pub on_conflict: Option<Conflict>,
    /// Never prompt; missing arguments cause an error.
    #[arg(long)]
    pub non_interactive: bool,
    /// Durable session directory (default: $XDG_STATE_HOME/phonecp or ~/.local/state/phonecp).
    #[arg(long)]
    pub state_dir: Option<PathBuf>,
    /// Separate session name for the same endpoints.
    #[arg(long, default_value = "default")]
    pub session_name: String,
}

impl CopyArgs {
    pub async fn run(self, verbose: bool) -> Result<()> {
        let interactive = !self.non_interactive
            && std::io::stdin().is_terminal()
            && std::io::stderr().is_terminal();
        let picker = (interactive && (self.source.is_none() || self.destination.is_none()))
            .then(|| Picker::start(verbose));
        let source = endpoint(
            self.source,
            self.source_storage,
            Role::Source,
            picker.as_ref(),
            None,
        )
        .await?;
        let destination = endpoint(
            self.destination,
            self.destination_storage,
            Role::Destination,
            picker.as_ref(),
            Some(&source),
        )
        .await?;
        eprintln!("Copying {source} into {destination}");
        ensure!(
            !source.contains(&destination) && !destination.contains(&source),
            "Source and destination must not overlap"
        );
        let state_dir = resolve_local(&self.state_dir.map_or_else(default_state_dir, Ok)?)?;
        let state_endpoint = Endpoint::Local(state_dir.clone());
        ensure!(
            !source.contains(&state_endpoint) && !destination.contains(&state_endpoint),
            "The session directory must be outside the source and destination"
        );
        let mut session = Session::open(&state_dir, &source, &destination, &self.session_name)
            .with_context(|| format!("Cannot open session in {}", state_dir.display()))?;
        if session.ready() && !session.complete() {
            let (total, done, skipped) = session.totals();
            eprintln!(
                "Resuming session: {done}/{total} files already processed ({skipped} skipped)"
            );
        }
        let saved_policy = session
            .policy()
            .filter(|_| !session.complete())
            .filter(|policy| interactive || *policy != Conflict::Ask);
        let mut policy = self.on_conflict.or(saved_policy).unwrap_or(if interactive {
            Conflict::Ask
        } else {
            Conflict::Fail
        });
        ensure!(
            interactive || policy != Conflict::Ask,
            "The ask policy needs a terminal; specify --on-conflict fail, skip or replace"
        );
        let progress = Progress::new()?;
        let result = tokio::select! {
            result = execute(&mut session, &source, &destination, &mut policy, interactive, &progress) => result,
            signal = tokio::signal::ctrl_c() => {
                signal.context("Failed to listen for Ctrl-C")?;
                bail!("Interrupted");
            }
        };
        for bar in [&progress.file, &progress.chunk, &progress.files] {
            bar.finish_and_clear();
        }
        match result {
            Ok(()) => {
                let (total, done, skipped) = session.totals();
                eprintln!("Copy complete: {done}/{total} files processed ({skipped} skipped).");
                Ok(())
            }
            Err(error) => Err(error.context(format!(
                "Copy stopped; rerun the same command to resume (session in {})",
                state_dir.display()
            ))),
        }
    }
}

async fn endpoint(
    value: Option<String>,
    storage: Option<String>,
    role: Role,
    picker: Option<&Picker>,
    source: Option<&Endpoint>,
) -> Result<Endpoint> {
    match (value, picker) {
        (Some(value), _) => Endpoint::parse(&value, storage),
        (None, Some(picker)) => picker.pick_endpoint(role, storage, source).await,
        (None, None) => match role {
            Role::Source => bail!("A source is required in non-interactive mode"),
            Role::Destination => bail!("A destination is required in non-interactive mode"),
        },
    }
}

fn default_state_dir() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_STATE_HOME").filter(|p| !p.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(
            std::env::var_os("HOME").ok_or_else(|| anyhow!("Set --state-dir or HOME"))?,
        )
        .join(".local/state"),
    };
    Ok(base.join("phonecp"))
}

struct Progress {
    multi: MultiProgress,
    files: ProgressBar,
    chunk: ProgressBar,
    file: ProgressBar,
    throughput: Arc<Throughput>,
    chunk_throughput: Arc<Throughput>,
}

/// Measures this run's transfers, excluding resumed files and time spent in dialogs.
#[derive(Default)]
struct Throughput {
    timing: Mutex<TransferTime>,
    bytes: AtomicU64,
}

#[derive(Default)]
struct TransferTime {
    started: Option<Instant>,
    elapsed: Duration,
}

impl TransferTime {
    fn elapsed(&self, now: Instant) -> Duration {
        self.elapsed + self.started.map_or(Duration::ZERO, |start| now - start)
    }

    fn pause(&mut self, now: Instant) {
        self.elapsed = self.elapsed(now);
        self.started = None;
    }

    fn resume(&mut self, now: Instant) {
        self.started.get_or_insert(now);
    }
}

impl Throughput {
    fn reset(&self) {
        *self
            .timing
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = TransferTime::default();
        self.bytes.store(0, Ordering::Relaxed);
    }

    fn add(&self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        self.timing
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .resume(Instant::now());
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    fn rate(&self) -> Option<f64> {
        let seconds = self
            .timing
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .elapsed(Instant::now())
            .as_secs_f64();
        (seconds >= 0.5).then(|| self.bytes.load(Ordering::Relaxed) as f64 / seconds)
    }

    fn style(self: &Arc<Self>, template: &str) -> Result<ProgressStyle> {
        let speed = self.clone();
        let eta = self.clone();
        Ok(ProgressStyle::with_template(template)
            .context("Invalid progress template")?
            .with_key(
                "speed",
                move |_: &ProgressState, w: &mut dyn std::fmt::Write| match speed.rate() {
                    Some(rate) => {
                        let _ = write!(w, "{}/s", HumanBytes(rate as u64));
                    }
                    None => {
                        let _ = w.write_str("--/s");
                    }
                },
            )
            .with_key(
                "remaining",
                move |state: &ProgressState, w: &mut dyn std::fmt::Write| {
                    let remaining = state.len().unwrap_or(0).saturating_sub(state.pos());
                    match eta.rate().filter(|rate| *rate > 0.0) {
                        Some(rate) => {
                            let seconds = remaining as f64 / rate;
                            let _ = w.write_str(&format_eta(Duration::from_secs_f64(seconds)));
                        }
                        None => {
                            let _ = w.write_str("--");
                        }
                    }
                },
            ))
    }
}

/// Formats whole seconds, omitting zero hours and minutes.
fn format_eta(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let hours = seconds / 3600;
    let minutes = seconds / 60 % 60;
    let seconds = seconds % 60;
    match (hours, minutes) {
        (0, 0) => format!("{seconds}s"),
        (0, _) => format!("{minutes}m {seconds}s"),
        (_, 0) => format!("{hours}h {seconds}s"),
        _ => format!("{hours}h {minutes}m {seconds}s"),
    }
}

impl Progress {
    fn new() -> Result<Self> {
        let multi = MultiProgress::new();
        let throughput = Arc::new(Throughput::default());
        let chunk_throughput = Arc::new(Throughput::default());
        let files = multi.add(ProgressBar::new(0));
        files.set_style(
            throughput
                .style("[{bar:32.cyan/blue}] Total: {total_bytes} {speed} ETA {remaining}")?,
        );
        let chunk = multi.add(ProgressBar::new(0));
        chunk.set_style(
            chunk_throughput
                .style("[{bar:32.cyan/blue}] Chunk: {total_bytes} {speed} ETA {remaining}")?,
        );
        let file = multi.add(ProgressBar::new(0));
        file.set_style(
            ProgressStyle::with_template("[{bar:32.cyan/blue}] File:  {total_bytes} {msg}")
                .context("Invalid progress template")?,
        );
        files.enable_steady_tick(Duration::from_millis(100));
        chunk.enable_steady_tick(Duration::from_millis(100));
        file.enable_steady_tick(Duration::from_millis(100));
        Ok(Self {
            multi,
            files,
            chunk,
            file,
            throughput,
            chunk_throughput,
        })
    }

    fn set_totals(&self, session: &Session) {
        let (bytes, copied) = session.byte_totals();
        self.files.set_length(bytes);
        self.files.set_position(copied);
    }

    fn suspend<T>(&self, action: impl FnOnce() -> T) -> T {
        for throughput in [&self.throughput, &self.chunk_throughput] {
            throughput
                .timing
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .pause(Instant::now());
        }
        let result = self.multi.suspend(action);
        for throughput in [&self.throughput, &self.chunk_throughput] {
            if throughput.bytes.load(Ordering::Relaxed) > 0 {
                throughput
                    .timing
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .resume(Instant::now());
            }
        }
        result
    }
}

/// Lists the source tree once, when a session starts.
async fn snapshot(
    source: &Connection,
    progress: &Progress,
) -> Result<(Vec<DirectoryEntry>, Vec<FileEntry>)> {
    progress
        .multi
        .println("Scanning source")
        .context("Cannot display progress")?;
    let mut directories = vec![DirectoryEntry {
        path: String::new(),
        done: false,
    }];
    let mut files = Vec::new();
    let root = match &source.endpoint {
        Endpoint::Phone { directory, .. } if directory.is_empty() => Some(Stat::Directory),
        _ => source.stat("").await?,
    }
    .ok_or_else(|| anyhow!("Source does not exist: {}", source.endpoint))?;
    let mut pending = Vec::new();
    if root == Stat::Directory {
        pending.push(String::new());
    } else {
        let (name, modified) = match &source.endpoint {
            Endpoint::Local(path) => (
                path.file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| anyhow!("Non-UTF-8 source name"))?
                    .to_owned(),
                u64::try_from(
                    std::fs::metadata(path)
                        .context("Cannot inspect source")?
                        .modified()
                        .context("Cannot read source modification time")?
                        .duration_since(UNIX_EPOCH)
                        .context("Source modification time is before the Unix epoch")?
                        .as_millis(),
                )
                .context("Source modification time is out of range")?,
            ),
            Endpoint::Phone { directory, .. } => (
                directory
                    .rsplit('/')
                    .next()
                    .ok_or_else(|| anyhow!("Missing file name"))?
                    .to_owned(),
                0,
            ),
        };
        validate_name(&name)?;
        let Stat::File { size } = root else {
            unreachable!()
        };
        files.push(FileEntry {
            path: name,
            source_path: String::new(),
            size,
            modified,
            state: FileState::Pending,
            replace: false,
        });
    }
    while let Some(directory) = pending.pop() {
        for item in source.list(&directory).await.with_context(|| {
            format!(
                "Cannot scan source directory {} ({directory:?})",
                source.endpoint
            )
        })? {
            let path = join(&directory, &item.name);
            if item.directory {
                directories.push(DirectoryEntry {
                    path: path.clone(),
                    done: false,
                });
                pending.push(path);
            } else {
                files.push(FileEntry {
                    source_path: path.clone(),
                    path,
                    size: item.size,
                    modified: item.modified,
                    state: FileState::Pending,
                    replace: false,
                });
            }
        }
    }
    Ok((directories, files))
}

/// Lists destination directories matching the snapshot and returns indices of existing files.
async fn find_collisions(
    destination: &Connection,
    directories: &[DirectoryEntry],
    files: &[FileEntry],
) -> Result<Vec<usize>> {
    let root = match &destination.endpoint {
        Endpoint::Phone { directory, .. } if directory.is_empty() => Some(Stat::Directory),
        _ => destination.stat("").await?,
    };
    match root {
        None => return Ok(Vec::new()),
        Some(Stat::File { .. }) => bail!("Destination is a file: {}", destination.endpoint),
        Some(Stat::Directory) => {}
    }
    let mut existing_directories = HashSet::from([String::new()]);
    let mut existing_files = HashSet::new();
    for directory in directories {
        if !existing_directories.contains(&directory.path) {
            continue;
        }
        for (name, is_directory) in destination.names(&directory.path).await.with_context(|| {
            format!(
                "Cannot list destination directory {} ({:?})",
                destination.endpoint, directory.path
            )
        })? {
            let path = join(&directory.path, &name);
            if is_directory {
                existing_directories.insert(path);
            } else {
                existing_files.insert(path);
            }
        }
    }
    let mut collisions = Vec::new();
    for (index, file) in files.iter().enumerate() {
        ensure!(
            !existing_directories.contains(&file.path),
            "Destination is a directory: {}",
            file.path
        );
        if existing_files.contains(&file.path) {
            collisions.push(index);
        }
    }
    Ok(collisions)
}

/// Decides once what to do with destination files that already exist.
fn resolve_collisions(
    files: &mut [FileEntry],
    collisions: &[usize],
    policy: &mut Conflict,
    progress: &Progress,
) -> Result<()> {
    if collisions.is_empty() {
        return Ok(());
    }
    let count = collisions.len();
    let decision = match *policy {
        Conflict::Ask => progress.suspend(|| ask_collisions(files, collisions))?,
        Conflict::Fail => bail!(
            "{count} files already exist in the destination, such as {:?}; \
             choose --on-conflict skip or replace",
            files[collisions[0]].path
        ),
        policy => policy,
    };
    for &index in collisions {
        match decision {
            Conflict::Skip => files[index].state = FileState::Skipped,
            Conflict::Replace => files[index].replace = true,
            Conflict::Ask | Conflict::Fail => unreachable!(),
        }
    }
    *policy = decision;
    Ok(())
}

fn ask_collisions(files: &[FileEntry], collisions: &[usize]) -> Result<Conflict> {
    loop {
        let choice = Select::new()
            .with_prompt(format!(
                "{} of {} files already exist in the destination",
                collisions.len(),
                files.len()
            ))
            .items([
                "Skip existing files",
                "Replace existing files",
                "List existing files",
                "Cancel",
            ])
            .default(0)
            .interact()
            .context("Cannot read conflict choice")?;
        match choice {
            0 => return Ok(Conflict::Skip),
            1 => return Ok(Conflict::Replace),
            2 => {
                for &index in collisions {
                    let file = &files[index];
                    eprintln!("  {} ({})", file.path, HumanBytes(file.size));
                }
            }
            _ => bail!("Cancelled; nothing was copied"),
        }
    }
}

async fn execute(
    session: &mut Session,
    source: &Endpoint,
    destination: &Endpoint,
    policy: &mut Conflict,
    interactive: bool,
    progress: &Progress,
) -> Result<()> {
    let source = source
        .connect()
        .await
        .with_context(|| format!("Cannot connect to source {source}"))?;
    let destination = destination
        .connect()
        .await
        .with_context(|| format!("Cannot connect to destination {destination}"))?;
    if !session.ready() || session.complete() {
        let (directories, mut files) = snapshot(&source, progress).await?;
        progress
            .multi
            .println("Comparing with destination")
            .context("Cannot display progress")?;
        let collisions = find_collisions(&destination, &directories, &files).await?;
        resolve_collisions(&mut files, &collisions, policy, progress)?;
        session.save_snapshot(directories, files, *policy)?;
    }
    session.set_policy(*policy)?;
    progress.set_totals(session);
    for index in 0..session.directories().len() {
        let directory = &session.directories()[index];
        if directory.done {
            continue;
        }
        destination.mkdir(&directory.path).await.with_context(|| {
            format!(
                "Cannot create directory {} ({:?})",
                destination.endpoint, directory.path
            )
        })?;
        session.mark_directory(index)?;
    }
    while session.remaining().0 > 0 {
        let available = destination
            .available_space()
            .await
            .context("Cannot check destination free space")?;
        let chunk = session.plan_chunk(available.saturating_sub(SPACE_RESERVE));
        if chunk.is_empty() {
            let (count, bytes) = session.remaining();
            let message = format!(
                "Destination has {} free; none of the {count} remaining files ({}) fits with a {} reserve",
                HumanBytes(available),
                HumanBytes(bytes),
                HumanBytes(SPACE_RESERVE)
            );
            recheck_space(interactive, progress, &message)?;
            continue;
        }
        copy_chunk(session, &source, &destination, &chunk, *policy, progress).await?;
        let (count, bytes) = session.remaining();
        if count > 0 {
            let message = format!(
                "Chunk complete; {count} files ({}) remain",
                HumanBytes(bytes)
            );
            recheck_space(interactive, progress, &message)?;
        }
    }
    Ok(())
}

const SPACE_RESERVE: u64 = 256 << 20;

async fn copy_chunk(
    session: &mut Session,
    source: &Connection,
    destination: &Connection,
    chunk: &[(usize, FileEntry)],
    policy: Conflict,
    progress: &Progress,
) -> Result<()> {
    let bytes = chunk.iter().map(|(_, entry)| entry.size).sum();
    progress.chunk.reset();
    progress.chunk.set_length(bytes);
    progress.chunk_throughput.reset();
    let mut copied = 0;
    for (index, entry) in chunk {
        transfer(
            session,
            *index,
            source,
            destination,
            entry,
            policy,
            progress,
        )
        .await
        .with_context(|| format!("Cannot copy {:?}", entry.path))?;
        copied += entry.size;
        progress.chunk.set_position(copied);
        progress.set_totals(session);
    }
    Ok(())
}

/// Lets an interactive user free destination space before planning the next chunk.
fn recheck_space(interactive: bool, progress: &Progress, message: &str) -> Result<()> {
    if !interactive {
        bail!("{message}; free destination space before continuing");
    }
    let choice = progress
        .suspend(|| {
            tokio::task::block_in_place(|| {
                Select::new()
                    .with_prompt(message)
                    .items(["Recheck free space and continue", "Stop"])
                    .default(0)
                    .interact()
            })
        })
        .context("Cannot read free-space choice")?;
    ensure!(
        choice == 0,
        "Stopped; free destination space before continuing"
    );
    Ok(())
}

/// Copies one file, replacing the destination only as decided when the session started.
///
/// A destination file that appeared later is handled by `policy`; `ask` and `fail` stop the run.
async fn transfer(
    session: &mut Session,
    index: usize,
    source: &Connection,
    destination: &Connection,
    entry: &FileEntry,
    policy: Conflict,
    progress: &Progress,
) -> Result<()> {
    // A started file belongs to this session, including an upload cut off by a process exit.
    let mut replace = entry.replace || entry.state == FileState::Started;
    loop {
        match copy_file(
            session,
            index,
            source,
            destination,
            entry,
            replace,
            progress,
        )
        .await
        {
            Ok(()) => {
                return session
                    .mark_file(index, FileState::Done)
                    .with_context(|| format!("Cannot save progress for {:?}", entry.path));
            }
            Err(error) if error.downcast_ref::<SourceMissing>().is_some() => {
                progress.suspend(|| {
                    eprintln!(
                        "Warning: source disappeared since the session started; skipping {:?}",
                        entry.path
                    );
                });
                return session
                    .mark_file(index, FileState::Skipped)
                    .with_context(|| format!("Cannot save progress for {:?}", entry.path));
            }
            Err(error) if !replace && error.downcast_ref::<DestinationExists>().is_some() => {
                session
                    .mark_file(index, FileState::Pending)
                    .with_context(|| format!("Cannot save progress for {:?}", entry.path))?;
                match policy {
                    Conflict::Skip => {
                        return session
                            .mark_file(index, FileState::Skipped)
                            .with_context(|| format!("Cannot save progress for {:?}", entry.path));
                    }
                    Conflict::Replace => replace = true,
                    Conflict::Ask | Conflict::Fail => {
                        return Err(error.context(
                            "Destination appeared after the session started; \
                             choose --on-conflict skip or replace",
                        ));
                    }
                }
            }
            Err(error) => return Err(error),
        }
    }
}

async fn copy_file(
    session: &mut Session,
    index: usize,
    source: &Connection,
    destination: &Connection,
    entry: &FileEntry,
    replace: bool,
    progress: &Progress,
) -> Result<()> {
    // Persist before touching the destination, so an interrupted upload is safe to retry.
    let reader = source.reader(&entry.source_path, entry.size).await?;
    session
        .mark_file(index, FileState::Started)
        .with_context(|| format!("Cannot save progress for {:?}", entry.path))?;
    progress.file.reset();
    progress.file.set_length(entry.size);
    progress.file.set_message(entry.path.clone());
    let total_base = session.byte_totals().1;
    let chunk_base = progress.chunk.position();
    progress.files.set_position(total_base);
    if let Some(phone) = &destination.phone {
        let bar = progress.file.clone();
        let total = progress.files.clone();
        let chunk = progress.chunk.clone();
        let throughput = progress.throughput.clone();
        let chunk_throughput = progress.chunk_throughput.clone();
        let reported = AtomicU64::new(0);
        let size = entry.size;
        phone
            .upload_replayable(
                destination.remote_path(&entry.path),
                reader.take(size.saturating_add(1)),
                size,
                if replace {
                    Overwrite::Replace
                } else {
                    Overwrite::Fail
                },
                move |bytes| {
                    bar.set_position(bytes);
                    let previous = reported.swap(bytes, Ordering::Relaxed);
                    throughput.add(bytes.saturating_sub(previous));
                    chunk_throughput.add(bytes.saturating_sub(previous));
                    total.set_position(total_base + bytes.min(size));
                    chunk.set_position(chunk_base + bytes.min(size));
                    if bytes > size {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                },
                || async {
                    source
                        .reader(&entry.source_path, size)
                        .await
                        .map(|reader| reader.take(size.saturating_add(1)))
                        .map_err(|error| wft::Error::UploadSource(error.into()))
                },
            )
            .await
            .map_err(|error| {
                if matches!(&error, wft::Error::AlreadyExists(_)) {
                    anyhow::Error::new(error).context(DestinationExists)
                } else {
                    anyhow::Error::new(error).context("Cannot upload to the destination")
                }
            })?;
        Ok(())
    } else {
        write_local(
            destination.local_path(&entry.path)?,
            reader,
            entry,
            replace,
            progress,
            total_base,
            chunk_base,
        )
        .await
    }
}

async fn write_local(
    path: PathBuf,
    mut reader: crate::endpoint::Reader,
    entry: &FileEntry,
    replace: bool,
    progress: &Progress,
    total_base: u64,
    chunk_base: u64,
) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("Missing destination parent"))?;
    let temporary = tempfile::Builder::new()
        .prefix(".phonecp-")
        .tempfile_in(parent)
        .context("Cannot create temporary destination file")?;
    let mut file = tokio::fs::File::from_std(
        temporary
            .reopen()
            .context("Cannot open temporary destination file")?,
    );
    let mut buffer = vec![0; 128 * 1024];
    let mut copied = 0u64;
    loop {
        let read = reader
            .read(&mut buffer)
            .await
            .context("Cannot read source file")?;
        if read == 0 {
            break;
        }
        copied += read as u64;
        ensure!(copied <= entry.size, "Source grew since snapshot");
        file.write_all(&buffer[..read])
            .await
            .context("Cannot write temporary destination file")?;
        progress.throughput.add(read as u64);
        progress.chunk_throughput.add(read as u64);
        progress.file.set_position(copied);
        progress.files.set_position(total_base + copied);
        progress.chunk.set_position(chunk_base + copied);
    }
    ensure!(copied == entry.size, "Source was truncated since snapshot");
    file.flush()
        .await
        .context("Cannot flush temporary destination file")?;
    if entry.modified != 0 {
        let modified = UNIX_EPOCH
            .checked_add(Duration::from_millis(entry.modified))
            .ok_or_else(|| anyhow!("Source timestamp is out of range"))?;
        file.set_times(FileTimes::new().set_modified(modified))
            .await
            .context("Cannot set destination modification time")?;
    }
    file.sync_all()
        .await
        .context("Cannot sync temporary destination file")?;
    drop(file);
    if replace {
        temporary
            .persist(&path)
            .map_err(|error| error.error)
            .with_context(|| format!("Cannot replace destination {}", path.display()))?;
    } else {
        temporary
            .persist_noclobber(&path)
            .map_err(|error| {
                let error = error.error;
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    anyhow::Error::new(error).context(DestinationExists)
                } else {
                    anyhow::Error::new(error)
                }
            })
            .with_context(|| format!("Cannot create destination {}", path.display()))?;
    }
    std::fs::File::open(Path::new(parent))
        .and_then(|file| file.sync_all())
        .with_context(|| format!("Cannot sync destination directory {}", parent.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_diagnostics_hide_raw_http_details_but_verbose_preserves_them() {
        let error = anyhow::Error::new(wft::Error::HttpStatus {
            url: "http://127.0.0.1/api/internal".to_owned(),
            status: 503,
            body: "raw server response".to_owned(),
        })
        .context("Cannot upload destination \"file\"");
        let normal = crate::format_error(&error, false);
        assert!(normal.contains("the phone returned HTTP 503"), "{normal}");
        assert!(!normal.contains("http://"), "{normal}");
        assert!(!normal.contains("raw server response"), "{normal}");
        let verbose = crate::format_error(&error, true);
        assert!(
            verbose.contains("http://127.0.0.1/api/internal"),
            "{verbose}"
        );
        assert!(verbose.contains("raw server response"), "{verbose}");
    }

    #[tokio::test]
    async fn a_reopen_report_retains_its_causes_without_changing_transfer_policy() {
        let server = wft_mock::Server::start();
        let phone = wft::Wft::new(server.address).await.unwrap();
        server.fail_uploads(1, false);
        let error = phone
            .upload_replayable(
                "file",
                std::io::Cursor::new(vec![1; 32768]),
                32768,
                Overwrite::Fail,
                |_| ControlFlow::Continue(()),
                || async {
                    let source_error = anyhow::Error::new(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "original reopen cause",
                    ))
                    .context("original source context");
                    Err(wft::Error::UploadSource(source_error.into()))
                },
            )
            .await
            .unwrap_err();
        let error = anyhow::Error::new(error);
        assert!(error.downcast_ref::<SourceMissing>().is_none());
        assert!(error.downcast_ref::<DestinationExists>().is_none());
        assert!(matches!(
            error.downcast_ref::<wft::Error>(),
            Some(wft::Error::UploadRecovery { .. })
        ));
        let normal = format!("{error:#}");
        assert!(normal.contains("upload recovery also failed"), "{normal}");
        assert!(!normal.contains("http://"), "{normal}");
        let verbose = format!("{error:?}");
        assert!(verbose.contains("original reopen cause"), "{verbose}");
        assert!(verbose.contains("original source context"), "{verbose}");
    }

    #[test]
    fn eta_uses_hours_minutes_and_seconds_without_zero_hours_or_minutes() {
        for (seconds, expected) in [
            (0, "0s"),
            (59, "59s"),
            (60, "1m 0s"),
            (3599, "59m 59s"),
            (3600, "1h 0s"),
            (3601, "1h 1s"),
            (3661, "1h 1m 1s"),
            (90061, "25h 1m 1s"),
        ] {
            assert_eq!(format_eta(Duration::from_secs(seconds)), expected);
        }
        assert_eq!(format_eta(Duration::from_millis(1999)), "1s");
    }

    #[test]
    fn transfer_time_excludes_repeated_dialog_pauses() {
        let start = Instant::now();
        let mut timing = TransferTime::default();
        timing.resume(start);
        timing.pause(start + Duration::from_secs(2));
        assert_eq!(
            timing.elapsed(start + Duration::from_secs(62)),
            Duration::from_secs(2)
        );
        timing.resume(start + Duration::from_secs(62));
        timing.pause(start + Duration::from_secs(65));
        timing.resume(start + Duration::from_secs(125));
        assert_eq!(
            timing.elapsed(start + Duration::from_secs(130)),
            Duration::from_secs(10)
        );
    }

    #[test]
    fn suspending_progress_freezes_throughput_and_resumes_after_an_error() {
        let progress = Progress::new().unwrap();
        progress.suspend(|| {
            assert!(progress.throughput.rate().is_none());
            assert!(progress.chunk_throughput.rate().is_none());
        });
        for throughput in [&progress.throughput, &progress.chunk_throughput] {
            assert!(throughput.timing.lock().unwrap().started.is_none());
            throughput.add(4096);
            throughput.timing.lock().unwrap().started =
                Some(Instant::now() - Duration::from_secs(2));
        }
        let result: std::result::Result<(), &str> = progress.suspend(|| {
            for throughput in [&progress.throughput, &progress.chunk_throughput] {
                let timing = throughput.timing.lock().unwrap();
                assert!(timing.started.is_none());
                assert_eq!(
                    timing.elapsed(Instant::now() + Duration::from_secs(3600)),
                    timing.elapsed
                );
            }
            Err("cancelled")
        });
        assert_eq!(result, Err("cancelled"));
        for throughput in [&progress.throughput, &progress.chunk_throughput] {
            assert!(throughput.timing.lock().unwrap().started.is_some());
            assert!(throughput.rate().unwrap() > 0.0);
        }
    }

    #[test]
    fn chunk_throughput_resets_without_resetting_total() {
        let progress = Progress::new().unwrap();
        for throughput in [&progress.throughput, &progress.chunk_throughput] {
            throughput.add(4096);
            throughput.timing.lock().unwrap().elapsed = Duration::from_secs(2);
        }
        progress.chunk_throughput.reset();
        assert!(progress.chunk_throughput.rate().is_none());
        assert_eq!(progress.chunk_throughput.bytes.load(Ordering::Relaxed), 0);
        assert!(progress.throughput.rate().is_some());
        assert_eq!(progress.throughput.bytes.load(Ordering::Relaxed), 4096);

        progress.throughput.add(1024);
        progress.chunk_throughput.add(1024);
        progress.chunk_throughput.timing.lock().unwrap().elapsed = Duration::from_secs(2);
        assert_eq!(progress.throughput.bytes.load(Ordering::Relaxed), 5120);
        assert_eq!(
            progress.chunk_throughput.bytes.load(Ordering::Relaxed),
            1024
        );
        assert!(progress.throughput.rate().unwrap() > progress.chunk_throughput.rate().unwrap());
    }
}
