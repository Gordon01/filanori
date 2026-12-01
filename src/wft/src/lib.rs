#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

use std::{net::SocketAddr, time::Duration};

mod copy;
mod directory;
mod download;
mod info;
mod ops;
mod path;
mod storage;
mod upload;
pub use directory::{Directory, Entry, Stat};
pub use download::Download;
pub use info::{AppInfo, SpeedTest, StorageFlags, TrashPaths, WifiStatus};
pub use ops::Overwrite;
pub use storage::{ContentGroup, StorageRoot, Storages};

use reqwest::{StatusCode, Url};
use serde::{Deserialize, de::DeserializeOwned};
use tracing::{debug, info};

mod device;
mod discovery;
pub use device::{device_address, device_name};
pub use discovery::{DiscoveredServer, discover, discover_each, merge_discovered};

/// Port the WFT app listens on unless configured otherwise.
pub const DEFAULT_PORT: u16 = 1234;
/// Largest `/api/ping` response body accepted before validation.
const MAX_PING_BODY: usize = 64;
/// Time allowed to open a TCP connection to the server.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest silence allowed while waiting for a response or its next chunk.
///
/// Slow endpoints answer within seconds: storage details take about 5 s, and
/// emptying a trash of 1000 files about 18 s.
const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Trash folder relative to the internal storage root, see [`TrashPaths::root`].
const TRASH: &str = "/.FileTransfer/.Trash";

/// Client for the WiFi File Transfer Android app HTTP API.
#[derive(Clone, Debug)]
pub struct Wft {
    address: SocketAddr,
    client: reqwest::Client,
    /// Client without [`READ_TIMEOUT`], which would otherwise bound the whole upload body.
    upload_client: reqwest::Client,
    root: String,
}

impl Wft {
    /// Connects to a WFT server and selects its internal storage root.
    ///
    /// The root comes from the fast trash endpoint; the slow storage details are
    /// only fetched by [`Self::storages`] and [`Self::select_storage`].
    pub async fn new(address: SocketAddr) -> Result<Self> {
        debug!(%address, "Pinging WFT server");
        let builder = || reqwest::Client::builder().connect_timeout(CONNECT_TIMEOUT);
        let client = builder().read_timeout(READ_TIMEOUT).build()?;
        let (_, trash) = tokio::try_join!(
            ping(&client, address),
            Self::get_json::<TrashPaths>(
                &client,
                server_url(address, &["api", "get-trash-paths"])?
            ),
        )?;
        let root = trash
            .root
            .strip_suffix(TRASH)
            .ok_or_else(|| Error::UnexpectedResponse(format!("trash path {:?}", trash.root)))?
            .to_owned();
        Ok(Self {
            address,
            client,
            upload_client: builder().build()?,
            root,
        })
    }

    /// Returns the absolute path of the selected storage root.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// Fetches storage roots and their content sizes; this takes seconds on a phone.
    pub async fn storages(&self) -> Result<Storages> {
        let groups =
            Self::get_json(&self.client, self.url(&["api", "get-storage-details"])?).await?;
        Ok(Storages::new(groups))
    }

    /// Selects a storage root by its exact path, as reported by [`Self::storages`].
    pub async fn select_storage(&mut self, root_path: impl Into<String>) -> Result<()> {
        let root_path = root_path.into();
        if !self
            .storages()
            .await?
            .roots
            .iter()
            .any(|root| root.root_path == root_path)
        {
            return Err(Error::StorageNotFound(root_path));
        }
        self.root = root_path;
        Ok(())
    }

    /// Fetches the platform identifier reported by the server.
    pub async fn get_platform_info(&self) -> Result<PlatformInfo> {
        Self::get_json(&self.client, self.url(&["api", "get-platform-info"])?).await
    }

    /// Fetches whether the app has Android's manage-external-storage permission.
    pub async fn check_manage_storage_permission(&self) -> Result<ManageStoragePermission> {
        Self::get_json(
            &self.client,
            self.url(&["api", "check-manage-storage-permission"])?,
        )
        .await
    }

    /// Fetches Android SDK and release information.
    pub async fn get_android_version(&self) -> Result<AndroidVersion> {
        Self::get_json(&self.client, self.url(&["api", "get-android-version"])?).await
    }

    /// Lists a directory relative to the selected storage root.
    pub async fn directory(&self, path: impl AsRef<str>) -> Result<Directory> {
        let relative_path = path.as_ref();
        let mut segments = vec!["api", "directory"];
        segments.extend(
            self.root
                .split('/')
                .chain(relative_path.split('/'))
                .filter(|segment| !segment.is_empty()),
        );
        if segments.len() == 2 {
            segments.push("");
        }
        let url = self.url(&segments)?;
        let directory: Directory = Self::get_json(&self.client, url.clone()).await?;
        info!(
            url = %url,
            path = %relative_path,
            "got {} dirs, {} files",
            directory.directories.len(),
            directory.files.len(),
        );
        Ok(directory)
    }

    async fn get_json<T: DeserializeOwned>(client: &reqwest::Client, url: Url) -> Result<T> {
        let response = client.get(url.clone()).send().await?;
        let status = response.status();
        let body = response.bytes().await?;

        if let Ok(error) = serde_json::from_slice::<ApiErrorResponse>(&body) {
            return Err(Error::Api(error.error));
        }
        if !status.is_success() {
            return Err(http_status_error(&url, status, &body));
        }

        Ok(serde_json::from_slice(&body)?)
    }

    fn url(&self, path_segments: &[&str]) -> Result<Url> {
        server_url(self.address, path_segments)
    }
}

fn server_url(address: SocketAddr, path_segments: &[&str]) -> Result<Url> {
    let mut url = Url::parse(&format!("http://{address}/"))
        .map_err(|error| Error::InvalidUrl(error.to_string()))?;
    url.path_segments_mut()
        .expect("HTTP URLs support path segments")
        .pop_if_empty()
        .extend(path_segments.iter().copied());
    Ok(url)
}

fn http_status_error(url: &Url, status: StatusCode, body: &[u8]) -> Error {
    Error::HttpStatus {
        url: url.to_string(),
        status: status.as_u16(),
        body: String::from_utf8_lossy(body).into_owned(),
    }
}

fn validate_ping(url: &Url, status: StatusCode, body: &[u8]) -> Result<()> {
    if !status.is_success() {
        return Err(http_status_error(url, status, body));
    }
    let body = String::from_utf8_lossy(body);
    if body.trim() != "pong" {
        return Err(Error::UnexpectedPingResponse(body.into_owned()));
    }
    Ok(())
}

/// Pings a WFT server, rejecting response bodies over [`MAX_PING_BODY`] bytes.
async fn ping(client: &reqwest::Client, address: SocketAddr) -> Result<()> {
    let url = server_url(address, &["api", "ping"])?;
    let mut response = client.get(url.clone()).send().await?;
    let status = response.status();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > MAX_PING_BODY {
            return Err(Error::OversizedPingResponse);
        }
        body.extend_from_slice(&chunk);
    }
    validate_ping(&url, status, &body)
}

/// Platform identifier returned by `/api/get-platform-info`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct PlatformInfo {
    /// Platform identifier, such as `"android"`.
    pub platform: String,
}

/// Permission state returned by `/api/check-manage-storage-permission`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct ManageStoragePermission {
    /// Whether Android's manage-external-storage permission is granted.
    #[serde(rename = "isExternalStorageManager")]
    pub is_external_storage_manager: bool,
}

/// Android version returned by `/api/get-android-version`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct AndroidVersion {
    /// Android SDK version number.
    #[serde(rename = "SDK_INT")]
    pub sdk_int: u32,
    /// Android release identifier.
    #[serde(rename = "RELEASE")]
    pub release: String,
}

#[derive(Debug, Deserialize)]
struct ApiErrorResponse {
    error: String,
}

/// Result type returned by the WFT client.
pub type Result<T> = core::result::Result<T, Error>;

/// The kind of network problem reported by a WFT request.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum NetworkFailureKind {
    /// The request could not be constructed.
    #[error("could not construct a request for the phone")]
    RequestConstruction,
    /// The phone did not respond before the request timed out.
    #[error("the phone did not respond in time")]
    Timeout,
    /// A connection to the phone could not be established.
    #[error("could not connect to the phone; check Wi-Fi and its file-transfer server")]
    Connection,
    /// The response body could not be read.
    #[error("the transfer response was interrupted")]
    ResponseBody,
    /// The response body could not be decoded.
    #[error("the phone returned an invalid response")]
    ResponseDecode,
    /// The request failed for another network reason.
    #[error("the request to the phone failed")]
    Other,
}

/// A network failure with a stable, dependency-independent classification.
#[derive(Debug, thiserror::Error)]
#[error("{kind}")]
pub struct NetworkFailure {
    kind: NetworkFailureKind,
    diagnostic: String,
}

impl NetworkFailure {
    /// Returns the network failure category.
    pub fn kind(&self) -> NetworkFailureKind {
        self.kind
    }
}

/// Errors returned by the WFT client.
#[non_exhaustive]
#[derive(thiserror::Error, Debug)]
pub enum Error {
    /// The WFT API returned an error payload.
    #[error("WFT API error: {0}")]
    Api(String),
    /// The server returned a non-success HTTP status.
    #[error("the phone returned HTTP {status}")]
    HttpStatus {
        url: String,
        status: u16,
        body: String,
    },
    /// A request URL could not be constructed.
    #[error("invalid request URL: {0}")]
    InvalidUrl(String),
    /// The HTTP client could not be built or a request failed.
    #[error("network failure: {0}")]
    NetworkFailure(NetworkFailure),
    /// Reading or reopening an upload source failed.
    #[error("cannot read upload source: {0}")]
    UploadSource(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// The upload was accepted, but its result could not be verified.
    #[error("upload accepted but could not be verified: {0}")]
    UploadVerification(#[source] Box<Error>),
    /// Recovery failed after an upload error; the original error remains primary.
    #[error("{error}; upload recovery also failed: {recovery}")]
    UploadRecovery {
        /// The initiating failure.
        error: Box<Error>,
        /// The failure while checking, cleaning up, or reopening.
        #[source]
        recovery: Box<Error>,
    },
    /// The WFT ping response body was larger than expected.
    #[error("ping response exceeded {MAX_PING_BODY} bytes")]
    OversizedPingResponse,
    /// Local mDNS discovery failed.
    #[error("WFT discovery failed: {0}")]
    Discovery(String),
    /// A JSON response could not be decoded.
    #[error("unexpected data format: {0}")]
    UnexpectedFormat(String),
    /// The ping endpoint did not return `pong`.
    #[error("unexpected ping response: {0}")]
    UnexpectedPingResponse(String),
    /// The requested storage root was not reported by WFT.
    #[error("storage root {0:?} was not reported by WFT")]
    StorageNotFound(String),
    /// The destination already exists.
    #[error("{0:?} already exists")]
    AlreadyExists(String),
    /// The path does not exist.
    #[error("{0:?} was not found")]
    NotFound(String),
    /// A file was required, but the path is a directory.
    #[error("{0:?} is a directory")]
    IsDirectory(String),
    /// The path or name cannot be sent safely.
    #[error("{0:?} is not a valid path")]
    InvalidPath(String),
    /// A file copy or move named a target with another name, which the server cannot do.
    #[error("cannot rename a file to {0:?} while copying or moving it")]
    RenameUnsupported(String),
    /// The server answered with success, but a listing shows no effect.
    #[error("server accepted the request but did not apply it: {0}")]
    NotApplied(String),
    /// The progress callback stopped the transfer.
    #[error("transfer cancelled")]
    Cancelled,
    /// A response did not have the documented shape.
    #[error("unexpected response: {0}")]
    UnexpectedResponse(String),
}

impl From<reqwest::Error> for Error {
    fn from(source: reqwest::Error) -> Self {
        let kind = if source.is_builder() {
            NetworkFailureKind::RequestConstruction
        } else if source.is_timeout() {
            NetworkFailureKind::Timeout
        } else if source.is_connect() {
            NetworkFailureKind::Connection
        } else if source.is_body() {
            NetworkFailureKind::ResponseBody
        } else if source.is_decode() {
            NetworkFailureKind::ResponseDecode
        } else {
            NetworkFailureKind::Other
        };
        Self::NetworkFailure(NetworkFailure {
            kind,
            diagnostic: format!("{source:?}"),
        })
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::UnexpectedFormat(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_validation_checks_status_and_body() {
        let url = Url::parse("http://127.0.0.1:1234/api/ping").unwrap();
        assert!(validate_ping(&url, StatusCode::OK, b" \npong\r\n").is_ok());
        assert!(matches!(
            validate_ping(&url, StatusCode::BAD_GATEWAY, b"pong"),
            Err(Error::HttpStatus { status: 502, .. })
        ));
        assert!(matches!(
            validate_ping(&url, StatusCode::OK, b"not pong"),
            Err(Error::UnexpectedPingResponse(body)) if body == "not pong"
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_server_times_out() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let _accept = tokio::spawn(async move {
            let mut connections = Vec::new();
            loop {
                connections.push(listener.accept().await);
            }
        });
        let error = Wft::new(address).await.unwrap_err();
        assert!(
            matches!(
                &error,
                Error::NetworkFailure(error)
                    if error.kind() == NetworkFailureKind::Timeout
            ),
            "{error:?}"
        );
    }
}
