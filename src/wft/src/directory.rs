use serde::Deserialize;

/// Remote directory listing returned by [`Wft::directory`](crate::Wft::directory).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Directory {
    /// Directories in the listing.
    #[serde(default)]
    pub directories: Vec<Entry>,
    /// Files in the listing.
    #[serde(default)]
    pub files: Vec<Entry>,
}

impl Directory {
    /// Finds a child by its exact name, preferring a directory over a file.
    pub fn find(&self, name: &str) -> Option<Stat> {
        if self.directories.iter().any(|entry| entry.name == name) {
            return Some(Stat::Directory);
        }
        (self.files.iter())
            .find(|entry| entry.name == name)
            .map(|entry| Stat::File { size: entry.size })
    }
}

/// Remote file or directory metadata.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Entry {
    /// Entry name.
    pub name: String,
    /// Entry size in bytes.
    pub size: u64,
    /// Absolute server path; to download, join the listing's relative path and [`Self::name`].
    pub path: String,
    /// Modification time in milliseconds since the Unix epoch.
    pub modified: u64,
    /// File extension, or an empty string when none is reported.
    pub extension: String,
}

/// Whether a path is a file or a directory, returned by [`Wft::stat`](crate::Wft::stat).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stat {
    /// A regular file of `size` bytes.
    File { size: u64 },
    /// A directory.
    Directory,
}
