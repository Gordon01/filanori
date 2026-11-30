use std::fmt;

use readable::byte::Byte;
use serde::Deserialize;

/// One content entry returned by `/api/get-storage-details`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct ContentGroup {
    /// Path of the storage entry.
    pub path: String,
    /// Size in bytes of this storage entry.
    pub size: u64,
    /// Display name of this storage entry.
    pub name: String,
    /// Total capacity in bytes of the storage root.
    #[serde(rename = "totalBytes")]
    pub total_bytes: u64,
    /// Absolute path of the storage root.
    #[serde(rename = "rootPath")]
    pub root_path: String,
    /// Available capacity in bytes of the storage root.
    #[serde(rename = "availableBytes")]
    pub available_bytes: u64,
}

impl fmt::Display for ContentGroup {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.name, Byte::from(self.size))
    }
}

/// A storage root reported by WFT, including its total and available capacity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StorageRoot {
    /// Absolute path of the storage root.
    pub root_path: String,
    /// Total capacity in bytes of the storage root.
    pub total_bytes: u64,
    /// Available capacity in bytes of the storage root.
    pub available_bytes: u64,
    contents: Vec<ContentGroup>,
}

/// Storage roots reported by WFT, in first-seen order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Storages {
    pub roots: Vec<StorageRoot>,
}

impl Storages {
    pub(super) fn new(groups: Vec<ContentGroup>) -> Self {
        let mut roots: Vec<StorageRoot> = Vec::new();
        for group in groups {
            match roots
                .iter_mut()
                .find(|root| root.root_path == group.root_path)
            {
                Some(root) => root.contents.push(group),
                None => roots.push(StorageRoot {
                    root_path: group.root_path.clone(),
                    total_bytes: group.total_bytes,
                    available_bytes: group.available_bytes,
                    contents: vec![group],
                }),
            }
        }
        Self { roots }
    }
}

impl fmt::Display for Storages {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for root in &self.roots {
            writeln!(
                formatter,
                "{}: {} used of {} ({} free)",
                root.root_path,
                Byte::from(root.total_bytes.saturating_sub(root.available_bytes)),
                Byte::from(root.total_bytes),
                Byte::from(root.available_bytes)
            )?;
            for content in &root.contents {
                writeln!(
                    formatter,
                    "  {}: {}",
                    content.name,
                    Byte::from(content.size)
                )?;
            }
        }
        Ok(())
    }
}
