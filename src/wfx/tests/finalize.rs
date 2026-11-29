#![forbid(unsafe_code)]

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use wfx::{Entry, FileError, FileSystem};

struct Backend;

impl FileSystem for Backend {
    type Error = FileError;
    const ROOT_NAME: &'static str = "Finalizer";

    fn init(&self) -> Result<(), FileError> {
        Ok(())
    }

    fn list(&self, _: &str) -> Result<Vec<Entry>, FileError> {
        Ok(vec![])
    }

    fn get(&self, _: &str, _: &Path, _: bool) -> Result<(), FileError> {
        Err(FileError::Read)
    }
}

static FINALIZE_CALLS: AtomicUsize = AtomicUsize::new(0);

fn cleanup() {
    FINALIZE_CALLS.fetch_add(1, Ordering::SeqCst);
}

wfx::export!(Backend, finalize = cleanup);

#[test]
fn read_only_export_forwards_each_finalization() {
    assert_eq!(FINALIZE_CALLS.load(Ordering::SeqCst), 0);
    ExtensionFinalize();
    ExtensionFinalize();
    assert_eq!(FINALIZE_CALLS.load(Ordering::SeqCst), 2);
}
