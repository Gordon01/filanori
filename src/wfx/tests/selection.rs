use std::path::Path;
use wfx::abi::to_wide;
use wfx::{Entry, FileError, FileSystem};

struct Browser;

impl FileSystem for Browser {
    type Error = FileError;
    const ROOT_NAME: &'static str = "Browser";

    fn init(&self) -> Result<(), FileError> {
        Ok(())
    }

    fn list(&self, _: &str) -> Result<Vec<Entry>, FileError> {
        Ok(vec![])
    }

    fn local_name(&self, _: &str) -> Result<Option<String>, FileError> {
        Ok(Some("😀x".into()))
    }
}

wfx::export!(Browser, temporary_panel);

#[test]
fn browsing_does_not_require_a_download_implementation() {
    assert_eq!(
        Browser.get("/file", Path::new("file"), false),
        Err(FileError::Unsupported)
    );
}

#[test]
fn local_name_requires_room_for_the_complete_utf16_path() {
    let mut too_small = to_wide("/remote");
    let original = too_small.clone();
    // SAFETY: the buffer is writable, NUL-terminated, and longer than max_len.
    assert_eq!(unsafe { FsGetLocalNameW(too_small.as_mut_ptr(), 3) }, 0);
    assert_eq!(too_small, original);

    let mut exact_fit = to_wide("/remote");
    // SAFETY: the buffer has at least four writable UTF-16 units.
    assert_eq!(unsafe { FsGetLocalNameW(exact_fit.as_mut_ptr(), 4) }, 1);
    assert_eq!(&exact_fit[..4], to_wide("😀x").as_slice());

    let mut zero_capacity = to_wide("/remote");
    let original = zero_capacity.clone();
    // SAFETY: the pointer remains readable; zero capacity must not write to it.
    assert_eq!(unsafe { FsGetLocalNameW(zero_capacity.as_mut_ptr(), 0) }, 0);
    assert_eq!(zero_capacity, original);
}
