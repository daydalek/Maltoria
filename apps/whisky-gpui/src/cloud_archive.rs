//! Persisted per-work cloud archive binding and verified local download staging.
//! This module has no cloud deletion API and does not write to game directories.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    ops::Range,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

pub(crate) mod google_drive;
pub(crate) mod onedrive;

const CHUNK: u64 = 4 * 1024 * 1024;
const MAX_PARTS: usize = 128;
const MAX_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024 * 1024;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Provider {
    GoogleDrive,
    OneDrive,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoteObject {
    pub provider: Provider,
    pub account: String,
    pub drive: String,
    pub item: String,
    pub revision: String,
    pub name: String,
    pub length: u64,
    pub sha256: Option<String>,
}

pub(crate) trait ArchiveSource: Send + Sync {
    fn refresh(&self, object: &RemoteObject) -> io::Result<RemoteObject>;
    fn read_range(&self, object: &RemoteObject, range: Range<u64>) -> io::Result<Vec<u8>>;
}
fn opaque(s: &str) -> bool {
    !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control)
}
fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn leaf(s: &str) -> bool {
    s.len() <= 200
        && !s.starts_with('.')
        && !s.ends_with([' ', '.'])
        && !s.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !s.chars().any(char::is_control)
        && matches!(
            Path::new(s).components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        )
}
fn same_version(a: &RemoteObject, b: &RemoteObject) -> bool {
    a.provider == b.provider
        && a.account == b.account
        && a.drive == b.drive
        && a.item == b.item
        && a.revision == b.revision
        && a.length == b.length
        && a.sha256 == b.sha256
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    id: Uuid,
    objects: Vec<RemoteObject>,
}
impl Binding {
    pub(crate) fn new(objects: Vec<RemoteObject>) -> io::Result<Self> {
        let b = Self {
            id: Uuid::new_v4(),
            objects,
        };
        b.verify()?;
        Ok(b)
    }
    pub(crate) fn objects(&self) -> &[RemoteObject] {
        &self.objects
    }
    pub(crate) fn provider(&self) -> Provider {
        self.objects[0].provider
    }
    fn verify(&self) -> io::Result<()> {
        let first = self
            .objects
            .first()
            .ok_or_else(|| invalid("no cloud archives"))?;
        if self.objects.len() > MAX_PARTS || self.id.get_version_num() != 4 {
            return Err(invalid("invalid cloud archive binding"));
        }
        let mut items = BTreeSet::new();
        let mut names = BTreeSet::new();
        let mut length = 0u64;
        for item in &self.objects {
            if item.provider != first.provider
                || item.account != first.account
                || item.drive != first.drive
                || !opaque(&item.account)
                || !opaque(&item.drive)
                || !opaque(&item.item)
                || !opaque(&item.revision)
                || !leaf(&item.name)
                || item.length == 0
                || !items.insert(&item.item)
                || !names.insert(item.name.to_lowercase())
                || item.sha256.as_ref().is_some_and(|hash| !digest(hash))
                || (item.provider == Provider::GoogleDrive && item.sha256.is_none())
            {
                return Err(invalid("invalid or duplicate cloud archive part"));
            }
            length = length
                .checked_add(item.length)
                .filter(|&v| v <= MAX_ARCHIVE_BYTES)
                .ok_or_else(|| invalid("cloud archive exceeds download limit"))?;
        }
        archive_entries(self.objects.iter().map(|o| o.name.as_str()))?;
        Ok(())
    }
}

pub(crate) struct BindingStore {
    root: PathBuf,
}
impl BindingStore {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }
    fn location(&self, game_id: &str) -> io::Result<PathBuf> {
        if !digest(game_id) {
            return Err(invalid("invalid work identity"));
        }
        Ok(self.root.join(format!("{game_id}.json")))
    }
    pub(crate) fn load(&self, game_id: &str) -> io::Result<Option<Binding>> {
        let path = self.location(game_id)?;
        if !self.root.try_exists()? {
            return Ok(None);
        }
        dir_safe(&self.root)?;
        let Some(b): Option<Binding> = read_json(&path, 1024 * 1024)? else {
            return Ok(None);
        };
        b.verify()?;
        Ok(Some(b))
    }
    pub(crate) fn save(&self, game_id: &str, binding: &Binding) -> io::Result<()> {
        binding.verify()?;
        let path = self.location(game_id)?;
        owned_directory(&self.root)?;
        atomic_json(&path, binding)
    }
}

fn dir_safe(path: &Path) -> io::Result<Metadata> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_dir() || m.permissions().mode() & 0o077 != 0 || path.canonicalize()? != path {
        return Err(invalid(
            "cloud archive cache directory is not private and canonical",
        ));
    }
    Ok(m)
}
fn owned_directory(path: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    dir_safe(path).map(|_| ())
}
fn regular(path: &Path) -> io::Result<File> {
    // Open and then compare to an unfollowed metadata lookup. The cache directory
    // is 0700; external archive apps may still change its contents as the same user.
    let before = fs::symlink_metadata(path)?;
    if !before.is_file() {
        return Err(invalid("unexpected object in cloud archive cache"));
    }
    let file = File::open(path)?;
    if !same_node(&before, &file.metadata()?) {
        return Err(invalid("cloud archive cache entry changed"));
    }
    Ok(file)
}
fn same_node(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino() && a.is_file() == b.is_file()
}
fn read_json<T: serde::de::DeserializeOwned>(path: &Path, max: u64) -> io::Result<Option<T>> {
    let f = match regular(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut b = Vec::new();
    f.take(max + 1).read_to_end(&mut b)?;
    if b.len() as u64 > max {
        return Err(invalid("oversized archive manifest"));
    }
    serde_json::from_slice(&b)
        .map(Some)
        .map_err(|_| invalid("invalid archive manifest"))
}
fn atomic_json(path: &Path, data: &impl Serialize) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("invalid archive path"))?;
    let temp = parent.join(format!(".tmp-{}", Uuid::new_v4()));
    let payload = serde_json::to_vec(data).map_err(|_| invalid("invalid archive manifest"))?;
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)?;
    f.write_all(&payload)?;
    f.sync_all()?;
    drop(f);
    if let Ok(meta) = fs::symlink_metadata(path)
        && !meta.is_file()
    {
        return Err(invalid("refusing to replace unexpected archive manifest"));
    }
    fs::rename(&temp, path)?;
    File::open(parent)?.sync_all()
}

#[derive(Debug)]
pub(crate) struct ArchiveEntries {
    pub indices: Vec<usize>,
    pub external_required: bool,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Family {
    Bytes,
    SplitZip,
    SplitRar,
    OldRar,
}

fn decimal(s: &str) -> Option<u32> {
    (!s.is_empty() && s.len() <= 5 && s.bytes().all(|c| c.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

/// Only downloads/opens recognized archive inputs. Validate known part ordering
/// and detect gaps; some formats cannot report a missing final part until opened.
pub(crate) fn archive_entries<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> io::Result<ArchiveEntries> {
    let mut groups = BTreeMap::<(Family, String), BTreeMap<u32, usize>>::new();
    let mut singles = BTreeMap::new();
    let mut external = false;
    let mut seen = BTreeSet::new();
    for (i, spelling) in names.into_iter().enumerate() {
        if !leaf(spelling) || i >= MAX_PARTS {
            return Err(invalid("invalid archive file name or count"));
        }
        let name = spelling.to_lowercase();
        if !seen.insert(name.clone()) {
            return Err(invalid("duplicate archive file name"));
        }
        let (prefix, ext) = name
            .rsplit_once('.')
            .ok_or_else(|| invalid("unsupported archive file"))?;
        let series = if let Some(n) = decimal(ext).filter(|_| ext.len() == 3)
            && [".zip", ".7z", ".rar"]
                .iter()
                .any(|suffix| prefix.ends_with(suffix))
        {
            external |= !prefix.ends_with(".zip");
            Some((Family::Bytes, prefix.to_owned(), n))
        } else if let Some(n) = ext
            .strip_prefix('z')
            .and_then(decimal)
            .filter(|_| ext.len() == 3)
        {
            external = true;
            Some((Family::SplitZip, prefix.to_owned(), n))
        } else if let Some(n) = ext
            .strip_prefix('r')
            .and_then(decimal)
            .filter(|_| ext.len() == 3)
        {
            external = true;
            Some((Family::OldRar, prefix.to_owned(), n))
        } else if ext == "rar"
            && let Some((base, n)) = prefix.rsplit_once(".part")
            && let Some(n) = decimal(n)
        {
            external = true;
            Some((Family::SplitRar, base.to_owned(), n))
        } else {
            None
        };
        if let Some((family, base, n)) = series {
            if groups
                .entry((family, base))
                .or_default()
                .insert(n, i)
                .is_some()
            {
                return Err(invalid("archive volumes overlap"));
            }
        } else if matches!(ext, "zip" | "7z" | "rar") {
            external |= ext != "zip";
            singles.insert(name, i);
        } else {
            return Err(invalid("unsupported archive file"));
        }
    }
    let mut entries = Vec::new();
    for ((family, base), numbers) in groups {
        let start = if family == Family::OldRar { 0 } else { 1 };
        if !numbers
            .keys()
            .copied()
            .eq(start..start + numbers.len() as u32)
        {
            return Err(invalid("archive volume is missing"));
        }
        match family {
            Family::SplitZip | Family::OldRar => {
                let ext = if family == Family::SplitZip {
                    "zip"
                } else {
                    "rar"
                };
                let entry = singles
                    .remove(&format!("{base}.{ext}"))
                    .ok_or_else(|| invalid("archive entry volume is missing"))?;
                entries.push(entry);
            }
            _ => {
                if family == Family::Bytes && singles.contains_key(&base) {
                    return Err(invalid("unpartitioned archive overlaps a split archive"));
                }
                entries.push(numbers[&start]);
            }
        }
    }
    entries.extend(singles.into_values());
    entries.sort_unstable();
    if entries.is_empty() {
        return Err(invalid("no supported archives selected"));
    }
    Ok(ArchiveEntries {
        indices: entries,
        external_required: external,
    })
}

/// Folder selection imports known archive-looking files only; a malformed or
/// incomplete selection is still rejected by Binding::new.
pub(crate) fn archive_candidate(name: &str) -> bool {
    if !leaf(name) {
        return false;
    }
    let name = name.to_lowercase();
    name.rsplit_once('.').is_some_and(|(base, ext)| {
        matches!(ext, "zip" | "rar" | "7z")
            || (ext.len() == 3
                && decimal(ext).is_some()
                && [".zip", ".7z", ".rar"].iter().any(|x| base.ends_with(x)))
            || (ext.len() == 3
                && (ext.starts_with('z') || ext.starts_with('r'))
                && decimal(&ext[1..]).is_some())
    })
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    length: u64,
    sha256: String,
}

fn hash_file(mut f: &File) -> io::Result<(u64, Sha256)> {
    let mut hash = Sha256::new();
    let mut buf = vec![0; 128 * 1024];
    let mut bytes = 0;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        hash.update(&buf[..n]);
    }
    Ok((bytes, hash))
}
fn hash_text(hash: &Sha256) -> String {
    format!("{:x}", hash.clone().finalize())
}
fn check_small(path: &Path) -> io::Result<Checkpoint> {
    let f = regular(path)?;
    let (length, hash) = hash_file(&f)?;
    Ok(Checkpoint {
        length,
        sha256: hash_text(&hash),
    })
}
struct OwnedPart {
    path: PathBuf,
    metadata: Metadata,
    sha256: String,
}

fn matches_archive_signature(path: &Path, files: &[PathBuf]) -> io::Result<bool> {
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or_else(|| invalid("invalid archive entry path"))?
        .to_lowercase();
    let mut file = regular(path)?;
    let mut initial = Vec::with_capacity(8);
    (&mut file).take(8).read_to_end(&mut initial)?;
    let zip = |bytes: &[u8]| {
        [b"PK\x03\x04", b"PK\x05\x06", b"PK\x07\x08"]
            .iter()
            .any(|signature| bytes.starts_with(*signature))
    };
    if name.ends_with(".7z") || name.ends_with(".7z.001") {
        return Ok(initial.starts_with(b"7z\xBC\xAF\x27\x1C"));
    }
    if name.ends_with(".rar") || name.ends_with(".rar.001") {
        return Ok(initial.starts_with(b"Rar!\x1A\x07\x00")
            || initial.starts_with(b"Rar!\x1A\x07\x01\x00"));
    }
    if name.ends_with(".zip") || name.ends_with(".zip.001") {
        if zip(&initial) {
            return Ok(true);
        }
        // Traditional split ZIP's terminal disk can start in the middle of a
        // member. Require its first sibling's signature and an EOCD on this disk.
        if let Some(base) = name.strip_suffix(".zip")
            && !initial.starts_with(b"MZ")
            && !initial.starts_with(b"#!")
            && let Some(first) = files.iter().find(|p| {
                p.file_name()
                    .and_then(|v| v.to_str())
                    .is_some_and(|n| n.to_lowercase() == format!("{base}.z01"))
            })
        {
            let start = regular(first)?;
            let mut marker = Vec::new();
            start.take(8).read_to_end(&mut marker)?;
            if zip(&marker) {
                let tail = file.metadata()?.len().min(66_000);
                file.seek(SeekFrom::End(-(tail as i64)))?;
                let mut trailer = Vec::new();
                file.take(tail).read_to_end(&mut trailer)?;
                return Ok(trailer.windows(4).any(|w| w == b"PK\x05\x06"));
            }
        }
    }
    Ok(false)
}

pub(crate) struct DownloadBatch {
    root: PathBuf,
    identity: Metadata,
    archives: Metadata,
    files: Vec<PathBuf>,
    owned: Vec<OwnedPart>,
    entries: ArchiveEntries,
    _lease: File,
}
impl DownloadBatch {
    pub(crate) fn files(&self) -> &[PathBuf] {
        &self.files
    }
    pub(crate) fn external_required(&self) -> bool {
        self.entries.external_required
    }
    fn check_directories(&self) -> io::Result<()> {
        if !same_node(&self.identity, &dir_safe(&self.root)?)
            || !same_node(&self.archives, &dir_safe(&self.root.join("archives"))?)
        {
            return Err(invalid("archive cache directory changed"));
        }
        Ok(())
    }
    pub(crate) fn opening_entries(&self) -> io::Result<Vec<PathBuf>> {
        self.check_directories()?;
        for part in &self.owned {
            let now = fs::symlink_metadata(&part.path)?;
            if !same_node(&part.metadata, &now)
                || now.len() != part.metadata.len()
                || now.modified()? != part.metadata.modified()?
            {
                return Err(invalid("archive cache file changed"));
            }
        }
        let entries: Vec<_> = self
            .entries
            .indices
            .iter()
            .map(|&i| self.files[i].clone())
            .collect();
        for entry in &entries {
            if !matches_archive_signature(entry, &self.files)? {
                return Err(invalid("archive content did not match the selected format"));
            }
        }
        Ok(entries)
    }

    /// Called only after successful registration and explicit choice/preference.
    /// Do not recurse or delete paths merely because they are in our cache.
    pub(crate) fn cleanup_after_success(self) -> io::Result<()> {
        self.check_directories()?;
        let quarantine = self.root.join(format!(".cleanup-{}", Uuid::new_v4()));
        owned_directory(&quarantine)?;
        let mut skipped = false;
        for (i, part) in self.owned.iter().enumerate() {
            self.check_directories()?;
            let inspected = match fs::symlink_metadata(&part.path) {
                Ok(m)
                    if m.is_file()
                        && same_node(&part.metadata, &m)
                        && part.metadata.len() == m.len() =>
                {
                    m
                }
                _ => {
                    skipped = true;
                    continue;
                }
            };
            if check_small(&part.path).map_or(true, |got| got.sha256 != part.sha256) {
                skipped = true;
                continue;
            }
            let held = quarantine.join(format!("part-{i}"));
            if fs::rename(&part.path, &held).is_err() {
                skipped = true;
                continue;
            }
            let valid = fs::symlink_metadata(&held).is_ok_and(|m| {
                m.is_file() && same_node(&inspected, &m) && inspected.len() == m.len()
            });
            if valid && check_small(&held).is_ok_and(|got| got.sha256 == part.sha256) {
                if fs::remove_file(&held).is_err() {
                    skipped = true;
                }
            } else {
                // A racing replacement is never deleted. Restore if the slot is
                // still free; otherwise keep the quarantined bytes too.
                skipped = true;
                let _ = fs::hard_link(&held, &part.path);
            }
        }
        let _ = fs::remove_dir(quarantine); // only if empty
        if skipped {
            Err(invalid("one or more download files were retained"))
        } else {
            Ok(())
        }
    }
}

fn interrupted(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "archive download cancelled",
        ))
    } else {
        Ok(())
    }
}

pub(crate) fn download(
    cache_root: &Path,
    binding: &Binding,
    source: &dyn ArchiveSource,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> io::Result<DownloadBatch> {
    binding.verify()?;
    // The caller supplies an app-owned local cache under its canonical app data root.
    owned_directory(cache_root)?;
    let root = cache_root.join(binding.id.to_string());
    owned_directory(&root)?;
    let identity = dir_safe(&root)?;
    let lease_path = root.join(".lock");
    let lease = match OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&lease_path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let _ = regular(&lease_path)?;
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(&lease_path)?
        }
        Err(e) => return Err(e),
    };
    lease.try_lock().map_err(|_| {
        io::Error::new(io::ErrorKind::WouldBlock, "archive download already in use")
    })?;
    let object_dir = root.join("archives");
    owned_directory(&object_dir)?;
    let archives = dir_safe(&object_dir)?;
    let work = root.join("transfers");
    owned_directory(&work)?;
    let total = binding.objects.iter().map(|o| o.length).sum();
    let mut done = 0;
    let mut files = Vec::new();
    let mut owned = Vec::new();
    for (i, item) in binding.objects.iter().enumerate() {
        interrupted(cancel)?;
        if !same_version(item, &source.refresh(item)?) {
            return Err(invalid("cloud archive source changed or account differs"));
        }
        let dest = object_dir.join(&item.name);
        let checkpoint = work.join(format!("{i}.json"));
        let verified = work.join(format!("{i}.verified.json"));
        let exists = match regular(&dest) {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        if !exists {
            // Checkpoints are write-once files plus a hash/length record. If an
            // interrupted write leaves an inconsistent partial, start a new
            // numbered partial without deleting anything the app did not verify.
            let old: Option<PartialState> = read_json(&checkpoint, 1024)?;
            let mut resume = None;
            if let Some(old) = old
                && old.file.get_version_num() == 4
                && old.length <= item.length
            {
                let path = work.join(format!("partial-{}", old.file));
                if let Ok(f) = regular(&path) {
                    let (length, hash) = hash_file(&f)?;
                    if length == old.length && hash_text(&hash) == old.sha256 {
                        let append = OpenOptions::new().append(true).open(&path)?;
                        if same_node(&f.metadata()?, &append.metadata()?) {
                            resume = Some((old.file, path, append, length, hash));
                        }
                    }
                }
            }
            let (uuid, partial, mut f, mut offset, mut hash) = match resume {
                Some(resume) => resume,
                None => {
                    let uuid = Uuid::new_v4();
                    let path = work.join(format!("partial-{uuid}"));
                    let f = OpenOptions::new()
                        .append(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&path)?;
                    (uuid, path, f, 0, Sha256::new())
                }
            };
            while offset < item.length {
                interrupted(cancel)?;
                let end = (offset + CHUNK).min(item.length);
                let bytes = source.read_range(item, offset..end)?;
                if bytes.len() as u64 != end - offset {
                    return Err(invalid("cloud download range length mismatch"));
                }
                f.write_all(&bytes)?;
                f.sync_data()?;
                hash.update(&bytes);
                offset = end;
                atomic_json(
                    &checkpoint,
                    &PartialState {
                        file: uuid,
                        length: offset,
                        sha256: hash_text(&hash),
                    },
                )?;
                progress(done + offset, total);
            }
            if !same_version(item, &source.refresh(item)?) {
                return Err(invalid("cloud source changed before download verification"));
            }
            let final_hash = hash_text(&hash);
            if item
                .sha256
                .as_ref()
                .is_some_and(|expected| expected != &final_hash)
            {
                return Err(invalid("cloud download integrity check failed"));
            }
            let written = f.metadata()?;
            if !same_node(&written, &fs::symlink_metadata(&partial)?) {
                return Err(invalid("archive partial changed before publishing"));
            }
            atomic_json(
                &verified,
                &Checkpoint {
                    length: item.length,
                    sha256: final_hash,
                },
            )?;
            fs::hard_link(&partial, &dest)?; // atomically publish with no overwrite
            File::open(&object_dir)?.sync_all()?;
            // Remove only the private alias just created/verified above. The
            // archive itself is kept until successful install + user choice.
            if same_node(&written, &fs::symlink_metadata(&partial)?) {
                fs::remove_file(&partial)?;
            }
        }
        let actual = check_small(&dest)?;
        let expected: Checkpoint = read_json(&verified, 1024)?
            .ok_or_else(|| invalid("archive lacks a download verification record"))?;
        if actual.length != item.length
            || expected.length != actual.length
            || expected.sha256 != actual.sha256
            || item
                .sha256
                .as_ref()
                .is_some_and(|hash| hash != &actual.sha256)
        {
            return Err(invalid("cached archive does not match verified download"));
        }
        let metadata = fs::symlink_metadata(&dest)?;
        if !metadata.is_file() {
            return Err(invalid("cached archive is not a regular file"));
        }
        owned.push(OwnedPart {
            path: dest.clone(),
            metadata,
            sha256: actual.sha256,
        });
        files.push(dest);
        done += item.length;
        progress(done, total);
    }
    Ok(DownloadBatch {
        root,
        identity,
        archives,
        files,
        owned,
        _lease: lease,
        entries: archive_entries(binding.objects.iter().map(|o| o.name.as_str()))?,
    })
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PartialState {
    file: Uuid,
    length: u64,
    sha256: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_archives_select_entrances_and_reject_visible_gaps() {
        let list = [
            "data.7z.002",
            "patch.zip",
            "data.7z.001",
            "bonus.z01",
            "bonus.zip",
        ];
        let info = archive_entries(list).unwrap();
        assert_eq!(info.indices, [1, 2, 4]);
        assert!(info.external_required);
        assert!(archive_entries(["data.7z.001", "data.7z.003"]).is_err());
        assert!(archive_entries(["bonus.z01"]).is_err());
        assert_eq!(
            archive_entries(["game.zip.001", "game.zip.002"])
                .unwrap()
                .indices,
            [0]
        );
    }
    struct Fixture {
        object: RemoteObject,
        data: Vec<u8>,
    }
    impl ArchiveSource for Fixture {
        fn refresh(&self, _: &RemoteObject) -> io::Result<RemoteObject> {
            Ok(self.object.clone())
        }
        fn read_range(&self, _: &RemoteObject, range: Range<u64>) -> io::Result<Vec<u8>> {
            Ok(self.data[range.start as usize..range.end as usize].to_vec())
        }
    }
    fn fixture() -> Fixture {
        let data = vec![b'm'; 101];
        let object = RemoteObject {
            provider: Provider::GoogleDrive,
            account: "account".into(),
            drive: "drive".into(),
            item: "item".into(),
            revision: "rev".into(),
            name: "game.zip".into(),
            length: data.len() as u64,
            sha256: Some(format!("{:x}", Sha256::digest(&data))),
        };
        Fixture { object, data }
    }
    fn with_root(mut f: impl FnMut(&Path)) {
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("maltoria-archive-test-{}", Uuid::new_v4()));
        owned_directory(&path).unwrap();
        f(&path);
        fs::remove_dir_all(&path).unwrap();
    }
    #[test]
    fn cleanup_only_exact_verified_download_and_not_external_result() {
        with_root(|root| {
            let source = fixture();
            let binding = Binding::new(vec![source.object.clone()]).unwrap();
            let cache = root.join("cache");
            let batch = download(
                &cache,
                &binding,
                &source,
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap();
            let downloaded = batch.files()[0].clone();
            let unrelated = downloaded.with_file_name("external-extraction.exe");
            fs::write(&unrelated, b"retain").unwrap();
            batch.cleanup_after_success().unwrap();
            assert!(!downloaded.exists());
            assert_eq!(fs::read(&unrelated).unwrap(), b"retain");
        });
    }
    #[test]
    fn replacement_at_expected_path_is_retained() {
        with_root(|root| {
            let source = fixture();
            let binding = Binding::new(vec![source.object.clone()]).unwrap();
            let batch = download(
                &root.join("cache"),
                &binding,
                &source,
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap();
            let downloaded = batch.files()[0].clone();
            fs::rename(&downloaded, downloaded.with_file_name("original.zip")).unwrap();
            fs::write(&downloaded, b"user-provided").unwrap();
            assert!(batch.cleanup_after_success().is_err());
            assert_eq!(fs::read(&downloaded).unwrap(), b"user-provided");
        });
    }
    #[test]
    fn default_opener_requires_a_recognized_archive_signature() {
        with_root(|root| {
            let archive = root.join("game.zip");
            fs::write(&archive, b"ordinary non-archive document").unwrap();
            assert!(!matches_archive_signature(&archive, &[archive.clone()]).unwrap());
            fs::write(&archive, b"PK\x03\x04demo").unwrap();
            assert!(matches_archive_signature(&archive, &[archive.clone()]).unwrap());
            let rar = root.join("game.part01.rar");
            fs::write(&rar, b"Rar!\x1A\x07\x01\x00").unwrap();
            assert!(matches_archive_signature(&rar, &[rar.clone()]).unwrap());
        });
    }
    #[test]
    fn retry_reuses_verified_partial_prefix() {
        use std::sync::Mutex;
        struct Paused {
            object: RemoteObject,
            data: Vec<u8>,
            requests: Mutex<Vec<Range<u64>>>,
        }
        impl ArchiveSource for Paused {
            fn refresh(&self, _: &RemoteObject) -> io::Result<RemoteObject> {
                Ok(self.object.clone())
            }
            fn read_range(&self, _: &RemoteObject, range: Range<u64>) -> io::Result<Vec<u8>> {
                self.requests.lock().unwrap().push(range.clone());
                Ok(self.data[range.start as usize..range.end as usize].to_vec())
            }
        }
        with_root(|root| {
            let data = vec![11; CHUNK as usize + 7];
            let mut object = fixture().object;
            object.length = data.len() as u64;
            object.sha256 = Some(format!("{:x}", Sha256::digest(&data)));
            let source = Paused {
                object: object.clone(),
                data,
                requests: Mutex::new(vec![]),
            };
            let binding = Binding::new(vec![object]).unwrap();
            let cache = root.join("cache");
            let cancel = AtomicBool::new(false);
            assert!(matches!(
                download(&cache, &binding, &source, &cancel, |done, _| {
                    if done == CHUNK { cancel.store(true, Ordering::Relaxed); }
                }), Err(e) if e.kind() == io::ErrorKind::Interrupted
            ));
            cancel.store(false, Ordering::Relaxed);
            let batch = download(&cache, &binding, &source, &cancel, |_, _| {}).unwrap();
            assert_eq!(
                *source.requests.lock().unwrap(),
                [0..CHUNK, CHUNK..CHUNK + 7]
            );
            assert_eq!(fs::read(&batch.files()[0]).unwrap(), source.data);
        });
    }
    #[test]
    fn changed_archive_directory_is_never_used_for_cleanup() {
        with_root(|root| {
            let source = fixture();
            let binding = Binding::new(vec![source.object.clone()]).unwrap();
            let batch = download(
                &root.join("cache"),
                &binding,
                &source,
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap();
            let downloaded = batch.files()[0].clone();
            let folder = downloaded.parent().unwrap();
            let alternate = folder.with_file_name("relocated");
            fs::rename(folder, &alternate).unwrap();
            owned_directory(folder).unwrap();
            fs::write(&downloaded, b"keep me").unwrap();
            assert!(batch.opening_entries().is_err());
            assert!(batch.cleanup_after_success().is_err());
            assert_eq!(fs::read(&downloaded).unwrap(), b"keep me");
            assert_eq!(fs::read(alternate.join("game.zip")).unwrap(), source.data);
        });
    }
    #[test]
    fn changed_versions_do_not_continue_against_same_work_binding() {
        with_root(|root| {
            let mut source = fixture();
            let binding = Binding::new(vec![source.object.clone()]).unwrap();
            source.object.revision = "later".into();
            assert!(
                download(
                    &root.join("cache"),
                    &binding,
                    &source,
                    &AtomicBool::new(false),
                    |_, _| {}
                )
                .is_err()
            );
        });
    }
}
