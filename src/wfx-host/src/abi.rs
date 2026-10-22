//! Host-side no-op Unicode callbacks for [`wfx::abi`].

/// No-op `tProgressProcW`.
pub(crate) unsafe extern "C" fn progress(_: i32, _: *mut u16, _: *mut u16, _: i32) -> i32 {
    0
}
/// No-op `tLogProcW`.
pub(crate) unsafe extern "C" fn log(_: i32, _: i32, _: *mut u16) {}
/// No-op `tRequestProcW`.
pub(crate) unsafe extern "C" fn request(
    _: i32,
    _: i32,
    _: *mut u16,
    _: *mut u16,
    _: *mut u16,
    _: i32,
) -> i32 {
    0
}
