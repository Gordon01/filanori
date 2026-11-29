//! Scripted WFX plugin that records every host call, loaded by `wfx-host` tests.
//!
//! Exports every Unicode WFX function. `MockScript` installs a JSON [`Script`]
//! and clears the trace; `MockTake` returns the trace as a JSON array of
//! `{"fn": ..., ...}` records (free it with `MockFree`). Hooks call back into
//! the host during a call; their outcomes are recorded as `{"hook": ...}`.

#![allow(clippy::missing_safety_doc)]

use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::{LazyLock, Mutex, MutexGuard};

use serde::Deserialize;
use serde_json::{Value, json};
use wfx::abi::{
    Bool, CryptProc, DefaultParams, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FS_EXEC_OK,
    FS_EXEC_SYMLINK, FS_FILE_OK, FS_ICON_USEDEFAULT, FileTime, FindData, INVALID_HANDLE_VALUE,
    LogProc, MAX_PATH, ProgressProc, RemoteInfo, RequestProc, WfxIcon, read_wide, to_wide,
};

/// Responses for the next calls; every field is optional.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Script {
    /// `FsGetDefRootName` result; empty when absent.
    root_name: String,
    /// `FsGetBackgroundFlags` result.
    background_flags: i32,
    /// `FsLinksToLocalFiles` result.
    links_to_local: bool,
    /// Listings by exact path; missing or empty paths yield the invalid handle.
    listings: HashMap<String, Vec<MockEntry>>,
    /// Per-export result queues; defaults apply once a queue is empty.
    results: HashMap<String, VecDeque<i32>>,
    /// Per-export queues of hooks fired during the n-th call.
    hooks: HashMap<String, VecDeque<Vec<Hook>>>,
    /// Name written back by `FsExecuteFileW` when it returns `FS_EXEC_SYMLINK`.
    exec_rewrite: Option<String>,
    /// Name written back by `FsGetLocalNameW`, which then returns true.
    local_name: Option<String>,
    /// Bytes written to the local file by a successful `FsGetFileW`.
    contents: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct MockEntry {
    name: String,
    #[serde(default)]
    dir: bool,
    /// Raw attributes; `FILE_ATTRIBUTE_NORMAL` (or directory) when zero.
    #[serde(default)]
    attributes: u32,
    #[serde(default)]
    size: i64,
    /// Creation, access, and write FILETIMEs.
    #[serde(default)]
    times: [u64; 3],
    /// `dwReserved0` (Unix mode with `FILE_ATTRIBUTE_UNIX_MODE`).
    #[serde(default)]
    reserved0: u32,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Hook {
    Progress {
        source: Option<String>,
        target: Option<String>,
        percent: i32,
        /// Call from a new thread instead of the calling one.
        #[serde(default)]
        thread: bool,
    },
    Log {
        msg_type: i32,
        text: String,
    },
    Request {
        request_type: i32,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        text: Option<String>,
        /// Initial returned text; `None` passes a null buffer.
        #[serde(default)]
        returned: Option<String>,
        max_len: i32,
    },
    Crypt {
        mode: i32,
        connection: String,
        /// Initial password buffer; `None` passes a null buffer.
        #[serde(default)]
        password: Option<String>,
        max_len: i32,
    },
}

#[derive(Default)]
struct Callbacks {
    plugin_nr: i32,
    progress: ProgressProc,
    log: LogProc,
    request: RequestProc,
    crypt: CryptProc,
    crypto_nr: i32,
}

#[derive(Default)]
struct State {
    script: Script,
    trace: Vec<Value>,
    handles: HashMap<usize, VecDeque<MockEntry>>,
    next_handle: usize,
    callbacks: Callbacks,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Decodes a nullable host string as a JSON string or null.
unsafe fn wide(ptr: *const u16) -> Value {
    // SAFETY: forwarded to the caller.
    json!(unsafe { read_wide(ptr) })
}

/// Writes `value` into `dst`, truncated to `cap - 1` units plus NUL.
unsafe fn write_wide(dst: *mut u16, cap: usize, value: &str) {
    let units: Vec<u16> = value.encode_utf16().take(cap.saturating_sub(1)).collect();
    unsafe {
        dst.copy_from_nonoverlapping(units.as_ptr(), units.len());
        dst.add(units.len()).write(0);
    }
}

fn remote_info(info: *mut RemoteInfo) -> Value {
    if info.is_null() {
        return Value::Null;
    }
    // SAFETY: the host passes a valid `RemoteInfo`.
    let info = unsafe { info.read() };
    json!({
        "size_low": info.size_low,
        "size_high": info.size_high,
        "last_write": info.last_write_time.to_u64(),
        "attributes": info.attributes,
    })
}

/// Records `record` under `name`, pops its result (or `default`), and fires its hooks.
fn call(name: &str, mut record: Value, default: i32) -> i32 {
    let (result, hooks) = {
        let mut state = state();
        let result = state
            .script
            .results
            .get_mut(name)
            .and_then(VecDeque::pop_front)
            .unwrap_or(default);
        let hooks = state
            .script
            .hooks
            .get_mut(name)
            .and_then(VecDeque::pop_front)
            .unwrap_or_default();
        record["fn"] = name.into();
        record["ret"] = result.into();
        state.trace.push(record);
        (result, hooks)
    };
    for hook in hooks {
        fire(hook);
    }
    result
}

fn push(record: Value) {
    state().trace.push(record);
}

fn fire(hook: Hook) {
    let (nr, progress, log, request, crypt, crypto_nr) = {
        let state = state();
        let c = &state.callbacks;
        (
            c.plugin_nr,
            c.progress,
            c.log,
            c.request,
            c.crypt,
            c.crypto_nr,
        )
    };
    match hook {
        Hook::Progress {
            source,
            target,
            percent,
            thread,
        } => {
            let Some(progress) = progress else {
                return push(json!({"hook": "progress", "missing": true}));
            };
            let run = move || {
                let mut source = source.as_deref().map(to_wide);
                let mut target = target.as_deref().map(to_wide);
                let ptr = |v: &mut Option<Vec<u16>>| {
                    v.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr())
                };
                // SAFETY: the host installed this callback in `FsInitW`.
                unsafe { progress(nr, ptr(&mut source), ptr(&mut target), percent) }
            };
            let ret = if thread {
                std::thread::spawn(run).join().expect("progress thread")
            } else {
                run()
            };
            push(json!({"hook": "progress", "ret": ret, "thread": thread}));
        }
        Hook::Log { msg_type, text } => {
            let Some(log) = log else {
                return push(json!({"hook": "log", "missing": true}));
            };
            let mut text = to_wide(&text);
            // SAFETY: the host installed this callback in `FsInitW`.
            unsafe { log(nr, msg_type, text.as_mut_ptr()) };
            push(json!({"hook": "log"}));
        }
        Hook::Request {
            request_type,
            title,
            text,
            returned,
            max_len,
        } => {
            let Some(request) = request else {
                return push(json!({"hook": "request", "missing": true}));
            };
            let mut title = title.as_deref().map(to_wide);
            let mut text = text.as_deref().map(to_wide);
            let mut buffer = returned.as_deref().map(|r| answer_buffer(r, max_len));
            let ptr = |v: &mut Option<Vec<u16>>| {
                v.as_mut().map_or(std::ptr::null_mut(), |v| v.as_mut_ptr())
            };
            let out = ptr(&mut buffer);
            // SAFETY: buffers hold `max_len + 1` units (DC writes up to `MaxLen` plus NUL).
            let ret = unsafe {
                request(
                    nr,
                    request_type,
                    ptr(&mut title),
                    ptr(&mut text),
                    out,
                    max_len,
                )
            };
            // SAFETY: `out` is null or NUL-terminated.
            let returned = unsafe { wide(out) };
            push(json!({"hook": "request", "ret": ret, "returned": returned}));
        }
        Hook::Crypt {
            mode,
            connection,
            password,
            max_len,
        } => {
            let Some(crypt) = crypt else {
                return push(json!({"hook": "crypt", "missing": true}));
            };
            let mut connection = to_wide(&connection);
            let mut buffer = password.as_deref().map(|p| answer_buffer(p, max_len));
            let out = buffer
                .as_mut()
                .map_or(std::ptr::null_mut(), |v| v.as_mut_ptr());
            // SAFETY: see the request hook.
            let ret = unsafe { crypt(nr, crypto_nr, mode, connection.as_mut_ptr(), out, max_len) };
            // SAFETY: `out` is null or NUL-terminated.
            let password = unsafe { wide(out) };
            push(json!({"hook": "crypt", "ret": ret, "password": password}));
        }
    }
}

/// A `max_len + 1`-unit buffer holding `initial`.
fn answer_buffer(initial: &str, max_len: i32) -> Vec<u16> {
    let len = usize::try_from(max_len).unwrap_or(0) + 1;
    let mut buffer = vec![0; len.max(1)];
    let units: Vec<u16> = initial.encode_utf16().take(len - 1).collect();
    buffer[..units.len()].copy_from_slice(&units);
    buffer
}

fn find_data(entry: &MockEntry) -> FindData {
    let mut attributes = entry.attributes;
    if entry.dir {
        attributes |= FILE_ATTRIBUTE_DIRECTORY;
    } else if attributes == 0 {
        attributes = FILE_ATTRIBUTE_NORMAL;
    }
    let mut data = FindData {
        attributes,
        times: entry.times.map(FileTime::from),
        reserved: [entry.reserved0, 0],
        ..FindData::default()
    };
    // Negative sizes keep their bit pattern; the host reads them as invalid.
    data.set_size(entry.size as u64);
    data.set_name(&entry.name);
    data
}

/// Installs a JSON script, clears the trace, and restarts handle numbering at 1;
/// returns 0, or 1 if the JSON is invalid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MockScript(json: *const c_char) -> i32 {
    // SAFETY: the caller passes a NUL-terminated string.
    let text = unsafe { CStr::from_ptr(json) }.to_string_lossy();
    match serde_json::from_str(&text) {
        Ok(script) => {
            let mut state = state();
            state.script = script;
            state.trace.clear();
            state.handles.clear();
            state.next_handle = 0;
            0
        }
        Err(_) => 1,
    }
}

/// Returns and clears the JSON trace; free it with [`MockFree`].
#[unsafe(no_mangle)]
pub extern "C" fn MockTake() -> *mut c_char {
    let trace = std::mem::take(&mut state().trace);
    CString::new(Value::Array(trace).to_string())
        .expect("JSON has no NUL")
        .into_raw()
}

/// Frees a string returned by [`MockTake`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MockFree(trace: *mut c_char) {
    if !trace.is_null() {
        // SAFETY: `trace` came from `MockTake`.
        drop(unsafe { CString::from_raw(trace) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsSetDefaultParams(params: *mut DefaultParams) {
    // SAFETY: the host passes a valid structure.
    let params = unsafe { params.read() };
    // SAFETY: the INI name is NUL-terminated within the array.
    let ini = unsafe { CStr::from_ptr(params.default_ini_name.as_ptr()) };
    call(
        "FsSetDefaultParams",
        json!({
            "size": params.size,
            "version_low": params.version_low,
            "version_high": params.version_high,
            "ini": ini.to_string_lossy(),
        }),
        0,
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn FsGetBackgroundFlags() -> i32 {
    let flags = state().script.background_flags;
    call("FsGetBackgroundFlags", json!({}), flags)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsGetDefRootName(name: *mut c_char, max_len: i32) {
    let root = state().script.root_name.clone();
    call("FsGetDefRootName", json!({"max_len": max_len}), 0);
    let Ok(cap @ 1..) = usize::try_from(max_len) else {
        return;
    };
    let len = root.len().min(cap - 1);
    // SAFETY: the host passes `max_len` writable bytes.
    unsafe {
        name.copy_from_nonoverlapping(root.as_ptr().cast(), len);
        name.add(len).write(0);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn FsInitW(
    nr: i32,
    progress: ProgressProc,
    log: LogProc,
    request: RequestProc,
) -> i32 {
    {
        let callbacks = &mut state().callbacks;
        callbacks.plugin_nr = nr;
        callbacks.progress = progress;
        callbacks.log = log;
        callbacks.request = request;
    }
    call(
        "FsInitW",
        json!({
            "nr": nr,
            "progress": progress.is_some(),
            "log": log.is_some(),
            "request": request.is_some(),
        }),
        0,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn FsSetCryptCallbackW(crypt: CryptProc, crypto_nr: i32, flags: i32) {
    {
        let callbacks = &mut state().callbacks;
        callbacks.crypt = crypt;
        callbacks.crypto_nr = crypto_nr;
    }
    call(
        "FsSetCryptCallbackW",
        json!({"crypto_nr": crypto_nr, "flags": flags, "crypt": crypt.is_some()}),
        0,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsFindFirstW(path: *const u16, data: *mut FindData) -> *mut c_void {
    // SAFETY: the host passes a NUL-terminated path.
    let path = unsafe { wide(path) };
    let (handle, entries) = {
        let mut state = state();
        let entries: VecDeque<MockEntry> = path
            .as_str()
            .and_then(|p| state.script.listings.get(p))
            .cloned()
            .unwrap_or_default()
            .into();
        if entries.is_empty() {
            (None, entries)
        } else {
            state.next_handle += 1;
            (Some(state.next_handle), entries)
        }
    };
    let mut entries = entries;
    let record = json!({"path": path, "handle": handle});
    let Some(handle) = handle else {
        call("FsFindFirstW", record, 0);
        return INVALID_HANDLE_VALUE;
    };
    let first = entries.pop_front().expect("nonempty listing");
    // SAFETY: the host passes a writable `FindData`.
    unsafe { data.write(find_data(&first)) };
    state().handles.insert(handle, entries);
    call("FsFindFirstW", record, 0);
    handle as *mut c_void
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsFindNextW(handle: *mut c_void, data: *mut FindData) -> i32 {
    let id = handle as usize;
    let entry = state().handles.get_mut(&id).and_then(VecDeque::pop_front);
    let found = match entry {
        Some(entry) => {
            // SAFETY: the host passes a writable `FindData`.
            unsafe { data.write(find_data(&entry)) };
            1
        }
        None => 0,
    };
    call("FsFindNextW", json!({"handle": id}), found)
}

#[unsafe(no_mangle)]
pub extern "C" fn FsFindClose(handle: *mut c_void) -> i32 {
    let id = if handle == INVALID_HANDLE_VALUE {
        json!(-1)
    } else {
        state().handles.remove(&(handle as usize));
        json!(handle as usize)
    };
    call("FsFindClose", json!({"handle": id}), 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsStatusInfoW(path: *const u16, start_end: i32, operation: i32) {
    // SAFETY: the host passes a NUL-terminated path.
    let path = unsafe { wide(path) };
    call(
        "FsStatusInfoW",
        json!({"path": path, "start_end": start_end, "op": operation}),
        0,
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsGetFileW(
    remote: *const u16,
    local: *const u16,
    flags: i32,
    info: *mut RemoteInfo,
) -> i32 {
    // SAFETY: the host passes NUL-terminated paths.
    let (remote, local) = unsafe { (wide(remote), wide(local)) };
    let record = json!({
        "remote": remote,
        "local": local,
        "flags": flags,
        "info": remote_info(info),
        "info_ptr": info as usize,
    });
    let result = call("FsGetFileW", record, FS_FILE_OK);
    let contents = state().script.contents.clone();
    if let (FS_FILE_OK, Some(contents), Some(local)) = (result, contents, local.as_str()) {
        let _ = std::fs::write(local, contents);
    }
    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsPutFileW(local: *const u16, remote: *const u16, flags: i32) -> i32 {
    // SAFETY: the host passes NUL-terminated paths.
    let (local, remote) = unsafe { (wide(local), wide(remote)) };
    call(
        "FsPutFileW",
        json!({"local": local, "remote": remote, "flags": flags}),
        FS_FILE_OK,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsRenMovFileW(
    old: *const u16,
    new: *const u16,
    is_move: Bool,
    overwrite: Bool,
    info: *mut RemoteInfo,
) -> i32 {
    // SAFETY: the host passes NUL-terminated paths.
    let (old, new) = unsafe { (wide(old), wide(new)) };
    let record = json!({
        "old": old,
        "new": new,
        "move": is_move != 0,
        "overwrite": overwrite != 0,
        "info": remote_info(info),
        "info_ptr": info as usize,
    });
    call("FsRenMovFileW", record, FS_FILE_OK)
}

macro_rules! path_bool {
    ($name:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(path: *const u16) -> Bool {
            // SAFETY: the host passes a NUL-terminated path.
            let path = unsafe { wide(path) };
            call(stringify!($name), json!({"path": path}), 1)
        }
    };
}

path_bool!(FsMkDirW);
path_bool!(FsDeleteFileW);
path_bool!(FsRemoveDirW);
path_bool!(FsDisconnectW);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsSetAttrW(path: *const u16, attributes: i32) -> Bool {
    // SAFETY: the host passes a NUL-terminated path.
    let path = unsafe { wide(path) };
    call(
        "FsSetAttrW",
        json!({"path": path, "attributes": attributes}),
        1,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsSetTimeW(
    path: *const u16,
    creation: *mut FileTime,
    access: *mut FileTime,
    write: *mut FileTime,
) -> Bool {
    // SAFETY: the host passes a NUL-terminated path and null or valid times.
    let path = unsafe { wide(path) };
    let time = |ptr: *mut FileTime| {
        // SAFETY: see above.
        (!ptr.is_null()).then(|| unsafe { ptr.read_unaligned() }.to_u64())
    };
    call(
        "FsSetTimeW",
        json!({
            "path": path,
            "creation": time(creation),
            "access": time(access),
            "write": time(write),
        }),
        1,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsExecuteFileW(
    _main_win: *mut c_void,
    remote: *mut u16,
    verb: *const u16,
) -> i32 {
    // SAFETY: the host passes NUL-terminated strings.
    let (name, verb) = unsafe { (wide(remote), wide(verb)) };
    let result = call(
        "FsExecuteFileW",
        json!({"remote": name, "verb": verb}),
        FS_EXEC_OK,
    );
    if result == FS_EXEC_SYMLINK
        && let Some(target) = state().script.exec_rewrite.clone()
    {
        // SAFETY: the SDK guarantees a `MAX_PATH`-unit buffer.
        unsafe { write_wide(remote, MAX_PATH, &target) };
    }
    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsGetLocalNameW(remote: *mut u16, max_len: i32) -> Bool {
    // SAFETY: the host passes a NUL-terminated buffer.
    let name = unsafe { wide(remote) };
    let local = state().script.local_name.clone();
    let result = call(
        "FsGetLocalNameW",
        json!({"remote": name, "max_len": max_len}),
        Bool::from(local.is_some()),
    );
    if result != 0
        && let Some(local) = local
    {
        // SAFETY: the host passes `max_len` writable units.
        unsafe { write_wide(remote, usize::try_from(max_len).unwrap_or(0), &local) };
    }
    result
}

#[unsafe(no_mangle)]
pub extern "C" fn FsLinksToLocalFiles() -> Bool {
    let links = state().script.links_to_local;
    call("FsLinksToLocalFiles", json!({}), Bool::from(links))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FsExtractCustomIconW(
    remote: *mut u16,
    flags: i32,
    icon: *mut WfxIcon,
) -> i32 {
    // SAFETY: the host passes a NUL-terminated buffer and a valid descriptor.
    let (name, icon) = unsafe { (wide(remote), icon.read()) };
    call(
        "FsExtractCustomIconW",
        json!({"remote": name, "flags": flags, "size": icon.size, "format": icon.format}),
        FS_ICON_USEDEFAULT,
    )
}

// Pin every export to the shared ABI.
const _: wfx::abi::FsSetDefaultParams = FsSetDefaultParams;
const _: wfx::abi::FsGetBackgroundFlags = FsGetBackgroundFlags;
const _: wfx::abi::FsGetDefRootName = FsGetDefRootName;
const _: wfx::abi::FsInitW = FsInitW;
const _: wfx::abi::FsSetCryptCallbackW = FsSetCryptCallbackW;
const _: wfx::abi::FsFindFirstW = FsFindFirstW;
const _: wfx::abi::FsFindNextW = FsFindNextW;
const _: wfx::abi::FsFindClose = FsFindClose;
const _: wfx::abi::FsStatusInfoW = FsStatusInfoW;
const _: wfx::abi::FsGetFileW = FsGetFileW;
const _: wfx::abi::FsPutFileW = FsPutFileW;
const _: wfx::abi::FsRenMovFileW = FsRenMovFileW;
const _: wfx::abi::FsMkDirW = FsMkDirW;
const _: wfx::abi::FsDeleteFileW = FsDeleteFileW;
const _: wfx::abi::FsRemoveDirW = FsRemoveDirW;
const _: wfx::abi::FsDisconnectW = FsDisconnectW;
const _: wfx::abi::FsSetAttrW = FsSetAttrW;
const _: wfx::abi::FsSetTimeW = FsSetTimeW;
const _: wfx::abi::FsExecuteFileW = FsExecuteFileW;
const _: wfx::abi::FsGetLocalNameW = FsGetLocalNameW;
const _: wfx::abi::FsLinksToLocalFiles = FsLinksToLocalFiles;
const _: wfx::abi::FsExtractCustomIconW = FsExtractCustomIconW;
