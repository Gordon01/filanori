//! Path, metadata, execution, and local-name ABI handling.

use crate::abi::{
    Bool, FS_EXEC_ERROR, FS_EXEC_OK, FS_EXEC_SYMLINK, FS_EXEC_YOURSELF, FileTime, MAX_PATH,
};
use crate::{Argument as A, Call, Execution, FileSystem};

use super::{error, result, text};

#[derive(Clone, Copy)]
pub enum PathOperation {
    Mkdir,
    Delete,
    RemoveDir,
    Disconnect,
}

pub unsafe fn path_operation<B: FileSystem>(
    backend: &B,
    path: *const u16,
    operation: PathOperation,
) -> Bool {
    let Some(path) = (unsafe { text(path) }) else {
        return 0;
    };
    let name = match operation {
        PathOperation::Mkdir => "FsMkDirW",
        PathOperation::Delete => "FsDeleteFileW",
        PathOperation::RemoveDir => "FsRemoveDirW",
        PathOperation::Disconnect => "FsDisconnectW",
    };
    let call = Call {
        name,
        arguments: &[("path", A::Text(Some(&path)))],
    };
    let forced = backend.before_call(&call);
    let response = match operation {
        PathOperation::Mkdir => backend.mkdir(&path),
        PathOperation::Delete => backend.delete(&path),
        PathOperation::RemoveDir => backend.remove_dir(&path),
        PathOperation::Disconnect => backend.disconnect(&path),
    };
    let code = match response {
        Ok(()) => 1,
        Err(e) => {
            error(e);
            0
        }
    };
    result(backend, &call, code, forced)
}

pub unsafe fn set_attr<B: FileSystem>(backend: &B, path: *const u16, attributes: i32) -> Bool {
    let Some(path) = (unsafe { text(path) }) else {
        return 0;
    };
    let call = Call {
        name: "FsSetAttrW",
        arguments: &[
            ("path", A::Text(Some(&path))),
            ("attributes", A::Int(attributes.into())),
        ],
    };
    let forced = backend.before_call(&call);
    let code = match backend.set_attr(&path, attributes as u32) {
        Ok(()) => 1,
        Err(e) => {
            error(e);
            0
        }
    };
    result(backend, &call, code, forced)
}

pub unsafe fn set_time<B: FileSystem>(
    backend: &B,
    path: *const u16,
    creation: *mut FileTime,
    access: *mut FileTime,
    write: *mut FileTime,
) -> Bool {
    let Some(path) = (unsafe { text(path) }) else {
        return 0;
    };
    let read = |ptr: *mut FileTime| {
        if ptr.is_null() {
            None
        } else {
            // SAFETY: nonnull pointers are valid FileTimes supplied by the host.
            Some(unsafe { ptr.read_unaligned() })
        }
    };
    let times = [read(creation), read(access), read(write)];
    let args = times.map(|time| match time {
        Some(time) => A::Uint(time.to_u64()),
        None => A::Text(None),
    });
    let [creation, access, write] = args;
    let call = Call {
        name: "FsSetTimeW",
        arguments: &[
            ("path", A::Text(Some(&path))),
            ("creation", creation),
            ("access", access),
            ("write", write),
        ],
    };
    let forced = backend.before_call(&call);
    let code = match backend.set_time(&path, times) {
        Ok(()) => 1,
        Err(e) => {
            error(e);
            0
        }
    };
    result(backend, &call, code, forced)
}

pub unsafe fn execute<B: FileSystem>(backend: &B, remote: *mut u16, verb: *const u16) -> i32 {
    let (Some(name), Some(verb)) = (unsafe { text(remote) }, unsafe { text(verb) }) else {
        return FS_EXEC_ERROR;
    };
    let call = Call {
        name: "FsExecuteFileW",
        arguments: &[
            ("remote", A::Text(Some(&name))),
            ("verb", A::Text(Some(&verb))),
        ],
    };
    let forced = backend.before_call(&call);
    let (code, target) = match backend.execute(&name, &verb) {
        Ok(Execution::Success) => (FS_EXEC_OK, None),
        Ok(Execution::Yourself) => (FS_EXEC_YOURSELF, None),
        Ok(Execution::Symlink(target)) => (FS_EXEC_SYMLINK, Some(target)),
        Err(e) => {
            error(e);
            (FS_EXEC_ERROR, None)
        }
    };
    let code = forced.unwrap_or(code);
    if code == FS_EXEC_SYMLINK
        && let Some(target) = target
    {
        // SAFETY: WFX execution supplies MAX_PATH writable units.
        unsafe { write_wide(remote, MAX_PATH, &target) };
    }
    backend.after_call(&call, code);
    code
}

pub unsafe fn local_name<B: FileSystem>(backend: &B, remote: *mut u16, max_len: i32) -> Bool {
    let Some(name) = (unsafe { text(remote) }) else {
        return 0;
    };
    let call = Call {
        name: "FsGetLocalNameW",
        arguments: &[
            ("remote", A::Text(Some(&name))),
            ("max_len", A::Int(max_len.into())),
        ],
    };
    let forced = backend.before_call(&call);
    let local = match backend.local_name(&name) {
        Ok(local) => local,
        Err(e) => {
            error(e);
            None
        }
    };
    let code = forced.unwrap_or(i32::from(local.is_some()));
    if code != 0
        && let Some(local) = local
    {
        // SAFETY: the caller supplies max_len writable units.
        unsafe { write_wide(remote, usize::try_from(max_len).unwrap_or(0), &local) };
    }
    backend.after_call(&call, code);
    code
}

unsafe fn write_wide(pointer: *mut u16, capacity: usize, text: &str) {
    if capacity == 0 || pointer.is_null() {
        error("invalid WFX output buffer");
        return;
    }
    let units: Vec<u16> = text.encode_utf16().take(capacity - 1).collect();
    // SAFETY: the caller guarantees capacity writable units.
    unsafe {
        pointer.copy_from_nonoverlapping(units.as_ptr(), units.len());
        pointer.add(units.len()).write(0);
    }
}
