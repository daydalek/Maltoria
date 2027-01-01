use crate::{scan, *};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::{Builder, NamedTempFile};
const MATERIALIZE_PREFIX: &str = ".malt-materialize-";
const MATERIALIZE_SUFFIX_LEN: usize = 6;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    version: u32,
    id: String,
    algorithm: String,
    required: Vec<String>,
}
#[derive(Clone, Debug)]
pub struct Repository {
    root: PathBuf,
}
/// Ephemeral physical evidence for the exact sources of one explicit manual
/// capture. Host paths/physical IDs never enter the portable snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovalSourceProof(Vec<(Source, (u64, u64, u64))>);

pub struct Guard<'a> {
    repo: &'a Repository,
    _lock: File,
}
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        // Release the open-file-description lock explicitly: a concurrent fork/exec
        // may transiently hold a duplicate fd even though it was opened CLOEXEC.
        let _ = self._lock.unlock();
    }
}
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |x| x.as_millis().min(i64::MAX as u128) as i64)
}
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}
pub(crate) fn directory(dir: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => File::open(
            dir.parent()
                .ok_or_else(|| invalid("missing directory parent"))?,
        )?
        .sync_all()?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(invalid("repository entry is not a directory"));
    }
    Ok(())
}
pub(crate) fn load<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    let f = scan::open_abs(path, false)?;
    let m = f.metadata()?;
    if !m.is_file() || m.len() > MAX_MANIFEST_BYTES {
        return Err(invalid("invalid metadata file"));
    }
    serde_json::from_reader(io::BufReader::new(f.take(MAX_MANIFEST_BYTES + 1)))
        .map_err(io::Error::other)
}
pub(crate) fn publish_json<T: Serialize>(path: &Path, obj: &T) -> io::Result<()> {
    let d = path.parent().ok_or_else(|| invalid("missing parent"))?;
    publish_json_from(path, obj, NamedTempFile::new_in(d)?)
}
fn publish_json_from<T: Serialize>(path: &Path, obj: &T, mut t: NamedTempFile) -> io::Result<()> {
    let d = path.parent().ok_or_else(|| invalid("missing parent"))?;
    {
        let mut w = io::BufWriter::new(t.as_file_mut());
        serde_json::to_writer(&mut w, obj)?;
        w.flush()?
    }
    if t.as_file().metadata()?.len() > MAX_MANIFEST_BYTES {
        return Err(invalid("serialized metadata exceeds repository limit"));
    }
    t.as_file().sync_all()?;
    t.persist_noclobber(path).map_err(|e| e.error)?;
    File::open(d)?.sync_all()
}
impl Repository {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        if path.parent().is_none() || !path.is_absolute() {
            return Err(invalid("repository path must be absolute"));
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(invalid("repository is not a directory"));
        }
        let root = path.canonicalize()?;
        let r = Self { root };
        let header = r.root.join("header.json");
        if !header.try_exists()? {
            let lock = r.lock()?;
            if !header.try_exists()? {
                for e in fs::read_dir(&r.root)? {
                    let e = e?;
                    if e.file_name() != ".repository.lock" {
                        return Err(invalid(
                            "refusing to initialize a nonempty or damaged repository",
                        ));
                    }
                }
                publish_json(
                    &header,
                    &Header {
                        version: FORMAT_VERSION,
                        id: new_id(),
                        algorithm: "sha256".into(),
                        required: vec![],
                    },
                )?;
            }
            drop(lock)
        }
        let h: Header = load(&header)?;
        if h.version != FORMAT_VERSION
            || h.algorithm != "sha256"
            || !h.required.is_empty()
            || !is_id(&h.id)
        {
            return Err(invalid("unsupported repository header"));
        }
        for dir in ["objects", "snapshots", "staging"] {
            directory(&r.root.join(dir))?
        }
        Ok(r)
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn lock(&self) -> io::Result<Guard<'_>> {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.root.join(".repository.lock"))?;
        if !lock.metadata()?.is_file() {
            return Err(invalid("not a regular lock"));
        }
        lock.try_lock().map_err(io::Error::from)?;
        let guard = Guard {
            repo: self,
            _lock: lock,
        };
        // These private names belong only to repository writers. Clear aborted
        // object/manifest/record staging under the same lock, never other jobs.
        let staging = self.root.join("staging");
        match fs::symlink_metadata(&staging) {
            Ok(meta) if meta.is_dir() => {
                for entry in fs::read_dir(&staging)? {
                    let entry = entry?;
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    let owned = name.starts_with(".cas-object-")
                        || name.starts_with(".cas-manifest-")
                        || name.strip_prefix("record-").is_some_and(is_id);
                    if owned && entry.file_type()?.is_file() {
                        fs::remove_file(entry.path())?;
                    } else if name.strip_prefix(MATERIALIZE_PREFIX).is_some_and(|s| {
                        s.len() == MATERIALIZE_SUFFIX_LEN
                            && s.bytes().all(|b| b.is_ascii_alphanumeric())
                    }) && entry.file_type()?.is_dir()
                    {
                        // The producing operation holds this same lock for its entire
                        // lifetime. Never traverse or delete unknown contents.
                        let recovery = self.root.join("recovered-staging");
                        directory(&recovery)?;
                        let group = recovery.join(new_id());
                        fs::DirBuilder::new().mode(0o700).create(&group)?;
                        File::open(&recovery)?.sync_all()?;
                        fs::rename(entry.path(), group.join(entry.file_name()))?;
                        File::open(&group)?.sync_all()?;
                        File::open(&staging)?.sync_all()?;
                    }
                }
            }
            Ok(_) => return Err(invalid("unexpected staging directory")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        Ok(guard)
    }
    pub fn read_snapshot(&self, id: &str) -> io::Result<Snapshot> {
        if !is_id(id) {
            return Err(invalid("invalid snapshot id"));
        }
        let s: Snapshot = load(&self.root.join("snapshots").join(format!("{id}.json")))?;
        if s.id != id {
            return Err(invalid("snapshot id mismatch"));
        }
        s.validate()?;
        Ok(s)
    }
    pub fn list_snapshots(&self) -> io::Result<Vec<Snapshot>> {
        let mut v = Vec::new();
        for e in fs::read_dir(self.root.join("snapshots"))? {
            let e = e?;
            let n = e.file_name();
            let n = n.to_str().ok_or_else(|| invalid("bad manifest name"))?;
            if n.starts_with('.') {
                continue;
            }
            let id = n
                .strip_suffix(".json")
                .ok_or_else(|| invalid("invalid snapshot entry"))?;
            if !e.file_type()?.is_file() {
                return Err(invalid("unexpected snapshot entry"));
            }
            v.push(self.read_snapshot(id)?)
        }
        let now = now_ms();
        v.sort_by(|a, b| {
            (crate::ordering_ms(a.created_ms, now), &a.id)
                .cmp(&(crate::ordering_ms(b.created_ms, now), &b.id))
        });
        Ok(v)
    }
    pub fn object_path(&self, h: &str) -> io::Result<PathBuf> {
        if !is_hash(h) {
            return Err(invalid("invalid SHA256 object"));
        }
        Ok(self.root.join("objects").join(&h[..2]).join(h))
    }
    pub fn verify_object(&self, h: &str, size: u64) -> io::Result<()> {
        let mut f = scan::open_abs(&self.object_path(h)?, false)?;
        let m = f.metadata()?;
        if !m.is_file()
            || m.len() != size
            || size > MAX_FILE_BYTES
            || scan::hash(&mut f, size, &mut |_| Ok(()))? != h
        {
            return Err(invalid("object hash or size mismatch"));
        }
        Ok(())
    }
    pub fn audit(&self) -> io::Result<BTreeMap<String, Vec<String>>> {
        let mut bad: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut hashes = BTreeMap::new();
        for s in self.list_snapshots()? {
            let mut seen = BTreeSet::new();
            for e in s.entries {
                if let Some(h) = e.object
                    && seen.insert(h.clone())
                    && !*hashes
                        .entry((h.clone(), e.size))
                        .or_insert_with(|| self.verify_object(&h, e.size).is_ok())
                {
                    bad.entry(h).or_default().push(s.id.clone())
                }
            }
        }
        Ok(bad)
    }
    pub fn materialize(&self, s: &Snapshot, dest: &Path) -> io::Result<()> {
        let _guard = self.lock()?;
        self.materialize_locked(s, dest)
    }
    fn materialize_locked(&self, s: &Snapshot, dest: &Path) -> io::Result<()> {
        s.validate()?;
        let target = crate::publication::Destination::open(dest, Some(&self.root))?;
        let stage = crate::publication::PrivateNode::new(&target.dir, MATERIALIZE_PREFIX, true)?;
        let mut tree = crate::publication::Tree::new(&stage.file)?;
        let mut entries = s.entries.iter().collect::<Vec<_>>();
        entries.sort_by_key(|e| (e.path.matches('/').count(), e.object.is_some(), &e.path));
        for e in &entries {
            let rel = if e.path.is_empty() {
                e.location_id.clone()
            } else {
                format!("{}/{}", e.location_id, e.path)
            };
            let mut dst = tree.create(rel, e.object.is_none())?;
            if let Some(h) = &e.object {
                let f = scan::open_abs(&self.object_path(h)?, false)?;
                if !f.metadata()?.is_file() {
                    return Err(invalid("object is not regular"));
                }
                copy_checked(f, &mut dst, h, e.size, &mut |_| Ok(()))?;
                dst.sync_all()?;
            }
        }
        tree.sync()?;
        target.publish(&stage)?;
        tree.keep();
        target.dir.sync_all()
    }
    pub fn removal_source_proof(sources: &[Source]) -> io::Result<RemovalSourceProof> {
        if sources.is_empty() || sources.len() > MAX_LOCATIONS {
            return Err(invalid("invalid save locations for removal review"));
        }
        let mut roots = BTreeSet::new();
        let mut proofs = Vec::with_capacity(sources.len());
        for source in sources {
            let root = source.open_root()?;
            let m = root.metadata()?;
            let id = (m.dev(), m.ino(), scan::mount_id(&root)?);
            if !roots.insert(id) {
                return Err(invalid("duplicate physical save root"));
            }
            proofs.push((source.clone(), id));
        }
        proofs.sort_by(|a, b| a.0.location.id.cmp(&b.0.location.id));
        Ok(RemovalSourceProof(proofs))
    }

    /// Under the caller's live runtime exclusion and repository/identity read
    /// locks, compare the exact approved version to a fresh scan. Do not
    /// select a more recent snapshot, repair metadata, or publish anything.
    pub fn verify_removal_backup(
        &self,
        id: &str,
        game: &GameIdentity,
        sources: &[Source],
        captured: &RemovalSourceProof,
        mut observer: impl FnMut(Progress) -> io::Result<()>,
    ) -> io::Result<()> {
        let snapshot = self.read_snapshot(id)?;
        if snapshot.trigger != Trigger::Manual
            || snapshot.game.install_id != game.install_id
            || snapshot.game.set_id != game.set_id
            || snapshot.game.backend != game.backend
            || snapshot.game.account != game.account
            || snapshot.game.steam_app_id != game.steam_app_id
            || Self::removal_source_proof(sources)? != *captured
        {
            return Err(invalid("save paths or identity changed after backup"));
        }
        let mut checked = BTreeSet::new();
        for entry in &snapshot.entries {
            if let Some(object) = &entry.object && checked.insert((object, entry.size)) {
                self.verify_object(object, entry.size)?;
            }
        }
        let (entries, _) = scan::scan(sources, &self.root, &mut observer, &mut |_, _, _, _| Ok(()))?;
        if !same(&snapshot, sources, &entries) || Self::removal_source_proof(sources)? != *captured {
            return Err(invalid("save files changed after backup"));
        }
        Ok(())
    }

    pub fn inspect(
        &self,
        game: &GameIdentity,
        sources: &[Source],
        mut observer: impl FnMut(Progress) -> io::Result<()>,
    ) -> io::Result<Inspection> {
        let _g = self.lock()?;
        let (entries, _) =
            scan::scan(sources, &self.root, &mut observer, &mut |_, _, _, _| Ok(()))?;
        let state = self.list_snapshots()?;
        let latest = latest_for_capture(&state, game, now_ms());
        if let Some(s) = latest
            && same(s, sources, &entries)
        {
            for e in &s.entries {
                if let Some(h) = &e.object {
                    self.verify_object(h, e.size)?
                }
            }
            return Ok(Inspection::Current);
        }
        enforce_empty_confirmation(&self.root, game, sources, &entries, latest, None)?;
        Ok(Inspection::Changed)
    }

    /// Compare live files with one published snapshot, for status display only.
    /// Takes no repository lock, so it never makes a backup wait or fail, and it
    /// does not verify stored objects. Use `inspect` before acting on a result.
    pub fn compare(
        &self,
        snapshot: &str,
        sources: &[Source],
        mut observer: impl FnMut(Progress) -> io::Result<()>,
    ) -> io::Result<Inspection> {
        let snapshot = self.read_snapshot(snapshot)?;
        let (entries, _) =
            scan::scan(sources, &self.root, &mut observer, &mut |_, _, _, _| Ok(()))?;
        Ok(if same(&snapshot, sources, &entries) {
            Inspection::Current
        } else if entries.iter().all(|e| e.object.is_none()) {
            Inspection::Empty
        } else {
            Inspection::Changed
        })
    }
}
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Inspection {
    Empty,
    Changed,
    Current,
}
/// A fresh, set-specific approval request. This value comes from inspection
/// or a refused capture and is not a boolean permission for future operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmptyConfirmation {
    locations: Vec<Location>,
    affected: Vec<Source>,
    roots: Vec<Source>,
    root_proof: Vec<(u64, u64, u64)>,
    game: GameIdentity,
    repository: PathBuf,
    previous: Option<String>,
}
impl EmptyConfirmation {
    pub fn locations(&self) -> &[Location] {
        &self.locations
    }
    pub fn sources(&self) -> &[Source] {
        &self.affected
    }
}
impl std::fmt::Display for EmptyConfirmation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("empty save set requires confirmation")
    }
}
impl std::error::Error for EmptyConfirmation {}
fn latest_for_capture<'a>(
    state: &'a [Snapshot],
    game: &GameIdentity,
    now: i64,
) -> Option<&'a Snapshot> {
    state.iter().rev().find(|s| {
        s.game.set_id == game.set_id
            && s.game.install_id == game.install_id
            && s.game.backend == game.backend
            && s.game.account == game.account
            && s.trigger != Trigger::Safety
            && crate::ordering_ms(s.created_ms, now).is_some()
    })
}
pub(crate) fn enforce_empty_confirmation(
    repository: &Path,
    game: &GameIdentity,
    sources: &[Source],
    entries: &[Entry],
    old: Option<&Snapshot>,
    approval: Option<&EmptyConfirmation>,
) -> io::Result<()> {
    let nonempty: BTreeSet<_> = entries
        .iter()
        .filter(|e| e.object.is_some())
        .map(|e| e.location_id.as_str())
        .collect();
    let previously_nonempty: BTreeSet<_> = old
        .into_iter()
        .flat_map(|s| &s.entries)
        .filter(|e| e.object.is_some())
        .map(|e| e.location_id.as_str())
        .collect();
    let mut affected: Vec<_> = sources
        .iter()
        .filter(|src| {
            !nonempty.contains(src.location.id.as_str())
                && (nonempty.is_empty() || previously_nonempty.contains(src.location.id.as_str()))
        })
        .cloned()
        .collect();
    if affected.is_empty() {
        return match approval {
            None => Ok(()),
            Some(_) => Err(invalid(
                "save locations changed since empty-save confirmation",
            )),
        };
    }
    affected.sort_by(|a, b| a.location.id.cmp(&b.location.id));
    let mut roots = sources.to_vec();
    roots.sort_by(|a, b| a.location.id.cmp(&b.location.id));
    let root_proof = affected
        .iter()
        .map(|src| {
            let pinned = src.open_root()?;
            let m = pinned.metadata()?;
            Ok((m.dev(), m.ino(), scan::mount_id(&pinned)?))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let requested = EmptyConfirmation {
        locations: affected.iter().map(|s| s.location.clone()).collect(),
        affected,
        roots,
        root_proof,
        game: game.clone(),
        repository: repository.to_owned(),
        previous: old.map(|s| s.id.clone()),
    };
    if approval == Some(&requested) {
        return Ok(());
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, requested))
}
fn same(s: &Snapshot, src: &[Source], entries: &[Entry]) -> bool {
    let mut loc: Vec<_> = src.iter().map(|s| &s.location).collect();
    loc.sort_by_key(|l| &l.id);
    let mut old: Vec<_> = s.locations.iter().collect();
    old.sort_by_key(|l| &l.id);
    loc == old && entries == s.entries
}
fn copy_checked(
    mut from: impl Read,
    mut to: impl Write,
    h: &str,
    size: u64,
    prog: &mut dyn FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    if size > MAX_FILE_BYTES || !is_hash(h) {
        return Err(invalid("invalid object constraints"));
    }
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
    let mut hash = Sha256::new();
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > size {
            return Err(invalid("object larger than declared"));
        }
        to.write_all(&buf[..n])?;
        hash.update(&buf[..n]);
        prog(total)?;
    }
    if total != size || format!("{:x}", hash.finalize()) != h {
        return Err(invalid("object hash or size mismatch"));
    }
    Ok(())
}
impl<'a> Guard<'a> {
    pub fn repository(&self) -> &'a Repository {
        self.repo
    }
    pub fn put_object(&self, from: impl Read, h: &str, size: u64) -> io::Result<bool> {
        self.put(from, h, size, &mut |_| Ok(()))
    }
    fn put(
        &self,
        from: impl Read,
        h: &str,
        size: u64,
        progress: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<bool> {
        let dst = self.repo.object_path(h)?;
        let d = dst.parent().unwrap();
        directory(d)?;
        if dst.try_exists()? {
            copy_checked(from, io::sink(), h, size, progress)?;
            self.repo.verify_object(h, size)?;
            return Ok(false);
        }
        let staging = self.repo.root.join("staging");
        if crate::batch::available_bytes(&staging)? < size.saturating_add(2 * 1024 * 1024) {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                "not enough free space for a new save object",
            ));
        }
        let mut t = Builder::new()
            .prefix(".cas-object-")
            .tempfile_in(&staging)?;
        copy_checked(from, t.as_file_mut(), h, size, progress)?;
        t.as_file().sync_all()?;
        t.persist_noclobber(&dst).map_err(|e| e.error)?;
        File::open(d)?.sync_all()?;
        Ok(true)
    }
    pub fn publish_snapshot(&self, s: &Snapshot) -> io::Result<()> {
        s.validate()?;
        let p = self
            .repo
            .root
            .join("snapshots")
            .join(format!("{}.json", s.id));
        let mut objects = BTreeSet::new();
        for e in &s.entries {
            if let Some(h) = &e.object
                && objects.insert((h, e.size))
            {
                self.repo.verify_object(h, e.size)?
            }
        }
        let existing = p.try_exists()?;
        if existing && self.repo.read_snapshot(&s.id)? != *s {
            return Err(invalid("immutable snapshot collision"));
        }
        // Also cover entries visible after a writer was stopped between
        // rename/mkdir and fsync. Persist referenced shards, then their parent,
        // before committing a manifest that makes those objects reachable.
        let base = self.repo.root.join("objects");
        let shards: BTreeSet<_> = objects.iter().map(|(h, _)| &h[..2]).collect();
        for shard in shards {
            File::open(base.join(shard))?.sync_all()?;
        }
        File::open(base)?.sync_all()?;
        if existing {
            return File::open(self.repo.root.join("snapshots"))?.sync_all();
        }
        let stage = Builder::new()
            .prefix(".cas-manifest-")
            .tempfile_in(self.repo.root.join("staging"))?;
        publish_json_from(&p, s, stage)
    }
    pub fn capture(
        &self,
        game: &GameIdentity,
        sources: &[Source],
        trigger: Trigger,
        allow_empty: bool,
        observer: impl FnMut(Progress) -> io::Result<()>,
    ) -> io::Result<Outcome> {
        self.capture_at(game, sources, trigger, allow_empty, None, observer)
    }
    /// Capture normally, validating the binding immediately before publication
    /// or returning an existing unchanged snapshot.
    pub fn capture_checked(
        &self,
        game: &GameIdentity,
        sources: &[Source],
        trigger: Trigger,
        observer: impl FnMut(Progress) -> io::Result<()>,
        validate: impl FnOnce(&Snapshot) -> io::Result<()>,
    ) -> io::Result<Outcome> {
        self.capture_impl(game, sources, trigger, None, false, false, None, observer, validate)
    }
    /// The legacy positional boolean is retained for API compatibility only;
    /// approval for live saves must use `capture_confirmed_empty`.
    pub fn capture_at(
        &self,
        game: &GameIdentity,
        sources: &[Source],
        trigger: Trigger,
        _allow_empty: bool,
        stamp: Option<(String, i64)>,
        observer: impl FnMut(Progress) -> io::Result<()>,
    ) -> io::Result<Outcome> {
        self.capture_impl(game, sources, trigger, None, false, false, stamp, observer, |_| {
            Ok(())
        })
    }
    /// Publish a manual backup only if the currently empty locations,
    /// bindings and previous version still match the user's confirmation.
    pub fn capture_confirmed_empty(
        &self,
        game: &GameIdentity,
        sources: &[Source],
        confirmation: &EmptyConfirmation,
        observer: impl FnMut(Progress) -> io::Result<()>,
    ) -> io::Result<Outcome> {
        self.capture_impl(
            game,
            sources,
            Trigger::Manual,
            Some(confirmation),
            false,
            false,
            None,
            observer,
            |_| Ok(()),
        )
    }
    /// Publish a fresh manual manifest for an explicit pre-removal backup.
    /// Existing content-addressed objects are still reused. Empty locations,
    /// physical ownership, and any caller's live binding checks are enforced.
    pub fn capture_manual_version(
        &self,
        game: &GameIdentity,
        sources: &[Source],
        approval: Option<&EmptyConfirmation>,
        observer: impl FnMut(Progress) -> io::Result<()>,
        validate: impl FnOnce(&Snapshot) -> io::Result<()>,
    ) -> io::Result<Outcome> {
        self.capture_impl(
            game,
            sources,
            Trigger::Manual,
            approval,
            false,
            true,
            None,
            observer,
            validate,
        )
    }
    pub(crate) fn capture_validated(
        &self,
        game: &GameIdentity,
        sources: &[Source],
        trigger: Trigger,
        allow_empty: bool,
        stamp: Option<(String, i64)>,
        observer: impl FnMut(Progress) -> io::Result<()>,
        validate: impl FnOnce(&Snapshot) -> io::Result<()>,
    ) -> io::Result<Outcome> {
        let verified_legacy = allow_empty
            && stamp.is_some()
            && matches!(trigger, Trigger::LegacyManual | Trigger::LegacyExit);
        self.capture_impl(
            game,
            sources,
            trigger,
            None,
            verified_legacy,
            false,
            stamp,
            observer,
            validate,
        )
    }
    fn capture_impl(
        &self,
        game: &GameIdentity,
        sources: &[Source],
        trigger: Trigger,
        approval: Option<&EmptyConfirmation>,
        verified_legacy: bool,
        force_version: bool,
        stamp: Option<(String, i64)>,
        mut observer: impl FnMut(Progress) -> io::Result<()>,
        validate: impl FnOnce(&Snapshot) -> io::Result<()>,
    ) -> io::Result<Outcome> {
        crate::restore::check_capture(&self.repo.root, game, sources)?;
        let mut added = 0u64;
        let mut bytes = 0u64;
        let mut seen = BTreeSet::new();
        let (entries, scanned) = scan::scan(
            sources,
            &self.repo.root,
            &mut observer,
            &mut |f, h, size, cb| {
                if seen.insert((h.to_string(), size)) {
                    let p = self.repo.object_path(h)?;
                    if p.try_exists()? {
                        self.repo.verify_object(h, size)?
                    } else {
                        f.rewind()?;
                        let files = added;
                        if self.put(f, h, size, &mut |n| {
                            cb(Progress {
                                stage: Stage::Write,
                                files,
                                bytes: bytes + n,
                            })
                        })? {
                            added += 1;
                            bytes += size
                        }
                    }
                }
                Ok(())
            },
        )?;
        let mut cb = |p: Progress| {
            observer(Progress {
                stage: Stage::Verify,
                ..p
            })
        };
        let (checked, _) = scan::scan(sources, &self.repo.root, &mut cb, &mut |_, _, _, _| Ok(()))?;
        if entries != checked {
            return Err(invalid("save source changed before publication"));
        }
        let state = self.repo.list_snapshots()?;
        let now = now_ms();
        let last = latest_for_capture(&state, game, now);
        if !verified_legacy {
            enforce_empty_confirmation(self.repo.root(), game, sources, &entries, last, approval)?;
        }
        let newest = state
            .iter()
            .filter(|s| s.game.set_id == game.set_id)
            .filter_map(|s| crate::ordering_ms(s.created_ms, now))
            .max();
        if !force_version
            && stamp.is_none()
            && trigger != Trigger::Safety
            && let Some(last) = last
            && same(last, sources, &entries)
        {
            validate(last)?;
            return Ok(Outcome {
                snapshot: last.clone(),
                created: false,
                scanned,
                new_bytes: bytes,
                new_objects: added,
            });
        }
        let (id, created_ms) = match stamp {
            Some(v) => v,
            None => (new_id(), crate::next_capture_ms(now, newest)),
        };
        let snapshot = Snapshot {
            version: FORMAT_VERSION,
            id,
            game: game.clone(),
            created_ms,
            trigger,
            locations: sources.iter().map(|s| s.location.clone()).collect(),
            entries,
        };
        validate(&snapshot)?;
        self.publish_snapshot(&snapshot)?;
        Ok(Outcome {
            snapshot,
            created: true,
            scanned,
            new_bytes: bytes,
            new_objects: added,
        })
    }
}

/// Verifiable derived index, never the source of truth for restore or GC.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Inventory {
    pub snapshots: BTreeMap<String, Vec<String>>,
    pub damaged_manifests: BTreeMap<String, String>,
    pub damaged_objects: BTreeMap<String, Vec<String>>,
}
impl Inventory {
    pub fn healthy(&self) -> bool {
        self.damaged_manifests.is_empty() && self.damaged_objects.is_empty()
    }
}
impl Repository {
    pub fn rebuild_index(&self) -> io::Result<Inventory> {
        let _guard = self.lock()?;
        let mut out = Inventory::default();
        let mut checked = BTreeMap::new();
        for entry in fs::read_dir(self.root.join("snapshots"))? {
            let e = entry?;
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with('.') {
                continue;
            }
            let Some(id) = n.strip_suffix(".json") else {
                out.damaged_manifests
                    .insert(n, "unexpected manifest file".into());
                continue;
            };
            let snap = match self.read_snapshot(id) {
                Ok(v) => v,
                Err(err) => {
                    out.damaged_manifests.insert(n, err.to_string());
                    continue;
                }
            };
            let mut known = BTreeSet::new();
            for file in snap.entries {
                if let Some(h) = file.object
                    && known.insert((h.clone(), file.size))
                    && !*checked
                        .entry((h.clone(), file.size))
                        .or_insert_with(|| self.verify_object(&h, file.size).is_ok())
                {
                    out.damaged_objects
                        .entry(h)
                        .or_default()
                        .push(id.to_owned())
                }
            }
            out.snapshots
                .entry(snap.game.set_id)
                .or_default()
                .push(id.to_owned());
        }
        let mut tmp = NamedTempFile::new_in(&self.root)?;
        {
            let mut w = io::BufWriter::new(tmp.as_file_mut());
            serde_json::to_writer(&mut w, &out)?;
            w.flush()?
        }
        tmp.as_file().sync_all()?;
        tmp.persist(self.root.join("index-v1.json"))
            .map_err(|e| e.error)?;
        File::open(&self.root)?.sync_all()?;
        Ok(out)
    }
}

#[cfg(test)]
mod removal_freshness_tests {
    use super::*;

    #[test]
    fn exact_manual_version_rechecks_bytes_new_and_missing_files_and_rebound_root() {
        let temp = tempfile::tempdir().unwrap();
        // Use the physical path (macOS /var may be a symbolic alias).
        let root = temp.path().canonicalize().unwrap();
        let saves = root.join("save");
        fs::create_dir(&saves).unwrap();
        fs::write(saves.join("chosen"), b"original").unwrap();
        let repo = Repository::open(root.join("repository")).unwrap();
        let sources = vec![Source {
            location: Location { single_file: false, id: new_id(), root: "custom".into(), relative: "".into(), label: "Save".into() },
            physical: saves.clone(),
        }];
        let game = GameIdentity {
            install_id: new_id(), set_id: new_id(), title: "Synthetic".into(),
            backend: "wine".into(), ..Default::default()
        };
        let roots = Repository::removal_source_proof(&sources).unwrap();
        let fresh = repo.lock().unwrap().capture_manual_version(&game, &sources, None, |_| Ok(()), |_| Ok(())).unwrap();
        let matches = || repo.verify_removal_backup(&fresh.snapshot.id, &game, &sources, &roots, |_| Ok(()));
        matches().unwrap();
        fs::write(saves.join("chosen"), b"changed").unwrap();
        assert!(matches().is_err());
        // A newer good manual version does not change the consented snapshot.
        repo.lock().unwrap().capture_manual_version(&game, &sources, None, |_| Ok(()), |_| Ok(())).unwrap();
        assert!(matches().is_err());
        fs::write(saves.join("chosen"), b"original").unwrap();
        fs::write(saves.join("new"), b"new file").unwrap();
        assert!(matches().is_err());
        fs::remove_file(saves.join("new")).unwrap();
        fs::remove_file(saves.join("chosen")).unwrap();
        assert!(matches().is_err());
        fs::rename(&saves, root.join("old")).unwrap();
        fs::create_dir(&saves).unwrap();
        fs::write(saves.join("chosen"), b"original").unwrap();
        assert!(matches().is_err());
    }
}
