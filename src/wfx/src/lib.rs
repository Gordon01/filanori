//! [WFX](https://ghisler.github.io/WFX-SDK/contents.htm) plugin support.
//!
//! Implement [`FileSystem`] and invoke [`export!`] to generate the C exports.
//! Operations use UTF-16 `W` exports; there is no ANSI fallback.
//! Backends interpret paths and report operation errors; WFX handles the ABI.
//! See the crate README for the implementation checklist and compatibility limits.
//! The minimal [`FileSystem`] implementation is in the
//! [`browse-only example`](https://github.com/Gordon01/filanori/blob/master/src/wfx/examples/browse_only.rs).

mod filesystem;
pub use filesystem::FileSystem;
pub use filesystem::{Entry, Execution, FileError, Metadata, TransferOptions};
mod callbacks;
pub use callbacks::{Answer, CryptCallback, HostCallbacks};
mod call;
pub use call::{Argument, Call};
#[doc(hidden)]
pub mod adapter;

pub mod abi;

mod exports;
mod support;

#[doc(hidden)]
pub use support::{find_close, first, get_def_root_name, next};
#[doc(hidden)]
pub use tracing as __tracing;
