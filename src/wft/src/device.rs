//! Device names in `/{device}/{path}` paths, shared by the WFX plugin and the CLI.

use crate::DEFAULT_PORT;
use std::net::{IpAddr, SocketAddr};

/// Parses `ip`, `ip:port`, or a discovered `name (ip[:port])` entry, ignoring the name.
pub fn device_address(device: &str) -> Option<SocketAddr> {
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

/// Formats an address as a device name, omitting the default WFT port.
pub fn device_name(address: &SocketAddr) -> String {
    if address.port() == DEFAULT_PORT {
        address.ip().to_string()
    } else {
        address.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_device_names() {
        let default = SocketAddr::from(([192, 168, 1, 5], DEFAULT_PORT));
        let custom = SocketAddr::from(([192, 168, 1, 5], 8080));
        assert_eq!(device_address("192.168.1.5"), Some(default));
        assert_eq!(device_address("192.168.1.5:8080"), Some(custom));
        assert_eq!(device_address("Phone (192.168.1.5)"), Some(default));
        assert_eq!(
            device_address("My (old) phone (192.168.1.5:8080)"),
            Some(custom)
        );
        assert_eq!(
            device_address("[::1]:8080"),
            Some("[::1]:8080".parse().unwrap())
        );
        assert_eq!(device_address("Users"), None);
        assert_eq!(device_address("Phone (192.168.1.5"), None);
        assert_eq!(device_name(&default), "192.168.1.5");
        assert_eq!(device_name(&custom), "192.168.1.5:8080");
    }
}
