//! Scripted [`wfx::FileSystem`] using shared WFX exports, callbacks, and enumeration.
//!
//! Upload JSON to `/scripts/<name>.json`, then execute that file with `open` to
//! activate/restart it. Browse simulated files under `/files`. Download
//! `/logs/trace.json` to read calls; delete it to clear them. `/logs/status.json`
//! reports the active script and last control error.
//!
//! # Scripts
//!
//! Fields are optional; unknown fields are rejected. Exact listing keys are
//! relative to `/files`: `"/"` lists `/files`, `"/d"` lists `/files/d`, and
//! `"/d/"` lists `/files/d/`. WFX backslashes normalize to slashes. Control
//! traffic is neither scripted nor traced.
//!
//! ```json
//! {
//!   "listings": {"/": [{"name": "hello.txt", "size": 6}]},
//!   "contents": "hello\n",
//!   "results": {"FsGetFileW": [3, 0]},
//!   "hooks": {"FsGetFileW": [[{"kind": "progress", "percent": 50}]]}
//! }
//! ```
//!
//! `root_name`, `background_flags`, and `links_to_local` control initialization
//! metadata; hosts must reopen to re-read it. `results` maps export names to
//! integer result queues; `hooks` maps names to queues of hook arrays. Defaults
//! apply when queues run out. `exec_rewrite` is a simulated symlink target (no
//! `..`, and it must fit MAX_PATH after adding `/files`); `local_name` is a local
//! path for local-name lookup. `contents` is UTF-8 download content.
//!
//! Entries have `name`, optional `dir`, raw `attributes`, signed `size`, `times`
//! (creation/access/write FILETIMEs), and `reserved0` (Unix mode). Zero attributes
//! use normal-file/directory defaults. Traces record normalized ABI paths and
//! stable enumeration numbers, not process-specific pointer values.
//!
//! Hooks use `kind`: `progress` takes optional `source`/`target`, `percent`, and
//! optional `thread`; `log` takes `msg_type`/`text`; `request` takes
//! `request_type`, optional `title`/`text`/`returned`, and `max_len`; `crypt`
//! takes `mode`, `connection`, optional `password`, and `max_len`. Strings are
//! literal callback payloads. Outcomes appear as `{"hook": ...}` alongside calls.
//!
//! Scripts/logs live in memory. Bundled examples and `/scripts/README.txt` are
//! available on initial load. Upload validates without activating; activation
//! resets queues/trace, preserving callbacks and live enumerations. Control
//! transfers honor overwrite/move, reject resume, and report errors explicitly.

#![cfg_attr(not(test), forbid(unsafe_code))]
#![cfg_attr(test, deny(unsafe_code))]

use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex, MutexGuard};
use wfx::{CryptCallback, HostCallbacks};

mod backend;
mod control;
#[cfg(test)]
#[allow(unsafe_code)]
mod tests;

wfx::export!(
    backend::Backend,
    get,
    put,
    rename,
    mkdir,
    delete,
    remove_dir,
    disconnect,
    set_attr,
    set_time,
    execute,
    status,
    crypt,
    default_params,
    background,
    temporary_panel,
);

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Script {
    root_name: String,
    background_flags: i32,
    links_to_local: bool,
    listings: HashMap<String, Vec<MockEntry>>,
    results: HashMap<String, VecDeque<i32>>,
    hooks: HashMap<String, VecDeque<Vec<Hook>>>,
    exec_rewrite: Option<String>,
    local_name: Option<String>,
    contents: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct MockEntry {
    name: String,
    #[serde(default)]
    dir: bool,
    #[serde(default)]
    attributes: u32,
    #[serde(default)]
    size: i64,
    #[serde(default)]
    times: [u64; 3],
    #[serde(default)]
    reserved0: u32,
}

impl From<MockEntry> for wfx::Entry {
    fn from(entry: MockEntry) -> Self {
        let attributes = if entry.dir {
            entry.attributes | wfx::abi::FILE_ATTRIBUTE_DIRECTORY
        } else if entry.attributes == 0 {
            wfx::abi::FILE_ATTRIBUTE_NORMAL
        } else {
            entry.attributes
        };
        Self {
            name: entry.name,
            is_directory: entry.dir,
            size: entry.size as u64,
            metadata: wfx::Metadata {
                attributes: Some(attributes),
                times: entry.times.map(wfx::abi::FileTime::from),
                reserved0: entry.reserved0,
            },
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Hook {
    Progress {
        source: Option<String>,
        target: Option<String>,
        percent: i32,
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
        #[serde(default)]
        returned: Option<String>,
        max_len: i32,
    },
    Crypt {
        mode: i32,
        connection: String,
        #[serde(default)]
        password: Option<String>,
        max_len: i32,
    },
}

struct State {
    script: Script,
    trace: Vec<Value>,
    handles: HashMap<usize, usize>,
    next_handle: usize,
    callbacks: HostCallbacks,
    crypt: CryptCallback,
    control: control::Control,
}

impl Default for State {
    fn default() -> Self {
        Self {
            script: Script {
                root_name: "Mock".into(),
                ..Script::default()
            },
            trace: Vec::new(),
            handles: HashMap::new(),
            next_handle: 0,
            callbacks: HostCallbacks::default(),
            crypt: CryptCallback::default(),
            control: control::Control::new(),
        }
    }
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn push(record: Value) {
    state().trace.push(record);
}

fn fire(hook: Hook) {
    let (callbacks, crypt) = {
        let s = state();
        (s.callbacks, s.crypt)
    };
    match hook {
        Hook::Progress {
            source,
            target,
            percent,
            thread,
        } => {
            let run = move || callbacks.progress(source.as_deref(), target.as_deref(), percent);
            let result = if thread {
                std::thread::spawn(run).join().expect("progress thread")
            } else {
                run()
            };
            push(match result {
                Some(ret) => json!({"hook": "progress", "ret": ret, "thread": thread}),
                None => json!({"hook": "progress", "missing": true}),
            });
        }
        Hook::Log { msg_type, text } => {
            push(if callbacks.log(msg_type, &text) {
                json!({"hook": "log"})
            } else {
                json!({"hook": "log", "missing": true})
            });
        }
        Hook::Request {
            request_type,
            title,
            text,
            returned,
            max_len,
        } => {
            push(
                match callbacks.request(
                    request_type,
                    title.as_deref(),
                    text.as_deref(),
                    returned.as_deref(),
                    max_len,
                ) {
                    Some(answer) => {
                        json!({"hook": "request", "ret": answer.result, "returned": answer.text})
                    }
                    None => json!({"hook": "request", "missing": true}),
                },
            );
        }
        Hook::Crypt {
            mode,
            connection,
            password,
            max_len,
        } => {
            push(
                match crypt.call(
                    callbacks.number(),
                    mode,
                    &connection,
                    password.as_deref(),
                    max_len,
                ) {
                    Some(answer) => {
                        json!({"hook": "crypt", "ret": answer.result, "password": answer.text})
                    }
                    None => json!({"hook": "crypt", "missing": true}),
                },
            );
        }
    }
}
