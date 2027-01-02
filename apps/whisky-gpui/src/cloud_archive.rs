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
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub(crate) mod download_retry;
pub(crate) mod google_drive;
pub(crate) mod onedrive;
pub(crate) mod ownership;
pub(crate) mod space_budget;
pub(crate) mod queue;

const CHUNK: u64 = 4 * 1024 * 1024;
const MAX_PARTS: usize = 128;
const MAX_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024 * 1024;
pub(crate) const PART_CONCURRENCY: usize = 3;

#[derive(Debug)]
pub(crate) struct DownloadIssue {
    pub phase: queue::Phase,
    /// Transfer may auto-retry this source failure. UI phase stays separate.
    pub retryable: bool,
    /// Precise in-process cooldown. The persisted phase stamp is rounded up.
    pub retry_not_before: Option<SystemTime>,
}

impl std::fmt::Display for DownloadIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("archive download failed")
    }
}
impl std::error::Error for DownloadIssue {}

pub(crate) fn download_issue(phase: queue::Phase) -> io::Error {
    io::Error::other(DownloadIssue {
        phase,
        retryable: false,
        retry_not_before: None,
    })
}

fn download_issue_retry(phase: queue::Phase) -> io::Error {
    download_issue_retry_at(phase, None)
}

fn download_issue_retry_at(phase: queue::Phase, retry_not_before: Option<SystemTime>) -> io::Error {
    io::Error::other(DownloadIssue {
        phase,
        retryable: true,
        retry_not_before,
    })
}

pub(crate) fn download_issue_phase(error: &io::Error) -> Option<queue::Phase> {
    error
        .get_ref()?
        .downcast_ref::<DownloadIssue>()
        .map(|issue| issue.phase)
}

pub(crate) fn download_issue_retryable(error: &io::Error) -> bool {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<DownloadIssue>())
        .is_some_and(|issue| issue.retryable)
}

pub(crate) fn download_issue_deadline(error: &io::Error) -> Option<SystemTime> {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<DownloadIssue>())
        .and_then(|issue| issue.retry_not_before)
}

/// Round a wall-clock instant up to the next whole second so a persisted
/// cooldown cannot expire before the precise in-process deadline.
pub(crate) fn unix_secs_ceil(time: SystemTime) -> u64 {
    let elapsed = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    elapsed
        .as_secs()
        .saturating_add(u64::from(elapsed.subsec_nanos() > 0))
}

pub(crate) fn provider_http_error(status: u16, retry_after: Option<u64>) -> Option<io::Error> {
    provider_http_error_at(status, retry_after, SystemTime::now())
}

pub(crate) fn provider_http_error_at(
    status: u16,
    retry_after: Option<u64>,
    now: SystemTime,
) -> Option<io::Error> {
    use queue::{DownloadFailure as Failure, Phase};
    match status {
        404 | 410 => Some(download_issue(Phase::SourceChanged)),
        429 | 503 if status == 429 || retry_after.is_some() => {
            // Keep the precise deadline for in-process waits. Persist a
            // ceiling stamp so UI / job wakeup cannot retry early.
            let delay = retry_after
                .filter(|delay| *delay != u64::MAX)
                .unwrap_or(30);
            // Overflow must not collapse to `now` (zero wait / immediate retry).
            let deadline = now.checked_add(Duration::from_secs(delay));
            let persisted = deadline.map_or_else(
                || unix_secs_ceil(now).saturating_add(delay),
                unix_secs_ceil,
            );
            Some(download_issue_retry_at(
                Phase::DownloadFailed(Failure::RateLimited {
                    retry_after: persisted,
                }),
                deadline,
            ))
        }
        408 => Some(download_issue_retry(Phase::DownloadFailed(
            Failure::Connection,
        ))),
        500 | 502 | 503 | 504 => Some(download_issue_retry(Phase::DownloadFailed(
            Failure::Provider,
        ))),
        500..=599 => Some(download_issue(Phase::DownloadFailed(Failure::Provider))),
        _ => None,
    }
}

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
    /// Non-secret digest of the provider-attested parent of a selected file.
    /// Never a folder access grant or a request URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_key: Option<String>,
}

impl RemoteObject {
    /// Keep the provider's exact name for review, grouping and reauthorization.
    /// Only private files use a spelling compatible with the external installer.
    pub(crate) fn cache_name(&self) -> std::borrow::Cow<'_, str> {
        if self.provider == Provider::GoogleDrive && self.name.contains(['<', '>']) {
            self.name.replace('<', "＜").replace('>', "＞").into()
        } else {
            self.name.as_str().into()
        }
    }
}

pub(crate) trait ArchiveSource: Send + Sync {
    fn refresh(&self, object: &RemoteObject) -> io::Result<RemoteObject>;
    fn read_range(&self, object: &RemoteObject, range: Range<u64>) -> io::Result<Vec<u8>>;
}
pub(super) fn opaque(s: &str) -> bool {
    !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control)
}
pub(super) fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub(super) fn checked_range_len(range: &Range<u64>, length: u64) -> Option<usize> {
    let count = range.end.checked_sub(range.start)?;
    (count > 0 && count <= CHUNK && range.end <= length)
        .then(|| usize::try_from(count).ok())
        .flatten()
}
fn validate_range_response(
    status: u16,
    content_range: Option<&str>,
    body_len: usize,
    range: &Range<u64>,
    total: u64,
    allow_full_200: bool,
) -> io::Result<()> {
    let expected = format!("bytes {}-{}/{total}", range.start, range.end - 1);
    let extent_ok = match status {
        206 => content_range == Some(expected.as_str()),
        200 if allow_full_200 => {
            range.start == 0 && range.end == total && content_range.is_none()
        }
        _ => false,
    };
    let expected_len = range.end - range.start;
    if !extent_ok || body_len as u64 > expected_len {
        return Err(invalid("archive response does not match the requested range"));
    }
    // A stream can close cleanly without Content-Length. Only retry a
    // short body when the response identifies the exact requested extent.
    if (body_len as u64) < expected_len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}
fn remote_leaf(s: &str) -> bool {
    s.len() <= 200
        && !s.starts_with('.')
        && !s.ends_with([' ', '.'])
        && !s.contains(['/', '\\', ':', '*', '?', '"', '|'])
        && !s.chars().any(char::is_control)
        && matches!(
            Path::new(s).components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        )
}
pub(crate) fn same_version(a: &RemoteObject, b: &RemoteObject) -> bool {
    a.provider == b.provider
        && a.account == b.account
        && a.drive == b.drive
        && a.item == b.item
        && a.revision == b.revision
        && a.length == b.length
        && a.sha256 == b.sha256
        && a.quick_xor == b.quick_xor
        // The previously pinned side determines whether a parent was part
        // of its identity. Old ordinary one-file bindings remain reusable.
        && a.parent_key.as_ref().is_none_or(|p|b.parent_key.as_ref()==Some(p))
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    id: Uuid,
    objects: Vec<RemoteObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preferred_group: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    selected_groups: Vec<usize>,
    /// True when the user explicitly selected Google Drive multi-part files
    /// from a shared view where Drive omitted `parents` metadata for all parts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unverified_shared_parent: bool,
}
impl Binding {
    pub(crate) fn new(objects: Vec<RemoteObject>) -> io::Result<Self> {
        let b = Self {
            id: Uuid::new_v4(),
            objects,
            preferred_group: None,
            selected_groups: Vec::new(),
            unverified_shared_parent: false,
        };
        b.verify()?;
        Ok(b)
    }
    pub(crate) fn same_id(&self, other:&Self)->bool {self.id==other.id}
    pub(crate) fn cache_id(&self) -> Uuid { self.id }
    pub(crate) fn objects(&self) -> &[RemoteObject] {
        &self.objects
    }
    pub(crate) fn provider(&self) -> Provider {
        self.objects[0].provider
    }
    pub(crate) fn unverified_shared_parent(&self) -> bool {
        self.unverified_shared_parent
    }
    pub(crate) fn group_allows_download(&self, group: &ArchiveGroup) -> bool {
        has_proven_parent(&self.objects, group)
            || (self.unverified_shared_parent
                && is_unverified_google_shared_group(&self.objects, group))
    }
    pub(crate) fn confirm_unverified_shared_parent(mut self) -> io::Result<Self> {
        let groups = archive_entries(self.objects.iter().map(|o| o.name.as_str()))?.groups;
        let has_shared = groups
            .iter()
            .any(|g| is_unverified_google_shared_group(&self.objects, g));
        let has_conflicting = groups.iter().any(|g| {
            !has_proven_parent(&self.objects, g)
                && !is_unverified_google_shared_group(&self.objects, g)
        });
        if !has_shared || has_conflicting {
            return Err(incomplete_volumes());
        }
        self.unverified_shared_parent = true;
        self.verify()?;
        Ok(self)
    }
    pub(crate) fn groups(&self)->io::Result<Vec<ArchiveGroup>>{
        let mut groups = archive_entries(self.objects.iter().map(|o|o.name.as_str()))?.groups;
        for group in &mut groups {
            group.unverified_shared_parent =
                is_unverified_google_shared_group(&self.objects, group);
        }
        Ok(groups)
    }
    pub(crate) fn group_entry(&self,chosen:Option<usize>)->io::Result<usize>{
        let groups=self.groups()?;
        let group=match (groups.as_slice(),chosen) {
            ([only],None)=>Some(only),
            (_,Some(entry))=>groups.iter().find(|g|g.entry==entry),
            _=>None,
        }.ok_or_else(||io::Error::new(io::ErrorKind::InvalidInput,"choose one archive group"))?;
        if !self.group_allows_download(group){return Err(incomplete_volumes());}
        Ok(group.entry)
    }
    pub(crate) fn preferred_group(&self) -> Option<usize> {
        self.preferred_group
    }
    pub(crate) fn selected_groups(&self) -> Vec<usize> {
        if !self.selected_groups.is_empty() {
            self.selected_groups.clone()
        } else if let Some(p) = self.preferred_group {
            vec![p]
        } else if let Ok(only) = self.group_entry(None) {
            vec![only]
        } else {
            Vec::new()
        }
    }
    pub(crate) fn with_selected_groups(mut self, entries: Vec<usize>, primary: usize) -> io::Result<Self> {
        let mut deduped = Vec::new();
        for e in entries {
            let validated = self.group_entry(Some(e))?;
            if !deduped.contains(&validated) {
                deduped.push(validated);
            }
        }
        if deduped.is_empty() || !deduped.contains(&primary) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "choose one archive group"));
        }
        self.preferred_group = Some(primary);
        self.selected_groups = if deduped.len() > 1 { deduped } else { Vec::new() };
        Ok(self)
    }
    pub(crate) fn with_preferred_group(mut self, entry: usize) -> io::Result<Self> {
        self.preferred_group = Some(self.group_entry(Some(entry))?);
        self.selected_groups.clear();
        Ok(self)
    }
    /// Rewrites legacy member indices (from before `_partN.rar` volumes were
    /// grouped together) to their enclosing group's canonical entry index.
    pub(crate) fn normalize_legacy_group_selection(&mut self) {
        let Ok(groups) = self.groups() else {
            return;
        };
        let resolve = |idx: usize| -> usize {
            if groups.iter().any(|g| g.entry == idx) {
                idx
            } else {
                groups
                    .iter()
                    .find(|g| g.members.contains(&idx))
                    .map_or(idx, |g| g.entry)
            }
        };
        if let Some(entry) = self.preferred_group {
            self.preferred_group = Some(resolve(entry));
        }
        // Legacy split archives may predate provider parent identities. Keep
        // the objects visible for rebinding, without granting download access.
        if self.preferred_group.into_iter().chain(self.selected_groups.iter().copied())
            .any(|i| groups.iter().any(|g| g.entry == resolve(i) && !self.group_allows_download(g)))
        {
            self.preferred_group = None;
            self.selected_groups.clear();
            return;
        }
        if !self.selected_groups.is_empty() {
            let mut normalized = Vec::with_capacity(self.selected_groups.len());
            for &entry in &self.selected_groups {
                let resolved = resolve(entry);
                if !normalized.contains(&resolved) {
                    normalized.push(resolved);
                }
            }
            if normalized.len() <= 1 {
                self.selected_groups.clear();
            } else {
                self.selected_groups = normalized;
            }
        }
    }
    pub(crate) fn selected_objects(&self,entry:Option<usize>)->io::Result<Vec<RemoteObject>>{
        let slots=self.selected_slots(self.group_entry(entry)?)?;
        Ok(slots.into_iter().map(|i|self.objects[i].clone()).collect())
    }
    fn selected_slots(&self,entry:usize)->io::Result<Vec<usize>>{
        self.group_entry(Some(entry))?;
        let groups=self.groups()?;
        let mut slots=if !self.selected_groups.is_empty() && self.selected_groups.contains(&entry) {
            let mut merged=Vec::new();
            for &g_entry in &self.selected_groups {
                let group=groups.iter().find(|g|g.entry==g_entry)
                    .ok_or_else(||invalid("archive group is no longer bound"))?;
                merged.extend_from_slice(&group.members);
            }
            merged
        } else {
            groups.into_iter().find(|g|g.entry==entry)
                .ok_or_else(||invalid("archive group is no longer bound"))?.members
        };
        slots.sort_unstable();
        slots.dedup();
        Ok(slots)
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
        let mut length = 0u64;
        for item in &self.objects {
            if item.provider != first.provider
                || item.account != first.account
                || item.drive != first.drive
                || !opaque(&item.account)
                || !opaque(&item.drive)
                || !opaque(&item.item)
                || !opaque(&item.revision)
                || !remote_leaf(&item.name)
                || item.length == 0
                || !items.insert(&item.item)
                || item.sha256.as_ref().is_some_and(|hash| !digest(hash))
                || item.parent_key.as_ref().is_some_and(|key| !digest(key))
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
        let original = archive_entries(self.objects.iter().map(|o| o.name.as_str()))?.groups;
        // Reject aliases that collide or silently combine independent sets.
        if self.objects.iter().any(|item| item.name.contains(['<', '>'])) {
            let local = self.objects.iter().map(RemoteObject::cache_name).collect::<Vec<_>>();
            // Fullwidth brackets expand in UTF-8. Apply the installer's local
            // component limit here, not the provider name limit a second time.
            let mapped = plan_archive_groups(
                local.iter().map(|name| name.as_ref()),
                maltoria_saves::safe_component,
            )?;
            if !mapped.unavailable.is_empty() || mapped.groups != original {
                return Err(incomplete_volumes());
            }
        }
        if let Some(entry) = self.preferred_group {
            self.group_entry(Some(entry))?;
        }
        if !self.selected_groups.is_empty() {
            let mut seen_groups = BTreeSet::new();
            for &entry in &self.selected_groups {
                self.group_entry(Some(entry))?;
                if !seen_groups.insert(entry) {
                    return Err(invalid("duplicate selected archive group"));
                }
            }
            if !self.preferred_group.is_some_and(|p| self.selected_groups.contains(&p)) {
                return Err(invalid("preferred archive group not in selected groups"));
            }
        }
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
        let Some(mut b): Option<Binding> = read_json(&path, 1024 * 1024)? else {
            return Ok(None);
        };
        b.normalize_legacy_group_selection();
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
pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path, max: u64) -> io::Result<Option<T>> {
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
pub(crate) fn atomic_json(path: &Path, data: &(impl Serialize + ?Sized)) -> io::Result<()> {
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
    let result = (|| {
        f.write_all(&payload)?;
        f.sync_all()?;
        if let Ok(meta) = fs::symlink_metadata(path)
            && !meta.is_file()
        {
            return Err(invalid("refusing to replace unexpected archive manifest"));
        }
        fs::rename(&temp, path)?;
        File::open(parent)?.sync_all()
    })();
    if result.is_err() && let Ok(expected) = f.metadata()
        && fs::symlink_metadata(&temp).is_ok_and(|m| same_node(&expected, &m))
    {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Only exact, locally-derived job keys can address the no-authority workspace marker.
type ExtractionBookmark = maltoria_saves::archive_install::external::Bookmark;

pub(crate) fn extraction_history(root: &Path, key: &str) -> io::Result<Vec<ExtractionBookmark>> {
    if !digest(key) { return Err(invalid("invalid external workspace key")); }
    dir_safe(root)?;
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum History { Previous(ExtractionBookmark), All(Vec<ExtractionBookmark>) }
    match read_json(&root.join(format!("extract-state-{key}.json")), 8 << 20)? {
        None => Ok(Vec::new()),
        Some(History::Previous(mark)) => Ok(vec![mark]),
        Some(History::All(marks)) if marks.len() <= 64 => Ok(marks),
        _ => Err(invalid("too many external workspaces")),
    }
}
pub(crate) fn read_extraction(root:&Path,key:&str)->io::Result<Option<ExtractionBookmark>> {
    Ok(extraction_history(root,key)?.pop())
}
pub(crate) fn remember_extraction(root:&Path,key:&str,space:&maltoria_saves::archive_install::external::Workspace)->io::Result<()> {
    let mut history = extraction_history(root,key)?;
    if history.len() >= 64 { return Err(invalid("too many external workspaces")); }
    history.push(space.bookmark()?);
    atomic_json(&root.join(format!("extract-state-{key}.json")), &history)
}

// Remove only the exact private locator after all copies have been checked.
// The caller holds both the job and the cache leases.
pub(crate) fn forget_extractions(root:&Path,key:&str) -> io::Result<()> {
    if !digest(key) { return Err(invalid("invalid external workspace key")); }
    dir_safe(root)?;
    let path = root.join(format!("extract-state-{key}.json"));
    let _held = regular(&path)?;
    fs::remove_file(path)?;
    File::open(root)?.sync_all()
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ArchiveFormat { Zip, SevenZip, Rar }

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ArchiveGroup {
    /// Exact index in the original pinned manifest, not an extraction order.
    pub(crate) entry: usize,
    /// Volume order for review. The transfer keeps manifest index/offset identities.
    pub(crate) members: Vec<usize>,
    pub(crate) format: ArchiveFormat,
    split: bool,
    /// True when this multi-part Google Drive group lacked `parents` metadata
    /// (common in "Shared with me" / Shared Drives) and requires explicit user
    /// confirmation in `review_binding`.
    pub(crate) unverified_shared_parent: bool,
}
impl ArchiveGroup {
    pub(crate) fn external_required(&self)->bool {
        self.format != ArchiveFormat::Zip || self.split
    }
}

#[derive(Debug)]
pub(crate) struct ArchiveEntries {
    #[cfg(test)]
    pub indices: Vec<usize>,
    pub external_required: bool,
    pub(crate) groups: Vec<ArchiveGroup>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Family { Bytes, SplitZip, SplitRar(char), OldRar }

#[derive(Default)]
struct GroupParts {
    parts: BTreeMap<u32, (usize,usize)>,
    ambiguous: bool,
}

fn decimal(s: &str) -> Option<u32> {
    (!s.is_empty() && s.len() <= 5 && s.bytes().all(|c| c.is_ascii_digit()))
        .then(|| s.parse().ok()).flatten()
}
fn format(ext:&str)->Option<ArchiveFormat>{
    match ext {"zip"=>Some(ArchiveFormat::Zip),"7z"=>Some(ArchiveFormat::SevenZip),
        "rar"=>Some(ArchiveFormat::Rar),_=>None}
}

#[derive(Debug)]
struct IncompleteVolumes;
impl std::fmt::Display for IncompleteVolumes {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        f.write_str("archive volume sequence is missing or ambiguous")
    }
}
impl std::error::Error for IncompleteVolumes {}
fn incomplete_volumes()->io::Error { io::Error::new(io::ErrorKind::InvalidData,IncompleteVolumes) }
pub(crate) fn is_incomplete_volumes(e:&io::Error)->bool {
    e.get_ref().is_some_and(|inner|inner.is::<IncompleteVolumes>())
}

#[derive(Debug)]
struct ArchivePlan { groups: Vec<ArchiveGroup>, unavailable: Vec<usize> }

/// Parse names only. A visible gap invalidates its own group, not another
/// independent package in a provider's explicitly selected direct children.
fn plan_archive_groups<'a>(
    names: impl IntoIterator<Item = &'a str>,
    valid_name: impl Fn(&str) -> bool,
) -> io::Result<ArchivePlan> {
    let mut sets=BTreeMap::<(Family,String),GroupParts>::new();
    let mut singles=BTreeMap::<String,(usize,ArchiveFormat)>::new();
    let mut unavailable=Vec::new();
    let mut seen=BTreeSet::new();
    for (i,spelling) in names.into_iter().enumerate(){
        if !valid_name(spelling) || i>=MAX_PARTS{return Err(invalid("invalid archive file name or count"));}
        let name=folded_path(spelling);
        if !seen.insert(name.clone()){return Err(incomplete_volumes());}
        let Some((prefix,ext))=name.rsplit_once('.') else{unavailable.push(i);continue;};
        let series=if let Some(n)=decimal(ext).filter(|_|ext.len()==3)
            && prefix.rsplit_once('.').and_then(|(_,ext)|format(ext)).is_some(){
            Some((Family::Bytes,prefix,n,ext.len()))
        } else if let Some(s)=ext.strip_prefix('z').filter(|_|ext.len()==3)
            && let Some(n)=decimal(s){
            Some((Family::SplitZip,prefix,n,s.len()))
        } else if let Some(s)=ext.strip_prefix('r').filter(|_|ext.len()==3)
            && let Some(n)=decimal(s){
            Some((Family::OldRar,prefix,n,s.len()))
        } else if ext=="rar" && let Some((sep,base,n,width))=[(".part",'.'),("_part",'_'),("-part",'-'),(" part",' ')]
            .into_iter()
            .find_map(|(needle,sep)|{
                let (b,s)=prefix.rsplit_once(needle)?;
                if b.is_empty(){return None;}
                let n=decimal(s)?;
                Some((sep,b,n,s.len()))
            }){
            Some((Family::SplitRar(sep),base,n,width))
        } else {None};
        if let Some((family,base,n,width))=series {
            let group=sets.entry((family,base.into())).or_default();
            if group.parts.insert(n,(i,width)).is_some(){group.ambiguous=true;}
        }else if let Some(format)=format(ext){singles.insert(name,(i,format));}
        else {unavailable.push(i);}
    }
    let mut groups=Vec::new();
    let overlapping=sets.keys().filter_map(|(family,base)|{
        let conflicts=match family {
            Family::Bytes=>{
                singles.contains_key(base)
                    || base.strip_suffix(".zip").is_some_and(|stem|sets.contains_key(&(Family::SplitZip,stem.into())))
                    || base.strip_suffix(".rar").is_some_and(|stem|sets.contains_key(&(Family::OldRar,stem.into())))
            }
            Family::SplitZip=>sets.contains_key(&(Family::Bytes,format!("{base}.zip"))),
            Family::OldRar=>sets.contains_key(&(Family::Bytes,format!("{base}.rar")))
                || sets.keys().any(|(f,b)|matches!(f,Family::SplitRar(_)) && b==base),
            Family::SplitRar(_)=>sets.contains_key(&(Family::OldRar,base.clone())),
        };
        conflicts.then_some((*family,base.clone()))
    }).collect::<BTreeSet<_>>();
    for ((family,base), group) in sets {
        let first=if family==Family::OldRar{0}else{1};
        let main_name=match family {
            Family::SplitZip=>Some(format!("{base}.zip")),
            Family::OldRar=>Some(format!("{base}.rar")),
            _=>None,
        };
        // A conventional main file is part of its split set even if a gap
        // renders that set unusable. Never offer the terminal alone instead.
        let main=main_name.as_ref().and_then(|s|singles.remove(s));
        let clean=group.parts.keys().copied().eq(first..first+group.parts.len() as u32);
        let consistent_digits=group.parts.get(&first).is_some_and(|&(_,width)|{
            group.parts.iter().all(|(num,&(_,w))|w==width.max(num.to_string().len()))
        });
        if group.ambiguous || !clean || !consistent_digits || (main_name.is_some() && main.is_none())
            || overlapping.contains(&(family,base.clone())){
            if family==Family::Bytes && let Some((index,_))=singles.remove(&base){unavailable.push(index);}
            unavailable.push(group.parts.values().map(|(idx,_)|*idx).min().unwrap());
            continue;
        }
        let mut members=group.parts.values().map(|(idx,_)|*idx).collect::<Vec<_>>();
        let (entry,format)=match family {
            Family::Bytes=>(members[0],format(base.rsplit_once('.').unwrap().1).unwrap()),
            Family::SplitRar(_)=>(members[0],ArchiveFormat::Rar),
            Family::SplitZip=>{
                let (entry,format)=main.unwrap();members.push(entry);(entry,format)
            }
            Family::OldRar=>{
                let (entry,format)=main.unwrap();members.insert(0,entry);(entry,format)
            }
        };
        groups.push(ArchiveGroup {entry, members, format, split: true, unverified_shared_parent: false});
    }
    groups.extend(singles.into_values().map(|(index,format)|ArchiveGroup {
        entry: index,
        members: vec![index],
        format,
        split: false,
        unverified_shared_parent: false,
    }));
    groups.sort_by_key(|g|g.members.iter().min().copied().unwrap());
    unavailable.sort_unstable();
    Ok(ArchivePlan{groups,unavailable})
}

/// Strict persisted binding check. No claimed completeness for an unknown last
/// volume; missing main, first, or interior indices are rejected here.
pub(crate) fn archive_entries<'a>(names:impl IntoIterator<Item=&'a str>)->io::Result<ArchiveEntries>{
    let ArchivePlan{groups,unavailable}=plan_archive_groups(names, remote_leaf)?;
    if !unavailable.is_empty(){return Err(incomplete_volumes());}
    if groups.is_empty(){return Err(invalid("no supported archives selected"));}
    #[cfg(test)]
    let indices = {
        let mut indices = groups.iter().map(|g| g.entry).collect::<Vec<_>>();
        indices.sort_unstable();
        indices
    };
    let external_required = groups.iter().any(ArchiveGroup::external_required);
    Ok(ArchiveEntries {
        #[cfg(test)]
        indices,
        external_required,
        groups,
    })
}

fn has_proven_parent(objects:&[RemoteObject],group:&ArchiveGroup)->bool{
    let first=&objects[group.entry];
    group.members.len()==1 ||
        first.parent_key.as_ref().is_some_and(|expected|
            group.members.iter().all(|&i|objects[i].parent_key.as_ref()==Some(expected)))
}

fn is_unverified_google_shared_group(objects: &[RemoteObject], group: &ArchiveGroup) -> bool {
    group.members.len() > 1
        && group.members.iter().all(|&i| {
            objects[i].provider == Provider::GoogleDrive && objects[i].parent_key.is_none()
        })
}

/// Presentation of the provider's exact pinned selection. Broken groups are
/// visible but excluded; confirming any valid choice is a separate user action.
pub(crate) struct BindingPreview {
    pub(crate) binding: Binding,
    pub(crate) unavailable: Vec<String>,
    /// True when at least one kept Google Drive multi-part group came from a
    /// shared view where Drive omitted `parents` metadata for all parts.
    pub(crate) unverified_shared_parent: bool,
}
impl BindingPreview {
    pub(crate) fn new(objects:Vec<RemoteObject>)->io::Result<Self>{
        Self::from_selection(objects, false)
    }

    pub(crate) fn from_onedrive_folder(objects: Vec<RemoteObject>) -> io::Result<Self> {
        Self::from_selection(objects, true)
    }

    fn from_selection(objects: Vec<RemoteObject>, require_browsed_parent: bool) -> io::Result<Self> {
        let mut plan = plan_archive_groups(objects.iter().map(|o| o.name.as_str()), remote_leaf)?;
        let mut unverified_shared_parent = false;
        plan.groups.retain_mut(|group| {
            let inside_selection = !require_browsed_parent
                || group.members.iter().all(|&i| objects[i].parent_key.is_some());
            if inside_selection && has_proven_parent(&objects, group) {
                true
            } else if !require_browsed_parent && is_unverified_google_shared_group(&objects, group) {
                group.unverified_shared_parent = true;
                unverified_shared_parent = true;
                true
            } else {
                plan.unavailable.push(group.entry);
                false
            }
        });
        if plan.groups.is_empty(){return Err(incomplete_volumes());}
        let unavailable=plan.unavailable.into_iter().map(|idx|objects[idx].name.clone()).collect();
        let proofs=plan.groups.iter().filter(|g|g.members.len()>1)
            .flat_map(|g|g.members.iter().copied()).collect::<BTreeSet<_>>();
        let kept=plan.groups.into_iter().flat_map(|g|g.members).collect::<BTreeSet<_>>();
        let objects=objects.into_iter().enumerate().filter_map(|(index,mut obj)|{
            // Parent is proof for a multipart relationship, not identity for
            // an independent file. Keep standalone bindings portable across moves.
            if !proofs.contains(&index){obj.parent_key=None;}
            kept.contains(&index).then_some(obj)
        }).collect();
        let mut binding = Binding::new(objects)?;
        if unverified_shared_parent {
            binding = binding.confirm_unverified_shared_parent()?;
        }
        Ok(Self {
            binding,
            unavailable,
            unverified_shared_parent,
        })
    }
}

/// Folder selection imports known archive-looking files only; a malformed or
/// incomplete selection is still rejected by Binding::new.
pub(crate) fn archive_candidate(name: &str) -> bool {
    if !remote_leaf(name) {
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

#[derive(Deserialize, Serialize, PartialEq)]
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
#[derive(Clone)]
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
    fn read_cancellable(
        mut reader: impl Read,
        item: &RemoteObject,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
        let mut state = Self::new(item);
        let mut buf = vec![0; 128 * 1024];
        loop {
            interrupted(cancel)?;
            let n = reader.read(&mut buf)?;
            if n == 0 {
                return Ok(state);
            }
            state.update(&buf[..n]);
        }
    }
    #[cfg(test)]
    fn read(reader: impl Read, item: &RemoteObject) -> io::Result<Self> {
        Self::read_cancellable(reader, item, &AtomicBool::new(false))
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

// Traditional split ZIP records how many disks to expect in its terminal
// .zip file. Unlike a filename guess, this can detect a missing tail volume.
fn traditional_zip_disk_count(file:&mut File)->io::Result<usize>{
    const FIXED:u64=22;
    const MAX_TAIL:u64=65_535+FIXED+20;
    let tail=file.metadata()?.len().min(MAX_TAIL);
    file.seek(SeekFrom::End(-(tail as i64)))?;
    let mut bytes=Vec::with_capacity(tail as usize);
    file.take(tail).read_to_end(&mut bytes)?;
    if bytes.len()<FIXED as usize{return Err(incomplete_volumes());}
    for offset in (0..=bytes.len()-FIXED as usize).rev(){
        let eocd=&bytes[offset..];
        if !eocd.starts_with(b"PK\x05\x06"){continue;}
        let comment=usize::from(u16::from_le_bytes([eocd[20],eocd[21]]));
        if eocd.len()!=FIXED as usize+comment{continue;}
        let disk=u16::from_le_bytes([eocd[4],eocd[5]]);
        let central=u16::from_le_bytes([eocd[6],eocd[7]]);
        if disk!=u16::MAX && central!=u16::MAX{
            if central>disk{return Err(incomplete_volumes());}
            return Ok(usize::from(disk)+1);
        }
        if offset>=20 {
            let locator=&bytes[offset-20..offset];
            if locator.starts_with(b"PK\x06\x07"){
                let count=u32::from_le_bytes(locator[16..20].try_into().unwrap());
                let containing=u32::from_le_bytes(locator[4..8].try_into().unwrap());
                if containing<count && let Ok(count)=usize::try_from(count){return Ok(count);}
            }
        }
    }
    Err(incomplete_volumes())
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
        // For a classic split ZIP the .zip is the terminal volume, not the
        // first physical volume, and it need not start with a file header.
        if let Some(base)=name.strip_suffix(".zip")
            && let Some(first)=files.iter().find(|p|p.file_name().and_then(|v|v.to_str())
                .is_some_and(|n|folded_path(n)==format!("{base}.z01"))){
            if initial.starts_with(b"MZ") || initial.starts_with(b"#!"){return Ok(false);}
            let mut marker=Vec::new();
            regular(first)?.take(8).read_to_end(&mut marker)?;
            if !zip(&marker){return Ok(false);}
            if traditional_zip_disk_count(&mut file)?!=files.len(){return Err(incomplete_volumes());}
            return Ok(true);
        }
        // A user may have selected only a classic terminal .zip. Its disk
        // record proves this isn't a standalone ZIP and prevents an opener
        // fallback that would act on a known-incomplete set.
        if name.ends_with(".zip") && traditional_zip_disk_count(&mut file).is_ok_and(|count|count>1){
            return Err(incomplete_volumes());
        }
        return Ok(zip(&initial));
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
    manifests: Vec<OwnedPart>,
    entries: ArchiveEntries,
    // Keep complementary packages distinct even though the manual fallback presents a single workspace.
    selected_sets: Option<Vec<ArchiveGroup>>,
    external_zips: BTreeSet<usize>,
    _lease: File,
}
// Retire only the exact private checkpoint bytes associated with a verified
// publication. Neither neighboring files nor the cache lock belong to this set.
fn manifest_part(path: &Path, value: &impl Serialize) -> Option<OwnedPart> {
    let expected = serde_json::to_vec(value).ok()?;
    let file = regular(path).ok()?;
    let metadata = file.metadata().ok()?;
    if metadata.len() != expected.len() as u64 || metadata.nlink() != 1 { return None; }
    let sha256 = format!("{:x}", Sha256::digest(&expected));
    if hash_text(&hash_file(&file).ok()?.1) != sha256 { return None; }
    Some(OwnedPart { eligible_for_cleanup: true, path: path.into(), metadata, sha256 })
}

impl DownloadBatch {
    #[cfg(test)]
    pub(crate) fn files(&self) -> &[PathBuf] {
        &self.files
    }
    pub(crate) fn external_required(&self) -> bool {
        self.entries.external_required || !self.external_zips.is_empty()
    }
    pub(crate) fn group_count(&self)->usize {self.entries.groups.len()}
    pub(crate) fn group_requires_external(&self,index:usize)->Option<bool>{
        self.entries.groups.get(index)
            .map(|group| group.external_required() || self.external_zips.contains(&index))
    }

    /// Only the specific verified standalone ZIP which rejected in-app
    /// extraction for an independently validated codec/encryption can switch.
    pub(crate) fn allow_external_zip(&mut self, index: usize, error: &io::Error) -> bool {
        if !maltoria_saves::archive_install::needs_external_zip(error)
            || !self.native_first(index)
            || self.checked_group_entry(index).is_err()
        {
            return false;
        }
        self.external_zips.insert(index);
        true
    }

    pub(crate) fn group_files(&self,index:usize)->io::Result<Vec<PathBuf>>{
        let group=self.entries.groups.get(index).ok_or_else(||invalid("choose a verified archive group"))?;
        Ok(group.members.iter().map(|&i|self.files[i].clone()).collect())
    }
    /// Authorize one OS-open call only after revalidating the complete group.
    #[cfg(test)]
    pub(crate) fn dispatch_opener(&self,index:usize, open:impl FnOnce(&Path))->io::Result<()>{
        if self.group_requires_external(index) != Some(true) {
            return Err(invalid("this archive group requires in-app verification"));
        }
        let entry=self.checked_group_entry(index)?;
        open(&entry);
        Ok(())
    }
    /// Pin each verified published input before starting a private external copy.
    pub(crate) fn external_inputs(&self,index:usize)->io::Result<(String,Vec<maltoria_saves::archive_install::external::Volume>)>{
        if self.group_requires_external(index)!=Some(true){return Err(invalid("use native archive verification"));}
        self.extraction_inputs_for_review(index)
    }
    pub(crate) fn extraction_inputs_for_review(&self,index:usize)->io::Result<(String,Vec<maltoria_saves::archive_install::external::Volume>)>{
        let entry=self.checked_group_entry(index)?;
        self.pin_parts(entry,self.group_files(index)?)
    }
    fn pin_parts(&self,entry:PathBuf,files:Vec<PathBuf>)->io::Result<(String,Vec<maltoria_saves::archive_install::external::Volume>)>{
        let mut parts=Vec::new();
        for path in files {
            let owned=self.owned.iter().find(|p|p.path==path).ok_or_else(||invalid("unverified archive volume"))?;
            let reader=regular(&path)?;
            // Finder and archive tools can update last-used xattrs between the
            // password prompt and retry. Only this private-copy path can tolerate
            // ctime drift: verify_volume hashes every byte against owned.sha256
            // before the decoder sees it. Cleanup still requires unchanged().
            let expected = &owned.metadata;
            let now = reader.metadata()?;
            if !same_node(expected, &now) || expected.len() != now.len()
                || (expected.mtime(), expected.mtime_nsec()) != (now.mtime(), now.mtime_nsec())
                || expected.mode() != now.mode() || expected.uid() != now.uid()
                || expected.gid() != now.gid() || now.nlink() != 1
            {
                return Err(invalid("verified volume replaced"));
            }
            parts.push(maltoria_saves::archive_install::external::Volume{
                name:path.file_name().and_then(|x|x.to_str()).ok_or_else(||invalid("invalid archive name"))?.into(),
                reader, len:owned.metadata.len(),sha256:owned.sha256.clone(),
            });
        }
        self.check_directories()?;
        Ok((entry.file_name().and_then(|x|x.to_str()).ok_or_else(||invalid("invalid opener"))?.into(),parts))
    }
    pub(crate) fn managed_inputs(&self, index:usize)->io::Result<Vec<maltoria_saves::archive_install::managed::VerifiedGroup>>{
        self.check_directories()?;
        let sets=match &self.selected_sets {
            Some(sets) if index==0 => &sets[..],
            _=>std::slice::from_ref(self.entries.groups.get(index).ok_or_else(||invalid("invalid archive set"))?),
        };
        sets.iter().map(|set|{
            let entry=self.files.get(set.entry).ok_or_else(||invalid("invalid archive entry"))?.clone();
            let files: Vec<PathBuf> =set.members.iter().map(|&i|self.files.get(i).cloned().ok_or_else(||invalid("invalid archive member"))).collect::<io::Result<_>>()?;
            if !matches_archive_signature(&entry,&files)? {return Err(invalid("archive signature changed"));}
            let (entry,parts)=self.pin_parts(entry,files)?;
            Ok(maltoria_saves::archive_install::managed::VerifiedGroup{entry,parts})
        }).collect()
    }
    pub(crate) fn native_first(&self,index:usize)->bool {
        let sets=match &self.selected_sets {
            Some(sets) if index==0=> &sets[..],
            _=>match self.entries.groups.get(index){Some(set)=>std::slice::from_ref(set), None=>return false},
        };
        // Classic split ZIP ends in .zip with separate .z01-style members;
        // it is not the concatenated byte stream of a .zip.001 set.
        !self.external_zips.contains(&index) && sets.iter().all(|g|g.format==ArchiveFormat::Zip && (!g.split ||
            self.files[g.entry].file_name().and_then(|s|s.to_str()).is_some_and(|s|s.to_ascii_lowercase().ends_with(".zip.001"))))
    }
    fn checked_group_entry(&self,index:usize)->io::Result<PathBuf>{
        self.check_directories()?;
        let group=self.entries.groups.get(index).ok_or_else(||invalid("choose a verified archive group"))?;
        let group_files=self.group_files(index)?;
        for path in &group_files {
            let owned=self.owned.iter().find(|part|&part.path==path)
                .ok_or_else(||invalid("archive has no verified publication record"))?;
            if !unchanged(&owned.metadata,&fs::symlink_metadata(path)?){
                return Err(invalid("archive cache file changed"));
            }
        }
        let entry=self.files[group.entry].clone();
        // The legacy external opener sees one shared workspace, but every
        // constituent package has its own signature/volume count.
        if let Some(sets)=&self.selected_sets {
            for set in sets {
                let files=set.members.iter().map(|&i|self.files[i].clone()).collect::<Vec<_>>();
                if !matches_archive_signature(&self.files[set.entry],&files)? {
                    return Err(invalid("archive content did not match the selected format"));
                }
            }
        } else if !matches_archive_signature(&entry,&group_files)?{
            return Err(invalid("archive content did not match the selected format"));
        }
        Ok(entry)
    }
    pub(crate) fn checked_group_files(&self,index:usize)->io::Result<Vec<PathBuf>>{
        self.checked_group_entry(index)?;
        self.group_files(index)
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
        (0..self.group_count()).map(|index|self.checked_group_entry(index)).collect()
    }

    /// Called only after successful registration and explicit choice/preference.
    /// Do not recurse or delete paths merely because they are in our cache.
    pub(crate) fn cleanup_after_success(&self) -> io::Result<()> {
        if self.group_count() != 1 {
            return Err(invalid("archives from separate package groups are kept"));
        }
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
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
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
            let held = quarantine.join(format!("part-{i}"));
            if fs::rename(&part.path, &held).is_err() {
                skipped = true;
                continue;
            }
            let valid = fs::symlink_metadata(&held).is_ok_and(|m| {
                m.is_file() && same_node(&inspected, &m) && inspected.len() == m.len()
            });
            let stable = fs::symlink_metadata(&held)?;
            if valid && same_node(&inspected, &stable)
                && check_small(&held).is_ok_and(|got| got.sha256 == part.sha256)
                && fs::symlink_metadata(&held).is_ok_and(|now| unchanged(&stable, &now)) {
                if fs::remove_file(&held).is_err() {
                    skipped = true;
                }
            } else {
                // A racing replacement is never deleted. Restore if the slot is
                // still free; otherwise keep the quarantined bytes too.
                skipped = true;
                let _ = publish_cache(&held, &part.path);
            }
        }
        let _ = fs::remove_dir(quarantine); // only if empty
        if !skipped {
            for part in &self.manifests {
                self.check_directories()?;
                match fs::symlink_metadata(&part.path) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Ok(meta) if unchanged(&part.metadata, &meta) && meta.nlink() == 1 => {}
                    _ => { skipped = true; continue; }
                }
                retire_partial(&self.root.join("transfers"), &part.path, &part.metadata, Some(&part.sha256))?;
            }
        }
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
            let _ = publish_cache(&held, path);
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
    maltoria_saves::rename_noreplace_path(from, to)
}

fn available_space(dir: &File) -> io::Result<u64> {
    use std::os::fd::AsRawFd;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::fstatvfs(dir.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stat = unsafe { stat.assume_init() };
    Ok((u128::from(stat.f_bavail) * u128::from(stat.f_frsize)).min(u128::from(u64::MAX)) as u64)
}

fn require_space(work: &Path, need: u64) -> io::Result<()> {
    if need > 0 {
        let required = need.saturating_add(16 << 20);
        let available = available_space(&File::open(work)?)?;
        if available < required {
            return Err(space_budget::shortfall_error(required, available));
        }
    }
    Ok(())
}

fn unchanged(a: &Metadata, b: &Metadata) -> bool {
    same_node(a,b) && a.len()==b.len() && (a.mtime(),a.mtime_nsec())==(b.mtime(),b.mtime_nsec()) && (a.ctime(), a.ctime_nsec()) == (b.ctime(), b.ctime_nsec())
}
fn cached_matches(
    file: &File,
    before: &Metadata,
    expected: &Checkpoint,
    item: &RemoteObject,
    completed: Option<&(Checkpoint, Metadata)>,
    cancel: &AtomicBool,
) -> io::Result<bool> {
    // The reservation and worker use the same pinned item for this slot.
    // Reuse its verification only after reopening and rereading the manifest.
    if let Some((record, snapshot)) = completed
        && record == expected
        && unchanged(snapshot, before)
    {
        return Ok(true);
    }
    let hash = ArchiveHash::read_cancellable(file, item, cancel)?;
    Ok(hash.matches(item) && hash_text(&hash.sha) == expected.sha256)
}

fn cached(
    dest: &Path,
    verified: &Path,
    work: &Path,
    item: &RemoteObject,
    repair: bool,
    completed: Option<&(Checkpoint, Metadata)>,
    cancel: &AtomicBool,
) -> io::Result<Option<(Checkpoint, Metadata)>> {
    let file = match regular(dest) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let before = file.metadata()?;
    let expected: Checkpoint = read_json(verified, 1024)?
        .ok_or_else(|| invalid("cached archive has no verification record"))?;
    if before.len() == item.length && expected.length == item.length
        && cached_matches(&file, &before, &expected, item, completed, cancel)?
        && unchanged(&before, &fs::symlink_metadata(dest)?)
    {
        return Ok(Some((expected, before)));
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

struct VerifiedPrefix {
    file: Uuid,
    metadata: Metadata,
    hash: ArchiveHash,
}

#[derive(Default)]
struct BudgetCredit {
    bytes: u64,
    prefix: Option<Box<VerifiedPrefix>>,
    completed: Option<Box<(Checkpoint, Metadata)>>,
}

fn resume_hash(
    file: &File,
    old: &PartialState,
    item: &RemoteObject,
    source: &dyn ArchiveSource,
    prefix: Option<&VerifiedPrefix>,
    cancel: &AtomicBool,
) -> io::Result<Option<ArchiveHash>> {
    let m = file.metadata()?;
    if m.nlink() != 1
        || old.owned_node != Some((m.dev(), m.ino()))
        || !(old.length..=item.length.min(old.length + CHUNK)).contains(&m.len())
    {
        return Ok(None);
    }
    // Only exact checkpoints were credited. If a tail appeared, reread the
    // prefix as well so the file cursor is positioned for remote comparison.
    let mut hash = match prefix {
        Some(p) if p.file == old.file && p.hash.length == old.length && unchanged(&p.metadata, &m) => {
            p.hash.clone()
        }
        _ => ArchiveHash::read_cancellable(file.take(old.length), item, cancel)?,
    };
    if hash.length != old.length || hash_text(&hash.sha) != old.sha256 {
        return Ok(None);
    }
    // Crash after data sync but before checkpoint publication. Verify the extra
    // bytes against the pinned source, including a short write. Never truncate.
    if old.length < m.len() {
        interrupted(cancel)?;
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

/// Count only bytes verifiable from the app-owned, pinned manifest checkpoint.
/// A crash tail remains uncredited until the normal resume validates it remotely.
fn budget_credit(
    object_dir: &Path,
    work: &Path,
    slot: usize,
    item: &RemoteObject,
    cancel: &AtomicBool,
) -> io::Result<BudgetCredit> {
    interrupted(cancel)?;
    let dest = object_dir.join(item.cache_name().as_ref());
    let verified = work.join(format!("{slot}.verified.json"));
    match cached(&dest, &verified, work, item, false, None, cancel) {
        Ok(Some(record)) => {
            return Ok(BudgetCredit {
                bytes: item.length,
                prefix: None,
                completed: Some(Box::new(record)),
            });
        }
        Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
        Ok(None) | Err(_) => {}
    }
    let partial = (|| -> io::Result<Option<BudgetCredit>> {
        let Some(old) = read_json::<PartialState>(&work.join(format!("{slot}.json")), 1024)? else { return Ok(None); };
        if old.file.get_version_num() != 4 || old.length > item.length { return Ok(None); }
        let file = regular(&work.join(format!("partial-{}", old.file)))?;
        let before = file.metadata()?;
        if before.nlink() != 1 || old.owned_node != Some((before.dev(), before.ino()))
            || before.len() != old.length {
            return Ok(None);
        }
        let hash = ArchiveHash::read_cancellable((&file).take(old.length), item, cancel)?;
        Ok((hash.length == old.length && hash_text(&hash.sha) == old.sha256
            && unchanged(&before, &file.metadata()?)).then(|| BudgetCredit {
                bytes: old.length,
                prefix: Some(Box::new(VerifiedPrefix { file: old.file, metadata: before, hash })),
                completed: None,
            }))
    })();
    match partial {
        Ok(credit) => Ok(credit.unwrap_or_default()),
        Err(e) if e.kind() == io::ErrorKind::Interrupted => Err(e),
        Err(_) => Ok(BudgetCredit::default()),
    }
}

fn next_download_range(offset:u64,length:u64)->Range<u64>{
    offset..offset.saturating_add(CHUNK).min(length)
}
/// A manifest index and durable bytes for the file receiving network ranges.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ActiveDownload {
    pub index: usize,
    pub verified: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PartPhase {
    Queued,
    Downloading,
    Verifying,
    Done,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PartProgress {
    pub index: usize,
    pub verified: u64,
    pub total: u64,
    pub phase: PartPhase,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DownloadProgress {
    pub verified: u64,
    pub total: u64,
    /// Lowest-index part actively receiving network ranges, or None while
    /// validating cached bytes, refreshing metadata, and publishing.
    pub active: Option<ActiveDownload>,
    /// Per-part status ordered by selected slot position.
    pub parts: Vec<PartProgress>,
}

#[cfg(test)]
fn download(
    cache_root: &Path, binding: &Binding, source: &dyn ArchiveSource, cancel: &AtomicBool,
    mut progress: impl FnMut(u64, u64) + Send,
) -> io::Result<DownloadBatch> {
    download_with_progress(cache_root, binding, source, cancel, |p| progress(p.verified, p.total))
}

#[cfg(test)]
pub(crate) fn download_with_progress(
    cache_root: &Path, binding: &Binding, source: &dyn ArchiveSource, cancel: &AtomicBool,
    progress: impl FnMut(DownloadProgress) + Send,
) -> io::Result<DownloadBatch> {
    acquire_batch(cache_root, binding, None, Some(source), cancel, None, progress)
}
pub(crate) fn reopen_batch(cache_root: &Path, binding: &Binding, cancel: &AtomicBool) -> io::Result<DownloadBatch> {
    acquire_batch(cache_root, binding, None, None, cancel, None, |_| {})
}
#[cfg(test)]
pub(crate) fn download_group_with_progress(
    cache_root: &Path, binding: &Binding, entry: usize, source: &dyn ArchiveSource, cancel: &AtomicBool,
    progress: impl FnMut(DownloadProgress) + Send,
) -> io::Result<DownloadBatch> {
    acquire_batch(cache_root, binding, Some(entry), Some(source), cancel, None, progress)
}
pub(crate) fn download_group_reserved(
    cache_root: &Path, binding: &Binding, entry: usize, source: &dyn ArchiveSource,
    cancel: &AtomicBool, budget: &std::sync::Arc<space_budget::DiskBudget>, attempt: Uuid,
    progress: impl FnMut(DownloadProgress) + Send,
) -> io::Result<DownloadBatch> {
    acquire_batch(cache_root, binding, Some(entry), Some(source), cancel, Some((budget, attempt)), progress)
}
pub(crate) fn reopen_group_batch(cache_root: &Path, binding: &Binding, entry: usize, cancel: &AtomicBool) -> io::Result<DownloadBatch> {
    acquire_batch(cache_root, binding, Some(entry), None, cancel, None, |_| {})
}
pub(crate) fn reopen_for_cleanup(cache_root: &Path, binding: &Binding, group: Option<usize>, cancel: &AtomicBool) -> io::Result<DownloadBatch> {
    let entry = binding.group_entry(group)?;
    let root = cache_root.join(binding.id.to_string());
    dir_safe(&root)?;
    acquire_batch_inner(cache_root, binding, Some(entry), None, cancel, None, true, |_| {})
}

fn acquire_batch(
    cache_root: &Path, binding: &Binding, entry: Option<usize>, source: Option<&dyn ArchiveSource>,
    cancel: &AtomicBool, reservation: Option<(&std::sync::Arc<space_budget::DiskBudget>, Uuid)>,
    progress: impl FnMut(DownloadProgress) + Send,
) -> io::Result<DownloadBatch> {
    acquire_batch_inner(cache_root, binding, entry, source, cancel, reservation, false, progress)
}

struct ProgressTracker<F> {
    total: u64,
    parts: Vec<PartProgress>,
    callback: F,
}

impl<F: FnMut(DownloadProgress)> ProgressTracker<F> {
    fn update(&mut self, position: usize, verified: u64, phase: PartPhase) {
        if let Some(part) = self.parts.get_mut(position) {
            part.verified = verified.min(part.total);
            part.phase = phase;
        }
        let aggregate: u64 = self.parts.iter().map(|p| p.verified).sum();
        let active = self
            .parts
            .iter()
            .find(|p| p.phase == PartPhase::Downloading)
            .map(|p| ActiveDownload {
                index: p.index,
                verified: p.verified,
            });
        (self.callback)(DownloadProgress {
            verified: aggregate,
            total: self.total,
            active,
            parts: self.parts.clone(),
        });
    }
}

struct SlotOutput {
    dest: PathBuf,
    owned: Vec<OwnedPart>,
    manifests: Vec<OwnedPart>,
}

mod discard;
pub(crate) use discard::{discard_downloads, force_discard_downloads};

fn cache_lease(root: &Path) -> io::Result<File> {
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
    Ok(lease)
}

fn acquire_batch_inner(
    cache_root: &Path, binding: &Binding, entry: Option<usize>, source: Option<&dyn ArchiveSource>,
    cancel: &AtomicBool, reservation: Option<(&std::sync::Arc<space_budget::DiskBudget>, Uuid)>,
    cleanup_only: bool, progress: impl FnMut(DownloadProgress) + Send,
) -> io::Result<DownloadBatch> {
    binding.verify()?;
    let slots = match entry {
        Some(e) => binding.selected_slots(e)?,
        None => {
            // Legacy unscoped local recovery must not reopen volume sets
            // that an explicitly chosen group would now reject.
            if binding.groups()?.iter().any(|group| !binding.group_allows_download(group)) {
                return Err(incomplete_volumes());
            }
            (0..binding.objects.len()).collect()
        }
    };
    // The caller supplies an app-owned local cache under its canonical app data root.
    owned_directory(cache_root)?;
    let root = cache_root.join(binding.id.to_string());
    owned_directory(&root)?;
    let identity = dir_safe(&root)?;
    let lease = cache_lease(&root)?;
    let object_dir = root.join("archives");
    owned_directory(&object_dir)?;
    let archives = dir_safe(&object_dir)?;
    let work = root.join("transfers");
    owned_directory(&work)?;
    let transfers = dir_safe(&work)?;
    let total: u64 = slots.iter().map(|&i| binding.objects[i].length).sum();
    // Discount existing files for the initial estimate. Recheck the actual
    // remaining size after validating each checkpoint and before reading data.
    let mut required = 0;
    for i in slots.iter().copied() {
        if cleanup_only { break; }
        let item = &binding.objects[i];
        if regular(&object_dir.join(item.cache_name().as_ref())).is_ok() {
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
    if source.is_some() && reservation.is_none() { require_space(&work, required)?; }
    let budget = if let Some((budget, attempt)) = reservation {
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(&work)?;
        if !same_node(&transfers, &directory.metadata()?) {
            return Err(invalid("archive transfer directory changed"));
        }
        // Fail or park immediately on lower-bound shortfall before spending I/O
        // hashing already-downloaded multi-GB archive volumes.
        budget.preflight_check(transfers.dev(), required, || available_space(&directory))?;
        let credits = if slots.len() > 1 {
            let worker_count = PART_CONCURRENCY.min(slots.len());
            let next_pos = AtomicUsize::new(0);
            let collected: Mutex<Vec<Option<BudgetCredit>>> =
                Mutex::new((0..slots.len()).map(|_| None).collect());
            let first_err: Mutex<Option<io::Error>> = Mutex::new(None);
            std::thread::scope(|scope| {
                for _ in 0..worker_count {
                    scope.spawn(|| loop {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let pos = next_pos.fetch_add(1, Ordering::Relaxed);
                        let Some(&slot) = slots.get(pos) else {
                            break;
                        };
                        match budget_credit(&object_dir, &work, slot, &binding.objects[slot], cancel) {
                            Ok(credit) => {
                                if let Ok(mut guard) = collected.lock() {
                                    guard[pos] = Some(credit);
                                }
                            }
                            Err(err) => {
                                if let Ok(mut guard) = first_err.lock()
                                    && guard.is_none()
                                {
                                    *guard = Some(err);
                                }
                                break;
                            }
                        }
                    });
                }
            });
            if let Some(err) = first_err.into_inner().ok().flatten() {
                return Err(err);
            }
            interrupted(cancel)?;
            collected
                .into_inner()
                .map_err(|_| invalid("archive credit worker poisoned"))?
                .into_iter()
                .map(|c| c.unwrap_or_default())
                .collect::<Vec<_>>()
        } else {
            let mut credits = Vec::with_capacity(slots.len());
            for &i in &slots {
                interrupted(cancel)?;
                credits.push(budget_credit(&object_dir, &work, i, &binding.objects[i], cancel)?);
            }
            credits
        };
        let remaining = total - credits.iter().map(|credit| credit.bytes).sum::<u64>();
        if !same_node(&transfers, &directory.metadata()?) {
            return Err(invalid("archive transfer directory changed"));
        }
        let permit = budget.try_reserve_with(transfers.dev(), attempt, remaining, || available_space(&directory))?;
        Some((credits, directory, permit))
    } else { None };
    let initial_parts = slots
        .iter()
        .enumerate()
        .map(|(position, &slot)| PartProgress {
            index: position,
            verified: 0,
            total: binding.objects[slot].length,
            phase: PartPhase::Queued,
        })
        .collect();
    let tracker = Mutex::new(ProgressTracker {
        total,
        parts: initial_parts,
        callback: progress,
    });
    let abort = AtomicBool::new(false);
    let stopped = || -> io::Result<()> {
        interrupted(cancel)?;
        if abort.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "archive download aborted by sibling part",
            ));
        }
        Ok(())
    };
    let emit = |position: usize, verified: u64, phase: PartPhase| {
        if let Ok(mut guard) = tracker.lock() {
            guard.update(position, verified, phase);
        }
    };
    let process_slot = |position: usize, i: usize| -> io::Result<SlotOutput> {
        let item = &binding.objects[i];
        stopped()?;
        if let Some(source) = source && !same_version(item, &source.refresh(item)?) {
            return Err(download_issue(queue::Phase::SourceChanged));
        }
        let dest = object_dir.join(item.cache_name().as_ref());
        let checkpoint = work.join(format!("{i}.json"));
        let verified = work.join(format!("{i}.verified.json"));
        let mut slot_owned = Vec::new();
        let mut slot_manifests = Vec::new();
        if cleanup_only && matches!(fs::symlink_metadata(&dest), Err(e) if e.kind() == io::ErrorKind::NotFound) {
            // Missing components are only acceptable to the cleanup worker. They are
            // never returned to an opener or installer. Still collect matching private
            // manifests left behind by an earlier partial cleanup.
            if let Ok(Some(record)) = read_json::<Checkpoint>(&verified, 1024)
                && record.length == item.length
                && record.published_node.is_some()
                && item.sha256.as_ref().is_none_or(|s| *s == record.sha256)
            {
                slot_manifests.extend(manifest_part(&verified, &record));
                if let Ok(Some(cp)) = read_json::<PartialState>(&checkpoint, 1024)
                    && cp.file.get_version_num() == 4
                    && cp.length == record.length
                    && cp.sha256 == record.sha256
                    && cp.owned_node == record.published_node
                {
                    slot_manifests.extend(manifest_part(&checkpoint, &cp));
                }
            }
            return Ok(SlotOutput { dest, owned: slot_owned, manifests: slot_manifests });
        }
        let credit = budget.as_ref().map(|(credits, _, _)| &credits[position]);
        let completed = credit.and_then(|c| c.completed.as_deref());
        let (actual, metadata) = if let Some(record) = cached(&dest, &verified, &work, item, source.is_some(), completed, cancel)? {
            if let Some((credits, _, permit)) = &budget {
                permit.consume_written(item.length - credits[position].bytes)?;
            }
            record
        } else {
            let source = source.ok_or_else(|| invalid("verified archived download unavailable"))?;
            let mut resume = None;
            if let Some(old) = read_json::<PartialState>(&checkpoint, 1024)?
                && old.file.get_version_num() == 4
                && old.length <= item.length
            {
                let path = work.join(format!("partial-{}", old.file));
                if let Ok(f) = regular(&path) {
                    let prefix = credit.and_then(|c| c.prefix.as_deref());
                    if let Some(hash) = resume_hash(&f, &old, item, source, prefix, cancel)? {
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
            let mut offset = resume.as_ref().map_or(0, |(_, _, _, hash)| hash.length);
            if let Some((credits, directory, permit)) = &budget {
                let credit = credits[position].bytes;
                if offset < credit {
                    permit.expand_remaining(credit - offset, || available_space(directory))?;
                } else {
                    permit.consume_written(offset - credit)?;
                }
                permit.recheck_for_part_with(position, || available_space(directory))?;
            } else {
                require_space(&work, item.length - offset)?;
            }
            let fresh = resume.is_none();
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
            if let Err(error) = checkpoint_state(&f, uuid, &hash).and_then(|cp| atomic_json(&checkpoint, &cp)) {
                if fresh && let Ok(m) = f.metadata() && m.len() == 0 && m.nlink() == 1 {
                    let _ = retire_partial(&work, &partial, &m, None);
                }
                return Err(error);
            }
            let mut last = f.metadata()?;
            // Announce a resumed prefix before the next range request so the
            // transfer UI can pause without fetching an extra chunk.
            emit(
                position,
                offset,
                if offset < item.length { PartPhase::Downloading } else { PartPhase::Verifying },
            );
            while offset < item.length {
                stopped()?;
                if let Some((_, directory, permit)) = &budget {
                    permit.recheck_for_part_with(position, || available_space(directory))?;
                }
                let range = next_download_range(offset, item.length);
                let end = range.end;
                let bytes = source.read_range(item, range)?;
                if bytes.len() as u64 != end - offset {
                    return Err(download_issue(queue::Phase::DownloadFailed(queue::DownloadFailure::Provider)));
                }
                stopped()?;
                if !unchanged(&last, &f.metadata()?) {
                    return Err(invalid("archive partial changed during transfer"));
                }
                let write_guard = if let Some((_, _, permit)) = &budget {
                    Some(permit.begin_part_write(position, bytes.len() as u64)?)
                } else {
                    None
                };
                f.write_all(&bytes)?;
                f.sync_data()?;
                last = f.metadata()?;
                if last.len() != end || last.nlink() != 1 {
                    return Err(invalid("archive partial length changed"));
                }
                hash.update(&bytes);
                offset = end;
                atomic_json(&checkpoint, &checkpoint_state(&f, uuid, &hash)?)?;
                if let Some(guard) = write_guard {
                    guard.commit()?;
                }
                emit(
                    position,
                    offset,
                    if offset < item.length { PartPhase::Downloading } else { PartPhase::Verifying },
                );
            }
            stopped()?;
            let final_hash = hash_text(&hash.sha);
            if !same_version(item, &source.refresh(item)?) {
                return Err(download_issue(queue::Phase::SourceChanged));
            }
            if !hash.matches(item) {
                let _ = retire_partial(&work, &partial, &f.metadata()?, Some(&final_hash));
                return Err(download_issue(queue::Phase::DownloadFailed(queue::DownloadFailure::Integrity)));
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
        if eligible_for_cleanup {
            slot_manifests.extend(manifest_part(&verified, &actual));
        }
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
            if cp.owned_node == actual.published_node {
                slot_manifests.extend(manifest_part(&checkpoint, &cp));
            }
            let alias = work.join(format!("partial-{}", cp.file));
            if let Ok(f) = regular(&alias) {
                let a = f.metadata()?;
                if same_node(&a, &metadata) {
                    slot_owned.push(OwnedPart {
                        eligible_for_cleanup: true,
                        path: alias,
                        metadata: a,
                        sha256: actual.sha256.clone(),
                    });
                }
            }
        }
        slot_owned.push(OwnedPart {
            eligible_for_cleanup,
            path: dest.clone(),
            metadata,
            sha256: actual.sha256,
        });
        emit(position, item.length, PartPhase::Done);
        stopped()?;
        Ok(SlotOutput { dest, owned: slot_owned, manifests: slot_manifests })
    };

    let mut outputs: Vec<Option<SlotOutput>> = (0..slots.len()).map(|_| None).collect();
    // Reopening a completed set also hashes each volume independently.
    if !cleanup_only && slots.len() > 1 {
        let worker_count = PART_CONCURRENCY.min(slots.len());
        let next_pos = AtomicUsize::new(0);
        let results = Mutex::new(outputs);
        let first_error: Mutex<Option<io::Error>> = Mutex::new(None);
        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| loop {
                    if cancel.load(Ordering::Relaxed) || abort.load(Ordering::Relaxed) {
                        break;
                    }
                    let position = next_pos.fetch_add(1, Ordering::Relaxed);
                    let Some(&slot) = slots.get(position) else {
                        break;
                    };
                    match process_slot(position, slot) {
                        Ok(output) => {
                            if let Ok(mut guard) = results.lock() {
                                guard[position] = Some(output);
                            }
                        }
                        Err(err) => {
                            abort.store(true, Ordering::Relaxed);
                            if let Ok(mut guard) = first_error.lock() {
                                let replace = match guard.as_ref() {
                                    None => true,
                                    Some(prev) => {
                                        prev.kind() == io::ErrorKind::Interrupted
                                            && err.kind() != io::ErrorKind::Interrupted
                                    }
                                };
                                if replace {
                                    *guard = Some(err);
                                }
                            }
                            break;
                        }
                    }
                });
            }
        });
        if let Some(err) = first_error.into_inner().ok().flatten() {
            return Err(err);
        }
        interrupted(cancel)?;
        outputs = results.into_inner().map_err(|_| invalid("archive worker poisoned"))?;
    } else {
        for (position, &slot) in slots.iter().enumerate() {
            outputs[position] = Some(process_slot(position, slot)?);
        }
    }
    let mut files = Vec::with_capacity(slots.len());
    let mut owned = Vec::with_capacity(slots.len());
    let mut manifests = Vec::new();
    for slot in outputs {
        let slot = slot.ok_or_else(|| invalid("missing archive part output"))?;
        files.push(slot.dest);
        owned.extend(slot.owned);
        manifests.extend(slot.manifests);
    }
    let mut selected_sets=None;
    let entries = if let Some(e) = entry
        && binding.selected_groups.len() > 1
        && binding.selected_groups.contains(&e)
    {
        let entry_pos = slots
            .iter()
            .position(|&slot| slot == e)
            .ok_or_else(|| invalid("archive entry missing from selected slots"))?;
        let remap=|i|slots.iter().position(|&s|s==i).ok_or_else(||invalid("archive group no longer bound"));
        let groups=binding.groups()?;
        let sets=binding.selected_groups.iter().map(|&n|{
            let g=groups.iter().find(|g|g.entry==n).ok_or_else(||invalid("archive group no longer bound"))?;
            Ok(ArchiveGroup{
                entry: remap(g.entry)?,
                members: g.members.iter().copied().map(remap).collect::<io::Result<Vec<_>>>()?,
                format: g.format,
                split: g.split,
                unverified_shared_parent: g.unverified_shared_parent,
            })
        }).collect::<io::Result<Vec<_>>>()?;
        selected_sets=Some(sets);
        let primary_format = binding
            .groups()?
            .into_iter()
            .find(|g| g.entry == e)
            .map(|g| g.format)
            .ok_or_else(|| invalid("archive group is no longer bound"))?;
        ArchiveEntries {
            #[cfg(test)]
            indices: vec![entry_pos],
            external_required: true,
            groups: vec![ArchiveGroup {
                entry: entry_pos,
                members: (0..slots.len()).collect(),
                format: primary_format,
                split: true,
                unverified_shared_parent: binding.unverified_shared_parent(),
            }],
        }
    } else {
        archive_entries(slots.iter().map(|&i| binding.objects[i].name.as_str()))?
    };
    Ok(DownloadBatch {
        root,
        identity,
        archives,
        transfers,
        files,
        owned,
        manifests,
        _lease: lease,
        entries,
        selected_sets,
        external_zips: BTreeSet::new(),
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
    fn rate_limit_stamp_rounds_up_past_the_precise_deadline() {
        let now = UNIX_EPOCH + Duration::from_millis(100_900);
        let error = provider_http_error_at(429, Some(5), now).unwrap();
        let deadline = download_issue_deadline(&error).unwrap();
        assert_eq!(deadline, now + Duration::from_secs(5));
        let queue::Phase::DownloadFailed(queue::DownloadFailure::RateLimited { retry_after }) =
            download_issue_phase(&error).unwrap()
        else {
            panic!("expected persisted cooldown");
        };
        assert_eq!(retry_after, 106);
        assert!(retry_after > unix_secs_ceil(deadline).saturating_sub(1));
        assert!(!queue::Phase::DownloadFailed(queue::DownloadFailure::RateLimited { retry_after })
            .download_retry_allowed(105));
    }

    #[test]
    fn overflowing_retry_after_does_not_collapse_to_immediate_retry() {
        let now = UNIX_EPOCH + Duration::from_secs(10);
        // Non-sentinel delay that still overflows SystemTime::checked_add.
        let error = provider_http_error_at(429, Some(u64::MAX - 1), now).unwrap();
        assert!(download_issue_deadline(&error).is_none());
        let queue::Phase::DownloadFailed(queue::DownloadFailure::RateLimited { retry_after }) =
            download_issue_phase(&error).unwrap()
        else {
            panic!("expected persisted cooldown");
        };
        assert_eq!(retry_after, u64::MAX);
        assert_eq!(
            download_retry::retry_action(
                queue::Phase::DownloadFailed(queue::DownloadFailure::RateLimited { retry_after }),
                true,
                &download_retry::DownloadRetryPolicy::default(),
                0,
                unix_secs_ceil(now),
                1.0,
            ),
            download_retry::RetryAction::GiveUp
        );
    }

    #[test]
    fn only_short_bodies_with_the_requested_extent_are_connection_failures() {
        let check = |header, len| validate_range_response(206, Some(header), len, &(4..8), 10, false);
        assert_eq!(check("bytes 4-7/10", 2).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(check("bytes 0-3/10", 2).unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(check("bytes 4-7/10", 5).unwrap_err().kind(), io::ErrorKind::InvalidData);
        check("bytes 4-7/10", 4).unwrap();
    }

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
    fn binding_confirmation_persists_the_selected_group_before_any_download() {
        with_root(|root| {
            let mut game = fixture().object;
            game.name = "game.zip".into();
            game.item = "game".into();
            let mut patch = game.clone();
            patch.name = "patch.zip".into();
            patch.item = "patch".into();
            let legacy = Binding::new(vec![game.clone(), patch]).unwrap();
            let fingerprint = legacy.cache_id();
            let key = "a".repeat(64);
            let path = root.join("bindings");
            let store = BindingStore::new(path.clone());
            store.save(&key, &legacy).unwrap();
            let reopened = BindingStore::new(path.clone()).load(&key).unwrap().unwrap();
            assert_eq!(reopened.preferred_group(), None);
            assert!(reopened.group_entry(None).is_err());
            assert!(reopened.clone().with_preferred_group(2).is_err());
            store.save(&key, &reopened.with_preferred_group(1).unwrap()).unwrap();
            let reopened = BindingStore::new(path).load(&key).unwrap().unwrap();
            assert_eq!(reopened.cache_id(), fingerprint);
            assert_eq!(reopened.preferred_group(), Some(1));
            assert_eq!(reopened.selected_objects(reopened.preferred_group()).unwrap()[0].item, "patch");
            assert_eq!(Binding::new(vec![game]).unwrap().group_entry(None).unwrap(), 0);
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
                for (idx, object) in binding.objects().iter().enumerate() {
                    assert!(progress.iter().any(|event| {
                        event.parts.get(idx).is_some_and(|p| {
                            p.index == idx && p.phase == PartPhase::Downloading && p.verified == 0
                        })
                    }));
                    assert!(progress.iter().any(|event| {
                        event.parts.get(idx).is_some_and(|p| {
                            p.index == idx && p.phase == PartPhase::Done && p.verified == object.length
                        })
                    }));
                }
                assert_eq!(batch.files().len(), files.len());
                assert!(progress.iter().all(|p| p.total == total && p.parts.len() == files.len()));
                let last = progress.last().unwrap();
                assert_eq!(last.verified, total);
                assert_eq!(last.total, total);
                assert_eq!(last.active, None);
                assert!(last.parts.iter().enumerate().all(|(idx, p)| {
                    p.index == idx && p.phase == PartPhase::Done && p.verified == binding.objects()[idx].length
                }));
                drop(batch);
                let mut cache_hit = Vec::new();
                let _ = download_with_progress(&cache, &binding, &Source, &cancel, |p| cache_hit.push(p)).unwrap();
                assert_eq!(cache_hit.len(), files.len());
                assert!(cache_hit.iter().all(|p| p.active.is_none()));
            });
        }
    }

    #[test]
    fn legacy_unproven_groups_need_reselection_even_when_names_are_contiguous() {
        for provider in [Provider::GoogleDrive, Provider::OneDrive] {
            let names = ["folder.7z.001", "folder.7z.002"];
            let objects = names.into_iter().enumerate().map(|(i, name)| {
                let mut obj = fixture().object;
                obj.provider = provider;
                obj.name = name.into();
                obj.item = i.to_string();
                obj.parent_key = None;
                obj
            }).collect::<Vec<_>>();
            let binding = Binding::new(objects.clone()).unwrap();
            assert!(is_incomplete_volumes(&binding.selected_objects(Some(0)).unwrap_err()));
            let older_wire = serde_json::to_string(&binding).unwrap();
            assert!(!older_wire.contains("parent_key"));
            let restored: Binding = serde_json::from_str(&older_wire).unwrap();
            assert_eq!(restored.cache_id(), binding.cache_id());
            assert!(restored.verify().is_ok());
            with_root(|root| {
                let cache = root.join("cache");
                let err = reopen_batch(&cache, &restored, &AtomicBool::new(false)).err().unwrap();
                assert!(is_incomplete_volumes(&err));
                assert!(!cache.exists());
            });
            let mut revised = objects;
            revised[0].parent_key = Some("a".repeat(64));
            revised[1].parent_key = Some("c".repeat(64));
            let bad = Binding::new(revised.clone()).unwrap();
            assert!(is_incomplete_volumes(&bad.group_entry(None).unwrap_err()));
            revised[1].parent_key = revised[0].parent_key.clone();
            let confirmed = BindingPreview::new(revised).unwrap();
            assert_eq!(confirmed.binding.group_entry(None).unwrap(), 0);
        }
    }

    #[test]
    fn folder_preview_lists_broken_groups_without_binding_them_or_renumbering_valid_objects() {
        let names=["valid.7z.002","brk.part1.rar","other.zip","valid.7z.001","brk.part3.rar"];
        let objects=names.into_iter().enumerate().map(|(i,name)|{
            let mut obj=fixture().object;obj.name=name.into();obj.item=i.to_string();obj
        }).collect::<Vec<_>>();
        assert!(Binding::new(objects.clone()).is_err());
        let plan=BindingPreview::new(objects).unwrap();
        assert_eq!(plan.unavailable,["brk.part1.rar"]);
        assert_eq!(plan.binding.objects().iter().map(|o|o.item.as_str()).collect::<Vec<_>>(),["0","2","3"]);
        let groups=plan.binding.groups().unwrap();
        assert_eq!((groups[0].entry,&groups[0].members[..]),(2,&[2,0][..]));
        assert_eq!(groups[1].entry,1);
        assert!(plan.binding.selected_objects(None).is_err());
        assert_eq!(plan.binding.selected_objects(Some(2)).unwrap().iter().map(|o|o.item.as_str()).collect::<Vec<_>>(),["0","3"]);
        assert!(archive_entries(["missing.7z.002","other.zip"]).is_err());
        assert!(archive_entries(["old.rar","old.r01"]).is_err());
        assert!(archive_entries(["ambiguous.zip","ambiguous.zip.001"]).is_err());
        assert!(archive_entries(["part.part01.rar","part.part2.rar"]).is_err());
    }

    fn zip_terminal(disk:u16)->Vec<u8>{
        let mut bytes=b"tail".to_vec();
        let mut record=[0u8;22];
        record[..4].copy_from_slice(b"PK\x05\x06");
        record[4..6].copy_from_slice(&disk.to_le_bytes());
        bytes.extend(record);
        bytes
    }

    #[test]
    fn chosen_group_keeps_manifest_offsets_and_opens_only_the_single_system_entry() {
        struct Source {
            bytes:Vec<Vec<u8>>,
            reads:std::sync::Mutex<Vec<usize>>,
        }
        impl ArchiveSource for Source {
            fn refresh(&self,o:&RemoteObject)->io::Result<RemoteObject>{Ok(o.clone())}
            fn read_range(&self,o:&RemoteObject,r:Range<u64>)->io::Result<Vec<u8>>{
                let slot=o.item.parse::<usize>().unwrap();
                self.reads.lock().unwrap().push(slot);
                Ok(self.bytes[slot][r.start as usize..r.end as usize].to_vec())
            }
        }
        for (names,bytes,entry) in [
            (["split.7z.002","other.zip","split.7z.001"],[b"next-volume".to_vec(),b"PK\x03\x04other".to_vec(),b"7z\xBC\xAF'\x1Cfirst".to_vec()],2),
            (["split.z01","other.zip","split.zip"],[b"PK\x07\x08data".to_vec(),b"PK\x03\x04other".to_vec(),zip_terminal(1)],2),
            (["split.part2.rar","other.zip","split.part1.rar"],[b"part-two".to_vec(),b"PK\x03\x04other".to_vec(),b"Rar!\x1A\x07\x00one".to_vec()],2),
            (["split.r00","other.zip","split.rar"],[b"next-volume".to_vec(),b"PK\x03\x04other".to_vec(),b"Rar!\x1A\x07\x00first".to_vec()],2),
        ]{
            let binding=Binding::new(names.into_iter().enumerate().map(|(i,name)|{
                let mut obj=fixture().object;obj.name=name.into();obj.item=i.to_string();obj.length=bytes[i].len() as u64;
                obj.sha256=Some(format!("{:x}",Sha256::digest(&bytes[i])));obj
            }).collect()).unwrap();
            let remote=Source{bytes:bytes.into(),reads:Default::default()};
            with_root(|data|{
                let cache=data.join("downloads");
                let stop=AtomicBool::new(false);
                // Keep the independent group's already verified cache; using
                // the multipart group must not touch that unrelated occupant.
                let other=download_group_with_progress(&cache,&binding,1,&remote,&stop,|_|{}).unwrap();
                let other_path=other.files()[0].clone();
                drop(other);
                remote.reads.lock().unwrap().clear();
                let group=download_group_with_progress(&cache,&binding,entry,&remote,&stop,|_|{}).unwrap();
                let mut reads = remote.reads.lock().unwrap().clone();
                reads.sort_unstable();
                assert_eq!(reads,[0,2]);
                assert_eq!(group.group_count(),1);
                let names=group.files().iter().map(|f|f.file_name().unwrap().to_str().unwrap()).collect::<Vec<_>>();
                assert!(!names.contains(&"other.zip"));
                assert!(group.files().windows(2).all(|p|p[0].parent()==p[1].parent()));
                let mut opened=Vec::new();
                group.dispatch_opener(0,|path|opened.push(path.to_owned())).unwrap();
                assert_eq!(opened.len(),1);
                assert_eq!(opened[0].file_name().unwrap(),binding.objects()[entry].name.as_str());
                let managed=group.managed_inputs(0).unwrap();
                assert_eq!(managed.len(),1);
                assert_eq!(managed[0].parts.len(),2);
                assert_eq!(managed[0].entry,binding.objects()[entry].cache_name());
                let checkpoints=cache.join(binding.cache_id().to_string()).join("transfers");
                assert!(checkpoints.join("0.json").exists() && checkpoints.join("2.json").exists());
                drop(group);
                let resumed=reopen_group_batch(&cache,&binding,entry,&stop).unwrap();
                assert_eq!(resumed.files().len(),2);
                resumed.cleanup_after_success().unwrap();
                assert_eq!(fs::read(&other_path).unwrap(),remote.bytes[1]);
                drop(resumed);
                discard_downloads(data, &binding, None).unwrap();
                assert!(!other_path.exists());
                assert!(!checkpoints.exists());
                let complementary=binding.clone().with_selected_groups(vec![entry,1],entry).unwrap();
                let batch=download_group_with_progress(&cache,&complementary,entry,&remote,&stop,|_|{}).unwrap();
                // In particular, the extra archive is not disk 3 of the
                // two-disk classic ZIP. Externally the primary opener stays single.
                assert_eq!(batch.opening_entries().unwrap().len(),1);
                let managed=batch.managed_inputs(0).unwrap();
                assert_eq!(managed.len(),2);
                assert_eq!(managed[0].entry,binding.objects()[entry].cache_name());
                assert_eq!(managed[0].parts.len(),2);
                assert_eq!(managed[1].entry,"other.zip");
                assert_eq!(managed[1].parts.len(),1);
            });
        }
    }

    #[test]
    fn lone_numbered_zip_uses_one_explicit_system_entry_not_native_install() {
        let mut source = fixture();
        source.object.name = "game.zip.001".into();
        source.data = b"PK\x03\x04first-volume".to_vec();
        source.object.length = source.data.len() as u64;
        source.object.sha256 = Some(format!("{:x}", Sha256::digest(&source.data)));
        let binding = Binding::new(vec![source.object.clone()]).unwrap();
        assert!(binding.groups().unwrap()[0].external_required());
        with_root(|root| {
            let batch = download_group_with_progress(
                &root.join("cache"), &binding, 0, &source, &AtomicBool::new(false), |_| {},
            ).unwrap();
            assert!(batch.external_required());
            let mut opened = Vec::new();
            batch.dispatch_opener(0, |path| opened.push(path.to_owned())).unwrap();
            assert_eq!(opened, batch.files());
            assert_eq!(opened[0].file_name().unwrap(), "game.zip.001");
        });
    }

    #[test]
    fn verified_password_zip_enables_only_its_group_and_only_for_the_typed_reason() {
        let mut source = fixture();
        source.object.name = "password.zip".into();
        source.data = include!("../../../crates/maltoria-saves/src/archive_install/password-zip.inc").to_vec();
        source.object.length = source.data.len() as u64;
        source.object.sha256 = Some(format!("{:x}", Sha256::digest(&source.data)));
        let binding = Binding::new(vec![source.object.clone()]).unwrap();
        with_root(|root| {
            let stop = AtomicBool::new(false);
            let mut batch = download_group_with_progress(
                &root.join("cache"), &binding, 0, &source, &stop, |_| {},
            ).unwrap();
            let library = root.join("library");
            fs::create_dir(&library).unwrap();
            let unclassified = io::Error::new(io::ErrorKind::Unsupported, "not a classified ZIP");
            assert!(!batch.allow_external_zip(0, &unclassified));
            assert!(batch.dispatch_opener(0, |_| panic!("unclassified ZIP must not open")).is_err());
            let exact = maltoria_saves::archive_install::prepare_archives(
                &batch.checked_group_files(0).unwrap(), &library, &stop,
            ).err().unwrap();
            assert!(!batch.allow_external_zip(1, &exact));
            assert!(batch.allow_external_zip(0, &exact));
            let mut opened = Vec::new();
            batch.dispatch_opener(0, |path| opened.push(path.to_owned())).unwrap();
            assert_eq!(opened, batch.files());
            assert!(fs::read_dir(&library).unwrap().next().is_none());
        });
    }

    #[test]
    fn split_zip_terminal_records_missing_disks_before_open() {
        with_root(|root|{
            let head=root.join("physical.z01");
            let end=root.join("physical.zip");
            fs::write(&head,b"PK\x07\x08payload").unwrap();
            fs::write(&end,zip_terminal(2)).unwrap(); // Third disk claimed, only two supplied.
            assert!(is_incomplete_volumes(&matches_archive_signature(&end,&[head,end.clone()]).unwrap_err()));
            assert!(is_incomplete_volumes(&matches_archive_signature(&end,std::slice::from_ref(&end)).unwrap_err()));
        });
    }

    #[test]
    fn drive_aliases_use_separate_remote_and_local_byte_limits() {
        let preview = |remote_len: usize, brackets: usize| {
            let mut item = fixture().object;
            item.name = format!("{}{}.rar", "a".repeat(remote_len - brackets - 4), "<".repeat(brackets));
            BindingPreview::new(vec![item])
        };
        for (remote, brackets, local) in [(200, 2, 204), (199, 28, 255)] {
            let binding = preview(remote, brackets).unwrap().binding;
            assert_eq!(binding.objects()[0].cache_name().len(), local);
            assert_eq!(binding.group_entry(None).unwrap(), 0);
        }
        assert!(preview(201, 2).is_err());
        assert!(preview(200, 28).is_err()); // 256 bytes locally
    }

    #[test]
    fn drive_aliases_cannot_merge_volumes_or_bypass_name_checks() {
        let object = |id: &str, name: &str| {
            let mut item = fixture().object;
            item.item = id.into();
            item.name = name.into();
            item
        };
        let first = object("1", "Example<1>_part1.rar");
        let collision = object("2", "example＜1＞_PART1.RAR");
        assert!(BindingPreview::new(vec![first.clone(), collision]).is_err());
        let mut other = object("2", "Example<1>_part2.rar");
        other.parent_key = Some("b".repeat(64));
        assert!(BindingPreview::new(vec![first, other]).is_err());
        for invalid in ["../<test>.zip", "a\\<test>.rar", ".<hidden>.zip", "<bad>:file.zip"] {
            assert!(BindingPreview::new(vec![object("1", invalid)]).is_err());
        }
    }

    #[test]
    fn drive_angle_bracket_volumes_keep_remote_names_through_resume_and_discard() {
        struct Source;
        impl ArchiveSource for Source {
            fn refresh(&self, item: &RemoteObject) -> io::Result<RemoteObject> {
                assert!(item.name.contains("<TEST_EDITION>"));
                Ok(item.clone())
            }
            fn read_range(&self, _: &RemoteObject, range: Range<u64>) -> io::Result<Vec<u8>> {
                Ok(b"Rar!\x1a\x07\x00data"[range.start as usize..range.end as usize].to_vec())
            }
        }
        let objects = [3, 1, 2].map(|part| {
            let mut item = fixture().object;
            item.item = part.to_string();
            item.name = format!("示例～测试～<TEST_EDITION>V1_1_part{part}.rar");
            let bytes = b"Rar!\x1a\x07\x00data";
            item.length = bytes.len() as u64;
            item.sha256 = Some(format!("{:x}", Sha256::digest(bytes)));
            item
        });
        let preview = BindingPreview::new(objects.to_vec()).unwrap();
        assert_eq!(preview.binding.objects(), &objects);
        assert_eq!(preview.binding.group_entry(None).unwrap(), 1);
        assert_eq!(preview.binding.groups().unwrap()[0].members, [1, 2, 0]);
        let binding = preview.binding.with_selected_groups(vec![1], 1).unwrap();
        with_root(|data| {
            let cache = data.join("downloads");
            let stop = AtomicBool::new(false);
            let batch = download_group_with_progress(&cache, &binding, 1, &Source, &stop, |_| {}).unwrap();
            let files = batch.files().to_vec();
            drop(batch);
            let resumed = reopen_group_batch(&cache, &binding, 1, &stop).unwrap();
            let (entry, parts) = resumed.external_inputs(0).unwrap();
            assert_eq!(entry, "示例～测试～＜TEST_EDITION＞V1_1_part1.rar");
            let ws = maltoria_saves::archive_install::external::Workspace::prepare(
                data, Uuid::new_v4(), entry.clone(), parts, &stop,
            ).unwrap();
            let opener = ws.dispatch_path().unwrap();
            assert_eq!(opener.file_name().unwrap(), entry.as_str());
            for part in 1..=3 {
                assert!(opener.with_file_name(entry.replace("part1", &format!("part{part}"))).is_file());
            }
            let key = "c".repeat(64);
            remember_extraction(data, &key, &ws).unwrap();
            drop(ws);
            drop(resumed);
            discard_downloads(data, &binding, Some(&key)).unwrap();
            assert!(!opener.exists() && files.iter().all(|p| !p.exists()));
        });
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
            src.object.parent_key = None;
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
    fn reserved_resume_reuses_only_unchanged_completed_parts_and_manifests() {
        with_root(|root| {
            let src = fixture();
            let item = &src.object;
            let dest = root.join(&item.name);
            let verified = root.join("0.verified.json");
            fs::write(&dest, &src.data).unwrap();
            let mut file = regular(&dest).unwrap();
            let before = file.metadata().unwrap();
            let mut record = Checkpoint {
                length: item.length,
                sha256: item.sha256.clone().unwrap(),
                published_node: Some((before.dev(), before.ino())),
            };
            atomic_json(&verified, &record).unwrap();
            let cancel = AtomicBool::new(false);
            let credit = budget_credit(root, root, 0, item, &cancel).unwrap();
            assert_eq!(credit.bytes, item.length);
            let completed = credit.completed.as_deref();
            assert!(cached_matches(&file, &before, &record, item, completed, &cancel).unwrap());
            assert_eq!(file.stream_position().unwrap(), 0, "completed part was read twice");

            let digest = std::mem::take(&mut record.sha256);
            atomic_json(&verified, &record).unwrap();
            assert!(cached(&dest, &verified, root, item, false, completed, &cancel).is_err());
            record.sha256 = digest;
            atomic_json(&verified, &record).unwrap();

            fs::write(&dest, vec![0u8; src.data.len()]).unwrap();
            file.set_modified(std::time::UNIX_EPOCH).unwrap();
            assert!(cached(&dest, &verified, root, item, false, completed, &cancel).is_err());
            fs::rename(&dest, root.join("original")).unwrap();
            fs::write(&dest, vec![1u8; src.data.len()]).unwrap();
            assert!(cached(&dest, &verified, root, item, false, completed, &cancel).is_err());
        });
    }

    #[test]
    fn reserved_resume_reuses_only_an_unchanged_verified_prefix() {
        with_root(|root| {
            let mut src = fixture();
            src.object.quick_xor = Some(String::new());
            src.object.quick_xor = ArchiveHash::read(&src.data[..], &src.object).unwrap().quick_xor();
            let item = &src.object;
            let id = Uuid::new_v4();
            let path = root.join(format!("partial-{id}"));
            fs::write(&path, &src.data[..37]).unwrap();
            let initial = ArchiveHash::read(&src.data[..37], item).unwrap();
            let mut old = checkpoint_state(&regular(&path).unwrap(), id, &initial).unwrap();
            atomic_json(&root.join("0.json"), &old).unwrap();
            let cancel = AtomicBool::new(false);
            let credit = budget_credit(root, root, 0, item, &cancel).unwrap();
            assert_eq!(credit.bytes, 37);
            let prefix = credit.prefix.as_deref();
            let mut file = regular(&path).unwrap();
            let mut hash = resume_hash(&file, &old, item, &src, prefix, &cancel).unwrap().unwrap();
            assert_eq!(file.stream_position().unwrap(), 0, "prefix was read twice");
            hash.update(&src.data[37..]);
            assert!(hash.matches(item));

            let digest = std::mem::take(&mut old.sha256);
            assert!(resume_hash(&file, &old, item, &src, prefix, &cancel).unwrap().is_none());
            old.sha256 = digest;

            // Same inode and size, but different bytes. Force a distinct
            // timestamp even on filesystems with coarse clock resolution.
            fs::write(&path, [0u8; 37]).unwrap();
            file.set_modified(std::time::UNIX_EPOCH).unwrap();
            assert!(resume_hash(&file, &old, item, &src, prefix, &cancel).unwrap().is_none());
            assert_eq!(file.stream_position().unwrap(), 37);

            fs::write(&path, &src.data[..42]).unwrap();
            assert_eq!(budget_credit(root, root, 0, item, &cancel).unwrap().bytes, 0);
            let file = regular(&path).unwrap();
            let hash = resume_hash(&file, &old, item, &src, prefix, &cancel).unwrap().unwrap();
            assert_eq!(hash.length, 42);
        });
    }

    #[test]
    fn unlink_removes_interrupted_download_and_preserves_foreign_files() {
        with_root(|root| {
            let mut src = fixture();
            src.data = vec![9; CHUNK as usize + 7];
            src.object.length = src.data.len() as u64;
            src.object.sha256 = Some(format!("{:x}", Sha256::digest(&src.data)));
            let b = Binding::new(vec![src.object.clone()]).unwrap();
            let cache = root.join("downloads");
            let cancel = AtomicBool::new(false);
            assert!(download(&cache, &b, &src, &cancel, |_, _| {
                cancel.store(true, Ordering::Relaxed)
            }).is_err());
            let work = cache.join(b.id.to_string()).join("transfers");
            let cp: PartialState = read_json(&work.join("0.json"), 1024).unwrap().unwrap();
            let partial = work.join(format!("partial-{}", cp.file));
            assert!(partial.exists());
            let foreign = work.join("user.zip");
            fs::write(&foreign, b"keep").unwrap();
            discard_downloads(root, &b, None).unwrap();
            discard_downloads(root, &b, None).unwrap();
            assert!(!partial.exists() && !work.join("0.json").exists());
            assert_eq!(fs::read(foreign).unwrap(), b"keep");
        });
    }

    #[test]
    fn unlink_refuses_active_or_modified_downloads() {
        with_root(|root| {
            let src = fixture();
            let b = Binding::new(vec![src.object.clone()]).unwrap();
            let batch = download(&root.join("downloads"), &b, &src, &AtomicBool::new(false), |_, _| {}).unwrap();
            let path = batch.files()[0].clone();
            assert!(discard_downloads(root, &b, None).is_err());
            drop(batch);
            let replacement = vec![1; src.data.len()];
            fs::write(&path, &replacement).unwrap();
            assert!(discard_downloads(root, &b, None).is_err());
            assert_eq!(fs::read(path).unwrap(), replacement);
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
            parent_key: Some("a".repeat(64)),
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
            let work = downloaded.parent().unwrap().parent().unwrap().join("transfers");
            let unrelated = downloaded.with_file_name("external-extraction.exe");
            fs::write(&unrelated, b"retain").unwrap();
            batch.cleanup_after_success().unwrap();
            batch.cleanup_after_success().unwrap();
            assert!(!downloaded.exists());
            assert_eq!(fs::read(&unrelated).unwrap(), b"retain");
            assert!(!work.join("0.verified.json").exists());
            assert!(!work.join("0.json").exists());
            drop(batch);
            let reopened = reopen_for_cleanup(&cache, &binding, Some(0), &AtomicBool::new(false)).unwrap();
            reopened.cleanup_after_success().unwrap();
        });
    }
    #[test]
    fn managed_retry_rechecks_bytes_after_metadata_only_change() {
        with_root(|root| {
            let mut source = fixture();
            source.object.name = "game.rar".into();
            source.data[..8].copy_from_slice(b"Rar!\x1a\x07\x01\x00");
            source.object.sha256 = Some(format!("{:x}", Sha256::digest(&source.data)));
            let binding = Binding::new(vec![source.object.clone()]).unwrap();
            let stop = AtomicBool::new(false);
            let batch = download(&root.join("cache"), &binding, &source, &stop, |_, _| {}).unwrap();
            let path = &batch.files()[0];
            let before = fs::metadata(path).unwrap();
            // Simulate a ctime-only change while the prompt is open.
            fs::set_permissions(path, fs::Permissions::from_mode(0o400)).unwrap();
            assert!(batch.managed_inputs(0).is_err());
            fs::set_permissions(path, before.permissions()).unwrap();
            assert!(!unchanged(&before, &fs::metadata(path).unwrap()));
            let group = batch.managed_inputs(0).unwrap().remove(0);
            let ws = maltoria_saves::archive_install::external::Workspace::prepare(
                root, Uuid::new_v4(), group.entry, group.parts, &stop,
            ).unwrap();
            drop(ws);
            // Even a same-size edit with the original mtime cannot pass staging.
            source.data[10] ^= 1;
            fs::write(path, &source.data).unwrap();
            File::options().write(true).open(path).unwrap().set_modified(before.modified().unwrap()).unwrap();
            let group = batch.managed_inputs(0).unwrap().remove(0);
            assert!(maltoria_saves::archive_install::external::Workspace::prepare(
                root, Uuid::new_v4(), group.entry, group.parts, &stop,
            ).is_err());
            assert!(path.is_file());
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
    fn partial_cleanup_before_restart_cleans_remaining_parts_and_manifests() {
        struct SplitSource(Vec<Vec<u8>>);
        impl ArchiveSource for SplitSource {
            fn refresh(&self, o: &RemoteObject) -> io::Result<RemoteObject> { Ok(o.clone()) }
            fn read_range(&self, o: &RemoteObject, r: Range<u64>) -> io::Result<Vec<u8>> {
                let slot = o.item.parse::<usize>().unwrap();
                Ok(self.0[slot][r.start as usize..r.end as usize].to_vec())
            }
        }
        with_root(|root| {
            let payloads = vec![b"7z\xBC\xAF'\x1Cpart-one".to_vec(), b"part-two".to_vec()];
            let objects = ["game.7z.001", "game.7z.002"].into_iter().enumerate().map(|(i, name)| {
                let mut obj = fixture().object;
                obj.name = name.into();
                obj.item = i.to_string();
                obj.length = payloads[i].len() as u64;
                obj.sha256 = Some(format!("{:x}", Sha256::digest(&payloads[i])));
                obj
            }).collect::<Vec<_>>();
            let binding = Binding::new(objects).unwrap();
            let cache = root.join("cache");
            let source = SplitSource(payloads);
            let cancel = AtomicBool::new(false);
            let batch = download_group_with_progress(&cache, &binding, 0, &source, &cancel, |_| {}).unwrap();
            let part0 = batch.files()[0].clone();
            let part1 = batch.files()[1].clone();
            let work = cache.join(binding.cache_id().to_string()).join("transfers");
            let unrelated = part0.with_file_name("extracted-game.exe");
            fs::write(&unrelated, b"keep").unwrap();
            drop(batch);
            // Simulate an earlier cleanup pass that removed part 0 before failing
            // or restarting ahead of part 1 and manifest retirement.
            fs::remove_file(&part0).unwrap();
            assert!(work.join("0.verified.json").exists());
            assert!(work.join("0.json").exists());
            let reopened = reopen_for_cleanup(&cache, &binding, Some(0), &cancel).unwrap();
            reopened.cleanup_after_success().unwrap();
            assert!(!part0.exists());
            assert!(!part1.exists());
            assert!(!work.join("0.verified.json").exists());
            assert!(!work.join("0.json").exists());
            assert!(!work.join("1.verified.json").exists());
            assert!(!work.join("1.json").exists());
            assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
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
    #[test]
    fn damaged_tail_resumes_on_first_retry_without_empty_files() {
        with_root(|root| {
            let mut source=fixture();
            source.data=vec![11;CHUNK as usize+7];
            source.object.length=source.data.len() as u64;
            source.object.sha256=Some(format!("{:x}", Sha256::digest(&source.data)));
            let binding=Binding::new(vec![source.object.clone()]).unwrap();
            let cache=root.join("cache");
            let cancel=AtomicBool::new(false);
            let budget=std::sync::Arc::new(space_budget::DiskBudget::default());
            let run=||download_group_reserved(&cache,&binding,0,&source,&cancel,&budget,Uuid::new_v4(),|p|{if p.verified==CHUNK {cancel.store(true, Ordering::Relaxed);}});
            assert!(matches!(run(),Err(e) if e.kind()==io::ErrorKind::Interrupted));
            let work=cache.join(binding.id.to_string()).join("transfers");
            let cp=read_json::<PartialState>(&work.join("0.json"),1024).unwrap().unwrap();
            let old=work.join(format!("partial-{}",cp.file));
            OpenOptions::new().append(true).open(&old).unwrap().write_all(b"bad").unwrap();
            cancel.store(false,Ordering::Relaxed);
            let retry=|| download_group_reserved(&cache,&binding,0,&source,&cancel,&budget,Uuid::new_v4(),|_|{});
            let resumed=retry().unwrap();
            let empty=fs::read_dir(&work).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("partial-") && e.metadata().unwrap().len()==0).count();
            assert_eq!(empty,0);
            assert_eq!(fs::read(&resumed.files()[0]).unwrap(),source.data);
        });
    }

    #[test]
    fn multipart_download_runs_parts_concurrently_and_aborts_siblings_on_error() {
        use std::sync::Barrier;
        struct ConcurrentSource {
            payloads: Vec<Vec<u8>>,
            barrier: Barrier,
            in_flight: AtomicUsize,
            peak: AtomicUsize,
            fail_slot: Option<usize>,
        }
        impl ArchiveSource for ConcurrentSource {
            fn refresh(&self, o: &RemoteObject) -> io::Result<RemoteObject> {
                if self.fail_slot == o.item.parse::<usize>().ok() {
                    let mut changed = o.clone();
                    changed.revision = "changed".into();
                    return Ok(changed);
                }
                Ok(o.clone())
            }
            fn read_range(&self, o: &RemoteObject, r: Range<u64>) -> io::Result<Vec<u8>> {
                let slot = o.item.parse::<usize>().unwrap();
                let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                self.peak.fetch_max(now, Ordering::SeqCst);
                if slot < PART_CONCURRENCY && self.fail_slot.is_none() {
                    self.barrier.wait();
                }
                let bytes = self.payloads[slot][r.start as usize..r.end as usize].to_vec();
                self.in_flight.fetch_sub(1, Ordering::SeqCst);
                Ok(bytes)
            }
        }
        let payloads: Vec<Vec<u8>> = (0..4)
            .map(|i| {
                let mut data = if i == 0 { b"7z\xBC\xAF'\x1C".to_vec() } else { Vec::new() };
                data.extend(vec![(i as u8) + 1; 64]);
                data
            })
            .collect();
        let objects: Vec<RemoteObject> = (0..4)
            .map(|i| {
                let mut obj = fixture().object;
                obj.name = format!("game.7z.{:03}", i + 1);
                obj.item = i.to_string();
                obj.length = payloads[i].len() as u64;
                obj.sha256 = Some(format!("{:x}", Sha256::digest(&payloads[i])));
                obj
            })
            .collect();
        let binding = Binding::new(objects).unwrap();
        with_root(|root| {
            let source = ConcurrentSource {
                payloads: payloads.clone(),
                barrier: Barrier::new(PART_CONCURRENCY),
                in_flight: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
                fail_slot: None,
            };
            let cache = root.join("cache");
            let cancel = AtomicBool::new(false);
            let budget = std::sync::Arc::new(space_budget::DiskBudget::default());
            let mut max_downloading = 0usize;
            let batch = download_group_reserved(
                &cache,
                &binding,
                0,
                &source,
                &cancel,
                &budget,
                Uuid::new_v4(),
                |p| {
                    let active = p.parts.iter().filter(|part| part.phase == PartPhase::Downloading).count();
                    max_downloading = max_downloading.max(active);
                },
            )
            .unwrap();
            assert_eq!(source.peak.load(Ordering::SeqCst), PART_CONCURRENCY);
            assert!(max_downloading >= 2);
            let names: Vec<_> = batch
                .files()
                .iter()
                .map(|p| p.file_name().unwrap().to_str().unwrap())
                .collect();
            assert_eq!(names, ["game.7z.001", "game.7z.002", "game.7z.003", "game.7z.004"]);
            for (i, path) in batch.files().iter().enumerate() {
                assert_eq!(fs::read(path).unwrap(), payloads[i]);
            }
            drop(batch);

            let failing = ConcurrentSource {
                payloads: payloads.clone(),
                barrier: Barrier::new(1),
                in_flight: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
                fail_slot: Some(2),
            };
            let err = download_group_reserved(
                &root.join("cache-fail"),
                &binding,
                0,
                &failing,
                &cancel,
                &budget,
                Uuid::new_v4(),
                |_| {},
            )
            .err()
            .unwrap();
            assert_eq!(download_issue_phase(&err), Some(queue::Phase::SourceChanged));
        });
    }

    #[test]
    fn split_rar_variants_group_by_separator_and_reject_gaps() {
        let under = archive_entries(["bundle_part2.rar", "bundle_part1.rar", "bundle_part3.rar"]).unwrap();
        assert_eq!(under.groups.len(), 1);
        assert_eq!(under.groups[0].entry, 1);
        assert_eq!(under.groups[0].members, vec![1, 0, 2]);
        assert!(under.groups[0].external_required());

        let dash = archive_entries(["bundle-part01.rar", "bundle-part02.rar"]).unwrap();
        assert_eq!(dash.groups.len(), 1);
        assert_eq!(dash.groups[0].entry, 0);
        assert_eq!(dash.groups[0].members, vec![0, 1]);

        let space = archive_entries(["bundle part1.rar", "bundle part2.rar"]).unwrap();
        assert_eq!(space.groups.len(), 1);
        assert_eq!(space.groups[0].entry, 0);
        assert_eq!(space.groups[0].members, vec![0, 1]);

        let gapped = archive_entries(["bundle_part1.rar", "bundle_part3.rar"]);
        assert!(gapped.is_err());
    }

    #[test]
    fn binding_selected_groups_persists_and_stages_multiple_groups_with_single_opener() {
        with_root(|root| {
            let mut v1 = fixture().object;
            v1.name = "vol1.rar".into();
            v1.item = "v1".into();
            let mut v2 = v1.clone();
            v2.name = "vol2.rar".into();
            v2.item = "v2".into();
            let mut extra = v1.clone();
            extra.name = "extra.zip".into();
            extra.item = "extra".into();
            let binding = Binding::new(vec![v1, v2, extra]).unwrap();
            let key = "b".repeat(64);
            let path = root.join("bindings");
            let store = BindingStore::new(path.clone());
            let multi = binding.with_selected_groups(vec![0, 1], 0).unwrap();
            store.save(&key, &multi).unwrap();
            let reopened = BindingStore::new(path).load(&key).unwrap().unwrap();
            assert_eq!(reopened.preferred_group(), Some(0));
            assert_eq!(reopened.selected_groups(), vec![0, 1]);
            let selected = reopened.selected_objects(reopened.preferred_group()).unwrap();
            let items: Vec<_> = selected.iter().map(|o| o.item.as_str()).collect();
            assert_eq!(items, ["v1", "v2"]);
            assert!(reopened.clone().with_selected_groups(vec![0, 1], 2).is_err());
        });
    }

    #[test]
    fn force_discard_removes_modified_cache_while_refusing_active_and_preserving_foreign_files() {
        with_root(|root| {
            let src = fixture();
            let b = Binding::new(vec![src.object.clone()]).unwrap();
            let batch = download(&root.join("downloads"), &b, &src, &AtomicBool::new(false), |_, _| {}).unwrap();
            let path = batch.files()[0].clone();
            // Active lease still blocks force discard.
            assert_eq!(force_discard_downloads(root, &b, None).unwrap_err().kind(), io::ErrorKind::WouldBlock);
            drop(batch);
            // Externally modified cached archive and orphaned managed temp files are cleared,
            // while an unrelated foreign file in transfers/ survives untouched.
            fs::write(&path, vec![1; src.data.len()]).unwrap();
            let work = root.join("downloads").join(b.cache_id().to_string()).join("transfers");
            let orphan = work.join(format!("quarantine-{}", Uuid::new_v4()));
            let foreign = work.join("keep-me.txt");
            fs::write(&orphan, b"stale").unwrap();
            fs::write(&foreign, b"user-data").unwrap();
            assert!(discard_downloads(root, &b, None).is_err());
            force_discard_downloads(root, &b, None).unwrap();
            assert!(!path.exists());
            assert!(!orphan.exists());
            assert_eq!(fs::read(&foreign).unwrap(), b"user-data");
        });
    }

    #[test]
    fn resume_hashing_stops_immediately_on_cancel_and_preflight_shortfalls_before_hashing() {
        with_root(|root| {
            let mut src = fixture();
            src.data = vec![5; 512 * 1024];
            src.object.length = src.data.len() as u64;
            src.object.sha256 = Some(format!("{:x}", Sha256::digest(&src.data)));
            let item = &src.object;
            let dest = root.join(&item.name);
            let verified = root.join("0.verified.json");
            fs::write(&dest, &src.data).unwrap();
            let file = regular(&dest).unwrap();
            let before = file.metadata().unwrap();
            let record = Checkpoint {
                length: item.length,
                sha256: item.sha256.clone().unwrap(),
                published_node: Some((before.dev(), before.ino())),
            };
            atomic_json(&verified, &record).unwrap();

            // Pre-cancelled flag aborts budget_credit immediately without hashing.
            let cancelled = AtomicBool::new(true);
            assert_eq!(
                budget_credit(root, root, 0, item, &cancelled).err().unwrap().kind(),
                io::ErrorKind::Interrupted
            );

            // Download with tight DiskBudget fails immediately at preflight with SpaceShortfall.
            let b = Binding::new(vec![src.object.clone()]).unwrap();
            let tiny_budget = std::sync::Arc::new(space_budget::DiskBudget::with_available_limit(1024));
            let err = download_group_reserved(
                &root.join("downloads"),
                &b,
                0,
                &src,
                &AtomicBool::new(false),
                &tiny_budget,
                Uuid::new_v4(),
                |_| {},
            )
            .err()
            .unwrap();
            assert_eq!(err.kind(), io::ErrorKind::StorageFull);
            let shortfall = space_budget::space_shortfall(&err).unwrap();
            assert!(shortfall.required > shortfall.available);
            assert_eq!(shortfall.available, 1024);
        });
    }

    #[test]
    fn shared_google_multipart_binding_persists_unverified_flag_and_rejects_mixed_parents() {
        with_root(|root| {
            let make = |name: &str, item: &str, parent_key: Option<String>| RemoteObject {
                provider: Provider::GoogleDrive,
                account: "acc".into(),
                drive: "personal".into(),
                item: item.into(),
                revision: "r1".into(),
                name: name.into(),
                length: 1024,
                sha256: Some("a".repeat(64)),
                quick_xor: None,
                parent_key,
            };
            // Mixed Some + None parent_key is still rejected as incomplete_volumes.
            let mixed = BindingPreview::new(vec![
                make("game.7z.001", "id1", Some("b".repeat(64))),
                make("game.7z.002", "id2", None),
            ]);
            assert!(is_incomplete_volumes(&mixed.err().unwrap()));

            // All-None Google Drive shared split archive succeeds with unverified_shared_parent = true
            // and survives persistence round-trip.
            let preview = BindingPreview::new(vec![
                make("game.7z.001", "id1", None),
                make("game.7z.002", "id2", None),
            ])
            .unwrap();
            assert!(preview.unverified_shared_parent);
            assert!(preview.binding.unverified_shared_parent());
            let key = "d".repeat(64);
            let store = BindingStore::new(root.join("bindings"));
            let saved_binding = preview.binding.with_preferred_group(0).unwrap();
            store.save(&key, &saved_binding).unwrap();
            let loaded = store.load(&key).unwrap().unwrap();
            assert!(loaded.unverified_shared_parent());
            assert_eq!(loaded.preferred_group(), Some(0));
            assert_eq!(loaded.group_entry(None).unwrap(), 0);
        });
    }
}
