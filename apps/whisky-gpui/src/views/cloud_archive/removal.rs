//! Per-install removal consent. Nothing in the confirmation or SavePage
//! continuation is persisted, and an asynchronous result cannot grant consent
//! to another installation, account, page, or retry.
use crate::saves::{GameKey, RemovalBackupReceipt};
use maltoria_saves::{GameIdentity, RemovalSourceProof, is_id};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
const BACKUP_REVIEW_WINDOW: Duration = Duration::from_secs(5 * 60);
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemovalTarget {
    pub(crate) work: Uuid,
    pub(crate) key: GameKey,
    pub(crate) title: String,
    pub(crate) path: PathBuf,
    pub(crate) transaction: Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemovalStage {
    Choice,
    BackupChoice,
    BackingUp,
    Confirm,
    Running,
    Failed,
    Finished,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SaveScope {
    install: String,
    set: String,
    backend: String,
    account: Option<String>,
}

impl SaveScope {
    fn capture(game: &GameIdentity) -> Option<Self> {
        (is_id(&game.install_id)
            && is_id(&game.set_id)
            && !matches!(game.backend.as_str(), "" | "legacy" | "unknown"))
        .then(|| Self {
            install: game.install_id.clone(),
            set: game.set_id.clone(),
            backend: game.backend.clone(),
            account: game.account.clone(),
        })
    }

    fn matches(&self, game: &GameIdentity) -> bool {
        self.install == game.install_id
            && self.set == game.set_id
            && self.backend == game.backend
            && self.account == game.account
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BackupTicket {
    intent: Uuid,
    attempt: Uuid,
    page: String,
    key: GameKey,
    scope: SaveScope,
}

#[derive(Clone, Debug)]
struct BackupAttestation {
    scope: SaveScope,
    expected: GameIdentity,
    version: String,
    proof: RemovalSourceProof,
    captured_at: Instant,
    manifest_digest: [u8; 32],
}

pub(crate) struct RemovalIntent {
    pub(crate) id: Uuid,
    pub(crate) target: RemovalTarget,
    pub(crate) stage: RemovalStage,
    pub(crate) recovery_path: Option<PathBuf>,
    page: Option<String>,
    scope: Option<SaveScope>,
    active_backup: Option<BackupTicket>,
    backup: Option<BackupAttestation>,
}

#[derive(Default)]
pub(crate) struct RemovalFlow {
    current: Option<RemovalIntent>,
}

impl RemovalFlow {
    pub(crate) fn get(&self) -> Option<&RemovalIntent> {
        self.current.as_ref()
    }

    fn action(&mut self, id: Uuid, stage: RemovalStage) -> Option<&mut RemovalIntent> {
        self.current
            .as_mut()
            .filter(|s| s.id == id && s.stage == stage)
    }

    pub(crate) fn open(&mut self, target: RemovalTarget) -> Uuid {
        // An already-dispatched helper operation cannot be replaced by
        // opening another modal, even when it belongs to a different work.
        if let Some(active) = self
            .current
            .as_ref()
            .filter(|s| s.stage == RemovalStage::Running)
        {
            return active.id;
        }
        let id = Uuid::new_v4();
        self.current = Some(RemovalIntent {
            id,
            target,
            stage: RemovalStage::Choice,
            recovery_path: None,
            page: None,
            scope: None,
            active_backup: None,
            backup: None,
        });
        id
    }

    pub(crate) fn choose_uninstall(&mut self, id: Uuid) -> bool {
        let Some(s) = self.current.as_mut().filter(|s| s.id == id &&
            (s.stage == RemovalStage::Choice || (s.stage == RemovalStage::Failed && s.recovery_path.is_none()))) else {
            return false;
        };
        s.stage = RemovalStage::BackupChoice;
        true
    }

    pub(crate) fn start_backup(&mut self, id: Uuid, key: &GameKey) -> bool {
        let Some(s) = self
            .action(id, RemovalStage::BackupChoice)
            .filter(|s| &s.target.key == key)
        else {
            return false;
        };
        s.stage = RemovalStage::BackingUp;
        true
    }

    pub(crate) fn bind_backup_page(&mut self, id: Uuid, key: &GameKey, page: &str) -> bool {
        let Some(s) = self
            .action(id, RemovalStage::BackingUp)
            .filter(|s| &s.target.key == key)
        else {
            return false;
        };
        if page.is_empty() || s.page.as_deref().is_some_and(|old| old != page) {
            return false;
        }
        s.page = Some(page.to_owned());
        true
    }

    pub(crate) fn permit_backup(
        &mut self,
        id: Uuid,
        key: &GameKey,
        page: &str,
        expected: &GameIdentity,
    ) -> Option<BackupTicket> {
        let scope = SaveScope::capture(expected)?;
        let s = self
            .action(id, RemovalStage::BackingUp)
            .filter(|s| &s.target.key == key)?;
        if s.active_backup.is_some()
            || s.page.as_deref().is_some_and(|old| old != page)
            || s.scope.as_ref().is_some_and(|old| old != &scope)
            || page.is_empty()
        {
            return None;
        }
        s.page = Some(page.to_owned());
        s.scope = Some(scope.clone());
        let ticket = BackupTicket {
            intent: id,
            attempt: Uuid::new_v4(),
            page: page.to_owned(),
            key: key.clone(),
            scope,
        };
        s.active_backup = Some(ticket.clone());
        Some(ticket)
    }

    pub(crate) fn abandon_backup(&mut self, ticket: &BackupTicket) {
        if let Some(s) = self.action(ticket.intent, RemovalStage::BackingUp)
            && s.active_backup.as_ref() == Some(ticket)
        {
            s.active_backup = None;
        }
    }

    pub(crate) fn complete_backup(
        &mut self,
        ticket: BackupTicket,
        key: &GameKey,
        page: &str,
        receipt: RemovalBackupReceipt,
    ) -> bool {
        let Some(s) = self.action(ticket.intent, RemovalStage::BackingUp) else {
            return false;
        };
        if s.active_backup.as_ref() != Some(&ticket)
            || &s.target.key != key
            || ticket.page != page
            || &ticket.key != key
        {
            return false;
        }
        s.active_backup = None;
        if !ticket.scope.matches(&receipt.game)
            || !is_id(&receipt.version)
            || receipt.captured_at.elapsed() > BACKUP_REVIEW_WINDOW
        {
            return false;
        }
        s.backup = Some(BackupAttestation {
            scope: ticket.scope,
            expected: receipt.game,
            version: receipt.version,
            proof: receipt.proof,
            captured_at: receipt.captured_at,
            manifest_digest: receipt.manifest_digest,
        });
        s.stage = RemovalStage::Confirm;
        true
    }

    fn backup_invalidated(&mut self, id: Uuid) {
        if let Some(s) = self.action(id, RemovalStage::Running) {
            s.stage = RemovalStage::BackupChoice;
            s.backup = None;
            s.scope = None;
            s.page = None;
            s.active_backup = None;
        }
    }

    pub(crate) fn back_to_backup_choice(&mut self, id: Uuid) -> bool {
        let Some(s) = self.current.as_mut().filter(|s| {
            s.id == id && matches!(s.stage, RemovalStage::BackingUp | RemovalStage::Confirm)
        }) else {
            return false;
        };
        s.active_backup = None;
        s.backup = None;
        s.page = None;
        s.scope = None;
        s.stage = RemovalStage::BackupChoice;
        true
    }

    pub(crate) fn choose_skip(&mut self, id: Uuid) -> bool {
        let Some(s) = self.action(id, RemovalStage::BackupChoice) else {
            return false;
        };
        s.stage = RemovalStage::Confirm;
        true
    }

    fn begin(&mut self, id: Uuid) -> Option<(RemovalTarget, Option<BackupAttestation>)> {
        let s = self.action(id, RemovalStage::Confirm)?;
        s.stage = RemovalStage::Running;
        Some((s.target.clone(), s.backup.take()))
    }

    fn finish(&mut self, id: Uuid, success: bool, recovery: Option<PathBuf>) {
        if let Some(s) = self.action(id, RemovalStage::Running) {
            s.recovery_path = recovery;
            s.stage = if success {
                RemovalStage::Finished
            } else {
                RemovalStage::Failed
            };
        }
    }

    pub(crate) fn cancel(&mut self) {
        if !self
            .current
            .as_ref()
            .is_some_and(|s| s.stage == RemovalStage::Running)
        {
            self.current = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn target() -> RemovalTarget {
        RemovalTarget {
            work: Uuid::new_v4(),
            key: GameKey {
                container: "/private/library/bottle".into(),
                id: "pinned:actual".into(),
            },
            title: "Synthetic".into(),
            path: "/private/library/game".into(),
            transaction: Uuid::new_v4(),
        }
    }
    fn account() -> GameIdentity {
        GameIdentity {
            install_id: Uuid::new_v4().to_string(),
            set_id: Uuid::new_v4().to_string(),
            backend: "wine".into(),
            account: Some("fictional-account".into()),
            ..Default::default()
        }
    }

    fn receipt(game: &GameIdentity, id: &str) -> RemovalBackupReceipt {
        let temp = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("maltoria-removal-proof-test-{}", Uuid::new_v4()));
        let mut dir = fs::DirBuilder::new();
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700).create(&temp).unwrap();
        let proof = Repository::removal_source_proof(&[maltoria_saves::Source {
            location: maltoria_saves::Location {
                single_file: false,
                id: Uuid::new_v4().to_string(),
                root: "custom".into(),
                relative: String::new(),
                label: "Synthetic".into(),
            },
            physical: temp.clone(),
        }])
        .unwrap();
        fs::remove_dir(&temp).unwrap();
        RemovalBackupReceipt {
            game: game.clone(),
            version: id.into(),
            proof,
            captured_at: Instant::now(),
            manifest_digest: [7; 32],
        }
    }

    #[test]
    fn neither_opening_the_flow_nor_finishing_backup_authorizes_removal() {
        let t = target();
        let mut f = RemovalFlow::default();
        let id = f.open(t.clone());
        assert!(f.begin(id).is_none());
        assert!(f.choose_uninstall(id));
        assert!(f.start_backup(id, &t.key));
        let game = account();
        assert!(f.bind_backup_page(id, &t.key, "page-a"));
        assert!(f.permit_backup(id, &t.key, "page-b", &game).is_none());
        let ticket = f.permit_backup(id, &t.key, "page-a", &game).unwrap();
        let fresh = Uuid::new_v4().to_string();
        assert!(f.complete_backup(ticket, &t.key, "page-a", receipt(&game, &fresh)));
        assert_eq!(f.get().unwrap().stage, RemovalStage::Confirm);
        let (approved, proof) = f.begin(id).unwrap();
        assert_eq!(approved, t);
        assert_eq!(proof.unwrap().version, fresh);
        assert!(f.begin(id).is_none());
    }

    #[test]
    fn stale_page_wrong_account_and_reopened_work_cannot_unlock_confirmation() {
        let t = target();
        let mut f = RemovalFlow::default();
        let id = f.open(t.clone());
        assert!(f.choose_uninstall(id));
        assert!(f.start_backup(id, &t.key));
        let game = account();
        let mut other = game.clone();
        other.account = Some("different-fictional-account".into());
        let ticket = f.permit_backup(id, &t.key, "first", &game).unwrap();
        let fresh = Uuid::new_v4().to_string();
        assert!(!f.complete_backup(ticket, &t.key, "first", receipt(&other, &fresh)));
        assert!(f.permit_backup(id, &t.key, "first", &other).is_none());
        let previous = f.permit_backup(id, &t.key, "first", &game).unwrap();
        f.abandon_backup(&previous);
        let replacement = f.permit_backup(id, &t.key, "first", &game).unwrap();
        assert!(!f.complete_backup(previous, &t.key, "first", receipt(&game, &fresh)));
        assert!(!f.complete_backup(
            replacement.clone(),
            &t.key,
            "different-page",
            receipt(&game, &fresh)
        ));
        f.cancel();
        let reopened = f.open(t.clone());
        assert_ne!(id, reopened);
        assert!(!f.complete_backup(replacement, &t.key, "first", receipt(&game, &fresh)));
        assert!(f.begin(reopened).is_none());
    }

    #[test]
    fn elapsed_backup_expires_and_stale_recheck_never_implicitly_skips() {
        let t = target();
        let g = account();
        let mut f = RemovalFlow::default();
        let id = f.open(t.clone());
        assert!(f.choose_uninstall(id));
        assert!(f.start_backup(id, &t.key));
        let token = f.permit_backup(id, &t.key, "page", &g).unwrap();
        let version = Uuid::new_v4().to_string();
        let mut stale = receipt(&g, &version);
        stale.captured_at -= BACKUP_REVIEW_WINDOW + Duration::from_secs(1);
        assert!(!f.complete_backup(token, &t.key, "page", stale));
        assert!(f.begin(id).is_none());
        let token = f.permit_backup(id, &t.key, "page", &g).unwrap();
        assert!(f.complete_backup(token, &t.key, "page", receipt(&g, &version)));
        assert!(f.begin(id).unwrap().1.is_some());
        f.backup_invalidated(id);
        assert_eq!(f.get().unwrap().stage, RemovalStage::BackupChoice);
        assert!(f.begin(id).is_none());
    }

    #[test]
    fn explicit_skip_still_requires_final_consent_and_stale_results_do_nothing() {
        let t = target();
        let mut f = RemovalFlow::default();
        let id = f.open(t.clone());
        assert!(!f.choose_skip(id));
        assert!(f.choose_uninstall(id));
        assert!(f.choose_skip(id));
        assert_eq!(f.get().unwrap().stage, RemovalStage::Confirm);
        assert!(f.begin(id).unwrap().1.is_none());
        f.cancel();
        assert_eq!(f.open(target()), id);
        f.finish(Uuid::new_v4(), true, None);
        assert_eq!(f.get().unwrap().stage, RemovalStage::Running);
        f.finish(id, true, Some("/private/library/recovery".into()));
        assert_eq!(f.get().unwrap().stage, RemovalStage::Finished);
    }
}

use super::{binding_store, cloud_work_key, data_root, load_archive_shelf, queue, update_shelf};
use crate::cloud_archive::ownership;
use crate::state::WhiskyApp;
use gpui_kit::Context;
use maltoria_saves::{
    Repository, Trigger,
    archive_install::local_removal::{InstallOwnership, LocalRemoval, Protection},
    identity::{CatalogEntry, Registry},
};
use std::{
    fs::{self, File},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

impl RemovalIntent {
    pub(crate) fn backed_up(&self) -> bool {
        self.backup.is_some()
    }
}

fn missing() -> io::Error {
    io::ErrorKind::NotFound.into()
}

fn owned_target(data: &Path, key: &GameKey) -> io::Result<(RemovalTarget, InstallOwnership)> {
    let proof = ownership::find(data, &key.container, &key.id)?.ok_or_else(missing)?;
    let work = load_archive_shelf()?
        .into_iter()
        .find(|w| {
            w.id == proof.work()
                && w.registered
                && w.container == key.container
                && w.directory.as_deref() == Some(proof.owned_directory())
        })
        .ok_or_else(missing)?;
    let target = RemovalTarget {
        work: proof.work(),
        key: key.clone(),
        title: work.title,
        path: proof.owned_directory().into(),
        transaction: proof.transaction(),
    };
    Ok((target, proof))
}

fn read_guard(root: &Path, name: &str) -> io::Result<File> {
    let path = root.join(name);
    let fd = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)?;
    let opened = fd.metadata()?;
    let named = fs::symlink_metadata(&path)?;
    if !opened.is_file()
        || opened.nlink() != 1
        || opened.mode() & 0o077 != 0
        || (opened.dev(), opened.ino()) != (named.dev(), named.ino())
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    fd.try_lock_shared().map_err(io::Error::from)?;
    Ok(fd)
}

fn check_backup(
    repository: &Repository,
    attested: &BackupAttestation,
    ctx: &CatalogEntry,
    target: &RemovalTarget,
) -> io::Result<()> {
    if ctx.key.container != target.key.container
        || ctx.key.entry != target.key.id
        || ctx.game_directory.as_deref() != Some(&target.path)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if attested.captured_at.elapsed() > BACKUP_REVIEW_WINDOW {
        return Err(io::ErrorKind::TimedOut.into());
    }
    let sources = crate::saves::sources_for_removal(repository.root(), ctx, &attested.expected)?;
    let version = repository.read_snapshot(&attested.version)?;
    if version.trigger != Trigger::Manual
        || !attested.scope.matches(&version.game)
        || crate::saves::removal_manifest_digest(&version)? != attested.manifest_digest
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    repository.verify_removal_backup(
        &attested.version,
        &attested.expected,
        &sources,
        &attested.proof,
        |progress| {
            if progress.files > 10_000
                || progress.bytes > (1 << 30)
                || attested.captured_at.elapsed() > BACKUP_REVIEW_WINDOW
            {
                return Err(io::ErrorKind::TimedOut.into());
            }
            Ok(())
        },
    )
}

fn protected_paths(
    data: &Path,
    target: &RemovalTarget,
    registered_elsewhere: Vec<PathBuf>,
    repository: &Path,
) -> io::Result<Protection> {
    let mut paths = registered_elsewhere;
    for work in load_archive_shelf()?
        .into_iter()
        .filter(|w| w.id != target.work)
    {
        if let Some(dir) = work.directory {
            paths.push(dir);
        }
    }
    paths.extend([
        data.join("downloads"),
        data.join("bindings"),
        data.join("registration-intents-v1"),
        data.join("cloud-install-ownership-v1"),
        repository.parent().unwrap_or(repository).into(),
    ]);
    let registry = Registry::read(repository)?;
    for install in registry.installations {
        for set in install.sets {
            // Even the removed game's saves are distinct from installation
            // files. Moving an embedded save root silently is not supported.
            paths.extend(set.scope_path);
            for location in set.locations.into_iter().chain(set.retired) {
                // Retain both the user's registered selection and proven physical root.
                paths.extend(location.selected);
                paths.extend(location.physical);
            }
        }
    }
    paths.sort();
    paths.dedup();
    Ok(Protection { protected: paths })
}

impl WhiskyApp {
    pub(crate) fn resolve_archive_removal_target<Done>(
        &mut self,
        key: GameKey,
        cx: &mut Context<Self>,
        done: Done,
    ) where
        Done: FnOnce(&mut Self, Option<RemovalTarget>, &mut Context<Self>) + 'static,
    {
        let lookup = key.clone();
        let worker = cx.background_executor().spawn(async move {
            smol::unblock(move || owned_target(&data_root()?, &lookup).map(|pair| pair.0)).await
        });
        cx.spawn(async move |app, cx| {
            let found = worker.await.ok();
            let _ = app.update(cx, |this, cx| {
                let existing = this
                    .games()
                    .iter()
                    .find(|g| g.container == key.container && g.id == key.id);
                let Some(existing) = existing else {
                    return;
                };
                let target =
                    found.filter(|t| existing.game_directory().as_deref() == Some(&t.path));
                done(this, target, cx);
            });
        })
        .detach();
    }
}

use super::CloudWork;
use crate::bridge::ArchiveRemovalAck as RemovalAck;

struct RemovalOutcome {
    rows: Option<Vec<CloudWork>>,
    recovery: Option<PathBuf>,
    success: bool,
    backup_changed: bool,
}

impl RemovalOutcome {
    fn unchanged() -> Self {
        Self {
            rows: None,
            recovery: None,
            success: false,
            backup_changed: false,
        }
    }
    fn pending(recovery: PathBuf) -> Self {
        Self {
            rows: None,
            recovery: Some(recovery),
            success: false,
            backup_changed: false,
        }
    }
}

fn remove_confirmed(
    target: &RemovalTarget,
    attestation: Option<&BackupAttestation>,
    save_context: Option<&CatalogEntry>,
    other_games: Vec<PathBuf>,
    mut idle: impl FnMut(&Path) -> io::Result<()>,
    helper: impl FnOnce(&InstallOwnership, &LocalRemoval) -> RemovalAck,
) -> io::Result<RemovalOutcome> {
    let data = data_root()?;
    let work_key = cloud_work_key(target.work);
    // The same stable lease already protects archive writes and unlinking.
    // An active download for another work is irrelevant to this decision.
    let _work_lease = queue::Lease::acquire(&data, &work_key)?;
    let (latest, owner) = owned_target(&data, &target.key)?;
    if &latest != target {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if queue::load(&data, &work_key)?
        .is_some_and(|job| !matches!(job.phase, queue::Phase::Complete | queue::Phase::Cancelled))
    {
        return Err(io::ErrorKind::WouldBlock.into());
    }

    // Keep reads and protection stable without invoking Repository::lock's
    // unrelated abandoned-stage cleanup. Shared locks follow the repository
    // → identity order used by save restore/export.
    let repository = Repository::open(crate::saves::store_root()?)?;
    let _read = read_guard(repository.root(), ".repository.lock")?;
    let _identity = read_guard(repository.root(), ".identity.lock")?;
    let protection = protected_paths(&data, target, other_games, repository.root())?;
    let unsafe_backup = std::cell::Cell::new(false);
    let staged = match LocalRemoval::stage_checked(&owner, &protection, || {
        idle(owner.container())?;
        if let Some(snapshot) = attestation {
            let freshness = save_context
                .ok_or_else(missing)
                .and_then(|ctx| check_backup(&repository, snapshot, ctx, target));
            if save_context.is_some() && freshness.is_err() {
                unsafe_backup.set(true);
            }
            freshness?;
        }
        Ok(())
    }) {
        Err(_) if unsafe_backup.get() => {
            return Ok(RemovalOutcome {
                backup_changed: true,
                ..RemovalOutcome::unchanged()
            });
        }
        Ok(staged) => staged,
        Err(error) => {
            if let Ok(Some(PendingRemoval::Staged { path, .. })) =
                local_removal::pending_status(&owner)
            {
                return Ok(RemovalOutcome::pending(path));
            }
            return Err(error);
        }
    };
    finish_approved_removal(&data, target, &owner, staged, helper, false)
}

fn finish_approved_removal(
    data: &Path,
    target: &RemovalTarget,
    owner: &InstallOwnership,
    staged: LocalRemoval,
    helper: impl FnOnce(&InstallOwnership, &LocalRemoval) -> RemovalAck,
    resuming: bool,
) -> io::Result<RemovalOutcome> {
    let recovery = staged.recovery_path().to_path_buf();
    match helper(owner, &staged) {
        RemovalAck::Rejected => {
            // Only an affirmative helper rejection makes rollback safe. An
            // unknown response may have followed a successful catalogue edit.
            return Ok(if staged.rollback().is_ok() {
                RemovalOutcome::unchanged()
            } else {
                RemovalOutcome::pending(recovery)
            });
        }
        RemovalAck::Unknown => return Ok(RemovalOutcome::pending(recovery)),
        RemovalAck::Success => (),
    }
    // No earlier branch touches the shelf/binding. Hold the exact work lease
    // until the helper acknowledgement, durable shelf edit and recovery marker.
    let rows = match update_shelf(|rows| {
        let existing = rows.iter().position(|w| w.id == owner.work());
        let Some(i) = existing else {
            // A crash may occur after the exact shelf mutation but before
            // recording the already successful acknowledgement locally.
            return if resuming { Ok(()) } else { Err(missing()) };
        };
        let w = &rows[i];
        if w.container != target.key.container
            || !w.registered
            || w.directory.as_deref() != Some(owner.owned_directory())
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        rows.remove(i);
        Ok(())
    }) {
        Ok(rows) => rows,
        Err(_) => return Ok(RemovalOutcome::pending(recovery)),
    };
    let finished = staged.finish();
    let path = match finished {
        Ok(path) => path,
        Err(_) => {
            return Ok(RemovalOutcome {
                rows: Some(rows),
                recovery: Some(recovery),
                success: false,
                backup_changed: false,
            });
        }
    };
    // These are Maltoria metadata only. Never follow the source, delete the
    // cloud file/cache, or remove anything in the user's recovery directory.
    let success = ownership::retire(data, owner).is_ok()
        && binding_store()
            .and_then(|store| store.unlink(&cloud_work_key(target.work)))
            .is_ok();
    Ok(RemovalOutcome {
        rows: Some(rows),
        recovery: Some(path),
        success,
        backup_changed: false,
    })
}

impl WhiskyApp {
    pub(crate) fn confirm_archive_uninstall(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(intent) = self
            .cloud_library
            .removal
            .get()
            .filter(|s| s.id == id && s.stage == RemovalStage::Confirm)
        else {
            return;
        };
        let key = intent.target.key.clone();
        if self.demo
            || !local_removal::physical_removal_available()
            || !self.service_available("folders.removeOwnedArchive")
            || !self.games().iter().any(|g| {
                g.container == key.container
                    && g.id == key.id
                    && g.game_directory().as_deref() == Some(&intent.target.path)
            })
        {
            self.show_notice(crate::i18n::s().common.unavailable, cx);
            return;
        }
        let other_games = self
            .bottle_entries
            .values()
            .flatten()
            .filter(|g| (g.container != key.container || g.id != key.id) && !g.is_launcher)
            .filter_map(crate::model::Game::game_directory)
            .filter(|path| path.is_absolute())
            .collect();
        let Some((target, backup)) = self.cloud_library.removal.begin(id) else {
            return;
        };
        let context = backup
            .as_ref()
            .map(|_| self.bridge.save_context(&key.container, &key.id));
        let idle = self.bridge.restore_probe();
        let helper = self.bridge.archive_remover();
        let worker = cx.background_executor().spawn(async move {
            let catalog = if let Some(context) = context {
                // A helper timeout/unavailable scope must not reuse the prior SavePage's
                // possibly stale account value. Skip here is never implicit.
                smol::future::race(async { context.recv().await.ok().flatten() }, async {
                    smol::Timer::after(std::time::Duration::from_secs(15)).await;
                    None
                })
                .await
            } else {
                None
            };
            smol::unblock(move || {
                remove_confirmed(
                    &target,
                    backup.as_ref(),
                    catalog.as_ref(),
                    other_games,
                    idle,
                    helper,
                )
                .unwrap_or_else(|_| RemovalOutcome::unchanged())
            })
            .await
        });
        cx.spawn(async move |app, cx| {
            let result = worker.await;
            let _ = app.update(cx, |this, cx| {
                if result.backup_changed {
                    this.cloud_library.removal.backup_invalidated(id);
                    this.show_notice(crate::i18n::s().cloud_remove.backup_changed, cx);
                    return;
                }
                if let Some(rows) = result.rows {
                    if let Some(shelf) = this.cloud_archive_shelf.as_mut() {
                        shelf.works = rows.clone();
                    }
                    this.cloud_library.replace(rows);
                    this.rebuild_entries();
                }
                this.cloud_library
                    .removal
                    .finish(id, result.success, result.recovery);
                this.refresh_library(cx);
                this.refresh_saved_downloads(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

use maltoria_saves::archive_install::local_removal::{self, PendingRemoval};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecoveryCard {
    pub(crate) work: Uuid,
    pub(crate) transaction: Uuid,
    pub(crate) attempt: Uuid,
    pub(crate) title: String,
    pub(crate) container: String,
    pub(crate) original: PathBuf,
    pub(crate) recovery: Option<PathBuf>,
    pub(crate) retained: bool,
}

impl RecoveryCard {
    pub(crate) fn id(&self) -> (Uuid, Uuid, Uuid) {
        (self.work, self.transaction, self.attempt)
    }

    fn matches(&self, owner: &InstallOwnership, phase: &PendingRemoval) -> bool {
        !self.retained
            && self.work == owner.work()
            && self.transaction == owner.transaction()
            && self.attempt == phase.attempt()
            && self.original == owner.owned_directory()
            && Path::new(&self.container) == owner.container()
            && match phase {
                PendingRemoval::Unmoved { .. } => self.recovery.is_none(),
                PendingRemoval::Staged { path, .. } => self.recovery.as_ref() == Some(path),
            }
    }
}

fn recovery_cards() -> io::Result<Vec<RecoveryCard>> {
    let data = data_root()?;
    // Work metadata is only a display label. Receipts remain discoverable
    // even when that independent shelf is damaged or temporarily unavailable.
    let titles = load_archive_shelf().unwrap_or_default();
    let named = |owner: &InstallOwnership| {
        titles
            .iter()
            .find(|row| {
                row.id == owner.work() && row.directory.as_deref() == Some(owner.owned_directory())
            })
            .map(|row| row.title.clone())
            .or_else(|| {
                owner
                    .owned_directory()
                    .file_name()
                    .map(|leaf| leaf.to_string_lossy().into_owned())
            })
            .unwrap_or_default()
    };
    let record = |owner: InstallOwnership, attempt, path, retained| -> Option<RecoveryCard> {
        Some(RecoveryCard {
            work: owner.work(),
            transaction: owner.transaction(),
            attempt,
            title: named(&owner),
            container: owner.container().to_str()?.into(),
            original: owner.owned_directory().into(),
            recovery: path,
            retained,
        })
    };
    let mut cards = ownership::pending(&data)?
        .into_iter()
        .filter_map(|(owner, phase)| match phase {
            PendingRemoval::Unmoved { attempt } => record(owner, attempt, None, false),
            PendingRemoval::Staged { attempt, path } => record(owner, attempt, Some(path), false),
        })
        .collect::<Vec<_>>();
    for (owner, terminal) in ownership::terminal(&data)? {
        if let Some(card) = record(owner, terminal.attempt, Some(terminal.path), true)
            && !cards.iter().any(|pending| pending.id() == card.id())
        {
            cards.push(card);
        }
    }
    Ok(cards)
}

fn checked_recovery_location(card: &RecoveryCard) -> io::Result<PathBuf> {
    let requested = card.recovery.clone().ok_or_else(missing)?;
    let data = data_root()?;
    let approved = if card.retained {
        ownership::terminal(&data)?
            .into_iter()
            .any(|(owner, completed)| {
                owner.work() == card.work
                    && owner.transaction() == card.transaction
                    && owner.container() == Path::new(&card.container)
                    && owner.owned_directory() == card.original
                    && completed.attempt == card.attempt
                    && completed.path == requested
            })
    } else {
        ownership::pending(&data)?
            .into_iter()
            .any(|(owner, phase)| {
                card.matches(&owner, &phase) && matches!(phase, PendingRemoval::Staged { .. })
            })
    };
    approved.then_some(requested).ok_or_else(missing)
}

fn recover_confirmed(
    card: &RecoveryCard,
    mut idle: impl FnMut(&Path) -> io::Result<()>,
    helper: impl FnOnce(&InstallOwnership, &LocalRemoval) -> RemovalAck,
) -> io::Result<RemovalOutcome> {
    let data = data_root()?;
    let _work_lease = queue::Lease::acquire(&data, &cloud_work_key(card.work))?;
    let (owner, phase) = ownership::pending(&data)?
        .into_iter()
        .find(|(owner, phase)| card.matches(owner, phase))
        .ok_or_else(missing)?;
    match phase {
        PendingRemoval::Unmoved { attempt } => {
            // Only cancel this exact marker after proving the original had not moved.
            LocalRemoval::cancel_unmoved(&owner, attempt)?;
            Ok(RemovalOutcome {
                rows: None,
                recovery: None,
                success: true,
                backup_changed: false,
            })
        }
        PendingRemoval::Staged { attempt, path } => {
            let staged = LocalRemoval::reopen_staged(&owner, attempt)?;
            if staged.recovery_path() != path {
                return Err(io::ErrorKind::InvalidData.into());
            }
            idle(owner.container())?;
            let target = RemovalTarget {
                work: owner.work(),
                transaction: owner.transaction(),
                title: card.title.clone(),
                path: card.original.clone(),
                key: GameKey {
                    container: card.container.clone(),
                    id: owner.entry_id().to_owned(),
                },
            };
            // No new move or new attempt. The helper may safely repeat only
            // this held journal's exact previously reviewed registration.
            finish_approved_removal(&data, &target, &owner, staged, helper, true)
        }
    }
}

impl WhiskyApp {
    pub(super) fn refresh_archive_removal_recovery(&mut self, cx: &mut Context<Self>) {
        if self.preview.sheet != Some(crate::state::PreviewSheet::CloudArchiveShelf) {
            return;
        }
        let generation = self.preview_sheet_generation;
        let worker = cx
            .background_executor()
            .spawn(async move { smol::unblock(recovery_cards).await });
        cx.spawn(async move |app, cx| {
            let found = worker.await;
            let _ = app.update(cx, |this, cx| {
                if this.preview_sheet_generation != generation
                    || this.preview.sheet != Some(crate::state::PreviewSheet::CloudArchiveShelf)
                {
                    return;
                }
                if let Ok(cards) = found {
                    if this
                        .cloud_library
                        .removal_recovery_choice
                        .as_ref()
                        .is_some_and(|choice| !cards.contains(choice))
                    {
                        this.cloud_library.removal_recovery_choice = None;
                    }
                    this.cloud_library.removal_recoveries = cards;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_checked_removal_modal_location(
        &mut self,
        id: Uuid,
        copy: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.cloud_remove_is_current(id) || (!copy && !self.service_available("system.reveal"))
        {
            return;
        }
        let Some(active) = self.cloud_library.removal.get().filter(|item| {
            item.id == id && (item.stage == RemovalStage::Choice || item.recovery_path.is_some())
        }) else {
            return;
        };
        let target = active.target.clone();
        let current_path = active.recovery_path.clone();
        let expected = current_path.clone();
        let examine = target.clone();
        let generation = self.preview_sheet_generation;
        let worker = cx.background_executor().spawn(async move {
            smol::unblock(move || -> io::Result<PathBuf> {
                if let Some(path) = expected {
                    let receipt = recovery_cards()?
                        .into_iter()
                        .find(|card| {
                            card.work == examine.work
                                && card.transaction == examine.transaction
                                && card.container == examine.key.container
                                && card.original == examine.path
                                && card.recovery.as_ref() == Some(&path)
                        })
                        .ok_or_else(missing)?;
                    return checked_recovery_location(&receipt);
                }
                let (live, owner) = owned_target(&data_root()?, &examine.key)?;
                if live != examine {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                local_removal::installed_location(&owner)
            })
            .await
        });
        cx.spawn(async move |app, cx| {
            let verified = worker.await;
            let _ = app.update(cx, |this, cx| {
                if !this.cloud_remove_is_current(id)
                    || this.preview_sheet_generation != generation
                    || !this.cloud_library.removal.get().is_some_and(|active| {
                        active.id == id
                            && active.target == target
                            && active.recovery_path == current_path
                            && (active.stage == RemovalStage::Choice
                                || active.recovery_path.is_some())
                    })
                {
                    return;
                }
                let Some(path) = verified.as_ref().ok().and_then(|p| p.to_str()) else {
                    this.show_notice(crate::i18n::s().common.unavailable, cx);
                    return;
                };
                if copy {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(path.to_owned()));
                    this.show_notice(crate::i18n::s().cloud_remove.path_copied, cx);
                } else if this.service_available("system.reveal") {
                    this.bridge.reveal(&target.key.container, path);
                }
            });
        })
        .detach();
    }

    pub(super) fn reveal_archive_recovery(&mut self, card: RecoveryCard, cx: &mut Context<Self>) {
        self.open_checked_recovery_location(card, false, cx)
    }

    pub(super) fn copy_archive_recovery_path(
        &mut self,
        card: RecoveryCard,
        cx: &mut Context<Self>,
    ) {
        self.open_checked_recovery_location(card, true, cx)
    }

    fn open_checked_recovery_location(
        &mut self,
        card: RecoveryCard,
        copy: bool,
        cx: &mut Context<Self>,
    ) {
        use crate::state::PreviewSheet;
        if self.preview.sheet != Some(PreviewSheet::CloudArchiveShelf)
            || !self.cloud_library.removal_recoveries.contains(&card)
            || (!copy && !self.service_available("system.reveal"))
        {
            return;
        }
        let exact = card.clone();
        let generation = self.preview_sheet_generation;
        let worker = cx
            .background_executor()
            .spawn(async move { smol::unblock(move || checked_recovery_location(&exact)).await });
        cx.spawn(async move |app, cx| {
            let verified = worker.await;
            let _ = app.update(cx, |this, cx| {
                if this.preview.sheet != Some(PreviewSheet::CloudArchiveShelf)
                    || this.preview_sheet_generation != generation
                    || !this.cloud_library.removal_recoveries.contains(&card)
                {
                    return;
                }
                let Some(path) = verified.as_ref().ok().and_then(|p| p.to_str()) else {
                    this.show_notice(crate::i18n::s().common.unavailable, cx);
                    this.refresh_archive_removal_recovery(cx);
                    return;
                };
                if copy {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(path.to_owned()));
                    this.show_notice(crate::i18n::s().cloud_remove.path_copied, cx);
                } else if this.service_available("system.reveal") {
                    this.bridge.reveal(&card.container, path);
                }
            });
        })
        .detach();
    }

    pub(super) fn recover_archive_removal(&mut self, card: RecoveryCard, cx: &mut Context<Self>) {
        use crate::state::PreviewSheet;
        let id = card.id();
        if card.retained
            || self.preview.sheet != Some(PreviewSheet::CloudArchiveShelf)
            || self.cloud_library.removal_recovery_choice.as_ref() != Some(&card)
            || !self.cloud_library.removal_recoveries.contains(&card)
            || self.cloud_library.removal_recovery_busy.is_some()
        {
            return;
        }
        if card.recovery.is_some() && !self.service_available("folders.removeOwnedArchive") {
            self.show_notice(crate::i18n::s().common.unavailable, cx);
            return;
        }
        self.cloud_library.removal_recovery_busy = Some(id);
        let idle = self.bridge.restore_probe();
        let helper = self.bridge.archive_remover();
        let worker = cx.background_executor().spawn(async move {
            smol::unblock(move || recover_confirmed(&card, idle, helper)).await
        });
        cx.spawn(async move |app, cx| {
            let result = worker.await.unwrap_or_else(|_| RemovalOutcome::unchanged());
            let _ = app.update(cx, |this, cx| {
                if this.cloud_library.removal_recovery_busy != Some(id) {
                    return;
                }
                this.cloud_library.removal_recovery_busy = None;
                this.cloud_library.removal_recovery_choice = None;
                if let Some(rows) = result.rows {
                    if let Some(shelf) = this.cloud_archive_shelf.as_mut() {
                        shelf.works = rows.clone();
                    }
                    this.cloud_library.replace(rows);
                    this.rebuild_entries();
                }
                let t = &crate::i18n::s().cloud_remove;
                if let Some(recovery) = result.recovery {
                    let label = if result.success { t.finished } else { t.failed };
                    this.show_notice(format!("{label} · {}", recovery.display()), cx);
                } else {
                    this.show_notice(
                        if result.success {
                            crate::i18n::s().common.done
                        } else {
                            t.failed
                        },
                        cx,
                    );
                }
                this.refresh_archive_removal_recovery(cx);
                if result.success {
                    this.refresh_library(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
