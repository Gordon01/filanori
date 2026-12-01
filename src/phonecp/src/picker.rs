//! Interactive endpoint selection: background phone discovery, a device menu and a browser.

use std::{
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result};
use dialoguer::{Input, Select};
use indicatif::{HumanBytes, ProgressBar};
use tokio::sync::watch;
use wft::DiscoveredServer;

use crate::endpoint::{Endpoint, join, resolve_local, validate_name};

/// Time budget for one discovery run.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(3);
/// Extra wait after the first phone answers, so phones found together are listed together.
const FIRST_FOUND_GRACE: Duration = Duration::from_millis(300);

#[derive(Default)]
struct Found {
    servers: Vec<DiscoveredServer>,
    running: bool,
    error: Option<Arc<anyhow::Error>>,
}

impl Found {
    /// Drops servers at the `exclude` IP and other addresses advertised under the same name.
    fn visible_servers(&self, exclude: Option<IpAddr>) -> Vec<DiscoveredServer> {
        let excluded: Vec<_> = self
            .servers
            .iter()
            .filter(|server| Some(server.address.ip()) == exclude)
            .map(|server| server.name.as_str())
            .collect();
        self.servers
            .iter()
            .filter(|server| {
                Some(server.address.ip()) != exclude && !excluded.contains(&server.name.as_str())
            })
            .cloned()
            .collect()
    }
}

/// Phone discovery running in the background while the user is prompted.
pub struct Picker {
    state: watch::Sender<Found>,
    verbose: bool,
}

impl Picker {
    pub fn start(verbose: bool) -> Self {
        let picker = Self {
            state: watch::Sender::new(Found::default()),
            verbose,
        };
        picker.restart();
        picker
    }

    /// Starts a new run with an empty list unless one is already running.
    fn restart(&self) {
        let started = self.state.send_if_modified(|found| {
            if found.running {
                return false;
            }
            *found = Found {
                running: true,
                ..Found::default()
            };
            true
        });
        if !started {
            return;
        }
        let state = self.state.clone();
        tokio::spawn(async move {
            let result = wft::discover_each(DISCOVERY_TIMEOUT, |server| {
                state.send_if_modified(|found| wft::merge_discovered(&mut found.servers, server));
            })
            .await;
            state.send_modify(|found| {
                found.running = false;
                found.error = result.err().map(|error| {
                    Arc::new(anyhow::Error::new(error).context("Phone discovery failed"))
                });
            });
        });
    }

    /// Shows a spinner until discovery ends or, unless `complete`, shortly after a phone answers.
    async fn wait(&self, complete: bool) {
        let spinner = ProgressBar::new_spinner();
        spinner.enable_steady_tick(Duration::from_millis(100));
        let mut receiver = self.state.subscribe();
        let mut ready = |found: &Found| {
            spinner.set_message(format!(
                "Searching for phones: {} found",
                found.servers.len()
            ));
            !found.running || (!complete && !found.servers.is_empty())
        };
        // The sender lives in `self`, so the channel cannot close.
        let _ = receiver.wait_for(&mut ready).await;
        if !complete {
            let _ =
                tokio::time::timeout(FIRST_FOUND_GRACE, receiver.wait_for(|found| !found.running))
                    .await;
        }
        spinner.finish_and_clear();
    }

    /// Asks for a phone among discovered ones or an address typed by the user.
    pub async fn pick_phone(&self) -> Result<SocketAddr> {
        loop {
            match self.pick_device("Phone", false, None).await? {
                Device::Phone(address) => return Ok(address),
                Device::Typed(value) => match wft::device_address(value.trim_matches('/')) {
                    Some(address) => return Ok(address),
                    None => eprintln!("Not a phone address: {value}"),
                },
                Device::Local => unreachable!("local option is hidden"),
            }
        }
    }

    /// Asks for a device, then browses it for a directory or, for a source, a file.
    ///
    /// The `source` phone is left out of the device menu, including after a new search.
    pub async fn pick_endpoint(
        &self,
        role: Role,
        storage: Option<String>,
        source: Option<&Endpoint>,
    ) -> Result<Endpoint> {
        let exclude = match source {
            Some(Endpoint::Phone { address, .. }) => Some(address.ip()),
            _ => None,
        };
        loop {
            let picked = match self.pick_device(role.label(), true, exclude).await? {
                Device::Phone(address) => self.browse_phone(address, storage.clone(), role).await,
                Device::Local => {
                    let start = std::env::current_dir().context("Cannot read current directory")?;
                    blocking(|| self.browse_local(start, role))
                }
                Device::Typed(value) => match wft::device_address(value.trim_matches('/')) {
                    Some(address) => self.browse_phone(address, storage.clone(), role).await,
                    None => Endpoint::parse(&value, storage.clone()).map(Some),
                },
            };
            match picked {
                Ok(Some(endpoint)) => return Ok(endpoint),
                Ok(None) => {}
                Err(error) => crate::print_error(&error, self.verbose),
            }
        }
    }

    async fn pick_device(
        &self,
        label: &str,
        local: bool,
        exclude: Option<IpAddr>,
    ) -> Result<Device> {
        if self.state.borrow().running {
            self.wait(false).await;
        }
        loop {
            let (servers, running, error) = {
                let found = self.state.borrow();
                (
                    found.visible_servers(exclude),
                    found.running,
                    found.error.clone(),
                )
            };
            if let Some(error) = error {
                crate::print_error(&error, self.verbose);
            }
            let mut items: Vec<_> = servers
                .iter()
                .map(|server| format!("{} ({})", server.name, wft::device_name(&server.address)))
                .collect();
            if local {
                items.push("Local directory".to_owned());
            }
            items.push("Type a path or address…".to_owned());
            items.push(
                if running {
                    "Refresh list"
                } else {
                    "Search again"
                }
                .to_owned(),
            );
            let prompt = format!("{label}: choose a device ({} phones found)", servers.len());
            let choice = blocking(|| {
                Select::new()
                    .with_prompt(prompt)
                    .items(&items)
                    .interact_opt()
            })
            .context("Cannot read device choice")?
            .ok_or_else(|| anyhow::anyhow!("Cancelled"))?;
            let extra = choice.checked_sub(servers.len());
            return Ok(match (extra, local) {
                (None, _) => Device::Phone(servers[choice].address),
                (Some(0), true) => Device::Local,
                (Some(1), true) | (Some(0), false) => {
                    let typed = blocking(|| {
                        Input::<String>::new()
                            .with_prompt(if local {
                                "Path (/phone-ip/dir or local path) or phone address"
                            } else {
                                "Phone address (IP or IP:port)"
                            })
                            .interact_text()
                    })
                    .context("Cannot read path or address")?;
                    Device::Typed(typed)
                }
                _ => {
                    self.restart();
                    self.wait(true).await;
                    continue;
                }
            });
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Role {
    Source,
    Destination,
}

impl Role {
    fn label(self) -> &'static str {
        match self {
            Self::Source => "Source",
            Self::Destination => "Destination",
        }
    }
}

enum Device {
    Phone(SocketAddr),
    Local,
    Typed(String),
}

struct Listing {
    directories: Vec<String>,
    files: Vec<(String, u64)>,
}

enum Step {
    Use,
    Up,
    Create(String),
    Enter(String),
    File(String),
}

impl Listing {
    /// Shows one browser menu; `None` means going back to the device menu.
    fn browse_menu(&self, location: &str, at_root: bool, role: Role) -> Result<Option<Step>> {
        let mut steps = vec![(
            match role {
                Role::Source => "[Copy this directory]",
                Role::Destination => "[Copy into this directory]",
            }
            .to_owned(),
            Step::Use,
        )];
        if !at_root {
            steps.push(("..".to_owned(), Step::Up));
        }
        if role == Role::Destination {
            steps.push(("[New directory…]".to_owned(), Step::Create(String::new())));
        }
        for name in &self.directories {
            steps.push((format!("{name}/"), Step::Enter(name.clone())));
        }
        if role == Role::Source {
            for (name, size) in &self.files {
                steps.push((
                    format!("{name}  ({})", HumanBytes(*size)),
                    Step::File(name.clone()),
                ));
            }
        }
        let labels: Vec<_> = steps.iter().map(|(label, _)| label.as_str()).collect();
        let Some(choice) = Select::new()
            .with_prompt(format!("{}: {location} (Esc: back)", role.label()))
            .items(&labels)
            .default(0)
            .max_length(20)
            .interact_opt()
            .context("Cannot read directory choice")?
        else {
            return Ok(None);
        };
        Ok(Some(match steps.swap_remove(choice).1 {
            Step::Create(_) => {
                let name: String = Input::new()
                    .with_prompt("New directory name")
                    .validate_with(|name: &String| validate_name(name).map_err(|e| e.to_string()))
                    .interact_text()
                    .context("Cannot read directory name")?;
                Step::Create(name)
            }
            step => step,
        }))
    }

    fn from_local_dir(directory: &Path) -> std::io::Result<Self> {
        let mut listing = Self {
            directories: Vec::new(),
            files: Vec::new(),
        };
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let (Ok(name), Ok(metadata)) =
                (entry.file_name().into_string(), entry.path().metadata())
            else {
                continue;
            };
            if metadata.is_dir() {
                listing.directories.push(name);
            } else if metadata.is_file() {
                listing.files.push((name, metadata.len()));
            }
        }
        listing.directories.sort();
        listing.files.sort();
        Ok(listing)
    }
}

impl Picker {
    async fn browse_phone(
        &self,
        address: SocketAddr,
        storage: Option<String>,
        role: Role,
    ) -> Result<Option<Endpoint>> {
        let endpoint = |directory: String| Endpoint::Phone {
            address,
            storage: storage.clone(),
            directory,
        };
        let connection = endpoint(String::new()).connect().await?;
        let mut directory = String::new();
        loop {
            let listing = match connection.list(&directory).await {
                Ok(items) => {
                    let (directories, files): (Vec<_>, Vec<_>) =
                        items.into_iter().partition(|item| item.directory);
                    Listing {
                        directories: directories.into_iter().map(|item| item.name).collect(),
                        files: files
                            .into_iter()
                            .map(|item| (item.name, item.size))
                            .collect(),
                    }
                }
                Err(error) => {
                    crate::print_error(&error, self.verbose);
                    Listing {
                        directories: Vec::new(),
                        files: Vec::new(),
                    }
                }
            };
            let location = endpoint(directory.clone()).to_string();
            let Some(step) =
                blocking(|| listing.browse_menu(&location, directory.is_empty(), role))?
            else {
                return Ok(None);
            };
            match step {
                Step::Use => return Ok(Some(endpoint(directory))),
                Step::Up => {
                    directory = directory
                        .rsplit_once('/')
                        .map_or_else(String::new, |(parent, _)| parent.to_owned());
                }
                Step::Enter(name) => directory = join(&directory, &name),
                Step::Create(name) | Step::File(name) => {
                    return Ok(Some(endpoint(join(&directory, &name))));
                }
            }
        }
    }

    fn browse_local(&self, start: PathBuf, role: Role) -> Result<Option<Endpoint>> {
        let mut directory = start;
        loop {
            let listing = Listing::from_local_dir(&directory).unwrap_or_else(|error| {
                let error = anyhow::Error::new(error)
                    .context(format!("Cannot list {}", directory.display()));
                crate::print_error(&error, self.verbose);
                Listing {
                    directories: Vec::new(),
                    files: Vec::new(),
                }
            });
            let location = directory.display().to_string();
            let at_root = directory.parent().is_none();
            let Some(step) = listing.browse_menu(&location, at_root, role)? else {
                return Ok(None);
            };
            let path = match step {
                Step::Use => directory,
                Step::Up => {
                    directory.pop();
                    continue;
                }
                Step::Enter(name) => {
                    directory.push(name);
                    continue;
                }
                Step::Create(name) | Step::File(name) => directory.join(name),
            };
            return Ok(Some(Endpoint::Local(resolve_local(&path)?)));
        }
    }
}

/// Runs a blocking terminal dialog without stalling other runtime tasks.
fn blocking<T>(dialog: impl FnOnce() -> T) -> T {
    tokio::task::block_in_place(dialog)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_phone_is_hidden_by_address_and_name() {
        let server = |name: &str, address: &str| DiscoveredServer {
            name: name.to_owned(),
            address: address.parse().unwrap(),
        };
        let servers = [
            server("a", "192.168.1.2:1234"),
            server("a", "[fd00::2]:1234"),
            server("b", "192.168.1.3:1234"),
        ];
        let found = Found {
            servers: servers.to_vec(),
            ..Found::default()
        };
        let ip = "192.168.1.2".parse().ok();
        assert_eq!(found.visible_servers(ip), [server("b", "192.168.1.3:1234")]);
        assert_eq!(found.visible_servers(None).len(), 3);
    }
}
