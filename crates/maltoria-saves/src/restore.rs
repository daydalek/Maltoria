//! Explicit, per-game save restoration. Callers must validate the entire selected batch
//! before running a transaction for each game. Skipped/import-only locations never enter
//! the request. Approval, ownership, roots and process probes come from local state, not a pack.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::CString,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt, io::AsRawFd},
    path::{Component, Path, PathBuf},
};
use uuid::Uuid;
mod policy;
mod transaction;
pub(crate) use policy::check_host_target;
pub(crate) use transaction::check_capture;
pub use transaction::{
    RetainedPreparations, apply, pending_binding, pending_transactions, recover, retained_preparations,
    unverified_stage,
};
const MARKER: &str = ".maltoria-restore-pending";
const MAX_ITEMS: usize = 100_000;
const MAX_DEPTH: usize = 128;
fn err(s: impl ToString) -> io::Error {
    io::Error::other(s.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub id: Uuid,
    pub source: PathBuf,
    /// Source manifest UUID can differ from the local binding/journal UUID.
    pub source_id: Option<Uuid>,
    pub target: PathBuf,
    /// Positive local ownership evidence; never inferred from filenames or a foreign archive.
    pub owned_files: BTreeSet<PathBuf>,
    pub sensitive: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// Explicitly selected local installation, never the source manifest's
    /// asserted installation UUID unless positively rebound to this machine.
    pub game: Uuid,
    pub containers: Vec<PathBuf>,
    pub repository: PathBuf,
    pub allowed_roots: Vec<PathBuf>,
    pub locations: Vec<Location>,
    pub exact: bool,
}
#[derive(Clone, Debug, Default)]
pub struct Approval {
    pub confirmed: BTreeSet<Uuid>,
    pub sensitive: BTreeSet<Uuid>,
    pub remove: BTreeSet<(Uuid, PathBuf)>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Add,
    Replace,
    Keep,
    Remove,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub location: Uuid,
    pub path: PathBuf,
    pub kind: Kind,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Node {
    Dir,
    File { size: u64, sha256: String },
}
type Tree = BTreeMap<PathBuf, Node>;
type DirectoryIds = BTreeMap<PathBuf, (u64, u64)>;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    request: Request,
    changes: Vec<Change>,
    old: Vec<Tree>,
    new: Vec<Tree>,
    /// Bind user approval to the existing directory inodes, including the nearest existing parent.
    anchors: Vec<(PathBuf, u64, u64)>,
    directories: Vec<DirectoryIds>,
    binding: Option<crate::identity::Installation>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChangeCounts {
    pub add: usize,
    pub replace: usize,
    pub keep: usize,
    pub remove: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewReason {
    EmptyTarget,
    ReplacesExistingFiles,
    RemovesFiles,
    ExecutablePayload,
    CandidateMatch,
    BindingChanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinuationSafety {
    /// Purely additive (or no-op) restore into safely confined targets with
    /// zero file replacements, zero removals, no executable payloads, and
    /// unambiguous automatic identity match — safe to auto-apply without
    /// blocking launch.
    SafeAdditive,
    /// Requires explicit user review before applying.
    NeedsReview(ReviewReason),
}

impl Preview {
    /// Ownership edits may change Keep to Remove. Carry approvals only if the
    /// inspected trees, source, target identities and the binding still match.
    pub fn same_restore_inputs(&self, next: &Self) -> bool {
        let mut previous = self.request.clone();
        previous.exact = next.request.exact;
        for (a, b) in previous.locations.iter_mut().zip(&next.request.locations) {
            a.owned_files.clone_from(&b.owned_files);
        }
        previous == next.request && self.old == next.old && self.new == next.new
            && self.anchors == next.anchors && self.directories == next.directories
            && self.binding == next.binding
    }

    pub fn has_existing_files(&self) -> bool {
        self.old.iter().any(|tree| tree.values().any(|n| matches!(n, Node::File {..})))
    }
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }
    pub fn counts(&self) -> ChangeCounts {
        let mut out = ChangeCounts::default();
        for change in &self.changes {
            match change.kind {
                Kind::Add => out.add += 1,
                Kind::Replace => out.replace += 1,
                Kind::Keep => out.keep += 1,
                Kind::Remove => out.remove += 1,
            }
        }
        out
    }
    /// True when the preview writes only new files/directories (or makes no
    /// changes), preserving every existing local file untouched.
    pub fn is_purely_additive(&self) -> bool {
        let counts = self.counts();
        !self.request.locations.is_empty() && counts.replace == 0 && counts.remove == 0
    }
    /// Classify whether a cloud continuation restore is safe to auto-apply
    /// without blocking launch or requires interactive user review.
    pub fn classify_continuation(
        &self,
        snapshot: &crate::Snapshot,
        proposal: &crate::identity::presets::Prepared,
    ) -> ContinuationSafety {
        if self.request.locations.is_empty() {
            return ContinuationSafety::NeedsReview(ReviewReason::EmptyTarget);
        }
        if crate::identity::mapping::executable_payload(snapshot) {
            return ContinuationSafety::NeedsReview(ReviewReason::ExecutablePayload);
        }
        if proposal.candidate {
            return ContinuationSafety::NeedsReview(ReviewReason::CandidateMatch);
        }
        if proposal.review_binding {
            return ContinuationSafety::NeedsReview(ReviewReason::BindingChanged);
        }
        let counts = self.counts();
        if counts.remove > 0 {
            return ContinuationSafety::NeedsReview(ReviewReason::RemovesFiles);
        }
        if counts.replace > 0 {
            return ContinuationSafety::NeedsReview(ReviewReason::ReplacesExistingFiles);
        }
        ContinuationSafety::SafeAdditive
    }
    pub fn is_safe_additive_continuation(
        &self,
        snapshot: &crate::Snapshot,
        proposal: &crate::identity::presets::Prepared,
    ) -> bool {
        self.classify_continuation(snapshot, proposal) == ContinuationSafety::SafeAdditive
    }
    /// True only for an existing regular file not present in this snapshot.
    pub fn live_extra_file(&self, change: &Change) -> bool {
        self.request
            .locations
            .iter()
            .position(|l| l.id == change.location)
            .is_some_and(|i| {
                matches!(self.old[i].get(&change.path), Some(Node::File { .. }))
                    && !self.new[i].contains_key(&change.path)
            })
    }
}

/// Physical/portable containment for local bindings. Shared directory identities
/// catch aliases (including bind mounts of a known root) even when the paths
/// canonicalize differently. The suffix comparison also covers a missing leaf.
fn covers_with(a: &Path, b: &Path, identity: &impl Fn(&Path) -> Option<(u64, u64)>) -> bool {
    let fold = |p: &Path| PathBuf::from(crate::folded_path(&p.to_string_lossy()));
    if fold(b).starts_with(fold(a)) {
        return true;
    }
    let mut aliases = BTreeMap::<_, Vec<_>>::new();
    for x in a.ancestors() {
        if let Some(key) = identity(x) {
            // A repeatedly exposed mount may occur more than once in an
            // ancestry. Keep every suffix for the same filesystem identity.
            aliases
                .entry(key)
                .or_default()
                .push(fold(a.strip_prefix(x).unwrap()));
        }
    }
    for y in b.ancestors() {
        if let Some(key) = identity(y)
            && let Some(suffixes) = aliases.get(&key)
        {
            let suffix = fold(b.strip_prefix(y).unwrap());
            if suffixes.iter().any(|parent| suffix.starts_with(parent)) {
                return true;
            }
        }
    }
    false
}
fn overlaps_with(a: &Path, b: &Path, identity: &impl Fn(&Path) -> Option<(u64, u64)>) -> bool {
    covers_with(a, b, identity) || covers_with(b, a, identity)
}
fn dir_identity(p: &Path) -> Option<(u64, u64)> {
    let m = fs::metadata(p).ok()?;
    (m.is_dir() || m.is_file()).then(|| (m.dev(), m.ino()))
}
fn covers(a: &Path, b: &Path) -> bool {
    covers_with(a, b, &dir_identity)
}
pub fn targets_overlap(a: &Path, b: &Path) -> bool {
    overlaps_with(a, b, &dir_identity)
}

/// A bind of an arbitrary subdirectory may hide all the common ancestors
/// from the path walk, while still exposing the same underlying filesystem.
/// On Linux, refuse ambiguous same-device distinct (or unidentifiable) mounts
/// on write paths where overlap is not permitted. A normal external device
/// with a different device number is not ambiguous under this policy.
pub(crate) fn overlap_or_uncertain(a: &Path, b: &Path) -> bool {
    if targets_overlap(a, b) {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        ambiguous_mount_alias(mount_binding(a), mount_binding(b))
    }
    #[cfg(not(target_os = "linux"))]
    {
        // No independent mount IDs are available to this policy on macOS.
        false
    }
}

#[cfg(target_os = "linux")]
fn mount_binding(p: &Path) -> Option<(u64, Option<u64>)> {
    use std::os::unix::fs::OpenOptionsExt;

    if !p.is_absolute() {
        return None;
    }
    // Follow known aliases (we need their physical device), but fail closed
    // on unreadable bindings or dangling links. Missing leaves can use their
    // nearest extant directory, whose mount would contain any newly created leaf.
    for ancestor in p.ancestors() {
        match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH)
            .open(ancestor)
        {
            Ok(dir) => {
                return Some((dir.metadata().ok()?.dev(), crate::scan::mount_id(&dir).ok()));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::symlink_metadata(ancestor) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                _ => return None,
            },
            Err(_) => return None,
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn ambiguous_mount_alias(a: Option<(u64, Option<u64>)>, b: Option<(u64, Option<u64>)>) -> bool {
    match (a, b) {
        (Some((d1, _)), Some((d2, _))) if d1 != d2 => false,
        (Some((_, Some(m1))), Some((_, Some(m2)))) => m1 != m2,
        _ => true,
    }
}

#[cfg(test)]
mod overlap_tests {
    use super::{Path, overlaps_with};

    #[cfg(target_os = "linux")]
    #[test]
    fn disjoint_names_on_distinct_views_of_the_same_device_are_ambiguous() {
        use super::{ambiguous_mount_alias, mount_binding};
        assert!(ambiguous_mount_alias(
            Some((4, Some(11))),
            Some((4, Some(12)))
        ));
        assert!(ambiguous_mount_alias(Some((4, Some(11))), Some((4, None))));
        assert!(ambiguous_mount_alias(Some((4, Some(11))), None));
        assert!(!ambiguous_mount_alias(Some((4, Some(11))), Some((5, None))));
        assert!(!ambiguous_mount_alias(
            Some((4, Some(11))),
            Some((4, Some(11)))
        ));

        let dir = tempfile::tempdir().unwrap();
        let present = mount_binding(dir.path()).unwrap();
        assert!(present.1.is_some());
        assert_eq!(
            mount_binding(&dir.path().join("future/subdir")),
            Some(present)
        );
    }

    #[test]
    fn physical_ancestor_identity_is_independent_of_path_spelling() {
        // Directory metadata records for an alternate view of the same
        // volume, a repeated root, and an unrelated second volume. This
        // unit test does not change the host's mount namespace.
        let identity = |p: &Path| match p.to_str().unwrap() {
            "/original" | "/original/view" | "/alternate" => Some((4, 21)),
            "/different-volume" => Some((5, 21)),
            _ => None,
        };
        let protected = Path::new("/original/view/Save-Data");
        let nested = Path::new("/alternate/save-data/Backup");
        assert!(overlaps_with(protected, nested, &identity));
        assert!(overlaps_with(nested, protected, &identity));
        assert!(!overlaps_with(
            protected,
            Path::new("/alternate/other/Backup"),
            &identity,
        ));
        assert!(!overlaps_with(
            protected,
            Path::new("/different-volume/save-data/Backup"),
            &identity,
        ));
    }
}
/// Determine leases from the physical container containing a target AND from
/// explicitly registered shared folders. Imported metadata is never a source
/// of authority. A container need not have any pinned saves to own a target.
pub fn required_containers(
    registry: &crate::identity::Registry,
    game: Uuid,
    known: &[PathBuf],
    targets: &[PathBuf],
) -> io::Result<BTreeSet<PathBuf>> {
    let mut candidates = BTreeMap::<PathBuf, bool>::new();
    for c in known {
        candidates.entry(c.clone()).or_default();
    }
    for i in &registry.installations {
        let owner = i.id == game.to_string()
            || i.sets
                .iter()
                .flat_map(|s| &s.locations)
                .filter_map(|l| l.physical.as_deref())
                .any(|l| targets.iter().any(|t| targets_overlap(l, t)));
        if let Some(key) = &i.key {
            *candidates.entry(PathBuf::from(&key.container)).or_default() |= owner;
        } else if owner {
            return Err(err("restore target has an unbound owner"));
        }
    }
    let mut result = BTreeSet::new();
    for (c, owner) in candidates {
        clean(&c)?;
        // A fully missing, unrelated offline container cannot contain an
        // existing target. Resolve its existing prefix rather than guessing.
        let real = match fs::canonicalize(&c) {
            Ok(p) => p,
            Err(e) if !owner && e.kind() == io::ErrorKind::NotFound => {
                let mut prefix = c.as_path();
                while matches!(fs::symlink_metadata(prefix), Err(ref e) if e.kind() == io::ErrorKind::NotFound)
                {
                    prefix = prefix
                        .parent()
                        .ok_or_else(|| err("unknown container path"))?;
                }
                let candidate =
                    fs::canonicalize(prefix)?.join(c.strip_prefix(prefix).map_err(err)?);
                if targets.iter().any(|t| targets_overlap(&candidate, t)) {
                    return Err(err("restore target overlaps an offline container"));
                }
                continue;
            }
            Err(e) => return Err(e),
        };
        if owner || targets.iter().any(|t| targets_overlap(&real, t)) {
            canonical_existing(&real)?;
            result.insert(real);
        }
    }
    Ok(result)
}
use targets_overlap as overlaps;
fn clean(p: &Path) -> io::Result<()> {
    if !p.is_absolute()
        || p.components()
            .any(|c| !matches!(c, Component::RootDir | Component::Normal(_)))
    {
        return Err(err("expected an absolute local path without traversal"));
    }
    Ok(())
}
fn rel(p: &Path) -> io::Result<()> {
    if p.components().count() > MAX_DEPTH
        || p.components().any(|c| match c {
            Component::Normal(n) => n
                .to_str()
                .is_none_or(|s| s.starts_with(".maltoria-restore-")),
            _ => true,
        })
    {
        return Err(err("unsafe relative path"));
    }
    Ok(())
}
fn canonical_existing(p: &Path) -> io::Result<()> {
    clean(p)?;
    if fs::canonicalize(p)? != p || !fs::metadata(p)?.is_dir() {
        return Err(err("expected a canonical directory"));
    }
    Ok(())
}
/// Reject symlinks even when the leaf does not yet exist. The user may deliberately
/// select the canonical destination as a new sensitive location, never follow a link.
fn nearest(p: &Path) -> io::Result<PathBuf> {
    clean(p)?;
    let mut cur = PathBuf::from("/");
    for c in p.components().skip(1) {
        let next = cur.join(c);
        match fs::symlink_metadata(&next) {
            Ok(m) if m.is_dir() => cur = next,
            Ok(m) if next == p && m.is_file() => break,
            Ok(_) => return Err(err("non-directory or redirected restore target")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(e),
        }
    }
    Ok(cur)
}
fn check_target(r: &Request, p: &Path) -> io::Result<()> {
    clean(p)?;
    check_host_target(p)?;
    if p.components().count() < 4
        || overlaps(p, &r.repository)
        || r.containers.iter().any(|c| {
            if covers(p, c) {
                return true;
            }
            // Conservative folded component comparison, with inode matching
            // for physical aliases not textually below the container.
            let under = p
                .ancestors()
                .find(|a| covers(c, a) && covers(a, c))
                .and_then(|root| p.strip_prefix(root).ok());
            let Some(under) = under else {
                return false;
            };
            let k = crate::folded_path(&under.to_string_lossy());
            [
                "drive_c",
                "dosdevices",
                "drive_c/users",
                "drive_c/program files",
                "drive_c/program files (x86)",
            ]
            .contains(&k.as_str())
                || k == "drive_c/windows"
                || k.starts_with("drive_c/windows/")
                || k.starts_with("dosdevices/")
                || (k.starts_with("drive_c/users/")
                    && (k.split('/').count() == 3
                        || [
                            "documents",
                            "desktop",
                            "appdata",
                            "saved games",
                            "appdata/roaming",
                            "appdata/local",
                            "appdata/locallow",
                        ]
                        .contains(&k.split('/').skip(3).collect::<Vec<_>>().join("/").as_str())))
        })
        || !r.allowed_roots.iter().any(|a| p.starts_with(a) && p != a)
        || p.components()
            .any(|c| c.as_os_str().as_bytes().starts_with(b".maltoria-restore-"))
    {
        return Err(err(
            "target outside approved narrow roots or protected path",
        ));
    }
    nearest(p)?;
    Ok(())
}
fn check_request(r: &Request, check_sources: bool) -> io::Result<()> {
    canonical_existing(&r.repository)?;
    if r.locations.len() > crate::MAX_LOCATIONS {
        return Err(err("too many restore locations"));
    }
    if r.containers.is_empty() || r.allowed_roots.is_empty() || r.locations.is_empty() {
        return Err(err("no approved scope"));
    }
    for p in r.containers.iter().chain(&r.allowed_roots) {
        canonical_existing(p)?;
    }
    let mut ids = BTreeSet::new();
    for (i, l) in r.locations.iter().enumerate() {
        check_target(r, &l.target)?;
        if !ids.insert(l.id)
            || r.locations[..i]
                .iter()
                .any(|o| overlaps(&l.target, &o.target))
        {
            return Err(err("duplicate or overlapping restore targets"));
        }
        if check_sources {
            if !manifest_source(r, l) {
                canonical_existing(&l.source)?;
            }
            if r.locations.iter().any(|o| overlaps(&l.source, &o.target)) {
                return Err(err("target overlaps snapshot source"));
            }
        }
        for owned in &l.owned_files {
            rel(owned)?;
            if owned.as_os_str().is_empty() {
                return Err(err("invalid owned file"));
            }
        }
    }
    Ok(())
}
fn require_exclusive_targets(registry: &crate::identity::Registry, r: &Request) -> io::Result<()> {
    let paths: Vec<_> = r.locations.iter().map(|l| l.target.clone()).collect();
    let requested = r.game.to_string();
    let owner = registry
        .installations
        .iter()
        .find(|i| i.id == requested && i.key.is_some())
        .map_or("", |i| i.id.as_str());
    crate::identity::reject_foreign_locations(registry, owner, &paths)
}
pub fn validate_batch(requests: &[Request]) -> io::Result<()> {
    let mut paths = Vec::<&Path>::new();
    let mut games = BTreeSet::new();
    let mut registries = BTreeMap::new();
    for r in requests {
        check_request(r, true)?;
        let registry = match registries.entry(&r.repository) {
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(crate::identity::Registry::read(&r.repository)?)
            }
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
        };
        require_exclusive_targets(registry, r)?;
        if !games.insert(r.game) {
            return Err(err("duplicate game transaction"));
        }
        for l in &r.locations {
            if paths.iter().any(|p| overlaps(p, &l.target)) {
                return Err(err("overlapping batch targets"));
            }
            paths.push(&l.target);
        }
    }
    Ok(())
}
fn descriptor(p: &Path) -> io::Result<CString> {
    CString::new(p.as_os_str().as_bytes()).map_err(err)
}
fn fingerprint(mut f: File) -> io::Result<Node> {
    let meta = f.metadata()?;
    if !meta.is_file() {
        return Err(err("special file"));
    }
    let mut hash = Sha256::new();
    let size = io::copy(&mut f, &mut hash)?;
    if size != meta.len() || f.metadata()?.len() != size {
        return Err(err("file changed while hashing"));
    }
    Ok(Node::File {
        size,
        sha256: format!("{:x}", hash.finalize()),
    })
}
fn scan(base: &Path) -> io::Result<Tree> {
    inventory(base, false).map(|(tree, _)| tree)
}
fn inventory(base: &Path, single_file: bool) -> io::Result<(Tree, DirectoryIds)> {
    let mut tree = Tree::new();
    let mut dirs = DirectoryIds::new();
    nearest(base)?;
    let root = match anchored_open(base) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((tree, dirs)),
        Err(e) => return Err(e),
    };
    let meta = root.metadata()?;
    if !(if single_file { meta.is_file() } else { meta.is_dir() }) {
        return Err(err("file/directory type conflict or multiply linked file"));
    }
    let mount = crate::scan::mount_id(&root)?;
    fn walk(
        f: File,
        k: &Path,
        mount: u64,
        tree: &mut Tree,
        dirs: &mut DirectoryIds,
    ) -> io::Result<()> {
        rel(k)?;
        if tree.len() >= MAX_ITEMS {
            return Err(err("restore item limit exceeded"));
        }
        if crate::scan::mount_id(&f)? != mount {
            return Err(err("nested mount is not an approved save folder"));
        }
        let m = f.metadata()?;
        if m.is_dir() {
            dirs.insert(k.into(), (m.dev(), m.ino()));
            tree.insert(k.into(), Node::Dir);
            for name in crate::scan::names_native(&f, MAX_ITEMS - tree.len())? {
                let child = crate::scan::openat(&f, &name, libc::O_RDONLY)?;
                walk(child, &k.join(name), mount, tree, dirs)?;
            }
        } else {
            tree.insert(k.into(), fingerprint(f)?);
        }
        Ok(())
    }
    walk(root, Path::new(""), mount, &mut tree, &mut dirs)?;
    Ok((tree, dirs))
}
/// Open every ancestor with O_NOFOLLOW. Mutations below use *at on the pinned
/// parent directory, not a second path resolution following an attacker-changed link.
fn open_dir(p: &Path) -> io::Result<File> {
    use std::os::fd::FromRawFd;
    clean(p)?;
    let mut dir = File::open("/")?;
    for c in p.components().skip(1) {
        let name = descriptor(Path::new(c.as_os_str()))?;
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        dir = unsafe { File::from_raw_fd(fd) };
    }
    Ok(dir)
}
fn parent_name(p: &Path) -> io::Result<(File, CString)> {
    Ok((
        open_dir(p.parent().ok_or_else(|| err("no parent"))?)?,
        descriptor(Path::new(p.file_name().ok_or_else(|| err("no filename"))?))?,
    ))
}
fn anchored_open(p: &Path) -> io::Result<File> {
    use std::os::fd::FromRawFd;
    let (d, n) = parent_name(p)?;
    let fd = unsafe {
        libc::openat(
            d.as_raw_fd(),
            n.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn manifest_source(r: &Request, l: &Location) -> bool {
    l.source.parent() == Some(r.repository.join("snapshots").as_path())
        && l.source.extension().is_some_and(|x| x == "json")
}
/// A location's source may be a canonical materialized tree, or the repository's
/// snapshots/<uuid>.json manifest. The latter previews and verifies without ever
/// materializing files or creating a temporary directory.
fn desired(r: &Request, l: &Location) -> io::Result<Tree> {
    if !manifest_source(r, l) {
        return scan(&l.source);
    }
    let s: crate::Snapshot = crate::load(&l.source)?;
    s.validate()?;
    if l.source.file_stem().and_then(|x| x.to_str()) != Some(s.id.as_str()) {
        return Err(err("snapshot identity mismatch"));
    }
    let mut t = Tree::new();
    let location_id = l.source_id.unwrap_or(l.id).to_string();
    for e in s
        .entries
        .into_iter()
        .filter(|e| e.location_id == location_id)
    {
        if t.len() >= MAX_ITEMS {
            return Err(err("restore item limit exceeded"));
        }
        let path = PathBuf::from(e.path);
        rel(&path)?;
        let n = if let Some(h) = e.object {
            let n = Node::File {
                size: e.size,
                sha256: h.clone(),
            };
            if fingerprint(anchored_open(
                &r.repository.join("objects").join(&h[..2]).join(&h),
            )?)? != n
            {
                return Err(err("corrupt restore object"));
            }
            n
        } else {
            Node::Dir
        };
        t.insert(path, n);
    }
    Ok(t)
}
fn payload(r: &Request, l: &Location, k: &Path, node: Option<&Node>) -> io::Result<PathBuf> {
    if manifest_source(r, l)
        && let Some(Node::File { sha256, .. }) = node
    {
        return Ok(r.repository.join("objects").join(&sha256[..2]).join(sha256));
    }
    if !manifest_source(r,l) && node.is_some_and(|n| matches!(n,Node::File{..})) {
        use unicode_normalization::UnicodeNormalization;
        let mut p=l.source.clone();
        for component in k.components() {
            let name=component.as_os_str().to_str().ok_or_else(||err("invalid source name"))?;
            if !p.join(name).try_exists()? {
                let names=crate::scan::names_native(&open_dir(&p)?, MAX_ITEMS)?;
                let mut matching=names.iter().filter(|s|s.nfc().eq(name.nfc()));
                let unique=matching.next().ok_or_else(||err("source entry disappeared"))?;
                if matching.next().is_some() { return Err(err("ambiguous source name")); }
                p.push(unique);
            } else { p.push(name); }
        }
        return Ok(p);
    }
    Ok(crate::entry_path(&l.source,k))
}
fn verify_anchors(anchors: &[(PathBuf, u64, u64)]) -> io::Result<()> {
    for (p, dev, ino) in anchors {
        let m = open_dir(p)?.metadata()?;
        if (m.dev(), m.ino()) != (*dev, *ino) {
            return Err(err("restore directory was replaced; review required"));
        }
    }
    Ok(())
}
pub fn preview(r: &Request) -> io::Result<Preview> {
    preview_bounded(r, MAX_ITEMS)
}
fn preview_bounded(r: &Request, item_limit: usize) -> io::Result<Preview> {
    preview_inner(r,item_limit,crate::identity::Registry::read(&r.repository)?)
}
/// Read-only preview using a local, not-yet-published binding plan. The
/// actual apply always reopens the on-disk registry under its lock.
pub fn preview_for_binding(r:&Request,plan:&crate::identity::presets::Prepared)->io::Result<Preview>{
    if plan.game.install_id!=r.game.to_string() || r.locations.len()!=plan.locations.len()
        || !r.locations.iter().all(|l|plan.locations.iter().any(|m|m.physical==l.target && m.local.id==l.id.to_string()
            && l.source_id.is_some_and(|id|id.to_string()==m.source.id))) {
        return Err(err("review does not match local binding plan"));
    }
    preview_inner(r,MAX_ITEMS,plan.projected(&r.repository)?)
}
fn preview_inner(r:&Request,item_limit:usize,registry:crate::identity::Registry)->io::Result<Preview>{
    check_request(r,true)?;
    // Stop before enumerating another game's live files, even when that game
    // is not running (or both installations use the same bottle).
    require_exclusive_targets(&registry, r)?;
    let mut v = Preview {
        request: r.clone(),
        changes: vec![],
        old: vec![],
        new: vec![],
        anchors: vec![],
        directories: vec![],
        binding: registry
            .installations
            .into_iter()
            .find(|i| i.id == r.game.to_string()),
    };
    for l in &r.locations {
        let nearest = nearest(&l.target)?;
        // Only the selected leaf may be created. Missing intermediate directories
        // require a separately reviewed target; never invent unjournaled ancestors.
        if !r.allowed_roots.iter().any(|root| nearest.starts_with(root))
            || l.target.strip_prefix(&nearest).map_or(true, |tail| tail.components().count() > MAX_DEPTH)
        {
            return Err(err("missing parent is outside the approved restore root"));
        }
        let m = open_dir(&nearest)?.metadata()?;
        v.anchors.push((nearest, m.dev(), m.ino()));
        let new = desired(r, l)?;
        // Check the opened descriptor before enumerating anything. A directory
        // that replaced a pinned file is never a broader restore target.
        let (old, dirs) = inventory(&l.target, matches!(new.get(Path::new("")), Some(Node::File { .. })))?;
        v.directories.push(dirs);
        if new.is_empty() {
            return Err(err("missing snapshot source"));
        }
        let new = align_spelling(&old, new)?;
        let keys: BTreeSet<_> = old.keys().chain(new.keys()).cloned().collect();
        let mut retained = 0;
        for path in keys {
            let kind = match (old.get(&path), new.get(&path)) {
                (Some(a), Some(b)) if a == b => Kind::Keep,
                (Some(Node::File { .. }), Some(Node::File { .. })) => Kind::Replace,
                (Some(_), Some(_)) => return Err(err("file/directory type conflict")),
                (Some(Node::File { .. }), None) if r.exact && l.owned_files.contains(&path) => {
                    Kind::Remove
                }
                (Some(_), None) => Kind::Keep,
                (None, Some(_)) => Kind::Add,
                _ => unreachable!(),
            };
            if matches!(kind,Kind::Replace|Kind::Remove) && matches!(old.get(&path),Some(Node::File{..}))
                && anchored_open(&crate::entry_path(&l.target,&path))?.metadata()?.nlink()!=1 {
                return Err(err("cannot overwrite a shared hard-linked save file; choose an independent destination"));
            }
            if kind != Kind::Keep && !path.to_str().is_some_and(crate::portable_relative) {
                return Err(err(
                    "changed file cannot be represented in a portable safety snapshot",
                ));
            }
            if kind != Kind::Remove {
                retained += 1;
                check_inventory_size(retained, item_limit)?;
            }
            v.changes.push(Change {
                location: l.id,
                path,
                kind,
            });
        }
        v.old.push(old);
        v.new.push(new);
    }
    transaction::preflight_journal(r, &v)?;
    Ok(v)
}
fn align_spelling(old: &Tree, wanted: Tree) -> io::Result<Tree> {
    use unicode_normalization::UnicodeNormalization;
    let mut existing = BTreeMap::new();
    for k in old.keys() {
        let text = k.to_str().ok_or_else(|| err("non-UTF-8 name in restore target"))?;
        if existing.insert(crate::folded_path(text), k).is_some() {
            return Err(crate::FilenameIssue::Ambiguous(text.into()).into());
        }
    }
    let mut mapped = BTreeMap::<PathBuf,PathBuf>::new();
    let mut result = Tree::new();
    for (k,node) in wanted {
        let text=k.to_str().ok_or_else(||err("invalid source filename"))?;
        let key=if let Some(local)=existing.get(&crate::folded_path(text)) {
            if local.to_str().unwrap().nfc().ne(text.nfc()) {
                return Err(crate::FilenameIssue::Ambiguous(text.into()).into());
            }
            (*local).clone()
        } else if k.as_os_str().is_empty() { k.clone() }
        else { mapped.get(k.parent().unwrap()).ok_or_else(||err("missing source parent"))?.join(k.file_name().unwrap()) };
        mapped.insert(k,key.clone());
        if result.insert(key,node).is_some() { return Err(err("colliding save filenames")); }
    }
    Ok(result)
}

fn check_inventory_size(count: usize, limit: usize) -> io::Result<()> {
    if count > limit {
        Err(err("merged restore inventory exceeds recovery limit"))
    } else {
        Ok(())
    }
}
