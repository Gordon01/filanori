//! Tests for the real Filanori plugin through the DC host, with an in-process WFT device.

mod common;
#[path = "../../wft/tests/common/mod.rs"]
mod wft_mock;

use std::env;
use std::fs;
use std::ops::Deref;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::time::{Duration, UNIX_EPOCH};

use tokio::runtime::Runtime;
use wfx::abi::{FS_FILE_NOTFOUND, FS_FILE_NOTSUPPORTED, FS_FILE_OK, FileTime};
use wfx_host::{
    Config, Decision, Event, File, FileSource, Files, Flow, Frontend, Host, OpError,
    ScriptedFrontend, TransferOptions, Unattended, local_file,
};

/// The loaded plugin library keeps one global state, so tests that open it take turns.
static SERIAL: Mutex<()> = Mutex::new(());

/// An open plugin that holds the test's turn.
struct Session {
    source: FileSource,
    _serial: MutexGuard<'static, ()>,
}

impl Deref for Session {
    type Target = FileSource;

    fn deref(&self) -> &FileSource {
        &self.source
    }
}

fn open() -> Session {
    open_with(Arc::new(Unattended))
}

fn open_with(frontend: Arc<dyn Frontend>) -> Session {
    static HOME: Once = Once::new();
    let serial = SERIAL.lock().unwrap_or_else(|poison| poison.into_inner());
    // The plugin logs under $HOME, which is unwritable in the Nix sandbox.
    // SAFETY: set once, before the plugin (or any other thread here) reads the environment.
    HOME.call_once(|| unsafe { env::set_var("HOME", common::temp_dir("home")) });
    let config = Config {
        ini_path: common::temp_dir("ini").join("wfx.ini"),
        ..Config::default()
    };
    let host = Host::new(config, frontend);
    // SAFETY: the workspace plugin implements the WFX ABI.
    let source = unsafe { host.open(common::path("filanori")) }.expect("plugin loads");
    Session {
        source,
        _serial: serial,
    }
}

/// A WFT device served from this process for the lifetime of the value.
struct Device {
    server: wft_mock::Server,
    _runtime: Runtime,
}

impl Device {
    fn start() -> Self {
        let runtime = Runtime::new().expect("runtime starts");
        let server = runtime.block_on(wft_mock::Server::start());
        Self {
            server,
            _runtime: runtime,
        }
    }

    /// The plugin path of the device's storage root.
    fn root(&self) -> String {
        format!("/{}", self.server.address)
    }
}

impl Deref for Device {
    type Target = wft_mock::Server;

    fn deref(&self) -> &Self::Target {
        &self.server
    }
}

fn find(source: &FileSource, directory: &str, name: &str) -> File {
    source
        .list(directory)
        .unwrap()
        .into_iter()
        .find(|file| file.name == name)
        .unwrap_or_else(|| panic!("{name} is listed in {directory}"))
}

fn local_selection(directory: &Path, name: &str, content: &str) -> Files {
    let path = directory.join(name);
    fs::write(&path, content).unwrap();
    Files::new(
        directory.to_str().unwrap(),
        vec![local_file(&path).unwrap()],
    )
}

fn progress(ui: &ScriptedFrontend) -> Vec<(i32, Option<String>)> {
    ui.take_events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Progress {
                percent, target, ..
            } => Some((percent, target)),
            _ => None,
        })
        .collect()
}

#[test]
fn root_name() {
    assert_eq!(open().root(), "Filanori");
}

#[test]
fn root_lists_discovered_devices_without_a_hardcoded_entry() {
    let source = open();
    let files = source.list("/").unwrap();
    assert_eq!(files.first().map(|file| file.name.as_str()), Some(".."));
    assert!(files.iter().skip(1).all(File::is_directory));
    let capabilities = source.capabilities();
    assert!(capabilities.copy_in);
    assert!(capabilities.copy_out);
    assert!(capabilities.copy);
    assert!(capabilities.move_);
    assert!(capabilities.delete);
    assert!(capabilities.create_directory);
    assert!(!capabilities.execute);
    // Rename is reported as a file property.
    assert!(capabilities.set_file_property);
}

#[test]
fn invalid_or_unreachable_paths_fail() {
    let source = open();
    assert!(source.module().find_first("nope").is_none());
    assert!(source.module().find_first("/127.0.0.1:1").is_none());
    assert!(!source.exists("/127.0.0.1:1", true, false));
}

#[test]
fn invalid_downloads_are_not_found() {
    let source = open();
    let local = Path::new(env!("CARGO_TARGET_TMPDIR")).join("unused");
    let local = local.to_str().unwrap();
    let mut info = File::regular("/", "x", 0).remote_info();
    assert_eq!(
        source.module().get_file("/", local, 0, &mut info),
        FS_FILE_NOTFOUND
    );
    assert_eq!(
        source
            .module()
            .get_file("/192.168.1.9/", local, 0, &mut info),
        FS_FILE_NOTFOUND
    );
}

#[test]
fn listing_carries_sizes_and_write_times() {
    let device = Device::start();
    device.add_file("Download/a.txt", b"hello");
    device.add_dir("Download/sub");
    let source = open();
    let directory = format!("{}/Download/", device.root());

    let file = find(&source, &directory, "a.txt");
    assert_eq!(file.size, 5);
    let written = UNIX_EPOCH + Duration::from_millis(1_700_000_000_000);
    assert_eq!(file.modification, Some(FileTime::from(written)));
    assert!(find(&source, &directory, "sub").is_directory());
}

#[test]
fn directories_are_created_idempotently_but_not_over_files() {
    let device = Device::start();
    device.add_file("Download/file", b"x");
    let source = open();
    let root = device.root();

    assert!(source.create_directory(&format!("{root}/Download/new")));
    assert!(device.has_dir("Download/new"));
    assert!(source.create_directory(&format!("{root}/Download/new")));
    assert!(!source.create_directory(&format!("{root}/Download/file")));
    assert!(!source.create_directory(&format!("{root}/Missing/child")));
}

#[test]
fn upload_creates_the_file_and_asks_before_replacing() {
    let device = Device::start();
    device.add_dir("Download");
    let ui = Arc::new(ScriptedFrontend::new());
    let source = open_with(ui.clone());
    let target = format!("{}/Download/", device.root());
    let local = common::temp_dir("upload");
    let files = local_selection(&local, "up.txt", "first");
    let options = TransferOptions::default();

    assert_eq!(source.copy_in(&files, &target, options), Ok(FS_FILE_OK));
    assert_eq!(
        device.file("Download/up.txt").as_deref(),
        Some(&b"first"[..])
    );
    assert!(progress(&ui).iter().any(|(percent, _)| *percent == 100));

    let files = local_selection(&local, "up.txt", "second");
    assert_eq!(source.copy_in(&files, &target, options), Ok(FS_FILE_OK));
    assert_eq!(
        device.file("Download/up.txt").as_deref(),
        Some(&b"first"[..])
    );

    ui.push_conflict(Decision::Overwrite);
    assert_eq!(source.copy_in(&files, &target, options), Ok(FS_FILE_OK));
    assert_eq!(
        device.file("Download/up.txt").as_deref(),
        Some(&b"second"[..])
    );
    assert_eq!(device.trashed(), ["Download/up.txt"]);
    assert_eq!(device.file_names(), ["Download/up.txt"]);
}

#[test]
fn upload_of_a_missing_local_file_fails() {
    let device = Device::start();
    device.add_dir("Download");
    let source = open();
    let local = common::temp_dir("upload-missing");
    let target = format!("{}/Download/", device.root());
    let files = local_selection(&local, "gone.txt", "x");
    fs::remove_file(local.join("gone.txt")).unwrap();

    assert_eq!(
        source.copy_in(&files, &target, TransferOptions::default()),
        Ok(FS_FILE_NOTFOUND)
    );
    assert!(device.file_names().is_empty());
}

#[test]
fn a_progress_stop_aborts_an_upload() {
    let device = Device::start();
    device.add_dir("Download");
    let ui = Arc::new(ScriptedFrontend::new());
    let source = open_with(ui.clone());
    let local = common::temp_dir("upload-abort");
    let big = "x".repeat(1 << 20);
    let files = local_selection(&local, "big.bin", &big);

    ui.push_progress(Flow::Stop);
    assert_eq!(
        source.copy_in(
            &files,
            &format!("{}/Download/", device.root()),
            TransferOptions::default()
        ),
        Err(OpError::Aborted)
    );
    assert!(device.file_names().is_empty());
}

#[test]
fn download_writes_the_file_and_resumes_a_partial_one() {
    let device = Device::start();
    device.add_file("Download/big.bin", b"0123456789");
    let ui = Arc::new(ScriptedFrontend::new());
    let source = open_with(ui.clone());
    let directory = format!("{}/Download/", device.root());
    let remote = find(&source, &directory, "big.bin");
    let files = Files::new(&directory, vec![remote]);
    let local = common::temp_dir("download");
    let target = local.to_str().unwrap();
    let options = TransferOptions::default();

    assert_eq!(source.copy_out(&files, target, options), Ok(FS_FILE_OK));
    assert_eq!(fs::read(local.join("big.bin")).unwrap(), b"0123456789");
    assert!(progress(&ui).iter().any(|(percent, _)| *percent == 100));

    // An existing file is skipped without a decision.
    fs::write(local.join("big.bin"), "0123").unwrap();
    assert_eq!(source.copy_out(&files, target, options), Ok(FS_FILE_OK));
    assert_eq!(fs::read(local.join("big.bin")).unwrap(), b"0123");

    ui.push_conflict(Decision::Resume);
    assert_eq!(source.copy_out(&files, target, options), Ok(FS_FILE_OK));
    assert_eq!(fs::read(local.join("big.bin")).unwrap(), b"0123456789");

    // A server that ignores the range restarts the file instead of appending.
    device.state().ignore_range = true;
    fs::write(local.join("big.bin"), "0123").unwrap();
    ui.push_conflict(Decision::Resume);
    assert_eq!(source.copy_out(&files, target, options), Ok(FS_FILE_OK));
    assert_eq!(fs::read(local.join("big.bin")).unwrap(), b"0123456789");

    ui.push_conflict(Decision::Overwrite);
    fs::write(local.join("big.bin"), "stale").unwrap();
    assert_eq!(source.copy_out(&files, target, options), Ok(FS_FILE_OK));
    assert_eq!(fs::read(local.join("big.bin")).unwrap(), b"0123456789");
}

#[test]
fn a_progress_stop_aborts_a_download() {
    let device = Device::start();
    device.add_file("Download/big.bin", &[7; 4096]);
    let ui = Arc::new(ScriptedFrontend::new());
    let source = open_with(ui.clone());
    let directory = format!("{}/Download/", device.root());
    let files = Files::new(&directory, vec![find(&source, &directory, "big.bin")]);
    let local = common::temp_dir("abort");

    ui.push_progress(Flow::Stop);
    assert_eq!(
        source.copy_out(&files, local.to_str().unwrap(), TransferOptions::default()),
        Err(OpError::Aborted)
    );
}

#[test]
fn files_are_copied_and_moved_within_a_device() {
    let device = Device::start();
    device.add_file("A/x.txt", b"new");
    device.add_file("B/x.txt", b"old");
    device.add_dir("C");
    let ui = Arc::new(ScriptedFrontend::new());
    let source = open_with(ui.clone());
    let root = device.root();
    let from = format!("{root}/A/");
    let files = Files::new(&from, vec![find(&source, &from, "x.txt")]);
    let options = TransferOptions::default();

    // The target exists, so the host asks; the unanswered default skips.
    assert_eq!(
        source.copy(&files, &format!("{root}/B/"), options),
        Ok(FS_FILE_OK)
    );
    assert_eq!(device.file("B/x.txt").as_deref(), Some(&b"old"[..]));

    ui.push_conflict(Decision::Overwrite);
    assert_eq!(
        source.copy(&files, &format!("{root}/B/"), options),
        Ok(FS_FILE_OK)
    );
    assert_eq!(device.file("B/x.txt").as_deref(), Some(&b"new"[..]));
    assert_eq!(device.trashed(), ["B/x.txt"]);

    assert_eq!(
        source.move_files(&files, &format!("{root}/C/"), options),
        Ok(FS_FILE_OK)
    );
    assert_eq!(device.file_names(), ["B/x.txt", "C/x.txt"]);
}

#[test]
fn a_moved_directory_keeps_its_contents_and_leaves_no_source() {
    let device = Device::start();
    device.add_file("A/tree/inner/leaf.txt", b"leaf");
    device.add_file("A/tree/top.txt", b"top");
    device.add_dir("B");
    let source = open();
    let root = device.root();
    let from = format!("{root}/A/");
    let files = Files::new(&from, vec![find(&source, &from, "tree")]);

    assert_eq!(
        source.move_files(&files, &format!("{root}/B/"), TransferOptions::default()),
        Ok(FS_FILE_OK)
    );
    assert_eq!(
        device.file_names(),
        ["B/tree/inner/leaf.txt", "B/tree/top.txt"]
    );
    assert!(!device.has_dir("A/tree"));
}

#[test]
fn renaming_keeps_file_names_and_renames_directories() {
    let device = Device::start();
    device.add_file("A/x.txt", b"x");
    device.add_file("A/dir/inner.txt", b"i");
    let source = open();
    let root = device.root();
    let mut info = File::regular("/", "x", 0).remote_info();
    let module = source.module();

    assert_eq!(
        module.ren_mov_file(
            &format!("{root}/A/x.txt"),
            &format!("{root}/A/y.txt"),
            true,
            false,
            &mut info
        ),
        FS_FILE_NOTSUPPORTED
    );
    assert_eq!(
        module.ren_mov_file(
            &format!("{root}/A/dir"),
            &format!("{root}/A/renamed"),
            true,
            false,
            &mut info
        ),
        FS_FILE_OK
    );
    assert_eq!(device.file_names(), ["A/renamed/inner.txt", "A/x.txt"]);
}

#[test]
fn delete_moves_files_to_the_trash_and_removes_empty_directories() {
    let device = Device::start();
    device.add_file("A/tree/leaf.txt", b"leaf");
    let source = open();
    let root = device.root();
    let from = format!("{root}/A/");
    let files = Files::new(&from, vec![find(&source, &from, "tree")]);

    assert_eq!(source.delete(&files), Ok(()));
    assert_eq!(device.trashed(), ["A/tree/leaf.txt", "A/tree"]);
    assert!(device.file_names().is_empty());
    assert!(!device.has_dir("A/tree"));

    // DC only removes a directory it has emptied.
    device.add_file("A/full/leaf.txt", b"leaf");
    assert!(!source.module().remove_dir(&format!("{root}/A/full")));
    assert!(device.has_dir("A/full"));
    assert!(
        !source
            .module()
            .delete_file(&format!("{root}/A/missing.txt"))
    );
}
