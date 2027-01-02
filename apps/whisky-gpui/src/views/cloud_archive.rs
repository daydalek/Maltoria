//! User-directed cloud archive binding/installation sheet. The default opener
//! receives only verified, app-managed downloads; it never proves completion.
mod authorization;
mod durable;
mod extraction;
mod parallel;
mod parallel_core;
pub(crate) mod removal;
pub(crate) use parallel::DownloadRegistry;
pub(crate) use parallel::DownloadStage;
use archive::queue::{self,Cleanup,Job,Phase};
use durable::Durable;
pub(crate) use durable::phase_label as download_phase_label;
mod library;
mod migration;
mod managed;
mod password_input;
mod password_picker;
#[cfg(test)]
mod managed_acceptance_tests;
mod presentation;
mod display_links;
mod remove_sheet;
mod transfer;
mod transfer_panel;
use super::google_setup::{GoogleSurface, GoogleUse, google_auth_hint};
use crate::{
    bridge::supervisor::FolderEdit,
    cloud_archive::{
        self as archive, ArchiveSource, Binding, BindingStore, DownloadBatch, Provider,
        google_drive::GoogleArchivePicker,
        onedrive::{OneDriveArchive, OneDriveArchivePicker, OneDriveEntry},
    },
    controls::{
        TypeExt, col, divider_line, icon, muted, pill_badge, row, section_card,
    },
    i18n::s,
    state::{PreviewSheet, WhiskyApp},
    theme,
};
use gpui_kit::{
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
        spinner::Spinner,
    },
    prelude::*,
    *,
};
pub(crate) use library::{CloudLibrary, cloud_id, key};
use maltoria_saves::archive_install::{self, CommittedInstall, PreparedInstall};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use transfer::Transfer;
use uuid::Uuid;

// A timeout releases the sheet but cannot establish the outcome of a write.
// Keep request IDs scoped to this one committed installation. A single
// idempotent replay can reconcile a lost reply without retrying forever.
#[derive(Default)]
struct Registration {
    active: Option<Uuid>,
    awaiting: BTreeSet<Uuid>,
    replayed: bool,
}
impl Registration {
    fn sent(&mut self, request: Uuid) {
        self.active = Some(request);
        self.awaiting.insert(request);
    }
    fn timeout(&mut self, request: Uuid) -> bool {
        if self.active != Some(request) {
            return false;
        }
        self.active = None;
        !std::mem::replace(&mut self.replayed, true)
    }
    fn acknowledge(&mut self, request: Uuid, success: bool) -> bool {
        if !self.awaiting.remove(&request) || (!success && self.active != Some(request)) {
            return false;
        }
        self.active = None;
        if success {
            self.awaiting.clear();
        }
        true
    }
}

#[cfg(test)]
pub(super) fn test_app_window(cx: &mut gpui_kit::TestAppContext) -> gpui_kit::WindowHandle<WhiskyApp> {
    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_tx, rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    cx.add_window(|window, cx| WhiskyApp::new_with_bridge(window, cx, bridge, rx, false))
}

#[cfg(test)]
mod tests {
    use super::{
        ArchiveExit, ArchivePreparation, Notice, OpenOutcome, Registration, SpaceTarget, StorageNotice, Uuid, data_root,
        test_app_window,
    };
    use crate::state::PreviewSheet;
    use gpui_kit::TestAppContext;
    use sha2::Digest;
    use std::{fs, sync::{Arc, atomic::{AtomicBool, Ordering}}};

    #[test]
    fn physical_space_and_reservations_explain_amount_and_target_separately() {
        use super::{archive::space_budget::{DiskBudget, shortfall_error}, s};
        use std::path::Path;
        let m = 1 << 20;
        let dest = Path::new("/test-volume/library");
        let sf = StorageNotice::from_error(&shortfall_error(12*m, 4*m), SpaceTarget::Library).unwrap();
        let msg = sf.message(Some(dest));
        assert!(msg.contains(s().cloud_archive.space_release("4.0 MB", "8.0 MB").as_str()));
        assert!(msg.contains(&*dest.to_string_lossy()));
        let budget = Arc::new(DiskBudget::default());
        let _hold = budget.try_reserve(1, Uuid::new_v4(), 9*m, 32*m).unwrap();
        let busy = budget.preflight_check(1, 9*m, || Ok(32*m)).unwrap_err();
        let msg = StorageNotice::from_error(&busy, SpaceTarget::Cache).unwrap().message(None);
        assert!(msg.contains(s().cloud_archive.space_reserved("32.0 MB", "2.0 MB").as_str()));
        assert!(msg.contains("CloudArchives-v1"));
        let unknown = StorageNotice::from_error(&std::io::Error::from(std::io::ErrorKind::StorageFull), SpaceTarget::Library).unwrap();
        assert!(unknown.shortfall.is_none());
    }

    #[test]
    fn import_status_prioritizes_cleanup_and_specific_activity_over_resume() {
        use super::{ArchiveActivity::*, import_status, s};
        let t = &s().cloud_archive;
        for (phase, label) in [
            (CheckingCache, t.cleanup_checking),
            (RemovingCopies, t.cleanup_copies),
            (RemovingDownloads, t.cleanup_downloads),
        ] {
            assert_eq!(import_status(Some(phase), Some(DriveSelection), true), label);
        }
        for (phase, label) in [
            (DriveSelection, t.drive_wait_selection),
            (DriveMetadata, t.drive_read_selection),
            (PreparingExternal, t.external_preparing),
        ] {
            assert_eq!(import_status(None, Some(phase), true), label);
        }
        assert_eq!(import_status(None, None, true), s().cloud_library.download_restoring);
        assert_eq!(import_status(None, None, false), s().common.processing);
    }

    #[test]
    fn late_archive_success_wins_over_replay_and_stale_failures() {
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let mut state = Registration::default();
        state.sent(first);
        assert!(state.timeout(first));
        state.sent(second);
        assert!(!state.timeout(first));
        assert_eq!(state.active, Some(second));
        assert!(state.acknowledge(first, true));
        assert!(!state.acknowledge(second, false));
        assert!(!state.acknowledge(first, true));
        assert!(state.active.is_none());
        let mut state = Registration::default();
        state.sent(first);
        assert!(state.timeout(first));
        state.sent(second);
        assert!(!state.acknowledge(first, false));
        assert_eq!(state.active, Some(second));
        assert!(!state.timeout(second));
        assert!(state.acknowledge(second, true));
    }

    #[gpui_kit::test]
    fn accepted_archive_preparation_retries_clear_only_stale_space_notices(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let w = test_app_window(cx);
        let container = data_root().unwrap().join(format!("space-retry-{}", Uuid::new_v4()));
        fs::create_dir(&container).unwrap();
        let key = format!("{:x}", sha2::Sha256::digest(Uuid::new_v4().as_bytes()));
        w.update(cx, |app, _, cx| {
            assert_eq!(app.open_archive_view_mode(
                "Synthetic prepared game".into(), key, container.to_str().unwrap().into(),
                None, true, false, cx,
            ), OpenOutcome::Opened);
        }).unwrap();
        crate::saves::await_save_worker(cx, w, |app| app.cloud_archive_view.as_ref().unwrap().busy());
        for notice in [Notice::Space(StorageNotice { target: SpaceTarget::Cache, reserved: true, shortfall: None }), Notice::Space(StorageNotice { target: SpaceTarget::Library, reserved: false, shortfall: None }), Notice::OpenOutside] {
            w.update(cx, |app, _, cx| {
                app.cloud_archive_view.as_mut().unwrap().result = Some(notice);
                app.archive_prepare_job(cx, |_| Ok(()), |_, result, _| result.unwrap());
                let view = app.cloud_archive_view.as_ref().unwrap();
                assert!(view.busy());
                if matches!(notice, Notice::OpenOutside) {
                    assert!(matches!(view.result, Some(Notice::OpenOutside)));
                } else {
                    assert!(view.result.is_none());
                }
            }).unwrap();
            crate::saves::await_save_worker(cx, w, |app| app.cloud_archive_view.as_ref().unwrap().busy());
        }
    }

    #[gpui_kit::test]
    fn leaving_local_archive_preparation_requires_confirmation(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let w = test_app_window(cx);
        let container = data_root().unwrap().join(format!("leave-preparation-{}", Uuid::new_v4()));
        fs::create_dir(&container).unwrap();
        let key = format!("{:x}", sha2::Sha256::digest(Uuid::new_v4().as_bytes()));
        w.update(cx, |app, _, cx| {
            assert_eq!(app.open_archive_view_mode(
                "Synthetic prepared game".into(), key, container.to_str().unwrap().into(),
                None, true, false, cx,
            ), OpenOutcome::Opened);
        }).unwrap();
        crate::saves::await_save_worker(cx, w, |app| app.cloud_archive_view.as_ref().unwrap().busy());
        w.update(cx, |app, _, cx| {
            let v = app.cloud_archive_view.as_mut().unwrap();
            let id = v.id;
            let real_stop = Arc::new(AtomicBool::new(false));
            v.cancel = Some(real_stop.clone());
            v.preparation = Some(ArchivePreparation::default());
            app.preview_back(cx);
            let v = app.cloud_archive_view.as_ref().unwrap();
            assert!(v.preparation.as_ref().unwrap().exit == Some(ArchiveExit::Back));
            assert!(app.preview.sheet == Some(PreviewSheet::CloudArchive));
            assert!(!real_stop.load(Ordering::Relaxed));

            app.answer_archive_leave(id, &Arc::new(AtomicBool::new(false)), true, cx);
            assert!(!real_stop.load(Ordering::Relaxed));
            app.answer_archive_leave(id, &real_stop, false, cx);
            let v = app.cloud_archive_view.as_ref().unwrap();
            assert!(v.preparation.as_ref().unwrap().exit.is_none());

            app.open_settings(cx);
            let v = app.cloud_archive_view.as_ref().unwrap();
            assert!(v.preparation.as_ref().unwrap().exit == Some(ArchiveExit::Settings));
            assert!(!app.settings && !real_stop.load(Ordering::Relaxed));
            app.answer_archive_leave(id, &real_stop, false, cx);
            app.open_preview_sheet(PreviewSheet::CloudArchiveShelf, cx);
            assert!(app.cloud_archive_view.as_ref().unwrap().preparation.as_ref().unwrap().exit
                == Some(ArchiveExit::Sheet(PreviewSheet::CloudArchiveShelf)));
            assert!(app.preview.sheet == Some(PreviewSheet::CloudArchive));
            app.answer_archive_leave(id, &real_stop, false, cx);

            app.preview_dismiss(cx);
            let v = app.cloud_archive_view.as_ref().unwrap();
            assert!(v.preparation.as_ref().unwrap().exit == Some(ArchiveExit::Dismiss));
            assert!(!real_stop.load(Ordering::Relaxed));
            app.answer_archive_leave(id, &real_stop, true, cx);
            assert!(real_stop.load(Ordering::Relaxed));
            assert!(app.preview.sheet.is_none());
            assert!(app.cloud_archive_view.is_none());
        }).unwrap();
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum ArchiveExit {
    Back,
    Dismiss,
    Settings,
    Page(crate::state::PreviewPage),
    Detail(usize),
    Bottle(Option<usize>),
    Sheet(PreviewSheet),
}

#[derive(Default)]
struct ArchivePreparation {
    exit: Option<ArchiveExit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArchiveActivity {
    CheckingCache,
    RemovingCopies,
    RemovingDownloads,
    DriveSelection,
    DriveMetadata,
    PreparingExternal,
    PreparingManaged,
}

impl ArchiveActivity {
    fn label(self) -> &'static str {
        let t = &s().cloud_archive;
        match self {
            Self::CheckingCache => t.cleanup_checking,
            Self::RemovingCopies => t.cleanup_copies,
            Self::RemovingDownloads => t.cleanup_downloads,
            Self::DriveSelection => t.drive_wait_selection,
            Self::DriveMetadata => t.drive_read_selection,
            Self::PreparingManaged => t.managed_preparing,
            Self::PreparingExternal => t.external_preparing,
        }
    }
}

fn import_status(
    cleanup: Option<ArchiveActivity>,
    activity: Option<ArchiveActivity>,
    restoring: bool,
) -> &'static str {
    match cleanup.or(activity) {
        Some(phase) => phase.label(),
        None if restoring => s().cloud_library.download_restoring,
        None => s().common.processing,
    }
}

struct CleanupTask {
    id: Uuid,
    title: String,
    activity: ArchiveActivity,
}

pub(crate) struct ArchiveView {
    pub(crate) id: Uuid,
    title: String,
    key: String,
    cloud_work: Option<Uuid>,
    migration: Option<migration::Link>,
    container: String,
    binding: Option<Binding>,
    unlink_prompt: Option<(Uuid, Uuid)>,
    unlink_running: bool,
    one_available: bool,
    review_binding: Option<(Binding, Arc<dyn ArchiveSource>, String)>,
    review_groups: GroupReview,
    chosen_archive_group: Option<usize>,
    chosen_archive_groups: Vec<usize>,
    authorizing: Option<Provider>,
    activity: Option<ArchiveActivity>,
    remembered: Option<bool>,
    active_source: Option<Arc<dyn ArchiveSource>>,
    transfer: Option<Transfer>,
    worker: Option<Uuid>,
    foreground_install_intent: bool,
    managed_preparation: bool,
    external: extraction::Flow,
    passwords: managed::Passwords,
    durable: Option<Durable>,
    active_client:Option<String>,
    recovered_download:bool,
    tracking: bool,
    profile: Option<serde_json::Value>,
    local_files: Vec<PathBuf>,
    batch: Option<DownloadBatch>,
    opening: Vec<PathBuf>,
    prepared: Option<PreparedInstall>,
    prepared_output: Option<(Uuid, archive_install::external::ImportedOutput)>,
    prepared_approval:Option<archive::InstallApproval>,
    committed: Option<CommittedInstall>,
    recovered: Vec<CommittedInstall>,
    alternate_leaf: Option<String>,
    registration: Registration,
    retry_on_connect: bool,
    recovery_warning: bool,
    timeout: Option<Task<()>>,
    cancel: Option<Arc<AtomicBool>>,
    preparation: Option<ArchivePreparation>,
    picker_pending: bool,
    install_root: Option<PathBuf>,
    picked_target: Option<archive::InstallApproval>,
    container_node: Option<(u64,u64)>,
    result: Option<Notice>,
    cleanup_choice: bool,
    cleanup_pref: Cleanup,
    show_source_options: bool,
    one: Option<OneDriveSelection>,
}
#[derive(Clone, Copy)]
enum Notice {
    PasswordRequired, PasswordRetry, ManagedInvalid, ManagedCancelled,
    ManagedManifest, ManagedDecode, ManagedNoExe, ManagedAccess, ManagedLocation, ManagedCache,
    Failed,
    BeforeInstall,
    Space(StorageNotice),
    SignInAgain,
    ClientChanged,
    OpenOutside,
    Installed,
    RegistrationPending,
    Cleaned,
    CleanupFailed,
    SignInFailed,
    GoogleAuth(&'static str),
    DestinationExists,
    SourceChanged,
    IncompleteVolumes,

}
/// Errors remain numeric through the queue, decoder and staging layers. Paths
/// are derived from the *local operation*, not supplied by a remote archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpaceTarget { Cache, Library }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StorageNotice {
    target: SpaceTarget,
    reserved: bool,
    shortfall: Option<archive::space_budget::SpaceShortfall>,
}
impl StorageNotice {
    fn from_error(e: &io::Error, target: SpaceTarget) -> Option<Self> {
        let reserved = archive::space_budget::stage_waiting_for_space(e)
            || archive::space_budget::download_waiting_for_space(e).is_some();
        (reserved || e.kind() == io::ErrorKind::StorageFull).then(|| Self {
            target, reserved, shortfall: archive::space_budget::space_shortfall(e),
        })
    }
    fn message(self, library: Option<&Path>) -> String {
        let t = &s().cloud_archive;
        let mut msg = match (self.shortfall, self.reserved) {
            (Some(s), reserved) => {
                use crate::translation::format_bytes_human as bytes;
                let (available, missing) = (bytes(s.available), bytes(s.missing()));
                if reserved { t.space_reserved(&available, &missing) }
                else { t.space_release(&available, &missing) }
            }
            (None, true) => t.volume_busy.to_owned(),
            (None, false) => s().global_saves.low_space.to_owned(),
        };
        let path = match self.target {
            SpaceTarget::Cache => data_root_hint().ok(),
            SpaceTarget::Library => library.map(Path::to_owned),
        };
        if let Some(path) = path { msg.push_str(" · "); msg.push_str(&path.display().to_string()); }
        msg
    }
}

#[derive(Default)]
struct GroupReview {
    selected: Vec<usize>,
    primary: Option<usize>,
    unavailable: Vec<String>,
    unverified_shared_parent: bool,
}

fn default_archive_cleanup() -> Cleanup {
    match crate::cloud_preferences::CloudPreferences::load().auto_cleanup_archive_downloads {
        Some(true) => Cleanup::Auto,
        Some(false) => Cleanup::Keep,
        None => Cleanup::Ask,
    }
}

impl ArchiveView {
    fn offer_archive_binding(&mut self, preview:archive::BindingPreview, source:Arc<dyn ArchiveSource>, client:String) {
        let only = preview.binding.group_entry(None).ok();
        self.review_groups = GroupReview {
            selected: only.into_iter().collect(),
            primary: only,
            unavailable: preview.unavailable,
            unverified_shared_parent: preview.unverified_shared_parent,
        };
        self.review_binding=Some((preview.binding,source,client));
    }
    fn can_auto_confirm_review(&self) -> bool {
        let Some((binding, _, _)) = &self.review_binding else {
            return false;
        };
        self.binding.is_none()
            && self.review_groups.unavailable.is_empty()
            && !self.review_groups.unverified_shared_parent
            && !binding.unverified_shared_parent()
            && self.review_groups.primary.is_some()
            && self.review_groups.selected.len() == 1
            && binding.groups().is_ok_and(|g| g.len() == 1)
    }
    fn bound_group(&self)->Option<usize>{
        self.binding.as_ref()?.group_entry(self.chosen_archive_group).ok()
    }
    fn bound_groups(&self)->Vec<usize>{
        if !self.chosen_archive_groups.is_empty() {
            self.chosen_archive_groups.clone()
        } else if let Some(b) = &self.binding {
            b.selected_groups()
        } else {
            Vec::new()
        }
    }
    fn batch_group(&self)->Option<usize>{
        let batch=self.batch.as_ref()?;
        let entry=self.bound_group()?;
        if batch.group_count()==1 {return Some(0);}
        let name = self.binding.as_ref()?.objects().get(entry)?.cache_name();
        self.opening.iter().position(|path| path.file_name().and_then(|n| n.to_str()) == Some(name.as_ref()))
    }
    fn uses_external_extraction(&self,index:usize)->bool{
        self.batch.as_ref().and_then(|b|b.group_requires_external(index)).unwrap_or(false)
    }
}
struct OneDriveSelection {
    source: Arc<OneDriveArchive>,
    folders: Vec<String>,
    entries: Vec<OneDriveEntry>,
    selected: BTreeSet<String>,
}

#[derive(Clone, Copy)]
enum Picker {
    LocalArchives,
    LibraryFolder,
    ExtractedFolder,
}

/// Search and migration controls are transient. Works survive closing this sheet.
pub(crate) struct ArchiveShelf {
    migration: migration::Panel,
    search: library::Search,
    manage: bool,
    works: Vec<CloudWork>,
    works_page: usize,
    title: Entity<InputState>,
    _input: Subscription,
    container: Option<String>,
    failed: bool,
}

fn catalogue_page(requested: usize, count: usize) -> usize {
    requested.min(count.div_ceil(migration::PAGE).saturating_sub(1))
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn catalogue_pagination_clamps_after_removed_works() {
    let size = migration::PAGE;
    assert_eq!(catalogue_page(0, 0), 0);
    assert_eq!(catalogue_page(3, size * 4), 3);
    assert_eq!(catalogue_page(3, size * 2 + 1), 2);
    assert_eq!(catalogue_page(3, size), 0);
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CloudWork {
    id: Uuid,
    title: String,
    container: String,
    registered: bool,
    #[serde(default)]
    metadata: Option<crate::bridge::dto::MetadataDto>,
    #[serde(default)]
    art: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    presentation: Option<presentation::Presentation>,
    #[serde(default)]
    directory: Option<PathBuf>,
    #[serde(default)]
    migration: Option<migration::Link>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    hidden: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
}
fn cloud_work_key(id: Uuid) -> String {
    format!(
        "{:x}",
        Sha256::digest([b"cloud-work-v1:".as_slice(), id.as_bytes()].concat())
    )
}
fn valid_title(title: &str) -> bool {
    !title.trim().is_empty() && title.len() <= 240 && !title.chars().any(char::is_control)
}
fn load_archive_shelf() -> io::Result<Vec<CloudWork>> {
    let data = data_root()?;
    let mut rows: Vec<CloudWork> = archive::read_json(&data.join("works-v1.json"), 64 << 20)?.unwrap_or_default();
    let mut ids = BTreeSet::new();
    if rows.len() > 4096
        || rows.iter().any(|r| {
            !ids.insert(r.id)
                || !valid_title(&r.title)
                || r.container.len() > 4096
                || !Path::new(&r.container).is_absolute()
                || r.container.chars().any(char::is_control)
        })
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    for row in &mut rows {
        if row.registered && let Some(folder) = &row.directory
            && fs::symlink_metadata(folder).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            && archive::ownership::missing_install(&data,&row.container,row.id,folder).unwrap_or(false) {
            row.registered = false;
            row.directory = None;
        }
    }
    Ok(rows)
}
fn save_archive_shelf(rows: &[CloudWork]) -> io::Result<()> {
    if rows.len() > 4096 || serde_json::to_vec(rows)?.len() > 64 << 20 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    archive::atomic_json(&data_root()?.join("works-v1.json"), rows)
}

fn load_current_binding(key: &str, container: &str, cloud_work: Option<Uuid>) -> io::Result<Option<Binding>> {
    let mut current = binding_store()?.load(key)?;
    if current.is_none()
        && let Some(work) = cloud_work
    {
        current = load_archive_shelf()?
            .into_iter()
            .find(|item| item.id == work && item.container == container && !item.registered)
            .and_then(|item| item.migration.and_then(|link| link.binding()));
    }
    Ok(current)
}

fn update_shelf(
    change: impl FnOnce(&mut Vec<CloudWork>) -> io::Result<()>,
) -> io::Result<Vec<CloudWork>> {
    write_shelf(false, change)
}
fn write_shelf(
    wait: bool,
    change: impl FnOnce(&mut Vec<CloudWork>) -> io::Result<()>,
) -> io::Result<Vec<CloudWork>> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let root = data_root()?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600)
        .open(root.join("works-v1.lock"))?;
    let meta = lock.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    for attempt in 0..20 {
        match lock.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if wait && attempt + 1 < 20 => {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(e) => return Err(e.into()),
        }
    }
    let mut rows = load_archive_shelf()?;
    change(&mut rows)?;
    save_archive_shelf(&rows)?;
    fs::File::open(root)?.sync_all()?;
    Ok(rows)
}

pub(crate) fn sweep_extractions(
    active: BTreeSet<String>,
) -> io::Result<archive_install::external::LeftoverCleanupReport> {
    sweep_extractions_at(&data_root()?, active)
}

fn sweep_extractions_at(
    root: &Path,
    mut active: BTreeSet<String>,
) -> io::Result<archive_install::external::LeftoverCleanupReport> {
    queue::with_idle_jobs(root, |jobs| {
        // A closed sheet may still have an extractor running or awaiting
        // review. Preserve all its attempts, not just the latest result.
        for job in &jobs {
            if let Some(key) = extraction::Scope::job_history(job)? {
                for mark in archive::extraction_history(root, &key)? {
                    active.insert(mark.workspace_dir_name());
                }
            }
            if let Some(output) = &job.imported_output {
                active.insert(output.workspace_dir_name());
            }
        }
        archive_install::external::cleanup_leftover_extractions(
            root, &active, jobs.is_empty() && active.is_empty(),
        )
    })
}

fn data_root_hint() -> io::Result<PathBuf> {
    #[cfg(not(test))]
    let saves = crate::saves::store_root()?;
    #[cfg(test)]
    let saves = {
        // The transfer worker runs on another thread. Give the test process
        // its own private library without changing global environment variables.
        static FIXTURE: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
            std::env::temp_dir().join(format!("maltoria-cloud-ui-{}", Uuid::new_v4()))
        });
        FIXTURE.join("Saves/repository-v1")
    };
    let parent = saves
        .parent()
        .and_then(Path::parent)
        .ok_or(io::ErrorKind::NotFound)?;
    Ok(parent.join("CloudArchives-v1"))
}

fn data_root() -> io::Result<PathBuf> {
    let hint = data_root_hint()?;
    let parent = hint.parent().ok_or(io::ErrorKind::NotFound)?;
    fs::create_dir_all(parent)?;
    let root = fs::canonicalize(parent)?.join("CloudArchives-v1");
    use std::os::unix::fs::DirBuilderExt;
    match fs::DirBuilder::new().mode(0o700).create(&root) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    archive::dir_safe(&root)?;
    if !fs::symlink_metadata(&root)?.file_type().is_dir() || !local_install_path(&root) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(root)
}
fn local_install_path(path: &Path) -> bool {
    path.is_absolute()
        && !path.components().any(|part| {
            let name = part.as_os_str().to_string_lossy().to_ascii_lowercase();
            matches!(
                name.as_str(),
                "mobile documents" | "cloudstorage" | "dropbox" | "googledrive" | "onedrive"
            ) || ["onedrive - ", "onedrive-", "googledrive-", "dropbox-"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        })
}
fn default_install_root() -> io::Result<PathBuf> {
    let path = data_root()?.join("Library");
    fs::create_dir_all(&path)?;
    let canonical = fs::canonicalize(&path)?;
    if canonical != path || !local_install_path(&canonical) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(canonical)
}
fn binding_store() -> io::Result<BindingStore> {
    Ok(BindingStore::new(data_root()?.join("bindings")))
}
fn platform_name(provider: Provider) -> &'static str {
    match provider {
        Provider::GoogleDrive => s().save_remote.google_drive_button,
        Provider::OneDrive => s().save_remote.onedrive_button,
    }
}
fn destination_leaf(title: &str) -> String {
    // Explicit parent is separately chosen. Never interpret a game title as a path.
    let part: String = title
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .scan(0, |len, c| {
            *len += c.len_utf8();
            (*len <= 120).then_some(c)
        })
        .collect();
    let part = part.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if part.is_empty() {
        "Maltoria-game".into()
    } else {
        format!("Maltoria - {part}")
    }
}
impl ArchiveView {
    fn discard_prepared(&mut self, cx: &Context<WhiskyApp>) {
        if let Some(prepared) = self.prepared.take() {
            // Dropping an unpublished stage rechecks its contents before deletion.
            cx.background_executor().spawn(async move { drop(prepared) }).detach();
        }
        self.prepared_output = None;
        self.prepared_approval = None;
        self.passwords=Default::default();
        self.managed_preparation=false;
    }

    fn can_retry_extraction(&self) -> bool {
        self.batch_group().is_some() && self.passwords.waiting.is_none()
            && !self.busy() && !self.has_active_work() && !self.recovery_warning
            && self.install_root.as_ref().is_some_and(|p| local_install_path(p))
            && matches!(self.result, Some(Notice::ManagedInvalid | Notice::ManagedCancelled
                | Notice::ManagedManifest | Notice::ManagedDecode | Notice::ManagedNoExe
                | Notice::ManagedAccess | Notice::ManagedLocation | Notice::ManagedCache | Notice::IncompleteVolumes
                | Notice::Space(_)))
    }

    fn local_busy(&self) -> bool {
        self.unlink_running || self.cancel.is_some() || self.registration.active.is_some() || self.picker_pending
    }
    fn busy(&self) -> bool {
        self.local_busy() || self.worker.is_some()
    }
    fn has_active_work(&self) -> bool {
        self.cleanup_choice
            || self.committed.is_some()
            || self.prepared.is_some()
            || !self.recovered.is_empty()
            || self.published_or_unknown()
    }
    fn blocks_coordinator_switch(&self) -> bool {
        self.local_busy()
            || self.has_active_work()
            || (self.tracking && self.worker.is_none() && !self.recovered_download)
    }
    fn installed(&self) -> bool {
        matches!(
            self.result,
            Some(Notice::Installed | Notice::Cleaned | Notice::CleanupFailed)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenOutcome {
    Opened,
    Deferred,
    Invalid,
}

impl WhiskyApp {
    pub(crate) fn active_extraction_workspaces(&self) -> (BTreeSet<String>, bool) {
        let mut active = BTreeSet::new();
        let mut has_active = !self.cloud_library.cleaning.is_empty();
        for v in self.cloud_archive_view.iter().chain(self.cloud_library.parked_imports.values()) {
            if v.busy() || v.has_active_work() || v.durable.is_some() || self.has_external_session(v) {
                has_active = true;
            }
            for ws in v.external.workspaces_for_cleanup(v) {
                if let Ok(path) = ws.workspace_path()
                    && let Some(name) = path.file_name().and_then(|n| n.to_str())
                {
                    active.insert(name.to_owned());
                }
            }
            if let Some((_, output)) = &v.prepared_output {
                active.insert(output.workspace_dir_name());
            }
            if let Some(output) = v
                .durable
                .as_ref()
                .and_then(|d| d.job.imported_output.as_ref())
            {
                active.insert(output.workspace_dir_name());
            }
        }
        for job in &self.cloud_library.saved_tasks {
            if let Some(output) = &job.imported_output {
                active.insert(output.workspace_dir_name());
            }
        }
        (active, has_active)
    }

    pub(crate) fn open_cloud_archive(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.demo || self.open_cloud_card(index, cx) {
            return;
        }
        let Some(game) = self.game(index).filter(|g| !g.is_launcher) else {
            return;
        };
        let key = format!(
            "{:x}",
            Sha256::digest([game.container.as_bytes(), b"\0", game.id.as_bytes()].concat())
        );
        self.open_archive_work(game.title.clone(), key, game.container.clone(), None, cx);
    }

    fn open_archive_work(
        &mut self,
        title: String,
        key: String,
        container: String,
        cloud_work: Option<Uuid>,
        cx: &mut Context<Self>,
    ) {
        self.open_archive_view_mode(title,key,container,cloud_work,true,false,cx);
    }
    fn open_archive_view_mode(&mut self,title:String,key:String,container:String,cloud_work:Option<Uuid>,present:bool,auto:bool,cx:&mut Context<Self>)->OpenOutcome{
        if self.extraction_sweep_busy() || self.cloud_library.cleaning.contains_key(&key) {
            if present { self.show_notice(s().cloud_library.busy, cx); }
            return OpenOutcome::Deferred;
        }
        if let Some(v) = self.cloud_archive_view.as_ref() {
            if v.key == key {
                if present {
                    self.resume_transfer_sheet(cx);
                    return OpenOutcome::Opened;
                }
                return OpenOutcome::Deferred;
            }
            if v.blocks_coordinator_switch() && !self.can_park_archive(v) {
                if present {
                    self.show_notice(s().cloud_library.busy, cx);
                }
                return OpenOutcome::Deferred;
            }
        }
        if self.cloud_library.parked_imports.contains_key(&key) {
            if !present {
                return OpenOutcome::Deferred;
            }
            self.park_current_archive();
            let Some(view) = self.cloud_library.parked_imports.remove(&key) else {
                return OpenOutcome::Invalid;
            };
            if view.container != container || view.cloud_work != cloud_work {
                self.cloud_library.parked_imports.insert(key, view);
                return OpenOutcome::Invalid;
            }
            self.cloud_archive_view = Some(view);
            self.resume_transfer_sheet(cx);
            return OpenOutcome::Opened;
        }
        let work = cloud_work.and_then(|id| self.cloud_library.work(id));
        let live = self.download_registry.live_job(&key);
        let worker = live.as_ref().map(|(id, _)| *id);
        let migration = work.and_then(|w| w.migration.clone());
        let profile = work
            .filter(|w| w.metadata.is_some())
            .map(|w| serde_json::json!(migration::Profile::game(&w.card(0))));
        let container_node=archive::container_identity(Path::new(&container)).ok();
        let picked_target=default_install_root().ok().and_then(|library|
            archive::InstallApproval::capture(Path::new(&container),&library).ok())
            .filter(|approval|Some(approval.container_node)==container_node);
        let install_root=picked_target.as_ref().map(|approval|approval.library.clone());
        let mut view = ArchiveView {
            migration,
            id: Uuid::new_v4(),
            title,
            key,
            container,
            cloud_work,
            binding: None,
            unlink_prompt: None,
            unlink_running: false,
            one_available: OneDriveArchivePicker::configured().is_ok(),
            review_binding: None,
            review_groups:Default::default(),
            chosen_archive_group:None,
            chosen_archive_groups:Vec::new(),
            authorizing: None,
            activity: None,
            remembered: None,
            active_source: None,
            transfer: None,
            worker,
            foreground_install_intent: false,
            managed_preparation: false,
            external: Default::default(),
            passwords: Default::default(),
            durable:None,active_client:None,recovered_download:false,
            tracking: worker.is_some(),
            profile,
            local_files: vec![],
            batch: None,
            opening: vec![],
            prepared: None,
            prepared_output: None,
            prepared_approval:None,
            committed: None,
            recovered: vec![],
            alternate_leaf: None,
            registration: Registration::default(),
            retry_on_connect: false,
            recovery_warning: false,
            timeout: None,
            cancel: None,
            preparation: None,
            picker_pending: false,
            install_root,
            picked_target,
            container_node,
            result: None,
            cleanup_choice: false,
            cleanup_pref: default_archive_cleanup(),
            show_source_options: false,
            one: None,
        };
        match binding_store().and_then(|store| store.load(&view.key)) {
            Ok(binding) => {
                view.binding =
                    binding.or_else(|| view.migration.as_ref().and_then(migration::Link::binding));
                view.chosen_archive_group = view.binding.as_ref().and_then(Binding::preferred_group);
                view.chosen_archive_groups = view.binding.as_ref().map(Binding::selected_groups).unwrap_or_default();
            }
            Err(_) => view.result = Some(Notice::Failed),
        }
        if let Some((_, job)) = live {
            // The worker has sole journal mutation authority. Re-attaching
            // the view must not invent a new approved group, target or cleanup policy.
            if !view.binding.as_ref().is_some_and(|binding| {
                job.matches(&view.key, binding, Path::new(&view.container), view.cloud_work)
            }) {
                return OpenOutcome::Invalid;
            }
            view.restore_job_intent(&job);
            self.park_current_archive();
            self.cloud_archive_view = Some(view);
            if present { self.open_preview_sheet(PreviewSheet::CloudArchive, cx); }
            return OpenOutcome::Opened;
        }
        if let Err(err) = view.restore_journal() {
            if auto && err.kind() == io::ErrorKind::WouldBlock { return OpenOutcome::Invalid; }
            view.result = Some(Notice::Failed);
            view.recovery_warning = true;
        }
        if auto && view.durable.as_ref().is_none_or(|d| !d.job.can_auto_resume() && !d.job.can_auto_clean()) {
            return OpenOutcome::Invalid;
        }
        self.park_current_archive();
        self.cloud_archive_view = Some(view);
        if present{self.open_preview_sheet(PreviewSheet::CloudArchive,cx);}

        let v = self.cloud_archive_view.as_ref().unwrap();
        let (key, container) = (v.key.clone(), PathBuf::from(&v.container));
        self.archive_job(
            cx,
            move |_| archive::pending_for_work(&data_root()?, &key, &container, local_install_path),
            move |this, found, cx| {
                let v = this.cloud_archive_view.as_mut().unwrap();
                match found {
                    Ok(items) => {
                        v.recovered = items.items;
                        v.recovery_warning |= items.needs_review;
                        if !v.recovered.is_empty() {
                            v.result = Some(Notice::RegistrationPending);
                        }else if !v.recovery_warning { this.restore_download_action(auto,cx); }
                    }
                    Err(_) => {v.result=Some(Notice::Failed);v.recovery_warning=true;}
                }
                // A silent recovery scan can require user review. The journal
                // remains visible, but must not own the coordinator or lease.
                if auto && this.preview.sheet != Some(PreviewSheet::CloudArchive)
                    && this.cloud_archive_view.as_ref().is_some_and(|v|
                        v.recovery_warning || !v.recovered.is_empty()) {
                    this.cloud_archive_view = None;
                }
            },
        );
        OpenOutcome::Opened
    }

    pub(crate) fn show_migration_controls(&mut self) {
        if let Some(form) = self.cloud_archive_shelf.as_mut() {
            form.manage = true;
        }
    }

    pub(crate) fn open_archive_shelf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.demo {
            return;
        }
        let rows = load_archive_shelf();
        let title =
            cx.new(|cx| InputState::new(window, cx).placeholder(s().cloud_archive.work_title));
        let input = cx.subscribe(&title, |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => this.search_cloud(cx),
            InputEvent::Change => {
                if let Some(shelf) = this.cloud_archive_shelf.as_mut() {
                    shelf.search.invalidate();
                }
                cx.notify();
            }
            _ => {}
        });
        self.cloud_archive_shelf = Some(ArchiveShelf {
            migration: Default::default(),
            search: {
                let mut search = library::Search::default();
                search.generation = self.preview_sheet_generation.wrapping_add(1);
                search
            },
            manage: false,
            works_page: 0,
            title,
            _input: input,
            container: self.selected_container().or_else(|| {
                self.bottles
                    .iter()
                    .find(|b| b.available)
                    .map(|b| b.path.clone())
            }),
            failed: rows.is_err(),
            works: rows.unwrap_or_default(),
        });
        self.open_preview_sheet(PreviewSheet::CloudArchiveShelf, cx);
        self.refresh_saved_downloads(cx);
        self.refresh_archive_removal_recovery(cx);
    }

    fn create_archive_work(&mut self, hit: Option<usize>, cx: &mut Context<Self>) {
        // Adding a metadata-only work must not acquire, replace, or block on
        // another game's transfer or install approval.
        let coordinator_busy = self.cloud_archive_view.as_ref().is_some_and(|v| {
            v.busy() || v.tracking || v.has_active_work()
        });
        let Some(shelf) = self.cloud_archive_shelf.as_mut().filter(|s| !s.failed) else {
            return;
        };
        let Some(container) = shelf
            .container
            .clone()
            .filter(|p| self.bottles.iter().any(|b| b.available && b.path == *p))
        else {
            return;
        };
        let hit = hit.and_then(|i| shelf.search.hits.get(i));
        let title = hit
            .map(|h| h.title.clone())
            .unwrap_or_else(|| shelf.title.read(cx).value().to_string().trim().to_owned());
        let metadata = hit
            .and_then(|h| {
                serde_json::from_value::<crate::bridge::dto::MetadataDto>(h.raw.clone()).ok()
            })
            .map(|mut m| {
                m.extra
                    .retain(|k, _| matches!(k.as_str(), "source" | "sourceID"));
                m.characters = None;
                m
            });
        let selected = hit.and_then(|h| {
            presentation::SelectedSource::from_hit(&h.raw, crate::i18n::locale().code())
        });
        // A cache key, not a file path, may be handed back to the exact
        // metadata store to retain the chosen thumbnail if details fail.
        let cached_thumbnail = hit.and_then(|h| h.thumbnail.as_deref())
            .filter(|path| path.parent() == Some(Path::new(&container).join("Game Metadata/Covers").as_path()))
            .and_then(Path::file_name).and_then(|leaf| leaf.to_str())
            .filter(|leaf| maltoria_saves::is_hash(leaf)).map(str::to_owned);
        if let Some(pair) = library::provider_id(metadata.as_ref())
            && let Some(work) = shelf.works.iter().find(|w| {
                w.container == container && library::provider_id(w.metadata.as_ref()) == Some(pair)
            })
        {
            let (id, title) = (work.id, work.title.clone());
            if !coordinator_busy {
                self.open_archive_work(title, cloud_work_key(id), container, Some(id), cx);
            } else {
                self.show_notice(s().cloud_library.work_added, cx);
            }
            return;
        }
        if !valid_title(&title) {
            return;
        }
        let fallback_art = hit
            .and_then(|h| h.thumbnail.clone())
            .filter(|path| {
                path.parent() == Some(Path::new(&container).join("Game Metadata/Covers").as_path())
                    && path
                        .file_name()
                        .and_then(|leaf| leaf.to_str())
                        .is_some_and(maltoria_saves::is_hash)
                    && path.is_file()
            });
        let id = Uuid::new_v4();
        let presentation = selected.map(|source| presentation::Presentation::new(id, source));
        let details = presentation.as_ref().map(|presentation| serde_json::json!({
            "selection": presentation.request(), "thumbnailID": cached_thumbnail,
        }));
        let Ok(rows) = update_shelf(|rows| {
            if rows.len() >= 4096 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            rows.push(CloudWork {
                id,
                title: title.clone(),
                container: container.clone(),
                registered: false,
                metadata,
                art: fallback_art,
                presentation,
                migration: None,
                directory: None,
                hidden: false,
                tags: Vec::new(),
            });
            Ok(())
        }) else {
            shelf.failed = true;
            cx.notify();
            return;
        };
        shelf.works = rows.clone();
        self.cloud_library.replace(rows);
        self.rebuild_entries();
        let details_service = "metadata.configuration.cloud-details";
        if let Some(details) = details
            && !self.demo && !self.offline() && self.service_available(details_service)
        {
            // One request on addition. Never redispatch on render, installation,
            // restart, language switch or linking the existing work.
            self.bridge.metadata_record(
                &container,
                &format!("cloud:{id}"),
                0,
                presentation::OPERATION,
                Some(details),
                None,
            );
        }
        if coordinator_busy {
            self.show_notice(s().cloud_library.work_added, cx);
        } else {
            self.open_archive_work(title, cloud_work_key(id), container, Some(id), cx);
        }
    }

    pub(crate) fn cloud_archive_shelf(&self, cx: &Context<Self>) -> AnyElement {
        let Some(shelf) = &self.cloud_archive_shelf else {
            return col().into_any_element();
        };
        let t = &s().cloud_archive;
        let mut body = col().gap(px(theme::SPACE_MD));
        if shelf.failed {
            // A corrupt/unavailable work catalogue cannot hide independently
            // verified retained installations or their exact pending attempt.
            body = body.children(self.archive_removal_recovery_panel(cx)).child(muted(t.failed));
            return self.form("archive-recovery-only-scroll", vec![body.into_any_element()], cx);
        }
        if shelf.migration.occupied() {
            return self.form(
                "migration-scroll",
                vec![self.migration_controls(shelf, cx)],
                cx,
            );
        }
        body = body.children(self.archive_removal_recovery_panel(cx));
        body = body.child(self.cloud_search_controls(shelf, cx));
        if self.bottles.iter().filter(|b| b.available).count() != 1 {
            let mut targets = row().flex_wrap().gap(px(6.)).child(muted(t.choose_bottle));
            if !self.bottles.iter().any(|b| b.available) {
                targets = targets.child(
                    Button::new("work-add-container")
                        .label(s().library.create_bottle_btn)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_preview_sheet(PreviewSheet::CreateBottle, cx)
                        })),
                );
            }
            for (i, bottle) in self.bottles.iter().filter(|b| b.available).enumerate() {
                let path = bottle.path.clone();
                targets = targets.child(
                    Button::new(("archive-shelf-container", i))
                        .small()
                        .label(bottle.name.clone())
                        .when(shelf.container.as_ref() == Some(&path), |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(shelf) = this.cloud_archive_shelf.as_mut()
                                .filter(|shelf| shelf.container.as_ref() != Some(&path))
                            {
                                shelf.container = Some(path.clone());
                                shelf.search.invalidate();
                            }
                            cx.notify();
                        })),
                );
            }
            body = body.child(targets);
        }
        body = body.child(
            row()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    Button::new("archive-shelf-add")
                        .ghost()
                        .label(t.add_work)
                        .disabled(
                            shelf.container.is_none()
                                || !valid_title(&shelf.title.read(cx).value()),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.create_archive_work(None, cx))),
                )
                .child(
                    Button::new("manage-works")
                        .ghost()
                        .label(format!("{} · {}", t.shelf, s().migration.title))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(form) = this.cloud_archive_shelf.as_mut() {
                                form.manage ^= true;
                            }
                            cx.notify();
                        })),
                ),
        );
        if !shelf.manage {
            return self.form("archive-search-scroll", vec![body.into_any_element()], cx);
        }
        body = body.child(self.migration_controls(shelf, cx));
        let work_count = shelf.works.len();
        let work_page = catalogue_page(shelf.works_page, work_count);
        let work_pages = work_count.div_ceil(migration::PAGE);
        for (index, work) in shelf
            .works
            .iter()
            .enumerate()
            .skip(work_page * migration::PAGE)
            .take(migration::PAGE)
        {
            let title = work.title.clone();
            let (id, container, open_title) = (work.id, work.container.clone(), work.title.clone());
            let extra = self.migration_actions(work, index, cx);
            let available = self
                .bottles
                .iter()
                .any(|b| b.available && b.path == work.container);
            body = body.child(section_card(
                &title,
                None,
                col()
                    .gap(px(theme::SPACE_SM))
                    .child(
                        row()
                            .justify_between()
                            .items_center()
                            .child(muted(if work.registered {
                                t.installed
                            } else {
                                t.cloud_only
                            }))
                            .child(
                                Button::new(("archive-shelf-remove", index))
                                    .ghost()
                                    .label(s().cloud_remove.title)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.review_shelf_unlink(id, cx);
                                    })),
                            )
                            .child(
                                Button::new(("archive-shelf-open", index))
                                    .label(t.title)
                                    .disabled(!available)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_archive_work(
                                            open_title.clone(),
                                            cloud_work_key(id),
                                            container.clone(),
                                            Some(id),
                                            cx,
                                        );
                                    })),
                            ),
                    )
                    .when(work.missing_cover_source().is_some(), |d| d.child(
                        Button::new(("archive-fetch-cover", index))
                            .label(s().cloud_archive.fetch_cover)
                            .disabled(!available || self.offline() || !self.service_available("metadata.configuration.cloud-details"))
                            .on_click(cx.listener(move |this, _, _, cx| this.request_missing_cover(id, cx))),
                    ))
                    .child(extra),
            ));
        }
        if work_pages > 1 {
            body = body.child(
                row().gap(px(theme::SPACE_SM))
                    .child(muted(t.shelf))
                    .child(
                        Button::new("cloud-works-prev")
                            .label(s().common.previous_page)
                            .disabled(work_page == 0)
                            .on_click(cx.listener(|this, _, _, cx| this.move_works_page(-1, cx))),
                    )
                    .child(muted(format!("{} / {}", work_page + 1, work_pages)))
                    .child(
                        Button::new("cloud-works-next")
                            .label(s().common.next_page)
                            .disabled(work_page + 1 >= work_pages)
                            .on_click(cx.listener(|this, _, _, cx| this.move_works_page(1, cx))),
                    ),
            );
        }
        self.form("archive-shelf-scroll", vec![body.into_any_element()], cx)
    }

    fn can_park_archive(&self, v: &ArchiveView) -> bool {
        // Registration and external extractors still need their own foreground
        // coordinator. A private managed extraction or prepared stage may be parked.
        if v.registration.active.is_some() || v.committed.is_some() || v.unlink_running
            || v.picker_pending || v.authorizing.is_some() || v.cleanup_choice
            || v.published_or_unknown() || !v.recovered.is_empty() {
            return false;
        }
        v.worker.is_some_and(|worker| self.has_foreground_archive_intent(worker))
            || v.prepared.is_some()
            || (v.managed_preparation && v.batch.is_some())
    }

    fn park_current_archive(&mut self) -> bool {
        if !self.cloud_archive_view.as_ref().is_some_and(|v| self.can_park_archive(v)) {
            return false;
        }
        self.forget_archive_secrets();
        let mut view = self.cloud_archive_view.take().unwrap();
        view.external.revoke();
        self.cloud_library.parked_imports.insert(view.key.clone(), view);
        true
    }

    // GPUI owns a single visible coordinator; a scoped completion temporarily
    // borrows its slot for the parked owner, without navigating or rendering.
    // Callers must not open external apps or publish installs in this scope.
    fn enter_parked_archive(&mut self, id: Uuid) -> Option<Option<ArchiveView>> {
        if self.cloud_archive_view.as_ref().is_some_and(|v| v.id == id) {
            return None;
        }
        let key = self.cloud_library.parked_imports.iter()
            .find_map(|(key, v)| (v.id == id).then(|| key.clone()))?;
        let view = self.cloud_library.parked_imports.remove(&key)?;
        Some(self.cloud_archive_view.replace(view))
    }

    fn exit_parked_archive(&mut self, previous: Option<Option<ArchiveView>>) {
        if let Some(previous) = previous {
            // A failed download without a verified batch can reopen from the
            // durable record; do not leave its lease pinned in a hidden view.
            self.park_current_archive();
            self.cloud_archive_view = previous;
        }
    }

    /// Sheet navigation may stop private local preparation, but must never
    /// discard an installed result or stop a background network transfer.
    pub(crate) fn archive_owns_footer(&self) -> bool {
        self.cloud_archive_view.as_ref().is_some_and(|v| {
            v.unlink_prompt.is_some() || v.cleanup_choice || v.review_binding.is_some() || v.prepared.is_some() || v.preparation.is_some() || v.registration.active.is_some()
        })
    }

    pub(crate) fn archive_registering(&self) -> bool {
        self.cloud_archive_view.as_ref().is_some_and(|v| v.unlink_running || v.registration.active.is_some())
    }

    pub(crate) fn request_archive_leave(&mut self, route: ArchiveExit, cx: &mut Context<Self>) -> bool {
        if self.preview.sheet != Some(PreviewSheet::CloudArchive) {
            return true;
        }
        if let Some(v) = self.cloud_archive_view.as_mut() {
            if v.unlink_running { return false; }
            if v.unlink_prompt.take().is_some() {
                cx.notify();
                return false;
            }
        }
        if self.cloud_archive_view.as_ref().is_some_and(|v| self.can_park_archive(v)) {
            return true;
        }
        // A finished staging area is still disposable until the entry is committed.
        // Give the leave dialog its own token to reject stale button callbacks.
        if let Some(v) = self.cloud_archive_view.as_mut()
            && v.prepared.is_some() && !v.busy()
        {
            v.cancel = Some(Arc::new(AtomicBool::new(false)));
            v.preparation = Some(ArchivePreparation::default());
        }
        if let Some(v) = self.cloud_archive_view.as_mut()
            && v.cancel.as_ref().is_some_and(|stop| !stop.load(Ordering::Relaxed))
            && let Some(preparation) = v.preparation.as_mut()
        {
            if preparation.exit.is_none() {
                preparation.exit = Some(route);
                cx.notify();
            }
            return false;
        }
        // Returning to a still-running download does not renew the earlier
        // foreground approval to open another app or register an install.
        self.revoke_foreground_install_intent();
        true
    }

    fn answer_archive_leave(
        &mut self,
        view: Uuid,
        stop: &Arc<AtomicBool>,
        leave: bool,
        cx: &mut Context<Self>,
    ) {
        if self.preview.sheet != Some(PreviewSheet::CloudArchive) {
            return;
        }
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| {
            v.id == view && v.cancel.as_ref().is_some_and(|flag| Arc::ptr_eq(flag, stop))
        }) else {
            return;
        };
        let Some(exit) = v.preparation.as_mut().and_then(|prep| prep.exit.take()) else {
            return;
        };
        if v.prepared.is_some() {
            v.cancel = None;
            v.preparation = None;
            if leave {
                v.discard_prepared(cx);
            }
        }
        if !leave {
            cx.notify();
            return;
        }
        // This flag belongs to a local staging run only. Nothing enters the
        // download registry or changes the durable verified-download record.
        stop.store(true, Ordering::Relaxed);
        match exit {
            ArchiveExit::Back => self.preview_back(cx),
            ArchiveExit::Dismiss => self.preview_dismiss(cx),
            other => {
                if !self.dismiss_archive_view() {
                    return;
                }
                self.preview.sheet = self.preview.sheet_history.pop();
                match other {
                    ArchiveExit::Settings => self.open_settings(cx),
                    ArchiveExit::Page(page) => self.navigate(page, cx),
                    ArchiveExit::Detail(index) => self.open_detail(index, cx),
                    ArchiveExit::Bottle(index) => self.select_bottle(index, cx),
                    ArchiveExit::Sheet(sheet) => self.open_preview_sheet(sheet, cx),
                    ArchiveExit::Back | ArchiveExit::Dismiss => unreachable!(),
                }
            }
        }
    }

    fn move_works_page(&mut self, step: isize, cx: &mut Context<Self>) {
        if self.preview.sheet != Some(PreviewSheet::CloudArchiveShelf) {
            return;
        }
        if let Some(shelf) = self.cloud_archive_shelf.as_mut()
            .filter(|shelf| shelf.manage && !shelf.failed && !shelf.migration.occupied())
        {
            let count = shelf.works.len();
            let current = catalogue_page(shelf.works_page, count);
            shelf.works_page = catalogue_page(current.saturating_add_signed(step), count);
            cx.notify();
        }
    }

    pub(crate) fn dismiss_archive_view(&mut self) -> bool {
        if let Some(v) = self.cloud_archive_view.as_mut() {
            if v.unlink_running { return false; }
            v.unlink_prompt = None;
        }
        if self.cloud_archive_view.as_ref().is_some_and(|v| self.can_park_archive(v)) {
            // Retain the current coordinator for the sheet's back history.
            // It is parked only when another work needs the foreground slot.
            self.revoke_foreground_install_intent();
            self.cloud_library.expanded = false;
            return true;
        }
        self.revoke_foreground_install_intent();
        if self.cloud_archive_view.as_ref().is_some_and(|v| v.worker.is_some() || (self.has_external_session(v) && !v.busy() && !v.installed())) {
            self.cloud_library.expanded = false;
            return true;
        }
        if self
            .cloud_archive_view
            .as_ref()
            .is_some_and(|v| v.registration.active.is_some())
        {
            return false;
        }
        if let Some(v) = self.cloud_archive_view.as_mut() {
            v.cleanup_choice = false;
        }
        if let Some(v)=self.cloud_archive_view.as_mut().filter(|v|v.committed.is_some() || !v.recovered.is_empty() || v.published_or_unknown()){
            v.tracking=true;
            return true;
        }
        // Keep the last confirmed authorization in memory between choosing a
        // source and starting a download. Never retain an in-progress picker.
        if let Some(view) = self.cloud_archive_view.as_mut().filter(|v| {
            !v.busy()
                && v.active_source.is_some()
                && v.binding.is_some()
                && v.batch.is_none()
                && v.committed.is_none()
                && v.prepared.is_none()
                && v.recovered.is_empty()
                && !v.installed()
        }) {
            let id = view.id;
            view.one = None;
            view.review_binding = None;
            view.tracking = false;
            self.dismiss_google_setup(GoogleSurface::Archive(id));
            return true;
        }
        if let Some(view) = self.cloud_archive_view.take() {
            self.dismiss_google_setup(GoogleSurface::Archive(view.id));
            if let Some(cancel) = view.cancel {
                cancel.store(true, Ordering::Relaxed);
            }
        }
        true
    }

    fn archive_job<T, Work, Done>(&mut self, cx: &mut Context<Self>, work: Work, done: Done)
    where
        T: Send + 'static,
        Work: FnOnce(Arc<AtomicBool>) -> io::Result<T> + Send + 'static,
        Done: FnOnce(&mut Self, io::Result<T>, &mut Context<Self>) + 'static,
    {
        self.archive_job_with_preparation(cx, false, work, done);
    }

    fn archive_prepare_job<T, Work, Done>(&mut self, cx: &mut Context<Self>, work: Work, done: Done)
    where
        T: Send + 'static,
        Work: FnOnce(Arc<AtomicBool>) -> io::Result<T> + Send + 'static,
        Done: FnOnce(&mut Self, io::Result<T>, &mut Context<Self>) + 'static,
    {
        self.archive_job_with_preparation(cx, true, work, done);
    }

    fn archive_job_with_preparation<T, Work, Done>(
        &mut self,
        cx: &mut Context<Self>,
        preparing: bool,
        work: Work,
        done: Done,
    )
    where
        T: Send + 'static,
        Work: FnOnce(Arc<AtomicBool>) -> io::Result<T> + Send + 'static,
        Done: FnOnce(&mut Self, io::Result<T>, &mut Context<Self>) + 'static,
    {
        let Some(view) = self.cloud_archive_view.as_mut().filter(|v| !v.busy()) else {
            return;
        };
        // A new accepted preparation supersedes its previous capacity result.
        // Keep unrelated guidance (e.g. the external opener) and leave notices
        // alone when the busy guard rejected the action above.
        if preparing && matches!(view.result, Some(Notice::Space(_))) {
            view.result = None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        view.cancel = Some(cancel.clone());
        view.preparation = preparing.then(ArchivePreparation::default);
        let id = view.id;
        let task = cx.background_executor().spawn(async move { work(cancel) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let previous = this.enter_parked_archive(id);
                if let Some(view) = this.cloud_archive_view.as_mut().filter(|v| v.id == id) {
                    view.authorizing = None;
                    view.activity = None;
                    if view.preparation.take().is_some_and(|p| p.exit.is_some()) {
                        // If the local worker finishes during the question,
                        // leave its result for review. Do not open an app or
                        // register anything while the user is deciding.
                        view.external.revoke();
                    }
                    let downloading = view.transfer.take().is_some();
                    let canceled = view
                        .cancel
                        .take()
                        .is_some_and(|c| c.load(Ordering::Relaxed));
                    if canceled && downloading {
                        // A role disconnect stops I/O without discarding the durable job
                        // or hiding its sign-in/paused status from the sidebar.
                        view.tracking = view.durable.as_ref().is_some_and(|d| {
                            matches!(d.job.phase, Phase::NeedsLogin | Phase::Paused | Phase::Downloading)
                        });
                        this.cloud_library.expanded = false;
                    }
                    if canceled && preparing {
                        if view.managed_preparation {
                            view.result=Some(Notice::ManagedCancelled);
                            view.passwords=Default::default();
                        }
                        view.managed_preparation = false;
                        cx.background_executor().spawn(async move { drop(result) }).detach();
                    } else if canceled {
                        drop(result);
                    } else {
                        done(this, result, cx);
                    }
                    if downloading || canceled {
                        this.refresh_saved_downloads(cx);
                    }
                } else {
                    // A dismissed staging result can own private temporary
                    // data. Drop it, but never apply it to the replacement view.
                    cx.background_executor().spawn(async move { drop(result) }).detach();
                }
                this.exit_parked_archive(previous);
                // The staging permit was dropped by the worker, even when
                // its original sheet no longer exists. Reconsider waiters.
                this.pump_parallel_downloads(cx);
                this.advance_archive_startup(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn archive_picker(&mut self, picker: Picker, cx: &mut Context<Self>) {
        let Some(view) = self.cloud_archive_view.as_mut().filter(|v| !v.busy()) else {
            return;
        };
        let id = view.id;
        view.picker_pending = true;
        let t = &s().cloud_archive;
        let prompt = match picker {
            Picker::LocalArchives => t.local_archives,
            Picker::LibraryFolder => t.destination,
            Picker::ExtractedFolder => t.extracted_folder,
        };
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: matches!(picker, Picker::LocalArchives),
            directories: !matches!(picker, Picker::LocalArchives),
            multiple: matches!(picker, Picker::LocalArchives),
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            let result = result.await;
            let _ = this.update(cx, |this, cx| {
                let Some(view) = this.cloud_archive_view.as_mut().filter(|v| v.id == id) else {
                    return;
                };
                view.picker_pending = false;
                if let Ok(Ok(Some(paths))) = result {
                    match picker {
                        Picker::LocalArchives if !paths.is_empty() => {
                            if view.published_or_unknown() || view.committed.is_some() || !view.recovered.is_empty()
                                || !view.mark_job(Phase::Cancelled) {cx.notify();return;}
                            view.durable=None;
                            view.recovered_download=false;
                            view.local_files = paths;
                            view.batch = None;
                            view.opening.clear();
                            view.discard_prepared(cx);
                            view.result = None;
                        }
                        Picker::LibraryFolder if paths.len() == 1 => {
                            if let Some(path) = paths
                                .first()
                                .and_then(|p| fs::canonicalize(p).ok())
                                .filter(|path| local_install_path(path))
                            {
                                if !view.mark_destination(&path){cx.notify();return;}
                                view.install_root = Some(path);
                                view.discard_prepared(cx);
                                view.alternate_leaf = None;
                                view.result = None;
                            } else {
                                view.result = Some(Notice::Failed);
                            }
                        }
                        Picker::ExtractedFolder if paths.len() == 1 => {
                            this.accepted_manual_folder(paths[0].clone(), cx)
                        }
                        _ => (),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn select_bound_groups(&mut self,entries:Vec<usize>,primary:usize,cx:&mut Context<Self>){
        let Some(v)=self.cloud_archive_view.as_mut().filter(|v|!v.busy() && !v.installed()
            && !v.published_or_unknown() && v.prepared.is_none() && v.committed.is_none() && v.recovered.is_empty())else{return;};
        let Some(expected) = v.binding.as_ref() else {return;};
        let mut deduped = Vec::new();
        for e in entries {
            if expected.group_entry(Some(e)).is_ok() && !deduped.contains(&e) {
                deduped.push(e);
            }
        }
        if deduped.is_empty() || !deduped.contains(&primary) {
            return;
        }
        if v.bound_group() == Some(primary) && v.bound_groups() == deduped {
            return;
        }
        let selected = (|| {
            let _lease = v.journal_lease()?;
            let current = load_current_binding(&v.key, &v.container, v.cloud_work)?;
            let next = current.filter(|binding| {
                binding.same_id(expected) && binding.objects() == expected.objects()
            }).ok_or(io::ErrorKind::InvalidInput)?.with_selected_groups(deduped.clone(), primary)?;
            binding_store()?.save(&v.key, &next)?;
            Ok::<_, io::Error>((next, _lease))
        })();
        let Ok((selected, _selection_lease)) = selected else {
            v.result = Some(Notice::Failed);
            cx.notify();
            return;
        };
        let keep_legacy=v.batch.as_ref().is_some_and(|b|b.group_count()>1) && selected.selected_groups().len() <= 1;
        if let Some(d)=v.durable.as_mut() && d.update(|j|{
            j.binding = selected.clone();
            j.group_entry=Some(primary);
            j.cleanup = Cleanup::Ask;
            if !keep_legacy && j.phase!=Phase::Cancelled { j.transition(Phase::Paused)?; }
            Ok(())
        }).is_err(){
            v.result=Some(Notice::Failed);cx.notify();return;
        }
        let next_groups = selected.selected_groups();
        v.binding = Some(selected);
        v.cleanup_pref = Cleanup::Ask;
        v.chosen_archive_group=Some(primary);
        v.chosen_archive_groups=next_groups;
        v.passwords=Default::default();
        v.managed_preparation=false;
        if keep_legacy {
            v.result=None;
        }else{
            // Drop the lease, not the user's files or unrelated cached archives.
            v.batch=None;
            v.opening.clear();
            v.result=None;
        }
        cx.notify();
    }
    fn prepare_archive(&mut self, extracted: Option<PathBuf>, cx: &mut Context<Self>) {
        self.prepare_archive_with_intent(extracted.map(extraction::Folder::Chosen), false, cx);
    }

    fn prepare_archive_with_intent(&mut self, extracted: Option<extraction::Folder>, _explicit_install: bool, cx: &mut Context<Self>) {
        let Some(v) = self
            .cloud_archive_view
            .as_mut()
            .filter(|v| !v.busy() && !v.installed() && v.prepared.is_none() && v.committed.is_none()
                && !v.published_or_unknown() && !v.recovery_warning && v.recovered.is_empty())
        else {
            return;
        };
        let Some(root) = v.install_root.clone().filter(|p| local_install_path(p)) else {
            return;
        };
        let cloud_group = v.batch_group();
        let files=if let Some(batch)=&v.batch {
            let Some(index)=cloud_group else{return;};
            if extracted.is_some() {
                if !matches!(v.result,Some(Notice::OpenOutside)) && !v.external.has_result(v) {return;}
                Vec::new()
            }else if !batch.native_first(index){
                self.prepare_managed(index,cx);return;
            }else{
                match batch.checked_group_files(index){
                    Ok(paths)=>paths,
                    Err(_)=>{v.result=Some(Notice::Failed);cx.notify();return;}
                }
            }
        }else{
            if extracted.is_some(){return;}
            v.local_files.clone()
        };
        if extracted.as_ref().is_some_and(|p|!p.check()){
            v.result=Some(Notice::Failed);cx.notify();return;
        }
        let Ok(approved)=v.install_approval(&root) else{v.result=Some(Notice::Failed);cx.notify();return;};
        v.managed_preparation = v.batch.is_some() && extracted.is_none();
        if v.managed_preparation {v.activity=Some(ArchiveActivity::PreparingManaged);}
        let mut budget = self.download_registry.install_budget();
        self.archive_prepare_job(
            cx,
            move |cancel| {
                approved.check()?;
                let (stage, output) = if let Some(path) = &extracted {
                    path.prepare(&root, approved.library_node, &cancel, &mut budget)?
                } else {
                    let stage = archive_install::prepare_archives_at_with_budget(
                        &files, &root, approved.library_node, &cancel, &mut budget,
                    )?;
                    (stage, None)
                };
                approved.check()?;
                Ok((stage,approved,output))
            },
            move |this, result, cx| {
                let v = this.cloud_archive_view.as_mut().unwrap();
                match result {
                    Ok((prepared,approved,output)) => {
                        v.prepared_output = output.map(|o| (prepared.transaction_id(), o));
                        v.prepared_approval=Some(approved);
                        v.prepared = Some(prepared);
                        v.result = Some(Notice::BeforeInstall);
                    }
                    Err(e) => {
                        if let Some(n) = StorageNotice::from_error(&e, SpaceTarget::Library) {
                            v.result = Some(Notice::Space(n));
                            return;
                        }
                        let external = cloud_group.is_some_and(|index| {
                            v.batch_group() == Some(index)
                                && v.batch.as_mut().is_some_and(|batch| batch.allow_external_zip(index, &e))
                        });
                        if external && let Some(index)=cloud_group {
                            this.prepare_managed(index,cx);
                        } else {
                            v.result=Some(Notice::Failed);
                        }
                    }
                }
            },
        );
    }

    fn discard_archive_stage(&mut self, owner: Uuid, transaction: Uuid, cx: &mut Context<Self>) {
        if self.preview.sheet != Some(PreviewSheet::CloudArchive) {
            return;
        }
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v|
            v.id == owner && v.managed_preparation && !v.busy() && !v.installed()
                && v.committed.is_none() && v.recovered.is_empty() && !v.published_or_unknown()
                && !v.recovery_warning
                && v.prepared.as_ref().is_some_and(|p| p.transaction_id() == transaction && p.is_unpublished())
        ) else { return; };
        // Only relinquish the private unpublished stage. Keep the verified
        // archive batch and its durable AwaitingReview record for retry.
        v.discard_prepared(cx);
        v.alternate_leaf = None;
        v.result = None;
        cx.notify();
    }

    fn open_archive_volume(&mut self, index: usize, cx: &mut Context<Self>) {
        self.start_external(index,cx);
    }

    fn commit_archive(&mut self, selected: PathBuf, cx: &mut Context<Self>) {
        if !self.service_available("folders.installArchive") {
            return;
        }
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| !v.busy()) else {
            return;
        };
        let Some(prepared) = v.prepared.take() else {
            return;
        };
        let leaf = v
            .alternate_leaf
            .clone()
            .unwrap_or_else(|| destination_leaf(&v.title));
        let Some(approved)=v.prepared_approval.clone().filter(|a|v.install_root.as_ref()==Some(&a.library)
            && a.container==Path::new(&v.container) && a.check().is_ok()) else{v.result=Some(Notice::Failed);cx.notify();return;};
        let (key,library)=(v.key.clone(),approved.library.clone());
        let work = v.cloud_work;
        let output = v.prepared_output.as_ref()
            .filter(|(tx, _)| *tx == prepared.transaction_id()).map(|(_, o)| o.clone());
        if v.durable.as_mut().is_some_and(|d| d.update(|job| {
            job.imported_output = output;
            job.transition(Phase::Installing)
        }).is_err()) {
            v.prepared = Some(prepared);
            v.result = Some(Notice::Failed);
            cx.notify();
            return;
        }
        // Don't allow cancel/closing once commit is in progress. A lost result
        // remains in the install journal; it never authorizes cache deletion.
        v.registration.active = Some(v.id);
        let id = v.id;
        let task = cx.background_executor().spawn(async move {
            let transaction = prepared.transaction_id();
            let result = data_root().and_then(|data| {
                archive::ownership::check_slot(&data, &approved, &library.join(&leaf), work)?;
                archive::record_registration(
                    &data, &key, &approved, &prepared, &selected,
                )?;
                let result=approved.check().and_then(|_|{
                    prepared.revalidate_library(&approved.library,approved.library_node)?;
                    prepared.try_commit(&leaf,&selected)
                });
                if result.is_err() {
                    if prepared.is_unpublished() {
                        let _ = archive::forget_registration(&data, &key, transaction);
                    } else if let Ok(Some(committed)) =
                        archive_install::recover_transaction(&library, transaction)
                    {
                        return Ok(committed);
                    }
                }
                result
            });
            (prepared, result)
        });
        cx.spawn(async move |this, cx| {
            let (prepared, result) = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(v) = this.cloud_archive_view.as_mut().filter(|v| v.id == id) {
                    v.registration.active = None;
                    match result {
                        Ok(committed) => {
                            v.committed = Some(committed);
                            this.register_archive(cx);
                        }
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                            v.mark_job(Phase::AwaitingReview);
                            v.prepared = Some(prepared);
                            v.alternate_leaf = Some(format!(
                                "{} ({})",
                                destination_leaf(&v.title),
                                &Uuid::new_v4().simple().to_string()[..8]
                            ));
                            v.result = Some(Notice::DestinationExists);
                        }
                        Err(e) if prepared.is_unpublished() => {
                            v.mark_job(Phase::AwaitingReview);
                            v.prepared = Some(prepared);
                            v.result = Some(managed::io_notice(&e, Notice::Failed));
                        }
                        Err(_) => v.result = Some(Notice::Failed),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn review_interrupted_install(&mut self,cx:&mut Context<Self>){
        let Some(v)=self.cloud_archive_view.as_ref().filter(|v|!v.busy() && v.published_or_unknown()) else{return;};
        let (key,container)=(v.key.clone(),PathBuf::from(&v.container));
        self.archive_job(cx,move|_|archive::pending_for_work(&data_root()?,&key,&container,local_install_path),
            |this,result,cx|{
                let v=this.cloud_archive_view.as_mut().unwrap();
                match result {
                    Ok(found) if !found.items.is_empty()=>{
                        v.recovered=found.items;v.recovery_warning=found.needs_review;
                        v.result=Some(Notice::RegistrationPending);
                    }
                    Ok(found) if !found.needs_review=>{
                        if v.mark_job(Phase::AwaitingReview){this.restore_download_action(false,cx);}
                    }
                    _=>{v.recovery_warning=true;v.result=Some(Notice::RegistrationPending);}
                }
            });
    }
    fn register_archive(&mut self, cx: &mut Context<Self>) {
        if !self.service_available("folders.installArchive") {
            if let Some(v) = self
                .cloud_archive_view
                .as_mut()
                .filter(|v| v.committed.is_some())
            {
                v.result = Some(Notice::RegistrationPending);
                cx.notify();
            }
            return;
        }
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| !v.busy()) else {
            return;
        };
        let Some(committed) = v.committed.as_ref() else {
            return;
        };
        // Tree and executable verification can be expensive. Never block GPUI.
        let (key, container, committed, id) =
            (v.key.clone(), v.container.clone(), committed.clone(), v.id);
        v.registration.active = Some(id);
        v.retry_on_connect = false;
        let verify = cx.background_executor().spawn(async move {
            data_root()
                .and_then(|root| {
                    archive::current_registration(&root, &key, Path::new(&container), &committed)
                })
                .unwrap_or(false)
        });
        cx.spawn(async move |this, cx| {
            let valid = verify.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(v) = this
                    .cloud_archive_view
                    .as_mut()
                    .filter(|v| v.id == id && v.registration.active == Some(id))
                {
                    v.registration.active = None;
                    if valid {
                        this.send_archive_registration(cx);
                    } else {
                        v.result = Some(Notice::RegistrationPending);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn send_archive_registration(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_mut() else {
            return;
        };
        let Some(committed) = v.committed.as_ref() else {
            return;
        };
        let (Some(path), Some(executable)) = (
            committed.directory().to_str(),
            committed.entrypoint().to_str(),
        ) else {
            v.result = Some(Notice::RegistrationPending);
            return;
        };
        let Ok(approval)=data_root().and_then(|r|archive::registration_approval(&r,&v.key,Path::new(&v.container),committed)) else{
            v.result=Some(Notice::RegistrationPending);cx.notify();return;
        };
        let profile = v.migration.as_ref().and_then(migration::Link::profile).or_else(|| {
            v.cloud_work.and_then(|id| self.cloud_library.work(id))
                .filter(|work| work.container == v.container)
                .and_then(|work| migration::Profile::cloud_install_value(&work.card(0)))
        }).or_else(|| v.cloud_work.is_none().then(|| v.profile.clone()).flatten());
        let prior = v.cloud_work.and_then(|id| {
            archive::ownership::predecessor(&data_root().ok()?, &approval, committed.directory(), id).ok().flatten()
        }).filter(|old| old.transaction()!=committed.transaction_id());
        let request = Uuid::new_v4();
        let queued = self.bridge.edit_folders(
            &v.container,
            FolderEdit::InstallArchive {
                request,
                path: path.to_owned(),
                executable: executable.to_owned(),
                container_node:approval.container_node,
                library_node:approval.library_node,
                registration_targets: committed.registration_targets(),
                cloud_provenance: v.cloud_work.map(|work| serde_json::json!({
                    "work": work, "install": committed.transaction_id(),
                    "proof": committed.registration_proof(),
                    "previous": prior.as_ref().map(|o| serde_json::json!({
                        "install":o.transaction(), "proof":o.proof(), "executable":o.executable(),
                        "gameNode":[o.game_node().0.to_string(),o.game_node().1.to_string()]
                    })),
                })),
                profile,
            },
        );
        if queued {
            v.registration.sent(request);
            // Even a helper which neither replies nor disconnects must not lock the sheet forever.
            v.timeout = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(60))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(v) = this
                        .cloud_archive_view
                        .as_mut()
                        .filter(|v| v.registration.active == Some(request))
                    {
                        // Unknown result. Accept a later acknowledgement even during a retry.
                        let reconcile = v.registration.timeout(request);
                        v.result = Some(Notice::RegistrationPending);
                        if reconcile {
                            this.register_archive(cx);
                        }
                        cx.notify();
                    }
                });
            }));
        } else {
            v.result = Some(Notice::RegistrationPending);
        }
        cx.notify();
    }

    pub(crate) fn archive_bridge_disconnected(&mut self) {
        // A filesystem commit is also non-dismissable, but does not depend on Bridge.
        if let Some(v) = self.cloud_archive_view.as_mut().filter(|v| {
            v.committed.is_some()
                && (!v.registration.awaiting.is_empty() || v.registration.active.is_some())
        }) {
            v.registration.active = None;
            v.timeout = None;
            v.retry_on_connect = true;
            v.result = Some(Notice::RegistrationPending);
        }
    }

    pub(crate) fn reconcile_archive(&mut self, cx: &mut Context<Self>) {
        self.refresh_cloud_remove_hints(cx);
        if self
            .cloud_archive_view
            .as_ref()
            .is_some_and(|v| v.retry_on_connect && !v.busy())
        {
            self.register_archive(cx);
        }
    }

    pub(crate) fn archive_registration_result(
        &mut self,
        request: Uuid,
        success: bool,
        entry_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self
            .cloud_archive_view
            .as_mut()
            .filter(|v| v.committed.is_some())
        else {
            return;
        };
        if !v.registration.acknowledge(request, success) {
            return;
        }
        v.timeout = None;
        if !success {
            v.result = Some(Notice::RegistrationPending);
            v.retry_on_connect = true;
            cx.notify();
            return;
        }
        v.retry_on_connect = false;
        let Some(committed) = v.committed.clone() else {
            return;
        };
        let pending = v.durable.as_ref().is_some_and(|d| {
            d.job.cleanup != Cleanup::Keep
                && d.job.binding.group_entry(d.job.group_entry).is_ok()
        });
        let automatic = pending && v.durable.as_ref().is_some_and(|d| d.job.cleanup == Cleanup::Auto);
        let durable=v.durable.as_ref().map(|d|(d.job.clone(),d.lease.clone()));
        let cloud_work = v.cloud_work;
        let container = v.container.clone();
        let key = v.key.clone();
        self.archive_job(
            cx,
            move |_| {
                let mut verified_hint = None;
                if let Some(id) = cloud_work {
                    let data = data_root()?;
                    if let Some(entry_id) = entry_id {
                        let approval = archive::registration_approval(
                            &data, &key, Path::new(&container), &committed,
                        )?;
                        let claim = committed.completed_ownership(
                            id, &approval.container, approval.container_node, entry_id,
                        )?;
                        if let Some(old) = archive::ownership::predecessor(&data,&approval,committed.directory(),id)?
                            && old.transaction()!=claim.transaction() && old.entry_id()==claim.entry_id() {
                            archive::ownership::retire(&data,&old)?;
                        }
                        archive::ownership::record(&data, &claim)?;
                        verified_hint = Some((id, container.clone(), claim.entry_id().to_owned()));
                    }
                    write_shelf(true, |works| {
                        let work = works
                            .iter_mut()
                            .find(|work| work.id == id && work.container == container)
                            .ok_or(io::ErrorKind::NotFound)?;
                        work.directory = Some(committed.directory().to_owned());
                        work.registered = true;
                        Ok(())
                    })?;
                }
                // The persistent helper acknowledgement and shelf state both precede receipt
                // removal. A failed shelf write remains explicitly retryable after restart.
                if let Some((mut j,lease))=durable {
                    j.phase=Phase::Complete;
                    j.cleanup_pending = pending;
                    lease.save(&j)?;
                }
                committed.finish_registration()?;
                if let Ok(root) = data_root() {
                    let _ = archive::forget_registration(&root, &key, committed.transaction_id());
                }
                Ok(verified_hint)
            },
            move |this, result, cx| {
                let v = this.cloud_archive_view.as_mut().unwrap();
                if let Ok(verified_hint) = result {
                    let directory = v.committed.take().map(|c| c.directory().to_owned());
                    let terminal = v.durable.as_mut().map(|durable| {
                        durable.job.phase = Phase::Complete;
                        durable.job.cleanup_pending = pending;
                        durable.job.clone()
                    });
                    v.result = Some(Notice::Installed);
                    v.tracking = false;
                    v.recovered_download = false;
                    v.cleanup_choice = pending;
                    if !pending {
                        // Keep is a terminal decision, not a deletion request.
                        v.batch = None;
                        v.opening.clear();
                    }
                    if let (Some(id), Some(shelf)) =
                        (v.cloud_work, this.cloud_archive_shelf.as_mut())
                    {
                        if let Some(work) = shelf.works.iter_mut().find(|w| w.id == id) {
                            work.directory = directory;
                            work.registered = true;
                        }
                    }
                    if let Some(job) = terminal {
                        this.apply_parallel_summary(job);
                    }
                    if let Some((work, container, entry)) = verified_hint {
                        this.cloud_library.pending_display.insert(work, (container, entry));
                    }
                    this.refresh_cloud_cards();
                    // Refresh the native catalogue after provenance and
                    // presentation state are ready, not before the ACK is durable.
                    this.refresh_library(cx);
                    this.refresh_cloud_remove_hints(cx);
                    if automatic {
                        this.clean_archive_download(cx);
                    }
                    // The completed job remains in the download list when its
                    // cleanup decision is pending, even without an open sheet.
                    if this.preview.sheet != Some(PreviewSheet::CloudArchive) {
                        this.cloud_archive_view = None;
                    }
                } else {
                    v.result = Some(Notice::RegistrationPending);
                }
            },
        );
    }

    fn set_archive_cleanup(&mut self, id: Uuid, cleanup: Cleanup, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| {
            v.id == id && !v.busy() && !v.installed() && !v.published_or_unknown()
                && v.binding.is_some() && v.recovered.is_empty()
        }) else { return };
        if let Some(d) = &mut v.durable {
            if d.update(|j| { j.cleanup = cleanup; Ok(()) }).is_err() {
                v.result = Some(Notice::Failed);
                cx.notify();
                return;
            }
        }
        v.cleanup_pref = cleanup;
        let pref_value = match cleanup {
            Cleanup::Auto => Some(true),
            Cleanup::Keep => Some(false),
            Cleanup::Ask => None,
        };
        let _ = crate::cloud_preferences::CloudPreferences::set_auto_cleanup_archive_downloads(pref_value);
        cx.notify();
    }

    fn keep_archive_download(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| v.installed() && !v.busy()) else {return};
        if let Some(d) = &mut v.durable {
            if d.update(|j| { j.cleanup = Cleanup::Keep; j.cleanup_pending = false; Ok(()) }).is_err() {
                v.result = Some(Notice::CleanupFailed);
                cx.notify();
                return;
            }
            let done = d.job.clone();
            self.apply_parallel_summary(done);
        }
        if let Some(v) = &mut self.cloud_archive_view {
            v.cleanup_choice = false;
            v.batch = None;
            v.result = Some(Notice::Installed);
        }
        cx.notify();
    }

    fn clean_archive_download(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v|
            (v.cleanup_choice || matches!(v.result, Some(Notice::CleanupFailed)))
                && !v.busy() && v.installed()) else { return };
        let id = v.id;
        let key = v.key.clone();
        if self.cloud_library.cleaning.contains_key(&key) { return; }
        // Record explicit cleanup consent before touching any files, so a
        // restart can safely resume the user's chosen cleanup.
        if let Some(d) = &mut v.durable {
            if !d.job.needs_cleanup() {
                return;
            }
            if d.job.cleanup != Cleanup::Auto
                && d.update(|j| { j.cleanup = Cleanup::Auto; Ok(()) }).is_err()
            {
                v.result = Some(Notice::CleanupFailed);
                cx.notify();
                return;
            }
        } else {
            // Only registered cloud downloads with a durable cleanup record
            // are eligible; never discard a caller's local source archives.
            return;
        }
        let attempt = Uuid::new_v4();
        self.cloud_library.cleaning.insert(key.clone(), CleanupTask {
            id: attempt, title: v.title.clone(), activity: ArchiveActivity::CheckingCache,
        });
        v.result = Some(Notice::Installed);
        let (progress, updates) = smol::channel::unbounded();
        let history = extraction::Scope::current(v).map(|scope|scope.durable_key());
        let durable = v.durable.as_ref().map(|d| (d.job.clone(), d.lease.clone()));
        let job_id = durable.as_ref().map(|(job, _)| job.id);
        let mut batch = v.batch.take();
        v.cleanup_choice = false;
        v.opening.clear();
        // Keep both leases with the worker even if the originating sheet closes.
        let task = smol::unblock(move || {
            let result = (|| -> io::Result<()> {
                let root = data_root()?;
                if batch.is_none() {
                    let (job,_) = durable.as_ref().ok_or(io::ErrorKind::NotFound)?;
                    if !job.needs_cleanup() { return Err(io::ErrorKind::InvalidData.into()); }
                    batch = Some(archive::reopen_for_cleanup(&root.join("downloads"), &job.binding,
                        job.group_entry, &AtomicBool::new(false))?);
                }
                let b = batch.as_ref().ok_or(io::ErrorKind::NotFound)?;
                // Keep the verified downloads as independent digest evidence
                // until every external attempt has been accounted for.
                if let Some(history) = history {
                    let history = history?;
                    let marks = archive::extraction_history(&root,&history)?;
                    if !marks.is_empty() {
                        let _ = progress.try_send(ArchiveActivity::RemovingCopies);
                        let (entry, parts) = b.extraction_inputs_for_review(0)?;
                        for mark in marks {
                            archive_install::external::Workspace::cleanup_bookmark(&root, mark, &entry, &parts)?;
                        }
                        archive::forget_extractions(&root,&history)?;
                    }
                }
                let _ = progress.try_send(ArchiveActivity::RemovingDownloads);
                // Every dispatched attempt was journaled before opening. The
                // bookmark pass may already have pruned volumes or result.
                // Rechecking the live handles here would abort cache cleanup.
                let output_err = durable
                    .as_ref()
                    .and_then(|(job, _)| job.imported_output.as_ref())
                    .and_then(|output| output.cleanup_after_registration(&root).err());
                b.cleanup_after_success()?;
                if let Some(err) = output_err {
                    return Err(err);
                }
                if let Some((mut job, lease)) = durable {
                    job.imported_output = None;
                    job.cleanup_pending = false;
                    lease.save(&job)?;
                }
                Ok(())
            })();
            (result, batch)
        });
        let progress_key = key.clone();
        cx.spawn(async move |this,cx| {
            while let Ok(activity) = updates.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(task) = this.cloud_library.cleaning.get_mut(&progress_key)
                        .filter(|task| task.id == attempt)
                    {
                        task.activity = activity;
                        cx.notify();
                    }
                });
            }
        }).detach();
        cx.spawn(async move |this,cx| {
            let (result,batch) = task.await;
            let _ = this.update(cx, |this,cx| {
                this.cloud_library.cleaning.remove(&key);
                if result.is_ok() && let Some(job_id) = job_id {
                    this.reconcile_terminal_download(&key, job_id);
                }
                if let Some(v) = this.cloud_archive_view.as_mut().filter(|v|v.id == id) {
                    if result.is_ok() {
                        if let Some(d) = &mut v.durable { d.job.imported_output = None; d.job.cleanup_pending = false; }
                        v.result = Some(Notice::Cleaned);
                    } else {
                        v.result = Some(Notice::CleanupFailed);
                        v.cleanup_choice = true;
                        v.batch = batch;
                    }
                } else if result.is_err() {
                    this.show_notice(s().cloud_archive.cleanup_failed,cx);
                }
                this.refresh_saved_downloads(cx);
                this.advance_archive_startup(cx);
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn fetch_selected_archive(&mut self, source: Arc<dyn ArchiveSource>, cx: &mut Context<Self>) {
        if !self.offline() { self.enqueue_parallel_download(source, cx); }
    }

    fn archive_save_binding(&mut self, binding: Binding, source: Arc<dyn ArchiveSource>) {
        let Some(v) = self.cloud_archive_view.as_mut() else {
            return;
        };
        let Ok(lease)=v.journal_lease() else{v.result=Some(Notice::Failed);return;};
        if v.committed.is_some() || !v.recovered.is_empty() || v.published_or_unknown() {
            v.result = Some(Notice::RegistrationPending);
            return;
        }
        if data_root().and_then(|r| lease.cancel_pending(&r)).is_err() {
            v.result = Some(Notice::Failed);
            return;
        }
        if binding_store()
            .and_then(|store| store.save(&v.key, &binding))
            .is_ok()
        {
            v.durable = None;
            v.cleanup_pref = default_archive_cleanup();
            v.tracking = false;
            v.recovered_download = false;
            v.recovery_warning = false;
            v.prepared_output = None;
            v.external = Default::default();
            v.chosen_archive_group = binding.preferred_group();
            v.chosen_archive_groups = binding.selected_groups();
            v.binding = Some(binding);
            v.active_source = Some(source);
            v.review_binding = None;
            v.batch = None;
            v.opening.clear();
            v.prepared = None;
            v.prepared_approval=None;
            v.local_files.clear();
            v.show_source_options = false;
            v.one = None;
            v.result = None;
        } else {
            v.result = Some(Notice::Failed);
        }
    }

    pub(super) fn offer_or_auto_confirm_binding(
        &mut self,
        preview: archive::BindingPreview,
        source: Arc<dyn ArchiveSource>,
        client: String,
    ) {
        let auto = {
            let Some(v) = self.cloud_archive_view.as_mut() else {
                return;
            };
            v.offer_archive_binding(preview, source, client);
            if v.can_auto_confirm_review() {
                v.review_binding
                    .clone()
                    .and_then(|(binding, src, fp)| {
                        let primary = v.review_groups.primary?;
                        let selected = v.review_groups.selected.clone();
                        Some((binding, src, fp, selected, primary))
                    })
            } else {
                None
            }
        };
        if let Some((binding, source, client, selected, primary)) = auto
            && let Ok(binding) = binding.with_selected_groups(selected, primary)
        {
            self.archive_save_binding(binding, source);
            if let Some(v) = self.cloud_archive_view.as_mut()
                && v.review_binding.is_none()
                && v.result.is_none()
            {
                v.active_client = Some(client);
                v.chosen_archive_group = Some(primary);
            }
        }
    }

    fn one_folder(&mut self, folders: Vec<String>, cx: &mut Context<Self>) {
        let Some(one) = self
            .cloud_archive_view
            .as_ref()
            .and_then(|v| v.one.as_ref())
        else {
            return;
        };
        let source = one.source.clone();
        let query = folders.last().cloned();
        self.archive_auth_job(
            Provider::OneDrive, cx,
            move |cancel| source.list(query.as_deref(), &cancel),
            move |this, result, _| {
                let v = this.cloud_archive_view.as_mut().unwrap();
                if let (Some(one), Ok(entries)) = (&mut v.one, result) {
                    one.folders = folders;
                    one.entries = entries;
                    one.selected.clear();
                } else {
                    v.result = Some(Notice::Failed);
                }
            },
        );
    }

    fn bind_onedrive_selection(&mut self, current_folder: bool, cx: &mut Context<Self>) {
        let Some(one) = self
            .cloud_archive_view
            .as_ref()
            .and_then(|v| v.one.as_ref())
        else {
            return;
        };
        let ids: Vec<String> = if current_folder {
            if one.folders.is_empty() {
                return;
            }
            one.entries
                .iter()
                .filter(|e| !e.folder && archive::archive_candidate(&e.name))
                .map(|e| e.id.clone())
                .collect()
        } else {
            one.entries
                .iter()
                .filter(|e| {
                    !e.folder && archive::archive_candidate(&e.name) && one.selected.contains(&e.id)
                })
                .map(|e| e.id.clone())
                .collect()
        };
        if ids.is_empty() {
            return;
        }
        let source = one.source.clone();
        let selected_folder = one.folders.last().cloned();
        self.archive_auth_job(
            Provider::OneDrive, cx,
            move |cancel| {
                let objects = source.bind_files(selected_folder.as_deref(), &ids, &cancel)?;
                Ok((archive::BindingPreview::from_onedrive_folder(objects)?, source))
            },
            |this, result, _| match result {
                Ok((preview, source)) => {
                    let client = source.client_fingerprint();
                    this.offer_or_auto_confirm_binding(preview, source, client);
                    if let Some(v) = this.cloud_archive_view.as_mut() {
                        v.one = None;
                    }
                }
                Err(e) => this.cloud_archive_view.as_mut().unwrap().result =
                    Some(if archive::is_incomplete_volumes(&e){Notice::IncompleteVolumes}else{Notice::Failed}),
            },
        );
    }

    fn toggle_bound_group(&mut self, entry: usize, cx: &mut Context<Self>) {
        let Some((mut current, current_primary)) = self.cloud_archive_view.as_ref().map(|v| {
            (v.bound_groups(), v.bound_group())
        }) else {
            return;
        };
        if let Some(pos) = current.iter().position(|&e| e == entry) {
            if current.len() <= 1 {
                return;
            }
            current.remove(pos);
            let next_primary = current_primary
                .filter(|p| current.contains(p))
                .unwrap_or(current[0]);
            self.select_bound_groups(current, next_primary, cx);
        } else {
            current.push(entry);
            let next_primary = current_primary.unwrap_or(entry);
            self.select_bound_groups(current, next_primary, cx);
        }
    }
    fn set_bound_group_primary(&mut self, entry: usize, cx: &mut Context<Self>) {
        let Some(mut current) = self.cloud_archive_view.as_ref().map(|v| v.bound_groups()) else {
            return;
        };
        if !current.contains(&entry) {
            current.push(entry);
        }
        self.select_bound_groups(current, entry, cx);
    }
    fn archive_group_rows(&self,binding:&Binding,selected:&[usize],primary:Option<usize>,preview:bool,busy:bool,cx:&Context<Self>)->Div{
        let t=&s().cloud_archive;
        let Ok(groups)=binding.groups() else{return col().child(muted(t.incomplete_volumes));};
        let multi=groups.len()>1;
        let valid_entries: Vec<usize> = groups.iter().map(|g| g.entry).filter(|&e| binding.group_entry(Some(e)).is_ok()).collect();
        let mut list=col().gap(px(theme::SPACE_SM));
        if multi {
            let all_selected = !valid_entries.is_empty() && valid_entries.iter().all(|e| selected.contains(e));
            let valid_for_all = valid_entries.clone();
            let mut header = row().justify_between().items_center().gap(px(theme::SPACE_SM))
                .child(muted(t.choose_archive_group));
            if valid_entries.len() > 1 {
                header = header.child(
                    Button::new(if preview { "review-archive-group-all" } else { "choose-archive-group-all" })
                        .ghost()
                        .label(if all_selected { t.group_first_only } else { t.group_select_all })
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let next = if all_selected {
                                valid_for_all.first().copied().into_iter().collect::<Vec<_>>()
                            } else {
                                valid_for_all.clone()
                            };
                            let Some(&next_primary) = next.first() else { return; };
                            if preview {
                                if let Some(v) = this.cloud_archive_view.as_mut().filter(|v| !v.busy()) {
                                    v.review_groups.selected = next;
                                    v.review_groups.primary = Some(next_primary);
                                }
                                cx.notify();
                            } else {
                                this.select_bound_groups(next, next_primary, cx);
                            }
                        })),
                );
            }
            list = list.child(header);
        }
        if groups.iter().any(|g|binding.group_entry(Some(g.entry)).is_err()){
            list=list.child(muted(t.incomplete_volumes));
        }
        for group in groups{
            let index=group.entry;
            let main=&binding.objects()[index].name;
            let is_selected = selected.contains(&index);
            let is_primary = primary == Some(index);
            let invalid_group = binding.group_entry(Some(index)).is_err();
            let mut item=col().gap(px(theme::SPACE_XS)).child(
                if multi {
                    let mut r = row().items_center().gap(px(theme::SPACE_SM)).child(
                        Button::new((if preview{"review-archive-group"}else{"choose-archive-group"},index))
                            .label(main.clone())
                            .icon(icon(if is_selected{"check"}else{"file"},theme::ICON_SM))
                            .disabled(busy || invalid_group || (!preview && is_selected && selected.len() <= 1))
                            .on_click(cx.listener(move|this,_,_,cx|{
                                if preview{
                                    if let Some(v)=this.cloud_archive_view.as_mut().filter(|v|!v.busy())
                                        && v.review_binding.as_ref().is_some_and(|(b,_,_)|b.group_entry(Some(index)).is_ok()){
                                        if let Some(pos) = v.review_groups.selected.iter().position(|&e| e == index) {
                                            v.review_groups.selected.remove(pos);
                                            if v.review_groups.primary == Some(index) {
                                                v.review_groups.primary = v.review_groups.selected.first().copied();
                                            }
                                        } else {
                                            v.review_groups.selected.push(index);
                                            if v.review_groups.primary.is_none() {
                                                v.review_groups.primary = Some(index);
                                            }
                                        }
                                    }
                                    cx.notify();
                                }else{this.toggle_bound_group(index,cx);}
                            }))
                    );
                    if selected.len() > 1 && is_selected {
                        if is_primary {
                            r = r.child(muted(t.group_primary_label));
                        } else {
                            r = r.child(
                                Button::new((if preview { "review-archive-primary" } else { "choose-archive-primary" }, index))
                                    .ghost()
                                    .label(t.group_set_primary)
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if preview {
                                            if let Some(v) = this.cloud_archive_view.as_mut().filter(|v| !v.busy()) {
                                                if v.review_groups.selected.contains(&index) {
                                                    v.review_groups.primary = Some(index);
                                                }
                                            }
                                            cx.notify();
                                        } else {
                                            this.set_bound_group_primary(index, cx);
                                        }
                                    })),
                            );
                        }
                    }
                    r.into_any_element()
                } else {
                    div().font_weight(FontWeight::SEMIBOLD).child(main.clone()).into_any_element()
                }
            );
            if preview{
                item=item.child(muted(t.archive_group_files(&group.members.len().to_string())));
                for member in group.members{
                    if member!=index{item=item.child(muted(binding.objects()[member].name.clone()));}
                }
            }
            list=list.child(item);
        }
        list
    }
    fn archive_step_bar(active_step: usize, installed: bool) -> Div {
        let t = &s().cloud_archive;
        let steps = [
            (1usize, t.step_source),
            (2usize, t.step_extract),
            (3usize, t.step_install),
        ];
        let mut strip = row()
            .w_full()
            .items_center()
            .gap(px(theme::SPACE_SM))
            .px(px(theme::SPACE_XL))
            .py(px(theme::SPACE_MD))
            .rounded(px(theme::RADIUS_MD))
            .bg(rgb(theme::surface_container()))
            .border_1()
            .border_color(rgba(theme::card_border()));
        for (idx, (num, label)) in steps.into_iter().enumerate() {
            let done = installed || num < active_step;
            let current = !installed && num == active_step;
            let dot = if done {
                row()
                    .justify_center()
                    .size(px(20.))
                    .rounded_full()
                    .bg(rgba(theme::installed_bg()))
                    .child(icon("check", theme::ICON_XS).text_color(rgb(theme::installed_fg())))
            } else if current {
                row()
                    .justify_center()
                    .size(px(20.))
                    .rounded_full()
                    .bg(rgb(theme::accent_fg()))
                    .child(
                        div()
                            .typ(theme::TypeRole::LabelMedium)
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(theme::pill_selected_text()))
                            .child(num.to_string()),
                    )
            } else {
                row()
                    .justify_center()
                    .size(px(20.))
                    .rounded_full()
                    .bg(rgba(theme::badge_bg()))
                    .child(
                        div()
                            .typ(theme::TypeRole::LabelMedium)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme::muted_color()))
                            .child(num.to_string()),
                    )
            };
            let text_color = if current {
                theme::text()
            } else if done {
                theme::installed_fg()
            } else {
                theme::muted_color()
            };
            strip = strip.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .items_center()
                    .child(dot)
                    .child(
                        div()
                            .typ(theme::TypeRole::LabelLarge)
                            .font_weight(if current {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(rgb(text_color))
                            .child(label),
                    ),
            );
            if idx + 1 < 3 {
                strip = strip.child(
                    div()
                        .flex_1()
                        .h(px(1.))
                        .bg(rgba(if done {
                            theme::installed_bg()
                        } else {
                            theme::divider()
                        })),
                );
            }
        }
        strip
    }

    fn archive_subcard() -> Div {
        col()
            .p(px(theme::SPACE_2XL))
            .gap(px(theme::SPACE_MD))
            .rounded(px(theme::RADIUS_MD))
            .bg(rgb(theme::surface_container_low()))
            .border_1()
            .border_color(rgba(theme::card_border()))
    }

    fn archive_source_picker_panel(
        &self,
        v: &ArchiveView,
        busy: bool,
        cx: &Context<Self>,
    ) -> Div {
        let t = &s().cloud_archive;
        let mut panel = col().gap(px(theme::SPACE_MD));
        let mut providers = row()
            .flex_wrap()
            .gap(px(theme::SPACE_SM))
            .child(
                Button::new("archive-bind-google")
                    .large()
                    .when(v.binding.is_none() && v.local_files.is_empty(), |b| b.primary())
                    .icon(icon("cloud", theme::ICON_SM))
                    .label(s().save_remote.google_drive_button)
                    .disabled(busy || self.offline())
                    .on_click(cx.listener(|this, _, _, cx| this.google_archive(false, cx))),
            );
        if v.one_available {
            providers = providers.child(
                Button::new("archive-bind-one")
                    .large()
                    .icon(icon("cloud", theme::ICON_SM))
                    .label(s().save_remote.onedrive_button)
                    .disabled(busy || self.offline())
                    .on_click(cx.listener(|this, _, _, cx| this.onedrive_archive(false, cx))),
            );
        }
        providers = providers.child(
            Button::new("archive-local")
                .large()
                .icon(icon("folder", theme::ICON_SM))
                .label(t.local_archives)
                .disabled(busy)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.archive_picker(Picker::LocalArchives, cx)
                })),
        );
        panel = panel.child(providers);
        panel = panel.child(
            row()
                .justify_between()
                .items_center()
                .flex_wrap()
                .gap(px(theme::SPACE_SM))
                .child(self.cloud_login_preference(cx))
                .child(
                    self.google_setup_button(
                        GoogleUse::Archive {
                            view: v.id,
                            fetch: false,
                        },
                        busy,
                        cx,
                    )
                    .small(),
                ),
        );
        if let Some(remembered) = v.remembered {
            let labels = &s().cloud_accounts;
            panel = panel.child(muted(if remembered {
                labels.remembered
            } else {
                labels.session_only
            }));
        }
        if let Some(card) = self.google_setup_card(GoogleSurface::Archive(v.id), cx) {
            panel = panel.child(card);
        }
        if v.one_available && v.one.is_some() {
            panel = panel.child(muted(t.onedrive_scope));
        }
        if let Some(one) = &v.one {
            let mut list = col().gap(px(theme::SPACE_XS));
            let mut parent = one.folders.clone();
            if parent.pop().is_some() {
                list = list.child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .child(
                            Button::new("one-parent")
                                .label(t.parent)
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.one_folder(parent.clone(), cx)
                                })),
                        )
                        .child(
                            Button::new("one-entire-folder")
                                .label(t.bind_folder)
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.bind_onedrive_selection(true, cx)
                                })),
                        ),
                );
            }
            for (i, entry) in one
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.folder || archive::archive_candidate(&e.name))
            {
                let id = entry.id.clone();
                let mut folders = one.folders.clone();
                if entry.folder {
                    folders.push(id.clone());
                }
                let folder = entry.folder;
                list = list.child(
                    Button::new(("one-entry", i))
                        .icon(icon(
                            if folder {
                                "folder"
                            } else if one.selected.contains(&id) {
                                "check"
                            } else {
                                "file"
                            },
                            theme::ICON_SM,
                        ))
                        .label(entry.name.clone())
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if folder {
                                this.one_folder(folders.clone(), cx);
                            } else if let Some(one) = this
                                .cloud_archive_view
                                .as_mut()
                                .and_then(|v| v.one.as_mut())
                            {
                                if !one.selected.remove(&id) {
                                    one.selected.insert(id.clone());
                                }
                                cx.notify();
                            }
                        })),
                );
            }
            list = list.child(
                Button::new("one-bind")
                    .primary()
                    .label(t.bind_selected)
                    .disabled(busy || one.selected.is_empty())
                    .on_click(
                        cx.listener(|this, _, _, cx| this.bind_onedrive_selection(false, cx)),
                    ),
            );
            panel = panel.child(section_card(t.choose_files, None, list));
        }
        panel
    }

    fn archive_destination_row(
        &self,
        v: &ArchiveView,
        busy: bool,
        cx: &Context<Self>,
    ) -> Div {
        let t = &s().cloud_archive;
        let mut content = col().gap(px(theme::SPACE_XS)).child(
            row()
                .justify_between()
                .items_center()
                .gap(px(theme::SPACE_SM))
                .child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .items_center()
                        .child(icon("folder", theme::ICON_SM).text_color(rgb(theme::muted_color())))
                        .child(
                            div()
                                .typ(theme::TypeRole::LabelLarge)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme::text()))
                                .child(s().library.install_location),
                        ),
                )
                .child(
                    row()
                        .gap(px(theme::SPACE_XS))
                        .child(
                            Button::new("archive-destination")
                                .small()
                                .ghost()
                                .label(if v.install_root.is_some() {
                                    s().settings.change_ellipsis
                                } else {
                                    t.destination
                                })
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.archive_picker(Picker::LibraryFolder, cx)
                                })),
                        )
                        .when_some(v.install_root.as_ref(), |r, path| {
                            let container = v.container.clone();
                            let open_path = path.to_string_lossy().into_owned();
                            r.child(
                                Button::new("archive-open-destination")
                                    .small()
                                    .ghost()
                                    .icon(icon("folder", theme::ICON_SM))
                                    .label(crate::platform::reveal_label())
                                    .disabled(!self.service_available("system.open"))
                                    .on_click(cx.listener(move |this, _, _, _| {
                                        this.bridge.open(&container, &open_path);
                                    })),
                            )
                        }),
                ),
        );
        if let Some(path) = &v.install_root {
            content = content.child(
                div()
                    .typ(theme::TypeRole::BodySmall)
                    .text_color(rgb(theme::muted_color()))
                    .child(path.display().to_string()),
            );
        }
        content
    }

    pub(crate) fn cloud_archive_sheet(&mut self, window:&mut Window,cx: &mut Context<Self>) -> AnyElement {
        let field=self.archive_password_field(window,cx);
        if let Some(ref field) = field {
            self.preload_archive_passwords(field.clone(), cx);
        }
        let prefix = field.as_ref()
            .filter(|_| self.cloud_archive_view.as_ref().is_some_and(|v| v.passwords.picker.showing_entries()))
            .and_then(|f| password_input::committed_archive_password(f, window, cx));
        let Some(v) = self.cloud_archive_view.as_ref() else {
            return col().into_any_element();
        };
        let t = &s().cloud_archive;
        if let Some((token, _)) = v.unlink_prompt {
            let mut content = col().gap(px(theme::SPACE_MD))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(v.title.clone()))
                .child(div().p(px(theme::SPACE_MD)).rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::warning_bg())).text_color(rgb(theme::warning_fg()))
                    .child(t.unlink_warning));
            if let Some(binding) = &v.binding {
                for item in binding.objects() {
                    content = content.child(muted(item.name.clone()));
                }
            }
            content = if v.unlink_running {
                content.child(muted(t.unlink_busy))
            } else {
                content.child(row().gap(px(theme::SPACE_SM))
                    .child(Button::new("archive-unlink-cancel").label(s().common.cancel)
                        .on_click(cx.listener(move |this, _, _, cx| this.answer_unlink(token, false, cx))))
                    .child(Button::new("archive-unlink-confirm").danger().label(t.unlink_confirm)
                        .on_click(cx.listener(move |this, _, _, cx| this.answer_unlink(token, true, cx)))))
            };
            return self.form("archive-unlink", vec![section_card(t.unlink_title, None, content).into_any_element()], cx);
        }
        if v.preparation.as_ref().is_some_and(|prep| prep.exit.is_some())
            && let Some(stop) = v.cancel.as_ref()
        {
            let id = v.id;
            let continue_flag = stop.clone();
            let leave_flag = stop.clone();
            let content = col()
                .gap(px(theme::SPACE_MD))
                .child(muted(t.leave_preparation_detail))
                .child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .child(
                            Button::new("archive-stay-preparing")
                                .primary()
                                .label(t.keep_preparing)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.answer_archive_leave(id, &continue_flag, false, cx);
                                })),
                        )
                        .child(
                            Button::new("archive-confirm-leave-preparing")
                                .label(t.stop_preparing)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.answer_archive_leave(id, &leave_flag, true, cx);
                                })),
                        ),
                );
            return self.form(
                "archive-leave-preparation",
                vec![section_card(t.leave_preparation_title, None, content).into_any_element()],
                cx,
            );
        }
        let cleaning = self.cloud_library.cleaning.get(&v.key);
        let busy = v.busy() || self.google_setup.busy() || cleaning.is_some();
        let installed = v.installed();
        let active_step: usize = if installed
            || v.prepared.is_some()
            || v.committed.is_some()
            || !v.recovered.is_empty()
        {
            3
        } else if v.review_binding.is_some()
            || v.one.is_some()
            || (v.binding.is_none() && v.local_files.is_empty())
        {
            1
        } else {
            2
        };

        let status_badge = if installed {
            Some(pill_badge(
                t.installed,
                theme::installed_bg(),
                theme::installed_fg(),
                None,
            ))
        } else if v.prepared.is_some() {
            Some(pill_badge(
                t.step_install,
                theme::accent_subtle_bg(),
                theme::accent_fg(),
                Some(theme::accent_subtle_border()),
            ))
        } else if v.batch.is_some() || !v.local_files.is_empty() {
            Some(pill_badge(
                s().cloud_library.download_review,
                theme::accent_subtle_bg(),
                theme::accent_fg(),
                Some(theme::accent_subtle_border()),
            ))
        } else if v.worker.is_some() || v.transfer.is_some() {
            Some(pill_badge(
                t.step_extract,
                theme::accent_subtle_bg(),
                theme::accent_fg(),
                Some(theme::accent_subtle_border()),
            ))
        } else if v.recovery_warning || !v.recovered.is_empty() {
            Some(pill_badge(
                s().cloud_library.download_attention,
                theme::warning_bg(),
                theme::warning_fg(),
                Some(theme::warning_border()),
            ))
        } else {
            None
        };

        let mut header = col()
            .gap(px(theme::SPACE_LG))
            .child(
                row()
                    .gap(px(theme::SPACE_XL))
                    .items_center()
                    .when_some(
                        v.cloud_work
                            .and_then(|id| self.cloud_library.work(id)?.display_art()),
                        |r, path| {
                            r.child(
                                img(path)
                                    .w(px(44.))
                                    .h(px(58.))
                                    .rounded(px(theme::RADIUS_SM))
                                    .object_fit(ObjectFit::Cover),
                            )
                        },
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(theme::SPACE_XS))
                            .child(
                                row()
                                    .items_center()
                                    .gap(px(theme::SPACE_SM))
                                    .flex_wrap()
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::TitleLarge)
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(theme::text()))
                                            .child(v.title.clone()),
                                    )
                                    .when_some(status_badge, |r, badge| r.child(badge)),
                            )
                            .child(muted(
                                if v.binding.is_none() && v.cloud_work.is_some() && !installed {
                                    s().cloud_library.source
                                } else {
                                    t.help
                                },
                            )),
                    ),
            )
            .child(Self::archive_step_bar(active_step, installed));

        if cleaning.is_some() || v.activity.is_some() || v.local_busy() {
            let status = import_status(
                cleaning.map(|task| task.activity),
                v.activity,
                v.authorizing.is_some() && v.durable.is_some(),
            );
            let mut busy_bar = row()
                .justify_between()
                .items_center()
                .gap(px(theme::SPACE_SM))
                .px(px(theme::SPACE_XL))
                .py(px(theme::SPACE_MD))
                .rounded(px(theme::RADIUS_SM))
                .bg(rgb(theme::surface_container()))
                .border_1()
                .border_color(rgba(theme::card_border()))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(theme::SPACE_SM))
                        .items_center()
                        .child(Spinner::new().with_size(px(14.)))
                        .child(muted(status)),
                );
            if cleaning.is_none() && let Some(cancel) = v.cancel.clone() {
                busy_bar = busy_bar.child(
                    Button::new("archive-cancel")
                        .ghost()
                        .small()
                        .label(s().common.cancel)
                        .disabled(cancel.load(Ordering::Relaxed))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.cancel_archive_job(&cancel, cx);
                            cx.notify();
                        })),
                );
            }
            header = header.child(busy_bar);
        }
        if cleaning.is_some() {
            return self.form("archive-cleanup", vec![header.into_any_element()], cx);
        }

        if v.cleanup_choice && v.recovered.is_empty() && !v.recovery_warning {
            let prompt = if matches!(v.result, Some(Notice::CleanupFailed)) {
                t.cleanup_failed
            } else {
                t.cleanup_prompt
            };
            let controls = Self::archive_subcard()
                .child(muted(prompt))
                .child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .child(
                            Button::new("archive-clean")
                                .primary()
                                .label(t.clean)
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.clean_archive_download(cx)
                                })),
                        )
                        .child(
                            Button::new("archive-keep")
                                .label(t.keep)
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.keep_archive_download(cx)
                                })),
                        ),
                );
            return self.form(
                "archive-cleanup",
                vec![col().gap(px(theme::SPACE_LG)).child(header).child(controls).into_any_element()],
                cx,
            );
        }

        if let Some((binding, _, _)) = &v.review_binding {
            let selected_list: Vec<usize> = v
                .review_groups
                .selected
                .iter()
                .copied()
                .filter(|&i| binding.group_entry(Some(i)).is_ok())
                .collect();
            let primary = v
                .review_groups
                .primary
                .filter(|p| selected_list.contains(p))
                .or_else(|| selected_list.first().copied());
            let reviewed_binding_id = binding.cache_id();
            let mut review = Self::archive_subcard().child(muted(t.review_binding));
            if v.review_groups.unverified_shared_parent || binding.unverified_shared_parent() {
                review = review.child(
                    crate::controls::AlertBanner::new(
                        "archive-shared-parent-warning",
                        crate::controls::CalloutTone::Warning,
                        t.incomplete_volumes,
                    )
                    .compact(true)
                    .motion(self.motion_enabled(cx)),
                );
            }
            if binding.objects().iter().any(|f| f.sha256.is_none()) {
                review = review.child(muted(t.quick_xor_notice));
            }
            review = review.child(self.archive_group_rows(binding, &selected_list, primary, true, busy, cx));
            if !v.review_groups.unavailable.is_empty() {
                review = review.child(muted(t.incomplete_volumes));
                for rejected in &v.review_groups.unavailable {
                    review = review.child(muted(rejected.clone()));
                }
            }
            review = review.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .child(
                        Button::new("archive-confirm-binding")
                            .primary()
                            .label(t.confirm_binding)
                            .disabled(busy || primary.is_none())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some((binding, source, client)) = this
                                    .cloud_archive_view
                                    .as_ref()
                                    .and_then(|v| v.review_binding.clone())
                                {
                                    let Some((current_selected, current_primary)) = this.cloud_archive_view.as_ref().and_then(|v| {
                                        let list: Vec<usize> = v.review_groups.selected.iter().copied()
                                            .filter(|&i| binding.group_entry(Some(i)).is_ok())
                                            .collect();
                                        let p = v.review_groups.primary
                                            .filter(|p| list.contains(p))
                                            .or_else(|| list.first().copied())?;
                                        Some((list, p))
                                    }) else {
                                        return;
                                    };
                                    if binding.cache_id() != reviewed_binding_id || current_selected != selected_list || Some(current_primary) != primary {
                                        return;
                                    }
                                    let Ok(binding) = binding.with_selected_groups(current_selected, current_primary) else {
                                        return;
                                    };
                                    // Do not orphan an earlier download on direct replacement.
                                    // Keep the reviewed selection until the old source is unlinked.
                                    if this.cloud_archive_view.as_ref().and_then(|v| v.binding.as_ref())
                                        .is_some_and(|old| !old.same_id(&binding))
                                    {
                                        this.unlink_source(cx);
                                        return;
                                    }
                                    this.archive_save_binding(binding, source);
                                    if let Some(v) = this.cloud_archive_view.as_mut()
                                        && v.review_binding.is_none()
                                        && v.result.is_none()
                                    {
                                        v.active_client = Some(client);
                                        v.chosen_archive_group = Some(current_primary);
                                    }
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("archive-cancel-binding")
                            .ghost()
                            .label(s().common.cancel)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(v) = this.cloud_archive_view.as_mut() {
                                    v.review_binding = None;
                                }
                                cx.notify();
                            })),
                    ),
            );
            return self.form(
                "archive-binding-review",
                vec![col().gap(px(theme::SPACE_LG)).child(header).child(review).into_any_element()],
                cx,
            );
        }

        let mut root = col().gap(px(theme::SPACE_LG)).child(header);

        if v.recovery_warning {
            root = root.child(
                div()
                    .px(px(theme::SPACE_XL))
                    .py(px(theme::SPACE_MD))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::warning_bg()))
                    .border_1()
                    .border_color(rgba(theme::warning_border()))
                    .typ(theme::TypeRole::BodyMedium)
                    .text_color(rgb(theme::warning_fg()))
                    .child(t.recovery_warning),
            );
        }

        if !v.recovered.is_empty() {
            let mut rec_card = Self::archive_subcard().child(muted(t.registration_pending));
            for (i, install) in v.recovered.iter().enumerate() {
                let transaction = install.transaction_id();
                rec_card = rec_card
                    .child(muted(install.entrypoint().display().to_string()))
                    .child(
                        Button::new(("archive-recover", i))
                            .primary()
                            .label(t.retry_registration)
                            .disabled(busy || !self.service_available("folders.installArchive"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let Some(v) =
                                    this.cloud_archive_view.as_mut().filter(|v| !v.busy())
                                else {
                                    return;
                                };
                                let Some(index) = v
                                    .recovered
                                    .iter()
                                    .position(|r| r.transaction_id() == transaction)
                                else {
                                    return;
                                };
                                v.committed = Some(v.recovered.remove(index));
                                v.recovered.clear();
                                this.register_archive(cx);
                            })),
                    );
            }
            root = root.child(rec_card);
        }

        if !installed && v.committed.is_none() && v.prepared.is_none() && v.recovered.is_empty() {
            if active_step == 1 {
                let mut step1_card = Self::archive_subcard()
                    .child(self.archive_source_picker_panel(v, busy, cx));
                if let Some(link) = &v.migration
                    && link.has_game()
                {
                    step1_card = step1_card.child(divider_line()).child(
                        Button::new("migration-install")
                            .primary()
                            .label(s().migration.install)
                            .disabled(busy || v.install_root.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.install_migration_game(cx))),
                    );
                }
                root = root.child(step1_card);
                if !(v.cloud_work.is_some()
                    && v.binding.is_none()
                    && v.local_files.is_empty()
                    && v.migration.is_none()
                    && v.result.is_none())
                {
                    root = root.child(
                        Self::archive_subcard().child(self.archive_destination_row(v, busy, cx)),
                    );
                }
            } else {
                // Step 2: Bound or local archives ready for download / extraction.
                let mut source_card = Self::archive_subcard();
                if let Some(binding) = &v.binding {
                    if let Some(first) = binding.objects().first() {
                        let expanded = v.show_source_options;
                        source_card = source_card.child(
                            row()
                                .justify_between()
                                .items_center()
                                .gap(px(theme::SPACE_SM))
                                .child(
                                    row()
                                        .gap(px(theme::SPACE_SM))
                                        .items_center()
                                        .child(icon("cloud", theme::ICON_SM).text_color(rgb(theme::accent_fg())))
                                        .child(
                                            div()
                                                .typ(theme::TypeRole::LabelLarge)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme::text()))
                                                .child(platform_name(first.provider)),
                                        ),
                                )
                                .child(
                                    row()
                                        .gap(px(theme::SPACE_XS))
                                        .child(
                                            Button::new("archive-toggle-source-options")
                                                .ghost()
                                                .small()
                                                .disabled(busy)
                                                .label(if expanded {
                                                    s().common.collapse
                                                } else {
                                                    t.change_source
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(v) = this.cloud_archive_view.as_mut() {
                                                        v.show_source_options ^= true;
                                                    }
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new("unlink-archive")
                                                .ghost()
                                                .small()
                                                .disabled(busy)
                                                .label(s().cloud_library.unlink)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.unlink_source(cx)
                                                })),
                                        ),
                                ),
                        );
                        if binding.objects().iter().any(|f| f.sha256.is_none()) {
                            source_card = source_card.child(muted(t.quick_xor_notice));
                        }
                        let bound_groups = v.bound_groups();
                        source_card = source_card.child(self.archive_group_rows(
                            binding,
                            &bound_groups,
                            v.bound_group(),
                            false,
                            busy,
                            cx,
                        ));
                        if expanded {
                            source_card = source_card
                                .child(divider_line())
                                .child(self.archive_source_picker_panel(v, busy, cx));
                        }
                    }
                } else if !v.local_files.is_empty() {
                    let expanded = v.show_source_options;
                    source_card = source_card.child(
                        row()
                            .justify_between()
                            .items_center()
                            .child(
                                row()
                                    .gap(px(theme::SPACE_SM))
                                    .items_center()
                                    .child(icon("folder", theme::ICON_SM).text_color(rgb(theme::accent_fg())))
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::LabelLarge)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::text()))
                                            .child(t.local_archives),
                                    ),
                            )
                            .child(
                                Button::new("archive-toggle-source-options")
                                    .ghost()
                                    .small()
                                    .disabled(busy)
                                    .label(if expanded {
                                        s().common.collapse
                                    } else {
                                        t.change_source
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(v) = this.cloud_archive_view.as_mut() {
                                            v.show_source_options ^= true;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    );
                    for path in &v.local_files {
                        if let Some(name) = path.file_name() {
                            source_card = source_card.child(
                                div()
                                    .typ(theme::TypeRole::BodyMedium)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme::text()))
                                    .child(name.to_string_lossy().into_owned()),
                            );
                        }
                    }
                    if expanded {
                        source_card = source_card
                            .child(divider_line())
                            .child(self.archive_source_picker_panel(v, busy, cx));
                    }
                }
                root = root.child(source_card);

                // Primary action card for Step 2 (Download OR Extract — never both competing).
                let mut action_card = Self::archive_subcard();
                let downloaded_ready = !v.local_files.is_empty() || v.batch.is_some();
                let is_downloading = v.transfer.is_some() || v.worker.is_some();

                if let Some(d) = &v.durable
                    && !busy
                    && !installed
                    && !downloaded_ready
                {
                    if d.job.phase == Phase::LowSpace {
                        let n = StorageNotice { target: SpaceTarget::Cache, reserved: false, shortfall: d.job.space_shortfall };
                        action_card = action_card.child(muted(n.message(None)))
                            .child(transfer_panel::cache_button(&v.container, cx));
                    } else {
                        action_card = action_card.child(muted(durable::phase_label(d.job.phase)));
                    }
                    if d.job.phase == Phase::Installing
                        && v.committed.is_none()
                        && v.recovered.is_empty()
                        && !v.recovery_warning
                    {
                        action_card = action_card.child(
                            Button::new("archive-check-interrupted-install")
                                .primary()
                                .label(t.review)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.review_interrupted_install(cx)
                                })),
                        );
                    }
                }

                if downloaded_ready {
                    let group = v.batch_group();
                    let outside = group
                        .is_some_and(|_| matches!(v.result,Some(Notice::OpenOutside)) || self.has_external_session(v));
                    if v.activity.is_none() {
                        action_card = action_card.child(
                            div()
                                .typ(theme::TypeRole::BodyMedium)
                                .text_color(rgb(theme::subtext()))
                                .child(if outside { t.open_hint } else { t.review_download }),
                        );
                    }
                    if let Some(index) = group && let Some(entry) = v.opening.get(index) {
                        let owner = v.id;
                        let entry = entry.clone();
                        action_card = action_card.child(
                            Button::new("archive-reveal-download")
                                .small()
                                .label(crate::platform::reveal_label())
                                .disabled(!self.service_available("system.reveal"))
                                .on_click(cx.listener(move |this, _, _, _| {
                                    if let Some(view) = this.cloud_archive_view.as_ref()
                                        && view.id == owner && view.batch_group() == Some(index)
                                        && view.opening.get(index) == Some(&entry)
                                        && let Some(path) = entry.to_str()
                                    {
                                        this.bridge.reveal(&view.container, path);
                                    }
                                })),
                        );
                    }
                    if let (Some(field),Some((_,_,name)))=(&field,&v.passwords.waiting) {
                        let field=field.clone();
                        action_card=action_card.child(muted(t.managed_password(name))).child(
                            if matches!(v.result, Some(Notice::PasswordRetry)) {
                                muted(t.managed_password_retry).text_color(rgb(theme::danger_fg()))
                            } else {
                                muted(t.managed_password_prompt)
                            })
                            .child(password_input::control(&field))
                            .child(self.archive_password_controls(v, &field, prefix.as_deref(), cx))
                            .child(Button::new("archive-use-password").primary().label(
                                if matches!(v.result, Some(Notice::PasswordRetry)) { t.managed_retry } else { t.managed_prepare })
                                .disabled(busy || password_input::is_composing(&field,window,cx))
                                .on_click(cx.listener(move|this,_,window,cx|{
                                    password_input::submit(this,&field,window,cx)
                                })));
                    } else if !outside && !v.can_retry_extraction() && (group.is_some() || v.batch.is_none()) {
                        action_card = action_card.child(
                            Button::new("archive-prepare")
                                .primary()
                                .large()
                                .w_full()
                                .label(if group.is_some(){t.managed_prepare}else{t.inspect_zip})
                                .disabled(busy || v.install_root.is_none())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.prepare_archive(None, cx)
                                })),
                        );
                    }
                    if let Some(index) = group.filter(|_| outside) {
                        let mut btn_col = col().gap(px(theme::SPACE_SM));
                        let owner=(v.id,v.external.generation);
                        if let Some(name) = v.opening.get(index).and_then(|path| path.file_name()) {
                            btn_col = btn_col.child(
                                Button::new(("archive-open-volume", index))
                                    .primary()
                                    .large()
                                    .w_full()
                                    .label(t.open_external(&name.to_string_lossy()))
                                    .disabled(busy || !self.service_available("system.open"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.cloud_archive_view.as_ref().is_some_and(|v|(v.id,v.external.generation)==owner) { this.open_archive_volume(index, cx); }
                                    })),
                            );
                        }
                        if self.has_external_session(v) {
                            btn_col = btn_col.child(self.external_controls(v, busy, cx));
                        } else {
                            btn_col = btn_col.child(
                                Button::new("archive-extracted")
                                    .w_full()
                                    .label(t.extracted_folder)
                                    .disabled(busy || v.install_root.is_none())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.archive_picker(Picker::ExtractedFolder, cx)
                                    })),
                            );
                        }
                        action_card = action_card.child(btn_col);
                    }
                } else if !is_downloading
                    && let Some(binding) = &v.binding
                    && let Some(first) = binding.objects().first()
                {
                    let provider = first.provider;
                    let phase = v.durable.as_ref().map(|d| d.job.phase);
                    let needs_reselection = matches!(
                        phase,
                        Some(
                            Phase::SourceChanged
                                | Phase::IncompleteVolumes
                                | Phase::DownloadFailed(queue::DownloadFailure::Integrity)
                        )
                    );
                    if let Some(Phase::DownloadFailed(queue::DownloadFailure::RateLimited {
                        retry_after,
                    })) = phase
                        && retry_after > queue::unix_now()
                        && let Ok(seconds) = i64::try_from(retry_after)
                        && let Some(time) = chrono::DateTime::from_timestamp(seconds, 0)
                    {
                        action_card = action_card.child(muted(t.retry_time(
                            &time
                                .with_timezone(&chrono::Local)
                                .format("%Y-%m-%d %H:%M:%S")
                                .to_string(),
                        )));
                    }
                    let label = if phase == Some(Phase::LowSpace) {
                        t.space_recheck
                    } else if phase.is_some_and(Phase::explicit_retry) {
                        t.retry_download
                    } else if v.recovered_download {
                        s().cloud_library.resume
                    } else {
                        t.download_install
                    };
                    let mut actions = row().gap(px(theme::SPACE_SM)).items_center();
                    if !needs_reselection {
                        actions = actions.child(
                            Button::new("archive-download-install")
                                .primary()
                                .large()
                                .label(label)
                                .disabled(
                                    busy
                                        || self.offline()
                                        || !self.archive_retry_allowed()
                                        || v.install_root.is_none()
                                        || v.bound_group().is_none()
                                        || !v.local_files.is_empty()
                                        || v.batch.is_some()
                                        || v.published_or_unknown()
                                        || v.recovery_warning
                                        || v.durable
                                            .as_ref()
                                            .is_some_and(|d| d.job.phase == Phase::AwaitingReview),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.archive_retry_allowed() {
                                        this.show_notice(
                                            s().cloud_archive.download_rate_limited,
                                            cx,
                                        );
                                        return;
                                    }
                                    let Some(v) = this
                                        .cloud_archive_view
                                        .as_mut()
                                        .filter(|v| v.bound_group().is_some())
                                    else {
                                        return;
                                    };
                                    v.foreground_install_intent =
                                        !v.recovered_download && v.install_root.is_some();
                                    if let Some(source) = this
                                        .cloud_archive_view
                                        .as_ref()
                                        .and_then(|v| v.active_source.clone())
                                    {
                                        this.fetch_selected_archive(source, cx);
                                    } else {
                                        match provider {
                                            Provider::GoogleDrive => this.google_archive(true, cx),
                                            Provider::OneDrive => this.onedrive_archive(true, cx),
                                        }
                                    }
                                })),
                        );
                    }
                    if let Some(d) = &v.durable
                        && !busy
                        && d.job.phase.cancellable_download()
                    {
                        let key = d.job.key.clone();
                        let epoch = d.job.action_epoch();
                        actions = actions.child(
                            Button::new("archive-cancel-saved")
                                .ghost()
                                .label(s().common.cancel)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cancel_archive_task(&key, epoch, cx)
                                })),
                        );
                    }
                    action_card = action_card.child(actions);
                    if self.preview.sheet == Some(PreviewSheet::CloudArchive)
                        && cx.active_window().is_some()
                        && (v.foreground_install_intent
                            || v.worker
                                .is_some_and(|id| self.has_foreground_archive_intent(id)))
                    {
                        action_card = action_card.child(muted(t.extraction_start_hint));
                    }
                }

                if let Some(transfer) = &v.transfer {
                    let current = transfer.downloaded.load(Ordering::Relaxed);
                    let percent = (current.saturating_mul(100) / transfer.total.max(1)).min(100);
                    let stopping = v
                        .cancel
                        .as_ref()
                        .is_some_and(|cancel| cancel.load(Ordering::Relaxed));
                    action_card = action_card
                        .child(muted(t.download_progress(&percent.to_string())))
                        .child(transfer.breakdown(
                            self,
                            "sheet-current-download-file",
                            stopping,
                            cx,
                        ));
                }
                if v.worker.is_some()
                    && let Some(queued) = self
                        .archive_download_rows()
                        .into_iter()
                        .find(|task| task.key == v.key)
                {
                    let key = queued.key.clone();
                    let action = queued.id;
                    if queued.stage == DownloadStage::WaitingForSpace {
                        let recheck = key.clone();
                        action_card = action_card.child(row().gap(px(theme::SPACE_SM))
                            .child(transfer_panel::cache_button(&v.container, cx))
                            .child(Button::new("archive-recheck-space").small().label(t.space_recheck)
                                .on_click(cx.listener(move |this, _, _, cx| this.recheck_archive_space(&recheck, action, cx)))));
                    }
                    action_card = action_card
                        .child(muted(transfer_panel::stage_label(&queued)))
                        .child(transfer_panel::render_snapshot_progress(
                            self,
                            &queued,
                            "sheet-task-part",
                            true,
                            cx,
                        ))
                        .child(
                            row()
                                .gap(px(theme::SPACE_SM))
                                .child(
                                    Button::new("pause-this-archive")
                                        .disabled(!queued.can_pause)
                                        .label(if queued.stage == DownloadStage::Paused {
                                            s().cloud_library.resume
                                        } else {
                                            s().cloud_library.pause
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.toggle_archive_task_pause(&key, action, cx)
                                        })),
                                )
                                .child(
                                    Button::new("cancel-this-archive")
                                        .ghost()
                                        .disabled(!queued.can_cancel)
                                        .label(s().common.cancel)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.cancel_archive_task(&queued.key, action, cx)
                                        })),
                                ),
                        );
                }
                root = root.child(action_card);

                // Compact settings footer card: install directory + cleanup policy.
                let mut prefs_card = Self::archive_subcard()
                    .child(self.archive_destination_row(v, busy, cx));
                if v.binding.is_some() {
                    prefs_card = prefs_card
                        .child(divider_line())
                        .child(muted(t.cleanup_setting));
                    let mut options = row().gap(px(theme::SPACE_SM)).flex_wrap();
                    for (index, (cleanup, label)) in [
                        (Cleanup::Ask, t.cleanup_ask),
                        (Cleanup::Keep, t.keep),
                        (Cleanup::Auto, t.cleanup_auto),
                    ].into_iter().enumerate() {
                        let id = v.id;
                        options = options.child(
                            Button::new(("archive-cleanup-preference", index))
                                .small()
                                .when(v.cleanup_pref == cleanup, |b| b.primary())
                                .label(label)
                                .disabled(busy || v.published_or_unknown())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_archive_cleanup(id, cleanup, cx)
                                })),
                        );
                    }
                    prefs_card = prefs_card.child(options);
                }
                root = root.child(prefs_card);
            }
        }

        if let Some(prepared) = &v.prepared {
            let mut pick_card = Self::archive_subcard();
            if let Some(leaf) = &v.alternate_leaf {
                pick_card = pick_card.child(
                    row()
                        .justify_between()
                        .items_center()
                        .gap(px(theme::SPACE_SM))
                        .when_some(v.install_root.as_ref(), |r, root_dir| {
                            r.child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .typ(theme::TypeRole::BodySmall)
                                    .text_color(rgb(theme::muted_color()))
                                    .child(root_dir.join(leaf).display().to_string()),
                            )
                        })
                        .child(
                            Button::new("archive-rechoose-destination")
                                .small()
                                .ghost()
                                .label(t.destination)
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.archive_picker(Picker::LibraryFolder, cx)
                                })),
                        ),
                );
            }
            pick_card = pick_card.child(
                div()
                    .typ(theme::TypeRole::BodyMedium)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::text()))
                    .child(t.pick_executable),
            );
            let mut exe_list = col().gap(px(theme::SPACE_SM));
            for (i, path) in prepared.entrypoints().iter().enumerate() {
                let path_clone = path.clone();
                let file_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                let parent_dir = path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .map(|p| p.display().to_string());
                let is_top = i == 0;
                let can_install = !busy && self.service_available("folders.installArchive");
                let mut item_row = row()
                    .id(("archive-install-exe", i))
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap(px(theme::SPACE_MD))
                    .px(px(theme::SPACE_XL))
                    .py(px(theme::SPACE_LG))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(if is_top {
                        theme::accent_subtle_bg()
                    } else {
                        theme::card_bg()
                    }))
                    .border_1()
                    .border_color(rgba(if is_top {
                        theme::accent_subtle_border()
                    } else {
                        theme::card_border()
                    }))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(theme::SPACE_XXS))
                            .child(
                                row()
                                    .items_center()
                                    .gap(px(theme::SPACE_SM))
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::BodyLarge)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::text()))
                                            .child(file_name),
                                    )
                                    .when(is_top, |r| {
                                        r.child(pill_badge(
                                            s().translation.recommended_badge,
                                            theme::accent_subtle_bg(),
                                            theme::accent_fg(),
                                            Some(theme::accent_subtle_border()),
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .typ(theme::TypeRole::BodySmall)
                                    .text_color(rgb(theme::muted_color()))
                                    .child(parent_dir.unwrap_or_else(|| t.root_dir_badge.into())),
                            ),
                    )
                    .child(
                        icon("package", theme::ICON_SM).text_color(rgb(if is_top {
                            theme::accent_fg()
                        } else {
                            theme::muted_color()
                        })),
                    );
                if can_install {
                    item_row = item_row
                        .cursor_pointer()
                        .hover(|st| st.bg(rgba(theme::hover_strong())))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.commit_archive(path_clone.clone(), cx)
                        }));
                } else {
                    item_row = item_row.opacity(0.5);
                }
                exe_list = exe_list.child(item_row);
            }
            pick_card = pick_card.child(exe_list);
            if v.managed_preparation && prepared.is_unpublished() {
                let owner = v.id;
                let transaction = prepared.transaction_id();
                pick_card = pick_card.child(
                    Button::new("archive-discard-unpacked-copy")
                        .ghost()
                        .w_full()
                        .label(t.managed_discard_stage)
                        .disabled(busy || v.recovery_warning || v.published_or_unknown())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.discard_archive_stage(owner, transaction, cx);
                        })),
                );
            }
            root = root.child(pick_card);
        }

        if v.committed.is_some() && !busy {
            root = root.child(
                Self::archive_subcard().child(
                    Button::new("archive-repeat-registration")
                        .primary()
                        .label(t.retry_registration)
                        .on_click(cx.listener(|this, _, _, cx| this.register_archive(cx))),
                ),
            );
        }

        if v.passwords.picker.save_failed {
            root = root.child(muted(t.vault_save_failed));
        }
        if let Some(notice) = v.result && v.activity.is_none() {
            let (label, is_error, is_ok) = match notice {
                Notice::PasswordRequired=>(t.managed_password_prompt,false,false),
                Notice::PasswordRetry=>(t.managed_password_retry,true,false),
                Notice::ManagedManifest=>(t.managed_manifest,true,false),
                Notice::ManagedDecode=>(t.managed_decode,true,false),
                Notice::ManagedNoExe=>(t.managed_no_exe,true,false),
                Notice::ManagedAccess=>(t.managed_access,true,false),
                Notice::ManagedCache=>(t.download_local_failed,true,false),
                Notice::ManagedLocation=>(t.download_destination_changed,true,false),
                Notice::ManagedInvalid=>(t.managed_invalid,true,false),
                Notice::ManagedCancelled=>(t.managed_cancelled,false,false),
                Notice::Failed => (t.failed, true, false),
                Notice::SignInAgain => (t.sign_in_again, true, false),
                Notice::ClientChanged => (t.client_changed, true, false),
                Notice::Space(_) => ("", true, false),
                Notice::BeforeInstall => (t.review, false, false),
                Notice::OpenOutside => (t.open_hint, false, false),
                Notice::Installed => (t.installed, false, true),
                Notice::RegistrationPending => (t.registration_pending, true, false),
                Notice::Cleaned => (t.cleaned, false, true),
                Notice::CleanupFailed => (t.cleanup_failed, true, false),
                Notice::SignInFailed => (t.sign_in_start_failed, true, false),
                Notice::GoogleAuth(message) => (message, true, false),
                Notice::DestinationExists => (t.destination_in_use, true, false),
                Notice::SourceChanged => (t.source_changed, true, false),
                Notice::IncompleteVolumes => (t.incomplete_volumes, true, false),

            };
            // Avoid duplicating `open_hint` when Step 2's action card already shows it.
            let skip_dup = matches!(notice, Notice::OpenOutside)
                && active_step == 2
                && (v.batch.is_some() || !v.local_files.is_empty());
            let inline_retry = matches!(notice, Notice::PasswordRetry)
                && active_step == 2 && field.is_some() && v.passwords.waiting.is_some();
            if !skip_dup && !inline_retry && !matches!(notice,Notice::PasswordRequired) {
                let tone = if is_error {
                    crate::controls::CalloutTone::Danger
                } else if is_ok {
                    crate::controls::CalloutTone::Success
                } else {
                    crate::controls::CalloutTone::Info
                };
                let label: SharedString = match notice {
                    Notice::Space(n) => n.message(v.install_root.as_deref()).into(),
                    _ => label.into(),
                };
                let mut banner = crate::controls::AlertBanner::new("archive-notice-banner", tone, label)
                    .compact(true)
                    .motion(self.motion_enabled(cx));
                if v.can_retry_extraction() {
                    let owner = v.id;
                    banner = banner.action(
                        Button::new("archive-retry-extraction")
                            .small()
                            .primary()
                            .label(if matches!(notice, Notice::Space(_)) { t.space_recheck } else { t.managed_retry })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.cloud_archive_view.as_ref().is_some_and(|view|
                                    view.id == owner && view.can_retry_extraction()) {
                                    this.prepare_archive(None, cx);
                                }
                            })),
                    );
                }
                if matches!(notice, Notice::CleanupFailed) && !busy && v.batch.is_some() {
                    banner = banner.action(
                        Button::new("archive-retry-clean")
                            .small()
                            .label(t.clean)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clean_archive_download(cx)
                            })),
                    );
                }
                if matches!(notice, Notice::SourceChanged | Notice::IncompleteVolumes | Notice::ClientChanged)
                    && !busy
                {
                    banner = banner.action(
                        Button::new("archive-notice-change-source")
                            .small()
                            .outline()
                            .label(t.change_source)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(v) = this.cloud_archive_view.as_mut() {
                                    v.show_source_options = true;
                                }
                                cx.notify();
                            })),
                    );
                }
                if matches!(notice, Notice::Space(StorageNotice { target: SpaceTarget::Library, .. }) | Notice::ManagedLocation)
                    && !busy
                {
                    banner = banner.action(
                        Button::new("archive-notice-choose-dest")
                            .small()
                            .outline()
                            .label(t.destination)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.archive_picker(Picker::LibraryFolder, cx);
                            })),
                    );
                }
                if matches!(notice, Notice::Space(_)) {
                    banner = banner.action(transfer_panel::cache_button(&v.container, cx));
                }
                root = root.child(banner);
            }
        }

        self.form("cloud-archive-scroll", vec![root.into_any_element()], cx)
    }
}

fn same_object(pinned: &archive::RemoteObject, current: &archive::RemoteObject) -> bool {
    pinned.name==current.name && archive::same_version(pinned,current)
}
