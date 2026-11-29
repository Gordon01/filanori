//! Terminal prompts standing in for DC's dialogs.

use std::collections::VecDeque;
use std::io::{BufRead, IsTerminal, Write};
use std::sync::Mutex;

use wfx_host::{Decision, ErrorAction, Flow, Frontend, Request};

use crate::args::{Args, OnError};

/// A [`Frontend`] that answers from `--answer` first, then prompts on a TTY.
pub struct Terminal {
    answers: Mutex<VecDeque<String>>,
    interactive: bool,
    on_error: OnError,
    master_password: bool,
    verbose: bool,
}

impl Terminal {
    /// A frontend configured by `args`; prompts only if stdin is a terminal.
    pub fn new(args: &Args) -> Self {
        Self {
            answers: Mutex::new(args.answers.iter().cloned().collect()),
            interactive: std::io::stdin().is_terminal(),
            on_error: args.on_error,
            master_password: args.master_password,
            verbose: args.verbose,
        }
    }

    /// Prints `prompt` and reads one line, or `None` if not interactive or at EOF.
    fn ask(&self, prompt: &str) -> Option<String> {
        if !self.interactive {
            return None;
        }
        eprint!("{prompt}");
        std::io::stderr().flush().ok()?;
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).ok()?;
        (!line.is_empty()).then(|| line.trim_end_matches(['\r', '\n']).to_owned())
    }
}

impl Frontend for Terminal {
    fn progress(&self, source: Option<&str>, target: Option<&str>, percent: i32) -> Flow {
        if self.verbose {
            eprintln!(
                "progress {percent:>3}% {} -> {}",
                source.unwrap_or("-"),
                target.unwrap_or("-")
            );
        }
        Flow::Continue
    }

    fn log(&self, kind: i32, message: &str) {
        eprintln!("log[{kind}] {message}");
    }

    fn request(&self, request: &Request) -> Option<String> {
        if let Some(answer) = self.answers.lock().ok()?.pop_front() {
            return Some(answer);
        }
        if request.is_message() {
            let answer = self.ask(&format!("{}: {} [y/N] ", request.title, request.text))?;
            return answer
                .eq_ignore_ascii_case("y")
                .then(|| request.default.clone());
        }
        let shown = if request.masked {
            ""
        } else {
            request.default.as_str()
        };
        let answer = self.ask(&format!("{}: {} [{shown}] ", request.title, request.text))?;
        Some(if answer.is_empty() {
            request.default.clone()
        } else {
            answer
        })
    }

    fn conflict(&self, source: &str, target: &str, resume: bool) -> Decision {
        let resume_hint = if resume { "[r]esume " } else { "" };
        let prompt = format!(
            "{target} exists (from {source}): [o]verwrite [s]kip {resume_hint}overwrite [a]ll skip a[l]l [c]ancel? "
        );
        match self.ask(&prompt).as_deref() {
            Some("o") => Decision::Overwrite,
            Some("r") if resume => Decision::Resume,
            Some("a") => Decision::OverwriteAll,
            Some("l") => Decision::SkipAll,
            Some("c") => Decision::Abort,
            _ => Decision::Skip,
        }
    }

    fn error(&self, message: &str, choices: &[ErrorAction]) -> ErrorAction {
        eprintln!("error: {message}");
        let fallback = self.on_error.into();
        let action = match self.ask("[r]etry [s]kip skip [a]ll [c]ancel? ").as_deref() {
            Some("r") => ErrorAction::Retry,
            Some("s") => ErrorAction::Skip,
            Some("a") => ErrorAction::SkipAll,
            Some("c") => ErrorAction::Abort,
            _ => fallback,
        };
        if choices.contains(&action) {
            action
        } else {
            fallback
        }
    }

    fn master_password(&self) -> bool {
        self.master_password
    }

    fn warning(&self, message: &str) {
        eprintln!("warning: {message}");
    }
}
