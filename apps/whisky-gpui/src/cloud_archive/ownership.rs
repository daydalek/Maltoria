//! App-private durable mapping from the entry acknowledged by the helper to
//! filesystem proof from the install receipt. Old installs have no such claim.
use super::{atomic_json, dir_safe, invalid, owned_directory, read_json};
use maltoria_saves::{
    archive_install::local_removal::{
        InstallOwnership, PendingRemoval, TerminalRemoval, pending_status, terminal_status,
    },
    identity::EntryKey,
};
use std::{fs::File, io, path::{Path, PathBuf}};

const DIR: &str = "cloud-install-ownership-v1";
const MAX_RECORD: u64 = 64 * 1024;

fn record_path(data: &Path, container: &str, entry: &str) -> PathBuf {
    let key = EntryKey { container: container.to_owned(), entry: entry.to_owned() }.legacy_key();
    data.join(DIR).join(key + ".json")
}

pub(crate) fn find(data: &Path, container: &str, actual_entry: &str) -> io::Result<Option<InstallOwnership>> {
    dir_safe(data)?;
    match dir_safe(&data.join(DIR)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
        Ok(_) => (),
    }
    let ownership: Option<InstallOwnership> =
        read_json(&record_path(data, container, actual_entry), MAX_RECORD)?;
    if let Some(owner) = &ownership {
        owner.validate()?;
        if owner.entry_id() != actual_entry || owner.container() != Path::new(container) {
            return Err(invalid("cloud install ownership does not match the selected entry"));
        }
    }
    Ok(ownership)
}

// Foundation standardizes these absolute folder keys even when the
// executable is later removed. Never use this spelling as file authority.
fn catalogue_path(path: &Path) -> &Path {
    #[cfg(target_os = "macos")]
    if path.starts_with("/private/var") || path.starts_with("/private/tmp") {
        if let Some(alias) = path.to_str().and_then(|s| s.strip_prefix("/private")) {
            return Path::new(alias);
        }
    }
    path
}

fn entry_id(container: &str, folder: &Path) -> io::Result<String> {
    let key = folder.strip_prefix(container).unwrap_or_else(|_| catalogue_path(folder)).to_str()
        .ok_or_else(|| invalid("invalid archive folder"))?;
    Ok(format!("folder:{container}:{key}"))
}

pub(crate) fn missing_install(data: &Path, container: &str, work: uuid::Uuid, folder: &Path) -> io::Result<bool> {
    let Some(old) = find(data, container, &entry_id(container, folder)?)? else { return Ok(false) };
    if old.work() != work || old.owned_directory() != folder { return Ok(false); }
    old.vacant()
}

// The new receipt proves exclusive publication. Only a prior receipt under the
// very same approved roots may be superseded, never an unrelated folder.
pub(crate) fn predecessor(data: &Path, approved: &super::InstallApproval, folder: &Path, work: uuid::Uuid)
    -> io::Result<Option<InstallOwnership>> {
    let container = approved.container.to_str().ok_or_else(|| invalid("invalid container"))?;
    let Some(old) = find(data, container, &entry_id(container, folder)?)? else { return Ok(None) };
    if old.owned_directory() != folder || old.work() != work
        || !old.same_install_root(approved.container_node, approved.library_node)
        || pending_status(&old)?.is_some() || terminal_status(&old)?.is_some()
    { return Err(io::ErrorKind::AlreadyExists.into()); }
    Ok(Some(old))
}

/// Preflight only. Swift checks the live mapping again under its catalogue lock.
pub(crate) fn check_slot(data: &Path, approved: &super::InstallApproval, folder: &Path,
    work: Option<uuid::Uuid>) -> io::Result<()> {
    let container = approved.container.to_str().ok_or_else(|| invalid("invalid container"))?;
    let entry = entry_id(container, folder)?;
    let old = match work {
        Some(id) => predecessor(data, approved, folder, id)?,
        None => find(data, container, &entry)?,
    };
    if let Some(owner) = &old {
        if work != Some(owner.work()) || !owner.vacant()? { return Err(io::ErrorKind::AlreadyExists.into()); }
    }
    let Some(library) = read_json::<serde_json::Value>(&approved.container.join("Folder Games.json"),64<<20)? else {
        return Ok(());
    };
    let at_target = |key: &str| catalogue_path(&approved.container.join(key)) == catalogue_path(folder);
    let in_list = |name: &str| library[name].as_array().is_some_and(|values|
        values.iter().filter_map(|v|v.as_str()).any(at_target));
    let stored = &library["cloudArchiveInstalls"][&entry];
    let matching = old.as_ref().is_some_and(|owner| {
        let uuid = |field: &str| stored[field].as_str().and_then(|v|uuid::Uuid::parse_str(v).ok());
        uuid("work")==Some(owner.work()) && uuid("install")==Some(owner.transaction())
            && stored["proof"].as_str()==Some(owner.proof()) && stored["removal"].is_null()
            && stored["gameNode"]==serde_json::json!([owner.game_node().0.to_string(),owner.game_node().1.to_string()])
    });
    let different_exe = library["executables"].as_object().is_some_and(|map| map.iter().any(|(key,value)| {
        at_target(key) && !old.as_ref().is_some_and(|o| value.as_str().is_some_and(|exe|
            catalogue_path(&approved.container.join(exe)) == catalogue_path(o.executable())))
    }));
    if different_exe || in_list("roots") || (!matching && (old.is_some() || !stored.is_null()
        || in_list("excludedFolders") || in_list("assignedFolders"))) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    Ok(())
}

pub(crate) fn record(data: &Path, owner: &InstallOwnership) -> io::Result<()> {
    owner.validate()?;
    dir_safe(data)?;
    let directory = data.join(DIR);
    owned_directory(&directory)?;
    File::open(data)?.sync_all()?;
    let container = owner.container().to_str().ok_or_else(|| invalid("invalid ownership container"))?;
    let locked = File::open(&directory)?;
    locked.lock()?;
    if let Some(existing) = find(data, container, owner.entry_id())? {
        if existing == *owner { return Ok(()); }
        return Err(invalid("conflicting cloud install ownership"));
    }
    atomic_json(&record_path(data, container, owner.entry_id()), owner)
}

/// Retain the local provenance in a retired ledger without touching the
/// source binding, game recovery folder or cached archives.
pub(crate) fn retire(data: &Path, owner: &InstallOwnership) -> io::Result<()> {
    owner.validate()?;
    let directory = data.join(DIR);
    dir_safe(data)?;
    dir_safe(&directory)?;
    let archived = directory.join("retired");
    owned_directory(&archived)?;
    let guard = File::open(&directory)?;
    guard.lock()?;
    let container = owner.container().to_str().ok_or_else(|| invalid("invalid ownership container"))?;
    let previous = find(data, container, owner.entry_id())?;
    let saved = archived.join(format!("{}.json", owner.transaction()));
    if let Some(existing) = read_json::<InstallOwnership>(&saved, MAX_RECORD)? {
        if existing != *owner { return Err(invalid("retained ownership conflicts")); }
    } else if previous.as_ref() == Some(owner) {
        atomic_json(&saved, owner)?;
    } else {
        return Err(invalid("cannot retire an unverified cloud installation"));
    }
    match previous {
        Some(existing) if existing == *owner => {
            std::fs::remove_file(record_path(data, container, owner.entry_id()))?;
            guard.sync_all()
        }
        None => Ok(()),
        Some(_) => Err(invalid("registered game ownership changed")),
    }
}

/// Display hints from durable helper ACKs. This does not establish live
/// filesystem proof and must never grant the ability to move a directory.
pub(crate) fn registered_entry_hints(
    data: &Path,
) -> io::Result<Vec<(uuid::Uuid, String, String)>> {
    let directory = data.join(DIR);
    dir_safe(data)?;
    match dir_safe(&directory) {
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(directory)?.take(4096).flatten() {
        if !entry.file_name().to_string_lossy().ends_with(".json") {
            continue;
        }
        let Ok(Some(owner)) = read_json::<InstallOwnership>(&entry.path(), MAX_RECORD) else {
            continue;
        };
        let Some(container) = owner.container().to_str() else { continue };
        if owner.validate().is_ok() && entry.path() == record_path(data, container, owner.entry_id()) {
            out.push((owner.work(), container.to_owned(), owner.entry_id().to_owned()));
        }
    }
    Ok(out)
}

/// Existing catalogue key plus fresh physical evidence. The native path is
/// corroboration only; it is never used to search for a different work.
pub(crate) fn live_display_work(
    data: &Path,
    container: &str,
    entry: &str,
    directory: &Path,
) -> io::Result<Option<uuid::Uuid>> {
    let Some(owner) = find(data, container, entry)? else { return Ok(None); };
    if owner.owned_directory() != directory
        || maltoria_saves::archive_install::local_removal::installed_directory(&owner)? != directory
    {
        return Ok(None);
    }
    Ok(Some(owner.work()))
}

/// Read only app-private ownership records. Stale, unrelated, malformed
/// and currently locked installations do not hide other verified recoveries.
/// A best-effort inventory is fine for discovery, but cannot authorize unlinking.
pub(crate) fn ensure_unlinkable(data: &Path, works: &std::collections::BTreeSet<uuid::Uuid>) -> io::Result<()> {
    dir_safe(data)?;
    let directory = data.join(DIR);
    match dir_safe(&directory) {
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "json") { continue; }
        let owner = read_json::<InstallOwnership>(&path, MAX_RECORD)?
            .ok_or_else(|| invalid("ownership changed"))?;
        if !works.contains(&owner.work()) { continue; }
        let container = owner.container().to_str().ok_or_else(|| invalid("invalid container"))?;
        if path != record_path(data, container, owner.entry_id()) || pending_status(&owner)?.is_some() {
            return Err(invalid("unresolved archive removal"));
        }
    }
    Ok(())
}

pub(crate) fn pending(data: &Path) -> io::Result<Vec<(InstallOwnership, PendingRemoval)>> {
    let directory = data.join(DIR);
    dir_safe(data)?;
    match dir_safe(&directory) {
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    }
    let mut result = Vec::new();
    for entry in std::fs::read_dir(directory)?.take(4096).flatten() {
        if !entry.file_name().to_string_lossy().ends_with(".json") { continue; }
        let Ok(Some(owner)) = read_json::<InstallOwnership>(&entry.path(), MAX_RECORD) else { continue; };
        let Some(container) = owner.container().to_str() else { continue; };
        if entry.path() != record_path(data, container, owner.entry_id()) {
            continue;
        }
        if let Ok(Some(status)) = pending_status(&owner) {
            result.push((owner, status));
        }
    }
    result.sort_by_key(|(owner, _)| (owner.work(), owner.transaction()));
    Ok(result)
}

pub(crate) fn recoverable(data: &Path) -> io::Result<Vec<(uuid::Uuid, PathBuf)>> {
    Ok(pending(data)?.into_iter().filter_map(|(owner, state)| match state {
        PendingRemoval::Staged { path, .. } => Some((owner.work(), path)),
        PendingRemoval::Unmoved { .. } => None,
    }).collect())
}

/// Completed recovery is a read-only path hint, independent of current card
/// visibility, current ownership, and pending launch coordination.
pub(crate) fn terminal(data: &Path) -> io::Result<Vec<(InstallOwnership, TerminalRemoval)>> {
    let active = data.join(DIR);
    dir_safe(data)?;
    let mut seen = std::collections::BTreeSet::new();
    let mut result = Vec::new();
    for (directory, retired) in [(active.clone(), false), (active.join("retired"), true)] {
        match dir_safe(&directory) {
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        for entry in std::fs::read_dir(directory)?.take(4096).flatten() {
            if !entry.file_name().to_string_lossy().ends_with(".json") { continue; }
            let Ok(Some(owner)) = read_json::<InstallOwnership>(&entry.path(), MAX_RECORD) else { continue; };
            let Some(container) = owner.container().to_str() else { continue; };
            let expected = if retired {
                active.join("retired").join(format!("{}.json", owner.transaction()))
            } else {
                record_path(data, container, owner.entry_id())
            };
            if entry.path() != expected || seen.contains(&owner.transaction()) {
                continue;
            }
            if let Ok(Some(receipt)) = terminal_status(&owner) {
                seen.insert(owner.transaction());
                result.push((owner, receipt));
            }
        }
    }
    result.sort_by_key(|(owner, _)| (owner.work(), owner.transaction()));
    Ok(result)
}
