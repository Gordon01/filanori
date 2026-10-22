//! Hidden ABI utilities used by the export macro.

use crate::{
    abi::{FindData, INVALID_HANDLE_VALUE},
    filesystem::{Entry, FileSystem},
};
use std::ffi::{c_char, c_void};
use widestring::U16CStr;

type FindHandle = std::vec::IntoIter<Entry>;

/// Writes the first entry and returns a handle owning the remaining entries.
///
/// # Safety
/// `data` must be writable for one `FindData`. Close successful handles once.
#[doc(hidden)]
pub unsafe fn first(entries: Vec<Entry>, data: *mut FindData) -> *mut c_void {
    let mut entries = entries.into_iter();
    let Some(first) = entries.next() else {
        return INVALID_HANDLE_VALUE;
    };
    unsafe { data.write(FindData::new(&first)) };
    Box::into_raw(Box::new(entries)).cast()
}

/// Writes the next entry; returns 0 on exhaustion or null/sentinel inputs.
///
/// # Safety
/// Unless null or `INVALID_HANDLE_VALUE`, `handle` must be an open handle from
/// this crate, used exclusively for this call. Nonnull `data` must be writable
/// for one `FindData`.
#[doc(hidden)]
pub unsafe fn next(handle: *mut c_void, data: *mut FindData) -> i32 {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE || data.is_null() {
        tracing::error!("invalid WFX listing handle or output buffer");
        return 0;
    }
    let entries = unsafe { &mut *handle.cast::<FindHandle>() };
    let Some(entry) = entries.next() else {
        return 0;
    };
    unsafe { data.write(FindData::new(&entry)) };
    1
}

/// Implements `FsFindClose`, releasing the owned enumeration.
///
/// # Safety
/// Unless null or `INVALID_HANDLE_VALUE`, `handle` must be an open handle from
/// this crate. No other call may access it during or after this call.
#[doc(hidden)]
pub unsafe fn find_close(handle: *mut c_void) -> i32 {
    if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
        drop(unsafe { Box::from_raw(handle.cast::<FindHandle>()) });
    }
    0
}

/// Copies the root name, truncating to `max_len - 1` bytes and appending NUL.
///
/// # Safety
/// Nonnull `root_name` must be writable for `max_len` bytes when positive.
#[doc(hidden)]
pub unsafe fn get_def_root_name<B: FileSystem>(_backend: &B, root_name: *mut c_char, max_len: i32) {
    let Ok(max_len @ 1..) = usize::try_from(max_len) else {
        return;
    };
    if root_name.is_null() {
        return;
    }
    let name = B::ROOT_NAME.as_bytes();
    let len = name.len().min(max_len - 1);
    unsafe {
        root_name.copy_from_nonoverlapping(name.as_ptr().cast(), len);
        root_name.add(len).write(0);
    }
}

/// Decodes a nullable host UTF-16 string lossily.
///
/// # Safety
/// A nonnull pointer must be aligned and identify a readable NUL-terminated string.
#[doc(hidden)]
pub unsafe fn wide(value: *const u16) -> Option<String> {
    (!value.is_null()).then(|| unsafe { U16CStr::from_ptr_str(value) }.to_string_lossy())
}
