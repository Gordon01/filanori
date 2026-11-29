//! A loaded plugin library and DC's `TWfxModule` wrappers around its exports.

use std::ffi::c_void;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

use libloading::Library;
use wfx::abi::{
    self, CryptProc, DefaultParams, FS_EXEC_SYMLINK, FS_FILE_NOTSUPPORTED, FS_ICON_EXTRACTED,
    FS_ICON_EXTRACTED_DESTROY, FS_ICON_FORMAT_BINARY, FS_ICON_FORMAT_FILE, FS_ICON_USEDEFAULT,
    FS_ICONFLAG_BACKGROUND, FS_ICONFLAG_SMALL, FS_STATUS_END, FS_STATUS_OP_MKDIR, FS_STATUS_START,
    FileTime, FindData, INVALID_HANDLE_VALUE, LogProc, MAX_PATH, ProgressProc, RemoteInfo,
    RequestProc, WfxIcon,
};

use crate::buffer::{decode, guarded, guarded_wide, until_nul, wide};
use crate::error::LoadError;

/// DC's internal success code for wrappers such as `WfxMkDir`.
pub const WFX_SUCCESS: i32 = 0;
/// DC's internal code for a missing export.
pub const WFX_NOTSUPPORTED: i32 = -10;
/// DC's internal failure code.
pub const WFX_ERROR: i32 = -20;

#[cfg(unix)]
const PASCAL_FIND_DATA_PATH_LEN: usize = 1024;
#[cfg(unix)]
const FIND_DATA_BUFFER_LEN: usize =
    size_of::<FindData>() + 2 * (PASCAL_FIND_DATA_PATH_LEN - MAX_PATH);
#[cfg(not(unix))]
const FIND_DATA_BUFFER_LEN: usize = size_of::<FindData>();

/// Serializes icon extraction like DC's icon mutex (FR-026).
static ICON_LOCK: Mutex<()> = Mutex::new(());

/// Resolved exports; only the Unicode family and unpaired functions are used.
#[derive(Clone, Copy)]
pub(crate) struct Exports {
    pub init: abi::FsInitW,
    pub find_first: abi::FsFindFirstW,
    pub find_next: abi::FsFindNextW,
    pub find_close: abi::FsFindClose,
    pub root_name: Option<abi::FsGetDefRootName>,
    pub set_default_params: Option<abi::FsSetDefaultParams>,
    pub background_flags: Option<abi::FsGetBackgroundFlags>,
    pub set_crypt_callback: Option<abi::FsSetCryptCallbackW>,
    pub status_info: Option<abi::FsStatusInfoW>,
    pub get_file: Option<abi::FsGetFileW>,
    pub put_file: Option<abi::FsPutFileW>,
    pub ren_mov_file: Option<abi::FsRenMovFileW>,
    pub mkdir: Option<abi::FsMkDirW>,
    pub delete_file: Option<abi::FsDeleteFileW>,
    pub remove_dir: Option<abi::FsRemoveDirW>,
    pub set_attr: Option<abi::FsSetAttrW>,
    pub set_time: Option<abi::FsSetTimeW>,
    pub execute_file: Option<abi::FsExecuteFileW>,
    pub disconnect: Option<abi::FsDisconnectW>,
    pub local_name: Option<abi::FsGetLocalNameW>,
    pub links_to_local: Option<abi::FsLinksToLocalFiles>,
    pub extract_icon: Option<abi::FsExtractCustomIconW>,
}

/// Resolves `export` as a `T` (a function pointer).
///
/// # Safety
/// `T` must match the export's real signature.
unsafe fn symbol<T: Copy>(library: &Library, export: &str) -> Option<T> {
    // SAFETY: forwarded to the caller; leaked libraries keep the pointer valid.
    unsafe { library.get::<T>(export.as_bytes()) }
        .ok()
        .map(|symbol| *symbol)
}

impl Exports {
    /// # Safety
    /// Every export present must have its WFX signature.
    unsafe fn resolve(library: &Library) -> Result<Self, LoadError> {
        macro_rules! required {
            ($name:literal) => {
                // SAFETY: forwarded to the caller.
                unsafe { symbol(library, $name) }.ok_or(LoadError::MissingExport($name))?
            };
        }
        macro_rules! optional {
            ($name:literal) => {
                // SAFETY: forwarded to the caller.
                unsafe { symbol(library, $name) }
            };
        }
        Ok(Self {
            init: required!("FsInitW"),
            find_first: required!("FsFindFirstW"),
            find_next: required!("FsFindNextW"),
            find_close: required!("FsFindClose"),
            root_name: optional!("FsGetDefRootName"),
            set_default_params: optional!("FsSetDefaultParams"),
            background_flags: optional!("FsGetBackgroundFlags"),
            set_crypt_callback: optional!("FsSetCryptCallbackW"),
            status_info: optional!("FsStatusInfoW"),
            get_file: optional!("FsGetFileW"),
            put_file: optional!("FsPutFileW"),
            ren_mov_file: optional!("FsRenMovFileW"),
            mkdir: optional!("FsMkDirW"),
            delete_file: optional!("FsDeleteFileW"),
            remove_dir: optional!("FsRemoveDirW"),
            set_attr: optional!("FsSetAttrW"),
            set_time: optional!("FsSetTimeW"),
            execute_file: optional!("FsExecuteFileW"),
            disconnect: optional!("FsDisconnectW"),
            local_name: optional!("FsGetLocalNameW"),
            links_to_local: optional!("FsLinksToLocalFiles"),
            extract_icon: optional!("FsExtractCustomIconW"),
        })
    }
}

/// An open `FsFindFirstW` enumeration; close it with [`Module::find_close`].
#[derive(Debug)]
#[must_use = "an unclosed handle leaks the plugin's enumeration"]
pub struct FindHandle(*mut c_void);

/// Result of [`Module::extract_icon`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Icon {
    /// `FS_ICON_*` result.
    pub result: i32,
    /// Remote name, read back after `FS_ICON_EXTRACTED[_DESTROY]`.
    pub name: String,
    /// `FS_ICON_FORMAT_*` from the descriptor.
    pub format: usize,
    /// Copied data for binary icons, or the file path bytes for file icons.
    pub data: Option<Vec<u8>>,
}

/// A loaded WFX library (DC's `TWfxModule`); never unloaded.
pub struct Module {
    path: PathBuf,
    exports: Exports,
    ini: PathBuf,
    background_flags: AtomicI32,
}

impl std::fmt::Debug for Module {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Module")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Module {
    /// Loads a library, resolves its exports, and runs VFS initialization (FR-004).
    ///
    /// Requires `FsInitW`, `FsFindFirstW`, `FsFindNextW`, and `FsFindClose`;
    /// there is no ANSI fallback.
    ///
    /// # Safety
    /// Loading runs the library's initializers, and every later call trusts
    /// that its `Fs*` exports have the WFX ABI signatures.
    pub unsafe fn load(path: &Path, ini: &Path) -> Result<Self, LoadError> {
        // SAFETY: the caller vouches for the library's initializers.
        let library = unsafe { Library::new(path) }.map_err(LoadError::Library)?;
        // SAFETY: the caller vouches for the export signatures.
        let exports = unsafe { Exports::resolve(&library) }?;
        // Plugins with threads or TLS may not survive unloading.
        std::mem::forget(library);
        let module = Self {
            path: path.to_owned(),
            exports,
            ini: ini.to_owned(),
            background_flags: AtomicI32::new(0),
        };
        module.vfs_init();
        Ok(module)
    }

    /// The library path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn exports(&self) -> &Exports {
        &self.exports
    }

    /// Background flags stored by the last VFS initialization (0 if not exported).
    #[must_use]
    pub fn background_flags(&self) -> i32 {
        self.background_flags.load(Ordering::Relaxed)
    }

    /// `VFSInit`: default parameters (v2.0, `wfx.ini`), then background flags.
    pub(crate) fn vfs_init(&self) {
        if let Some(set) = self.exports.set_default_params {
            let mut params = DefaultParams {
                size: size_of::<DefaultParams>() as i32,
                version_low: 0,
                version_high: 2,
                default_ini_name: [0; MAX_PATH],
            };
            let ini = self.ini.as_os_str().as_bytes();
            for (dst, &byte) in params.default_ini_name[..MAX_PATH - 1].iter_mut().zip(ini) {
                *dst = byte as std::ffi::c_char;
            }
            // SAFETY: `params` is a valid `FsDefaultParamStruct`.
            unsafe { set(&mut params) };
        }
        let flags = self.exports.background_flags.map_or(0, |get| {
            // SAFETY: no arguments.
            unsafe { get() }
        });
        self.background_flags.store(flags, Ordering::Relaxed);
    }

    pub(crate) fn init(
        &self,
        number: i32,
        progress: ProgressProc,
        log: LogProc,
        request: RequestProc,
    ) -> i32 {
        // SAFETY: the callbacks live for the whole process.
        unsafe { (self.exports.init)(number, progress, log, request) }
    }

    pub(crate) fn set_crypt_callback(&self, crypt: CryptProc, number: i32, flags: i32) {
        if let Some(set) = self.exports.set_crypt_callback {
            // SAFETY: the callback lives for the whole process.
            unsafe { set(crypt, number, flags) };
        }
    }

    /// `FsGetDefRootName` with a 260-byte buffer and `maxlen=260`; `None` if not exported.
    ///
    /// # Panics
    /// If the plugin overruns the buffer or omits the NUL.
    #[must_use]
    pub fn root_name(&self) -> Option<String> {
        let get = self.exports.root_name?;
        let bytes = guarded(MAX_PATH, 0xa5_u8, &[], |ptr| {
            // SAFETY: `ptr` points to `MAX_PATH` writable bytes; overruns are detected.
            unsafe { get(ptr.cast(), MAX_PATH as i32) }
        });
        Some(String::from_utf8_lossy(until_nul(&bytes)).into_owned())
    }

    /// `FsFindFirstW`; `None` means the invalid handle.
    ///
    /// # Panics
    /// If `path` contains NUL or the plugin overruns the find record.
    #[must_use]
    pub fn find_first(&self, path: &str) -> Option<(FindHandle, FindData)> {
        let path = wide(path);
        let mut handle = INVALID_HANDLE_VALUE;
        let data = read_find_data(|data| {
            // SAFETY: `path` is NUL-terminated and `data` is a guarded `FindData`.
            handle = unsafe { (self.exports.find_first)(path.as_ptr(), data) };
            handle != INVALID_HANDLE_VALUE
        })?;
        Some((FindHandle(handle), data))
    }

    /// `FsFindNextW`; `None` when it returns false.
    #[must_use]
    pub fn find_next(&self, handle: &FindHandle) -> Option<FindData> {
        // SAFETY: the handle came from this module's `FsFindFirstW` and is open.
        read_find_data(|data| unsafe { (self.exports.find_next)(handle.0, data) } != 0)
    }

    /// `FsFindClose`; DC ignores the result.
    pub fn find_close(&self, handle: FindHandle) -> i32 {
        // SAFETY: the handle is open and is consumed here.
        unsafe { (self.exports.find_close)(handle.0) }
    }

    /// `FsStatusInfoW`; no effect when not exported.
    pub fn status(&self, path: &str, start_end: i32, operation: i32) {
        if let Some(status) = self.exports.status_info {
            let path = wide(path);
            // SAFETY: `path` is NUL-terminated.
            unsafe { status(path.as_ptr(), start_end, operation) };
        }
    }

    /// `FsGetFileW`; `FS_FILE_NOTSUPPORTED` when not exported.
    pub fn get_file(&self, remote: &str, local: &str, flags: i32, info: &mut RemoteInfo) -> i32 {
        let Some(get) = self.exports.get_file else {
            return FS_FILE_NOTSUPPORTED;
        };
        let (remote, local) = (wide(remote), wide(local));
        // SAFETY: both paths are NUL-terminated and `info` is valid.
        unsafe { get(remote.as_ptr(), local.as_ptr(), flags, info) }
    }

    /// `FsPutFileW`; `FS_FILE_NOTSUPPORTED` when not exported.
    pub fn put_file(&self, local: &str, remote: &str, flags: i32) -> i32 {
        let Some(put) = self.exports.put_file else {
            return FS_FILE_NOTSUPPORTED;
        };
        let (local, remote) = (wide(local), wide(remote));
        // SAFETY: both paths are NUL-terminated.
        unsafe { put(local.as_ptr(), remote.as_ptr(), flags) }
    }

    /// `FsRenMovFileW`; `FS_FILE_NOTSUPPORTED` when not exported.
    pub fn ren_mov_file(
        &self,
        old: &str,
        new: &str,
        is_move: bool,
        overwrite: bool,
        info: &mut RemoteInfo,
    ) -> i32 {
        let Some(ren_mov) = self.exports.ren_mov_file else {
            return FS_FILE_NOTSUPPORTED;
        };
        let (old, new) = (wide(old), wide(new));
        // SAFETY: both paths are NUL-terminated and `info` is valid.
        unsafe {
            ren_mov(
                old.as_ptr(),
                new.as_ptr(),
                is_move.into(),
                overwrite.into(),
                info,
            )
        }
    }

    /// `WfxMkDir`: MKDIR status on `base` around `FsMkDirW(dir)`.
    ///
    /// Returns [`WFX_SUCCESS`], [`WFX_ERROR`], or [`WFX_NOTSUPPORTED`].
    pub fn mkdir(&self, base: &str, dir: &str) -> i32 {
        let Some(mkdir) = self.exports.mkdir else {
            return WFX_NOTSUPPORTED;
        };
        self.status(base, FS_STATUS_START, FS_STATUS_OP_MKDIR);
        let dir = wide(dir);
        // SAFETY: `dir` is NUL-terminated.
        let result = match unsafe { mkdir(dir.as_ptr()) } {
            0 => WFX_ERROR,
            _ => WFX_SUCCESS,
        };
        self.status(base, FS_STATUS_END, FS_STATUS_OP_MKDIR);
        result
    }

    fn path_bool(
        &self,
        export: Option<unsafe extern "C" fn(*const u16) -> i32>,
        path: &str,
    ) -> bool {
        export.is_some_and(|call| {
            let path = wide(path);
            // SAFETY: `path` is NUL-terminated.
            unsafe { call(path.as_ptr()) != 0 }
        })
    }

    /// `FsDeleteFileW`; false when not exported.
    pub fn delete_file(&self, path: &str) -> bool {
        self.path_bool(self.exports.delete_file, path)
    }

    /// `FsRemoveDirW`; false when not exported.
    pub fn remove_dir(&self, path: &str) -> bool {
        self.path_bool(self.exports.remove_dir, path)
    }

    /// `FsDisconnectW`; false when not exported.
    pub fn disconnect(&self, root: &str) -> bool {
        self.path_bool(self.exports.disconnect, root)
    }

    /// `FsSetAttrW`; false when not exported.
    pub fn set_attr(&self, path: &str, attributes: i32) -> bool {
        self.exports.set_attr.is_some_and(|set| {
            let path = wide(path);
            // SAFETY: `path` is NUL-terminated.
            unsafe { set(path.as_ptr(), attributes) != 0 }
        })
    }

    /// `FsSetTimeW` with null pointers for `None` times; false when not exported.
    pub fn set_time(
        &self,
        path: &str,
        creation: Option<FileTime>,
        access: Option<FileTime>,
        write: Option<FileTime>,
    ) -> bool {
        self.exports.set_time.is_some_and(|set| {
            let path = wide(path);
            let mut times = [creation, access, write];
            let [c, a, w] = times.each_mut().map(|time| {
                time.as_mut()
                    .map_or(std::ptr::null_mut(), |t| t as *mut FileTime)
            });
            // SAFETY: `path` is NUL-terminated; times are null or valid.
            unsafe { set(path.as_ptr(), c, a, w) != 0 }
        })
    }

    /// `WfxExecuteFile`; returns the result and the (possibly rewritten) name.
    ///
    /// The buffer has `MAX_PATH` units, or more for longer names, where DC would overflow.
    /// The name is read back only for `FS_EXEC_SYMLINK`. Missing export: [`WFX_NOTSUPPORTED`].
    pub fn execute(&self, remote: &str, verb: &str) -> (i32, String) {
        let Some(execute) = self.exports.execute_file else {
            return (WFX_NOTSUPPORTED, remote.to_owned());
        };
        let verb = wide(verb);
        let len = MAX_PATH.max(remote.encode_utf16().count() + 1);
        let mut result = 0;
        let buffer = guarded_wide(len, remote, |ptr| {
            // SAFETY: `ptr` holds `len` units with the NUL-terminated name.
            result = unsafe { execute(std::ptr::null_mut(), ptr, verb.as_ptr()) };
        });
        let name = match result {
            FS_EXEC_SYMLINK => decode(&buffer),
            _ => remote.to_owned(),
        };
        (result, name)
    }

    /// `WfxGetLocalName`: a `MAX_PATH`-unit buffer, read back when true.
    pub fn local_name(&self, remote: &str) -> Option<String> {
        let get = self.exports.local_name?;
        let len = MAX_PATH.max(remote.encode_utf16().count() + 1);
        let mut found = false;
        let buffer = guarded_wide(len, remote, |ptr| {
            // SAFETY: `ptr` holds `len` units with the NUL-terminated name.
            found = unsafe { get(ptr, MAX_PATH as i32) } != 0;
        });
        found.then(|| decode(&buffer))
    }

    /// `FsLinksToLocalFiles`; false when not exported.
    #[must_use]
    pub fn links_to_local(&self) -> bool {
        self.exports.links_to_local.is_some_and(|get| {
            // SAFETY: no arguments.
            unsafe { get() != 0 }
        })
    }

    /// `WfxExtractCustomIcon` (FR-026): BACKGROUND, plus SMALL at 16 px, under a mutex.
    pub fn extract_icon(&self, remote: &str, size: usize) -> Icon {
        let Some(extract) = self.exports.extract_icon else {
            return Icon {
                result: FS_ICON_USEDEFAULT,
                name: remote.to_owned(),
                format: 0,
                data: None,
            };
        };
        let mut flags = FS_ICONFLAG_BACKGROUND;
        if size == 16 {
            flags += FS_ICONFLAG_SMALL;
        }
        let mut icon = WfxIcon {
            size,
            ..WfxIcon::default()
        };
        let name: String = remote
            .chars()
            .scan(0, |units, c| {
                *units += c.len_utf16();
                (*units <= MAX_PATH).then_some(c)
            })
            .collect();
        let _lock = ICON_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut result = 0;
        let buffer = guarded_wide(MAX_PATH + 1, &name, |ptr| {
            // SAFETY: `ptr` holds `MAX_PATH + 1` units; `icon` is a valid descriptor.
            result = unsafe { extract(ptr, flags, &mut icon) };
        });
        let extracted = matches!(result, FS_ICON_EXTRACTED | FS_ICON_EXTRACTED_DESTROY);
        let data = (extracted && !icon.pointer.is_null()).then(|| match icon.format {
            // SAFETY: the plugin returned `size` readable bytes.
            FS_ICON_FORMAT_BINARY => unsafe {
                std::slice::from_raw_parts(icon.pointer.cast::<u8>(), icon.size).to_vec()
            },
            // SAFETY: file icons point to a NUL-terminated path.
            FS_ICON_FORMAT_FILE => unsafe { std::ffi::CStr::from_ptr(icon.pointer.cast()) }
                .to_bytes()
                .to_vec(),
            _ => Vec::new(),
        });
        if result == FS_ICON_EXTRACTED_DESTROY
            && let Some(free) = icon.free
        {
            // SAFETY: the plugin hands ownership to the host for destruction.
            unsafe { free(icon.pointer) };
        }
        Icon {
            result,
            name: if extracted { decode(&buffer) } else { name },
            format: icon.format,
            data,
        }
    }
}

/// Lets the plugin fill a guarded find-data buffer; returns it when `call` reports success.
fn read_find_data(call: impl FnOnce(*mut FindData) -> bool) -> Option<FindData> {
    let mut found = false;
    let bytes = guarded(FIND_DATA_BUFFER_LEN, 0xa5_u8, &[], |ptr| {
        found = call(ptr.cast());
    });
    // SAFETY: `bytes` contains at least the shared packed `FindData` prefix.
    found.then(|| unsafe { bytes.as_ptr().cast::<FindData>().read_unaligned() })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn accepts_double_commander_unix_find_data_record() {
        let mut expected = FindData::default();
        expected.set_name("ftp-entry");

        let data = read_find_data(|ptr| {
            // SAFETY: this models the Pascal SDK clearing its 1,024-unit name record.
            unsafe {
                ptr.cast::<u8>().write_bytes(0, FIND_DATA_BUFFER_LEN);
                ptr.cast::<FindData>().write(expected);
            }
            true
        })
        .unwrap();

        assert_eq!(data.name(), "ftp-entry");
    }
}
