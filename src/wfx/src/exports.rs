//! Hygienic exports backed by the shared ABI adapter.

/// Generates Unicode WFX exports for a [`FileSystem`](crate::FileSystem).
///
/// `export!(backend)` preserves the six read-only exports.
/// `export!(backend, status)` also exposes only `FsStatusInfoW`.
/// `export!(backend, write)` additionally exposes `FsPutFileW`, `FsRenMovFileW`,
/// `FsMkDirW`, `FsDeleteFileW`, and `FsRemoveDirW`.
/// `export!(backend, full)` additionally exposes optional operations, callbacks,
/// and call observation.
/// Unsupported trait methods return explicit errors, not success stubs.
/// Hosts may infer capabilities from optional exports even when a backend
/// returns unsupported; use the read-only form for read-only backends.
///
/// Append `finalize = cleanup` to any form to export Double Commander's
/// `ExtensionFinalize` hook. Each host invocation calls the `fn()` once;
/// hosts may not call it. The function must not panic and is responsible for
/// stopping any background work before returning.
///
/// The backend expression is evaluated on each call. Use a lightweight adapter or
/// shared place expression; construction must not initialize resources.
///
/// # Safety contracts
///
/// Host strings must be NUL-terminated, output buffers writable for the SDK size,
/// and enumeration handles live and exclusively accessed until closed once.
/// See the helpers in `support.rs` for enumeration and root-name contracts.
///
/// ```
/// use std::path::Path;
/// use wfx::{Entry, FileError, FileSystem};
/// struct Backend;
/// impl FileSystem for Backend {
///     type Error = FileError;
///     const ROOT_NAME: &'static str = "Example";
///     fn init(&self) -> Result<(), FileError> { Ok(()) }
///     fn list(&self, _: &str) -> Result<Vec<Entry>, FileError> { Ok(vec![]) }
///     fn get(&self, _: &str, _: &Path, _: bool) -> Result<(), FileError> { Err(FileError::Read) }
/// }
/// fn cleanup() {}
/// wfx::export!(Backend, status, finalize = cleanup);
/// ```
#[macro_export]
macro_rules! export {
    ($backend:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn FsInitW(nr: i32, progress: $crate::abi::ProgressProc, log: $crate::abi::LogProc, request: $crate::abi::RequestProc) -> i32 {
            $crate::adapter::init(&$backend, nr, progress, log, request)
        }
        $crate::__wfx_export!($backend, FsGetDefRootName, root_name, (root: *mut ::std::ffi::c_char, max_len: i32), ());
        $crate::__wfx_export!($backend, FsFindFirstW, first, (path: *const u16, data: *mut $crate::abi::FindData), *mut ::std::ffi::c_void);
        $crate::__wfx_export!($backend, FsFindNextW, next, (handle: *mut ::std::ffi::c_void, data: *mut $crate::abi::FindData), i32);
        $crate::__wfx_export!($backend, FsFindClose, close, (handle: *mut ::std::ffi::c_void), i32);
        $crate::__wfx_export!($backend, FsGetFileW, get, (remote: *const u16, local: *const u16, flags: i32, info: *mut $crate::abi::RemoteInfo), i32);
        const _: $crate::abi::FsInitW = FsInitW;
    };
    ($backend:expr, full) => {
        $crate::export!($backend, write);
        $crate::__wfx_path_export!($backend, FsDisconnectW, Disconnect);
        $crate::__wfx_export!($backend, FsSetAttrW, set_attr, (path: *const u16, attributes: i32), i32);
        $crate::__wfx_export!($backend, FsSetTimeW, set_time, (path: *const u16, creation: *mut $crate::abi::FileTime, access: *mut $crate::abi::FileTime, write: *mut $crate::abi::FileTime), i32);
        #[allow(clippy::missing_safety_doc)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn FsExecuteFileW(_window: *mut ::std::ffi::c_void, remote: *mut u16, verb: *const u16) -> i32 {
            unsafe { $crate::adapter::execute(&$backend, remote, verb) }
        }
        const _: $crate::abi::FsExecuteFileW = FsExecuteFileW;
        $crate::__wfx_export!($backend, FsGetLocalNameW, local_name, (remote: *mut u16, max_len: i32), i32);
        $crate::__wfx_export!($backend, FsSetDefaultParams, default_params, (params: *mut $crate::abi::DefaultParams), ());
        $crate::__wfx_export!($backend, FsExtractCustomIconW, icon, (remote: *mut u16, flags: i32, icon: *mut $crate::abi::WfxIcon), i32);
        #[unsafe(no_mangle)]
        pub extern "C" fn FsSetCryptCallbackW(proc: $crate::abi::CryptProc, nr: i32, flags: i32) {
            $crate::adapter::crypt(&$backend, proc, nr, flags)
        }
        #[unsafe(no_mangle)]
        pub extern "C" fn FsGetBackgroundFlags() -> i32 { $crate::adapter::background(&$backend) }
        #[unsafe(no_mangle)]
        pub extern "C" fn FsLinksToLocalFiles() -> i32 { $crate::adapter::links(&$backend) }
        const _: $crate::abi::FsSetCryptCallbackW = FsSetCryptCallbackW;
        const _: $crate::abi::FsGetBackgroundFlags = FsGetBackgroundFlags;
        const _: $crate::abi::FsLinksToLocalFiles = FsLinksToLocalFiles;
    };
    ($backend:expr, write) => {
        $crate::export!($backend, status);
        $crate::__wfx_export!($backend, FsPutFileW, put, (local: *const u16, remote: *const u16, flags: i32), i32);
        $crate::__wfx_export!($backend, FsRenMovFileW, rename, (old: *const u16, new: *const u16, is_move: i32, overwrite: i32, info: *mut $crate::abi::RemoteInfo), i32);
        $crate::__wfx_path_export!($backend, FsMkDirW, Mkdir);
        $crate::__wfx_path_export!($backend, FsDeleteFileW, Delete);
        $crate::__wfx_path_export!($backend, FsRemoveDirW, RemoveDir);
    };
    ($backend:expr, status) => {
        $crate::export!($backend);
        $crate::__wfx_export!($backend, FsStatusInfoW, status, (path: *const u16, start_end: i32, operation: i32), ());
    };
    ($backend:expr, finalize = $finalize:path) => {
        $crate::export!($backend);
        $crate::__wfx_finalize_export!($finalize);
    };
    ($backend:expr, $profile:ident, finalize = $finalize:path) => {
        $crate::export!($backend, $profile);
        $crate::__wfx_finalize_export!($finalize);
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
                    $crate::adapter::PathOperation::$operation,
                )
            }
        }
        const _: $crate::abi::$name = $name;
    };
}
