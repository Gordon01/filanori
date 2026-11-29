//! The WFX ABI: types, constants and export signatures shared by plugins and hosts.

use crate::filesystem::Entry;
use std::ffi::{c_char, c_void};
use std::mem::offset_of;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use widestring::U16CStr;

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

/// UTF-16 `tCryptProcW(PluginNr, CryptoNr, Mode, ConnectionName, Password, MaxLen)`.
pub type CryptProc = Option<unsafe extern "C" fn(i32, i32, i32, *mut u16, *mut u16, i32) -> i32>;

/// `FsPutFileW(LocalName, RemoteName, CopyFlags)`.
pub type FsPutFileW = unsafe extern "C" fn(*const u16, *const u16, i32) -> i32;
/// `FsRenMovFileW(OldName, NewName, Move, OverWrite, RemoteInfo)`.
pub type FsRenMovFileW =
    unsafe extern "C" fn(*const u16, *const u16, Bool, Bool, *mut RemoteInfo) -> i32;
/// `FsMkDirW(Path)`.
pub type FsMkDirW = unsafe extern "C" fn(*const u16) -> Bool;
/// `FsDeleteFileW(RemoteName)`.
pub type FsDeleteFileW = unsafe extern "C" fn(*const u16) -> Bool;
/// `FsRemoveDirW(RemoteName)`.
pub type FsRemoveDirW = unsafe extern "C" fn(*const u16) -> Bool;
/// `FsSetAttrW(RemoteName, NewAttr)`.
pub type FsSetAttrW = unsafe extern "C" fn(*const u16, i32) -> Bool;
/// `FsSetTimeW(RemoteName, CreationTime, LastAccessTime, LastWriteTime)`; null times are unchanged.
pub type FsSetTimeW =
    unsafe extern "C" fn(*const u16, *mut FileTime, *mut FileTime, *mut FileTime) -> Bool;
/// `FsExecuteFileW(MainWin, RemoteName, Verb)`; `RemoteName` is a writable [`MAX_PATH`] buffer.
pub type FsExecuteFileW = unsafe extern "C" fn(*mut c_void, *mut u16, *const u16) -> i32;
/// `FsStatusInfoW(RemoteDir, InfoStartEnd, InfoOperation)`.
pub type FsStatusInfoW = unsafe extern "C" fn(*const u16, i32, i32);
/// `FsDisconnectW(DisconnectRoot)`.
pub type FsDisconnectW = unsafe extern "C" fn(*const u16) -> Bool;
/// `FsGetLocalNameW(RemoteName, MaxLen)`; rewrites `RemoteName` in place.
pub type FsGetLocalNameW = unsafe extern "C" fn(*mut u16, i32) -> Bool;
/// `FsLinksToLocalFiles()`.
pub type FsLinksToLocalFiles = unsafe extern "C" fn() -> Bool;
/// `FsSetDefaultParams(dps)`.
pub type FsSetDefaultParams = unsafe extern "C" fn(*mut DefaultParams);
/// `FsGetBackgroundFlags()`, a combination of `BG_*`.
pub type FsGetBackgroundFlags = unsafe extern "C" fn() -> i32;
/// `FsSetCryptCallbackW(pCryptProcW, CryptoNr, Flags)`.
pub type FsSetCryptCallbackW = unsafe extern "C" fn(CryptProc, i32, i32);
/// `FsExtractCustomIconW(RemoteName, ExtractFlags, TheIcon)`; `RemoteName` is a writable [`MAX_PATH`] buffer.
pub type FsExtractCustomIconW = unsafe extern "C" fn(*mut u16, i32, *mut WfxIcon) -> i32;

/// C `BOOL` (32-bit; nonzero is true).
pub type Bool = i32;
/// `FILETIME`: 100 ns intervals since 1601-01-01 UTC.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[repr(C)]
pub struct FileTime {
    /// Lower 32 bits.
    pub low: u32,
    /// Upper 32 bits.
    pub high: u32,
}

const _: () = assert!(size_of::<FileTime>() == 8 && align_of::<FileTime>() == 4);

impl FileTime {
    /// The "unknown time" sentinel (`high = 0xFFFFFFFF`, `low = 0xFFFFFFFE`).
    pub const UNKNOWN: Self = Self::from_u64(0xffff_ffff_ffff_fffe);

    /// 100 ns intervals between 1601-01-01 and the Unix epoch.
    const UNIX_EPOCH: u64 = 116_444_736_000_000_000;

    /// Splits a 64-bit value.
    #[must_use]
    pub const fn from_u64(value: u64) -> Self {
        Self {
            low: value as u32,
            high: (value >> 32) as u32,
        }
    }

    /// Joins the halves.
    #[must_use]
    pub const fn to_u64(self) -> u64 {
        (self.high as u64) << 32 | self.low as u64
    }

    /// Converts to a [`SystemTime`]; `None` before the Unix epoch.
    #[must_use]
    pub fn to_system_time(self) -> Option<SystemTime> {
        let since_epoch = self.to_u64().checked_sub(Self::UNIX_EPOCH)?;
        Some(UNIX_EPOCH + Duration::from_nanos(since_epoch.saturating_mul(100)))
    }
}

impl From<u64> for FileTime {
    fn from(value: u64) -> Self {
        Self::from_u64(value)
    }
}

impl From<FileTime> for u64 {
    fn from(time: FileTime) -> Self {
        time.to_u64()
    }
}

impl From<SystemTime> for FileTime {
    /// Exact to 100 ns; saturates at 1601-01-01.
    fn from(time: SystemTime) -> Self {
        let value = match time.duration_since(UNIX_EPOCH) {
            Ok(since) => Self::UNIX_EPOCH + (since.as_nanos() / 100) as u64,
            Err(before) => {
                Self::UNIX_EPOCH.saturating_sub((before.duration().as_nanos() / 100) as u64)
            }
        };
        Self::from_u64(value)
    }
}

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

/// Reparse-point (link) attribute.
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
/// `dwReserved0` holds a Unix `st_mode`.
pub const FILE_ATTRIBUTE_UNIX_MODE: u32 = 0x8000_0000;

/// Unix `st_mode` file-type mask, for [`FILE_ATTRIBUTE_UNIX_MODE`].
pub const S_IFMT: u32 = 0o170_000;
/// Unix directory type.
pub const S_IFDIR: u32 = 0o040_000;
/// Unix symlink type.
pub const S_IFLNK: u32 = 0o120_000;
/// Unix regular-file type.
pub const S_IFREG: u32 = 0o100_000;

/// `FsExecuteFileW` succeeded.
pub const FS_EXEC_OK: i32 = 0;
/// `FsExecuteFileW` failed.
pub const FS_EXEC_ERROR: i32 = 1;
/// The host should download and execute the file itself.
pub const FS_EXEC_YOURSELF: i32 = -1;
/// `RemoteName` was rewritten to a symlink target.
pub const FS_EXEC_SYMLINK: i32 = -2;

/// `tRequestProcW` request types.
pub const RT_OTHER: i32 = 0;
pub const RT_USERNAME: i32 = 1;
pub const RT_PASSWORD: i32 = 2;
pub const RT_ACCOUNT: i32 = 3;
pub const RT_USERNAME_FIREWALL: i32 = 4;
pub const RT_PASSWORD_FIREWALL: i32 = 5;
pub const RT_TARGET_DIR: i32 = 6;
pub const RT_URL: i32 = 7;
pub const RT_MSG_OK: i32 = 8;
pub const RT_MSG_YES_NO: i32 = 9;
pub const RT_MSG_OK_CANCEL: i32 = 10;

/// `tLogProcW` message types.
pub const MSGTYPE_CONNECT: i32 = 1;
pub const MSGTYPE_DISCONNECT: i32 = 2;
pub const MSGTYPE_DETAILS: i32 = 3;
pub const MSGTYPE_TRANSFERCOMPLETE: i32 = 4;
pub const MSGTYPE_CONNECTCOMPLETE: i32 = 5;
pub const MSGTYPE_IMPORTANTERROR: i32 = 6;
pub const MSGTYPE_OPERATIONCOMPLETE: i32 = 7;

/// `FsStatusInfoW` start/end markers.
pub const FS_STATUS_START: i32 = 0;
pub const FS_STATUS_END: i32 = 1;
/// `FsStatusInfoW` operations.
pub const FS_STATUS_OP_LIST: i32 = 1;
pub const FS_STATUS_OP_GET_SINGLE: i32 = 2;
pub const FS_STATUS_OP_GET_MULTI: i32 = 3;
pub const FS_STATUS_OP_PUT_SINGLE: i32 = 4;
pub const FS_STATUS_OP_PUT_MULTI: i32 = 5;
pub const FS_STATUS_OP_RENMOV_SINGLE: i32 = 6;
pub const FS_STATUS_OP_RENMOV_MULTI: i32 = 7;
pub const FS_STATUS_OP_DELETE: i32 = 8;
pub const FS_STATUS_OP_ATTRIB: i32 = 9;
pub const FS_STATUS_OP_MKDIR: i32 = 10;
pub const FS_STATUS_OP_EXEC: i32 = 11;
pub const FS_STATUS_OP_CALCSIZE: i32 = 12;
pub const FS_STATUS_OP_SEARCH: i32 = 13;
pub const FS_STATUS_OP_SEARCH_TEXT: i32 = 14;
pub const FS_STATUS_OP_SYNC_SEARCH: i32 = 15;
pub const FS_STATUS_OP_SYNC_GET: i32 = 16;
pub const FS_STATUS_OP_SYNC_PUT: i32 = 17;
pub const FS_STATUS_OP_SYNC_DELETE: i32 = 18;
pub const FS_STATUS_OP_GET_MULTI_THREAD: i32 = 19;
pub const FS_STATUS_OP_PUT_MULTI_THREAD: i32 = 20;

/// `FsExtractCustomIconW` flags.
pub const FS_ICONFLAG_SMALL: i32 = 1;
pub const FS_ICONFLAG_BACKGROUND: i32 = 2;
/// `FsExtractCustomIconW` results.
pub const FS_ICON_USEDEFAULT: i32 = 0;
pub const FS_ICON_EXTRACTED: i32 = 1;
pub const FS_ICON_EXTRACTED_DESTROY: i32 = 2;
pub const FS_ICON_DELAYED: i32 = 3;
/// [`WfxIcon::format`] values.
pub const FS_ICON_FORMAT_HICON: usize = 0;
pub const FS_ICON_FORMAT_FILE: usize = 1;
pub const FS_ICON_FORMAT_BINARY: usize = 2;

/// `tCryptProcW` modes.
pub const FS_CRYPT_SAVE_PASSWORD: i32 = 1;
pub const FS_CRYPT_LOAD_PASSWORD: i32 = 2;
pub const FS_CRYPT_LOAD_PASSWORD_NO_UI: i32 = 3;
pub const FS_CRYPT_COPY_PASSWORD: i32 = 4;
pub const FS_CRYPT_MOVE_PASSWORD: i32 = 5;
pub const FS_CRYPT_DELETE_PASSWORD: i32 = 6;
/// `FsSetCryptCallbackW` flag: a master password is defined.
pub const FS_CRYPTOPT_MASTERPASS_SET: i32 = 1;

/// `FsGetBackgroundFlags` bits.
pub const BG_DOWNLOAD: i32 = 1;
pub const BG_UPLOAD: i32 = 2;
pub const BG_ASK_USER: i32 = 4;

/// Packed UTF-16 [WIN32_FIND_DATA](https://ghisler.github.io/WFX-SDK/win32_find_data.htm); Windows layout is unverified.
#[derive(Clone, Copy)]
#[repr(C, packed)]
pub struct FindData {
    /// Directory (0x10) or normal-file (0x80) attribute.
    pub attributes: u32,
    /// Creation, last-access and last-write times.
    pub times: [FileTime; 3],
    /// Upper 32 bits of the file size.
    pub size_high: u32,
    /// Lower 32 bits of the file size.
    pub size_low: u32,
    /// Reserved fields, zeroed.
    pub reserved: [u32; 2],
    /// NUL-terminated name; see [`FindData::set_name`].
    pub file_name: [u16; MAX_PATH],
    /// NUL-terminated alternate (8.3) name.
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
    pub last_write_time: FileTime,
    /// Remote attributes.
    pub attributes: i32,
}

const _: () = assert!(size_of::<RemoteInfo>() == 20);

/// `FsDefaultParamStruct` passed to `FsSetDefaultParams`.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct DefaultParams {
    /// `size_of::<DefaultParams>()`.
    pub size: i32,
    /// Interface version, low part.
    pub version_low: u32,
    /// Interface version, high part.
    pub version_high: u32,
    /// NUL-terminated INI filename suggested for plugin settings.
    pub default_ini_name: [c_char; MAX_PATH],
}

const _: () = assert!(size_of::<DefaultParams>() == 272);

/// Double Commander's `TWfxIcon` custom-icon descriptor.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct WfxIcon {
    /// Icon data for [`FS_ICON_FORMAT_BINARY`], or a handle for [`FS_ICON_FORMAT_HICON`].
    pub pointer: *mut c_void,
    /// Requested icon size in pixels on input; data length for binary icons on output.
    pub size: usize,
    /// `FS_ICON_FORMAT_*`.
    pub format: usize,
    /// Frees [`WfxIcon::pointer`] after `FS_ICON_EXTRACTED_DESTROY`.
    pub free: Option<unsafe extern "C" fn(*mut c_void)>,
}

impl Default for WfxIcon {
    fn default() -> Self {
        Self {
            pointer: std::ptr::null_mut(),
            size: 0,
            format: FS_ICON_FORMAT_HICON,
            free: None,
        }
    }
}

impl Default for FindData {
    /// A zeroed record.
    fn default() -> Self {
        Self {
            attributes: 0,
            times: [FileTime::default(); 3],
            size_high: 0,
            size_low: 0,
            reserved: [0; 2],
            file_name: [0; MAX_PATH],
            alternate_file_name: [0; 14],
        }
    }
}

impl FindData {
    /// Encodes an [`Entry`], including backend-supplied metadata.
    #[doc(hidden)]
    #[must_use]
    pub fn new(entry: &Entry) -> Self {
        let (attributes, size) = match entry.is_directory {
            true => (FILE_ATTRIBUTE_DIRECTORY, 0),
            false => (FILE_ATTRIBUTE_NORMAL, entry.size),
        };
        let mut data = Self {
            attributes: entry.metadata.attributes.unwrap_or(attributes),
            times: entry.metadata.times,
            reserved: [entry.metadata.reserved0, 0],
            ..Self::default()
        };
        data.set_size(size);
        data.set_name(&entry.name);
        data
    }

    /// The 64-bit size.
    #[must_use]
    pub fn size(&self) -> u64 {
        u64::from(self.size_high) << 32 | u64::from(self.size_low)
    }

    /// Splits `size` into the high and low fields.
    pub fn set_size(&mut self, size: u64) {
        self.size_high = (size >> 32) as u32;
        self.size_low = size as u32;
    }

    /// The name up to the first NUL (or the buffer end), decoded lossily.
    #[must_use]
    pub fn name(&self) -> String {
        decode(&{ self.file_name })
    }

    /// Stores `name`, truncated to `MAX_PATH - 1` units, followed by NUL.
    pub fn set_name(&mut self, name: &str) {
        let mut file_name = [0; MAX_PATH];
        encode(&mut file_name, name);
        self.file_name = file_name;
    }

    /// The alternate name up to the first NUL (or the buffer end), decoded lossily.
    #[must_use]
    pub fn alternate_name(&self) -> String {
        decode(&{ self.alternate_file_name })
    }
}

impl RemoteInfo {
    /// The 64-bit size.
    #[must_use]
    pub fn size(&self) -> u64 {
        u64::from(self.size_high) << 32 | u64::from(self.size_low)
    }

    /// Splits `size` into the high and low fields.
    pub fn set_size(&mut self, size: u64) {
        self.size_high = (size >> 32) as u32;
        self.size_low = size as u32;
    }
}

/// Copies `value` into `buffer`, truncated to leave a NUL; the rest is zeroed.
fn encode(buffer: &mut [u16], value: &str) {
    let max = buffer.len().saturating_sub(1);
    for (dst, unit) in buffer.iter_mut().take(max).zip(value.encode_utf16()) {
        *dst = unit;
    }
}

fn decode(units: &[u16]) -> String {
    let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..len])
}

/// NUL-terminated UTF-16 for `value`; text after an embedded NUL is unreachable.
#[must_use]
pub fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

/// Decodes a nullable NUL-terminated UTF-16 string lossily.
///
/// # Safety
/// A nonnull `ptr` must be aligned and point to a readable NUL-terminated string.
#[must_use]
pub unsafe fn read_wide(ptr: *const u16) -> Option<String> {
    // SAFETY: forwarded to the caller.
    (!ptr.is_null()).then(|| unsafe { U16CStr::from_ptr_str(ptr) }.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_time_round_trips() {
        let now = UNIX_EPOCH + Duration::from_nanos(1_700_000_000_123_456_700);
        assert_eq!(FileTime::from(now).to_system_time(), Some(now));
        assert_eq!(FileTime::from(1 << 32 | 5), FileTime { low: 5, high: 1 });
        assert_eq!(FileTime::UNKNOWN.to_u64(), 0xffff_ffff_ffff_fffe);
        assert_eq!(FileTime::default().to_system_time(), None);
    }

    #[test]
    fn find_data_names_are_truncated_and_terminated() {
        let mut data = FindData::default();
        data.set_name(&"x".repeat(300));
        assert_eq!(data.name(), "x".repeat(MAX_PATH - 1));
        assert_eq!({ data.file_name }[MAX_PATH - 1], 0);
        data.set_name("ünï-😀");
        assert_eq!(data.name(), "ünï-😀");
    }

    #[test]
    fn unterminated_names_decode_to_the_buffer_end() {
        let data = FindData {
            alternate_file_name: [u16::from(b'a'); 14],
            ..FindData::default()
        };
        assert_eq!(data.alternate_name(), "a".repeat(14));
    }

    #[test]
    fn sizes_split_into_halves() {
        let mut data = FindData::default();
        data.set_size(5 << 30);
        assert_eq!(
            (data.size_high, data.size_low, data.size()),
            (1, 1 << 30, 5 << 30)
        );
    }
}
