//! A library backup is a collection of individually dated versions, not a claim
//! that an unavailable game is up to date. A manifest is published last.
use crate::{GameIdentity, Progress, Repository, Snapshot, Source, Trigger};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}
pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}
use crate::is_id;

pub(crate) fn directory(path: &Path, create: bool) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => Ok(true),
        Ok(_) => Err(invalid("not a repository directory")),
        Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
            fs::create_dir(path)?;
            File::open(path.parent().unwrap())?.sync_all()?;
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}
pub(crate) fn read_record<T: serde::de::DeserializeOwned>(p: &Path) -> io::Result<T> {
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(p)?;
    let meta = f.metadata()?;
    if !meta.is_file() || meta.len() > 32 * 1024 * 1024 {
        return Err(invalid("invalid record type or size"));
    }
    serde_json::from_reader(f.take(32 * 1024 * 1024 + 1)).map_err(io::Error::other)
}
pub(crate) fn put_record<T: Serialize>(
    repo: &Repository,
    p: &Path,
    record: &T,
    replace: bool,
) -> io::Result<()> {
    let tmp = repo
        .root()
        .join("staging")
        .join(format!("record-{}", Uuid::new_v4()));
    let res = (|| {
        let bytes = serde_json::to_vec(record).map_err(io::Error::other)?;
        if bytes.len() > 32 * 1024 * 1024 {
            return Err(invalid("record too large"));
        }
        let mut f = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        if replace {
            fs::rename(&tmp, p)?;
        } else {
            match fs::hard_link(&tmp, p) {
                Ok(()) => {}
                Err(e)
                    if matches!(
                        e.raw_os_error(),
                        Some(libc::EOPNOTSUPP | libc::ENOTSUP | libc::EXDEV | libc::EPERM)
                    ) =>
                {
                    // Publish a complete, synced inode on the target volume without clobbering.
                    let dest = crate::publication::Destination::open(p, None)?;
                    let mut stage = crate::publication::PrivateNode::new(&dest.dir, ".record-", false)?;
                    stage.file.write_all(&bytes)?;
                    stage.file.sync_all()?;
                    dest.publish(&stage)?;
                }
                Err(e) => return Err(e),
            }
        }
        File::open(p.parent().unwrap())?.sync_all()
    })();
    let _ = fs::remove_file(tmp);
    res
}
pub fn available_bytes(path: &Path) -> io::Result<u64> {
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is NUL-terminated, output is initialized on success only.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let s = unsafe { stat.assume_init() };
    Ok((s.f_bavail as u64).saturating_mul(s.f_frsize as u64))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Status {
    Captured,
    Unchanged,
    Previous,
    Skipped,
    Failed,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Reason {
    Offline,
    Running,
    Unknown,
    Missing,
    Unbound,
    Large,
    Growth,
    EmptyLocation,
    LowSpace,
    Unsafe,
    ReadError,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub game: GameIdentity,
    pub snapshot_id: Option<String>,
    pub snapshot_ms: Option<i64>,
    #[serde(default)]
    pub observed_ms: Option<i64>,
    pub status: Status,
    pub reason: Option<Reason>,
    pub scanned: u64,
    pub new_bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub version: u32,
    pub id: String,
    pub created_ms: i64,
    #[serde(default)]
    pub elapsed_ms: u64,
    pub items: Vec<Item>,
}
impl Batch {
    pub fn complete(&self) -> bool {
        self.items
            .iter()
            .all(|x| matches!(x.status, Status::Captured | Status::Unchanged))
    }
    pub fn retry_sets(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|x| !matches!(x.status, Status::Captured | Status::Unchanged))
            .map(|x| x.game.set_id.clone())
            .collect()
    }
}
pub fn validate(repo: &Repository, b: &Batch) -> io::Result<()> {
    if b.version != 1 || !is_id(&b.id) || b.items.is_empty() || b.items.len() > 10_000 {
        return Err(invalid("invalid library manifest"));
    }
    let mut ids = HashSet::new();
    for item in &b.items {
        if !is_id(&item.game.set_id)
            || !is_id(&item.game.install_id)
            || !ids.insert(&item.game.set_id)
        {
            return Err(invalid("invalid library member"));
        }
        match (
            &item.status,
            &item.snapshot_id,
            item.snapshot_ms,
            &item.reason,
        ) {
            (Status::Captured | Status::Unchanged, Some(id), Some(t), None)
            | (Status::Previous, Some(id), Some(t), Some(_)) => {
                let s = repo.read_snapshot(id)?;
                if s.id != *id
                    || s.game.set_id != item.game.set_id
                    || s.game.install_id != item.game.install_id
                    || s.game.backend != item.game.backend
                    || s.game.account != item.game.account
                    || s.created_ms != t
                {
                    return Err(invalid("bad library snapshot reference"));
                }
            }
            (Status::Skipped | Status::Failed, None, None, Some(_)) => (),
            _ => return Err(invalid("inconsistent library result")),
        }
    }
    Ok(())
}
pub fn list(repo: &Repository) -> io::Result<Vec<Batch>> {
    let dir = repo.root().join("library");
    let mut batches = Vec::new();
    if !directory(&dir, false)? {
        return Ok(batches);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if crate::scan::finder_metadata(&entry)? {
            continue;
        }
        let p = entry.path();
        let b: Batch = read_record(&p)?;
        if p.file_name() != Some(format!("{}.json", b.id).as_ref()) {
            return Err(invalid("library filename mismatch"));
        }
        validate(repo, &b)?;
        batches.push(b);
    }
    batches.sort_by(|a, b| (b.created_ms, &b.id).cmp(&(a.created_ms, &a.id)));
    Ok(batches)
}
#[derive(Clone, Debug)]
pub struct Target {
    pub game: GameIdentity,
    pub sources: Result<Vec<Source>, Reason>,
}
#[derive(Default, Debug)]
pub struct Options {
    pub confirm_large: BTreeMap<String, WarningReview>,
}
/// Process-local evidence from a completed preflight. Never export local paths
/// or treat a warning in a portable/history manifest as authorization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WarningReview {
    owner: (String, String, String, Option<String>),
    baseline: Option<String>,
    reason: Reason,
    bindings: Vec<(PathBuf, String, u64, u64)>,
    bytes: u64,
    nodes: usize,
}
/// Maximum incidental byte growth allowed between warning review and confirmation.
pub const WARNING_MAX_EXTRA_BYTES: u64 = 16 << 20;
/// Maximum incidental file-count growth allowed between warning review and confirmation.
pub const WARNING_MAX_EXTRA_NODES: usize = 32;

impl WarningReview {
    pub fn set_id(&self) -> &str {
        &self.owner.1
    }
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
    pub fn nodes(&self) -> usize {
        self.nodes
    }
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.bindings.iter().map(|b| b.0.as_path())
    }
    fn covers(&self, live: &Self) -> bool {
        let max_bytes = self
            .bytes
            .saturating_add((self.bytes / 10).clamp(1 << 20, WARNING_MAX_EXTRA_BYTES));
        let max_nodes = self
            .nodes
            .saturating_add((self.nodes / 10).clamp(8, WARNING_MAX_EXTRA_NODES));
        self.owner == live.owner
            && self.baseline == live.baseline
            && self.reason == live.reason
            && self.bindings == live.bindings
            && live.bytes <= max_bytes
            && live.nodes <= max_nodes
    }
}
/// Advisory limits are deliberately lower than the original hard ceilings.
/// Ignoring a warning never lifts a security or disk-space limit.
type Fingerprint = (u64, u64, u64, i64, i64, i64, i64);
#[derive(Default)]
struct Proof {
    roots: BTreeMap<PathBuf, (u64, u64)>,
    nodes: Vec<(PathBuf, Fingerprint, bool)>,
    bytes: u64,
    count: usize,
}
struct Shared {
    sources: Vec<Source>,
    snapshot: Snapshot,
    proof: Proof,
    observed_ms: i64,
}
impl Proof {
    // Reopen by descriptor from / (no symlinks) and verify *every* inode. Directory
    // mtimes/ctimes detect additions and deletions without re-enumerating names.
    fn current(&self, cancel: &AtomicBool) -> bool {
        !self.nodes.is_empty()
            && self.nodes.iter().all(|(p, stamp, dir)| {
                !cancel.load(Ordering::Relaxed)
                    && crate::scan::open_abs(p, *dir)
                        .and_then(|f| f.metadata())
                        .is_ok_and(|m| crate::scan::fingerprint(&m) == *stamp)
            })
    }
    fn check_warning(
        &self,
        game: &GameIdentity,
        roots: &[Source],
        latest: Option<&Snapshot>,
        approved: Option<&WarningReview>,
        warnings: &mut BTreeMap<String, WarningReview>,
    ) -> Result<(), Reason> {
        let reason = if latest.is_none() && (self.bytes > 256 << 20 || self.count > 2500) {
            Some(Reason::Large)
        } else if latest.is_some_and(|s| self.count > s.entries.len().saturating_mul(3).max(500)) {
            Some(Reason::Growth)
        } else {
            None
        };
        // Even a now-small folder must not silently replace the reviewed folder.
        let Some(review_reason) = reason
            .clone()
            .or_else(|| approved.map(|r| r.reason.clone()))
        else {
            return Ok(());
        };
        let mut bindings = Vec::with_capacity(roots.len());
        for root in roots {
            let &(dev, ino) = self.roots.get(&root.physical).ok_or(Reason::Unsafe)?;
            bindings.push((root.physical.clone(), root.location.id.clone(), dev, ino));
        }
        bindings.sort();
        let live = WarningReview {
            owner: (
                game.install_id.clone(),
                game.set_id.clone(),
                game.backend.clone(),
                game.account.clone(),
            ),
            baseline: latest.map(|s| s.id.clone()),
            reason: review_reason,
            bindings,
            bytes: self.bytes,
            nodes: self.count,
        };
        if approved.is_some_and(|approved| approved.covers(&live)) {
            return Ok(());
        }
        if let Some(reason) = reason {
            warnings.insert(game.set_id.clone(), live);
            Err(reason)
        } else {
            // No current warning to approve: use the ordinary Retry to begin a
            // fresh operation after a binding or baseline change.
            Err(Reason::ReadError)
        }
    }
    fn same_roots(&self) -> bool {
        self.roots.iter().all(|(path, expected)| {
            crate::scan::open_abs(path, false)
                .and_then(|f| f.metadata())
                .is_ok_and(|m| (m.dev(), m.ino()) == *expected)
        })
    }
}
fn preflight(
    repo: &Repository,
    roots: &[Source],
    cancel: &AtomicBool,
    record: bool,
) -> Result<Proof, Reason> {
    if roots.is_empty() {
        return Err(Reason::Unbound);
    }
    let mut proof = Proof::default();
    fn visit(
        node: &File,
        path: &Path,
        depth: usize,
        proof: &mut Proof,
        record: bool,
        cancel: &AtomicBool,
    ) -> Result<(), Reason> {
        if cancel.load(Ordering::Relaxed) {
            return Err(Reason::ReadError);
        }
        proof.count += 1;
        if proof.count > 10_000 || depth > 128 {
            return Err(Reason::Unsafe);
        }
        let m = node.metadata().map_err(|_| Reason::ReadError)?;
        if record {
            proof
                .nodes
                .push((path.to_owned(), crate::scan::fingerprint(&m), m.is_dir()));
        }
        if m.is_dir() {
            for name in
                crate::scan::names(node, 10_000 - proof.count).map_err(|_| Reason::Unsafe)?
            {
                let child =
                    crate::scan::openat(node, &name, libc::O_RDONLY).map_err(|_| Reason::Unsafe)?;
                visit(&child, &path.join(name), depth + 1, proof, record, cancel)?;
            }
        } else if m.is_file() {
            proof.bytes = proof.bytes.saturating_add(m.len());
            if proof.bytes > 1 << 30 {
                return Err(Reason::Unsafe);
            }
        } else {
            return Err(Reason::Unsafe);
        }
        Ok(())
    }
    for source in roots {
        let p = &source.physical;
        if p.parent().is_none() || crate::restore::overlap_or_uncertain(p, repo.root()) {
            return Err(Reason::Unsafe);
        }
        crate::restore::check_host_target(p).map_err(|_| Reason::Unsafe)?;
        let node = source.open_root().map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                Reason::Missing
            } else {
                Reason::Unsafe
            }
        })?;
        let m = node.metadata().map_err(|_| Reason::ReadError)?;
        proof.roots.insert(p.clone(), (m.dev(), m.ino()));
        visit(&node, p, 0, &mut proof, record, cancel)?;
    }
    Ok(proof)
}
fn group(roots: &[Source]) -> Vec<PathBuf> {
    let mut key = roots.iter().map(|s| s.physical.clone()).collect::<Vec<_>>();
    key.sort();
    key
}
fn is_empty_confirmation(e: &io::Error) -> bool {
    e.get_ref()
        .is_some_and(|inner| inner.is::<crate::EmptyConfirmation>())
}
fn from_shared(
    repository: &Path,
    shared: &Shared,
    game: &GameIdentity,
    roots: &[Source],
    old: Option<&Snapshot>,
    newest: Option<i64>,
    guard: &crate::Guard<'_>,
) -> io::Result<crate::Outcome> {
    let mut entries = shared.snapshot.entries.clone();
    let mut map = BTreeMap::new();
    for src in &shared.sources {
        let dst = roots
            .iter()
            .find(|r| r.physical == src.physical)
            .ok_or_else(|| invalid("missing shared location"))?;
        map.insert(&src.location.id, &dst.location.id);
    }
    for e in &mut entries {
        e.location_id = (*map
            .get(&e.location_id)
            .ok_or_else(|| invalid("unknown shared location"))?)
        .clone();
    }
    entries.sort_by(|a, b| (&a.location_id, &a.path).cmp(&(&b.location_id, &b.path)));
    crate::repository::enforce_empty_confirmation(repository, game, roots, &entries, old, None)?;
    let mut locations = roots.iter().map(|r| r.location.clone()).collect::<Vec<_>>();
    locations.sort_by(|a, b| a.id.cmp(&b.id));
    let mut created = true;
    let snapshot = if let Some(prev) = old
        && prev.entries == entries
        && {
            let mut l = prev.locations.clone();
            l.sort_by(|a, b| a.id.cmp(&b.id));
            l == locations
        } {
        created = false;
        prev.clone()
    } else {
        let s = Snapshot {
            version: 1,
            id: crate::new_id(),
            game: game.clone(),
            created_ms: crate::next_capture_ms(shared.observed_ms, newest),
            trigger: Trigger::Manual,
            locations,
            entries,
        };
        guard.publish_snapshot(&s)?;
        s
    };
    Ok(crate::Outcome {
        snapshot,
        created,
        scanned: 0,
        new_bytes: 0,
        new_objects: 0,
    })
}
/// Runtime readiness is called before traversal and at capture checkpoints.
/// No static catalog or absence of a running-process record is evidence of idle.
pub fn run(
    repo: &Repository,
    targets: &[Target],
    opts: &Options,
    cancel: &AtomicBool,
    readiness: impl FnMut(&GameIdentity) -> Result<(), Reason>,
    observe: impl FnMut(usize, usize, &Progress),
) -> io::Result<Batch> {
    run_reviewed(repo, targets, opts, cancel, readiness, observe).map(|(batch, _)| batch)
}
pub fn run_reviewed(
    repo: &Repository,
    targets: &[Target],
    opts: &Options,
    cancel: &AtomicBool,
    mut readiness: impl FnMut(&GameIdentity) -> Result<(), Reason>,
    mut observe: impl FnMut(usize, usize, &Progress),
) -> io::Result<(Batch, BTreeMap<String, WarningReview>)> {
    let mut warnings = BTreeMap::new();
    let started = std::time::Instant::now();
    let guard = repo.lock()?;
    if targets.is_empty() || targets.len() > 10000 {
        return Err(invalid("empty or excessive batch"));
    }
    let mut unique = HashSet::new();
    if targets.iter().any(|t| {
        !is_id(&t.game.set_id) || !is_id(&t.game.install_id) || !unique.insert(&t.game.set_id)
    }) {
        return Err(invalid("invalid or repeated set"));
    }
    let mut latest = BTreeMap::<String, Snapshot>::new();
    let owners: BTreeMap<_, _> = targets.iter().map(|t| (&t.game.set_id, &t.game)).collect();
    let now = now_ms();
    let mut newest = BTreeMap::<String, i64>::new();
    for s in repo.list_snapshots()? {
        let owner = owners.get(&s.game.set_id);
        if owner.is_some_and(|owner| {
            owner.install_id != s.game.install_id || owner.account != s.game.account
        }) {
            return Err(invalid(
                "conflicting save set ownership; resolve before collecting",
            ));
        }
        let Some(stamp) = crate::ordering_ms(s.created_ms, now) else {
            continue;
        };
        // A safety snapshot advances chronology but must never be reused as
        // the most recent normal backup.
        let key = s.game.set_id.clone();
        newest
            .entry(key.clone())
            .and_modify(|n| *n = (*n).max(stamp))
            .or_insert(stamp);
        // An explicitly rebound set can retain its old backend's history,
        // but that history is not today's comparable baseline or fallback.
        if matches!(s.trigger, Trigger::Safety)
            || owner.is_some_and(|owner| owner.backend != s.game.backend)
        {
            continue;
        }
        if latest
            .get(&key)
            .is_none_or(|old| (old.created_ms, &old.id) < (s.created_ms, &s.id))
        {
            latest.insert(key, s);
        }
    }
    let check_cancel = || {
        if cancel.load(Ordering::Acquire) {
            Err(io::Error::new(io::ErrorKind::Interrupted, "batch canceled"))
        } else {
            Ok(())
        }
    };
    let mut items = Vec::new();
    let mut verified = HashSet::new();
    let mut groups = BTreeMap::new();
    let mut shared: BTreeMap<Vec<PathBuf>, Shared> = BTreeMap::new();
    for t in targets {
        if let Ok(roots) = &t.sources {
            *groups.entry(group(roots)).or_insert(0usize) += 1;
        }
    }
    let mut cached_nodes = 0usize;
    for (i, target) in targets.iter().enumerate() {
        check_cancel()?;
        let old = latest.get(&target.game.set_id);
        let mut observed = None;
        // Count every member, including failures before preflight or reuse.
        let member = target.sources.as_ref().ok().map(|roots| {
            let key = group(roots);
            let count = groups.get_mut(&key).expect("all source groups precomputed");
            *count -= 1;
            (key, *count)
        });
        let mut job = || {
            let roots = target.sources.as_ref().map_err(Clone::clone)?;
            readiness(&target.game)?;
            crate::restore::check_capture(repo.root(), &target.game, roots)
                .map_err(|_| Reason::ReadError)?;
            let (key, count) = member.as_ref().ok_or(Reason::Unsafe)?;
            let approved = opts.confirm_large.get(&target.game.set_id);
            if let Some(s) = shared.get(key)
                && s.proof.current(cancel)
            {
                s.proof
                    .check_warning(&target.game, roots, old, approved, &mut warnings)?;
                readiness(&target.game)?;
                let result = from_shared(
                    repo.root(),
                    s,
                    &target.game,
                    roots,
                    old,
                    newest.get(&target.game.set_id).copied(),
                    &guard,
                )
                .map_err(|e| {
                    if is_empty_confirmation(&e) {
                        Reason::EmptyLocation
                    } else {
                        Reason::ReadError
                    }
                })?;
                observed = Some(s.observed_ms);
                return Ok(result);
            }
            if let Some(stale) = shared.remove(key) {
                cached_nodes -= stale.proof.count;
            }
            // Bound retained pathname proofs independently of total configured games.
            let record = *count > 0 && cached_nodes < 10_000;
            let proof = preflight(repo, roots, cancel, record)?;
            proof.check_warning(&target.game, roots, old, approved, &mut warnings)?;
            if available_bytes(repo.root()).map_err(|_| Reason::LowSpace)? < 2 << 20 {
                return Err(Reason::LowSpace);
            }
            let mut during = None;
            let result = guard.capture_validated(
                &target.game,
                roots,
                Trigger::Manual,
                false,
                None,
                |p| {
                    check_cancel()?;
                    if p.files >= 10_000 || p.bytes > 1 << 30 {
                        during = Some(Reason::Unsafe);
                        return Err(invalid("live scan exceeds hard limits"));
                    }
                    if p.bytes > proof.bytes || p.files >= proof.count as u64 {
                        return Err(invalid("source grew after preflight; retry backup"));
                    }
                    if let Err(reason) = readiness(&target.game) {
                        during = Some(reason);
                        return Err(io::Error::other("runtime state changed"));
                    }
                    observe(i, targets.len(), &p);
                    Ok(())
                },
                |snap| {
                    if snap.entries.len() > proof.count
                        || !proof.same_roots()
                        || snap
                            .entries
                            .iter()
                            .try_fold(0u64, |sum, e| sum.checked_add(e.size))
                            .is_none_or(|n| n > proof.bytes)
                    {
                        return Err(invalid("save roots or size changed after preflight"));
                    }
                    Ok(())
                },
            );
            let result = result.map_err(|e| {
                during.unwrap_or_else(|| {
                    if is_empty_confirmation(&e) {
                        Reason::EmptyLocation
                    } else if e.kind() == io::ErrorKind::StorageFull
                        || e.raw_os_error() == Some(libc::ENOSPC)
                    {
                        Reason::LowSpace
                    } else {
                        Reason::ReadError
                    }
                })
            })?;
            let stamp = now_ms();
            observed = Some(stamp);
            if record && proof.count <= 10_000 - cached_nodes {
                cached_nodes += proof.count;
                shared.insert(
                    key.clone(),
                    Shared {
                        snapshot: result.snapshot.clone(),
                        sources: roots.to_vec(),
                        observed_ms: stamp,
                        proof,
                    },
                );
            }
            Ok(result)
        };
        let result = job();
        if let Some((key, 0)) = member
            && let Some(expired) = shared.remove(&key)
        {
            cached_nodes -= expired.proof.count;
        }
        // A stale reference is only useful if its data are still readable.
        let old = if result.is_err() {
            old.filter(|s| {
                s.entries.iter().all(|e| {
                    e.object.as_ref().is_none_or(|h| {
                        let key = (h.clone(), e.size);
                        if verified.contains(&key) {
                            return true;
                        }
                        if repo.verify_object(h, e.size).is_err() {
                            return false;
                        }
                        verified.insert(key);
                        true
                    })
                })
            })
        } else {
            old
        };
        let item = match result {
            Ok(o) => Item {
                game: target.game.clone(),
                snapshot_id: Some(o.snapshot.id),
                snapshot_ms: Some(o.snapshot.created_ms),
                observed_ms: observed,
                status: if o.created {
                    Status::Captured
                } else {
                    Status::Unchanged
                },
                reason: None,
                scanned: o.scanned,
                new_bytes: o.new_bytes,
            },
            Err(reason) => Item {
                game: target.game.clone(),
                snapshot_id: old.map(|s| s.id.clone()),
                snapshot_ms: old.map(|s| s.created_ms),
                observed_ms: None,
                status: if old.is_some() {
                    Status::Previous
                } else if matches!(
                    reason,
                    Reason::ReadError | Reason::Unsafe | Reason::LowSpace
                ) {
                    Status::Failed
                } else {
                    Status::Skipped
                },
                reason: Some(reason),
                scanned: 0,
                new_bytes: 0,
            },
        };
        items.push(item);
        check_cancel()?;
    }
    let b = Batch {
        version: 1,
        id: Uuid::new_v4().to_string(),
        created_ms: now_ms(),
        elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        items,
    };
    let dir = repo.root().join("library");
    validate(repo, &b)?;
    directory(&dir, true)?;
    check_cancel()?;
    put_record(repo, &dir.join(format!("{}.json", b.id)), &b, false)?;
    Ok((b, warnings))
}
