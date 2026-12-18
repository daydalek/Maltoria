use crate::{scan, *};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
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
        let parent = dest
            .parent()
            .ok_or_else(|| invalid("destination has no parent"))?;
        let parent = parent.canonicalize()?;
        if parent.starts_with(&self.root) && !parent.starts_with(self.root.join("staging")) {
            return Err(invalid("cannot materialize inside repository"));
        }
        if parent == self.root.join("staging")
            && dest
                .file_name()
                .and_then(|f| f.to_str())
                .is_some_and(|f| f.starts_with(MATERIALIZE_PREFIX))
        {
            return Err(invalid(
                "materialization destination uses a reserved staging name",
            ));
        }
        if fs::symlink_metadata(dest).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        let t = Builder::new()
            .prefix(MATERIALIZE_PREFIX)
            .rand_bytes(MATERIALIZE_SUFFIX_LEN)
            .tempdir_in(&parent)?;
        let mut entries = s.entries.iter().collect::<Vec<_>>();
        entries.sort_by_key(|e| (e.path.matches('/').count(), e.object.is_some(), &e.path));
        for e in &entries {
            let root = t.path().join(&e.location_id);
            let p = if e.path.is_empty() {
                root
            } else {
                root.join(&e.path)
            };
            if let Some(h) = &e.object {
                let f = scan::open_abs(&self.object_path(h)?, false)?;
                if !f.metadata()?.is_file() {
                    return Err(invalid("object is not regular"));
                }
                let mut dst = File::create_new(p)?;
                copy_checked(f, &mut dst, h, e.size, &mut |_| Ok(()))?;
                dst.sync_all()?;
            } else {
                fs::create_dir(p)?
            }
        }
        // A synced file is not a persisted directory entry. Flush all
        // containing directories, leaves first, before publishing the tree.
        for e in entries.iter().rev().filter(|e| e.object.is_none()) {
            File::open(t.path().join(&e.location_id).join(&e.path))?.sync_all()?;
        }
        File::open(t.path())?.sync_all()?;
        // An exclusive create reserves a new destination; never replace a pre-existing directory.
        let leaf = dest
            .file_name()
            .ok_or_else(|| invalid("invalid destination"))?;
        let dst = parent.join(leaf);
        fs::create_dir(&dst)?;
        if let Err(err) = fs::rename(t.path(), &dst) {
            let _ = fs::remove_dir(&dst);
            return Err(err);
        }
        File::open(parent)?.sync_all()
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
        let empty = entries.iter().all(|e| e.object.is_none());
        let now = now_ms();
        let latest = self.list_snapshots()?.into_iter().rev().find(|s| {
            s.game.set_id == game.set_id
                && s.trigger != Trigger::Safety
                && crate::ordering_ms(s.created_ms, now).is_some()
        });
        if let Some(s) = latest
            && same(&s, sources, &entries)
        {
            for e in s.entries {
                if let Some(h) = e.object {
                    self.verify_object(&h, e.size)?
                }
            }
            return Ok(Inspection::Current);
        }
        Ok(if empty {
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
    pub fn capture_at(
        &self,
        game: &GameIdentity,
        sources: &[Source],
        trigger: Trigger,
        allow_empty: bool,
        stamp: Option<(String, i64)>,
        observer: impl FnMut(Progress) -> io::Result<()>,
    ) -> io::Result<Outcome> {
        self.capture_validated(game, sources, trigger, allow_empty, stamp, observer, |_| {
            Ok(())
        })
    }
    pub(crate) fn capture_validated(
        &self,
        game: &GameIdentity,
        sources: &[Source],
        trigger: Trigger,
        allow_empty: bool,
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
        if !allow_empty && entries.iter().all(|e| e.object.is_none()) {
            return Err(invalid("empty save set requires confirmation"));
        }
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
        let newest = state
            .iter()
            .filter(|s| s.game.set_id == game.set_id)
            .filter_map(|s| crate::ordering_ms(s.created_ms, now))
            .max();
        if stamp.is_none()
            && trigger != Trigger::Safety
            && let Some(last) = state.into_iter().rev().find(|s| {
                s.game.set_id == game.set_id
                    && s.trigger != Trigger::Safety
                    && crate::ordering_ms(s.created_ms, now).is_some()
            })
            && same(&last, sources, &entries)
        {
            return Ok(Outcome {
                snapshot: last,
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
