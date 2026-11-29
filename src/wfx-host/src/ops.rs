//! Listing, lookup, and in-place operations of a [`FileSource`].

use wfx::abi::{
    FILE_ATTRIBUTE_UNIX_MODE, FS_EXEC_ERROR, FS_EXEC_OK, FS_EXEC_SYMLINK, FS_EXEC_YOURSELF,
    FS_FILE_OK, FS_STATUS_OP_ATTRIB, FS_STATUS_OP_CALCSIZE, FS_STATUS_OP_DELETE, FS_STATUS_OP_EXEC,
    FS_STATUS_OP_LIST, FindData,
};

use crate::error::OpError;
use crate::file::File;
use crate::frontend::ErrorAction;
use crate::host::{FileSource, Operation};
use crate::module::WFX_SUCCESS;
use wfx::abi::{FileTime, S_IFDIR, S_IFMT};

/// Files selected in one directory (DC's `TFiles`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Files {
    /// Common parent directory with a trailing `/`.
    pub path: String,
    /// Selected files.
    pub files: Vec<File>,
}

impl Files {
    /// A selection of `files` in `path`.
    #[must_use]
    pub fn new(path: &str, files: Vec<File>) -> Self {
        Self {
            path: include_trailing(path),
            files,
        }
    }

    /// A selection of `files` in their common directory, taken from the first file.
    ///
    /// # Errors
    /// [`OpError::MixedParents`] if the files are in different directories.
    pub fn from_files(files: Vec<File>) -> Result<Self, OpError> {
        let parent = files.first().map(|f| f.path.clone()).unwrap_or_default();
        if files.iter().any(|f| f.path != parent) {
            return Err(OpError::MixedParents);
        }
        Ok(Self::new(&parent, files))
    }
}

/// Totals from [`FileSource::statistics`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Statistics {
    /// Regular files.
    pub files: u64,
    /// Directories.
    pub directories: u64,
    /// Links that are not directories.
    pub links: u64,
    /// Sum of file sizes.
    pub size: i64,
}

/// Outcome of [`FileSource::execute`] (FR-024).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Execution {
    /// `FS_EXEC_OK`.
    Success,
    /// `FS_EXEC_ERROR`.
    Error,
    /// `FS_EXEC_YOURSELF`: the host should open the file itself.
    Yourself,
    /// `FS_EXEC_SYMLINK`: navigate to the rewritten name.
    Symlink(String),
    /// Any other result, including a missing export.
    Unknown(i32),
}

/// New attribute values for [`FileSource::set_properties`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Attributes {
    /// Applied with `FsSetAttrW`.
    Ntfs(u32),
    /// Applied by executing `chmod <octal>`.
    Unix(u32),
}

impl Attributes {
    fn value(self) -> u32 {
        match self {
            Self::Ntfs(value) | Self::Unix(value) => value,
        }
    }
}

/// Properties to set; `None` leaves a property alone (FR-025).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NewProperties {
    /// New name (`FsRenMovFileW` with move, no overwrite).
    pub name: Option<String>,
    /// New attributes.
    pub attributes: Option<Attributes>,
    /// New modification FILETIME.
    pub modification: Option<FileTime>,
    /// New creation FILETIME.
    pub creation: Option<FileTime>,
    /// New last-access FILETIME.
    pub access: Option<FileTime>,
}

pub(crate) enum Step {
    Next,
    Stop,
}

/// Like DC's `IncludeTrailingPathDelimiter`.
pub(crate) fn include_trailing(path: &str) -> String {
    if path.ends_with('/') {
        path.to_owned()
    } else {
        format!("{path}/")
    }
}

/// Like DC's `ExcludeBackPathDelimiter`: keeps a lone `/`.
fn exclude_trailing(path: &str) -> &str {
    match path.strip_suffix('/') {
        Some(rest) if !rest.is_empty() => rest,
        _ => path,
    }
}

/// `ExtractFilePath`/`ExtractFileName`: splits after the last `/`.
pub(crate) fn split_path(path: &str) -> (&str, &str) {
    path.rfind('/').map_or(("", path), |i| path.split_at(i + 1))
}

/// DC's `GetParentDir`: the parent with a trailing `/`, or empty.
fn parent_dir(path: &str) -> &str {
    let path = path.strip_suffix('/').unwrap_or(path);
    path[..path.len().saturating_sub(1)]
        .rfind('/')
        .map_or("", |i| &path[..=i])
}

fn name_of(data: &FindData) -> String {
    data.name()
}

fn is_dots(name: &str) -> bool {
    name == "." || name == ".."
}

impl FileSource {
    /// Enumerates `path`, calling `each` per record until it stops or fails.
    ///
    /// DC closes some enumerations in `finally` blocks only; on errors the
    /// handle is closed only when `close_on_error` is set.
    pub(crate) fn scan(
        &self,
        path: &str,
        close_on_error: bool,
        mut each: impl FnMut(&FindData) -> Result<Step, OpError>,
    ) -> Result<(), OpError> {
        let Some((handle, mut data)) = self.module.find_first(path) else {
            return Ok(());
        };
        let result = loop {
            match each(&data) {
                Err(error) => break Err(error),
                Ok(Step::Stop) => break Ok(()),
                Ok(Step::Next) => {}
            }
            match self.module.find_next(&handle) {
                Some(next) => data = next,
                None => break Ok(()),
            }
        };
        if result.is_ok() || close_on_error {
            self.module.find_close(handle);
        }
        result
    }

    /// DC's list operation (FR-010): LIST status, `.` skipped, `..` added if missing.
    ///
    /// # Errors
    /// [`OpError::Aborted`] if a progress callback stopped the listing.
    pub fn list(&self, path: &str) -> Result<Vec<File>, OpError> {
        let current = exclude_trailing(path).to_owned();
        let dir = include_trailing(path);
        let op = self.begin(&current, FS_STATUS_OP_LIST, true);
        let mut files = Vec::new();
        let mut up = false;
        let result = self.scan(&current, true, |data| {
            op.check()?;
            let name = name_of(data);
            if name != "." {
                up |= name == "..";
                files.push(File::from_find_data(&dir, data));
            }
            Ok(Step::Next)
        });
        if !up {
            let mut parent = File::directory(&dir, "..");
            parent.attributes = FILE_ATTRIBUTE_UNIX_MODE;
            parent.mode = Some(S_IFDIR | 0o755);
            files.insert(0, parent);
        }
        result.map(|()| files)
    }

    /// `FileSystemEntryExists` (FR-012).
    #[must_use]
    pub fn exists(&self, path: &str, need_dir: bool, need_file: bool) -> bool {
        let _binding = self.activate();
        if !(need_dir || need_file) || path.is_empty() {
            return false;
        }
        if path == "/" {
            return need_dir;
        }
        let mut exists = false;
        if need_dir && let Some((handle, _)) = self.module.find_first(path) {
            self.module.find_close(handle);
            exists = true;
        }
        if !exists && let Some(file) = self.lookup(path) {
            if need_dir {
                exists = file.is_directory();
            }
            if !exists && need_file {
                exists = !file.is_directory();
            }
        }
        exists
    }

    /// `getFile` from `FileSystemEntryExists`.
    fn lookup(&self, path: &str) -> Option<File> {
        let parent = parent_dir(path);
        let name = split_path(path.strip_suffix('/').unwrap_or(path)).1;
        let mut found = None;
        let _ = self.scan(parent, true, |data| {
            if name_of(data) != name {
                return Ok(Step::Next);
            }
            found = Some(File::from_find_data(path, data));
            Ok(Step::Stop)
        });
        found
    }

    /// `FillSingleFile`: lists the parent of `full_path` and returns the matching entry.
    #[must_use]
    pub fn fill_single_file(&self, full_path: &str) -> Option<File> {
        let _binding = self.activate();
        self.find_entry(full_path)
    }

    /// [`Self::fill_single_file`] for callers that already hold the operation binding.
    pub(crate) fn find_entry(&self, full_path: &str) -> Option<File> {
        let (dir, name) = split_path(full_path);
        let mut found = None;
        let _ = self.scan(dir, false, |data| {
            if name_of(data) != name {
                return Ok(Step::Next);
            }
            found = Some(File::from_find_data(dir, data));
            Ok(Step::Stop)
        });
        found
    }

    /// The entry at `path` (a trailing `/` is ignored), found via [`Self::fill_single_file`].
    ///
    /// # Errors
    /// [`OpError::NotFound`] if the parent listing has no such entry.
    pub fn stat(&self, path: &str) -> Result<File, OpError> {
        self.fill_single_file(path.trim_end_matches('/'))
            .ok_or_else(|| OpError::NotFound(path.to_owned()))
    }

    /// `FillAndCount` (FR-013): the selection plus every descendant, with counts.
    #[must_use]
    pub fn fill_and_count(&self, files: &Files, count_dirs: bool) -> (Vec<File>, i64, i64) {
        let _binding = self.activate();
        self.fill_and_count_inner(files, count_dirs)
    }

    fn fill_and_count_inner(&self, files: &Files, count_dirs: bool) -> (Vec<File>, i64, i64) {
        let mut all = Vec::new();
        let (mut count, mut size) = (0, 0);
        for file in &files.files {
            all.push(file.clone());
            if file.is_directory() && !file.link_to_directory {
                if count_dirs {
                    count += 1;
                }
                self.fill_rec(
                    &include_trailing(&file.full_path()),
                    count_dirs,
                    &mut all,
                    &mut count,
                    &mut size,
                );
            } else {
                count += 1;
                size += file.size;
            }
        }
        (all, count, size)
    }

    fn fill_rec(
        &self,
        dir: &str,
        count_dirs: bool,
        all: &mut Vec<File>,
        count: &mut i64,
        size: &mut i64,
    ) {
        let _ = self.scan(dir, false, |data| {
            let name = name_of(data);
            if is_dots(&name) {
                return Ok(Step::Next);
            }
            let file = File::from_find_data(dir, data);
            let is_dir = file.is_directory();
            if !is_dir {
                *size += file.size;
                *count += 1;
            } else if count_dirs {
                *count += 1;
            }
            all.push(file);
            if is_dir {
                self.fill_rec(&format!("{dir}{name}/"), count_dirs, all, count, size);
            }
            Ok(Step::Next)
        });
    }

    /// The calc-statistics operation (CALCSIZE status, no progress handlers).
    ///
    /// # Errors
    /// Never in practice; kept for parity with other operations.
    pub fn statistics(&self, files: &Files) -> Result<Statistics, OpError> {
        let op = self.begin(&files.path, FS_STATUS_OP_CALCSIZE, false);
        let mut stats = Statistics::default();
        for file in &files.files {
            self.count(&op, file, &mut stats)?;
        }
        Ok(stats)
    }

    fn count(
        &self,
        op: &Operation<'_>,
        file: &File,
        stats: &mut Statistics,
    ) -> Result<(), OpError> {
        op.check()?;
        if file.is_directory() {
            stats.directories += 1;
            let dir = include_trailing(&file.full_path());
            self.scan(&dir, false, |data| {
                if !is_dots(&name_of(data)) {
                    self.count(op, &File::from_find_data(&dir, data), stats)?;
                }
                Ok(Step::Next)
            })?;
        } else if file.is_link() {
            stats.links += 1;
        } else {
            stats.files += 1;
            stats.size += file.size;
        }
        Ok(())
    }

    /// Asks about a failed item; returns whether to retry.
    fn retry_or_skip(&self, message: &str, skip_all: &mut bool) -> Result<bool, OpError> {
        if *skip_all {
            self.frontend().warning(message);
            return Ok(false);
        }
        let choices = [
            ErrorAction::Retry,
            ErrorAction::Skip,
            ErrorAction::SkipAll,
            ErrorAction::Abort,
        ];
        match self.frontend().error(message, &choices) {
            ErrorAction::Retry => Ok(true),
            ErrorAction::Skip => Ok(false),
            ErrorAction::SkipAll => {
                *skip_all = true;
                Ok(false)
            }
            ErrorAction::Abort => Err(OpError::Aborted),
        }
    }

    /// The delete operation (FR-022): `FillAndCount`, then items in reverse order.
    ///
    /// Read-only prompts are not modeled.
    ///
    /// # Errors
    /// [`OpError::Aborted`] if the user aborts an error prompt.
    pub fn delete(&self, files: &Files) -> Result<(), OpError> {
        let op = self.begin(&files.path, FS_STATUS_OP_DELETE, false);
        let (all, _, _) = self.fill_and_count_inner(files, true);
        let mut skip_all = self.config().skip_errors;
        for file in all.iter().rev() {
            let path = file.full_path();
            loop {
                let deleted = if file.is_directory() {
                    self.module.remove_dir(&path)
                } else {
                    self.module.delete_file(&path)
                };
                if deleted
                    || !self.retry_or_skip(&format!("Cannot delete {path}"), &mut skip_all)?
                {
                    break;
                }
            }
            op.check()?;
        }
        Ok(())
    }

    /// The execute operation: `quote ` verbs run on `current_path`, others on `path`.
    #[must_use]
    pub fn execute(&self, current_path: &str, path: &str, verb: &str) -> Execution {
        let _op = self.begin(current_path, FS_STATUS_OP_EXEC, false);
        let remote = if verb.starts_with("quote ") {
            current_path
        } else {
            path
        };
        match self.module.execute(remote, verb) {
            (FS_EXEC_OK, _) => Execution::Success,
            (FS_EXEC_ERROR, _) => Execution::Error,
            (FS_EXEC_YOURSELF, _) => Execution::Yourself,
            (FS_EXEC_SYMLINK, name) => Execution::Symlink(name),
            (other, _) => Execution::Unknown(other),
        }
    }

    /// [`Self::execute`] with the parent of `path` as the current directory (`/` if none).
    #[must_use]
    pub fn execute_at(&self, path: &str, verb: &str) -> Execution {
        let current = match split_path(path).0 {
            "" => "/",
            dir => dir,
        };
        self.execute(current, path, verb)
    }

    /// `CreateDirectory`: `WfxMkDir(ExtractFilePath(path), path)`.
    #[must_use]
    pub fn create_directory(&self, path: &str) -> bool {
        let _binding = self.activate();
        self.module.mkdir(split_path(path).0, path) == WFX_SUCCESS
    }

    /// `GetLocalName`: the local path behind a remote one, if any.
    #[must_use]
    pub fn local_name(&self, path: &str) -> Option<String> {
        let _binding = self.activate();
        self.module.local_name(path)
    }

    /// The set-property operation (FR-025): applies changed properties in DC's order.
    ///
    /// Renaming does not update the path used for later properties, as in DC.
    ///
    /// # Errors
    /// [`OpError::Aborted`] if the user aborts an error prompt.
    pub fn set_properties(
        &self,
        files: &Files,
        recursive: bool,
        new: &NewProperties,
    ) -> Result<(), OpError> {
        let op = self.begin(&files.path, FS_STATUS_OP_ATTRIB, false);
        let all = if recursive {
            self.fill_and_count_inner(files, true).0
        } else {
            files.files.clone()
        };
        let mut skip_all = self.config().skip_errors;
        for file in &all {
            for property in 0..5 {
                while let Some(false) = self.set_property(file, new, property) {
                    let message = format!("Cannot set property of {}", file.full_path());
                    if !self.retry_or_skip(&message, &mut skip_all)? {
                        break;
                    }
                }
            }
            op.check()?;
        }
        Ok(())
    }

    /// Applies one property; `None` when unchanged or not requested.
    fn set_property(&self, file: &File, new: &NewProperties, property: usize) -> Option<bool> {
        let path = file.full_path();
        let time = |value: Option<FileTime>, current: Option<FileTime>| {
            value.filter(|&v| Some(v) != current)
        };
        Some(match property {
            0 => {
                let name = new.name.as_ref().filter(|&n| *n != file.name)?;
                let mut info = file.remote_info();
                let target = format!("{}{name}", file.path);
                self.module
                    .ren_mov_file(&path, &target, true, false, &mut info)
                    == FS_FILE_OK
            }
            1 => match new
                .attributes
                .filter(|a| a.value() != file.attribute_value())?
            {
                Attributes::Ntfs(value) => self.module.set_attr(&path, value as i32),
                Attributes::Unix(value) => {
                    let verb = format!("chmod {:o}", value & !S_IFMT);
                    self.module.execute(&path, &verb).0 == FS_EXEC_OK
                }
            },
            2 => {
                let value = time(new.modification, file.modification)?;
                self.module.set_time(&path, None, None, Some(value))
            }
            3 => {
                let value = time(new.creation, file.creation)?;
                self.module.set_time(&path, Some(value), None, None)
            }
            _ => {
                let value = time(new.access, file.access)?;
                self.module.set_time(&path, None, Some(value), None)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_helpers_match_dc() {
        assert_eq!(exclude_trailing("/a/"), "/a");
        assert_eq!(exclude_trailing("/"), "/");
        assert_eq!(split_path("/a/b"), ("/a/", "b"));
        assert_eq!(parent_dir("/a/b/"), "/a/");
        assert_eq!(parent_dir("/a"), "/");
        assert_eq!(parent_dir("a"), "");
        assert_eq!(include_trailing("/a"), "/a/");
    }
}
