//! Tests for the real Filanori plugin through the DC host, with an in-process WFT device.

mod common;

use std::env;
use std::fs;
use std::ops::Deref;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::time::{Duration, UNIX_EPOCH};

use wft_mock::Server;
use wfx::abi::{
    FS_COPYFLAGS_RESUME, FS_FILE_EXISTSRESUMEALLOWED, FS_FILE_NOTFOUND, FS_FILE_NOTSUPPORTED,
    FS_FILE_OK, FileTime,
};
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

/// The plugin path of a simulated device's storage root.
fn root(device: &Server) -> String {
    format!("/{}", device.address)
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
fn root_lists_devices_and_rejects_invalid_paths() {
    let source = open();
    assert_eq!(source.root(), "Filanori");
    let files = source.list("/").unwrap();
    assert_eq!(files.first().map(|file| file.name.as_str()), Some(".."));
    assert!(files.iter().skip(1).all(File::is_directory));
    let capabilities = source.capabilities();
    assert!(capabilities.copy_in && capabilities.copy_out);
    assert!(capabilities.copy && capabilities.move_ && capabilities.delete);
    assert!(capabilities.create_directory && !capabilities.execute);
    // Rename is reported as a file property.
    assert!(capabilities.set_file_property);

    let module = source.module();
    assert!(module.find_first("nope").is_none());
    assert!(module.find_first("/127.0.0.1:1").is_none());
    assert!(!source.exists("/127.0.0.1:1", true, false));
    let local = Path::new(env!("CARGO_TARGET_TMPDIR")).join("unused");
    let local = local.to_str().unwrap();
    let mut info = File::regular("/", "x", 0).remote_info();
    assert_eq!(module.get_file("/", local, 0, &mut info), FS_FILE_NOTFOUND);
    assert_eq!(
        module.get_file("/192.168.1.9/", local, 0, &mut info),
        FS_FILE_NOTFOUND
    );
}

#[test]
fn invalid_paths_and_local_checks_precede_device_connections() {
    let source = open();
    let module = source.module();
    let dir = common::temp_dir("path-check-order");
    let existing = dir.join("existing");
    fs::write(&existing, b"local").unwrap();
    let existing = existing.to_str().unwrap();
    let missing = dir.join("missing");
    let missing = missing.to_str().unwrap();
    let remote = "/127.0.0.1:1/file";
    let mut info = File::regular("/", "x", 0).remote_info();

    assert_eq!(
        module.get_file(remote, existing, 0, &mut info),
        FS_FILE_EXISTSRESUMEALLOWED
    );
    assert_eq!(
        module.get_file("/127.0.0.1:1/", existing, 0, &mut info),
        FS_FILE_NOTFOUND
    );
    assert_eq!(
        module.put_file(existing, remote, FS_COPYFLAGS_RESUME),
        FS_FILE_NOTSUPPORTED
    );
    assert_eq!(module.put_file(missing, remote, 0), FS_FILE_NOTFOUND);
    assert_eq!(
        module.ren_mov_file(remote, "/invalid", false, false, &mut info),
        FS_FILE_NOTFOUND
    );
}

#[test]
fn listing_carries_sizes_and_times_and_directories_are_created() {
    let device = Server::start();
    device.add_file("Download/a.txt", b"hello");
    device.add_dir("Download/sub");
    let source = open();
    let root = root(&device);
    let directory = format!("{root}/Download/");

    let file = find(&source, &directory, "a.txt");
    assert_eq!(file.size, 5);
    let written = UNIX_EPOCH + Duration::from_millis(wft_mock::MODIFIED);
    assert_eq!(file.modification, Some(FileTime::from(written)));
    assert!(find(&source, &directory, "sub").is_directory());

    assert!(source.create_directory(&format!("{root}/Download/new")));
    assert!(device.has_dir("Download/new"));
    assert!(source.create_directory(&format!("{root}/Download/new")));
    assert!(!source.create_directory(&format!("{root}/Download/a.txt")));
    assert!(!source.create_directory(&format!("{root}/Missing/child")));
}

#[test]
fn upload_creates_the_file_and_asks_before_replacing() {
    let device = Server::start();
    device.add_dir("Download");
    let ui = Arc::new(ScriptedFrontend::new());
    let source = open_with(ui.clone());
    let target = format!("{}/Download/", root(&device));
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
    assert_eq!(device.trash_names(), ["up.txt"]);
    assert_eq!(device.file_names(), ["Download/up.txt"]);
}

#[test]
fn upload_retries_an_interrupted_transfer() {
    let device = Server::start();
    device.add_dir("Download");
    device.fail_uploads(1, false);
    let source = open();
    let target = format!("{}/Download/", root(&device));
    let local = common::temp_dir("upload-retry");
    let content = "x".repeat(64 * 1024);
    let files = local_selection(&local, "up.txt", &content);
    assert_eq!(
        source.copy_in(&files, &target, TransferOptions::default()),
        Ok(FS_FILE_OK)
    );
    assert_eq!(
        device.file("Download/up.txt").as_deref(),
        Some(content.as_bytes())
    );
}

#[test]
fn relay_reopens_an_interrupted_phone_source() {
    let (a, b) = (Server::start(), Server::start());
    let content = vec![6; 64 * 1024];
    a.add_file("A/file", &content);
    b.add_dir("B");
    b.fail_uploads(1, false);
    let source = open();
    let from = format!("{}/A/", root(&a));
    let files = Files::new(&from, vec![find(&source, &from, "file")]);
    assert_eq!(
        source.copy(
            &files,
            &format!("{}/B/", root(&b)),
            TransferOptions::default()
        ),
        Ok(FS_FILE_OK)
    );
    assert_eq!(b.file("B/file"), Some(content));
}

#[test]
fn a_missing_local_file_or_a_progress_stop_stores_nothing() {
    let device = Server::start();
    device.add_dir("Download");
    let ui = Arc::new(ScriptedFrontend::new());
    let source = open_with(ui.clone());
    let local = common::temp_dir("upload-failed");
    let target = format!("{}/Download/", root(&device));
    let options = TransferOptions::default();

    let files = local_selection(&local, "gone.txt", "x");
    fs::remove_file(local.join("gone.txt")).unwrap();
    assert_eq!(
        source.copy_in(&files, &target, options),
        Ok(FS_FILE_NOTFOUND)
    );

    let files = local_selection(&local, "big.bin", &"x".repeat(1 << 20));
    ui.push_progress(Flow::Stop);
    assert_eq!(
        source.copy_in(&files, &target, options),
        Err(OpError::Aborted)
    );
    assert!(device.file_names().is_empty());
}

#[test]
fn download_writes_resumes_and_aborts() {
    let device = Server::start();
    device.add_file("Download/big.bin", b"0123456789");
    let ui = Arc::new(ScriptedFrontend::new());
    let source = open_with(ui.clone());
    let directory = format!("{}/Download/", root(&device));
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
    device.ignore_range(true);
    fs::write(local.join("big.bin"), "0123").unwrap();
    ui.push_conflict(Decision::Resume);
    assert_eq!(source.copy_out(&files, target, options), Ok(FS_FILE_OK));
    assert_eq!(fs::read(local.join("big.bin")).unwrap(), b"0123456789");

    ui.push_conflict(Decision::Overwrite);
    fs::write(local.join("big.bin"), "stale").unwrap();
    assert_eq!(source.copy_out(&files, target, options), Ok(FS_FILE_OK));
    assert_eq!(fs::read(local.join("big.bin")).unwrap(), b"0123456789");

    ui.push_conflict(Decision::Overwrite);
    ui.push_progress(Flow::Stop);
    assert_eq!(
        source.copy_out(&files, target, options),
        Err(OpError::Aborted)
    );
}

#[test]
fn files_are_copied_and_moved_within_a_device() {
    let device = Server::start();
    device.add_file("A/x.txt", b"new");
    device.add_file("B/x.txt", b"old");
    device.add_dir("C");
    let ui = Arc::new(ScriptedFrontend::new());
    let source = open_with(ui.clone());
    let root = root(&device);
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
    assert_eq!(device.trash_names(), ["x.txt"]);

    assert_eq!(
        source.move_files(&files, &format!("{root}/C/"), options),
        Ok(FS_FILE_OK)
    );
    assert_eq!(device.file_names(), ["B/x.txt", "C/x.txt"]);
}

#[test]
fn directories_are_moved_whole_and_renamed_but_files_are_not() {
    let device = Server::start();
    device.add_file("A/tree/inner/leaf.txt", b"leaf");
    device.add_file("A/tree/top.txt", b"top");
    device.add_file("A/x.txt", b"x");
    device.add_dir("B");
    let source = open();
    let root = root(&device);
    let from = format!("{root}/A/");
    let files = Files::new(&from, vec![find(&source, &from, "tree")]);

    assert_eq!(
        source.move_files(&files, &format!("{root}/B/"), TransferOptions::default()),
        Ok(FS_FILE_OK)
    );
    assert!(!device.has_dir("A/tree"));

    let mut info = File::regular("/", "x", 0).remote_info();
    let module = source.module();
    let rename = |from: &str, to: &str, info: &mut _| {
        module.ren_mov_file(
            &format!("{root}/{from}"),
            &format!("{root}/{to}"),
            true,
            false,
            info,
        )
    };
    assert_eq!(
        rename("A/x.txt", "A/y.txt", &mut info),
        FS_FILE_NOTSUPPORTED
    );
    assert_eq!(rename("B/tree", "B/renamed", &mut info), FS_FILE_OK);
    assert_eq!(
        device.file_names(),
        ["A/x.txt", "B/renamed/inner/leaf.txt", "B/renamed/top.txt"]
    );
}

#[test]
fn files_and_directories_are_relayed_between_devices() {
    let (a, b) = (Server::start(), Server::start());
    a.add_file("A/tree/inner/leaf.txt", b"leaf");
    a.add_file("A/x.txt", b"new");
    b.add_file("B/x.txt", b"old");
    let ui = Arc::new(ScriptedFrontend::new());
    let source = open_with(ui.clone());
    let (root_a, root_b) = (root(&a), root(&b));
    let from = format!("{root_a}/A/");
    let target = format!("{root_b}/B/");
    let files = Files::new(&from, vec![find(&source, &from, "x.txt")]);
    let options = TransferOptions::default();

    // The target exists, so the host asks; the unanswered default skips.
    assert_eq!(source.copy(&files, &target, options), Ok(FS_FILE_OK));
    assert_eq!(b.file("B/x.txt").as_deref(), Some(&b"old"[..]));

    ui.push_conflict(Decision::Overwrite);
    assert_eq!(source.copy(&files, &target, options), Ok(FS_FILE_OK));
    assert_eq!(b.file("B/x.txt").as_deref(), Some(&b"new"[..]));
    assert_eq!(b.trash_names(), ["x.txt"]);
    assert!(progress(&ui).iter().any(|(percent, _)| *percent == 100));

    let tree = Files::new(&from, vec![find(&source, &from, "tree")]);
    assert_eq!(source.move_files(&tree, &target, options), Ok(FS_FILE_OK));
    assert_eq!(
        b.file("B/tree/inner/leaf.txt").as_deref(),
        Some(&b"leaf"[..])
    );
    assert_eq!(a.file_names(), ["A/x.txt"]);
    assert_eq!(a.trash_names(), ["inner", "leaf.txt", "tree"]);

    let mut info = File::regular("/", "x", 0).remote_info();
    let module = source.module();
    let renamed = format!("{root_b}/B/y.txt");
    let result = module.ren_mov_file(&format!("{from}x.txt"), &renamed, true, false, &mut info);
    assert_eq!(result, FS_FILE_OK);
    assert_eq!(b.file("B/y.txt").as_deref(), Some(&b"new"[..]));
    assert!(a.file("A/x.txt").is_none());
}

#[test]
fn a_progress_stop_aborts_a_relay_and_stores_nothing() {
    let (a, b) = (Server::start(), Server::start());
    a.add_file("A/big.bin", &[b'x'; 1 << 20]);
    b.add_dir("B");
    let ui = Arc::new(ScriptedFrontend::new());
    let source = open_with(ui.clone());
    let from = format!("{}/A/", root(&a));
    let files = Files::new(&from, vec![find(&source, &from, "big.bin")]);

    ui.push_progress(Flow::Stop);
    let target = format!("{}/B/", root(&b));
    assert_eq!(
        source.move_files(&files, &target, TransferOptions::default()),
        Err(OpError::Aborted)
    );
    assert!(b.file_names().is_empty());
    assert_eq!(a.file_names(), ["A/big.bin"]);
}

#[test]
fn delete_moves_files_to_the_trash_and_removes_empty_directories() {
    let device = Server::start();
    device.add_file("A/tree/leaf.txt", b"leaf");
    let source = open();
    let root = root(&device);
    let from = format!("{root}/A/");
    let files = Files::new(&from, vec![find(&source, &from, "tree")]);

    assert_eq!(source.delete(&files), Ok(()));
    assert_eq!(device.trash_names(), ["leaf.txt", "tree"]);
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
