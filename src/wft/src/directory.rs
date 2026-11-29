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
        let found = |entries: &[Entry], kind| {
            entries
                .iter()
                .find(|entry| entry.name == name)
                .map(|entry| Stat {
                    kind,
                    entry: entry.clone(),
                })
        };
        found(&self.directories, EntryKind::Directory)
            .or_else(|| found(&self.files, EntryKind::File))
    }
}

/// Remote file or directory metadata.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Entry {
    /// Entry name.
    pub name: String,
    /// Entry size in bytes.
    pub size: u64,
    /// Absolute server path, usable with [`Wft::download_file`](crate::Wft::download_file).
    pub path: String,
    /// Modification time in milliseconds since the Unix epoch.
    pub modified: u64,
    /// File extension, or an empty string when none is reported.
    pub extension: String,
}

/// Whether an [`Entry`] is a file or a directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryKind {
    /// A regular file.
    File,
    /// A directory.
    Directory,
}

/// An [`Entry`] together with its kind, returned by [`Wft::stat`](crate::Wft::stat).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stat {
    /// Whether the entry is a file or a directory.
    pub kind: EntryKind,
    /// The listing entry.
    pub entry: Entry,
}
