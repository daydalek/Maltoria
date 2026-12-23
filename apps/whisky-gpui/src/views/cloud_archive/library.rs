//! The shelf is durable, the search form is transient, and cloud cards never
//! have a launch target. Folder exclusions belong to the bottle, not the UI.
use super::*;
use crate::{
    bridge::dto::{MetadataCandidate, MetadataDto, MetadataSearchGroupDto},
    model::Game,
};
use std::collections::{BTreeMap, VecDeque};

pub(super) type Key = (String, String);
#[derive(Default)]
pub(crate) struct CloudLibrary {
    pub(super) retry_wakeup: Option<u64>,
    pub(super) cleaning: BTreeMap<String, CleanupTask>,
    // Explicitly approved archive preparations retain their verified batch and
    // lease independently of the sheet that is being displayed.
    pub(super) parked_imports: BTreeMap<String, ArchiveView>,
    works: Vec<CloudWork>,
    previous: Option<(usize, f32)>,
    selected: BTreeSet<Key>,
    blocked: BTreeSet<Key>,
    pub(super) remove_pending: Option<Uuid>,
    pub(super) remove_hints: BTreeSet<Key>,
    pub(super) display_links: super::display_links::DisplayLinks,
    pub(super) pending_display: BTreeMap<Uuid, Key>,
    pending_display_art: BTreeMap<Uuid, PathBuf>,
    rechecking_display: BTreeSet<Uuid>,
    catalogue_proof_epoch: BTreeMap<String, u64>,
    pub(super) remove_hint_generation: u64,
    pub(super) remove_prompt: Option<super::remove_sheet::RemovePrompt>,
    pub(super) removal: super::removal::RemovalFlow,
    pub(super) removal_recoveries: Vec<super::removal::RecoveryCard>,
    pub(super) removal_recovery_choice: Option<super::removal::RecoveryCard>,
    pub(super) removal_recovery_busy: Option<(Uuid, Uuid, Uuid)>,
    show_blocked: bool,
    detail_bound: Option<(Uuid, bool)>,
    detail_return: Option<(Uuid, u64)>,
    #[cfg(feature = "visual-test")]
    detail_fixture: Option<(Uuid, u8)>,
    pub(super) expanded: bool,
    pub(super) expanded_download_parts: BTreeSet<String>,
    pub(super) download_return_focus: Option<FocusHandle>,
    #[cfg(all(test, feature = "visual-test", target_os = "linux"))]
    pub(super) capture_transfers: Option<(String, bool, bool)>,
    pub(super) saved_tasks: Vec<Job>,
    pub(super) startup_queue: VecDeque<Job>,
    pub(super) startup_enabled: bool,
    pub(super) startup_generation: u64,
    pub(super) startup_needs_rows: bool,
    pub(super) saved_tasks_scanned: bool,
    pub(super) task_scan_generation: u64,
}

impl CloudLibrary {
    pub(super) fn replace(&mut self, works: Vec<CloudWork>) {
        self.works = works;
    }
    pub(crate) fn load(demo: bool) -> Self {
        Self {
            works: if demo || cfg!(test) {
                vec![]
            } else {
                load_archive_shelf().unwrap_or_default()
            },
            ..Default::default()
        }
    }
    pub(crate) fn editing(&self) -> bool {
        self.previous.is_some()
    }
    pub(crate) fn selected(&self, game: &Game) -> bool {
        self.selected.contains(&key(game))
    }
    pub(crate) fn pending_work_for_entry(&self, game: &Game) -> Option<Uuid> {
        self.pending_display.iter().find_map(|(&work, (container, entry))| {
            (game.container == *container && game.id == *entry
                && self.work(work).is_some_and(|row| row.registered && row.container == *container))
                .then_some(work)
        })
    }

    pub(crate) fn installed_work(&self, game: &Game) -> Option<Uuid> {
        if !game.is_folder || game.is_launcher || cloud_id(game).is_some() {
            return None;
        }
        let id = self.display_links.work(&game.container, &game.id)?;
        self.work(id).filter(|work| work.registered && work.container == game.container)?;
        Some(id)
    }

    pub(super) fn work(&self, id: Uuid) -> Option<&CloudWork> {
        self.works.iter().find(|w| w.id == id)
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn search_supersedes_old_request_and_discards_stale_reply_after_switching_sources() {
    let mut search = Search {
        generation: 11,
        ..Default::default()
    };
    let sources = vec!["bangumi".into(), "steam".into()];
    assert_eq!(search.source(&sources), Some("bangumi"));
    let old = search.submit("Bottle", "title", "bangumi").unwrap();
    search.selected_source = Some("steam".into());
    search.invalidate();
    let new = search.submit("Bottle", "title", "steam").unwrap();
    assert_ne!(old, new);
    assert_eq!(
        search.finish("Bottle", 10, old, "title", Some("bangumi")),
        None
    );
    assert!(search.pending.is_some());
    assert_eq!(
        search.finish("Bottle", 11, old, "title", Some("steam")),
        None
    );
    assert_eq!(
        search
            .finish("Bottle", 11, new, "title", Some("steam"))
            .as_deref(),
        Some("steam")
    );
    assert!(search.pending.is_none());
}

pub(crate) fn key(game: &Game) -> Key {
    (game.container.clone(), game.id.clone())
}
pub(crate) fn cloud_id(game: &Game) -> Option<Uuid> {
    crate::model::cloud_work_id(&game.id)
}

impl CloudWork {
    pub(super) fn missing_cover_source(&self) -> Option<presentation::SelectedSource> {
        if let Some(p) = &self.presentation {
            return p.cover_path(self.id, Path::new(&self.container)).is_none().then(|| p.request().clone());
        }
        let imported = self.migration.as_ref().and_then(|link| link.metadata());
        let (source, id) = provider_id(self.metadata.as_ref().or(imported.as_ref()))?;
        presentation::SelectedSource::from_hit(
            &serde_json::json!({"source": source, "sourceID": id}), crate::i18n::locale().code())
    }

    pub(super) fn display_art(&self) -> Option<PathBuf> {
        if let Some(path) = self
            .art
            .as_ref()
            .filter(|p| p.to_string_lossy().contains("Custom Covers") && p.is_file())
        {
            return Some(path.clone());
        }
        self.presentation
            .as_ref()
            .and_then(|p| p.cover_path(self.id, Path::new(&self.container)))
            .or_else(|| self.art.clone())
    }

    pub(super) fn display_character_images(&self) -> BTreeMap<String, String> {
        self.presentation
            .as_ref()
            .map(|p| p.character_image_paths(self.id, Path::new(&self.container)))
            .unwrap_or_default()
    }

    pub(super) fn card(&self, bottle: usize) -> Game {
        let id = format!("cloud:{}", self.id);
        let metadata = self
            .metadata
            .clone()
            .or_else(|| self.migration.as_ref()?.metadata());
        let m = metadata.as_ref();
        let mut game = Game {
            identity: id.clone(),
            id,
            title: self.title.clone(),
            bottle,
            container: self.container.clone(),
            hidden: self.hidden,
            tags: self.tags.clone(),
            original_title: m.and_then(|m| m.original_title.clone()),
            studio: m.and_then(|m| m.developer.clone()),
            description: m.and_then(|m| m.summary.clone()),
            release: m.and_then(|m| m.release_date.clone()),
            alternate_titles: m
                .and_then(|m| m.alternate_titles.clone())
                .unwrap_or_default(),
            series: m.and_then(|m| m.series.clone()),
            sort_title: m.and_then(|m| m.sort_title.clone()),
            notes: m.and_then(|m| m.notes.clone()),
            characters: m.and_then(|m| m.characters.clone()).unwrap_or_default(),
            character_images: self.display_character_images(),
            art: self.display_art(),
            ..Game::default()
        };
        if let Some((source, id)) = provider_id(m) {
            game.metadata_sources.insert(source.into(), id.into());
        }
        game.metadata = metadata;
        game
    }
}
pub(super) fn provider_id(m: Option<&MetadataDto>) -> Option<(&str, &str)> {
    let extra = &m?.extra;
    Some((
        extra.get("source")?.as_str()?,
        extra.get("sourceID")?.as_str()?,
    ))
}

#[derive(Default)]
pub(super) struct Search {
    pub(super) generation: u64,
    pub(super) request: u64,
    selected_source: Option<String>,
    pending: Option<PendingSearch>,
    pub(super) hits: Vec<MetadataCandidate>,
    message: Option<SearchMessage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SearchMessage {
    Failed,
    Empty,
}

impl SearchMessage {
    fn label(self) -> &'static str {
        match self {
            Self::Failed => s().bridge.metadata_search_failed,
            Self::Empty => s().cloud_library.empty,
        }
    }
}

struct PendingSearch {
    container: String,
    source: String,
    query: String,
    invalidated: bool,
}

impl Search {
    fn source<'a>(&self, enabled: &'a [String]) -> Option<&'a str> {
        self.selected_source
            .as_ref()
            .and_then(|selected| enabled.iter().find(|id| *id == selected))
            .or_else(|| enabled.first())
            .map(String::as_str)
    }

    pub(super) fn invalidate(&mut self) {
        if self.pending.take().is_some() {
            self.request = self.request.wrapping_add(1);
        }
        self.hits.clear();
        self.message = None;
    }

    fn submit(&mut self, container: &str, query: &str, source: &str) -> Option<u64> {
        if self.pending.is_some() || query.is_empty() {
            return None;
        }
        self.request = self.request.wrapping_add(1);
        self.pending = Some(PendingSearch {
            container: container.to_owned(),
            source: source.to_owned(),
            query: query.to_owned(),
            invalidated: false,
        });
        self.hits.clear();
        self.message = None;
        Some(self.request)
    }

    fn finish(
        &mut self,
        container: &str,
        generation: u64,
        request: u64,
        query: &str,
        source: Option<&str>,
    ) -> Option<String> {
        if self.generation != generation
            || self.request != request
            || !self
                .pending
                .as_ref()
                .is_some_and(|p| p.container == container)
        {
            return None;
        }
        let pending = self.pending.take()?;
        if pending.invalidated || pending.query != query || source != Some(pending.source.as_str())
        {
            return None;
        }
        Some(pending.source)
    }
}
impl WhiskyApp {
    /// A new native catalogue reply invalidates all old physical projections
    /// for this container. Resolve the receipt outside the UI and publish only
    /// to the same catalogue generation.
    pub(crate) fn verify_cloud_display_catalogue(&mut self, container: &str, cx: &mut Context<Self>) -> bool {
        let library = &mut self.cloud_library;
        let revision = library.catalogue_proof_epoch.entry(container.to_owned()).or_default();
        *revision = revision.wrapping_add(1);
        let revision = *revision;
        // Any D3 projection requires a registered Work in the current shelf.
        // A just-acknowledged or previously proved link can require retirement
        // even if that shelf changed. Only a plain catalogue with none of the
        // three can skip I/O; the epoch still fences any earlier worker.
        if !library.works.iter().any(|work| work.registered && work.container == container)
            && !library.pending_display.values().any(|(path, _)| path == container)
            && library.display_links.in_container(container).next().is_none()
        {
            return false;
        }
        let active: Vec<_> = self.cloud_library.display_links.in_container(container)
            .map(|(entry, work)| {
                let art = self.entries.iter().find(|game| game.container == container && game.id == entry)
                    .and_then(|game| game.art.clone());
                (work, entry.to_owned(), art)
            }).collect();
        for (work, entry, art) in active {
            self.cloud_library.pending_display.insert(work, (container.to_owned(), entry));
            self.cloud_library.rechecking_display.insert(work);
            if let Some(art) = art {
                self.cloud_library.pending_display_art.insert(work, art);
            }
        }
        self.cloud_library.display_links.replace_container(container, Vec::new());
        let Some(entries) = self.bottle_entries.get(container) else { return false; };
        let native = entries.iter()
            .filter(|game| game.is_folder && !game.is_launcher)
            .map(|game| (game.id.clone(), game.game_directory()))
            .collect::<Vec<_>>();
        let container = container.to_owned();
        let check_container = container.clone();
        let worker = cx.background_executor().spawn(async move {
            smol::unblock(move || {
                let present = native.iter().map(|(key, _)| key.clone()).collect::<BTreeSet<_>>();
                let Ok(data) = data_root() else { return (present, Vec::new()); };
                let proofs = native.into_iter().filter_map(|(entry, directory)| {
                    let work = archive::ownership::live_display_work(
                        &data, &check_container, &entry, &directory?,
                    ).ok().flatten()?;
                    Some((work, check_container.clone(), entry))
                }).collect();
                (present, proofs)
            }).await
        });
        cx.spawn(async move |this, cx| {
            let (present, proofs) = worker.await;
            let _ = this.update(cx, |this, cx| {
                if this.cloud_library.catalogue_proof_epoch.get(&container) != Some(&revision) {
                    return;
                }
                // Once the exact native row was considered, a transient ACK
                // placeholder cannot outlive a failed physical verification.
                let pending = &mut this.cloud_library.pending_display;
                let rechecking = &mut this.cloud_library.rechecking_display;
                pending.retain(|work, (path, key)| {
                    path != &container || !(rechecking.remove(work) || present.contains(key))
                });
                this.cloud_library.pending_display_art.retain(|work, _| pending.contains_key(work));
                this.cloud_library.display_links.replace_container(&container, proofs);
                this.rebuild_entries();
                cx.notify();
            });
        }).detach();
        true
    }

    pub(crate) fn project_cloud_installs(&mut self) {
        let library = &self.cloud_library;
        for game in &mut self.entries {
            if let Some(work) = library.installed_work(game).and_then(|id| library.work(id)) {
                let cover = work.display_art();
                let character_images = work.display_character_images();
                presentation::overlay_installed(
                    game,
                    &work.title,
                    work.metadata.as_ref(),
                    cover,
                    character_images,
                );
            }
        }
    }

    pub(crate) fn append_cloud_cards(&mut self) {
        let library = &self.cloud_library;
        let shown: BTreeSet<_> = self.entries.iter().filter_map(|game| library.installed_work(game)).collect();
        for work in library.works.iter().filter(|work| {
            if !work.registered {
                return true;
            }
            // Registered legacy entries without exact receipts stay plain
            // local rows. A verified install with no matching catalogue row
            // yet retains its single, non-launchable cloud presentation.
            library.pending_display.get(&work.id).is_some_and(|(container, _)| {
                container == &work.container && !shown.contains(&work.id)
            })
        }) {
            let slot = self
                .bottles
                .iter()
                .position(|b| b.path == work.container)
                .map_or(0, |n| n + 1);
            let mut card = work.card(slot);
            if let Some(previous) = library.pending_display_art.get(&work.id) {
                card.art = Some(previous.clone());
            }
            self.entries.push(card);
        }
    }
    pub(super) fn request_missing_cover(&mut self, work: Uuid, cx: &mut Context<Self>) {
        if self.demo || self.offline() || !self.service_available("metadata.configuration.cloud-details") {
            return;
        }
        let Some(row) = self.cloud_library.work(work) else { return };
        let Some(selection) = row.missing_cover_source() else { return };
        let container = row.container.clone();
        if row.presentation.is_none() && update_shelf(|rows| {
            let r = rows.iter_mut().find(|r| r.id == work && r.container == container)
                .ok_or(io::ErrorKind::NotFound)?;
            if r.missing_cover_source().as_ref() != Some(&selection) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            r.presentation = Some(presentation::Presentation::new(work, selection.clone()));
            Ok(())
        }).is_err() {
            self.show_notice(s().cloud_archive.cover_failed, cx);
            return;
        }
        self.bridge.metadata_record(&container, &format!("cloud:{work}"), 0, presentation::OPERATION,
            Some(serde_json::json!({"selection":selection})), None);
        self.show_notice(s().common.processing, cx);
    }

    pub(crate) fn receive_cloud_presentation(
        &mut self,
        container: &str,
        entry: &str,
        operation: &str,
        result: Option<&serde_json::Value>,
        cx: &mut Context<Self>,
    ) -> bool {
        if operation != presentation::OPERATION {
            return false;
        }
        let Some(work) = crate::model::cloud_work_id(entry) else { return true };
        let Some(reply) = result.cloned().and_then(|v| serde_json::from_value::<presentation::Hydrated>(v).ok()) else {
            self.show_notice(s().cloud_archive.cover_failed, cx);
            return true;
        };
        let container = container.to_owned();
        let save = smol::unblock(move || write_shelf(true, |rows| {
            let row = rows.iter_mut().find(|row| row.id == work && row.container == container)
                .ok_or(io::ErrorKind::NotFound)?;
            let metadata = row.presentation.as_mut().and_then(|p| {
                p.accept(work, Path::new(&row.container), row.metadata.as_ref(), reply)
            }).ok_or(io::ErrorKind::InvalidData)?;
            row.metadata = Some(metadata);
            Ok(())
        }));
        cx.spawn(async move |this, cx| {
            let saved = save.await.is_ok();
            let _ = this.update(cx, |this, cx| {
                    if !saved {
                        this.show_notice(s().cloud_archive.cover_failed, cx);
                        return;
                    }
                    this.refresh_cloud_cards();
                    if let Some(row) = this.cloud_library.work(work) {
                        if row.registered {
                            this.bridge.load_entries(&row.container);
                        }
                        if row.missing_cover_source().is_some() {
                            this.show_notice(s().cloud_archive.cover_failed, cx);
                        }
                    }
                    if let Some(shelf) = this.cloud_archive_shelf.as_mut()
                        && let Ok(rows) = load_archive_shelf()
                    {
                        shelf.works = rows;
                    }
                    cx.notify();
            });
        }).detach();
        true
    }

    pub(super) fn refresh_cloud_cards(&mut self) {
        if let Ok(rows) = load_archive_shelf() {
            self.cloud_library.works = rows;
            self.rebuild_entries();
        }
    }
    pub(crate) fn open_cloud_card(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.game(index).and_then(cloud_id) else {
            return false;
        };
        if let Some(work) = self.cloud_library.work(id).filter(|work| !work.registered) {
            self.open_archive_work(
                work.title.clone(),
                cloud_work_key(id),
                work.container.clone(),
                Some(id),
                cx,
            );
        }
        true
    }
    pub(crate) fn cloud_detail_target(&self, id: Uuid) -> Option<usize> {
        self.games().iter().position(|game| {
            cloud_id(game) == Some(id) || self.cloud_library.installed_work(game) == Some(id)
        })
    }

    pub(crate) fn prepare_cloud_detail(&mut self, work: Option<Uuid>, cx: &mut Context<Self>) {
        #[cfg(feature = "visual-test")]
        if self
            .cloud_library
            .detail_fixture
            .is_some_and(|(id, _)| Some(id) == work)
        {
            return;
        }
        self.cloud_library.detail_bound = None;
        let Some(work) = work else { return };
        if self.cloud_library.work(work).is_some_and(|row| row.registered) {
            return;
        }
        let generation = self.detail_open_generation;
        let migrated = self
            .cloud_library
            .work(work)
            .and_then(|work| work.migration.as_ref())
            .is_some_and(|link| link.binding().is_some());
        if migrated {
            self.cloud_library.detail_bound = Some((work, true));
            return;
        }
        let task = cx.background_spawn(async move {
            binding_store()
                .and_then(|store| store.load(&cloud_work_key(work)))
                .map(|value| value.is_some())
        });
        cx.spawn(async move |this, cx| {
            let Ok(bound) = task.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.detail_open_generation == generation
                    && this
                        .detail
                        .and_then(|index| this.game(index))
                        .and_then(cloud_id)
                        == Some(work)
                {
                    this.cloud_library.detail_bound = Some((work, bound));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn cloud_detail_bound(&self, work: Uuid) -> Option<bool> {
        self.cloud_archive_view
            .as_ref()
            .filter(|view| view.cloud_work == Some(work))
            .map(|view| view.binding.is_some())
            .or_else(|| {
                self.cloud_library
                    .detail_bound
                    .filter(|(id, _)| *id == work)
                    .map(|(_, bound)| bound)
            })
    }

    pub(crate) fn cloud_detail_progress(
        &self,
        work: Uuid,
    ) -> Option<(crate::cloud_archive::queue::Phase, Option<u8>, Option<DownloadStage>)> {
        #[cfg(feature = "visual-test")]
        if self.cloud_library.detail_fixture == Some((work, 2)) {
            return Some((
                crate::cloud_archive::queue::Phase::Downloading,
                Some(40),
                Some(DownloadStage::Running),
            ));
        }
        if self.cloud_library.work(work).is_some_and(|row| row.registered)
            && self.cloud_library.pending_display.contains_key(&work)
        {
            return Some((crate::cloud_archive::queue::Phase::Installing, Some(100), None));
        }
        self.cloud_work_task(work)
    }

    pub(crate) fn open_cloud_detail_source(&mut self, work: Uuid, cx: &mut Context<Self>) {
        if !self.detail_open
            || self
                .detail
                .and_then(|index| self.game(index))
                .and_then(cloud_id)
                != Some(work)
        {
            return;
        }
        #[cfg(feature = "visual-test")]
        if self.cloud_library.detail_fixture.is_some() {
            return;
        }
        let Some(row) = self.cloud_library.work(work).filter(|row| !row.registered) else {
            return;
        };
        self.open_archive_work(
            row.title.clone(),
            cloud_work_key(work),
            row.container.clone(),
            Some(work),
            cx,
        );
        if self.preview.sheet == Some(PreviewSheet::CloudArchive)
            && self
                .cloud_archive_view
                .as_ref()
                .and_then(|view| view.cloud_work)
                == Some(work)
        {
            self.cloud_library.detail_return = Some((work, self.preview_sheet_generation));
        }
    }

    pub(crate) fn return_to_cloud_detail(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((work, generation)) = self.cloud_library.detail_return.take() else {
            return false;
        };
        if generation != self.preview_sheet_generation {
            return false;
        }
        let Some(index) = self.cloud_detail_target(work) else {
            return false;
        };
        self.preview.sheet = None;
        self.preview.sheet_history.clear();
        self.detail_return_focus = self.preview_sheet_return_focus.take();
        self.preview_sheet_return_captured_gen = 0;
        self.open_detail(index, cx);
        true
    }

    #[cfg(feature = "visual-test")]
    pub(crate) fn capture_cloud_detail(&mut self, stage: u8, cx: &mut Context<Self>) {
        let id = Uuid::nil();
        self.demo = false;
        self.preview.sheet = None;
        let demo = &crate::model::demo_data()[0];
        let mut game = demo.clone();
        game.id = format!("cloud:{id}");
        game.container.clear();
        game.identity = game.id.clone();
        self.entries = vec![game];
        self.cloud_library.detail_bound = Some((id, stage != 0));
        self.cloud_library.detail_fixture = Some((id, stage));
        self.open_detail(0, cx);
    }

    #[cfg(feature = "visual-test")]
    pub(crate) fn clear_capture_cloud_detail(&mut self) {
        self.cloud_library.detail_fixture = None;
        self.cloud_library.detail_bound = None;
        self.detail = None;
        self.detail_open = false;
        self.demo = true;
        self.entries.clear();
    }

    pub(crate) fn archive_panel_size(&self, sheet: PreviewSheet) -> (f32, f32) {
        match sheet {
            PreviewSheet::CloudArchiveShelf
                if self
                    .cloud_archive_shelf
                    .as_ref()
                    .is_some_and(|form| !form.manage && !form.migration.occupied()) =>
            {
                let n = self
                    .cloud_archive_shelf
                    .as_ref()
                    .unwrap()
                    .search
                    .hits
                    .len()
                    .min(5);
                (680., (340. + n as f32 * 84.).min(700.))
            }
            PreviewSheet::CloudArchive
                if self.choosing_source() && !self.google_setup.visible() =>
            {
                (640., 398.)
            }
            PreviewSheet::CloudRemove => (580., 388.),
            PreviewSheet::CreateBottle => (560., 440.),
            _ => (740., 700.),
        }
    }
    pub(crate) fn choosing_source(&self) -> bool {
        self.cloud_archive_view.as_ref().is_some_and(|v| {
            v.cloud_work.is_some()
                && v.binding.is_none()
                && v.local_files.is_empty()
                && v.migration.is_none()
                && v.result.is_none()
                && v.review_binding.is_none()
                && v.one.is_none()
                && v.prepared.is_none()
                && v.committed.is_none()
                && v.recovered.is_empty()
        })
    }
    pub(crate) fn downloading_archive(&self) -> bool {
        self.cloud_archive_view.as_ref().is_some_and(|v| v.worker.is_some()
            || self.download_registry.worker(&v.key).is_some())
    }
    pub(super) fn unlink_source(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| {
            !v.busy() && !v.has_active_work() && !v.installed()
                && !self.cloud_library.cleaning.contains_key(&v.key)
        }) else { return };
        let Some(binding) = &v.binding else { return };
        v.unlink_prompt = Some((Uuid::new_v4(), binding.cache_id()));
        cx.notify();
    }

    pub(super) fn answer_unlink(&mut self, token: Uuid, approve: bool, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_mut() else { return };
        let Some((current, cache)) = v.unlink_prompt else { return };
        if current != token || v.unlink_running { return; }
        v.unlink_prompt = None;
        cx.notify();
        if !approve { return; }
        let Some(binding) = v.binding.clone().filter(|b| b.cache_id() == cache) else { return };
        if v.busy() || v.has_active_work() || v.installed() || self.cloud_library.cleaning.contains_key(&v.key) {
            self.show_notice(s().cloud_library.busy, cx);
            return;
        }
        let Ok(lease) = v.journal_lease() else {
            self.show_notice(s().cloud_library.busy, cx);
            return;
        };
        let key = v.key.clone();
        let container = v.container.clone();
        let work = v.cloud_work;
        let migrated = work.filter(|_| v.migration.is_some());
        v.unlink_prompt = Some((token, cache));
        v.unlink_running = true;
        v.foreground_install_intent = false;
        v.external = Default::default();
        v.batch = None;
        v.opening.clear();
        let task = smol::unblock(move || {
            let result = (|| -> io::Result<Option<Vec<CloudWork>>> {
                let root = data_root()?;
                let stored = load_current_binding(&key, &container, work)?
                    .ok_or(io::ErrorKind::NotFound)?;
                if !stored.same_id(&binding) || stored.objects() != binding.objects() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let mut history = None;
                if let Some(job) = queue::load(&root, &key)? {
                    if job.phase == Phase::Installing {
                        return Err(io::ErrorKind::WouldBlock.into());
                    }
                    if job.binding.same_id(&binding) && job.binding.objects() == binding.objects() {
                        history = extraction::Scope::job_history(&job)?;
                    } else if !matches!(job.phase, Phase::Cancelled | Phase::Complete) {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                }
                archive::discard_downloads(&root, &binding, history.as_deref())?;
                lease.cancel_pending(&root)?;
                // Clear the migration fallback first so a busy shelf cannot
                // hide the current binding or resurrect an older one on retry.
                let rows = migrated.map(|id| write_shelf(true, |works| {
                    let link = works.iter_mut()
                        .find(|w| w.id == id)
                        .and_then(|w| w.migration.as_mut())
                        .ok_or(io::ErrorKind::NotFound)?;
                    link.unlink();
                    Ok(())
                })).transpose()?;
                binding_store()?.unlink(&key)?;
                Ok(rows)
            })();
            (result, lease)
        });
        cx.spawn(async move |this, cx| {
            let (result, lease) = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(v) = this.cloud_archive_view.as_mut()
                    .filter(|v| v.unlink_prompt == Some((token, cache))) else { return };
                v.unlink_running = false;
                v.unlink_prompt = None;
                if let Ok(rows) = result {
                    this.finish_unlink(rows, cx);
                } else {
                    v.result = Some(Notice::Failed);
                    this.show_notice(s().cloud_archive.unlink_failed, cx);
                }
                cx.notify();
            });
            drop(lease);
        }).detach();
        cx.notify();
    }

    fn finish_unlink(&mut self, rows: Option<Vec<CloudWork>>, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_mut() else { return };
        if let Some(rows) = rows {
            if let Some(form) = self.cloud_archive_shelf.as_mut() {
                form.works = rows.clone();
            }
            self.cloud_library.works = rows;
            if let Some(link) = &mut v.migration { link.unlink(); }
        }
        v.prepared_output = None;
        v.external = Default::default();
        v.durable = None;
        v.recovered_download = false;
        v.active_client = None;
        v.active_source = None;
        v.binding = None;
        v.chosen_archive_group = None;
        v.chosen_archive_groups.clear();
        v.transfer = None;
        v.tracking = false;
        v.batch = None;
        v.one = None;
        v.result = None;
        v.opening.clear();
        self.refresh_saved_downloads(cx);
        self.show_notice(s().cloud_archive.unlink_done, cx);
        cx.notify();
    }
    pub(super) fn select_cloud_search_source(&mut self, source: String, cx: &mut Context<Self>) {
        let enabled = self.metadata_sources();
        let Some(form) = self.cloud_archive_shelf.as_mut() else {
            return;
        };
        if enabled.contains(&source) && form.search.source(&enabled) != Some(source.as_str()) {
            form.search.selected_source = Some(source);
            form.search.invalidate();
            if !form.title.read(cx).value().trim().is_empty() {
                self.search_cloud(cx);
            }
            cx.notify();
        }
    }

    pub(super) fn search_cloud(&mut self, cx: &mut Context<Self>) {
        if self.offline() {
            self.show_notice(s().state.offline_search_blocked, cx);
            return;
        }
        let sources = self.metadata_sources();
        if sources.is_empty() || !self.service_available("metadata.search") {
            self.show_notice(s().state.search_unavailable_config, cx);
            return;
        }
        let Some(form) = self.cloud_archive_shelf.as_mut() else {
            return;
        };
        let Some(container) = form.container.as_ref() else {
            return;
        };
        let query = form.title.read(cx).value().to_string();
        if query.trim().is_empty() {
            return;
        }
        let search = &mut form.search;
        let Some(source) = search.source(&sources) else {
            return;
        };
        let Some(request) = search.submit(container, query.trim(), source) else {
            return;
        };
        self.bridge.search_metadata(
            container,
            "cloud:search",
            search.generation,
            request,
            query.trim(),
            vec![source.to_owned()],
        );
        let generation = search.generation;
        cx.spawn(async move |this,cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(30)).await;
            let _ = this.update(cx, |this,cx| {
                if let Some(form) = this.cloud_archive_shelf.as_mut()
                    && form.search.generation == generation && form.search.request == request
                    && form.search.pending.is_some() {
                    form.search.invalidate();
                    form.search.message = Some(SearchMessage::Failed);
                    cx.notify();
                }
            });
        }).detach();
        cx.notify();
    }
    pub(crate) fn cloud_search_reply(
        &mut self,
        container: &str,
        generation: u64,
        request: u64,
        result: Result<Vec<MetadataSearchGroupDto>, ()>,
        cx: &Context<Self>,
    ) {
        let enabled = self.metadata_sources();
        let Some(form) = self.cloud_archive_shelf.as_mut() else {
            return;
        };
        let search = &mut form.search;
        let selected = search.source(&enabled);
        let query = form.title.read(cx).value();
        let Some(source) = search.finish(container, generation, request, query.trim(), selected)
        else {
            return;
        };
        if form.container.as_deref() != Some(container) {
            return;
        }
        match result {
            Err(()) => search.message = Some(SearchMessage::Failed),
            Ok(groups) => {
                if groups.iter().any(|group| group.source != source) {
                    search.message = Some(SearchMessage::Failed);
                    return;
                }
                let failed = groups.iter().any(|g| g.error.is_some());
                search.hits = groups
                    .into_iter()
                    .flat_map(|g| g.games)
                    .filter(|raw| {
                        raw.get("source").and_then(|value| value.as_str()) == Some(source.as_str())
                    })
                    .filter_map(MetadataCandidate::from_value)
                    .filter(|c| valid_title(&c.title))
                    .collect();
                if search.hits.is_empty() {
                    search.message = Some(if failed { SearchMessage::Failed } else { SearchMessage::Empty });
                }
            }
        }
    }
    pub(super) fn cloud_search_controls(
        &self,
        form: &ArchiveShelf,
        cx: &Context<Self>,
    ) -> AnyElement {
        let search = &form.search;
        let sources = self.metadata_sources();
        let selected = search.source(&sources);
        let busy = search.pending.is_some();
        let disabled = busy
            || selected.is_none()
            || form.container.is_none()
            || form.title.read(cx).value().trim().is_empty();
        let mut buttons = row().flex_wrap().gap(px(6.));
        for (i, source) in sources.iter().enumerate() {
            let name = source.clone();
            let button = Button::new(("work-provider", i))
                .small()
                .label(crate::onboarding::source_label(source).to_owned())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_cloud_search_source(name.clone(), cx)
                }));
            buttons = buttons.child(if selected == Some(source.as_str()) {
                button.outline()
            } else {
                button.ghost()
            });
        }
        let mut body = col()
            .gap(px(10.))
            .child(
                row()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&form.title).cleanable(true)),
                    )
                    .child(
                        Button::new("cloud-search")
                            .when(!disabled, |b| b.primary())
                            .label(s().common.search)
                            .disabled(disabled)
                            .on_click(cx.listener(move |this, _, _, cx| this.search_cloud(cx))),
                    ),
            )
            .child(buttons);
        if busy {
            body = body.child(Spinner::new());
        }
        if let Some(message) = search.message {
            body = body.child(muted(message.label()));
        }
        for (i, hit) in search.hits.iter().enumerate() {
            let source = hit
                .raw
                .get("source")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let info = [
                crate::onboarding::source_label(source),
                &hit.developer,
                &hit.release_date,
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
            body = body.child(
                row()
                    .gap(px(12.))
                    .items_center()
                    .p(px(10.))
                    .rounded(px(10.))
                    .bg(rgb(theme::surface_container()))
                    .when_some(hit.thumbnail.clone(), |d, path| {
                        d.child(
                            img(path)
                                .w(px(40.))
                                .h(px(54.))
                                .object_fit(ObjectFit::Cover)
                                .rounded(px(4.)),
                        )
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(hit.title.clone()),
                            )
                            .child(muted(info)),
                    )
                    .child(
                        Button::new(("bind-work", i))
                            .label(s().cloud_library.add)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.create_archive_work(Some(i), cx)
                            })),
                    ),
            );
        }
        body.into_any_element()
    }
    pub(crate) fn toggle_library_edit(&mut self, cx: &mut Context<Self>) {
        self.cloud_library.remove_pending = None;
        if self.demo {
            return;
        }
        if let Some((mode, width)) = self.cloud_library.previous.take() {
            self.mode = mode;
            self.cover_width = width;
        } else {
            self.cloud_library.previous = Some((self.mode, self.cover_width));
            self.mode = 0;
            self.cover_width = 152.;
        }
        self.cloud_library.selected.clear();
        self.hovered = None;
        self.rebuild_entries();
        cx.notify();
    }
    pub(crate) fn select_card(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(id) = self.game(index).map(key) {
            toggle(&mut self.cloud_library.selected, id);
        }
        cx.notify();
    }
    pub(crate) fn edit_actions(&self, cx: &Context<Self>) -> AnyElement {
        let count = self.cloud_library.selected.len();
        row()
            .gap(px(10.))
            .child(
                Button::new("remove-games")
                    .tooltip(s().cloud_library.edit_hint)
                    .disabled(count == 0)
                    .label(format!("{}  ·  {}", s().cloud_remove.title, count))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let selected = this.cloud_library.selected.clone();
                        this.remove_cards(selected, cx)
                    })),
            )
            .child(
                Button::new("finish-edit")
                    .label(s().common.done)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_library_edit(cx))),
            )
            .into_any_element()
    }
    pub(super) fn remove_cards_keep_only(
        &mut self,
        keys: BTreeSet<Key>,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut cloud = BTreeSet::new();
        let mut paths = BTreeSet::new();
        let mut shared_conflicts = BTreeSet::new();
        for game in self.games().iter().filter(|g| keys.contains(&key(g))) {
            if let Some(id) = cloud_id(game) {
                cloud.insert(id);
            } else if let Some(path) = game.game_directory().filter(|p| p.is_absolute()) {
                let conflicts = super::remove_sheet::shared_exclusion_conflicts(
                    &keys,
                    game,
                    self.bottle_entries
                        .get(&game.container)
                        .into_iter()
                        .flatten()
                        .chain(self.games()),
                );
                shared_conflicts.extend(conflicts);
                paths.insert((game.container.clone(), path.to_string_lossy().into_owned()));
            } else {
                self.show_notice(s().cloud_archive.failed, cx);
                return false;
            }
        }
        if !shared_conflicts.is_empty() {
            let names = shared_conflicts.into_iter().collect::<Vec<_>>().join(", ");
            self.show_notice(format!("{} ({names})", s().cloud_remove.shared_folder), cx);
            return false;
        }
        if !cloud.is_empty() && !self.unlink_works(cloud, None, cx) {
            return false;
        }
        self.write_exclusions(paths, true, cx);
        self.cloud_library.selected.retain(|k| !keys.contains(k));
        cx.notify();
        true
    }
    pub(super) fn unlink_shelf_work(
        &mut self,
        reviewed: &super::remove_sheet::ShelfRemoval,
        cx: &mut Context<Self>,
    ) -> bool {
        self.unlink_works([reviewed.work].into(), Some(reviewed), cx)
    }

    fn unlink_works(
        &mut self,
        ids: BTreeSet<Uuid>,
        reviewed: Option<&super::remove_sheet::ShelfRemoval>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.cloud_library.removal.get().is_some_and(|intent| {
            intent.stage == super::removal::RemovalStage::Running && ids.contains(&intent.target.work)
        }) || self
            .cloud_library
            .removal_recoveries
            .iter()
            .any(|pending| !pending.retained && ids.contains(&pending.work))
        {
            self.show_notice(s().cloud_library.busy, cx);
            return false;
        }
        let selected_view = self
            .cloud_archive_view
            .as_ref()
            .filter(|v| v.cloud_work.is_some_and(|id| ids.contains(&id)));
        if selected_view.is_some_and(|view| {
            view.busy() || (view.tracking && !view.recovered_download) || view.has_active_work()
        }) {
            self.show_notice(s().cloud_library.busy, cx);
            return false;
        }
        let close_view = selected_view.is_some();
        let guarded = data_root().and_then(|root| {
            let leases = ids.iter()
                .map(|id| queue::Lease::acquire(&root, &cloud_work_key(*id)))
                .collect::<io::Result<Vec<_>>>()?;
            Ok((root, leases))
        });
        let Ok((root, leases)) = guarded else {
            self.show_notice(s().cloud_library.busy, cx);
            return false;
        };
        if archive::ownership::ensure_unlinkable(&root, &ids).is_err()
        {
            self.show_notice(s().cloud_library.busy, cx);
            return false;
        }
        // Check every selected job while all leases are held, before changing
        // any. A batch containing an in-flight registration must not cancel
        // an earlier member's pending download.
        for id in &ids {
            match queue::load(&root, &cloud_work_key(*id)) {
                Ok(Some(job)) if job.phase == Phase::Installing => {
                    self.show_notice(s().cloud_archive.registration_pending, cx);
                    return false;
                }
                Err(_) => {
                    self.show_notice(s().cloud_archive.failed, cx);
                    return false;
                }
                _ => {}
            }
        }
        let result = update_shelf(|rows| {
            if reviewed.is_some_and(|expected| !rows.iter().any(|work| expected.matches(work))) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            // This only invalidates pending queue records. Download bytes,
            // installed game files, and all cloud originals are untouched.
            leases.iter().try_for_each(|lease| lease.cancel_pending(&root))?;
            rows.retain(|w| !ids.contains(&w.id));
            Ok(())
        });
        let Ok(rows) = result else {
            self.show_notice(s().cloud_archive.failed, cx);
            return false;
        };
        if close_view {
            self.cloud_archive_view = None;
        }
        if let Some(shelf) = self.cloud_archive_shelf.as_mut() {
            shelf.works = rows.clone();
        }
        self.cloud_library.works = rows;
        self.rebuild_entries();
        if binding_store()
            .and_then(|store| {
                ids.into_iter()
                    .try_for_each(|id| store.unlink(&cloud_work_key(id)))
            })
            .is_err()
        {
            self.show_notice(s().cloud_archive.failed, cx);
        }
        self.refresh_saved_downloads(cx);
        cx.notify();
        true
    }
    fn write_exclusions(&mut self, paths: BTreeSet<Key>, excluded: bool, cx: &mut Context<Self>) {
        let mut by_container = BTreeMap::<String, Vec<String>>::new();
        for (container, path) in paths {
            by_container.entry(container).or_default().push(path);
        }
        for (container, paths) in by_container {
            if self
                .bridge
                .edit_folders(&container, FolderEdit::ExcludeMany { paths, excluded })
            {
                self.folders_reload_after_write.insert(container.clone());
                self.folders_pending.insert(container);
            } else {
                self.show_notice(s().cloud_archive.failed, cx);
            }
        }
        cx.notify();
    }
    pub(crate) fn blocked_games(&self, cx: &Context<Self>) -> AnyElement {
        let t = &s().cloud_library;
        let mut body =
            col()
                .gap(px(8.))
                .child(
                    Button::new("blocked-games")
                        .label(t.blocked)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cloud_library.show_blocked ^= true;
                            this.cloud_library.blocked.clear();
                            if this.cloud_library.show_blocked {
                                for b in this.bottles.iter().filter(|b| b.available) {
                                    if this.folders_pending.insert(b.path.clone()) {
                                        this.bridge.load_folders(&b.path);
                                    }
                                }
                            }
                            cx.notify();
                        })),
                );
        if !self.cloud_library.show_blocked {
            return body.into_any_element();
        }
        let mut all = BTreeSet::new();
        let mut n = 0usize;
        for bottle in self.bottles.iter().filter(|b| b.available) {
            if let Some(reason) = self.folders_error.get(&bottle.path) {
                body = body.child(muted(reason.clone()));
            }
            let Some(folders) = self.folders.get(&bottle.path) else {
                continue;
            };
            for path in &folders.excluded_folders {
                let target = (bottle.path.clone(), path.clone());
                if !all.insert(target.clone()) {
                    continue;
                }
                let checked = self.cloud_library.blocked.contains(&target);
                let name = Path::new(path)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                body = body.child(
                    row()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            Button::new(("blocked-pick", n))
                                .label(if checked { "✓" } else { "○" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    toggle(&mut this.cloud_library.blocked, target.clone());
                                    cx.notify();
                                })),
                        )
                        .child(
                            col()
                                .min_w_0()
                                .flex_1()
                                .child(format!("{}  ·  {}", name, bottle.name))
                                .child(muted(path.clone())),
                        ),
                );
                n += 1;
            }
        }
        let selected = self
            .cloud_library
            .blocked
            .intersection(&all)
            .cloned()
            .collect::<BTreeSet<_>>();
        if !self.folders_pending.is_empty() {
            body = body.child(Spinner::new());
        } else if all.is_empty() {
            body = body.child(muted(t.none_blocked));
        } else {
            body = body.child(
                Button::new("unblock-games")
                    .primary()
                    .disabled(selected.is_empty())
                    .label(format!("{}  ·  {}", t.unblock, selected.len()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.write_exclusions(selected.clone(), false, cx);
                        this.cloud_library.blocked.clear();
                    })),
            );
        }
        body.into_any_element()
    }

    fn mutate_cloud_works(
        &mut self,
        edit: impl FnOnce(&mut Vec<CloudWork>) -> bool,
    ) -> Result<bool, String> {
        let mut changed = false;
        let rows = update_shelf(|rows| {
            changed = edit(rows);
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        if changed {
            if let Some(shelf) = self.cloud_archive_shelf.as_mut() {
                shelf.works = rows.clone();
            }
            self.cloud_library.replace(rows);
            self.rebuild_entries();
        }
        Ok(changed)
    }

    pub(crate) fn set_cloud_work_hidden(&mut self, id: Uuid, hidden: bool, cx: &mut Context<Self>) {
        let _ = self.mutate_cloud_works(|rows| {
            let Some(work) = rows.iter_mut().find(|w| w.id == id) else {
                return false;
            };
            if work.hidden == hidden {
                return false;
            }
            work.hidden = hidden;
            true
        });
        cx.notify();
    }

    pub(crate) fn set_cloud_work_tags(
        &mut self,
        id: Uuid,
        tags: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let _ = self.mutate_cloud_works(|rows| {
            let Some(work) = rows.iter_mut().find(|w| w.id == id) else {
                return false;
            };
            if work.tags == tags {
                return false;
            }
            work.tags = tags;
            true
        });
        cx.notify();
    }

    pub(crate) fn rename_cloud_work_tag(&mut self, old_tag: &str, new_tag: &str) {
        let old_key = old_tag.to_lowercase();
        let _ = self.mutate_cloud_works(|rows| {
            let mut changed = false;
            for work in rows.iter_mut() {
                if work.tags.iter().any(|t| t.to_lowercase() == old_key) {
                    let mapped: Vec<String> = work
                        .tags
                        .iter()
                        .map(|t| {
                            if t.to_lowercase() == old_key {
                                new_tag.to_owned()
                            } else {
                                t.clone()
                            }
                        })
                        .collect();
                    work.tags = crate::library_view::normalize_tags(mapped);
                    changed = true;
                }
            }
            changed
        });
    }

    pub(crate) fn delete_cloud_work_tag(&mut self, tag: &str) {
        let target_key = tag.to_lowercase();
        let _ = self.mutate_cloud_works(|rows| {
            let mut changed = false;
            for work in rows.iter_mut() {
                let before = work.tags.len();
                work.tags.retain(|t| t.to_lowercase() != target_key);
                if work.tags.len() != before {
                    changed = true;
                }
            }
            changed
        });
    }

    pub(crate) fn cloud_work_metadata_record(&self, id: Uuid) -> Option<serde_json::Value> {
        let work = self.cloud_library.works.iter().find(|w| w.id == id)?;
        let default_source = self
            .metadata_sources()
            .into_iter()
            .next()
            .unwrap_or_else(|| "vndb".to_owned());
        Some(build_cloud_metadata_reply(work, &default_source))
    }

    pub(crate) fn save_cloud_work_metadata(
        &mut self,
        id: Uuid,
        record: &serde_json::Value,
        _cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let mut updated_title: Option<String> = None;
        self.mutate_cloud_works(|rows| {
            let Some(work) = rows.iter_mut().find(|w| w.id == id) else {
                return false;
            };
            let prev_meta = work
                .metadata
                .clone()
                .or_else(|| work.migration.as_ref().and_then(|m| m.metadata()));
            let (title, meta) = apply_cloud_metadata_record(&work.title, prev_meta.as_ref(), record);
            work.title = title.clone();
            work.metadata = Some(meta);
            updated_title = Some(title);
            true
        })?;
        if let Some(title) = updated_title
            && let Some(page) = self.game_info.as_mut()
            && crate::model::cloud_work_id(&page.entry_id) == Some(id)
        {
            page.title = title;
        }
        Ok(())
    }

    pub(crate) fn clear_cloud_work_metadata(
        &mut self,
        id: Uuid,
        _cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.mutate_cloud_works(|rows| {
            let Some(work) = rows.iter_mut().find(|w| w.id == id) else {
                return false;
            };
            work.metadata = None;
            work.presentation = None;
            if work
                .art
                .as_ref()
                .is_some_and(|p| !p.to_string_lossy().contains("Custom Covers"))
            {
                work.art = None;
            }
            true
        })?;
        Ok(())
    }

    pub(crate) fn set_cloud_work_cover(
        &mut self,
        id: Uuid,
        source: &Path,
        _cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let dest_dir = data_root()
            .map_err(|e| e.to_string())?
            .join("Custom Covers");
        fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
        let ext = source
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric()))
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_else(|| "png".to_owned());
        let dest = dest_dir.join(format!("{id}.{ext}"));
        if source != dest {
            fs::copy(source, &dest).map_err(|e| e.to_string())?;
        }
        let mut old_custom: Option<PathBuf> = None;
        self.mutate_cloud_works(|rows| {
            let Some(work) = rows.iter_mut().find(|w| w.id == id) else {
                return false;
            };
            if let Some(prev) = work.art.as_ref()
                && prev != &dest
                && prev.to_string_lossy().contains("Custom Covers")
            {
                old_custom = Some(prev.clone());
            }
            work.art = Some(dest.clone());
            true
        })?;
        if let Some(prev) = old_custom {
            let _ = fs::remove_file(prev);
        }
        Ok(())
    }

    pub(crate) fn reset_cloud_work_cover(
        &mut self,
        id: Uuid,
        _cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let mut removed: Option<PathBuf> = None;
        self.mutate_cloud_works(|rows| {
            let Some(work) = rows.iter_mut().find(|w| w.id == id) else {
                return false;
            };
            let Some(prev) = work.art.as_ref() else {
                return false;
            };
            if !prev.to_string_lossy().contains("Custom Covers") {
                return false;
            }
            removed = work.art.take();
            true
        })?;
        if let Some(path) = removed {
            let _ = fs::remove_file(path);
        }
        Ok(())
    }
}

fn build_cloud_metadata_reply(work: &CloudWork, fallback_source: &str) -> serde_json::Value {
    let mut caps = serde_json::Map::new();
    for provider in crate::metadata_editor::PROVIDERS {
        caps.insert(
            provider.to_owned(),
            serde_json::json!({ "search": true, "refresh": false }),
        );
    }
    let meta = work
        .metadata
        .clone()
        .or_else(|| work.migration.as_ref().and_then(|m| m.metadata()));
    if let Some(saved_record) = meta
        .as_ref()
        .and_then(|m| m.extra.get("cloudEditorRecord"))
        .filter(|v| v.is_object() && v["defaultSource"].is_string())
    {
        return serde_json::json!({
            "record": saved_record,
            "capabilities": serde_json::Value::Object(caps),
        });
    }
    let mut record = serde_json::Map::new();
    let mut bindings = serde_json::Map::new();
    let mut snapshots = serde_json::Map::new();
    if let Some((src, src_id)) = provider_id(meta.as_ref()) {
        record.insert("defaultSource".into(), serde_json::json!(src));
        bindings.insert(src.into(), serde_json::json!(src_id));
        if let Some(m) = meta.as_ref() {
            if let Ok(snap) = serde_json::to_value(m) {
                snapshots.insert(src.into(), snap);
            }
            if let Some(series) = m.series.as_deref().filter(|s| !s.is_empty()) {
                record.insert("manualSeries".into(), serde_json::json!(series));
            }
            if let Some(sort) = m.sort_title.as_deref().filter(|s| !s.is_empty()) {
                record.insert("manualSortTitle".into(), serde_json::json!(sort));
            }
            if let Some(notes) = m.notes.as_deref().filter(|s| !s.is_empty()) {
                record.insert("manualNotes".into(), serde_json::json!(notes));
            }
        }
    } else {
        record.insert("defaultSource".into(), serde_json::json!(fallback_source));
        let title = meta
            .as_ref()
            .and_then(|m| m.title.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(work.title.as_str());
        if !title.is_empty() {
            record.insert("manualTitle".into(), serde_json::json!(title));
        }
        if let Some(m) = meta.as_ref() {
            if let Some(v) = m.original_title.as_deref().filter(|s| !s.is_empty()) {
                record.insert("manualOriginalTitle".into(), serde_json::json!(v));
            }
            if let Some(v) = m.developer.as_deref().filter(|s| !s.is_empty()) {
                record.insert("manualDeveloper".into(), serde_json::json!(v));
            }
            if let Some(v) = m.release_date.as_deref().filter(|s| !s.is_empty()) {
                record.insert("manualReleaseDate".into(), serde_json::json!(v));
            }
            if let Some(v) = m.alternate_titles.as_ref().filter(|v| !v.is_empty()) {
                record.insert("manualAlternateTitles".into(), serde_json::json!(v));
            }
            if let Some(v) = m.summary.as_deref().filter(|s| !s.is_empty()) {
                record.insert("manualSummary".into(), serde_json::json!(v));
            }
            if let Some(v) = m.series.as_deref().filter(|s| !s.is_empty()) {
                record.insert("manualSeries".into(), serde_json::json!(v));
            }
            if let Some(v) = m.sort_title.as_deref().filter(|s| !s.is_empty()) {
                record.insert("manualSortTitle".into(), serde_json::json!(v));
            }
            if let Some(v) = m.notes.as_deref().filter(|s| !s.is_empty()) {
                record.insert("manualNotes".into(), serde_json::json!(v));
            }
        }
    }
    record.insert("categorySources".into(), serde_json::json!({}));
    record.insert("bindings".into(), serde_json::Value::Object(bindings));
    record.insert("snapshots".into(), serde_json::Value::Object(snapshots));
    serde_json::json!({
        "record": serde_json::Value::Object(record),
        "capabilities": serde_json::Value::Object(caps),
    })
}

fn apply_cloud_metadata_record(
    fallback_title: &str,
    previous: Option<&MetadataDto>,
    record: &serde_json::Value,
) -> (String, MetadataDto) {
    let category_snapshot = |category: &str| -> Option<&serde_json::Value> {
        let source = record["categorySources"][category]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| record["defaultSource"].as_str().filter(|s| !s.is_empty()))?;
        record["snapshots"].get(source)
    };
    let resolve_str = |manual_field: &str, category: &str, snap_field: &str| -> Option<String> {
        if let Some(manual) = record.get(manual_field).and_then(|v| v.as_str()) {
            let trimmed = manual.trim();
            return (!trimmed.is_empty()).then(|| trimmed.to_owned());
        }
        category_snapshot(category)?
            .get(snap_field)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    };
    let resolve_manual_only = |manual_field: &str| -> Option<String> {
        record
            .get(manual_field)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    };
    let alternate_titles = if let Some(arr) = record
        .get("manualAlternateTitles")
        .and_then(|v| v.as_array())
    {
        let items: Vec<String> = arr
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        (!items.is_empty()).then_some(items)
    } else {
        category_snapshot("basic")
            .and_then(|s| s.get("alternateTitles"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect::<Vec<_>>()
            })
            .filter(|items| !items.is_empty())
    };
    let characters = category_snapshot("characters")
        .and_then(|s| s.get("characters"))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .or_else(|| previous.and_then(|m| m.characters.clone()));
    let title = resolve_str("manualTitle", "basic", "title")
        .unwrap_or_else(|| fallback_title.to_owned());
    let mut extra = previous.map(|m| m.extra.clone()).unwrap_or_default();
    extra.remove("source");
    extra.remove("sourceID");
    let default_src = record["defaultSource"].as_str().unwrap_or("");
    if let Some(bindings) = record["bindings"].as_object() {
        let bound = bindings
            .get(default_src)
            .and_then(|v| v.as_str())
            .map(|id| (default_src, id))
            .or_else(|| {
                bindings
                    .iter()
                    .find_map(|(k, v)| v.as_str().map(|id| (k.as_str(), id)))
            });
        if let Some((src, src_id)) = bound {
            extra.insert("source".into(), serde_json::json!(src));
            extra.insert("sourceID".into(), serde_json::json!(src_id));
        }
    }
    extra.insert("cloudEditorRecord".into(), record.clone());
    let meta = MetadataDto {
        title: Some(title.clone()),
        original_title: resolve_str("manualOriginalTitle", "basic", "originalTitle"),
        summary: resolve_str("manualSummary", "summary", "summary"),
        developer: resolve_str("manualDeveloper", "basic", "developer"),
        release_date: resolve_str("manualReleaseDate", "basic", "releaseDate"),
        alternate_titles,
        series: resolve_manual_only("manualSeries"),
        sort_title: resolve_manual_only("manualSortTitle"),
        notes: resolve_manual_only("manualNotes"),
        characters,
        provenance: previous.map(|m| m.provenance.clone()).unwrap_or_default(),
        extra,
    };
    (title, meta)
}

fn toggle(set: &mut BTreeSet<Key>, k: Key) {
    if !set.remove(&k) {
        set.insert(k);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, ArchiveSource, AtomicU64, BTreeSet, Binding, CloudWork, Digest,
        MetadataSearchGroupDto, Ordering, PreviewSheet, Provider, SearchMessage, Sha256, Uuid, archive,
        binding_store, cloud_id, cloud_work_key, data_root, fs, io, key, load_archive_shelf,
        test_app_window, toggle,
    };
    use crate::model::BottleVm;
    use archive::RemoteObject;

    #[test]
    fn legacy_shelf_keeps_stable_non_executable_identity() {
        let id = Uuid::new_v4();
        let row: CloudWork = serde_json::from_value(serde_json::json!({
            "id":id, "title":"Library item", "container":"/tmp/c", "registered":false
        }))
        .unwrap();
        let g = row.card(2);
        assert_eq!(g.bottle, 2);
        assert_eq!(cloud_id(&g), Some(id));
        assert!(g.executable.is_none() && g.game_directory().is_none());
        let mut selection = BTreeSet::new();
        toggle(&mut selection, key(&g));
        toggle(&mut selection, key(&row.card(4)));
        assert!(selection.is_empty());
    }

    #[gpui_kit::test]
    fn cloud_cover_opens_native_details_and_only_explicit_cta_opens_source(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let w = test_app_window(cx);
        w.update(cx, |app, _, cx| {
            let id = Uuid::new_v4();
            let work: CloudWork = serde_json::from_value(serde_json::json!({
                "id": id, "title": "Cloud-only fixture", "container": "/tmp/fixture-bottle",
                "registered": false
            }))
            .unwrap();
            app.cloud_library.replace(vec![work]);
            app.rebuild_entries();
            app.open_detail(0, cx);
            assert_eq!(app.detail, Some(0));
            assert!(app.detail_open && app.preview.sheet.is_none());
            assert_eq!(app.game(0).and_then(cloud_id), Some(id));
            assert!(!app.primary_action(0).enabled);
            app.perform_runtime_action(0, Some(crate::runtime::RuntimeAction::Launch), cx);
            assert!(app.runtime.entry(&format!("cloud:{id}")).is_none());
            assert!(app.preview.sheet.is_none());
            app.open_cloud_detail_source(id, cx);
            assert!(app.preview.sheet == Some(PreviewSheet::CloudArchive));
            assert!(app.choosing_source());
            app.preview_dismiss(cx);
            assert!(app.detail_open && app.preview.sheet.is_none());
            assert_eq!(
                app.detail
                    .and_then(|index| app.game(index))
                    .and_then(cloud_id),
                Some(id)
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn plain_native_catalogue_does_not_start_cloud_proof_io(cx: &mut gpui_kit::TestAppContext) {
        let window = test_app_window(cx);
        window.update(cx, |app, _, cx| {
            let container = "/ordinary-native-library";
            app.bottle_entries.insert(container.into(), vec![crate::model::Game {
                id: "folder:ordinary".into(),
                container: container.into(),
                is_folder: true,
                game_directory: Some("/ordinary-native-library/Game".into()),
                ..Default::default()
            }]);
            // A nonregistered work in the same bottle is not authority to
            // perform physical checks on ordinary native rows.
            let unrelated: CloudWork = serde_json::from_value(serde_json::json!({
                "id": Uuid::new_v4(), "title": "Uninstalled fixture", "container": container, "registered": false
            })).unwrap();
            app.cloud_library.replace(vec![unrelated]);
            assert!(!app.verify_cloud_display_catalogue(container, cx));
            let before = app.cloud_library.catalogue_proof_epoch[container];
            assert!(!app.verify_cloud_display_catalogue(container, cx));
            assert_eq!(app.cloud_library.catalogue_proof_epoch[container], before + 1);
        }).unwrap();
    }

    #[gpui_kit::test]
    fn exact_cloud_handoff_retains_the_detail_and_does_not_merge_same_title_rows(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let window = test_app_window(cx);
        let id = Uuid::new_v4();
        let data = data_root().unwrap();
        let fixture = data.join(format!("cloud-presentation-{id}"));
        let bottle = fixture.join("bottle");
        let library = fixture.join("library");
        let input = fixture.join("input");
        for path in [&bottle, &library, &input] { fs::create_dir_all(path).unwrap(); }
        fs::write(input.join("Game.exe"), b"MZsynthetic original").unwrap();
        let committed = maltoria_saves::archive_install::prepare_directory(
            &input, &library, &std::sync::atomic::AtomicBool::new(false),
        ).unwrap().commit("Same Title", std::path::Path::new("Game.exe")).unwrap();
        let directory = committed.directory().to_owned();
        let container = bottle.to_str().unwrap().to_owned();
        let art = fixture.join("approved-cover.png");
        fs::write(&art, b"synthetic artwork path").unwrap();
        let key = "folder:exact-ack";
        let owner = committed.completed_ownership(
            id, &bottle, archive::container_identity(&bottle).unwrap(), key.into(),
        ).unwrap();
        archive::ownership::record(&data, &owner).unwrap();
        committed.finish_registration().unwrap();
        window.update(cx, |app, _, cx| {
            let mut work: CloudWork = serde_json::from_value(serde_json::json!({
                "id": id, "title": "Same Title", "container": container, "registered": false,
                "art": art,
                "metadata": {"source":"steam","sourceID":"123","summary":"Original Work synopsis"}
            })).unwrap();
            let item = |id: &str| crate::model::Game {
                id: id.into(), identity: format!("native:{id}"),
                title: "Same Title".into(), container: container.clone(),
                is_folder: true, game_directory: Some(directory.clone()),
                ..Default::default()
            };
            app.bottles = vec![BottleVm { path: container.clone(), name: "Fixture".into(), available: true }];
            app.bottle_entries.insert(container.clone(), vec![item("folder:unrelated")]);
            app.cloud_library.replace(vec![work.clone()]);
            app.rebuild_entries();
            app.open_detail(app.cloud_detail_target(id).unwrap(), cx);

            // Helper ACK alone keeps a non-launchable placeholder. It cannot
            // project onto a same-path native row before the receipt is checked.
            app.cloud_library.pending_display.insert(id, (container.clone(), key.into()));
            work.registered = true;
            work.directory = Some(directory.clone());
            app.cloud_library.replace(vec![work]);
            app.rebuild_entries();
            let pending = app.detail.and_then(|i| app.game(i)).unwrap();
            assert_eq!(cloud_id(pending), Some(id));
            assert!(!app.primary_action(app.detail.unwrap()).enabled);

            app.bottle_entries.get_mut(&container).unwrap().push(item(key));
            assert!(app.verify_cloud_display_catalogue(&container, cx));
            app.rebuild_entries();
            assert!(app.cloud_library.display_links.work(&container, key).is_none());
            assert_eq!(app.entries.len(), 2);
            assert!(app.entries.iter().all(|row| row.id != key));
            let pending = app.detail.and_then(|i| app.game(i)).unwrap();
            assert_eq!(pending.art.as_ref(), Some(&art));
            assert!(!app.primary_action(app.detail.unwrap()).enabled);
        }).unwrap();
        crate::saves::await_save_worker(cx, window, |app| {
            app.cloud_library.display_links.work(&container, key) != Some(id)
        });
        window.update(cx, |app, _, _| {
            let attached = app.detail.and_then(|i| app.game(i)).unwrap();
            assert!(app.detail_open);
            assert_eq!(attached.id, key);
            assert_eq!(attached.identity, format!("native:{key}"));
            assert_eq!(attached.description.as_deref(), Some("Original Work synopsis"));
            assert_eq!(app.entries.len(), 2);
            assert!(app.entries.iter().find(|game| game.id == "folder:unrelated").unwrap().description.is_none());
        }).unwrap();

        // Replace only files in the synthetic fixture. The native key and
        // title stay unchanged, but the physical install is now different.
        fs::rename(&directory, library.join("Original held aside")).unwrap();
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("Game.exe"), b"MZsynthetic replacement").unwrap();
        assert!(archive::ownership::live_display_work(&data, &container, key, &directory).ok().flatten().is_none());
        window.update(cx, |app, _, cx| {
            assert!(app.verify_cloud_display_catalogue(&container, cx));
            app.rebuild_entries();
            assert!(app.entries.iter().all(|row| row.id != key));
            let pending = app.cloud_detail_target(id).unwrap();
            assert_eq!(app.game(pending).unwrap().art.as_ref(), Some(&art));
            assert!(!app.primary_action(pending).enabled);
        }).unwrap();
        crate::saves::await_save_worker(cx, window, |app| app.cloud_library.pending_display.contains_key(&id));
        window.update(cx, |app, _, cx| {
            assert!(app.cloud_detail_target(id).is_none());
            assert!(app.entries.iter().all(|game| game.description.is_none()));
            // Ordinary same-title/no-art cards are deduplicated in the grid.
            // Editing exposes the retained native entry with no old Work data.
            assert!(app.entries.iter().all(|row| row.id != key));
            app.toggle_library_edit(cx);
            let replacement = app.entries.iter().find(|row| row.id == key).unwrap();
            assert!(replacement.art.is_none());
            assert!(replacement.description.is_none());
            assert!(app.cloud_library.installed_work(replacement).is_none());
        }).unwrap();
    }

    struct Source(Vec<u8>, AtomicU64);
    impl ArchiveSource for Source {
        fn refresh(&self, object: &RemoteObject) -> io::Result<RemoteObject> {
            Ok(object.clone())
        }
        fn read_range(&self, _: &RemoteObject, range: std::ops::Range<u64>) -> io::Result<Vec<u8>> {
            self.1.fetch_add(1, Ordering::SeqCst);
            Ok(self.0[range.start as usize..range.end as usize].to_vec())
        }
    }
    #[gpui_kit::test]
    fn cloud_search_download_navigation_and_unlink(cx: &mut gpui_kit::TestAppContext) {
        cx.executor().allow_parking();
        let root = data_root().unwrap();
        let w = test_app_window(cx);
        let container = root.join(format!("library-navigation-{}", Uuid::new_v4()))
            .to_string_lossy().into_owned();
        fs::create_dir(&container).unwrap();
        w.update(cx, |app, window, cx| {
            app.bottles = vec![BottleVm {
                path: container.clone(),
                name: "Test".into(),
                available: true,
            }];
            app.open_archive_shelf(window, cx);
            let form = app.cloud_archive_shelf.as_mut().unwrap();
            let generation = form.search.generation;
            form.search.selected_source = Some("steam".into());
            form.title
                .update(cx, |state, cx| state.set_value("Cloud sample", window, cx));
            let request = form
                .search
                .submit(&container, "Cloud sample", "steam")
                .unwrap();
            app.cloud_search_reply(
                &container,
                generation,
                request.wrapping_sub(1),
                Err(()),
                cx,
            );
            {
                let search = &app.cloud_archive_shelf.as_ref().unwrap().search;
                assert!(search.pending.is_some() && search.message.is_none());
            }
            app.cloud_search_reply(&container, generation, request, Err(()), cx);
            let form = app.cloud_archive_shelf.as_mut().unwrap();
            assert_eq!(form.search.message, Some(SearchMessage::Failed));
            {
                let _locale = crate::i18n::LocaleGuard::new(crate::i18n::Locale::ZhHans);
                assert_eq!(SearchMessage::Failed.label(), "元数据搜索失败");
            }
            let retry = form.search.submit(&container, "Cloud sample", "steam").unwrap();
            app.cloud_search_reply(&container, generation, request, Err(()), cx);
            {
                let search = &app.cloud_archive_shelf.as_ref().unwrap().search;
                assert!(search.pending.is_some() && search.message.is_none());
            }
            app.cloud_search_reply(
                &container,
                generation,
                retry,
                Ok(vec![MetadataSearchGroupDto {
                    source: "vndb".into(),
                    error: None,
                    games: Vec::new(),
                }]),
                cx,
            );
            let search = &mut app.cloud_archive_shelf.as_mut().unwrap().search;
            assert!(search.pending.is_none() && search.hits.is_empty());
            assert_eq!(search.message, Some(SearchMessage::Failed));
            let retry = search.submit(&container, "Cloud sample", "steam").unwrap();
            app.cloud_search_reply(&container,generation,retry,Ok(vec![MetadataSearchGroupDto{
                source:"steam".into(),error:None,games:vec![serde_json::json!({
                    "source":"steam","sourceID":"987","title":"Cloud sample","developer":"Studio"
                })]
            }]), cx);
            app.create_archive_work(Some(0), cx);
            assert_eq!(app.entries.len(), 1);
            assert_eq!(app.entries[0].metadata_sources["steam"], "987");
            assert_eq!(app.entries[0].studio.as_deref(), Some("Studio"));
            assert!(app.choosing_source());
        })
        .unwrap();
        crate::saves::await_save_worker(cx, w, |a| a.cloud_archive_view.as_ref().unwrap().busy());
        let source = Arc::new(Source(b"PK\x03\x04synthetic".to_vec(), AtomicU64::new(0)));
        let binding = Binding::new(vec![RemoteObject {
            provider: Provider::GoogleDrive,
            account: "test".into(),
            drive: "test".into(),
            item: "sample".into(),
            revision: "one".into(),
            name: "test.zip".into(),
            length: source.0.len() as u64,
            sha256: Some(format!("{:x}", Sha256::digest(&source.0))),
            quick_xor: None,
            parent_key: None,
        }])
        .unwrap();
        let id = load_archive_shelf().unwrap()[0].id;
        w.update(cx, |app, _, cx| {
            app.cloud_archive_view.as_mut().unwrap().install_root = None;
            app.archive_save_binding(binding.clone(), source.clone());
            app.preview_back(cx);
            app.open_cloud_archive(0, cx);
            assert!(
                app.cloud_archive_view
                    .as_ref()
                    .unwrap()
                    .active_source
                    .is_some()
            );
            app.fetch_selected_archive(source.clone(), cx);
            let view = app.cloud_archive_view.as_ref().unwrap();
            let instance = view.id;
            let cancel = app.archive_test_cancel_flag(view.worker.unwrap()).unwrap();
            app.preview_back(cx);
            assert!(app.preview.sheet == Some(PreviewSheet::CloudArchiveShelf));
            app.preview_dismiss(cx);
            app.rebuild_entries();
            app.open_cloud_archive(0, cx);
            assert_eq!(app.cloud_archive_view.as_ref().unwrap().id, instance);
            app.preview_dismiss(cx);
            assert!(!cancel.load(Ordering::Relaxed));
            assert!(app.archive_download_widget(212., 320., 780., cx).is_none());
            assert!(app.archive_download_indicator(false, cx).is_some());
            app.toggle_archive_download_details(cx);
            assert!(app.archive_download_widget(212., 320., 780., cx).is_some());
            app.set_sidebar(crate::state::SidebarMode::Hidden, cx);
            assert!(app.archive_download_widget(12., 320., 780., cx).is_none());
        })
        .unwrap();
        crate::saves::await_save_worker(cx, w, |app| app.downloading_archive());
        let file = w.update(cx, |app, _, cx| {
            assert_eq!(source.1.load(Ordering::SeqCst), 1);
            let file = app
                .cloud_archive_view
                .as_ref()
                .unwrap()
                .batch
                .as_ref()
                .unwrap()
                .files()[0]
                .clone();
            app.open_cloud_archive(0, cx);
            assert!(
                app.cloud_archive_view
                    .as_ref()
                    .unwrap()
                    .active_source
                    .is_some()
            );
            app.unlink_source(cx);
            let stale = app.cloud_archive_view.as_ref().unwrap().unlink_prompt.unwrap().0;
            app.answer_unlink(stale, false, cx);
            app.unlink_source(cx);
            app.answer_unlink(stale, true, cx);
            assert_eq!(fs::read(&file).unwrap(), source.0);
            assert!(binding_store().unwrap().load(&cloud_work_key(id)).unwrap().is_some());
            let current = app.cloud_archive_view.as_ref().unwrap().unlink_prompt.unwrap().0;
            app.answer_unlink(current, true, cx);
            assert!(!app.dismiss_archive_view());
            file
        }).unwrap();
        crate::saves::await_save_worker(cx, w, |app| {
            app.cloud_archive_view.as_ref().is_some_and(|v| v.unlink_running)
        });
        w.update(cx, |app, window, cx| {
            assert!(!file.exists());
            assert!(
                binding_store()
                    .unwrap()
                    .load(&cloud_work_key(id))
                    .unwrap()
                    .is_none()
            );
            assert_eq!(app.entries.len(), 1);
            app.preview_dismiss(cx);
            app.open_archive_shelf(window, cx);
            app.show_migration_controls();
            app.review_shelf_unlink(id, cx);
            assert!(app.preview.sheet == Some(PreviewSheet::CloudRemove));
            assert!(load_archive_shelf().unwrap().iter().any(|row| row.id == id));
            app.preview_back(cx);
            assert!(app.preview.sheet == Some(PreviewSheet::CloudArchiveShelf));
            assert!(load_archive_shelf().unwrap().iter().any(|row| row.id == id));
            // A second approval while an active owner has the lease cannot
            // drop the record or dismiss the confirmation.
            let lease = crate::cloud_archive::queue::Lease::acquire(
                &data_root().unwrap(), &cloud_work_key(id),
            ).unwrap();
            app.review_shelf_unlink(id, cx);
            let dialog = app.cloud_library.remove_prompt.as_ref().unwrap().id;
            app.keep_cloud_removal_files(dialog, cx);
            assert!(app.preview.sheet == Some(PreviewSheet::CloudRemove));
            assert!(load_archive_shelf().unwrap().iter().any(|row| row.id == id));
            assert!(!file.exists());
            drop(lease);
            app.preview_back(cx);
            app.preview_dismiss(cx);
            app.mode = 1;
            app.cover_width = 210.;
            app.toggle_library_edit(cx);
            assert_eq!(app.mode, 0);
            app.open_detail(0, cx);
            assert!(app.cloud_library.selected(&app.entries[0]));
            app.remove_cards(app.cloud_library.selected.clone(), cx);
            assert!(app.preview.sheet == Some(PreviewSheet::CloudRemove));
            assert_eq!(app.entries.len(), 1); // no removal until explicit confirmation
            app.preview_back(cx);
            app.toggle_library_edit(cx);
            assert_eq!((app.mode, app.cover_width), (1, 210.));
            app.open_archive_shelf(window, cx);
            app.show_migration_controls();
            app.review_shelf_unlink(id, cx);
            let dialog = app.cloud_library.remove_prompt.as_ref().unwrap().id;
            app.keep_cloud_removal_files(dialog, cx);
            assert!(app.preview.sheet == Some(PreviewSheet::CloudArchiveShelf));
            assert!(app.entries.is_empty() && load_archive_shelf().unwrap().is_empty());
            assert!(!file.exists());
        })
        .unwrap();
        // Other GPUI fixtures still have queue records and workers under the
        // process-private root. Only this fixture's empty bottle belongs here.
        fs::remove_dir(&container).unwrap();
    }

    #[test]
    fn cloud_work_card_reflects_hidden_tags_and_custom_cover() {
        let id = Uuid::new_v4();
        let temp_dir = std::env::temp_dir().join(format!("maltoria-cloud-cover-{id}"));
        let custom_dir = temp_dir.join("Custom Covers");
        fs::create_dir_all(&custom_dir).unwrap();
        let custom_cover = custom_dir.join(format!("{id}.png"));
        fs::write(&custom_cover, b"png").unwrap();

        let work = CloudWork {
            id,
            title: "Sample Cloud Game".into(),
            container: "/tmp/bottle-a".into(),
            registered: false,
            metadata: None,
            art: Some(custom_cover.clone()),
            presentation: None,
            directory: None,
            migration: None,
            hidden: true,
            tags: vec!["Favorite".into(), "Backlog".into()],
        };
        let card = work.card(1);
        assert!(card.hidden);
        assert_eq!(card.tags, vec!["Favorite", "Backlog"]);
        assert_eq!(card.art.as_deref(), Some(custom_cover.as_path()));

        let json = serde_json::to_string(&work).unwrap();
        let decoded: CloudWork = serde_json::from_str(&json).unwrap();
        assert!(decoded.hidden);
        assert_eq!(decoded.tags, vec!["Favorite", "Backlog"]);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn cloud_metadata_record_round_trips_manual_and_bound_fields() {
        let id = Uuid::new_v4();
        let work = CloudWork {
            id,
            title: "Sample Cloud Game".into(),
            container: "/tmp/bottle-a".into(),
            registered: false,
            metadata: None,
            art: None,
            presentation: None,
            directory: None,
            migration: None,
            hidden: false,
            tags: Vec::new(),
        };
        let reply = super::build_cloud_metadata_reply(&work, "vndb");
        assert_eq!(reply["record"]["defaultSource"], "vndb");
        assert_eq!(reply["record"]["manualTitle"], "Sample Cloud Game");
        assert_eq!(reply["capabilities"]["vndb"]["search"], true);
        assert_eq!(reply["capabilities"]["vndb"]["refresh"], false);

        let record = serde_json::json!({
            "defaultSource": "vndb",
            "categorySources": {},
            "bindings": { "vndb": "v12345" },
            "snapshots": {
                "vndb": {
                    "source": "vndb",
                    "sourceID": "v12345",
                    "title": "Sample Cloud Game",
                    "developer": "Sample Studio",
                    "releaseDate": "2024-01-01",
                    "summary": "Scraped summary text."
                }
            },
            "manualSeries": "Sample Series",
            "manualSortTitle": "Sample Sort",
            "manualNotes": "Personal note"
        });
        let (title, meta) = super::apply_cloud_metadata_record(&work.title, None, &record);
        assert_eq!(title, "Sample Cloud Game");
        assert_eq!(meta.developer.as_deref(), Some("Sample Studio"));
        assert_eq!(meta.release_date.as_deref(), Some("2024-01-01"));
        assert_eq!(meta.summary.as_deref(), Some("Scraped summary text."));
        assert_eq!(meta.series.as_deref(), Some("Sample Series"));
        assert_eq!(meta.sort_title.as_deref(), Some("Sample Sort"));
        assert_eq!(meta.notes.as_deref(), Some("Personal note"));
        assert_eq!(super::provider_id(Some(&meta)), Some(("vndb", "v12345")));

        let updated = CloudWork {
            metadata: Some(meta),
            ..work
        };
        let reloaded = super::build_cloud_metadata_reply(&updated, "vndb");
        assert_eq!(reloaded["record"], record);
    }
}
