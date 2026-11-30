#![forbid(unsafe_code)]

mod filesystem;

wfx::export!(
    filesystem::Filanori,
    get,
    put,
    rename,
    mkdir,
    delete,
    remove_dir,
    status,
    finalize = filesystem::finalize,
);
