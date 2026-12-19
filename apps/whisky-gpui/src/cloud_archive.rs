//! Persisted per-work cloud archive binding and verified local download staging.
//! This module has no cloud deletion API and does not write to game directories.
use maltoria_saves::folded_path;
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
pub(crate) mod queue;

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
    #[serde(default)]
    pub quick_xor: Option<String>,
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
        && a.quick_xor == b.quick_xor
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
    pub(crate) fn same_id(&self, other:&Self)->bool {self.id==other.id}
    pub(crate) fn objects(&self) -> &[RemoteObject] {
        &self.objects
    }
    pub(crate) fn provider(&self) -> Provider {
        self.objects[0].provider
    }
    pub(crate) fn verify(&self) -> io::Result<()> {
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
                || !names.insert(folded_path(&item.name))
                || item.sha256.as_ref().is_some_and(|hash| !digest(hash))
                || item
                    .quick_xor
                    .as_deref()
                    .is_some_and(|q| item.provider != Provider::OneDrive || !valid_quick_xor(q))
                || (item.sha256.is_none() && item.quick_xor.is_none())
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
    pub(crate) fn unlink(&self, game_id: &str) -> io::Result<()> {
        let path = self.location(game_id)?;
        if !self.root.try_exists()? { return Ok(()); }
        dir_safe(&self.root)?;
        match fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
    pub(crate) fn save(&self, game_id: &str, binding: &Binding) -> io::Result<()> {
        binding.verify()?;
        let path = self.location(game_id)?;
        owned_directory(&self.root)?;
        atomic_json(&path, binding)
    }
}

pub(crate) fn dir_safe(path: &Path) -> io::Result<Metadata> {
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
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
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

/// Durable intent, stored by Maltoria *before* publishing a game directory. A shared
/// library root is not ownership proof. Never adopt a root receipt just by title/path.
#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct RegistrationIntent {
    key: String,
    transaction: Uuid,
    library: PathBuf,
    container: PathBuf,
    container_node: (u64, u64),
    library_node: (u64, u64),
    entry: String,
    proof: String,
}
fn intent_dir(data: &Path, key: &str) -> io::Result<PathBuf> {
    dir_safe(data)?;
    if !digest(key) {
        return Err(invalid("invalid work identity"));
    }
    let parent = data.join("registration-intents-v1");
    Ok(parent.join(key))
}
pub(crate) fn container_identity(path:&Path)->io::Result<(u64,u64)>{
    let m=fs::symlink_metadata(path)?;
    if !m.is_dir() || !path.is_absolute() || fs::canonicalize(path)?!=path {
        return Err(invalid("approved directory changed"));
    }
    Ok((m.dev(),m.ino()))
}
#[derive(Clone)]
pub(crate) struct InstallApproval{
    pub(crate) container:PathBuf, pub(crate) library:PathBuf,
    pub(crate) container_node:(u64,u64), pub(crate) library_node:(u64,u64),
}
impl InstallApproval{
    pub(crate) fn capture(container:&Path,library:&Path)->io::Result<Self>{
        Ok(Self{container:container.into(),library:library.into(),
            container_node:container_identity(container)?,library_node:container_identity(library)?})
    }
    pub(crate) fn check(&self)->io::Result<()>{
        if container_identity(&self.container)?!=self.container_node || container_identity(&self.library)?!=self.library_node {
            return Err(invalid("approved install directories changed"));
        }
        Ok(())
    }
}
pub(crate) fn record_registration(
    data: &Path,
    key: &str,
    approved:&InstallApproval,
    prepared: &maltoria_saves::archive_install::PreparedInstall,
    selected: &Path,
) -> io::Result<()> {
    approved.check()?;
    prepared.revalidate_library(&approved.library, approved.library_node)?;
    let transaction = prepared.transaction_id();
    let dir = intent_dir(data, key)?;
    let parent = dir
        .parent()
        .ok_or_else(|| invalid("invalid intent directory"))?;
    owned_directory(parent)?;
    owned_directory(&dir)?;
    File::open(data)?.sync_all()?;
    File::open(parent)?.sync_all()?;
    let path = dir.join(format!("{transaction}.json"));
    let intent = RegistrationIntent {
        key: key.to_owned(),
        transaction,
        library: approved.library.clone(),
        container: approved.container.clone(),
        container_node: approved.container_node,
        library_node: approved.library_node,
        entry: selected
            .to_str()
            .ok_or_else(|| invalid("invalid installation entry"))?
            .to_owned(),
        proof: prepared.registration_proof(selected)?,
    };
    // Each UUID belongs to one prepared stage. A collision retry may refresh only an identical intent.
    if let Some(old) = read_json::<RegistrationIntent>(&path, 16384)? {
        if old == intent {
            return Ok(());
        }
        return Err(invalid("archive registration intent conflicts"));
    }
    atomic_json(&path, &intent)
}
pub(crate) struct Pending {
    pub items: Vec<maltoria_saves::archive_install::CommittedInstall>,
    pub needs_review: bool,
}
pub(crate) fn pending_for_work(
    data: &Path,
    key: &str,
    container: &Path,
    allowed_root: impl Fn(&Path) -> bool,
) -> io::Result<Pending> {
    let dir = intent_dir(data, key)?;
    let mut pending = Pending {
        items: Vec::new(),
        needs_review: false,
    };
    if !dir.try_exists()? {
        return Ok(pending);
    }
    dir_safe(&dir)?;
    let mut checked = 0;
    for node in fs::read_dir(dir)? {
        let node = node?;
        let Some(name) = node.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(id) = name
            .strip_suffix(".json")
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        if id.get_version_num() != 4 {
            continue;
        }
        checked += 1;
        if checked > 4096 || pending.items.len() >= 256 {
            pending.needs_review = true;
            break;
        }
        let Ok(Some(intent)) = read_json::<RegistrationIntent>(&node.path(), 16384) else {
            pending.needs_review = true;
            continue;
        };
        if intent.key != key
            || intent.transaction != id
            || intent.container != container
            || !allowed_root(&intent.library)
        {
            continue;
        }
        if container_identity(&intent.library).ok() != Some(intent.library_node) {
            pending.needs_review = true;
            continue;
        }
        if container_identity(container).ok() != Some(intent.container_node) {
            pending.needs_review = true;
            continue;
        }
        use maltoria_saves::archive_install::{discard_unpublished, recover_transaction};
        match recover_transaction(&intent.library, id) {
            Ok(Some(found)) if found.registration_proof() == intent.proof => {
                pending.items.push(found)
            }
            Ok(Some(_)) => pending.needs_review = true,
            result => {
                match discard_unpublished(&intent.library, id, &intent.entry, &intent.proof) {
                    Ok(true) => {
                        if forget_registration(data, key, id).is_err() {
                            pending.needs_review = true;
                        }
                    }
                    Ok(false) if matches!(result, Ok(None)) => {
                        // No receipt and no stage. The helper may have already acknowledged it.
                        if forget_registration(data, key, id).is_err() {
                            pending.needs_review = true;
                        }
                    }
                    _ => pending.needs_review = true,
                }
            }
        }
    }
    pending.items.sort_by_key(|item| item.transaction_id());
    Ok(pending)
}
pub(crate) fn registration_approval(data:&Path,key:&str,container:&Path,
    expected:&maltoria_saves::archive_install::CommittedInstall)->io::Result<InstallApproval>{
    let dir=intent_dir(data,key)?;dir_safe(&dir)?;
    let id=expected.transaction_id();
    let r:RegistrationIntent=read_json(&dir.join(format!("{id}.json")),16384)?
        .ok_or_else(||invalid("missing archive registration intent"))?;
    if r.transaction!=id || r.proof!=expected.registration_proof() || r.key!=key
        || r.container!=container || Some(r.library.as_path())!=expected.directory().parent() {
        return Err(invalid("unrelated archive registration intent"));
    }
    let approved=InstallApproval{container:r.container,library:r.library,container_node:r.container_node,library_node:r.library_node};
    approved.check()?;Ok(approved)
}
pub(crate) fn current_registration(data:&Path,key:&str,container:&Path,
    expected:&maltoria_saves::archive_install::CommittedInstall)->io::Result<bool>{
    let approved=registration_approval(data,key,container,expected)?;
    Ok(maltoria_saves::archive_install::recover_transaction(&approved.library,expected.transaction_id())?
        .is_some_and(|r|r.registration_proof()==expected.registration_proof()
            && r.directory()==expected.directory() && r.entrypoint()==expected.entrypoint()
            && r.registration_targets()==expected.registration_targets()))
}

pub(crate) fn forget_registration(data: &Path, key: &str, id: Uuid) -> io::Result<()> {
    let dir = intent_dir(data, key)?;
    dir_safe(&dir)?;
    let path = dir.join(format!("{id}.json"));
    // Only Maltoria's segregated UUID intent record is released. Never touch the library,
    // the game, a cloud source, or a download during recovery.
    if read_json::<RegistrationIntent>(&path, 16384)?
        .is_some_and(|r| r.key == key && r.transaction == id)
    {
        fs::remove_file(path)?;
        File::open(dir)?.sync_all()?;
    }
    Ok(())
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
        let name = folded_path(spelling);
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
    let name = folded_path(name);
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
    #[serde(default)]
    published_node: Option<(u64, u64)>,
}

fn valid_quick_xor(s: &str) -> bool {
    s.len() == 28
        && s.ends_with('=')
        && s.bytes()
            .take(27)
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

// Microsoft QuickXorHash rotates each byte by 11 bits in a 160-bit ring.
// Fold full periods before rotating. This is a transfer checksum only. The
// cache and checkpoints always use SHA-256, including for QuickXor-only files.
struct ArchiveHash {
    sha: Sha256,
    lanes: Option<[u8; 160]>,
    length: u64,
}
impl ArchiveHash {
    fn new(item: &RemoteObject) -> Self {
        Self {
            sha: Sha256::new(),
            lanes: item.quick_xor.as_ref().map(|_| [0; 160]),
            length: 0,
        }
    }
    fn update(&mut self, bytes: &[u8]) {
        self.sha.update(bytes);
        if let Some(lanes) = self.lanes.as_mut() {
            let mut pos = (self.length % 160) as usize;
            let mut rest = bytes;
            while !rest.is_empty() {
                let n = (160 - pos).min(rest.len());
                for (to, from) in lanes[pos..pos + n].iter_mut().zip(&rest[..n]) {
                    *to ^= *from;
                }
                rest = &rest[n..];
                pos = 0;
            }
        }
        self.length += bytes.len() as u64;
    }
    fn quick_xor(&self) -> Option<String> {
        let mut result = [0u8; 20];
        for (i, b) in self.lanes.as_ref()?.iter().enumerate() {
            let bit = (i * 11) % 160;
            let shifted = u16::from(*b) << (bit % 8);
            result[bit / 8] ^= shifted as u8;
            result[(bit / 8 + 1) % 20] ^= (shifted >> 8) as u8;
        }
        for (out, b) in result[12..].iter_mut().zip(self.length.to_le_bytes()) {
            *out ^= b;
        }
        Some(
            google_drive::base64_url(&result)
                .replace('-', "+")
                .replace('_', "/")
                + "=",
        )
    }
    fn matches(&self, item: &RemoteObject) -> bool {
        self.length == item.length
            && self.quick_xor() == item.quick_xor
            && item
                .sha256
                .as_ref()
                .is_none_or(|s| *s == hash_text(&self.sha))
    }
    fn read(mut reader: impl Read, item: &RemoteObject) -> io::Result<Self> {
        let mut state = Self::new(item);
        let mut buf = vec![0; 128 * 1024];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                return Ok(state);
            }
            state.update(&buf[..n]);
        }
    }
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
        published_node: None,
    })
}
struct OwnedPart {
    eligible_for_cleanup: bool,
    path: PathBuf,
    metadata: Metadata,
    sha256: String,
}

fn matches_archive_signature(path: &Path, files: &[PathBuf]) -> io::Result<bool> {
    let name = folded_path(
        path.file_name()
            .and_then(|v| v.to_str())
            .ok_or_else(|| invalid("invalid archive entry path"))?,
    );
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
                    .is_some_and(|n| folded_path(n) == format!("{base}.z01"))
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
    transfers: Metadata,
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
            || !same_node(&self.transfers, &dir_safe(&self.root.join("transfers"))?)
        {
            return Err(invalid("archive cache directory changed"));
        }
        Ok(())
    }
    pub(crate) fn opening_entries(&self) -> io::Result<Vec<PathBuf>> {
        self.check_directories()?;
        for part in &self.owned {
            let now = fs::symlink_metadata(&part.path)?;
            if !unchanged(&part.metadata, &now) {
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
            if !part.eligible_for_cleanup {
                skipped = true;
                continue;
            }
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

/// Move before unlinking: a same-user external opener may have replaced a name
/// since our metadata lookup. Preserve any unexpected occupant rather than deleting it.
fn retire_partial(
    work: &Path,
    path: &Path,
    expected: &Metadata,
    expected_hash: Option<&str>,
) -> io::Result<()> {
    let dir = dir_safe(work)?;
    if path.parent() != Some(work) || !same_node(expected, &regular(path)?.metadata()?) {
        return Err(invalid("partial is no longer owned"));
    }
    let quarantine = work.join(format!(".retire-{}", Uuid::new_v4()));
    fs::DirBuilder::new().mode(0o700).create(&quarantine)?;
    let held = quarantine.join("partial");
    let result = (|| {
        if !same_node(&dir, &dir_safe(work)?) {
            return Err(invalid("transfer directory changed"));
        }
        fs::rename(path, &held)?;
        let ours = regular(&held).is_ok_and(|f| {
            f.metadata()
                .is_ok_and(|m| same_node(expected, &m) && m.len() == expected.len())
                && expected_hash
                    .is_none_or(|sum| hash_file(&f).is_ok_and(|(_, hash)| hash_text(&hash) == sum))
        });
        if !ours {
            // No replacement, no recursive cleanup; an ambiguous quarantined object survives.
            let _ = fs::hard_link(&held, path);
            return Err(invalid("partial changed while being retired"));
        }
        fs::remove_file(held)
    })();
    let _ = fs::remove_dir(quarantine);
    result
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

// Only move within the private cache, never replace an existing leaf. This
// also works on volumes without hard links when exclusive rename is supported.
fn publish_cache(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let path = |p: &Path| {
        CString::new(p.as_os_str().as_bytes()).map_err(|_| invalid("invalid cache path"))
    };
    let (from, to) = (path(from)?, path(to)?);
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let rc = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn require_space(work: &Path, need: u64) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let dir = File::open(work)?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::fstatvfs(dir.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stat = unsafe { stat.assume_init() };
    if need > 0
        && u128::from(stat.f_bavail) * u128::from(stat.f_frsize) < u128::from(need) + (16 << 20)
    {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            "insufficient archive download space",
        ));
    }
    Ok(())
}

fn unchanged(a: &Metadata, b: &Metadata) -> bool {
    same_node(a, b)
        && a.len() == b.len()
        && (a.mtime(), a.mtime_nsec(), a.ctime(), a.ctime_nsec())
            == (b.mtime(), b.mtime_nsec(), b.ctime(), b.ctime_nsec())
}
fn cached(
    dest: &Path,
    verified: &Path,
    work: &Path,
    item: &RemoteObject,
    repair:bool,
) -> io::Result<Option<(Checkpoint, Metadata)>> {
    let file = match regular(dest) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let before = file.metadata()?;
    let expected: Checkpoint = read_json(verified, 1024)?
        .ok_or_else(|| invalid("cached archive has no verification record"))?;
    if before.len() == item.length && expected.length == item.length {
        let hash = ArchiveHash::read(&file, item)?;
        if hash.matches(item)
            && hash_text(&hash.sha) == expected.sha256
            && unchanged(&before, &fs::symlink_metadata(dest)?)
        {
            return Ok(Some((expected, before)));
        }
    }
    if !repair || expected.published_node != Some((before.dev(), before.ino()))
        || !unchanged(&before, &fs::symlink_metadata(dest)?)
    {
        return Err(invalid("unowned cache replacement retained"));
    }
    // Same inode can contain new user bytes. Preserve it outside archives;
    // later cleanup only covers the new publication.
    publish_cache(dest, &work.join(format!("quarantine-{}", Uuid::new_v4())))?;
    File::open(work)?.sync_all()?;
    File::open(dest.parent().unwrap())?.sync_all()?;
    Ok(None)
}

fn checkpoint_state(file: &File, id: Uuid, hash: &ArchiveHash) -> io::Result<PartialState> {
    let m = file.metadata()?;
    Ok(PartialState {
        file: id,
        owned_node: Some((m.dev(), m.ino())),
        length: hash.length,
        sha256: hash_text(&hash.sha),
    })
}

fn resume_hash(
    file: &File,
    old: &PartialState,
    item: &RemoteObject,
    source: &dyn ArchiveSource,
) -> io::Result<Option<ArchiveHash>> {
    let m = file.metadata()?;
    if m.nlink() != 1
        || old.owned_node != Some((m.dev(), m.ino()))
        || !(old.length..=item.length.min(old.length + CHUNK)).contains(&m.len())
    {
        return Ok(None);
    }
    let mut hash = ArchiveHash::read(file.take(old.length), item)?;
    if hash.length != old.length || hash_text(&hash.sha) != old.sha256 {
        return Ok(None);
    }
    // Crash after data sync but before checkpoint publication. Verify the extra
    // bytes against the pinned source, including a short write. Never truncate.
    if old.length < m.len() {
        let mut tail = vec![0; (m.len() - old.length) as usize];
        (&*file).read_exact(&mut tail)?;
        if source.read_range(item, old.length..m.len())? != tail {
            return Ok(None);
        }
        hash.update(&tail);
    }
    if !unchanged(&m, &file.metadata()?) {
        return Err(invalid("partial changed during resume"));
    }
    Ok(Some(hash))
}

fn next_download_range(offset:u64,length:u64)->Range<u64>{
    offset..offset.saturating_add(CHUNK).min(length)
}
/// A manifest index and durable bytes for the file receiving network ranges.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub(crate) struct ActiveDownload {
    pub index: usize,
    pub verified: u64,
}

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub(crate) struct DownloadProgress {
    pub verified: u64,
    pub total: u64,
    /// None while validating cached bytes, refreshing metadata, and publishing.
    pub active: Option<ActiveDownload>,
}

#[cfg(test)]
fn download(
    cache_root: &Path, binding: &Binding, source: &dyn ArchiveSource, cancel: &AtomicBool,
    mut progress: impl FnMut(u64,u64),
)->io::Result<DownloadBatch>{
    download_with_progress(cache_root,binding,source,cancel,|p|progress(p.verified,p.total))
}

pub(crate) fn download_with_progress(
    cache_root: &Path, binding: &Binding, source: &dyn ArchiveSource, cancel: &AtomicBool,
    progress: impl FnMut(DownloadProgress),
)->io::Result<DownloadBatch>{
    acquire_batch(cache_root,binding,Some(source),cancel,progress)
}
pub(crate) fn reopen_batch(cache_root:&Path,binding:&Binding,cancel:&AtomicBool)->io::Result<DownloadBatch>{
    acquire_batch(cache_root,binding,None,cancel,|_|{})
}
fn acquire_batch(cache_root:&Path,binding:&Binding,source:Option<&dyn ArchiveSource>,cancel:&AtomicBool,
    mut progress:impl FnMut(DownloadProgress))->io::Result<DownloadBatch>{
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
            let before = regular(&lease_path)?;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&lease_path)?;
            if !same_node(&before.metadata()?, &file.metadata()?) {
                return Err(invalid("archive lock changed"));
            }
            file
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
    let transfers = dir_safe(&work)?;
    let total = binding.objects.iter().map(|o| o.length).sum();
    // Discount existing files for the initial estimate. Recheck the actual
    // remaining size after validating each checkpoint and before reading data.
    let mut required = 0;
    for (i, item) in binding.objects.iter().enumerate() {
        if regular(&object_dir.join(&item.name)).is_ok() {
            continue;
        }
        let prefix = read_json::<PartialState>(&work.join(format!("{i}.json")), 1024)?
            .and_then(|old| {
                regular(&work.join(format!("partial-{}", old.file)))
                    .ok()?
                    .metadata()
                    .ok()
            })
            .map_or(0, |m| m.len());
        required += item.length.saturating_sub(prefix);
    }
    if source.is_some(){require_space(&work,required)?;}
    let mut done = 0;
    let mut files = Vec::new();
    let mut owned = Vec::new();
    for (i, item) in binding.objects.iter().enumerate() {
        interrupted(cancel)?;
        if let Some(source)=source && !same_version(item,&source.refresh(item)?){
            return Err(io::Error::new(io::ErrorKind::InvalidInput,"remote binding changed"));
        }
        let dest = object_dir.join(&item.name);
        let checkpoint = work.join(format!("{i}.json"));
        let verified = work.join(format!("{i}.verified.json"));
        let (actual, metadata) = if let Some(record) = cached(&dest, &verified, &work, item, source.is_some())? {
            record
        } else {
            let source=source.ok_or_else(||invalid("verified archived download unavailable"))?;
            let mut resume = None;
            if let Some(old) = read_json::<PartialState>(&checkpoint, 1024)?
                && old.file.get_version_num() == 4
                && old.length <= item.length
            {
                let path = work.join(format!("partial-{}", old.file));
                if let Ok(f) = regular(&path) {
                    if let Some(hash) = resume_hash(&f, &old, item, source)? {
                        let append = OpenOptions::new()
                            .append(true)
                            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                            .open(&path)?;
                        if !unchanged(&f.metadata()?, &append.metadata()?) {
                            return Err(invalid("partial changed while reopening"));
                        }
                        resume = Some((old.file, path, append, hash));
                    } else if old.owned_node == Some((f.metadata()?.dev(), f.metadata()?.ino())) {
                        publish_cache(&path, &work.join(format!("quarantine-{}", old.file)))?;
                    }
                }
            }
            let (uuid, partial, mut f, mut hash) = match resume {
                Some(resume) => resume,
                None => {
                    let id = Uuid::new_v4();
                    let path = work.join(format!("partial-{id}"));
                    let f = OpenOptions::new()
                        .append(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&path)?;
                    (id, path, f, ArchiveHash::new(item))
                }
            };
            let mut offset = hash.length;
            require_space(&work, item.length - offset)?;
            atomic_json(&checkpoint, &checkpoint_state(&f, uuid, &hash)?)?;
            let mut last = f.metadata()?;
            // Announce a resumed prefix before the next range request so the
            // transfer UI can pause without fetching an extra chunk.
            progress(DownloadProgress {
                verified: done + offset, total,
                active: (offset < item.length).then_some(ActiveDownload { index: i, verified: offset }),
            });
            while offset < item.length {
                interrupted(cancel)?;
                let range=next_download_range(offset,item.length);
                let end=range.end;
                let bytes=source.read_range(item,range)?;
                if bytes.len() as u64 != end - offset {
                    return Err(invalid("cloud download range length mismatch"));
                }
                interrupted(cancel)?;
                if !unchanged(&last, &f.metadata()?) {
                    return Err(invalid("archive partial changed during transfer"));
                }
                f.write_all(&bytes)?;
                f.sync_data()?;
                last = f.metadata()?;
                if last.len() != end || last.nlink() != 1 {
                    return Err(invalid("archive partial length changed"));
                }
                hash.update(&bytes);
                offset = end;
                atomic_json(&checkpoint, &checkpoint_state(&f, uuid, &hash)?)?;
                progress(DownloadProgress {
                    verified: done + offset, total,
                    // Before the full hash/publication barrier this file is being checked,
                    // not downloading. An all-done cache gets no active file at all.
                    active: (offset < item.length).then_some(ActiveDownload { index: i, verified: offset }),
                });
            }
            interrupted(cancel)?;
            let final_hash = hash_text(&hash.sha);
            if !same_version(item, &source.refresh(item)?) {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "remote binding changed"));
            }
            if !hash.matches(item) {
                let _ = retire_partial(&work, &partial, &f.metadata()?, Some(&final_hash));
                return Err(invalid("cloud download integrity check failed"));
            }
            if !unchanged(&last, &fs::symlink_metadata(&partial)?)
                || last.len() != item.length
                || last.nlink() != 1
            {
                return Err(invalid("archive partial changed before publishing"));
            }
            let record = Checkpoint {
                length: item.length,
                sha256: final_hash,
                published_node: Some((last.dev(), last.ino())),
            };
            atomic_json(&verified, &record)?;
            if !unchanged(&last, &fs::symlink_metadata(&partial)?)
                || !same_node(&archives, &dir_safe(&object_dir)?)
                || !same_node(&transfers, &dir_safe(&work)?)
            {
                return Err(invalid("archive cache changed before publication"));
            }
            publish_cache(&partial, &dest)?;
            File::open(&object_dir)?.sync_all()?;
            File::open(&work)?.sync_all()?;
            let published = fs::symlink_metadata(&dest)?;
            if !same_node(&last, &published)
                || last.modified()? != published.modified()?
                || last.len() != published.len()
            {
                return Err(invalid("archive changed during publication"));
            }
            (record, published)
        };
        if !metadata.is_file() || metadata.len() != actual.length {
            return Err(invalid("archive cache entry changed"));
        }
        let eligible_for_cleanup = actual.published_node == Some((metadata.dev(), metadata.ino()));
        // A crash may leave the private hard-link source after publishing the archive.
        // Account for it during consented cleanup only when both aliases are positively
        // identified from our checkpoint and verified publication. Never scan/remove
        // arbitrary partials, or truncate an unverified replacement.
        if eligible_for_cleanup
            && let Some(cp) = read_json::<PartialState>(&checkpoint, 1024)?
            && cp.file.get_version_num() == 4
            && cp.length == actual.length
            && cp.sha256 == actual.sha256
        {
            let alias = work.join(format!("partial-{}", cp.file));
            if let Ok(f) = regular(&alias) {
                let a = f.metadata()?;
                if same_node(&a, &metadata) {
                    owned.push(OwnedPart {
                        eligible_for_cleanup: true,
                        path: alias,
                        metadata: a,
                        sha256: actual.sha256.clone(),
                    });
                }
            }
        }
        owned.push(OwnedPart {
            eligible_for_cleanup,
            path: dest.clone(),
            metadata,
            sha256: actual.sha256,
        });
        files.push(dest);
        done += item.length;
        progress(DownloadProgress { verified: done, total, active: None });
        interrupted(cancel)?;
    }
    Ok(DownloadBatch {
        root,
        identity,
        archives,
        transfers,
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
    #[serde(default)]
    owned_node: Option<(u64, u64)>,
    length: u64,
    sha256: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifty_gb_range_offsets_are_not_truncated(){
        let length=50_000_000_000u64;
        let mut offset=length*40/100;
        let mut count=0u64;
        while offset<length{
            let r=next_download_range(offset,length);
            assert_eq!(r.start,offset);
            assert!(r.end>offset && r.end<=length && r.end-offset<=CHUNK);
            count+=r.end-r.start;offset=r.end;
        }
        assert_eq!(count,30_000_000_000);
    }

    #[test]
    fn recovered_registration_targets_only_come_from_verified_receipt() {
        use std::os::unix::fs::MetadataExt;
        with_root(|root|{
            let library=root.join("library");
            let source=root.join("source");
            fs::create_dir(&library).unwrap();fs::create_dir(&source).unwrap();
            let exe=Path::new("Game.exe");
            fs::write(source.join(exe),b"MZoriginal").unwrap();
            let prepared=maltoria_saves::archive_install::prepare_directory(&source,&library,&AtomicBool::new(false)).unwrap();
            let published=prepared.commit("Published",exe).unwrap();
            let verified=maltoria_saves::archive_install::recover_transaction(&library,published.transaction_id()).unwrap().unwrap();
            let targets=verified.registration_targets();
            assert_eq!(targets,published.registration_targets());
            let directory=fs::metadata(published.directory()).unwrap();
            let entry=fs::metadata(published.entrypoint()).unwrap();
            assert_eq!(targets.game,(directory.dev(),directory.ino()));
            assert_eq!(targets.executable,(entry.dev(),entry.ino()));
            assert_eq!(targets.executable_stamp.0,entry.len());
            fs::write(published.entrypoint(),b"MZlocal edit").unwrap();
            assert!(maltoria_saves::archive_install::recover_transaction(&library,published.transaction_id()).is_err());
            assert_eq!(fs::read(published.entrypoint()).unwrap(),b"MZlocal edit");
        });
    }

    #[test]
    fn replaced_approved_destinations_leave_existing_registration_receipts(){
        with_root(|data|{
            let library=data.join("library");let bottle=data.join("bottle");let extracted=data.join("extracted");
            for path in [&library,&bottle,&extracted]{fs::create_dir(path).unwrap();}
            fs::write(extracted.join("Game.exe"),b"MZfixture").unwrap();
            let approved=InstallApproval::capture(&bottle,&library).unwrap();
            let stop=AtomicBool::new(false);
            let exe=Path::new("Game.exe");
            let key="d".repeat(64);
            let old_library=data.join("old-library");
            fs::rename(&library,&old_library).unwrap();
            fs::create_dir(&library).unwrap();
            assert!(maltoria_saves::archive_install::prepare_directory_at(&extracted,&library,approved.library_node,&stop).is_err());
            assert!(fs::read_dir(&library).unwrap().next().is_none());
            fs::remove_dir(&library).unwrap();fs::rename(&old_library,&library).unwrap();
            let prepared=maltoria_saves::archive_install::prepare_directory_at(&extracted,&library,approved.library_node,&stop).unwrap();
            record_registration(data,&key,&approved,&prepared,exe).unwrap();
            let installed=prepared.commit("Published",exe).unwrap();
            let old_bottle=data.join("old-bottle");
            fs::rename(&bottle,&old_bottle).unwrap();fs::create_dir(&bottle).unwrap();
            assert!(registration_approval(data,&key,&bottle,&installed).is_err());
            let pending=pending_for_work(data,&key,&bottle,|_|true).unwrap();
            assert!(pending.items.is_empty() && pending.needs_review);
            assert_eq!(fs::read(installed.entrypoint()).unwrap(),b"MZfixture");
            fs::remove_dir(&bottle).unwrap();fs::rename(old_bottle,&bottle).unwrap();
            assert!(current_registration(data,&key,&bottle,&installed).unwrap());
        });
    }

    #[test]
    fn active_file_progress_follows_each_bound_file_not_opener_entries() {
        struct Source;
        impl ArchiveSource for Source {
            fn refresh(&self, o: &RemoteObject) -> io::Result<RemoteObject> { Ok(o.clone()) }
            fn read_range(&self, _: &RemoteObject, r: Range<u64>) -> io::Result<Vec<u8>> {
                Ok(vec![55; (r.end - r.start) as usize])
            }
        }
        let scenarios = [
            vec!["game.zip"],
            vec!["game.zip.001", "game.zip.002", "game.zip.003"],
            vec!["game.7z.001", "game.7z.002", "game.7z.003"],
            vec!["game.part01.rar", "game.part02.rar", "game.part03.rar"],
            // As in the real folder pickers, only archive candidates are admitted.
            vec!["README.txt", "setup.zip", "Manual.pdf", "extras.7z", "patch.rar"],
        ];
        for names in scenarios {
            let files = names.into_iter().filter(|name| archive_candidate(name)).collect::<Vec<_>>();
            let binding = Binding::new(files.iter().enumerate().map(|(idx, name)| {
                let mut file = fixture().object;
                file.name = (*name).into();
                file.item = idx.to_string();
                file.length = 16 * (idx as u64 + 1);
                file.sha256 = Some(format!("{:x}", Sha256::digest(vec![55; file.length as usize])));
                file
            }).collect()).unwrap();
            let total = binding.objects().iter().map(|file| file.length).sum::<u64>();
            with_root(|data| {
                let mut progress = Vec::new();
                let cache = data.join("cache");
                let cancel = AtomicBool::new(false);
                let batch = download_with_progress(&cache, &binding, &Source, &cancel, |p| progress.push(p)).unwrap();
                let starts = progress.iter()
                    .filter_map(|event| event.active.map(|a| (a.index, a.verified, event.verified)))
                    .collect::<Vec<_>>();
                let mut preceding = 0;
                let expected = binding.objects().iter().enumerate().map(|(idx, object)| {
                    let result = (idx, 0, preceding);
                    preceding += object.length;
                    result
                }).collect::<Vec<_>>();
                assert_eq!(starts, expected);
                assert_eq!(batch.files().len(), files.len());
                assert!(progress.iter().all(|p| p.total == total));
                assert_eq!(progress.last(), Some(&DownloadProgress {verified: total, total, active: None}));
                drop(batch);
                let mut cache_hit = Vec::new();
                let _ = download_with_progress(&cache, &binding, &Source, &cancel, |p| cache_hit.push(p)).unwrap();
                assert_eq!(cache_hit.len(), files.len());
                assert!(cache_hit.iter().all(|p| p.active.is_none()));
            });
        }
    }

    #[test]
    fn volume_names_use_the_installers_unicode_and_selection_contracts() {
        assert!(archive_entries(["Café.zip", "Cafe\u{301}.ZIP"]).is_err());
        assert!(archive_entries(["Straße.zip", "STRASSE.ZIP"]).is_err());
        assert!(archive_candidate("Résumé.r00"));
        assert_eq!(
            archive_entries(["Résumé.rar", "Re\u{301}sume\u{301}.r00"])
                .unwrap()
                .indices,
            [0]
        );
    }

    #[test]
    fn work_recovery_never_registers_another_game_or_container() {
        with_root(|data| {
            let library = data.join("Library");
            let bottle = data.join("Bottle");
            let other = data.join("Other");
            let folder = data.join("extracted");
            for dir in [&library, &bottle, &other, &folder] {
                fs::create_dir(dir).unwrap();
            }
            fs::write(folder.join("Game.exe"), b"MZfixture").unwrap();
            let prepared = maltoria_saves::archive_install::prepare_directory(
                &folder,
                &library,
                &AtomicBool::new(false),
            )
            .unwrap();
            let key = "a".repeat(64);
            let id = prepared.transaction_id();
            record_registration(
                data,
                &key,
                &InstallApproval::capture(&bottle,&library).unwrap(),
                &prepared,
                Path::new("Game.exe"),
            )
            .unwrap();
            assert!(
                pending_for_work(data, &key, &bottle, |_| true)
                    .unwrap()
                    .items
                    .is_empty()
            );
            let install = prepared.commit("Published", Path::new("Game.exe")).unwrap();
            assert!(
                pending_for_work(data, &"b".repeat(64), &bottle, |_| true)
                    .unwrap()
                    .items
                    .is_empty()
            );
            assert!(
                pending_for_work(data, &key, &other, |_| true)
                    .unwrap()
                    .items
                    .is_empty()
            );
            assert!(
                pending_for_work(data, &key, &bottle, |_| false)
                    .unwrap()
                    .items
                    .is_empty()
            );
            assert_eq!(
                pending_for_work(data, &key, &bottle, |_| true)
                    .unwrap()
                    .items[0]
                    .transaction_id(),
                id
            );
            install.finish_registration().unwrap();
            forget_registration(data, &key, id).unwrap();
            assert!(
                pending_for_work(data, &key, &bottle, |_| true)
                    .unwrap()
                    .items
                    .is_empty()
            );
        });
    }

    #[test]
    fn recovery_isolates_bad_records_and_reclaims_only_proven_unpublished_stages() {
        with_root(|data| {
            let key = "1".repeat(64);
            let (library, bottle, folder) = (
                data.join("Library"),
                data.join("Bottle"),
                data.join("Source"),
            );
            for d in [&library, &bottle, &folder] {
                fs::create_dir(d).unwrap();
            }
            let exe = Path::new("Game.exe");
            fs::write(folder.join(exe), b"MZfixture").unwrap();
            let mut good = None;
            for name in ["Good", "Interrupted", "Changed", "Corrupt"] {
                let p = maltoria_saves::archive_install::prepare_directory(
                    &folder,
                    &library,
                    &AtomicBool::new(false),
                )
                .unwrap();
                let id = p.transaction_id();
                record_registration(data, &key, &InstallApproval::capture(&bottle,&library).unwrap(), &p, exe).unwrap();
                let published = p.commit(name, exe).unwrap();
                let stage = library.join(format!(".maltoria-archive-stage-{id}"));
                match name {
                    "Good" => good = Some(id),
                    "Corrupt" => fs::write(
                        library.join(format!(".maltoria-archive-pending-{id}.json")),
                        b"invalid",
                    )
                    .unwrap(),
                    _ => {
                        // Recreate the durable state between receipt fsync and directory rename.
                        fs::rename(published.directory(), &stage).unwrap();
                        if name == "Changed" {
                            fs::write(stage.join("unknown"), b"keep").unwrap();
                        }
                    }
                }
            }
            for _ in 0..2 {
                let result = pending_for_work(data, &key, &bottle, |_| true).unwrap();
                assert!(result.needs_review);
                assert_eq!(result.items.len(), 1);
                assert_eq!(Some(result.items[0].transaction_id()), good);
                let stages: Vec<_> = fs::read_dir(&library)
                    .unwrap()
                    .flatten()
                    .filter(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .starts_with(".maltoria-archive-stage-")
                    })
                    .collect();
                assert_eq!(stages.len(), 1);
                assert_eq!(fs::read(stages[0].path().join("unknown")).unwrap(), b"keep");
            }
        });
    }

    #[test]
    fn quick_xor_checks_source_even_without_sha256() {
        with_root(|root| {
            let mut src = fixture();
            src.object.provider = Provider::OneDrive;
            src.object.sha256 = None;
            assert!(Binding::new(vec![src.object.clone()]).is_err());
            src.object.quick_xor = Some("MIiBDGZAgxoAAAAABgAAAAAAAAA=".into());
            src.object.length = 6;
            let b = Binding::new(vec![src.object.clone()]).unwrap();
            let cache = root.join("cache");
            let cancel = AtomicBool::new(false);
            src.data = b"012346".to_vec();
            assert!(download(&cache, &b, &src, &cancel, |_, _| {}).is_err());
            src.data = b"012345".to_vec();
            let batch = download(&cache, &b, &src, &cancel, |_, _| {}).unwrap();
            assert_eq!(fs::read(&batch.files()[0]).unwrap(), src.data);
            let mut hash = ArchiveHash::new(&src.object);
            for chunk in (0..=255u8).collect::<Vec<_>>().chunks(13) {
                hash.update(chunk);
            }
            assert_eq!(hash.quick_xor().unwrap(), "QkGEfSisZcA7k+FCh71r2dbCayY=");
        });
    }

    #[test]
    fn changed_owned_cache_is_quarantined_and_redownloaded() {
        with_root(|root| {
            let src = fixture();
            let binding = Binding::new(vec![src.object.clone()]).unwrap();
            let fetch = || {
                download(
                    &root.join("cache"),
                    &binding,
                    &src,
                    &AtomicBool::new(false),
                    |_, _| {},
                )
                .unwrap()
            };
            let dest = fetch().files()[0].clone();
            let changed = vec![7; src.data.len()];
            fs::write(&dest, &changed).unwrap();
            let batch = fetch();
            assert_eq!(fs::read(&dest).unwrap(), src.data);
            batch.cleanup_after_success().unwrap();
            let work = dest.parent().unwrap().parent().unwrap().join("transfers");
            assert!(fs::read_dir(work).unwrap().flatten().any(|f| {
                f.file_name().to_string_lossy().starts_with("quarantine-")
                    && fs::read(f.path()).unwrap() == changed
            }));
        });
    }

    #[test]
    fn data_synced_ahead_of_checkpoint_reuses_same_inode() {
        with_root(|root| {
            let mut src = fixture();
            src.data = vec![9; CHUNK as usize + 7];
            src.object.length = src.data.len() as u64;
            src.object.sha256 = Some(format!("{:x}", Sha256::digest(&src.data)));
            let b = Binding::new(vec![src.object.clone()]).unwrap();
            let cache = root.join("cache");
            let cancel = AtomicBool::new(false);
            assert!(
                download(&cache, &b, &src, &cancel, |_, _| cancel
                    .store(true, Ordering::Relaxed))
                .is_err()
            );
            let work = cache.join(b.id.to_string()).join("transfers");
            let old: PartialState = read_json(&work.join("0.json"), 1024).unwrap().unwrap();
            let path = work.join(format!("partial-{}", old.file));
            let mut f = OpenOptions::new().append(true).open(&path).unwrap();
            f.write_all(&[9; 7]).unwrap();
            f.sync_data().unwrap();
            let batch = download(&cache, &b, &src, &AtomicBool::new(false), |_, _| {}).unwrap();
            assert!(same_node(
                &f.metadata().unwrap(),
                &fs::metadata(&batch.files()[0]).unwrap()
            ));
            batch.cleanup_after_success().unwrap();
            assert!(!path.exists());
        });
    }

    #[test]
    fn failed_integrity_retires_only_this_unpublished_private_part() {
        with_root(|root| {
            let mut src = fixture();
            src.object.sha256 = Some("0".repeat(64));
            let binding = Binding::new(vec![src.object.clone()]).unwrap();
            let cache = root.join("cache");
            let unrelated = root.join("user.zip");
            fs::write(&unrelated, &src.data).unwrap();
            assert!(download(&cache, &binding, &src, &AtomicBool::new(false), |_, _| {}).is_err());
            let work = cache.join(binding.id.to_string()).join("transfers");
            let cp: PartialState = read_json(&work.join("0.json"), 1024).unwrap().unwrap();
            assert!(!work.join(format!("partial-{}", cp.file)).exists());
            assert_eq!(fs::read(unrelated).unwrap(), src.data);
        });
    }

    #[test]
    fn consented_cleanup_includes_only_the_verified_interrupted_publication_alias() {
        with_root(|root| {
            let src = fixture();
            let binding = Binding::new(vec![src.object.clone()]).unwrap();
            let cache = root.join("cache");
            let download_batch =
                || download(&cache, &binding, &src, &AtomicBool::new(false), |_, _| {}).unwrap();
            let batch = download_batch();
            let file = batch.files()[0].clone();
            drop(batch);
            let work = cache.join(binding.id.to_string()).join("transfers");
            let cp: PartialState = read_json(&work.join("0.json"), 1024).unwrap().unwrap();
            let alias = work.join(format!("partial-{}", cp.file));
            fs::hard_link(&file, &alias).unwrap();
            let unrelated = work.join("other-file");
            fs::write(&unrelated, &src.data).unwrap();
            download_batch().cleanup_after_success().unwrap();
            assert!(!alias.exists());
            assert!(!file.exists());
            assert_eq!(fs::read(unrelated).unwrap(), src.data);
        });
    }

    #[test]
    fn identical_bytes_in_an_unowned_replacement_are_not_cleaned_on_resume() {
        with_root(|root| {
            let src = fixture();
            let binding = Binding::new(vec![src.object.clone()]).unwrap();
            let cache = root.join("cache");
            let download_batch =
                || download(&cache, &binding, &src, &AtomicBool::new(false), |_, _| {}).unwrap();
            let batch = download_batch();
            let file = batch.files()[0].clone();
            drop(batch);
            fs::rename(&file, file.with_extension("original")).unwrap();
            fs::write(&file, &src.data).unwrap();
            let new_batch = download_batch();
            assert!(new_batch.cleanup_after_success().is_err());
            assert_eq!(fs::read(file).unwrap(), src.data);
        });
    }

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
            quick_xor: None,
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
