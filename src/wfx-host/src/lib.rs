//! Minimal [Double Commander](https://github.com/doublecmd/doublecmd) WFX host.
//!
//! Loads a plugin and replays DC's call sequences (`uwfxmodule.pas`,
//! `uwfxpluginfilesource.pas`, `uwfxpluginutil.pas`) on Unix, using the
//! [`wfx::abi`] definitions. Output buffers are guarded; overruns panic.
//!
//! `unsafe` is confined to the FFI boundary: resolving exports, calling them,
//! and reading the packed structs they fill.

mod abi;
mod buffer;
mod error;
mod plugin;

pub use error::LoadError;
pub use plugin::{Entry, Found, Handle, OnExists, Plugin};
