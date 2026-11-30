//! Streaming downloads and uploads that report progress to the host.

use super::{Error, Plugin, lock};
use crate::remote_path::DevicePath;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Seek, SeekFrom, Write},
    ops::ControlFlow,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::io::AsyncRead;
use tracing::info;
use wft::{EntryKind, Error as WftError, Overwrite, Wft};
use wfx::{FileError, HostCallbacks, TransferOptions};

/// Interval at which upload progress is passed to the host.
const UPLOAD_REPORT_INTERVAL: Duration = Duration::from_millis(100);

/// Reports one transfer's completion to the host and relays its abort request.
struct Progress {
    callbacks: Option<HostCallbacks>,
    source: String,
    target: String,
    percent: Option<i32>,
}

impl Progress {
    /// Reports `done` of `total` bytes, calling the host only when the percentage changes.
    fn report(&mut self, done: u64, total: Option<u64>) -> ControlFlow<()> {
        let Some(callbacks) = self.callbacks else {
            return ControlFlow::Continue(());
        };
        let percent = match total {
            Some(0) => 100,
            Some(total) => (u128::from(done.min(total)) * 100 / u128::from(total)) as i32,
            None => 0,
        };
        if total.is_some() && self.percent == Some(percent) {
            return ControlFlow::Continue(());
        }
        self.percent = Some(percent);
        match callbacks.progress(Some(&self.source), Some(&self.target), percent) {
            Some(code) if code != 0 => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        }
    }
}

impl Plugin {
    fn progress(&self, source: &str, target: &str) -> Progress {
        Progress {
            callbacks: *lock(&self.callbacks),
            source: source.to_owned(),
            target: target.to_owned(),
            percent: None,
        }
    }

    /// Downloads a device file, resuming a partial local file when requested.
    ///
    /// The local file is touched only after the device accepts the request. A failed
    /// or aborted download keeps the bytes received so far, so the host can offer to resume.
    pub(crate) fn get(
        &self,
        remote: &DevicePath,
        remote_name: &str,
        local: &Path,
        options: TransferOptions,
    ) -> Result<(), Error> {
        let _span = tracing::info_span!(
            "get_file",
            address = %remote.address,
            remote_path = %remote.path,
            local_path = %local.display(),
            overwrite = options.overwrite,
            resume = options.resume
        )
        .entered();
        let resume_from = match fs::metadata(local) {
            Ok(metadata) if options.resume && metadata.is_file() => metadata.len(),
            Ok(metadata) if !options.overwrite => {
                return Err(if metadata.is_file() {
                    Error::Operation(FileError::ExistsResumeAllowed)
                } else {
                    Error::Exists
                });
            }
            Ok(_) => 0,
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        let exclusive = !options.overwrite && !options.resume;

        let client = self.client(remote.address)?;
        let device_path = absolute(&client, &remote.path);
        let mut progress = self.progress(remote_name, &local.to_string_lossy());
        self.runtime.block_on(async {
            let mut download = match client.download(&device_path, resume_from).await {
                // The local file is already as long as the device's file, or longer.
                Err(WftError::HttpStatus { status: 416, .. }) if resume_from > 0 => {
                    client.download(&device_path, 0).await?
                }
                result => result?,
            };
            let offset = download.offset();
            let total = download.total_size();
            let mut file = open_local(local, offset, exclusive)?;
            let mut done = offset;
            while let Some(chunk) = download.chunk().await? {
                file.write_all(&chunk)?;
                done += chunk.len() as u64;
                if progress.report(done, total).is_break() {
                    return Err(Error::Operation(FileError::Aborted));
                }
            }
            _ = progress.report(done, Some(done));
            info!(size = done, resumed_from = offset, "downloaded WFT file");
            Ok::<_, Error>(())
        })
    }

    /// Uploads a local file into an existing device directory.
    pub(crate) fn put(
        &self,
        local: &Path,
        remote: &DevicePath,
        remote_name: &str,
        options: TransferOptions,
    ) -> Result<(), Error> {
        let _span = tracing::info_span!(
            "put_file",
            address = %remote.address,
            remote_path = %remote.path,
            local_path = %local.display(),
            overwrite = options.overwrite
        )
        .entered();
        if options.resume {
            return Err(Error::Operation(FileError::Unsupported));
        }
        let file = File::open(local).map_err(local_read_error)?;
        let metadata = file.metadata().map_err(local_read_error)?;
        if !metadata.is_file() {
            return Err(Error::LocalRead(io::Error::other("not a regular file")));
        }
        let length = metadata.len();
        let overwrite = if options.overwrite {
            Overwrite::Replace
        } else {
            Overwrite::Fail
        };
        let client = self.client(remote.address)?;
        let mut progress = self.progress(&local.to_string_lossy(), remote_name);
        self.runtime.block_on(async {
            let file = tokio::fs::File::from_std(file);
            upload(&client, remote, file, length, overwrite, &mut progress).await?;
            info!(size = length, "uploaded WFT file");
            Ok(())
        })
    }

    /// Streams a device file to another device, then trashes the source for a move.
    ///
    /// The bytes pass through memory only, and the target may have another name.
    pub(crate) fn relay(
        &self,
        (old, old_name): (&DevicePath, &str),
        (new, new_name): (&DevicePath, &str),
        is_move: bool,
        overwrite: bool,
    ) -> Result<(), Error> {
        let _span = tracing::info_span!(
            "relay",
            from = %old.address,
            old = %old.path,
            to = %new.address,
            new = %new.path,
            is_move,
            overwrite
        )
        .entered();
        let overwrite = if overwrite {
            Overwrite::Replace
        } else {
            Overwrite::Fail
        };
        let source = self.client(old.address)?;
        let target = self.client(new.address)?;
        let mut progress = self.progress(old_name, new_name);
        self.runtime.block_on(async {
            let stat = source
                .stat(&old.path)
                .await
                .map_err(Error::from)?
                .ok_or(Error::NotFound)?;
            if stat.kind == EntryKind::Directory {
                // The host creates the directory and relays its files one by one.
                return Err(Error::Operation(FileError::Unsupported));
            }
            let length = stat.entry.size;
            let download = source.download(absolute(&source, &old.path), 0).await?;
            upload(
                &target,
                new,
                download.into_reader(),
                length,
                overwrite,
                &mut progress,
            )
            .await?;
            if is_move {
                source.trash([&old.path]).await.map_err(Error::modify)?;
            }
            info!(size = length, "relayed WFT file");
            Ok(())
        })
    }
}

/// The server path of a storage-relative device path, as [`Wft::download`] expects.
fn absolute(client: &Wft, path: &str) -> String {
    let root = &client.storages().selected_root().root_path;
    format!("{}/{path}", root.trim_end_matches('/'))
}

/// Uploads `length` bytes from `reader` to `remote`, reporting progress from this thread.
async fn upload(
    client: &Wft,
    remote: &DevicePath,
    reader: impl AsyncRead + Send + Unpin + 'static,
    length: u64,
    overwrite: Overwrite,
    progress: &mut Progress,
) -> Result<(), Error> {
    let (directory, name) = remote.split_name();
    let sent = Arc::new(AtomicU64::new(0));
    let cancelled = Arc::new(AtomicBool::new(false));
    // The body is read on runtime threads, but the host must be called from this one.
    let observe = {
        let (sent, cancelled) = (Arc::clone(&sent), Arc::clone(&cancelled));
        move |bytes| {
            sent.store(bytes, Ordering::Relaxed);
            if cancelled.load(Ordering::Relaxed) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }
    };
    let upload = client.upload(directory, name, reader, length, overwrite, observe);
    tokio::pin!(upload);
    let mut ticker = tokio::time::interval(UPLOAD_REPORT_INTERVAL);
    let result = loop {
        tokio::select! {
            result = &mut upload => break result,
            _ = ticker.tick() => {
                if progress.report(sent.load(Ordering::Relaxed), Some(length)).is_break() {
                    cancelled.store(true, Ordering::Relaxed);
                }
            }
        }
    };
    result.map_err(Error::modify)?;
    _ = progress.report(length, Some(length));
    Ok(())
}

/// Opens the download target, positioned at `offset` for a resumed download.
fn open_local(path: &Path, offset: u64, exclusive: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true);
    if offset > 0 {
        let mut file = options.open(path)?;
        file.set_len(offset)?;
        file.seek(SeekFrom::Start(offset))?;
        return Ok(file);
    }
    if exclusive {
        options.create_new(true);
    } else {
        options.create(true).truncate(true);
    }
    options.open(path)
}

fn local_read_error(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::NotFound => Error::NotFound,
        _ => Error::LocalRead(error),
    }
}
