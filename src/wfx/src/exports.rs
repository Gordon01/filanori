//! Hygienic exports backed by the shared ABI adapter.

/// Generates the mandatory browsing exports and selected optional WFX exports.
///
/// The required [`FileSystem`](crate::FileSystem) methods are `init` and `list`.
/// `export!(backend)` exports browsing only. Select each additional operation
/// that the backend supports: `get` downloads files from the plugin,
/// `put` uploads files to it, and `rename`, `mkdir`, `delete`, `remove_dir`,
/// `disconnect`, `set_attr`, `set_time`, and `execute` enable their respective
/// operations. `status` opts into operation notifications.
///
/// Optional host integrations are selected separately: `crypt`,
/// `default_params`, and `background` expose their corresponding hooks.
/// `temporary_panel` exports both `FsLinksToLocalFiles` and `FsGetLocalNameW`;
/// use it only for temporary file panels, and implement both methods as
/// thread-safe. Custom icon exports are not generated because the current
/// adapter does not provide custom icon data.
///
/// For example, a backend supporting browsing, download, and upload can use:
///
/// ```ignore
/// wfx::export!(Backend, get, put, status, finalize = cleanup);
/// ```
///
/// Append `finalize = cleanup` to any selection to export Double Commander's
/// `ExtensionFinalize` hook. Each host invocation calls the `fn()` once;
/// hosts may not call it. The function must not panic and is responsible for
/// stopping any background work before returning.
///
/// The backend expression is evaluated on each call. Use a lightweight adapter
/// or shared place expression; construction must not initialize resources.
///
/// # Safety contracts
///
/// Host strings must be NUL-terminated, output buffers writable for the SDK size,
/// and enumeration handles live and exclusively accessed until closed once.
/// See the helpers in `support.rs` for enumeration and root-name contracts.
///
/// ```
/// use wfx::{Entry, FileSystem, FileError};
/// struct Backend;
/// impl FileSystem for Backend {
///     type Error = FileError;
///     const ROOT_NAME: &'static str = "Example";
///     fn init(&self) -> Result<(), FileError> { Ok(()) }
///     fn list(&self, _: &str) -> Result<Vec<Entry>, FileError> { Ok(vec![]) }
/// }
/// wfx::export!(Backend);
/// ```
#[macro_export]
macro_rules! export {
    ($backend:expr) => {
        $crate::__wfx_browse_exports!($backend);
    };
    ($backend:expr, $($options:tt)*) => {
        $crate::__wfx_browse_exports!($backend);
        $crate::__wfx_parse_exports!($backend; $($options)*);
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __wfx_browse_exports {
    ($backend:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn FsInitW(nr: i32, progress: $crate::abi::ProgressProc, log: $crate::abi::LogProc, request: $crate::abi::RequestProc) -> i32 {
            $crate::adapter::init(&$backend, nr, progress, log, request)
        }
        $crate::__wfx_export!($backend, FsGetDefRootName, root_name, (root: *mut ::std::ffi::c_char, max_len: i32), ());
        $crate::__wfx_export!($backend, FsFindFirstW, first, (path: *const u16, data: *mut $crate::abi::FindData), *mut ::std::ffi::c_void);
        $crate::__wfx_export!($backend, FsFindNextW, next, (handle: *mut ::std::ffi::c_void, data: *mut $crate::abi::FindData), i32);
        $crate::__wfx_export!($backend, FsFindClose, close, (handle: *mut ::std::ffi::c_void), i32);
        const _: $crate::abi::FsInitW = FsInitW;
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __wfx_parse_exports {
    ($backend:expr;) => {};
    ($backend:expr; finalize = $finalize:path $(,)?) => {
        $crate::__wfx_finalize_export!($finalize);
    };
    ($backend:expr; $feature:ident, $($rest:tt)*) => {
        $crate::__wfx_export_option!($backend; $feature);
        $crate::__wfx_parse_exports!($backend; $($rest)*);
    };
    ($backend:expr; $feature:ident $(,)?) => {
        $crate::__wfx_export_option!($backend; $feature);
    };
    ($backend:expr; $unknown:tt $($rest:tt)*) => {
        compile_error!(concat!("invalid WFX export option near `", stringify!($unknown), "`"));
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __wfx_export_option {
    ($backend:expr; get) => {
        $crate::__wfx_export!($backend, FsGetFileW, get, (remote: *const u16, local: *const u16, flags: i32, info: *mut $crate::abi::RemoteInfo), i32);
    };
    ($backend:expr; put) => {
        $crate::__wfx_export!($backend, FsPutFileW, put, (local: *const u16, remote: *const u16, flags: i32), i32);
    };
    ($backend:expr; rename) => {
        $crate::__wfx_export!($backend, FsRenMovFileW, rename, (old: *const u16, new: *const u16, is_move: i32, overwrite: i32, info: *mut $crate::abi::RemoteInfo), i32);
    };
    ($backend:expr; mkdir) => {
        $crate::__wfx_path_export!($backend, FsMkDirW, mkdir);
    };
    ($backend:expr; delete) => {
        $crate::__wfx_path_export!($backend, FsDeleteFileW, delete);
    };
    ($backend:expr; remove_dir) => {
        $crate::__wfx_path_export!($backend, FsRemoveDirW, remove_dir);
    };
    ($backend:expr; disconnect) => {
        $crate::__wfx_path_export!($backend, FsDisconnectW, disconnect);
    };
    ($backend:expr; set_attr) => {
        $crate::__wfx_export!($backend, FsSetAttrW, set_attr, (path: *const u16, attributes: i32), i32);
    };
    ($backend:expr; set_time) => {
        $crate::__wfx_export!($backend, FsSetTimeW, set_time, (path: *const u16, creation: *mut $crate::abi::FileTime, access: *mut $crate::abi::FileTime, write: *mut $crate::abi::FileTime), i32);
    };
    ($backend:expr; execute) => {
        #[allow(clippy::missing_safety_doc)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn FsExecuteFileW(_window: *mut ::std::ffi::c_void, remote: *mut u16, verb: *const u16) -> i32 {
            unsafe { $crate::adapter::execute(&$backend, remote, verb) }
        }
        const _: $crate::abi::FsExecuteFileW = FsExecuteFileW;
    };
    ($backend:expr; status) => {
        $crate::__wfx_export!($backend, FsStatusInfoW, status, (path: *const u16, start_end: i32, operation: i32), ());
    };
    ($backend:expr; crypt) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn FsSetCryptCallbackW(proc: $crate::abi::CryptProc, nr: i32, flags: i32) {
            $crate::adapter::crypt(&$backend, proc, nr, flags)
        }
        const _: $crate::abi::FsSetCryptCallbackW = FsSetCryptCallbackW;
    };
    ($backend:expr; default_params) => {
        $crate::__wfx_export!($backend, FsSetDefaultParams, default_params, (params: *mut $crate::abi::DefaultParams), ());
    };
    ($backend:expr; background) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn FsGetBackgroundFlags() -> i32 { $crate::adapter::background(&$backend) }
        const _: $crate::abi::FsGetBackgroundFlags = FsGetBackgroundFlags;
    };
    ($backend:expr; temporary_panel) => {
        $crate::__wfx_export!($backend, FsGetLocalNameW, local_name, (remote: *mut u16, max_len: i32), i32);
        #[unsafe(no_mangle)]
        pub extern "C" fn FsLinksToLocalFiles() -> i32 { $crate::adapter::links(&$backend) }
        const _: $crate::abi::FsLinksToLocalFiles = FsLinksToLocalFiles;
    };
    ($backend:expr; $unknown:ident) => {
        compile_error!(concat!("unknown WFX export option: ", stringify!($unknown)));
    };
    ($backend:expr; $unknown:tt) => {
        compile_error!(concat!("invalid WFX export option: ", stringify!($unknown)));
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __wfx_finalize_export {
    ($finalize:path) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn ExtensionFinalize() {
            $finalize();
        }
        const _: fn() = $finalize;
        const _: extern "C" fn() = ExtensionFinalize;
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __wfx_export {
    ($backend:expr, $name:ident, $adapter:ident, ($($arg:ident: $ty:ty),*), $ret:ty) => {
        #[allow(clippy::missing_safety_doc)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name($($arg: $ty),*) -> $ret {
            unsafe { $crate::adapter::$adapter(&$backend, $($arg),*) }
        }
        const _: $crate::abi::$name = $name;
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __wfx_path_export {
    ($backend:expr, $name:ident, $operation:ident) => {
        #[allow(clippy::missing_safety_doc)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(path: *const u16) -> i32 {
            unsafe {
                $crate::adapter::path_operation(
                    &$backend,
                    path,
                    stringify!($name),
                    |backend, path| $crate::FileSystem::$operation(backend, path),
                )
            }
        }
        const _: $crate::abi::$name = $name;
    };
}
