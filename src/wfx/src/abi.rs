//! The WFX ABI: types, constants and export signatures shared by plugins and hosts.

use crate::filesystem::Entry;
use std::ffi::{c_char, c_void};
use std::mem::offset_of;

/// UTF-16 [`tProgressProcW`](https://ghisler.github.io/WFX-SDK/progressproc.htm).
pub type ProgressProc = Option<unsafe extern "C" fn(i32, *mut u16, *mut u16, i32) -> i32>;
/// UTF-16 [`tLogProcW`](https://ghisler.github.io/WFX-SDK/logproc.htm).
pub type LogProc = Option<unsafe extern "C" fn(i32, i32, *mut u16)>;
/// UTF-16 [`tRequestProcW`](https://ghisler.github.io/WFX-SDK/requestproc.htm).
pub type RequestProc =
    Option<unsafe extern "C" fn(i32, i32, *mut u16, *mut u16, *mut u16, i32) -> i32>;

pub type FsInitW = unsafe extern "C" fn(i32, ProgressProc, LogProc, RequestProc) -> i32;
pub type FsFindFirstW = unsafe extern "C" fn(*const u16, *mut FindData) -> *mut c_void;
pub type FsFindNextW = unsafe extern "C" fn(*mut c_void, *mut FindData) -> i32;
pub type FsFindClose = unsafe extern "C" fn(*mut c_void) -> i32;
pub type FsGetFileW = unsafe extern "C" fn(*const u16, *const u16, i32, *mut RemoteInfo) -> i32;
pub type FsGetDefRootName = unsafe extern "C" fn(*mut c_char, i32);

/// Listing failure sentinel (-1); also returned for empty listings here.
pub const INVALID_HANDLE_VALUE: *mut c_void = usize::MAX as *mut c_void;
/// Name buffer length in [`FindData`]; also the root-name buffer size hosts pass.
pub const MAX_PATH: usize = 260;
/// Directory attribute.
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
/// Normal-file attribute.
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

/// `FsGetFileW` succeeded.
pub const FS_FILE_OK: i32 = 0;
/// Local file exists and resume is not supported.
pub const FS_FILE_EXISTS: i32 = 1;
/// Remote file not found.
pub const FS_FILE_NOTFOUND: i32 = 2;
/// Remote read failed.
pub const FS_FILE_READERROR: i32 = 3;
/// Local write failed.
pub const FS_FILE_WRITEERROR: i32 = 4;
/// The user aborted the transfer.
pub const FS_FILE_USERABORT: i32 = 5;
/// Operation (e.g. resume) is not supported.
pub const FS_FILE_NOTSUPPORTED: i32 = 6;
/// Local file exists and resume is supported.
pub const FS_FILE_EXISTSRESUMEALLOWED: i32 = 7;

/// Overwrite an existing local file.
pub const FS_COPYFLAGS_OVERWRITE: i32 = 1;
/// Resume an interrupted transfer.
pub const FS_COPYFLAGS_RESUME: i32 = 2;
/// Delete the remote file after copying.
pub const FS_COPYFLAGS_MOVE: i32 = 4;

/// Packed UTF-16 [WIN32_FIND_DATA](https://ghisler.github.io/WFX-SDK/win32_find_data.htm); Windows layout is unverified.
#[derive(Clone, Copy)]
#[repr(C, packed)]
pub struct FindData {
    /// Directory (0x10) or normal-file (0x80) attribute.
    pub attributes: u32,
    /// Creation/access/write FILETIMEs as [low, high]; currently all zero.
    pub times: [[u32; 2]; 3],
    /// Upper 32 bits of the file size.
    pub size_high: u32,
    /// Lower 32 bits of the file size.
    pub size_low: u32,
    /// Reserved fields, zeroed.
    pub reserved: [u32; 2],
    /// NUL-terminated name, truncated to 259 UTF-16 units.
    pub file_name: [u16; MAX_PATH],
    /// Unused alternate name, zeroed.
    pub alternate_file_name: [u16; 14],
}

const _: () = assert!(size_of::<FindData>() == 592);
const _: () =
    assert!(offset_of!(FindData, size_low) == 32 && offset_of!(FindData, file_name) == 44);
const _: () = assert!(offset_of!(FindData, alternate_file_name) == 564);

/// [`tRemoteInfo`](https://ghisler.github.io/WFX-SDK/tremoteinfo.htm) passed to `FsGetFileW`.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct RemoteInfo {
    /// Lower 32 bits of the remote size.
    pub size_low: u32,
    /// Upper 32 bits of the remote size.
    pub size_high: u32,
    /// Remote write time as [low, high].
    pub last_write_time: [u32; 2],
    /// Remote attributes.
    pub attributes: i32,
}

const _: () = assert!(size_of::<RemoteInfo>() == 20);

impl FindData {
    #[doc(hidden)]
    pub fn new(entry: &Entry) -> Self {
        let (attributes, size) = match entry.is_directory {
            true => (FILE_ATTRIBUTE_DIRECTORY, 0),
            false => (FILE_ATTRIBUTE_NORMAL, entry.size),
        };
        let mut file_name = [0; MAX_PATH];
        for (dst, c) in file_name
            .iter_mut()
            .take(MAX_PATH - 1)
            .zip(entry.name.encode_utf16())
        {
            *dst = c;
        }
        Self {
            attributes,
            times: [[0; 2]; 3],
            size_high: (size >> 32) as u32,
            size_low: size as u32,
            reserved: [0; 2],
            file_name,
            alternate_file_name: [0; 14],
        }
    }
}
