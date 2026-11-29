//! Shared ABI adapter; generated exports delegate all pointer handling here.
#![allow(clippy::missing_safety_doc)]

mod host;
mod listing;
mod operations;
mod transfer;

pub use host::{background, crypt, default_params, icon, init, links, root_name, status};
pub use listing::{close, first, next};
pub use operations::{PathOperation, execute, local_name, path_operation, set_attr, set_time};
pub use transfer::{get, put, rename};

use crate::{Call, FileSystem, abi::read_wide};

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
