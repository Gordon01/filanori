//! Safe WFT plugin operations, called by the backend adapter.

mod transfer;

use crate::remote_path::{DevicePath, RemotePath, device_name, discovered_device_name};
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    fs::{self, OpenOptions},
    io, mem,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, UNIX_EPOCH},
};
use tokio::runtime::Runtime;
use tracing::{error, info};
use wft::{DiscoveredServer, Error as WftError, Overwrite, Stat, Wft};
use wfx::{Entry, FileError, HostCallbacks, Metadata, abi::FileTime};

/// Display name of the plugin root in the host.
pub const ROOT_NAME: &str = "Filanori";
/// Time budget for one background device discovery.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(2);
/// Extra wait for the discovery worker to stop its mDNS daemon.
const DISCOVERY_WAIT_SLACK: Duration = Duration::from_secs(1);
/// Interval between checks of a discovery the host listing waits for.
const DISCOVERY_POLL_INTERVAL: Duration = Duration::from_millis(50);
/// A filesystem operation or plugin initialization failure.
#[derive(Debug)]
pub enum Error {
    /// The source file or directory does not exist.
    NotFound,
    /// The target exists and overwriting was not requested.
    Exists,
    /// Reading from the device failed.
    Read(WftError),
    /// Modifying the device failed.
    Modify(WftError),
    /// Writing the local destination failed.
    Write(io::Error),
    /// Reading the local source failed.
    LocalRead(io::Error),
    /// Plugin setup, synchronization, or device connection failed.
    Plugin(String),
    /// A shared WFX operation status.
    Operation(FileError),
}

impl Error {
    /// Classifies a failure of a request that modifies the device.
    fn modify(error: WftError) -> Self {
        match Self::from(error) {
            Self::Read(error) => Self::Modify(error),
            other => other,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("not found"),
            Self::Exists => f.write_str("already exists"),
            Self::Read(error) | Self::Modify(error) => error.fmt(f),
            Self::Write(error) | Self::LocalRead(error) => error.fmt(f),
            Self::Plugin(error) => f.write_str(error),
            Self::Operation(error) => error.fmt(f),
        }
    }
}

impl From<WftError> for Error {
    fn from(error: WftError) -> Self {
        match error {
            WftError::HttpStatus { status: 404, .. } | WftError::NotFound(_) => Self::NotFound,
            WftError::AlreadyExists(_) => Self::Exists,
            WftError::Cancelled => Self::Operation(FileError::Aborted),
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
///
/// The operation holds a read lock, so [`finalize`] waits for it to return.
pub(crate) fn with_plugin<T>(
    operation: impl FnOnce(&Plugin) -> Result<T, Error>,
) -> Result<T, Error> {
    let result = plugin_slot().plugin().and_then(operation);
    if let Err(error) = &result {
        error!(%error, "command failed");
    }
    result
}

/// Returns a read guard for the plugin slot, creating the plugin on first use.
fn plugin_slot() -> RwLockReadGuard<'static, PluginSlot> {
    let slot = PLUGIN.read().unwrap_or_else(PoisonError::into_inner);
    if !matches!(*slot, PluginSlot::Uninitialized) {
        return slot;
    }
    drop(slot);
    let mut slot = PLUGIN.write().unwrap_or_else(PoisonError::into_inner);
    if matches!(*slot, PluginSlot::Uninitialized) {
        *slot = PluginSlot::Ready(
            Plugin::new()
                .map(Box::new)
                .map_err(|error| error.to_string()),
        );
    }
    RwLockWriteGuard::downgrade(slot)
}

static PLUGIN: RwLock<PluginSlot> = RwLock::new(PluginSlot::Uninitialized);

enum PluginSlot {
    Uninitialized,
    Ready(Result<Box<Plugin>, String>),
    Finalized,
}

impl PluginSlot {
    fn plugin(&self) -> Result<&Plugin, Error> {
        match self {
            Self::Ready(Ok(plugin)) => Ok(plugin),
            Self::Ready(Err(error)) => Err(Error::Plugin(error.clone())),
            Self::Uninitialized => Err(Error::Plugin("plugin is not initialized".into())),
            Self::Finalized => Err(Error::Plugin("plugin has been finalized".into())),
        }
    }
}

/// Formats an error with its sources, which carry the OS reason for network failures.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(error) = source {
        message.push_str(": ");
        message.push_str(&error.to_string());
        source = error.source();
    }
    message
}

/// Locks a mutex, recovering the data if a previous holder panicked.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Waits for in-flight operations, then stops discovery and the runtime before unload.
pub(crate) fn finalize() {
    let slot = mem::replace(
        &mut *PLUGIN.write().unwrap_or_else(PoisonError::into_inner),
        PluginSlot::Finalized,
    );
    // Dropping the plugin after releasing the lock joins its discovery worker.
    drop(slot);
}

/// Shared runtime and lazily connected clients, keyed by device address.
pub(crate) struct Plugin {
    /// Executes WFT requests from synchronous host callbacks.
    runtime: Runtime,
    /// Successful connections reused by subsequent device operations.
    clients: Mutex<HashMap<SocketAddr, Arc<Wft>>>,
    /// Discovery snapshot, root-listing scope, and background worker.
    discovery: Arc<Mutex<DiscoveryState>>,
    /// Host callbacks from the latest initialization.
    callbacks: Mutex<Option<HostCallbacks>>,
}

#[derive(Default)]
struct DiscoveryState {
    /// Nesting depth of root list operations reported by `FsStatusInfoW`.
    root_listing_depth: usize,
    /// Servers from the last successful discovery.
    snapshot: Vec<DiscoveredServer>,
    /// The latest discovery worker, which may have finished.
    worker: Option<JoinHandle<()>>,
}

impl DiscoveryState {
    fn is_running(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
    }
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
        let mut state = lock(&self.discovery);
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

    /// Records the host callbacks used to report transfer progress.
    pub(crate) fn set_callbacks(&self, callbacks: HostCallbacks) {
        *lock(&self.callbacks) = Some(callbacks);
    }

    /// Creates a device directory; an existing directory is accepted so copies can merge.
    pub(crate) fn mkdir(&self, path: &DevicePath) -> Result<(), Error> {
        let _span =
            tracing::info_span!("mkdir", address = %path.address, path = %path.path).entered();
        let client = self.client(path.address)?;
        self.runtime.block_on(async {
            match client.mkdir(&path.path).await {
                Err(WftError::AlreadyExists(_)) => match client.stat(&path.path).await? {
                    Some(Stat::Directory) => Ok(()),
                    _ => Err(WftError::AlreadyExists(path.path.clone())),
                },
                result => result,
            }
            .map_err(Error::modify)
        })
    }

    /// Moves a device file to the phone's trash.
    pub(crate) fn delete(&self, path: &DevicePath) -> Result<(), Error> {
        let _span =
            tracing::info_span!("delete", address = %path.address, path = %path.path).entered();
        let client = self.client(path.address)?;
        self.runtime.block_on(async {
            match client.stat(&path.path).await.map_err(Error::from)? {
                None => Err(Error::NotFound),
                Some(Stat::Directory) => Err(Error::Operation(FileError::Unsupported)),
                Some(_) => client.trash([&path.path]).await.map_err(Error::modify),
            }
        })
    }

    /// Moves an empty device directory to the phone's trash.
    pub(crate) fn remove_dir(&self, path: &DevicePath) -> Result<(), Error> {
        let _span =
            tracing::info_span!("remove_dir", address = %path.address, path = %path.path).entered();
        let client = self.client(path.address)?;
        self.runtime.block_on(async {
            match client.stat(&path.path).await.map_err(Error::from)? {
                None => return Err(Error::NotFound),
                Some(Stat::File { .. }) => return Err(Error::Operation(FileError::Unsupported)),
                Some(Stat::Directory) => {}
            }
            let directory = client.directory(&path.path).await.map_err(Error::from)?;
            if !directory.directories.is_empty() || !directory.files.is_empty() {
                return Err(Error::Plugin(format!(
                    "directory {} is not empty",
                    path.path
                )));
            }
            client.trash([&path.path]).await.map_err(Error::modify)
        })
    }

    /// Copies or moves a device entry into another directory of the same device, keeping its name.
    ///
    /// A directory can also be renamed, because its contents are moved one by one.
    /// See [`Self::relay`] for transfers between devices.
    pub(crate) fn rename(
        &self,
        old: &DevicePath,
        new: &DevicePath,
        is_move: bool,
        overwrite: bool,
    ) -> Result<(), Error> {
        let _span = tracing::info_span!(
            "rename",
            address = %old.address,
            old = %old.path,
            new = %new.path,
            is_move,
            overwrite
        )
        .entered();
        if old.address != new.address {
            return Err(Error::Operation(FileError::Unsupported));
        }
        let overwrite = if overwrite {
            Overwrite::Replace
        } else {
            Overwrite::Fail
        };
        let client = self.client(old.address)?;
        self.runtime.block_on(async {
            let stat = client
                .stat(&old.path)
                .await
                .map_err(Error::from)?
                .ok_or(Error::NotFound)?;
            let result = match (stat, is_move) {
                (Stat::Directory, true) => client.move_dir(&old.path, &new.path, overwrite).await,
                (Stat::Directory, false) => client.copy_dir(&old.path, &new.path, overwrite).await,
                (Stat::File { .. }, _) if old.split_name().1 != new.split_name().1 => {
                    // The server cannot rename a file while copying or moving it.
                    return Err(Error::Operation(FileError::Unsupported));
                }
                (Stat::File { .. }, true) => {
                    client
                        .move_file(&old.path, new.split_name().0, overwrite)
                        .await
                }
                (Stat::File { .. }, false) => {
                    client
                        .copy_file(&old.path, new.split_name().0, overwrite)
                        .await
                }
            };
            result.map_err(Error::modify)
        })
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
            callbacks: Mutex::new(None),
        })
    }

    /// Lists discovered and connected devices, starting discovery inside a root list scope.
    ///
    /// The host cannot be asked to refresh later, so a listing without known devices waits for
    /// the running discovery instead of returning an empty list.
    fn root_entries(&self) -> Vec<Entry> {
        let mut servers: BTreeMap<_, _> = {
            let mut state = lock(&self.discovery);
            if state.root_listing_depth > 0 && !state.is_running() {
                self.start_discovery(&mut state);
            }
            if state.snapshot.is_empty() && state.is_running() {
                drop(state);
                self.wait_for_discovery();
                state = lock(&self.discovery);
            }
            state
                .snapshot
                .iter()
                .map(|server| (server.address, Some(server.name.clone())))
                .collect()
        };
        for address in lock(&self.clients).keys() {
            servers.entry(*address).or_insert(None);
        }
        servers
            .into_iter()
            .map(|(address, name)| {
                Entry::directory(name.map_or_else(
                    || device_name(&address),
                    |name| discovered_device_name(&name, &address),
                ))
            })
            .collect()
    }

    /// Polls the discovery worker until it finishes or its time budget, with shutdown slack, ends.
    fn wait_for_discovery(&self) {
        let deadline = Instant::now() + DISCOVERY_TIMEOUT + DISCOVERY_WAIT_SLACK;
        while lock(&self.discovery).is_running() && Instant::now() < deadline {
            thread::sleep(DISCOVERY_POLL_INTERVAL);
        }
    }

    /// Replaces a finished worker with a new background discovery.
    fn start_discovery(&self, state: &mut DiscoveryState) {
        if let Some(worker) = state.worker.take()
            && worker.join().is_err()
        {
            error!("previous discovery worker panicked");
        }
        let discovery = Arc::clone(&self.discovery);
        let runtime = self.runtime.handle().clone();
        let worker =
            thread::Builder::new()
                .name("wft-discovery".into())
                .spawn(
                    move || match runtime.block_on(wft::discover(DISCOVERY_TIMEOUT)) {
                        Ok(servers) => {
                            info!(count = servers.len(), "WFT discovery completed");
                            lock(&discovery).snapshot = servers;
                        }
                        Err(error) => {
                            error!(%error, "WFT discovery failed; preserving previous results")
                        }
                    },
                );
        match worker {
            Ok(worker) => state.worker = Some(worker),
            Err(error) => error!(%error, "failed to start WFT discovery worker"),
        }
    }

    /// Configures file logging once, caching success or the initialization error.
    fn initialize_logging() -> Result<(), String> {
        static LOGGING: OnceLock<Result<(), String>> = OnceLock::new();
        LOGGING
            .get_or_init(|| {
                let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?);
                let directory = home.join(if cfg!(target_os = "macos") {
                    "Library/Logs/filanori"
                } else {
                    ".local/state/filanori"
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
        let mut clients = lock(&self.clients);
        if let Some(client) = clients.get(&address) {
            return Ok(Arc::clone(client));
        }
        info!(%address, "connecting to WFT device");
        let client = self.runtime.block_on(Wft::new(address)).map_err(|error| {
            Error::Plugin(format!(
                "connect to WFT device {address}: {}",
                error_chain(&error)
            ))
        })?;
        info!(%address, root = %client.root(), "connected to WFT device");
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
            .map(|entry| Entry {
                metadata: metadata(&entry),
                ..Entry::directory(entry.name)
            })
            .chain(directory.files.into_iter().rev().map(|entry| Entry {
                metadata: metadata(&entry),
                ..Entry::file(entry.name, entry.size)
            }))
            .collect();
        info!(%address, count = entries.len(), "listed WFT directory");
        Ok(entries)
    }
}

/// Listing metadata with the last write time reported by the device.
fn metadata(entry: &wft::Entry) -> Metadata {
    let mut metadata = Metadata::default();
    if entry.modified > 0 {
        let modified = UNIX_EPOCH + Duration::from_millis(entry.modified);
        metadata.times[2] = FileTime::from(modified);
    }
    metadata
}

impl Drop for Plugin {
    /// Joins the discovery worker so its mDNS daemon stops before the runtime.
    fn drop(&mut self) {
        let worker = lock(&self.discovery).worker.take();
        if let Some(worker) = worker
            && worker.join().is_err()
        {
            error!("WFT discovery worker panicked");
        }
    }
}
