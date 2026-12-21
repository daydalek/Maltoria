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
    controls::{col, icon, muted, row, section_card},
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
use std::os::unix::fs::OpenOptionsExt;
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
mod tests {
    use super::{ArchiveExit, ArchivePreparation, Notice, OpenOutcome, Registration, Uuid, data_root};
    use crate::state::{PreviewSheet, WhiskyApp};
    use gpui_kit::TestAppContext;
    use sha2::Digest;
    use std::{fs, sync::{Arc, atomic::{AtomicBool, Ordering}}};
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
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (_events, rx) = smol::channel::unbounded();
        let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
        let w = cx.add_window(|window, cx| WhiskyApp::new_with_bridge(window, cx, bridge, rx, false));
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
        for notice in [Notice::VolumeBusy, Notice::LowSpace, Notice::OpenOutside] {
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
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (_events, rx) = smol::channel::unbounded();
        let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
        let w = cx.add_window(|window, cx| WhiskyApp::new_with_bridge(window, cx, bridge, rx, false));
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
            Self::PreparingExternal => t.external_preparing,
        }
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
    one_available: bool,
    review_binding: Option<(Binding, Arc<dyn ArchiveSource>, String)>,
    review_groups: GroupReview,
    chosen_archive_group: Option<usize>,
    authorizing: Option<Provider>,
    activity: Option<ArchiveActivity>,
    remembered: Option<bool>,
    active_source: Option<Arc<dyn ArchiveSource>>,
    transfer: Option<Transfer>,
    worker: Option<Uuid>,
    foreground_install_intent: bool,
    external: extraction::Flow,
    durable: Option<Durable>,
    active_client:Option<String>,
    recovered_download:bool,
    tracking: bool,
    profile: Option<serde_json::Value>,
    local_files: Vec<PathBuf>,
    batch: Option<DownloadBatch>,
    opening: Vec<PathBuf>,
    prepared: Option<PreparedInstall>,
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
    one: Option<OneDriveSelection>,
}
#[derive(Clone, Copy)]
enum Notice {
    Failed,
    BeforeInstall,
    LowSpace,
    SignInAgain,
    ClientChanged,
    OpenOutside,
    Installed,
    RegistrationPending,
    Cleaned,
    CleanupFailed,
    Unavailable,
    SignInFailed,
    GoogleAuth(&'static str),
    DestinationExists,
    SourceChanged,
    IncompleteVolumes,
    VolumeBusy,
}
#[derive(Default)]
struct GroupReview {
    selected: Option<usize>,
    unavailable: Vec<String>,
}

impl ArchiveView {
    fn offer_archive_binding(&mut self, preview:archive::BindingPreview, source:Arc<dyn ArchiveSource>, client:String) {
        self.review_groups=GroupReview{selected:preview.binding.group_entry(None).ok(),unavailable:preview.unavailable};
        self.review_binding=Some((preview.binding,source,client));
    }
    fn bound_group(&self)->Option<usize>{
        self.binding.as_ref()?.group_entry(self.chosen_archive_group).ok()
    }
    fn batch_group(&self)->Option<usize>{
        let batch=self.batch.as_ref()?;
        let entry=self.bound_group()?;
        if batch.group_count()==1 {return Some(0);}
        let name=&self.binding.as_ref()?.objects().get(entry)?.name;
        self.opening.iter().position(|path|path.file_name().and_then(|name|name.to_str())==Some(name.as_str()))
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
    use std::io::Read;
    let path = data_root()?.join("works-v1.json");
    let mut reader = match fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) if file.metadata()?.is_file() && file.metadata()?.len() <= 64 << 20 => {
            file.take(64 << 20)
        }
        Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    let mut rows: Vec<CloudWork> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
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
    let data = data_root()?;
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
    use std::io::Write;
    let root = data_root()?;
    let tmp = root.join(format!(".works-{}", Uuid::new_v4()));
    let mut f = fs::OpenOptions::new()
        .create_new(true)
        .mode(0o600)
        .write(true)
        .open(&tmp)?;
    let data = serde_json::to_vec(rows)?;
    if data.len() > 64 << 20 || rows.len() > 4096 {
        let _ = fs::remove_file(tmp);
        return Err(io::ErrorKind::InvalidData.into());
    }
    let result = f
        .write_all(&data)
        .and_then(|_| f.sync_all())
        .and_then(|_| fs::rename(&tmp, root.join("works-v1.json")));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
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

fn data_root() -> io::Result<PathBuf> {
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
    fn local_busy(&self) -> bool {
        self.cancel.is_some() || self.registration.active.is_some() || self.picker_pending
    }
    fn busy(&self) -> bool {
        self.local_busy() || self.worker.is_some()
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
        if self.cloud_library.cleaning.contains_key(&key) {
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
            if v.local_busy() || v.cleanup_choice || v.committed.is_some() || v.prepared.is_some() || !v.recovered.is_empty() ||
                v.published_or_unknown() || (v.tracking && v.worker.is_none() && !v.recovered_download) {
                if present {
                    self.show_notice(s().cloud_library.busy, cx);
                }
                return OpenOutcome::Deferred;
            }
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
            one_available: OneDriveArchivePicker::configured().is_ok(),
            review_binding: None,
            review_groups:Default::default(),
            chosen_archive_group:None,
            authorizing: None,
            activity: None,
            remembered: None,
            active_source: None,
            transfer: None,
            worker,
            foreground_install_intent: false,
            external: Default::default(),
            durable:None,active_client:None,recovered_download:false,
            tracking: worker.is_some(),
            profile,
            local_files: vec![],
            batch: None,
            opening: vec![],
            prepared: None,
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
            cleanup_pref: Cleanup::Ask,
            one: None,
        };
        match binding_store().and_then(|store| store.load(&view.key)) {
            Ok(binding) => {
                view.binding =
                    binding.or_else(|| view.migration.as_ref().and_then(migration::Link::binding));
                view.chosen_archive_group = view.binding.as_ref().and_then(Binding::preferred_group);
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
            self.cloud_archive_view = Some(view);
            if present { self.open_preview_sheet(PreviewSheet::CloudArchive, cx); }
            return OpenOutcome::Opened;
        }
        if let Err(err) = view.restore_journal() {
            if auto && err.kind() == io::ErrorKind::WouldBlock { return OpenOutcome::Invalid; }
            view.result = Some(Notice::Failed);
            view.recovery_warning = true;
        }
        if auto && view.durable.as_ref().is_none_or(|d| !d.job.can_auto_resume()) {
            return OpenOutcome::Invalid;
        }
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
            v.busy() || v.tracking || v.cleanup_choice || v.committed.is_some()
                || v.prepared.is_some() || !v.recovered.is_empty() || v.published_or_unknown()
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
        let task_rows = self.archive_download_rows();
        if !task_rows.is_empty() {
            let mut jobs = col().gap(px(theme::SPACE_XS));
            for job in task_rows {
                let status = transfer_panel::stage_label(&job);
                jobs = jobs.child(
                    Button::new(job.id).label(format!("{} · {status}", job.title))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_archive_task(&job.key, job.id, cx);
                        })),
                );
            }
            body = body.child(section_card(s().cloud_library.download_tasks, None, jobs));
        }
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

    /// Sheet navigation may stop private local preparation, but must never
    /// discard an installed result or stop a background network transfer.
    pub(crate) fn archive_owns_footer(&self) -> bool {
        self.cloud_archive_view.as_ref().is_some_and(|v| {
            v.cleanup_choice || v.review_binding.is_some() || v.prepared.is_some() || v.preparation.is_some() || v.registration.active.is_some()
        })
    }

    pub(crate) fn archive_registering(&self) -> bool {
        self.cloud_archive_view.as_ref().is_some_and(|v| v.registration.active.is_some())
    }

    pub(crate) fn request_archive_leave(&mut self, route: ArchiveExit, cx: &mut Context<Self>) -> bool {
        if self.preview.sheet != Some(PreviewSheet::CloudArchive) {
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
                v.prepared = None;
                v.prepared_approval = None;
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
        if preparing && matches!(view.result, Some(Notice::VolumeBusy | Notice::LowSpace)) {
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
                    if canceled {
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
                    drop(result);
                }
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
                            view.prepared = None;
                            view.prepared_approval=None;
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
                                view.prepared = None;
                            view.prepared_approval=None;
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

    fn select_bound_group(&mut self,entry:usize,cx:&mut Context<Self>){
        let Some(v)=self.cloud_archive_view.as_mut().filter(|v|!v.busy() && !v.installed()
            && !v.published_or_unknown() && v.prepared.is_none() && v.committed.is_none() && v.recovered.is_empty())else{return;};
        if !v.binding.as_ref().is_some_and(|b|b.group_entry(Some(entry)).is_ok()) || v.bound_group()==Some(entry){return;}
        let expected = v.binding.as_ref().unwrap();
        let selected = (|| {
            let _lease = v.journal_lease()?;
            let store = binding_store()?;
            let mut current = store.load(&v.key)?;
            if current.is_none() && let Some(work) = v.cloud_work {
                current = load_archive_shelf()?.into_iter().find(|item| {
                    item.id == work && item.container == v.container && !item.registered
                }).and_then(|item| item.migration.and_then(|link| link.binding()));
            }
            let next = current.filter(|binding| {
                binding.same_id(expected) && binding.objects() == expected.objects()
            }).ok_or(io::ErrorKind::InvalidInput)?.with_preferred_group(entry)?;
            store.save(&v.key, &next)?;
            Ok::<_, io::Error>((next, _lease))
        })();
        let Ok((selected, _selection_lease)) = selected else {
            v.result = Some(Notice::Failed);
            cx.notify();
            return;
        };
        let keep_legacy=v.batch.as_ref().is_some_and(|b|b.group_count()>1);
        if let Some(d)=v.durable.as_mut() && d.update(|j|{
            j.group_entry=Some(entry);
            if !keep_legacy && j.phase!=Phase::Cancelled { j.transition(Phase::Paused)?; }
            Ok(())
        }).is_err(){
            v.result=Some(Notice::Failed);cx.notify();return;
        }
        v.binding = Some(selected);
        v.chosen_archive_group=Some(entry);
        if keep_legacy {
            v.result=v.batch_group().and_then(|i|v.batch.as_ref()?.group_requires_external(i))
                .filter(|outside|*outside).map(|_|Notice::OpenOutside);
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

    fn prepare_archive_with_intent(&mut self, extracted: Option<extraction::Folder>, explicit_install: bool, cx: &mut Context<Self>) {
        let Some(v) = self
            .cloud_archive_view
            .as_mut()
            .filter(|v| !v.busy() && !v.installed())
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
                if !v.uses_external_extraction(index) && !v.external.has_result(v) {return;}
                Vec::new()
            }else if v.uses_external_extraction(index){
                v.result=Some(Notice::OpenOutside);if explicit_install { self.start_external(index,true,cx); }cx.notify();return;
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
        let can_finish = explicit_install;
        let Ok(approved)=v.install_approval(&root) else{v.result=Some(Notice::Failed);cx.notify();return;};
        let mut budget = self.download_registry.install_budget();
        self.archive_prepare_job(
            cx,
            move |cancel| {
                approved.check()?;
                let stage=if let Some(path)=extracted {
                    path.prepare(&root, approved.library_node, &cancel, &mut budget)
                }else{
                    archive_install::prepare_archives_at_with_budget(&files, &root, approved.library_node, &cancel, &mut budget)
                }?;
                approved.check()?;
                Ok((stage,approved))
            },
            move |this, result, cx| {
                let v = this.cloud_archive_view.as_mut().unwrap();
                match result {
                    Ok((prepared,approved)) => {
                        v.prepared_approval=Some(approved);
                        let allow_finish = can_finish && this.import_eligible(cx);
                        let v = this.cloud_archive_view.as_mut().unwrap();
                        v.external.intent=None;
                        let single = match prepared.entrypoints() {
                            [only] if allow_finish => Some(only.clone()),
                            _ => None,
                        };
                        v.prepared = Some(prepared);
                        v.result = Some(Notice::BeforeInstall);
                        if let Some(selected) = single {
                            this.commit_archive(selected, cx);
                        }
                    }
                    Err(e) if archive::space_budget::stage_waiting_for_space(&e) => {
                        v.result = Some(Notice::VolumeBusy)
                    }
                    Err(e) if e.kind() == io::ErrorKind::StorageFull => {
                        v.result = Some(Notice::LowSpace)
                    }
                    Err(e) => {
                        let external = cloud_group.is_some_and(|index| {
                            v.batch_group() == Some(index)
                                && v.batch.as_mut().is_some_and(|batch| batch.allow_external_zip(index, &e))
                        });
                        v.result = Some(if external { Notice::OpenOutside } else { Notice::Failed });
                        if external && explicit_install && let Some(index)=cloud_group { this.start_external(index,true,cx); }
                    }
                }
            },
        );
    }

    fn open_archive_volume(&mut self, index: usize, cx: &mut Context<Self>) {
        self.start_external(index,false,cx);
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
        if !v.mark_job(Phase::Installing){v.prepared=Some(prepared);cx.notify();return;}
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
                        Err(_) if prepared.is_unpublished() => {
                            v.mark_job(Phase::AwaitingReview);
                            v.prepared = Some(prepared);
                            v.result = Some(Notice::Failed);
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
        let pending = v.durable.as_ref().is_some_and(|d| d.job.cleanup != Cleanup::Keep
            && d.job.binding.group_entry(d.job.group_entry).is_ok());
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
                    let cleanup = v.durable.as_ref().map_or(v.cleanup_pref, |d| d.job.cleanup);
                    v.tracking = false;
                    v.recovered_download = false;
                    v.cleanup_choice = pending || (v.batch.as_ref().is_some_and(|b|b.group_count()==1)
                        && cleanup != Cleanup::Keep);
                    if let (Some(id), Some(shelf)) =
                        (v.cloud_work, this.cloud_archive_shelf.as_mut())
                    {
                        if let Some(work) = shelf.works.iter_mut().find(|w| w.id == id) {
                            work.directory = directory;
                            work.registered = true;
                        }
                    }
                    let auto = cleanup == Cleanup::Auto;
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
                    if auto { this.clean_archive_download(cx); }
                    if this.preview.sheet != Some(PreviewSheet::CloudArchive) {
                        this.cloud_archive_view = None;
                    }
                } else {
                    v.result = Some(Notice::RegistrationPending);
                }
            },
        );
    }

    fn keep_archive_download(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| v.installed() && !v.busy()) else {return};
        if let Some(d) = &mut v.durable {
            if d.update(|j| { j.cleanup_pending = false; Ok(()) }).is_err() {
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
        let attempt = Uuid::new_v4();
        self.cloud_library.cleaning.insert(key.clone(), CleanupTask {
            id: attempt, title: v.title.clone(), activity: ArchiveActivity::CheckingCache,
        });
        v.result = Some(Notice::Installed);
        let (progress, updates) = smol::channel::unbounded();
        let workspaces = v.external.workspaces_for_cleanup(v);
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
                if !workspaces.is_empty() {
                    let _ = progress.try_send(ArchiveActivity::RemovingCopies);
                }
                for ws in workspaces { ws.cleanup_verified_copies_after_success()?; }
                let _ = progress.try_send(ArchiveActivity::RemovingDownloads);
                b.cleanup_after_success()?;
                if let Some((mut job, lease)) = durable {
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
                        if let Some(d) = &mut v.durable { d.job.cleanup_pending = false; }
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
        if v.committed.is_some() || !v.recovered.is_empty() || v.published_or_unknown() ||
            data_root().and_then(|r|lease.cancel_pending(&r)).is_err(){v.result=Some(Notice::RegistrationPending);return;}
        if binding_store()
            .and_then(|store| store.save(&v.key, &binding))
            .is_ok()
        {
            v.durable=None;v.recovered_download=false;v.recovery_warning=false;
            v.chosen_archive_group = binding.preferred_group();
            v.binding = Some(binding);
            v.active_source = Some(source);
            v.review_binding = None;
            v.batch = None;
            v.opening.clear();
            v.prepared = None;
            v.prepared_approval=None;
            v.local_files.clear();
            v.one = None;
            v.result = None;
        } else {
            v.result = Some(Notice::Failed);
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
            move |_| source.list(query.as_deref()),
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
            move |_| {
                let objects = source.bind_files(selected_folder.as_deref(), &ids)?;
                Ok((archive::BindingPreview::from_onedrive_folder(objects)?, source))
            },
            |this, result, _| match result {
                Ok((preview, source)) => {
                    let v = this.cloud_archive_view.as_mut().unwrap();
                    let client = source.client_fingerprint();
                    v.offer_archive_binding(preview,source,client);
                    v.one = None;
                }
                Err(e) => this.cloud_archive_view.as_mut().unwrap().result =
                    Some(if archive::is_incomplete_volumes(&e){Notice::IncompleteVolumes}else{Notice::Failed}),
            },
        );
    }

    fn prefer_archive_cleanup(&mut self, choice: Cleanup, cx: &mut Context<Self>) {
        if let Some(v) = self
            .cloud_archive_view
            .as_mut()
            .filter(|v| !v.busy() && v.binding.is_some())
        {
            // This picker applies to this import only. Never mutate defaults
            // for other games or apply an unrecorded choice after an I/O failure.
            if v.durable.as_mut().is_none_or(|d| d.update(|j| {
                j.cleanup = choice;
                Ok(())
            }).is_ok()) {
                v.cleanup_pref = choice;
            } else {
                v.result = Some(Notice::Failed);
            }
            cx.notify();
        }
    }

    fn archive_group_rows(&self,binding:&Binding,selected:Option<usize>,preview:bool,busy:bool,cx:&Context<Self>)->Div{
        let t=&s().cloud_archive;
        let Ok(groups)=binding.groups() else{return col().child(muted(t.incomplete_volumes));};
        let multi=groups.len()>1;
        let mut list=col().gap(px(theme::SPACE_SM));
        if multi {list=list.child(muted(t.choose_archive_group));}
        if groups.iter().any(|g|binding.group_entry(Some(g.entry)).is_err()){
            list=list.child(muted(t.incomplete_volumes));
        }
        for group in groups{
            let index=group.entry;
            let main=&binding.objects()[index].name;
            let mut item=col().gap(px(theme::SPACE_XS)).child(
                if multi {
                    Button::new((if preview{"review-archive-group"}else{"choose-archive-group"},index))
                        .label(main.clone())
                        .icon(icon(if selected==Some(index){"check"}else{"file"},theme::ICON_SM))
                        .disabled(busy || selected==Some(index) || binding.group_entry(Some(index)).is_err())
                        .on_click(cx.listener(move|this,_,_,cx|{
                            if preview{
                                if let Some(v)=this.cloud_archive_view.as_mut().filter(|v|!v.busy())
                                    && v.review_binding.as_ref().is_some_and(|(b,_,_)|b.group_entry(Some(index)).is_ok()){
                                    v.review_groups.selected=Some(index);
                                }
                                cx.notify();
                            }else{this.select_bound_group(index,cx);}
                        })).into_any_element()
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
    pub(crate) fn cloud_archive_sheet(&self, cx: &Context<Self>) -> AnyElement {
        let Some(v) = self.cloud_archive_view.as_ref() else {
            return col().into_any_element();
        };
        let t = &s().cloud_archive;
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
        let mut body = col()
            .gap(px(theme::SPACE_MD))
            .child(
                row()
                    .gap(px(12.))
                    .items_center()
                    .when_some(
                        v.cloud_work
                            .and_then(|id| self.cloud_library.work(id)?.display_art()),
                        |r, path| {
                            r.child(
                                img(path)
                                    .w(px(46.))
                                    .h(px(60.))
                                    .rounded(px(5.))
                                    .object_fit(ObjectFit::Cover),
                            )
                        },
                    )
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .child(v.title.clone()),
                    ),
            )
            .child(muted(
                if v.binding.is_none() && v.cloud_work.is_some() && !installed {
                    s().cloud_library.source
                } else {
                    t.help
                },
            ));
        if let Some(activity) = cleaning.map(|task| task.activity).or(v.activity) {
            body = body.child(row().gap(px(theme::SPACE_SM)).items_center()
                .child(Spinner::new().with_size(px(14.)))
                .child(muted(activity.label())));
        }
        if cleaning.is_some() {
            return self.form("archive-cleanup", vec![section_card(t.title, None, body).into_any_element()], cx);
        }
        if let Some(d)=&v.durable && !busy && !installed {
            body=body.child(muted(durable::phase_label(d.job.phase)));
            if d.job.phase==Phase::Installing && v.committed.is_none() && v.recovered.is_empty() && !v.recovery_warning {
                body=body.child(Button::new("archive-check-interrupted-install").label(t.review)
                    .on_click(cx.listener(|this,_,_,cx|this.review_interrupted_install(cx))));
            }
            if d.job.phase.cancellable_download() {
                let key = d.job.key.clone();
                let epoch = d.job.action_epoch();
                body = body.child(Button::new("archive-cancel-saved").label(s().common.cancel)
                    .on_click(cx.listener(move |this, _, _, cx| this.cancel_archive_task(&key, epoch, cx))));
            }
        }
        if v.cleanup_choice && v.recovered.is_empty() && !v.recovery_warning {
            let prompt = if matches!(v.result,Some(Notice::CleanupFailed)) { t.cleanup_failed } else { t.cleanup_prompt };
            let controls = col().gap(px(theme::SPACE_LG)).child(muted(prompt))
                .child(row().gap(px(theme::SPACE_SM))
                    .child(Button::new("archive-keep").label(t.keep).disabled(busy)
                        .on_click(cx.listener(|this,_,_,cx|this.keep_archive_download(cx))))
                    .child(Button::new("archive-clean").label(t.clean).disabled(busy)
                        .on_click(cx.listener(|this,_,_,cx|this.clean_archive_download(cx)))));
            return self.form("archive-cleanup", vec![section_card(t.title,None,controls).into_any_element()],cx);
        }
        if let Some((binding, _, _)) = &v.review_binding {
            let selected=binding.group_entry(v.review_groups.selected).ok();
            let reviewed_binding_id=binding.cache_id();
            let mut review = col()
                .gap(px(theme::SPACE_SM))
                .child(muted(t.review_binding));
            if binding.objects().iter().any(|f| f.sha256.is_none()) {
                review = review.child(muted(t.quick_xor_notice));
            }
            review=review.child(self.archive_group_rows(binding,selected,true,busy,cx));
            if !v.review_groups.unavailable.is_empty(){
                review=review.child(muted(t.incomplete_volumes));
                for rejected in &v.review_groups.unavailable{review=review.child(muted(rejected.clone()));}
            }
            review = review.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .child(
                        Button::new("archive-confirm-binding")
                            .primary()
                            .label(t.confirm_binding)
                            .disabled(busy || selected.is_none())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some((binding, source, client)) = this
                                    .cloud_archive_view
                                    .as_ref()
                                    .and_then(|v| v.review_binding.clone())
                                {
                                    let Some(selected)=selected.filter(|&i|binding.cache_id()==reviewed_binding_id
                                        && binding.group_entry(Some(i)).is_ok()
                                        && this.cloud_archive_view.as_ref().is_some_and(|v|
                                            binding.group_entry(v.review_groups.selected).ok()==Some(i))) else{return;};
                                    let Ok(binding) = binding.with_preferred_group(selected) else { return; };
                                    this.archive_save_binding(binding, source);
                                    if let Some(v) = this.cloud_archive_view.as_mut()
                                        && v.review_binding.is_none() && v.result.is_none()
                                    {
                                        v.active_client = Some(client);
                                        v.chosen_archive_group=Some(selected);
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
                vec![section_card(t.title, None, review).into_any_element()],
                cx,
            );
        }
        if v.recovery_warning {
            body = body.child(muted(t.recovery_warning));
        }
        if !v.recovered.is_empty() {
            // Never recover a shared library's other installs. Require an explicit retry, with
            // the candidate path visible, even when only one proven match exists.
            body = body.child(muted(t.registration_pending));
            for (i, install) in v.recovered.iter().enumerate() {
                let transaction = install.transaction_id();
                body = body
                    .child(muted(install.entrypoint().display().to_string()))
                    .child(
                        Button::new(("archive-recover", i))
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
        }
        if !installed && v.committed.is_none() && v.prepared.is_none() && v.recovered.is_empty() {
            body = body.child(self.cloud_login_preference(cx));
            if let Some(remembered) = v.remembered {
                let labels = &s().cloud_accounts;
                body = body.child(muted(if remembered { labels.remembered } else { labels.session_only }));
            }
            body = body.child(
                row()
                    .flex_wrap()
                    .gap(px(theme::SPACE_SM))
                    .child(
                        Button::new("archive-bind-google")
                            .large()
                            .icon(icon("cloud", theme::ICON_SM))
                            .label(s().save_remote.google_drive_button)
                            .disabled(busy || self.offline())
                            .on_click(cx.listener(|this, _, _, cx| this.google_archive(false, cx))),
                    )
                    .child(
                        Button::new("archive-bind-one")
                            .large()
                            .icon(icon("cloud", theme::ICON_SM))
                            .label(s().save_remote.onedrive_button)
                            .disabled(busy || self.offline() || !v.one_available)
                            .on_click(
                                cx.listener(|this, _, _, cx| this.onedrive_archive(false, cx)),
                            ),
                    )
                    .child(
                        Button::new("archive-local")
                            .large()
                            .label(t.local_archives)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.archive_picker(Picker::LocalArchives, cx)
                            })),
                    ),
            );
            body = body.child(
                row().child(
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
            if let Some(card) = self.google_setup_card(GoogleSurface::Archive(v.id), cx) {
                body = body.child(card);
            }
            if !v.one_available {
                body = body.child(muted(
                    t.provider_not_in_build(platform_name(Provider::OneDrive)),
                ));
            }
            if v.one_available && v.one.is_some() {
                body = body.child(muted(t.onedrive_scope));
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
                body = body.child(section_card(t.choose_files, None, list));
            }
            if v.cloud_work.is_some()
                && v.binding.is_none()
                && v.local_files.is_empty()
                && v.migration.is_none()
                && v.result.is_none()
            {
                return self.form("work-source", vec![body.into_any_element()], cx);
            }
            body =
                body.child(
                    Button::new("archive-destination")
                        .label(t.destination)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.archive_picker(Picker::LibraryFolder, cx)
                        })),
                );
            if let Some(link) = &v.migration
                && link.has_game()
            {
                body = body.child(
                    Button::new("migration-install")
                        .primary()
                        .label(s().migration.install)
                        .disabled(busy || v.install_root.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.install_migration_game(cx))),
                );
            }
            if let Some(path) = &v.install_root {
                body = body.child(muted(path.display().to_string()));
            }
            if let Some(binding) = &v.binding {
                if let Some(first) = binding.objects().first() {
                    body = body.child(
                        row()
                            .justify_between()
                            .items_center()
                            .child(muted(platform_name(first.provider)))
                            .child(
                                Button::new("unlink-archive")
                                    .ghost()
                                    .small()
                                    .disabled(busy)
                                    .label(s().cloud_library.unlink)
                                    .on_click(cx.listener(|this, _, _, cx| this.unlink_source(cx))),
                            ),
                    );
                    if binding.objects().iter().any(|f| f.sha256.is_none()) {
                        body = body.child(muted(t.quick_xor_notice));
                    }
                    body=body.child(self.archive_group_rows(binding,v.bound_group(),false,busy,cx));
                    let provider = first.provider;
                    let phase = v.durable.as_ref().map(|d| d.job.phase);
                    let needs_reselection = matches!(phase, Some(Phase::SourceChanged | Phase::IncompleteVolumes
                        | Phase::DownloadFailed(queue::DownloadFailure::Integrity)));
                    if let Some(Phase::DownloadFailed(queue::DownloadFailure::RateLimited { retry_after })) = phase
                        && retry_after > queue::unix_now()
                        && let Ok(seconds) = i64::try_from(retry_after)
                        && let Some(time) = chrono::DateTime::from_timestamp(seconds, 0)
                    {
                        body = body.child(muted(t.retry_time(&time.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M:%S").to_string())));
                    }
                    let label = if phase.is_some_and(Phase::explicit_retry) {
                        t.retry_download
                    } else if v.recovered_download {
                        s().cloud_library.resume
                    } else {
                        t.download_install
                    };
                    if !needs_reselection { body = body.child(
                        Button::new("archive-download-install")
                            .primary()
                            .label(label)
                            .disabled(
                                busy || self.offline() || !self.archive_retry_allowed() || v.install_root.is_none() || v.bound_group().is_none()
                                    || !v.local_files.is_empty()
                                    || v.batch.is_some() || v.published_or_unknown() || v.recovery_warning
                                    || v.durable.as_ref().is_some_and(|d|d.job.phase==Phase::AwaitingReview),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.archive_retry_allowed() {
                                    this.show_notice(s().cloud_archive.download_rate_limited, cx);
                                    return;
                                }
                                let Some(v)=this.cloud_archive_view.as_mut().filter(|v|v.bound_group().is_some()) else {return;};
                                // A restarted/paused download never prepares an
                                // install. Only this explicit foreground action can.
                                v.foreground_install_intent=!v.recovered_download && v.install_root.is_some();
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
                    ); }
                }
                if self.preview.sheet == Some(PreviewSheet::CloudArchive)
                    && cx.active_window().is_some()
                    && (v.foreground_install_intent
                        || v.worker.is_some_and(|id| self.has_foreground_archive_intent(id))
                        || self.import_eligible(cx))
                {
                    body = body.child(muted(t.extraction_start_hint));
                }
                body = body.child(muted(t.cleanup_setting)).child(
                    row().flex_wrap().gap(px(theme::SPACE_SM)).children(
                        [
                            (Cleanup::Ask, t.ask),
                            (Cleanup::Keep, t.keep),
                            (Cleanup::Auto, t.auto_clean),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(idx, (pref, label))| {
                            Button::new(("archive-pref", idx))
                                .label(label)
                                .disabled(busy || v.cleanup_pref == pref)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.prefer_archive_cleanup(pref, cx)
                                }))
                        }),
                    ),
                );
            }
            if !v.local_files.is_empty() || v.batch.is_some() {
                for path in &v.local_files {
                    if let Some(name) = path.file_name() {
                        body = body.child(muted(name.to_string_lossy().into_owned()));
                    }
                }
                let group=v.batch_group();
                let outside=group.is_some_and(|i|v.uses_external_extraction(i) || self.has_external_session(v));
                if !outside && (group.is_some() || v.batch.is_none()){
                    body=body.child(Button::new("archive-prepare").label(t.inspect_zip)
                        .disabled(busy || v.install_root.is_none())
                        .on_click(cx.listener(|this,_,_,cx|this.prepare_archive(None,cx))));
                }
                if let Some(index)=group.filter(|_|outside){
                    if let Some(name)=v.opening.get(index).and_then(|path|path.file_name()){
                        body=body.child(Button::new(("archive-open-volume",index)).label(t.open_external(&name.to_string_lossy()))
                            .disabled(busy || !self.service_available("system.open"))
                            .on_click(cx.listener(move|this,_,_,cx|this.open_archive_volume(index,cx))));
                    }
                    if self.has_external_session(v) { body=body.child(self.external_controls(v,busy,cx)); } else { body=body.child(Button::new("archive-extracted").label(t.extracted_folder)
                        .disabled(busy || v.install_root.is_none())
                        .on_click(cx.listener(|this,_,_,cx|this.archive_picker(Picker::ExtractedFolder,cx)))); }
                }
            }
        }
        if let Some(prepared) = &v.prepared {
            if let Some(leaf) = &v.alternate_leaf {
                if let Some(root) = &v.install_root {
                    body = body.child(muted(root.join(leaf).display().to_string()));
                }
                body = body.child(
                    Button::new("archive-rechoose-destination")
                        .label(t.destination)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.archive_picker(Picker::LibraryFolder, cx)
                        })),
                );
            }
            body = body.child(muted(t.pick_executable));
            for (i, path) in prepared.entrypoints().iter().enumerate() {
                let path = path.clone();
                body =
                    body.child(
                        Button::new(("archive-install-exe", i))
                            .label(path.display().to_string())
                            .disabled(busy || !self.service_available("folders.installArchive"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.commit_archive(path.clone(), cx)
                            })),
                    );
            }
        }
        if v.committed.is_some() && !busy {
            body = body.child(
                Button::new("archive-repeat-registration")
                    .label(t.retry_registration)
                    .on_click(cx.listener(|this, _, _, cx| this.register_archive(cx))),
            );
        }
        if let Some(transfer) = &v.transfer {
            let current = transfer.downloaded.load(Ordering::Relaxed);
            let percent = (current.saturating_mul(100) / transfer.total.max(1)).min(100);
            let stopping = v.cancel.as_ref().is_some_and(|cancel|cancel.load(Ordering::Relaxed));
            body = body.child(muted(t.download_progress(&percent.to_string())))
                .child(transfer.breakdown("sheet-current-download-file", stopping));
        }
        if v.worker.is_some() && let Some(queued) = self.archive_download_rows().into_iter().find(|task| task.key == v.key) {
            let key = queued.key.clone();
            let action = queued.id;
            body = body.child(muted(transfer_panel::stage_label(&queued)))
                .child(transfer_panel::render_snapshot_progress(&queued, "sheet-task-part", true))
                .child(row().gap(px(6.))
                    .child(Button::new("pause-this-archive").disabled(!queued.can_pause)
                        .label(if queued.stage == DownloadStage::Paused { s().cloud_library.resume } else { s().cloud_library.pause })
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_archive_task_pause(&key, action, cx))))
                    .child(Button::new("cancel-this-archive").disabled(!queued.can_cancel).label(s().common.cancel)
                        .on_click(cx.listener(move |this, _, _, cx| this.cancel_archive_task(&queued.key, action, cx)))));
        }
        if v.local_busy() {
            if v.activity.is_none() {
                let status = if v.authorizing.is_some() && v.durable.is_some() {
                    s().cloud_library.download_restoring
                } else {
                    s().common.processing
                };
                body = body.child(row().gap(px(theme::SPACE_SM)).items_center()
                    .child(Spinner::new().with_size(px(14.)))
                    .child(muted(status)));
            }
            if let Some(cancel) = v.cancel.clone() {
                body = body.child(
                    Button::new("archive-cancel")
                        .label(s().common.cancel)
                        .disabled(cancel.load(Ordering::Relaxed))
                        .on_click(cx.listener(move|this,_,_,cx|{this.cancel_archive_job(&cancel,cx);cx.notify();})),
                );
            }
        }
        if let Some(notice) = v.result && v.activity.is_none() {
            let label = match notice {
                Notice::Failed => t.failed,
                Notice::SignInAgain => t.sign_in_again,
                Notice::ClientChanged => t.client_changed,
                Notice::LowSpace => s().global_saves.low_space,
                Notice::BeforeInstall => t.review,
                Notice::OpenOutside => t.open_hint,
                Notice::Installed => t.installed,
                Notice::RegistrationPending => t.registration_pending,
                Notice::Cleaned => t.cleaned,
                Notice::CleanupFailed => t.cleanup_failed,
                Notice::Unavailable => t.unavailable,
                Notice::SignInFailed => t.sign_in_start_failed,
                Notice::GoogleAuth(message) => message,
                Notice::DestinationExists => t.destination_in_use,
                Notice::SourceChanged => t.source_changed,
                Notice::IncompleteVolumes=>t.incomplete_volumes,
                Notice::VolumeBusy=>t.volume_busy,
            };
            body = body.child(muted(label));
            if matches!(notice, Notice::CleanupFailed) && !busy && v.batch.is_some() {
                body = body.child(
                    Button::new("archive-retry-clean")
                        .label(t.clean)
                        .on_click(cx.listener(|this, _, _, cx| this.clean_archive_download(cx))),
                );
            }
        }
        self.form(
            "cloud-archive-scroll",
            vec![section_card(t.title, None, body).into_any_element()],
            cx,
        )
    }
}

fn same_object(pinned: &archive::RemoteObject, current: &archive::RemoteObject) -> bool {
    pinned.name==current.name && archive::same_version(pinned,current)
}
