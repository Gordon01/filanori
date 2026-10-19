//! Developer note: `@pair` generates byte/UTF-16 exports from shared bodies.
//! Decoders and name encoders differ; init/list/get call the backend directly.
//! Next/close own their listing state. No backend is stored or registered.
//! `$crate` keeps expansion hygienic; hidden public helpers and tracing are
//! re-exported for use from consumer crates. Safety contracts live in `support.rs`.

/// Generates ten read-only WFX exports; see the README for SDK limitations.
///
/// The backend expression is evaluated on each call needing a backend. Use a
/// lightweight adapter or shared place expression; construction must not initialize
/// resources. Backend methods must not panic across the C ABI. Invoke once per plugin.
/// Host callbacks are ignored; downloads interpret only the overwrite flag.
///
/// # Safety contracts
///
/// Pointer and handle requirements are documented on the ABI implementations
/// (`ansi`, `wide`, `first`, `next`, `find_close`, and `get_def_root_name`) in this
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
        $crate::export!(@pair $backend, ::std::ffi::c_char, u8, ansi, bytes,
            FsInit, FsFindFirst, FsFindNext, FsGetFile);
        $crate::export!(@pair $backend, u16, u16, wide, encode_utf16,
            FsInitW, FsFindFirstW, FsFindNextW, FsGetFileW);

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
    };
    (@pair $backend:expr, $char:ty, $unit:ty, $decode:ident, $encode:ident,
        $init:ident, $first:ident, $next:ident, $get:ident) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $init(
            _plugin_nr: i32,
            _progress_proc: $crate::ProgressProc<$char>,
            _log_proc: $crate::LogProc<$char>,
            _request_proc: $crate::RequestProc<$char>,
        ) -> i32 {
            match $crate::FileSystem::init(&$backend) {
                Ok(()) => 0,
                Err(_) => 1,
            }
        }

        #[allow(clippy::missing_safety_doc)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $first(
            path: *const $char,
            data: *mut $crate::FindData<$unit>,
        ) -> *mut ::std::ffi::c_void {
            let backend = &$backend;
            let Some(path) = (unsafe { $crate::$decode(path) }).filter(|_| !data.is_null()) else {
                $crate::__tracing::error!("null WFX listing path or output buffer");
                return $crate::INVALID_HANDLE_VALUE;
            };
            match $crate::FileSystem::list(backend, &path) {
                Ok(entries) => unsafe {
                    $crate::first(entries, data, |e| $crate::FindData::new(e, e.name.$encode()))
                },
                Err(_) => $crate::INVALID_HANDLE_VALUE,
            }
        }

        #[allow(clippy::missing_safety_doc)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $next(
            handle: *mut ::std::ffi::c_void,
            data: *mut $crate::FindData<$unit>,
        ) -> i32 {
            unsafe { $crate::next(handle, data, |e| $crate::FindData::new(e, e.name.$encode())) }
        }

        #[allow(clippy::missing_safety_doc)]
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $get(
            remote_name: *const $char,
            local_name: *const $char,
            copy_flags: i32,
            _remote_info: *mut ::std::ffi::c_void,
        ) -> i32 {
            let backend = &$backend;
            let (Some(remote), Some(local)) = (
                unsafe { $crate::$decode(remote_name) },
                unsafe { $crate::$decode(local_name) },
            ) else {
                $crate::__tracing::error!("null WFX remote or local download path");
                return $crate::FileError::NotFound.code();
            };
            match $crate::FileSystem::get(
                backend, &remote, ::std::path::Path::new(&local), copy_flags & 1 != 0,
            ) {
                Ok(()) => 0,
                Err(error) => ::std::convert::Into::<$crate::FileError>::into(error).code(),
            }
        }
    };
}
