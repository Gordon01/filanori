//! Static in-memory WFX plugin with ABI edge cases, loaded by `wfx-host` tests.

use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::Path;

use wfx::{Entry, FileError, FileSystem};

/// Contents of `/hello.txt`, the only downloadable file.
const HELLO: &[u8] = b"hello";

struct Fixture;

impl FileSystem for Fixture {
    type Error = FileError;
    const ROOT_NAME: &'static str = "wfx-fixture";

    fn init(&self) -> Result<(), FileError> {
        Ok(())
    }

    fn list(&self, path: &str) -> Result<Vec<Entry>, FileError> {
        match path {
            "/" => Ok(vec![
                Entry::directory("empty"),
                Entry::directory("sub"),
                Entry::file("hello.txt", HELLO.len() as u64),
                Entry::file("big.bin", 5 << 30),
                Entry::file("ünï-😀.txt", 0),
                Entry::file("x".repeat(300), 0),
            ]),
            "/sub" | "/sub/" => Ok(vec![Entry::file("nested.txt", 0)]),
            "/ünï-😀" => Ok(vec![Entry::file("ünï-😀.txt", HELLO.len() as u64)]),
            "/empty" | "/empty/" => Ok(vec![]),
            path if path == format!("/{}", "x".repeat(1022)) => {
                Ok(vec![Entry::file("long-path.txt", 0)])
            }
            _ => Err(FileError::NotFound),
        }
    }

    fn get(&self, remote: &str, local: &Path, overwrite: bool) -> Result<(), FileError> {
        use std::io::Write;

        if remote != "/hello.txt" && remote != "/ünï-😀/ünï-😀.txt" {
            return Err(FileError::NotFound);
        }
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .create_new(!overwrite)
            .open(local)
            .and_then(|mut file| file.write_all(HELLO))
            .map_err(|error| match error.kind() {
                ErrorKind::AlreadyExists => FileError::Exists,
                _ => FileError::Write,
            })
    }
}

wfx::export!(Fixture);
