use wfx::{Entry, FileError, FileSystem};

struct Browser;

impl FileSystem for Browser {
    type Error = FileError;
    const ROOT_NAME: &'static str = "Example";

    fn init(&self) -> Result<(), FileError> {
        Ok(())
    }

    fn list(&self, path: &str) -> Result<Vec<Entry>, FileError> {
        if path == "/" {
            Ok(vec![Entry::file("hello.txt", 5)])
        } else {
            Ok(vec![])
        }
    }
}

wfx::export!(Browser);
