//! Safe adapter from generic WFX callbacks to typed WFT operations.

use crate::{
    filesystem::{self, Error, with_plugin},
    remote_path::{DevicePath, RemotePath},
};
use std::path::Path;
use wfx::{Entry, FileError, FileSystem};

pub struct Backend;

impl FileSystem for Backend {
    type Error = Error;

    const ROOT_NAME: &'static str = filesystem::ROOT_NAME;

    fn init(&self) -> Result<(), Error> {
        with_plugin(|_| Ok(()))
    }

    fn list(&self, path: &str) -> Result<Vec<Entry>, Error> {
        let path = path.parse::<RemotePath>().map_err(|error| {
            tracing::error!(%error, "invalid WFX listing path");
            Error::Plugin(error.to_string())
        })?;
        with_plugin(|plugin| plugin.list(&path))
    }

    fn get(&self, remote: &str, local: &Path, overwrite: bool) -> Result<(), Error> {
        let remote = DevicePath::parse_file(remote).map_err(|error| {
            tracing::error!(%error, "invalid WFX download path");
            Error::NotFound
        })?;
        with_plugin(|plugin| plugin.get(&remote, local, overwrite))
    }

    fn status(&self, path: &str, start_end: i32, operation: i32) {
        if operation == wfx::abi::FS_STATUS_OP_LIST {
            // `with_plugin` logs failures; status notifications cannot report them.
            _ = with_plugin(|plugin| {
                plugin.root_listing_status(path, start_end);
                Ok(())
            });
        }
    }
}

impl From<Error> for FileError {
    fn from(error: Error) -> Self {
        match error {
            Error::NotFound => Self::NotFound,
            Error::Exists => Self::Exists,
            Error::Write(_) => Self::Write,
            Error::Operation(error) => error,
            _ => Self::Read,
        }
    }
}

impl From<FileError> for Error {
    fn from(error: FileError) -> Self {
        Self::Operation(error)
    }
}
