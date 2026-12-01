//! Virtual file system abstraction.
//!
//! Every place the app can browse (local disk, an SFTP server, an S3 bucket)
//! is a [`FileSystem`] registered under an id in the [`Registry`]. A
//! [`Location`] is a pair of that id and a path inside it, so the UI, the
//! operation queue and (later) the sync engine can treat all of them alike.

pub mod archive;
mod davput;
mod ftp;
mod local;
pub mod names;
pub mod posix;
pub mod range;
mod rar;
mod replace;
mod s3;
mod sftp;
mod text;
pub mod wsl;

pub use archive::{ArchiveFs, Archives};
pub use ftp::{FtpFs, FtpParams, FtpSecurity};
pub use local::LocalFs;
pub use range::{RangeReader, PAGE_SIZE};
pub use replace::{part_path, rename_over, write_file_atomic};
pub use s3::{S3Fs, S3Params, WebDavParams};
pub use sftp::{parse_ssh_config, ssh_config_hosts, SftpFs, SftpParams, SshConfigHost};
pub use text::{create_text, read_text, write_bytes, write_text, TextFile};

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::error::{Error, Result};

/// A path inside a specific registered file system.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Location {
    /// Id of the file system in the [`Registry`], e.g. `"local"`.
    pub fs: String,
    /// Path in that file system's native syntax.
    pub path: String,
}

impl Location {
    pub fn new(fs: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            fs: fs.into(),
            path: path.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EntryKind {
    File,
    Dir,
    Other,
}

/// One item in a directory listing.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: String,
    pub path: String,
    /// Kind of the entry. For symlinks this is the kind of the link target.
    pub kind: EntryKind,
    /// The entry itself is a symbolic link.
    pub symlink: bool,
    pub size: u64,
    pub modified_ms: Option<i64>,
    pub created_ms: Option<i64>,
    pub hidden: bool,
    pub readonly: bool,
    /// Unix permission bits, when the file system has them.
    pub mode: Option<u32>,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Dir
    }
}

/// Whether `name`, coming from another file system (a server), can be
/// written to the local disk as it is: it can't point outside the folder it
/// is joined onto (no `..`, separators or, on Windows, drive letters) and it
/// follows the disk's naming rules (see [`names::local_name_problem`]).
pub fn is_safe_local_name(name: &str) -> bool {
    names::local_name_problem(name).is_none()
}

/// `name` made safe to use as a local file name (see [`is_safe_local_name`]):
/// path separators, `:` and control characters become `_` on every system,
/// and the rest of the disk's naming rules are applied by [`names::sanitize`].
pub fn safe_local_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c == ':' || c == '\0' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    names::sanitize(&cleaned, names::NameRules::LOCAL)
}

pub type Reader = Box<dyn AsyncRead + Send + Unpin>;
pub type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// A browsable storage backend.
///
/// Paths are strings in the backend's native syntax; use [`FileSystem::join`]
/// and [`FileSystem::parent`] rather than manipulating them directly.
#[async_trait]
pub trait FileSystem: Send + Sync {
    /// Id under which this file system is registered.
    fn id(&self) -> &str;
    /// Human-readable name, e.g. "This Mac" or "my-bucket (S3)".
    fn display_name(&self) -> String;

    fn join(&self, dir: &str, name: &str) -> String;
    fn parent(&self, path: &str) -> Option<String>;
    fn file_name(&self, path: &str) -> Option<String>;
    /// True if `path` is `ancestor` or lies somewhere below it.
    fn is_within(&self, path: &str, ancestor: &str) -> bool;

    async fn list(&self, dir: &str) -> Result<Vec<Entry>>;
    async fn stat(&self, path: &str) -> Result<Entry>;
    async fn exists(&self, path: &str) -> Result<bool> {
        match self.stat(path).await {
            Ok(_) => Ok(true),
            Err(Error::NotFound(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }
    async fn create_dir(&self, path: &str) -> Result<()>;
    /// Remove a file or a symlink.
    async fn remove_file(&self, path: &str) -> Result<()>;
    /// Remove an empty directory.
    async fn remove_dir(&self, path: &str) -> Result<()>;
    async fn rename(&self, from: &str, to: &str) -> Result<()>;
    async fn open_read(&self, path: &str) -> Result<Reader>;
    /// Create or truncate a file for writing.
    async fn open_write(&self, path: &str) -> Result<Writer>;
    /// Create a new file for writing; [`Error::AlreadyExists`] if one is
    /// there. Local disks and SFTP check and create in one step, so a file
    /// made meanwhile by someone else is never written over. Elsewhere it
    /// checks first, which leaves a short window.
    async fn open_write_new(&self, path: &str) -> Result<Writer> {
        if self.exists(path).await? {
            return Err(Error::AlreadyExists(path.to_string()));
        }
        self.open_write(path).await
    }
    /// Open a file for reading, starting `offset` bytes in.
    async fn open_read_at(&self, path: &str, offset: u64) -> Result<Reader> {
        use tokio::io::AsyncReadExt;
        let mut r = self.open_read(path).await?;
        let skipped = tokio::io::copy(&mut (&mut r).take(offset), &mut tokio::io::sink())
            .await
            .map_err(|e| Error::io(path, e))?;
        if skipped < offset {
            return Err(Error::Invalid(format!(
                "{path} is shorter than {offset} bytes"
            )));
        }
        Ok(r)
    }
    /// True if [`FileSystem::open_read_at`] starts at the offset without
    /// reading the bytes before it. Without it, reading the end of a big file
    /// means streaming everything before it, so callers keep a stream open
    /// and read on from where it is (see [`RangeReader`]).
    fn seekable_reads(&self) -> bool {
        false
    }
    /// Read up to `len` bytes starting `offset` bytes in. The result is
    /// shorter at the end of the file and empty from the end on, so asking
    /// past the end is not an error.
    async fn read_range(&self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>> {
        let entry = self.stat(path).await?;
        if entry.is_dir() {
            return Err(Error::Invalid(format!("not a file: {path}")));
        }
        if len == 0 || offset >= entry.size {
            return Ok(Vec::new());
        }
        let want = (entry.size - offset).min(len as u64);
        let reader = self.open_read_at(path, offset).await?;
        range::read_up_to(reader, want, path).await
    }
    /// Open an existing file for writing at `offset`, to finish a copy that
    /// was cut off. Bytes past `offset` may be left until they are written over.
    async fn open_write_at(&self, path: &str, _offset: u64) -> Result<Writer> {
        Err(Error::Unsupported(format!("resuming a write: {path}")))
    }
    /// True if [`FileSystem::open_write_at`] works here, so a copy cut off
    /// midway can carry on instead of starting over.
    fn resumable_writes(&self) -> bool {
        false
    }
    /// True if a file written with [`FileSystem::open_write`] only appears
    /// once it is complete (an S3 upload), so a copy needs no temporary name.
    fn atomic_writes(&self) -> bool {
        false
    }
    /// How many files to copy to or from here at the same time. Remote
    /// storage is faster with several, since each file waits on the network.
    fn parallel_transfers(&self) -> usize {
        1
    }
    /// True if reading a file back is cheap enough to check a copy by its
    /// checksum. Object stores answer false: a copy there is checked by size.
    fn checksum_reads(&self) -> bool {
        true
    }

    /// True if a new file copied here should get the source file's
    /// permission bits (so a script stays executable). Only backends where
    /// [`FileSystem::set_mode`] is cheap and meaningful say yes.
    fn copies_modes(&self) -> bool {
        false
    }
    /// Move an item to the system Trash / Recycle Bin.
    async fn trash(&self, path: &str) -> Result<()> {
        Err(Error::Unsupported(format!(
            "this location has no Trash: {path}"
        )))
    }
    /// Change Unix permission bits.
    async fn set_mode(&self, path: &str, _mode: u32) -> Result<()> {
        Err(Error::Unsupported(format!(
            "changing permissions here: {path}"
        )))
    }
    /// Set the modification time. Backends that cannot do this report it as
    /// unsupported, so the caller can tell the user instead of saying it worked.
    async fn set_modified(&self, path: &str, _modified_ms: i64) -> Result<()> {
        Err(Error::Unsupported(format!(
            "changing the modified date here: {path}"
        )))
    }
    /// The numeric owner and group of an item, when the file system has them
    /// (Unix disks and SFTP servers). `None` where it has no owners.
    async fn owner(&self, _path: &str) -> Result<Option<Owner>> {
        Ok(None)
    }
    /// Change the owner and/or group of an item. `None` leaves that one as it is.
    async fn set_owner(&self, path: &str, _uid: Option<u32>, _gid: Option<u32>) -> Result<()> {
        Err(Error::Unsupported(format!(
            "changing the owner here: {path}"
        )))
    }
    /// Create a symbolic link at `link` pointing at `target`, which is kept
    /// exactly as given (it may be relative to the link's folder).
    async fn create_symlink(&self, target: &str, link: &str) -> Result<()> {
        Err(Error::Unsupported(format!(
            "creating a link to {target} at {link}"
        )))
    }
}

/// Numeric owner (user id) and group id of an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Owner {
    pub uid: u32,
    pub gid: u32,
}

/// All file systems the app currently knows about, keyed by id.
pub struct Registry {
    map: RwLock<HashMap<String, Arc<dyn FileSystem>>>,
    /// Bumped on every register and unregister, so that waiting operations
    /// see a server connect.
    changes: tokio::sync::watch::Sender<u64>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            map: RwLock::default(),
            changes: tokio::sync::watch::channel(0).0,
        }
    }
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// A registry with the local disk registered as `"local"`.
    pub fn with_local() -> Self {
        let r = Self::new();
        r.register(Arc::new(LocalFs::new()));
        r
    }

    pub fn register(&self, fs: Arc<dyn FileSystem>) {
        self.map.write().unwrap().insert(fs.id().to_string(), fs);
        self.changes.send_modify(|n| *n += 1);
    }

    pub fn unregister(&self, id: &str) -> Option<Arc<dyn FileSystem>> {
        let fs = self.map.write().unwrap().remove(id);
        self.changes.send_modify(|n| *n += 1);
        fs
    }

    /// Changes each time a file system is registered or unregistered.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.map.read().unwrap().contains_key(id)
    }

    pub fn get(&self, id: &str) -> Result<Arc<dyn FileSystem>> {
        self.map
            .read()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| Error::UnknownFileSystem(id.to_string()))
    }

    pub fn ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = self.map.read().unwrap().keys().cloned().collect();
        ids.sort();
        ids
    }
}
