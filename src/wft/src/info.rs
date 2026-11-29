//! Application, network, and storage information endpoints.

use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::{Error, Result, Wft, http_status_error};

/// Largest speed-test body accepted; the server sends 5 MiB.
const MAX_SPEED_TEST_BYTES: u64 = 16 * 1024 * 1024;

/// Application details returned by `/api/get-app-info`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct AppInfo {
    /// App version name, such as `"4.1.2"`.
    pub version: String,
    /// App version code.
    #[serde(rename = "versionCode")]
    pub version_code: u32,
    /// Whether the Pro edition is running.
    #[serde(rename = "isPro")]
    pub is_pro: bool,
    /// Feature identifiers, such as `"browser-zip-download"`.
    pub features: Vec<String>,
}

/// Wi-Fi link details returned by `/api/wifi-status`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct WifiStatus {
    /// Wi-Fi standard, such as `"Wi-Fi 5 (802.11ac)"`.
    pub standard: String,
    /// Frequency band, such as `"5GHz"`.
    pub band: String,
    /// Negotiated link speed in megabits per second.
    #[serde(rename = "linkSpeedMbps")]
    pub link_speed_mbps: u32,
    /// Whether the phone serves a hotspot instead of joining a network.
    #[serde(rename = "isHotspot")]
    pub is_hotspot: bool,
}

/// Trash folders returned by `/api/get-trash-paths`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct TrashPaths {
    /// Absolute trash folder on the internal storage.
    #[serde(rename = "Root")]
    pub root: String,
    /// Trash folder relative to an SD card.
    #[serde(rename = "SDCard")]
    pub sd_card: String,
}

/// Storage state reported by the four `/api/has-*` endpoints.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StorageFlags {
    /// Whether an SD card is present.
    pub has_sd_card: bool,
    /// Whether the SD card is read-only.
    pub sd_card_read_only: bool,
    /// Whether external storage is mounted.
    pub has_mounted_storage: bool,
    /// Whether the root folder is mounted.
    pub has_mounted_root_folder: bool,
}

/// Throughput measured by [`Wft::speed_test`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpeedTest {
    /// Bytes received.
    pub bytes: u64,
    /// Time from the request to the last byte.
    pub elapsed: Duration,
}

impl SpeedTest {
    /// Returns the throughput in bytes per second, or zero for a zero duration.
    pub fn bytes_per_second(&self) -> f64 {
        let seconds = self.elapsed.as_secs_f64();
        if seconds > 0.0 {
            self.bytes as f64 / seconds
        } else {
            0.0
        }
    }
}

#[derive(Deserialize)]
struct LoginEnabled {
    #[serde(rename = "loginEnabled")]
    login_enabled: bool,
}

impl Wft {
    /// Fetches the app version and feature list.
    pub async fn app_info(&self) -> Result<AppInfo> {
        Self::get_json(&self.client, self.url(&["api", "get-app-info"])?).await
    }

    /// Fetches whether the app requires a login.
    ///
    /// This client does not log in; servers that require it reject other requests.
    pub async fn login_enabled(&self) -> Result<bool> {
        let state: LoginEnabled =
            Self::get_json(&self.client, self.url(&["api", "login-enabled"])?).await?;
        Ok(state.login_enabled)
    }

    /// Fetches the Wi-Fi standard, band, and link speed.
    pub async fn wifi_status(&self) -> Result<WifiStatus> {
        Self::get_json(&self.client, self.url(&["api", "wifi-status"])?).await
    }

    /// Fetches the locations of the app's trash folders.
    pub async fn trash_paths(&self) -> Result<TrashPaths> {
        Self::get_json(&self.client, self.url(&["api", "get-trash-paths"])?).await
    }

    /// Fetches SD card and mount state.
    pub async fn storage_flags(&self) -> Result<StorageFlags> {
        Ok(StorageFlags {
            has_sd_card: self.flag("has-sd-card").await?,
            sd_card_read_only: self.flag("has-sd-card-read-only").await?,
            has_mounted_storage: self.flag("has-mounted-storage").await?,
            has_mounted_root_folder: self.flag("has-mounted-root-folder").await?,
        })
    }

    async fn flag(&self, endpoint: &str) -> Result<bool> {
        Self::get_json(&self.client, self.url(&["api", endpoint])?).await
    }

    /// Downloads the 5 MiB speed-test payload and times it.
    pub async fn speed_test(&self) -> Result<SpeedTest> {
        let url = self.url(&["api", "speed-test"])?;
        let start = Instant::now();
        let mut response = self.client.get(url.clone()).send().await?;
        let status = response.status();
        if !status.is_success() {
            let body = response.bytes().await?;
            return Err(http_status_error(&url, status, &body));
        }
        let mut bytes = 0;
        while let Some(chunk) = response.chunk().await? {
            bytes += chunk.len() as u64;
            if bytes > MAX_SPEED_TEST_BYTES {
                return Err(Error::UnexpectedResponse(format!(
                    "speed test exceeded {MAX_SPEED_TEST_BYTES} bytes"
                )));
            }
        }
        Ok(SpeedTest {
            bytes,
            elapsed: start.elapsed(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_decode_server_json() {
        let info: AppInfo = serde_json::from_str(
            r#"{"version":"4.1.2","versionCode":40102,"isPro":false,"features":["browser-zip-download"]}"#,
        )
        .unwrap();
        assert_eq!(info.version_code, 40102);
        assert_eq!(info.features, ["browser-zip-download"]);

        let wifi: WifiStatus = serde_json::from_str(
            r#"{"standard":"Wi-Fi 5 (802.11ac)","band":"5GHz","linkSpeedMbps":780,"isHotspot":false}"#,
        )
        .unwrap();
        assert_eq!(wifi.link_speed_mbps, 780);

        let trash: TrashPaths = serde_json::from_str(
            r#"{"Root":"\/storage\/emulated\/0\/.FileTransfer\/.Trash","SDCard":"\/.FileTransfer\/.Trash"}"#,
        )
        .unwrap();
        assert_eq!(trash.root, "/storage/emulated/0/.FileTransfer/.Trash");
        assert_eq!(trash.sd_card, "/.FileTransfer/.Trash");
    }

    #[test]
    fn throughput_handles_zero_duration() {
        let test = SpeedTest {
            bytes: 5 * 1024 * 1024,
            elapsed: Duration::from_secs(1),
        };
        assert_eq!(test.bytes_per_second(), 5.0 * 1024.0 * 1024.0);
        let zero = SpeedTest {
            elapsed: Duration::ZERO,
            ..test
        };
        assert_eq!(zero.bytes_per_second(), 0.0);
    }
}
