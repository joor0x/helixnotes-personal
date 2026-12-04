//! Virtual file system for vaults.
//!
//! Vault code reaches files through this module instead of `std::fs`. A path decides which
//! backend serves it:
//!
//! - a regular path goes to the local disk through `std::fs`, exactly as before;
//! - a path below `/__helix_ssh__/user@host:port/` (see [`remote_path`]) goes to that server
//!   over SFTP, and never touches the local disk.
//!
//! [`VaultFs`] is the contract both backends implement. It is synchronous on purpose: the vault
//! layer is synchronous and already runs on blocking threads, so the SFTP backend bridges onto
//! its own async runtime internally rather than making every caller async.
//!
//! [`fs`] mirrors the `std::fs` functions the vault code uses, so a call site only swaps its
//! import. [`VfsPathExt`] does the same for the `Path::exists`-style helpers.

pub mod local;
pub mod remote_path;

#[cfg(desktop)]
pub mod asset;
#[cfg(desktop)]
pub mod commands;
#[cfg(all(test, desktop))]
mod integration_tests;
#[cfg(desktop)]
pub mod sftp;
#[cfg(desktop)]
pub mod ssh_config;
#[cfg(desktop)]
pub mod watcher;

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

pub use remote_path::is_remote;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    File,
    Dir,
    Symlink,
    Other,
}

/// Counterpart of `std::fs::FileType` that a remote backend can also produce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileType(Kind);

impl FileType {
    pub const FILE: Self = Self(Kind::File);
    pub const DIR: Self = Self(Kind::Dir);
    pub const SYMLINK: Self = Self(Kind::Symlink);
    pub const OTHER: Self = Self(Kind::Other);

    pub fn is_dir(&self) -> bool {
        self.0 == Kind::Dir
    }
    pub fn is_file(&self) -> bool {
        self.0 == Kind::File
    }
    pub fn is_symlink(&self) -> bool {
        self.0 == Kind::Symlink
    }
}

impl From<std::fs::FileType> for FileType {
    fn from(file_type: std::fs::FileType) -> Self {
        if file_type.is_symlink() {
            Self::SYMLINK
        } else if file_type.is_dir() {
            Self::DIR
        } else if file_type.is_file() {
            Self::FILE
        } else {
            Self::OTHER
        }
    }
}

/// Counterpart of `std::fs::Metadata` that a remote backend can also produce.
#[derive(Clone, Debug)]
pub struct Metadata {
    pub(crate) file_type: FileType,
    pub(crate) len: u64,
    pub(crate) modified: Option<SystemTime>,
    pub(crate) created: Option<SystemTime>,
}

impl Metadata {
    pub fn len(&self) -> u64 {
        self.len
    }
    pub fn is_dir(&self) -> bool {
        self.file_type.is_dir()
    }
    pub fn is_file(&self) -> bool {
        self.file_type.is_file()
    }
    pub fn file_type(&self) -> FileType {
        self.file_type
    }
    pub fn modified(&self) -> io::Result<SystemTime> {
        self.modified
            .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "no modification time"))
    }
    /// SFTP has no creation time, so this fails for remote files.
    pub fn created(&self) -> io::Result<SystemTime> {
        self.created
            .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "no creation time"))
    }
}

impl From<std::fs::Metadata> for Metadata {
    fn from(metadata: std::fs::Metadata) -> Self {
        Self {
            file_type: metadata.file_type().into(),
            len: metadata.len(),
            modified: metadata.modified().ok(),
            created: metadata.created().ok(),
        }
    }
}

/// One entry of [`fs::read_dir`].
pub struct DirEntry(DirEntryKind);

enum DirEntryKind {
    Local(std::fs::DirEntry),
    Remote { path: PathBuf, metadata: Metadata },
}

impl DirEntry {
    pub(crate) fn remote(path: PathBuf, metadata: Metadata) -> Self {
        Self(DirEntryKind::Remote { path, metadata })
    }

    pub fn path(&self) -> PathBuf {
        match &self.0 {
            DirEntryKind::Local(entry) => entry.path(),
            DirEntryKind::Remote { path, .. } => path.clone(),
        }
    }

    pub fn file_name(&self) -> OsString {
        match &self.0 {
            DirEntryKind::Local(entry) => entry.file_name(),
            DirEntryKind::Remote { path, .. } => path
                .file_name()
                .map(OsStr::to_os_string)
                .unwrap_or_default(),
        }
    }

    /// Like `std`, this does not follow a symlink.
    pub fn file_type(&self) -> io::Result<FileType> {
        match &self.0 {
            DirEntryKind::Local(entry) => entry.file_type().map(Into::into),
            DirEntryKind::Remote { metadata, .. } => Ok(metadata.file_type),
        }
    }

    pub fn metadata(&self) -> io::Result<Metadata> {
        match &self.0 {
            DirEntryKind::Local(entry) => entry.metadata().map(Into::into),
            DirEntryKind::Remote { metadata, .. } => Ok(metadata.clone()),
        }
    }
}

/// Iterator returned by [`fs::read_dir`].
pub struct ReadDir(ReadDirKind);

enum ReadDirKind {
    Local(std::fs::ReadDir),
    Remote(std::vec::IntoIter<DirEntry>),
}

impl ReadDir {
    pub(crate) fn remote(entries: Vec<DirEntry>) -> Self {
        Self(ReadDirKind::Remote(entries.into_iter()))
    }
}

impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            ReadDirKind::Local(entries) => entries
                .next()
                .map(|entry| entry.map(|entry| DirEntry(DirEntryKind::Local(entry)))),
            ReadDirKind::Remote(entries) => entries.next().map(Ok),
        }
    }
}

/// What a vault needs from the place its files live.
///
/// Every path is the path the app uses (a local path, or a virtual SSH path); each backend
/// translates it itself. Errors use `std::io::ErrorKind` the way `std::fs` does, because callers
/// match on `NotFound` and `AlreadyExists`.
pub trait VaultFs: Send + Sync {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
    /// At most `max` bytes from the start of a file.
    fn read_head(&self, path: &Path, max: usize) -> io::Result<Vec<u8>>;
    /// Creates the file, or replaces its content.
    fn write(&self, path: &Path, data: &[u8]) -> io::Result<()>;
    /// Creates the file, and fails with `AlreadyExists` rather than replacing one.
    fn write_new(&self, path: &Path, data: &[u8]) -> io::Result<()>;
    /// Replaces the content so that a reader sees the old or the new file, never a partial one.
    fn write_atomic(&self, path: &Path, data: &[u8]) -> io::Result<()>;
    fn metadata(&self, path: &Path) -> io::Result<Metadata>;
    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata>;
    fn read_dir(&self, path: &Path) -> io::Result<ReadDir>;
    fn create_dir(&self, path: &Path) -> io::Result<()>;
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    fn remove_dir(&self, path: &Path) -> io::Result<()>;
    fn remove_dir_all(&self, path: &Path) -> io::Result<()>;
    /// Renames, replacing an existing file at `to`.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// Renames, and fails with `AlreadyExists` rather than replacing anything at `to`.
    fn rename_noreplace(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// The path with every symlink resolved, in the same form the app uses.
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;
}

static LOCAL: local::LocalFs = local::LocalFs;

static ACTIVE_VAULT_IS_REMOTE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Records which kind of vault is active, for code that has no access to the app state.
pub fn set_active_vault(path: Option<&str>) {
    ACTIVE_VAULT_IS_REMOTE.store(
        path.is_some_and(|path| is_remote(Path::new(path))),
        std::sync::atomic::Ordering::Relaxed,
    );
}

pub fn active_vault_is_remote() -> bool {
    ACTIVE_VAULT_IS_REMOTE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Refuses a feature that keeps vault data on this computer (backups, Git, WebDAV, external
/// programs) when the vault is on an SSH server.
pub fn ensure_local_vault(vault_path: &str, feature: &str) -> Result<(), String> {
    if is_remote(Path::new(vault_path)) {
        return Err(format!(
            "{feature} is not available for SSH vaults, which never store data on this computer."
        ));
    }
    Ok(())
}

fn not_connected(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        format!(
            "Not connected to {}",
            remote_path::display_uri(path).unwrap_or_else(|| path.display().to_string())
        ),
    )
}

/// The backend that serves `path`.
pub fn backend(path: &Path) -> io::Result<Arc<dyn VaultFs>> {
    if !is_remote(path) {
        return Ok(Arc::new(local::LocalFs));
    }
    #[cfg(desktop)]
    {
        let (authority, _) = remote_path::split(path).ok_or_else(|| not_connected(path))?;
        sftp::session(&authority)
            .map(|session| session as Arc<dyn VaultFs>)
            .ok_or_else(|| not_connected(path))
    }
    #[cfg(not(desktop))]
    Err(not_connected(path))
}

/// Runs `remote` on the SSH backend for a remote path. Callers use it to branch away from
/// local-only code such as temporary files.
fn remote<T>(path: &Path, remote: impl FnOnce(&dyn VaultFs) -> io::Result<T>) -> io::Result<T> {
    remote(backend(path)?.as_ref())
}

pub fn read_head(path: &Path, max: usize) -> io::Result<Vec<u8>> {
    if is_remote(path) {
        remote(path, |fs| fs.read_head(path, max))
    } else {
        LOCAL.read_head(path, max)
    }
}

/// Remote counterpart of publishing a temporary file under a name that must not exist yet.
pub fn write_new(path: &Path, data: &[u8]) -> io::Result<()> {
    backend(path)?.write_new(path, data)
}

/// Remote counterpart of replacing a file through a temporary file and a rename.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    backend(path)?.write_atomic(path, data)
}

pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    backend(from)?.rename_noreplace(from, to)
}

/// Drop-in replacements for the `std::fs` functions used by vault code. Everything else in
/// `std::fs` is re-exported unchanged.
pub mod fs {
    use super::{is_remote, remote, Metadata, ReadDir, ReadDirKind};
    use std::io;
    use std::path::{Path, PathBuf};

    pub use std::fs::*;

    pub fn read<P: AsRef<Path>>(path: P) -> io::Result<Vec<u8>> {
        let path = path.as_ref();
        if is_remote(path) {
            return remote(path, |fs| fs.read(path));
        }
        std::fs::read(path)
    }

    pub fn read_to_string<P: AsRef<Path>>(path: P) -> io::Result<String> {
        let path = path.as_ref();
        if is_remote(path) {
            let bytes = remote(path, |fs| fs.read(path))?;
            return String::from_utf8(bytes).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "stream did not contain valid UTF-8",
                )
            });
        }
        std::fs::read_to_string(path)
    }

    pub fn write<P: AsRef<Path>, C: AsRef<[u8]>>(path: P, contents: C) -> io::Result<()> {
        let path = path.as_ref();
        if is_remote(path) {
            return remote(path, |fs| fs.write(path, contents.as_ref()));
        }
        std::fs::write(path, contents)
    }

    pub fn metadata<P: AsRef<Path>>(path: P) -> io::Result<Metadata> {
        let path = path.as_ref();
        if is_remote(path) {
            return remote(path, |fs| fs.metadata(path));
        }
        std::fs::metadata(path).map(Into::into)
    }

    pub fn symlink_metadata<P: AsRef<Path>>(path: P) -> io::Result<Metadata> {
        let path = path.as_ref();
        if is_remote(path) {
            return remote(path, |fs| fs.symlink_metadata(path));
        }
        std::fs::symlink_metadata(path).map(Into::into)
    }

    pub fn read_dir<P: AsRef<Path>>(path: P) -> io::Result<ReadDir> {
        let path = path.as_ref();
        if is_remote(path) {
            return remote(path, |fs| fs.read_dir(path));
        }
        std::fs::read_dir(path).map(|entries| ReadDir(ReadDirKind::Local(entries)))
    }

    pub fn create_dir<P: AsRef<Path>>(path: P) -> io::Result<()> {
        let path = path.as_ref();
        if is_remote(path) {
            return remote(path, |fs| fs.create_dir(path));
        }
        std::fs::create_dir(path)
    }

    pub fn create_dir_all<P: AsRef<Path>>(path: P) -> io::Result<()> {
        let path = path.as_ref();
        if is_remote(path) {
            return remote(path, |fs| fs.create_dir_all(path));
        }
        std::fs::create_dir_all(path)
    }

    pub fn remove_file<P: AsRef<Path>>(path: P) -> io::Result<()> {
        let path = path.as_ref();
        if is_remote(path) {
            return remote(path, |fs| fs.remove_file(path));
        }
        std::fs::remove_file(path)
    }

    pub fn remove_dir<P: AsRef<Path>>(path: P) -> io::Result<()> {
        let path = path.as_ref();
        if is_remote(path) {
            return remote(path, |fs| fs.remove_dir(path));
        }
        std::fs::remove_dir(path)
    }

    pub fn remove_dir_all<P: AsRef<Path>>(path: P) -> io::Result<()> {
        let path = path.as_ref();
        if is_remote(path) {
            return remote(path, |fs| fs.remove_dir_all(path));
        }
        std::fs::remove_dir_all(path)
    }

    pub fn rename<P: AsRef<Path>, Q: AsRef<Path>>(from: P, to: Q) -> io::Result<()> {
        let (from, to) = (from.as_ref(), to.as_ref());
        match (is_remote(from), is_remote(to)) {
            (false, false) => std::fs::rename(from, to),
            (true, true) => remote(from, |fs| fs.rename(from, to)),
            _ => Err(io::Error::new(
                io::ErrorKind::CrossesDevices,
                "cannot rename between this computer and an SSH vault",
            )),
        }
    }

    pub fn canonicalize<P: AsRef<Path>>(path: P) -> io::Result<PathBuf> {
        let path = path.as_ref();
        if is_remote(path) {
            return remote(path, |fs| fs.canonicalize(path));
        }
        std::fs::canonicalize(path)
    }

    /// Copies a file, also between this computer and an SSH vault. Either side stays in memory
    /// only for the length of the call.
    pub fn copy<P: AsRef<Path>, Q: AsRef<Path>>(from: P, to: Q) -> io::Result<u64> {
        let (from, to) = (from.as_ref(), to.as_ref());
        if !is_remote(from) && !is_remote(to) {
            return std::fs::copy(from, to);
        }
        let data = read(from)?;
        write(to, &data)?;
        Ok(data.len() as u64)
    }
}

/// `Path::exists` and friends, for paths that may be remote.
pub trait VfsPathExt {
    fn v_exists(&self) -> bool;
    fn v_is_file(&self) -> bool;
    fn v_is_dir(&self) -> bool;
    fn v_metadata(&self) -> io::Result<Metadata>;
    fn v_symlink_metadata(&self) -> io::Result<Metadata>;
    fn v_canonicalize(&self) -> io::Result<PathBuf>;
}

impl VfsPathExt for Path {
    fn v_exists(&self) -> bool {
        if is_remote(self) {
            fs::metadata(self).is_ok()
        } else {
            self.exists()
        }
    }
    fn v_is_file(&self) -> bool {
        if is_remote(self) {
            fs::metadata(self).is_ok_and(|metadata| metadata.is_file())
        } else {
            self.is_file()
        }
    }
    fn v_is_dir(&self) -> bool {
        if is_remote(self) {
            fs::metadata(self).is_ok_and(|metadata| metadata.is_dir())
        } else {
            self.is_dir()
        }
    }
    fn v_metadata(&self) -> io::Result<Metadata> {
        fs::metadata(self)
    }
    fn v_symlink_metadata(&self) -> io::Result<Metadata> {
        fs::symlink_metadata(self)
    }
    fn v_canonicalize(&self) -> io::Result<PathBuf> {
        fs::canonicalize(self)
    }
}

/// One entry of a [`WalkDir`] traversal.
#[derive(Clone, Debug)]
pub struct WalkEntry {
    path: PathBuf,
    depth: usize,
    file_type: FileType,
    /// Remote listings already carry the metadata; local entries read it on demand.
    metadata: Option<Metadata>,
}

impl WalkEntry {
    fn local(entry: &walkdir::DirEntry) -> Self {
        Self {
            path: entry.path().to_path_buf(),
            depth: entry.depth(),
            file_type: entry.file_type().into(),
            metadata: None,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn into_path(self) -> PathBuf {
        self.path
    }
    pub fn file_name(&self) -> &OsStr {
        self.path.file_name().unwrap_or(self.path.as_os_str())
    }
    pub fn depth(&self) -> usize {
        self.depth
    }
    pub fn file_type(&self) -> FileType {
        self.file_type
    }
    pub fn metadata(&self) -> io::Result<Metadata> {
        match &self.metadata {
            Some(metadata) => Ok(metadata.clone()),
            None => std::fs::symlink_metadata(&self.path).map(Into::into),
        }
    }
}

type WalkFilter<'a> = Box<dyn FnMut(&WalkEntry) -> bool + 'a>;

/// Recursive traversal with the part of the `walkdir` API the vault code uses. Local paths are
/// walked by `walkdir` itself; remote paths are listed over SFTP. Symlinked directories are not
/// followed.
pub struct WalkDir {
    root: PathBuf,
    min_depth: usize,
}

impl WalkDir {
    pub fn new<P: AsRef<Path>>(root: P) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
            min_depth: 0,
        }
    }

    pub fn min_depth(mut self, depth: usize) -> Self {
        self.min_depth = depth;
        self
    }
}

impl IntoIterator for WalkDir {
    type Item = io::Result<WalkEntry>;
    type IntoIter = WalkIter<'static>;

    fn into_iter(self) -> Self::IntoIter {
        let kind = if is_remote(&self.root) {
            WalkKind::Remote(RemoteWalk {
                root: Some(self.root),
                min_depth: self.min_depth,
                stack: Vec::new(),
                errors: Vec::new(),
            })
        } else {
            WalkKind::Local(
                walkdir::WalkDir::new(self.root)
                    .min_depth(self.min_depth)
                    .into_iter(),
            )
        };
        WalkIter { kind, filter: None }
    }
}

pub struct WalkIter<'a> {
    kind: WalkKind,
    filter: Option<WalkFilter<'a>>,
}

enum WalkKind {
    Local(walkdir::IntoIter),
    Remote(RemoteWalk),
}

impl<'a> WalkIter<'a> {
    /// Skips the entries `predicate` rejects, and does not descend into rejected directories.
    pub fn filter_entry<'b, P>(self, mut predicate: P) -> WalkIter<'b>
    where
        P: FnMut(&WalkEntry) -> bool + 'b,
        'a: 'b,
    {
        let filter: WalkFilter<'b> = match self.filter {
            Some(mut first) => Box::new(move |entry| first(entry) && predicate(entry)),
            None => Box::new(predicate),
        };
        WalkIter {
            kind: self.kind,
            filter: Some(filter),
        }
    }
}

impl Iterator for WalkIter<'_> {
    type Item = io::Result<WalkEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.kind {
            // Same pruning as `walkdir::FilterEntry`.
            WalkKind::Local(walk) => loop {
                let entry = match walk.next()? {
                    Ok(entry) => entry,
                    Err(error) => return Some(Err(error.into())),
                };
                let converted = WalkEntry::local(&entry);
                if let Some(filter) = self.filter.as_mut() {
                    if !filter(&converted) {
                        if entry.file_type().is_dir() {
                            walk.skip_current_dir();
                        }
                        continue;
                    }
                }
                return Some(Ok(converted));
            },
            WalkKind::Remote(walk) => walk.next(self.filter.as_mut()),
        }
    }
}

struct RemoteWalk {
    /// Taken on the first step, when the root itself is looked up.
    root: Option<PathBuf>,
    min_depth: usize,
    stack: Vec<WalkEntry>,
    /// Listing failures to report before the traversal continues.
    errors: Vec<io::Error>,
}

impl RemoteWalk {
    fn next(&mut self, mut filter: Option<&mut WalkFilter<'_>>) -> Option<io::Result<WalkEntry>> {
        if let Some(root) = self.root.take() {
            match fs::metadata(&root) {
                Ok(metadata) => self.stack.push(WalkEntry {
                    path: root,
                    depth: 0,
                    file_type: metadata.file_type,
                    metadata: Some(metadata),
                }),
                Err(error) => return Some(Err(error)),
            }
        }
        loop {
            if let Some(error) = self.errors.pop() {
                return Some(Err(error));
            }
            let entry = self.stack.pop()?;
            if let Some(filter) = filter.as_mut() {
                if !filter(&entry) {
                    continue;
                }
            }
            if entry.file_type.is_dir() {
                match fs::read_dir(&entry.path) {
                    Ok(children) => {
                        let mut children: Vec<WalkEntry> = children
                            .filter_map(Result::ok)
                            .filter_map(|child| {
                                let metadata = child.metadata().ok()?;
                                Some(WalkEntry {
                                    path: child.path(),
                                    depth: entry.depth + 1,
                                    file_type: metadata.file_type,
                                    metadata: Some(metadata),
                                })
                            })
                            .collect();
                        // Reverse order, so the stack hands them out sorted by name.
                        children.sort_by(|a, b| b.path.cmp(&a.path));
                        self.stack.extend(children);
                    }
                    Err(error) => self.errors.push(error),
                }
            }
            if entry.depth >= self.min_depth {
                return Some(Ok(entry));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_paths_keep_std_behaviour() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("Note.md");
        fs::write(&note, "hello").unwrap();
        assert_eq!(fs::read_to_string(&note).unwrap(), "hello");
        assert_eq!(fs::read(&note).unwrap(), b"hello");
        assert!(note.v_exists() && note.v_is_file() && !note.v_is_dir());
        let metadata = fs::metadata(&note).unwrap();
        assert_eq!(metadata.len(), 5);
        assert!(metadata.is_file() && metadata.modified().is_ok());
        assert_eq!(read_head(&note, 2).unwrap(), b"he");

        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        assert_eq!(
            fs::create_dir(dir.path().join("a")).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        fs::rename(&note, dir.path().join("a/b/Moved.md")).unwrap();
        assert_eq!(fs::read(&note).unwrap_err().kind(), io::ErrorKind::NotFound);
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["a"]);
        fs::remove_dir_all(dir.path().join("a")).unwrap();
        assert!(!dir.path().join("a").v_exists());
    }

    #[test]
    fn local_walks_prune_filtered_directories() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".hidden")).unwrap();
        std::fs::create_dir_all(dir.path().join("Work")).unwrap();
        std::fs::write(dir.path().join(".hidden/secret.md"), "x").unwrap();
        std::fs::write(dir.path().join("Work/plan.md"), "x").unwrap();
        std::fs::write(dir.path().join("root.md"), "x").unwrap();
        let mut found: Vec<String> = WalkDir::new(dir.path())
            .into_iter()
            .filter_entry(|entry| {
                entry.depth() == 0 || !entry.file_name().to_string_lossy().starts_with('.')
            })
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        found.sort();
        assert_eq!(found, ["plan.md", "root.md"]);
        assert_eq!(
            WalkDir::new(dir.path())
                .min_depth(1)
                .into_iter()
                .filter_map(Result::ok)
                .filter(|entry| entry.depth() == 0)
                .count(),
            0
        );
    }

    #[test]
    fn remote_paths_fail_without_a_connection_instead_of_touching_the_disk() {
        let path = Path::new("/__helix_ssh__/nobody@unconnected.invalid:22/vault/Note.md");
        for error in [
            fs::read(path).map(drop).unwrap_err(),
            fs::write(path, "data").unwrap_err(),
            fs::create_dir_all(path.parent().unwrap()).unwrap_err(),
            fs::metadata(path).map(drop).unwrap_err(),
            fs::read_dir(path).map(drop).unwrap_err(),
        ] {
            assert_eq!(error.kind(), io::ErrorKind::NotConnected);
        }
        assert!(!path.v_exists());
        assert!(!Path::new("/__helix_ssh__").exists());
        assert!(WalkDir::new(path).into_iter().next().unwrap().is_err());
    }

    #[test]
    fn renames_never_cross_between_disk_and_server() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("a.md");
        std::fs::write(&local, "x").unwrap();
        let remote = Path::new("/__helix_ssh__/nobody@unconnected.invalid:22/vault/a.md");
        assert_eq!(
            fs::rename(&local, remote).unwrap_err().kind(),
            io::ErrorKind::CrossesDevices
        );
        assert!(local.exists());
    }
}
