//! Write-ahead log. `pending.json` is durable before any marker or target write.
//! A completed transaction retains its preimage inventory + data as a private safety
//! snapshot. Rollback only touches paths whose current state is the recorded pre- or
//! post-image. A third state indicates external changes: retain log and refuse to clobber.
use super::*;
use std::{fmt, os::fd::FromRawFd};

const PREPARATION: &str = "preparing.v1";
const APPLY_STARTED: &str = "apply.started";

/// Read-only inventory, not evidence authorizing deletion, marker clearing or replay.
/// Legacy/unclassified entries may include incomplete copies or protected snapshots.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RetainedPreparations {
    pub recorded: Vec<Uuid>,
    pub unclassified: Vec<Uuid>,
}

#[derive(Debug)]
struct UnverifiedStage(PathBuf);

impl fmt::Display for UnverifiedStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "recovery paused: unrecognized staged file retained for review: {}. Keep the game closed and cloud sync paused; preserve this file and the safety copy",
            self.0.display()
        )
    }
}
impl std::error::Error for UnverifiedStage {}

#[derive(Debug)]
struct RollbackFailed {
    apply: io::Error,
    rollback: io::Error,
}

impl fmt::Display for RollbackFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}; recovery required: {}", self.apply, self.rollback)
    }
}
impl std::error::Error for RollbackFailed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.rollback)
    }
}

/// For a caller to explain a paused recovery without treating the path as a deletion target.
pub fn unverified_stage(error: &io::Error) -> Option<&Path> {
    let inner = error.get_ref()?;
    if let Some(stage) = inner.downcast_ref::<UnverifiedStage>() {
        return Some(&stage.0);
    }
    unverified_stage(&inner.downcast_ref::<RollbackFailed>()?.rollback)
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    version: u32,
    txn: Uuid,
    game: Uuid,
    containers: Vec<PathBuf>,
    targets: Vec<(Uuid, PathBuf)>,
    anchors: Vec<(PathBuf, u64, u64)>,
    #[serde(default)]
    directories: Vec<DirectoryIds>,
    old: Vec<Tree>,
    new: Vec<Tree>,
}
fn create_dir(path: &Path) -> io::Result<()> {
    let (dir, name) = parent_name(path)?;
    if unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
        return Err(io::Error::last_os_error());
    }
    dir.sync_all()
}
fn ensure_dir(path: &Path) -> io::Result<()> {
    match create_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => canonical_existing(path),
        v => v,
    }
}
fn exclusive(path: &Path) -> io::Result<File> {
    let (d, n) = parent_name(path)?;
    exclusive_at(&d, &n)
}
fn exclusive_at(d: &File, n: &CString) -> io::Result<File> {
    let fd = unsafe {
        libc::openat(
            d.as_raw_fd(),
            n.as_ptr(),
            libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_WRONLY,
            0o600,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}
fn write_new(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut f = exclusive(path)?;
    f.write_all(data)?;
    f.sync_all()?;
    open_dir(path.parent().unwrap())?.sync_all()
}
fn rename_local(a: &Path, b: &Path) -> io::Result<()> {
    if a.parent() != b.parent() {
        return Err(err("cross-directory stage"));
    }
    let (d, x) = parent_name(a)?;
    let y = descriptor(Path::new(b.file_name().unwrap()))?;
    if unsafe { libc::renameat(d.as_raw_fd(), x.as_ptr(), d.as_raw_fd(), y.as_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    d.sync_all()
}
fn remove(p: &Path, dir: bool) -> io::Result<()> {
    let (d, n) = parent_name(p)?;
    unlink_at(&d, &n, dir)
}
fn unlink_at(d: &File, n: &CString, dir: bool) -> io::Result<()> {
    if unsafe {
        libc::unlinkat(
            d.as_raw_fd(),
            n.as_ptr(),
            if dir { libc::AT_REMOVEDIR } else { 0 },
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    d.sync_all()
}
fn copy_checked(src: &Path, to: &Path, node: &Node) -> io::Result<()> {
    let dest = exclusive(to)?;
    copy_to(src, dest, node)?;
    open_dir(to.parent().unwrap())?.sync_all()
}
fn copy_to(src: &Path, mut d: File, node: &Node) -> io::Result<()> {
    let Node::File { size, sha256 } = node else {
        return Err(err("not a file"));
    };
    let mut s = anchored_open(src)?;
    if !s.metadata()?.is_file() {
        return Err(err("source is not regular"));
    }
    let mut hash = Sha256::new();
    let mut total = 0u64;
    let mut buf = [0u8; 65536];
    loop {
        let n = s.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n as u64)
            .ok_or_else(|| err("length overflow"))?;
        if total > *size {
            return Err(err("source grew"));
        }
        hash.update(&buf[..n]);
        d.write_all(&buf[..n])?;
    }
    if total != *size || format!("{:x}", hash.finalize()) != *sha256 {
        return Err(err("source digest changed"));
    }
    d.sync_all()
}
// All checks, staging, main mutation, cleanup and fsync for an operation
// act relative to one pinned descriptor. No string re-resolution between them.
struct Target {
    dir: File,
    name: CString,
    parent: PathBuf,
    mount: u64,
}
impl Target {
    fn open(
        anchor: &(PathBuf, u64, u64),
        path: &Path,
        ids: Option<&DirectoryIds>,
    ) -> io::Result<Self> {
        let (base, dev, ino) = anchor;
        let mut dir = open_dir(base)?;
        let mount = crate::scan::mount_id(&dir)?;
        let mut traversed = base.clone();
        let meta = dir.metadata()?;
        if (meta.dev(), meta.ino()) != (*dev, *ino) {
            return Err(err("restore anchor changed"));
        }
        let parent = path
            .parent()
            .ok_or_else(|| err("target requires a parent"))?;
        let tail = parent
            .strip_prefix(base)
            .map_err(|_| err("restore escaped approved anchor"))?;
        for c in tail.components() {
            let Component::Normal(n) = c else {
                return Err(err("unsafe restore target component"));
            };
            let n = descriptor(Path::new(n))?;
            let fd = unsafe {
                libc::openat(
                    dir.as_raw_fd(),
                    n.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            dir = unsafe { File::from_raw_fd(fd) };
            traversed.push(c.as_os_str());
            let m = dir.metadata()?;
            if crate::scan::mount_id(&dir)? != mount
                || ids.is_some_and(|ids| ids.get(&traversed) != Some(&(m.dev(), m.ino())))
            {
                return Err(err("directory differs from the approved restore tree"));
            }
        }
        Ok(Self {
            dir,
            name: descriptor(Path::new(
                path.file_name().ok_or_else(|| err("no target name"))?,
            ))?,
            parent: parent.into(),
            mount,
        })
    }
    // Fail rather than knowingly mutating a now-detached directory.
    fn verify(&self) -> io::Result<()> {
        let m = self.dir.metadata()?;
        let bound = open_dir(&self.parent)?;
        if crate::scan::mount_id(&bound)? != self.mount {
            return Err(err("target parent mount changed"));
        }
        let live = bound.metadata()?;
        if (m.dev(), m.ino()) != (live.dev(), live.ino()) {
            return Err(err("target parent changed"));
        }
        Ok(())
    }
    fn current(&self) -> io::Result<Option<Node>> {
        self.current_named(&self.name)
    }
    fn current_named(&self, name: &CString) -> io::Result<Option<Node>> {
        let f = match self.open_named(name) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if f.metadata()?.is_dir() {
            Ok(Some(Node::Dir))
        } else {
            fingerprint(f).map(Some)
        }
    }
    fn open_named(&self, name: &CString) -> io::Result<File> {
        let file = crate::scan::openat(&self.dir, name.to_str().map_err(err)?, libc::O_RDONLY)?;
        if crate::scan::mount_id(&file)? != self.mount {
            return Err(err("target crosses an unapproved mount"));
        }
        Ok(file)
    }
    fn check_staged_identity(&self, name: &CString, expected: &File) -> io::Result<()> {
        let m = self.open_named(name)?.metadata()?;
        let e = expected.metadata()?;
        if (m.dev(), m.ino()) != (e.dev(), e.ino()) {
            return Err(err("staged file identity changed"));
        }
        Ok(())
    }
}
fn publish_at(d: &File, x: &CString, y: &CString, exclusive: bool) -> io::Result<()> {
    let fd = d.as_raw_fd();
    // Exclusive moves for Add/retire; atomic swap for Replace. A swap
    // retains the displaced bytes until their identity has been verified.
    #[cfg(target_os = "linux")]
    let res = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            fd,
            x.as_ptr(),
            fd,
            y.as_ptr(),
            if exclusive {
                libc::RENAME_NOREPLACE
            } else {
                libc::RENAME_EXCHANGE
            },
        ) as libc::c_int
    };
    #[cfg(target_os = "macos")]
    let res = unsafe {
        libc::renameatx_np(
            fd,
            x.as_ptr(),
            fd,
            y.as_ptr(),
            if exclusive {
                libc::RENAME_EXCL
            } else {
                libc::RENAME_SWAP
            },
        )
    };
    if res != 0 {
        return Err(io::Error::last_os_error());
    }
    d.sync_all()
}
struct Lease(File);
impl Drop for Lease {
    fn drop(&mut self) {
        // flock is attached to an open file description. A concurrent fork
        // can momentarily inherit even an O_CLOEXEC fd until its exec.
        let _ = self.0.unlock();
    }
}
fn locks(containers: &[PathBuf]) -> io::Result<Vec<Lease>> {
    let mut result = vec![];
    for p in containers.iter().collect::<BTreeSet<_>>() {
        let f = open_dir(p)?;
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(err("container has an active launch or restore lease"));
        }
        if !absent(&p.join(crate::archive_install::local_removal::PENDING_MARKER))? {
            return Err(err("interrupted local game removal requires recovery"));
        }
        result.push(Lease(f));
    }
    Ok(result)
}
fn space(r: &Request, v: &Preview) -> io::Result<()> {
    let mut totals = BTreeMap::<u64, (PathBuf, u128)>::new();
    let mut add = |p: &Path, tree: &Tree| {
        let dev = fs::metadata(p)?.dev();
        let sum: u128 = tree
            .values()
            .map(|n| match n {
                Node::File { size, .. } => u128::from(*size) + 8192,
                Node::Dir => 8192,
            })
            .sum();
        totals.entry(dev).or_insert_with(|| (p.into(), 1048576)).1 += sum;
        Ok::<(), io::Error>(())
    };
    for i in 0..r.locations.len() {
        // The private on-disk preimage and any public history CAS objects must
        // both fit. Do not assume existing objects will deduplicate the copy.
        add(&r.repository, &v.old[i])?;
        add(&r.repository, &v.old[i])?;
        add(&v.anchors[i].0, &v.new[i])?;
        add(&v.anchors[i].0, &v.old[i])?
    }
    for (_, (p, required)) in totals {
        let f = open_dir(&p)?;
        let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        if unsafe { libc::fstatvfs(f.as_raw_fd(), info.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let st = unsafe { info.assume_init() };
        if u128::from(st.f_bavail) * u128::from(st.f_frsize) < required {
            return Err(err("insufficient free space for restore and rollback"));
        }
    }
    Ok(())
}
fn scopes(r: &Request) -> Vec<PathBuf> {
    r.containers
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
fn targets(r: &Request) -> Vec<(Uuid, PathBuf)> {
    r.locations
        .iter()
        .map(|l| (l.id, l.target.clone()))
        .collect()
}
fn log_root(r: &Request) -> PathBuf {
    r.repository.join("restores")
}
/// Called under the same repository lock as restore publication. A dead
/// writer no longer holds flock, but its durable journal still fences the
/// affected installation and *any* other installation sharing those roots.
pub(crate) fn check_capture(
    repo: &Path,
    game: &crate::GameIdentity,
    sources: &[crate::Source],
) -> io::Result<()> {
    for id in pending_transactions(repo)? {
        let rec = read_record(
            &repo
                .join("restores")
                .join(id.to_string())
                .join("pending.json"),
        )?;
        if rec.txn != id
            || rec.game.to_string() == game.install_id
            || rec
                .targets
                .iter()
                .any(|(_, dest)| sources.iter().any(|s| targets_overlap(&s.physical, dest)))
        {
            return Err(err("recover interrupted restore before taking a snapshot"));
        }
    }
    for s in sources {
        for parent in s.physical.ancestors().skip(usize::from(s.location.single_file)) {
            if !absent(&parent.join(MARKER))? {
                return Err(err(
                    "save location belongs to a container with pending restore",
                ));
            }
        }
    }
    Ok(())
}
fn lock_registry(r: &Request) -> io::Result<(Lease, crate::identity::Registry)> {
    // Repository -> identity is the same acquisition order used by import.
    // Do not allow the registry to gain a new shared owner between this
    // verification and the last mutation/marker cleanup.
    use std::os::unix::fs::OpenOptionsExt;
    let f = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(r.repository.join(".identity.lock"))?;
    if !f.metadata()?.is_file() {
        return Err(err("invalid identity lock"));
    }
    f.try_lock_shared()
        .map_err(|_| err("save bindings are being updated; retry after the update"))?;
    let lease = Lease(f);
    let registry = crate::identity::Registry::read(&r.repository)?;
    Ok((lease, registry))
}
fn verify_scopes(
    r: &Request,
    registry: &crate::identity::Registry,
    expected: Option<&Option<crate::identity::Installation>>,
) -> io::Result<()> {
    if let Some(binding) = expected
        && registry
            .installations
            .iter()
            .find(|i| i.id == r.game.to_string())
            != binding.as_ref()
    {
        return Err(err(
            "selected installation bindings changed; review the destination again",
        ));
    }
    let paths: Vec<_> = r.locations.iter().map(|l| l.target.clone()).collect();
    let required = required_containers(registry, r.game, &r.containers, &paths)?;
    if required.iter().any(|c| !r.containers.contains(c)) {
        return Err(err(
            "restore scope changed; review container ownership again",
        ));
    }
    Ok(())
}
fn absent(p: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(p) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}
fn prior_path(dir: &Path, i: usize, k: &Path) -> PathBuf {
    crate::entry_path(&dir.join("before").join(i.to_string()), k)
}
fn make_safety(dir: &Path, r: &Request, v: &Preview) -> io::Result<()> {
    create_dir(&dir.join("before"))?;
    for (i, l) in r.locations.iter().enumerate() {
        for (k, n) in &v.old[i] {
            let out = prior_path(dir, i, k);
            match n {
                Node::Dir => create_dir(&out)?,
                Node::File { .. } => copy_checked(&crate::entry_path(&l.target, k), &out, n)?,
            }
        }
    }
    Ok(())
}
/// Also publish to regular protected history if every target has a unique
/// locally verified binding. Never attribute a custom/unbound directory to an
/// installation just because an archive supplied a matching name.
fn publish_bound_safety(
    dir: &Path,
    r: &Request,
    v: &Preview,
    guard: &crate::Guard<'_>,
    id: Uuid,
) -> io::Result<()> {
    let registry = crate::identity::Registry::read(&r.repository)?;
    let Some(install) = registry
        .installations
        .iter()
        .find(|i| i.id == r.game.to_string())
    else {
        return Ok(());
    };
    let sets = install
        .sets
        .iter()
        .filter(|s| !s.imported_only && s.backend != "legacy")
        .filter(|s| {
            r.locations.iter().all(|l| {
                s.locations
                    .iter()
                    .any(|b| b.physical.as_ref() == Some(&l.target))
            })
        })
        .collect::<Vec<_>>();
    let set = sets.iter().copied().find(|s|r.locations.iter().all(|l|s.locations.iter().any(|b|
        b.id==l.id.to_string() && b.physical.as_ref()==Some(&l.target)
    )));
    let set = match (set,sets.as_slice()) {
        (Some(exact),_)=>exact, (None,[only])=>*only, _=>return Ok(()),
    };
    let mut entries = vec![];
    let mut locations = vec![];
    for (i, l) in r.locations.iter().enumerate() {
        if v.old[i].is_empty() {
            continue;
        }
        let loc = set
            .locations
            .iter()
            .find(|b| b.physical.as_ref() == Some(&l.target))
            .unwrap()
            .portable();
        for (k, n) in &v.old[i] {
            // The durable private pre-image contains *all* original files.
            // A POSIX-only extra is kept live and is never a restore operation;
            // omit just that unmanaged extra from the portable Undo snapshot.
            if !k.to_str().is_some_and(crate::portable_relative) {
                continue;
            }
            let (size, object) = match n {
                Node::Dir => (0, None),
                Node::File { size, sha256 } => {
                    guard.put_object(anchored_open(&prior_path(dir, i, k))?, sha256, *size)?;
                    (*size, Some(sha256.clone()))
                }
            };
            entries.push(crate::Entry {
                location_id: loc.id.clone(),
                path: k
                    .to_str()
                    .ok_or_else(|| err("invalid safety path"))?
                    .to_string(),
                object,
                size,
            });
        }
        locations.push(loc);
    }
    if !locations.is_empty() {
        guard.publish_snapshot(&crate::Snapshot {
            version: 1,
            id: id.to_string(),
            game: install.game(set),
            created_ms: crate::now_ms(),
            trigger: crate::Trigger::Safety,
            locations,
            entries,
        })?;
    }
    Ok(())
}
struct Op {
    i: usize,
    // None means an absent intermediate directory under the approved anchor.
    key: Option<PathBuf>,
    path: PathBuf,
    old: Option<Node>,
    new: Option<Node>,
}
fn operations(rec: &Record) -> Vec<Op> {
    let mut ops=Vec::new();
    let mut parents=BTreeSet::new();
    for (i,(_,target)) in rec.targets.iter().enumerate() {
        if rec.version>=4 && rec.old[i].is_empty() {
            let chain:Vec<_>=target.parent().into_iter().flat_map(Path::ancestors)
                .take_while(|p| *p!=rec.anchors[i].0).collect();
            for path in chain.into_iter().rev() {
                if parents.insert(path) {
                    ops.push(Op{i,key:None,path:path.into(),old:None,new:Some(Node::Dir)});
                }
            }
        }
        for k in rec.old[i].keys().chain(rec.new[i].keys()).collect::<BTreeSet<_>>() {
            let old=rec.old[i].get(k);
            let new=rec.new[i].get(k);
            if old!=new { ops.push(Op{i,key:Some(k.clone()),path:crate::entry_path(target,k),old:old.cloned(),new:new.cloned()}); }
        }
    }
    ops
}
fn stage(id: Uuid, idx: usize) -> CString {
    CString::new(format!(".maltoria-restore-{id}-{idx}")).expect("ASCII stage name")
}
fn mutate(
    p: &Target,
    tmp: &CString,
    from: Option<&Node>,
    to: Option<&Node>,
    src: &Path,
) -> io::Result<()> {
    p.verify()?;
    if p.current()?.as_ref() != from {
        return Err(err("target changed since confirmation"));
    }
    if matches!(from,Some(Node::File {..})) && p.open_named(&p.name)?.metadata()?.nlink()!=1 {
        return Err(err("restore will not replace a file shared by another hard link"));
    }
    match to {
        Some(Node::Dir) => {
            if unsafe { libc::mkdirat(p.dir.as_raw_fd(), p.name.as_ptr(), 0o700) } != 0 {
                return Err(io::Error::last_os_error());
            }
            p.dir.sync_all()
        }
        Some(n) => {
            let staged = exclusive_at(&p.dir, tmp)?;
            // Until the first rename, this inode cannot be displaced user data.
            // A failed read/write/digest/fsync may leave a partial copy that
            // rollback (correctly) would not recognize as old or new.
            if let Err(copy) = staged.try_clone().and_then(|f| copy_to(src, f, n)) {
                p.check_staged_identity(tmp, &staged)
                    .and_then(|()| unlink_at(&p.dir, tmp, false))
                    .map_err(|cleanup| {
                        err(format!("{copy}; could not clean private stage: {cleanup}"))
                    })?;
                return Err(copy);
            }
            p.check_staged_identity(tmp, &staged)?;
            p.verify()?;
            if p.current()?.as_ref() != from {
                return Err(err("target changed during staging"));
            }
            publish_at(&p.dir, tmp, &p.name, from.is_none())?;
            p.check_staged_identity(&p.name, &staged)?;
            if from.is_some() {
                // Never discard an unexpected displaced version.
                if p.current_named(tmp)?.as_ref() != from {
                    return Err(err("concurrent replacement retained; recovery required"));
                }
                unlink_at(&p.dir, tmp, false)?;
            }
            Ok(())
        }
        None if from == Some(&Node::Dir) => unlink_at(&p.dir, &p.name, true),
        None => {
            // Retire first without clobber; inspect what was actually moved.
            publish_at(&p.dir, &p.name, tmp, true)?;
            if p.current_named(tmp)?.as_ref() != from {
                return Err(err("concurrent change retained; recovery required"));
            }
            unlink_at(&p.dir, tmp, false)
        }
    }
}
fn marker_value(p: &Path) -> io::Result<Option<Uuid>> {
    match anchored_open(p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
        Ok(f) => {
            let mut s = String::new();
            f.take(64).read_to_string(&mut s)?;
            Ok(Some(Uuid::parse_str(&s).map_err(err)?))
        }
    }
}
fn clear_markers(rec: &Record) -> io::Result<()> {
    let mut error = None;
    for c in &rec.containers {
        let p = c.join(MARKER);
        let result = marker_value(&p).and_then(|value| {
            if value == Some(rec.txn) {
                remove(&p, false)
            } else {
                Ok(())
            }
        });
        if let Err(e) = result {
            error.get_or_insert(e);
        }
    }
    error.map_or(Ok(()), Err)
}
fn install_markers(rec: &Record) -> io::Result<()> {
    for c in &rec.containers {
        let p = c.join(MARKER);
        match marker_value(&p)? {
            Some(id) if id == rec.txn => (),
            Some(_) => return Err(err("another interrupted restore requires recovery")),
            None => {
                // Publish fully written marker atomically; stale temp files are
                // private to this transaction and never authorize a launch.
                let tmp = c.join(format!(".maltoria-restore-marker-{}", rec.txn));
                if !absent(&tmp)? {
                    remove(&tmp, false)?;
                }
                write_new(&tmp, rec.txn.to_string().as_bytes())?;
                let (d, t) = parent_name(&tmp)?;
                publish_at(&d, &t, &descriptor(Path::new(MARKER))?, true)?;
            }
        }
    }
    Ok(())
}
fn finish(folder: &Path, rec: &Record, name: &str) -> io::Result<()> {
    rename_local(&folder.join("pending.json"), &folder.join(name))?;
    clear_markers(rec)
}
fn approved_dirs(rec: &Record) -> DirectoryIds {
    rec.directories
        .iter()
        .enumerate()
        .flat_map(|(i, dirs)| {
            dirs.iter()
                .map(move |(k, v)| (rec.targets[i].1.join(k), *v))
        })
        .collect()
}
fn created_dir_record(dir: &Path, idx: usize) -> PathBuf {
    dir.join(format!("created-{idx}.json"))
}
fn prepare_directory(p: &Target, tmp: &CString, journal: &Path) -> io::Result<(u64, u64)> {
    p.verify()?;
    if unsafe { libc::mkdirat(p.dir.as_raw_fd(), tmp.as_ptr(), 0o700) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let staged = p.open_named(tmp)?;
    let m = staged.metadata()?;
    if !m.is_dir() {
        return Err(err("new restore directory changed"));
    }
    let id = (m.dev(), m.ino());
    staged.sync_all()?;
    p.dir.sync_all()?;
    // Persist the directory identity *before* it becomes visible. Recovery can
    // distinguish its directory from an unrelated replacement, across a crash.
    write_new(journal, &serde_json::to_vec(&id).map_err(err)?)?;
    p.verify()?;
    p.check_staged_identity(tmp, &staged)?;
    publish_at(&p.dir, tmp, &p.name, true)?;
    p.check_staged_identity(&p.name, &staged)?;
    Ok(id)
}
fn rollback(dir: &Path, rec: &Record) -> io::Result<()> {
    verify_anchors(&rec.anchors)?;
    let ops = operations(rec);
    let mut dirs = approved_dirs(rec);
    if rec.version >= 3 {
        for (idx, Op {path,old,new,..}) in ops.iter().enumerate() {
            if old.is_none() && *new == Some(Node::Dir) {
                let record = created_dir_record(dir, idx);
                if !absent(&record)? {
                    let f = anchored_open(&record)?;
                    if !f.metadata()?.is_file() || f.metadata()?.len() > 128 {
                        return Err(err("invalid created directory identity"));
                    }
                    let id: (u64, u64) = serde_json::from_reader(f).map_err(err)?;
                    dirs.insert(path.clone(), id);
                }
            }
        }
    }
    for (idx, Op{i,key,path,old,new}) in ops.into_iter().enumerate().rev() {
        let k=key.unwrap_or_default();
        let p = match Target::open(&rec.anchors[i], &path, (rec.version >= 3).then_some(&dirs)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && old.is_none() => continue,
            result => result?,
        };
        p.verify()?;
        let tmp = stage(rec.txn, idx);
        if let Some(staged) = p.current_named(&tmp)? {
            if Some(&staged) != old.as_ref() && Some(&staged) != new.as_ref() {
                // Could be a partial stage or an unexpected displaced version.
                // Keep both the journal and the bytes for explicit recovery.
                return Err(io::Error::other(UnverifiedStage(
                    p.parent.join(tmp.to_str().map_err(err)?),
                )));
            }
            unlink_at(&p.dir, &tmp, staged == Node::Dir)?;
        }
        let state = p.current()?;
        if rec.version >= 3 && state == Some(Node::Dir) {
            let m = p.open_named(&p.name)?.metadata()?;
            if dirs.get(&path) != Some(&(m.dev(), m.ino())) {
                return Err(err("unknown directory retained during recovery"));
            }
        }
        if state == old {
            continue;
        }
        if state != new {
            return Err(err(
                "rollback refused: external change; safety snapshot retained",
            ));
        }
        mutate(
            &p,
            &tmp,
            new.as_ref(),
            old.as_ref(),
            &prior_path(dir, i, &k),
        )?;
    }
    finish(dir, rec, "rolled-back.json")
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ApplyCheckpoint {
    PreimagesRetained,
    SafetyBarrier,
    Started,
    Mutated(usize),
}
pub fn apply(
    r: &Request,
    v: &Preview,
    a: &Approval,
    stopped: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<Uuid> {
    apply_inner(r, v, a, stopped, |_| Ok(()))
}
fn apply_inner(
    r: &Request,
    v: &Preview,
    a: &Approval,
    mut stopped: impl FnMut(&Path) -> io::Result<()>,
    mut checkpoint: impl FnMut(ApplyCheckpoint) -> io::Result<()>,
) -> io::Result<Uuid> {
    if &v.request != r {
        return Err(err("approval belongs to another request"));
    }
    for (i, l) in r.locations.iter().enumerate() {
        let unfamiliar = l.sensitive
            || (!v.old[i].is_empty() && l.owned_files.is_empty())
            || !r.containers.iter().any(|c| l.target.starts_with(c));
        if !a.confirmed.contains(&l.id) || (unfamiliar && !a.sensitive.contains(&l.id)) {
            return Err(err("location requires explicit confirmation"));
        }
    }
    for c in &v.changes {
        if c.kind == Kind::Remove && !a.remove.contains(&(c.location, c.path.clone())) {
            return Err(err("file removal requires separate confirmation"));
        }
    }
    check_request(r, true)?;
    let _leases = locks(&r.containers)?;
    for c in &r.containers {
        if !absent(&c.join(MARKER))? {
            return Err(err("interrupted restore requires recovery"));
        }
        stopped(c)?;
    }
    let repo = crate::Repository::open(&r.repository)?;
    let _guard = repo.lock()?;
    let (_identity_lease, registry) = lock_registry(r)?;
    // Runtime exclusion alone is not ownership. Even with a valid stale
    // Preview and every runtime stopped, only this game may own these roots.
    require_exclusive_targets(&registry, r)?;
    verify_scopes(r, &registry, Some(&v.binding))?;
    if preview(r)? != *v {
        return Err(err("restore preview is stale"));
    }
    space(r, v)?;
    for id in pending_transactions(&r.repository)? {
        let f = log_root(r).join(id.to_string()).join("pending.json");
        let pending = read_record(&f)?;
        if pending.game == r.game
            || pending
                .targets
                .iter()
                .any(|(_, p)| r.locations.iter().any(|l| overlaps(&l.target, p)))
        {
            return Err(err("recover overlapping interrupted transaction first"));
        }
    }
    let id = Uuid::new_v4();
    let rec = journal(r, v, id);
    let log = serde_json::to_vec(&rec).map_err(err)?;
    if log.len() > MAX_JOURNAL {
        return Err(err("restore inventory exceeds journal size limit"));
    }
    let root = log_root(r);
    ensure_dir(&root)?;
    let dir = root.join(id.to_string());
    create_dir(&dir)?;
    // Index preparation before retaining any data. This record grants no
    // authority over live paths. An interruption here preserves any copies;
    // it does not fence subsequent backups with a false pending transaction.
    write_new(&dir.join(PREPARATION), id.to_string().as_bytes())?;
    make_safety(&dir, r, v)?;
    checkpoint(ApplyCheckpoint::PreimagesRetained)?;
    publish_bound_safety(&dir, r, v, &_guard, id)?;
    checkpoint(ApplyCheckpoint::SafetyBarrier)?;
    if preview(r)? != *v {
        return Err(err("restore input changed before commit"));
    }
    write_new(
        &dir.join("scope.json"),
        &serde_json::to_vec(&Fence::from_record(&rec)).map_err(err)?,
    )?;
    write_new(&dir.join("prepared.tmp"), &log)?;
    rename_local(&dir.join("prepared.tmp"), &dir.join("pending.json"))?;
    let start = install_markers(&rec).and_then(|()| write_new(&dir.join(APPLY_STARTED), b""));
    if let Err(e) = start {
        finish(&dir, &rec, "rolled-back.json")
            .map_err(|cleanup| err(format!("{e}; marker cleanup required: {cleanup}")))?;
        return Err(e);
    }
    let changes = (|| {
        checkpoint(ApplyCheckpoint::Started)?;
        let mut dirs = approved_dirs(&rec);
        for (idx, Op{i,key,path,old,new}) in operations(&rec).into_iter().enumerate() {
            let k=key.unwrap_or_default();
            let p = Target::open(&rec.anchors[i], &path, Some(&dirs))?;
            let tmp = stage(id, idx);
            if old.is_none() && new == Some(Node::Dir) {
                let id = prepare_directory(&p, &tmp, &created_dir_record(&dir, idx))?;
                dirs.insert(path, id);
                checkpoint(ApplyCheckpoint::Mutated(idx))?;
                continue;
            }
            mutate(
                &p,
                &tmp,
                old.as_ref(),
                new.as_ref(),
                &payload(r, &r.locations[i], &k, new.as_ref())?,
            )?;
            checkpoint(ApplyCheckpoint::Mutated(idx))?;
        }
        for (i, (_, p)) in rec.targets.iter().enumerate() {
            let (actual, bound) = inventory(p, matches!(rec.new[i].get(Path::new("")), Some(Node::File { .. })))?;
            if actual != rec.new[i] || bound.iter().any(|(k, id)| dirs.get(&p.join(k)) != Some(id))
            {
                return Err(err("post-restore verification failed"));
            }
        }
        Ok::<(), io::Error>(())
    })();
    if let Err(e) = changes {
        return match rollback(&dir, &rec) {
            Ok(()) => Err(e),
            Err(rollback) => Err(io::Error::other(RollbackFailed { apply: e, rollback })),
        };
    }
    finish(&dir, &rec, "committed.json")?;
    Ok(id)
}
fn journal(r: &Request, v: &Preview, id: Uuid) -> Record {
    let mut new = v.old.clone(); // retain extra files by default
    let indices: BTreeMap<_, _> = r
        .locations
        .iter()
        .enumerate()
        .map(|(i, l)| (l.id, i))
        .collect();
    for (i, tree) in v.new.iter().enumerate() {
        new[i].extend(tree.clone());
    }
    for c in v.changes.iter().filter(|c| c.kind == Kind::Remove) {
        new[indices[&c.location]].remove(&c.path);
    }
    Record {
        version: 4,
        txn: id,
        game: r.game,
        containers: scopes(r),
        targets: targets(r),
        anchors: v.anchors.clone(),
        directories: v.directories.clone(),
        old: v.old.clone(),
        new,
    }
}
const MAX_JOURNAL: usize = 64 << 20;
pub(super) fn preflight_journal(r: &Request, v: &Preview) -> io::Result<()> {
    // If a portable safety version is applicable it must fit the same
    // manifest entry budget as a normal snapshot, across all locations.
    let preserved = v
        .old
        .iter()
        .flat_map(|tree| tree.keys())
        .filter(|p| p.to_str().is_some_and(crate::portable_relative))
        .count();
    if preserved > crate::MAX_ENTRIES {
        return Err(err("safety inventory exceeds snapshot entry limit"));
    }
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 = self
                .0
                .checked_add(bytes.len())
                .filter(|n| *n <= MAX_JOURNAL)
                .ok_or_else(|| err("restore inventory exceeds journal size limit"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Counter(0), &journal(r, v, Uuid::nil())).map_err(err)
}
#[derive(Serialize, Deserialize)]
struct Fence {
    txn: Uuid,
    game: Uuid,
    targets: Vec<PathBuf>,
    containers: Vec<PathBuf>,
}
impl Fence {
    fn from_record(rec: &Record) -> Self {
        Self {
            txn: rec.txn,
            game: rec.game,
            targets: rec.targets.iter().map(|(_, p)| p.clone()).collect(),
            containers: rec.containers.clone(),
        }
    }
    fn independent(&self, r: &Request, id: Uuid) -> bool {
        self.txn == id
            && self.game != r.game
            && !self.targets.is_empty()
            && !self.containers.is_empty()
            && self.targets.iter().all(|p| {
                clean(p).is_ok() && r.locations.iter().all(|l| !targets_overlap(&l.target, p))
            })
            && self.containers.iter().all(|c| {
                clean(c).is_ok() && r.containers.iter().all(|other| !targets_overlap(other, c))
            })
    }
}
fn read_fence(dir: &Path) -> io::Result<Option<Fence>> {
    let f = match anchored_open(&dir.join("scope.json")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    if !f.metadata()?.is_file() || f.metadata()?.len() > MAX_JOURNAL as u64 {
        return Err(err("invalid recovery scope record"));
    }
    serde_json::from_reader(f).map(Some).map_err(err)
}
fn read_record(path: &Path) -> io::Result<Record> {
    let f = anchored_open(path)?;
    if !f.metadata()?.is_file() || f.metadata()?.len() > MAX_JOURNAL as u64 {
        return Err(err("invalid restore journal"));
    }
    let r: Record = serde_json::from_reader(f).map_err(err)?;
    if !matches!(r.version, 1..=4)
        || (r.version >= 3 && r.directories.len() != r.targets.len())
        || r.old.len() != r.targets.len()
        || r.new.len() != r.targets.len()
        || r.anchors.len() != r.targets.len()
    {
        return Err(err("invalid restore journal shape"));
    }
    for (i, (_, target)) in r.targets.iter().enumerate() {
        clean(target)?;
        if r.version >= 3
            && (r.directories[i].len() != r.old[i].values().filter(|n| **n == Node::Dir).count()
                || r.directories[i]
                    .keys()
                    .any(|k| r.old[i].get(k) != Some(&Node::Dir)))
        {
            return Err(err("invalid approved directory identity inventory"));
        }
        if [&r.old[i], &r.new[i]].iter().any(|tree|
            matches!(tree.get(Path::new("")), Some(Node::File { .. })) && tree.len() != 1
        ) {
            return Err(err("file-root journal contains descendants"));
        }
        let expected = if r.old[i].get(Path::new("")) == Some(&Node::Dir) {
            target.as_path()
        } else if r.version>=4 && r.old[i].is_empty() {
            let a=&r.anchors[i].0;
            if a.parent().is_none() || !target.starts_with(a) || a==target
                || target.strip_prefix(a).unwrap().components().count()>MAX_DEPTH {
                return Err(err("invalid journal parent chain"));
            }
            a.as_path()
        } else {
            target
                .parent()
                .ok_or_else(|| err("invalid journal parent"))?
        };
        if r.anchors[i].0 != expected {
            return Err(err("journal anchor is not the selected target"));
        }
    }
    for tree in r.old.iter().chain(&r.new) {
        if tree.len() > MAX_ITEMS {
            return Err(err("invalid restore journal size"));
        }
        for k in tree.keys() {
            rel(k)?
        }
    }
    Ok(r)
}
/// Describe material retained before a restore journal, without looking into
/// preimages, assuming they are intact, or touching any on-disk contents.
pub fn retained_preparations(repository: &Path) -> io::Result<Option<RetainedPreparations>> {
    // Do not call Repository::lock(): its exclusive writer guard also tidies
    // repository staging. A shared observation lock neither creates that lock
    // file nor mistakes a running restore for an interrupted preparation.
    let lock = match anchored_open(&repository.join(".repository.lock")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    if !lock.metadata()?.is_file() {
        return Err(err("invalid repository lock"));
    }
    match lock.try_lock_shared().map_err(io::Error::from) {
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
        result => result?,
    }
    let _observation = Lease(lock);
    let mut report = RetainedPreparations::default();
    let root = repository.join("restores");
    if absent(&root)? {
        return Ok(Some(report));
    }
    canonical_existing(&root)?;
    for item in fs::read_dir(root)? {
        let item = item?;
        if !item.file_type()?.is_dir() {
            continue;
        }
        let filename = item.file_name();
        let Some(name) = filename.to_str() else {
            continue;
        };
        let Ok(id) = Uuid::parse_str(name) else {
            continue;
        };
        if id.to_string() != name || id.get_version_num() != 4 {
            continue;
        }
        let dir = item.path();
        let dir_fd = open_dir(&dir)?;
        if !absent(&dir.join("pending.json"))?
            || !absent(&dir.join("committed.json"))?
            || !absent(&dir.join("rolled-back.json"))?
            || !absent(&dir.join(APPLY_STARTED))?
        {
            continue;
        }
        let recorded = (|| -> io::Result<bool> {
            let marker = crate::scan::openat(&dir_fd, PREPARATION, libc::O_RDONLY)?;
            let meta = marker.metadata()?;
            if !meta.is_file() || meta.len() != name.len() as u64 {
                return Ok(false);
            }
            let mut label = Vec::new();
            marker.take(name.len() as u64 + 1).read_to_end(&mut label)?;
            Ok(label == name.as_bytes())
        })()
        .unwrap_or(false);
        if recorded {
            report.recorded.push(id);
        } else {
            report.unclassified.push(id);
        }
    }
    report.recorded.sort_unstable();
    report.unclassified.sort_unstable();
    Ok(Some(report))
}

/// A hint for matching independently registered local save locations. No path
/// from the journal is exposed as a candidate destination or write authority.
pub fn pending_binding(repository: &Path, id: Uuid) -> io::Result<(Uuid, Vec<Uuid>)> {
    canonical_existing(repository)?;
    let dir = repository.join("restores").join(id.to_string());
    canonical_existing(&dir)?;
    let rec = read_record(&dir.join("pending.json"))?;
    if rec.txn != id || rec.targets.is_empty() || rec.targets.len() > crate::MAX_LOCATIONS {
        return Err(err("invalid recovery identity"));
    }
    Ok((rec.game, rec.targets.into_iter().map(|(id, _)| id).collect()))
}

pub fn pending_transactions(repository: &Path) -> io::Result<Vec<Uuid>> {
    let root = repository.join("restores");
    if absent(&root)? {
        return Ok(vec![]);
    }
    canonical_existing(&root)?;
    let mut out = vec![];
    for item in fs::read_dir(root)? {
        let item = item?;
        if crate::scan::finder_metadata(&item)? {
            continue;
        }
        let p = item.path();
        canonical_existing(&p)?;
        let pending = !absent(&p.join("pending.json"))?;
        // A missing journal must not make proven start evidence invisible.
        // Healthy transactions publish and sync the journal before this sentinel.
        let missing_journal = !pending
            && !absent(&p.join(APPLY_STARTED))?
            && absent(&p.join("committed.json"))?
            && absent(&p.join("rolled-back.json"))?;
        if pending || missing_journal {
            out.push(
                Uuid::parse_str(
                    item.file_name()
                        .to_str()
                        .ok_or_else(|| err("invalid journal name"))?,
                )
                .map_err(err)?,
            );
        }
    }
    Ok(out)
}
/// Only recover against independently selected *local* target bindings. Never accept
/// paths in a journal as authority to touch a directory.
pub fn recover(
    r: &Request,
    mut stopped: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<Vec<Uuid>> {
    check_request(r, false)?;
    let _leases = locks(&r.containers)?;
    for c in &r.containers {
        stopped(c)?
    }
    let repo = crate::Repository::open(&r.repository)?;
    let _guard = repo.lock()?;
    let (_identity_lease, registry) = lock_registry(r)?;
    verify_scopes(r, &registry, None)?;
    let mut ids = pending_transactions(&r.repository)?;
    let mut marked = BTreeSet::new();
    for c in &r.containers {
        if let Some(id) = marker_value(&c.join(MARKER))? {
            marked.insert(id);
            if !ids.contains(&id) {
                ids.push(id)
            }
        }
    }
    let mut done = vec![];
    for id in ids {
        let dir = log_root(r).join(id.to_string());
        // This sidecar can only exclude independent work. It never authorizes a
        // write, supplies a target, ignores a selected container marker or
        // clears a broken record. Missing legacy/corrupt hints fail closed.
        if !marked.contains(&id)
            && let Ok(Some(fence)) = read_fence(&dir)
            && fence.independent(r, id)
        {
            continue;
        }
        let name = ["pending.json", "committed.json", "rolled-back.json"]
            .into_iter()
            .find(|s| dir.join(s).is_file())
            .ok_or_else(|| err("missing recovery journal"))?;
        let mut rec = read_record(&dir.join(name))?;
        if rec.game != r.game {
            continue;
        }
        let wanted: BTreeSet<_> = targets(r).into_iter().collect();
        let actual: BTreeSet<_> = rec.targets.iter().cloned().collect();
        let eligible = scopes(r);
        if rec.txn != id
            || wanted != actual
            || actual.len() != rec.targets.len()
            || rec.containers.iter().any(|c| !eligible.contains(c))
            || rec.anchors.iter().any(|(a,..)| !r.allowed_roots.iter().any(|root|a.starts_with(root)))
        {
            return Err(err("journal differs from trusted local bindings"));
        }
        if name == "pending.json" {
            let started = rec.version < 2 || !absent(&dir.join(APPLY_STARTED))?;
            if started {
                // Journal replay is a write just like a forward restore.
                // Keep both protective fences and preimages if the destination
                // is now claimed by another installation.
                require_exclusive_targets(&registry, r)?;
            }
            if rec.containers != eligible {
                // A pre-fix journal may lack a second physical owner. Keep
                // the widened marker list durable before resuming rollback.
                // A second crash must not discard protection on that scope.
                rec.containers = eligible;
                let bytes = serde_json::to_vec(&rec).map_err(err)?;
                if bytes.len() > MAX_JOURNAL {
                    return Err(err("expanded journal exceeds recovery limit"));
                }
                let fence = serde_json::to_vec(&Fence::from_record(&rec)).map_err(err)?;
                for (name, data) in [
                    ("scope.json", fence.as_slice()),
                    ("pending.json", bytes.as_slice()),
                ] {
                    let tmp = dir.join(format!("scope-update-{}", Uuid::new_v4()));
                    write_new(&tmp, data)?;
                    rename_local(&tmp, &dir.join(name))?;
                }
            }
            if !started {
                // v2 never mutates a save until every marker and the start
                // sentinel are durable. No need to recreate partial markers.
                finish(&dir, &rec, "rolled-back.json")?;
            } else {
                install_markers(&rec)?;
                rollback(&dir, &rec)?;
            }
        } else {
            clear_markers(&rec)?
        }
        done.push(id);
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture {
        _temp: tempfile::TempDir,
        r: Request,
        a: Approval,
    }
    fn fixture() -> Fixture {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let c = root.join("container");
        fs::create_dir(&c).unwrap();
        let mut r = Request {
            game: Uuid::new_v4(),
            repository: root.join("repo"),
            containers: vec![c.clone()],
            allowed_roots: vec![c.clone()],
            locations: vec![],
            exact: false,
        };
        crate::Repository::open(&r.repository).unwrap();
        let mut a = Approval::default();
        for i in 0..2 {
            let id = Uuid::new_v4();
            let source = root.join(format!("source{i}"));
            let target = c.join(format!("save{i}"));
            fs::create_dir(&source).unwrap();
            fs::write(source.join("slot"), b"new").unwrap();
            fs::create_dir(source.join("empty")).unwrap();
            if i == 0 {
                fs::create_dir(&target).unwrap();
                fs::write(target.join("slot"), b"old").unwrap();
                fs::write(target.join("extra"), b"keep").unwrap();
            }
            r.locations.push(Location {
                id,
                source,
                target,
                source_id: None,
                owned_files: [PathBuf::from("slot")].into(),
                sensitive: false,
            });
            a.confirmed.insert(id);
            a.sensitive.insert(id);
        }
        Fixture { _temp: t, r, a }
    }
    #[test]
    fn nested_restore_parents_are_transactional_and_shared_between_locations() {
        let mut f=fixture();
        let ancestor=f.r.containers[0].join("new-vendor");
        for (n,l) in f.r.locations.iter_mut().enumerate(){l.target=ancestor.join("title/data").join(n.to_string());}
        let v=preview(&f.r).unwrap();
        assert!(!ancestor.exists());
        assert!(apply_inner(&f.r,&v,&f.a, |_|Ok(()),|e|if e==ApplyCheckpoint::Mutated(3){Err(err("stop"))}else{Ok(())}).is_err());
        assert!(!ancestor.exists(),"rollback removed only the parents created by this transaction");
        apply(&f.r,&preview(&f.r).unwrap(),&f.a,|_|Ok(())).unwrap();
        for l in &f.r.locations{assert_eq!(fs::read(l.target.join("slot")).unwrap(),b"new");}
    }

    #[test]
    fn nfc_source_updates_the_existing_nfd_name_without_renaming_or_duplicating() {
        let mut f=fixture();f.r.locations.truncate(1);
        let l=&f.r.locations[0];
        fs::create_dir(l.source.join("ガ")).unwrap();
        fs::write(l.source.join("ガ/データ"),b"new").unwrap();
        fs::create_dir(l.target.join("カ\u{3099}")).unwrap();
        fs::write(l.target.join("カ\u{3099}/テ\u{3099}ータ"),b"old").unwrap();
        let v=preview(&f.r).unwrap();
        assert!(v.changes().iter().any(|c|c.kind==Kind::Replace&&c.path==Path::new("カ\u{3099}/テ\u{3099}ータ")));
        apply(&f.r,&v,&f.a,|_|Ok(())).unwrap();
        assert_eq!(fs::read(l.target.join("カ\u{3099}/テ\u{3099}ータ")).unwrap(),b"new");
        assert_eq!(fs::read_dir(l.target.join("カ\u{3099}")).unwrap().count(),1);
    }
    /// Insert a pre-upgrade active binding without invoking the new pin flow.
    /// The fixture's ordinary save files and logical profile names are synthetic.
    fn record_existing_claim(f: &Fixture, dir: &Path) -> io::Result<()> {
        use crate::identity::{
            EntryKey, Installation, Location as Binding, LogicalPath, Registry, SaveSet,
        };
        Registry::update(&f.r.repository, |reg| {
            reg.installations.push(Installation {
                id: crate::new_id(),
                key: Some(EntryKey {
                    container: f.r.containers[0].display().to_string(),
                    entry: "another-game".into(),
                }),
                work: Default::default(),
                container_name: "fixture".into(),
                executable: None,
                sets: vec![SaveSet {
                    id: crate::new_id(),
                    backend: "wine".into(),
                    imported_only: false,
                    account: None,
                    scope_path: None,
                    retired: vec![],
                    locations: vec![Binding {
                        custom_source_id: None, approved_root: None,
                        single_file: false,
                        id: crate::new_id(),
                        logical: LogicalPath {
                            root: "custom".into(),
                            relative: String::new(),
                            label: "Existing pin".into(),
                        },
                        selected: Some(dir.to_owned()),
                        physical: Some(dir.canonicalize()?),
                    }],
                }],
                legacy_keys: vec![],
                selected_set: None,
            });
            Ok(())
        })
    }
    #[test]
    fn interrupted_preflight_is_visible_without_fencing_saves_or_deleting_safety_history() {
        for halt in [
            ApplyCheckpoint::PreimagesRetained,
            ApplyCheckpoint::SafetyBarrier,
        ] {
            let mut f = fixture();
            f.r.locations.truncate(1);
            let target = f.r.locations[0].target.clone();
            record_existing_claim(&f, &target).unwrap();
            crate::identity::Registry::update(&f.r.repository, |reg| {
                reg.installations[0].id = f.r.game.to_string();
                Ok(())
            })
            .unwrap();
            let repo = crate::Repository::open(&f.r.repository).unwrap();
            let v = preview(&f.r).unwrap();
            let interrupted = std::panic::catch_unwind(|| {
                apply_inner(
                    &f.r,
                    &v,
                    &f.a,
                    |_| Ok(()),
                    |event| {
                        if event == halt {
                            assert!(retained_preparations(repo.root()).unwrap().is_none());
                            panic!("simulated worker exit before live writes");
                        }
                        Ok(())
                    },
                )
            });
            assert!(interrupted.is_err());
            let report = retained_preparations(repo.root()).unwrap().unwrap();
            assert_eq!(report.recorded.len(), 1);
            assert!(report.unclassified.is_empty());
            let id = report.recorded[0];
            let dir = log_root(&f.r).join(id.to_string());
            assert_eq!(fs::read(dir.join("before/0/slot")).unwrap(), b"old");
            assert_eq!(fs::read(target.join("slot")).unwrap(), b"old");
            assert!(!f.r.containers[0].join(MARKER).exists());
            assert!(pending_transactions(repo.root()).unwrap().is_empty());
            assert!(recover(&f.r, |_| Ok(())).unwrap().is_empty());

            let published = halt == ApplyCheckpoint::SafetyBarrier;
            assert_eq!(repo.list_snapshots().unwrap().len(), usize::from(published));
            if published {
                let safety = repo.read_snapshot(&id.to_string()).unwrap();
                assert_eq!(safety.trigger, crate::Trigger::Safety);
                // Emulate a retained pre-upgrade restore and prove its valid
                // safety snapshot remains in protected regular history.
                fs::remove_file(dir.join(PREPARATION)).unwrap();
                let legacy = retained_preparations(repo.root()).unwrap().unwrap();
                assert_eq!(legacy.unclassified, [id]);
                assert!(legacy.recorded.is_empty());
                assert_eq!(repo.read_snapshot(&safety.id).unwrap(), safety);
            }
            apply(&f.r, &v, &f.a, |_| Ok(())).unwrap();
            assert_eq!(fs::read(target.join("slot")).unwrap(), b"new");
            assert_eq!(fs::read(dir.join("before/0/slot")).unwrap(), b"old");
            assert_eq!(
                repo.list_snapshots().unwrap().len(),
                1 + usize::from(published)
            );
        }
    }

    #[test]
    fn known_start_without_journal_is_not_safe_preparation_and_never_autoclears() {
        let f = fixture();
        let id = Uuid::new_v4();
        let dir = log_root(&f.r).join(id.to_string());
        fs::create_dir_all(&dir).unwrap();
        write_new(&dir.join(PREPARATION), id.to_string().as_bytes()).unwrap();
        write_new(&dir.join(APPLY_STARTED), b"").unwrap();
        write_new(&f.r.containers[0].join(MARKER), id.to_string().as_bytes()).unwrap();
        assert_eq!(
            retained_preparations(&f.r.repository).unwrap().unwrap(),
            RetainedPreparations::default()
        );
        assert_eq!(pending_transactions(&f.r.repository).unwrap(), [id]);
        assert!(pending_binding(&f.r.repository, id).is_err());
        let problem = recover(&f.r, |_| Ok(())).unwrap_err();
        assert!(problem.to_string().contains("missing recovery journal"));
        assert!(dir.join(APPLY_STARTED).exists());
        assert!(f.r.containers[0].join(MARKER).exists());
        assert_eq!(
            fs::read(f.r.locations[0].target.join("slot")).unwrap(),
            b"old"
        );
    }

    #[test]
    fn an_interrupted_copy_retains_unknown_bytes_and_reports_the_same_path_on_retry() {
        let mut f = fixture();
        f.r.locations.truncate(1);
        let v = preview(&f.r).unwrap();
        let slot = f.r.locations[0].target.join("slot");
        let mut leftover = None;
        let mut id = None;
        let failure = apply_inner(
            &f.r,
            &v,
            &f.a,
            |_| Ok(()),
            |event| {
                if event != ApplyCheckpoint::Started {
                    return Ok(());
                }
                let txn = marker_value(&f.r.containers[0].join(MARKER))?.unwrap();
                let rec = journal(&f.r, &v, txn);
                let idx = operations(&rec)
                    .iter()
                    .position(|op| op.key.as_deref() == Some(Path::new("slot")))
                    .unwrap();
                let path = slot.with_file_name(stage(txn, idx).to_str().unwrap());
                // Simulate a write stopped midway, without sourcing any real saves.
                write_new(&path, b"ne")?;
                leftover = Some(path);
                id = Some(txn);
                Err(err("simulated interrupted copy"))
            },
        )
        .unwrap_err();
        let id = id.unwrap();
        let leftover = leftover.unwrap();
        let preimage = log_root(&f.r).join(id.to_string()).join("before/0/slot");
        assert_eq!(unverified_stage(&failure), Some(leftover.as_path()));
        for _ in 0..2 {
            let retry = recover(&f.r, |_| Ok(())).unwrap_err();
            assert_eq!(unverified_stage(&retry), Some(leftover.as_path()));
            assert_eq!(fs::read(&leftover).unwrap(), b"ne");
            assert_eq!(fs::read(&preimage).unwrap(), b"old");
            assert_eq!(fs::read(&slot).unwrap(), b"old");
            assert_eq!(pending_transactions(&f.r.repository).unwrap(), [id]);
            assert!(f.r.containers[0].join(MARKER).exists());
        }
    }

    #[test]
    fn preview_rejects_existing_cross_install_ancestor_descendant_and_equal_roots() {
        for relation in 0..3 {
            let mut f = fixture();
            f.r.locations.truncate(1);
            let base = f.r.locations[0].target.clone();
            let child = base.join("chapter-save");
            fs::create_dir(&child).unwrap();
            fs::write(child.join("slot"), b"other installation").unwrap();
            let claim = match relation {
                0 => child.clone(),
                1 => {
                    f.r.locations[0].target = child.clone();
                    base.clone()
                }
                _ => base.clone(),
            };
            record_existing_claim(&f, &claim).unwrap();
            let view_error = preview(&f.r).unwrap_err();
            let batch_error = validate_batch(std::slice::from_ref(&f.r)).unwrap_err();
            assert!(view_error.to_string().contains("another installation"));
            assert_eq!(view_error.to_string(), batch_error.to_string());
            assert_eq!(fs::read(child.join("slot")).unwrap(), b"other installation");
            assert!(!log_root(&f.r).exists());
        }
    }
    #[test]
    fn actual_apply_rechecks_other_owners_after_preview_and_runtime_stop() {
        let mut f = fixture();
        f.r.locations.truncate(1);
        let target = f.r.locations[0].target.clone();
        let nested = target.join("another-save");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("slot"), b"other installation").unwrap();
        let preview = preview(&f.r).unwrap();
        let mut probe_ran = false;
        let error = apply(&f.r, &preview, &f.a, |_| {
            record_existing_claim(&f, &nested)?;
            probe_ran = true;
            Ok(())
        })
        .unwrap_err();
        assert!(error.to_string().contains("another installation"));
        assert!(probe_ran);
        assert!(!log_root(&f.r).exists());
        assert!(!f.r.containers[0].join(MARKER).exists());
        assert_eq!(fs::read(target.join("slot")).unwrap(), b"old");
        assert_eq!(
            fs::read(nested.join("slot")).unwrap(),
            b"other installation"
        );
    }
    #[test]
    fn a_started_restore_cannot_roll_back_across_a_foreign_claim() {
        let mut f = fixture();
        f.r.locations.truncate(1);
        let target = f.r.locations[0].target.clone();
        let nested = target.join("another-save");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("slot"), b"other installation").unwrap();
        let view = preview(&f.r).unwrap();
        let interrupted = std::panic::catch_unwind(|| {
            apply_inner(
                &f.r,
                &view,
                &f.a,
                |_| Ok(()),
                |i| {
                    if i == ApplyCheckpoint::Mutated(1) {
                        panic!("simulated worker exit");
                    }
                    Ok(())
                },
            )
        });
        assert!(interrupted.is_err());
        assert_eq!(fs::read(target.join("slot")).unwrap(), b"new");
        record_existing_claim(&f, &nested).unwrap();
        let error = recover(&f.r, |_| Ok(())).unwrap_err();
        assert!(error.to_string().contains("another installation"));
        assert_eq!(fs::read(target.join("slot")).unwrap(), b"new");
        assert_eq!(
            fs::read(nested.join("slot")).unwrap(),
            b"other installation"
        );
        assert_eq!(pending_transactions(&f.r.repository).unwrap().len(), 1);
        assert!(f.r.containers[0].join(MARKER).exists());
    }
    #[test]
    fn an_unbound_installation_id_is_not_ownership_evidence() {
        let mut f = fixture();
        f.r.locations.truncate(1);
        let target = f.r.locations[0].target.clone();
        record_existing_claim(&f, &target).unwrap();
        crate::identity::Registry::update(&f.r.repository, |reg| {
            let old = &mut reg.installations[0];
            old.id = f.r.game.to_string();
            old.key = None;
            Ok(())
        })
        .unwrap();
        let e = preview(&f.r).unwrap_err();
        assert!(e.to_string().contains("another installation"));
        assert_eq!(fs::read(target.join("slot")).unwrap(), b"old");
    }
    #[test]
    fn disjoint_claim_in_the_same_container_does_not_block_restore() {
        let mut f = fixture();
        f.r.locations.truncate(1);
        let sibling = f.r.containers[0].join("separate-game");
        fs::create_dir(&sibling).unwrap();
        fs::write(sibling.join("slot"), b"other installation").unwrap();
        record_existing_claim(&f, &sibling).unwrap();
        validate_batch(std::slice::from_ref(&f.r)).unwrap();
        let v = preview(&f.r).unwrap();
        apply(&f.r, &v, &f.a, |_| Ok(())).unwrap();
        assert_eq!(
            fs::read(f.r.locations[0].target.join("slot")).unwrap(),
            b"new"
        );
        assert_eq!(
            fs::read(sibling.join("slot")).unwrap(),
            b"other installation"
        );
    }
    #[test]
    fn custom_folder_also_requires_unpinned_physical_container() {
        use crate::identity::{EntryKey, Installation, Registry};
        let mut f = fixture();
        let other = f.r.repository.parent().unwrap().join("other");
        fs::create_dir(&other).unwrap();
        let targets = [other.join("custom-folder")];
        let mut registry = Registry::default();
        let other_id = crate::new_id();
        for (id, c) in [
            (f.r.game.to_string(), &f.r.containers[0]),
            (other_id, &other),
        ] {
            registry.installations.push(Installation {
                id,
                key: Some(EntryKey {
                    container: c.to_str().unwrap().into(),
                    entry: "app".into(),
                }),
                work: Default::default(),
                container_name: "fixture".into(),
                executable: None,
                sets: vec![],
                legacy_keys: vec![],
                selected_set: None,
            });
        }
        assert_eq!(
            required_containers(&registry, f.r.game, &[], &targets).unwrap(),
            [f.r.containers[0].clone(), other.clone()].into()
        );
        assert_eq!(
            required_containers(&Registry::default(), f.r.game, &[other.clone()], &targets)
                .unwrap(),
            [other.clone()].into()
        );
        Registry::update(&f.r.repository, |r| {
            *r = registry.clone();
            Ok(())
        })
        .unwrap();
        f.r.locations.truncate(1);
        f.r.locations[0].target = targets[0].clone();
        f.r.allowed_roots.push(other.clone());
        let stale = preview(&f.r).unwrap();
        assert!(apply(&f.r, &stale, &f.a, |_| Ok(())).is_err());
        assert!(!targets[0].exists());
        f.r.containers = required_containers(&registry, f.r.game, &[], &targets)
            .unwrap()
            .into_iter()
            .collect();
        let v = preview(&f.r).unwrap();
        let mut probes = BTreeSet::new();
        apply(&f.r, &v, &f.a, |c| {
            probes.insert(c.to_owned());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            probes,
            [f.r.containers[0].clone(), f.r.containers[1].clone()].into()
        );
        assert_eq!(fs::read(targets[0].join("slot")).unwrap(), b"new");
    }
    #[test]
    fn a_failed_private_copy_leaves_the_live_file_and_allows_a_retry() {
        let t = tempfile::tempdir().unwrap();
        let parent = t.path().canonicalize().unwrap();
        let dir = open_dir(&parent).unwrap();
        fs::write(parent.join("slot"), b"existing").unwrap();
        fs::write(parent.join("source"), b"replacement").unwrap();
        let p = Target {
            mount: crate::scan::mount_id(&dir).unwrap(),
            dir,
            parent: parent.clone(),
            name: CString::new("slot").unwrap(),
        };
        let original = p.current().unwrap().unwrap();
        let planned = fingerprint(anchored_open(&parent.join("source")).unwrap()).unwrap();
        let tmp = stage(Uuid::new_v4(), 0);
        fs::write(parent.join("source"), b"truncated").unwrap();
        assert!(
            mutate(
                &p,
                &tmp,
                Some(&original),
                Some(&planned),
                &parent.join("source")
            )
            .is_err()
        );
        assert_eq!(p.current().unwrap(), Some(original.clone()));
        assert_eq!(p.current_named(&tmp).unwrap(), None);
        fs::write(parent.join("source"), b"replacement").unwrap();
        mutate(
            &p,
            &tmp,
            Some(&original),
            Some(&planned),
            &parent.join("source"),
        )
        .unwrap();
        assert_eq!(fs::read(parent.join("slot")).unwrap(), b"replacement");
    }

    #[test]
    fn exclusive_publication_preserves_the_existing_file_and_stage() {
        let t = tempfile::tempdir().unwrap();
        let dir = open_dir(&t.path().canonicalize().unwrap()).unwrap();
        fs::write(t.path().join("saved"), b"existing").unwrap();
        fs::write(t.path().join("staged"), b"new").unwrap();
        let staged = CString::new("staged").unwrap();
        let saved = CString::new("saved").unwrap();
        assert_eq!(
            publish_at(&dir, &staged, &saved, true).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(t.path().join("saved")).unwrap(), b"existing");
        assert_eq!(fs::read(t.path().join("staged")).unwrap(), b"new");
    }
    #[test]
    fn item_bound_is_inclusive_for_the_final_kept_union() {
        let mut f = fixture();
        f.r.locations.truncate(1);
        // Each side contains root plus two entries. Preserving the unmanaged
        // sibling gives FOUR entries after merge, not three on either side.
        assert_eq!(scan(&f.r.locations[0].target).unwrap().len(), 3);
        assert_eq!(scan(&f.r.locations[0].source).unwrap().len(), 3);
        assert!(
            preview_bounded(&f.r, 3)
                .unwrap_err()
                .to_string()
                .contains("merged restore inventory")
        );
        assert!(preview_bounded(&f.r, 4).is_ok());
        assert!(!log_root(&f.r).exists());
    }
    #[test]
    fn unstarted_transaction_can_clear_its_own_marker_despite_independent_unreadable_journal() {
        let f = fixture();
        let v = preview(&f.r).unwrap();
        let id = Uuid::new_v4();
        let rec = journal(&f.r, &v, id);
        let dir = log_root(&f.r).join(id.to_string());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("pending.json"), serde_json::to_vec(&rec).unwrap()).unwrap();
        fs::write(f.r.containers[0].join(MARKER), id.to_string()).unwrap();
        let independent_id = Uuid::new_v4();
        let independent = log_root(&f.r).join(independent_id.to_string());
        fs::create_dir(&independent).unwrap();
        let other =
            f.r.repository
                .parent()
                .unwrap()
                .join("unused-other-container");
        fs::create_dir(&other).unwrap();
        fs::write(
            independent.join("scope.json"),
            serde_json::to_vec(&Fence {
                txn: independent_id,
                game: Uuid::new_v4(),
                targets: vec![other.join("separate")],
                containers: vec![other],
            })
            .unwrap(),
        )
        .unwrap();
        fs::write(independent.join("pending.json"), b"incomplete metadata").unwrap();
        assert_eq!(recover(&f.r, |_| Ok(())).unwrap(), vec![id]);
        assert!(!f.r.containers[0].join(MARKER).exists());
        assert!(independent.join("pending.json").exists());
        assert_eq!(
            fs::read(f.r.locations[0].target.join("slot")).unwrap(),
            b"old"
        );
    }
    #[test]
    fn a_preexisting_child_directory_is_part_of_approval_identity() {
        let f = fixture();
        let saved = f.r.locations[0].target.join("chapter");
        fs::create_dir(&saved).unwrap();
        let old = preview(&f.r).unwrap();
        let retired = f.r.repository.parent().unwrap().join("old-chapter");
        fs::rename(&saved, &retired).unwrap();
        fs::create_dir(&saved).unwrap();
        let fresh = preview(&f.r).unwrap();
        assert_ne!(old, fresh);
        assert!(apply(&f.r, &old, &f.a, |_| Ok(())).is_err());
        assert_eq!(
            fs::read(f.r.locations[0].target.join("slot")).unwrap(),
            b"old"
        );
    }
    #[test]
    fn approval_running_and_stale_previews_do_not_write() {
        let f = fixture();
        let v = preview(&f.r).unwrap();
        let target = &f.r.locations[1].target;
        assert!(!target.exists());
        assert!(apply(&f.r, &v, &Approval::default(), |_| panic!("no approval")).is_err());
        assert!(apply(&f.r, &v, &f.a, |_| Err(err("cannot verify exit"))).is_err());
        assert!(!target.exists() && !log_root(&f.r).exists());
        fs::write(f.r.locations[0].target.join("slot"), b"other").unwrap();
        assert!(apply(&f.r, &v, &f.a, |_| Ok(())).is_err());
        assert!(!target.exists() && !log_root(&f.r).exists());
    }
    #[test]
    fn rollback_preserves_data_across_roots_and_removes_created_directories() {
        let f = fixture();
        fs::create_dir(f.r.locations[0].target.join("existing-empty")).unwrap();
        let v = preview(&f.r).unwrap();
        let result = apply_inner(
            &f.r,
            &v,
            &f.a,
            |_| Ok(()),
            |i| {
                if i == ApplyCheckpoint::Mutated(3) {
                    Err(err("simulated ENOSPC"))
                } else {
                    Ok(())
                }
            },
        );
        assert!(result.is_err());
        let old = &f.r.locations[0].target;
        assert!(old.join("existing-empty").is_dir());
        assert_eq!(fs::read(old.join("slot")).unwrap(), b"old");
        assert_eq!(fs::read(old.join("extra")).unwrap(), b"keep");
        assert!(!old.join("empty").exists() && !f.r.locations[1].target.exists());
        assert!(pending_transactions(&f.r.repository).unwrap().is_empty());
        assert!(!f.r.containers[0].join(MARKER).exists());
    }
    #[test]
    fn interrupted_game_recovers_without_affecting_another_game() {
        let f = fixture();
        let v = preview(&f.r).unwrap();
        let interrupted = std::panic::catch_unwind(|| {
            apply_inner(
                &f.r,
                &v,
                &f.a,
                |_| Ok(()),
                |i| {
                    if i == ApplyCheckpoint::Mutated(3) {
                        panic!("simulated worker exit")
                    }
                    Ok(())
                },
            )
        });
        assert!(interrupted.is_err());
        assert!(f.r.containers[0].join(MARKER).exists());
        assert_eq!(pending_transactions(&f.r.repository).unwrap().len(), 1);
        assert!(recover(&f.r, |_| Err(err("still running"))).is_err());
        let unselected = f.r.containers[0].join("unselected");
        fs::create_dir(&unselected).unwrap();
        fs::write(unselected.join("slot"), b"untouched").unwrap();
        let repo = crate::Repository::open(&f.r.repository).unwrap();
        let mut game = crate::GameIdentity {
            install_id: f.r.game.to_string(),
            set_id: crate::new_id(),
            ..Default::default()
        };
        let source = crate::Source {
            physical: f.r.locations[0].target.clone(),
            location: crate::Location {
                single_file: false,
                id: f.r.locations[0].id.to_string(),
                root: "custom".into(),
                relative: String::new(),
                label: "slot".into(),
            },
        };
        let capture = |identity: &crate::GameIdentity| {
            repo.lock().unwrap().capture(
                identity,
                std::slice::from_ref(&source),
                crate::Trigger::Manual,
                false,
                |_| Ok(()),
            )
        };
        assert!(
            capture(&game)
                .unwrap_err()
                .to_string()
                .contains("recover interrupted restore")
        );
        game.install_id = crate::new_id();
        assert!(
            capture(&game)
                .unwrap_err()
                .to_string()
                .contains("recover interrupted restore")
        );
        assert_eq!(
            fs::read_dir(f.r.repository.join("snapshots"))
                .unwrap()
                .count(),
            0
        );
        let mut reordered = f.r.clone();
        reordered.locations.reverse();
        let ids = recover(&reordered, |_| Ok(())).unwrap();
        assert!(capture(&game).is_ok());
        assert_eq!(ids.len(), 1);
        assert_eq!(
            fs::read(f.r.locations[0].target.join("slot")).unwrap(),
            b"old"
        );
        assert!(!f.r.locations[1].target.exists());
        assert_eq!(fs::read(unselected.join("slot")).unwrap(), b"untouched");
        assert!(!f.r.containers[0].join(MARKER).exists());
    }
    // Run a real second process with its own leases and no unwinding.
    #[test]
    fn killed_worker_leaves_recoverable_durable_preimage() {
        const NAME: &str = "MALTORIA_RESTORE_SYNTHETIC_CHILD";
        if let Some(root) = std::env::var_os(NAME) {
            let root = PathBuf::from(root);
            let c = root.join("container");
            let ids: Vec<Uuid> =
                serde_json::from_slice(&fs::read(root.join("fixture-ids")).unwrap()).unwrap();
            let mut a = Approval::default();
            let locations = (0..2)
                .map(|i| {
                    a.confirmed.insert(ids[i + 1]);
                    a.sensitive.insert(ids[i + 1]);
                    Location {
                        id: ids[i + 1],
                        source: root.join(format!("source{i}")),
                        target: c.join(format!("save{i}")),
                        sensitive: false,
                        source_id: None,
                        owned_files: [PathBuf::from("slot")].into(),
                    }
                })
                .collect();
            let r = Request {
                game: ids[0],
                containers: vec![c.clone()],
                repository: root.join("repo"),
                allowed_roots: vec![c],
                locations,
                exact: false,
            };
            let v = preview(&r).unwrap();
            let _ = apply_inner(
                &r,
                &v,
                &a,
                |_| Ok(()),
                |i| {
                    if i == ApplyCheckpoint::Mutated(3) {
                        std::process::exit(71)
                    }
                    Ok(())
                },
            );
            panic!("fault not reached");
        }
        let f = fixture();
        let root = f.r.repository.parent().unwrap();
        fs::create_dir(f.r.locations[0].target.join("existing-empty")).unwrap();
        let mut ids = vec![f.r.game];
        ids.extend(f.r.locations.iter().map(|l| l.id));
        fs::write(root.join("fixture-ids"), serde_json::to_vec(&ids).unwrap()).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("restore::transaction::tests::killed_worker_leaves_recoverable_durable_preimage")
            .env(NAME, root)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(71));
        assert!(f.r.containers[0].join(MARKER).exists());
        recover(&f.r, |_| Ok(())).unwrap();
        assert_eq!(
            fs::read(f.r.locations[0].target.join("slot")).unwrap(),
            b"old"
        );
        assert_eq!(
            fs::read(f.r.locations[0].target.join("extra")).unwrap(),
            b"keep"
        );
        assert!(f.r.locations[0].target.join("existing-empty").is_dir());
        assert!(!f.r.locations[1].target.exists());
    }
    #[test]
    fn create_only_approved_selected_roots_and_keep_unknown_files() {
        let mut f = fixture();
        let skipped = f.r.locations.pop().unwrap();
        let v = preview(&f.r).unwrap();
        let id = apply(&f.r, &v, &f.a, |_| Ok(())).unwrap();
        assert!(
            log_root(&f.r)
                .join(id.to_string())
                .join("committed.json")
                .is_file()
        );
        let target = &f.r.locations[0].target;
        assert_eq!(fs::read(target.join("slot")).unwrap(), b"new");
        assert_eq!(fs::read(target.join("extra")).unwrap(), b"keep");
        assert!(!skipped.target.exists());
        assert_eq!(
            fs::read(log_root(&f.r).join(id.to_string()).join("before/0/slot")).unwrap(),
            b"old"
        );
    }
    #[test]
    fn exact_needs_positive_ownership_and_second_confirmation() {
        let mut f = fixture();
        f.r.exact = true;
        fs::write(f.r.locations[0].target.join("unowned-sibling"), b"keep me").unwrap();
        f.r.locations[0].owned_files.insert("extra".into());
        let v = preview(&f.r).unwrap();
        assert!(apply(&f.r, &v, &f.a, |_| Ok(())).is_err());
        f.a.remove.insert((f.r.locations[0].id, "extra".into()));
        apply(&f.r, &v, &f.a, |_| Ok(())).unwrap();
        assert!(!f.r.locations[0].target.join("extra").exists());
        assert_eq!(
            fs::read(f.r.locations[0].target.join("unowned-sibling")).unwrap(),
            b"keep me"
        );
    }
    #[test]
    fn overlapping_scopes_symlinks_and_launch_lock_are_denied() {
        let mut f = fixture();
        let v = preview(&f.r).unwrap();
        let lease = open_dir(&f.r.containers[0]).unwrap();
        assert_eq!(unsafe { libc::flock(lease.as_raw_fd(), libc::LOCK_SH) }, 0);
        assert!(apply(&f.r, &v, &f.a, |_| panic!("must not reach probe")).is_err());
        lease.unlock().unwrap();
        drop(lease);
        f.r.locations[1].target = f.r.locations[0].target.join("sub");
        assert!(preview(&f.r).is_err());
        f.r.locations[1].target = f.r.containers[0].join("redirect");
        std::os::unix::fs::symlink(&f.r.repository, &f.r.locations[1].target).unwrap();
        assert!(preview(&f.r).is_err());
        assert!(validate_batch(&[f.r.clone(), f.r]).is_err());
    }
}
