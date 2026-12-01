//! Streaming and resumable downloads.

use std::io;

use bytes::Bytes;
use futures_util::TryStreamExt;
use reqwest::{StatusCode, header};
use tokio::io::AsyncRead;
use tokio_util::io::StreamReader;

use crate::{ApiErrorResponse, Error, Result, Wft, http_status_error, path};

/// A file download read in chunks, created by [`Wft::download`].
#[derive(Debug)]
pub struct Download {
    response: reqwest::Response,
    offset: u64,
    total: Option<u64>,
}

impl Download {
    /// Returns the file offset of the first chunk.
    ///
    /// This is zero when the server ignored the requested resume offset.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Returns the full file size, when the server reported it.
    pub fn total_size(&self) -> Option<u64> {
        self.total
    }

    /// Reads the next chunk, or `None` at the end of the file.
    pub async fn chunk(&mut self) -> Result<Option<Bytes>> {
        Ok(self.response.chunk().await?)
    }

    /// Converts the remaining body into a reader, such as an [`Wft::upload`] source.
    pub fn into_reader(self) -> impl AsyncRead + Send + Unpin + 'static {
        StreamReader::new(self.response.bytes_stream().map_err(io::Error::other))
    }
}

impl Wft {
    /// Starts downloading a file from `offset`, using a path relative to the selected storage root.
    ///
    /// A non-zero `offset` sends a `Range` request; check [`Download::offset`]
    /// to see whether the server honored it.
    /// To download a listed entry, join the directory's relative path and the
    /// entry's name; [`crate::Entry::path`] is an absolute server path.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidPath`] for an empty or unsafe path, before any request.
    pub async fn download(&self, path: impl AsRef<str>, offset: u64) -> Result<Download> {
        let segments = path::segments(path.as_ref())?;
        if segments.is_empty() {
            return Err(Error::InvalidPath(path.as_ref().to_owned()));
        }
        let absolute = self.absolute(&segments);
        let url = self.url(
            &absolute
                .split('/')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>(),
        )?;
        let mut request = self.client.get(url.clone());
        if offset > 0 {
            request = request.header(header::RANGE, format!("bytes={offset}-"));
        }
        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            let json = response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("application/json"));
            let body = response.bytes().await?;
            if json && let Ok(error) = serde_json::from_slice::<ApiErrorResponse>(&body) {
                return Err(Error::Api(error.error));
            }
            return Err(http_status_error(&url, status, &body));
        }

        let (offset, total) = if status == StatusCode::PARTIAL_CONTENT {
            let total = response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .and_then(content_range_total)
                .or_else(|| response.content_length().map(|length| offset + length));
            (offset, total)
        } else {
            (0, response.content_length())
        };
        Ok(Download {
            response,
            offset,
            total,
        })
    }
}

/// Parses the complete length of a `Content-Range` value such as `bytes 0-3/2088`.
fn content_range_total(value: &str) -> Option<u64> {
    value.rsplit_once('/')?.1.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range_reports_complete_length() {
        assert_eq!(content_range_total("bytes 0-3/2088"), Some(2088));
        assert_eq!(content_range_total("bytes 0-3/*"), None);
        assert_eq!(content_range_total("garbage"), None);
    }
}
