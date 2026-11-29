//! Upload, download, and remote copy/move ABI handling.

use std::path::Path;

use crate::abi::{Bool, FS_FILE_NOTFOUND, FS_FILE_OK, RemoteInfo};
use crate::{Argument as A, Call, FileError, FileSystem, TransferOptions};

use super::{error, text};

unsafe fn info(pointer: *mut RemoteInfo) -> Option<RemoteInfo> {
    if pointer.is_null() {
        None
    } else {
        // SAFETY: the caller supplies a valid RemoteInfo when nonnull.
        Some(unsafe { pointer.read_unaligned() })
    }
}

fn transfer<B: FileSystem>(
    backend: &B,
    call: &Call<'_>,
    operation: impl FnOnce() -> Result<(), B::Error>,
) -> i32 {
    let forced = backend.before_call(call);
    let code = match forced {
        Some(code) if code != FS_FILE_OK => code,
        _ => match operation() {
            Ok(()) => FS_FILE_OK,
            Err(e) => {
                error(&e);
                Into::<FileError>::into(e).code()
            }
        },
    };
    backend.after_call(call, code);
    code
}

pub unsafe fn get<B: FileSystem>(
    backend: &B,
    remote: *const u16,
    local: *const u16,
    flags: i32,
    remote_info: *mut RemoteInfo,
) -> i32 {
    let (Some(remote), Some(local)) = (unsafe { text(remote) }, unsafe { text(local) }) else {
        return FS_FILE_NOTFOUND;
    };
    let info = unsafe { info(remote_info) };
    let call = Call {
        name: "FsGetFileW",
        arguments: &[
            ("remote", A::Text(Some(&remote))),
            ("local", A::Text(Some(&local))),
            ("flags", A::Int(flags.into())),
            ("info", A::Info(info.as_ref())),
            ("info_ptr", A::Uint(remote_info as usize as u64)),
        ],
    };
    transfer(backend, &call, || {
        let options = TransferOptions::from_flags(flags).map_err(B::Error::from)?;
        backend.get_with_options(&remote, Path::new(&local), options, info.as_ref())
    })
}

pub unsafe fn put<B: FileSystem>(
    backend: &B,
    local: *const u16,
    remote: *const u16,
    flags: i32,
) -> i32 {
    let (Some(local), Some(remote)) = (unsafe { text(local) }, unsafe { text(remote) }) else {
        return FS_FILE_NOTFOUND;
    };
    let call = Call {
        name: "FsPutFileW",
        arguments: &[
            ("local", A::Text(Some(&local))),
            ("remote", A::Text(Some(&remote))),
            ("flags", A::Int(flags.into())),
        ],
    };
    transfer(backend, &call, || {
        let options = TransferOptions::from_flags(flags).map_err(B::Error::from)?;
        backend.put(Path::new(&local), &remote, options)
    })
}

pub unsafe fn rename<B: FileSystem>(
    backend: &B,
    old: *const u16,
    new: *const u16,
    is_move: Bool,
    overwrite: Bool,
    remote_info: *mut RemoteInfo,
) -> i32 {
    let (Some(old), Some(new)) = (unsafe { text(old) }, unsafe { text(new) }) else {
        return FS_FILE_NOTFOUND;
    };
    let info = unsafe { info(remote_info) };
    let call = Call {
        name: "FsRenMovFileW",
        arguments: &[
            ("old", A::Text(Some(&old))),
            ("new", A::Text(Some(&new))),
            ("move", A::Bool(is_move != 0)),
            ("overwrite", A::Bool(overwrite != 0)),
            ("info", A::Info(info.as_ref())),
            ("info_ptr", A::Uint(remote_info as usize as u64)),
        ],
    };
    transfer(backend, &call, || {
        backend.rename(&old, &new, is_move != 0, overwrite != 0, info.as_ref())
    })
}
