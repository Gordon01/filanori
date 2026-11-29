//! Safe backend callbacks and operation results.

use std::{fmt, path::Path};

use crate::abi::{
    FS_FILE_EXISTS, FS_FILE_NOTFOUND, FS_FILE_READERROR, FS_FILE_WRITEERROR, FileTime, RemoteInfo,
};
use crate::{Call, CryptCallback, HostCallbacks};

/// Safe synchronous backend; this crate permits listing/download before `init`.
///
/// Implementations report their own errors and synchronize any shared state.
/// Methods must not panic when called through the host's C ABI.
pub trait FileSystem {
    /// Backend errors convert to and from WFX file-operation statuses.
    type Error: fmt::Display + Into<FileError> + From<FileError>;

    /// Host-visible name, available without initializing the backend.
    const ROOT_NAME: &'static str;

    /// Initializes the backend; connection timing is backend-defined.
    fn init(&self) -> Result<(), Self::Error>;
    /// Lists an uninterpreted remote path; an empty result ends enumeration.
    fn list(&self, path: &str) -> Result<Vec<Entry>, Self::Error>;
    /// Downloads a remote file, replacing the local destination only when requested.
    fn get(&self, remote: &str, local: &Path, overwrite: bool) -> Result<(), Self::Error>;

    /// Dynamic root name; defaults to [`Self::ROOT_NAME`].
    fn root_name(&self) -> String {
        Self::ROOT_NAME.into()
    }
    /// Initializes with safe host callbacks; defaults to [`Self::init`].
    fn init_with_callbacks(&self, _callbacks: HostCallbacks) -> Result<(), Self::Error> {
        self.init()
    }
    /// Downloads with transfer options and host metadata; defaults to overwrite-only.
    fn get_with_options(
        &self,
        remote: &str,
        local: &Path,
        options: TransferOptions,
        _info: Option<&RemoteInfo>,
    ) -> Result<(), Self::Error> {
        if options.resume || options.move_file {
            return Err(FileError::Unsupported.into());
        }
        self.get(remote, local, options.overwrite)
    }
    /// Uploads a local file; unsupported by default.
    fn put(
        &self,
        _local: &Path,
        _remote: &str,
        _options: TransferOptions,
    ) -> Result<(), Self::Error> {
        Err(FileError::Unsupported.into())
    }
    /// Copies or moves within the remote filesystem; unsupported by default.
    fn rename(
        &self,
        _old: &str,
        _new: &str,
        _is_move: bool,
        _overwrite: bool,
        _info: Option<&RemoteInfo>,
    ) -> Result<(), Self::Error> {
        Err(FileError::Unsupported.into())
    }
    /// Creates a directory; unsupported by default.
    fn mkdir(&self, _path: &str) -> Result<(), Self::Error> {
        Err(FileError::Unsupported.into())
    }
    /// Deletes a file; unsupported by default.
    fn delete(&self, _path: &str) -> Result<(), Self::Error> {
        Err(FileError::Unsupported.into())
    }
    /// Removes a directory; unsupported by default.
    fn remove_dir(&self, _path: &str) -> Result<(), Self::Error> {
        Err(FileError::Unsupported.into())
    }
    /// Disconnects a root; unsupported by default.
    fn disconnect(&self, _path: &str) -> Result<(), Self::Error> {
        Err(FileError::Unsupported.into())
    }
    /// Changes raw file attributes; unsupported by default.
    fn set_attr(&self, _path: &str, _attributes: u32) -> Result<(), Self::Error> {
        Err(FileError::Unsupported.into())
    }
    /// Changes supplied creation/access/write times; unsupported by default.
    fn set_time(&self, _path: &str, _times: [Option<FileTime>; 3]) -> Result<(), Self::Error> {
        Err(FileError::Unsupported.into())
    }
    /// Executes a host verb; unsupported by default.
    fn execute(&self, _remote: &str, _verb: &str) -> Result<Execution, Self::Error> {
        Err(FileError::Unsupported.into())
    }
    /// Maps a remote file to a local path, if supported.
    fn local_name(&self, _remote: &str) -> Result<Option<String>, Self::Error> {
        Ok(None)
    }
    /// Receives default host parameters.
    fn default_params(&self, _params: &crate::abi::DefaultParams) {}
    /// Receives the safe crypt callback.
    fn set_crypt_callback(&self, _callback: CryptCallback) {}
    /// Receives transfer/listing status notifications.
    fn status(&self, _path: &str, _start_end: i32, _operation: i32) {}
    /// Background capability flags; disabled by default.
    fn background_flags(&self) -> i32 {
        0
    }
    /// Whether local-name mappings are available.
    fn links_to_local_files(&self) -> bool {
        false
    }
    /// Icon request notification; the shared adapter uses the host's default icon.
    fn icon(&self, _remote: &str, _flags: i32, _size: usize, _format: usize) {}
    /// Optional fault injection before an ABI call; `None` uses the backend result.
    ///
    /// Nonzero file-operation overrides skip the backend operation. Other overrides
    /// replace the ABI result without bypassing initialization or enumeration.
    fn before_call(&self, _call: &Call<'_>) -> Option<i32> {
        None
    }
    /// Observes the completed ABI call, including its actual result and handle.
    fn after_call(&self, _call: &Call<'_>, _result: i32) {}
}

/// Safe WFX transfer options.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TransferOptions {
    pub overwrite: bool,
    pub resume: bool,
    pub move_file: bool,
}

impl TransferOptions {
    #[doc(hidden)]
    pub fn from_flags(flags: i32) -> Result<Self, FileError> {
        use crate::abi::{FS_COPYFLAGS_MOVE, FS_COPYFLAGS_OVERWRITE, FS_COPYFLAGS_RESUME};
        if flags & !(FS_COPYFLAGS_OVERWRITE | FS_COPYFLAGS_RESUME | FS_COPYFLAGS_MOVE) != 0 {
            return Err(FileError::Unsupported);
        }
        Ok(Self {
            overwrite: flags & FS_COPYFLAGS_OVERWRITE != 0,
            resume: flags & FS_COPYFLAGS_RESUME != 0,
            move_file: flags & FS_COPYFLAGS_MOVE != 0,
        })
    }
    #[doc(hidden)]
    pub fn flags(self) -> i32 {
        use crate::abi::{FS_COPYFLAGS_MOVE, FS_COPYFLAGS_OVERWRITE, FS_COPYFLAGS_RESUME};
        (i32::from(self.overwrite) * FS_COPYFLAGS_OVERWRITE)
            | (i32::from(self.resume) * FS_COPYFLAGS_RESUME)
            | (i32::from(self.move_file) * FS_COPYFLAGS_MOVE)
    }
}

/// Host execution outcome.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Execution {
    Success,
    Yourself,
    Symlink(String),
}

/// Optional raw listing metadata; defaults preserve read-only export behavior.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Metadata {
    pub attributes: Option<u32>,
    pub times: [FileTime; 3],
    pub reserved0: u32,
}

impl Default for Metadata {
    fn default() -> Self {
        Self {
            attributes: None,
            times: [FileTime::default(), FileTime::default(), FileTime::UNKNOWN],
            reserved0: 0,
        }
    }
}

/// An owned directory entry, independent of any backend or enumeration handle.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    /// Child name relative to the listed directory, without its parent path.
    pub name: String,
    /// Whether the entry is a directory.
    pub is_directory: bool,
    /// File size in bytes; directories report zero regardless of this value.
    pub size: u64,
    /// Attributes, timestamps, and Unix mode, when supplied by the backend.
    pub metadata: Metadata,
}

impl Entry {
    /// A directory entry.
    pub fn directory(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            is_directory: true,
            size: 0,
            metadata: Metadata::default(),
        }
    }

    /// A file entry of `size` bytes.
    pub fn file(name: impl Into<String>, size: u64) -> Self {
        Self {
            name: name.into(),
            is_directory: false,
            size,
            metadata: Metadata::default(),
        }
    }
}

/// Download failures mapped to the existing WFX file-operation return codes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileError {
    /// Local destination exists ([`FS_FILE_EXISTS`](crate::abi::FS_FILE_EXISTS)).
    Exists,
    /// Remote file could not be found or opened ([`FS_FILE_NOTFOUND`](crate::abi::FS_FILE_NOTFOUND)).
    NotFound,
    /// Remote read failed ([`FS_FILE_READERROR`](crate::abi::FS_FILE_READERROR)).
    Read,
    /// Local write failed ([`FS_FILE_WRITEERROR`](crate::abi::FS_FILE_WRITEERROR)).
    Write,
    /// The operation is unsupported.
    Unsupported,
    /// Transfer cancellation.
    Aborted,
    /// Existing destination permits resuming.
    ExistsResumeAllowed,
    /// Unrecognized plugin status, retained for diagnostics and fault injection.
    Other(std::num::NonZeroI32),
}

impl FileError {
    #[doc(hidden)]
    pub fn code(self) -> i32 {
        match self {
            Self::Exists => FS_FILE_EXISTS,
            Self::NotFound => FS_FILE_NOTFOUND,
            Self::Read => FS_FILE_READERROR,
            Self::Write => FS_FILE_WRITEERROR,
            Self::Unsupported => crate::abi::FS_FILE_NOTSUPPORTED,
            Self::Aborted => crate::abi::FS_FILE_USERABORT,
            Self::ExistsResumeAllowed => crate::abi::FS_FILE_EXISTSRESUMEALLOWED,
            Self::Other(code) => code.get(),
        }
    }

    /// Converts an ABI file status; success has no error.
    pub fn from_code(code: i32) -> Option<Self> {
        use crate::abi::*;
        Some(match code {
            FS_FILE_OK => return None,
            FS_FILE_EXISTS => Self::Exists,
            FS_FILE_NOTFOUND => Self::NotFound,
            FS_FILE_READERROR => Self::Read,
            FS_FILE_WRITEERROR => Self::Write,
            FS_FILE_NOTSUPPORTED => Self::Unsupported,
            FS_FILE_USERABORT => Self::Aborted,
            FS_FILE_EXISTSRESUMEALLOWED => Self::ExistsResumeAllowed,
            code => Self::Other(std::num::NonZeroI32::new(code).expect("success handled above")),
        })
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Exists => "already exists",
            Self::NotFound => "not found",
            Self::Read => "read error",
            Self::Write => "write error",
            Self::Unsupported => "unsupported operation",
            Self::Aborted => "aborted",
            Self::ExistsResumeAllowed => "already exists (resume allowed)",
            Self::Other(code) => return write!(f, "unknown plugin status {code}"),
        })
    }
}

impl std::error::Error for FileError {}
