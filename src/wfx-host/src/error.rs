//! Errors from loading plugins and running operations.

use std::error::Error;
use std::fmt;

/// Why a plugin module could not be loaded.
#[derive(Debug)]
pub enum LoadError {
    /// The dynamic library could not be opened.
    Library(libloading::Error),
    /// A mandatory Unicode export or `FsFindClose` is missing.
    MissingExport(&'static str),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Library(_) => f.write_str("cannot open plugin library"),
            Self::MissingExport(name) => write!(f, "missing mandatory WFX export {name}"),
        }
    }
}

impl Error for LoadError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Library(error) => Some(error),
            Self::MissingExport(_) => None,
        }
    }
}

/// Why an operation stopped.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OpError {
    /// The user or plugin aborted the operation (DC's handled abort exception).
    Aborted,
    /// No entry exists at the given remote path.
    NotFound(String),
    /// A selection spans several directories; DC operations act on one.
    MixedParents,
    /// A local filesystem entry could not be read while preparing an upload.
    LocalIo(String),
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Aborted => f.write_str("operation aborted"),
            Self::NotFound(path) => write!(f, "{path}: not found"),
            Self::MixedParents => f.write_str("all files must be in the same directory"),
            Self::LocalIo(message) => f.write_str(message),
        }
    }
}

impl Error for OpError {}
