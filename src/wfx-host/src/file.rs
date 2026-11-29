//! Files decoded from `WIN32_FIND_DATAW` the way DC's `CreateFile` does (FR-011).

use wfx::abi::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_UNIX_MODE, FileTime, FindData, RemoteInfo, S_IFDIR, S_IFLNK, S_IFMT,
};

/// A remote (or, for uploads, local) file: DC's `TFile`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct File {
    /// Parent directory with a trailing `/`.
    pub path: String,
    /// File name.
    pub name: String,
    /// Raw `dwFileAttributes`.
    pub attributes: u32,
    /// Unix mode from `dwReserved0` when [`FILE_ATTRIBUTE_UNIX_MODE`] is set,
    /// with `S_IFDIR` added for plain directories.
    pub mode: Option<u32>,
    /// Signed size; negative means invalid.
    pub size: i64,
    /// Creation time; `None` when zero or unknown.
    pub creation: Option<FileTime>,
    /// Last-access time; `None` when zero or unknown.
    pub access: Option<FileTime>,
    /// Last-write time; `None` when zero or unknown.
    pub modification: Option<FileTime>,
    /// `dwReserved0`, `dwReserved1`.
    pub reserved: [u32; 2],
    /// Alternate (8.3) name.
    pub alternate_name: String,
    /// Whether this is a link to a directory.
    pub link_to_directory: bool,
}

impl File {
    /// Decodes a find record listed under `path` (which ends with `/`).
    #[must_use]
    pub fn from_find_data(path: &str, data: &FindData) -> Self {
        let attributes = data.attributes;
        let reserved = data.reserved;
        let directory_hint = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        let reparse = attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
        let (mode, link_to_directory) = if attributes & FILE_ATTRIBUTE_UNIX_MODE == 0 {
            (None, directory_hint && reparse)
        } else {
            let mut mode = reserved[0];
            let link = (directory_hint || reparse) && mode & S_IFMT == S_IFLNK;
            if directory_hint && mode & S_IFMT != S_IFDIR && !link {
                mode |= S_IFDIR;
            }
            (Some(mode), link)
        };
        let [creation, access, modification] = data.times.map(available);
        Self {
            path: path.to_owned(),
            name: data.name(),
            attributes,
            mode,
            size: data.size() as i64,
            creation,
            access,
            modification,
            reserved,
            alternate_name: data.alternate_name(),
            link_to_directory,
        }
    }

    /// A regular file with NTFS-style attributes, for building selections.
    #[must_use]
    pub fn regular(path: &str, name: &str, size: i64) -> Self {
        Self::new(path, name, FILE_ATTRIBUTE_NORMAL, size)
    }

    /// A directory with NTFS-style attributes, for building selections.
    #[must_use]
    pub fn directory(path: &str, name: &str) -> Self {
        Self::new(path, name, FILE_ATTRIBUTE_DIRECTORY, 0)
    }

    fn new(path: &str, name: &str, attributes: u32, size: i64) -> Self {
        Self {
            path: path.to_owned(),
            name: name.to_owned(),
            attributes,
            mode: None,
            size,
            creation: None,
            access: None,
            modification: None,
            reserved: [0; 2],
            alternate_name: String::new(),
            link_to_directory: false,
        }
    }

    /// A local file for uploads; attributes are the Unix `st_mode`, like DC.
    pub(crate) fn local(path: &str, name: &str, metadata: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        let mode = metadata.mode();
        let mut file = Self::new(path, name, FILE_ATTRIBUTE_UNIX_MODE, metadata.len() as i64);
        file.mode = Some(mode);
        file.modification = metadata.modified().ok().map(FileTime::from);
        file
    }

    /// `path + name`.
    #[must_use]
    pub fn full_path(&self) -> String {
        format!("{}{}", self.path, self.name)
    }

    /// Whether the size is valid (non-negative).
    #[must_use]
    pub fn size_valid(&self) -> bool {
        self.size >= 0
    }

    /// DC's `IsDirectory`: the directory attribute, or `S_IFDIR` for Unix modes.
    #[must_use]
    pub fn is_directory(&self) -> bool {
        match self.mode {
            Some(mode) => mode & S_IFMT == S_IFDIR,
            None => self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0,
        }
    }

    /// DC's `IsLink`: the reparse-point attribute, or `S_IFLNK` for Unix modes.
    #[must_use]
    pub fn is_link(&self) -> bool {
        match self.mode {
            Some(mode) => mode & S_IFMT == S_IFLNK,
            None => self.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0,
        }
    }

    /// DC's `TFile.Attributes`: the Unix mode when present, else the raw attributes.
    #[must_use]
    pub fn attribute_value(&self) -> u32 {
        self.mode.unwrap_or(self.attributes)
    }

    /// DC's `AddLinkTarget`: strips the link bit; links to directories become directories.
    pub(crate) fn link_target(&self) -> Self {
        let mut file = self.clone();
        match file.mode.as_mut() {
            None => {
                file.attributes &= !FILE_ATTRIBUTE_REPARSE_POINT;
                if self.link_to_directory {
                    file.attributes |= FILE_ATTRIBUTE_DIRECTORY;
                }
            }
            Some(mode) => {
                *mode &= !S_IFLNK;
                if self.link_to_directory {
                    *mode |= S_IFDIR;
                }
            }
        }
        file.link_to_directory = false;
        file
    }

    /// `tRemoteInfo` built like DC's `ProcessFile` (FR-014).
    #[must_use]
    pub fn remote_info(&self) -> RemoteInfo {
        let mut info = RemoteInfo {
            last_write_time: self.modification_or_unknown(),
            attributes: self.attribute_value() as i32,
            ..RemoteInfo::default()
        };
        info.set_size(self.size as u64);
        info
    }

    /// Modification time, or [`FileTime::UNKNOWN`] (DC's null-date conversion).
    #[must_use]
    pub fn modification_or_unknown(&self) -> FileTime {
        self.modification.unwrap_or(FileTime::UNKNOWN)
    }
}

/// `WfxFileTimeToDateTime`: zero and the unknown sentinel are unavailable.
fn available(time: FileTime) -> Option<FileTime> {
    (time != FileTime::default() && time != FileTime::UNKNOWN).then_some(time)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(attributes: u32, reserved0: u32) -> FindData {
        let mut data = FindData {
            attributes,
            times: [
                FileTime::default(),
                FileTime::UNKNOWN,
                FileTime::from(1 << 32 | 5),
            ],
            reserved: [reserved0, 0],
            ..FindData::default()
        };
        data.set_size(1 << 32 | 2);
        data.set_name("x");
        data
    }

    #[test]
    fn decodes_size_and_times() {
        let file = File::from_find_data("/", &data(0x80, 0));
        assert_eq!(file.size, 4_294_967_298);
        assert!(file.size_valid());
        assert_eq!((file.creation, file.access), (None, None));
        assert_eq!(file.modification, Some(FileTime::from(1 << 32 | 5)));
        let info = file.remote_info();
        assert_eq!((info.size_high, info.size_low), (1, 2));
    }

    #[test]
    fn negative_size_is_invalid() {
        let mut raw = data(0x80, 0);
        raw.size_high = u32::MAX;
        assert!(!File::from_find_data("/", &raw).size_valid());
    }

    #[test]
    fn detects_directory_links() {
        let ntfs = File::from_find_data("/", &data(0x10 | 0x400, 0));
        assert!(ntfs.link_to_directory && ntfs.is_link() && ntfs.is_directory());
        let unix = File::from_find_data("/", &data(0x8000_0010, S_IFLNK | 0o777));
        assert!(unix.link_to_directory && unix.is_link() && !unix.is_directory());
        let target = unix.link_target();
        assert!(target.is_directory() && !target.is_link());
    }

    #[test]
    fn unix_directory_hint_adds_mode_bit() {
        let file = File::from_find_data("/", &data(0x8000_0010, 0o755));
        assert_eq!(file.mode, Some(S_IFDIR | 0o755));
        assert!(file.is_directory());
        assert_eq!(file.remote_info().attributes, (S_IFDIR | 0o755) as i32);
    }

    #[test]
    fn unknown_time_uses_sentinel() {
        let file = File::regular("/", "a", 1);
        assert_eq!(file.remote_info().last_write_time, FileTime::UNKNOWN);
    }
}
