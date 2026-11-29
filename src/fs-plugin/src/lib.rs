#![forbid(unsafe_code)]

mod backend;
mod filesystem;
mod remote_path;

wfx::export!(backend::Backend, status, finalize = filesystem::finalize);
