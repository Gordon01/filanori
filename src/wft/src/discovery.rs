use crate::Error;
use mdns_sd::{DaemonStatus, ScopedIp, ServiceDaemon, ServiceEvent};
use std::{
    collections::BTreeSet,
    fmt::Display,
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::{
    task::JoinSet,
    time::{Instant, timeout_at},
};
use tracing::{debug, error, info, warn};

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
    let mut servers = Vec::new();
    discover_each(timeout, |server| {
        merge_discovered(&mut servers, server);
    })
    .await?;
    Ok(servers)
}

/// Like [`discover`], but calls `on_found` with each server as soon as it answers.
///
/// Candidates are verified while browsing continues. A name advertised on several
/// addresses may be reported more than once; [`merge_discovered`] keeps one of them.
pub async fn discover_each(
    timeout: Duration,
    mut on_found: impl FnMut(DiscoveredServer),
) -> Result<(), Error> {
    let verification_timeout = MAX_VERIFICATION_TIME.min(timeout / 2);
    let deadline = Instant::now() + (timeout - verification_timeout);
    let mut verifications = Verifications::new(verification_timeout)?;
    let daemon = ServiceDaemon::new().map_err(discovery_error)?;
    let browsed = browse(&daemon, deadline, &mut verifications, &mut on_found).await;
    if browsed.is_err() {
        verifications.tasks.abort_all();
    }
    let drain = async {
        while let Some(server) = verifications.next().await {
            server.map(&mut on_found);
        }
    };
    tokio::join!(shutdown(&daemon), drain);
    browsed
}

/// Adds `server` to a list sorted by name, keeping one address per name and preferring IPv4.
///
/// Returns whether the list changed.
pub fn merge_discovered(servers: &mut Vec<DiscoveredServer>, server: DiscoveredServer) -> bool {
    match servers.binary_search_by(|kept| kept.name.cmp(&server.name)) {
        // IPv4 addresses sort first.
        Ok(index) if server < servers[index] => servers[index] = server,
        Ok(_) => return false,
        Err(index) => servers.insert(index, server),
    }
    true
}

/// Concurrent `/api/ping` checks of discovered candidates.
struct Verifications {
    client: reqwest::Client,
    tasks: JoinSet<Option<DiscoveredServer>>,
}

impl Verifications {
    fn new(timeout: Duration) -> Result<Self, Error> {
        Ok(Self {
            client: reqwest::Client::builder().timeout(timeout).build()?,
            tasks: JoinSet::new(),
        })
    }

    fn start(&mut self, candidate: DiscoveredServer) {
        let client = self.client.clone();
        self.tasks.spawn(async move {
            crate::ping(&client, candidate.address)
                .await
                .inspect_err(|error| {
                    info!(address = %candidate.address, %error, "discarding mDNS candidate");
                })
                .is_ok()
                .then_some(candidate)
        });
    }

    /// Waits for the next finished check: `None` once all are done, `Some(None)` on failure.
    async fn next(&mut self) -> Option<Option<DiscoveredServer>> {
        let result = self.tasks.join_next().await?;
        Some(
            result
                .inspect_err(|error| error!(%error, "discovery verification task failed"))
                .ok()
                .flatten(),
        )
    }
}

/// Browses until `deadline`, starting a check for each new candidate and reporting verified ones.
async fn browse(
    daemon: &ServiceDaemon,
    deadline: Instant,
    verifications: &mut Verifications,
    on_found: &mut impl FnMut(DiscoveredServer),
) -> Result<(), Error> {
    let receiver = daemon.browse(SERVICE_TYPE).map_err(discovery_error)?;
    let mut candidates = BTreeSet::new();
    let (mut found, mut resolved) = (0_usize, 0_usize);
    loop {
        let event = tokio::select! {
            event = timeout_at(deadline, receiver.recv_async()) => match event {
                Ok(event) => event.map_err(discovery_error)?,
                Err(_) => break,
            },
            Some(server) = verifications.next() => {
                server.map(&mut *on_found);
                continue;
            }
        };
        let service = match event {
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
        let mut addresses: Vec<_> = service
            .get_addresses()
            .iter()
            .map(ScopedIp::to_ip_addr)
            .filter(usable_address)
            .collect();
        // Check IPv4 addresses first, so they are usually reported first.
        addresses.sort();
        for ip in addresses {
            if candidates.len() == MAX_CANDIDATES {
                break;
            }
            let address = SocketAddr::new(ip, service.get_port());
            if candidates.insert(address) {
                verifications.start(DiscoveredServer {
                    name: name.clone(),
                    address,
                });
            }
        }
    }
    info!(
        found,
        resolved,
        candidates = candidates.len(),
        "mDNS browse finished"
    );
    Ok(())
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

        let mut verifications = Verifications::new(Duration::from_millis(300)).unwrap();
        for server in [
            candidate("phone", ipv6),
            candidate("stale", unresponsive.local_addr().unwrap()),
            candidate("phone", ipv4),
        ] {
            verifications.start(server);
        }
        let mut servers = Vec::new();
        while let Some(server) = verifications.next().await {
            if let Some(server) = server {
                merge_discovered(&mut servers, server);
            }
        }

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
