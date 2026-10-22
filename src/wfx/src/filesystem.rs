//! Safe backend callbacks and operation results.

use std::{fmt, path::Path};

use crate::abi::{FS_FILE_EXISTS, FS_FILE_NOTFOUND, FS_FILE_READERROR, FS_FILE_WRITEERROR};

/// Safe synchronous backend; this crate permits listing/download before `init`.
///
/// Implementations report their own errors and synchronize any shared state.
/// Methods must not panic when called through the host's C ABI.
pub trait FileSystem {
    /// Backend error type, convertible to a download status.
    type Error: fmt::Display + Into<FileError>;

    /// Host-visible name, available without initializing the backend.
    const ROOT_NAME: &'static str;

    /// Initializes the backend; connection timing is backend-defined.
    fn init(&self) -> Result<(), Self::Error>;
    /// Lists an uninterpreted remote path; an empty result ends enumeration.
    fn list(&self, path: &str) -> Result<Vec<Entry>, Self::Error>;
    /// Downloads a remote file, replacing the local destination only when requested.
    fn get(&self, remote: &str, local: &Path, overwrite: bool) -> Result<(), Self::Error>;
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
}

impl Entry {
    /// A directory entry.
    pub fn directory(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            is_directory: true,
            size: 0,
        }
    }

    /// A file entry of `size` bytes.
    pub fn file(name: impl Into<String>, size: u64) -> Self {
        Self {
            name: name.into(),
            is_directory: false,
            size,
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
}

impl FileError {
    #[doc(hidden)]
    pub fn code(self) -> i32 {
        match self {
            Self::Exists => FS_FILE_EXISTS,
            Self::NotFound => FS_FILE_NOTFOUND,
            Self::Read => FS_FILE_READERROR,
            Self::Write => FS_FILE_WRITEERROR,
        }
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Exists => "already exists",
            Self::NotFound => "not found",
            Self::Read => "read error",
            Self::Write => "write error",
        })
    }
}

impl std::error::Error for FileError {}
