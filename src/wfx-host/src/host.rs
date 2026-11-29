//! The host state shared with plugin callbacks, and file sources (DC's `TWfxPluginFileSource`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use wfx::abi::{
    BG_ASK_USER, BG_DOWNLOAD, BG_UPLOAD, FS_CRYPTOPT_MASTERPASS_SET, FS_STATUS_END, FS_STATUS_START,
};

use crate::callbacks;
use crate::error::{LoadError, OpError};
use crate::frontend::{Flow, Frontend};
use crate::module::Module;

/// Host-wide settings (DC's global options).
#[derive(Clone, Debug)]
pub struct Config {
    /// `DefaultIniName` passed to `FsSetDefaultParams`.
    pub ini_path: PathBuf,
    /// Whether a master password is configured (`FS_CRYPTOPT_MASTERPASS_SET`).
    pub master_password_set: bool,
    /// Copy modification times after transfers (`caoCopyTime`).
    pub copy_time: bool,
    /// Log errors instead of prompting (`gSkipFileOpError`).
    pub skip_errors: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            ini_path: std::env::temp_dir().join("wfx.ini"),
            master_password_set: false,
            copy_time: true,
            skip_errors: false,
        }
    }
}

/// A network connection reported by `MSGTYPE_CONNECT`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Connection {
    /// Plugin root name.
    pub root: String,
    /// Connection path (log text after the first space).
    pub path: String,
    /// Reference count.
    pub count: usize,
}

/// Progress state of the running operation.
pub(crate) struct OpState {
    frontend: Arc<dyn Frontend>,
    stopped: AtomicBool,
}

impl OpState {
    pub(crate) fn progress(&self, source: Option<&str>, target: Option<&str>, percent: i32) -> i32 {
        if self.frontend.progress(source, target, percent) == Flow::Stop {
            self.stopped.store(true, Ordering::Relaxed);
        }
        i32::from(self.stopped.load(Ordering::Relaxed))
    }
}

thread_local! {
    /// DC's thread-local `UpdateProgressFunction`.
    pub(crate) static THREAD_PROGRESS: RefCell<Option<Arc<OpState>>> = const { RefCell::new(None) };
}

/// DC's `TCallbackDataClass`: the file source attached to a plugin number.
pub(crate) struct SourceState {
    pub progress: Mutex<Option<Arc<OpState>>>,
    pub module: Arc<Module>,
    operation_lock: Arc<Mutex<()>>,
}

pub(crate) struct Root {
    pub name: String,
    pub source: Option<Arc<SourceState>>,
    sources: Vec<Weak<SourceState>>,
    operation_lock: Arc<Mutex<()>>,
}

impl Root {
    fn latest_source(&mut self) -> Option<Arc<SourceState>> {
        self.sources.retain(|source| source.strong_count() > 0);
        self.sources.iter().rev().find_map(Weak::upgrade)
    }
}

#[derive(Default)]
pub(crate) struct PasswordStore {
    pub unlocked: bool,
    pub passwords: HashMap<(String, String), String>,
}

pub(crate) struct ConnectionRecord {
    pub connection: Connection,
    pub module: Arc<Module>,
}

pub(crate) struct Inner {
    pub config: Config,
    pub frontend: Arc<dyn Frontend>,
    modules: Mutex<HashMap<PathBuf, Arc<Module>>>,
    pub roots: Mutex<Vec<Root>>,
    pub passwords: Mutex<PasswordStore>,
    pub connections: Mutex<Vec<ConnectionRecord>>,
}

/// The host whose callbacks plugins reach; set by [`Host::new`].
static ACTIVE: Mutex<Weak<Inner>> = Mutex::new(Weak::new());

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(crate) fn active() -> Option<Arc<Inner>> {
    lock(&ACTIVE).upgrade()
}

/// A WFX host replicating Double Commander's plugin manager.
///
/// Plugin callbacks carry no context pointer, so only the most recently created
/// host receives them; use one host per process.
pub struct Host {
    inner: Arc<Inner>,
}

impl Host {
    /// Creates a host and makes it the callback target.
    #[must_use]
    pub fn new(config: Config, frontend: Arc<dyn Frontend>) -> Self {
        let inner = Arc::new(Inner {
            config,
            frontend,
            modules: Mutex::default(),
            roots: Mutex::default(),
            passwords: Mutex::default(),
            connections: Mutex::default(),
        });
        *lock(&ACTIVE) = Arc::downgrade(&inner);
        Self { inner }
    }

    /// Opens a file source like DC's `TWfxPluginFileSource.Create` (FR-001..FR-005).
    ///
    /// Modules are loaded once per path. The root name comes from `FsGetDefRootName`
    /// (repaired), falling back to the library stem. A new root gets a plugin number,
    /// `FsInitW`, VFS initialization, and `FsSetCryptCallbackW`; a known root only
    /// rebinds its callback context.
    ///
    /// # Safety
    /// See [`Module::load`].
    pub unsafe fn open(&self, path: &Path) -> Result<FileSource, LoadError> {
        let module = {
            let mut modules = lock(&self.inner.modules);
            match modules.get(path) {
                Some(module) => Arc::clone(module),
                None => {
                    // SAFETY: forwarded to the caller.
                    let module =
                        Arc::new(unsafe { Module::load(path, &self.inner.config.ini_path) }?);
                    modules.insert(path.to_owned(), Arc::clone(&module));
                    module
                }
            }
        };
        let root = module
            .root_name()
            .filter(|name| !name.is_empty())
            .map(|name| repair_name(&name))
            .unwrap_or_else(|| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        let (number, new, state) = {
            let mut roots = lock(&self.inner.roots);
            match roots.iter().position(|r| r.name == root) {
                Some(number) => {
                    let operation_lock = Arc::clone(&roots[number].operation_lock);
                    drop(roots);
                    let _operation = lock(&operation_lock);
                    let mut roots = lock(&self.inner.roots);
                    let root_state = &mut roots[number];
                    let state = Arc::new(SourceState {
                        progress: Mutex::new(None),
                        module: Arc::clone(&module),
                        operation_lock: Arc::clone(&operation_lock),
                    });
                    root_state.sources.push(Arc::downgrade(&state));
                    root_state.source = Some(Arc::clone(&state));
                    (number, false, state)
                }
                None => {
                    let operation_lock = Arc::new(Mutex::new(()));
                    let state = Arc::new(SourceState {
                        progress: Mutex::new(None),
                        module: Arc::clone(&module),
                        operation_lock: Arc::clone(&operation_lock),
                    });
                    roots.push(Root {
                        name: root.clone(),
                        source: Some(Arc::clone(&state)),
                        sources: vec![Arc::downgrade(&state)],
                        operation_lock,
                    });
                    (roots.len() - 1, true, state)
                }
            }
        };
        let number = i32::try_from(number).expect("too many plugin roots");
        if new {
            module.init(
                number,
                Some(callbacks::progress),
                Some(callbacks::log),
                Some(callbacks::request),
            );
            module.vfs_init();
            let flags = if self.inner.config.master_password_set {
                FS_CRYPTOPT_MASTERPASS_SET
            } else {
                0
            };
            module.set_crypt_callback(Some(callbacks::crypt), number, flags);
        }
        Ok(FileSource {
            inner: Arc::clone(&self.inner),
            module,
            number,
            root,
            state,
        })
    }

    /// Open network connections, in creation order.
    #[must_use]
    pub fn connections(&self) -> Vec<Connection> {
        lock(&self.inner.connections)
            .iter()
            .map(|record| record.connection.clone())
            .collect()
    }

    /// DC's `CloseConnection`: `FsDisconnectW(path)`; on true the connection is removed.
    ///
    /// Returns `None` if no connection `root`/`path` exists.
    pub fn disconnect(&self, root: &str, path: &str) -> Option<bool> {
        let operation_lock = lock(&self.inner.roots)
            .iter()
            .find(|plugin_root| plugin_root.name == root)
            .map(|plugin_root| Arc::clone(&plugin_root.operation_lock));
        let _operation = operation_lock
            .as_ref()
            .map(|operation_lock| lock(operation_lock));
        let module = {
            let mut connections = lock(&self.inner.connections);
            let record = connections
                .iter_mut()
                .find(|r| r.connection.root == root && r.connection.path == path)?;
            record.connection.count = 1;
            Arc::clone(&record.module)
        };
        let disconnected = module.disconnect(path);
        if disconnected {
            remove_connection(&self.inner, root, path);
        }
        Some(disconnected)
    }
}

/// `AddNetworkConnection`: counts repeated connections.
pub(crate) fn add_connection(inner: &Inner, root: &str, path: &str, module: Arc<Module>) {
    let mut connections = lock(&inner.connections);
    match connections
        .iter_mut()
        .find(|r| r.connection.root == root && r.connection.path == path)
    {
        Some(record) => record.connection.count += 1,
        None => connections.push(ConnectionRecord {
            connection: Connection {
                root: root.to_owned(),
                path: path.to_owned(),
                count: 1,
            },
            module,
        }),
    }
}

/// `RemoveNetworkConnection`: decrements and drops at zero.
pub(crate) fn remove_connection(inner: &Inner, root: &str, path: &str) {
    let mut connections = lock(&inner.connections);
    if let Some(index) = connections
        .iter()
        .position(|r| r.connection.root == root && r.connection.path == path)
    {
        let count = &mut connections[index].connection.count;
        *count -= 1;
        if *count == 0 {
            connections.remove(index);
        }
    }
}

/// `RepairPluginName`: `\`, `/`, and `:` become `_`.
fn repair_name(name: &str) -> String {
    name.replace(['\\', '/', ':'], "_")
}

/// Operations a file source supports (DC's `GetOperationsTypes`, FR-006).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Capabilities {
    /// Always.
    pub list: bool,
    /// Always.
    pub calc_statistics: bool,
    /// `FsPutFileW`.
    pub copy_in: bool,
    /// `FsGetFileW`.
    pub copy_out: bool,
    /// `FsRenMovFileW`.
    pub copy: bool,
    /// `FsRenMovFileW`.
    pub move_: bool,
    /// `FsDeleteFileW`.
    pub delete: bool,
    /// `FsMkDirW`.
    pub create_directory: bool,
    /// `FsExecuteFileW`.
    pub execute: bool,
    /// `FsSetAttrW`, `FsExecuteFileW`, or `FsRenMovFileW`.
    pub set_file_property: bool,
}

/// File-source properties (DC's `GetProperties`, FR-007).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Properties {
    /// Always.
    pub uses_connections: bool,
    /// Always.
    pub list_on_main_thread: bool,
    /// `FsLinksToLocalFiles` returned true.
    pub links_to_local_files: bool,
    /// Copy-in must run on the main thread.
    pub copy_in_main_thread: bool,
    /// Copy-out must run on the main thread.
    pub copy_out_main_thread: bool,
    /// `FsExtractCustomIconW` is exported.
    pub custom_icon: bool,
}

/// A plugin root opened by [`Host::open`].
///
/// Operations on sources for the same root are serialized so callbacks remain
/// associated with the operation that triggered them.
pub struct FileSource {
    pub(crate) inner: Arc<Inner>,
    pub(crate) module: Arc<Module>,
    number: i32,
    root: String,
    state: Arc<SourceState>,
}

impl std::fmt::Debug for FileSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileSource")
            .field("root", &self.root)
            .field("number", &self.number)
            .finish_non_exhaustive()
    }
}

impl Drop for FileSource {
    fn drop(&mut self) {
        let _operation = lock(&self.state.operation_lock);
        if let Ok(number) = usize::try_from(self.number)
            && let Some(root) = lock(&self.inner.roots).get_mut(number)
        {
            root.sources.retain(|source| {
                source
                    .upgrade()
                    .is_some_and(|source| !Arc::ptr_eq(&source, &self.state))
            });
            if root
                .source
                .as_ref()
                .is_some_and(|source| Arc::ptr_eq(source, &self.state))
            {
                root.source = root.latest_source();
            }
        }
    }
}

impl FileSource {
    /// The plugin module.
    #[must_use]
    pub fn module(&self) -> &Module {
        &self.module
    }

    /// Plugin number passed to `FsInitW`.
    #[must_use]
    pub fn number(&self) -> i32 {
        self.number
    }

    /// Repaired root name.
    #[must_use]
    pub fn root(&self) -> &str {
        &self.root
    }

    /// `wfx://` plus the root name.
    #[must_use]
    pub fn address(&self) -> String {
        format!("wfx://{}", self.root)
    }

    pub(crate) fn frontend(&self) -> &dyn Frontend {
        &*self.inner.frontend
    }

    pub(crate) fn activate(&self) -> CallbackBindingGuard<'_> {
        let operation_lock = lock(&self.state.operation_lock);
        if let Ok(number) = usize::try_from(self.number)
            && let Some(root) = lock(&self.inner.roots).get_mut(number)
        {
            root.source = Some(Arc::clone(&self.state));
        }
        CallbackBindingGuard {
            source: self,
            _operation_lock: operation_lock,
        }
    }

    pub(crate) fn config(&self) -> &Config {
        &self.inner.config
    }

    /// Supported operations.
    #[must_use]
    pub fn capabilities(&self) -> Capabilities {
        let e = self.module.exports();
        Capabilities {
            list: true,
            calc_statistics: true,
            copy_in: e.put_file.is_some(),
            copy_out: e.get_file.is_some(),
            copy: e.ren_mov_file.is_some(),
            move_: e.ren_mov_file.is_some(),
            delete: e.delete_file.is_some(),
            create_directory: e.mkdir.is_some(),
            execute: e.execute_file.is_some(),
            set_file_property: e.set_attr.is_some()
                || e.execute_file.is_some()
                || e.ren_mov_file.is_some(),
        }
    }

    /// Source properties; calls `FsLinksToLocalFiles` when exported.
    #[must_use]
    pub fn properties(&self) -> Properties {
        let _binding = self.activate();
        let flags = self.module.background_flags();
        let all_main = flags == 0 || flags & BG_ASK_USER != 0;
        Properties {
            uses_connections: true,
            list_on_main_thread: true,
            links_to_local_files: self.module.links_to_local(),
            copy_in_main_thread: all_main || flags & BG_UPLOAD == 0,
            copy_out_main_thread: all_main || flags & BG_DOWNLOAD == 0,
            custom_icon: self.module.exports().extract_icon.is_some(),
        }
    }

    /// Starts an operation: status START on `path`, then progress handlers.
    pub(crate) fn begin<'a>(&'a self, path: &str, operation: i32, progress: bool) -> Operation<'a> {
        let binding = self.activate();
        self.module.status(path, FS_STATUS_START, operation);
        let state = Arc::new(OpState {
            frontend: Arc::clone(&self.inner.frontend),
            stopped: AtomicBool::new(false),
        });
        if progress {
            *lock(&self.state.progress) = Some(Arc::clone(&state));
            THREAD_PROGRESS.with(|cell| *cell.borrow_mut() = Some(Arc::clone(&state)));
        }
        Operation {
            source: self,
            path: path.to_owned(),
            operation,
            progress,
            state,
            _binding: binding,
        }
    }
}

pub(crate) struct CallbackBindingGuard<'a> {
    source: &'a FileSource,
    _operation_lock: MutexGuard<'a, ()>,
}

impl Drop for CallbackBindingGuard<'_> {
    fn drop(&mut self) {
        if let Ok(number) = usize::try_from(self.source.number)
            && let Some(root) = lock(&self.source.inner.roots).get_mut(number)
        {
            root.source = root.latest_source();
        }
    }
}

/// A running operation; dropping it sends status END and clears progress handlers.
pub(crate) struct Operation<'a> {
    pub source: &'a FileSource,
    path: String,
    operation: i32,
    progress: bool,
    state: Arc<OpState>,
    _binding: CallbackBindingGuard<'a>,
}

impl Operation<'_> {
    /// DC's `CheckOperationState`: fails once the user stopped the operation.
    pub fn check(&self) -> Result<(), OpError> {
        if self.state.stopped.load(Ordering::Relaxed) {
            Err(OpError::Aborted)
        } else {
            Ok(())
        }
    }
}

impl Drop for Operation<'_> {
    fn drop(&mut self) {
        self.source
            .module
            .status(&self.path, FS_STATUS_END, self.operation);
        if self.progress {
            *lock(&self.source.state.progress) = None;
            THREAD_PROGRESS.with(|cell| *cell.borrow_mut() = None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::repair_name;

    #[test]
    fn repairs_root_names() {
        assert_eq!(repair_name(r"a\b/c:d"), "a_b_c_d");
    }
}
