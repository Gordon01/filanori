//! WFX SDK types and directory-entry encoding.

use crate::filesystem::Entry;
use std::ffi::c_void;

/// <https://ghisler.github.io/WFX-SDK/progressproc.htm>
pub type ProgressProc<C> = Option<unsafe extern "C" fn(i32, *mut C, *mut C, i32) -> i32>;
/// <https://ghisler.github.io/WFX-SDK/logproc.htm>
pub type LogProc<C> = Option<unsafe extern "C" fn(i32, i32, *mut C)>;
/// <https://ghisler.github.io/WFX-SDK/requestproc.htm>
pub type RequestProc<C> =
    Option<unsafe extern "C" fn(i32, i32, *mut C, *mut C, *mut C, i32) -> i32>;

/// SDK listing failure sentinel (-1); also returned for empty listings here.
pub const INVALID_HANDLE_VALUE: *mut c_void = usize::MAX as *mut c_void;
const MAX_PATH: usize = 260;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

/// Packed listing data based on [WIN32_FIND_DATA](https://ghisler.github.io/WFX-SDK/win32_find_data.htm); Windows layout is unverified.
#[derive(Clone, Copy)]
#[repr(C, packed)]
pub struct FindData<C> {
    /// Directory (0x10) or normal-file (0x80) attribute.
    pub attributes: u32,
    /// Creation/access/write FILETIMEs as [low, high]; currently all zero.
    pub times: [[u32; 2]; 3],
    /// Upper 32 bits of the file size.
    pub size_high: u32,
    /// Lower 32 bits of the file size.
    pub size_low: u32,
    /// Reserved SDK fields, zeroed.
    pub reserved: [u32; 2],
    /// NUL-terminated name, truncated to 259 encoded units.
    pub file_name: [C; MAX_PATH],
    /// Unused alternate name, zeroed.
    pub alternate_file_name: [C; 14],
}

/// Byte-oriented listing data; this crate encodes names as UTF-8.
pub type FindDataA = FindData<u8>;
/// UTF-16 listing data.
pub type FindDataW = FindData<u16>;

const _: () = assert!(size_of::<FindDataA>() == 318 && size_of::<FindDataW>() == 592);

impl<C: Copy + Default> FindData<C> {
    #[doc(hidden)]
    pub fn new(entry: &Entry, name: impl Iterator<Item = C>) -> Self {
        let (attributes, size) = match entry.is_directory {
            true => (FILE_ATTRIBUTE_DIRECTORY, 0),
            false => (FILE_ATTRIBUTE_NORMAL, entry.size),
        };
        let mut file_name = [C::default(); MAX_PATH];
        for (dst, c) in file_name.iter_mut().take(MAX_PATH - 1).zip(name) {
            *dst = c;
        }
        Self {
            attributes,
            times: [[0; 2]; 3],
            size_high: (size >> 32) as u32,
            size_low: size as u32,
            reserved: [0; 2],
            file_name,
            alternate_file_name: [C::default(); 14],
        }
    }
}
