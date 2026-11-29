//! A WFX plugin host that reproduces Double Commander's calling conventions.
//!
//! The host loads Unicode WFX plugins ([`Host::open`]) and drives them through
//! DC's operations — listing, transfers, deletion, property changes, and
//! execution — with the same call order, arguments, and buffer sizes, so call
//! traces can be compared with recorded DC behavior. User interaction goes
//! through a [`Frontend`]. See `spec/double-commander-wfx.md` for the requirements.
//!
//! ```no_run
//! use std::sync::Arc;
//! use wfx_host::{Config, Host, Unattended};
//!
//! let host = Host::new(Config::default(), Arc::new(Unattended));
//! // SAFETY: the library is a trusted WFX plugin.
//! let source = unsafe { host.open("plugin.wfx".as_ref()) }?;
//! for file in source.list("/")? {
//!     println!("{}", file.name);
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod buffer;
mod callbacks;
mod error;
mod file;
mod frontend;
mod host;
mod module;
mod ops;
mod transfer;

pub use error::{LoadError, OpError};
pub use file::File;
pub use frontend::{
    Decision, ErrorAction, Event, Flow, Frontend, Request, ScriptedFrontend, Unattended,
};
pub use host::{Capabilities, Config, Connection, FileSource, Host, Properties};
pub use module::{FindHandle, Icon, Module, WFX_ERROR, WFX_NOTSUPPORTED, WFX_SUCCESS};
pub use ops::{Attributes, Execution, Files, NewProperties, Statistics};
pub use transfer::{Exists, TransferOptions, local_file};
