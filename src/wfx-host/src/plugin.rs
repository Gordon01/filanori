//! The safe host API: loading a plugin and replaying DC's call sequences.

use std::ffi::c_void;
use std::path::Path;

use libloading::Library;
use wfx::abi::{
    FILE_ATTRIBUTE_DIRECTORY, FS_COPYFLAGS_OVERWRITE, FS_FILE_EXISTS, FS_FILE_NOTSUPPORTED,
    FsFindClose, FsFindFirstW, FsFindNextW, FsGetDefRootName, FsGetFileW, FsInitW,
    INVALID_HANDLE_VALUE, RemoteInfo,
};
use widestring::U16CString;

use crate::abi::{log, progress, request};
use crate::buffer::{guarded, read_find_data, until_nul};
use crate::error::LoadError;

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

/// What [`Plugin::copy_out`] answers when the local file already exists.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OnExists {
    /// Keep the local file and return `FS_FILE_EXISTS`.
    Fail,
    /// Retry with `FS_COPYFLAGS_OVERWRITE`.
    Overwrite,
}

/// One listing entry decoded from `WIN32_FIND_DATA`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    /// Decoded file name.
    pub name: String,
    /// Raw `dwFileAttributes`.
    pub attributes: u32,
    /// 64-bit size from the high/low halves.
    pub size: u64,
    /// `ftLastWriteTime` as `[low, high]`.
    pub last_write: [u32; 2],
}

impl Entry {
    /// Whether the directory attribute is set.
    #[must_use]
    pub fn is_directory(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }
}

/// An open `FsFindFirstW` enumeration; close with [`Plugin::find_close`].
#[derive(Debug)]
#[must_use = "an unclosed handle leaks the plugin's enumeration"]
pub struct Handle {
    raw: *mut c_void,
    library: *const Library,
}

/// Result of a successful [`Plugin::find_first`].
#[derive(Debug)]
pub struct Found {
    /// The open enumeration.
    pub handle: Handle,
    /// The first entry.
    pub entry: Entry,
}

/// A loaded plugin with all exports resolved.
///
/// Requires Unicode (`W`) exports; ANSI-only plugins are not supported.
///
/// Libraries are never unloaded, since plugins with threads or TLS may not survive it.
///
/// ```no_run
/// use wfx_host::Plugin;
///
/// # fn main() -> Result<(), wfx_host::LoadError> {
/// // SAFETY: this library is trusted to implement the WFX ABI.
/// let plugin = unsafe { Plugin::load("plugin.wfx") }?;
/// assert_eq!(plugin.init(0), 0);
/// let entries = plugin.list("/");
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy)]
pub struct Plugin {
    library: &'static Library,
    init: FsInitW,
    first: FsFindFirstW,
    next: FsFindNextW,
    get_file: Option<FsGetFileW>,
    root_name: Option<FsGetDefRootName>,
    find_close: FsFindClose,
}

impl Plugin {
    /// Loads a plugin and resolves its exports.
    ///
    /// Requires `FsInitW`, `FsFindFirstW`, `FsFindNextW`, and `FsFindClose`.
    /// `FsGetFileW` and `FsGetDefRootName` are optional; there is no ANSI fallback.
    ///
    /// # Safety
    /// Loading runs the library's initializers, and every later call trusts
    /// that its `Fs*` exports have the WFX ABI signatures.
    pub unsafe fn load(path: impl AsRef<Path>) -> Result<Self, LoadError> {
        // SAFETY: the caller vouches for the library's initializers.
        let library = unsafe { Library::new(path.as_ref()) }.map_err(LoadError::Library)?;
        let library: &'static Library = Box::leak(Box::new(library));
        // SAFETY: the caller vouches for the export signatures.
        unsafe {
            Ok(Self {
                library,
                init: symbol(library, "FsInitW").ok_or(LoadError::MissingExports)?,
                first: symbol(library, "FsFindFirstW").ok_or(LoadError::MissingExports)?,
                next: symbol(library, "FsFindNextW").ok_or(LoadError::MissingExports)?,
                get_file: symbol(library, "FsGetFileW"),
                root_name: symbol(library, "FsGetDefRootName"),
                find_close: symbol(library, "FsFindClose").ok_or(LoadError::MissingExports)?,
            })
        }
    }

    #[must_use]
    pub fn init(&self, number: i32) -> i32 {
        unsafe { (self.init)(number, Some(progress), Some(log), Some(request)) }
    }

    /// Calls `FsGetDefRootName` with a `max_len`-byte buffer; `None` if not exported.
    ///
    /// The export is optional; hosts then fall back to the library name.
    ///
    /// # Panics
    /// If `max_len` exceeds `i32`, the plugin overruns the buffer, or omits the NUL.
    #[must_use]
    pub fn root_name(&self, max_len: usize) -> Option<String> {
        let get = self.root_name?;
        let len = i32::try_from(max_len).expect("max_len fits in i32");
        // SAFETY: `ptr` points to `max_len` writable bytes; overruns are detected.
        let bytes = guarded(max_len, |ptr| unsafe { get(ptr.cast(), len) });
        Some(String::from_utf8_lossy(until_nul(&bytes)).into_owned())
    }

    /// `FsFindFirstW`; `None` means `INVALID_HANDLE_VALUE`.
    ///
    /// # Panics
    /// If `path` contains NUL or the plugin overruns `WIN32_FIND_DATA` or omits the NUL.
    #[must_use]
    pub fn find_first(&self, path: &str) -> Option<Found> {
        let path = U16CString::from_str(path).expect("NUL in path");
        let mut raw = INVALID_HANDLE_VALUE;
        let entry = read_find_data(|data| {
            // SAFETY: `path` is NUL-terminated and `data` is a guarded `FindData`.
            raw = unsafe { (self.first)(path.as_ptr(), data) };
            raw != INVALID_HANDLE_VALUE
        })?;
        let library = self.library;
        Some(Found {
            handle: Handle { raw, library },
            entry,
        })
    }

    /// `FsFindNextW`; `None` when the plugin reports no more entries.
    ///
    /// # Panics
    /// If `handle` belongs to another plugin, or the plugin overruns
    /// `WIN32_FIND_DATA` or omits the NUL.
    #[must_use]
    pub fn find_next(&self, handle: &Handle) -> Option<Entry> {
        self.check_owner(handle);
        // SAFETY: `raw` came from this plugin's `FsFindFirstW` and is still open.
        read_find_data(|data| unsafe { (self.next)(handle.raw, data) } != 0)
    }

    /// `FsFindClose`, consuming the handle.
    ///
    /// # Panics
    /// If `handle` belongs to another plugin.
    #[must_use]
    pub fn find_close(&self, handle: Handle) -> i32 {
        self.check_owner(&handle);
        self.close_raw(handle.raw)
    }

    /// `FsFindClose(INVALID_HANDLE_VALUE)`, which plugins must tolerate.
    #[must_use]
    pub fn close_invalid(&self) -> i32 {
        self.close_raw(INVALID_HANDLE_VALUE)
    }

    fn check_owner(&self, handle: &Handle) {
        assert!(
            std::ptr::eq(handle.library, self.library),
            "handle belongs to another plugin"
        );
    }

    fn close_raw(&self, raw: *mut c_void) -> i32 {
        // SAFETY: `raw` is an open handle of this plugin or `INVALID_HANDLE_VALUE`.
        unsafe { (self.find_close)(raw) }
    }

    /// Lists a directory like DC's list operation; `None` if `FsFindFirstW` fails.
    ///
    /// # Panics
    /// Like [`Plugin::find_first`].
    #[must_use]
    pub fn list(&self, path: &str) -> Option<Vec<Entry>> {
        let Found { handle, entry } = self.find_first(path)?;
        let entries: Vec<Entry> = std::iter::once(entry)
            .chain(std::iter::from_fn(|| self.find_next(&handle)))
            .filter(|entry| entry.name != ".")
            .collect();
        // DC ignores the result of `FsFindClose`.
        let _ = self.find_close(handle);
        Some(entries)
    }

    /// Raw `FsGetFileW` call with zeroed remote info; returns the `FS_FILE_*` code.
    ///
    /// `FS_FILE_NOTSUPPORTED` if the plugin does not export it.
    ///
    /// # Panics
    /// If `local` is not UTF-8 or either path contains NUL.
    #[must_use]
    pub fn get_file(&self, remote: &str, local: &Path, flags: i32) -> i32 {
        let local = local.to_str().expect("UTF-8 local path");
        let Some(get) = self.get_file else {
            return FS_FILE_NOTSUPPORTED;
        };
        let remote = U16CString::from_str(remote).expect("NUL in path");
        let local = U16CString::from_str(local).expect("NUL in path");
        let mut info = RemoteInfo::default();
        // SAFETY: both paths are NUL-terminated and `info` is a valid `RemoteInfo`.
        unsafe { get(remote.as_ptr(), local.as_ptr(), flags, &mut info) }
    }

    /// DC copy-out: `FsGetFileW`, retried with overwrite on `FS_FILE_EXISTS` if allowed.
    ///
    /// # Panics
    /// Like [`Plugin::get_file`].
    #[must_use]
    pub fn copy_out(&self, remote: &str, local: &Path, on_exists: OnExists) -> i32 {
        match (self.get_file(remote, local, 0), on_exists) {
            (FS_FILE_EXISTS, OnExists::Overwrite) => {
                self.get_file(remote, local, FS_COPYFLAGS_OVERWRITE)
            }
            (code, _) => code,
        }
    }
}
