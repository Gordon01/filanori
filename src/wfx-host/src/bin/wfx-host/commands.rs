//! Subcommand dispatch.

use std::num::ParseIntError;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::bail;
use wfx::abi::FS_FILE_OK;
use wfx_host::{Attributes, Execution, File, FileSource, Files, Host, NewProperties, local_file};

use crate::args::{Args, Command};
use crate::terminal::Terminal;

/// Opens the plugin and runs the subcommand; failure exits with `ExitCode::FAILURE`.
pub fn run(args: Args) -> anyhow::Result<ExitCode> {
    let host = Host::new(args.config(), Arc::new(Terminal::new(&args)));
    // SAFETY: the user chose a library expected to follow the WFX ABI.
    let source = unsafe { host.open(&args.plugin) }?;
    let options = args.transfer_options();
    let ok = match args.command {
        Command::Info => {
            println!("root: {}", source.root());
            println!("{:#?}", source.capabilities());
            println!("{:#?}", source.properties());
            true
        }
        Command::Ls { path } => {
            source.list(&path)?.iter().for_each(print_file);
            true
        }
        Command::Stat { path } => {
            println!("{:#?}", source.stat(&path)?);
            true
        }
        Command::Du { paths } => {
            let stats = source.statistics(&selection(&source, &paths)?)?;
            println!(
                "files: {}\ndirectories: {}\nlinks: {}\nsize: {}",
                stats.files, stats.directories, stats.links, stats.size
            );
            true
        }
        Command::Get { remote, local_dir } => {
            let files = selection(&source, &remote)?;
            report(source.copy_out(&files, &local_dir, options)?)
        }
        Command::Put { local, remote_dir } => {
            let files = local_selection(&local)?;
            report(source.copy_in(&files, &remote_dir, options)?)
        }
        Command::Cp {
            sources,
            target_dir,
        } => {
            let files = selection(&source, &sources)?;
            report(source.copy(&files, &target_dir, options)?)
        }
        Command::Mv {
            sources,
            target_dir,
        } => {
            let files = selection(&source, &sources)?;
            report(source.move_files(&files, &target_dir, options)?)
        }
        Command::Rename { path, new_name } => {
            let new = NewProperties {
                name: Some(new_name),
                ..NewProperties::default()
            };
            set_properties(&source, &[path], false, &new)?
        }
        Command::Mkdir { path } => source.create_directory(&path),
        Command::Rm { paths } => {
            source.delete(&selection(&source, &paths)?)?;
            true
        }
        Command::Exec { path, verb } => execute(&source, &path, &verb)?,
        Command::Chmod {
            mode,
            paths,
            recursive,
        } => {
            let mode = u32::from_str_radix(&mode, 8)?;
            set_attributes(&source, &paths, recursive, Attributes::Unix(mode))?
        }
        Command::Attrib {
            attributes,
            paths,
            recursive,
        } => {
            let value = parse_number(&attributes)?;
            set_attributes(&source, &paths, recursive, Attributes::Ntfs(value))?
        }
        Command::Touch { paths } => {
            let new = NewProperties {
                modification: Some(SystemTime::now().into()),
                ..NewProperties::default()
            };
            set_properties(&source, &paths, false, &new)?
        }
        Command::LocalName { path } => {
            let local = source.local_name(&path);
            if let Some(local) = &local {
                println!("{local}");
            }
            local.is_some()
        }
        Command::Disconnect { path } => host.disconnect(source.root(), &path).unwrap_or(false),
    };
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Prints one `ls` line: kind, size, and name.
fn print_file(file: &File) {
    let kind = if file.is_link() {
        'l'
    } else if file.is_directory() {
        'd'
    } else {
        '-'
    };
    println!("{kind} {:>12} {}", file.size, file.name);
}

/// Reports a non-OK transfer result; returns whether it was `FS_FILE_OK`.
fn report(code: i32) -> bool {
    if code != FS_FILE_OK {
        eprintln!("last result: {code}");
    }
    code == FS_FILE_OK
}

/// Runs `verb` on `path`; prints redirections and fails on unknown results.
fn execute(source: &FileSource, path: &str, verb: &str) -> anyhow::Result<bool> {
    Ok(match source.execute_at(path, verb) {
        Execution::Success => true,
        Execution::Error => false,
        Execution::Yourself => {
            println!("yourself");
            true
        }
        Execution::Symlink(target) => {
            println!("symlink: {target}");
            true
        }
        Execution::Unknown(code) => bail!("FsExecuteFileW returned {code}"),
    })
}

/// Parses decimal or `0x`-prefixed hexadecimal attributes.
fn parse_number(text: &str) -> Result<u32, ParseIntError> {
    match text.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16),
        None => text.parse(),
    }
}

fn set_attributes(
    source: &FileSource,
    paths: &[String],
    recursive: bool,
    attributes: Attributes,
) -> anyhow::Result<bool> {
    let new = NewProperties {
        attributes: Some(attributes),
        ..NewProperties::default()
    };
    set_properties(source, paths, recursive, &new)
}

fn set_properties(
    source: &FileSource,
    paths: &[String],
    recursive: bool,
    new: &NewProperties,
) -> anyhow::Result<bool> {
    source.set_properties(&selection(source, paths)?, recursive, new)?;
    Ok(true)
}

/// Remote `paths` as one selection.
fn selection(source: &FileSource, paths: &[String]) -> anyhow::Result<Files> {
    let files = paths
        .iter()
        .map(|path| source.stat(path))
        .collect::<Result<_, _>>()?;
    Ok(Files::from_files(files)?)
}

/// Local `paths`, made absolute, as one selection.
fn local_selection(paths: &[PathBuf]) -> anyhow::Result<Files> {
    let files = paths
        .iter()
        .map(|path| std::path::absolute(path).and_then(|path| local_file(&path)))
        .collect::<std::io::Result<_>>()?;
    Ok(Files::from_files(files)?)
}
