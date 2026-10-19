//! Safe backend callbacks and operation results.

use std::{fmt, path::Path};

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

/// Download failures mapped to the existing WFX file-operation return codes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileError {
    /// Local destination exists (SDK status 1).
    Exists,
    /// Remote file could not be found or opened (SDK status 2).
    NotFound,
    /// Remote read failed (SDK status 3).
    Read,
    /// Local write failed (SDK status 4).
    Write,
}

impl FileError {
    #[doc(hidden)]
    pub fn code(self) -> i32 {
        match self {
            Self::Exists => 1,
            Self::NotFound => 2,
            Self::Read => 3,
            Self::Write => 4,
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
