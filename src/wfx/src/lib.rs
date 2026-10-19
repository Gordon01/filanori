//! Read-only [WFX](https://ghisler.github.io/WFX-SDK/contents.htm) plugin support.
//!
//! Implement [`FileSystem`] and invoke [`export!`] to generate the C exports.
//! Backends interpret paths and report operation errors; WFX handles the ABI.
//! See the crate README for the implementation checklist and compatibility limits.

mod filesystem;
pub use filesystem::FileSystem;
pub use filesystem::{Entry, FileError};

mod abi;
pub use abi::{
    FindData, FindDataA, FindDataW, INVALID_HANDLE_VALUE, LogProc, ProgressProc, RequestProc,
};

mod exports;
mod support;

#[doc(hidden)]
pub use support::{ansi, find_close, first, get_def_root_name, next, wide};
#[doc(hidden)]
pub use tracing as __tracing;
