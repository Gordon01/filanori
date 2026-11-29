//! Safe WFT plugin operations, called by the backend adapter.

use crate::remote_path::{DevicePath, RemotePath};
use std::{
    collections::HashMap,
    fmt,
    fs::{self, OpenOptions},
    io::{self, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::runtime::Runtime;
use tracing::{error, info};
use wft::{DiscoveredServer, Error as WftError, Wft};
use wfx::Entry;

/// Display name of the plugin root in the host.
pub const ROOT_NAME: &str = "TotalDroid";
/// A filesystem operation or plugin initialization failure.
#[derive(Debug)]
pub enum Error {
    /// The remote file or directory does not exist.
    NotFound,
    /// The local target exists and overwriting was not requested.
    Exists,
    /// A remote WFT request failed.
    Read(WftError),
    /// Writing the local destination failed.
    Write(io::Error),
    /// Plugin setup, synchronization, or device connection failed.
    Plugin(String),
    /// A shared WFX operation status.
    Operation(wfx::FileError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("not found"),
            Self::Exists => f.write_str("already exists"),
            Self::Read(error) => error.fmt(f),
            Self::Write(error) => error.fmt(f),
            Self::Plugin(error) => f.write_str(error),
            Self::Operation(error) => error.fmt(f),
        }
    }
}

impl From<WftError> for Error {
    fn from(error: WftError) -> Self {
        match error {
            WftError::HttpStatus { status: 404, .. } => Self::NotFound,
            error => Self::Read(error),
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::AlreadyExists => Self::Exists,
            _ => Self::Write(error),
        }
    }
}

/// Acquires the shared plugin, runs a typed operation, and logs failures.
pub(crate) fn with_plugin<T>(
    operation: impl FnOnce(&Plugin) -> Result<T, Error>,
) -> Result<T, Error> {
    let plugin = (|| {
        let mut slot = plugin_slot()
            .lock()
            .map_err(|_| Error::Plugin("plugin state lock is poisoned".into()))?;
        if matches!(*slot, PluginSlot::Uninitialized) {
            *slot = PluginSlot::Ready(
                Plugin::new()
                    .map(Arc::new)
                    .map_err(|error| error.to_string()),
            );
        }
        match &*slot {
            PluginSlot::Ready(Ok(plugin)) => Ok(Arc::clone(plugin)),
            PluginSlot::Ready(Err(error)) => Err(Error::Plugin(error.clone())),
            PluginSlot::Finalized => Err(Error::Plugin("plugin has been finalized".into())),
            PluginSlot::Uninitialized => unreachable!(),
        }
    })();
    let result = plugin.and_then(|plugin| operation(&plugin));
    if let Err(error) = &result {
        tracing::error!(%error, "command failed");
    }
    result
}

enum PluginSlot {
    Uninitialized,
    Ready(Result<Arc<Plugin>, String>),
    Finalized,
}

fn plugin_slot() -> &'static Mutex<PluginSlot> {
    static PLUGIN: OnceLock<Mutex<PluginSlot>> = OnceLock::new();
    PLUGIN.get_or_init(|| Mutex::new(PluginSlot::Uninitialized))
}

/// Stops the discovery worker and releases runtime resources before unloading the plugin.
pub(crate) fn finalize() {
    let mut slot = match plugin_slot().lock() {
        Ok(slot) => slot,
        Err(error) => {
            eprintln!("android-wfx: plugin state lock is poisoned: {error}");
            error.into_inner()
        }
    };
    let plugin = match std::mem::replace(&mut *slot, PluginSlot::Finalized) {
        PluginSlot::Ready(Ok(plugin)) => Some(plugin),
        _ => None,
    };
    drop(slot);
    if let Some(mut plugin) = plugin {
        loop {
            match Arc::try_unwrap(plugin) {
                Ok(plugin) => {
                    plugin.stop_discovery();
                    break;
                }
                Err(shared) => {
                    plugin = shared;
                    thread::yield_now();
                }
            }
        }
    }
}

/// Shared runtime and lazily connected clients, keyed by device address.
pub(crate) struct Plugin {
    /// Executes WFT requests from synchronous host callbacks.
    runtime: Runtime,
    /// Successful connections reused by subsequent device operations.
    clients: Mutex<HashMap<SocketAddr, Arc<Wft>>>,
    /// Discovery snapshot, root-listing scope, and background worker.
    discovery: Arc<Mutex<DiscoveryState>>,
}

#[derive(Default)]
struct DiscoveryState {
    root_listing_depth: usize,
    running: bool,
    snapshot: Vec<DiscoveredServer>,
    worker: Option<JoinHandle<()>>,
}

impl Plugin {
    /// Lists the advertised device or a directory on a selected device.
    pub(crate) fn list(&self, path: &RemotePath) -> Result<Vec<Entry>, Error> {
        let _span = tracing::info_span!("find_first", path = %path).entered();
        match path {
            RemotePath::Root => Ok(self.root_entries()),

            RemotePath::Device(device) => self.list_device(device.address, &device.path),
        }
    }

    /// Records root-list status scopes; direct path existence probes are ignored.
    pub(crate) fn root_listing_status(&self, path: &str, start_end: i32) {
        if path != "/" {
            return;
        }
        let Ok(mut state) = self.discovery.lock() else {
            error!("discovery state lock is poisoned");
            return;
        };
        match start_end {
            wfx::abi::FS_STATUS_START => {
                state.root_listing_depth = state.root_listing_depth.saturating_add(1);
            }
            wfx::abi::FS_STATUS_END => {
                state.root_listing_depth = state.root_listing_depth.saturating_sub(1);
            }
            _ => {}
        }
    }

    /// Downloads a device file to a local path, replacing it only when requested.
    pub(crate) fn get(
        &self,
        remote: &DevicePath,
        local: &Path,
        overwrite: bool,
    ) -> Result<(), Error> {
        let _span = tracing::info_span!(
            "get_file",
            address = %remote.address,
            remote_path = %remote.path,
            local_path = %local.display(),
            overwrite
        )
        .entered();
        let client = self.client(remote.address)?;
        let root = &client.storages().selected_root().root_path;
        let remote_path = format!("{}/{}", root.trim_end_matches('/'), remote.path);
        let contents = {
            let _span = tracing::info_span!(
                "download",
                address = %remote.address,
                device_path = %remote_path
            )
            .entered();
            let contents = self
                .runtime
                .block_on(client.download_file(remote_path))?
                .bytes;
            info!(size = contents.len(), "downloaded WFT file");
            contents
        };
        if overwrite {
            fs::write(local, contents)?;
        } else {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(local)?
                .write_all(&contents)?;
        }
        Ok(())
    }

    /// Initializes logging and creates the runtime without contacting any device.
    fn new() -> Result<Self, Error> {
        if let Err(error) = Self::initialize_logging() {
            eprintln!("android-wfx: {error}");
            return Err(Error::Plugin(error));
        }
        let _span = tracing::info_span!("init").entered();
        let runtime = Runtime::new()
            .map_err(|error| Error::Plugin(format!("create Tokio runtime: {error}")))?;
        Ok(Self {
            runtime,
            clients: Mutex::new(HashMap::new()),
            discovery: Arc::new(Mutex::new(DiscoveryState::default())),
        })
    }

    fn root_entries(&self) -> Vec<Entry> {
        let mut old_worker = None;
        let should_start = match self.discovery.lock() {
            Ok(mut state) => {
                if state.root_listing_depth > 0 && !state.running {
                    state.running = true;
                    old_worker = state.worker.take();
                    true
                } else {
                    false
                }
            }
            Err(error) => {
                error!(%error, "discovery state lock is poisoned");
                false
            }
        };
        if should_start {
            if let Some(worker) = old_worker
                && let Err(error) = worker.join()
            {
                error!(?error, "previous discovery worker panicked");
            }
            self.start_discovery();
        }

        let mut servers = match self.discovery.lock() {
            Ok(state) => state
                .snapshot
                .iter()
                .map(|server| (server.address, Some(server.name.clone())))
                .collect::<std::collections::BTreeMap<_, _>>(),
            Err(error) => {
                error!(%error, "discovery state lock is poisoned");
                std::collections::BTreeMap::new()
            }
        };
        match self.clients.lock() {
            Ok(clients) => {
                for address in clients.keys() {
                    servers.entry(*address).or_insert(None);
                }
            }
            Err(error) => error!(%error, "device client cache lock is poisoned"),
        }
        servers
            .into_iter()
            .map(|(address, name)| Entry {
                name: name.map_or_else(
                    || crate::remote_path::device_name(&address),
                    |name| crate::remote_path::discovered_device_name(&name, &address),
                ),
                is_directory: true,
                size: 0,
                metadata: wfx::Metadata::default(),
            })
            .collect()
    }

    fn start_discovery(&self) {
        let state = Arc::clone(&self.discovery);
        let runtime = self.runtime.handle().clone();
        let worker = thread::Builder::new()
            .name("wft-discovery".into())
            .spawn(move || {
                let result = runtime.block_on(wft::discover(Duration::from_secs(2)));
                match state.lock() {
                    Ok(mut state) => {
                        match result {
                            Ok(servers) => {
                                info!(count = servers.len(), "WFT discovery completed");
                                state.snapshot = servers;
                            }
                            Err(error) => {
                                error!(%error, "WFT discovery failed; preserving previous results");
                            }
                        }
                        state.running = false;
                    }
                    Err(error) => error!(%error, "discovery state lock is poisoned"),
                }
            });
        match worker {
            Ok(worker) => match self.discovery.lock() {
                Ok(mut state) => state.worker = Some(worker),
                Err(error) => {
                    error!(%error, "discovery state lock is poisoned");
                    error.into_inner().worker = Some(worker);
                }
            },
            Err(error) => {
                error!(%error, "failed to start WFT discovery worker");
                let mut state = match self.discovery.lock() {
                    Ok(state) => state,
                    Err(error) => {
                        error!(%error, "discovery state lock is poisoned");
                        error.into_inner()
                    }
                };
                state.running = false;
            }
        }
    }

    fn stop_discovery(&self) {
        let mut state = match self.discovery.lock() {
            Ok(state) => state,
            Err(error) => {
                error!(%error, "discovery state lock is poisoned");
                error.into_inner()
            }
        };
        state.root_listing_depth = 0;
        let worker = state.worker.take();
        drop(state);
        if let Some(worker) = worker
            && let Err(error) = worker.join()
        {
            error!(?error, "WFT discovery worker panicked");
        }
    }

    /// Configures file logging once, caching success or the initialization error.
    fn initialize_logging() -> Result<(), String> {
        static LOGGING: OnceLock<Result<(), String>> = OnceLock::new();
        LOGGING
            .get_or_init(|| {
                let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?);
                let directory = home.join(if cfg!(target_os = "macos") {
                    "Library/Logs/fast-sync"
                } else {
                    ".local/state/fast-sync"
                });
                fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
                let file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(directory.join("plugin.log"))
                    .map_err(|error| error.to_string())?;
                tracing_subscriber::fmt()
                    .compact()
                    .with_ansi(false)
                    .with_writer(file)
                    .try_init()
                    .map_err(|error| error.to_string())
            })
            .clone()
    }

    /// Returns a cached client or connects once while holding the cache lock.
    fn client(&self, address: SocketAddr) -> Result<Arc<Wft>, Error> {
        let mut clients = self
            .clients
            .lock()
            .map_err(|_| Error::Plugin("device client cache lock is poisoned".into()))?;
        if let Some(client) = clients.get(&address) {
            return Ok(Arc::clone(client));
        }
        info!(%address, "connecting to WFT device");
        let client = self
            .runtime
            .block_on(Wft::new(address))
            .map_err(|error| Error::Plugin(format!("connect to WFT device {address}: {error}")))?;
        info!(%address, root = %client.storages().selected_root().root_path, "connected to WFT device");
        let client = Arc::new(client);
        clients.insert(address, Arc::clone(&client));
        Ok(client)
    }

    /// Lists a device-relative directory without rewriting the host path.
    fn list_device(&self, address: SocketAddr, path: &str) -> Result<Vec<Entry>, Error> {
        let client = self.client(address)?;
        let directory = self.runtime.block_on(client.directory(path))?;
        let entries: Vec<_> = directory
            .directories
            .into_iter()
            .rev()
            .map(|entry| (entry, true))
            .chain(
                directory
                    .files
                    .into_iter()
                    .rev()
                    .map(|entry| (entry, false)),
            )
            .map(|(entry, is_directory)| Entry {
                name: entry.name,
                is_directory,
                size: entry.size,
                metadata: wfx::Metadata::default(),
            })
            .collect();
        info!(%address, count = entries.len(), "listed WFT directory");
        Ok(entries)
    }
}
