//! Spec scenarios S1–S10 replayed against `wfx-mock`, comparing full call traces.

mod common;

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use libloading::Library;
use serde_json::{Value, json};
use wfx::abi::{
    BG_ASK_USER, BG_DOWNLOAD, DefaultParams, FS_COPYFLAGS_OVERWRITE, FS_CRYPT_LOAD_PASSWORD,
    FS_CRYPT_LOAD_PASSWORD_NO_UI, FS_CRYPT_SAVE_PASSWORD, FS_EXEC_SYMLINK, FS_FILE_EXISTS,
    FS_FILE_EXISTSRESUMEALLOWED, FS_FILE_NOTFOUND, FS_FILE_OK, FS_STATUS_END, FS_STATUS_OP_ATTRIB,
    FS_STATUS_OP_DELETE, FS_STATUS_OP_EXEC, FS_STATUS_OP_GET_MULTI_THREAD, FS_STATUS_OP_GET_SINGLE,
    FS_STATUS_OP_LIST, FS_STATUS_OP_MKDIR, FS_STATUS_OP_PUT_SINGLE, FS_STATUS_OP_RENMOV_SINGLE,
    FS_STATUS_START, FileTime, MAX_PATH, MSGTYPE_CONNECT, MSGTYPE_DISCONNECT, RT_MSG_YES_NO,
    RT_PASSWORD, RT_USERNAME, to_wide,
};
use wfx_host::{
    Attributes, Config, Connection, Decision, Event, Execution, Exists, File, FileSource, Files,
    Flow, Frontend, Host, NewProperties, OpError, ScriptedFrontend, Statistics, TransferOptions,
    local_file,
};

/// A FILETIME in 2023 with sub-second digits.
const TIME: u64 = 133_444_444_444_444_444;
static SERIAL: Mutex<()> = Mutex::new(());

fn plugin() -> &'static Path {
    common::path("wfx-mock")
}

fn mock() -> &'static Library {
    static LIBRARY: OnceLock<Library> = OnceLock::new();
    // SAFETY: the workspace mock implements the WFX ABI.
    LIBRARY.get_or_init(|| unsafe { Library::new(plugin()) }.expect("mock loads"))
}

fn script(script: &Value) {
    let dir = common::temp_dir("mock-control");
    let local = dir.join("scenario.json");
    fs::write(&local, script.to_string()).unwrap();
    let local = to_wide(local.to_str().unwrap());
    let mut remote = to_wide("/scripts/scenario.json");
    remote.resize(MAX_PATH, 0);
    let verb = to_wide("open");
    // SAFETY: standard WFX signatures and valid NUL-terminated buffers.
    unsafe {
        let put = mock().get::<wfx::abi::FsPutFileW>(b"FsPutFileW").unwrap();
        let execute = mock()
            .get::<wfx::abi::FsExecuteFileW>(b"FsExecuteFileW")
            .unwrap();
        assert_eq!(
            put(local.as_ptr(), remote.as_ptr(), FS_COPYFLAGS_OVERWRITE),
            FS_FILE_OK
        );
        assert_eq!(
            execute(std::ptr::null_mut(), remote.as_mut_ptr(), verb.as_ptr()),
            0
        );
    }
}

fn take() -> Vec<Value> {
    let local = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mock-trace.json");
    let path = to_wide(local.to_str().unwrap());
    let remote = to_wide("/logs/trace.json");
    // SAFETY: standard WFX signatures and valid buffers; control gets ignore RemoteInfo.
    unsafe {
        let get = mock().get::<wfx::abi::FsGetFileW>(b"FsGetFileW").unwrap();
        let delete = mock()
            .get::<wfx::abi::FsDeleteFileW>(b"FsDeleteFileW")
            .unwrap();
        assert_eq!(
            get(
                remote.as_ptr(),
                path.as_ptr(),
                FS_COPYFLAGS_OVERWRITE,
                std::ptr::null_mut()
            ),
            FS_FILE_OK
        );
        let trace = serde_json::from_slice(&fs::read(&local).unwrap()).unwrap();
        assert_eq!(delete(remote.as_ptr()), 1);
        fs::remove_file(local).unwrap();
        trace
    }
}

/// A host with an open mock root; the mock's global state is serialized.
struct Session {
    source: FileSource,
    host: Host,
    ui: Arc<ScriptedFrontend>,
    _serial: MutexGuard<'static, ()>,
}

fn config() -> Config {
    Config {
        ini_path: "wfx.ini".into(),
        ..Config::default()
    }
}

/// Opens the mock under `script`; returns the session and the opening trace.
fn open_with(config: Config, plan: &Value) -> (Session, Vec<Value>) {
    let serial = SERIAL.lock().unwrap_or_else(|poison| poison.into_inner());
    script(plan);
    let ui = Arc::new(ScriptedFrontend::new());
    let host = Host::new(config, ui.clone());
    // SAFETY: the workspace mock implements the WFX ABI.
    let source = unsafe { host.open(plugin()) }.expect("mock opens");
    let trace = take();
    let session = Session {
        source,
        host,
        ui,
        _serial: serial,
    };
    (session, trace)
}

fn open(plan: &Value) -> Session {
    open_with(config(), plan).0
}

fn status(path: &str, start_end: i32, op: i32) -> Value {
    json!({"fn": "FsStatusInfoW", "path": path, "start_end": start_end, "op": op, "ret": 0})
}

fn first(path: &str, handle: Option<usize>) -> Value {
    json!({"fn": "FsFindFirstW", "path": path, "handle": handle, "ret": 0})
}

fn next(handle: usize, found: bool) -> Value {
    json!({"fn": "FsFindNextW", "handle": handle, "ret": i32::from(found)})
}

fn close(handle: usize) -> Value {
    json!({"fn": "FsFindClose", "handle": handle, "ret": 0})
}

/// Records of export `name`.
fn calls(trace: &[Value], name: &str) -> Vec<Value> {
    trace.iter().filter(|r| r["fn"] == name).cloned().collect()
}

fn names(files: &[File]) -> Vec<&str> {
    files.iter().map(|f| f.name.as_str()).collect()
}

fn lookup(session: &Session, path: &str) -> File {
    let file = session.source.stat(path).expect("listed");
    take();
    file
}

fn ask() -> TransferOptions {
    TransferOptions::default()
}

#[test]
fn s1_open_runs_vfs_init_around_init() {
    let (session, trace) = open_with(config(), &json!({"root_name": "Mock"}));
    let params = json!({
        "fn": "FsSetDefaultParams",
        "size": size_of::<DefaultParams>(),
        "version_low": 0,
        "version_high": 2,
        "ini": "wfx.ini",
        "ret": 0,
    });
    let flags = json!({"fn": "FsGetBackgroundFlags", "ret": 0});
    assert_eq!(
        trace,
        [
            params.clone(),
            flags.clone(),
            json!({"fn": "FsGetDefRootName", "max_len": 260, "ret": 0}),
            json!({"fn": "FsInitW", "nr": 0, "progress": true, "log": true, "request": true, "ret": 0}),
            params,
            flags,
            json!({"fn": "FsSetCryptCallbackW", "crypto_nr": 0, "flags": 0, "crypt": true, "ret": 0}),
        ]
    );
    assert_eq!(
        (session.source.root(), session.source.number()),
        ("Mock", 0)
    );
    assert_eq!(session.source.address(), "wfx://Mock");
}

#[test]
fn s1_master_password_flag_reaches_crypt_registration() {
    let config = Config {
        master_password_set: true,
        ..config()
    };
    let (_session, trace) = open_with(config, &json!({}));
    assert_eq!(calls(&trace, "FsSetCryptCallbackW")[0]["flags"], 1);
}

#[test]
fn s2_list_skips_dot_and_adds_parent() {
    let session =
        open(&json!({"listings": {"/photos": [{"name": "."}, {"name": "image.jpg", "size": 3}]}}));
    let files = session.source.list("/files/photos/").unwrap();
    assert_eq!(
        take(),
        [
            status("/files/photos", FS_STATUS_START, FS_STATUS_OP_LIST),
            first("/files/photos", Some(1)),
            next(1, true),
            next(1, false),
            close(1),
            status("/files/photos", FS_STATUS_END, FS_STATUS_OP_LIST),
        ]
    );
    assert_eq!(names(&files), ["..", "image.jpg"]);
    assert!(files[0].is_directory());
    assert_eq!(files[1].full_path(), "/files/photos/image.jpg");
    assert_eq!(files[1].size, 3);
}

#[test]
fn s2_invalid_handle_is_not_closed() {
    let session = open(&json!({}));
    let files = session.source.list("/files").unwrap();
    assert_eq!(
        take(),
        [
            status("/files", FS_STATUS_START, FS_STATUS_OP_LIST),
            first("/files", None),
            status("/files", FS_STATUS_END, FS_STATUS_OP_LIST),
        ]
    );
    assert_eq!(names(&files), [".."]);
}

#[test]
fn s2_plugin_parent_is_kept() {
    let session = open(&json!({"listings": {"/": [{"name": "a"}, {"name": "..", "dir": true}]}}));
    assert_eq!(names(&session.source.list("/files").unwrap()), ["a", ".."]);
}

#[test]
fn s2_cancelled_listing_closes_handle() {
    let session = open(&json!({
        "listings": {"/": [{"name": "a"}, {"name": "b"}]},
        "hooks": {"FsFindFirstW": [[{"kind": "progress", "source": "/files", "percent": 0}]]},
    }));
    session.ui.push_progress(Flow::Stop);
    assert_eq!(session.source.list("/files"), Err(OpError::Aborted));
    assert_eq!(
        take(),
        [
            status("/files", FS_STATUS_START, FS_STATUS_OP_LIST),
            first("/files", Some(1)),
            json!({"hook": "progress", "ret": 1, "thread": false}),
            close(1),
            status("/files", FS_STATUS_END, FS_STATUS_OP_LIST),
        ]
    );
}

/// Downloads `/a.txt` with scripted get results; returns the get records and the outcome.
fn download(
    results: &[i32],
    exists: Exists,
    decision: Option<Decision>,
) -> (Vec<Value>, Result<i32, OpError>, Vec<Event>) {
    let session = open(&json!({
        "listings": {"/": [{"name": "a.txt", "size": 4_294_967_298_i64, "times": [0, 0, TIME]}]},
        "results": {"FsGetFileW": results},
    }));
    let file = lookup(&session, "/files/a.txt");
    if let Some(decision) = decision {
        session.ui.push_conflict(decision);
    }
    let dir = common::temp_dir("download");
    let options = TransferOptions {
        exists,
        background: false,
    };
    let result = session.source.copy_out(
        &Files::new("/files", vec![file]),
        dir.to_str().unwrap(),
        options,
    );
    let trace = take();
    let first = trace.first().cloned();
    let last = trace.last().cloned();
    assert_eq!(
        first,
        Some(status("/files/", FS_STATUS_START, FS_STATUS_OP_GET_SINGLE))
    );
    assert_eq!(
        last,
        Some(status("/files/", FS_STATUS_END, FS_STATUS_OP_GET_SINGLE))
    );
    (
        calls(&trace, "FsGetFileW"),
        result,
        session.ui.take_events(),
    )
}

fn flags(gets: &[Value]) -> Vec<i64> {
    gets.iter().map(|g| g["flags"].as_i64().unwrap()).collect()
}

#[test]
fn s3_ask_then_overwrite_retries_with_overwrite_flag() {
    let (gets, result, events) = download(
        &[FS_FILE_EXISTS, FS_FILE_OK],
        Exists::Ask,
        Some(Decision::Overwrite),
    );
    assert_eq!(result, Ok(FS_FILE_OK));
    assert_eq!(flags(&gets), [0, 1]);
    assert_eq!(
        gets[0]["info_ptr"], gets[1]["info_ptr"],
        "remote info is reused"
    );
    assert_eq!(
        gets[0]["info"],
        json!({"size_low": 2, "size_high": 1, "last_write": TIME, "attributes": 0x80})
    );
    assert!(
        gets[0]["remote"] == "/files/a.txt"
            && gets[0]["local"]
                .as_str()
                .unwrap()
                .ends_with("/download/a.txt")
    );
    assert!(
        matches!(&events[..], [Event::Conflict { resume: false, .. }]),
        "{events:?}"
    );
}

#[test]
fn s3_resume_adds_resume_flag() {
    let (gets, _, events) = download(
        &[FS_FILE_EXISTSRESUMEALLOWED, FS_FILE_OK],
        Exists::Ask,
        Some(Decision::Resume),
    );
    assert_eq!(flags(&gets), [0, 2]);
    assert!(
        matches!(&events[..], [Event::Conflict { resume: true, .. }]),
        "{events:?}"
    );
}

#[test]
fn s3_preselected_overwrite_adds_flag_again() {
    let (gets, _, events) = download(&[FS_FILE_EXISTS, FS_FILE_OK], Exists::Overwrite, None);
    assert_eq!(flags(&gets), [1, 2]);
    assert!(events.is_empty(), "{events:?}");
}

#[test]
fn s3_skip_and_not_found_do_not_retry() {
    let (gets, result, _) = download(&[FS_FILE_EXISTS], Exists::Ask, Some(Decision::Skip));
    assert_eq!((flags(&gets), result), (vec![0], Ok(FS_FILE_OK)));
    let (gets, result, events) = download(&[FS_FILE_NOTFOUND], Exists::Ask, None);
    assert_eq!((flags(&gets), result), (vec![0], Ok(FS_FILE_NOTFOUND)));
    assert!(matches!(&events[..], [Event::Error(_), ..]), "{events:?}");
}

#[test]
fn s3_conflict_abort_stops_transfer() {
    let (gets, result, _) = download(&[FS_FILE_EXISTS], Exists::Ask, Some(Decision::Abort));
    assert_eq!((gets.len(), result), (1, Err(OpError::Aborted)));
}

#[test]
fn s4_progress_routes_through_thread_and_plugin_number() {
    let progress = |thread| json!({"kind": "progress", "source": "/files/a.txt", "target": "/files/l", "percent": 50, "thread": thread});
    let session = open(&json!({
        "listings": {"/": [{"name": "a.txt"}]},
        "hooks": {"FsGetFileW": [[progress(false), progress(true), progress(false)]]},
    }));
    let file = lookup(&session, "/files/a.txt");
    session
        .ui
        .push_progress(Flow::Continue)
        .push_progress(Flow::Continue)
        .push_progress(Flow::Stop);
    let dir = common::temp_dir("progress");
    let result = session.source.copy_out(
        &Files::new("/files", vec![file]),
        dir.to_str().unwrap(),
        ask(),
    );
    let hooks: Vec<Value> = take()
        .into_iter()
        .filter(|r| r["hook"] == "progress")
        .collect();
    assert_eq!(
        hooks,
        [
            json!({"hook": "progress", "ret": 0, "thread": false}),
            json!({"hook": "progress", "ret": 0, "thread": true}),
            json!({"hook": "progress", "ret": 1, "thread": false}),
        ]
    );
    assert_eq!(result, Err(OpError::Aborted));
    let progress_events = session
        .ui
        .take_events()
        .into_iter()
        .filter(|e| matches!(e, Event::Progress { .. }))
        .count();
    assert_eq!(progress_events, 3);
}

#[test]
fn s4_requests_copy_accepted_answers_only() {
    let request = |kind, returned: &str| json!({"kind": "request", "request_type": kind, "text": "?", "returned": returned, "max_len": 3});
    let session = open(&json!({
        "hooks": {"FsFindFirstW": [[
            request(RT_PASSWORD, "init"),
            request(RT_USERNAME, "init"),
            request(99, "init"),
            request(RT_MSG_YES_NO, "yes"),
        ]]},
    }));
    session
        .ui
        .push_request(Some("secret"))
        .push_request(None)
        .push_request(Some(""));
    session.source.list("/files").unwrap();
    let hooks: Vec<Value> = take()
        .into_iter()
        .filter(|r| r["hook"] == "request")
        .collect();
    assert_eq!(
        hooks,
        [
            json!({"hook": "request", "ret": 1, "returned": "sec"}),
            json!({"hook": "request", "ret": 0, "returned": "ini"}),
            json!({"hook": "request", "ret": 0, "returned": "ini"}),
            json!({"hook": "request", "ret": 1, "returned": "yes"}),
        ]
    );
    let asked: Vec<i32> = session
        .ui
        .take_events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Request(request) => Some(request.kind),
            _ => None,
        })
        .collect();
    assert_eq!(asked, [RT_PASSWORD, RT_USERNAME, RT_MSG_YES_NO]);
}

#[test]
fn s5_delete_runs_in_reverse_order() {
    let session = open(&json!({"listings": {
        "/": [{"name": "d", "dir": true}],
        "/d/": [{"name": "a"}, {"name": "sub", "dir": true}],
        "/d/sub/": [{"name": "b"}],
    }}));
    let dir = lookup(&session, "/files/d");
    session
        .source
        .delete(&Files::new("/files", vec![dir]))
        .unwrap();
    let trace = take();
    let mutations: Vec<(String, String)> = trace
        .iter()
        .filter(|r| r["fn"] == "FsDeleteFileW" || r["fn"] == "FsRemoveDirW")
        .map(|r| {
            (
                r["fn"].as_str().unwrap().to_owned(),
                r["path"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let expected = [
        ("FsDeleteFileW", "/files/d/sub/b"),
        ("FsRemoveDirW", "/files/d/sub"),
        ("FsDeleteFileW", "/files/d/a"),
        ("FsRemoveDirW", "/files/d"),
    ];
    assert_eq!(
        mutations,
        expected.map(|(f, p)| (f.to_owned(), p.to_owned())),
        "{trace:#?}"
    );
    assert_eq!(
        trace.first(),
        Some(&status("/files/", FS_STATUS_START, FS_STATUS_OP_DELETE))
    );
    assert_eq!(
        trace.last(),
        Some(&status("/files/", FS_STATUS_END, FS_STATUS_OP_DELETE))
    );
}

#[test]
fn s5_execute_returns_rewritten_symlink() {
    let session =
        open(&json!({"results": {"FsExecuteFileW": [FS_EXEC_SYMLINK]}, "exec_rewrite": "/target"}));
    let result = session
        .source
        .execute("/files/dir/", "/files/dir/link", "open");
    assert_eq!(result, Execution::Symlink("/files/target".into()));
    assert_eq!(
        take(),
        [
            status("/files/dir/", FS_STATUS_START, FS_STATUS_OP_EXEC),
            json!({"fn": "FsExecuteFileW", "remote": "/files/dir/link", "verb": "open", "ret": FS_EXEC_SYMLINK}),
            status("/files/dir/", FS_STATUS_END, FS_STATUS_OP_EXEC),
        ]
    );
}

#[test]
fn s5_quote_verbs_run_on_current_path() {
    let session = open(&json!({}));
    assert_eq!(
        session.source.execute_at("/files/dir/file", "quote LIST"),
        Execution::Success
    );
    assert_eq!(
        session.source.execute_at("/files/file", "quote LIST"),
        Execution::Success
    );
    let execs = calls(&take(), "FsExecuteFileW");
    assert_eq!(execs[0]["remote"], "/files/dir/");
    assert_eq!(execs[1]["remote"], "/files/");
}

#[test]
fn s6_root_names_are_repaired_or_fall_back_to_stem() {
    let (session, _) = open_with(config(), &json!({"root_name": "Network:/Photos"}));
    assert_eq!(session.source.root(), "Network__Photos");
    drop(session);
    let (session, _) = open_with(config(), &json!({}));
    let stem = plugin().file_stem().unwrap().to_str().unwrap();
    assert_eq!(session.source.root(), stem);
}

#[test]
fn s6_find_data_decodes_size_and_times() {
    let session = open(
        &json!({"listings": {"/": [{"name": "a", "size": 4_294_967_298_i64, "times": [0, 0, TIME]}]}}),
    );
    let files = session.source.list("/files").unwrap();
    let file = &files[1];
    assert!(file.size_valid());
    assert_eq!(file.size, 4_294_967_298);
    assert_eq!(
        (file.creation, file.modification),
        (None, Some(FileTime::from(TIME)))
    );
}

#[test]
fn s6_directory_exists_by_handle_or_parent_entry() {
    let session = open(&json!({"listings": {"/d": [{"name": "x"}]}}));
    assert!(session.source.exists("/files/d", true, false));
    assert_eq!(take(), [first("/files/d", Some(1)), close(1)]);

    let session = {
        drop(session);
        open(&json!({"listings": {"/": [{"name": "d", "dir": true}]}}))
    };
    assert!(session.source.exists("/files/d", true, false));
    assert_eq!(
        take(),
        [first("/files/d", None), first("/files/", Some(1)), close(1)]
    );
    assert!(!session.source.exists("/files/d", false, true));
}

#[test]
fn s7_download_tree_creates_directories_and_copies_times() {
    let session = open(&json!({
        "listings": {
            "/": [{"name": "d", "dir": true}],
            "/d/": [{"name": "."}, {"name": ".."}, {"name": "a", "size": 1, "times": [0, 0, TIME]}, {"name": "b"}],
        },
        "contents": "x",
    }));
    let dir = lookup(&session, "/files/d");
    let target = common::temp_dir("tree");
    let result = session.source.copy_out(
        &Files::new("/files", vec![dir]),
        target.to_str().unwrap(),
        ask(),
    );
    assert_eq!(result, Ok(FS_FILE_OK));
    let trace = take();
    assert_eq!(
        trace[0],
        status("/files/", FS_STATUS_START, FS_STATUS_OP_GET_SINGLE)
    );
    let remotes: Vec<Value> = calls(&trace, "FsGetFileW")
        .iter()
        .map(|g| g["remote"].clone())
        .collect();
    assert_eq!(remotes, ["/files/d/a", "/files/d/b"]);
    let modified = fs::metadata(target.join("d/a"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(FileTime::from(modified), FileTime::from(TIME));
}

#[test]
fn s7_upload_sets_only_write_time() {
    let session = open(&json!({}));
    let dir = common::temp_dir("upload");
    let path = dir.join("x.txt");
    fs::write(&path, "x").unwrap();
    let file = local_file(&path).unwrap();
    let modified = file.modification.unwrap();
    let files = Files::new(dir.to_str().unwrap(), vec![file]);
    assert_eq!(
        session.source.copy_in(&files, "/files/up", ask()),
        Ok(FS_FILE_OK)
    );
    assert_eq!(
        take(),
        [
            status("/files/up/", FS_STATUS_START, FS_STATUS_OP_PUT_SINGLE),
            json!({"fn": "FsPutFileW", "local": path.to_str().unwrap(), "remote": "/files/up/x.txt", "flags": 0, "ret": 0}),
            json!({"fn": "FsSetTimeW", "path": "/files/up/x.txt", "creation": null, "access": null, "write": modified.to_u64(), "ret": 1}),
            status("/files/up/", FS_STATUS_END, FS_STATUS_OP_PUT_SINGLE),
        ]
    );
}

#[test]
fn s7_upload_fails_if_selected_directory_disappears() {
    let session = open(&json!({}));
    let parent = common::temp_dir("upload-read-error");
    let directory = parent.join("removed");
    fs::create_dir(&directory).unwrap();
    let file = local_file(&directory).unwrap();
    fs::remove_dir(&directory).unwrap();

    let result = session.source.copy_in(
        &Files::new(parent.to_str().unwrap(), vec![file]),
        "/files/up",
        ask(),
    );

    assert!(matches!(result, Err(OpError::LocalIo(message)) if message.contains("removed")));
    assert_eq!(
        take(),
        [
            status("/files/up/", FS_STATUS_START, FS_STATUS_OP_PUT_SINGLE),
            status("/files/up/", FS_STATUS_END, FS_STATUS_OP_PUT_SINGLE),
        ]
    );
}

#[test]
fn s8_connection_logs_register_and_remove() {
    let log = |kind, text| json!([{"kind": "log", "msg_type": kind, "text": text}]);
    let session = open(&json!({"hooks": {"FsFindFirstW": [
        log(MSGTYPE_CONNECT, "CONNECT /files/device"),
        log(MSGTYPE_DISCONNECT, "DISCONNECT /files/device"),
        log(MSGTYPE_CONNECT, "CONNECT /files/device"),
    ]}}));
    let root = session.source.root().to_owned();
    session.source.list("/files").unwrap();
    let device = Connection {
        root: root.clone(),
        path: "/files/device".into(),
        count: 1,
    };
    assert_eq!(session.host.connections(), [device]);
    session.source.list("/files").unwrap();
    assert!(session.host.connections().is_empty());
    session.source.list("/files").unwrap();
    take();
    assert_eq!(session.host.disconnect(&root, "/files/device"), Some(true));
    assert_eq!(
        take(),
        [json!({"fn": "FsDisconnectW", "path": "/files/device", "ret": 1})]
    );
    assert!(session.host.connections().is_empty());
    assert_eq!(session.host.disconnect(&root, "/files/device"), None);
}

#[test]
fn s8_dropping_latest_source_restores_previous_callback_binding() {
    let log = |kind, text| json!([{"kind": "log", "msg_type": kind, "text": text}]);
    let session = open(&json!({
        "hooks": {"FsFindFirstW": [log(MSGTYPE_CONNECT, "CONNECT /files/device")]},
    }));
    let root = session.source.root().to_owned();
    // SAFETY: the workspace mock implements the WFX ABI.
    let latest = unsafe { session.host.open(plugin()) }.unwrap();
    drop(latest);
    take();

    let _ = session.source.module().find_first("/files");

    assert_eq!(
        session.host.connections(),
        [Connection {
            root,
            path: "/files/device".into(),
            count: 1,
        }]
    );
}

#[test]
fn s8_operations_on_one_root_are_serialized_across_sources() {
    struct PausingFrontend {
        entered: mpsc::Sender<()>,
        resume: Mutex<mpsc::Receiver<()>>,
        paused: AtomicBool,
    }

    impl Frontend for PausingFrontend {
        fn progress(&self, _: Option<&str>, _: Option<&str>, _: i32) -> Flow {
            if !self.paused.swap(true, Ordering::SeqCst) {
                self.entered.send(()).unwrap();
                self.resume.lock().unwrap().recv().unwrap();
            }
            Flow::Continue
        }
    }

    let _serial = SERIAL.lock().unwrap_or_else(|poison| poison.into_inner());
    script(&json!({
        "hooks": {
            "FsGetFileW": [[{"kind": "progress", "source": "/files/a.txt", "percent": 50}]],
        },
    }));
    let (entered_tx, entered_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    let frontend = Arc::new(PausingFrontend {
        entered: entered_tx,
        resume: Mutex::new(resume_rx),
        paused: AtomicBool::new(false),
    });
    let host = Host::new(config(), frontend);
    // SAFETY: the workspace mock implements the WFX ABI.
    let first = Arc::new(unsafe { host.open(plugin()) }.unwrap());
    // SAFETY: this opens the same root against the already-loaded mock.
    let second = Arc::new(unsafe { host.open(plugin()) }.unwrap());
    take();

    let target = common::temp_dir("serialized-copy");
    let files = Files::new("/files", vec![File::regular("/files/", "a.txt", 1)]);
    std::thread::scope(|scope| {
        let first_source = Arc::clone(&first);
        let first_target = target.to_str().unwrap().to_owned();
        let copy = scope.spawn(move || first_source.copy_out(&files, &first_target, ask()));
        if entered_rx.recv_timeout(Duration::from_secs(5)).is_err() {
            let _ = resume_tx.send(());
            let _ = copy.join();
            panic!("first operation did not reach progress");
        }

        let (started_tx, started_rx) = mpsc::channel();
        let (finished_tx, finished_rx) = mpsc::channel();
        let second_source = Arc::clone(&second);
        let list = scope.spawn(move || {
            started_tx.send(()).unwrap();
            let result = second_source.list("/files");
            finished_tx.send(result.is_ok()).unwrap();
        });
        if started_rx.recv_timeout(Duration::from_secs(5)).is_err() {
            let _ = resume_tx.send(());
            let _ = copy.join();
            let _ = list.join();
            panic!("second operation did not start");
        }
        let finished_while_paused = finished_rx.recv_timeout(Duration::from_millis(150)).is_ok();

        resume_tx.send(()).unwrap();
        assert_eq!(copy.join().unwrap(), Ok(FS_FILE_OK));
        assert!(
            finished_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("second operation finishes")
        );
        list.join().unwrap();
        assert!(!finished_while_paused);
    });
}

#[test]
fn s8_crypt_requires_master_key() {
    let crypt = |mode, password: &str| json!({"kind": "crypt", "mode": mode, "connection": "c", "password": password, "max_len": 10});
    let session = open(&json!({"hooks": {"FsFindFirstW": [[
        crypt(FS_CRYPT_LOAD_PASSWORD_NO_UI, "unchanged"),
        crypt(FS_CRYPT_SAVE_PASSWORD, "pw"),
        crypt(FS_CRYPT_LOAD_PASSWORD_NO_UI, ""),
        crypt(FS_CRYPT_LOAD_PASSWORD, ""),
    ]]}}));
    session.ui.push_master_password(true);
    session.source.list("/files").unwrap();
    let hooks: Vec<Value> = take()
        .into_iter()
        .filter(|r| r["hook"] == "crypt")
        .collect();
    assert_eq!(
        hooks,
        [
            json!({"hook": "crypt", "ret": FS_FILE_NOTFOUND, "password": "unchanged"}),
            json!({"hook": "crypt", "ret": FS_FILE_OK, "password": "pw"}),
            json!({"hook": "crypt", "ret": FS_FILE_OK, "password": "pw"}),
            json!({"hook": "crypt", "ret": FS_FILE_OK, "password": "pw"}),
        ]
    );
    assert_eq!(
        session
            .ui
            .take_events()
            .iter()
            .filter(|e| **e == Event::MasterPassword)
            .count(),
        1
    );
}

#[test]
fn s9_background_download_uses_multi_thread_status() {
    let session = open(&json!({
        "background_flags": BG_DOWNLOAD | BG_ASK_USER,
        "listings": {"/": [{"name": "a"}]},
    }));
    let properties = session.source.properties();
    assert!(
        properties.copy_out_main_thread,
        "background is opt-in with ASK_USER"
    );
    let file = lookup(&session, "/files/a");
    let options = TransferOptions {
        background: true,
        ..ask()
    };
    let dir = common::temp_dir("background");
    session
        .source
        .copy_out(
            &Files::new("/files", vec![file]),
            dir.to_str().unwrap(),
            options,
        )
        .unwrap();
    assert_eq!(
        take()[0],
        status("/files/", FS_STATUS_START, FS_STATUS_OP_GET_MULTI_THREAD)
    );
}

#[test]
fn s10_reopening_a_root_skips_initialization() {
    let (session, _) = open_with(config(), &json!({"root_name": "Mock"}));
    // SAFETY: as in `open_with`.
    let again = unsafe { session.host.open(plugin()) }.unwrap();
    assert_eq!(
        take(),
        [json!({"fn": "FsGetDefRootName", "max_len": 260, "ret": 0})]
    );
    assert_eq!(again.number(), session.source.number());
}

#[test]
fn s10_icon_request_is_small_and_background() {
    let session = open(&json!({}));
    let icon = session.source.module().extract_icon("/files/a", 16);
    assert_eq!(icon.result, 0);
    assert_eq!(
        take(),
        [
            json!({"fn": "FsExtractCustomIconW", "remote": "/files/a", "flags": 3, "size": 16, "format": 0, "ret": 0})
        ]
    );
}

#[test]
fn move_renames_files_and_removes_source_directories() {
    let session = open(&json!({"listings": {
        "/": [{"name": "d", "dir": true}],
        "/d/": [{"name": "a"}],
    }}));
    let dir = lookup(&session, "/files/d");
    assert_eq!(
        session
            .source
            .move_files(&Files::new("/files", vec![dir]), "/files/t", ask()),
        Ok(FS_FILE_OK)
    );
    let trace = take();
    let mutations: Vec<Value> = trace
        .iter()
        .filter(|r| {
            ["FsMkDirW", "FsRenMovFileW", "FsRemoveDirW"].contains(&r["fn"].as_str().unwrap_or(""))
        })
        .map(|r| json!([r["fn"], r.get("old").or(r.get("path")), r["new"], r["move"]]))
        .collect();
    assert_eq!(
        mutations,
        [
            // DC's `ProcessDirectory` passes an empty base path.
            json!(["FsMkDirW", "/files/t/d", null, null]),
            json!(["FsRenMovFileW", "/files/d/a", "/files/t/d/a", true]),
            json!(["FsRemoveDirW", "/files/d", null, null]),
        ],
        "{trace:#?}"
    );
    assert_eq!(
        trace[0],
        status("/files/", FS_STATUS_START, FS_STATUS_OP_RENMOV_SINGLE)
    );
}

#[test]
fn set_properties_follow_dc_order() {
    let session = open(&json!({"listings": {"/": [{"name": "a"}]}}));
    let file = lookup(&session, "/files/a");
    let new = NewProperties {
        name: Some("b".into()),
        attributes: Some(Attributes::Unix(0o100_644)),
        modification: Some(FileTime::from(TIME)),
        ..NewProperties::default()
    };
    session
        .source
        .set_properties(&Files::new("/files", vec![file]), false, &new)
        .unwrap();
    let trace: Vec<Value> = take()
        .into_iter()
        .map(|mut r| {
            r.as_object_mut()
                .unwrap()
                .retain(|k, _| !k.starts_with("info"));
            r
        })
        .collect();
    assert_eq!(
        trace,
        [
            status("/files/", FS_STATUS_START, FS_STATUS_OP_ATTRIB),
            json!({"fn": "FsRenMovFileW", "old": "/files/a", "new": "/files/b", "move": true, "overwrite": false, "ret": 0}),
            json!({"fn": "FsExecuteFileW", "remote": "/files/a", "verb": "chmod 644", "ret": 0}),
            json!({"fn": "FsSetTimeW", "path": "/files/a", "creation": null, "access": null, "write": TIME, "ret": 1}),
            status("/files/", FS_STATUS_END, FS_STATUS_OP_ATTRIB),
        ]
    );
}

#[test]
fn statistics_count_tree() {
    let session = open(&json!({"listings": {
        "/": [{"name": "d", "dir": true}, {"name": "f", "size": 5}],
        "/d/": [{"name": "g", "size": 7}],
    }}));
    let files = session
        .source
        .list("/files")
        .unwrap()
        .into_iter()
        .filter(|f| f.name != "..")
        .collect();
    let stats = session
        .source
        .statistics(&Files::new("/files", files))
        .unwrap();
    assert_eq!(
        stats,
        Statistics {
            files: 2,
            directories: 1,
            links: 0,
            size: 12,
        }
    );
}

#[test]
fn stat_and_selection_report_missing_and_mixed_paths() {
    let session = open(&json!({"listings": {
        "/": [{"name": "d", "dir": true}, {"name": "f"}],
        "/d/": [{"name": "g"}],
    }}));
    assert_eq!(session.source.stat("/files/d/").unwrap().name, "d");
    assert_eq!(
        session.source.stat("/files/missing"),
        Err(OpError::NotFound("/files/missing".into()))
    );
    let same = vec![lookup(&session, "/files/d"), lookup(&session, "/files/f")];
    assert_eq!(Files::from_files(same).unwrap().path, "/files/");
    let mixed = vec![lookup(&session, "/files/f"), lookup(&session, "/files/d/g")];
    assert_eq!(Files::from_files(mixed), Err(OpError::MixedParents));
}

#[test]
fn create_directory_passes_parent_and_path() {
    let session = open(&json!({}));
    assert!(session.source.create_directory("/files/a/b"));
    assert_eq!(
        take(),
        [
            status("/files/a/", FS_STATUS_START, FS_STATUS_OP_MKDIR),
            json!({"fn": "FsMkDirW", "path": "/files/a/b", "ret": 1}),
            status("/files/a/", FS_STATUS_END, FS_STATUS_OP_MKDIR),
        ]
    );
}

#[test]
fn full_export_does_not_opt_in_to_finalization() {
    // SAFETY: only checking symbol presence, not calling it.
    assert!(unsafe { mock().get::<extern "C" fn()>(b"ExtensionFinalize") }.is_err());
}

#[test]
fn manual_workflow_uses_only_filesystem_operations() {
    let session = open(&json!({"root_name": "Mock"}));
    let root = session.source.list("/").unwrap();
    assert_eq!(names(&root), ["..", "scripts", "logs", "files"]);
    for export in [b"MockScript".as_slice(), b"MockTake", b"MockFree"] {
        // SAFETY: only checking symbol presence, never calling a mismatched signature.
        assert!(unsafe { mock().get::<unsafe extern "C" fn()>(export) }.is_err());
    }
    let dir = common::temp_dir("manual-workflow");
    let local = dir.join("manual.json");
    fs::write(
        &local,
        json!({
            "listings": {"/": [{"name": "hello.txt", "size": 6}]},
            "contents": "hello\n",
        })
        .to_string(),
    )
    .unwrap();
    let upload = Files::from_files(vec![local_file(&local).unwrap()]).unwrap();
    assert_eq!(
        session.source.copy_in(&upload, "/scripts", ask()),
        Ok(FS_FILE_OK)
    );
    assert_eq!(
        session.source.execute_at("/scripts/manual.json", "open"),
        Execution::Success
    );
    let files = session.source.list("/files").unwrap();
    assert_eq!(names(&files), ["..", "hello.txt"]);
    let hello = session.source.stat("/files/hello.txt").unwrap();
    assert_eq!(
        session.source.copy_out(
            &Files::from_files(vec![hello]).unwrap(),
            dir.to_str().unwrap(),
            ask()
        ),
        Ok(FS_FILE_OK)
    );
    assert_eq!(
        fs::read_to_string(dir.join("hello.txt")).unwrap(),
        "hello\n"
    );

    let download_json = |path: &str| {
        let file = session.source.stat(path).unwrap();
        let selection = Files::from_files(vec![file]).unwrap();
        assert_eq!(
            session.source.copy_out(
                &selection,
                dir.to_str().unwrap(),
                TransferOptions {
                    exists: Exists::Overwrite,
                    ..ask()
                }
            ),
            Ok(FS_FILE_OK)
        );
        serde_json::from_slice::<Value>(
            &fs::read(dir.join(path.rsplit('/').next().unwrap())).unwrap(),
        )
        .unwrap()
    };
    let trace = download_json("/logs/trace.json");
    assert!(
        trace
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["fn"] == "FsGetFileW" && r["remote"] == "/files/hello.txt")
    );
    assert_eq!(download_json("/logs/trace.json"), trace);
    assert_eq!(
        download_json("/logs/status.json"),
        json!({
            "active_script": "manual.json", "last_error": null,
        })
    );
    let trace_file = session.source.stat("/logs/trace.json").unwrap();
    session
        .source
        .delete(&Files::from_files(vec![trace_file]).unwrap())
        .unwrap();
    assert_eq!(download_json("/logs/trace.json"), json!([]));
}
