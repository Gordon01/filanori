//! Folder creation, trash, and metadata lookups, plus helpers shared by writes.

use bytes::Bytes;
use reqwest::{Method, StatusCode, Url, header};
use serde::Serialize;
use tracing::debug;

use crate::{Directory, Error, Result, Stat, Wft, http_status_error, path};

/// What to do when a destination file already exists.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Overwrite {
    /// Fail with [`Error::AlreadyExists`].
    #[default]
    Fail,
    /// Move the existing file to the trash, then write the new one.
    Replace,
}

/// A fully read response to a mutating request.
pub(crate) struct Reply {
    pub(crate) url: Url,
    pub(crate) status: StatusCode,
    pub(crate) body: Bytes,
}

impl Reply {
    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub(crate) fn into_error(self) -> Error {
        http_status_error(&self.url, self.status, &self.body)
    }
}

/// JSON body shared by `delete-files`, `copy-files`, and `move-files`.
#[derive(Serialize)]
pub(crate) struct FileOperation<'a> {
    #[serde(rename = "filePaths")]
    pub(crate) file_paths: &'a [String],
    #[serde(rename = "destinationPath", skip_serializing_if = "Option::is_none")]
    pub(crate) destination_path: Option<&'a str>,
}

pub(crate) async fn send(request: reqwest::RequestBuilder) -> Result<Reply> {
    let response = request.send().await?;
    let url = response.url().clone();
    let status = response.status();
    let body = response.bytes().await?;
    Ok(Reply { url, status, body })
}

impl Wft {
    /// Joins `segments` to the selected storage root.
    pub(crate) fn absolute(&self, segments: &[&str]) -> String {
        let mut path = self.root.trim_end_matches('/').to_owned();
        for segment in segments {
            path.push('/');
            path.push_str(segment);
        }
        if path.is_empty() {
            "/".to_owned()
        } else {
            path
        }
    }

    /// Builds the `/{encoded absolute path}/` form `mkdir` and uploads need.
    pub(crate) fn folder_url(&self, segments: &[&str]) -> Result<Url> {
        self.url(&[&self.absolute(segments), ""])
    }

    /// Lists a directory, reporting a missing one as [`Error::NotFound`].
    pub(crate) async fn list(&self, segments: &[&str]) -> Result<Directory> {
        match self.directory(segments.join("/")).await {
            Err(Error::Api(message)) if message.ends_with("is not a directory") => {
                Err(Error::NotFound(segments.join("/")))
            }
            result => result,
        }
    }

    /// Creates one folder under an existing parent.
    ///
    /// `path` is relative to the selected storage root.
    ///
    /// # Errors
    ///
    /// Returns [`Error::AlreadyExists`] for an existing folder and
    /// [`Error::NotFound`] when the parent is missing.
    pub async fn mkdir(&self, path: impl AsRef<str>) -> Result<()> {
        let path = path.as_ref();
        let segments = path::segments(path)?;
        if segments.is_empty() {
            return Err(Error::InvalidPath(path.to_owned()));
        }
        let relative = segments.join("/");
        let reply = send(
            self.client
                .request(Method::PATCH, self.folder_url(&segments)?),
        )
        .await?;
        match reply.status {
            StatusCode::CREATED => {
                debug!(path = %relative, "created folder");
                Ok(())
            }
            StatusCode::CONFLICT => Err(Error::AlreadyExists(relative)),
            StatusCode::BAD_REQUEST if reply.text().contains("Parent folder does not exist") => {
                Err(Error::NotFound(relative))
            }
            _ => Err(reply.into_error()),
        }
    }

    /// Moves files and folders to the app's trash, recursively.
    ///
    /// Paths are relative to the selected storage root. The server ignores
    /// missing paths, so use [`Self::stat`] to check first. The trash is flat:
    /// items are stored by base name, with `_copy_N` added on a clash.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidPath`] before sending anything if a path is
    /// empty, so the storage root cannot be trashed.
    pub async fn trash(&self, paths: impl IntoIterator<Item = impl AsRef<str>>) -> Result<()> {
        let mut absolute = Vec::new();
        for path in paths {
            let path = path.as_ref();
            let segments = path::segments(path)?;
            if segments.is_empty() {
                return Err(Error::InvalidPath(path.to_owned()));
            }
            absolute.push(self.absolute(&segments));
        }
        if absolute.is_empty() {
            return Ok(());
        }
        let body = FileOperation {
            file_paths: &absolute,
            destination_path: None,
        };
        self.post_json("delete-files", &body).await
    }

    /// Permanently deletes everything in the trash.
    pub async fn empty_trash(&self) -> Result<()> {
        let mut url = self.url(&["api", "empty-trash"])?;
        url.query_pairs_mut().append_pair("IS_SD_CARD", "false");
        let reply = send(self.client.post(url)).await?;
        if reply.status == StatusCode::OK {
            Ok(())
        } else {
            Err(reply.into_error())
        }
    }

    /// Looks up a file or folder without listing its parent, which can take seconds.
    ///
    /// Sends `HEAD` for a file and lists the path as a folder at the same time, so a
    /// folder costs a listing of its own contents. Returns `None` when nothing exists.
    pub async fn stat(&self, path: impl AsRef<str>) -> Result<Option<Stat>> {
        let path = path.as_ref();
        let segments = path::segments(path)?;
        if segments.is_empty() {
            return Err(Error::InvalidPath(path.to_owned()));
        }
        let absolute = self.absolute(&segments);
        let url = self.url(&absolute[1..].split('/').collect::<Vec<_>>())?;
        let (head, listing) =
            tokio::join!(self.client.head(url.clone()).send(), self.list(&segments));
        match listing {
            Ok(_) => return Ok(Some(Stat::Directory)),
            Err(Error::NotFound(_)) => {}
            Err(error) => return Err(error),
        }
        let head = head?;
        match head.status() {
            StatusCode::OK => head
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|value| value.to_str().ok()?.parse().ok())
                .map(|size| Some(Stat::File { size }))
                .ok_or_else(|| Error::UnexpectedResponse(format!("no file size for {path}"))),
            StatusCode::NOT_FOUND => Ok(None),
            status => Err(http_status_error(&url, status, b"")),
        }
    }

    /// Posts a [`FileOperation`] to `/api/{endpoint}`, expecting `200 OK`.
    pub(crate) async fn post_json(&self, endpoint: &str, body: &FileOperation<'_>) -> Result<()> {
        let request = self
            .client
            .post(self.url(&["api", endpoint])?)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(body)?);
        let reply = send(request).await?;
        if reply.status == StatusCode::OK {
            Ok(())
        } else {
            Err(reply.into_error())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_operation_omits_missing_destination() {
        let paths = vec!["/a".to_owned()];
        let trash = FileOperation {
            file_paths: &paths,
            destination_path: None,
        };
        assert_eq!(
            serde_json::to_string(&trash).unwrap(),
            r#"{"filePaths":["/a"]}"#
        );
        let copy = FileOperation {
            file_paths: &paths,
            destination_path: Some("/b"),
        };
        assert_eq!(
            serde_json::to_string(&copy).unwrap(),
            r#"{"filePaths":["/a"],"destinationPath":"/b"}"#,
        );
    }
}
