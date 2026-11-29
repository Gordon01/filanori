//! `extern "C"` callbacks handed to plugins (FR-018..FR-021).

use std::sync::Arc;

use wfx::abi::{
    FS_CRYPT_COPY_PASSWORD, FS_CRYPT_DELETE_PASSWORD, FS_CRYPT_LOAD_PASSWORD,
    FS_CRYPT_LOAD_PASSWORD_NO_UI, FS_CRYPT_MOVE_PASSWORD, FS_CRYPT_SAVE_PASSWORD, FS_FILE_NOTFOUND,
    FS_FILE_NOTSUPPORTED, FS_FILE_OK, MSGTYPE_CONNECT, MSGTYPE_DISCONNECT, RT_ACCOUNT, RT_MSG_OK,
    RT_MSG_OK_CANCEL, RT_MSG_YES_NO, RT_OTHER, RT_PASSWORD, RT_PASSWORD_FIREWALL, RT_TARGET_DIR,
    RT_URL, RT_USERNAME, RT_USERNAME_FIREWALL,
};

use wfx::abi::read_wide as from_ptr;

use crate::buffer::str_pl_copy;
use crate::frontend::Request;
use crate::host::{self, Inner, THREAD_PROGRESS, active, lock};

fn root_name(inner: &Inner, number: i32) -> Option<String> {
    let roots = lock(&inner.roots);
    Some(roots.get(usize::try_from(number).ok()?)?.name.clone())
}

/// `MainProgressProcW`: the thread's operation, else the plugin number's operation.
pub(crate) unsafe extern "C" fn progress(
    number: i32,
    source: *mut u16,
    target: *mut u16,
    percent: i32,
) -> i32 {
    // SAFETY: plugins pass null or NUL-terminated strings.
    let (source, target) = unsafe { (from_ptr(source), from_ptr(target)) };
    if let Some(state) = THREAD_PROGRESS.with(|cell| cell.borrow().clone()) {
        return state.progress(source.as_deref(), target.as_deref(), percent);
    }
    let Some(inner) = active() else { return 0 };
    inner
        .frontend
        .warning("progress callback outside an operation thread");
    let state = usize::try_from(number).ok().and_then(|n| {
        let roots = lock(&inner.roots);
        let source = roots.get(n)?.source.clone()?;
        lock(&source.progress).clone()
    });
    match state {
        Some(state) => state.progress(source.as_deref(), target.as_deref(), percent),
        None => {
            inner
                .frontend
                .warning(&format!("no progress handler for plugin number {number}"));
            0
        }
    }
}

/// Text after the first space, or all of it (`Copy(s, Pos(' ', s) + 1)`).
fn connection_path(text: &str) -> &str {
    text.split_once(' ').map_or(text, |(_, rest)| rest)
}

/// `MainLogProcW`: tracks connections, then logs.
pub(crate) unsafe extern "C" fn log(number: i32, kind: i32, text: *mut u16) {
    // SAFETY: plugins pass null or NUL-terminated strings.
    let text = unsafe { from_ptr(text) }.unwrap_or_default();
    let Some(inner) = active() else { return };
    if matches!(kind, MSGTYPE_CONNECT | MSGTYPE_DISCONNECT) {
        let attached = usize::try_from(number).ok().and_then(|n| {
            let roots = lock(&inner.roots);
            let root = roots.get(n)?;
            Some((root.name.clone(), Arc::clone(&root.source.as_ref()?.module)))
        });
        if let Some((root, module)) = attached {
            let path = connection_path(&text);
            if kind == MSGTYPE_DISCONNECT {
                host::remove_connection(&inner, &root, path);
            } else if !text.is_empty() {
                host::add_connection(&inner, &root, path, module);
            }
        }
    }
    inner.frontend.log(kind, &text);
}

/// DC's localized default prompt for empty `CustomText`.
fn default_prompt(kind: i32) -> &'static str {
    match kind {
        RT_USERNAME => "User name:",
        RT_PASSWORD => "Password:",
        RT_ACCOUNT => "Account:",
        RT_USERNAME_FIREWALL => "User name (firewall):",
        RT_PASSWORD_FIREWALL => "Password (firewall):",
        RT_TARGET_DIR => "Target path:",
        RT_URL => "URL:",
        _ => "",
    }
}

/// `MainRequestProcW`.
pub(crate) unsafe extern "C" fn request(
    _number: i32,
    kind: i32,
    title: *mut u16,
    text: *mut u16,
    returned: *mut u16,
    max_len: i32,
) -> i32 {
    // SAFETY: plugins pass null or NUL-terminated strings.
    let (title, text, default) = unsafe { (from_ptr(title), from_ptr(text), from_ptr(returned)) };
    let Some(inner) = active() else { return 0 };
    let title = title
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "Double Commander".into());
    let text = text.unwrap_or_default();
    let default = default.unwrap_or_default();
    let mut request = Request {
        kind,
        title,
        text,
        default,
        masked: matches!(kind, RT_PASSWORD | RT_PASSWORD_FIREWALL),
    };
    let answer = match kind {
        RT_OTHER..=RT_URL => {
            if request.text.is_empty() {
                request.text = default_prompt(kind).to_owned();
            }
            inner.frontend.request(&request)
        }
        RT_MSG_OK | RT_MSG_YES_NO | RT_MSG_OK_CANCEL => inner
            .frontend
            .request(&request)
            .map(|_| request.default.clone()),
        _ => None,
    };
    match answer {
        Some(answer) => {
            if !returned.is_null() {
                // SAFETY: the plugin provides `max_len + 1` writable units.
                unsafe { str_pl_copy(returned, &answer, max_len) };
            }
            1
        }
        None => 0,
    }
}

enum Store {
    Success,
    Failed,
    NotFound,
}

impl Store {
    fn code(self) -> i32 {
        match self {
            Self::Success => FS_FILE_OK,
            Self::Failed => FS_FILE_NOTSUPPORTED,
            Self::NotFound => FS_FILE_NOTFOUND,
        }
    }
}

/// `TPasswordStore` needs the master key for reads and writes.
fn unlock(inner: &Inner) -> bool {
    if lock(&inner.passwords).unlocked {
        return true;
    }
    let ok = inner.frontend.master_password();
    if ok {
        lock(&inner.passwords).unlocked = true;
    }
    ok
}

fn read(inner: &Inner, group: &str, name: &str) -> Result<String, Store> {
    if !unlock(inner) {
        return Err(Store::Failed);
    }
    lock(&inner.passwords)
        .passwords
        .get(&(group.to_owned(), name.to_owned()))
        .cloned()
        .ok_or(Store::NotFound)
}

fn write(inner: &Inner, group: &str, name: &str, password: &str) -> Store {
    if !unlock(inner) {
        return Store::Failed;
    }
    lock(&inner.passwords)
        .passwords
        .insert((group.to_owned(), name.to_owned()), password.to_owned());
    Store::Success
}

fn delete(inner: &Inner, group: &str, name: &str) {
    lock(&inner.passwords)
        .passwords
        .remove(&(group.to_owned(), name.to_owned()));
}

/// DC's `CryptProc` over an in-memory password store; the group is the crypto number's root.
fn crypt_store(inner: &Inner, group: &str, mode: i32, name: &str, password: &mut String) -> Store {
    match mode {
        FS_CRYPT_SAVE_PASSWORD => write(inner, group, name, password),
        FS_CRYPT_LOAD_PASSWORD | FS_CRYPT_LOAD_PASSWORD_NO_UI => {
            if mode == FS_CRYPT_LOAD_PASSWORD_NO_UI && !lock(&inner.passwords).unlocked {
                return Store::NotFound;
            }
            match read(inner, group, name) {
                Ok(value) => {
                    *password = value;
                    Store::Success
                }
                Err(error) => error,
            }
        }
        FS_CRYPT_COPY_PASSWORD | FS_CRYPT_MOVE_PASSWORD => match read(inner, group, name) {
            Ok(value) => match write(inner, group, password, &value) {
                Store::Success if mode == FS_CRYPT_MOVE_PASSWORD => {
                    delete(inner, group, name);
                    Store::Success
                }
                other => other,
            },
            Err(error) => error,
        },
        FS_CRYPT_DELETE_PASSWORD => {
            delete(inner, group, name);
            Store::Success
        }
        _ => Store::Success,
    }
}

/// `CryptProcW`.
pub(crate) unsafe extern "C" fn crypt(
    _number: i32,
    crypto_number: i32,
    mode: i32,
    connection: *mut u16,
    password: *mut u16,
    max_len: i32,
) -> i32 {
    // SAFETY: plugins pass null or NUL-terminated strings.
    let (name, value) = unsafe { (from_ptr(connection), from_ptr(password)) };
    let Some(inner) = active() else {
        return FS_FILE_NOTSUPPORTED;
    };
    let group = root_name(&inner, crypto_number).unwrap_or_default();
    let mut value = value.unwrap_or_default();
    let result = crypt_store(&inner, &group, mode, &name.unwrap_or_default(), &mut value).code();
    if result == FS_FILE_OK && !password.is_null() {
        // SAFETY: the plugin provides `max_len + 1` writable units.
        unsafe { str_pl_copy(password, &value, max_len) };
    }
    result
}

#[cfg(test)]
mod tests {
    use super::connection_path;

    #[test]
    fn connection_path_follows_first_space() {
        assert_eq!(connection_path("CONNECT \\server one"), "\\server one");
        assert_eq!(connection_path("\\server"), "\\server");
    }
}
