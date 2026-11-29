//! The unscripted control filesystem.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;

use serde_json::json;
use wfx::abi::{
    FILE_ATTRIBUTE_NORMAL, FS_COPYFLAGS_MOVE, FS_COPYFLAGS_OVERWRITE, FS_COPYFLAGS_RESUME,
    FS_FILE_EXISTS, FS_FILE_NOTFOUND, FS_FILE_NOTSUPPORTED, FS_FILE_OK, FS_FILE_READERROR,
    FS_FILE_WRITEERROR, MSGTYPE_IMPORTANTERROR,
};
use wfx::{Execution, FileError};

use crate::{MockEntry, Script, state};

const HELP: &str = "\
Download a JSON script from /scripts, edit it locally, and upload it back.
Press Enter on a script to activate/restart it, then browse /files.
View or download /logs/trace.json; delete it to clear the trace.
View /logs/status.json for the active script and last control error.
Scripts and logs live in memory. Download scripts to keep them across restarts.
Root name, background flags, and local-link settings require host reopening.
See the wfx-mock crate documentation for the JSON schema.
";

#[derive(Default)]
pub(crate) struct Control {
    pub scripts: BTreeMap<String, StoredScript>,
    pub active: Option<String>,
    pub error: Option<String>,
    pub handles: HashSet<usize>,
}

#[derive(Clone)]
pub(crate) struct StoredScript {
    text: String,
    attributes: u32,
    times: [u64; 3],
}

impl From<String> for StoredScript {
    fn from(text: String) -> Self {
        Self {
            text,
            attributes: FILE_ATTRIBUTE_NORMAL,
            times: [0; 3],
        }
    }
}

impl Control {
    pub fn new() -> Self {
        Self {
            scripts: BTreeMap::from([
                ("empty.json".into(), String::from("{}\n").into()),
                (
                    "example.json".into(),
                    serde_json::to_string_pretty(&json!({
                        "listings": {"/": [{"name": "hello.txt", "size": 6}]},
                        "contents": "hello\n",
                    }))
                    .expect("example is JSON")
                    .into(),
                ),
            ]),
            ..Self::default()
        }
    }
}

pub fn path(path: &str) -> String {
    let path = path.replace('\\', "/");
    if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    }
}

pub fn simulated(path: &str) -> Option<&str> {
    if path.split('/').any(|part| part == "..") {
        return None;
    }
    match path.strip_prefix("/files") {
        Some("") => Some("/"),
        Some(rest) if rest.starts_with('/') => Some(rest),
        _ => None,
    }
}

fn parse_script(text: &str) -> Result<Script, String> {
    let script: Script = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if let Some(target) = &script.exec_rewrite {
        let target = path(target);
        if target.split('/').any(|part| part == "..")
            || target.contains('\0')
            || target.encode_utf16().count() + "/files".len() >= wfx::abi::MAX_PATH
        {
            return Err("exec_rewrite must fit MAX_PATH and stay within /files".into());
        }
    }
    Ok(script)
}

fn script_name(path: &str) -> Option<&str> {
    path.strip_prefix("/scripts/").filter(|name| {
        name.ends_with(".json")
            && !name.contains('/')
            && !name.contains('\0')
            && !matches!(*name, "." | "..")
    })
}

pub fn fail(code: i32, message: impl Into<String>) -> i32 {
    let message = message.into();
    let callbacks = {
        let mut s = state();
        s.control.error = Some(message.clone());
        s.callbacks
    };
    callbacks.log(MSGTYPE_IMPORTANTERROR, &message);
    code
}

pub fn unsupported(path: &str) -> i32 {
    fail(
        FS_FILE_NOTSUPPORTED,
        format!("Unsupported control operation: {path}"),
    )
}

fn contents(path: &str) -> Option<Vec<u8>> {
    let s = state();
    let text = match path {
        "/scripts/README.txt" => HELP.into(),
        "/logs/trace.json" => serde_json::to_string_pretty(&s.trace).expect("trace is JSON"),
        "/logs/status.json" => serde_json::to_string_pretty(&json!({
            "active_script": s.control.active,
            "last_error": s.control.error,
        }))
        .expect("status is JSON"),
        _ => s.control.scripts.get(script_name(path)?)?.text.clone(),
    };
    Some(text.into_bytes())
}

fn entry(name: &str, dir: bool, size: usize) -> MockEntry {
    MockEntry {
        name: name.into(),
        dir,
        attributes: 0,
        size: i64::try_from(size).expect("control file fits i64"),
        times: [0; 3],
        reserved0: 0,
    }
}

pub fn entries(path: &str) -> Option<VecDeque<MockEntry>> {
    let entries = match path.trim_end_matches('/') {
        "" => vec![
            entry("scripts", true, 0),
            entry("logs", true, 0),
            entry("files", true, 0),
        ],
        "/scripts" => {
            let mut entries = vec![entry("README.txt", false, HELP.len())];
            entries.extend(state().control.scripts.iter().map(|(name, script)| {
                let mut entry = entry(name, false, script.text.len());
                entry.attributes = script.attributes;
                entry.times = script.times;
                entry
            }));
            entries
        }
        "/logs" => ["trace.json", "status.json"]
            .into_iter()
            .map(|name| {
                let size = contents(&format!("/logs/{name}"))
                    .expect("diagnostic exists")
                    .len();
                entry(name, false, size)
            })
            .collect(),
        _ => {
            fail(FS_FILE_NOTFOUND, format!("No control directory: {path}"));
            return None;
        }
    };
    Some(entries.into())
}

pub fn get(remote: &str, local: &str, flags: i32) -> i32 {
    if flags & !(FS_COPYFLAGS_OVERWRITE | FS_COPYFLAGS_MOVE) != 0 {
        return unsupported(remote);
    }
    if flags & FS_COPYFLAGS_MOVE != 0 && !deletable(remote) {
        return unsupported(remote);
    }
    let Some(bytes) = contents(remote) else {
        return fail(FS_FILE_NOTFOUND, format!("No control file: {remote}"));
    };
    let mut options = OpenOptions::new();
    options.write(true);
    if flags & FS_COPYFLAGS_OVERWRITE != 0 {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    let result = options
        .open(local)
        .and_then(|mut file| file.write_all(&bytes));
    if let Err(error) = result {
        let code = if error.kind() == std::io::ErrorKind::AlreadyExists {
            FS_FILE_EXISTS
        } else {
            FS_FILE_WRITEERROR
        };
        return fail(code, format!("Download {remote} to {local}: {error}"));
    }
    if flags & FS_COPYFLAGS_MOVE != 0 {
        return match delete(remote) {
            Ok(()) => FS_FILE_OK,
            Err(error) => error.code(),
        };
    }
    FS_FILE_OK
}

pub fn put(local: &str, remote: &str, flags: i32) -> i32 {
    let Some(name) = script_name(remote) else {
        return unsupported(remote);
    };
    if flags & FS_COPYFLAGS_RESUME != 0
        || flags & !(FS_COPYFLAGS_OVERWRITE | FS_COPYFLAGS_MOVE) != 0
    {
        return unsupported(remote);
    }
    let text = match std::fs::read_to_string(local) {
        Ok(text) => text,
        Err(error) => return fail(FS_FILE_READERROR, format!("Read {local}: {error}")),
    };
    if let Err(error) = parse_script(&text) {
        return fail(
            FS_FILE_WRITEERROR,
            format!("Invalid script {remote}: {error}"),
        );
    }
    {
        let mut s = state();
        if s.control.scripts.contains_key(name) && flags & FS_COPYFLAGS_OVERWRITE == 0 {
            drop(s);
            return fail(FS_FILE_EXISTS, format!("Script already exists: {remote}"));
        }
        if flags & FS_COPYFLAGS_MOVE != 0
            && let Err(error) = std::fs::remove_file(local)
        {
            drop(s);
            return fail(
                FS_FILE_READERROR,
                format!("Remove uploaded {local}: {error}"),
            );
        }
        s.control.scripts.insert(name.into(), text.into());
    }
    FS_FILE_OK
}

pub fn rename(old: &str, new: &str, is_move: bool, overwrite: bool) -> i32 {
    let (Some(old_name), Some(new_name)) = (script_name(old), script_name(new)) else {
        return unsupported(&format!("{old} -> {new}"));
    };
    let mut s = state();
    let Some(text) = s.control.scripts.get(old_name).cloned() else {
        drop(s);
        return fail(FS_FILE_NOTFOUND, format!("No script: {old}"));
    };
    if old_name == new_name {
        return FS_FILE_OK;
    }
    if s.control.scripts.contains_key(new_name) && !overwrite {
        drop(s);
        return fail(FS_FILE_EXISTS, format!("Script already exists: {new}"));
    }
    s.control.scripts.insert(new_name.into(), text);
    if is_move {
        s.control.scripts.remove(old_name);
        if s.control.active.as_deref() == Some(old_name) {
            s.control.active = Some(new_name.into());
        }
    }
    FS_FILE_OK
}

fn deletable(path: &str) -> bool {
    path == "/logs/trace.json" || script_name(path).is_some()
}

pub fn delete(path: &str) -> Result<(), FileError> {
    let mut s = state();
    if path == "/logs/trace.json" {
        s.trace.clear();
        return Ok(());
    }
    if let Some(name) = script_name(path) {
        if s.control.scripts.remove(name).is_some() {
            // The running scenario is independent of its stored source.
            return Ok(());
        }
        drop(s);
        fail(FS_FILE_NOTFOUND, format!("No script: {path}"));
        Err(FileError::NotFound)
    } else {
        drop(s);
        unsupported(path);
        Err(FileError::Unsupported)
    }
}

pub fn execute(path: &str, verb: &str) -> Result<Execution, FileError> {
    if verb != "open" {
        unsupported(path);
        return Err(FileError::Unsupported);
    }
    if let Some(name) = script_name(path) {
        let mut s = state();
        let Some(script) = s.control.scripts.get(name) else {
            drop(s);
            fail(FS_FILE_NOTFOUND, format!("No script: {path}"));
            return Err(FileError::NotFound);
        };
        let script = match parse_script(&script.text) {
            Ok(script) => script,
            Err(error) => {
                drop(s);
                fail(
                    FS_FILE_WRITEERROR,
                    format!("Invalid script {path}: {error}"),
                );
                return Err(FileError::Write);
            }
        };
        s.script = script;
        s.trace.clear();
        if s.handles.is_empty() {
            s.next_handle = 0;
        }
        s.control.active = Some(name.into());
        s.control.error = None;
        Ok(Execution::Success)
    } else if contents(path).is_some() {
        Ok(Execution::Yourself)
    } else {
        fail(FS_FILE_NOTFOUND, format!("No control file: {path}"));
        Err(FileError::NotFound)
    }
}

pub fn metadata(
    path: &str,
    attributes: Option<u32>,
    times: [Option<u64>; 3],
) -> Result<(), FileError> {
    let mut s = state();
    if let Some(name) = script_name(path)
        && let Some(script) = s.control.scripts.get_mut(name)
    {
        if let Some(attributes) = attributes {
            if attributes & wfx::abi::FILE_ATTRIBUTE_DIRECTORY != 0 {
                drop(s);
                unsupported(path);
                return Err(FileError::Unsupported);
            }

            script.attributes = attributes;
        }
        for (dst, src) in script.times.iter_mut().zip(times) {
            if let Some(time) = src {
                *dst = time;
            }
        }
        return Ok(());
    }
    drop(s);
    unsupported(path);
    Err(FileError::Unsupported)
}

pub fn disconnect(path: &str) -> Result<(), FileError> {
    if matches!(path.trim_end_matches('/'), "" | "/scripts" | "/logs") {
        Ok(())
    } else {
        fail(FS_FILE_NOTFOUND, format!("No control connection: {path}"));
        Err(FileError::NotFound)
    }
}
