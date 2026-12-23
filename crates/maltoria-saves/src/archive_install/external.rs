//! Private, per-attempt copies for a user-approved system archive opener.
//! No GUI launch, cloud access, password, install registration or source deletion.
use super::{
    Fingerprint, Root, StagingBudget, StandaloneBudget, create_file, is_exe_name, mkdir_at,
    preflight, stopped,
};
use crate::{folded_path, invalid, safe_component, scan};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{File, Metadata},
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use uuid::Uuid;

mod managed_receipt;

const VOLUMES: &str = "volumes";
const OUTPUT: &str = "result";
const MAX_NAMES: usize = 4096;
const MAX_DEPTH: usize = 12;
const MAX_CHOICES: usize = 64;

/// File handle and digest from the verified local download manifest. Never a cloud path.
pub struct Volume {
    pub name: String,
    pub reader: File,
    pub len: u64,
    pub sha256: String,
}

fn copy_verified(
    input: &mut File,
    output: &mut impl Write,
    mut remaining: u64,
    expected: &str,
    buf: &mut [u8],
    stop: &AtomicBool,
) -> io::Result<()> {
    let mut sha = Sha256::new();
    while remaining > 0 {
        stopped(stop)?;
        let n = remaining.min(buf.len() as u64) as usize;
        input.read_exact(&mut buf[..n])?;
        sha.update(&buf[..n]);
        output.write_all(&buf[..n])?;
        remaining -= n as u64;
    }
    if input.read(&mut buf[..1])? != 0 || format!("{:x}", sha.finalize()) != expected {
        return Err(invalid("external volume no longer matches verified download"));
    }
    Ok(())
}

fn verify_volumes(
    dir: &File,
    mount: u64,
    parts: &[Volume],
    indices: &[usize],
    stop: &AtomicBool,
) -> io::Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let worker = || -> io::Result<()> {
        let mut buf = vec![0; 256 * 1024];
        while let Some(&index) = indices.get(next.fetch_add(1, Ordering::Relaxed)) {
            stopped(stop)?;
            let p = &parts[index];
            let mut file = scan::openat(dir, &p.name, libc::O_RDONLY)?;
            let m = file.metadata()?;
            if !m.is_file() || m.nlink() != 1 || m.len() != p.len || scan::mount_id(&file)? != mount {
                return Err(invalid("external volume changed"));
            }
            copy_verified(&mut file, &mut io::sink(), p.len, &p.sha256, &mut buf, stop)?;
            if Fingerprint::from(&m) != Fingerprint::from(&file.metadata()?) {
                return Err(invalid("external volume changed during verification"));
            }
        }
        Ok(())
    };
    if indices.is_empty() {
        return Ok(());
    }
    // One caller plus at most two helpers. All finish before stage publication.
    std::thread::scope(|scope| {
        let mut helpers = Vec::new();
        for _ in 1..indices.len().min(3) {
            helpers.push(std::thread::Builder::new().spawn_scoped(scope, &worker)?);
        }
        worker()?;
        for helper in helpers {
            helper.join().map_err(|_| io::Error::other("volume verification failed"))??;
        }
        Ok(())
    })
}

/// Persisted locally under an exact job/group/target key. It is a locator, never
/// a launch grant. Only UUID-derived private paths may be reopened.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Bookmark {
    attempt: Uuid,
    nonce: Uuid,
    nodes: [(u64, u64); 3],
    entry: String,
    inputs: Vec<(String, Fingerprint)>,
}

impl Bookmark {
    pub fn workspace_dir_name(&self) -> String {
        format!("extract-{}-{}", self.attempt, self.nonce)
    }

    /// Explicit discard of an entire private attempt, including unfinished output.
    /// Never accept an extraction path chosen by the user or by the extractor.
    pub fn discard(self, data: &Path, names: &BTreeSet<&str>) -> io::Result<()> {
        let name = self.workspace_dir_name();
        let parent = Root::open(data)?;
        let m = parent.fd.metadata()?;
        if !is_extract_workspace_dir_name(&name) || parent.path != data
            || m.mode() & 0o077 != 0 || m.uid() != unsafe { libc::geteuid() }
            || remote_component(data) || !names.contains(self.entry.as_str())
            || self.inputs.is_empty() || self.inputs.iter().any(|(n, _)| !names.contains(n.as_str()))
        {
            return Err(invalid("invalid workspace for discard"));
        }
        let path = data.join(&name);
        let root = match Root::open_expected(&path, Some(self.nodes[0])) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        if root.mount != parent.mount {
            return Err(invalid("workspace mount changed"));
        }
        let mut dirs = Vec::new();
        for (sub, expected) in [(VOLUMES, self.nodes[1]), (OUTPUT, self.nodes[2])] {
            let dir = match scan::openat(&root.fd, sub, libc::O_DIRECTORY) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                other => other?,
            };
            if id(&dir.metadata()?) != expected || scan::mount_id(&dir)? != root.mount {
                return Err(invalid("workspace directory changed"));
            }
            dirs.push((sub, dir));
        }
        for (sub, dir) in dirs {
            let snapshot = super::transaction::output_snapshot(&dir, root.mount, &[])?;
            root.verify()?;
            let live = scan::openat(&root.fd, sub, libc::O_DIRECTORY)?;
            if id(&dir.metadata()?) != id(&live.metadata()?) {
                return Err(invalid("workspace directory changed"));
            }
            super::transaction::remove_output(&dir, root.mount, snapshot)?;
        }
        root.verify()?;
        try_prune_empty_workspace(data, &name, &root);
        if path.try_exists()? {
            return Err(invalid("workspace still in use"));
        }
        Ok(())
    }
}

/// Only issued for an imported subtree of a private extraction attempt.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ImportedOutput {
    attempt: Uuid,
    nonce: Uuid,
    workspace: (u64, u64),
    relative: String,
    node: (u64, u64),
    snapshot: [u8; 32],
}

impl ImportedOutput {
    pub fn workspace_dir_name(&self) -> String {
        format!("extract-{}-{}", self.attempt, self.nonce)
    }

    pub fn cleanup_after_registration(&self, data: &Path) -> io::Result<()> {
        let workspace_name = self.workspace_dir_name();
        let path = data.join(&workspace_name);
        let root = match Root::open_expected(&path, Some(self.workspace)) {
            Ok(root) => root,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let relative = Path::new(&self.relative);
        if !(relative.starts_with(OUTPUT) || relative.starts_with(VOLUMES)) {
            return Err(invalid("invalid extraction output"));
        }
        match super::open_relative(&root.fd, &self.relative) {
            Ok(dir) => {
                if id(&dir.metadata()?) != self.node || scan::mount_id(&dir)? != root.mount {
                    return Err(invalid("extraction directory changed"));
                }
                super::transaction::remove_output(&dir, root.mount, self.snapshot)?;
                drop(dir);
                if relative != Path::new(OUTPUT) && relative != Path::new(VOLUMES) {
                    if let Ok((parent, leaf)) = super::parent_of(&root.fd, &self.relative) {
                        let _ = super::transaction::unlink(&parent, leaf, libc::AT_REMOVEDIR);
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        try_prune_empty_workspace(data, &workspace_name, &root);
        Ok(())
    }
}

fn try_prune_empty_workspace(data: &Path, workspace_name: &str, root: &Root) {
    // Remove stray .DS_Store files inside otherwise empty volumes/result shells.
    for sub in [VOLUMES, OUTPUT] {
        if let Ok(sub_fd) = scan::openat(&root.fd, sub, libc::O_DIRECTORY) {
            if let Ok(names) = scan::names_native(&sub_fd, 4) {
                if names.len() == 1 && names[0] == ".DS_Store" {
                    let _ = super::transaction::unlink(&sub_fd, ".DS_Store", 0);
                }
            }
            drop(sub_fd);
            let _ = super::transaction::unlink(&root.fd, sub, libc::AT_REMOVEDIR);
        }
    }
    if let Ok(names) = scan::names_native(&root.fd, 4) {
        if names.len() == 1 && names[0] == ".DS_Store" {
            let _ = super::transaction::unlink(&root.fd, ".DS_Store", 0);
        }
    }
    if let Ok(data_root) = Root::open(data) {
        let _ = super::transaction::unlink(&data_root.fd, workspace_name, libc::AT_REMOVEDIR);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftoverCleanupReport {
    /// Interrupted private input copies for which exact ownership could not be established.
    pub pending_managed: usize,
    pub removed_dirs: usize,
    pub removed_files: usize,
    pub freed_bytes: u64,
}

fn is_extract_workspace_dir_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("extract-") else {
        return false;
    };
    if rest.len() != 73 || rest.as_bytes()[36] != b'-' {
        return false;
    }
    let Ok(a) = Uuid::parse_str(&rest[..36]) else {
        return false;
    };
    let Ok(b) = Uuid::parse_str(&rest[37..]) else {
        return false;
    };
    a.get_version_num() == 4 && b.get_version_num() == 4
}

fn dir_bytes_on_mount(path: &Path, dev: u64) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() || meta.dev() != dev {
                continue;
            }
            if meta.is_dir() {
                stack.push(p);
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Remove orphaned/failed `extract-<uuid>-<uuid>` directories (and stale
/// `extract-state-*.json` bookmarks when no active extractions exist) under
/// private local `app_data`.
pub fn cleanup_leftover_extractions(
    app_data: &Path,
    active_workspaces: &BTreeSet<String>,
    clean_state_files: bool,
) -> io::Result<LeftoverCleanupReport> {
    let data = Root::open(app_data)?;
    let dm = data.fd.metadata()?;
    if data.path != app_data
        || dm.uid() != unsafe { libc::geteuid() }
        || dm.mode() & 0o077 != 0
        || remote_component(app_data)
    {
        return Err(invalid(
            "external extraction cleanup requires private local application data",
        ));
    }
    let dev = dm.dev();
    let mut report = LeftoverCleanupReport::default();
    for entry in std::fs::read_dir(&data.path)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || meta.dev() != dev {
            continue;
        }
        if meta.is_dir() && let Some(job) = managed_receipt::stage_id(&name) {
            // A UUID-shaped name is only a candidate, never permission to delete.
            match managed_receipt::reclaim(&data, &name, job) {
                Ok(Some(bytes)) => {
                    report.removed_dirs += 1;
                    report.freed_bytes = report.freed_bytes.saturating_add(bytes);
                }
                Ok(None) => (), // live lease, or the stage has already gone
                Err(_) => report.pending_managed += 1,
            }
        } else if meta.is_dir() && is_extract_workspace_dir_name(&name) {
            if active_workspaces.contains(&name) {
                continue;
            }
            let bytes = dir_bytes_on_mount(&path, dev);
            if std::fs::remove_dir_all(&path).is_ok() {
                report.removed_dirs += 1;
                report.freed_bytes = report.freed_bytes.saturating_add(bytes);
            }
        } else if clean_state_files
            && meta.is_file()
            && name.starts_with("extract-state-")
            && name.ends_with(".json")
        {
            let bytes = meta.len();
            if std::fs::remove_file(&path).is_ok() {
                report.removed_files += 1;
                report.freed_bytes = report.freed_bytes.saturating_add(bytes);
            }
        }
    }
    Ok(report)
}

// Managed decoding keeps the private input stage unpublished. Dropping it retires
// only the entries we created, whether the operation succeeded or needs a retry.
pub(super) struct ManagedVolumes {
    stage: super::Stage,
    volumes: File,
    entry: String,
    inputs: Vec<(String, Fingerprint)>,
    path: PathBuf,
}
impl ManagedVolumes {
    pub(super) fn prepare(
        base: &Path, entry: String, mut parts: Vec<Volume>,
        cancel: &AtomicBool, budget: &mut impl StagingBudget,
    ) -> io::Result<Self> {
        let (stage, volumes, _, inputs, _) =
            stage_verified_parts(base, &entry, &mut parts, cancel, budget, true)?;
        let path = base.join(stage.path_leaf()).join(VOLUMES).join(&entry);
        Ok(Self { stage, volumes, entry, inputs, path })
    }
    pub(super) fn path(&self) -> io::Result<&Path> {
        self.stage.verify()?;
        let live = scan::openat(&self.stage.fd, VOLUMES, libc::O_DIRECTORY)?;
        let names = scan::names_native(&live, self.inputs.len())?;
        if id(&live.metadata()?) != id(&self.volumes.metadata()?) || names.len() != self.inputs.len()
            || !self.inputs.iter().any(|(name,_)| name == &self.entry) {
            return Err(invalid("private input directory changed"));
        }
        for (name,stamp) in &self.inputs {
            let fd = scan::openat(&live, name, libc::O_RDONLY)?;
            if Fingerprint::from(&fd.metadata()?) != *stamp {
                return Err(invalid("private input volume changed"));
            }
        }
        Ok(&self.path)
    }
}

type InputStage = (super::Stage, File, File, Vec<(String, Fingerprint)>, (u64,u64));
fn stage_verified_parts(
    app_data: &Path, entry: &str, parts: &mut [Volume],
    cancel: &AtomicBool, budget: &mut impl StagingBudget, managed: bool,
) -> io::Result<InputStage> {
        stopped(cancel)?;
        let data = Root::open(app_data)?;
        let dm = data.fd.metadata()?;
        if data.path != app_data
            || dm.uid() != unsafe { libc::geteuid() }
            || dm.mode() & 0o077 != 0
            || remote_component(app_data)
        {
            return Err(invalid(
                "external extraction requires private local application data",
            ));
        }
        if parts.is_empty() || parts.len() > 128 || !parts.iter().any(|part| part.name == entry) {
            return Err(invalid("missing verified external archive group"));
        }
        let mut names = BTreeSet::new();
        let mut payload = 0u64;
        for part in parts.iter() {
            let m = part.reader.metadata()?;
            if !safe_component(&part.name)
                || !names.insert(folded_path(&part.name))
                || !m.is_file()
                || m.nlink() != 1
                || m.len() != part.len
                || part.len == 0
                || part.sha256.len() != 64
            {
                return Err(invalid("invalid external volume"));
            }
            payload = payload
                .checked_add(part.len)
                .filter(|n| *n <= 128 << 30)
                .ok_or_else(|| invalid("external staging size limit"))?;
        }
        // Reserve the app-controlled volume copies, not any future writes by
        // the external extractor. Account for the workspace and its two dirs.
        let clone_only = preflight(&data, payload, parts.len() + 3, budget, true)?;
        stopped(cancel)?;
        // The existing exact-inventory stage aborts without touching foreign files.
        // Publish the user-visible workspace only after every copied byte verifies.
        let mut staging = super::Stage::new(data)?;
        let volumes = mkdir_at(&staging.fd, VOLUMES)?;
        staging.track(VOLUMES, &volumes)?;
        let output = mkdir_at(&staging.fd, OUTPUT)?;
        staging.track(OUTPUT, &output)?;
        let mut receipt = if managed {
            Some(managed_receipt::Writer::begin(&mut staging, id(&dm), &volumes, &output)?)
        } else { None };
        let mut inputs = Vec::new();
        let mut buf = vec![0; 256 * 1024];
        for p in parts.iter_mut() {
            stopped(cancel)?;
            let before = Fingerprint::from(&p.reader.metadata()?);
            budget.begin_file(if clone_only { 0 } else { p.len })?;
            stopped(cancel)?;
            let path = format!("{VOLUMES}/{}", p.name);
            let (mut dest, cloned) = create_volume(&mut staging, &path, &volumes, p, clone_only)?;
            if let Some(receipt) = &mut receipt {
                // Persist the identity before the potentially long streaming copy.
                receipt.created(&mut staging, &p.name, &dest, p.len)?;
            }
            let copied = verify_volume(p, &mut dest, cloned, &mut buf, cancel);
            // Clones are already tracked and must not change during verification.
            if !cloned {
                staging.track(&path, &dest)?;
            }
            let stamp = copied?;
            if let Some(receipt) = &mut receipt {
                receipt.complete(&mut staging, &p.name, &stamp)?;
            }
            let source = p.reader.metadata()?;
            if source.len() != p.len || source.nlink() != 1 || before != Fingerprint::from(&source) {
                return Err(invalid("verified archive source changed"));
            }
            budget.finish_file()?;
            inputs.push((p.name.clone(), stamp));
        }
        stopped(cancel)?;
        staging.verify()?;
        Ok((staging, volumes, output, inputs, id(&dm)))
}

pub struct Workspace {
    attempt: Uuid,
    nonce: Uuid,
    root: Root,
    volumes: File,
    output: File,
    entry: String,
    inputs: Vec<(String, Fingerprint)>,
    approved_hashes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// Relative to this private workspace; never supplied by cloud metadata.
    pub folder: PathBuf,
    pub executables: Vec<PathBuf>,
    node: (u64, u64),
    inventory: [u8; 32],
}

fn id(m: &Metadata) -> (u64, u64) {
    (m.dev(), m.ino())
}

/// A reflink has its own inode and private writes. Never hard-link the cache.
/// Unsupported filesystems and cross-device copies use the streaming path.
fn create_volume(
    staging: &mut super::Stage,
    path: &str,
    parent: &File,
    part: &Volume,
    clone_only: bool,
) -> io::Result<(File, bool)> {
    #[cfg(target_os = "macos")]
    {
        use std::{ffi::CString, os::fd::AsRawFd};
        let src = part.reader.as_raw_fd();
        let m = part.reader.metadata()?;
        let name = CString::new(part.name.as_str()).map_err(|_| invalid("invalid volume name"))?;
        // fclonefileat creates exclusively and also copies metadata. Only
        // clone private cache files without extra streams (e.g. resource forks).
        if m.uid() == unsafe { libc::geteuid() }
            && m.mode() & 0o7777 == 0o600
            && unsafe { libc::flistxattr(src, std::ptr::null_mut(), 0, 0) } == 0
            && unsafe { libc::fclonefileat(src, parent.as_raw_fd(), name.as_ptr(), 0) } == 0
        {
            let file = staging.open_clone(path, parent, &part.name, &m, |dir, name| {
                scan::openat(dir, name, libc::O_RDWR)
            })?;
            return Ok((file, true));
        }
    }
    // Only Linux needs a destination file to attempt the clone.
    #[cfg(not(target_os = "linux"))]
    if clone_only {
        return Err(super::staged_space_full());
    }
    let dest = create_file(parent, &part.name)?;
    #[cfg(target_os = "linux")]
    {
        let cloned = super::reflink::try_clone_into(&part.reader, &dest);
        // Even a failed ioctl may leave a partial tail. Record the original
        // descriptor before any operation that can fail or resolve the name.
        staging.track(path, &dest)?;
        if cloned {
            let reader = scan::openat(parent, &part.name, libc::O_RDWR)?;
            if id(&reader.metadata()?) != id(&dest.metadata()?) {
                return Err(invalid("cloned volume replaced"));
            }
            return Ok((reader, true));
        }
        if clone_only {
            return Err(super::staged_space_full());
        }
        if dest.metadata()?.len() != 0 {
            dest.set_len(0)?;
        }
    }
    Ok((dest, false))
}

/// Hash the actual clone, or hash while streaming to an exclusive new file.
fn verify_volume(
    part: &mut Volume,
    dest: &mut File,
    cloned: bool,
    buf: &mut [u8],
    cancel: &AtomicBool,
) -> io::Result<Fingerprint> {
    let initial = dest.metadata()?;
    if !initial.is_file()
        || initial.nlink() != 1
        || initial.mode() & 0o7177 != 0
        || initial.uid() != unsafe { libc::geteuid() }
        || id(&initial) == id(&part.reader.metadata()?)
    {
        return Err(invalid("invalid private volume"));
    }
    let mut sha = Sha256::new();
    let mut remaining = part.len;
    while remaining > 0 {
        stopped(cancel)?;
        let len = remaining.min(buf.len() as u64) as usize;
        let chunk = &mut buf[..len];
        if cloned {
            dest.read_exact(chunk)?;
        } else {
            part.reader.read_exact(chunk)?;
            dest.write_all(chunk)?;
        }
        sha.update(chunk);
        remaining -= len as u64;
    }
    if (!cloned && part.reader.read(&mut buf[..1])? != 0)
        || format!("{:x}", sha.finalize()) != part.sha256
    {
        return Err(invalid("verified archive copy changed"));
    }
    dest.sync_all()?;
    let m = dest.metadata()?;
    let stamp = Fingerprint::from(&m);
    if m.len() != part.len || m.nlink() != 1 || (cloned && stamp != Fingerprint::from(&initial)) {
        return Err(invalid("staged volume changed"));
    }
    Ok(stamp)
}

fn remote_component(path: &Path) -> bool {
    path.components().any(|c| {
        let n = c.as_os_str().to_string_lossy().to_ascii_lowercase();
        [
            "mobile documents",
            "cloudstorage",
            "dropbox",
            "google drive",
            "googledrive",
            "onedrive",
        ]
        .contains(&n.as_str())
            || [
                "onedrive-",
                "onedrive - ",
                "googledrive-",
                "google drive - ",
                "dropbox-",
            ]
            .iter()
            .any(|p| n.starts_with(p))
    })
}

impl Workspace {
    /// app_data is the existing canonical private application-data root, checked
    /// by the caller. An exclusive new directory is created even on explicit retry.
    pub fn prepare(
        app_data: &Path,
        attempt: Uuid,
        entry: String,
        parts: Vec<Volume>,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
        Self::prepare_with_budget(
            app_data,
            attempt,
            entry,
            parts,
            cancel,
            &mut StandaloneBudget,
        )
    }

    pub fn prepare_with_budget(
        app_data: &Path,
        attempt: Uuid,
        entry: String,
        mut parts: Vec<Volume>,
        cancel: &AtomicBool,
        budget: &mut impl StagingBudget,
    ) -> io::Result<Self> {
        let (staging, volumes, output, inputs, parent_id) =
            stage_verified_parts(app_data, &entry, &mut parts, cancel, budget, false)?;
        let nonce = Uuid::new_v4();
        let name = format!("extract-{attempt}-{nonce}");
        let data = Root::open_expected(app_data, Some(parent_id))?;
        let path = data.path.join(&name);
        let fd = staging.fd.try_clone()?;
        let orig = staging.path_leaf();
        super::transaction::rename_exclusive(&data.fd, orig, &name)?;
        let root = Root {
            fd,
            path,
            mount: data.mount,
        };
        root.verify()?;
        data.fd.sync_all()?;
        let s = Self {
            attempt,
            nonce,
            root,
            volumes,
            output,
            entry,
            inputs,
            approved_hashes: parts.iter().map(|p| p.sha256.clone()).collect(),
        };
        s.opener_path()?;
        Ok(s)
    }

    pub fn bookmark(&self) -> io::Result<Bookmark> {
        self.check()?;
        Ok(Bookmark {
            attempt: self.attempt,
            nonce: self.nonce,
            nodes: [
                id(&self.root.fd.metadata()?),
                id(&self.volumes.metadata()?),
                id(&self.output.metadata()?),
            ],
            entry: self.entry.clone(),
            inputs: self.inputs.clone(),
        })
    }

    /// Reconstruct only the exact private workspace referenced by this job.
    /// Re-hash private volumes against the current *verified batch*, not the bookmark.
    /// This method neither opens an application nor assumes extraction is complete.
    pub fn recover(
        app_data: &Path,
        mark: Bookmark,
        entry: &str,
        parts: Vec<Volume>,
        stop: &AtomicBool,
    ) -> io::Result<Self> {
        let w = Self::open_bookmark(app_data, mark, entry, &parts)?;
        w.verify_recovered(&parts, stop)?;
        Ok(w)
    }

    /// A cleanup retry may have removed some volumes already. Reuse the exact
    /// locator checks, never granting permission to dispatch a partial set.
    pub fn cleanup_bookmark(app_data: &Path, mark: Bookmark, entry: &str, parts: &[Volume]) -> io::Result<()> {
        let name = format!("extract-{}-{}", mark.attempt, mark.nonce);
        let ws = match Self::open_bookmark(app_data, mark, entry, parts) {
            Ok(ws) => ws,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        ws.cleanup_verified_copies_after_success()?;
        let root = ws.root;
        drop(ws.volumes);
        drop(ws.output);
        try_prune_empty_workspace(app_data, &name, &root);
        Ok(())
    }

    fn open_bookmark(app_data: &Path, mark: Bookmark, entry: &str, parts: &[Volume]) -> io::Result<Self> {
        let data = Root::open(app_data)?;
        let m = data.fd.metadata()?;
        if app_data != data.path
            || m.mode() & 0o077 != 0
            || m.uid() != unsafe { libc::geteuid() }
            || remote_component(app_data)
            || mark.attempt.get_version_num() != 4
            || mark.nonce.get_version_num() != 4
            || mark.entry != entry
            || parts.is_empty()
            || parts.len() > 128
            || parts.len() != mark.inputs.len()
        {
            return Err(invalid("invalid external workspace locator"));
        }
        let path = data
            .path
            .join(format!("extract-{}-{}", mark.attempt, mark.nonce));
        let root = Root::open_expected(&path, Some(mark.nodes[0]))?;
        let volumes = scan::openat(&root.fd, VOLUMES, libc::O_DIRECTORY)?;
        let output = scan::openat(&root.fd, OUTPUT, libc::O_DIRECTORY)?;
        if root.mount != data.mount
            || id(&volumes.metadata()?) != mark.nodes[1]
            || id(&output.metadata()?) != mark.nodes[2]
        {
            return Err(invalid("external workspace changed"));
        }
        let w = Self {
            attempt: mark.attempt,
            nonce: mark.nonce,
            root,
            volumes,
            output,
            entry: mark.entry,
            inputs: mark.inputs,
            approved_hashes: parts.iter().map(|p| p.sha256.clone()).collect(),
        };
        w.check()?;
        for (part, (recorded, _)) in parts.iter().zip(&w.inputs) {
            if !safe_component(&part.name) || &part.name != recorded {
                return Err(invalid("external group changed"));
            }
        }
        Ok(w)
    }

    fn verify_recovered(&self, parts: &[Volume], stop: &AtomicBool) -> io::Result<()> {
        // open_bookmark has already checked the exact names and order.
        let indices = (0..parts.len()).collect::<Vec<_>>();
        verify_volumes(&self.volumes, self.root.mount, parts, &indices, stop)?;
        self.opener_path()?;
        Ok(())
    }

    fn check(&self) -> io::Result<()> {
        self.root.verify()?;
        for (name, held) in [(VOLUMES, &self.volumes), (OUTPUT, &self.output)] {
            let live = scan::openat(&self.root.fd, name, libc::O_DIRECTORY)?;
            if id(&live.metadata()?) != id(&held.metadata()?)
                || scan::mount_id(&live)? != self.root.mount
            {
                return Err(invalid("external extraction directory changed"));
            }
        }
        Ok(())
    }

    pub fn opener_path(&self) -> io::Result<PathBuf> {
        self.check()?;
        for (name, expected) in &self.inputs {
            let file = scan::openat(&self.volumes, name, libc::O_RDONLY)?;
            let m = file.metadata()?;
            if !m.is_file()
                || m.nlink() != 1
                || scan::mount_id(&file)? != self.root.mount
                || Fingerprint::from(&m) != *expected
            {
                return Err(invalid("staged volume changed"));
            }
        }
        Ok(self.root.path.join(VOLUMES).join(&self.entry))
    }
    /// Dispatch only from a fresh verified volume directory. An archive app
    /// may have created adjacent files during an earlier extraction; it must
    /// not see them as part of a new request's original input volumes.
    pub fn dispatch_path(&self) -> io::Result<PathBuf> {
        let path = self.opener_path()?;
        let names = scan::names_native(&self.volumes, self.inputs.len())?;
        if names.len() != self.inputs.len()
            || names
                .iter()
                .any(|name| !self.inputs.iter().any(|(n, _)| n == name))
        {
            return Err(invalid("archive opener directory contains other files"));
        }
        self.check()?;
        Ok(path)
    }

    /// Directory for browsing only, not an import approval. With no selected
    /// result expose both possible output locations, not just an empty folder.
    pub fn browse_path(&self, choice: Option<&Candidate>) -> io::Result<PathBuf> {
        self.check()?;
        let Some(choice) = choice else {
            return self.workspace_path();
        };
        if !(choice.folder.starts_with(VOLUMES) || choice.folder.starts_with(OUTPUT))
            || !choice
                .folder
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
        {
            return Err(invalid("output choice is outside the extraction workspace"));
        }
        let candidate = self.root.path.join(&choice.folder);
        let folder = scan::open_abs(&candidate, true)?;
        if id(&folder.metadata()?) != choice.node || scan::mount_id(&folder)? != self.root.mount {
            return Err(invalid("extractor output folder changed"));
        }
        Ok(candidate)
    }

    pub fn capture_output(&self, path: &Path) -> io::Result<ImportedOutput> {
        self.capture_output_with(path, super::transaction::output_snapshot)
    }

    /// Bind cleanup to the bytes actually staged. Capture source identities on
    /// both sides of preparation without hashing the source two more times.
    pub fn track_import(
        &self,
        path: &Path,
        prepare: impl FnOnce() -> io::Result<super::PreparedInstall>,
    ) -> io::Result<(super::PreparedInstall, ImportedOutput)> {
        let before = self.capture_output_with(path, |dir, mount, exclude| {
            Ok(super::transaction::staged_output_snapshot(dir, mount, exclude, None)?.0)
        })?;
        let install = prepare()?;
        let mut receipt = None;
        let mut after = self.capture_output_with(path, |dir, mount, exclude| {
            let (metadata, digest) = super::transaction::staged_output_snapshot(
                dir, mount, exclude, Some(&install.stage),
            )?;
            receipt = digest;
            Ok(metadata)
        })?;
        if before != after {
            return Err(invalid("extraction output changed during import"));
        }
        after.snapshot = receipt.ok_or_else(|| invalid("missing staged output digest"))?;
        Ok((install, after))
    }

    fn capture_output_with(
        &self,
        path: &Path,
        snapshot: impl FnOnce(&File, u64, &[&str]) -> io::Result<[u8; 32]>,
    ) -> io::Result<ImportedOutput> {
        self.check()?;
        let folder = path.strip_prefix(&self.root.path)
            .map_err(|_| invalid("output outside private workspace"))?;
        if !(folder.starts_with(OUTPUT) || folder.starts_with(VOLUMES)) {
            return Err(invalid("invalid extraction folder"));
        }
        let relative = folder.to_str().ok_or_else(|| invalid("invalid extraction path"))?;
        let dir = super::open_relative(&self.root.fd, relative)?;
        if scan::mount_id(&dir)? != self.root.mount {
            return Err(invalid("output mount changed"));
        }
        let exclude = if folder == Path::new(VOLUMES) {
            self.inputs.iter().map(|(name, _)| name.as_str()).collect()
        } else {
            Vec::new()
        };
        Ok(ImportedOutput {
            attempt: self.attempt,
            nonce: self.nonce,
            workspace: id(&self.root.fd.metadata()?),
            relative: relative.into(),
            node: id(&dir.metadata()?),
            snapshot: snapshot(&dir, self.root.mount, &exclude)?,
        })
    }

    /// Retire only verified archive inputs. Output has a separate receipt.
    /// Never remove the result directory, anything produced by the archive app,
    /// or original user/provider files. Preserve a changed/replaced input too.
    pub fn cleanup_verified_copies_after_success(&self) -> io::Result<()> {
        self.check()?;
        for ((name, stamp), hash) in self.inputs.iter().zip(&self.approved_hashes) {
            self.check()?;
            let live = match scan::openat(&self.volumes, name, libc::O_RDONLY) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                other => other?,
            };
            if scan::mount_id(&live)? != self.root.mount {
                return Err(invalid("volume mount changed"));
            }
            let before = live.metadata()?;
            if !before.is_file()
                || before.nlink() != 1
                || !Fingerprint::from(&before).same_content(stamp)
            {
                return Err(invalid("preserving changed extraction volume"));
            }
            let held = format!(".retire-{}", Uuid::new_v4());
            super::transaction::rename_exclusive(&self.volumes, name, &held)?;
            let check = (|| -> io::Result<()> {
                let mut quarantined = scan::openat(&self.volumes, &held, libc::O_RDONLY)?;
                let m = quarantined.metadata()?;
                if !m.is_file()
                    || m.nlink() != 1
                    || id(&m) != id(&before)
                    || m.len() != before.len()
                    || self.root.mount != scan::mount_id(&quarantined)?
                {
                    return Err(invalid("extraction volume changed during cleanup"));
                }
                let mut sha = Sha256::new();
                let read = io::copy(
                    &mut (&mut quarantined).take(m.len().saturating_add(1)),
                    &mut sha,
                )?;
                if read != m.len()
                    || format!("{:x}", sha.finalize()) != *hash
                    || Fingerprint::from(&m) != Fingerprint::from(&quarantined.metadata()?)
                {
                    return Err(invalid("preserving edited extraction volume"));
                }
                self.check()?;
                let final_check = scan::openat(&self.volumes, &held, libc::O_RDONLY)?;
                if Fingerprint::from(&m) != Fingerprint::from(&final_check.metadata()?) {
                    return Err(invalid("preserving replaced extraction volume"));
                }
                super::transaction::unlink(&self.volumes, &held, 0)
            })();
            if let Err(e) = check {
                // No-clobber: if the old name has already been used, retain the quarantined bytes.
                let _ = super::transaction::rename_exclusive(&self.volumes, &held, name);
                return Err(e);
            }
        }
        self.volumes.sync_all()
    }

    pub fn output_path(&self) -> io::Result<PathBuf> {
        self.check()?;
        Ok(self.root.path.join(OUTPUT))
    }
    pub fn workspace_path(&self) -> io::Result<PathBuf> {
        self.check()?;
        Ok(self.root.path.clone())
    }

    /// Bounded, descriptor-relative suggestions only, never completion evidence.
    /// A flat result next to the volumes is a *filtered* candidate: its verified input
    /// filenames are excluded both at discovery and during staging.
    pub fn candidates(&self) -> io::Result<Vec<Candidate>> {
        self.check()?;
        let mut budget = MAX_NAMES;
        let mut choices = Vec::new();
        for (base, dir) in [(OUTPUT, &self.output), (VOLUMES, &self.volumes)] {
            let names = scan::names_native(dir, budget)?;
            budget = budget
                .checked_sub(names.len())
                .ok_or_else(|| invalid("output search budget"))?;
            let mut flat = false;
            for name in &names {
                if !safe_component(name)
                    || name.starts_with('.')
                    || (base == VOLUMES
                        && self
                            .inputs
                            .iter()
                            .any(|(n, _)| folded_path(n) == folded_path(name)))
                {
                    continue;
                }
                let file = scan::openat(dir, name, libc::O_RDONLY)?;
                if scan::mount_id(&file)? != self.root.mount {
                    return Err(invalid("external output crosses a mount"));
                }
                let m = file.metadata()?;
                if m.is_dir() {
                    if let Some(candidate) =
                        self.inspect(&file, Path::new(base).join(name), &mut budget)?
                    {
                        choices.push(candidate);
                    }
                } else if m.is_file()
                    && m.nlink() == 1
                    && is_exe_name(Path::new(name))
                    && super::valid_entrypoint(dir, name)?
                {
                    flat = true;
                }
            }
            if flat {
                if let Some(candidate) = self.inspect(dir, base.into(), &mut budget)? {
                    choices.push(candidate);
                }
            }
            if choices.len() > MAX_CHOICES {
                return Err(invalid("too many possible extracted games"));
            }
        }
        self.check()?;
        Ok(choices)
    }

    fn inspect(
        &self,
        fd: &File,
        folder: PathBuf,
        budget: &mut usize,
    ) -> io::Result<Option<Candidate>> {
        let mut entries = Vec::new();
        let mut digest = Sha256::new();
        self.walk(
            fd,
            Path::new(""),
            0,
            budget,
            &mut entries,
            &mut digest,
            folder == Path::new(VOLUMES),
        )?;
        let node = id(&fd.metadata()?);
        Ok((!entries.is_empty()).then(|| Candidate {
            folder,
            executables: entries,
            node,
            inventory: digest.finalize().into(),
        }))
    }

    fn walk(
        &self,
        dir: &File,
        relative: &Path,
        depth: usize,
        budget: &mut usize,
        entries: &mut Vec<PathBuf>,
        sha: &mut Sha256,
        mixed_root: bool,
    ) -> io::Result<()> {
        if depth > MAX_DEPTH {
            return Err(invalid("output tree depth limit"));
        }
        let before = Fingerprint::from(&dir.metadata()?);
        let names = scan::names_native(dir, *budget)?;
        *budget = budget
            .checked_sub(names.len())
            .ok_or_else(|| invalid("output search budget"))?;
        for name in names {
            if mixed_root
                && self
                    .inputs
                    .iter()
                    .any(|(n, _)| folded_path(n) == folded_path(&name))
            {
                continue;
            }
            if !safe_component(&name) {
                return Err(invalid("nonportable external output"));
            }
            let child = scan::openat(dir, &name, libc::O_RDONLY)?;
            if scan::mount_id(&child)? != self.root.mount {
                return Err(invalid("external output crosses a mount"));
            }
            let m = child.metadata()?;
            let path = relative.join(&name);
            sha.update((path.as_os_str().len() as u64).to_be_bytes());
            sha.update(path.as_os_str().as_encoded_bytes());
            sha.update(serde_json::to_vec(&Fingerprint::from(&m))?);
            if m.is_dir() {
                self.walk(&child, &path, depth + 1, budget, entries, sha, false)?;
            } else if m.is_file() && m.nlink() == 1 {
                if is_exe_name(&path) && super::valid_entrypoint(dir, &name)? {
                    if entries.len() >= MAX_CHOICES {
                        return Err(invalid("too many possible executables"));
                    }
                    entries.push(path);
                }
            } else {
                return Err(invalid("unexpected external output type"));
            }
        }
        if before != Fingerprint::from(&dir.metadata()?) {
            return Err(invalid("external output is changing"));
        }
        Ok(())
    }
    /// Selection remains valid only while the same directory AND inventory are present.
    pub fn confirmed_path(&self, choice: &Candidate) -> io::Result<PathBuf> {
        if !self.candidates()?.contains(choice) {
            return Err(invalid("external output selection changed"));
        }
        Ok(self.root.path.join(&choice.folder))
    }
    /// Explicitly accepted suggestion: check both sides of staging, then hand
    /// the same normal PreparedInstall to the caller. Never register or run here.
    pub fn prepare_candidate(
        &self,
        choice: &Candidate,
        library: &Path,
        node: (u64, u64),
        stop: &AtomicBool,
    ) -> io::Result<super::PreparedInstall> {
        self.prepare_candidate_with_budget(choice, library, node, stop, &mut StandaloneBudget)
    }

    pub fn prepare_candidate_with_budget(
        &self,
        choice: &Candidate,
        library: &Path,
        node: (u64, u64),
        stop: &AtomicBool,
        budget: &mut impl StagingBudget,
    ) -> io::Result<super::PreparedInstall> {
        let selected = self.confirmed_path(choice)?;
        let prepared = if choice.folder == Path::new(VOLUMES) {
            // Only this internally produced candidate may import a mixed directory.
            // The native folder picker can never import an entire input workspace.
            self.opener_path()?;
            let inputs = self
                .inputs
                .iter()
                .map(|(name, _)| folded_path(name))
                .collect();
            super::prepare_directory_impl(
                &selected,
                library,
                Some(node),
                stop,
                Some(&inputs),
                budget,
            )?
        } else {
            super::prepare_directory_at_with_budget(&selected, library, node, stop, budget)?
        };
        self.confirmed_path(choice)?;
        Ok(prepared)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::{TempDir, tempdir};
    fn fixture() -> (TempDir, Workspace) {
        let dir = tempdir().unwrap();
        let data = dir.path().join("Maltoria");
        fs::create_dir(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        let parts = ["game.part1.rar", "game.part2.rar"]
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                let bytes = vec![65 + i as u8; 28];
                let path = dir.path().join(n);
                fs::write(&path, &bytes).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
                Volume {
                    name: n.into(),
                    reader: File::open(path).unwrap(),
                    len: 28,
                    sha256: format!("{:x}", Sha256::digest(&bytes)),
                }
            })
            .collect();
        let data = data.canonicalize().unwrap();
        let w = Workspace::prepare(
            &data,
            Uuid::new_v4(),
            "game.part1.rar".into(),
            parts,
            &AtomicBool::new(false),
        )
        .unwrap();
        (dir, w)
    }

    #[test]
    fn failed_clone_open_removes_only_the_original_staged_file() {
        for replace in [false, true] {
            let dir = tempdir().unwrap();
            let data = dir.path().canonicalize().unwrap();
            let source = tempfile::NamedTempFile::new_in(&data).unwrap();
            let mut stage = super::super::Stage::new(Root::open(&data).unwrap()).unwrap();
            let path = data.join(stage.path_leaf()).join("game.rar");
            let volumes = stage.fd.try_clone().unwrap();
            let name = "game.rar";
            let original = create_file(&volumes, name).unwrap();
            let result = stage.open_clone(
                name, &volumes, name, &source.as_file().metadata().unwrap(),
                |parent, name| {
                    if replace {
                        fs::remove_file(&path)?;
                        fs::write(&path, b"foreign")?;
                        scan::openat(parent, name, libc::O_RDWR)
                    } else {
                        Err(io::Error::from_raw_os_error(libc::EMFILE))
                    }
                },
            );
            assert!(result.is_err());
            drop(original);
            drop(stage);
            if replace {
                assert_eq!(fs::read(path).unwrap(), b"foreign");
            } else {
                assert!(!path.parent().unwrap().exists());
            }
        }
    }

    #[test]
    fn clone_verification_reads_the_private_bytes_and_honors_cancellation() {
        use std::io::{Seek, SeekFrom};
        let mut src = tempfile::tempfile().unwrap();
        src.write_all(b"verified").unwrap();
        let mut part = Volume {
            name: "game.rar".into(),
            reader: src,
            len: 8,
            sha256: format!("{:x}", Sha256::digest(b"verified")),
        };
        // Exercise both paths even on a filesystem without reflink support.
        let mut buf = [0; 3];
        let run = AtomicBool::new(false);
        let mut dest = tempfile::NamedTempFile::new().unwrap();
        let file = dest.as_file_mut();
        part.reader.rewind().unwrap();
        verify_volume(&mut part, file, false, &mut buf, &run).unwrap();
        file.rewind().unwrap();
        verify_volume(&mut part, file, true, &mut buf, &run).unwrap();
        file.rewind().unwrap();
        assert!(matches!(
            verify_volume(&mut part, file, true, &mut buf, &AtomicBool::new(true)),
            Err(e) if e.kind() == io::ErrorKind::Interrupted
        ));
        file.seek(SeekFrom::End(-1)).unwrap();
        file.write_all(b"!").unwrap();
        file.rewind().unwrap();
        part.reader.rewind().unwrap();
        assert!(verify_volume(&mut part, file, true, &mut buf, &run).is_err());
    }

    #[test]
    fn clone_only_fallback_leaves_no_private_stage() {
        struct MetadataOnly;
        impl StagingBudget for MetadataOnly {
            fn reserve(
                &mut self,
                _: u64,
                payload: u64,
                _: u64,
                _: &mut dyn FnMut() -> io::Result<u64>,
            ) -> io::Result<()> {
                if payload == 0 {
                    Ok(())
                } else {
                    Err(super::super::staged_space_full())
                }
            }
        }

        let dir = tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        let mut src = tempfile::NamedTempFile::new().unwrap();
        src.write_all(b"verified").unwrap();
        // Force fallback even on clone-capable filesystems: non-private mode
        // disqualifies macOS clones and Linux FICLONE needs a readable source.
        fs::set_permissions(src.path(), fs::Permissions::from_mode(0o644)).unwrap();
        let part = Volume {
            name: "game.rar".into(),
            reader: File::options().write(true).open(src.path()).unwrap(),
            len: 8,
            sha256: format!("{:x}", Sha256::digest(b"verified")),
        };
        let result = Workspace::prepare_with_budget(
            &data,
            Uuid::new_v4(),
            part.name.clone(),
            vec![part],
            &AtomicBool::new(false),
            &mut MetadataOnly,
        );
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::StorageFull);
        assert_eq!(fs::read_dir(data).unwrap().count(), 0);
        assert_eq!(fs::read(src.path()).unwrap(), b"verified");
    }

    #[test]
    fn bad_digest_never_publishes_a_workspace() {
        let dir = tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let mut src = tempfile::NamedTempFile::new().unwrap();
        src.write_all(b"modified").unwrap();
        let part = Volume {
            name: "game.rar".into(),
            reader: File::open(src.path()).unwrap(),
            len: 8,
            sha256: format!("{:x}", Sha256::digest(b"verified")),
        };
        let data = dir.path().canonicalize().unwrap();
        assert!(
            Workspace::prepare(
                &data,
                Uuid::new_v4(),
                part.name.clone(),
                vec![part],
                &AtomicBool::new(false),
            )
            .is_err()
        );
        assert_eq!(fs::read_dir(data).unwrap().count(), 0);
    }

    #[test]
    fn isolated_volumes_and_explicit_candidate_selection() {
        let (tmp, w) = fixture();
        let entry = w.opener_path().unwrap();
        assert_eq!(entry.file_name().unwrap(), "game.part1.rar");
        assert!(entry.with_file_name("game.part2.rar").is_file());
        assert_ne!(
            id(&fs::metadata(&entry).unwrap()),
            id(&fs::metadata(tmp.path().join("game.part1.rar")).unwrap())
        );
        assert!(w.candidates().unwrap().is_empty());
        let output = w.output_path().unwrap().join("作品");
        fs::create_dir(&output).unwrap();
        fs::write(output.join("game.exe"), b"MZgame").unwrap();
        let picks = w.candidates().unwrap();
        assert_eq!(picks.len(), 1);
        assert_eq!(w.confirmed_path(&picks[0]).unwrap(), output);
        let alternate = entry.parent().unwrap().join("Bonus");
        fs::create_dir(&alternate).unwrap();
        fs::write(alternate.join("extra.EXE"), b"MZextra").unwrap();
        assert_eq!(w.candidates().unwrap().len(), 2);
        fs::write(output.join("data.txt"), b"new game file").unwrap();
        assert!(w.confirmed_path(&picks[0]).is_err());
        fs::write(&entry, b"archive app modification").unwrap();
        assert!(w.opener_path().is_err());
        assert_eq!(
            fs::read(tmp.path().join("game.part1.rar")).unwrap(),
            vec![65; 28]
        );
    }
    #[test]
    fn only_clean_volume_directories_dispatch_and_browsing_keeps_candidate_provenance() {
        let (_tmp, w) = fixture();
        let entry = w.dispatch_path().unwrap();
        let root = w.workspace_path().unwrap();
        assert_eq!(w.browse_path(None).unwrap(), root);
        let volumes = root.join(VOLUMES);
        let preferred = root.join(OUTPUT);
        for parent in [&volumes, &preferred] {
            let game = parent.join("same title");
            fs::create_dir(&game).unwrap();
            fs::write(game.join("game.exe"), b"MZfixture").unwrap();
        }
        // Existing output beside the input archives is never offered to an
        // opener as a clean retry, even when all verified volumes are intact.
        assert!(w.dispatch_path().is_err());
        assert_eq!(fs::read(entry).unwrap(), vec![65; 28]);
        let choices = w.candidates().unwrap();
        assert_eq!(choices.len(), 2);
        assert_ne!(choices[0].folder, choices[1].folder);
        let mut selected = choices
            .into_iter()
            .find(|c| c.folder.starts_with(OUTPUT))
            .unwrap();
        assert_eq!(
            w.browse_path(Some(&selected)).unwrap(),
            preferred.join("same title")
        );
        selected.folder = root.parent().unwrap().to_owned();
        assert!(w.browse_path(Some(&selected)).is_err());
    }

    #[test]
    fn discovery_does_not_read_outside_or_mix_inputs_into_a_flat_game() {
        let (tmp, w) = fixture();
        fs::write(tmp.path().join("unrelated.exe"), b"MZ").unwrap();
        fs::write(w.opener_path().unwrap().with_file_name("flat.exe"), b"MZ").unwrap();
        let c = w.candidates().unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].folder, Path::new(VOLUMES));
        let lib = tmp.path().join("library");
        fs::create_dir(&lib).unwrap();
        let lib = fs::canonicalize(lib).unwrap();
        let staged = w
            .prepare_candidate(
                &c[0],
                &lib,
                id(&fs::metadata(&lib).unwrap()),
                &AtomicBool::new(false),
            )
            .unwrap();
        let installed = staged.commit("novel", Path::new("flat.exe")).unwrap();
        assert!(installed.directory().join("flat.exe").is_file());
        assert!(!installed.directory().join("game.part1.rar").exists());
        assert!(!installed.directory().join("game.part2.rar").exists());
        fs::write(w.output_path().unwrap().join("game.exe"), b"MZ").unwrap();
        let c = w.candidates().unwrap();
        assert_eq!(c.len(), 2);
        assert!(c.iter().any(|v| v.folder == Path::new(OUTPUT)));
    }
    #[test]
    fn recovery_verifies_exact_local_copies_and_never_launches_or_installs() {
        let (tmp, w) = fixture();
        let root = w.workspace_path().unwrap();
        let data = root.parent().unwrap().to_owned();
        let loc: Bookmark =
            serde_json::from_slice(&serde_json::to_vec(&w.bookmark().unwrap()).unwrap()).unwrap();
        let dest = w.output_path().unwrap();
        fs::write(dest.join("game.exe"), b"MZdemo").unwrap();
        drop(w);
        let parts = || {
            ["game.part1.rar", "game.part2.rar"]
                .into_iter()
                .enumerate()
                .map(|(i, name)| {
                    let f = File::open(tmp.path().join(name)).unwrap();
                    Volume {
                        name: name.into(),
                        reader: f,
                        len: 28,
                        sha256: format!("{:x}", Sha256::digest(vec![65 + i as u8; 28])),
                    }
                })
                .collect::<Vec<_>>()
        };
        let w = Workspace::recover(
            &data,
            loc,
            "game.part1.rar",
            parts(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(w.workspace_path().unwrap(), root);
        assert_eq!(w.candidates().unwrap().len(), 1);
        let before = w.opener_path().unwrap();
        let loc = w.bookmark().unwrap();
        fs::write(before, vec![99; 28]).unwrap();
        drop(w);
        assert!(
            Workspace::recover(
                &data,
                loc,
                "game.part1.rar",
                parts(),
                &AtomicBool::new(false)
            )
            .is_err()
        );
        let count = fs::read_dir(&data).unwrap().count();
        let mut changed = parts();
        changed[1].sha256 = "0".repeat(64);
        assert!(
            Workspace::prepare(
                &data,
                Uuid::new_v4(),
                "game.part1.rar".into(),
                changed,
                &AtomicBool::new(false)
            )
            .is_err()
        );
        assert_eq!(fs::read_dir(&data).unwrap().count(), count);
        assert!(dest.join("game.exe").is_file());
    }
    #[test]

    fn dispatch_refuses_modified_volume_even_with_original_mtime() {
        let (_d, w) = fixture();
        let path = w.dispatch_path().unwrap();
        let m = fs::metadata(&path).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let mut data = fs::read(&path).unwrap();
        *data.last_mut().unwrap() ^= 1;
        fs::write(&path, &data).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(m.modified().unwrap())
            .unwrap();
        let after = fs::metadata(&path).unwrap();
        assert_eq!(after.modified().unwrap(), m.modified().unwrap());
        assert_ne!(
            (after.ctime(), after.ctime_nsec()),
            (m.ctime(), m.ctime_nsec())
        );
        assert!(
            w.dispatch_path().is_err(),
            "accepted changed bytes for opening"
        );
    }
    #[test]
    #[cfg(target_os = "macos")]
    fn cleanup_allows_xattr_only_changes() {
        let (_tmp, workspace) = fixture();
        let path = workspace.opener_path().unwrap();
        let before = std::fs::metadata(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let status = std::process::Command::new("/usr/bin/xattr")
            .args(["-w", "com.maltoria.review", "test"])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        let after = std::fs::metadata(&path).unwrap();
        assert_eq!(id(&before), id(&after));
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());
        assert_eq!(bytes, std::fs::read(&path).unwrap());

        assert!((before.ctime(), before.ctime_nsec()) != (after.ctime(), after.ctime_nsec()));
        workspace.cleanup_verified_copies_after_success().unwrap();
        assert!(!path.exists());
    }
    #[test]
    fn imported_output_cleanup_is_scoped_retryable_and_preserves_changes() {
        for flat in [false, true] {
            let (_tmp, w) = fixture();
            let data = w.root.path.parent().unwrap();
            let folder = if flat {
                w.opener_path().unwrap().parent().unwrap().to_owned()
            } else {
                let folder = w.output_path().unwrap().join("Game");
                fs::create_dir(&folder).unwrap();
                folder
            };
            let other = w.output_path().unwrap().join("unrelated");
            fs::write(&other, b"keep").unwrap();
            let game = folder.join("game.exe");
            fs::write(&game, b"MZgame").unwrap();
            let old = w.capture_output(&folder).unwrap();
            fs::write(&game, b"MZedit").unwrap();
            let receipt = w.capture_output(&folder).unwrap();
            w.cleanup_verified_copies_after_success().unwrap();
            assert!(old.cleanup_after_registration(data).is_err());
            assert_eq!(fs::read(&game).unwrap(), b"MZedit");
            receipt.cleanup_after_registration(data).unwrap();
            receipt.cleanup_after_registration(data).unwrap();
            assert!(!game.exists());
            assert!(other.exists());
        }
    }

    #[test]
    fn cleanup_is_idempotent() {
        let (_d, w) = fixture();
        w.cleanup_verified_copies_after_success().unwrap();
        w.cleanup_verified_copies_after_success().unwrap();
    }
    #[test]
    fn approved_cleanup_only_unlinks_unchanged_private_inputs() {
        let (tmp, w) = fixture();
        let root = w.workspace_path().unwrap();
        let parent = w.opener_path().unwrap().parent().unwrap().to_owned();
        fs::write(parent.join("game.exe"), b"MZ").unwrap();
        fs::write(w.output_path().unwrap().join("keep.txt"), b"mine").unwrap();
        w.cleanup_verified_copies_after_success().unwrap();
        assert!(parent.join("game.exe").exists());
        assert!(!parent.join("game.part1.rar").exists());
        assert!(root.join("result/keep.txt").exists());
        assert!(tmp.path().join("game.part1.rar").exists());
        let (_d, w) = fixture();
        let p = w.opener_path().unwrap();
        fs::write(&p, b"changed by user").unwrap();
        assert!(w.cleanup_verified_copies_after_success().is_err());
        assert_eq!(fs::read(p).unwrap(), b"changed by user");
    }

    #[test]
    fn explicit_discard_is_scoped_to_the_bookmarked_attempt() {
        let (_tmp, w) = fixture();
        let path = w.workspace_path().unwrap();
        let data = path.parent().unwrap();
        let folder = w.output_path().unwrap().join("Game");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("game.exe"), b"MZgame").unwrap();
        let names = w.inputs.iter().map(|(n, _)| n.as_str()).collect();
        assert!(w.bookmark().unwrap().discard(data, &BTreeSet::new()).is_err());
        assert!(folder.exists());
        let retry = w.bookmark().unwrap();
        w.bookmark().unwrap().discard(data, &names).unwrap();
        assert!(!path.exists());
        retry.discard(data, &names).unwrap();
    }

    #[test]
    fn imported_output_cleanup_ignores_ds_store_and_prunes_empty_workspace() {
        let (_tmp, w) = fixture();
        let ws_path = w.workspace_path().unwrap();
        let data = ws_path.parent().unwrap().to_owned();
        let folder = w.output_path().unwrap().join("Game");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("game.exe"), b"MZgame").unwrap();
        let receipt = w.capture_output(&folder).unwrap();
        // Simulate Finder creating .DS_Store inside the extracted folder after capture.
        fs::write(folder.join(".DS_Store"), b"finder-meta").unwrap();
        w.cleanup_verified_copies_after_success().unwrap();
        drop(w);
        receipt.cleanup_after_registration(&data).unwrap();
        assert!(!folder.exists());
        assert!(!ws_path.exists());
        // Retry remains idempotent even after the outer workspace shell was pruned.
        receipt.cleanup_after_registration(&data).unwrap();
    }

    #[test]
    fn cleanup_leftover_extractions_skips_active_and_removes_orphans() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("CloudArchives-v1");
        fs::create_dir(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        let data = data.canonicalize().unwrap();

        let active_name = format!("extract-{}-{}", Uuid::new_v4(), Uuid::new_v4());
        let orphan_name = format!("extract-{}-{}", Uuid::new_v4(), Uuid::new_v4());
        fs::create_dir_all(data.join(&active_name).join("result")).unwrap();
        fs::write(data.join(&active_name).join("result/a.bin"), vec![1u8; 64]).unwrap();
        fs::create_dir_all(data.join(&orphan_name).join("volumes")).unwrap();
        fs::write(data.join(&orphan_name).join("volumes/b.bin"), vec![2u8; 128]).unwrap();
        fs::create_dir_all(data.join("Library")).unwrap();
        fs::write(data.join("extract-state-deadbeef.json"), b"{}").unwrap();

        let mut active = BTreeSet::new();
        active.insert(active_name.clone());
        let first = cleanup_leftover_extractions(&data, &active, false).unwrap();
        assert_eq!(first.removed_dirs, 1);
        assert_eq!(first.removed_files, 0);
        assert_eq!(first.freed_bytes, 128);
        assert!(!data.join(&orphan_name).exists());
        assert!(data.join(&active_name).exists());
        assert!(data.join("Library").exists());
        assert!(data.join("extract-state-deadbeef.json").exists());

        let second = cleanup_leftover_extractions(&data, &BTreeSet::new(), true).unwrap();
        assert_eq!(second.removed_dirs, 1);
        assert_eq!(second.removed_files, 1);
        assert_eq!(second.freed_bytes, 66);
        assert!(!data.join(&active_name).exists());
        assert!(!data.join("extract-state-deadbeef.json").exists());
        assert!(data.join("Library").exists());
    }
}
