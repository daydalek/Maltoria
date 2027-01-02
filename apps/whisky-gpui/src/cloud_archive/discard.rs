//! Explicit source unlink. Unlike installation cleanup, this covers every
//! manifest slot, including unselected groups and interrupted transfers.
use super::*;

fn existing_dir(path: &Path) -> io::Result<bool> {
    match dir_safe(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn discard_file(path: &Path, node: Option<(u64, u64)>, length: u64, hash: &str) -> io::Result<()> {
    let meta = match regular(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?.metadata()?,
    };
    if node != Some((meta.dev(), meta.ino())) || meta.len() != length {
        return Err(invalid("download changed before discard"));
    }
    retire_partial(path.parent().unwrap(), path, &meta, Some(hash))
}

fn discard_manifest(path: &Path, record: &impl Serialize) -> io::Result<()> {
    let part = manifest_part(path, record).ok_or_else(|| invalid("download manifest changed"))?;
    retire_partial(
        path.parent().unwrap(),
        path,
        &part.metadata,
        Some(&part.sha256),
    )
}

/// Caller holds the queue lease until the binding has been removed.
pub(crate) fn discard_downloads(
    data: &Path,
    binding: &Binding,
    history: Option<&str>,
) -> io::Result<()> {
    binding.verify()?;
    let downloads = data.join("downloads");
    let root = downloads.join(binding.cache_id().to_string());
    let present = existing_dir(&downloads)? && existing_dir(&root)?;
    let _lease = present.then(|| cache_lease(&root)).transpose()?;
    if let Some(key) = history {
        let marks = extraction_history(data, key)?;
        if !marks.is_empty() {
            let local = binding.objects().iter().map(RemoteObject::cache_name).collect::<Vec<_>>();
            let names = local.iter().map(|name| name.as_ref()).collect();
            for mark in marks {
                mark.discard(data, &names)?;
            }
            forget_extractions(data, key)?;
        }
    }
    if !present {
        return Ok(());
    }
    let archives = root.join("archives");
    let work = root.join("transfers");
    existing_dir(&archives)?;
    existing_dir(&work)?;
    for (i, object) in binding.objects().iter().enumerate() {
        let dest = archives.join(object.cache_name().as_ref());
        let verified = work.join(format!("{i}.verified.json"));
        let checkpoint = work.join(format!("{i}.json"));
        if let Some(record) = read_json::<Checkpoint>(&verified, 1024)? {
            if record.length != object.length
                || object.sha256.as_ref().is_some_and(|h| *h != record.sha256)
            {
                return Err(invalid("download manifest mismatch"));
            }
            discard_file(&dest, record.published_node, record.length, &record.sha256)?;
            discard_manifest(&verified, &record)?;
        } else if !matches!(fs::symlink_metadata(&dest), Err(e) if e.kind() == io::ErrorKind::NotFound)
        {
            return Err(invalid("missing download ownership record"));
        }
        if let Some(cp) = read_json::<PartialState>(&checkpoint, 1024)? {
            if cp.file.get_version_num() != 4 || cp.length > object.length {
                return Err(invalid("invalid partial download"));
            }
            let partial = work.join(format!("partial-{}", cp.file));
            discard_file(&partial, cp.owned_node, cp.length, &cp.sha256)?;
            discard_manifest(&checkpoint, &cp)?;
        }
    }
    // Keep the lock inode stable across processes. Never recurse over unknown files.
    for dir in [archives, work] {
        match fs::remove_dir(dir) {
            Err(e)
                if !matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                ) =>
            {
                return Err(e);
            }
            _ => {}
        }
    }
    Ok(())
}

fn is_managed_transfer_temp(name: &str) -> bool {
    let suffix = name
        .strip_prefix("partial-")
        .or_else(|| name.strip_prefix("quarantine-"));
    suffix.is_some_and(|rest| {
        Uuid::parse_str(rest).is_ok_and(|id| id.get_version_num() == 4)
    })
}

fn remove_managed_regular_file(parent_meta: &Metadata, path: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    if !meta.is_file() {
        return Ok(());
    }
    let Some(parent) = path.parent() else {
        return Err(invalid("missing download cache parent"));
    };
    if !same_node(parent_meta, &dir_safe(parent)?) {
        return Err(invalid("download cache directory changed during force discard"));
    }
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// User-confirmed force unlink cleanup strictly confined inside Maltoria's
/// managed download cache directory for `binding`. Unlike `discard_downloads`,
/// this will not deadlock on externally modified cache files or missing
/// `.verified.json` manifests, while still refusing active leases, never
/// following symlinks, and preserving unrelated foreign files.
pub(crate) fn force_discard_downloads(
    data: &Path,
    binding: &Binding,
    history: Option<&str>,
) -> io::Result<()> {
    binding.verify()?;
    let downloads = data.join("downloads");
    let root = downloads.join(binding.cache_id().to_string());
    let present = existing_dir(&downloads)? && existing_dir(&root)?;
    let _lease = present.then(|| cache_lease(&root)).transpose()?;
    if let Some(key) = history {
        if let Ok(marks) = extraction_history(data, key)
            && !marks.is_empty()
        {
            let local = binding.objects().iter().map(RemoteObject::cache_name).collect::<Vec<_>>();
            let names = local.iter().map(|name| name.as_ref()).collect();
            for mark in marks {
                let _ = mark.discard(data, &names);
            }
            let _ = forget_extractions(data, key);
        }
    }
    if !present {
        return Ok(());
    }
    let archives = root.join("archives");
    let work = root.join("transfers");
    let archives_meta = existing_dir(&archives)?.then(|| dir_safe(&archives)).transpose()?;
    let work_meta = existing_dir(&work)?.then(|| dir_safe(&work)).transpose()?;
    for (i, object) in binding.objects().iter().enumerate() {
        if let Some(ref am) = archives_meta {
            let dest = archives.join(object.cache_name().as_ref());
            remove_managed_regular_file(am, &dest)?;
        }
        if let Some(ref wm) = work_meta {
            let verified = work.join(format!("{i}.verified.json"));
            let checkpoint = work.join(format!("{i}.json"));
            if let Ok(Some(cp)) = read_json::<PartialState>(&checkpoint, 1024)
                && cp.file.get_version_num() == 4
            {
                let partial = work.join(format!("partial-{}", cp.file));
                remove_managed_regular_file(wm, &partial)?;
            }
            remove_managed_regular_file(wm, &verified)?;
            remove_managed_regular_file(wm, &checkpoint)?;
        }
    }
    // Remove orphaned Maltoria-generated partial-<uuid> / quarantine-<uuid>
    // regular files inside transfers/, leaving any unrelated user files untouched.
    if let Some(ref wm) = work_meta {
        for entry in fs::read_dir(&work)? {
            let entry = entry?;
            let name = entry.file_name();
            if name.to_str().is_some_and(is_managed_transfer_temp) {
                remove_managed_regular_file(wm, &entry.path())?;
            }
        }
    }
    for dir in [archives, work] {
        match fs::remove_dir(dir) {
            Err(e)
                if !matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                ) =>
            {
                return Err(e);
            }
            _ => {}
        }
    }
    Ok(())
}
