//! GPUI save adapter; filesystem operations are dispatched to blocking workers.
use maltoria_saves::{
    GameIdentity, Inspection, Repository, Trigger,
    identity::{self, CatalogEntry},
    legacy,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;
const MAX_BYTES: u64 = 1 << 30;
const MAX_ITEMS: u64 = 10_000;
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GameKey {
    pub container: String,
    pub id: String,
}
fn base() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or(io::ErrorKind::NotFound)?;
    #[cfg(target_os = "macos")]
    let dir = home.join("Library/Application Support/com.daydalek.Maltoria/Saves");
    #[cfg(not(target_os = "macos"))]
    let dir = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"))
        .join("maltoria/saves");
    Ok(dir)
}
pub(crate) fn store_root() -> io::Result<PathBuf> {
    Ok(base()?.join("repository-v1"))
}
pub(crate) fn store() -> io::Result<Repository> {
    Repository::open(store_root()?)
}
impl GameKey {
    pub fn repository(&self) -> io::Result<PathBuf> {
        let mut h = Sha256::new();
        h.update(self.container.as_bytes());
        h.update([0]);
        h.update(self.id.as_bytes());
        Ok(base()?.join(format!("{:x}", h.finalize())))
    }
}
#[derive(Default)]
pub(crate) struct Settings {
    pub folders: Vec<PathBuf>,
    pub automatic: bool,
}
pub(crate) struct Snapshot {
    pub id: Option<String>,
    pub safety: bool,
    pub directory: PathBuf,
    pub materializable: bool,
    pub bytes: u64,
    pub created_ms: i64,
    pub automatic: bool,
    pub readable: bool,
}
#[derive(Default)]
pub(crate) struct Report {
    pub shortcuts: Vec<identity::presets::Shortcut>,
    pub learned: Vec<PathBuf>,
    pub file_paths: std::collections::BTreeSet<PathBuf>,
    pub captured: Option<String>,
    pub upload_notice: Option<String>,
    pub delivery: Option<maltoria_saves::remote::TransferStats>,
    pub game: Option<GameIdentity>,
    pub settings: Settings,
    pub history: Vec<Snapshot>,
    pub state: Status,
    pub suggestions: Option<Vec<maltoria_saves::discovery::Candidate>>,
    pub empty_review: Option<maltoria_saves::EmptyConfirmation>,
    pub removal_backup: Option<RemovalBackupReceipt>,
}
/// Set only by the new durable manual version path, never by inspect, history,
/// auto-exit, or the ordinary deduplicating Manual action.
pub(crate) struct RemovalBackupReceipt {
    pub game: GameIdentity,
    pub version: String,
    pub proof: maltoria_saves::RemovalSourceProof,
    pub manifest_digest: [u8; 32],
    pub captured_at: std::time::Instant,
}
#[derive(Default, Debug, PartialEq)]
pub(crate) enum Status {
    #[default]
    Unconfigured,
    Empty,
    Changed,
    Current,
    Created,
    Failed(Failure),
}
#[derive(Debug, PartialEq)]
pub(crate) enum Failure {
    RepositoryBusy,
    Unsafe,
    TooLarge,
    Unstable,
    Io(String),
}
pub(crate) fn describe_error(error: &io::Error) -> String {
    if let Some(issue)=error.get_ref().and_then(|e|e.downcast_ref::<maltoria_saves::FilenameIssue>()){
        return match issue {
            maltoria_saves::FilenameIssue::NotPortable(name)=>crate::i18n::s().saves.filename_not_portable(name),
            maltoria_saves::FilenameIssue::Ambiguous(name)=>crate::i18n::s().saves.filename_collision(name),
        };
    }
    if error.get_ref().is_some_and(|e| e.is::<maltoria_saves::identity::ForeignLocation>()) {
        crate::i18n::s().save_identity.folder_owned_elsewhere.to_owned()
    } else {
        error.to_string()
    }
}
impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::WouldBlock { return Self::RepositoryBusy; }
        match e.to_string().as_str() {
            "per-title safety ceiling exceeded" => Self::TooLarge,
            "save source changed before publication"
            | "save file changed during capture"
            | "discovered save location changed"
            | "save profile already configured"
            | "save selection changed before publication"
            | "file size changed"
            | "file grew during capture" => Self::Unstable,
            _ => Self::Io(describe_error(&e)),
        }
    }
}
pub(crate) enum Action {
    Inspect,
    Discover,
    Setup(maltoria_saves::discovery::Candidate, bool),
    PinSuggestion(maltoria_saves::discovery::Candidate),
    SetupPair(maltoria_saves::discovery::Candidate, maltoria_saves::discovery::Candidate, bool),
    PinSuggestionPair(maltoria_saves::discovery::Candidate, maltoria_saves::discovery::Candidate),
    PinMixed(Vec<maltoria_saves::discovery::Candidate>, bool, bool),
    Pin(Vec<PathBuf>),
    PinFiles(Vec<PathBuf>, bool),
    PinSetup(Vec<PathBuf>, bool),
    Unpin(PathBuf),
    Automatic(bool),
    Backup,
    BackupConfirmedEmpty(maltoria_saves::EmptyConfirmation),
    BackupBeforeRemoval {
        expected: GameIdentity,
        approval: Option<maltoria_saves::EmptyConfirmation>,
    },
    Exit,
    CloudExit,
}
pub(crate) fn bgi_pairs(candidates: &[maltoria_saves::discovery::Candidate]) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    for (i, file) in candidates.iter().enumerate().filter(|(_, c)| c.single_file) {
        let Some(name) = file.path.file_name().and_then(|s| s.to_str()) else { continue };
        let dir_name = if name.eq_ignore_ascii_case("bgi.gdb") {
            "UserData"
        } else if name.eq_ignore_ascii_case("bgi_cn.gdb") {
            "UserData_cn_g4c"
        } else {
            continue;
        };
        for (j, dir) in candidates.iter().enumerate().filter(|(_, c)| !c.single_file) {
            if dir.path.parent() == file.path.parent()
                && dir.path.file_name().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case(dir_name))
            {
                pairs.push((i, j));
            }
        }
    }
    pairs
}
fn checked(p: &Path, repo: &Repository) -> Result<(), Failure> {
    let f = p.canonicalize()?;
    let parent = repo.root().parent().ok_or(Failure::Unsafe)?;
    if !(f.is_dir() || f.is_file()) || f == Path::new("/") || f.starts_with(parent) || parent.starts_with(&f) {
        return Err(Failure::Unsafe);
    }
    for system in [
        "/System",
        "/Library",
        "/usr",
        "/bin",
        "/sbin",
        "/etc",
        "/proc",
        "/sys",
        "/dev",
        "/run",
        "/boot",
        "/var/lib",
        "/private/etc",
    ] {
        if f.starts_with(system) {
            return Err(Failure::Unsafe);
        }
    }
    if let Some(home) = std::env::var_os("HOME").and_then(|h| PathBuf::from(h).canonicalize().ok())
        && (home.starts_with(&f)
            || ["Documents", "Downloads", "Library", "Desktop", ".local"]
                .iter()
                .any(|s| home.join(s) == f))
    {
        return Err(Failure::Unsafe);
    }
    Ok(())
}
#[derive(Serialize, Deserialize)]
struct Preference {
    version: u32,
    automatic: bool,
}
pub(crate) fn preference(repo: &Repository, set: &str, value: Option<bool>) -> io::Result<bool> {
    if !maltoria_saves::is_id(set) {
        return Err(io::Error::other("invalid save set"));
    }
    let dir = repo.root().join("preferences");
    let path = dir.join(format!("{set}.json"));
    if let Some(v) = value {
        let _lock = repo.lock()?;
        if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&dir)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e);
        }
        if !fs::symlink_metadata(&dir)?.is_dir() {
            return Err(io::Error::other("invalid preference directory"));
        }
        let tmp = dir.join(format!(".pending-{}", Uuid::new_v4()));
        let mut f = File::create_new(&tmp)?;
        serde_json::to_writer(
            &mut f,
            &Preference {
                version: 1,
                automatic: v,
            },
        )?;
        f.sync_all()?;
        fs::rename(&tmp, &path)?;
        File::open(dir)?.sync_all()?;
        return Ok(v);
    }
    let f = match File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        r => r?,
    };
    if f.metadata()?.len() > 4096 {
        return Err(io::Error::other("invalid save preference"));
    }
    let p: Preference = serde_json::from_reader(f)?;
    if p.version != 1 {
        return Err(io::Error::other("unsupported save preference"));
    }
    Ok(p.automatic)
}
/// Read paths from the v0 store only when explicitly viewing that title.
/// It remains usable by older versions. Never update its settings or manifests.
fn history(
    repo: &Repository,
    old: &Path,
    owner: Option<&GameIdentity>,
) -> io::Result<Vec<Snapshot>> {
    let mut out = vec![];
    let mut old_ids = std::collections::BTreeSet::new();
    if old.try_exists()? {
        for entry in fs::read_dir(old)? {
            let e = entry?;
            let n = e.file_name();
            let Some(s) = n.to_str().and_then(|x| x.strip_prefix("snapshot-")) else {
                continue;
            };
            if !e.file_type()?.is_dir() {
                continue;
            }
            let Some((ms, id)) = s.split_once('-') else {
                continue;
            };
            let Ok(t) = ms.parse() else { continue };
            let snap = repo
                .read_snapshot(id)
                .ok()
                .filter(|s| matches!(s.trigger, Trigger::LegacyExit | Trigger::LegacyManual));
            let readable = snap.is_some();
            if readable {
                old_ids.insert(id.to_owned());
            }
            out.push(Snapshot {
                id: snap.as_ref().map(|v| v.id.clone()),
                safety: false,
                directory: e.path(),
                materializable: false,
                bytes: snap
                    .as_ref()
                    .map_or(0, |s| s.entries.iter().map(|e| e.size).sum()),
                created_ms: t,
                automatic: snap.is_some_and(|s| s.trigger == Trigger::LegacyExit),
                readable,
            })
        }
    }
    for s in repo.list_snapshots()? {
        if !old_ids.contains(&s.id) && owner.is_some_and(|g| g.set_id == s.game.set_id) {
            out.push(Snapshot {
                id: Some(s.id.clone()),
                safety: s.trigger == Trigger::Safety,
                directory: repo.root().join("snapshots").join(format!("{}.json", s.id)),
                materializable: true,
                bytes: s.entries.iter().map(|e| e.size).sum(),
                created_ms: s.created_ms,
                automatic: s.trigger == Trigger::Exit,
                readable: true,
            })
        }
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.created_ms));
    Ok(out)
}
pub(crate) fn open_snapshot(manifest: &Path) -> io::Result<PathBuf> {
    let id = manifest
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?;
    let r = store()?;
    if manifest.parent() != Some(r.root().join("snapshots").as_path()) {
        return Err(io::Error::other("not a repository snapshot"));
    }
    let target = std::env::temp_dir()
        .canonicalize()?
        .join(format!("Maltoria-save-{}", Uuid::new_v4()));
    r.materialize(&r.read_snapshot(id)?, &target)?;
    Ok(target)
}
pub(crate) fn same_capture_identity(a: &GameIdentity, b: &GameIdentity) -> bool {
    a.install_id == b.install_id
        && a.set_id == b.set_id
        && a.backend == b.backend
        && a.account == b.account
        && a.steam_app_id == b.steam_app_id
}

struct RemovalScope {
    #[cfg(test)]
    context: CatalogEntry,
    game: GameIdentity,
    sources: Vec<maltoria_saves::Source>,
}

fn checked_removal_scope(
    root: &Path,
    raw: &CatalogEntry,
    expected: &GameIdentity,
) -> io::Result<RemovalScope> {
    let mismatch = || io::Error::new(io::ErrorKind::InvalidData, "save selection changed");
    if raw.backend != expected.backend
        || matches!(raw.backend.as_str(), "" | "unknown" | "legacy")
        || raw.account.as_ref().is_some_and(|account| Some(account) != expected.account.as_ref())
        || raw.work.launch_steam_app_id != expected.steam_app_id
    {
        return Err(mismatch());
    }
    let (displayed, paths) = identity::current(root, raw)?.ok_or_else(mismatch)?;
    if !same_capture_identity(&displayed, expected) || paths.is_empty() {
        return Err(mismatch());
    }
    let registry = identity::Registry::read(root)?;
    let install = registry.installations.iter()
        .find(|row| row.id == expected.install_id && row.key.as_ref() == Some(&raw.key))
        .ok_or_else(mismatch)?;
    let set = install.sets.iter()
        .find(|set| !set.imported_only && set.id == expected.set_id && set.scope_path == raw.scope_path)
        .ok_or_else(mismatch)?;
    let game = install.game(set);
    if !same_capture_identity(&game, expected)
        || !set.locations.iter().map(|l| l.selected.as_ref()).eq(paths.iter().map(Some))
    {
        return Err(mismatch());
    }
    #[cfg(test)]
    let mut context = raw.clone();
    if raw.account.is_none()
        && let Some(account) = expected.account.as_ref()
    {
        // A selected set alone is not account evidence. Every registered
        // path must prove the same intended account and Steam application,
        // and sources_for_app also verifies the stored physical identities.
        if install.selected_set.as_ref() != Some(&set.id)
            || raw.work.launch_steam_app_id.is_none()
            || identity::account_for_selection(raw, &paths)?.as_ref() != Some(account)
        {
            return Err(mismatch());
        }
        #[cfg(test)]
        {
            context.account = Some(account.clone());
        }
    }
    let sources = set.sources_for_app(raw.work.launch_steam_app_id.as_deref())?;
    Ok(RemovalScope { #[cfg(test)] context, game, sources })
}

#[cfg(test)]
pub(crate) fn scope_for_removal(
    root: &Path,
    raw: &CatalogEntry,
    expected: &GameIdentity,
) -> io::Result<CatalogEntry> {
    Ok(checked_removal_scope(root, raw, expected)?.context)
}

pub(crate) fn sources_for_removal(
    root: &Path,
    raw: &CatalogEntry,
    expected: &GameIdentity,
) -> io::Result<Vec<maltoria_saves::Source>> {
    Ok(checked_removal_scope(root, raw, expected)?.sources)
}

pub(crate) fn removal_manifest_digest(manifest: &maltoria_saves::Snapshot) -> io::Result<[u8; 32]> {
    // Snapshot serialization is deterministic (including its ordered bindings).
    // Bind consent to every selected path and captured object hash, not just
    // to the generated manifest ID.
    Ok(Sha256::digest(serde_json::to_vec(manifest).map_err(io::Error::other)?).into())
}

fn capture_before_removal(
    old: &Path,
    repo: &Repository,
    raw: &CatalogEntry,
    expected: &GameIdentity,
    approval: Option<&maltoria_saves::EmptyConfirmation>,
    report: &mut Report,
) -> Result<Status, Failure> {
    if raw.key.legacy_key() != old.file_name().unwrap_or_default().to_string_lossy() {
        return Err(Failure::Unstable);
    }
    let guard = repo.lock()?;
    let scope = checked_removal_scope(repo.root(), raw, expected)?;
    let captured_at = std::time::Instant::now();
    let proof = Repository::removal_source_proof(&scope.sources)?;
    let result = guard.capture_manual_version(
        &scope.game,
        &scope.sources,
        approval,
        capture_limit,
        |_| {
            let now = checked_removal_scope(repo.root(), raw, expected)?;
            if scope.sources != now.sources
                || !same_capture_identity(&now.game, expected)
                || Repository::removal_source_proof(&now.sources)? != proof
            {
                return Err(io::Error::other("save selection changed before publication"));
            }
            Ok(())
        },
    );
    drop(guard);
    let (status, receipt) = match result {
        Ok(outcome) if outcome.created && outcome.snapshot.trigger == Trigger::Manual => (
            Status::Created,
            Some(RemovalBackupReceipt {
                manifest_digest: removal_manifest_digest(&outcome.snapshot)?,
                game: outcome.snapshot.game,
                version: outcome.snapshot.id,
                proof,
                captured_at,
            }),
        ),
        Ok(_) => return Err(Failure::Unstable),
        Err(error) => (record_empty_or_fail(report, error)?, None),
    };
    report.history = history(repo, old, Some(&scope.game))?;
    report.removal_backup = receipt;
    Ok(status)
}

// Validate without resolving or modifying the registry: capture must use the
// exact binding returned by the discovery pin, not a newly selected profile.
fn check_discovered_capture(
    root: &Path,
    ctx: &CatalogEntry,
    game: &GameIdentity,
    sources: &[maltoria_saves::Source],
    candidates: &[maltoria_saves::discovery::Candidate],
) -> io::Result<()> {
    let changed = || io::Error::other("save selection changed before publication");
    for candidate in candidates {
        candidate.verify_node().map_err(|_| changed())?;
    }
    let registry = identity::Registry::read(root).map_err(|_| changed())?;
    let install = registry.installations.iter()
        .find(|i| i.id == game.install_id && i.key.as_ref() == Some(&ctx.key))
        .ok_or_else(changed)?;
    if install.selected_set.as_ref() != Some(&game.set_id) {
        return Err(changed());
    }
    let set = install.sets.iter()
        .find(|s| !s.imported_only && s.id == game.set_id && s.scope_path == ctx.scope_path)
        .ok_or_else(changed)?;
    if !same_capture_identity(&install.game(set), game)
        || !set.locations.iter().map(|l| l.selected.as_ref())
            .eq(candidates.iter().map(|c| Some(&c.path)))
        || set.sources_for_app(ctx.work.launch_steam_app_id.as_deref())
            .map_err(|_| changed())? != sources
    {
        return Err(changed());
    }
    Ok(())
}

fn capture_discovered(
    repo: &Repository,
    ctx: &CatalogEntry,
    game: &GameIdentity,
    sources: &[maltoria_saves::Source],
    candidates: &[maltoria_saves::discovery::Candidate],
) -> io::Result<maltoria_saves::Outcome> {
    let guard = repo.lock()?;
    check_discovered_capture(repo.root(), ctx, game, sources, candidates)?;
    guard.capture_checked(game, sources, Trigger::Manual, capture_limit, |_| {
        check_discovered_capture(repo.root(), ctx, game, sources, candidates)
    })
}

pub(crate) fn capture_limit(p: maltoria_saves::Progress) -> io::Result<()> {
    if p.bytes > MAX_BYTES || p.files > MAX_ITEMS {
        Err(io::Error::other("per-title safety ceiling exceeded"))
    } else {
        Ok(())
    }
}

fn run(
    old: &Path,
    ctx: Option<&CatalogEntry>,
    action: &Action,
    report: &mut Report,
) -> Result<Status, Failure> {
    let parent = old.parent().ok_or(Failure::Unsafe)?;
    let root = parent.join("repository-v1");
    if let Some(current) = ctx.filter(|c| !matches!(action, Action::Exit | Action::CloudExit)
        && c.key.legacy_key() == old.file_name().unwrap_or_default().to_string_lossy())
    {
        report.shortcuts = identity::presets::shortcuts(current);
        report.learned = identity::presets::learned(&root, current, &report.shortcuts)
            .unwrap_or_default();
    }
    if let Action::Discover | Action::Setup(..) | Action::PinSuggestion(_) | Action::SetupPair(..) | Action::PinSuggestionPair(..) = action {
        let Some(current) = ctx.filter(|c| {
            !matches!(c.backend.as_str(), "" | "legacy" | "unknown")
                && c.key.legacy_key() == old.file_name().unwrap_or_default().to_string_lossy()
        }) else {
            return Err(Failure::Io(
                crate::i18n::s().saves.context_unavailable.to_owned(),
            ));
        };
        let candidates = maltoria_saves::discovery::suggest(current, &root);
        if let Action::SetupPair(file, dir, _) | Action::PinSuggestionPair(file, dir) = action {
            // Confirm both discovered paths still belong to a valid BGI pair at the
            // exact same filesystem nodes (inodes, non-symlinks), tolerating ordinary
            // timestamp/content updates (e.g. flushing saves on game exit).
            let matched_pair = bgi_pairs(&candidates)
                .into_iter()
                .find(|&(i, j)| candidates[i].same_node(file) && candidates[j].same_node(dir));
            let Some((i, j)) = matched_pair else {
                return Err(Failure::Unstable);
            };
            if file.verify_node().is_err() || dir.verify_node().is_err() {
                return Err(Failure::Unstable);
            }
            let fresh_file = candidates[i].clone();
            let fresh_dir = candidates[j].clone();
            let automatic = matches!(action, Action::SetupPair(_, _, true));
            let capture = matches!(action, Action::SetupPair(..));
            return run(old, Some(current), &Action::PinMixed(vec![fresh_file, fresh_dir], automatic, capture), report);
        }
        if let Action::Setup(candidate, _) | Action::PinSuggestion(candidate) = action {
            // Never upgrade a suggestion to an ongoing backup until both
            // identity and directory/inode evidence have been checked again,
            // while tolerating ordinary file writes/timestamp updates in place.
            let Some(fresh) = candidates.iter().find(|c| c.same_node(candidate)).cloned() else {
                return Err(Failure::Unstable);
            };
            if candidate.verify_node().is_err() {
                return Err(Failure::Unstable);
            }
            return match action {
                Action::Setup(_, automatic) =>
                    run(old, Some(current), &Action::PinMixed(vec![fresh], *automatic, true), report),
                _ => run(old, Some(current), &Action::PinMixed(vec![fresh], false, false), report),
            };
        }
        report.suggestions = Some(candidates);
        return run(old, ctx, &Action::Inspect, report);
    }

    let mixed_paths = match action {
        Action::PinMixed(candidates, _, _) => candidates.iter().map(|c| c.path.clone()).collect(),
        _ => Vec::new(),
    };
    let is_pin = matches!(action, Action::Pin(_) | Action::PinFiles(..) | Action::PinSetup(..) | Action::PinMixed(..));
    let pin_paths = match action {
        Action::Pin(paths) | Action::PinFiles(paths, _) | Action::PinSetup(paths, _) => Some(paths),
        Action::PinMixed(..) => Some(&mixed_paths),
        _ => None,
    };
    if let Some(paths) = pin_paths {
        for path in paths {
            let physical = path.canonicalize()?;
            if report.shortcuts.iter().any(|r| r.root != "game"
                && r.path.canonicalize().is_ok_and(|p| p.starts_with(&physical))) {
                return Err(Failure::Unsafe);
            }
        }
    }
    if !root.try_exists()? && !old.try_exists()? && !is_pin {
        return Ok(Status::Unconfigured);
    }
    let repo = Repository::open(root)?;
    if old.is_dir() {
        let _ = legacy::migrate_entry(&repo, old)?;
    }
    let mut scoped = ctx.cloned();
    if let (Some(c), Some(new)) = (&mut scoped, pin_paths) {
        if let Some(account) = identity::account_for_selection(c, new)? {
            c.account = Some(account);
        }
    }
    let ctx = scoped.as_ref();
    let info = ctx
        .map(|c| {
            if is_pin {
                identity::current_for_pin(repo.root(), c)
            } else {
                identity::current(repo.root(), c)
            }
        })
        .transpose()?
        .flatten();
    if let Some((game, folders)) = &info {
        report.game = Some(game.clone());
        report.settings = Settings {
            folders: folders.clone(),
            automatic: preference(&repo, &game.set_id, None)?,
        };
    }
    report.history = history(&repo, old, info.as_ref().map(|p| &p.0))?;
    let Some(ctx) = ctx.filter(|c| !matches!(c.backend.as_str(), "" | "unknown" | "legacy")) else {
        if matches!(action, Action::Inspect | Action::Exit | Action::CloudExit) {
            return Ok(Status::Unconfigured);
        }
        return Err(Failure::Io(
            crate::i18n::s().saves.context_unavailable.to_owned(),
        ));
    };
    if let Action::BackupBeforeRemoval { expected, approval } = action {
        return capture_before_removal(old, &repo, ctx, expected, approval.as_ref(), report);
    }
    if !is_pin && info.is_none() {
        return Ok(Status::Unconfigured);
    }
    let mut folders = report.settings.folders.clone();
    match action {
        Action::Pin(_) | Action::PinFiles(..) | Action::PinSetup(..) | Action::PinMixed(..) => {
            let new = pin_paths.expect("pin paths");
            for p in new {
                checked(p, &repo)?;
                if !folders.contains(p) {
                    folders.push(p.clone())
                }
            }
        }
        Action::Unpin(p) => folders.retain(|f| f != p),
        _ => {}
    }
    for p in &folders {
        checked(p, &repo)?
    }
    // Context for the operation already being displayed may identify an
    // explicitly selected set even when the runtime cannot report an account.
    // Never use that remembered choice as evidence for a *new pin* or exit.
    let mut write_ctx = ctx.clone();
    if !is_pin && write_ctx.account.is_none() {
        write_ctx.account = info.as_ref().and_then(|(g, _)| g.account.clone());
    }
    let (game, sources) = match action {
        Action::PinMixed(candidates, _, _) => identity::resolve_discovered(repo.root(), &write_ctx, candidates),
        Action::PinFiles(picked, _) => identity::resolve_picked(repo.root(), &write_ctx, &folders, picked, true),
        Action::Pin(picked) | Action::PinSetup(picked, _) => identity::resolve_picked(repo.root(), &write_ctx, &folders, picked, false),
        _ => identity::resolve_current(repo.root(), &write_ctx, &folders),
    }?;
    report.game = Some(game.clone());
    let opt = match action {
        Action::Automatic(v) => Some(*v && !sources.is_empty()),
        Action::PinSetup(_, v) | Action::PinFiles(_, v) | Action::PinMixed(_, v, _) if *v && !sources.is_empty() => Some(true),
        Action::Unpin(_) if sources.is_empty() => Some(false),
        _ => None,
    };
    report.settings = Settings {
        folders: if matches!(action, Action::PinMixed(..)) {
            mixed_paths.clone()
        } else {
            identity::current(repo.root(), ctx)?.map_or(vec![], |p| p.1)
        },
        automatic: preference(&repo, &game.set_id, opt)?,
    };
    if sources.is_empty() {
        return Ok(Status::Unconfigured);
    }
    if let Action::PinMixed(candidates, _, true) = action {
        let result = capture_discovered(&repo, &write_ctx, &game, &sources, candidates);
        let status = match result {
            Ok(outcome) => if outcome.created { Status::Created } else { Status::Current },
            Err(e) => record_empty_or_fail(report, e)?,
        };
        report.history = history(&repo, old, Some(&game))?;
        return Ok(status);
    }
    if matches!(action, Action::Backup | Action::BackupConfirmedEmpty(_))
        || (matches!(action, Action::Exit | Action::CloudExit)
            && (report.settings.automatic || matches!(action, Action::CloudExit))
            && !identity::account_ambiguous(repo.root(), ctx)?)
    {
        let trigger = if matches!(action, Action::Exit | Action::CloudExit) {
            Trigger::Exit
        } else {
            Trigger::Manual
        };
        let guard = repo.lock()?;
        let result = if let Action::BackupConfirmedEmpty(ticket) = action {
            guard.capture_confirmed_empty(&game, &sources, ticket, capture_limit)
        } else {
            // An automatic, batch or ordinary manual request has no approval.
            guard.capture(&game, &sources, trigger, false, capture_limit)
        };
        drop(guard);
        let update = match result {
            Err(e) => record_empty_or_fail(report, e)?,
            Ok(o) => {
                report.captured = Some(o.snapshot.id.clone());
                if o.created {
                    Status::Created
                } else {
                    Status::Current
                }
            }
        };
        report.history = history(&repo, old, Some(&game))?;
        return Ok(update);
    }
    match repo.inspect(&game, &sources, capture_limit) {
        Ok(Inspection::Empty) => Ok(Status::Empty),
        Ok(Inspection::Changed) => Ok(Status::Changed),
        Ok(Inspection::Current) => Ok(Status::Current),
        Err(error) => record_empty_or_fail(report, error),
    }
}

fn record_empty_or_fail(report: &mut Report, e: io::Error) -> Result<Status, Failure> {
    if let Some(ticket) = e.get_ref().and_then(|v| v.downcast_ref::<maltoria_saves::EmptyConfirmation>()) {
        report.empty_review = Some(ticket.clone());
        Ok(Status::Empty)
    } else {
        Err(e.into())
    }
}
/// Use the same live v1 registry as capture, not the per-game legacy import
/// directory. Look up pins afresh on each attempt; a retry is not permission
/// to reuse yesterday's selected files or username.
pub(crate) fn probe_capture(
    legacy: &Path, ctx: Option<&CatalogEntry>, local_auto_only: bool,
    mut check: impl FnMut(&Path, &[PathBuf]) -> io::Result<()>,
) -> io::Result<()> {
    let ctx = ctx.ok_or_else(|| io::Error::other(crate::i18n::s().saves.context_unavailable))?;
    let root = legacy.parent().ok_or(io::ErrorKind::InvalidInput)?.join("repository-v1");
    if root.try_exists()? && let Some((game, paths)) = identity::current(&root, ctx)? {
        if paths.is_empty() || local_auto_only && !preference(&Repository::open(&root)?, &game.set_id, None)? {
            return Ok(());
        }
        return check(Path::new(&ctx.key.container), &paths);
    }
    // Legacy import can bind previously unregistered files. Do not guess
    // private paths for it. A new, unconfigured game performs no capture.
    if legacy.is_dir() { check(Path::new(&ctx.key.container), &[])?; }
    Ok(())
}

pub(crate) fn execute_for_game(
    repo: io::Result<PathBuf>,
    action: Action,
    ctx: Option<&CatalogEntry>,
) -> Report {
    let mut r = Report::default();
    r.state = repo
        .map_err(Failure::from)
        .and_then(|p| run(&p, ctx, &action, &mut r))
        .unwrap_or_else(Status::Failed);
    r.file_paths = r.settings.folders.iter().chain(&r.learned)
        .filter(|p| p.is_file()).cloned().collect();
    r
}

/// Poll real blocking workers alongside the deterministic GPUI dispatcher.
#[cfg(test)]
pub(crate) fn await_save_worker(
    cx: &mut gpui_kit::TestAppContext,
    view: gpui_kit::WindowHandle<crate::state::WhiskyApp>,
    waiting: impl Fn(&crate::state::WhiskyApp) -> bool,
) {
    let start = std::time::Instant::now();
    loop {
        cx.run_until_parked();
        if !view.update(cx, |app, _, _| waiting(app)).unwrap() { return; }
        assert!(start.elapsed().as_secs() < 15, "save worker timed out");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// A busy writer is transient, not a successful or silently discarded exit.
pub(crate) async fn retry_contended_exit(
    mut attempt: impl FnMut() -> Report,
    mut stopped: impl FnMut() -> io::Result<()>,
    mut wait: impl AsyncFnMut(std::time::Duration),
    timeout: std::time::Duration,
) -> Report {
    use std::time::{Duration, Instant};
    let started = Instant::now();
    let mut delay = Duration::from_millis(100);
    loop {
        let mut report = attempt();
        if report.state != Status::Failed(Failure::RepositoryBusy) { return report; }
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() { return report; } // shown with an actionable retry notice
        wait(delay.min(remaining)).await;
        if let Err(e) = stopped() {
            report.state = Status::Failed(e.into());
            return report; // never resume an exit backup for a newly running/unknown game
        }
        delay = (delay * 2).min(Duration::from_secs(3));
    }
}

// A runtime snapshot can cover multiple bottles, regardless of the selected
// sidebar item. Remember the owner at launch and ignore failed process queries.
#[derive(Default)]
pub(crate) struct Sessions(std::collections::HashMap<String, String>);

impl Sessions {
    pub fn observe(
        &mut self,
        update: &crate::runtime::RuntimeUpdate,
        mut owner: impl FnMut(&str) -> Option<String>,
    ) -> Vec<GameKey> {
        // A disconnected or unresolved path is not proof the game stopped.
        let failed: Vec<_> = update.failed_queries.iter()
            .map(|p| (p, fs::canonicalize(p).ok())).collect();
        let uncertain = |c: &str| {
            if failed.is_empty() { return false; }
            let resolved = fs::canonicalize(c).ok();
            failed.iter().any(|(p, canonical)| p.as_str() == c ||
                match (&resolved, canonical) {
                    (Some(a), Some(b)) => a == b,
                    _ => true, // unavailable identities cannot be proven distinct
                })
        };
        if update.resync {
            let seen: std::collections::HashSet<_> = update.entries.iter().map(|e| &e.id).collect();
            self.0.retain(|id, c| seen.contains(id) || uncertain(c));
        }
        let mut ended = vec![];
        for entry in &update.entries {
            match entry.state.as_str() {
                "running" if !self.0.contains_key(&entry.id) => {
                    if let Some(container) = owner(&entry.id) {
                        self.0.insert(entry.id.clone(), container);
                    }
                }
                "idle"
                    if self
                        .0
                        .get(&entry.id)
                        .is_some_and(|c| !uncertain(c)) =>
                {
                    if let Some(container) = self.0.remove(&entry.id) {
                        ended.push(GameKey {
                            container,
                            id: entry.id.clone(),
                        });
                    }
                }
                _ => {}
            }
        }
        ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_exit_waits_through_other_writers_and_rechecks_the_container() {
        let mut tries=0;
        let mut probes=0;
        let report=smol::block_on(retry_contended_exit(
            || { tries+=1; Report{state:if tries<3 {Status::Failed(Failure::RepositoryBusy)} else {Status::Created},..Default::default()} },
            || {probes+=1; Ok(())}, async |_| {}, std::time::Duration::from_secs(10)
        ));
        assert_eq!((tries,probes,report.state),(3,2,Status::Created));
        let mut attempts=0;
        let report=smol::block_on(retry_contended_exit(
            || { attempts+=1; Report{state:Status::Failed(Failure::RepositoryBusy),..Default::default()} },
            || Err(io::Error::other("container is running")), async |_| {}, std::time::Duration::from_secs(10)
        ));
        assert_eq!(attempts,1);
        assert!(matches!(report.state,Status::Failed(Failure::Io(_))));
    }
    struct Sandbox(PathBuf);
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn partial_empty_review_is_explicit_rechecked_and_never_used_on_exit() {
        let root = std::env::temp_dir().canonicalize().unwrap()
            .join(format!("maltoria-location-review-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let _cleanup = Sandbox(root.clone());
        let bottle = root.join("bottle");
        fs::create_dir(&bottle).unwrap();
        let ctx = identity::CatalogEntry {
            key: identity::EntryKey { container: bottle.display().to_string(), entry: "synth".into() },
            work: identity::Work { title: "Synthetic fixture".into(), ..Default::default() },
            container_name: "Scope".into(), executable: None, profile_user: None, active_prefix: None, game_directory: Some(bottle.clone()),
            backend: "wine".into(), scope_path: None, account: None,
        };
        let folders: Vec<_> = ["preferences", "slots", "progress"].iter().map(|name| bottle.join(name)).collect();
        for folder in &folders {
            fs::create_dir(folder).unwrap();
            fs::write(folder.join("save.dat"), b"known-good").unwrap();
        }
        let old = root.join("backups").join(ctx.key.legacy_key());
        let run = |action| execute_for_game(Ok(old.clone()), action, Some(&ctx));
        assert_eq!(run(Action::Pin(folders.clone())).state, Status::Changed);
        assert_eq!(run(Action::Backup).state, Status::Created);
        assert!(run(Action::Automatic(true)).settings.automatic);
        fs::remove_file(folders[0].join("save.dat")).unwrap();
        let review = run(Action::Inspect);
        assert_eq!(review.state, Status::Empty);
        let first = review.empty_review.unwrap();
        assert_eq!(first.sources().len(), 1);
        assert_eq!(first.sources()[0].physical, folders[0]);
        let auto = run(Action::Exit);
        assert_eq!((auto.state, auto.history.len()), (Status::Empty, 1));
        fs::remove_file(folders[1].join("save.dat")).unwrap();
        let refreshed = run(Action::BackupConfirmedEmpty(first));
        assert_eq!((refreshed.state, refreshed.history.len()), (Status::Empty, 1));
        let second = refreshed.empty_review.unwrap();
        let required: std::collections::BTreeSet<_> = second.sources().iter().map(|s| &s.physical).collect();
        assert_eq!(required, folders[..2].iter().collect());
        assert_eq!(run(Action::BackupConfirmedEmpty(second)).state, Status::Created);
        let normal = run(Action::Exit);
        assert_eq!((normal.state, normal.history.len()), (Status::Current, 2));
        assert_eq!(fs::read(folders[2].join("save.dat")).unwrap(), b"known-good");
    }
    #[test]
    fn suggested_setup_checks_changes_and_captures_only_on_confirmation() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("maltoria-suggestions-{}", Uuid::new_v4()));
        let _cleanup = Sandbox(root.clone());
        let dir = root.join("game/save");
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("save.dat");
        fs::write(&p, b"one").unwrap();
        let ctx = identity::CatalogEntry {
            key: identity::EntryKey {
                container: root.join("bottle").display().to_string(),
                entry: "one".into(),
            },
            work: identity::Work {
                title: "Game".into(),
                source: "manual".into(),
                ..Default::default()
            },
            container_name: "Test".into(),
            executable: None,
            profile_user: None, active_prefix: None, game_directory: Some(root.join("game")),
            backend: "wine".into(),
            scope_path: None,
            account: None,
        };
        let old = root.join("backups").join(ctx.key.legacy_key());
        let run = |a| execute_for_game(Ok(old.clone()), a, Some(&ctx));
        probe_capture(&old, Some(&ctx), false, |_, _| panic!("unconfigured game must not probe")).unwrap();
        let candidate = run(Action::Discover).suggestions.unwrap().remove(0);
        assert_eq!(candidate.path, dir);
        assert!(!root.join("backups").exists());
        // Replacing the directory inode must still fail closed as Unstable.
        let moved_dir = dir.with_extension("moved");
        fs::rename(&dir, &moved_dir).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("save.dat"), b"replaced inode").unwrap();
        assert_eq!(
            run(Action::Setup(candidate, true)).state,
            Status::Failed(Failure::Unstable)
        );
        assert_eq!(run(Action::Inspect).state, Status::Unconfigured);
        fs::remove_dir_all(&dir).unwrap();
        fs::rename(&moved_dir, &dir).unwrap();
        // In-place file writes on the same verified directory inode succeed cleanly.
        let candidate = run(Action::Discover).suggestions.unwrap().remove(0);
        fs::write(&p, b"new progress").unwrap();
        let report = run(Action::Setup(candidate.clone(), true));
        assert_eq!(report.state, Status::Created);
        assert!(report.settings.automatic);
        assert_eq!(report.history.len(), 1);
        for local_auto_only in [true, false] {
            let mut calls = 0;
            probe_capture(&old, Some(&ctx), local_auto_only, |container, paths| {
                calls += 1;
                assert_eq!(container, Path::new(&ctx.key.container));
                assert_eq!(paths, std::slice::from_ref(&dir));
                Ok(())
            }).unwrap();
            assert_eq!(calls, 1, "manual and automatic preflight must both read the live v1 pins");
        }
        assert_eq!(report.settings.folders, vec![dir]);
        assert!(report.history[0].id.is_some());
        assert_eq!(
            run(Action::Setup(candidate, false)).state,
            Status::Failed(Failure::Unstable)
        );
        assert!(run(Action::Inspect).settings.automatic);
    }

    #[test]
    fn discovered_nodes_and_inferred_account_are_rechecked_before_binding() {
        for pair in [false, true] {
            let root = std::env::temp_dir().canonicalize().unwrap()
                .join(format!("maltoria-discovery-lock-{}", Uuid::new_v4()));
            let _cleanup = Sandbox(root.clone());
            let install = root.join("bottle/game");
            let remote = root.join("bottle/drive_c/Program Files (x86)/Steam/userdata/101/007/remote");
            let slots = install.join("UserData");
            fs::create_dir_all(&slots).unwrap();
            fs::write(install.join("BGI.gdb"), b"global").unwrap();
            fs::write(slots.join("001.sud"), b"slot").unwrap();
            fs::write(install.join("script.arc"), b"assets").unwrap();
            let ctx = identity::CatalogEntry {
                key: identity::EntryKey { container: root.join("bottle").display().to_string(), entry: "bgi".into() },
                work: identity::Work { title: "Synthetic".into(), launch_steam_app_id: Some("007".into()), ..Default::default() },
                container_name: "Test".into(), executable: None, profile_user: None, active_prefix: None, game_directory: Some(install.clone()),
                backend: "wine".into(), scope_path: None, account: None,
            };
            let old = root.join("backups").join(ctx.key.legacy_key());
            let run = |a| execute_for_game(Ok(old.clone()), a, Some(&ctx));
            let candidates = run(Action::Discover).suggestions.unwrap();
            let (f, d) = bgi_pairs(&candidates)[0];
            let mut selected = if pair { vec![candidates[f].clone(), candidates[d].clone()] }
                else { vec![candidates[d].clone()] };
            // Keep the discovered nodes, but place them under an account to
            // exercise binding inference independently of discovery policy.
            fs::create_dir_all(remote.parent().unwrap()).unwrap();
            fs::rename(&install, &remote).unwrap();
            for candidate in &mut selected {
                candidate.path = remote.join(candidate.path.strip_prefix(&install).unwrap());
            }
            let previous = remote.join("previous");
            fs::create_dir(&previous).unwrap();
            fs::write(previous.join("save.dat"), b"existing").unwrap();
            assert_eq!(run(Action::Pin(vec![previous.clone()])).state, Status::Changed);
            let repo = root.join("backups/repository-v1");
            let before = identity::current_for_pin(&repo, &{
                let mut scoped = ctx.clone(); scoped.account = Some("101".into()); scoped
            }).unwrap().unwrap().1;
            assert_eq!(run(Action::PinMixed(selected.clone(), false, false)).state, Status::Failed(Failure::Unstable));
            let mut scoped = ctx.clone();
            scoped.account = Some("101".into());
            assert_eq!(identity::current_for_pin(&repo, &scoped).unwrap().unwrap().1, before);
            assert_eq!(run(Action::Unpin(previous)).state, Status::Unconfigured);

            let target = &selected[0].path;
            let moved = target.with_extension("moved");
            fs::rename(target, &moved).unwrap();
            if selected[0].single_file { fs::write(target, b"replacement").unwrap(); }
            else { fs::create_dir(target).unwrap(); }
            assert!(matches!(run(Action::PinMixed(selected.clone(), false, false)).state, Status::Failed(_)));
            assert!(identity::current_for_pin(&repo, &scoped).unwrap().unwrap().1.is_empty());
            if selected[0].single_file { fs::remove_file(target).unwrap(); }
            else { fs::remove_dir(target).unwrap(); }
            std::os::unix::fs::symlink(&moved, target).unwrap();
            assert!(matches!(run(Action::PinMixed(selected.clone(), false, false)).state, Status::Failed(_)));
            assert!(identity::current_for_pin(&repo, &scoped).unwrap().unwrap().1.is_empty());
            fs::remove_file(target).unwrap();
            fs::rename(moved, target).unwrap();
            assert_eq!(run(Action::PinMixed(selected, false, false)).state, Status::Changed);
        }
    }

    #[test]
    fn discovery_capture_rejects_rebinding_and_account_switch_without_new_snapshot() {
        for pair in [false, true] {
            for switch in [false, true] {
                let root = std::env::temp_dir().canonicalize().unwrap()
                    .join(format!("maltoria-discovery-capture-{}", Uuid::new_v4()));
                let _cleanup = Sandbox(root.clone());
                let install = root.join("bottle/game");
                let game_dir = root.join("bottle/drive_c/Program Files (x86)/Steam/userdata/101/007/remote");
                let slots = install.join("UserData");
                fs::create_dir_all(&slots).unwrap();
                fs::write(install.join("BGI.gdb"), b"synthetic global").unwrap();
                fs::write(install.join("script.arc"), b"synthetic assets").unwrap();
                fs::write(slots.join("001.sud"), b"synthetic slot").unwrap();
                let ctx = identity::CatalogEntry {
                    key: identity::EntryKey { container: root.join("bottle").display().to_string(), entry: "fixture".into() },
                    work: identity::Work { title: "Synthetic".into(), launch_steam_app_id: Some("007".into()), ..Default::default() },
                    container_name: "Test".into(), executable: None, profile_user: None, active_prefix: None, game_directory: Some(install.clone()),
                    backend: "wine".into(), scope_path: None, account: None,
                };
                let repo = Repository::open(root.join("repository-v1")).unwrap();
                let candidates = maltoria_saves::discovery::suggest(&ctx, repo.root());
                let (f, d) = bgi_pairs(&candidates)[0];
                let mut selected = if pair { vec![candidates[f].clone(), candidates[d].clone()] }
                    else { vec![candidates[d].clone()] };
                fs::create_dir_all(game_dir.parent().unwrap()).unwrap();
                fs::rename(&install, &game_dir).unwrap();
                for candidate in &mut selected {
                    candidate.path = game_dir.join(candidate.path.strip_prefix(&install).unwrap());
                }
                let paths: Vec<_> = selected.iter().map(|c| c.path.clone()).collect();
                let mut scoped = ctx.clone();
                scoped.account = identity::account_for_selection(&ctx, &paths).unwrap();
                let (game, sources) = identity::resolve_discovered(repo.root(), &scoped, &selected).unwrap();
                assert!(check_discovered_capture(repo.root(), &scoped, &game, &sources, &selected).is_ok());
                assert!(capture_discovered(&repo, &scoped, &game, &sources, &selected).unwrap().created);
                assert!(!capture_discovered(&repo, &scoped, &game, &sources, &selected).unwrap().created);
                let validated = std::cell::Cell::new(false);
                let guard = repo.lock().unwrap();
                let rejected = guard.capture_checked(&game, &sources, Trigger::Manual, capture_limit, |_| {
                    validated.set(true);
                    Err(io::Error::other("synthetic validation failure"))
                });
                assert!(rejected.is_err() && validated.get());
                drop(guard);
                let replacement = if switch {
                    root.join("bottle/drive_c/Program Files (x86)/Steam/userdata/202/007/remote/other")
                } else {
                    game_dir.join("other")
                };
                fs::create_dir_all(&replacement).unwrap();
                fs::write(replacement.join("save.dat"), b"not confirmed").unwrap();
                let mut changed_ctx = ctx.clone();
                changed_ctx.account = identity::account_for_selection(&ctx, std::slice::from_ref(&replacement)).unwrap();
                identity::resolve_picked(repo.root(), &changed_ctx, std::slice::from_ref(&replacement), std::slice::from_ref(&replacement), false).unwrap();
                let error = capture_discovered(&repo, &scoped, &game, &sources, &selected).unwrap_err();
                assert_eq!(Failure::from(error), Failure::Unstable);
                assert_eq!(repo.list_snapshots().unwrap().len(), 1);
                let (_, remaining) = identity::current_for_pin(repo.root(), &changed_ctx).unwrap().unwrap();
                assert_eq!(remaining, [replacement]);
            }
        }
    }

    #[test]
    fn bgi_pairs_are_rechecked_and_captured_together() {
        for pin_only in [false, true] {
            let root = std::env::temp_dir().canonicalize().unwrap()
                .join(format!("maltoria-bgi-pair-{}", Uuid::new_v4()));
            let _cleanup = Sandbox(root.clone());
            let game = root.join("bottle/game");
            let slots = game.join("UserData");
            let cn_slots = game.join("UserData_cn_g4c");
            fs::create_dir_all(&slots).unwrap();
            fs::create_dir_all(&cn_slots).unwrap();
            fs::write(game.join("BGI.gdb"), b"global").unwrap();
            fs::write(game.join("BGI_cn.gdb"), b"cn global").unwrap();
            fs::write(slots.join("001.sud"), b"slot").unwrap();
            fs::write(cn_slots.join("001.sud"), b"cn slot").unwrap();
            let ctx = identity::CatalogEntry {
                key: identity::EntryKey { container: root.join("bottle").display().to_string(), entry: "bgi".into() },
                work: identity::Work { title: "Synthetic".into(), ..Default::default() },
                container_name: "Test".into(), executable: None, profile_user: None, active_prefix: None, game_directory: Some(game.clone()),
                backend: "wine".into(), scope_path: None, account: None,
            };
            let old = root.join("backups").join(ctx.key.legacy_key());
            let run = |a| execute_for_game(Ok(old.clone()), a, Some(&ctx));
            let candidates = run(Action::Discover).suggestions.unwrap();
            let pairs = bgi_pairs(&candidates);
            assert_eq!(pairs.len(), 2);
            let (f, d) = pairs[0];
            let (other_f, other_d) = pairs[1];
            assert_ne!(f, other_f);
            let mut different_parent = vec![candidates[f].clone(), candidates[d].clone()];
            different_parent[1].path = root.join("elsewhere").join(different_parent[1].path.file_name().unwrap());
            assert!(bgi_pairs(&different_parent).is_empty());
            assert_eq!(run(Action::SetupPair(candidates[f].clone(), candidates[other_d].clone(), false)).state,
                Status::Failed(Failure::Unstable));
            // Replacing the discovered directory or file inode must fail closed.
            let moved_d = candidates[d].path.with_extension("moved");
            fs::rename(&candidates[d].path, &moved_d).unwrap();
            fs::create_dir(&candidates[d].path).unwrap();
            fs::write(candidates[d].path.join("001.sud"), b"replaced dir").unwrap();
            assert_eq!(run(Action::SetupPair(candidates[f].clone(), candidates[d].clone(), false)).state,
                Status::Failed(Failure::Unstable));
            assert_eq!(run(Action::Inspect).state, Status::Unconfigured);
            fs::remove_dir_all(&candidates[d].path).unwrap();
            fs::rename(&moved_d, &candidates[d].path).unwrap();
            let candidates = run(Action::Discover).suggestions.unwrap();
            let (f, d) = bgi_pairs(&candidates)[0];
            let moved_f = candidates[f].path.with_extension("moved");
            fs::rename(&candidates[f].path, &moved_f).unwrap();
            fs::write(&candidates[f].path, b"replaced file inode").unwrap();
            assert_eq!(run(Action::PinSuggestionPair(candidates[f].clone(), candidates[d].clone())).state,
                Status::Failed(Failure::Unstable));
            fs::remove_file(&candidates[f].path).unwrap();
            fs::rename(&moved_f, &candidates[f].path).unwrap();
            // In-place save writes on the exact same inodes succeed cleanly.
            let candidates = run(Action::Discover).suggestions.unwrap();
            let (f, d) = bgi_pairs(&candidates)[0];
            fs::write(candidates[d].path.join("001.sud"), b"changed slot").unwrap();
            fs::write(&candidates[f].path, b"changed global").unwrap();
            let action = if pin_only {
                Action::PinSuggestionPair(candidates[f].clone(), candidates[d].clone())
            } else {
                Action::SetupPair(candidates[f].clone(), candidates[d].clone(), true)
            };
            let result = run(action);
            assert_eq!(result.state, if pin_only { Status::Changed } else { Status::Created });
            assert_eq!(result.settings.folders, [candidates[f].path.clone(), candidates[d].path.clone()]);
            assert_eq!(result.history.len(), usize::from(!pin_only));
            assert_eq!(run(Action::PinSuggestionPair(candidates[f].clone(), candidates[d].clone())).state,
                Status::Failed(Failure::Unstable));
            assert_eq!(run(Action::Inspect).settings.folders, result.settings.folders);
            if pin_only {
                assert_eq!(run(Action::Backup).state, Status::Created);
            }
        }
    }

    #[test]
    fn bgi_file_works_through_both_discovery_and_manual_actions() {
        for manual in [false, true] {
            let root = std::env::temp_dir().canonicalize().unwrap()
                .join(format!("maltoria-save-file-{}", Uuid::new_v4()));
            let _cleanup = Sandbox(root.clone());
            let game = root.join("bottle/game");
            fs::create_dir_all(&game).unwrap();
            let file = game.join("bgi.gdb");
            fs::write(&file, b"first").unwrap();
            fs::write(game.join("script.arc"), b"assets").unwrap();
            let ctx = identity::CatalogEntry {
                key: identity::EntryKey { container: root.join("bottle").display().to_string(), entry: "bgi".into() },
                work: identity::Work { title: "Synthetic".into(), ..Default::default() },
                container_name: "Test".into(), executable: None, profile_user: None, active_prefix: None, game_directory: Some(game.clone()),
                backend: "wine".into(), scope_path: None, account: None,
            };
            let old = root.join("backups").join(ctx.key.legacy_key());
            let run = |a| execute_for_game(Ok(old.clone()), a, Some(&ctx));
            let setup = if manual {
                assert_eq!(run(Action::PinFiles(vec![file.clone()], true)).state, Status::Changed);
                run(Action::Backup)
            } else {
                let candidates = run(Action::Discover).suggestions.unwrap();
                assert_eq!(candidates.len(), 1);
                run(Action::Setup(candidates[0].clone(), true))
            };
            assert_eq!(setup.state, Status::Created);
            assert_eq!(setup.settings.folders, [file.clone()]);
            fs::write(game.join("script.arc"), b"changed assets").unwrap();
            assert_eq!(run(Action::Inspect).state, Status::Current);
            fs::write(file, b"next").unwrap();
            assert_eq!(run(Action::Exit).state, Status::Created);
        }
    }
    #[test]
    fn title_workflow_pin_backup_exit_inspect_and_unpin_preserves_history() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("maltoria-save-test-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let _cleanup = Sandbox(root.clone());
        let dir = root.join("game/save");
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("slot");
        fs::write(&p, b"one").unwrap();
        let ctx = identity::CatalogEntry {
            key: identity::EntryKey {
                container: root.join("bottle").display().to_string(),
                entry: "one".into(),
            },
            work: identity::Work {
                title: "Game".into(),
                source: "manual".into(),
                ..Default::default()
            },
            container_name: "Test".into(),
            executable: None,
            profile_user: None, active_prefix: None, game_directory: Some(root.join("game")),
            backend: "wine".into(),
            scope_path: None,
            account: None,
        };
        let old = root.join("backups").join(ctx.key.legacy_key());
        let run = |a| execute_for_game(Ok(old.clone()), a, Some(&ctx));
        assert_eq!(run(Action::Inspect).state, Status::Unconfigured);
        assert_eq!(run(Action::Pin(vec![dir.clone()])).state, Status::Changed);
        assert_eq!(run(Action::Backup).state, Status::Created);
        assert_eq!(run(Action::Backup).state, Status::Current);
        fs::write(&p, b"two").unwrap();
        let check = run(Action::Exit);
        assert_eq!((check.state, check.history.len()), (Status::Changed, 1));
        assert!(run(Action::Automatic(true)).settings.automatic);
        assert_eq!(run(Action::Exit).state, Status::Created);
        fs::remove_file(&p).unwrap();
        let empty = run(Action::Exit);
        assert_eq!((empty.state, empty.history.len()), (Status::Empty, 2));
        assert_eq!(run(Action::BackupConfirmedEmpty(empty.empty_review.unwrap())).state, Status::Created);
        let no_helper = execute_for_game(Ok(old.clone()), Action::Backup, None);
        assert!(matches!(no_helper.state, Status::Failed(_)));
        let last = run(Action::Unpin(dir.clone()));
        assert_eq!(
            (last.state, last.history.len(), last.settings.automatic),
            (Status::Unconfigured, 3, false)
        );
        assert!(dir.is_dir() && !p.exists());
    }
    #[test]
    fn pre_removal_backup_produces_a_new_durable_manual_version_of_the_exact_save() {
        let root = std::env::temp_dir().canonicalize().unwrap()
            .join(format!("maltoria-pre-removal-backup-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let _cleanup = Sandbox(root.clone());
        let folder = root.join("installed/save");
        fs::create_dir_all(&folder).unwrap();
        let slot = folder.join("slot.dat");
        fs::write(&slot, b"same synthetic bytes").unwrap();
        let ctx = identity::CatalogEntry {
            key: identity::EntryKey {
                container: root.join("installed").display().to_string(),
                entry: "fixture".into(),
            },
            work: identity::Work { title: "Fixture".into(), ..Default::default() },
            container_name: "Test".into(),
            executable: None,
            profile_user: None, active_prefix: None, game_directory: Some(root.join("installed")),
            backend: "wine".into(),
            scope_path: None,
            account: None,
        };
        let repo_path = root.join("archive").join(ctx.key.legacy_key());
        let run = |a| execute_for_game(Ok(repo_path.clone()), a, Some(&ctx));
        assert_eq!(run(Action::Pin(vec![folder])).state, Status::Changed);
        let initial = run(Action::Backup);
        assert_eq!(initial.state, Status::Created);
        assert!(initial.removal_backup.is_none());
        let expected = initial.game.unwrap();
        let wrong = GameIdentity { set_id: Uuid::new_v4().to_string(), ..expected.clone() };
        let rejection = run(Action::BackupBeforeRemoval { expected: wrong, approval: None });
        assert!(matches!(rejection.state, Status::Failed(_)) && rejection.removal_backup.is_none());
        let approval = || Action::BackupBeforeRemoval { expected: expected.clone(), approval: None };
        let first = run(approval()).removal_backup.unwrap();
        let second = run(approval()).removal_backup.unwrap();
        assert_ne!(first.version, second.version);
        let repo = Repository::open(root.join("archive/repository-v1")).unwrap();
        let a = repo.read_snapshot(&first.version).unwrap();
        let b = repo.read_snapshot(&second.version).unwrap();
        assert!(same_capture_identity(&a.game, &expected));
        assert_eq!(a.trigger, Trigger::Manual);
        assert_eq!(first.proof, second.proof);
        assert_eq!(first.manifest_digest, removal_manifest_digest(&a).unwrap());
        assert_ne!(first.manifest_digest, second.manifest_digest);
        assert!(second.captured_at >= first.captured_at);
        assert_eq!(a.entries, b.entries); // content is shared, authorization isn't
        assert_eq!(repo.list_snapshots().unwrap().len(), 3);
        assert_eq!(run(Action::Backup).state, Status::Current);
        fs::remove_file(slot).unwrap();
        let empty = run(approval());
        assert_eq!(empty.state, Status::Empty);
        assert!(empty.removal_backup.is_none());
        let confirmed = run(Action::BackupBeforeRemoval {
            expected,
            approval: empty.empty_review,
        });
        assert_eq!(confirmed.state, Status::Created);
        assert!(confirmed.removal_backup.is_some());
    }

    #[test]
    fn missing_runtime_account_uses_only_the_current_verified_steam_save_paths() {
        let root = std::env::temp_dir().canonicalize().unwrap()
            .join(format!("maltoria-removal-account-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let _cleanup = Sandbox(root.clone());
        let steam_a = root.join("Steam/userdata/101/007/remote");
        let steam_b = root.join("Steam/userdata/202/007/remote");
        for dir in [&steam_a, &steam_b] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("slot"), b"one").unwrap();
        }
        let ctx = CatalogEntry {
            key: identity::EntryKey { container: root.display().to_string(), entry: "fixture".into() },
            work: identity::Work { launch_steam_app_id: Some("007".into()), ..Default::default() },
            container_name: "Fixture".into(),
            executable: None,
            profile_user: None, active_prefix: None, game_directory: Some(root.clone()),
            backend: "wine".into(),
            scope_path: None,
            account: None,
        };
        let repo_root = root.join("archive/repository-v1");
        let old = root.join("archive").join(ctx.key.legacy_key());
        let run = |a, c: &CatalogEntry| execute_for_game(Ok(old.clone()), a, Some(c));
        let explicit = |expected: &GameIdentity| Action::BackupBeforeRemoval {
            expected: expected.clone(), approval: None,
        };
        let alice = run(Action::Pin(vec![steam_a]), &ctx).game.unwrap();
        assert_eq!(scope_for_removal(&repo_root, &ctx, &alice).unwrap().account.as_deref(), Some("101"));
        assert!(run(explicit(&alice), &ctx).removal_backup.is_some());
        let contradiction = CatalogEntry { account: Some("202".into()), ..ctx.clone() };
        assert!(scope_for_removal(&repo_root, &contradiction, &alice).is_err());
        let unrelated = CatalogEntry {
            work: identity::Work { launch_steam_app_id: Some("009".into()), ..ctx.work.clone() },
            ..ctx.clone()
        };
        assert!(scope_for_removal(&repo_root, &unrelated, &alice).is_err());
        let bob = run(Action::Pin(vec![steam_b]), &ctx).game.unwrap();
        assert_eq!(scope_for_removal(&repo_root, &ctx, &bob).unwrap().account.as_deref(), Some("202"));
        assert!(run(explicit(&alice), &ctx).removal_backup.is_none());
        assert!(run(explicit(&bob), &ctx).removal_backup.is_some());
    }

    #[test]
    fn pinning_an_unscoped_folder_keeps_the_previously_displayed_account_intact() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("maltoria-save-test-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let _cleanup = Sandbox(root.clone());
        let steam = root.join("Steam/userdata/101/007/remote");
        let plain = root.join("game/save");
        for dir in [&steam, &plain] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("slot"), b"one").unwrap();
        }
        let mut ctx = identity::CatalogEntry {
            key: identity::EntryKey {
                container: root.join("bottle").display().to_string(),
                entry: "one".into(),
            },
            work: identity::Work {
                title: "Game".into(),
                source: "manual".into(),
                launch_steam_app_id: Some("007".into()),
                ..Default::default()
            },
            container_name: "Test".into(),
            executable: None,
            profile_user: None, active_prefix: None, game_directory: Some(root.join("game")),
            backend: "wine".into(),
            scope_path: None,
            account: None,
        };
        let old = root.join("backups").join(ctx.key.legacy_key());
        let run = |a, c: &identity::CatalogEntry| execute_for_game(Ok(old.clone()), a, Some(c));
        let one = run(Action::Pin(vec![steam.clone()]), &ctx);
        assert_eq!(one.state, Status::Changed);
        assert_eq!(one.game.as_ref().unwrap().account.as_deref(), Some("101"));
        let plain_report = run(Action::Pin(vec![plain.clone()]), &ctx);
        assert_eq!(plain_report.state, Status::Changed);
        assert_eq!(plain_report.game.unwrap().account, None);
        assert_eq!(plain_report.settings.folders, [plain.clone()]);
        ctx.account = Some("101".into());
        let account = run(Action::Inspect, &ctx);
        assert_eq!(account.settings.folders, [steam.clone()]);
        assert_eq!(account.game.unwrap().set_id, one.game.unwrap().set_id);
        ctx.account = None;
        let removed = run(Action::Unpin(steam), &ctx);
        assert_eq!(removed.state, Status::Unconfigured);
        let unscoped = run(Action::Pin(vec![plain.clone()]), &ctx);
        assert_eq!(unscoped.settings.folders, [plain]);
        assert_eq!(unscoped.game.unwrap().account, None);
    }
    #[test]
    fn resync_never_synthesizes_an_exit_and_failed_alias_is_not_idle() {
        use crate::{runtime::RuntimeUpdate, bridge::dto::RuntimeEntryDto};
        let p = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let fixture = Sandbox(p.clone());
        fs::create_dir(&p).unwrap();
        let root = p.join("container");
        fs::create_dir(&root).unwrap();
        let alias = p.join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let mut sessions = Sessions::default();
        let update = |state: &str| RuntimeUpdate::merge("", vec![RuntimeEntryDto {
            id: "game".into(), state: state.into(), capabilities: 0,
        }]);
        let owner = |_: &str| Some(root.to_string_lossy().into_owned());
        sessions.observe(&update("running"), owner);
        let mut uncertain = update("idle");
        uncertain.failed_queries.push(alias.to_string_lossy().into_owned());
        assert!(sessions.observe(&uncertain, owner).is_empty());
        assert_eq!(sessions.observe(&update("idle"), owner).len(), 1);
        sessions.observe(&update("running"), owner);
        assert!(sessions.observe(&RuntimeUpdate::resync("", vec![]), owner).is_empty());
        assert!(sessions.observe(&update("idle"), owner).is_empty());
        drop(fixture);
    }
    #[test]
    fn only_confirmed_running_to_idle_triggers_once_in_the_original_bottle() {
        use crate::runtime::RuntimeUpdate;
        let mut sessions = Sessions::default();
        let mut observe = |state: &str, failed: bool| {
            let mut update = RuntimeUpdate::merge(
                "another",
                vec![crate::bridge::dto::RuntimeEntryDto {
                    id: "game".into(),
                    state: state.into(),
                    capabilities: 0,
                }],
            );
            if failed {
                update.failed_queries.push("owner".into());
            }
            sessions.observe(&update, |_| Some("owner".into()))
        };
        assert!(observe("launching", false).is_empty());
        assert!(observe("idle", false).is_empty());
        assert!(observe("running", false).is_empty());
        assert!(observe("idle", true).is_empty());
        assert_eq!(
            observe("idle", false),
            vec![GameKey {
                container: "owner".into(),
                id: "game".into()
            }]
        );
        assert!(observe("idle", false).is_empty());
    }
}
