use std::{
    fmt,
    net::SocketAddr,
    path::{Path, PathBuf},
    pin::Pin,
    time::UNIX_EPOCH,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncRead;
use wft::{Stat, Wft};

pub type Reader = Pin<Box<dyn AsyncRead + Send>>;

#[derive(Debug)]
pub(crate) struct SourceMissing(String);

impl fmt::Display for SourceMissing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Source disappeared: {}", self.0)
    }
}

impl std::error::Error for SourceMissing {}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Endpoint {
    Local(PathBuf),
    Phone {
        address: SocketAddr,
        storage: Option<String>,
        directory: String,
    },
}

#[derive(Debug)]
pub struct Item {
    pub name: String,
    pub size: u64,
    pub modified: u64,
    pub directory: bool,
}

pub struct Connection {
    pub endpoint: Endpoint,
    pub phone: Option<Wft>,
}

impl Endpoint {
    /// Parses `/{device}/{path}` as a phone endpoint, where `device` is accepted by
    /// [`wft::device_address`], and anything else as a local path.
    pub fn parse(value: &str, storage: Option<String>) -> Result<Self> {
        let phone = value.strip_prefix('/').and_then(|rest| {
            let (device, path) = rest.split_once('/').unwrap_or((rest, ""));
            Some((wft::device_address(device)?, path))
        });
        let Some((address, path)) = phone else {
            ensure!(
                storage.is_none(),
                "Storage options require a phone endpoint"
            );
            return Ok(Self::Local(resolve_local(Path::new(value))?));
        };
        let directory = path.trim_matches('/').to_owned();
        validate_relative(&directory)?;
        Ok(Self::Phone {
            address,
            storage,
            directory,
        })
    }

    pub async fn connect(&self) -> Result<Connection> {
        let phone = if let Self::Phone {
            address, storage, ..
        } = self
        {
            let mut phone = Wft::new(*address)
                .await
                .with_context(|| format!("Cannot connect to {self}"))?;
            if let Some(storage) = storage {
                phone
                    .select_storage(storage.clone())
                    .await
                    .with_context(|| format!("Cannot select storage {storage:?} on {self}"))?;
            }
            Some(phone)
        } else {
            None
        };
        Ok(Connection {
            endpoint: self.clone(),
            phone,
        })
    }

    pub fn contains(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local(a), Self::Local(b)) => b.starts_with(a),
            (
                Self::Phone {
                    address: a,
                    storage: sa,
                    directory: da,
                },
                Self::Phone {
                    address: b,
                    storage: sb,
                    directory: db,
                },
            ) if a == b => {
                // An unspecified root may alias an explicitly selected root.
                (sa == sb || sa.is_none() || sb.is_none())
                    && (da.is_empty() || da == db || db.starts_with(&format!("{da}/")))
            }
            _ => false,
        }
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local(path) => write!(f, "{}", path.display()),
            Self::Phone {
                address, directory, ..
            } if directory.is_empty() => write!(f, "/{}", wft::device_name(address)),
            Self::Phone {
                address, directory, ..
            } => write!(f, "/{}/{directory}", wft::device_name(address)),
        }
    }
}

impl Connection {
    pub fn remote_path(&self, relative: &str) -> String {
        match &self.endpoint {
            Endpoint::Phone { directory, .. } => join(directory, relative),
            Endpoint::Local(_) => unreachable!("remote path requested for local endpoint"),
        }
    }

    pub fn local_path(&self, relative: &str) -> Result<PathBuf> {
        validate_relative(relative)?;
        let Endpoint::Local(root) = &self.endpoint else {
            bail!("Local path requested for phone endpoint");
        };
        let path = if relative.is_empty() {
            root.clone()
        } else {
            root.join(relative)
        };
        reject_symlinks(&path)?;
        Ok(path)
    }

    pub async fn list(&self, relative: &str) -> Result<Vec<Item>> {
        let mut items = Vec::new();
        if let Some(phone) = &self.phone {
            let listing = phone
                .directory(self.remote_path(relative))
                .await
                .with_context(|| self.context("Cannot list", relative))?;
            for (entries, directory) in [(listing.directories, true), (listing.files, false)] {
                for entry in entries {
                    validate_name(&entry.name)?;
                    items.push(Item {
                        name: entry.name,
                        size: entry.size,
                        modified: entry.modified,
                        directory,
                    });
                }
            }
        } else {
            let context = || self.context("Cannot list", relative);
            for entry in std::fs::read_dir(self.local_path(relative)?).with_context(context)? {
                let entry = entry.with_context(context)?;
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|name| anyhow!("Non-UTF-8 file name is not supported: {name:?}"))?;
                validate_name(&name)?;
                let kind = entry.file_type().with_context(context)?;
                ensure!(
                    kind.is_file() || kind.is_dir(),
                    "Unsupported file: {:?}",
                    entry.path()
                );
                let metadata = entry.metadata().with_context(context)?;
                items.push(Item {
                    name,
                    size: metadata.len(),
                    modified: u64::try_from(
                        metadata
                            .modified()
                            .with_context(context)?
                            .duration_since(UNIX_EPOCH)
                            .with_context(context)?
                            .as_millis(),
                    )
                    .with_context(context)?,
                    directory: kind.is_dir(),
                });
            }
        }
        items.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(items)
    }

    /// Lists entry names and whether each is a directory, ignoring non-UTF-8 local names.
    pub async fn names(&self, relative: &str) -> Result<Vec<(String, bool)>> {
        if let Some(phone) = &self.phone {
            let listing = phone
                .directory(self.remote_path(relative))
                .await
                .with_context(|| self.context("Cannot list", relative))?;
            let directories = listing.directories.into_iter().map(|e| (e.name, true));
            let files = listing.files.into_iter().map(|e| (e.name, false));
            return Ok(directories.chain(files).collect());
        }
        let mut names = Vec::new();
        let context = || self.context("Cannot list", relative);
        for entry in std::fs::read_dir(self.local_path(relative)?).with_context(context)? {
            let entry = entry.with_context(context)?;
            if let Ok(name) = entry.file_name().into_string() {
                names.push((name, entry.file_type().with_context(context)?.is_dir()));
            }
        }
        Ok(names)
    }

    pub async fn mkdir(&self, relative: &str) -> Result<()> {
        if let Some(phone) = &self.phone {
            let path = self.remote_path(relative);
            let mut parent = String::new();
            for name in path.split('/').filter(|name| !name.is_empty()) {
                parent = join(&parent, name);
                match phone.mkdir(&parent).await {
                    Ok(()) | Err(wft::Error::AlreadyExists(_)) => {}
                    Err(error) => {
                        return Err(anyhow::Error::new(error)
                            .context(self.context("Cannot create directory", &parent)));
                    }
                }
            }
        } else {
            std::fs::create_dir_all(self.local_path(relative)?)
                .with_context(|| self.context("Cannot create directory", relative))?;
        }
        Ok(())
    }

    /// Returns free bytes on the destination storage.
    pub async fn available_space(&self) -> Result<u64> {
        if let Some(phone) = &self.phone {
            let storages = phone
                .storages()
                .await
                .with_context(|| self.context("Cannot check free space on", ""))?;
            let root = storages
                .roots
                .iter()
                .find(|root| root.root_path == phone.root())
                .ok_or_else(|| anyhow!("Storage root {:?} was not reported", phone.root()))?;
            return Ok(root.available_bytes);
        }
        let Endpoint::Local(mut path) = self.endpoint.clone() else {
            unreachable!("phone endpoint without a connection");
        };
        while !path
            .try_exists()
            .with_context(|| self.context("Cannot check free space on", ""))?
        {
            ensure!(path.pop(), "No existing parent for local destination");
        }
        fs4::available_space(path).with_context(|| self.context("Cannot check free space on", ""))
    }

    pub async fn stat(&self, relative: &str) -> Result<Option<Stat>> {
        if let Some(phone) = &self.phone {
            phone
                .stat(self.remote_path(relative))
                .await
                .with_context(|| self.context("Cannot inspect", relative))
        } else {
            match std::fs::metadata(self.local_path(relative)?) {
                Ok(meta) if meta.is_file() => Ok(Some(Stat::File { size: meta.len() })),
                Ok(meta) if meta.is_dir() => Ok(Some(Stat::Directory)),
                Ok(_) => bail!(
                    "{}",
                    self.context("Not a regular file or directory:", relative)
                ),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => {
                    Err(anyhow::Error::new(error).context(self.context("Cannot inspect", relative)))
                }
            }
        }
    }

    pub async fn reader(&self, relative: &str, size: u64) -> Result<Reader> {
        if let Some(phone) = &self.phone {
            let path = self.remote_path(relative);
            let download = phone.download(&path, 0).await.map_err(|error| {
                let missing = matches!(
                    &error,
                    wft::Error::NotFound(_) | wft::Error::HttpStatus { status: 404, .. }
                );
                let error = anyhow::Error::new(error);
                if missing {
                    error.context(SourceMissing(path.clone()))
                } else {
                    error.context(format!("Cannot read source {path:?}"))
                }
            })?;
            if let Some(total) = download.total_size() {
                ensure!(
                    total == size,
                    "Source size changed since snapshot: {relative}"
                );
            }
            Ok(Box::pin(download.into_reader()))
        } else {
            let path = self.local_path(relative)?;
            let file = tokio::fs::File::open(&path).await.map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    anyhow::Error::new(error).context(SourceMissing(path.display().to_string()))
                } else {
                    anyhow::Error::new(error)
                        .context(format!("Cannot open source {}", path.display()))
                }
            })?;
            ensure!(
                file.metadata()
                    .await
                    .with_context(|| format!("Cannot inspect source {}", path.display()))?
                    .len()
                    == size,
                "Source size changed since snapshot: {relative}"
            );
            Ok(Box::pin(file))
        }
    }

    fn context(&self, action: &str, relative: &str) -> String {
        format!("{action} {} ({relative:?})", self.endpoint)
    }
}

pub fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else if name.is_empty() {
        parent.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

pub fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0']),
        "Unsafe file name: {name:?}"
    );
    Ok(())
}

pub fn validate_relative(path: &str) -> Result<()> {
    if !path.is_empty() {
        for name in path.split('/') {
            validate_name(name)?;
        }
    }
    Ok(())
}

pub fn resolve_local(path: &Path) -> Result<PathBuf> {
    ensure!(!path.as_os_str().is_empty(), "Local path must not be empty");
    let context = || format!("Cannot resolve local path {}", path.display());
    let path = std::path::absolute(path).with_context(context)?;
    let mut existing = path.as_path();
    let mut missing = Vec::new();
    while !existing.try_exists().with_context(context)? {
        missing.push(
            existing
                .file_name()
                .ok_or_else(|| anyhow!("{}", context()))?
                .to_owned(),
        );
        existing = existing.parent().ok_or_else(|| anyhow!("{}", context()))?;
    }
    let mut resolved = existing.canonicalize().with_context(context)?;
    for name in missing.into_iter().rev() {
        ensure!(
            name != "..",
            "Cannot resolve '..' under a missing directory"
        );
        resolved.push(name);
    }
    Ok(resolved)
}

fn reject_symlinks(path: &Path) -> Result<()> {
    for ancestor in path.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(meta) => ensure!(!meta.is_symlink(), "Refusing symbolic link: {ancestor:?}"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(anyhow::Error::new(error)
                    .context(format!("Cannot inspect {}", ancestor.display())));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone(address: &str, directory: &str) -> Endpoint {
        Endpoint::Phone {
            address: address.parse().unwrap(),
            storage: None,
            directory: directory.to_owned(),
        }
    }

    #[test]
    fn parses_plugin_style_phone_paths_and_local_paths() {
        let parse = |value: &str| Endpoint::parse(value, None).unwrap();
        assert_eq!(parse("/192.168.1.5"), phone("192.168.1.5:1234", ""));
        assert_eq!(
            parse("/192.168.1.5/DCIM/"),
            phone("192.168.1.5:1234", "DCIM")
        );
        assert_eq!(
            parse("/192.168.1.5:8080/a/b"),
            phone("192.168.1.5:8080", "a/b")
        );
        assert_eq!(
            parse("/filetransfer56 (192.168.1.5)/DCIM"),
            phone("192.168.1.5:1234", "DCIM")
        );
        assert!(Endpoint::parse("/192.168.1.5/a/../b", None).is_err());
        assert_eq!(
            parse("/192.168.1.5:8080/a/b").to_string(),
            "/192.168.1.5:8080/a/b"
        );

        let directory = tempfile::tempdir().unwrap();
        let local = directory.path().canonicalize().unwrap().join("x");
        assert_eq!(parse(local.to_str().unwrap()), Endpoint::Local(local));
        assert!(matches!(parse("./192.168.1.5/DCIM"), Endpoint::Local(_)));
    }
}
