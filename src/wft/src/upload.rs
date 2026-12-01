//! Streaming multipart uploads.

use std::{
    future::Future,
    io,
    ops::ControlFlow,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::StreamExt;
use reqwest::{
    Body, StatusCode,
    multipart::{Form, Part},
};
use tokio::io::AsyncRead;
use tokio_util::io::ReaderStream;
use tracing::debug;

use crate::ops::send;
use crate::{Error, Overwrite, Result, Stat, Wft, path};

/// How often and how long [`Wft::upload`] looks for the partial file of a failed upload.
const PARTIAL_POLLS: u32 = 8;
const PARTIAL_POLL_INTERVAL: Duration = Duration::from_millis(250);
const UPLOAD_ATTEMPTS: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(500);

impl Wft {
    /// Uploads `length` bytes from `reader` as the file at `target`.
    ///
    /// `target` is relative to the selected storage root; the server creates its folder
    /// when missing. `progress` receives the
    /// total bytes read so far; return [`ControlFlow::Break`] to cancel with
    /// [`Error::Cancelled`]. The server never replaces a file, so
    /// [`Overwrite::Replace`] first moves the existing file to the trash.
    ///
    /// The server answers `200 OK` whatever it did, so the result is checked with
    /// [`Self::stat`], which stays fast in folders that take seconds to list. App 4.1.2 keeps the bytes of an interrupted upload under the target
    /// name, so after a cancellation, a failed body, or an error status this moves any
    /// such file to the trash, as a best effort. With [`Overwrite::Replace`] the old file is already in
    /// the trash by then.
    ///
    /// Network failures during target checks are retried twice. This method cannot
    /// replay the reader; use [`Self::upload_replayable`] to retry upload bodies.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidPath`] for an empty or unsafe target or a missing final name,
    /// [`Error::IsDirectory`] when `target` is a folder, [`Error::AlreadyExists`]
    /// for a clash under [`Overwrite::Fail`], and [`Error::NotApplied`] when the
    /// uploaded file is absent or has another size afterwards. Source reads return
    /// [`Error::UploadSource`]; an accepted but unverifiable upload returns
    /// [`Error::UploadVerification`]. [`Error::UploadRecovery`] retains the original
    /// error when recovery also fails.
    pub async fn upload<R>(
        &self,
        target: impl AsRef<str>,
        reader: R,
        length: u64,
        overwrite: Overwrite,
        progress: impl FnMut(u64) -> ControlFlow<()> + Send + 'static,
    ) -> Result<()>
    where
        R: AsyncRead + Send + Unpin + 'static,
    {
        self.upload_inner(
            target.as_ref(),
            reader,
            length,
            overwrite,
            progress,
            None::<fn() -> std::future::Ready<Result<R>>>,
        )
        .await
    }

    /// Uploads a replayable source, retrying network failures and HTTP 5xx replies up to twice.
    ///
    /// `reopen` must return the same content from the beginning. A stored destination
    /// is moved to the trash before retrying, except that an upload with a lost
    /// response is accepted if the destination has the expected size. Progress is
    /// reported from zero at the beginning of each retry. Cancellation and source
    /// read errors are not retried. Reopening failures are retained alongside the
    /// original transfer error in [`Error::UploadRecovery`].
    pub async fn upload_replayable<R, F, Fut>(
        &self,
        target: impl AsRef<str>,
        reader: R,
        length: u64,
        overwrite: Overwrite,
        progress: impl FnMut(u64) -> ControlFlow<()> + Send + 'static,
        reopen: F,
    ) -> Result<()>
    where
        R: AsyncRead + Send + Unpin + 'static,
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<R>>,
    {
        self.upload_inner(
            target.as_ref(),
            reader,
            length,
            overwrite,
            progress,
            Some(reopen),
        )
        .await
    }

    async fn upload_inner<R, F, Fut>(
        &self,
        raw_target: &str,
        reader: R,
        length: u64,
        overwrite: Overwrite,
        progress: impl FnMut(u64) -> ControlFlow<()> + Send + 'static,
        mut reopen: Option<F>,
    ) -> Result<()>
    where
        R: AsyncRead + Send + Unpin + 'static,
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<R>>,
    {
        let (_, name) = raw_target.rsplit_once('/').unwrap_or(("", raw_target));
        let name = path::name(name)?;
        let segments = path::segments(raw_target)?;
        let (_, directory) = segments
            .split_last()
            .ok_or_else(|| Error::InvalidPath(raw_target.to_owned()))?;
        let target = segments.join("/");

        match self.upload_stat(&target).await? {
            None => {}
            Some(Stat::Directory) => return Err(Error::IsDirectory(target)),
            Some(_) if overwrite == Overwrite::Fail => return Err(Error::AlreadyExists(target)),
            Some(_) => self.trash([&target]).await?,
        }

        let progress = Arc::new(Mutex::new(progress));
        let mut reader = reader;
        for attempt in 1..=UPLOAD_ATTEMPTS {
            if attempt > 1 && progress.lock().expect("upload progress mutex poisoned")(0).is_break()
            {
                return Err(Error::Cancelled);
            }
            let reply = self
                .upload_attempt(directory, name, reader, length, Arc::clone(&progress))
                .await
                .and_then(|reply| {
                    if reply.status == StatusCode::OK {
                        Ok(reply)
                    } else {
                        Err(reply.into_error())
                    }
                });
            match reply {
                Ok(_) => {
                    return match self
                        .upload_stat(&target)
                        .await
                        .map_err(|error| Error::UploadVerification(Box::new(error)))?
                    {
                        Some(Stat::File { size }) if size == length => {
                            debug!(path = %target, length, "uploaded file");
                            Ok(())
                        }
                        _ => Err(Error::NotApplied(target)),
                    };
                }
                Err(error) if !retryable(&error) || reopen.is_none() => {
                    return Err(with_recovery(error, self.discard_partial(&target).await));
                }
                Err(error) => {
                    // A lost response can mean the entire upload was stored, but a server
                    // error may have stored a damaged file of full length.
                    let lost_response = matches!(error, Error::NetworkFailure(_));
                    let recovery = async {
                        match self.partial(&target).await? {
                            Some(Stat::File { size }) if lost_response && size == length => {
                                return Ok(true);
                            }
                            Some(Stat::File { .. }) => {
                                self.trash([&target]).await?;
                                if self.upload_stat(&target).await?.is_some() {
                                    return Err(Error::NotApplied(format!(
                                        "removing partial upload {target}"
                                    )));
                                }
                            }
                            Some(Stat::Directory) => {
                                return Err(Error::IsDirectory(target.clone()));
                            }
                            None => {}
                        }
                        Ok(false)
                    }
                    .await;
                    match recovery {
                        Ok(true) => return Ok(()),
                        Err(recovery) => return Err(with_recovery(error, Err(recovery))),
                        Ok(false) => {}
                    }
                    if attempt == UPLOAD_ATTEMPTS {
                        return Err(error);
                    }
                    debug!(path = %target, attempt, %error, "retrying interrupted upload");
                    tokio::time::sleep(RETRY_DELAY).await;
                    reader = match reopen.as_mut().expect("checked above")().await {
                        Ok(reader) => reader,
                        Err(recovery) => return Err(with_recovery(error, Err(recovery))),
                    };
                }
            }
        }
        unreachable!("upload attempts are nonzero")
    }

    async fn upload_attempt<R>(
        &self,
        directory: &[&str],
        name: &str,
        reader: R,
        length: u64,
        progress: Arc<Mutex<impl FnMut(u64) -> ControlFlow<()> + Send + 'static>>,
    ) -> Result<crate::ops::Reply>
    where
        R: AsyncRead + Send + Unpin + 'static,
    {
        let failure = Arc::new(Mutex::new(None));
        let observed = Arc::clone(&failure);
        let mut sent = 0;
        let stream = ReaderStream::new(reader).map(move |chunk| {
            let chunk = chunk.map_err(|error| {
                *observed.lock().expect("upload failure mutex poisoned") =
                    Some(Error::UploadSource(Box::new(error)));
                io::Error::other("upload source failed")
            })?;
            sent += chunk.len() as u64;
            if progress.lock().expect("upload progress mutex poisoned")(sent).is_break() {
                *observed.lock().expect("upload failure mutex poisoned") = Some(Error::Cancelled);
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "upload cancelled",
                ));
            }
            Ok(chunk)
        });
        let part = Part::stream_with_length(Body::wrap_stream(stream), length)
            .file_name(name.to_owned())
            .mime_str("application/octet-stream")?;
        // The server stores the part's file name as sent, so it must stay raw UTF-8.
        let form = Form::new().part("file", part).percent_encode_noop();
        let request = self
            .upload_client
            .post(self.folder_url(directory)?)
            .multipart(form);
        let reply = send(request).await;
        match failure
            .lock()
            .expect("upload failure mutex poisoned")
            .take()
        {
            Some(error) => Err(error),
            None => reply,
        }
    }

    async fn upload_stat(&self, target: &str) -> Result<Option<Stat>> {
        for attempt in 1..UPLOAD_ATTEMPTS {
            match self.stat(target).await {
                Err(Error::NetworkFailure(error)) => {
                    debug!(path = %target, attempt, %error, "retrying upload verification");
                    tokio::time::sleep(RETRY_DELAY).await;
                }
                result => return result,
            }
        }
        self.stat(target).await
    }

    /// Polls briefly because partial files can appear after the connection closes.
    async fn partial(&self, target: &str) -> Result<Option<Stat>> {
        for _ in 0..PARTIAL_POLLS {
            let found = self.upload_stat(target).await?;
            if found.is_some() {
                return Ok(found);
            }
            tokio::time::sleep(PARTIAL_POLL_INTERVAL).await;
        }
        Ok(None)
    }

    async fn discard_partial(&self, target: &str) -> Result<()> {
        if matches!(self.partial(target).await?, Some(Stat::File { .. })) {
            self.trash([target]).await?;
        }
        Ok(())
    }
}

/// Network failures and server errors may be transient; other failures are final.
fn retryable(error: &Error) -> bool {
    matches!(
        error,
        Error::NetworkFailure(_)
            | Error::HttpStatus {
                status: 500..=599,
                ..
            }
    )
}

fn with_recovery(error: Error, recovery: Result<()>) -> Error {
    match recovery {
        Ok(()) => error,
        Err(recovery) => Error::UploadRecovery {
            error: Box::new(error),
            recovery: Box::new(recovery),
        },
    }
}
