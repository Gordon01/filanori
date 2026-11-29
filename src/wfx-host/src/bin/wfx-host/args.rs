//! Command-line arguments.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};
use wfx_host::{Config, ErrorAction, Exists, TransferOptions};

/// Drive a WFX plugin the way Double Commander does.
#[derive(Parser)]
#[command(version)]
pub struct Args {
    /// Plugin library (.wfx/.so/.dylib).
    pub plugin: PathBuf,
    /// `DefaultIniName` passed to `FsSetDefaultParams`.
    #[arg(long)]
    pub ini: Option<PathBuf>,
    /// Report a configured master password and accept it when asked.
    #[arg(long)]
    pub master_password: bool,
    /// Answer for the next plugin request; repeatable.
    #[arg(long = "answer", value_name = "TEXT")]
    pub answers: Vec<String>,
    /// Existing-target policy for transfers.
    #[arg(long, value_enum, default_value_t = OnExists::Ask)]
    pub exists: OnExists,
    /// Error policy when not prompting interactively.
    #[arg(long, value_enum, default_value_t = OnError::Skip)]
    pub on_error: OnError,
    /// Log errors instead of prompting (DC's "skip file operation errors").
    #[arg(long)]
    pub skip_errors: bool,
    /// Do not copy modification times after transfers.
    #[arg(long)]
    pub no_copy_time: bool,
    /// Print progress callbacks to stderr.
    #[arg(short, long)]
    pub verbose: bool,
    #[command(subcommand)]
    pub command: Command,
}

impl Args {
    /// Host settings selected by the flags.
    pub fn config(&self) -> Config {
        let mut config = Config {
            master_password_set: self.master_password,
            copy_time: !self.no_copy_time,
            skip_errors: self.skip_errors,
            ..Config::default()
        };
        if let Some(ini) = &self.ini {
            config.ini_path.clone_from(ini);
        }
        config
    }

    /// Transfer settings selected by the flags.
    pub fn transfer_options(&self) -> TransferOptions {
        TransferOptions {
            exists: self.exists.into(),
            background: false,
        }
    }
}

/// `--exists` values.
#[derive(Clone, Copy, ValueEnum)]
pub enum OnExists {
    Ask,
    Overwrite,
    Skip,
}

impl From<OnExists> for Exists {
    fn from(value: OnExists) -> Self {
        match value {
            OnExists::Ask => Self::Ask,
            OnExists::Overwrite => Self::Overwrite,
            OnExists::Skip => Self::Skip,
        }
    }
}

/// `--on-error` values.
#[derive(Clone, Copy, ValueEnum)]
pub enum OnError {
    Skip,
    Abort,
}

impl From<OnError> for ErrorAction {
    fn from(value: OnError) -> Self {
        match value {
            OnError::Skip => Self::Skip,
            OnError::Abort => Self::Abort,
        }
    }
}

#[derive(Subcommand)]
pub enum Command {
    /// Show root name, capabilities, and properties.
    Info,
    /// List a remote directory.
    Ls {
        #[arg(default_value = "/")]
        path: String,
    },
    /// Show one remote entry.
    Stat { path: String },
    /// Count files, directories, links, and bytes.
    Du { paths: Vec<String> },
    /// Copy remote files into a local directory.
    Get {
        #[arg(required = true)]
        remote: Vec<String>,
        local_dir: String,
    },
    /// Copy local files into a remote directory.
    Put {
        #[arg(required = true)]
        local: Vec<PathBuf>,
        remote_dir: String,
    },
    /// Copy remote files into another remote directory.
    Cp {
        #[arg(required = true)]
        sources: Vec<String>,
        target_dir: String,
    },
    /// Move remote files into another remote directory.
    Mv {
        #[arg(required = true)]
        sources: Vec<String>,
        target_dir: String,
    },
    /// Rename one remote entry within its directory.
    Rename { path: String, new_name: String },
    /// Create a remote directory.
    Mkdir { path: String },
    /// Delete remote files and directories recursively.
    Rm {
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Run `FsExecuteFileW` with a verb such as `open`, `properties`, or `quote CMD`.
    Exec {
        path: String,
        #[arg(default_value = "open")]
        verb: String,
    },
    /// Set Unix permissions (octal) via the `chmod` verb.
    Chmod {
        mode: String,
        #[arg(required = true)]
        paths: Vec<String>,
        #[arg(short = 'R', long)]
        recursive: bool,
    },
    /// Set Windows attributes via `FsSetAttrW`.
    Attrib {
        attributes: String,
        #[arg(required = true)]
        paths: Vec<String>,
        #[arg(short = 'R', long)]
        recursive: bool,
    },
    /// Set the modification time to now via `FsSetTimeW`.
    Touch {
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Print the local path behind a remote one (`FsGetLocalNameW`).
    LocalName { path: String },
    /// Close a connection (`FsDisconnectW`).
    Disconnect { path: String },
}
