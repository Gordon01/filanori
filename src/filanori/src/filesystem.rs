//! The WFX filesystem, mapping WFX names to WFT devices and storage-relative paths.
//!
//! A name is `/` for the plugin root, or `/{device}/{path}`, where `device` is a numeric
//! address or a discovered `name (address)` entry and `path` goes to WFT unmodified.

mod transfer;

use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    fs::{self, OpenOptions},
    io, mem,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, UNIX_EPOCH},
};
use tokio::runtime::Runtime;
use tracing::{error, info};
use wft::{DEFAULT_PORT, DiscoveredServer, Error as WftError, Overwrite, Stat, Wft};
use wfx::{
    Entry, FileError, FileSystem, HostCallbacks, Metadata, TransferOptions,
    abi::{FileTime, RemoteInfo},
};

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
            WftError::RenameUnsupported(_) => Self::Operation(FileError::Unsupported),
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

impl From<Error> for FileError {
    fn from(error: Error) -> Self {
        match error {
            Error::NotFound => Self::NotFound,
            Error::Exists => Self::Exists,
            Error::Write(_) | Error::Modify(_) => Self::Write,
            Error::Operation(error) => error,
            Error::Read(_) | Error::LocalRead(_) | Error::Plugin(_) => Self::Read,
        }
    }
}

impl From<FileError> for Error {
    fn from(error: FileError) -> Self {
        Self::Operation(error)
    }
}

/// The plugin's WFX entry points, each forwarded to the shared [`Plugin`].
pub struct Filanori;

impl FileSystem for Filanori {
    type Error = Error;

    const ROOT_NAME: &'static str = ROOT_NAME;

    fn init(&self) -> Result<(), Error> {
        with_plugin(|_| Ok(()))
    }

    fn init_with_callbacks(&self, callbacks: HostCallbacks) -> Result<(), Error> {
        with_plugin(|plugin| {
            plugin.set_callbacks(callbacks);
            Ok(())
        })
    }

    fn list(&self, path: &str) -> Result<Vec<Entry>, Error> {
        with_plugin(|plugin| plugin.list(path))
    }

    fn get(&self, remote: &str, local: &Path, overwrite: bool) -> Result<(), Error> {
        let options = TransferOptions {
            overwrite,
            ..TransferOptions::default()
        };
        self.get_with_options(remote, local, options, None)
    }

    fn get_with_options(
        &self,
        remote: &str,
        local: &Path,
        options: TransferOptions,
        _info: Option<&RemoteInfo>,
    ) -> Result<(), Error> {
        if options.move_file {
            return Err(FileError::Unsupported.into());
        }
        with_plugin(|plugin| plugin.get(remote, local, options))
    }

    fn put(&self, local: &Path, remote: &str, options: TransferOptions) -> Result<(), Error> {
        if options.move_file {
            return Err(FileError::Unsupported.into());
        }
        with_plugin(|plugin| plugin.put(local, remote, options))
    }

    fn rename(
        &self,
        old: &str,
        new: &str,
        is_move: bool,
        overwrite: bool,
        _info: Option<&RemoteInfo>,
    ) -> Result<(), Error> {
        with_plugin(|plugin| plugin.rename(old, new, is_move, overwrite))
    }

    fn mkdir(&self, path: &str) -> Result<(), Error> {
        with_plugin(|plugin| plugin.mkdir(path))
    }

    fn delete(&self, path: &str) -> Result<(), Error> {
        with_plugin(|plugin| plugin.delete(path))
    }

    fn remove_dir(&self, path: &str) -> Result<(), Error> {
        with_plugin(|plugin| plugin.remove_dir(path))
    }

    fn status(&self, path: &str, start_end: i32, operation: i32) {
        if operation == wfx::abi::FS_STATUS_OP_LIST {
            // `with_plugin` logs failures; status notifications cannot report them.
            _ = with_plugin(|plugin| {
                plugin.root_listing_status(path, start_end);
                Ok(())
            });
        }
    }
}

/// Strips trailing slashes from a storage-relative entry path, rejecting the device root.
fn entry_path(path: &str) -> Option<&str> {
    Some(path.trim_end_matches('/')).filter(|path| !path.is_empty())
}

/// Rejects the device root and paths with a trailing slash, which name directories.
fn file_path(path: &str) -> Option<&str> {
    Some(path).filter(|path| !path.is_empty() && !path.ends_with('/'))
}

/// Resolves a WFX name without connecting, applying the operation's path rule.
fn resolve_device<'a>(
    name: &'a str,
    rule: impl FnOnce(&'a str) -> Option<&'a str>,
) -> Option<(SocketAddr, &'a str)> {
    let rest = name.strip_prefix('/')?;
    let (device, path) = rest.split_once('/').unwrap_or((rest, ""));
    Some((device_address(device)?, rule(path)?))
}

fn invalid_path(name: &str) -> Error {
    error!(name, "invalid WFX path");
    Error::NotFound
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

/// Formats a device entry name, omitting the default WFT port.
fn device_name(address: &SocketAddr) -> String {
    if address.port() == DEFAULT_PORT {
        address.ip().to_string()
    } else {
        address.to_string()
    }
}

/// Acquires the shared plugin, runs a typed operation, and logs failures.
///
/// The operation holds a read lock, so [`finalize`] waits for it to return.
fn with_plugin<T>(operation: impl FnOnce(&Plugin) -> Result<T, Error>) -> Result<T, Error> {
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
struct Plugin {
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
    /// Lists the advertised devices or a directory on a selected device.
    fn list(&self, name: &str) -> Result<Vec<Entry>, Error> {
        let _span = tracing::info_span!("find_first", name).entered();
        if name == "/" {
            return Ok(self.root_entries());
        }
        let (address, path) = resolve_device(name, Some).ok_or_else(|| {
            error!(name, "invalid WFX listing path");
            Error::Plugin(format!("invalid WFX path {name:?}"))
        })?;
        let client = self.client(address)?;
        self.list_device(&client, path)
    }

    /// Records root-list status scopes; direct path existence probes are ignored.
    fn root_listing_status(&self, path: &str, start_end: i32) {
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
    fn set_callbacks(&self, callbacks: HostCallbacks) {
        *lock(&self.callbacks) = Some(callbacks);
    }

    /// Creates a device directory; an existing directory is accepted so copies can merge.
    fn mkdir(&self, name: &str) -> Result<(), Error> {
        let _span = tracing::info_span!("mkdir", name).entered();
        let (client, path) = self.device(name, entry_path)?;
        self.runtime.block_on(async {
            match client.mkdir(path).await {
                Err(WftError::AlreadyExists(_)) => match client.stat(path).await? {
                    Some(Stat::Directory) => Ok(()),
                    _ => Err(WftError::AlreadyExists(path.to_owned())),
                },
                result => result,
            }
            .map_err(Error::modify)
        })
    }

    /// Moves a device file to the phone's trash.
    fn delete(&self, name: &str) -> Result<(), Error> {
        let _span = tracing::info_span!("delete", name).entered();
        let (client, path) = self.device(name, file_path)?;
        self.runtime.block_on(async {
            match client.stat(path).await.map_err(Error::from)? {
                None => Err(Error::NotFound),
                Some(Stat::Directory) => Err(Error::Operation(FileError::Unsupported)),
                Some(_) => client.trash([path]).await.map_err(Error::modify),
            }
        })
    }

    /// Moves an empty device directory to the phone's trash.
    fn remove_dir(&self, name: &str) -> Result<(), Error> {
        let _span = tracing::info_span!("remove_dir", name).entered();
        let (client, path) = self.device(name, entry_path)?;
        self.runtime.block_on(async {
            match client.stat(path).await.map_err(Error::from)? {
                None => return Err(Error::NotFound),
                Some(Stat::File { .. }) => return Err(Error::Operation(FileError::Unsupported)),
                Some(Stat::Directory) => {}
            }
            let directory = client.directory(path).await.map_err(Error::from)?;
            if !directory.directories.is_empty() || !directory.files.is_empty() {
                return Err(Error::Plugin(format!("directory {path} is not empty")));
            }
            client.trash([path]).await.map_err(Error::modify)
        })
    }

    /// Copies or moves a device entry, relaying it when the devices differ.
    ///
    /// On one device a file keeps its name, but a directory can be renamed, because its
    /// contents are moved one by one. See [`Self::relay`] for transfers between devices.
    fn rename(&self, old: &str, new: &str, is_move: bool, overwrite: bool) -> Result<(), Error> {
        let _span = tracing::info_span!("rename", old, new, is_move, overwrite).entered();
        let (address, old_path) =
            resolve_device(old, entry_path).ok_or_else(|| invalid_path(old))?;
        let (new_address, new_path) =
            resolve_device(new, entry_path).ok_or_else(|| invalid_path(new))?;
        let overwrite = if overwrite {
            Overwrite::Replace
        } else {
            Overwrite::Fail
        };
        let client = self.client(address)?;
        if address != new_address {
            let target = self.client(new_address)?;
            let progress = self.progress(old, new);
            return self.relay(
                (&client, old_path),
                (&target, new_path),
                is_move,
                overwrite,
                progress,
            );
        }
        self.runtime.block_on(async {
            let stat = client
                .stat(old_path)
                .await
                .map_err(Error::from)?
                .ok_or(Error::NotFound)?;
            let result = match (stat, is_move) {
                (Stat::Directory, true) => client.move_dir(old_path, new_path, overwrite).await,
                (Stat::Directory, false) => client.copy_dir(old_path, new_path, overwrite).await,
                (Stat::File { .. }, true) => client.move_file(old_path, new_path, overwrite).await,
                (Stat::File { .. }, false) => client.copy_file(old_path, new_path, overwrite).await,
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
                let device = device_name(&address);
                Entry::directory(match name {
                    Some(name) => format!("{name} ({device})"),
                    None => device,
                })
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

    /// Resolves `/{device}/{path}` to the device's client and the storage path.
    ///
    /// `rule` checks and normalizes `path` before connecting, so invalid paths never reach
    /// the network.
    fn device<'a>(
        &self,
        name: &'a str,
        rule: impl FnOnce(&'a str) -> Option<&'a str>,
    ) -> Result<(Arc<Wft>, &'a str), Error> {
        let (address, path) = resolve_device(name, rule).ok_or_else(|| invalid_path(name))?;
        Ok((self.client(address)?, path))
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

    /// Lists a storage-relative directory without rewriting the host path.
    fn list_device(&self, client: &Wft, path: &str) -> Result<Vec<Entry>, Error> {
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
        info!(root = %client.root(), count = entries.len(), "listed WFT directory");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_names_parse_to_their_addresses() {
        let address = device_address("filetransfer56 (192.168.1.2)").unwrap();
        assert_eq!(address, "192.168.1.2:1234".parse().unwrap());
        assert_eq!(device_name(&address), "192.168.1.2");
        assert_eq!(device_address("192.168.1.2"), Some(address));

        let custom_port = device_address("phone (192.168.1.2:8080)").unwrap();
        assert_eq!(custom_port, "192.168.1.2:8080".parse().unwrap());
        assert_eq!(device_name(&custom_port), "192.168.1.2:8080");
        assert_eq!(device_address("phone"), None);
    }

    #[test]
    fn entries_ignore_trailing_slashes_but_files_and_device_roots_do_not() {
        assert_eq!(entry_path("Download/new/"), Some("Download/new"));
        assert_eq!(file_path("Download/new/"), None);
        assert_eq!(file_path("a"), Some("a"));
        for root in ["", "/"] {
            assert_eq!(entry_path(root), None, "{root:?}");
            assert_eq!(file_path(root), None, "{root:?}");
        }
    }

    #[test]
    fn invalid_listing_path_is_a_plugin_error() {
        assert!(matches!(Filanori.list("invalid"), Err(Error::Plugin(_))));
    }
}
