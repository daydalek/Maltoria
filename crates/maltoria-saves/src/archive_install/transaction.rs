//! Same-volume staging and crash receipt. Registration is the caller's commit.
use super::{create_file, mkdir_at, valid_entrypoint};
use crate::{folded_path, invalid, portable_relative, safe_component, scan};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::{
    ffi::CString,
    fs::{self, File},
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
};
#[cfg(target_os = "macos")]
use unicode_normalization::UnicodeNormalization;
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
        Self::open_expected(path, None)
    }
    pub(super) fn open_expected(input: &Path, expected: Option<(u64, u64)>) -> io::Result<Self> {
        let path = fs::canonicalize(input)?;
        if expected.is_some() && input != path {
            return Err(invalid("approved library path changed"));
        }

        if path.parent().is_none() {
            return Err(invalid("cannot use filesystem root as library"));
        }
        let fd = scan::open_abs(&path, true)?;
        if let Some(node) = expected {
            let m = fd.metadata()?;
            if (m.dev(), m.ino()) != node {
                return Err(invalid("approved library directory changed"));
            }
        }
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
    owned: Inventory,
    payloads: BTreeMap<String, [u8; 32]>,
}
impl Stage {
    pub(super) fn path_leaf(&self)->&str{&self.stage_name}
    pub(super) fn new(root: Root) -> io::Result<Self> {
        root.verify()?;
        let id = Uuid::new_v4();
        let stage_name = format!("{STAGING}{id}");
        let fd = mkdir_at(&root.fd, &stage_name)?;
        fd.try_lock().map_err(io::Error::from)?;
        let stage = Self {
            owned: Inventory::new(),
            payloads: BTreeMap::new(),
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
    pub(super) fn verify_root(&self, path: &Path, node: (u64, u64)) -> io::Result<()> {
        let m = self.root.fd.metadata()?;
        if self.root.path != path || (m.dev(), m.ino()) != node {
            return Err(invalid("approved install root changed"));
        }
        self.verify()
    }
    pub(super) fn track(&mut self, path: &str, file: &File) -> io::Result<()> {
        self.owned.insert(inventory_key(path), stamp(file)?);
        Ok(())
    }
    pub(super) fn track_payload(
        &mut self,
        path: &str,
        file: &File,
        result: io::Result<[u8; 32]>,
    ) -> io::Result<()> {
        // Keep tracking partial writes on extraction errors.
        self.track(path, file)?;
        self.payloads.insert(inventory_key(path), result?);
        Ok(())
    }
    fn verify_payloads(&self, verified_entry: Option<&str>) -> io::Result<()> {
        for (path, expected) in &self.payloads {
            if Some(path.as_str()) != verified_entry
                && file_digest(&self.fd, path, &self.owned[path])? != *expected
            {
                return Err(invalid("staged game contents changed"));
            }
        }
        Ok(())
    }
    // fclonefileat creates exclusively but returns no descriptor. Snapshot the
    // new entry without following links before attempting the fallible open.
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn open_clone(
        &mut self,
        path: &str,
        parent: &File,
        name: &str,
        source: &fs::Metadata,
        open: impl FnOnce(&File, &str) -> io::Result<File>,
    ) -> io::Result<File> {
        let m = scan::entry_stat(parent, name)?;
        if m.st_mode & libc::S_IFMT != libc::S_IFREG || m.st_nlink != 1
            || m.st_uid != source.uid() || m.st_mode & 0o7777 != 0o600
            || m.st_size as u64 != source.len() || m.st_dev as u64 != source.dev()
            || m.st_ino == source.ino()
        {
            return Err(invalid("unexpected staged clone"));
        }
        let expected = self.owned.entry(inventory_key(path)).or_insert(Stamp {
            identity: Identity { dev: m.st_dev as u64, ino: m.st_ino },
            file: Some((m.st_size as u64, m.st_mtime, m.st_mtime_nsec, m.st_ctime, m.st_ctime_nsec)),
        });
        let file = open(parent, name)?;
        if stamp(&file)? != *expected {
            return Err(invalid("staged clone replaced"));
        }
        Ok(file)
    }
    pub(super) fn proof(&self, entry: &str) -> io::Result<String> {
        self.verify()?;
        if inventory(&self.fd, self.root.mount)? != self.owned {
            return Err(invalid("staged game contents changed"));
        }
        proof(
            &self.fd,
            self.id,
            &self.owned,
            entry,
            self.payloads.get(&inventory_key(entry)),
        )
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
            version: 2,
            proof: self.proof(entry)?,
            id: self.id,
            root: identity(&self.root.fd)?,
            staged: identity(&self.fd)?,
            directory: directory.into(),
            entry: entry.into(),
        };
        // The selected entry was just checked by proof(). Check every other
        // payload here, not when merely recording a registration intent.
        self.verify_payloads(Some(&inventory_key(entry)))?;
        write_receipt(&self.root, &receipt)?;
        self.verify()?;
        if let Err(error) = rename_exclusive(&self.root.fd, &self.stage_name, directory) {
            // Release only our unpublished receipt so the same stage can retry.
            if self.verify().is_ok() {
                let name = journal_name(self.id);
                let (got, opened) = read_receipt(&self.root, &name)?;
                if got.proof == receipt.proof
                    && got.id == self.id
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
            if remove_owned(&self.fd, self.root.mount, &self.owned, || self.verify_payloads(None)).is_ok()
                && self.verify().is_ok()
            {
                let _ = unlink(&self.root.fd, &self.stage_name, libc::AT_REMOVEDIR);
            }
        }
    }
}

pub(super) fn unlink(parent: &File, name: &str, flags: libc::c_int) -> io::Result<()> {
    let name = CString::new(name).map_err(|_| invalid("invalid cleanup name"))?;
    if unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
// Capture identities from the descriptors created by extraction. Never infer
// ownership from the list of children found at cleanup time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Stamp {
    identity: Identity,
    file: Option<(u64, i64, i64, i64, i64)>,
}
type Inventory = BTreeMap<String, Stamp>;

// Preserve the exact spelling on byte-oriented filesystems. Apple filesystems
// may return a canonically decomposed spelling for a composed input.
fn inventory_key(path: &str) -> String {
    #[cfg(target_os = "macos")]
    {
        path.nfc().collect()
    }
    #[cfg(not(target_os = "macos"))]
    {
        path.to_owned()
    }
}
fn stamp(fd: &File) -> io::Result<Stamp> {
    let m = fd.metadata()?;
    let file = if m.is_dir() {
        None
    } else if m.is_file() && m.nlink() == 1 {
        Some((
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        ))
    } else {
        return Err(invalid("unexpected staged link or special file"));
    };
    Ok(Stamp {
        identity: identity(fd)?,
        file,
    })
}
fn inventory(root: &File, mount: u64) -> io::Result<Inventory> {
    inventory_with_names(root, mount, None)
}
fn inventory_with_names(root: &File, mount: u64, mut names: Option<&mut std::collections::BTreeMap<String,String>>) -> io::Result<Inventory> {
    fn walk(
        dir: &File,
        mount: u64,
        prefix: &str,
        items: &mut Inventory,
        names: &mut Option<&mut std::collections::BTreeMap<String,String>>,
        budget: &mut usize,
    ) -> io::Result<()> {
        for name in scan::names_native(dir, super::MAX_ENTRIES)? {
            let path = format!("{prefix}{name}");
            *budget = budget
                .checked_sub(path.len())
                .ok_or_else(|| invalid("staged path budget exceeded"))?;
            if items.len() >= super::MAX_ENTRIES || !portable_relative(&path) {
                return Err(invalid("unexpected staged path"));
            }
            let node = scan::openat(dir, &name, libc::O_RDONLY)?;
            let observed = stamp(&node)?;
            let is_dir = observed.file.is_none();
            if scan::mount_id(&node)? != mount
                || items.insert(inventory_key(&path), observed).is_some()
            {
                return Err(invalid("staged mount or name changed"));
            }
            if let Some(map) = names { map.insert(inventory_key(&path), path.clone()); }
            if is_dir {
                walk(&node, mount, &format!("{path}/"), items, names, budget)?;
            }
        }
        Ok(())
    }
    let mut items = Inventory::new();
    let mut budget = super::MAX_PATH_BYTES;
    walk(root, mount, "", &mut items, &mut names, &mut budget)?;
    Ok(items)
}
fn proof(
    dir: &File,
    id: Uuid,
    items: &Inventory,
    entry: &str,
    expected: Option<&[u8; 32]>,
) -> io::Result<String> {
    let mut hash = Sha256::new();
    hash.update(serde_json::to_vec(&(id, identity(dir)?, items, entry)).map_err(invalid_json)?);
    let mut file = super::open_relative(dir, entry)?;
    let initial = stamp(&file)?;
    let Some((size, ..)) = initial.file else {
        return Err(invalid("entrypoint is not a regular file"));
    };
    if items.get(&inventory_key(entry)) != Some(&initial) {
        return Err(invalid("entrypoint identity changed"));
    }
    if let Some(expected) = expected {
        // Preserve the receipt encoding while checking the staged executable
        // in the same pass as the registration proof.
        let digest = super::stream_exact(
            &mut file,
            &mut hash,
            size,
            &super::AtomicBool::new(false),
        )?;
        if digest != *expected {
            return Err(invalid("staged executable changed"));
        }
    } else {
        io::copy(&mut file, &mut hash)?;
    }
    if stamp(&file)? != initial {
        return Err(invalid("entrypoint changed while hashing"));
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn file_digest(dir: &File, path: &str, expected: &Stamp) -> io::Result<[u8; 32]> {
    let Some((size, ..)) = expected.file else {
        return Err(invalid("expected a regular file"));
    };
    let file = super::open_relative(dir, path)?;
    if stamp(&file)? != *expected {
        return Err(invalid("file changed before hashing"));
    }
    let mut hash = Sha256::new();
    if io::copy(&mut (&file).take(size), &mut hash)? != size || stamp(&file)? != *expected {
        return Err(invalid("file changed while hashing"));
    }
    Ok(hash.finalize().into())
}

fn is_finder_metadata(path: &str) -> bool {
    path == ".DS_Store" || path.ends_with("/.DS_Store")
}

// The filtered flat output shares its directory with archive inputs.
// Those inputs are retired separately before the final inventory check.
fn output_inventory(dir: &File, mount: u64, exclude: &[&str]) -> io::Result<Inventory> {
    let mut items = inventory(dir, mount)?;
    for name in exclude {
        items.remove(&inventory_key(name));
    }
    items.retain(|path, _| !is_finder_metadata(path));
    Ok(items)
}

pub(super) fn output_snapshot(dir: &File, mount: u64, exclude: &[&str]) -> io::Result<[u8; 32]> {
    let items = output_inventory(dir, mount, exclude)?;
    output_digest(&items, metadata_digest(&items)?, |path, stamp| {
        file_digest(dir, path, stamp)
    })
}

fn metadata_digest(items: &Inventory) -> io::Result<[u8; 32]> {
    Ok(Sha256::digest(serde_json::to_vec(items)?).into())
}

/// Without a stage, this is only a before/after inventory comparison, not
/// permission to delete. A completed stage supplies the bytes actually imported.
pub(super) fn staged_output_snapshot(
    dir: &File,
    mount: u64,
    exclude: &[&str],
    stage: Option<&Stage>,
) -> io::Result<([u8; 32], Option<[u8; 32]>)> {
    let items = output_inventory(dir, mount, exclude)?;
    let metadata = metadata_digest(&items)?;
    let Some(stage) = stage else {
        return Ok((metadata, None));
    };
    let staged_files = stage.payloads.keys()
        .filter(|path| !is_finder_metadata(path))
        .count();
    if items.values().filter(|stamp| stamp.file.is_some()).count() != staged_files {
        return Err(invalid("extraction output file count changed"));
    }
    let receipt = output_digest(&items, metadata, |path, stamp| {
        let size = stage.owned.get(path).and_then(|item| item.file).map(|file| file.0);
        if size != stamp.file.map(|file| file.0) {
            return Err(invalid("extraction output path or size changed"));
        }
        stage.payloads.get(path).copied()
            .ok_or_else(|| invalid("missing staged payload"))
    })?;
    Ok((metadata, Some(receipt)))
}

fn output_digest(
    items: &Inventory,
    metadata: [u8; 32],
    digest: impl Fn(&str, &Stamp) -> io::Result<[u8; 32]>,
) -> io::Result<[u8; 32]> {
    // Old metadata-only snapshots cannot authorize deleting payload files.
    let mut hash = Sha256::new();
    hash.update(metadata);
    for (path, stamp) in items {
        if stamp.file.is_some() {
            hash.update(digest(path, stamp)?);
        }
    }
    Ok(hash.finalize().into())
}

pub(super) fn remove_output(dir: &File, mount: u64, expected: [u8; 32]) -> io::Result<()> {
    let items = inventory(dir, mount)?;
    if items.is_empty() {
        return Ok(());
    }
    let mut filtered = items.clone();
    filtered.retain(|path, _| !is_finder_metadata(path));
    if !filtered.is_empty() {
        let metadata = metadata_digest(&filtered)?;
        if metadata == expected
            || output_digest(&filtered, metadata, |path, stamp| file_digest(dir, path, stamp))?
                != expected
        {
            return Err(invalid("preserving changed extraction output"));
        }
    }
    remove_owned(dir, mount, &items, || Ok(()))
}

fn remove_owned(
    dir: &File,
    mount: u64,
    owned: &Inventory,
    verify: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let mut names = std::collections::BTreeMap::new();
    if inventory_with_names(dir, mount, Some(&mut names))? != *owned {
        return Err(invalid("unknown contents in staging directory"));
    }
    verify()?;
    for (path, expected) in owned.iter().rev() {
        let (parent, leaf) = super::parent_of(dir, &names[path])?;
        let node = scan::openat(&parent, leaf, libc::O_RDONLY)?;
        if scan::mount_id(&node)? != mount || stamp(&node)? != *expected {
            return Err(invalid("staged cleanup path changed"));
        }
        unlink(
            &parent,
            leaf,
            if expected.file.is_none() {
                libc::AT_REMOVEDIR
            } else {
                0
            },
        )?;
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    version: u8,
    proof: String,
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
    // A failed parent sync can leave the exact journal already published.
    match read_receipt(root, &name) {
        Ok((existing, _)) if &existing == r => return root.fd.sync_all(),
        Ok(_) => return Err(invalid("conflicting installation receipt")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let data = serde_json::to_vec(r).map_err(invalid_json)?;
    let draft = format!("{name}.{}.tmp", Uuid::new_v4());
    let mut fd = create_file(&root.fd, &draft)?;
    let publish = fd
        .write_all(&data)
        .and_then(|()| fd.sync_all())
        .and_then(|()| rename_exclusive(&root.fd, &draft, &name));
    if let Err(e) = publish {
        if let Ok(current) = scan::openat(&root.fd, &draft, libc::O_RDONLY)
            && identity(&current)? == identity(&fd)?
        {
            let _ = unlink(&root.fd, &draft, 0);
        }
        return Err(e);
    }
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
    if r.version != 2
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

pub(super) fn rename_exclusive(parent: &File, from: &str, to: &str) -> io::Result<()> {
    let from = CString::new(from).map_err(|_| invalid("invalid rename source"))?;
    let to = CString::new(to).map_err(|_| invalid("invalid rename target"))?;
    crate::publication::rename_noreplace_at(parent, &from, parent, &to)
}

/// Physical identities obtained from the inventory whose receipt proof was
/// reverified. Consumers must compare them with their own opened descriptors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RegistrationTargets {
    pub game: (u64, u64),
    pub executable: (u64, u64),
    pub executable_stamp: (u64, i64, i64, i64, i64),
}

#[derive(Clone, Debug)]
pub struct CommittedInstall {
    root: PathBuf,
    directory: PathBuf,
    entrypoint: PathBuf,
    receipt: Receipt,
    targets: RegistrationTargets,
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
        let items = inventory(&fd, root.mount)?;
        if proof(&fd, receipt.id, &items, &receipt.entry, None)? != receipt.proof {
            return Err(invalid("installed game does not match the receipt"));
        }
        let executable = items
            .get(&inventory_key(&receipt.entry))
            .ok_or_else(|| invalid("missing verified executable"))?;
        let targets = RegistrationTargets {
            game: (receipt.staged.dev, receipt.staged.ino),
            executable: (executable.identity.dev, executable.identity.ino),
            executable_stamp: executable
                .file
                .ok_or_else(|| invalid("invalid verified executable stamp"))?,
        };
        let directory = root.path.join(&receipt.directory);
        let entrypoint = directory.join(&receipt.entry);
        Ok(Self {
            root: root.path.clone(),
            directory,
            entrypoint,
            receipt,
            targets,
        })
    }
    pub fn registration_targets(&self) -> RegistrationTargets {
        self.targets
    }
    pub fn registration_proof(&self) -> &str {
        &self.receipt.proof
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
    /// Bind only a verified published install to its acknowledged catalogue
    /// entry. No title, source label or inferred helper ID grants ownership.
    pub fn completed_ownership(
        &self,
        work: Uuid,
        container: &Path,
        container_node: (u64, u64),
        actual_entry_id: String,
    ) -> io::Result<super::local_removal::InstallOwnership> {
        Root::open_expected(container, Some(container_node))?.verify()?;
        let library_node = (self.receipt.root.dev, self.receipt.root.ino);
        let root = Root::open_expected(&self.root, Some(library_node))?;
        let current = Self::from_receipt(&root, self.receipt.clone())?;
        let ownership = super::local_removal::InstallOwnership {
            version: 1, work, transaction: self.receipt.id, entry_id: actual_entry_id,
            container: container.to_owned(), library: self.root.clone(),
            directory: current.directory, executable: current.entrypoint,
            container_node, library_node, game_node: current.targets.game,
            executable_node: current.targets.executable, proof: self.receipt.proof.clone(),
        };
        ownership.validate()?;
        Ok(ownership)
    }

    /// Clear only this install receipt after successful persistent app registration.
    /// Calling this a second time after success is harmless.
    pub fn finish_registration(&self) -> io::Result<()> {
        let root = Root::open(&self.root)?;
        if identity(&root.fd)? != self.receipt.root {
            return Err(invalid("install root changed"));
        }
        let guard = root.fd.try_clone()?;
        for attempt in 0..=6 {
            match guard.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if attempt < 6 => {
                    std::thread::sleep(std::time::Duration::from_millis(30 << attempt))
                }
                Err(e) => return Err(e.into()),
            }
        }
        Self::from_receipt(&root, self.receipt.clone())?;
        let name = journal_name(self.receipt.id);
        let (receipt, ident) = match read_receipt(&root, &name) {
            Ok(live) => live,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        if receipt.proof != self.receipt.proof
            || receipt.staged != self.receipt.staged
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

/// Only an app-private intent can authorize removing an unpublished tree.
/// The stage lock excludes a live preparer, including one waiting for a retry.
pub fn discard_unpublished(
    library: &Path,
    id: Uuid,
    entry: &str,
    expected: &str,
) -> io::Result<bool> {
    let root = Root::open(library)?;
    root.fd.try_lock().map_err(io::Error::from)?;
    let name = format!("{STAGING}{id}");
    let fd = match scan::openat(&root.fd, &name, libc::O_DIRECTORY) {
        Ok(fd) => fd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Publication may have won between the caller's initial lookup and
            // taking this lock. Never let that race release a valid intent.
            return match read_receipt(&root, &journal_name(id)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                _ => Err(invalid(
                    "installation already published or receipt needs review",
                )),
            };
        }
        Err(e) => return Err(e),
    };
    fd.try_lock().map_err(io::Error::from)?;
    if scan::mount_id(&fd)? != root.mount {
        return Err(invalid("staging mount changed"));
    }
    let items = inventory(&fd, root.mount)?;
    if proof(&fd, id, &items, entry, None)? != expected {
        return Err(invalid("unpublished staging proof changed"));
    }
    let journal = journal_name(id);
    let receipt = match read_receipt(&root, &journal) {
        Ok((r, node)) if r.proof == expected && r.staged == identity(&fd)? && r.entry == entry => {
            Some(node)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        _ => return Err(invalid("unpublished receipt changed")),
    };
    root.verify()?;
    if identity(&scan::openat(&root.fd, &name, libc::O_DIRECTORY)?)? != identity(&fd)? {
        return Err(invalid("stage changed"));
    }
    if let Some(node) = receipt {
        if identity(&scan::openat(&root.fd, &journal, libc::O_RDONLY)?)? != node {
            return Err(invalid("journal changed"));
        }
        unlink(&root.fd, &journal, 0)?;
        root.fd.sync_all()?;
    }
    remove_owned(&fd, root.mount, &items, || Ok(()))?;
    if identity(&scan::openat(&root.fd, &name, libc::O_DIRECTORY)?)? == identity(&fd)? {
        unlink(&root.fd, &name, libc::AT_REMOVEDIR)?;
        root.fd.sync_all()?;
    }
    Ok(true)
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
        // A caller requesting a complete inventory must know it is incomplete.
        // Per-work recovery handles failures independently, using private intents.
        let (r, _) = read_receipt(&root, &name)?;
        installs.push(CommittedInstall::from_receipt(&root, r)?);
    }
    root.verify()?;
    installs.sort_by_key(CommittedInstall::transaction_id);
    Ok(installs)
}
