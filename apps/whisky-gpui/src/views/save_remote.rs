//! Selecting a cloud account restores the destination, not an operation.
mod remembered;
mod outbox;
#[cfg(test)]
mod import_flow_tests;
pub(crate) use outbox::queue_exit_upload;
mod sync;
pub(crate) use sync::{SaveSync, PendingLaunch, Handoff};
pub(crate) use remembered::Remembered;
use super::google_setup::{GoogleSurface, GoogleUse, google_auth_hint};
use crate::{
    controls::{
        FocusableExt, TypeExt, col, divider_line, icon, muted, pill_badge, round_button, row,
        section_card, text_tip,
    },
    i18n::s,
    state::{PreviewSheet, SidebarMode, WhiskyApp},
    theme,
    translation::format_bytes_human,
};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
    spinner::Spinner,
    switch::Switch,
};
use gpui_kit::{prelude::*, *};
use maltoria_saves::remote::{
    GcPreview, PublishProgress, PublishStage, Remote, RemoteGame, RemoteUsage, TransferStats,
    Version,
    cloud::{CancelAuthorization, Provider, Registration, Session},
    device_id,
};
use std::{
    io,
    ops::Range,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Separate keys let completion enter even when it immediately replaces progress.
#[derive(gpui_kit::IntoElement)]
struct TransferPhase(&'static str, bool, AnyElement);

impl RenderOnce for TransferPhase {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let phase = gpui_kit::base::Presence::new(self.0, true)
            .transition(theme::transition_emphasized(theme::DURATION_SHORT_4, self.1))
            .sample(window, cx);
        div().w_full().opacity(phase.progress).child(self.2)
    }
}

const IMPORT_REVIEW_PAGE_SIZE: usize = 20;

#[derive(Clone)]
enum Destination {
    Folder(PathBuf),
    Cloud(Session),
    Dav {
        endpoint: String,
        credentials: Option<(String, String)>,
    },
}
impl Destination {
    fn open(&self, limited: bool) -> io::Result<Remote> {
        match self {
            Self::Folder(p) => Remote::folder(p),
            Self::Cloud(session) => Remote::cloud(session.clone(), None),
            Self::Dav {
                endpoint,
                credentials,
            } => Remote::webdav(endpoint, credentials.clone(), limited.then_some(1 << 20)),
        }
    }
    fn label(&self) -> String {
        match self {
            Self::Folder(p) => p.display().to_string(),
            Self::Cloud(session) => provider_label(session.provider()).to_owned(),
            Self::Dav { endpoint, .. } => endpoint.clone(),
        }
    }
    fn icon_name(&self) -> &'static str {
        match self {
            Self::Folder(_) => "folder",
            Self::Dav { .. } => "globe",
            Self::Cloud(_) => "cloud-check",
        }
    }
}
fn provider_label(provider: Provider) -> &'static str {
    match provider {
        Provider::GoogleDrive => s().save_remote.google_drive_button,
        Provider::OneDrive => s().save_remote.onedrive_button,
    }
}
#[derive(Default)]
pub(crate) struct SaveRemote {
    destination: Option<Destination>,
    form: Option<[Entity<InputState>; 3]>,
    limited: bool,
    busy: bool,
    transfer: Option<uuid::Uuid>,
    after_import: AfterImport,
    sign_in: Option<SaveSignIn>,
    notice: Option<Notice>,
    history: Vec<Version>,
    cloud_games: Vec<maltoria_saves::identity::presets::Preset>,
    page: usize,
    preview: Option<ImportReview>,
    pending: Option<(Vec<String>, Option<String>)>,
    usage: Option<RemoteUsage>,
    keep_remote: Option<usize>,
    gc_remove: Vec<Version>,
    gc_preview: Option<GcPreview>,
    gc_history_deleted: bool,
    privacy_open: bool,
    gc_open: bool,

}

#[derive(Clone, Debug)]
pub(crate) enum BackupJobState {
    Running {
        progress: Arc<Mutex<PublishProgress>>,
        cancel: Arc<AtomicBool>,
    },
    Failed {
        message: String,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct BackupTaskUi {
    pub(crate) id: uuid::Uuid,
    pub(crate) destination: String,
    pub(crate) state: BackupJobState,
}

#[derive(Default)]
pub(crate) struct SaveBackupPanel {
    pub(crate) task: Option<BackupTaskUi>,
    pub(crate) expanded: bool,
    return_focus: Option<FocusHandle>,
    poll_task: Option<Task<()>>,
}
struct SaveSignIn {
    id: uuid::Uuid,
    provider: Provider,
    browser: Option<CancelAuthorization>,
}
struct ImportReview {
    version: Version,
    games: Vec<RemoteGame>,
    page: usize,
}
fn review_range(total: usize, page: usize) -> Range<usize> {
    let last_page = total.saturating_sub(1) / IMPORT_REVIEW_PAGE_SIZE;
    let start = page.min(last_page) * IMPORT_REVIEW_PAGE_SIZE;
    start..start.saturating_add(IMPORT_REVIEW_PAGE_SIZE).min(total)
}
enum Notice {
    Failure(String),
    NotConfigured,
    SignInFailed,
    GoogleAuth(&'static str),
    Imported,
    Published(Version),
    Empty,
    GcDone,
}
fn version_time(v: &Version) -> String {
    chrono::DateTime::from_timestamp_millis(v.created_ms).map_or_else(
        || s().common.unknown.to_owned(),
        |d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        },
    )
}
fn label_version(v: &Version) -> String {
    format!(
        "{} · {} · {}",
        version_time(v),
        v.device.get(..8).unwrap_or(&v.device),
        v.digest.get(..12).unwrap_or(&v.digest)
    )
}
pub(super) enum Job {
    Publish(Vec<String>, Option<String>),
    List,
    Preview(Version),
    Retrieve(Version, Option<String>, bool),
    Usage,
    GcPreview(usize),
    GcDeleteHistory(Vec<Version>),
    GcReclaim(GcPreview),
}
/// A download can finish after its initiating page is gone. Navigation is a
/// view-scoped continuation; importing the bytes is not.
#[derive(Default)]
enum AfterImport {
    #[default]
    Stay,
    Review(Option<maltoria_saves::identity::EntryKey>),
}
enum Answer {
    Published(Version, Option<TransferStats>),
    History(Vec<Version>, Vec<maltoria_saves::identity::presets::Preset>),
    Preview(Version, Vec<RemoteGame>),
    Imported(Vec<String>),
    Usage(RemoteUsage, Vec<Version>),
    GcPreview(Vec<Version>, Vec<Version>, GcPreview),
    GcHistoryDeleted(Vec<Version>, GcPreview),
    GcDone(RemoteUsage, Vec<Version>),
}
pub(super) fn delivery_notice(stats: &TransferStats) -> String {
    s().save_remote.incremental_notice(
        &format_bytes_human(stats.added),
        &format_bytes_human(stats.reused),
    )
}
impl WhiskyApp {
    // Closing Saves completely and the explicit Forget action end the UI
    // credential session. Switching tabs within the open Save Center keeps the
    // non-credential destination and browsed cloud history intact.
    pub(crate) fn leave_remote_panel(&mut self) {
        self.global_saves.plan = None;
        self.dismiss_google_setup_saves();
        self.save_remote.pending = None;
        self.save_remote.after_import = AfterImport::Stay;
        let migrating = self.global_saves.migration_versions.take().is_some();
        if self.cancel_cloud_sign_in() {
            return;
        }
        // While the Save Center page itself remains open, keep destination and
        // browsed history across tab switches unless leaving migration or WebDAV.
        if self.global_saves_open() && !migrating {
            if self.save_remote.form.is_some()
                || matches!(self.save_remote.destination, Some(Destination::Dav { .. }))
            {
                // WebDAV password stays strictly in-memory for the active tab.
                self.save_remote = SaveRemote::default();
            }
            return;
        }
        if migrating
            || self.save_remote.form.is_some()
            || self.save_remote.destination.is_some()
        {
            self.save_remote = SaveRemote::default();
        }
    }
    pub(crate) fn save_login_active(&self) -> bool {
        self.save_remote.sign_in.is_some()
    }
    fn cancel_cloud_sign_in(&mut self) -> bool {
        if let Some(operation) = self.save_remote.sign_in.take() {
            if let Some(cancel) = operation.browser {
                cancel.cancel();
            }
            self.save_remote = SaveRemote::default();
            true
        } else {
            false
        }
    }

    pub(crate) fn clear_google_save_session(&mut self) {
        self.clear_save_cloud_for(Provider::GoogleDrive);
    }

    pub(crate) fn clear_save_cloud_for(&mut self, provider: Provider) {
        self.cancel_save_discovery(provider);
        if self.save_remote.sign_in.as_ref().is_some_and(|op| op.provider == provider) {
            self.cancel_cloud_sign_in();
        } else if matches!(&self.save_remote.destination, Some(Destination::Cloud(s)) if s.provider() == provider) {
            self.save_remote = SaveRemote::default();
        }
    }

    fn connect_save_cloud(&mut self, provider: Provider, cx: &mut Context<Self>) {
        if self.offline() || self.cloud_pref_pending() || self.save_remote.busy || self.google_setup.busy() {
            return;
        }
        if provider == Provider::GoogleDrive {
            self.connect_google_from(GoogleUse::Saves, cx);
            return;
        }
        let Ok(registration) = Registration::configured(provider) else {
            self.save_remote.notice = Some(Notice::NotConfigured);
            cx.notify();
            return;
        };
        self.start_save_cloud(registration, false, cx);
    }

    pub(crate) fn start_save_cloud(
        &mut self,
        registration: Registration,
        google: bool,
        cx: &mut Context<Self>,
    ) {
        if self.offline() || self.cloud_pref_pending() || self.save_remote.busy || self.save_remote_in_flight.is_some() {
            return;
        }
        let id = uuid::Uuid::new_v4();
        let provider = if google { Provider::GoogleDrive } else { Provider::OneDrive };
        self.save_remote = SaveRemote {
            busy: true,
            sign_in: Some(SaveSignIn { id, provider, browser: None }),
            ..Default::default()
        };
        let task = smol::unblock(move || {
            let remember = crate::cloud_preferences::CloudPreferences::load().remember_login;
            let restored = registration.restore(None, remember).and_then(|restored| match restored {
                Some(session) if remember && !session.remembered() => match session.remember_on_device(){
                    Ok(())=>Ok(Some(session)),Err(e) if maltoria_saves::remote::cloud::persist::needs_reauthorization(&e)=>Ok(None), Err(e)=>Err(e),
                },
                value=>Ok(value),
            });
            (registration, remember, restored)
        });
        cx.spawn(async move |this, cx| {
            let (registration, remember, restored) = task.await;
            let _ = this.update(cx, |this, cx| {
                if !this.accepts_save_login(id) { return; }
                if this.offline() {
                    this.cancel_cloud_sign_in();
                    cx.notify();
                    return;
                }
                use maltoria_saves::remote::cloud::persist;
                let remember = match restored {
                    Ok(Some(session)) => {
                        this.finish_save_login(id, google, Ok(session), cx);
                        return;
                    }
                    Ok(None) => remember,

                    Err(e) if persist::needs_reauthorization(&e) => remember,
                    Err(e) => {
                        this.finish_save_login(id, google, Err(e), cx);
                        return;
                    }
                };
                // Neither a dismissed surface nor a background transfer may open consent.
                let t = &s().save_remote;
                match registration.start_with_policy(t.cloud_callback_received, t.cloud_sign_in_failed, remember) {
                    Err(e) => this.finish_save_login(id, google, Err(e), cx),
                    Ok(auth) => {
                        this.save_remote.sign_in.as_mut().unwrap().browser = Some(auth.cancellation());
                        cx.open_url(auth.url());
                        let task = smol::unblock(move || auth.complete());
                        cx.spawn(async move |this, cx| {
                            let result = task.await;
                            let _ = this.update(cx, |this, cx| this.finish_save_login(id, google, result, cx));
                        }).detach();
                        cx.notify();
                    }
                }
            });
        }).detach();
        cx.notify();
    }

    fn accepts_save_login(&self, id: uuid::Uuid) -> bool {
        self.save_remote.sign_in.as_ref().is_some_and(|op| op.id == id)
            && self.global_saves_open()
            && self.global_saves.remote_tab_active()
    }

    fn finish_save_login(&mut self, id: uuid::Uuid, google: bool, result: io::Result<Session>, cx: &mut Context<Self>) {
        if !self.accepts_save_login(id) { return; }
        let r = &mut self.save_remote;
        r.sign_in = None;
        r.busy = false;
        match result {
            Ok(session) => {
                r.destination = Some(Destination::Cloud(session.clone()));
                if !self.global_saves.exporting() && self.global_saves.migration_versions.is_none() {
                    self.save_automation_reconnected(&session,cx);
                    self.discover_cloud_saves(session, cx);
                }
            }
            Err(error) => r.notice = Some(if let Some(label)=sync::setup::specific(&error) {
                Notice::Failure(label.to_owned())
            } else if google { Notice::GoogleAuth(google_auth_hint(&error)) } else { Notice::Failure(remote_error_message(&error)) }),
        }
        cx.notify();
    }

    pub(crate) fn select_save_remote_directory(
        &mut self,
        paths: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if self.save_remote.busy || !self.global_saves_open() {
            return;
        }
        if let [p] = paths.as_slice() {
            self.save_remote = SaveRemote {
                destination: Some(Destination::Folder(p.into())),
                ..Default::default()
            };
            cx.notify();
        }
    }
    fn edit_remote_dav(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.save_remote.busy {
            return;
        }
        let t = &s().save_remote;
        let form = [
            (t.endpoint_hint, false),
            (t.username_hint, false),
            (t.password_hint, true),
        ]
        .map(|(hint, masked)| {
            cx.new(|cx| InputState::new(window, cx).placeholder(hint).masked(masked))
        });
        self.save_remote = SaveRemote {
            form: Some(form),
            limited: self.save_remote.limited,
            ..Default::default()
        };
        cx.notify()
    }
    fn accept_remote_dav(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Take the entire editor, including its undo history. An invalid URL may
        // itself contain a password, so do not retain it on validation failure.
        let Some(form) = self.save_remote.form.take() else {
            return;
        };
        let [endpoint, user, password] = form.each_ref().map(|f| f.read(cx).value().to_string());
        // Only the dedicated username may be carried into a fresh editor.
        // Never retain an untrusted URL, a password or either undo history.
        let safe_user = (!user.is_empty() && user.len() <= 254
            && user.chars().all(|c| c.is_alphanumeric() || ".@_-".contains(c)))
            .then(|| user.clone());
        let creds = if user.is_empty() && password.is_empty() {
            None
        } else {
            Some((user, password))
        };
        let trimmed_endpoint = endpoint.trim();
        let safe_endpoint = (!trimmed_endpoint.is_empty()
            && trimmed_endpoint.len() <= 512
            && !trimmed_endpoint.contains('@')
            && !trimmed_endpoint.chars().any(char::is_control))
        .then(|| trimmed_endpoint.to_owned());
        let dst = Destination::Dav {
            endpoint: trimmed_endpoint.to_owned(),
            credentials: creds,
        };
        if dst.open(false).is_err() {
            self.edit_remote_dav(window, cx);
            if let Some(fields) = &self.save_remote.form {
                if let Some(url) = safe_endpoint {
                    fields[0].update(cx, |s, cx| s.set_value(url, window, cx));
                }
                if let Some(user) = safe_user {
                    fields[1].update(cx, |s, cx| s.set_value(user, window, cx));
                }
            }
            self.save_remote.notice = Some(Notice::Failure(s().save_remote.error_webdav.to_owned()))
        } else {
            self.save_remote = SaveRemote {
                destination: Some(dst),
                limited: self.save_remote.limited,
                ..Default::default()
            };
        }
        cx.notify();
    }
    fn import_reviewed_remote(&mut self, version: &Version, cx: &mut Context<Self>) {
        if self
            .save_remote
            .preview
            .as_ref()
            .is_some_and(|review| &review.version == version && !review.games.is_empty())
        {
            self.run_remote(Job::Retrieve(version.clone(), None, true), cx);
        }
    }
    pub(crate) fn remote_usage(&self) -> Option<RemoteUsage> {
        self.save_remote.usage.clone()
    }
    pub(crate) fn remote_busy(&self) -> bool {
        self.save_remote.busy || self.save_remote_in_flight.is_some()
    }
    pub(crate) fn check_remote_usage(&mut self, cx: &mut Context<Self>) {
        if self.save_remote.destination.is_none()
            && let Some(last) = self.global_saves.remembered().cloned()
            && let Ok(dst) = last.reconnect(self.offline())
        {
            self.save_remote.limited = matches!(
                self.global_saves.remembered(),
                Some(Remembered::Webdav { limited: true, .. })
            );
            self.save_remote.destination = Some(dst);
        }
        if self.save_remote.destination.is_some() {
            self.run_remote(Job::Usage, cx);
        }
    }
    fn run_remote(&mut self, job: Job, cx: &mut Context<Self>) {
        if self.save_restore.busy() || self.save_remote.busy || self.save_remote_in_flight.is_some() || self.google_setup.busy()
        {
            return;
        }
        let Some(dst) = self.save_remote.destination.clone() else {
            return;
        };
        if self.offline() && !matches!(dst, Destination::Folder(_)) { return; }
        let transfer = uuid::Uuid::new_v4();
        self.save_remote_in_flight = Some(transfer);
        self.save_remote.transfer = Some(transfer);
        self.save_remote.after_import = if matches!(&job, Job::Retrieve(_, _, true)) {
            AfterImport::Review(self.focused_restore_target())
        } else { AfterImport::Stay };
        self.save_remote.busy = true;
        self.save_remote.notice = None;
        self.save_remote.pending = None;
        if !matches!(&job, Job::Retrieve(v, Some(_), _) if self.global_saves.migration_versions.is_some()
            && self.save_remote.preview.as_ref().is_some_and(|p| p.version == *v))
        {
            self.save_remote.preview = None;
        }
        if !matches!(&job, Job::GcPreview(_) | Job::GcDeleteHistory(_) | Job::GcReclaim(_)) {
            self.save_remote.gc_preview = None;
            self.save_remote.gc_remove.clear();
            self.save_remote.gc_history_deleted = false;
        }
        let is_publish = matches!(&job, Job::Publish(_, _));
        let publish_handles = if let Job::Publish(ids, _) = &job {
            let games_total = ids.len();
            let progress = Arc::new(Mutex::new(PublishProgress {
                stage: PublishStage::Preparing,
                games_done: 0,
                games_total,
                bytes_done: 0,
                bytes_total: 0,
                current_game: None,
            }));
            let cancel = Arc::new(AtomicBool::new(false));
            self.save_backup.task = Some(BackupTaskUi {
                id: transfer,
                destination: dst.label(),
                state: BackupJobState::Running {
                    progress: progress.clone(),
                    cancel: cancel.clone(),
                },
            });
            self.save_backup.poll_task = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    let keep = this
                        .update(cx, |this, cx| {
                            let active = matches!(
                                &this.save_backup.task,
                                Some(t) if t.id == transfer && matches!(t.state, BackupJobState::Running { .. })
                            );
                            if active {
                                cx.notify();
                            }
                            active
                        })
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
            }));
            Some((progress, cancel))
        } else {
            None
        };
        let limited = self.save_remote.limited;
        let plan = self.global_saves.plan.clone();
        let scope = self.global_saves.migration_versions.clone();
        let root = self.global_store_root();
        let task = cx.background_executor().spawn(async move {
            let remote = dst.open(limited)?;
            let last = Remembered::of(&dst, limited);
            Ok::<_, io::Error>(match job {
                Job::Publish(ids, batch) => {
                    let repo = maltoria_saves::Repository::open(root?)?;
                    let (progress, cancel) = publish_handles.unwrap();
                    let mut on_progress = |p: PublishProgress| {
                        if let Ok(mut guard) = progress.lock() {
                            *guard = p;
                        }
                    };
                    if let Some(plan) = plan {
                        if ids != plan.ids() {
                            return Err(io::ErrorKind::InvalidInput.into());
                        }
                        let (version, stats) = plan.deliver(&repo, &remote, &last.target_id()?, &cancel, &mut on_progress)?;
                        last.save(repo.root())?;
                        return Ok(Answer::Published(version, Some(stats)));
                    }
                    let device = device_id(&repo)?;
                    let version = match batch {
                        Some(b) => remote.publish_batch_with_progress(
                            &repo,
                            &device,
                            &b,
                            &cancel,
                            &mut on_progress,
                        )?,
                        None => remote.publish_with_progress(
                            &repo,
                            &device,
                            &ids,
                            &cancel,
                            &mut on_progress,
                        )?,
                    };
                    // The upload succeeded. A missing local note must not say otherwise.
                    let _ = super::global_saves::record_uploads(&repo, &ids);
                    let _ = last.save(repo.root());
                    Answer::Published(version, None)
                }
                Job::List => {
                    let versions = remote.versions()?;
                    let repo = root.ok().and_then(|p| {
                        let _ = last.save_if_unset(&p);
                        maltoria_saves::Repository::open(p).ok()
                    });
                    let games = remote
                        .continuations_all(repo.as_ref())
                        .unwrap_or_default();
                    Answer::History(versions, games)
                }
                Job::Preview(v) => {
                    let mut g = remote.inspect(&v)?;
                    if let Some((_, ids)) = scope {
                        g.retain(|game| ids.contains(&game.snapshot_id));
                    }
                    Answer::Preview(v, g)
                }
                Job::Retrieve(v, selection, _) => {
                    let repo = maltoria_saves::Repository::open(root?)?;
                    if let Some((_, ids)) = scope {
                        if !selection.as_ref().is_some_and(|id| ids.contains(id)) {
                            return Err(io::ErrorKind::InvalidInput.into());
                        }
                    }
                    Answer::Imported(remote.retrieve_selection(&repo, &v, selection.as_deref())?)
                }
                Job::Usage => {
                    let repo = root.ok().and_then(|p| maltoria_saves::Repository::open(p).ok());
                    let versions = remote.versions()?;
                    let usage = match repo.as_ref() {
                        Some(repo) => remote.usage_cached(repo)?,
                        None => remote.usage()?,
                    };
                    Answer::Usage(usage, versions)
                }
                Job::GcPreview(keep) => {
                    let repo = root.ok().and_then(|p| maltoria_saves::Repository::open(p).ok());
                    let versions = remote.versions()?;
                    let keep_n = keep.min(versions.len());
                    let kept = versions.iter().take(keep_n).cloned().collect::<Vec<_>>();
                    let remove = versions.iter().skip(keep_n).cloned().collect::<Vec<_>>();
                    let preview = match repo.as_ref() {
                        Some(repo) => remote.preview_gc_cached(repo, &kept)?,
                        None => remote.preview_gc(&kept)?,
                    };
                    Answer::GcPreview(versions, remove, preview)
                }
                Job::GcDeleteHistory(remove) => {
                    let repo = root.ok().and_then(|p| maltoria_saves::Repository::open(p).ok());
                    remote.delete_history(&remove)?;
                    let versions = remote.versions()?;
                    let preview = match repo.as_ref() {
                        Some(repo) => remote.preview_gc_cached(repo, &versions)?,
                        None => remote.preview_gc(&versions)?,
                    };
                    Answer::GcHistoryDeleted(versions, preview)
                }
                Job::GcReclaim(preview) => {
                    let repo = root.ok().and_then(|p| maltoria_saves::Repository::open(p).ok());
                    match repo.as_ref() {
                        Some(repo) => remote.reclaim_gc_cached(repo, &preview)?,
                        None => remote.reclaim_gc(&preview)?,
                    }
                    let versions = remote.versions()?;
                    let usage = match repo.as_ref() {
                        Some(repo) => remote.usage_cached(repo)?,
                        None => remote.usage()?,
                    };
                    Answer::GcDone(usage, versions)
                }
            })
        });
        cx.spawn(async move |this, cx| {
            let answer = task.await;
            let _ = this.update(cx, |this, cx| {
                this.finish_remote_with_kind(transfer, is_publish, answer, cx)
            });
        })
        .detach();
        cx.notify()
    }
    #[cfg(test)]
    fn finish_remote(
        &mut self,
        transfer: uuid::Uuid,
        answer: io::Result<Answer>,
        cx: &mut Context<Self>,
    ) {
        self.finish_remote_with_kind(transfer, false, answer, cx);
    }
    fn finish_remote_with_kind(
        &mut self,
        transfer: uuid::Uuid,
        is_publish: bool,
        answer: io::Result<Answer>,
        cx: &mut Context<Self>,
    ) {
        // Committing an import changes the local library, independently
        // of whether the old UI destination/credentials still exist.
        if self.save_remote_in_flight != Some(transfer) {
            return;
        }
        if is_publish {
            self.save_backup.poll_task = None;
            match &answer {
                Ok(Answer::Published(..)) => {
                    self.save_backup.task = None;
                    self.save_backup.expanded = false;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                    self.save_backup.task = None;
                    self.save_backup.expanded = false;
                }
                Err(error) => {
                    let message = remote_error_message(error);
                    if let Some(task) = self.save_backup.task.as_mut().filter(|t| t.id == transfer) {
                        task.state = BackupJobState::Failed { message };
                    }
                }
                _ => {}
            }
        }
        if let Err(error) = &answer
            && error.kind() != io::ErrorKind::Interrupted
        {
            log_remote_error(error);
        }
        if matches!(&answer, Ok(Answer::Imported(..))) {
            self.refresh_visible_save(cx);
        }
        if matches!(&answer, Ok(Answer::Imported(..) | Answer::Published(..))) {
            self.refresh_global_saves(cx);
        }
        self.save_remote_in_flight = None;
        let r = &mut self.save_remote;
        if r.transfer != Some(transfer) {
            let t = &s().save_remote;
            match answer {
                Ok(Answer::Imported(ids)) => {
                    self.global_saves.imported_versions(ids);
                    self.show_notice(t.imported_hint, cx);
                }
                Ok(Answer::Published(_, Some(stats))) => self.show_notice(delivery_notice(&stats), cx),
                Ok(Answer::Published(v, None)) => self.show_notice(t.published_hint(v.digest.get(..16).unwrap_or(&v.digest)), cx),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => self.show_notice(remote_error_message(&error), cx),
                _ => {}
            }
            cx.notify();
            return;
        }
        r.transfer = None;
        r.busy = false;
        match answer {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                if matches!(r.destination, Some(Destination::Cloud(_)))
                    && maltoria_saves::remote::cloud::persist::needs_reauthorization(&error)
                {
                    // Reconnect explicitly. Do not replay a publish, list, or restore.
                    *r = SaveRemote { notice: Some(Notice::SignInFailed), ..Default::default() };
                    cx.notify();
                    return;
                }
                r.notice = Some(
                    if maltoria_saves::remote::cloud::GoogleAuthIssue::from_io(&error).is_some() {
                        Notice::GoogleAuth(google_auth_hint(&error))
                    } else {
                        Notice::Failure(remote_error_message(&error))
                    },
                )
            }
            Ok(Answer::Published(v, stats)) => {
                if let Some(plan) = self.global_saves.plan.take() {
                    let complete = plan.ids().len() == plan.total;
                    self.global_saves.home();
                    self.leave_remote_panel();
                    if complete {
                        self.show_notice(stats.as_ref().map(delivery_notice)
                            .unwrap_or_else(|| s().save_remote.completed_notice.to_owned()), cx);
                    } else {
                        self.show_notice(format!("{} · {}", s().global_saves.partial,
                            s().save_remote.backup_games_progress(&plan.ids().len().to_string(), &plan.total.to_string())), cx);
                    }
                    cx.notify();
                    return;
                }
                r.notice = Some(Notice::Published(v));
                r.history.clear();
                r.preview = None;
                r.page = 0
            }
            Ok(Answer::History(h, games)) => {
                if self.global_saves.remembered().is_none() && let Some(dst) = &r.destination {
                    self.global_saves.set_remembered(Some(Remembered::of(dst, r.limited)));
                }
                if h.is_empty() {
                    r.notice = Some(Notice::Empty)
                }
                r.history = h;
                r.cloud_games = games;
                r.preview = None;
                r.page = 0
            }
            Ok(Answer::Preview(version, games)) => {
                r.preview = Some(ImportReview {
                    version,
                    games,
                    page: 0,
                })
            }
            Ok(Answer::Usage(usage, history)) => {
                r.usage = Some(usage);
                r.history = history;
                r.page = 0;
            }
            Ok(Answer::GcPreview(history, remove, preview)) => {
                r.history = history;
                r.gc_remove = remove;
                r.gc_preview = Some(preview);
                r.gc_history_deleted = false;
            }
            Ok(Answer::GcHistoryDeleted(history, preview)) => {
                r.history = history;
                r.gc_remove.clear();
                r.gc_preview = Some(preview);
                r.gc_history_deleted = true;
            }
            Ok(Answer::GcDone(usage, history)) => {
                r.usage = Some(usage);
                r.history = history;
                r.gc_preview = None;
                r.gc_remove.clear();
                r.gc_history_deleted = false;
                r.notice = Some(Notice::GcDone);
            }
            Ok(Answer::Imported(ids)) => {
                self.global_saves.imported_versions(ids.clone());
                r.notice = Some(Notice::Imported);
                if let AfterImport::Review(target) = std::mem::take(&mut r.after_import)
                    && self.global_saves_open() && self.global_saves.remote_tab_active() && !ids.is_empty()
                {
                    self.show_imported_saves_for(ids, target, cx);
                    return;
                }
            }
        }
        cx.notify()
    }
    pub(crate) fn save_remote_controls(&self, cx: &Context<Self>) -> AnyElement {
        let t = &s().save_remote;
        let c = &s().common;
        let r = &self.save_remote;
        let transfer_active = self.save_remote_in_flight.is_some();
        let blocked = self.save_restore.busy() || (self.offline() && !matches!(r.destination, Some(Destination::Folder(_))));
        let destination_busy = self.save_restore.busy() || r.busy || self.google_setup.busy() || transfer_active;

        let motion = self.motion_enabled(cx);
        let privacy_banner = crate::controls::AnimatedDisclosure::new(
            "remote-privacy-disclosure",
            t.privacy_details_title,
            r.privacy_open,
        )
        .card_framed(true)
        .motion(motion)
        .on_toggle(cx.listener(|this, _, _, cx| {
            this.save_remote.privacy_open = !this.save_remote.privacy_open;
            cx.notify();
        }))
        .body(
            muted(t.privacy_hint)
                .typ_leading(theme::TypeRole::LabelLarge),
        );

        let mut dest_body = col().gap(px(theme::SPACE_MD)).children(self.sync_setup_controls(true,cx)).children(self.remembered_row(destination_busy, cx)).child(self.cloud_login_preference(cx)).child(
            row()
                .flex_wrap()
                .gap(px(theme::SPACE_SM))
                .items_center()
                .child(
                    Button::new("remote-folder")
                        .icon(icon("folder", theme::ICON_SM))
                        .label(t.folder_button)
                        .disabled(
                            destination_busy || !self.service_available("system.chooseFolders"),
                        )
                        .on_click(cx.listener(|this, _, _, _| {
                            this.bridge.choose_folders("maltoria-save-remote-v1", "")
                        })),
                )
                .child(
                    Button::new("remote-dav")
                        .icon(icon("globe", theme::ICON_SM))
                        .label(t.dav_button)
                        .disabled(destination_busy)
                        .on_click(cx.listener(|this, _, w, cx| this.edit_remote_dav(w, cx))),
                )
                .child(
                    Button::new("remote-google-drive")
                        .icon(icon("cloud-upload", theme::ICON_SM))
                        .label(t.google_drive_button)
                        .disabled(destination_busy || self.offline())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.connect_save_cloud(Provider::GoogleDrive, cx)
                        })),
                )
                .child(self.google_setup_button(GoogleUse::Saves, destination_busy, cx))
                .child(
                    Button::new("remote-onedrive")
                        .icon(icon("cloud-upload", theme::ICON_SM))
                        .label(t.onedrive_button)
                        .disabled(destination_busy || self.offline())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.connect_save_cloud(Provider::OneDrive, cx)
                        })),
                )
                .when(r.form.is_some() || r.destination.is_some(), |d| {
                    d.child(div().flex_1()).child(
                        Button::new("remote-disconnect")
                            .ghost()
                            .label(t.forget_button)
                            .disabled(destination_busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_remote = SaveRemote::default();
                                this.forget_remembered(cx);
                            })),
                    )
                }),
        );

        if let Some(card) = self.google_setup_card(GoogleSurface::Saves, cx) {
            dest_body = dest_body.child(card);
        }
        if transfer_active && !r.busy {
            dest_body = dest_body.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .px(px(theme::SPACE_MD))
                    .py(px(theme::SPACE_SM))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::accent_subtle_bg()))
                    .border_1()
                    .border_color(rgba(theme::accent_subtle_border()))
                    .items_center()
                    .child(Spinner::new().with_size(px(14.)))
                    .child(
                        div()
                            .typ(theme::TypeRole::LabelLarge)
                            .text_color(rgb(theme::accent_fg()))
                            .child(c.processing),
                    ),
            );
        }
        if matches!(r.destination, Some(Destination::Cloud(_))) || r.sign_in.is_some() {
            dest_body = dest_body
                .child(muted(t.cloud_session_hint).typ_leading(theme::TypeRole::LabelLarge));
        }

        if let Some(Destination::Cloud(session)) = &r.destination {
            let labels = &s().cloud_accounts;
            dest_body = dest_body.child(muted(if session.remembered() { labels.remembered } else { labels.session_only }));
        }
        if let Some(form) = &r.form {
            let mut form_box = col()
                .gap(px(theme::SPACE_SM))
                .p(px(theme::SPACE_LG))
                .rounded(px(theme::RADIUS_SM))
                .bg(rgba(theme::card_bg_subtle()))
                .border_1()
                .border_color(rgba(theme::card_border()));
            for f in form {
                form_box = form_box.child(Input::new(f));
            }
            form_box = form_box.child(
                row().pt(px(theme::SPACE_XS)).justify_end().child(
                    Button::new("remote-dav-accept")
                        .primary()
                        .label(c.apply)
                        .on_click(cx.listener(|this, _, window, cx| this.accept_remote_dav(window, cx))),
                ),
            );
            dest_body = dest_body.child(form_box);
        }

        if let Some(dst) = &r.destination {
            dest_body = dest_body.child(
                row()
                    .gap(px(theme::SPACE_MD))
                    .px(px(theme::SPACE_LG))
                    .py(px(theme::SPACE_MD))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::installed_bg()))
                    .border_1()
                    .border_color(rgba(theme::card_border()))
                    .items_center()
                    .child(
                        icon(dst.icon_name(), theme::ICON_SM)
                            .text_color(rgb(theme::installed_fg())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family("monospace")
                            .typ(theme::TypeRole::LabelLarge)
                            .text_color(rgb(theme::installed_fg()))
                            .truncate()
                            .child(dst.label()),
                    ),
            );
            if matches!(dst, Destination::Dav { .. }) {
                dest_body = dest_body.child(
                    row()
                        .items_center()
                        .gap(px(theme::SPACE_MD))
                        .py(px(theme::SPACE_XS))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .typ(theme::TypeRole::BodyMedium)
                                .text_color(rgb(theme::text()))
                                .child(t.limit_hint),
                        )
                        .child(
                            Switch::new("remote-limit")
                                .checked(r.limited)
                                .disabled(blocked || r.busy || transfer_active)
                                .on_change(cx.listener(|this, v, _, cx| {
                                    this.save_remote.limited = *v;
                                    cx.notify()
                                })),
                        ),
                );
            }
            dest_body = dest_body.child(divider_line());

            let batch = self
                .global_saves
                .selected_batch
                .as_ref()
                .map(|b| b.id.clone());
            let ids = if let Some(b) = &self.global_saves.selected_batch {
                b.items
                    .iter()
                    .filter_map(|i| i.snapshot_id.clone())
                    .collect()
            } else {
                self.global_saves.selected_snapshots()
            };
            let current_pending = r
                .pending
                .as_ref()
                .is_some_and(|(s, b)| *s == ids && *b == batch);
            dest_body = dest_body.child(
                row()
                    .flex_wrap()
                    .gap(px(theme::SPACE_SM))
                    .when(self.global_saves.exporting(), |r0| {
                        r0.child(
                            Button::new("remote-publish")
                                .icon(icon("cloud-upload", theme::ICON_SM))
                                .label(if self.global_saves.plan.is_some() { t.continue_button } else { t.prepare_button })
                                .disabled(
                                    blocked || r.busy
                                        || transfer_active
                                        || ids.is_empty()
                                        || self.global_saves.migration_versions.is_some(),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.global_saves.plan.is_some() {
                                        this.run_remote(Job::Publish(ids.clone(), None), cx);
                                        return;
                                    }
                                    this.save_remote.pending = Some((ids.clone(), batch.clone()));
                                    this.save_remote.preview = None;
                                    cx.notify()
                                })),
                        )
                    })
                    .when(!self.global_saves.exporting(), |r0| {
                        r0.child(
                            Button::new("remote-list")
                                .icon(icon("clock-3", theme::ICON_SM))
                                .label(t.list_button)
                                .disabled(blocked || r.busy || transfer_active)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.run_remote(Job::List, cx)),
                                ),
                        )
                        .child(
                            Button::new("remote-usage")
                                .icon(icon("hard-drive", theme::ICON_SM))
                                .label(t.usage_button)
                                .disabled(blocked || r.busy || transfer_active)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.run_remote(Job::Usage, cx)),
                                ),
                        )
                    }),
            );
            if let Some(usage) = &r.usage {
                dest_body = dest_body.child(muted(t.usage_summary(
                    &usage.games.to_string(),
                    &usage.history.to_string(),
                    &usage.data_objects.to_string(),
                    &format_bytes_human(usage.data_bytes),
                )));
            }
            if !self.global_saves.exporting() {
                let keep = r.keep_remote.unwrap_or(10);
                let mut keep_row = row().flex_wrap().gap(px(theme::SPACE_SM));
                for n in [3usize, 10, 30] {
                    keep_row = keep_row.child(
                        Button::new(("remote-keep", n))
                            .small()
                            .when(keep == n, |b| b.primary())
                            .label(t.keep_remote(n))
                            .disabled(blocked || r.busy || transfer_active)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.save_remote.keep_remote = Some(n);
                                this.save_remote.gc_preview = None;
                                this.save_remote.gc_history_deleted = false;
                                cx.notify();
                            })),
                    );
                }
                let mut gc_body = col()
                    .gap(px(theme::SPACE_SM))
                    .child(keep_row)
                    .child(
                        row().child(
                            Button::new("remote-gc-preview")
                                .small()
                                .label(t.gc_preview_button)
                                .disabled(blocked || r.busy || transfer_active)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_remote(Job::GcPreview(keep), cx)
                                })),
                        ),
                    );
                if let Some(preview) = r.gc_preview.clone() {
                    let remove = r.gc_remove.clone();
                    let empty_gc = if r.gc_history_deleted {
                        preview.reclaim_objects.is_empty()
                    } else {
                        remove.is_empty()
                    };
                    gc_body = gc_body.child(
                        col()
                            .gap(px(theme::SPACE_SM))
                            .p(px(theme::SPACE_LG))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(theme::warning_bg()))
                            .border_1()
                            .border_color(rgba(theme::warning_border()))
                            .child(muted(if r.gc_history_deleted {
                                t.gc_reclaim_preview(
                                    &preview.reclaim_objects.len().to_string(),
                                    &preview.withheld_recent.to_string(),
                                    &format_bytes_human(preview.reclaim_bytes),
                                )
                            } else {
                                t.gc_history_preview(remove.len())
                            }))
                            .child(
                                Button::new("remote-gc-confirm")
                                    .primary()
                                    .label(if r.gc_history_deleted {
                                        t.gc_reclaim_confirm
                                    } else {
                                        t.gc_history_confirm
                                    })
                                    .disabled(blocked || r.busy || transfer_active || empty_gc)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.save_remote.gc_history_deleted {
                                            this.run_remote(Job::GcReclaim(preview.clone()), cx);
                                        } else {
                                            this.run_remote(
                                                Job::GcDeleteHistory(remove.clone()),
                                                cx,
                                            );
                                        }
                                    })),
                            ),
                    );
                }
                dest_body = dest_body.child(
                    crate::controls::AnimatedDisclosure::new(
                        "remote-gc-disclosure",
                        t.cloud_cleanup_title,
                        r.gc_open || r.gc_preview.is_some(),
                    )
                    .card_framed(true)
                    .motion(motion)
                    .on_toggle(cx.listener(|this, _, _, cx| {
                        this.save_remote.gc_open = !this.save_remote.gc_open;
                        cx.notify();
                    }))
                    .body(gc_body),
                );
            }
            if let Some((ids, batch)) = &r.pending
                && self.global_saves.exporting()
                && current_pending
            {
                let selected = ids.clone();
                let batch = batch.clone();
                dest_body = dest_body.child(
                    row()
                        .gap(px(theme::SPACE_MD))
                        .p(px(theme::SPACE_LG))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgba(theme::accent_subtle_bg()))
                        .border_1()
                        .border_color(rgba(theme::accent_subtle_border()))
                        .items_center()
                        .flex_wrap()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .typ(theme::TypeRole::BodyMedium)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme::accent_fg()))
                                .child(t.upload_count(&selected.len().to_string())),
                        )
                        .child(
                            Button::new("remote-cancel")
                                .small()
                                .ghost()
                                .label(c.cancel)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_remote.pending = None;
                                    cx.notify()
                                })),
                        )
                        .child(
                            Button::new("remote-confirm")
                                .small()
                                .primary()
                                .icon(icon("cloud-upload", theme::ICON_SM))
                                .label(t.publish_button)
                                .disabled(blocked || r.busy || transfer_active)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_remote(
                                        Job::Publish(selected.clone(), batch.clone()),
                                        cx,
                                    )
                                })),
                        ),
                );
            }
        }

        let mut root = col()
            .gap(px(theme::SPACE_XL))
            .children(self.save_handoff_card(cx))
            .child(privacy_banner)
            .child(section_card(t.title, None, dest_body));

        if !self.global_saves.exporting()
            && r.destination.is_some()
            && !r.cloud_games.is_empty()
        {
            let mut games_body = col().gap(px(theme::SPACE_XS));
            for (idx, preset) in r.cloud_games.iter().take(12).enumerate() {
                let ts = chrono::DateTime::from_timestamp_millis(preset.created_ms).map_or_else(
                    || c.unknown.to_owned(),
                    |d| {
                        d.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                            .to_string()
                    },
                );
                games_body = games_body.child(
                    row()
                        .id(("remote-cloud-game", idx))
                        .gap(px(theme::SPACE_MD))
                        .px(px(theme::SPACE_MD))
                        .py(px(theme::SPACE_SM))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgba(theme::card_bg_subtle()))
                        .border_1()
                        .border_color(rgba(theme::card_border()))
                        .items_center()
                        .child(icon("cloud-check", theme::ICON_SM).text_color(rgb(theme::accent_fg())))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .typ(theme::TypeRole::BodyMedium)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme::text()))
                                .truncate()
                                .child(preset.game.title.clone()),
                        )
                        .child(pill_badge(
                            preset.game.backend.clone(),
                            theme::badge_bg(),
                            theme::badge_text(),
                            None,
                        ))
                        .child(muted(ts).typ(theme::TypeRole::LabelMedium)),
                );
            }
            root = root.child(section_card(t.cloud_copy_title, None, games_body));
        }

        if !self.global_saves.exporting() && r.destination.is_some() && !r.history.is_empty() {
            let mut history_body = col().gap(px(theme::SPACE_SM));
            for (i, v) in r.history.iter().enumerate().skip(r.page * 10).take(10) {
                let v = v.clone();
                history_body = history_body.child(
                    row()
                        .gap(px(theme::SPACE_MD))
                        .px(px(theme::SPACE_LG))
                        .py(px(theme::SPACE_MD))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgba(theme::card_bg_subtle()))
                        .border_1()
                        .border_color(rgba(theme::card_border()))
                        .items_center()
                        .child(
                            icon("cloud-check", theme::ICON_SM).text_color(rgb(theme::subtext())),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .typ(theme::TypeRole::BodyMedium)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme::text()))
                                .truncate()
                                .child(version_time(&v)),
                        )
                        .child(pill_badge(
                            v.device.get(..8).unwrap_or(&v.device).to_owned(),
                            theme::badge_bg(),
                            theme::badge_text(),
                            None,
                        ))
                        .child(
                            Button::new(("remote-version", i))
                                .small()
                                .label(c.details)
                                .disabled(blocked || r.busy || transfer_active)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_remote(Job::Preview(v.clone()), cx)
                                })),
                        ),
                );
            }
            if r.history.len() > 10 {
                history_body = history_body.child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .justify_end()
                        .child(
                            Button::new("remote-prev")
                                .small()
                                .label(c.previous_page)
                                .disabled(r.busy || r.page == 0)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_remote.page = this.save_remote.page.saturating_sub(1);
                                    cx.notify()
                                })),
                        )
                        .child(
                            Button::new("remote-next")
                                .small()
                                .label(c.next_page)
                                .disabled(r.busy || (r.page + 1) * 10 >= r.history.len())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_remote.page += 1;
                                    cx.notify()
                                })),
                        ),
                );
            }
            root = root.child(section_card(s().saves.history, None, history_body));
        }

        if let Some((title, _)) = &self.global_saves.migration_versions {
            root = root
                .child(muted(title.clone()))
                .child(muted(s().migration.remote_hint));
        }
        if !self.global_saves.exporting()
            && r.destination.is_some()
            && let Some(review) = &r.preview
        {
            let total = review.games.len();
            let shown = review_range(total, review.page);
            let mut preview_body = col().gap(px(theme::SPACE_SM)).child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .flex_wrap()
                    .items_center()
                    .child(pill_badge(
                        label_version(&review.version),
                        theme::accent_subtle_bg(),
                        theme::accent_fg(),
                        Some(theme::accent_subtle_border()),
                    ))
                    .child(pill_badge(
                        t.import_count(total),
                        theme::badge_bg(),
                        theme::badge_text(),
                        None,
                    ))
                    .when(total > IMPORT_REVIEW_PAGE_SIZE, |r| {
                        r.child(
                            muted(t.import_page(shown.start + 1, shown.end, total))
                                .typ(theme::TypeRole::LabelMedium),
                        )
                    }),
            );
            for (index, g) in review.games[shown.clone()].iter().enumerate() {
                let version = review.version.clone();
                let version_restore = review.version.clone();
                let snapshot = g.snapshot_id.clone();
                let snapshot_restore = g.snapshot_id.clone();
                let time = chrono::DateTime::from_timestamp_millis(g.created_ms).map_or_else(
                    || c.unknown.to_owned(),
                    |x| {
                        x.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                            .to_string()
                    },
                );
                preview_body = preview_body.child(
                    row()
                        .gap(px(theme::SPACE_MD))
                        .px(px(theme::SPACE_MD))
                        .py(px(theme::SPACE_SM))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgba(theme::card_bg_subtle()))
                        .border_1()
                        .border_color(rgba(theme::card_border()))
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .typ(theme::TypeRole::BodyMedium)
                                .text_color(rgb(theme::text()))
                                .truncate()
                                .child(g.title.clone()),
                        )
                        .child(muted(time).typ(theme::TypeRole::LabelMedium))
                        .child(
                            Button::new(("remote-import-one", index))
                                .small()
                                .ghost()
                                .label(t.download_only)
                                .disabled(blocked || r.busy || transfer_active)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.save_remote.preview.as_ref().is_some_and(|p| {
                                        p.version == version
                                            && p.games.iter().any(|g| g.snapshot_id == snapshot)
                                    }) {
                                        this.run_remote(
                                            Job::Retrieve(version.clone(), Some(snapshot.clone()), false),
                                            cx,
                                        );
                                    }
                                })),
                        )
                        .child(
                            Button::new(("remote-restore-one", index))
                                .small()
                                .primary()
                                .icon(icon("download", theme::ICON_SM))
                                .label(t.download_and_restore)
                                .disabled(blocked || r.busy || transfer_active)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.save_remote.preview.as_ref().is_some_and(|p| {
                                        p.version == version_restore
                                            && p.games
                                                .iter()
                                                .any(|g| g.snapshot_id == snapshot_restore)
                                    }) {
                                        this.run_remote(
                                            Job::Retrieve(
                                                version_restore.clone(),
                                                Some(snapshot_restore.clone()), true,
                                            ),
                                            cx,
                                        );
                                    }
                                })),
                        ),
                );
            }
            let version = review.version.clone();
            preview_body = preview_body.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .pt(px(theme::SPACE_XS))
                    .items_center()
                    .when(total > IMPORT_REVIEW_PAGE_SIZE, |row_el| {
                        row_el
                            .child(
                                Button::new("remote-review-prev")
                                    .small()
                                    .label(c.previous_page)
                                    .disabled(r.busy || shown.start == 0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(review) = &mut this.save_remote.preview {
                                            review.page = review.page.saturating_sub(1);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                Button::new("remote-review-next")
                                    .small()
                                    .label(c.next_page)
                                    .disabled(r.busy || shown.end == total)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(review) = &mut this.save_remote.preview {
                                            if review_range(review.games.len(), review.page).end
                                                < review.games.len()
                                            {
                                                review.page += 1;
                                                cx.notify();
                                            }
                                        }
                                    })),
                            )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("remote-fetch")
                            .primary()
                            .icon(icon("download", theme::ICON_SM))
                            .label(t.restore_all(total))
                            .disabled(
                                r.busy
                                    || total == 0
                                    || self.global_saves.migration_versions.is_some(),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.import_reviewed_remote(&version, cx)
                            })),
                    ),
            );
            root = root.child(section_card(c.details, None, preview_body));
        }

        if r.busy || transfer_active {
            root = root.child(TransferPhase("save-upload-working", motion,
                row()
                    .gap(px(theme::SPACE_MD))
                    .px(px(theme::SPACE_LG))
                    .py(px(theme::SPACE_MD))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::accent_subtle_bg()))
                    .border_1()
                    .border_color(rgba(theme::accent_subtle_border()))
                    .items_center()
                    .child(Spinner::new().with_size(px(14.)))
                    .child(
                        div()
                            .typ(theme::TypeRole::BodyMedium)
                            .text_color(rgb(theme::accent_fg()))
                            .child(if r.sign_in.as_ref().is_some_and(|op| op.browser.is_some()) {
                                t.cloud_wait_browser
                            } else if transfer_active && r.transfer.is_none() {
                                t.detached_transfer
                            } else {
                                c.processing
                            }),
                    )
                    .when(r.sign_in.is_some(), |bar| {
                        bar.child(
                            Button::new("remote-cloud-cancel")
                                .ghost()
                                .label(c.cancel)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_cloud_sign_in();
                                    cx.notify();
                                })),
                        )
                    })
                    .when(
                        r.sign_in.is_none()
                            && matches!(
                                self.save_backup.task.as_ref().map(|t| &t.state),
                                Some(BackupJobState::Running { .. })
                            ),
                        |bar| {
                            bar.child(div().flex_1()).child(
                                Button::new("remote-backup-cancel")
                                    .small()
                                    .ghost()
                                    .label(c.cancel)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_remote_backup(cx);
                                    })),
                            )
                        },
                    ).into_any_element(),
            ));
        }
        if let Some(n) = &r.notice {
            let (bg, border, fg, icon_name, text) = match n {
                Notice::Failure(message) => (
                    theme::danger_bg(),
                    theme::danger_border(),
                    theme::danger_fg(),
                    "triangle-alert",
                    message.clone(),
                ),
                Notice::NotConfigured => (
                    theme::card_bg_subtle(),
                    theme::card_border(),
                    theme::subtext(),
                    "info",
                    t.cloud_not_configured.to_owned(),
                ),
                Notice::SignInFailed => (
                    theme::danger_bg(),
                    theme::danger_border(),
                    theme::danger_fg(),
                    "triangle-alert",
                    t.cloud_sign_in_failed.to_owned(),
                ),
                Notice::GoogleAuth(message) => (
                    theme::card_bg_subtle(),
                    theme::card_border(),
                    theme::subtext(),
                    "info",
                    (*message).to_owned(),
                ),
                Notice::Imported => (
                    theme::installed_bg(),
                    theme::card_border(),
                    theme::installed_fg(),
                    "circle-check",
                    t.imported_hint.to_owned(),
                ),
                Notice::Published(v) => (
                    theme::installed_bg(),
                    theme::card_border(),
                    theme::installed_fg(),
                    "cloud-check",
                    t.published_hint(v.digest.get(..16).unwrap_or(&v.digest)),
                ),
                Notice::GcDone => (
                    theme::installed_bg(),
                    theme::card_border(),
                    theme::installed_fg(),
                    "circle-check",
                    t.gc_done.to_owned(),
                ),
                Notice::Empty => (
                    theme::card_bg_subtle(),
                    theme::card_border(),
                    theme::subtext(),
                    "info",
                    t.empty_hint.to_owned(),
                ),
            };
            root = root.child(TransferPhase("save-upload-result", motion,
                row()
                    .gap(px(theme::SPACE_MD))
                    .px(px(theme::SPACE_LG))
                    .py(px(theme::SPACE_MD))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(bg))
                    .border_1()
                    .border_color(rgba(border))
                    .items_center()
                    .child(icon(icon_name, theme::ICON_SM).text_color(rgb(fg)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .typ_leading(theme::TypeRole::BodyMedium)
                            .text_color(rgb(fg))
                            .child(text),
                    ).into_any_element(),
            ));
        }

        root.into_any_element()
    }

    pub(crate) fn cancel_remote_backup(&mut self, cx: &mut Context<Self>) {
        let Some(task) = self.save_backup.task.take() else {
            return;
        };
        if let BackupJobState::Running { cancel, .. } = task.state {
            cancel.store(true, Ordering::Release);
        }
        self.save_backup.poll_task = None;
        self.save_backup.expanded = false;
        self.save_backup.return_focus = None;
        if self.save_remote_in_flight == Some(task.id) {
            self.save_remote_in_flight = None;
        }
        if self.save_remote.transfer == Some(task.id) {
            self.save_remote.transfer = None;
            self.save_remote.busy = false;
        }
        cx.notify();
    }

    pub(crate) fn dismiss_failed_remote_backup(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.save_backup.task.as_ref().map(|t| &t.state),
            Some(BackupJobState::Failed { .. })
        ) {
            self.save_backup.task = None;
            self.save_backup.expanded = false;
            self.save_backup.return_focus = None;
            cx.notify();
        }
    }

    pub(crate) fn collapse_save_backup_details(&mut self) {
        self.save_backup.expanded = false;
        self.save_backup.return_focus = None;
    }

    pub(crate) fn toggle_save_backup_details(&mut self, cx: &mut Context<Self>) {
        if self.sidebar != SidebarMode::Hidden
            && !self.has_library_overlay_open()
            && self.save_backup.task.is_some()
        {
            if self.save_backup.expanded {
                self.collapse_save_backup_details();
            } else {
                self.collapse_archive_download_details();
                self.save_backup.expanded = true;
            }
            cx.notify();
        }
    }

    fn toggle_save_backup_details_from(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dismiss_save_backup_details(window, cx) {
            self.toggle_save_backup_details(cx);
            if self.save_backup.expanded {
                self.save_backup.return_focus = window.focused(cx);
            }
        }
    }

    pub(crate) fn dismiss_save_backup_details(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.sidebar == SidebarMode::Hidden
            || !self.save_backup.expanded
            || self.has_library_overlay_open()
            || self.save_backup.task.is_none()
        {
            return false;
        }
        let restore = self.save_backup.return_focus.take();
        self.collapse_save_backup_details();
        if let Some(handle) = restore {
            window.focus(&handle, cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn save_backup_indicator(
        &self,
        rail: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let task = self.save_backup.task.as_ref()?;
        let t = &s().save_remote;
        let (stage_text, fraction, is_failed) = backup_task_summary(task);
        let title = format!("{} · 1", t.backup_tasks);
        let tip = format!("{} · {}", task.destination, stage_text);
        let tone = if is_failed {
            theme::warning_fg()
        } else {
            theme::accent_fg()
        };
        if rail {
            return Some(
                row()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        round_button("backup-rail-chip", "cloud-upload")
                            .size(px(28.))
                            .tooltip(text_tip(tip))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_save_backup_details_from(window, cx)
                            }))
                            .key_focus("sidebar-rail-save-backup")
                            .tab_index(1),
                    )
                    .when_some(fraction, |r, p| {
                        r.child(
                            col()
                                .rounded_full()
                                .overflow_hidden()
                                .bg(rgb(theme::surface_container_highest()))
                                .w(px(2.5))
                                .h(px(22.))
                                .justify_end()
                                .child(div().rounded_full().bg(rgb(tone)).w_full().h(relative(p))),
                        )
                    })
                    .into_any_element(),
            );
        }
        Some(
            col()
                .id("backup-sidebar-chip")
                .cursor_pointer()
                .w_full()
                .gap(px(4.))
                .px(px(7.))
                .py(px(5.))
                .rounded(px(6.))
                .bg(rgba(theme::card_bg_subtle()))
                .hover(|d| d.bg(rgba(theme::accent_subtle_bg())))
                .tooltip(text_tip(tip))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_save_backup_details_from(window, cx)
                }))
                .child(
                    row()
                        .gap(px(5.))
                        .child(icon("cloud-upload", theme::ICON_SM).text_color(rgb(tone)))
                        .child(div().min_w_0().flex_1().truncate().text_xs().child(title))
                        .child(if self.save_backup.expanded {
                            "⌄"
                        } else {
                            "⌃"
                        }),
                )
                .when_some(fraction, |c, p| {
                    c.child(
                        col()
                            .w_full()
                            .h(px(3.))
                            .rounded_full()
                            .overflow_hidden()
                            .bg(rgb(theme::surface_container_highest()))
                            .child(div().rounded_full().bg(rgb(tone)).h_full().w(relative(p))),
                    )
                })
                .key_focus("sidebar-expanded-save-backup")
                .tab_index(1)
                .into_any_element(),
        )
    }

    pub(crate) fn save_backup_widget(
        &self,
        left: f32,
        width: f32,
        height: f32,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if self.sidebar == SidebarMode::Hidden
            || !self.save_backup.expanded
            || self.has_library_overlay_open()
            || width < 220.
            || height < 220.
        {
            return None;
        }
        let task = self.save_backup.task.as_ref()?;
        let t = &s().save_remote;
        let c = &s().common;
        let (stage_text, fraction, is_failed) = backup_task_summary(task);
        let tone = if is_failed {
            theme::warning_fg()
        } else {
            theme::accent_fg()
        };

        let mut detail = col().gap(px(5.));
        let motion = self.motion_enabled(cx);
        match &task.state {
            BackupJobState::Running { progress, .. } => {
                if let Ok(p) = progress.lock() {
                    detail = detail.child(
                        crate::controls::AnimatedProgressBar::new(
                            "save-backup-widget-progress",
                            fraction,
                        )
                        .motion(motion),
                    );
                    if p.bytes_total > 0 {
                        detail = detail.child(muted(format!(
                            "{} / {}",
                            format_bytes_human(p.bytes_done.min(p.bytes_total)),
                            format_bytes_human(p.bytes_total),
                        )));
                    }
                    if p.games_total > 0 {
                        detail = detail.child(muted(t.backup_games_progress(
                            &p.games_done.to_string(),
                            &p.games_total.to_string(),
                        )));
                    }
                    if let Some(name) = &p.current_game {
                        detail = detail.child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(rgb(theme::subtext()))
                                .child(name.clone()),
                        );
                    }
                }
            }
            BackupJobState::Failed { message } => {
                detail = detail.child(
                    div()
                        .min_w_0()
                        .text_xs()
                        .text_color(rgb(theme::danger_fg()))
                        .child(message.clone()),
                );
            }
        }

        let mut actions = row().gap(px(6.)).flex_wrap();
        actions = actions.child(
            Button::new("backup-panel-open")
                .small()
                .primary()
                .label(t.backup_open_saves)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dismiss_save_backup_details(window, cx);
                    this.open_global_saves(cx);
                })),
        );
        if is_failed {
            actions = actions.child(
                Button::new("backup-panel-dismiss")
                    .small()
                    .ghost()
                    .label(t.backup_dismiss)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dismiss_failed_remote_backup(cx);
                    })),
            );
        } else {
            actions = actions.child(
                Button::new("backup-panel-cancel")
                    .small()
                    .ghost()
                    .label(c.cancel)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cancel_remote_backup(cx);
                    })),
            );
        }

        let card = col()
            .id("save-backup-card")
            .gap(px(5.))
            .p(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(rgba(theme::card_border()))
            .bg(rgba(theme::card_bg_subtle()))
            .child(
                row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(task.destination.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(rgb(tone))
                            .child(stage_text),
                    ),
            )
            .child(detail)
            .child(actions);

        Some(
            col()
                .id("save-backup-panel")
                .absolute()
                .bottom(px(78.))
                .left(px(left))
                .w(px(width.min(360.)))
                .occlude()
                .p(px(10.))
                .gap(px(8.))
                .rounded(px(12.))
                .border_1()
                .border_color(rgba(theme::toast_border()))
                .shadow_lg()
                .bg(rgb(theme::toast_bg()))
                .text_color(rgb(theme::text()))
                .child(
                    row()
                        .id("save-backup-header")
                        .gap(px(8.))
                        .cursor_pointer()
                        .px(px(3.))
                        .child(icon("cloud-upload", theme::ICON_MD).text_color(rgb(tone)))
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{} · 1", t.backup_tasks)),
                        )
                        .child("⌄")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dismiss_save_backup_details(window, cx);
                        }))
                        .key_focus("save-backup-header")
                        .tab_index(1),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

fn log_remote_error(error: &io::Error) {
    let detail = error.to_string();
    let safe = if detail.is_empty()
        || detail.contains("://")
        || detail.contains('/')
        || detail.contains('\\')
        || detail.len() > 160
    {
        "<redacted>"
    } else {
        detail.as_str()
    };
    eprintln!("[maltoria-saves] remote operation failed ({:?}): {safe}", error.kind());
}

fn remote_error_message(error: &io::Error) -> String {
    if let Some(label)=sync::setup::specific(error){return label.to_owned()}
    let t = &s().save_remote;
    if maltoria_saves::remote::cloud::GoogleAuthIssue::from_io(error).is_some() {
        return google_auth_hint(error).to_owned();
    }
    if maltoria_saves::remote::cloud::persist::needs_reauthorization(error) {
        return t.cloud_sign_in_failed.to_owned();
    }
    let text = error.to_string();
    let lower = text.to_ascii_lowercase();
    match error.kind() {
        io::ErrorKind::TimedOut => return t.error_timeout.to_owned(),
        io::ErrorKind::ConnectionAborted
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::BrokenPipe => return t.error_network.to_owned(),
        io::ErrorKind::PermissionDenied => return t.error_permission.to_owned(),
        io::ErrorKind::WouldBlock => return t.error_rate_limited.to_owned(),
        io::ErrorKind::StorageFull => return t.error_space.to_owned(),
        _ => {}
    }
    if lower.contains("proxy")
        || lower.contains("tls")
        || lower.contains("connection")
        || lower.contains("service unavailable")
    {
        return t.error_network.to_owned();
    }
    if lower.contains("save changed")
        || lower.contains("local object changed")
        || lower.contains("runtime changed")
    {
        return t.error_save_changed.to_owned();
    }
    if lower.contains("exceeds") || lower.contains("save grew") || lower.contains("too many") {
        return t.error_limit.to_owned();
    }
    if lower.contains("nonportable identity metadata") {
        return t.error_metadata.to_owned();
    }
    if lower.contains("webdav")
        || lower.contains("invalid collection")
        || lower.contains("invalid remote path")
    {
        return t.error_webdav.to_owned();
    }
    if lower.contains("mismatch")
        || lower.contains("collision")
        || lower.contains("corrupt")
        || lower.contains("unexpected metadata")
        || lower.contains("incomplete")
        || lower.contains("disappeared")
        || lower.contains("readback")
        || lower.contains("not finalized")
        || lower.contains("stopped progressing")
    {
        return t.error_integrity.to_owned();
    }
    t.failed_hint.to_owned()
}

fn backup_task_summary(task: &BackupTaskUi) -> (String, Option<f32>, bool) {
    let t = &s().save_remote;
    match &task.state {
        BackupJobState::Failed { .. } => (t.backup_failed.to_owned(), None, true),
        BackupJobState::Running { progress, .. } => {
            let Ok(p) = progress.lock() else {
                return (t.backup_preparing.to_owned(), None, false);
            };
            match p.stage {
                PublishStage::Preparing => (t.backup_preparing.to_owned(), None, false),
                PublishStage::Finalizing => (t.backup_finalizing.to_owned(), Some(1.0), false),
                PublishStage::Uploading => {
                    let frac = if p.bytes_total > 0 {
                        (p.bytes_done.min(p.bytes_total) as f64 / p.bytes_total as f64) as f32
                    } else if p.games_total > 0 {
                        (p.games_done.min(p.games_total) as f64 / p.games_total as f64) as f32
                    } else {
                        0.0
                    };
                    let pct = (frac * 100.0).round().clamp(0.0, 100.0) as u8;
                    (format!("{} · {pct}%", t.backup_uploading), Some(frac), false)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Destination, Job, Notice, review_range};
    use std::io;
    use crate::state::{PreviewSheet, WhiskyApp};

    #[test]
    fn remote_review_pagination_covers_all_versions() {
        assert_eq!(review_range(0, 0), 0..0);
        assert_eq!(review_range(20, 0), 0..20);
        assert_eq!(review_range(21, 1), 20..21);
        assert_eq!(review_range(41, usize::MAX), 40..41);
        let actual: Vec<_> = (0..3).flat_map(|p| review_range(41, p)).collect();
        assert_eq!(actual, (0..41).collect::<Vec<_>>());
    }

    #[gpui_kit::test]
    fn stale_save_login_does_not_replace_a_new_destination(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|app| { gpui_kit::init(app); crate::bind_shortcuts(app); });
        let (_tx, rx) = smol::channel::unbounded();
        let view = cx.add_window(|w, cx| WhiskyApp::new_with_bridge(w, cx, crate::bridge::BridgeSupervisor::disconnected_for_tests(), rx, false));
        view.update(cx, |app, _, cx| {
            use maltoria_saves::remote::cloud::{Provider, persist::Role};
            app.preview.sheet = Some(PreviewSheet::GlobalSaves);
            app.global_saves.remote_for_migration("fixture".into(), Default::default());
            let id = uuid::Uuid::new_v4();
            app.save_remote.sign_in = Some(super::SaveSignIn { id, provider: Provider::GoogleDrive, browser: None });
            app.save_remote.busy = true;
            app.clear_cloud_role(Role::OneDriveSaves, cx);
            assert!(app.accepts_save_login(id));
            app.clear_cloud_role(Role::GoogleSaves, cx);
            app.save_remote.destination = Some(Destination::Folder("/fixture/new".into()));
            app.finish_save_login(id, true, Err(std::io::ErrorKind::Interrupted.into()), cx);
            assert!(matches!(&app.save_remote.destination, Some(Destination::Folder(p)) if p == std::path::Path::new("/fixture/new")));
            assert!(app.save_remote.notice.is_none());
            assert!(app.save_remote_in_flight.is_none());
        }).unwrap();
    }

    #[gpui_kit::test]
    fn dismissed_retrieve_refreshes_local_data_without_reopening_old_session(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (_tx, rx) = smol::channel::unbounded();
        let view = cx.add_window(|w, cx| {
            WhiskyApp::new_with_bridge(
                w,
                cx,
                crate::bridge::BridgeSupervisor::disconnected_for_tests(),
                rx,
                false,
            )
        });
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&root).unwrap();
        let repo = root.join("repository-v1");
        view.update(cx, |app, _, cx| {
            app.global_saves.use_fixture(repo.clone());
            let id = uuid::Uuid::new_v4();
            app.save_remote_in_flight = Some(id);
            app.save_remote.transfer = Some(id);
            app.save_remote.busy = true;
            app.save_remote.destination = Some(Destination::Dav {
                endpoint: "https://example.invalid/fixture/".into(), credentials: None,
            });
            app.leave_remote_panel();
            assert!(!app.save_remote.busy);
            assert!(app.save_remote.destination.is_none());
            assert_eq!(app.save_remote_in_flight, Some(id));
            let newer = root.join("unused");
            app.save_remote.destination = Some(Destination::Folder(newer.clone()));
            app.finish_remote(id, Ok(super::Answer::Imported(vec![])), cx);
            assert!(app.global_saves.refreshing());
            assert!(app.save_remote_in_flight.is_none());
            assert!(app.save_remote.notice.is_none());
            assert!(matches!(&app.save_remote.destination, Some(Destination::Folder(path)) if path == &newer));
        }).unwrap();
        crate::saves::await_save_worker(cx, view, |app| app.global_saves.refreshing());
        assert!(repo.is_dir());
        std::fs::remove_dir_all(root).unwrap();
    }

    // Drive the sheet handlers with a disconnected bridge. No HTTP request,
    // game scan or repository open is needed to configure or list a destination.
    #[gpui_kit::test]
    fn folder_selection_and_listing_are_explicit_and_read_only(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (_tx, rx) = smol::channel::unbounded();
        let win = cx.add_window(|window, cx| {
            WhiskyApp::new_with_bridge(
                window,
                cx,
                crate::bridge::BridgeSupervisor::disconnected_for_tests(),
                rx,
                false,
            )
        });
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("maltoria-remote-ui-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let selected = vec![dir.to_string_lossy().into_owned()];
        let store = dir.with_extension("store");
        maltoria_saves::Repository::open(&store).unwrap();
        win.update(cx, |this, _, cx| {
            this.global_saves.use_fixture(store.clone());
            this.preview.sheet = None;
            this.select_save_remote_directory(selected.clone(), cx);
            assert!(
                this.save_remote.destination.is_none(),
                "stale chooser outside the sheet"
            );
            this.preview.sheet = Some(PreviewSheet::GlobalSaves);
            this.global_saves.open_remote_for_test();
            this.select_save_remote_directory(selected.clone(), cx);
            assert!(this.save_remote.destination.is_some());
            assert!(!this.save_remote.busy);
            let _ = this.save_remote_controls(cx);
            this.run_remote(Job::List, cx);
            assert!(this.save_remote.busy);
        })
        .unwrap();
        crate::saves::await_save_worker(cx, win, |app| app.save_remote.busy);
        win.update(cx, |this, window, cx| {
            assert!(!this.save_remote.busy);
            assert!(matches!(this.save_remote.notice, Some(Notice::Empty)));
            this.leave_remote_panel();
            assert!(this.save_remote.destination.is_some());
            assert_eq!(super::Remembered::load(&store), this.global_saves.remembered().cloned());
            let _ = this.save_remote_controls(cx);
            this.use_remembered(window, cx);
            assert!(matches!(&this.save_remote.destination, Some(Destination::Folder(p)) if p == &dir));
            assert!(!this.save_remote.busy, "reusing a destination starts no transfer");
            this.leave_remote_panel();
            this.forget_remembered(cx);
            assert!(this.global_saves.remembered().is_none());
            assert!(super::Remembered::load(&store).is_none());
            assert!(this.save_remote.notice.is_none());
            this.edit_remote_dav(window, cx);
            assert!(this.save_remote.destination.is_none());
            let old = this.save_remote.form.clone().unwrap();
            for (input, value) in old.iter().zip(["bad://test:pass@host", "test-user", "synthetic-password"]) {
                input.update(cx, |s, cx| s.set_value(value, window, cx));
            }
            this.accept_remote_dav(window, cx);
            assert!(this.save_remote.destination.is_none());
            assert!(matches!(this.save_remote.notice, Some(Notice::Failure(_))));
            let fields = this.save_remote.form.as_ref().unwrap();
            assert!(fields.iter().zip(&old).all(|(new, old)| new != old));
            assert!(fields[0].read(cx).value().is_empty());
            assert_eq!(fields[1].read(cx).value().as_ref(), "test-user");
            assert!(fields[2].read(cx).value().is_empty());
            for (input, value) in this.save_remote.form.as_ref().unwrap().iter().zip([
                "https://example.invalid/chosen/",
                "test-user",
                "synthetic-password",
            ]) {
                input.update(cx, |state, cx| state.set_value(value, window, cx));
            }
            this.accept_remote_dav(window, cx);
            assert!(this.save_remote.destination.is_some());
            assert!(this.save_remote.form.is_none());
            this.preview_dismiss(cx);
            assert!(this.save_remote.destination.is_some());
            assert!(this.save_remote.form.is_none());
        })
        .unwrap();
        // remove_dir, not remove_dir_all: fails if "browse" created even a namespace.
        std::fs::remove_dir(&dir).unwrap();
        std::fs::remove_dir_all(dir.with_extension("store")).unwrap();
    }

    #[gpui_kit::test]
    fn backup_sidebar_chip_popover_and_cancel_unblocks_next_backup(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (_tx, rx) = smol::channel::unbounded();
        let win = cx.add_window(|window, cx| {
            WhiskyApp::new_with_bridge(
                window,
                cx,
                crate::bridge::BridgeSupervisor::disconnected_for_tests(),
                rx,
                false,
            )
        });
        win.update(cx, |app, window, cx| {
            let id = uuid::Uuid::new_v4();
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let progress = std::sync::Arc::new(std::sync::Mutex::new(
                maltoria_saves::remote::PublishProgress {
                    stage: maltoria_saves::remote::PublishStage::Uploading,
                    games_done: 1,
                    games_total: 3,
                    bytes_done: 512,
                    bytes_total: 1024,
                    current_game: Some("Synthetic Work".into()),
                },
            ));
            app.save_remote_in_flight = Some(id);
            app.save_remote.transfer = Some(id);
            app.save_remote.busy = true;
            app.save_backup.task = Some(super::BackupTaskUi {
                id,
                destination: "Google Drive".into(),
                state: super::BackupJobState::Running {
                    progress,
                    cancel: cancel.clone(),
                },
            });
            assert!(app.save_backup_indicator(true, cx).is_some());
            assert!(app.save_backup_indicator(false, cx).is_some());
            app.toggle_save_backup_details_from(window, cx);
            assert!(app.save_backup.expanded);
            assert!(app.save_backup_widget(240., 600., 600., cx).is_some());

            app.cancel_remote_backup(cx);
            assert!(cancel.load(std::sync::atomic::Ordering::Acquire));
            assert!(app.save_remote_in_flight.is_none());
            assert!(!app.save_remote.busy);
            assert!(app.save_backup.task.is_none());
            assert!(!app.save_backup.expanded);
        })
        .unwrap();
    }

    #[test]
    fn remote_error_messages_classify_causes_and_failed_summary_is_short() {
        let t = &crate::i18n::s().save_remote;
        assert_eq!(
            super::remote_error_message(&io::Error::new(
                io::ErrorKind::TimedOut,
                "cloud transport timed out"
            )),
            t.error_timeout
        );
        assert_eq!(
            super::remote_error_message(&io::Error::new(
                io::ErrorKind::ConnectionReset,
                "Google Drive service unavailable (HTTP 503)"
            )),
            t.error_network
        );
        assert_eq!(
            super::remote_error_message(&io::Error::new(
                io::ErrorKind::WouldBlock,
                "Google Drive rate limit exceeded"
            )),
            t.error_rate_limited
        );
        assert_eq!(
            super::remote_error_message(&io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Google Drive permission denied"
            )),
            t.error_permission
        );
        assert_eq!(
            super::remote_error_message(&io::Error::new(
                io::ErrorKind::StorageFull,
                "remote storage quota exceeded"
            )),
            t.error_space
        );
        assert_eq!(
            super::remote_error_message(&io::Error::new(
                io::ErrorKind::InvalidData,
                "save changed during capture"
            )),
            t.error_save_changed
        );
        assert_eq!(
            super::remote_error_message(&io::Error::new(
                io::ErrorKind::InvalidData,
                "checksum mismatch"
            )),
            t.error_integrity
        );

        let task = super::BackupTaskUi {
            id: uuid::Uuid::from_u128(7),
            destination: "Google Drive".into(),
            state: super::BackupJobState::Failed {
                message: t.error_network.to_owned(),
            },
        };
        let (stage, subtitle, failed) = super::backup_task_summary(&task);
        assert_eq!(stage, t.backup_failed);
        assert!(subtitle.is_none());
        assert!(failed);
    }
}
