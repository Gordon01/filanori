//! Safe adapter from generic WFX callbacks to typed WFT operations.

use crate::{
    filesystem::{self, Error, with_plugin},
    remote_path::{DevicePath, RemotePath},
};
use std::path::Path;
use wfx::{Entry, FileError, FileSystem, HostCallbacks, TransferOptions, abi::RemoteInfo};

pub struct Backend;

fn device_file(path: &str, operation: &str) -> Result<DevicePath, Error> {
    DevicePath::parse_file(path).map_err(|error| {
        tracing::error!(%error, operation, "invalid WFX path");
        Error::NotFound
    })
}

fn device_entry(path: &str, operation: &str) -> Result<DevicePath, Error> {
    DevicePath::parse_entry(path).map_err(|error| {
        tracing::error!(%error, operation, "invalid WFX path");
        Error::NotFound
    })
}

impl FileSystem for Backend {
    type Error = Error;

    const ROOT_NAME: &'static str = filesystem::ROOT_NAME;

    fn init(&self) -> Result<(), Error> {
        with_plugin(|_| Ok(()))
    }

    fn init_with_callbacks(&self, callbacks: HostCallbacks) -> Result<(), Error> {
        with_plugin(|plugin| {
            plugin.set_callbacks(callbacks);
            Ok(())
        })
    }

    fn list(&self, path: &str) -> Result<Vec<Entry>, Error> {
        let path = path.parse::<RemotePath>().map_err(|error| {
            tracing::error!(%error, "invalid WFX listing path");
            Error::Plugin(error.to_string())
        })?;
        with_plugin(|plugin| plugin.list(&path))
    }

    fn get(&self, remote: &str, local: &Path, overwrite: bool) -> Result<(), Error> {
        let options = TransferOptions {
            overwrite,
            ..TransferOptions::default()
        };
        self.get_with_options(remote, local, options, None)
    }

    fn get_with_options(
        &self,
        remote: &str,
        local: &Path,
        options: TransferOptions,
        _info: Option<&RemoteInfo>,
    ) -> Result<(), Error> {
        if options.move_file {
            return Err(FileError::Unsupported.into());
        }
        let device = device_file(remote, "download")?;
        with_plugin(|plugin| plugin.get(&device, remote, local, options))
    }

    fn put(&self, local: &Path, remote: &str, options: TransferOptions) -> Result<(), Error> {
        if options.move_file {
            return Err(FileError::Unsupported.into());
        }
        let device = device_file(remote, "upload")?;
        with_plugin(|plugin| plugin.put(local, &device, remote, options))
    }

    fn rename(
        &self,
        old: &str,
        new: &str,
        is_move: bool,
        overwrite: bool,
        _info: Option<&RemoteInfo>,
    ) -> Result<(), Error> {
        let (old_device, new_device) = (device_entry(old, "rename")?, device_entry(new, "rename")?);
        with_plugin(|plugin| {
            if old_device.address == new_device.address {
                plugin.rename(&old_device, &new_device, is_move, overwrite)
            } else {
                plugin.relay((&old_device, old), (&new_device, new), is_move, overwrite)
            }
        })
    }

    fn mkdir(&self, path: &str) -> Result<(), Error> {
        let device = device_entry(path, "mkdir")?;
        with_plugin(|plugin| plugin.mkdir(&device))
    }

    fn delete(&self, path: &str) -> Result<(), Error> {
        let device = device_file(path, "delete")?;
        with_plugin(|plugin| plugin.delete(&device))
    }

    fn remove_dir(&self, path: &str) -> Result<(), Error> {
        let device = device_entry(path, "remove_dir")?;
        with_plugin(|plugin| plugin.remove_dir(&device))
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
            Error::Write(_) | Error::Modify(_) => Self::Write,
            Error::Operation(error) => error,
            Error::Read(_) | Error::LocalRead(_) | Error::Plugin(_) => Self::Read,
        }
    }
}

impl From<FileError> for Error {
    fn from(error: FileError) -> Self {
        Self::Operation(error)
    }
}
