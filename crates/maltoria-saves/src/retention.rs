//! Explicitly reviewed, two-phase pruning. Only automatic versions are eligible;
//! a manifest referenced by a library backup is never a candidate. The same
//! exclusive writer lock is used for assessment and execution, and a changed
//! assessment requires another review.
use crate::batch::{self, directory, now_ms, put_record, read_record};
use crate::{Repository, Trigger};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const QUARANTINE_MS: i64 = 7 * 24 * 60 * 60 * 1000;
fn bad(s: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mark {
    pub pinned: bool,
    pub note: String,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marks {
    version: u32,
    snapshots: BTreeMap<String, Mark>,
}
fn marks(repo: &Repository) -> io::Result<Marks> {
    let p = repo.root().join("retention.json");
    match fs::symlink_metadata(&p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Marks {
            version: 1,
            snapshots: BTreeMap::new(),
        }),
        Err(e) => Err(e),
        Ok(_) => {
            let m: Marks = read_record(&p)?;
            if m.version != 1 {
                return Err(bad("unsupported retention metadata"));
            }
            Ok(m)
        }
    }
}
pub fn annotations(repo: &Repository) -> io::Result<BTreeMap<String, Mark>> {
    Ok(marks(repo)?.snapshots)
}
pub fn annotate(repo: &Repository, id: &str, mark: Mark) -> io::Result<()> {
    let _lock = repo.lock()?;
    let s = repo.read_snapshot(id)?;
    if s.id != id || mark.note.len() > 4096 {
        return Err(bad("invalid annotation"));
    }
    let mut m = marks(repo)?;
    if mark == Mark::default() {
        m.snapshots.remove(id);
    } else {
        m.snapshots.insert(id.to_owned(), mark);
    }
    put_record(repo, &repo.root().join("retention.json"), &m, true)
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub keep_automatic: usize,
}
impl Default for Policy {
    fn default() -> Self {
        Self { keep_automatic: 10 }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub policy: Policy,
    pub snapshot_ids: Vec<String>,
    pub object_ids: Vec<String>,
    /// Allocated bytes on this filesystem (not the sum of logical file lengths).
    pub quarantine_bytes: u64,
    pub purge_bytes: u64,
    expired: BTreeMap<String, BTreeMap<String, (u64, u64, u64)>>,
    undated: BTreeMap<String, BTreeMap<String, (u64, u64, u64)>>,
}
fn id(s: &str) -> bool {
    Uuid::parse_str(s).is_ok_and(|v| v.to_string() == s)
}
fn hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn file_info(p: &Path) -> io::Result<(u64, u64, u64)> {
    let m = fs::symlink_metadata(p)?;
    if !m.is_file() || m.nlink() != 1 {
        return Err(bad("unexpected link or file type in storage"));
    }
    Ok((m.ino(), m.len(), m.blocks().saturating_mul(512)))
}
fn children(dir: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    if !directory(dir, false)? {
        return Ok(vec![]);
    }
    fs::read_dir(dir)?
        .map(|e| {
            let e = e?;
            Ok((
                e.file_name()
                    .into_string()
                    .map_err(|_| bad("non-Unicode repository entry"))?,
                e.path(),
            ))
        })
        .collect()
}
fn review_locked(repo: &Repository, policy: &Policy, now: i64) -> io::Result<Review> {
    // Stale partial imports / restore journals are not proof of orphanhood.
    for name in ["staging", "transactions", "restore-transactions"] {
        if !children(&repo.root().join(name))?.is_empty() {
            return Err(bad("unfinished repository transaction"));
        }
    }
    if !crate::restore::pending_transactions(repo.root())?.is_empty() {
        return Err(bad("unfinished restore"));
    }
    for (name, path) in children(&repo.root().join("snapshots"))? {
        if name == ".DS_Store" && fs::symlink_metadata(&path)?.is_file() {
            continue; // Finder metadata is not a manifest; never delete it.
        }
        if !name.strip_suffix(".json").is_some_and(id) {
            return Err(bad("unrecognized manifest entry"));
        }
    }
    let batches = batch::list(repo)?;
    let snapshots = repo.list_snapshots()?;
    let ids: BTreeSet<_> = snapshots.iter().map(|s| s.id.clone()).collect();
    let m = marks(repo)?;
    if !m.snapshots.keys().all(|k| ids.contains(k)) {
        return Err(bad("dangling annotation"));
    }
    let mut keep: BTreeSet<_> = m.snapshots.keys().cloned().collect(); // notes are user-authored data
    for b in batches {
        for item in b.items {
            if let Some(s) = item.snapshot_id {
                keep.insert(s);
            }
        }
    }
    let mut sets = BTreeMap::<&str, Vec<_>>::new();
    for s in &snapshots {
        sets.entry(&s.game.set_id).or_default().push(s);
    }
    for history in sets.values_mut() {
        history.sort_by(|a, b| {
            (crate::ordering_ms(b.created_ms, now), &b.id)
                .cmp(&(crate::ordering_ms(a.created_ms, now), &a.id))
        });
        if let Some(s) = history.first() {
            keep.insert(s.id.clone());
        }
        let mut n = 0;
        for s in history {
            // A foreign clock is not evidence that this automatic backup is
            // old enough to expire. Preserve it without using a normal slot.
            if crate::ordering_ms(s.created_ms, now).is_none() {
                keep.insert(s.id.clone());
                continue;
            }
            if matches!(s.trigger, Trigger::Exit | Trigger::LegacyExit) {
                n += 1;
                if n <= policy.keep_automatic {
                    keep.insert(s.id.clone());
                }
            } else {
                keep.insert(s.id.clone());
            }
        }
    }
    let mut sizes = BTreeMap::new();
    let mut live = BTreeSet::new();
    let mut dead = Vec::new();
    let mut quarantine_bytes = 0u64;
    for snap in &snapshots {
        let kept = keep.contains(&snap.id);
        if !kept {
            quarantine_bytes = quarantine_bytes.saturating_add(
                file_info(
                    &repo
                        .root()
                        .join("snapshots")
                        .join(format!("{}.json", snap.id)),
                )?
                .2,
            );
            dead.push(snap.id.clone());
        }
        for e in &snap.entries {
            if let Some(h) = &e.object {
                if sizes
                    .insert(h.clone(), e.size)
                    .is_some_and(|old| old != e.size)
                {
                    return Err(bad("inconsistent object size"));
                }
                if kept {
                    live.insert(h.clone());
                }
            }
        }
    }
    // Refuse the *whole* operation on an incomplete or corrupt graph, even if
    // the missing object belongs to an otherwise removable snapshot.
    for (h, size) in &sizes {
        repo.verify_object(h, *size)?
    }
    let mut objects = Vec::new();
    for (prefix, dir) in children(&repo.root().join("objects"))? {
        if !hex(&prefix, 2) {
            return Err(bad("unexpected shard"));
        }
        for (hash, p) in children(&dir)? {
            if !hex(&hash, 64) || !hash.starts_with(&prefix) {
                return Err(bad("unrecognized object"));
            }
            let (_, len, allocated) = file_info(&p)?;
            if !live.contains(&hash) {
                if !sizes.contains_key(&hash) {
                    repo.verify_object(&hash, len)?
                }
                quarantine_bytes = quarantine_bytes.saturating_add(allocated);
                objects.push(hash);
            }
        }
    }
    dead.sort();
    objects.sort();
    let mut expired = BTreeMap::new();
    let mut undated = BTreeMap::new();
    let mut purge_bytes = 0u64;
    for (name, dir) in children(&repo.root().join("quarantine"))? {
        let (stamp, nonce) = name
            .split_once('_')
            .ok_or(bad("invalid quarantine generation"))?;
        let stamp = stamp
            .parse::<i64>()
            .map_err(|_| bad("invalid quarantine time"))?;
        if !id(nonce) || stamp < 0 {
            return Err(bad("invalid quarantine generation"));
        }
        let mut files = BTreeMap::new();
        for (file, p) in children(&dir)? {
            if !(file.strip_prefix("blob-").is_some_and(|s| hex(s, 64))
                || file.strip_prefix("snap-").is_some_and(id))
            {
                return Err(bad("unexpected quarantined data"));
            }
            files.insert(file, file_info(&p)?);
        }
        if stamp == 0 {
            // An unset clock has no meaningful age; never purge this generation
            // until it has been re-dated and completed a full grace period.
            undated.insert(name, files);
        } else if now.saturating_sub(stamp) >= QUARANTINE_MS {
            purge_bytes = files
                .values()
                .fold(purge_bytes, |v, i| v.saturating_add(i.2));
            expired.insert(name, files);
        }
    }
    Ok(Review {
        policy: policy.clone(),
        snapshot_ids: dead,
        object_ids: objects,
        quarantine_bytes,
        purge_bytes,
        expired,
        undated,
    })
}
pub fn review(repo: &Repository, policy: Policy) -> io::Result<Review> {
    let _lock = repo.lock()?;
    review_locked(repo, &policy, now_ms())
}
pub fn apply(repo: &Repository, approved: &Review) -> io::Result<()> {
    let _lock = repo.lock()?;
    let now = now_ms();
    let actual = review_locked(repo, &approved.policy, now)?;
    if &actual != approved {
        return Err(bad("history changed; review again"));
    }
    let q = repo.root().join("quarantine");
    directory(&q, true)?;
    if !actual.snapshot_ids.is_empty() || !actual.object_ids.is_empty() {
        let group = q.join(format!("{}_{}", now, Uuid::new_v4()));
        directory(&group, true)?;
        let snapshots = repo.root().join("snapshots");
        for id in actual.snapshot_ids {
            fs::rename(
                snapshots.join(format!("{id}.json")),
                group.join(format!("snap-{id}")),
            )?
        }
        File::open(&snapshots)?.sync_all()?;
        File::open(&group)?.sync_all()?;
        let mut shards = BTreeSet::new();
        for h in actual.object_ids {
            let source = repo.object_path(&h)?;
            shards.insert(source.parent().unwrap().to_owned());
            fs::rename(source, group.join(format!("blob-{h}")))?;
        }
        for dir in shards {
            File::open(dir)?.sync_all()?
        }
        File::open(&group)?.sync_all()?;
    }
    if now > 0 {
        for name in actual.undated.keys() {
            let nonce = name.split_once('_').expect("validated generation").1;
            let target = q.join(format!("{now}_{nonce}"));
            match fs::symlink_metadata(&target) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
                Ok(_) => return Err(bad("quarantine generation collision")),
            }
            fs::rename(q.join(name), target)?;
        }
    }
    for (name, files) in actual.expired {
        let group = q.join(name);
        for (f, _) in files {
            fs::remove_file(group.join(f))?;
        }
        fs::remove_dir(group)?;
    }
    File::open(q)?.sync_all()
}
