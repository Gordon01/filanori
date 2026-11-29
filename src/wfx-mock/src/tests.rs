use std::ffi::{CStr, c_char, c_void};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;
use wfx::abi::{
    FS_COPYFLAGS_MOVE, FS_COPYFLAGS_OVERWRITE, FS_COPYFLAGS_RESUME, FS_EXEC_ERROR, FS_FILE_EXISTS,
    FS_FILE_NOTFOUND, FS_FILE_NOTSUPPORTED, FS_FILE_OK, FS_FILE_READERROR, FS_FILE_WRITEERROR,
    FindData, INVALID_HANDLE_VALUE, MAX_PATH, to_wide,
};

use super::*;

static SERIAL: Mutex<()> = Mutex::new(());
static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Session {
    dir: PathBuf,
    _guard: MutexGuard<'static, ()>,
}

impl Session {
    fn new() -> Self {
        let guard = SERIAL.lock().unwrap_or_else(|poison| poison.into_inner());
        *state() = State::default();
        let dir = std::env::temp_dir().join(format!(
            "wfx-mock-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir(&dir).unwrap();
        Self { dir, _guard: guard }
    }

    fn put(&self, remote: &str, text: &str, flags: i32) -> i32 {
        let local = self.dir.join("upload.json");
        std::fs::write(&local, text).unwrap();
        let (local, remote) = (to_wide(local.to_str().unwrap()), to_wide(remote));
        // SAFETY: valid NUL-terminated paths.
        unsafe { FsPutFileW(local.as_ptr(), remote.as_ptr(), flags) }
    }

    fn get(&self, remote: &str, flags: i32) -> i32 {
        let (remote, local) = (
            to_wide(remote),
            to_wide(self.dir.join("download").to_str().unwrap()),
        );
        // SAFETY: valid NUL-terminated paths; null info is supported.
        unsafe { FsGetFileW(remote.as_ptr(), local.as_ptr(), flags, std::ptr::null_mut()) }
    }

    fn read(&self, remote: &str) -> Value {
        assert_eq!(self.get(remote, FS_COPYFLAGS_OVERWRITE), FS_FILE_OK);
        serde_json::from_slice(&std::fs::read(self.dir.join("download")).unwrap()).unwrap()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for entry in std::fs::read_dir(&self.dir).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        std::fs::remove_dir(&self.dir).unwrap();
    }
}

fn execute(path: &str) -> i32 {
    let mut path = to_wide(path);
    path.resize(MAX_PATH, 0);
    let verb = to_wide("open");
    // SAFETY: writable MAX_PATH buffer and NUL-terminated verb.
    unsafe { FsExecuteFileW(std::ptr::null_mut(), path.as_mut_ptr(), verb.as_ptr()) }
}

fn delete(path: &str) -> i32 {
    let path = to_wide(path);
    // SAFETY: valid NUL-terminated path.
    unsafe { FsDeleteFileW(path.as_ptr()) }
}

fn first(path: &str) -> (*mut c_void, FindData) {
    let path = to_wide(path);
    let mut data = FindData::default();
    // SAFETY: valid path and writable FindData.
    let handle = unsafe { FsFindFirstW(path.as_ptr(), &mut data) };
    (handle, data)
}

fn listing(path: &str) -> Vec<String> {
    let (handle, mut data) = first(path);
    if handle == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let mut names = vec![data.name()];
    // SAFETY: live enumeration and writable FindData.
    while unsafe { FsFindNextW(handle, &mut data) } != 0 {
        names.push(data.name());
    }
    // SAFETY: the live enumeration is closed exactly once.
    assert_eq!(unsafe { FsFindClose(handle) }, 0);
    names
}

#[test]
fn initial_tree_is_discoverable_without_setup() {
    let s = Session::new();
    let mut name = [0 as c_char; MAX_PATH];
    // SAFETY: writable root-name buffer.
    unsafe { FsGetDefRootName(name.as_mut_ptr(), MAX_PATH as i32) };
    // SAFETY: the export NUL-terminates the name.
    assert_eq!(
        unsafe { CStr::from_ptr(name.as_ptr()) }.to_str().unwrap(),
        "Mock"
    );
    assert_eq!(listing("\\"), ["scripts", "logs", "files"]);
    assert_eq!(
        listing("\\scripts\\"),
        ["README.txt", "empty.json", "example.json"]
    );
    assert_eq!(listing("/logs"), ["trace.json", "status.json"]);
    assert_eq!(s.get("/scripts/README.txt", 0), FS_FILE_OK);
    assert!(
        std::fs::read_to_string(s.dir.join("download"))
            .unwrap()
            .contains("Press Enter")
    );
    assert!(s.read("/logs/status.json")["active_script"].is_null());
}

#[test]
fn activation_replays_queues_and_control_traffic_is_not_scripted() {
    let s = Session::new();
    let script = json!({
        "listings": {"/": [{"name": "a"}]},
        "results": {"FsGetFileW": [FS_FILE_READERROR, FS_FILE_OK]},
        "hooks": {"FsGetFileW": [[{"kind": "log", "msg_type": 3, "text": "test"}]]},
    });
    assert_eq!(
        s.put("/scripts/test.json", &script.to_string(), 0),
        FS_FILE_OK
    );
    assert!(listing("/files").is_empty(), "upload must not activate");
    assert_eq!(execute("/scripts/test.json"), 0);
    assert_eq!(listing("/"), ["scripts", "logs", "files"]);
    listing("/scripts");
    s.read("/logs/status.json");
    let trace = s.read("/logs/trace.json");
    assert_eq!(trace, json!([]));
    assert_eq!(s.get("/files/a", 0), FS_FILE_READERROR);
    assert_eq!(s.get("/files/a", 0), FS_FILE_OK);
    let trace = s.read("/logs/trace.json");
    assert_eq!(trace[0]["remote"], "/files/a");
    assert_eq!(trace[0]["ret"], FS_FILE_READERROR);
    assert_eq!(trace[1], json!({"hook": "log", "missing": true}));
    assert_eq!(trace[2]["ret"], FS_FILE_OK);
    assert_eq!(s.read("/logs/trace.json"), trace);
    assert_eq!(delete("/logs/trace.json"), 1);
    assert_eq!(s.read("/logs/trace.json"), json!([]));
    assert_eq!(execute("/scripts/test.json"), 0);
    assert_eq!(s.get("/files/a", 0), FS_FILE_READERROR);
    assert_eq!(s.read("/logs/status.json")["active_script"], "test.json");
}

#[test]
fn failed_controls_preserve_stored_and_active_scripts() {
    let s = Session::new();
    let script = json!({"listings": {"/": [{"name": "kept"}]}});
    assert_eq!(
        s.put("/scripts/test.json", &script.to_string(), 0),
        FS_FILE_OK
    );
    assert_eq!(execute("/scripts/test.json"), 0);
    for invalid in [
        "{",
        "{\"unknown\": true}",
        "{\"listings\": []}",
        "{\"exec_rewrite\": \"/../logs\"}",
    ] {
        assert_eq!(
            s.put("/scripts/test.json", invalid, FS_COPYFLAGS_OVERWRITE),
            FS_FILE_WRITEERROR
        );
        assert!(
            s.read("/logs/status.json")["last_error"]
                .as_str()
                .unwrap()
                .contains("Invalid script")
        );
        assert_eq!(s.read("/scripts/test.json"), script);
        assert_eq!(listing("/files"), ["kept"]);
    }
    assert_eq!(execute("/scripts/missing.json"), FS_EXEC_ERROR);
    assert_eq!(s.read("/logs/status.json")["active_script"], "test.json");
    assert_eq!(s.get("/logs/missing.json", 0), FS_FILE_NOTFOUND);
    assert_eq!(
        s.get("/logs/trace.json", FS_COPYFLAGS_RESUME),
        FS_FILE_NOTSUPPORTED
    );
    let local = to_wide(s.dir.join("missing").to_str().unwrap());
    let remote = to_wide("/scripts/missing.json");
    // SAFETY: valid NUL-terminated paths.
    assert_eq!(
        unsafe { FsPutFileW(local.as_ptr(), remote.as_ptr(), 0) },
        FS_FILE_READERROR
    );
    assert_eq!(execute("/scripts/test.json"), 0);
    assert!(s.read("/logs/status.json")["last_error"].is_null());
    let mut data = FindData::default();
    // SAFETY: the mock rejects a null remote path before accessing FindData.
    assert_eq!(
        unsafe { FsFindFirstW(std::ptr::null(), &mut data) },
        INVALID_HANDLE_VALUE
    );
}

#[test]
fn control_transfers_honor_overwrite_move_and_fixed_files() {
    let s = Session::new();
    assert_eq!(s.put("/scripts/a.json", "{}", 0), FS_FILE_OK);
    assert_eq!(
        s.put("/scripts/a.json", "{\"contents\":\"x\"}", 0),
        FS_FILE_EXISTS
    );
    assert_eq!(s.read("/scripts/a.json"), json!({}));
    assert_eq!(
        s.put(
            "/scripts/a.json",
            "{\"contents\":\"x\"}",
            FS_COPYFLAGS_OVERWRITE
        ),
        FS_FILE_OK
    );
    assert_eq!(
        s.put("/scripts/a.json", "{}", FS_COPYFLAGS_RESUME),
        FS_FILE_NOTSUPPORTED
    );
    let (a, b) = (to_wide("/scripts/a.json"), to_wide("/scripts/b.json"));
    // SAFETY: valid paths; control renames ignore RemoteInfo.
    assert_eq!(
        unsafe { FsRenMovFileW(a.as_ptr(), b.as_ptr(), 0, 0, std::ptr::null_mut()) },
        FS_FILE_OK
    );
    assert_eq!(s.read("/scripts/b.json"), json!({"contents": "x"}));
    assert_eq!(execute("/scripts/a.json"), 0);
    // SAFETY: valid paths.
    assert_eq!(
        unsafe { FsRenMovFileW(a.as_ptr(), b.as_ptr(), 1, 0, std::ptr::null_mut()) },
        FS_FILE_EXISTS
    );
    assert_eq!(
        unsafe { FsRenMovFileW(a.as_ptr(), b.as_ptr(), 1, 1, std::ptr::null_mut()) },
        FS_FILE_OK
    );
    assert_eq!(s.read("/logs/status.json")["active_script"], "b.json");
    assert_eq!(s.get("/scripts/b.json", 0), FS_FILE_EXISTS);
    assert_eq!(
        s.get(
            "/scripts/b.json",
            FS_COPYFLAGS_MOVE | FS_COPYFLAGS_OVERWRITE
        ),
        FS_FILE_OK
    );
    assert_eq!(
        s.get("/scripts/b.json", FS_COPYFLAGS_OVERWRITE),
        FS_FILE_NOTFOUND
    );
    assert_eq!(
        s.put("/scripts/moved.json", "{}", FS_COPYFLAGS_MOVE),
        FS_FILE_OK
    );
    assert!(!s.dir.join("upload.json").exists());
    assert_eq!(delete("/scripts/README.txt"), 0);
    assert_eq!(
        s.put("/logs/trace.json", "[]", FS_COPYFLAGS_OVERWRITE),
        FS_FILE_NOTSUPPORTED
    );
    assert_eq!(
        s.get("/logs/status.json", FS_COPYFLAGS_MOVE),
        FS_FILE_NOTSUPPORTED
    );
    let bad_local = to_wide(s.dir.join("absent/file").to_str().unwrap());
    let remote = to_wide("/logs/trace.json");
    // SAFETY: valid paths.
    assert_eq!(
        unsafe { FsGetFileW(remote.as_ptr(), bad_local.as_ptr(), 0, std::ptr::null_mut()) },
        FS_FILE_WRITEERROR
    );
}

#[test]
fn namespace_routing_and_live_enumerations_survive_activation() {
    let s = Session::new();
    let script = json!({"listings": {
        "/": [{"name": "a"}, {"name": "b"}],
        "/d": [{"name": "no-slash"}],
        "/d/": [{"name": "slash"}],
    }});
    assert_eq!(
        s.put("\\scripts\\test.json", &script.to_string(), 0),
        FS_FILE_OK
    );
    let (control, _) = first("/scripts");
    assert_eq!(execute("\\scripts\\test.json"), 0);
    let (simulated, _) = first("/files");
    assert_ne!(control, simulated);
    assert_eq!(execute("/scripts/test.json"), 0);
    let mut data = FindData::default();
    // SAFETY: both enumerations remain live across activation.
    assert_eq!(unsafe { FsFindNextW(control, &mut data) }, 1);
    assert_eq!(data.name(), "empty.json");
    assert_eq!(unsafe { FsFindNextW(simulated, &mut data) }, 1);
    assert_eq!(data.name(), "b");
    // SAFETY: both live enumerations are closed exactly once.
    unsafe {
        FsFindClose(control);
        FsFindClose(simulated);
    }
    assert_eq!(listing("\\files\\d"), ["no-slash"]);
    assert_eq!(listing("\\files\\d\\"), ["slash"]);
    let before = s.read("/logs/trace.json");
    for path in [
        "/files-other/a",
        "/scripts-other/a.json",
        "/scripts/../a.json",
        "/files/../logs",
    ] {
        assert_eq!(s.put(path, "{}", 0), FS_FILE_NOTSUPPORTED);
        assert_eq!(execute(path), FS_EXEC_ERROR);
    }
    let old = to_wide("/files/a");
    let new = to_wide("/scripts/a.json");
    // SAFETY: valid paths.
    assert_eq!(
        unsafe { FsRenMovFileW(old.as_ptr(), new.as_ptr(), 1, 0, std::ptr::null_mut()) },
        FS_FILE_NOTSUPPORTED
    );
    assert_eq!(s.read("/logs/trace.json"), before);
}

#[test]
fn simulated_download_reports_actual_io_failure_in_trace() {
    let s = Session::new();
    assert_eq!(
        s.put("/scripts/test.json", "{\"contents\":\"x\"}", 0),
        FS_FILE_OK
    );
    assert_eq!(execute("/scripts/test.json"), 0);
    let remote = to_wide("/files/a");
    let local = to_wide(s.dir.join("absent/file").to_str().unwrap());
    // SAFETY: valid NUL-terminated paths.
    assert_eq!(
        unsafe { FsGetFileW(remote.as_ptr(), local.as_ptr(), 0, std::ptr::null_mut()) },
        FS_FILE_WRITEERROR
    );
    assert_eq!(s.read("/logs/trace.json")[0]["ret"], FS_FILE_WRITEERROR);
    assert!(
        s.read("/logs/status.json")["last_error"]
            .as_str()
            .unwrap()
            .contains("Download to")
    );
}

#[test]
fn backend_trait_drives_the_manual_workflow_without_abi_calls() {
    use wfx::{Execution, FileSystem, TransferOptions};
    let s = Session::new();
    let backend = backend::Backend;
    assert_eq!(
        backend
            .list("/")
            .unwrap()
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        ["scripts", "logs", "files"]
    );
    let upload = s.dir.join("manual.json");
    std::fs::write(
        &upload,
        json!({
            "listings": {"/": [{"name": "hello.txt", "size": 6}]},
            "contents": "hello\n",
        })
        .to_string(),
    )
    .unwrap();
    backend
        .put(&upload, "/scripts/manual.json", TransferOptions::default())
        .unwrap();
    assert_eq!(
        backend.execute("/scripts/manual.json", "open").unwrap(),
        Execution::Success
    );
    let files = backend.list("/files").unwrap();
    assert_eq!(files[0].name, "hello.txt");
    assert_eq!(files[0].size, 6);
    backend
        .get("/files/hello.txt", &s.dir.join("hello.txt"), false)
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(s.dir.join("hello.txt")).unwrap(),
        "hello\n"
    );
    backend.delete("/logs/trace.json").unwrap();
    backend
        .get("/logs/status.json", &s.dir.join("status.json"), false)
        .unwrap();
    let status: Value =
        serde_json::from_slice(&std::fs::read(s.dir.join("status.json")).unwrap()).unwrap();
    assert_eq!(status["active_script"], "manual.json");
}
