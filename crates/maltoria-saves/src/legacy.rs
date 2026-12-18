//! Read-only discovery of v0 files. The JSON's absolute paths are hints used
//! only to derive the numbered folder names. Never open an original save path.
use crate::{
    identity::{Registry, plan_legacy},
    repository::{directory, load, publish_json},
    *,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};
#[derive(Deserialize)]
struct M0 {
    folders: Vec<PathBuf>,
    digest: String,
    bytes: u64,
    automatic: bool,
    created_ms: i64,
}
#[derive(Deserialize)]
struct Settings {
    folders: Vec<PathBuf>,
    automatic: bool,
}
#[derive(Default, Debug)]
pub struct Migration {
    pub imported: Vec<String>,
    pub existing: Vec<String>,
    pub damaged: Vec<(String, String)>,
}
#[derive(Serialize, Deserialize)]
struct Receipt {
    old_sha: String,
    snapshot: String,
}
fn legacy_hash(inventory: &[Entry], roots: &[(String, String)]) -> io::Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    for (location, label) in roots {
        let entries = inventory
            .iter()
            .filter(|e| &e.location_id == location)
            .map(|e| (e.path.as_str(), e))
            .collect::<BTreeMap<_, _>>();
        let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for key in entries.keys().copied().filter(|p| !p.is_empty()) {
            children
                .entry(key.rsplit_once('/').map_or("", |p| p.0))
                .or_default()
                .push(key)
        }
        let mut visit = vec![""];
        while let Some(path) = visit.pop() {
            let e = entries
                .get(path)
                .ok_or_else(|| invalid("invalid v0 tree"))?;
            hasher.update(label.as_bytes());
            if !path.is_empty() {
                hasher.update(b"/");
                hasher.update(path.as_bytes())
            }
            hasher.update([0]);
            if let Some(h) = &e.object {
                hasher.update([1]);
                let mut raw = [0u8; 32];
                for (i, b) in raw.iter_mut().enumerate() {
                    *b = u8::from_str_radix(&h[2 * i..2 * i + 2], 16)
                        .map_err(|_| invalid("invalid hex"))?
                }
                hasher.update(raw);
                size = size
                    .checked_add(e.size)
                    .ok_or_else(|| invalid("size overflow"))?;
            } else {
                hasher.update([0]);
                if let Some(v) = children.get(path) {
                    visit.extend(v.iter().copied())
                }
            }
        }
    }
    Ok((format!("{:x}", hasher.finalize()), size))
}
pub fn migrate_entry(repo: &Repository, old: &Path) -> io::Result<Migration> {
    let mut result = Migration::default();
    if !old.try_exists()? {
        return Ok(result);
    }
    if !fs::symlink_metadata(old)?.is_dir() {
        return Err(invalid("v0 entry is not a directory"));
    }
    let old = old.canonicalize()?;
    let key = old
        .file_name()
        .and_then(|x| x.to_str())
        .filter(|x| is_hash(x))
        .ok_or_else(|| invalid("invalid v0 key"))?;
    let settings = old.join("settings.json");
    if settings.try_exists()? {
        let res: io::Result<Settings> = load(&settings);
        match res {
            Ok(cfg) => {
                let _enabled = cfg.automatic;
                if cfg.folders.len() > MAX_LOCATIONS || cfg.folders.iter().any(|p| !p.is_absolute())
                {
                    result
                        .damaged
                        .push(("settings.json".into(), "invalid legacy locations".into()))
                }
            }
            Err(e) => result.damaged.push(("settings.json".into(), e.to_string())),
        }
    }
    let mut dirs = vec![];
    for e in fs::read_dir(&old)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(v) = name.strip_prefix("snapshot-") {
            let stamp = v
                .split_once('-')
                .and_then(|p| p.0.parse::<i64>().ok())
                .unwrap_or(i64::MAX);
            dirs.push((stamp, name, e.path()))
        }
    }
    dirs.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let guard = repo.lock()?;
    let receipts = repo.root().join("migrations");
    directory(&receipts)?;
    let receipts = receipts.join(key);
    directory(&receipts)?;
    for (_, name, dir) in dirs {
        let attempt = (|| -> io::Result<(String, bool)> {
            if !fs::symlink_metadata(&dir)?.is_dir() {
                return Err(invalid("invalid v0 directory"));
            }
            let m: M0 = load(&dir.join("manifest.json"))?;
            let id = name
                .strip_prefix(&format!("snapshot-{}-", m.created_ms))
                .filter(|id| is_id(id))
                .ok_or_else(|| invalid("invalid v0 snapshot identifier"))?
                .to_owned();
            if !is_hash(&m.digest) || m.folders.is_empty() || m.folders.len() > MAX_LOCATIONS {
                return Err(invalid("invalid v0 manifest"));
            }
            let receipt = receipts.join(format!("{id}.json"));
            if receipt.try_exists()? {
                let r: Receipt = load(&receipt)?;
                if r.old_sha != m.digest || r.snapshot != id {
                    return Err(invalid("v0 receipt collision"));
                }
                // A deliberately pruned migrated snapshot is not resurrected on restart.
                return Ok((id, false));
            }
            let mut numbered = vec![];
            let mut expected = BTreeSet::from(["manifest.json".to_string()]);
            for (i, l) in m.folders.iter().enumerate() {
                let base = l
                    .file_name()
                    .and_then(|x| x.to_str())
                    .filter(|x| safe_component(x))
                    .ok_or_else(|| invalid("unsafe v0 location"))?;
                let n = format!("{:02}-{base}", i + 1);
                expected.insert(n.clone());
                numbered.push(n)
            }
            for e in fs::read_dir(&dir)? {
                let n = e?.file_name();
                if n != ".DS_Store" && !n.to_str().is_some_and(|n| expected.contains(n)) {
                    return Err(invalid("unexpected v0 snapshot content"));
                }
            }
            // Plan the UUIDs without publishing an identity or holding the
            // identity lock during the two bounded content scans. A concurrent
            // edit must win, and can be retried with fresh identities.
            let before = Registry::read(repo.root())?;
            let mut planned = before.clone();
            let (game, mut sources) = plan_legacy(&mut planned, key, &m.folders)?;
            let mut roots = vec![];
            for (source, n) in sources.iter_mut().zip(numbered) {
                source.physical = dir.join(&n);
                roots.push((source.location.id.clone(), n))
            }
            let outcome = guard.capture_validated(
                &game,
                &sources,
                if m.automatic {
                    Trigger::LegacyExit
                } else {
                    Trigger::LegacyManual
                },
                true,
                Some((id.clone(), m.created_ms)),
                |_| Ok(()),
                |s| {
                    if legacy_hash(&s.entries, &roots)? != (m.digest.clone(), m.bytes) {
                        return Err(invalid(
                            "legacy file contents do not match original manifest",
                        ));
                    }
                    s.validate()?;
                    // Reject an existing conflicting manifest before publishing
                    // the candidate registry, including on interrupted retries.
                    match repo.read_snapshot(&s.id) {
                        Ok(existing) if existing != *s => {
                            return Err(invalid("legacy snapshot identity collision"));
                        }
                        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                        _ => {}
                    }
                    Registry::update(repo.root(), |r| {
                        if *r != before {
                            return Err(io::Error::new(
                                io::ErrorKind::WouldBlock,
                                "save associations changed during migration; retry",
                            ));
                        }
                        *r = planned;
                        Ok(())
                    })
                },
            )?;
            publish_json(
                &receipt,
                &Receipt {
                    old_sha: m.digest,
                    snapshot: id.clone(),
                },
            )?;
            Ok((id, outcome.created))
        })();
        match attempt {
            Ok((id, true)) => result.imported.push(id),
            Ok((id, false)) => result.existing.push(id),
            Err(e) => result.damaged.push((name, e.to_string())),
        }
    }
    Ok(result)
}
pub fn migrate_all(repo: &Repository, base: &Path) -> io::Result<Migration> {
    let mut all = Migration::default();
    for e in fs::read_dir(base)? {
        let e = e?;
        let n = e.file_name().to_string_lossy().into_owned();
        if !is_hash(&n) {
            continue;
        }
        match migrate_entry(repo, &e.path()) {
            Ok(mut a) => {
                all.imported.append(&mut a.imported);
                all.existing.append(&mut a.existing);
                all.damaged.extend(
                    a.damaged
                        .into_iter()
                        .map(|(p, msg)| (format!("{n}/{p}"), msg)),
                )
            }
            Err(err) => all.damaged.push((n, err.to_string())),
        }
    }
    Ok(all)
}
