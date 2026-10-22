//! Errors from loading a plugin.

use std::error::Error;
use std::fmt;

/// Why [`Plugin::load`](crate::Plugin::load) failed.
#[derive(Debug)]
pub enum LoadError {
    /// The dynamic library could not be opened.
    Library(libloading::Error),
    /// A mandatory Unicode export or `FsFindClose` is missing.
    MissingExports,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Library(_) => f.write_str("cannot open plugin library"),
            Self::MissingExports => f.write_str("missing mandatory WFX exports"),
        }
    }
}

impl Error for LoadError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Library(error) => Some(error),
            Self::MissingExports => None,
        }
    }
}
