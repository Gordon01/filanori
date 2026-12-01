//! Client-side copy and move of files and folders.
//!
//! The server copies and moves single files correctly, but it creates only an
//! empty folder for a folder and never replaces a file, so this module checks
//! for clashes first and verifies the result afterwards. Single files are
//! checked with [`Wft::stat`], since a large folder takes seconds to list.

use crate::ops::FileOperation;
use crate::{Directory, Error, Overwrite, Result, Stat, Wft, path};

#[derive(Clone, Copy, Eq, PartialEq)]
enum Operation {
    Copy,
    Move,
}

impl Operation {
    fn endpoint(self) -> &'static str {
        match self {
            Self::Copy => "copy-files",
            Self::Move => "move-files",
        }
    }
}

fn join(directory: &[&str], name: &str) -> String {
    directory
        .iter()
        .copied()
        .chain([name])
        .collect::<Vec<_>>()
        .join("/")
}

impl Wft {
    /// Copies a file to `target`, which must keep the source's name.
    ///
    /// Paths are relative to the selected storage root; the server creates a
    /// missing destination folder.
    ///
    /// # Errors
    ///
    /// Returns [`Error::RenameUnsupported`] when the names differ, [`Error::NotFound`]
    /// for a missing source, [`Error::IsDirectory`]
    /// when the source or the destination file is a folder, and
    /// [`Error::AlreadyExists`] for a clash under [`Overwrite::Fail`] or when
    /// the target is the source itself.
    pub async fn copy_file(
        &self,
        source: impl AsRef<str>,
        target: impl AsRef<str>,
        overwrite: Overwrite,
    ) -> Result<()> {
        self.transfer_file(Operation::Copy, source.as_ref(), target.as_ref(), overwrite)
            .await
    }

    /// Moves a file to `target`, which must keep the source's name.
    ///
    /// See [`Self::copy_file`] for paths and errors.
    pub async fn move_file(
        &self,
        source: impl AsRef<str>,
        target: impl AsRef<str>,
        overwrite: Overwrite,
    ) -> Result<()> {
        self.transfer_file(Operation::Move, source.as_ref(), target.as_ref(), overwrite)
            .await
    }

    /// Copies a folder tree to `destination`, creating it or merging into it.
    ///
    /// The parent of `destination` must exist. Files are copied level by level, so
    /// a failure leaves a partial copy.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidPath`] when `destination` is the source or inside it,
    /// and the errors of [`Self::copy_file`] for the files inside.
    pub async fn copy_dir(
        &self,
        source: impl AsRef<str>,
        destination: impl AsRef<str>,
        overwrite: Overwrite,
    ) -> Result<()> {
        self.transfer_dir(
            Operation::Copy,
            source.as_ref(),
            destination.as_ref(),
            overwrite,
        )
        .await
    }

    /// Moves a folder tree to `destination`, then trashes the emptied source.
    ///
    /// See [`Self::copy_dir`] for paths and errors. A failure leaves the files
    /// moved so far at the destination and the rest at the source.
    pub async fn move_dir(
        &self,
        source: impl AsRef<str>,
        destination: impl AsRef<str>,
        overwrite: Overwrite,
    ) -> Result<()> {
        self.transfer_dir(
            Operation::Move,
            source.as_ref(),
            destination.as_ref(),
            overwrite,
        )
        .await
    }

    async fn transfer_file(
        &self,
        operation: Operation,
        source: &str,
        target: &str,
        overwrite: Overwrite,
    ) -> Result<()> {
        let segments = path::segments(source)?;
        let Some((name, source_dir)) = segments.split_last() else {
            return Err(Error::InvalidPath(source.to_owned()));
        };
        let target_segments = path::segments(target)?;
        let Some((target_name, destination_dir)) = target_segments.split_last() else {
            return Err(Error::InvalidPath(target.to_owned()));
        };
        let source = segments.join("/");
        let target = target_segments.join("/");
        if name != target_name {
            return Err(Error::RenameUnsupported(target));
        }
        if source_dir == destination_dir {
            return Err(Error::AlreadyExists(target));
        }
        let size = match tokio::try_join!(self.stat(&source), self.stat(&target))? {
            (None, _) => return Err(Error::NotFound(source)),
            (Some(Stat::Directory), _) => return Err(Error::IsDirectory(source)),
            (_, Some(Stat::Directory)) => return Err(Error::IsDirectory(target)),
            (_, Some(_)) if overwrite == Overwrite::Fail => {
                return Err(Error::AlreadyExists(target));
            }
            (Some(Stat::File { size }), replaced) => {
                if replaced.is_some() {
                    self.trash([&target]).await?;
                }
                size
            }
        };
        let body = FileOperation {
            file_paths: &[self.absolute(&segments)],
            destination_path: Some(&self.absolute(destination_dir)),
        };
        self.post_json(operation.endpoint(), &body).await?;

        // The server answers 200 whatever happened, so check both sides.
        let (copied, remaining) = tokio::try_join!(self.stat(&target), async {
            match operation {
                Operation::Move => self.stat(&source).await,
                Operation::Copy => Ok(None),
            }
        })?;
        if copied != Some(Stat::File { size }) {
            return Err(Error::NotApplied(target));
        }
        if remaining.is_some() {
            return Err(Error::NotApplied(source));
        }
        Ok(())
    }

    async fn transfer_dir(
        &self,
        operation: Operation,
        source: &str,
        destination: &str,
        overwrite: Overwrite,
    ) -> Result<()> {
        let source = path::segments(source)?;
        let destination = path::segments(destination)?;
        if source.is_empty() || destination.is_empty() || destination.starts_with(&source) {
            return Err(Error::InvalidPath(destination.join("/")));
        }

        let owned = |segments: &[&str]| segments.iter().map(|&s| s.to_owned()).collect::<Vec<_>>();
        let mut pending = vec![(owned(&source), owned(&destination))];
        while let Some((source_dir, destination_dir)) = pending.pop() {
            let source_dir: Vec<&str> = source_dir.iter().map(String::as_str).collect();
            let destination_dir: Vec<&str> = destination_dir.iter().map(String::as_str).collect();
            let listing = self.list(&source_dir).await?;

            let destination_path = destination_dir.join("/");
            match self.stat(&destination_path).await? {
                None => self.mkdir(&destination_path).await?,
                Some(Stat::Directory) => {}
                Some(_) => return Err(Error::AlreadyExists(destination_path)),
            }

            if !listing.files.is_empty() {
                self.transfer_batch(
                    operation,
                    &source_dir,
                    &listing,
                    &destination_dir,
                    overwrite,
                )
                .await?;
            }
            for directory in &listing.directories {
                let mut child_source = owned(&source_dir);
                child_source.push(directory.name.clone());
                let mut child_destination = owned(&destination_dir);
                child_destination.push(directory.name.clone());
                pending.push((child_source, child_destination));
            }
        }

        if operation == Operation::Move {
            self.trash([source.join("/")]).await?;
        }
        Ok(())
    }

    /// Copies or moves the listed files to `destination_dir` with one request.
    async fn transfer_batch(
        &self,
        operation: Operation,
        source_dir: &[&str],
        listing: &Directory,
        destination_dir: &[&str],
        overwrite: Overwrite,
    ) -> Result<()> {
        let destination = self.list(destination_dir).await?;

        let mut sizes = Vec::with_capacity(listing.files.len());
        let mut replaced = Vec::new();
        for file in &listing.files {
            let name = file.name.as_str();
            match listing.find(name) {
                Some(Stat::File { size }) => sizes.push(size),
                Some(_) => return Err(Error::IsDirectory(join(source_dir, name))),
                None => return Err(Error::NotFound(join(source_dir, name))),
            }
            match destination.find(name) {
                None => {}
                Some(Stat::Directory) => {
                    return Err(Error::IsDirectory(join(destination_dir, name)));
                }
                Some(_) if overwrite == Overwrite::Fail => {
                    return Err(Error::AlreadyExists(join(destination_dir, name)));
                }
                Some(_) => replaced.push(join(destination_dir, name)),
            }
        }
        if !replaced.is_empty() {
            self.trash(&replaced).await?;
        }

        let sources: Vec<String> = listing
            .files
            .iter()
            .map(|file| {
                self.absolute(
                    &source_dir
                        .iter()
                        .copied()
                        .chain([file.name.as_str()])
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let destination_path = self.absolute(destination_dir);
        let body = FileOperation {
            file_paths: &sources,
            destination_path: Some(&destination_path),
        };
        self.post_json(operation.endpoint(), &body).await?;

        // The server answers 200 whatever happened, so check the listings.
        let copied = self.list(destination_dir).await?;
        for (file, size) in listing.files.iter().zip(sizes) {
            let name = file.name.as_str();
            match copied.find(name) {
                Some(Stat::File { size: copied }) if copied == size => {}
                _ => return Err(Error::NotApplied(join(destination_dir, name))),
            }
        }
        if operation == Operation::Move {
            let remaining = self.list(source_dir).await?;
            if let Some(file) = listing
                .files
                .iter()
                .find(|file| remaining.find(&file.name).is_some())
            {
                return Err(Error::NotApplied(join(source_dir, &file.name)));
            }
        }
        Ok(())
    }
}
