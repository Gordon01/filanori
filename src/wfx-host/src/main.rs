use std::error::Error;
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use wfx::abi::{FS_FILE_OK, MAX_PATH};
use wfx_host::{OnExists, Plugin};

/// Drive a WFX plugin the way Double Commander does.
#[derive(Parser)]
struct Args {
    /// Plugin library (.dylib/.so/.wfx).
    plugin: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List a remote directory.
    Ls {
        #[arg(default_value = "/")]
        path: String,
    },
    /// Download a remote file.
    Get {
        remote: String,
        local: PathBuf,
        #[arg(long)]
        overwrite: bool,
    },
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = Args::parse();
    // SAFETY: the user chose a plugin expected to follow the WFX ABI.
    run(unsafe { Plugin::load(&args.plugin) }?, args.command)
}

fn run(plugin: Plugin, command: Command) -> Result<(), Box<dyn Error>> {
    if let Some(root) = plugin.root_name(MAX_PATH) {
        eprintln!("root: {root}");
    }
    eprintln!("init: {}", plugin.init(0));
    match command {
        Command::Ls { path } => {
            let entries = plugin.list(&path).ok_or("FsFindFirstW failed")?;
            for entry in entries {
                let kind = if entry.is_directory() { 'd' } else { '-' };
                println!("{kind} {:>12} {}", entry.size, entry.name);
            }
            Ok(())
        }
        Command::Get {
            remote,
            local,
            overwrite,
        } => {
            let on_exists = if overwrite {
                OnExists::Overwrite
            } else {
                OnExists::Fail
            };
            match plugin.copy_out(&remote, &local, on_exists) {
                FS_FILE_OK => Ok(()),
                code => Err(format!("FsGetFileW returned {code}").into()),
            }
        }
    }
}
