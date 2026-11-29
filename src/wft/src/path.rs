//! Validation of storage-relative paths used by write operations.

use crate::{Error, Result};

/// Splits `path` into segments, dropping empty and `.` segments.
///
/// The server does not normalize `..` and accepts control characters, so both are rejected.
pub(crate) fn segments(path: &str) -> Result<Vec<&str>> {
    let mut segments = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => return Err(Error::InvalidPath(path.to_owned())),
            segment if segment.chars().any(char::is_control) => {
                return Err(Error::InvalidPath(path.to_owned()));
            }
            segment => segments.push(segment),
        }
    }
    Ok(segments)
}

/// Validates a single file or folder name.
pub(crate) fn name(name: &str) -> Result<&str> {
    let invalid = name.is_empty()
        || matches!(name, "." | "..")
        || name.contains(['/', '"'])
        || name.chars().any(char::is_control);
    if invalid {
        return Err(Error::InvalidPath(name.to_owned()));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_drop_empty_and_dot_parts() {
        assert_eq!(segments("/a//b/./c/").unwrap(), vec!["a", "b", "c"],);
        assert!(segments("").unwrap().is_empty());
    }

    #[test]
    fn segments_reject_parent_and_control_characters() {
        assert!(matches!(segments("a/../b"), Err(Error::InvalidPath(_))));
        assert!(matches!(segments("a/b\nc"), Err(Error::InvalidPath(_))));
    }

    #[test]
    fn names_reject_separators_and_quotes() {
        assert_eq!(name("файл ✓.txt").unwrap(), "файл ✓.txt");
        for invalid in ["", ".", "..", "a/b", "a\"b", "a\0b"] {
            assert!(name(invalid).is_err(), "{invalid:?}");
        }
    }
}
