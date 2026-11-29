//! Copy-in, copy-out, copy, and move (FR-014..FR-017): DC's tree builders and
//! `TWfxPluginOperationHelper`.

use std::path::Path;

use wfx::abi::{
    FS_COPYFLAGS_MOVE, FS_COPYFLAGS_OVERWRITE, FS_COPYFLAGS_RESUME, FS_FILE_EXISTS,
    FS_FILE_EXISTSRESUMEALLOWED, FS_FILE_OK, FS_FILE_USERABORT, FS_STATUS_OP_GET_MULTI,
    FS_STATUS_OP_GET_MULTI_THREAD, FS_STATUS_OP_GET_SINGLE, FS_STATUS_OP_PUT_MULTI,
    FS_STATUS_OP_PUT_MULTI_THREAD, FS_STATUS_OP_PUT_SINGLE, FS_STATUS_OP_RENMOV_MULTI,
    FS_STATUS_OP_RENMOV_SINGLE,
};

use crate::error::OpError;
use crate::file::File;
use crate::frontend::{Decision, ErrorAction};
use crate::host::{FileSource, Operation};
use crate::module::WFX_ERROR;
use crate::ops::{Files, Step, include_trailing, split_path};

/// What to do when a target exists (`TFileSourceOperationOptionFileExists`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Exists {
    /// Ask the frontend.
    #[default]
    Ask,
    /// Pass `FS_COPYFLAGS_OVERWRITE` up front.
    Overwrite,
    /// Skip existing targets.
    Skip,
}

/// Transfer settings.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TransferOptions {
    /// Existing-target policy.
    pub exists: Exists,
    /// Runs as a background operation (`*_MULTI_THREAD` status for get/put).
    pub background: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    CopyIn,
    CopyOut,
    Copy,
    Move,
}

#[derive(Debug)]
enum Node {
    File(File),
    Directory(File, Vec<Node>),
    /// A link; copy-in keeps the followed target as its only child.
    Link(File, Option<Box<Node>>),
}

impl Node {
    fn file(&self) -> &File {
        match self {
            Self::File(file) | Self::Directory(file, _) | Self::Link(file, _) => file,
        }
    }
}

/// `ReplaceInvalidChars` for local names.
fn replace_invalid(name: &str) -> String {
    name.replace(['/', '\0'], "_")
}

/// Creates a local [`File`] like `TFileSystemFileSource.CreateFileFromFile` (no link following).
///
/// # Errors
/// If the path has no file name, is not UTF-8, or cannot be `lstat`ed.
pub fn local_file(path: &Path) -> std::io::Result<File> {
    let text = path
        .to_str()
        .ok_or_else(|| std::io::Error::other("path is not UTF-8"))?;
    let (dir, name) = split_path(text.strip_suffix('/').unwrap_or(text));
    if name.is_empty() {
        return Err(std::io::Error::other("path has no file name"));
    }
    let dir = if dir.is_empty() { "./" } else { dir };
    Ok(File::local(dir, name, &std::fs::symlink_metadata(path)?))
}

/// `mbReadAllLinks`: the final, absolute target of a symlink chain.
fn resolve_link(path: &str) -> Option<String> {
    std::fs::canonicalize(path)
        .ok()?
        .to_str()
        .map(str::to_owned)
}

struct Helper<'a> {
    source: &'a FileSource,
    op: Operation<'a>,
    mode: Mode,
    exists: Exists,
}

impl FileSource {
    /// Copies local `files` into the remote directory `target` with `FsPutFileW`.
    ///
    /// Returns the last failing `FS_FILE_*`/`WFX_*` result, or `FS_FILE_OK`.
    ///
    /// # Errors
    /// [`OpError::Aborted`] when the user or plugin aborts, or [`OpError::LocalIo`]
    /// when a local upload entry cannot be enumerated or read.
    pub fn copy_in(
        &self,
        files: &Files,
        target: &str,
        options: TransferOptions,
    ) -> Result<i32, OpError> {
        let status = if options.background {
            FS_STATUS_OP_PUT_MULTI_THREAD
        } else if files.files.len() > 1 {
            FS_STATUS_OP_PUT_MULTI
        } else {
            FS_STATUS_OP_PUT_SINGLE
        };
        let target = include_trailing(target);
        let op = self.begin(&target, status, true);
        let mut tree = Vec::new();
        for file in &files.files {
            add_local(&op, file.clone(), &mut tree)?;
        }
        Helper::new(self, op, Mode::CopyIn, options.exists).process(&tree, &target)
    }

    /// Copies remote `files` into the local directory `target` with `FsGetFileW`.
    ///
    /// # Errors
    /// [`OpError::Aborted`] when the user or plugin aborts.
    pub fn copy_out(
        &self,
        files: &Files,
        target: &str,
        options: TransferOptions,
    ) -> Result<i32, OpError> {
        let status = if options.background {
            FS_STATUS_OP_GET_MULTI_THREAD
        } else if files.files.len() > 1 {
            FS_STATUS_OP_GET_MULTI
        } else {
            FS_STATUS_OP_GET_SINGLE
        };
        self.transfer(files, target, options, Mode::CopyOut, status)
    }

    /// Copies within the plugin with `FsRenMovFileW(move=false)`.
    ///
    /// # Errors
    /// [`OpError::Aborted`] when the user or plugin aborts.
    pub fn copy(
        &self,
        files: &Files,
        target: &str,
        options: TransferOptions,
    ) -> Result<i32, OpError> {
        self.transfer(files, target, options, Mode::Copy, renmov_status(files))
    }

    /// Moves within the plugin with `FsRenMovFileW(move=true)`; links are not followed.
    ///
    /// # Errors
    /// [`OpError::Aborted`] when the user or plugin aborts.
    pub fn move_files(
        &self,
        files: &Files,
        target: &str,
        options: TransferOptions,
    ) -> Result<i32, OpError> {
        self.transfer(files, target, options, Mode::Move, renmov_status(files))
    }

    fn transfer(
        &self,
        files: &Files,
        target: &str,
        options: TransferOptions,
        mode: Mode,
        status: i32,
    ) -> Result<i32, OpError> {
        let op = self.begin(&files.path, status, true);
        let mut tree = Vec::new();
        for file in &files.files {
            self.add_remote(&op, file.clone(), mode != Mode::Move, &mut tree)?;
        }
        Helper::new(self, op, mode, options.exists).process(&tree, &include_trailing(target))
    }

    /// `TFileSourceTreeBuilder.AddItem` with `TWfxTreeBuilder` link handling.
    fn add_remote(
        &self,
        op: &Operation<'_>,
        file: File,
        follow: bool,
        out: &mut Vec<Node>,
    ) -> Result<(), OpError> {
        let file = if file.is_link() {
            if !follow {
                out.push(Node::Link(file, None));
                return Ok(());
            }
            file.link_target()
        } else {
            file
        };
        if file.is_directory() {
            let dir = include_trailing(&file.full_path());
            let mut children = Vec::new();
            self.scan(&dir, false, |data| {
                let name = data.name();
                if name != "." && name != ".." {
                    self.add_remote(op, File::from_find_data(&dir, data), follow, &mut children)?;
                }
                Ok(Step::Next)
            })?;
            out.push(Node::Directory(file, children));
        } else {
            out.push(Node::File(file));
            op.check()?;
        }
        Ok(())
    }
}

fn renmov_status(files: &Files) -> i32 {
    if files.files.len() > 1 {
        FS_STATUS_OP_RENMOV_MULTI
    } else {
        FS_STATUS_OP_RENMOV_SINGLE
    }
}

/// `TFileSystemTreeBuilder.AddItem` following links.
fn add_local(op: &Operation<'_>, file: File, out: &mut Vec<Node>) -> Result<(), OpError> {
    if file.is_link() {
        let path = file.full_path();
        let target = resolve_link(&path).filter(|target| {
            !(std::fs::metadata(&path).is_ok_and(|m| m.is_dir())
                && (path == *target || path.starts_with(&include_trailing(target))))
        });
        let target = target.and_then(|t| local_file(Path::new(&t)).ok());
        let child = match target {
            Some(target) => {
                let mut nodes = Vec::new();
                add_local(op, target, &mut nodes)?;
                nodes.pop().map(Box::new)
            }
            None => None,
        };
        out.push(Node::Link(file, child));
    } else if file.is_directory() {
        let dir = include_trailing(&file.full_path());
        let mut entries: Vec<_> = std::fs::read_dir(&dir)
            .map_err(|error| local_io_error(&dir, error))?
            .map(|entry| entry.map_err(|error| local_io_error(&dir, error)))
            .collect::<Result<_, _>>()?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        let mut children = Vec::new();
        for entry in entries {
            let path = entry.path();
            let child = local_entry(&path)?;
            add_local(op, child, &mut children)?;
        }
        out.push(Node::Directory(file, children));
    } else {
        out.push(Node::File(file));
        op.check()?;
    }
    Ok(())
}

fn local_io_error(path: impl AsRef<Path>, error: std::io::Error) -> OpError {
    OpError::LocalIo(format!("{}: {error}", path.as_ref().display()))
}

fn local_entry(path: &Path) -> Result<File, OpError> {
    local_file(path).map_err(|error| local_io_error(path, error))
}

impl<'a> Helper<'a> {
    fn new(source: &'a FileSource, op: Operation<'a>, mode: Mode, exists: Exists) -> Self {
        Self {
            source,
            op,
            mode,
            exists,
        }
    }

    fn process(mut self, tree: &[Node], target: &str) -> Result<i32, OpError> {
        self.process_node(tree, target)
    }

    fn process_node(&mut self, nodes: &[Node], target_dir: &str) -> Result<i32, OpError> {
        let mut result = FS_FILE_OK;
        for node in nodes {
            let file = node.file();
            let name = if self.mode == Mode::CopyOut {
                replace_invalid(&file.name)
            } else {
                file.name.clone()
            };
            let target = format!("{target_dir}{name}");
            let processed = match node {
                Node::Link(_, child) => self.process_link(node, child.as_deref(), &target)?,
                Node::Directory(..) => self.process_directory(node, &target)?,
                Node::File(_) => self.process_file(file, &target)?,
            };
            if processed != FS_FILE_OK {
                result = processed;
            }
            if processed == FS_FILE_USERABORT {
                return Err(OpError::Aborted);
            }
            if processed == FS_FILE_OK {
                self.copy_properties(file, &target);
            } else {
                self.show_error(&format!(
                    "{} -> {target} - error {processed}",
                    file.full_path()
                ))?;
            }
            self.op.check()?;
        }
        Ok(result)
    }

    fn process_directory(&mut self, node: &Node, target: &str) -> Result<i32, OpError> {
        let Node::Directory(file, children) = node else {
            return self.process_file(node.file(), target);
        };
        let mut result = if self.mode == Mode::CopyOut {
            if std::fs::create_dir_all(target).is_ok() {
                FS_FILE_OK
            } else {
                WFX_ERROR
            }
        } else {
            self.source.module.mkdir("", target)
        };
        if result == FS_FILE_OK {
            result = self.process_node(children, &include_trailing(target))?;
        } else {
            self.show_error(&format!("Cannot create directory {target}"))?;
        }
        if result == FS_FILE_OK && self.mode == Mode::Move {
            self.source.module.remove_dir(&file.full_path());
        }
        Ok(result)
    }

    fn process_link(
        &mut self,
        node: &Node,
        child: Option<&Node>,
        target: &str,
    ) -> Result<i32, OpError> {
        if self.mode == Mode::Move {
            return self.process_file(node.file(), target);
        }
        // DC leaves the result undefined for unresolved links; treat them as done.
        match child {
            Some(child @ Node::Directory(..)) => self.process_directory(child, target),
            Some(child) => self.process_file(child.file(), target),
            None => Ok(FS_FILE_OK),
        }
    }

    fn copy_move(
        &self,
        source: &str,
        target: &str,
        flags: i32,
        info: &mut wfx::abi::RemoteInfo,
    ) -> i32 {
        let module = &self.source.module;
        match self.mode {
            Mode::Copy | Mode::Move => module.ren_mov_file(
                source,
                target,
                flags & FS_COPYFLAGS_MOVE != 0,
                flags & FS_COPYFLAGS_OVERWRITE != 0,
                info,
            ),
            Mode::CopyIn => module.put_file(source, target, flags),
            Mode::CopyOut => module.get_file(source, target, flags, info),
        }
    }

    fn process_file(&mut self, file: &File, target: &str) -> Result<i32, OpError> {
        let mut info = file.remote_info();
        let mut flags = 0;
        if self.mode == Mode::Move {
            flags += FS_COPYFLAGS_MOVE;
        }
        if self.exists == Exists::Overwrite {
            flags += FS_COPYFLAGS_OVERWRITE;
        }
        let source = file.full_path();
        let mut result = self.copy_move(&source, target, flags, &mut info);
        if matches!(result, FS_FILE_EXISTS | FS_FILE_EXISTSRESUMEALLOWED) {
            match self.file_exists(file, target, result == FS_FILE_EXISTSRESUMEALLOWED)? {
                Choice::Skip => return Ok(FS_FILE_OK),
                // Like DC, this adds the flag even if it was already set.
                Choice::Overwrite => flags += FS_COPYFLAGS_OVERWRITE,
                Choice::Resume => flags += FS_COPYFLAGS_RESUME,
            }
            result = self.copy_move(&source, target, flags, &mut info);
        }
        Ok(result)
    }

    fn file_exists(&mut self, file: &File, target: &str, resume: bool) -> Result<Choice, OpError> {
        match self.exists {
            Exists::Overwrite => return Ok(Choice::Overwrite),
            Exists::Skip => return Ok(Choice::Skip),
            Exists::Ask => {}
        }
        if self.mode != Mode::CopyOut {
            // DC lists the target to describe it in the prompt.
            let _ = self.source.fill_single_file(target);
        }
        Ok(
            match self
                .source
                .frontend()
                .conflict(&file.full_path(), target, resume)
            {
                Decision::Overwrite => Choice::Overwrite,
                Decision::Skip => Choice::Skip,
                Decision::Resume => Choice::Resume,
                Decision::OverwriteAll => {
                    self.exists = Exists::Overwrite;
                    Choice::Overwrite
                }
                Decision::SkipAll => {
                    self.exists = Exists::Skip;
                    Choice::Skip
                }
                Decision::Abort => return Err(OpError::Aborted),
            },
        )
    }

    fn copy_properties(&self, file: &File, target: &str) {
        if !self.source.config().copy_time {
            return;
        }
        if self.mode == Mode::CopyOut {
            if let Some(time) = file.modification.and_then(|time| time.to_system_time())
                && let Ok(handle) = std::fs::File::open(target)
            {
                let _ = handle.set_modified(time);
            }
        } else {
            self.source
                .module
                .set_time(target, None, None, Some(file.modification_or_unknown()));
        }
    }

    fn show_error(&self, message: &str) -> Result<(), OpError> {
        let frontend = self.source.frontend();
        if self.source.config().skip_errors {
            frontend.warning(message);
        } else if frontend.error(message, &[ErrorAction::Skip, ErrorAction::Abort])
            == ErrorAction::Abort
        {
            return Err(OpError::Aborted);
        }
        Ok(())
    }
}

enum Choice {
    Overwrite,
    Skip,
    Resume,
}

#[cfg(test)]
mod tests {
    use super::{local_entry, replace_invalid};
    use std::path::Path;

    #[cfg(unix)]
    use std::ffi::OsStr;
    #[cfg(unix)]
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn replaces_invalid_local_characters() {
        assert_eq!(replace_invalid("a/b"), "a_b");
    }

    #[cfg(unix)]
    #[test]
    fn reports_non_utf8_local_entry_paths() {
        let path = Path::new(OsStr::from_bytes(b"/tmp/\xff"));
        assert!(matches!(
            local_entry(path),
            Err(crate::OpError::LocalIo(message)) if message.contains("not UTF-8")
        ));
    }
}
