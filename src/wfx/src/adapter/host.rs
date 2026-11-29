//! Host initialization, callbacks, notifications, and capability ABI handling.

use std::ffi::c_char;

use crate::abi::{
    Bool, CryptProc, DefaultParams, FS_ICON_USEDEFAULT, LogProc, ProgressProc, RequestProc, WfxIcon,
};
use crate::{Argument as A, Call, CryptCallback, FileSystem, HostCallbacks};

use super::{error, result, text};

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
