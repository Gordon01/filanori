use crate::Error;
use mdns_sd::{DaemonStatus, ServiceDaemon, ServiceEvent};
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};
use tokio::task::JoinSet;
use tracing::debug;

const SERVICE_TYPE: &str = "_http._tcp.local.";
const MAX_CANDIDATES: usize = 8;
const MAX_VERIFICATION_TIME: Duration = Duration::from_millis(500);

/// A WFT server found on the local network, ordered by name, then address.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct DiscoveredServer {
    /// Name advertised by the WFT app.
    pub name: String,
    /// Address and port advertised by the server.
    pub address: SocketAddr,
}

/// Browses for WFT servers and verifies each candidate using `/api/ping`.
///
/// Up to 500 ms of `timeout`, or half of a shorter one, is reserved for
/// verification; browsing uses the rest. Candidates that do not answer within
/// that budget are skipped. Each advertised name yields one server, preferring
/// an IPv4 address, and results are sorted by name.
pub async fn discover(timeout: Duration) -> Result<Vec<DiscoveredServer>, Error> {
    let verification_timeout = MAX_VERIFICATION_TIME.min(timeout / 2);
    let browse_deadline = Instant::now() + (timeout - verification_timeout);
    let candidates = tokio::task::spawn_blocking(move || browse(browse_deadline))
        .await
        .map_err(|error| Error::Discovery(error.to_string()))??;
    verify(candidates, verification_timeout).await
}

/// Pings candidates concurrently and keeps one responsive address per name.
async fn verify(
    candidates: Vec<DiscoveredServer>,
    timeout: Duration,
) -> Result<Vec<DiscoveredServer>, Error> {
    let client = reqwest::Client::builder().timeout(timeout).build()?;
    let mut verifications = JoinSet::new();
    for candidate in candidates {
        let client = client.clone();
        verifications.spawn(async move {
            match crate::ping(&client, candidate.address).await {
                Ok(()) => Some(candidate),
                Err(error) => {
                    debug!(address = %candidate.address, %error, "discarding mDNS candidate");
                    None
                }
            }
        });
    }
    let mut servers = Vec::new();
    while let Some(result) = verifications.join_next().await {
        servers.extend(result.map_err(|error| Error::Discovery(error.to_string()))?);
    }
    // IPv4 addresses sort first, so deduplication keeps one when available.
    servers.sort();
    servers.dedup_by(|server, kept| server.name == kept.name);
    Ok(servers)
}

fn browse(deadline: Instant) -> Result<Vec<DiscoveredServer>, Error> {
    let daemon = ServiceDaemon::new().map_err(|error| Error::Discovery(error.to_string()))?;
    let browse_result = (|| {
        let receiver = daemon
            .browse(SERVICE_TYPE)
            .map_err(|error| Error::Discovery(error.to_string()))?;
        let mut candidates = BTreeMap::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match receiver.recv_timeout(remaining) {
                Ok(ServiceEvent::ServiceResolved(service)) => {
                    let Some(name) = wft_instance_name(service.get_fullname()) else {
                        continue;
                    };
                    for ip in service.get_addresses() {
                        if usable_address(ip) {
                            let address = SocketAddr::new(*ip, service.get_port());
                            if candidates.contains_key(&address)
                                || candidates.len() < MAX_CANDIDATES
                            {
                                candidates.entry(address).or_insert_with(|| name.clone());
                            }
                        }
                    }
                }
                Ok(_) => {}
                Err(_error) if Instant::now() >= deadline => break,
                Err(error) => return Err(Error::Discovery(error.to_string())),
            }
        }
        Ok(candidates
            .into_iter()
            .map(|(address, name)| DiscoveredServer { address, name })
            .collect())
    })();

    let shutdown_result = daemon
        .shutdown()
        .map_err(|error| Error::Discovery(error.to_string()))
        .and_then(|receiver| {
            receiver
                .recv_timeout(Duration::from_secs(1))
                .map_err(|error| Error::Discovery(error.to_string()))
        });
    match (browse_result, shutdown_result) {
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
        (Ok(servers), Ok(DaemonStatus::Shutdown)) => Ok(servers),
        (Ok(_), Ok(status)) => Err(Error::Discovery(format!(
            "mDNS daemon stopped with unexpected status {status:?}"
        ))),
    }
}

fn wft_instance_name(fullname: &str) -> Option<String> {
    let (instance, service) = fullname.split_once("._http._tcp.local.")?;
    if !service.is_empty() || !instance.to_ascii_lowercase().starts_with("http:") {
        return None;
    }
    let name = instance.get(5..)?.trim();
    if name.is_empty()
        || matches!(name, "." | "..")
        || name
            .chars()
            .any(|character| character == '/' || character == '\\' || character.is_control())
    {
        return None;
    }
    Some(name.to_owned())
}

fn usable_address(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(address) => !address.is_unspecified() && !address.is_multicast(),
        IpAddr::V6(address) => {
            !address.is_unspecified()
                && !address.is_multicast()
                && !address.is_loopback()
                && !address.is_unicast_link_local()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, Ipv6Addr, TcpListener},
        thread,
    };

    fn pong_server(ip: IpAddr) -> SocketAddr {
        let listener = TcpListener::bind((ip, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.read(&mut [0; 1024]);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\npong",
                );
            }
        });
        address
    }

    #[tokio::test]
    async fn verification_skips_unresponsive_candidates_and_prefers_ipv4() {
        let ipv4 = pong_server(Ipv4Addr::LOCALHOST.into());
        let ipv6 = pong_server(Ipv6Addr::LOCALHOST.into());
        let unresponsive = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let candidate = |name: &str, address| DiscoveredServer {
            name: name.into(),
            address,
        };
        let started = Instant::now();

        let servers = verify(
            vec![
                candidate("phone", ipv6),
                candidate("stale", unresponsive.local_addr().unwrap()),
                candidate("phone", ipv4),
            ],
            Duration::from_millis(300),
        )
        .await
        .unwrap();

        assert_eq!(servers, [candidate("phone", ipv4)]);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn recognizes_wft_instance_names() {
        assert_eq!(
            wft_instance_name("http:filetransfer56._http._tcp.local."),
            Some("filetransfer56".into())
        );
        assert_eq!(wft_instance_name("other._http._tcp.local."), None);
        assert_eq!(wft_instance_name("http:._http._tcp.local."), None);
        assert_eq!(
            wft_instance_name("http:folder/name._http._tcp.local."),
            None
        );
    }

    #[test]
    fn filters_unusable_ipv6_addresses() {
        assert!(!usable_address(&IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(!usable_address(&IpAddr::V6("fe80::1".parse().unwrap())));
        assert!(usable_address(&IpAddr::V4(Ipv4Addr::LOCALHOST)));
    }
}
