use crate::Error;
use mdns_sd::{DaemonStatus, ScopedIp, ServiceDaemon, ServiceEvent};
use std::{
    collections::BTreeMap,
    fmt::Display,
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::{
    task::JoinSet,
    time::{Instant, timeout_at},
};
use tracing::{debug, info, warn};

const SERVICE_TYPE: &str = "_http._tcp.local.";
const MAX_CANDIDATES: usize = 8;
const MAX_VERIFICATION_TIME: Duration = Duration::from_millis(500);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);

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
    let candidates = browse(Instant::now() + (timeout - verification_timeout)).await?;
    verify(candidates, verification_timeout).await
}

/// Pings candidates concurrently and keeps one responsive address per name.
async fn verify(
    candidates: Vec<DiscoveredServer>,
    timeout: Duration,
) -> Result<Vec<DiscoveredServer>, Error> {
    let client = reqwest::Client::builder().timeout(timeout).build()?;
    let verifications: JoinSet<_> = candidates
        .into_iter()
        .map(|candidate| {
            let client = client.clone();
            async move {
                crate::ping(&client, candidate.address)
                    .await
                    .inspect_err(|error| {
                        info!(address = %candidate.address, %error, "discarding mDNS candidate");
                    })
                    .is_ok()
                    .then_some(candidate)
            }
        })
        .collect();
    let mut servers: Vec<_> = verifications
        .join_all()
        .await
        .into_iter()
        .flatten()
        .collect();
    // IPv4 addresses sort first, so deduplication keeps one when available.
    servers.sort();
    servers.dedup_by(|server, kept| server.name == kept.name);
    Ok(servers)
}

/// Collects WFT candidates until `deadline`, then stops the mDNS daemon.
async fn browse(deadline: Instant) -> Result<Vec<DiscoveredServer>, Error> {
    let daemon = ServiceDaemon::new().map_err(discovery_error)?;
    let candidates = collect_candidates(&daemon, deadline).await;
    shutdown(&daemon).await;
    candidates
}

async fn collect_candidates(
    daemon: &ServiceDaemon,
    deadline: Instant,
) -> Result<Vec<DiscoveredServer>, Error> {
    let receiver = daemon.browse(SERVICE_TYPE).map_err(discovery_error)?;
    let mut candidates = BTreeMap::new();
    let (mut found, mut resolved) = (0_usize, 0_usize);
    while let Ok(event) = timeout_at(deadline, receiver.recv_async()).await {
        let service = match event.map_err(discovery_error)? {
            ServiceEvent::ServiceFound(_, fullname) => {
                found += 1;
                debug!(%fullname, "mDNS service found");
                continue;
            }
            ServiceEvent::ServiceResolved(service) => service,
            _ => continue,
        };
        resolved += 1;
        let Some(name) = wft_instance_name(service.get_fullname()) else {
            debug!(
                fullname = service.get_fullname(),
                "ignoring non-WFT mDNS service"
            );
            continue;
        };
        for ip in service
            .get_addresses()
            .iter()
            .map(ScopedIp::to_ip_addr)
            .filter(usable_address)
        {
            if candidates.len() == MAX_CANDIDATES {
                break;
            }
            let address = SocketAddr::new(ip, service.get_port());
            candidates.entry(address).or_insert_with(|| name.clone());
        }
    }
    info!(
        found,
        resolved,
        candidates = candidates.len(),
        "mDNS browse finished"
    );
    Ok(candidates
        .into_iter()
        .map(|(address, name)| DiscoveredServer { name, address })
        .collect())
}

/// Stops the daemon; failures are logged because candidates are already collected.
async fn shutdown(daemon: &ServiceDaemon) {
    let status = match daemon.shutdown() {
        Ok(receiver) => tokio::time::timeout(SHUTDOWN_TIMEOUT, receiver.recv_async()).await,
        Err(error) => {
            warn!(%error, "failed to stop mDNS daemon");
            return;
        }
    };
    if !matches!(status, Ok(Ok(DaemonStatus::Shutdown))) {
        warn!(?status, "mDNS daemon did not confirm shutdown");
    }
}

fn discovery_error(error: impl Display) -> Error {
    Error::Discovery(error.to_string())
}

/// Returns the app name from an `http:<name>` instance if it is a safe path component.
fn wft_instance_name(fullname: &str) -> Option<String> {
    let instance = fullname.strip_suffix(SERVICE_TYPE)?.strip_suffix('.')?;
    let (prefix, name) = instance.split_at_checked(5)?;
    let name = name.trim();
    let valid = prefix.eq_ignore_ascii_case("http:")
        && !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\'])
        && !name.contains(char::is_control);
    valid.then(|| name.to_owned())
}

/// Rejects addresses that cannot be connected to without an interface scope.
fn usable_address(ip: &IpAddr) -> bool {
    !ip.is_unspecified()
        && !ip.is_multicast()
        && !matches!(ip, IpAddr::V6(address) if address.is_unicast_link_local())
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
        assert_eq!(
            wft_instance_name("HTTP: Phone ._http._tcp.local."),
            Some("Phone".into())
        );
        assert_eq!(wft_instance_name("other._http._tcp.local."), None);
        assert_eq!(wft_instance_name("http:._http._tcp.local."), None);
        assert_eq!(
            wft_instance_name("http:folder/name._http._tcp.local."),
            None
        );
    }

    #[test]
    fn filters_unusable_addresses() {
        assert!(usable_address(&Ipv4Addr::LOCALHOST.into()));
        assert!(usable_address(&Ipv6Addr::LOCALHOST.into()));
        assert!(!usable_address(&"fe80::1".parse().unwrap()));
        assert!(!usable_address(&Ipv6Addr::UNSPECIFIED.into()));
        assert!(!usable_address(&"224.0.0.251".parse().unwrap()));
    }
}
