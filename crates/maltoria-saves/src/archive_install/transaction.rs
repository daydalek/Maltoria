//! Same-volume staging and crash receipt. Registration is the caller's commit.
use super::{create_file, mkdir_at, valid_entrypoint};
use crate::{folded_path, invalid, portable_relative, safe_component, scan};
use serde::{Deserialize, Serialize};
use std::{
    ffi::CString,
    fs::{self, File},
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const STAGING: &str = ".maltoria-archive-stage-";
const JOURNAL: &str = ".maltoria-archive-pending-";
const RESERVED: &str = ".maltoria-archive-";
const MAX_JOURNAL: u64 = 16384;
const MAX_JOURNALS: usize = 256;

pub(super) struct Root {
    pub(super) path: PathBuf,
    pub(super) fd: File,
    pub(super) mount: u64,
}
impl Root {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let path = fs::canonicalize(path)?;
        if path.parent().is_none() {
            return Err(invalid("cannot use filesystem root as library"));
        }
        let fd = scan::open_abs(&path, true)?;
        let mount = scan::mount_id(&fd)?;
        Ok(Self { path, fd, mount })
    }
    pub(super) fn verify(&self) -> io::Result<()> {
        let live = scan::open_abs(&self.path, true)?;
        if identity(&live)? != identity(&self.fd)? || scan::mount_id(&live)? != self.mount {
            return Err(invalid("library directory changed"));
        }
        Ok(())
    }
}
pub(super) struct Stage {
    root: Root,
    pub(super) fd: File,
    id: Uuid,
    stage_name: String,
}
impl Stage {
    pub(super) fn new(root: Root) -> io::Result<Self> {
        root.verify()?;
        let id = Uuid::new_v4();
        let stage_name = format!("{STAGING}{id}");
        let fd = mkdir_at(&root.fd, &stage_name)?;
        let stage = Self {
            root,
            id,
            stage_name,
            fd,
        };
        stage.verify()?;
        Ok(stage)
    }
    pub(super) fn verify(&self) -> io::Result<()> {
        self.root.verify()?;
        let live = scan::openat(&self.root.fd, &self.stage_name, libc::O_DIRECTORY)?;
        if identity(&live)? != identity(&self.fd)? || scan::mount_id(&live)? != self.root.mount {
            return Err(invalid("staged install directory changed"));
        }
        Ok(())
    }
    pub(super) fn transaction_id(&self) -> Uuid {
        self.id
    }
    pub(super) fn commit(&self, directory: &str, entry: &str) -> io::Result<CommittedInstall> {
        validate_names(directory, entry)?;
        // Open an independent descriptor, so dropping the guard releases the lock even
        // when a still-prepared stage is retained for a retry.
        let guard = scan::open_abs(&self.root.path, true)?;
        if identity(&guard)? != identity(&self.root.fd)? {
            return Err(invalid("library directory changed"));
        }
        // Coordinate Maltoria installs, including case-fold checks on Linux.
        guard.try_lock().map_err(io::Error::from)?;
        self.verify()?;
        if !valid_entrypoint(&self.fd, entry)? {
            return Err(invalid("selected entrypoint changed"));
        }
        let folded = folded_path(directory);
        for node in fs::read_dir(&self.root.path)? {
            if node?
                .file_name()
                .to_str()
                .is_some_and(|n| folded_path(n) == folded)
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "install destination already exists",
                ));
            }
        }
        let receipt = Receipt {
            version: 1,
            id: self.id,
            root: identity(&self.root.fd)?,
            staged: identity(&self.fd)?,
            directory: directory.into(),
            entry: entry.into(),
        };
        write_receipt(&self.root, &receipt)?;
        self.verify()?;
        if let Err(error) = rename_exclusive(&self.root.fd, &self.stage_name, directory) {
            // A racing destination won after the preflight; it is never overwritten. Undo
            // only our as-yet-unpublished receipt so the same stage can try another name.
            if error.kind() == io::ErrorKind::AlreadyExists {
                self.verify()?;
                let name = journal_name(self.id);
                let (got, opened) = read_receipt(&self.root, &name)?;
                if got.id == self.id
                    && got.root == receipt.root
                    && got.staged == receipt.staged
                    && got.directory == directory
                    && got.entry == entry
                    && identity(&scan::openat(&self.root.fd, &name, libc::O_RDONLY)?)? == opened
                {
                    unlink(&self.root.fd, &name, 0)?;
                    self.root.fd.sync_all()?;
                } else {
                    return Err(invalid(
                        "archive receipt no longer matches the staged install",
                    ));
                }
            }
            return Err(error);
        }
        // Once rename succeeded, never remove this directory on any subsequent
        // failure. The receipt will reconcile the app library after a crash.
        self.root.fd.sync_all()?;
        CommittedInstall::from_receipt(&self.root, receipt)
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        // A successful rename makes verification fail, so final installs are
        // never recursively deleted. Avoid cleanup of replaced or detached paths.
        if self.verify().is_ok() {
            if remove_contents(&self.fd, self.root.mount, 0).is_ok() && self.verify().is_ok() {
                let _ = unlink(&self.root.fd, &self.stage_name, libc::AT_REMOVEDIR);
            }
        }
    }
}

fn unlink(parent: &File, name: &str, flags: libc::c_int) -> io::Result<()> {
    let name = CString::new(name).map_err(|_| invalid("invalid cleanup name"))?;
    if unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
fn remove_contents(dir: &File, mount: u64, depth: u8) -> io::Result<()> {
    if depth > 128 || scan::mount_id(dir)? != mount {
        return Err(invalid("staged cleanup crossed a mount or depth limit"));
    }
    for name in scan::names_native(dir, super::MAX_ENTRIES)? {
        let node = scan::openat(dir, &name, libc::O_RDONLY)?;
        if scan::mount_id(&node)? != mount {
            return Err(invalid("staged cleanup crossed a mount"));
        }
        let m = node.metadata()?;
        if m.is_dir() {
            remove_contents(&node, mount, depth + 1)?;
        } else if !m.is_file() || m.nlink() != 1 {
            return Err(invalid("staged cleanup found a link or special file"));
        }
        let same = scan::openat(dir, &name, libc::O_RDONLY)?;
        if identity(&same)? != identity(&node)? {
            return Err(invalid("staged cleanup path changed"));
        }
        unlink(dir, &name, if m.is_dir() { libc::AT_REMOVEDIR } else { 0 })?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Identity {
    dev: u64,
    ino: u64,
}
fn identity(file: &File) -> io::Result<Identity> {
    let m = file.metadata()?;
    Ok(Identity {
        dev: m.dev(),
        ino: m.ino(),
    })
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    version: u8,
    id: Uuid,
    root: Identity,
    staged: Identity,
    directory: String,
    entry: String,
}

fn validate_names(directory: &str, entry: &str) -> io::Result<()> {
    if !safe_component(directory)
        || folded_path(directory).starts_with(RESERVED)
        || entry.is_empty()
        || !portable_relative(entry)
    {
        return Err(invalid("invalid install destination or entrypoint"));
    }
    Ok(())
}
fn journal_name(id: Uuid) -> String {
    format!("{JOURNAL}{id}.json")
}

fn write_receipt(root: &Root, r: &Receipt) -> io::Result<()> {
    let name = journal_name(r.id);
    let draft = format!("{name}.tmp");
    let mut fd = create_file(&root.fd, &draft)?;
    let data = serde_json::to_vec(r).map_err(invalid_json)?;
    fd.write_all(&data)?;
    fd.sync_all()?;
    rename_exclusive(&root.fd, &draft, &name)?;
    root.fd.sync_all()
}

fn read_receipt(root: &Root, name: &str) -> io::Result<(Receipt, Identity)> {
    let fd = scan::openat(&root.fd, name, libc::O_RDONLY)?;
    let m = fd.metadata()?;
    if !m.is_file() || m.len() > MAX_JOURNAL || m.nlink() != 1 || scan::mount_id(&fd)? != root.mount
    {
        return Err(invalid("invalid archive install receipt"));
    }
    let opened = identity(&fd)?;
    let mut buf = Vec::with_capacity(m.len() as usize);
    fd.take(MAX_JOURNAL + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_JOURNAL {
        return Err(invalid("oversized archive install receipt"));
    }
    let r: Receipt = serde_json::from_slice(&buf).map_err(invalid_json)?;
    if r.version != 1
        || r.id.get_version_num() != 4
        || name != journal_name(r.id)
        || r.root != identity(&root.fd)?
        || r.staged.dev != r.root.dev
    {
        return Err(invalid("archive install receipt binding changed"));
    }
    validate_names(&r.directory, &r.entry)?;
    Ok((r, opened))
}
fn invalid_json(_: serde_json::Error) -> io::Error {
    invalid("invalid archive install journal")
}

fn rename_exclusive(parent: &File, from: &str, to: &str) -> io::Result<()> {
    let from = CString::new(from).map_err(|_| invalid("invalid rename source"))?;
    let to = CString::new(to).map_err(|_| invalid("invalid rename target"))?;
    let fd = parent.as_raw_fd();
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            fd,
            from.as_ptr(),
            fd,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let result =
        unsafe { libc::renameatx_np(fd, from.as_ptr(), fd, to.as_ptr(), libc::RENAME_EXCL) };
    if result != 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct CommittedInstall {
    root: PathBuf,
    directory: PathBuf,
    entrypoint: PathBuf,
    receipt: Receipt,
}
impl CommittedInstall {
    fn from_receipt(root: &Root, receipt: Receipt) -> io::Result<Self> {
        root.verify()?;
        let fd = scan::openat(&root.fd, &receipt.directory, libc::O_DIRECTORY)?;
        if identity(&fd)? != receipt.staged
            || scan::mount_id(&fd)? != root.mount
            || !valid_entrypoint(&fd, &receipt.entry)?
        {
            return Err(invalid("installed game does not match the receipt"));
        }
        let directory = root.path.join(&receipt.directory);
        let entrypoint = directory.join(&receipt.entry);
        Ok(Self {
            root: root.path.clone(),
            directory,
            entrypoint,
            receipt,
        })
    }
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    pub fn entrypoint(&self) -> &Path {
        &self.entrypoint
    }
    pub fn transaction_id(&self) -> Uuid {
        self.receipt.id
    }
    /// Clear only this install receipt after successful persistent app registration.
    /// Calling this a second time after success is harmless.
    pub fn finish_registration(&self) -> io::Result<()> {
        let root = Root::open(&self.root)?;
        if identity(&root.fd)? != self.receipt.root {
            return Err(invalid("install root changed"));
        }
        let guard = root.fd.try_clone()?;
        guard.try_lock().map_err(io::Error::from)?;
        Self::from_receipt(&root, self.receipt.clone())?;
        let name = journal_name(self.receipt.id);
        let (receipt, ident) = match read_receipt(&root, &name) {
            Ok(live) => live,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        if receipt.staged != self.receipt.staged
            || receipt.directory != self.receipt.directory
            || receipt.entry != self.receipt.entry
            || identity(&scan::openat(&root.fd, &name, libc::O_RDONLY)?)? != ident
        {
            return Err(invalid("archive install receipt changed"));
        }
        root.verify()?;
        let name = CString::new(name).expect("UUID journal name is safe");
        if unsafe { libc::unlinkat(root.fd.as_raw_fd(), name.as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        root.fd.sync_all()
    }
}

/// Recover one explicitly bound transaction. A missing receipt is not consent to
/// register another install found in the same library.
pub fn recover_transaction(library_root: &Path, id: Uuid) -> io::Result<Option<CommittedInstall>> {
    let root = Root::open(library_root)?;
    let (receipt, _) = match read_receipt(&root, &journal_name(id)) {
        Ok(record) => record,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let install = CommittedInstall::from_receipt(&root, receipt)?;
    root.verify()?;
    Ok(Some(install))
}

/// List installs whose directory rename happened before registration was
/// acknowledged. Invalid or unpublished receipts never authorize writes or cleanup.
/// The application's retry must be idempotent by transaction_id.
pub fn recover_pending(library_root: &Path) -> io::Result<Vec<CommittedInstall>> {
    let root = Root::open(library_root)?;
    let mut installs = Vec::new();
    let mut candidates = 0;
    for node in fs::read_dir(&root.path)? {
        let Ok(name) = node?.file_name().into_string() else {
            continue;
        };
        if !name.starts_with(JOURNAL) || !name.ends_with(".json") {
            continue;
        }
        candidates += 1;
        if candidates > MAX_JOURNALS {
            return Err(invalid("too many pending archive install receipts"));
        }
        let Ok((r, _)) = read_receipt(&root, &name) else {
            continue;
        };
        if let Ok(install) = CommittedInstall::from_receipt(&root, r) {
            installs.push(install);
        }
    }
    root.verify()?;
    installs.sort_by_key(CommittedInstall::transaction_id);
    Ok(installs)
}
