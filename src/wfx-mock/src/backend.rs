//! Scripted filesystem using the shared WFX adapter.
#![forbid(unsafe_code)]

use serde_json::{Value, json};
use std::path::Path;
use wfx::abi::{FileTime, RemoteInfo};
use wfx::{
    Argument, Call, CryptCallback, Entry, Execution, FileError, FileSystem, HostCallbacks,
    TransferOptions,
};

use crate::{control, fire, state};

pub struct Backend;

impl FileSystem for Backend {
    type Error = FileError;
    const ROOT_NAME: &'static str = "Mock";

    fn init(&self) -> Result<(), FileError> {
        Ok(())
    }
    fn init_with_callbacks(&self, callbacks: HostCallbacks) -> Result<(), FileError> {
        state().callbacks = callbacks;
        self.init()
    }
    fn set_crypt_callback(&self, callback: CryptCallback) {
        state().crypt = callback;
    }
    fn root_name(&self) -> String {
        state().script.root_name.clone()
    }
    fn background_flags(&self) -> i32 {
        state().script.background_flags
    }
    fn links_to_local_files(&self) -> bool {
        state().script.links_to_local
    }

    fn list(&self, path: &str) -> Result<Vec<Entry>, FileError> {
        let path = control::path(path);
        if let Some(path) = control::simulated(&path) {
            Ok(state()
                .script
                .listings
                .get(path)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(Entry::from)
                .collect())
        } else {
            control::entries(&path)
                .map(|entries| entries.into_iter().map(Entry::from).collect())
                .ok_or(FileError::NotFound)
        }
    }
    fn get(&self, remote: &str, local: &Path, overwrite: bool) -> Result<(), FileError> {
        self.get_with_options(
            remote,
            local,
            TransferOptions {
                overwrite,
                ..TransferOptions::default()
            },
            None,
        )
    }
    fn get_with_options(
        &self,
        remote: &str,
        local: &Path,
        options: TransferOptions,
        _info: Option<&RemoteInfo>,
    ) -> Result<(), FileError> {
        let remote = control::path(remote);
        if control::simulated(&remote).is_some() {
            let contents = state().script.contents.clone();
            if let Some(contents) = contents
                && let Err(error) = std::fs::write(local, contents)
            {
                control::fail(
                    wfx::abi::FS_FILE_WRITEERROR,
                    format!("Download to {}: {error}", local.display()),
                );
                return Err(FileError::Write);
            }
            Ok(())
        } else {
            let local = local.to_str().ok_or_else(|| {
                control::fail(
                    wfx::abi::FS_FILE_WRITEERROR,
                    "Non-UTF-8 local download path",
                );
                FileError::Write
            })?;
            status(control::get(&remote, local, options.flags()))
        }
    }
    fn put(&self, local: &Path, remote: &str, options: TransferOptions) -> Result<(), FileError> {
        let remote = control::path(remote);
        if control::simulated(&remote).is_some() {
            return Ok(());
        }
        let local = local.to_str().ok_or_else(|| {
            control::fail(wfx::abi::FS_FILE_READERROR, "Non-UTF-8 local upload path");
            FileError::Read
        })?;
        status(control::put(local, &remote, options.flags()))
    }
    fn rename(
        &self,
        old: &str,
        new: &str,
        is_move: bool,
        overwrite: bool,
        _info: Option<&RemoteInfo>,
    ) -> Result<(), FileError> {
        let (old, new) = (control::path(old), control::path(new));
        match (control::simulated(&old), control::simulated(&new)) {
            (Some(_), Some(_)) => Ok(()),
            (None, None) => status(control::rename(&old, &new, is_move, overwrite)),
            _ => status(control::unsupported(&format!("{old} -> {new}"))),
        }
    }
    fn mkdir(&self, path: &str) -> Result<(), FileError> {
        mutation(path, |path| status(control::unsupported(path)))
    }
    fn remove_dir(&self, path: &str) -> Result<(), FileError> {
        mutation(path, |path| status(control::unsupported(path)))
    }
    fn delete(&self, path: &str) -> Result<(), FileError> {
        mutation(path, control::delete)
    }
    fn disconnect(&self, path: &str) -> Result<(), FileError> {
        mutation(path, control::disconnect)
    }
    fn set_attr(&self, path: &str, attributes: u32) -> Result<(), FileError> {
        mutation(path, |path| {
            control::metadata(path, Some(attributes), [None; 3])
        })
    }
    fn set_time(&self, path: &str, times: [Option<FileTime>; 3]) -> Result<(), FileError> {
        mutation(path, |path| {
            control::metadata(path, None, times.map(|time| time.map(FileTime::to_u64)))
        })
    }
    fn execute(&self, remote: &str, verb: &str) -> Result<Execution, FileError> {
        let remote = control::path(remote);
        if control::simulated(&remote).is_some() {
            Ok(match state().script.exec_rewrite.as_ref() {
                Some(target) => Execution::Symlink(format!("/files{}", control::path(target))),
                None => Execution::Success,
            })
        } else {
            control::execute(&remote, verb)
        }
    }
    fn local_name(&self, remote: &str) -> Result<Option<String>, FileError> {
        if control::simulated(&control::path(remote)).is_some() {
            Ok(state().script.local_name.clone())
        } else {
            Ok(None)
        }
    }

    fn before_call(&self, call: &Call<'_>) -> Option<i32> {
        if is_control(call) {
            return None;
        }
        state()
            .script
            .results
            .get_mut(call.name)
            .and_then(std::collections::VecDeque::pop_front)
    }
    fn after_call(&self, call: &Call<'_>, result: i32) {
        let mut s = state();
        let control_call = is_control_locked(call, &s);
        if call.name == "FsFindFirstW" {
            for (_, arg) in call.arguments {
                if let Argument::Handle(Some(handle)) = arg {
                    if control_call {
                        s.control.handles.insert(*handle);
                    } else {
                        s.next_handle += 1;
                        let number = s.next_handle;
                        s.handles.insert(*handle, number);
                    }
                }
            }
        }
        if control_call {
            if call.name == "FsFindClose" {
                for (_, arg) in call.arguments {
                    if let Argument::Handle(Some(handle)) = arg {
                        s.control.handles.remove(handle);
                    }
                }
            }
            return;
        }
        let mut record = json!({"fn": call.name, "ret": result});
        for (name, argument) in call.arguments {
            record[*name] = match argument {
                Argument::Text(text) => {
                    if matches!(*name, "path" | "remote" | "old" | "new") {
                        json!(text.map(control::path))
                    } else {
                        json!(text)
                    }
                }
                Argument::Int(value) => json!(value),
                Argument::Uint(value) => json!(value),
                Argument::Bool(value) => json!(value),
                Argument::Handle(handle) => {
                    json!(handle.map(|handle| s.handles.get(&handle).copied().unwrap_or(handle)))
                }
                Argument::Info(info) => match info {
                    None => Value::Null,
                    Some(info) => json!({
                        "size_low": info.size_low, "size_high": info.size_high,
                        "last_write": info.last_write_time.to_u64(), "attributes": info.attributes,
                    }),
                },
            };
        }
        s.trace.push(record);
        if call.name == "FsFindClose" {
            for (_, arg) in call.arguments {
                if let Argument::Handle(Some(handle)) = arg {
                    s.handles.remove(handle);
                }
            }
        }
        let hooks = s
            .script
            .hooks
            .get_mut(call.name)
            .and_then(std::collections::VecDeque::pop_front)
            .unwrap_or_default();
        drop(s);
        for hook in hooks {
            fire(hook);
        }
    }
}

fn status(code: i32) -> Result<(), FileError> {
    match FileError::from_code(code) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn mutation(
    path: &str,
    operation: impl FnOnce(&str) -> Result<(), FileError>,
) -> Result<(), FileError> {
    let path = control::path(path);
    if control::simulated(&path).is_some() {
        Ok(())
    } else {
        operation(&path)
    }
}

fn is_control(call: &Call<'_>) -> bool {
    is_control_locked(call, &state())
}

fn is_control_locked(call: &Call<'_>, s: &crate::State) -> bool {
    call.arguments.iter().any(|(name, value)| match value {
        Argument::Text(Some(path)) if matches!(*name, "path" | "remote" | "old" | "new") => {
            control::simulated(&control::path(path)).is_none()
        }
        Argument::Handle(Some(handle)) => s.control.handles.contains(handle),
        _ => false,
    })
}
