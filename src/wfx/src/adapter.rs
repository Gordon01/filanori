//! Shared ABI adapter; generated exports delegate all pointer handling here.
#![allow(clippy::missing_safety_doc)]

use std::ffi::{c_char, c_void};
use std::path::Path;

use crate::abi::*;
use crate::{
    Argument as A, Call, CryptCallback, Execution, FileError, FileSystem, HostCallbacks,
    TransferOptions,
};

fn error(error: impl std::fmt::Display) {
    tracing::error!(%error, "WFX backend operation failed");
}

fn result<B: FileSystem>(
    backend: &B,
    call: &Call<'_>,
    result: i32,
    override_result: Option<i32>,
) -> i32 {
    let result = override_result.unwrap_or(result);
    backend.after_call(call, result);
    result
}

unsafe fn text(pointer: *const u16) -> Option<String> {
    // SAFETY: the caller supplies a NUL-terminated host string.
    let text = unsafe { read_wide(pointer) };
    if text.is_none() {
        error("null WFX string");
    }
    text
}

unsafe fn info(pointer: *mut RemoteInfo) -> Option<RemoteInfo> {
    if pointer.is_null() {
        None
    } else {
        // SAFETY: the caller supplies a valid RemoteInfo when nonnull.
        Some(unsafe { pointer.read_unaligned() })
    }
}

pub fn init<B: FileSystem>(
    backend: &B,
    number: i32,
    progress: ProgressProc,
    log: LogProc,
    request: RequestProc,
) -> i32 {
    let call = Call {
        name: "FsInitW",
        arguments: &[
            ("nr", A::Int(number.into())),
            ("progress", A::Bool(progress.is_some())),
            ("log", A::Bool(log.is_some())),
            ("request", A::Bool(request.is_some())),
        ],
    };
    let forced = backend.before_call(&call);
    let code = match backend.init_with_callbacks(HostCallbacks {
        number,
        progress,
        log,
        request,
    }) {
        Ok(()) => 0,
        Err(e) => {
            error(e);
            1
        }
    };
    result(backend, &call, code, forced)
}

pub unsafe fn root_name<B: FileSystem>(backend: &B, root: *mut c_char, max_len: i32) {
    let call = Call {
        name: "FsGetDefRootName",
        arguments: &[("max_len", A::Int(max_len.into()))],
    };
    let forced = backend.before_call(&call);
    // SAFETY: forwarded root-name buffer contract.
    unsafe { crate::get_def_root_name(backend, root, max_len) };
    result(backend, &call, 0, forced);
}

pub unsafe fn first<B: FileSystem>(
    backend: &B,
    path: *const u16,
    data: *mut FindData,
) -> *mut c_void {
    let Some(path) = (unsafe { text(path) }) else {
        return INVALID_HANDLE_VALUE;
    };
    if data.is_null() {
        error("null WFX listing output");
        return INVALID_HANDLE_VALUE;
    }
    let call = Call {
        name: "FsFindFirstW",
        arguments: &[("path", A::Text(Some(&path))), ("handle", A::Handle(None))],
    };
    let forced = backend.before_call(&call);
    let handle = match backend.list(&path) {
        // SAFETY: valid output buffer; shared helper owns enumeration state.
        Ok(entries) => unsafe { crate::first(entries, data) },
        Err(e) => {
            error(e);
            INVALID_HANDLE_VALUE
        }
    };
    let call = Call {
        name: call.name,
        arguments: &[
            ("path", A::Text(Some(&path))),
            (
                "handle",
                A::Handle((handle != INVALID_HANDLE_VALUE).then_some(handle as usize)),
            ),
        ],
    };
    result(backend, &call, 0, forced);
    handle
}

pub unsafe fn next<B: FileSystem>(backend: &B, handle: *mut c_void, data: *mut FindData) -> i32 {
    let call = Call {
        name: "FsFindNextW",
        arguments: &[("handle", A::Handle(Some(handle as usize)))],
    };
    let forced = backend.before_call(&call);
    // SAFETY: forwarded live-handle and output-buffer requirements.
    let code = unsafe { crate::next(handle, data) };
    result(backend, &call, code, forced)
}

pub unsafe fn close<B: FileSystem>(backend: &B, handle: *mut c_void) -> i32 {
    let argument = if handle == INVALID_HANDLE_VALUE {
        A::Int(-1)
    } else {
        A::Handle(Some(handle as usize))
    };
    let call = Call {
        name: "FsFindClose",
        arguments: &[("handle", argument)],
    };
    let forced = backend.before_call(&call);
    // SAFETY: forwarded live-handle requirement; this closes it exactly once.
    let code = unsafe { crate::find_close(handle) };
    result(backend, &call, code, forced)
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

pub unsafe fn default_params<B: FileSystem>(backend: &B, params: *mut DefaultParams) {
    if params.is_null() {
        error("null WFX default parameters");
        return;
    }
    // SAFETY: the host supplies a valid DefaultParams.
    let params = unsafe { params.read_unaligned() };
    let ini: Vec<u8> = params
        .default_ini_name
        .iter()
        .take_while(|&&byte| byte != 0)
        .map(|&byte| byte as u8)
        .collect();
    let ini = String::from_utf8_lossy(&ini);
    let call = Call {
        name: "FsSetDefaultParams",
        arguments: &[
            ("size", A::Int(params.size.into())),
            ("version_low", A::Int(params.version_low.into())),
            ("version_high", A::Int(params.version_high.into())),
            ("ini", A::Text(Some(&ini))),
        ],
    };
    let forced = backend.before_call(&call);
    backend.default_params(&params);
    result(backend, &call, 0, forced);
}

pub fn crypt<B: FileSystem>(backend: &B, procedure: CryptProc, number: i32, flags: i32) {
    let call = Call {
        name: "FsSetCryptCallbackW",
        arguments: &[
            ("crypto_nr", A::Int(number.into())),
            ("flags", A::Int(flags.into())),
            ("crypt", A::Bool(procedure.is_some())),
        ],
    };
    let forced = backend.before_call(&call);
    backend.set_crypt_callback(CryptCallback {
        procedure,
        number,
        flags,
    });
    result(backend, &call, 0, forced);
}

pub unsafe fn status<B: FileSystem>(backend: &B, path: *const u16, start_end: i32, operation: i32) {
    let Some(path) = (unsafe { text(path) }) else {
        return;
    };
    let call = Call {
        name: "FsStatusInfoW",
        arguments: &[
            ("path", A::Text(Some(&path))),
            ("start_end", A::Int(start_end.into())),
            ("op", A::Int(operation.into())),
        ],
    };
    let forced = backend.before_call(&call);
    backend.status(&path, start_end, operation);
    result(backend, &call, 0, forced);
}

pub fn background<B: FileSystem>(backend: &B) -> i32 {
    let call = Call {
        name: "FsGetBackgroundFlags",
        arguments: &[],
    };
    let forced = backend.before_call(&call);
    result(backend, &call, backend.background_flags(), forced)
}

pub fn links<B: FileSystem>(backend: &B) -> Bool {
    let call = Call {
        name: "FsLinksToLocalFiles",
        arguments: &[],
    };
    let forced = backend.before_call(&call);
    result(
        backend,
        &call,
        i32::from(backend.links_to_local_files()),
        forced,
    )
}

pub unsafe fn icon<B: FileSystem>(
    backend: &B,
    remote: *mut u16,
    flags: i32,
    icon: *mut WfxIcon,
) -> i32 {
    let Some(remote) = (unsafe { text(remote) }) else {
        return FS_ICON_USEDEFAULT;
    };
    if icon.is_null() {
        error("null WFX icon descriptor");
        return FS_ICON_USEDEFAULT;
    }
    // SAFETY: the host supplies a valid icon descriptor.
    let icon = unsafe { icon.read_unaligned() };
    let call = Call {
        name: "FsExtractCustomIconW",
        arguments: &[
            ("remote", A::Text(Some(&remote))),
            ("flags", A::Int(flags.into())),
            ("size", A::Uint(icon.size as u64)),
            ("format", A::Uint(icon.format as u64)),
        ],
    };
    let forced = backend.before_call(&call);
    backend.icon(&remote, flags, icon.size, icon.format);
    result(backend, &call, FS_ICON_USEDEFAULT, forced)
}
