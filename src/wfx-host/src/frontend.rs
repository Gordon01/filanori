//! The user-interface side of the host: DC's dialogs, logs, and progress window.

use std::collections::VecDeque;
use std::sync::Mutex;

/// Answer to a progress callback.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Flow {
    /// Keep going; the callback returns 0.
    #[default]
    Continue,
    /// Stop the operation; the callback returns 1.
    Stop,
}

/// A `RequestProcW` prompt after DC's title and prompt defaults (FR-019).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    /// `RT_*` request type.
    pub kind: i32,
    /// Title; "Double Commander" when the plugin passes an empty one.
    pub title: String,
    /// Prompt text, with DC's default for empty credential prompts.
    pub text: String,
    /// Initial `ReturnedText`.
    pub default: String,
    /// Whether input is masked (password prompts).
    pub masked: bool,
}

impl Request {
    /// Whether this is an `RT_MSG_*` message box rather than an input query.
    #[must_use]
    pub fn is_message(&self) -> bool {
        matches!(
            self.kind,
            wfx::abi::RT_MSG_OK | wfx::abi::RT_MSG_YES_NO | wfx::abi::RT_MSG_OK_CANCEL
        )
    }
}

/// Answer to an existing-target prompt (DC's `FileExists`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    /// Overwrite this target.
    Overwrite,
    /// Skip this file.
    Skip,
    /// Resume; offered only for `FS_FILE_EXISTSRESUMEALLOWED`.
    Resume,
    /// Overwrite this and later targets without asking.
    OverwriteAll,
    /// Skip this and later conflicts without asking.
    SkipAll,
    /// Abort the operation.
    Abort,
}

/// Answer to an error prompt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ErrorAction {
    /// Retry the failed call (delete and set-property prompts).
    Retry,
    /// Skip the failed item.
    Skip,
    /// Skip this and later errors without asking.
    SkipAll,
    /// Abort the operation.
    Abort,
}

/// DC's user interface as seen by WFX operations.
///
/// Defaults are an unattended UI: continue, cancel requests, skip conflicts
/// and errors, and deny the master password.
pub trait Frontend: Send + Sync {
    /// `ProgressProcW` from the active operation.
    fn progress(&self, _source: Option<&str>, _target: Option<&str>, _percent: i32) -> Flow {
        Flow::Continue
    }

    /// `LogProcW`.
    fn log(&self, _kind: i32, _message: &str) {}

    /// `RequestProcW`; `Some` accepts (OK/Yes) with the text to return.
    fn request(&self, _request: &Request) -> Option<String> {
        None
    }

    /// An existing target; `resume` tells whether Resume is offered.
    fn conflict(&self, _source: &str, _target: &str, _resume: bool) -> Decision {
        Decision::Skip
    }

    /// An error prompt offering `choices`.
    fn error(&self, _message: &str, _choices: &[ErrorAction]) -> ErrorAction {
        ErrorAction::Skip
    }

    /// Asks for the master password; true when it was entered correctly.
    fn master_password(&self) -> bool {
        false
    }

    /// Host-side diagnostics such as DC's debug warnings and skipped-error logs.
    fn warning(&self, _message: &str) {}
}

/// An unattended [`Frontend`].
#[derive(Debug, Default)]
pub struct Unattended;

impl Frontend for Unattended {}

/// Something a [`ScriptedFrontend`] observed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    /// A progress callback.
    Progress {
        /// Source name.
        source: Option<String>,
        /// Target name.
        target: Option<String>,
        /// Percent done.
        percent: i32,
    },
    /// A log callback.
    Log {
        /// `MSGTYPE_*`.
        kind: i32,
        /// Text.
        message: String,
    },
    /// A request callback.
    Request(Request),
    /// An existing-target prompt.
    Conflict {
        /// Source path.
        source: String,
        /// Target path.
        target: String,
        /// Whether Resume was offered.
        resume: bool,
    },
    /// An error prompt.
    Error(String),
    /// A master-password prompt.
    MasterPassword,
    /// A host warning.
    Warning(String),
}

#[derive(Debug, Default)]
struct Script {
    progress: VecDeque<Flow>,
    requests: VecDeque<Option<String>>,
    conflicts: VecDeque<Decision>,
    errors: VecDeque<ErrorAction>,
    master_password: VecDeque<bool>,
    events: Vec<Event>,
}

/// A [`Frontend`] answering from queues and recording every [`Event`].
///
/// Empty queues fall back to the [`Unattended`] answers.
#[derive(Debug, Default)]
pub struct ScriptedFrontend {
    script: Mutex<Script>,
}

impl ScriptedFrontend {
    /// Creates a frontend with empty queues.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn with<R>(&self, f: impl FnOnce(&mut Script) -> R) -> R {
        f(&mut self
            .script
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()))
    }

    /// Queues a progress answer.
    pub fn push_progress(&self, flow: Flow) -> &Self {
        self.with(|s| s.progress.push_back(flow));
        self
    }

    /// Queues a request answer.
    pub fn push_request(&self, answer: Option<&str>) -> &Self {
        self.with(|s| s.requests.push_back(answer.map(str::to_owned)));
        self
    }

    /// Queues a conflict decision.
    pub fn push_conflict(&self, decision: Decision) -> &Self {
        self.with(|s| s.conflicts.push_back(decision));
        self
    }

    /// Queues an error answer.
    pub fn push_error(&self, action: ErrorAction) -> &Self {
        self.with(|s| s.errors.push_back(action));
        self
    }

    /// Queues a master-password answer.
    pub fn push_master_password(&self, ok: bool) -> &Self {
        self.with(|s| s.master_password.push_back(ok));
        self
    }

    /// Takes the recorded events.
    pub fn take_events(&self) -> Vec<Event> {
        self.with(|s| std::mem::take(&mut s.events))
    }
}

impl Frontend for ScriptedFrontend {
    fn progress(&self, source: Option<&str>, target: Option<&str>, percent: i32) -> Flow {
        self.with(|s| {
            s.events.push(Event::Progress {
                source: source.map(str::to_owned),
                target: target.map(str::to_owned),
                percent,
            });
            s.progress.pop_front().unwrap_or_default()
        })
    }

    fn log(&self, kind: i32, message: &str) {
        self.with(|s| {
            s.events.push(Event::Log {
                kind,
                message: message.to_owned(),
            });
        });
    }

    fn request(&self, request: &Request) -> Option<String> {
        self.with(|s| {
            s.events.push(Event::Request(request.clone()));
            s.requests.pop_front().flatten()
        })
    }

    fn conflict(&self, source: &str, target: &str, resume: bool) -> Decision {
        self.with(|s| {
            s.events.push(Event::Conflict {
                source: source.to_owned(),
                target: target.to_owned(),
                resume,
            });
            s.conflicts.pop_front().unwrap_or(Decision::Skip)
        })
    }

    fn error(&self, message: &str, _choices: &[ErrorAction]) -> ErrorAction {
        self.with(|s| {
            s.events.push(Event::Error(message.to_owned()));
            s.errors.pop_front().unwrap_or(ErrorAction::Skip)
        })
    }

    fn master_password(&self) -> bool {
        self.with(|s| {
            s.events.push(Event::MasterPassword);
            s.master_password.pop_front().unwrap_or(false)
        })
    }

    fn warning(&self, message: &str) {
        self.with(|s| s.events.push(Event::Warning(message.to_owned())));
    }
}
