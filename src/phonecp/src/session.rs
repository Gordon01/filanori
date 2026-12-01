use std::{
    fs::File,
    io::{BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{copy::Conflict, endpoint::Endpoint};

pub struct Session {
    manifest_path: PathBuf,
    identity: String,
    manifest: Option<Manifest>,
    journal: File,
    _lock: File,
}

#[derive(Deserialize, Serialize)]
struct Manifest {
    version: u32,
    identity: String,
    generation: String,
    policy: Conflict,
    directories: Vec<DirectoryEntry>,
    files: Vec<FileEntry>,
}

#[derive(Deserialize, Serialize)]
pub struct DirectoryEntry {
    pub path: String,
    pub done: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FileEntry {
    pub path: String,
    pub source_path: String,
    pub size: u64,
    pub modified: u64,
    pub state: FileState,
    /// The destination existed when the session started and the user chose to replace it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replace: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    Pending,
    Started,
    Done,
    Skipped,
}

#[derive(Deserialize, Serialize)]
struct Record {
    generation: String,
    #[serde(flatten)]
    event: Event,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    File { index: usize, state: FileState },
    Directory { index: usize },
    Policy { policy: Conflict },
}

impl Session {
    pub fn open(
        directory: &Path,
        source: &Endpoint,
        destination: &Endpoint,
        name: &str,
    ) -> Result<Self> {
        std::fs::create_dir_all(directory)
            .with_context(|| format!("Cannot create session directory {}", directory.display()))?;
        let identity = serde_json::to_string(&(source, destination, name))
            .context("Cannot encode session identity")?;
        let key = format!("{:x}", Sha256::digest(identity.as_bytes()));
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join(format!("{key}.lock")))
            .with_context(|| format!("Cannot open session lock in {}", directory.display()))?;
        lock.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => {
                anyhow!("This session is already running in another process")
            }
            std::fs::TryLockError::Error(error) => {
                anyhow::Error::new(error).context("Cannot lock session")
            }
        })?;
        let manifest_path = directory.join(format!("{key}.json"));
        let manifest: Option<Manifest> = match File::open(&manifest_path) {
            Ok(file) => Some(
                serde_json::from_reader(BufReader::new(file))
                    .context("Invalid session snapshot")?,
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(anyhow::Error::new(error)
                    .context(format!("Cannot read {}", manifest_path.display())));
            }
        };
        if let Some(manifest) = &manifest {
            ensure!(
                manifest.version == 1 && manifest.identity == identity,
                "Incompatible session snapshot"
            );
        }
        let journal = File::options()
            .read(true)
            .append(true)
            .create(true)
            .open(directory.join(format!("{key}.jsonl")))
            .with_context(|| format!("Cannot open session journal in {}", directory.display()))?;
        File::open(directory)
            .and_then(|file| file.sync_all())
            .with_context(|| format!("Cannot sync session directory {}", directory.display()))?;
        let mut session = Self {
            manifest_path,
            identity,
            manifest,
            journal,
            _lock: lock,
        };
        session.replay()?;
        Ok(session)
    }

    fn replay(&mut self) -> Result<()> {
        let mut reader = BufReader::new(
            self.journal
                .try_clone()
                .context("Cannot read session journal")?,
        );
        let mut offset = 0u64;
        let mut line = Vec::new();
        loop {
            line.clear();
            let length = reader
                .read_until(b'\n', &mut line)
                .context("Cannot read session journal")?;
            if length == 0 {
                break;
            }
            if line.last() != Some(&b'\n') {
                // Only an incomplete final append can be discarded after a crash.
                tracing::warn!(
                    offset,
                    "Discarding incomplete final session progress record"
                );
                self.journal
                    .set_len(offset)
                    .context("Cannot repair session journal")?;
                self.journal
                    .sync_all()
                    .context("Cannot sync repaired session journal")?;
                break;
            }
            let record: Record =
                serde_json::from_slice(&line).context("Invalid session progress record")?;
            if let Some(manifest) = &mut self.manifest
                && record.generation == manifest.generation
            {
                apply(manifest, record.event)?;
            }
            offset += length as u64;
        }
        Ok(())
    }

    pub fn ready(&self) -> bool {
        self.manifest.is_some()
    }

    pub fn policy(&self) -> Option<Conflict> {
        self.manifest.as_ref().map(|manifest| manifest.policy)
    }

    pub fn save_snapshot(
        &mut self,
        directories: Vec<DirectoryEntry>,
        files: Vec<FileEntry>,
        policy: Conflict,
    ) -> Result<()> {
        let manifest = Manifest {
            version: 1,
            identity: self.identity.clone(),
            generation: format!(
                "{}-{}",
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .context("System clock is before the Unix epoch")?
                    .as_nanos(),
                std::process::id()
            ),
            policy,
            directories,
            files,
        };
        let parent = self
            .manifest_path
            .parent()
            .ok_or_else(|| anyhow!("Missing session directory"))?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)
            .with_context(|| format!("Cannot create session snapshot in {}", parent.display()))?;
        {
            let mut writer = BufWriter::new(temporary.as_file_mut());
            serde_json::to_writer(&mut writer, &manifest)
                .context("Cannot encode session snapshot")?;
            writer.flush().context("Cannot write session snapshot")?;
        }
        temporary
            .as_file()
            .sync_all()
            .context("Cannot sync session snapshot")?;
        temporary
            .persist(&self.manifest_path)
            .with_context(|| format!("Cannot save {}", self.manifest_path.display()))?;
        File::open(parent)
            .and_then(|file| file.sync_all())
            .with_context(|| format!("Cannot sync session directory {}", parent.display()))?;
        // The generation makes old records harmless if the process dies before truncation.
        self.journal
            .set_len(0)
            .context("Cannot clear session journal")?;
        self.journal
            .sync_all()
            .context("Cannot sync cleared session journal")?;
        self.manifest = Some(manifest);
        Ok(())
    }

    pub fn totals(&self) -> (u64, u64, u64) {
        let Some(manifest) = &self.manifest else {
            return (0, 0, 0);
        };
        let mut done = 0;
        let mut skipped = 0;
        for file in &manifest.files {
            if matches!(file.state, FileState::Done | FileState::Skipped) {
                done += 1;
            }
            if file.state == FileState::Skipped {
                skipped += 1;
            }
        }
        (manifest.files.len() as u64, done, skipped)
    }

    /// Returns total and completed or skipped bytes.
    pub fn byte_totals(&self) -> (u64, u64) {
        let Some(manifest) = &self.manifest else {
            return (0, 0);
        };
        manifest.files.iter().fold((0, 0), |(total, done), file| {
            let done = if matches!(file.state, FileState::Done | FileState::Skipped) {
                done + file.size
            } else {
                done
            };
            (total + file.size, done)
        })
    }

    pub fn complete(&self) -> bool {
        self.manifest.as_ref().is_some_and(|manifest| {
            manifest.directories.iter().all(|directory| directory.done)
                && manifest
                    .files
                    .iter()
                    .all(|file| matches!(file.state, FileState::Done | FileState::Skipped))
        })
    }

    pub fn directories(&self) -> &[DirectoryEntry] {
        self.manifest
            .as_ref()
            .map_or(&[], |manifest| manifest.directories.as_slice())
    }

    /// Plans pending files in session order, skipping files that do not fit in `budget`.
    pub fn plan_chunk(&self, mut budget: u64) -> Vec<(usize, FileEntry)> {
        let Some(manifest) = &self.manifest else {
            return Vec::new();
        };
        let mut chunk = Vec::new();
        for (index, file) in manifest.files.iter().enumerate() {
            if matches!(file.state, FileState::Pending | FileState::Started) && file.size <= budget
            {
                budget -= file.size;
                chunk.push((index, file.clone()));
            }
        }
        chunk
    }

    /// Returns the count and size of files that still need copying.
    pub fn remaining(&self) -> (u64, u64) {
        let Some(manifest) = &self.manifest else {
            return (0, 0);
        };
        manifest
            .files
            .iter()
            .filter(|file| matches!(file.state, FileState::Pending | FileState::Started))
            .fold((0, 0), |(count, bytes), file| {
                (count + 1, bytes + file.size)
            })
    }

    pub fn mark_file(&mut self, index: usize, state: FileState) -> Result<()> {
        self.append(Event::File { index, state })
    }

    pub fn mark_directory(&mut self, index: usize) -> Result<()> {
        self.append(Event::Directory { index })
    }

    pub fn set_policy(&mut self, policy: Conflict) -> Result<()> {
        if self.policy() != Some(policy) {
            self.append(Event::Policy { policy })?;
        }
        Ok(())
    }

    fn append(&mut self, event: Event) -> Result<()> {
        let manifest = self
            .manifest
            .as_mut()
            .ok_or_else(|| anyhow!("Session snapshot is missing"))?;
        let record = Record {
            generation: manifest.generation.clone(),
            event,
        };
        let mut line = serde_json::to_vec(&record).context("Cannot encode session progress")?;
        line.push(b'\n');
        self.journal
            .write_all(&line)
            .context("Cannot write session progress")?;
        self.journal
            .sync_all()
            .context("Cannot sync session progress")?;
        apply(manifest, record.event)?;
        Ok(())
    }
}

fn apply(manifest: &mut Manifest, event: Event) -> Result<()> {
    match event {
        Event::File { index, state } => {
            manifest
                .files
                .get_mut(index)
                .ok_or_else(|| anyhow!("Invalid file index in progress record"))?
                .state = state;
        }
        Event::Directory { index } => {
            manifest
                .directories
                .get_mut(index)
                .ok_or_else(|| anyhow!("Invalid directory index in progress record"))?
                .done = true;
        }
        Event::Policy { policy } => manifest.policy = policy,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoints(root: &Path) -> (Endpoint, Endpoint) {
        (
            Endpoint::Local(root.join("source")),
            Endpoint::Local(root.join("destination")),
        )
    }

    fn save(session: &mut Session) {
        session
            .save_snapshot(
                vec![DirectoryEntry {
                    path: String::new(),
                    done: false,
                }],
                vec![FileEntry {
                    path: "a".into(),
                    source_path: "a".into(),
                    size: 3,
                    modified: 0,
                    state: FileState::Pending,
                    replace: false,
                }],
                Conflict::Fail,
            )
            .unwrap();
    }

    #[test]
    fn replay_retains_checkpoints_and_repairs_only_torn_final_records() {
        let root = tempfile::TempDir::new().unwrap();
        let (source, destination) = endpoints(root.path());
        let mut session = Session::open(root.path(), &source, &destination, "test").unwrap();
        save(&mut session);
        session.mark_directory(0).unwrap();
        session.mark_file(0, FileState::Started).unwrap();
        let valid_length = session.journal.metadata().unwrap().len();
        session
            .journal
            .write_all(br#"{"generation":"interrupted"#)
            .unwrap();
        session.journal.sync_all().unwrap();
        drop(session);

        let mut session = Session::open(root.path(), &source, &destination, "test").unwrap();
        assert_eq!(session.journal.metadata().unwrap().len(), valid_length);
        assert_eq!(session.plan_chunk(u64::MAX)[0].1.state, FileState::Started);
        assert!(session.directories()[0].done);
        session.mark_file(0, FileState::Done).unwrap();
        drop(session);
        let session = Session::open(root.path(), &source, &destination, "test").unwrap();
        assert_eq!(session.totals(), (1, 1, 0));
        assert!(session.complete());
        session
            .journal
            .try_clone()
            .unwrap()
            .write_all(b"invalid complete record\n")
            .unwrap();
        drop(session);
        assert!(Session::open(root.path(), &source, &destination, "test").is_err());
    }

    #[test]
    fn new_snapshot_ignores_records_from_the_previous_generation() {
        let root = tempfile::TempDir::new().unwrap();
        let (source, destination) = endpoints(root.path());
        let mut session = Session::open(root.path(), &source, &destination, "test").unwrap();
        save(&mut session);
        session.mark_file(0, FileState::Done).unwrap();
        let old_log = std::fs::read(
            root.path()
                .join(session.manifest_path.file_name().unwrap())
                .with_extension("jsonl"),
        )
        .unwrap();
        save(&mut session);
        // Simulates termination after replacing the snapshot but before truncating the old log.
        session.journal.write_all(&old_log).unwrap();
        drop(session);
        let session = Session::open(root.path(), &source, &destination, "test").unwrap();
        assert_eq!(session.totals(), (1, 0, 0));
        assert_eq!(session.plan_chunk(u64::MAX)[0].1.state, FileState::Pending);
    }

    #[test]
    fn a_failed_progress_write_does_not_claim_a_durable_checkpoint() {
        let root = tempfile::TempDir::new().unwrap();
        let (source, destination) = endpoints(root.path());
        let mut session = Session::open(root.path(), &source, &destination, "test").unwrap();
        save(&mut session);
        session.journal = File::open(session.manifest_path.with_extension("jsonl")).unwrap();
        let error = session.mark_file(0, FileState::Done).unwrap_err();
        assert!(error.downcast_ref::<std::io::Error>().is_some());
        let message = format!("{error:#}");
        assert!(
            message.contains("Cannot write session progress"),
            "{message}"
        );
        assert_eq!(session.totals(), (1, 0, 0));
    }
}
