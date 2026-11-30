//! Streaming multipart uploads.

use std::{
    io,
    ops::ControlFlow,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use reqwest::{
    Body, StatusCode,
    multipart::{Form, Part},
};
use tokio::io::{AsyncRead, ReadBuf};
use tokio_util::io::ReaderStream;
use tracing::debug;

use crate::ops::send;
use crate::{Error, Overwrite, Result, Stat, Wft, path};

/// How often and how long [`Wft::upload`] looks for the partial file of a failed upload.
const PARTIAL_POLLS: u32 = 8;
const PARTIAL_POLL_INTERVAL: Duration = Duration::from_millis(250);
type Progress = Box<dyn FnMut(u64) -> ControlFlow<()> + Send>;

/// Reports the bytes read to a callback and fails the read when it breaks.
struct ProgressReader<R> {
    inner: R,
    sent: u64,
    progress: Progress,
    cancelled: Arc<AtomicBool>,
}

impl<R: AsyncRead + Unpin> AsyncRead for ProgressReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let poll = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = poll {
            let read = (buf.filled().len() - before) as u64;
            if read > 0 {
                self.sent += read;
                let sent = self.sent;
                if (self.progress)(sent).is_break() {
                    self.cancelled.store(true, Ordering::Relaxed);
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "upload cancelled",
                    )));
                }
            }
        }
        poll
    }
}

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
    /// name, so after a cancellation or a failed body this moves any such file to the
    /// trash, as a best effort. With [`Overwrite::Replace`] the old file is already in
    /// the trash by then.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidPath`] for an empty or unsafe target or a missing final name,
    /// [`Error::IsDirectory`] when `target` is a folder, [`Error::AlreadyExists`]
    /// for a clash under [`Overwrite::Fail`], and [`Error::NotApplied`] when the
    /// uploaded file is absent or has another size afterwards.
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
        let raw_target = target.as_ref();
        let (_, name) = raw_target.rsplit_once('/').unwrap_or(("", raw_target));
        let name = path::name(name)?;
        let segments = path::segments(raw_target)?;
        let (_, directory) = segments
            .split_last()
            .ok_or_else(|| Error::InvalidPath(raw_target.to_owned()))?;
        let target = segments.join("/");

        match self.stat(&target).await? {
            None => {}
            Some(Stat::Directory) => return Err(Error::IsDirectory(target)),
            Some(_) if overwrite == Overwrite::Fail => return Err(Error::AlreadyExists(target)),
            Some(_) => self.trash([&target]).await?,
        }

        let cancelled = Arc::new(AtomicBool::new(false));
        let reader = ProgressReader {
            inner: reader,
            sent: 0,
            progress: Box::new(progress),
            cancelled: Arc::clone(&cancelled),
        };
        let part = Part::stream_with_length(Body::wrap_stream(ReaderStream::new(reader)), length)
            .file_name(name.to_owned())
            .mime_str("application/octet-stream")?;
        // The server stores the part's file name as sent, so it must stay raw UTF-8.
        let form = Form::new().part("file", part).percent_encode_noop();
        let request = self
            .upload_client
            .post(self.folder_url(directory)?)
            .multipart(form);
        let reply = match send(request).await {
            Ok(reply) => reply,
            Err(error) => {
                self.discard_partial(&target).await;
                if cancelled.load(Ordering::Relaxed) {
                    return Err(Error::Cancelled);
                }
                return Err(error);
            }
        };
        if reply.status != StatusCode::OK {
            return Err(reply.into_error());
        }

        match self.stat(&target).await? {
            Some(Stat::File { size }) if size == length => {
                debug!(path = %target, length, "uploaded file");
                Ok(())
            }
            _ => Err(Error::NotApplied(target)),
        }
    }

    /// Trashes the partial file an interrupted upload left; the target was free before.
    ///
    /// App 4.1.2 drops a short body but writes a longer one to disk, which can show
    /// up a moment after the connection closed, so this polls for it briefly.
    async fn discard_partial(&self, target: &str) {
        for _ in 0..PARTIAL_POLLS {
            if let Ok(Some(Stat::File { .. })) = self.stat(target).await {
                if let Err(error) = self.trash([target]).await {
                    debug!(path = %target, %error, "could not trash a partial upload");
                }
                return;
            }
            tokio::time::sleep(PARTIAL_POLL_INTERVAL).await;
        }
    }
}
