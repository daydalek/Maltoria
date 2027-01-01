//! Read-only cache of immutable remote history and game records.
use super::{META, bad, hash_ok, sha};
use crate::Repository;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};
use tempfile::NamedTempFile;

const DIR: &str = "remote-cache-v1";
const CAP: u64 = 32 * 1024 * 1024;
static WRITE_COUNT: AtomicUsize = AtomicUsize::new(0);

fn root(repo: &Repository) -> PathBuf {
    repo.root().join(DIR)
}

fn path(repo: &Repository, kind: &str, digest: &str) -> io::Result<PathBuf> {
    if !matches!(kind, "history" | "game") || !hash_ok(digest) {
        return Err(bad("invalid remote cache key"));
    }
    Ok(root(repo).join(kind).join(format!("{digest}.json")))
}

fn ensure_dir(dir: &Path) -> io::Result<()> {
    match fs::create_dir(dir) {
        Ok(()) => File::open(dir.parent().unwrap_or(dir))?.sync_all(),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(dir)?.is_dir() {
                Ok(())
            } else {
                Err(bad("remote cache path is not a directory"))
            }
        }
        Err(e) => Err(e),
    }
}

pub(super) fn read(repo: &Repository, kind: &str, digest: &str) -> io::Result<Option<Vec<u8>>> {
    let file = path(repo, kind, digest)?;
    let handle = match crate::scan::open_abs(&file, false) {
        Ok(handle) => handle,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !handle.metadata()?.is_file() {
        let _ = fs::remove_file(&file);
        return Ok(None);
    }
    let mut bytes = Vec::new();
    handle.take((META + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > META || sha(&bytes) != digest {
        let _ = fs::remove_file(&file);
        return Ok(None);
    }
    Ok(Some(bytes))
}

pub(super) fn write(repo: &Repository, kind: &str, digest: &str, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > META || sha(bytes) != digest {
        return Err(bad("refusing to cache unverified remote metadata"));
    }
    let dest = path(repo, kind, digest)?;
    ensure_dir(&root(repo))?;
    ensure_dir(dest.parent().unwrap())?;
    let mut tmp = NamedTempFile::new_in(dest.parent().unwrap())?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&dest).map_err(|e| e.error)?;
    File::open(dest.parent().unwrap())?.sync_all()?;
    let count = WRITE_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    if count % 32 == 0 || bytes.len() >= 1 << 20 {
        trim(repo)?;
    }
    Ok(())
}

fn trim(repo: &Repository) -> io::Result<()> {
    let mut files = Vec::new();
    let mut total = 0u64;
    for kind in ["history", "game"] {
        let dir = root(repo).join(kind);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = entry?;
            let meta = entry.metadata()?;
            if !meta.is_file() {
                continue;
            }
            total = total.saturating_add(meta.len());
            files.push((
                meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                entry.path(),
                meta.len(),
            ));
        }
    }
    if total <= CAP {
        return Ok(());
    }
    files.sort_by_key(|(mtime, _, _)| *mtime);
    for (_, path, len) in files {
        if total <= CAP {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
    Ok(())
}

pub fn clear_metadata_cache(repo: &Repository) -> io::Result<()> {
    let dir = root(repo);
    match fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(meta) if meta.is_dir() => {
            fs::remove_dir_all(&dir)?;
            Ok(())
        }
        Ok(_) => Err(bad("remote cache path is not a directory")),
    }
}
