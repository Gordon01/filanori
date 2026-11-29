//! Directory enumeration ABI handling.

use std::ffi::c_void;

use crate::abi::{FindData, INVALID_HANDLE_VALUE};
use crate::{Argument as A, Call, FileSystem};

use super::{error, result, text};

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
