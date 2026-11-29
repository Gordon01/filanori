//! Developer note: init/list/get call the backend directly using UTF-16 exports.
//! Next/close own their listing state. No backend is stored or registered.
//! `$crate` keeps expansion hygienic; hidden public helpers and tracing are
//! re-exported for use from consumer crates. Safety contracts live in `support.rs`.

/// Generates six read-only WFX exports; see the README for ABI limitations.
///
/// Initialization, listings, and downloads use only `W` (UTF-16) exports.
/// `FsFindClose` and the byte-based `FsGetDefRootName` have no `W` variants.
/// No ANSI fallback exports or compatibility stubs are generated.
///
/// The backend expression is evaluated on each call needing a backend. Use a
/// lightweight adapter or shared place expression; construction must not initialize
/// resources. Backend methods must not panic across the C ABI. Invoke once per plugin.
/// Host callbacks are ignored; downloads support overwrite but reject resume and move.
///
/// # Safety contracts
///
/// Pointer and handle requirements are documented on the ABI implementations
/// (`abi::read_wide`, `first`, `next`, `find_close`, and `get_def_root_name`) in this
/// crate's `support.rs`. The generated exports inherit those requirements: strings must
/// be readable and NUL-terminated, UTF-16 pointers aligned, output buffers writable,
/// and handles live and exclusively accessed until closed exactly once.
///
/// ```
/// use std::path::Path;
/// use wfx::{Entry, FileError, FileSystem};
///
/// struct Backend;
///
/// impl FileSystem for Backend {
///     type Error = FileError;
///     const ROOT_NAME: &'static str = "Example";
///
///     fn init(&self) -> Result<(), FileError> { Ok(()) }
///     fn list(&self, _: &str) -> Result<Vec<Entry>, FileError> { Ok(vec![]) }
///     fn get(&self, _: &str, _: &Path, _: bool) -> Result<(), FileError> {
///         Err(FileError::Read)
///     }
/// }
///
/// wfx::export!(Backend);
/// ```
#[macro_export]
macro_rules! export {
    ($backend:expr) => {
        // Safety contracts are centralized in the macro and ABI implementation docs.
        #[allow(clippy::missing_safety_doc)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn FsFindClose(handle: *mut ::std::ffi::c_void) -> i32 {
            unsafe { $crate::find_close(handle) }
        }

        #[allow(clippy::missing_safety_doc)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn FsGetDefRootName(
            root_name: *mut ::std::ffi::c_char,
            max_len: i32,
        ) {
            unsafe { $crate::get_def_root_name(&$backend, root_name, max_len) }
        }

        const _: $crate::abi::FsFindClose = FsFindClose;
        const _: $crate::abi::FsGetDefRootName = FsGetDefRootName;

        #[unsafe(no_mangle)]
        pub extern "C" fn FsInitW(
            _plugin_nr: i32,
            _progress_proc: $crate::abi::ProgressProc,
            _log_proc: $crate::abi::LogProc,
            _request_proc: $crate::abi::RequestProc,
        ) -> i32 {
            match $crate::FileSystem::init(&$backend) {
                Ok(()) => 0,
                Err(_) => 1,
            }
        }

        #[allow(clippy::missing_safety_doc)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn FsFindFirstW(
            path: *const u16,
            data: *mut $crate::abi::FindData,
        ) -> *mut ::std::ffi::c_void {
            let backend = &$backend;
            let Some(path) = (unsafe { $crate::abi::read_wide(path) }).filter(|_| !data.is_null())
            else {
                $crate::__tracing::error!("null WFX listing path or output buffer");
                return $crate::abi::INVALID_HANDLE_VALUE;
            };
            match $crate::FileSystem::list(backend, &path) {
                Ok(entries) => unsafe { $crate::first(entries, data) },
                Err(_) => $crate::abi::INVALID_HANDLE_VALUE,
            }
        }

        #[allow(clippy::missing_safety_doc)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn FsFindNextW(
            handle: *mut ::std::ffi::c_void,
            data: *mut $crate::abi::FindData,
        ) -> i32 {
            unsafe { $crate::next(handle, data) }
        }

        #[allow(clippy::missing_safety_doc)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn FsGetFileW(
            remote_name: *const u16,
            local_name: *const u16,
            copy_flags: i32,
            _remote_info: *mut $crate::abi::RemoteInfo,
        ) -> i32 {
            let backend = &$backend;
            let (Some(remote), Some(local)) =
                (unsafe { $crate::abi::read_wide(remote_name) }, unsafe {
                    $crate::abi::read_wide(local_name)
                })
            else {
                $crate::__tracing::error!("null WFX remote or local download path");
                return $crate::FileError::NotFound.code();
            };
            if copy_flags & ($crate::abi::FS_COPYFLAGS_RESUME | $crate::abi::FS_COPYFLAGS_MOVE) != 0
            {
                return $crate::abi::FS_FILE_NOTSUPPORTED;
            }
            match $crate::FileSystem::get(
                backend,
                &remote,
                ::std::path::Path::new(&local),
                copy_flags & $crate::abi::FS_COPYFLAGS_OVERWRITE != 0,
            ) {
                Ok(()) => $crate::abi::FS_FILE_OK,
                Err(error) => ::std::convert::Into::<$crate::FileError>::into(error).code(),
            }
        }

        // Pin the generated signatures to the shared ABI definitions.
        const _: $crate::abi::FsInitW = FsInitW;
        const _: $crate::abi::FsFindFirstW = FsFindFirstW;
        const _: $crate::abi::FsFindNextW = FsFindNextW;
        const _: $crate::abi::FsGetFileW = FsGetFileW;
    };
}
