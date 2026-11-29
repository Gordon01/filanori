//! WFX paths with device addresses and storage-relative device paths.

use std::{
    fmt,
    net::{IpAddr, SocketAddr},
    str::FromStr,
};

/// WFT port used when a device name contains only an IP address.
pub const DEFAULT_PORT: u16 = 1234;

/// A listing target: the plugin root or a path on a device.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RemotePath {
    /// The plugin directory containing device entries.
    Root,
    /// A directory on the addressed device.
    Device(DevicePath),
}

/// A device address and its unmodified WFX-relative path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DevicePath {
    /// Numeric device address, including the WFT port.
    pub address: SocketAddr,
    /// Slash-separated path preserved exactly as supplied by Double Commander.
    pub path: String,
}

/// A remote name that does not follow the supported WFX syntax.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InvalidPath(String);

/// Reports the rejected remote name.
impl fmt::Display for InvalidPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid WFX path {:?}", self.0)
    }
}

impl std::error::Error for InvalidPath {}

/// Recognizes the plugin root or delegates to device-path validation.
impl FromStr for RemotePath {
    type Err = InvalidPath;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "/" => Ok(Self::Root),
            _ => value.parse().map(Self::Device),
        }
    }
}

/// Splits a slash-prefixed device name from its unmodified relative path.
impl FromStr for DevicePath {
    type Err = InvalidPath;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidPath(value.to_owned());
        let path = value.strip_prefix('/').ok_or_else(invalid)?;
        let (device, path) = path.split_once('/').unwrap_or((path, ""));
        let address = device_address(device).ok_or_else(invalid)?;
        Ok(Self {
            address,
            path: path.to_owned(),
        })
    }
}

/// Parses a numeric device name or the address in a `name (address)` entry.
fn device_address(device: &str) -> Option<SocketAddr> {
    let address = match device.rsplit_once(" (") {
        Some((_, address)) => address.strip_suffix(')')?,
        None => device,
    };
    address
        .parse::<SocketAddr>()
        .or_else(|_| {
            address
                .parse::<IpAddr>()
                .map(|ip| SocketAddr::new(ip, DEFAULT_PORT))
        })
        .ok()
}

impl DevicePath {
    /// Parses a file name, rejecting plugin/device roots and trailing slashes.
    pub fn parse_file(value: &str) -> Result<Self, InvalidPath> {
        let remote: Self = value.parse()?;
        if remote.path.is_empty() || value.ends_with('/') {
            return Err(InvalidPath(value.to_owned()));
        }
        Ok(remote)
    }

    /// Parses a file or directory below the device root, ignoring trailing slashes.
    pub fn parse_entry(value: &str) -> Result<Self, InvalidPath> {
        let mut remote: Self = value.parse()?;
        remote
            .path
            .truncate(remote.path.trim_end_matches('/').len());
        if remote.path.is_empty() {
            return Err(InvalidPath(value.to_owned()));
        }
        Ok(remote)
    }

    /// Splits the path into its parent directory and final name.
    pub fn split_name(&self) -> (&str, &str) {
        self.path.rsplit_once('/').unwrap_or(("", &self.path))
    }
}

/// Formats a device entry name, omitting the default WFT port.
pub fn device_name(address: &SocketAddr) -> String {
    if address.port() == DEFAULT_PORT {
        address.ip().to_string()
    } else {
        address.to_string()
    }
}

/// Formats a discovered device name with its address.
pub fn discovered_device_name(name: &str, address: &SocketAddr) -> String {
    format!("{name} ({})", device_name(address))
}

/// Formats a WFX name while preserving its device-relative path.
impl fmt::Display for RemotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Root => f.write_str("/"),
            Self::Device(DevicePath { address, path }) => {
                write!(f, "/{}", device_name(address))?;
                if !path.is_empty() {
                    write!(f, "/{path}")?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_names_parse_to_their_numeric_addresses() {
        let device: DevicePath = "/filetransfer56 (192.168.1.2)/DCIM/".parse().unwrap();
        assert_eq!(device.address, "192.168.1.2:1234".parse().unwrap());
        assert_eq!(device.path, "DCIM/");
        assert_eq!(
            discovered_device_name("filetransfer56", &device.address),
            "filetransfer56 (192.168.1.2)"
        );

        let custom_port: DevicePath = "/phone (192.168.1.2:8080)/DCIM".parse().unwrap();
        assert_eq!(custom_port.address, "192.168.1.2:8080".parse().unwrap());
    }

    #[test]
    fn direct_numeric_names_remain_supported() {
        let device: DevicePath = "/192.168.1.2/DCIM".parse().unwrap();
        assert_eq!(device.address, "192.168.1.2:1234".parse().unwrap());
        assert_eq!(device.path, "DCIM");
    }

    #[test]
    fn entries_ignore_trailing_slashes_but_not_the_device_root() {
        let entry = DevicePath::parse_entry("/192.168.1.2/Download/new/").unwrap();
        assert_eq!(entry.path, "Download/new");
        assert_eq!(entry.split_name(), ("Download", "new"));
        assert_eq!(
            DevicePath::parse_entry("/192.168.1.2/a")
                .unwrap()
                .split_name(),
            ("", "a")
        );
        for root in ["/192.168.1.2", "/192.168.1.2/", "/", "relative"] {
            assert!(DevicePath::parse_entry(root).is_err(), "{root:?}");
        }
    }
}
