//! Safe, owned wrappers for callbacks installed by a WFX host.

use crate::abi::{self, to_wide};

/// A callback's status and optional returned text.
pub struct Answer {
    pub result: i32,
    pub text: Option<String>,
}

/// Host callbacks retain their plugin number and may be copied between threads.
///
/// The host must keep the callback code and its context alive while the plugin
/// can invoke it, as required by the WFX ABI.
#[derive(Clone, Copy, Default)]
pub struct HostCallbacks {
    pub(crate) number: i32,
    pub(crate) progress: abi::ProgressProc,
    pub(crate) log: abi::LogProc,
    pub(crate) request: abi::RequestProc,
}

impl HostCallbacks {
    /// Reports transfer progress. Treat any nonzero host result as cancellation;
    /// `None` means no progress callback is installed.
    ///
    /// ```
    /// use wfx::{FileError, HostCallbacks};
    ///
    /// fn report(callbacks: &HostCallbacks) -> Result<(), FileError> {
    ///     if callbacks.progress(Some("source"), Some("target"), 50).is_some_and(|code| code != 0) {
    ///         return Err(FileError::Aborted);
    ///     }
    ///     Ok(())
    /// }
    /// ```
    pub fn progress(
        &self,
        source: Option<&str>,
        target: Option<&str>,
        percent: i32,
    ) -> Option<i32> {
        let progress = self.progress?;
        let mut source = source.map(to_wide);
        let mut target = target.map(to_wide);
        // SAFETY: host-installed callback and owned, NUL-terminated buffers.
        Some(unsafe {
            progress(
                self.number,
                pointer(&mut source),
                pointer(&mut target),
                percent,
            )
        })
    }

    pub fn log(&self, msg_type: i32, text: &str) -> bool {
        let Some(log) = self.log else {
            return false;
        };
        let mut text = to_wide(text);
        // SAFETY: host-installed callback and owned, NUL-terminated buffer.
        unsafe { log(self.number, msg_type, text.as_mut_ptr()) };
        true
    }

    /// Calls the request callback with a nullable output buffer of `max_len + 1` units.
    pub fn request(
        &self,
        kind: i32,
        title: Option<&str>,
        text: Option<&str>,
        returned: Option<&str>,
        max_len: i32,
    ) -> Option<Answer> {
        if max_len < 0 {
            tracing::error!("negative WFX request buffer capacity");
            return None;
        }
        let request = self.request?;
        let mut title = title.map(to_wide);
        let mut text = text.map(to_wide);
        let mut buffer = returned.map(|text| answer_buffer(text, max_len));
        let out = pointer(&mut buffer);
        // SAFETY: the host respects max_len; buffers include an extra NUL unit.
        let result = unsafe {
            request(
                self.number,
                kind,
                pointer(&mut title),
                pointer(&mut text),
                out,
                max_len,
            )
        };
        Some(Answer {
            result,
            text: buffer.map(|buffer| decode(&buffer)),
        })
    }

    pub fn number(&self) -> i32 {
        self.number
    }
}

/// Crypt callback registration, independent of progress/log/request registration.
#[derive(Clone, Copy, Default)]
pub struct CryptCallback {
    pub(crate) procedure: abi::CryptProc,
    pub(crate) number: i32,
    pub(crate) flags: i32,
}

impl CryptCallback {
    pub fn call(
        &self,
        plugin_nr: i32,
        mode: i32,
        connection: &str,
        password: Option<&str>,
        max_len: i32,
    ) -> Option<Answer> {
        if max_len < 0 {
            tracing::error!("negative WFX crypt buffer capacity");
            return None;
        }
        let crypt = self.procedure?;
        let mut connection = to_wide(connection);
        let mut buffer = password.map(|text| answer_buffer(text, max_len));
        // SAFETY: the host respects max_len; buffers include an extra NUL unit.
        let result = unsafe {
            crypt(
                plugin_nr,
                self.number,
                mode,
                connection.as_mut_ptr(),
                pointer(&mut buffer),
                max_len,
            )
        };
        Some(Answer {
            result,
            text: buffer.map(|buffer| decode(&buffer)),
        })
    }

    pub fn number(&self) -> i32 {
        self.number
    }
    pub fn flags(&self) -> i32 {
        self.flags
    }
}

fn pointer(buffer: &mut Option<Vec<u16>>) -> *mut u16 {
    buffer
        .as_mut()
        .map_or(std::ptr::null_mut(), |buffer| buffer.as_mut_ptr())
}

fn answer_buffer(text: &str, max_len: i32) -> Vec<u16> {
    let len = usize::try_from(max_len).expect("callback capacity checked") + 1;
    let mut buffer = vec![0; len];
    for (dst, src) in buffer.iter_mut().take(len - 1).zip(text.encode_utf16()) {
        *dst = src;
    }
    buffer
}

fn decode(buffer: &[u16]) -> String {
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}
