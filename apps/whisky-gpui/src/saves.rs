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
    pub game: Option<GameIdentity>,
    pub settings: Settings,
    pub history: Vec<Snapshot>,
    pub state: Status,
    pub suggestions: Option<Vec<maltoria_saves::discovery::Candidate>>,
    pub empty_review: Option<maltoria_saves::EmptyConfirmation>,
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
    Pin(Vec<PathBuf>),
    Unpin(PathBuf),
    Automatic(bool),
    Backup,
    BackupConfirmedEmpty(maltoria_saves::EmptyConfirmation),
    Exit,
}
fn checked(p: &Path, repo: &Repository) -> Result<(), Failure> {
    let f = p.canonicalize()?;
    let parent = repo.root().parent().ok_or(Failure::Unsafe)?;
    if !f.is_dir() || f == Path::new("/") || f.starts_with(parent) || parent.starts_with(&f) {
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
fn preference(repo: &Repository, set: &str, value: Option<bool>) -> io::Result<bool> {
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
fn run(
    old: &Path,
    ctx: Option<&CatalogEntry>,
    action: &Action,
    report: &mut Report,
) -> Result<Status, Failure> {
    let parent = old.parent().ok_or(Failure::Unsafe)?;
    let root = parent.join("repository-v1");
    if let Action::Discover | Action::Setup(..) = action {
        let Some(current) = ctx.filter(|c| {
            !matches!(c.backend.as_str(), "" | "legacy" | "unknown")
                && c.key.legacy_key() == old.file_name().unwrap_or_default().to_string_lossy()
        }) else {
            return Err(Failure::Io("library.saveContext".into()));
        };
        let candidates = maltoria_saves::discovery::suggest(current, &root);
        if let Action::Setup(candidate, automatic) = action {
            // Never upgrade a suggestion to an ongoing backup until both
            // identity and directory evidence have been checked again.
            if !candidates.contains(candidate) {
                return Err(Failure::Unstable);
            }
            if root.try_exists()?
                && identity::current_for_pin(&root, current)?
                    .is_some_and(|(_, dirs)| !dirs.is_empty())
            {
                return Err(Failure::Unstable);
            }
            return configure_and_capture(old, current, candidate.path.clone(), *automatic, report);
        }
        report.suggestions = Some(candidates);
        return run(old, ctx, &Action::Inspect, report);
    }

    if !root.try_exists()? && !old.try_exists()? && !matches!(action, Action::Pin(_)) {
        return Ok(Status::Unconfigured);
    }
    let repo = Repository::open(root)?;
    if old.is_dir() {
        let _ = legacy::migrate_entry(&repo, old)?;
    }
    let mut scoped = ctx.cloned();
    if let (Some(c), Action::Pin(new)) = (&mut scoped, action) {
        if let Some(account) = identity::account_for_selection(c, new)? {
            c.account = Some(account);
        }
    }
    let ctx = scoped.as_ref();
    let info = ctx
        .map(|c| {
            if matches!(action, Action::Pin(_)) {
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
        if matches!(action, Action::Inspect | Action::Exit) {
            return Ok(Status::Unconfigured);
        }
        return Err(Failure::Io("library.saveContext".into()));
    };
    if !matches!(action, Action::Pin(_)) && info.is_none() {
        return Ok(Status::Unconfigured);
    }
    let mut folders = report.settings.folders.clone();
    match action {
        Action::Pin(new) => {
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
    if !matches!(action, Action::Pin(_)) && write_ctx.account.is_none() {
        write_ctx.account = info.as_ref().and_then(|(g, _)| g.account.clone());
    }
    let (game, sources) = identity::resolve_current(repo.root(), &write_ctx, &folders)?;
    report.game = Some(game.clone());
    let opt = match action {
        Action::Automatic(v) => Some(*v && !sources.is_empty()),
        Action::Unpin(_) if sources.is_empty() => Some(false),
        _ => None,
    };
    report.settings = Settings {
        folders: identity::current(repo.root(), ctx)?.map_or(vec![], |p| p.1),
        automatic: preference(&repo, &game.set_id, opt)?,
    };
    if sources.is_empty() {
        return Ok(Status::Unconfigured);
    }
    let limit = |p: maltoria_saves::Progress| {
        if p.bytes > MAX_BYTES || p.files > MAX_ITEMS {
            Err(io::Error::other("per-title safety ceiling exceeded"))
        } else {
            Ok(())
        }
    };
    if matches!(action, Action::Backup | Action::BackupConfirmedEmpty(_))
        || (matches!(action, Action::Exit)
            && report.settings.automatic
            && !identity::account_ambiguous(repo.root(), ctx)?)
    {
        let trigger = if matches!(action, Action::Exit) {
            Trigger::Exit
        } else {
            Trigger::Manual
        };
        let guard = repo.lock()?;
        let result = if let Action::BackupConfirmedEmpty(ticket) = action {
            guard.capture_confirmed_empty(&game, &sources, ticket, limit)
        } else {
            // An automatic, batch or ordinary manual request has no approval.
            guard.capture(&game, &sources, trigger, false, limit)
        };
        drop(guard);
        let update = match result {
            Err(e) => record_empty_or_fail(report, e)?,
            Ok(o) => {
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
    match repo.inspect(&game, &sources, limit) {
        Ok(Inspection::Empty) => Ok(Status::Empty),
        Ok(Inspection::Changed) => Ok(Status::Changed),
        Ok(Inspection::Current) => Ok(Status::Current),
        Err(error) => record_empty_or_fail(report, error),
    }
}

fn configure_and_capture(
    old: &Path,
    ctx: &CatalogEntry,
    dir: PathBuf,
    automatic: bool,
    report: &mut Report,
) -> Result<Status, Failure> {
    // Pin through the same account detection, path and ownership validators as
    // manual setup. Never approve empty snapshots on behalf of the user.
    let mut scoped = ctx.clone();
    if let Some(account) = identity::account_for_selection(ctx, std::slice::from_ref(&dir))? {
        scoped.account = Some(account);
    }
    let status = run(old, Some(&scoped), &Action::Pin(vec![dir.clone()]), report)?;
    if status == Status::Empty {
        return Ok(status);
    }
    if report.settings.folders != [dir] {
        return Err(Failure::Unstable);
    }
    let status = run(old, Some(&scoped), &Action::Backup, report)?;
    if matches!(status, Status::Created | Status::Current) && automatic {
        let repo = Repository::open(old.parent().ok_or(Failure::Unsafe)?.join("repository-v1"))?;
        if let Some(game) = &report.game {
            report.settings.automatic = preference(&repo, &game.set_id, Some(true))?;
        }
    }
    Ok(status)
}

fn record_empty_or_fail(report: &mut Report, e: io::Error) -> Result<Status, Failure> {
    if let Some(ticket) = e.get_ref().and_then(|v| v.downcast_ref::<maltoria_saves::EmptyConfirmation>()) {
        report.empty_review = Some(ticket.clone());
        Ok(Status::Empty)
    } else {
        Err(e.into())
    }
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
            container_name: "Scope".into(), executable: None, game_directory: Some(bottle.clone()),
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
            game_directory: Some(root.join("game")),
            backend: "wine".into(),
            scope_path: None,
            account: None,
        };
        let old = root.join("backups").join(ctx.key.legacy_key());
        let run = |a| execute_for_game(Ok(old.clone()), a, Some(&ctx));
        let candidate = run(Action::Discover).suggestions.unwrap().remove(0);
        assert_eq!(candidate.path, dir);
        assert!(!root.join("backups").exists());
        fs::write(&p, b"new progress").unwrap();
        assert_eq!(
            run(Action::Setup(candidate, true)).state,
            Status::Failed(Failure::Unstable)
        );
        assert_eq!(run(Action::Inspect).state, Status::Unconfigured);
        let candidate = run(Action::Discover).suggestions.unwrap().remove(0);
        let report = run(Action::Setup(candidate.clone(), true));
        assert_eq!(report.state, Status::Created);
        assert!(report.settings.automatic);
        assert_eq!(report.history.len(), 1);
        assert_eq!(report.settings.folders, vec![dir]);
        assert!(report.history[0].id.is_some());
        assert_eq!(
            run(Action::Setup(candidate, false)).state,
            Status::Failed(Failure::Unstable)
        );
        assert!(run(Action::Inspect).settings.automatic);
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
            game_directory: Some(root.join("game")),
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
            game_directory: Some(root.join("game")),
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
