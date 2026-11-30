#![forbid(unsafe_code)]

mod backend;
mod filesystem;
mod remote_path;

wfx::export!(
    backend::Backend,
    get,
    put,
    rename,
    mkdir,
    delete,
    remove_dir,
    status,
    finalize = filesystem::finalize,
);
