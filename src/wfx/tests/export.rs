//! ABI edge cases of [`wfx::export!`], called directly in this test binary.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use wfx::abi::{
    FILE_ATTRIBUTE_DIRECTORY, FS_COPYFLAGS_MOVE, FS_COPYFLAGS_OVERWRITE, FS_COPYFLAGS_RESUME,
    FS_FILE_EXISTS, FS_FILE_NOTFOUND, FS_FILE_NOTSUPPORTED, FS_FILE_OK, FileTime, FindData,
    INVALID_HANDLE_VALUE, MAX_PATH, to_wide,
};
use wfx::{Entry, Execution, FileError, FileSystem, HostCallbacks, Metadata, TransferOptions};

const HELLO: &[u8] = b"hello";
static GUARDED_DOWNLOADS: AtomicUsize = AtomicUsize::new(0);
static FINALIZE_CALLS: AtomicUsize = AtomicUsize::new(0);

fn long_path() -> String {
    format!("/{}", "x".repeat(1022))
}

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
            "/empty" | "/empty/" => Ok(vec![]),
            "/metadata" => Ok(vec![Entry {
                name: "metadata.txt".into(),
                is_directory: false,
                size: 17,
                metadata: Metadata {
                    attributes: Some(0x8000_0001),
                    times: [FileTime::from(1), FileTime::from(2), FileTime::from(3)],
                    reserved0: 0o100_644,
                },
            }]),
            path if path == long_path() => Ok(vec![Entry::file("long-path.txt", 0)]),
            _ => Err(FileError::NotFound),
        }
    }

    fn get(&self, remote: &str, local: &Path, overwrite: bool) -> Result<(), FileError> {
        if remote == "/guarded.txt" {
            GUARDED_DOWNLOADS.fetch_add(1, Ordering::Relaxed);
            return Err(FileError::Read);
        }
        if remote != "/hello.txt" {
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
    fn put(&self, local: &Path, remote: &str, options: TransferOptions) -> Result<(), FileError> {
        if options.resume || options.move_file {
            return Err(FileError::Unsupported);
        }
        let bytes = fs::read(local).map_err(|_| FileError::Read)?;
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .create_new(!options.overwrite)
            .open(remote)
            .and_then(|mut file| file.write_all(&bytes))
            .map_err(|error| match error.kind() {
                ErrorKind::AlreadyExists => FileError::Exists,
                _ => FileError::Write,
            })
    }
    fn execute(&self, _: &str, verb: &str) -> Result<Execution, FileError> {
        if verb == "open" {
            Ok(Execution::Symlink("/sub/target-😀.txt".into()))
        } else {
            Err(FileError::Unsupported)
        }
    }
    fn init_with_callbacks(&self, callbacks: HostCallbacks) -> Result<(), FileError> {
        callbacks.progress(Some("/source"), None, 50);
        callbacks.log(3, "fixture");
        callbacks.request(1, Some("title"), None, Some("initial"), 4);
        self.init()
    }
}

fn finalize() {
    FINALIZE_CALLS.fetch_add(1, Ordering::SeqCst);
}

wfx::export!(Fixture, full, finalize = finalize);

struct Listing(Option<NonNull<std::ffi::c_void>>);

impl Listing {
    fn first(path: &str) -> Option<(Self, FindData)> {
        let mut data = FindData::default();
        // SAFETY: path is NUL-terminated and data is writable.
        let handle = unsafe { FsFindFirstW(to_wide(path).as_ptr(), &mut data) };
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let handle = NonNull::new(handle).expect("successful listing has a non-null handle");
        Some((Self(Some(handle)), data))
    }

    fn next(&mut self) -> Option<FindData> {
        let mut data = FindData::default();
        let handle = self.0.expect("listing is open");
        // SAFETY: the listing owns the live handle and data is writable.
        (unsafe { FsFindNextW(handle.as_ptr(), &mut data) } != 0).then_some(data)
    }

    fn close(mut self) -> i32 {
        let handle = self.0.take().expect("listing is open");
        // SAFETY: the listing owns the live handle, which is closed exactly once.
        unsafe { FsFindClose(handle.as_ptr()) }
    }
}

impl Drop for Listing {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            // SAFETY: the listing owns the live handle, which is closed exactly once.
            let result = unsafe { FsFindClose(handle.as_ptr()) };
            if result != 0 {
                eprintln!("FsFindClose failed: {result}");
            }
        }
    }
}

fn list(path: &str) -> Option<Vec<FindData>> {
    let (mut listing, data) = Listing::first(path)?;
    let mut all = vec![data];
    all.extend(std::iter::from_fn(|| listing.next()));
    assert_eq!(listing.close(), 0);
    Some(all)
}

fn root_name(max_len: usize) -> String {
    let mut buffer = vec![0x7f_u8; max_len + 1];
    // SAFETY: `max_len` writable bytes.
    unsafe { FsGetDefRootName(buffer.as_mut_ptr().cast(), max_len as i32) };
    assert_eq!(buffer[max_len], 0x7f, "wrote past max_len");
    let len = buffer.iter().position(|&b| b == 0).expect("NUL-terminated");
    String::from_utf8(buffer[..len].to_vec()).unwrap()
}

fn get(remote: &str, local: &Path, flags: i32) -> i32 {
    let local = to_wide(local.to_str().unwrap());
    // SAFETY: valid paths; the remote info is unused.
    unsafe {
        FsGetFileW(
            to_wide(remote).as_ptr(),
            local.as_ptr(),
            flags,
            ptr::null_mut(),
        )
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
                .join(format!("wfx-export-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("could not create {}: {error}", path.display()),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("could not remove {}: {error}", self.0.display());
        }
    }
}

#[test]
fn init_succeeds() {
    assert_eq!(FsInitW(0, None, None, None), 0);
}

#[test]
fn full_export_forwards_finalization() {
    ExtensionFinalize();
    assert_eq!(FINALIZE_CALLS.load(Ordering::SeqCst), 1);
}

#[test]
fn root_name_is_bounded() {
    assert_eq!(root_name(MAX_PATH), "wfx-fixture");
    assert_eq!(root_name(4), "wfx");
    assert_eq!(root_name(1), "");
}

#[test]
fn lists_root_entries() {
    let entries = list("/").unwrap();
    let names: Vec<String> = entries.iter().map(FindData::name).collect();
    assert_eq!(
        names[..5],
        ["empty", "sub", "hello.txt", "big.bin", "ünï-😀.txt"]
    );
    assert_ne!(entries[0].attributes & FILE_ATTRIBUTE_DIRECTORY, 0);
    assert_eq!(entries[2].attributes & FILE_ATTRIBUTE_DIRECTORY, 0);
    assert_eq!(entries[2].size(), 5);
    assert_eq!(entries[3].size(), 5 << 30, "64-bit size split");
    assert_eq!(names[5], "x".repeat(MAX_PATH - 1), "truncated + NUL");
}

#[test]
fn accepts_1023_unit_input_path() {
    let path = long_path();
    assert_eq!(path.encode_utf16().count(), 1023);
    let entries = list(&path).unwrap();
    assert_eq!(
        entries.iter().map(FindData::name).collect::<Vec<_>>(),
        ["long-path.txt"]
    );
}

#[test]
fn missing_and_empty_directories_are_invalid() {
    assert!(Listing::first("/empty").is_none());
    assert!(Listing::first("/missing").is_none());
    // SAFETY: the invalid sentinel is explicitly accepted by FsFindClose.
    assert_eq!(unsafe { FsFindClose(INVALID_HANDLE_VALUE) }, 0);
}

#[test]
fn next_after_exhaustion_stays_done() {
    let (mut listing, _) = Listing::first("/sub").unwrap();
    assert!(listing.next().is_none());
    assert!(listing.next().is_none());
    assert_eq!(listing.close(), 0);
}

#[test]
fn nested_handles_are_independent() {
    let (mut root, data) = Listing::first("/").unwrap();
    assert_eq!(data.name(), "empty");
    let (mut sub, data) = Listing::first("/sub/").unwrap();
    assert_eq!(data.name(), "nested.txt");
    assert_eq!(root.next().unwrap().name(), "sub");
    assert!(sub.next().is_none());
    assert_eq!(sub.close(), 0);
    assert_eq!(root.next().unwrap().name(), "hello.txt");
    assert_eq!(root.close(), 0);
}

#[test]
fn copies_out_with_overwrite_retry() {
    let dir = TempDir::new();
    let local = dir.0.join("hello.txt");
    assert_eq!(get("/hello.txt", &local, 0), FS_FILE_OK);
    assert_eq!(fs::read(&local).unwrap(), HELLO);
    assert_eq!(get("/hello.txt", &local, 0), FS_FILE_EXISTS);
    assert_eq!(
        get("/hello.txt", &local, FS_COPYFLAGS_OVERWRITE),
        FS_FILE_OK
    );
    assert_eq!(
        get("/missing", &local, FS_COPYFLAGS_OVERWRITE),
        FS_FILE_NOTFOUND
    );
}

#[test]
fn unsupported_download_flags_do_not_modify_destinations() {
    let dir = TempDir::new();
    let existing = dir.0.join("existing.txt");
    let missing = dir.0.join("missing.txt");
    for flags in [
        8,
        FS_COPYFLAGS_RESUME,
        FS_COPYFLAGS_MOVE,
        FS_COPYFLAGS_RESUME | FS_COPYFLAGS_OVERWRITE,
        FS_COPYFLAGS_MOVE | FS_COPYFLAGS_OVERWRITE,
        FS_COPYFLAGS_RESUME | FS_COPYFLAGS_MOVE | FS_COPYFLAGS_OVERWRITE,
    ] {
        fs::write(&existing, b"original").unwrap();
        assert_eq!(get("/hello.txt", &existing, flags), FS_FILE_NOTSUPPORTED);
        assert_eq!(fs::read(&existing).unwrap(), b"original");
        assert_eq!(get("/hello.txt", &missing, flags), FS_FILE_NOTSUPPORTED);
        assert!(!missing.exists());
        assert_eq!(get("/guarded.txt", &missing, flags), FS_FILE_NOTSUPPORTED);
    }
    assert_eq!(GUARDED_DOWNLOADS.load(Ordering::Relaxed), 0);
}

#[test]
fn unknown_write_time_uses_sentinel() {
    let entries = list("/").unwrap();
    let times = entries[2].times;
    assert_eq!(
        times,
        [FileTime::default(), FileTime::default(), FileTime::UNKNOWN]
    );
}

#[test]
fn backend_metadata_survives_shared_enumeration() {
    let entries = list("/metadata").unwrap();
    assert_eq!({ entries[0].attributes }, 0x8000_0001);
    assert_eq!(
        { entries[0].times },
        [FileTime::from(1), FileTime::from(2), FileTime::from(3)]
    );
    assert_eq!({ entries[0].reserved }, [0o100_644, 0]);
    assert_eq!(entries[0].size(), 17);
}

#[test]
fn optional_exports_forward_uploads_and_execution_and_reject_defaults() {
    let dir = TempDir::new();
    let source = dir.0.join("upload.txt");
    let target = dir.0.join("remote.txt");
    fs::write(&source, "payload").unwrap();
    let (source, remote) = (
        to_wide(source.to_str().unwrap()),
        to_wide(target.to_str().unwrap()),
    );
    // SAFETY: valid NUL-terminated local and remote paths.
    unsafe {
        assert_eq!(FsPutFileW(source.as_ptr(), remote.as_ptr(), 0), FS_FILE_OK);
        assert_eq!(
            FsPutFileW(source.as_ptr(), remote.as_ptr(), 0),
            FS_FILE_EXISTS
        );
        assert_eq!(
            FsPutFileW(source.as_ptr(), remote.as_ptr(), FS_COPYFLAGS_OVERWRITE),
            FS_FILE_OK
        );
        assert_eq!(
            FsPutFileW(source.as_ptr(), remote.as_ptr(), FS_COPYFLAGS_RESUME),
            FS_FILE_NOTSUPPORTED
        );
        assert_eq!(FsMkDirW(to_wide("/unsupported").as_ptr()), 0);
    }
    assert_eq!(fs::read_to_string(&target).unwrap(), "payload");
    let mut path = to_wide("/link");
    path.resize(MAX_PATH, 0);
    // SAFETY: writable MAX_PATH buffer and NUL-terminated verb.
    assert_eq!(
        unsafe { FsExecuteFileW(ptr::null_mut(), path.as_mut_ptr(), to_wide("open").as_ptr()) },
        wfx::abi::FS_EXEC_SYMLINK
    );
    // SAFETY: the returned path is NUL-terminated within MAX_PATH.
    assert_eq!(
        unsafe { wfx::abi::read_wide(path.as_ptr()) }.as_deref(),
        Some("/sub/target-😀.txt")
    );
}

#[test]
fn safe_callbacks_preserve_nullable_buffers_and_plugin_number() {
    static CALLED: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn progress(
        nr: i32,
        source: *mut u16,
        target: *mut u16,
        percent: i32,
    ) -> i32 {
        assert_eq!((nr, percent), (23, 50));
        assert!(target.is_null());
        // SAFETY: the shared callback wrapper supplies a NUL-terminated source.
        assert_eq!(
            unsafe { wfx::abi::read_wide(source) }.as_deref(),
            Some("/source")
        );
        CALLED.fetch_or(1, Ordering::Relaxed);
        0
    }
    unsafe extern "C" fn log(nr: i32, kind: i32, text: *mut u16) {
        assert_eq!((nr, kind), (23, 3));
        // SAFETY: the wrapper supplies a NUL-terminated message.
        assert_eq!(
            unsafe { wfx::abi::read_wide(text) }.as_deref(),
            Some("fixture")
        );
        CALLED.fetch_or(2, Ordering::Relaxed);
    }
    unsafe extern "C" fn request(
        nr: i32,
        kind: i32,
        title: *mut u16,
        text: *mut u16,
        returned: *mut u16,
        max_len: i32,
    ) -> i32 {
        assert_eq!((nr, kind, max_len), (23, 1, 4));
        assert!(text.is_null());
        // SAFETY: the wrapper supplies bounded, NUL-terminated buffers.
        assert_eq!(
            unsafe { wfx::abi::read_wide(title) }.as_deref(),
            Some("title")
        );
        assert_eq!(
            unsafe { wfx::abi::read_wide(returned) }.as_deref(),
            Some("init")
        );
        CALLED.fetch_or(4, Ordering::Relaxed);
        1
    }
    assert_eq!(FsInitW(23, Some(progress), Some(log), Some(request)), 0);
    assert_eq!(CALLED.load(Ordering::Relaxed), 7);
}
