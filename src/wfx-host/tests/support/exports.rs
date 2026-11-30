//! Minimal standalone library compiled with selected missing exports by loader tests.

use std::ffi::{c_char, c_void};

type Progress<C> = Option<unsafe extern "C" fn(i32, *mut C, *mut C, i32) -> i32>;
type Log<C> = Option<unsafe extern "C" fn(i32, i32, *mut C)>;
type Request<C> = Option<unsafe extern "C" fn(i32, i32, *mut C, *mut C, *mut C, i32) -> i32>;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsInit(
    _: i32,
    _: Progress<c_char>,
    _: Log<c_char>,
    _: Request<c_char>,
) -> i32 {
    8
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsFindFirst(_: *const c_char, _: *mut c_void) -> *mut c_void {
    usize::MAX as *mut c_void
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsFindNext(_: *mut c_void, _: *mut c_void) -> i32 {
    0
}

#[cfg(all(wide, not(missing_init)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsInitW(_: i32, _: Progress<u16>, _: Log<u16>, _: Request<u16>) -> i32 {
    16
}

#[cfg(all(wide, not(missing_first)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsFindFirstW(_: *const u16, _: *mut c_void) -> *mut c_void {
    usize::MAX as *mut c_void
}

#[cfg(all(wide, not(missing_next), not(partial_wide)))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsFindNextW(_: *mut c_void, _: *mut c_void) -> i32 {
    0
}

#[cfg(not(missing_close))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsFindClose(_: *mut c_void) -> i32 {
    0
}

#[cfg(get)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsGetFileW(_: *const u16, _: *const u16, _: i32, _: *mut c_void) -> i32 {
    6
}

#[cfg(put)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsPutFileW(_: *const u16, _: *const u16, _: i32) -> i32 {
    0
}
