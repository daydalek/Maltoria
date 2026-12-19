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
    works: Vec<CloudWork>,
    previous: Option<(usize, f32)>,
    selected: BTreeSet<Key>,
    blocked: BTreeSet<Key>,
    pub(super) remove_pending: Option<Uuid>,
    pub(super) remove_hints: BTreeSet<Key>,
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
    pub(super) download_return_focus: Option<FocusHandle>,
    #[cfg(all(test, feature = "visual-test", target_os = "linux"))]
    pub(super) capture_transfers: Option<(String, bool, bool)>,
    pub(super) saved_tasks: Vec<Job>,
    pub(super) startup_queue: VecDeque<Job>,
    pub(super) startup_enabled: bool,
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
    pub(super) fn work(&self, id: Uuid) -> Option<&CloudWork> {
        self.works.iter().find(|w| w.id == id)
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn search_waits_for_old_request_but_discards_it_after_switching_sources() {
    let mut search = Search {
        generation: 11,
        ..Default::default()
    };
    let sources = vec!["bangumi".into(), "steam".into()];
    assert_eq!(search.source(&sources), Some("bangumi"));
    let old = search.submit("Bottle", "title", "bangumi").unwrap();
    search.selected_source = Some("steam".into());
    search.invalidate();
    assert!(search.submit("Bottle", "title", "steam").is_none());
    assert_eq!(
        search.finish("Bottle", 10, old, "title", Some("bangumi")),
        None
    );
    assert!(search.pending.is_some());
    assert_eq!(
        search.finish("Bottle", 11, old, "title", Some("steam")),
        None
    );
    let new = search.submit("Bottle", "title", "steam").unwrap();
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
            original_title: m.and_then(|m| m.original_title.clone()),
            studio: m.and_then(|m| m.developer.clone()),
            description: m.and_then(|m| m.summary.clone()),
            release: m.and_then(|m| m.release_date.clone()),
            alternate_titles: m
                .and_then(|m| m.alternate_titles.clone())
                .unwrap_or_default(),
            art: self.art.clone(),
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
    pub(super) message: Option<String>,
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
        if let Some(current) = self.pending.as_mut() {
            current.invalidated = true;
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
    pub(crate) fn append_cloud_cards(&mut self) {
        for work in self.cloud_library.works.iter().filter(|w| !w.registered) {
            let slot = self
                .bottles
                .iter()
                .position(|b| b.path == work.container)
                .map_or(0, |n| n + 1);
            self.entries.push(work.card(slot));
        }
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
        if let Some(work) = self.cloud_library.work(id) {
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
        if let Some(index) = self
            .games()
            .iter()
            .position(|game| cloud_id(game) == Some(id))
        {
            return Some(index);
        }
        let work = self.cloud_library.work(id).filter(|work| work.registered)?;
        let directory = work.directory.as_deref()?;
        self.games().iter().position(|game| {
            cloud_id(game).is_none()
                && !game.is_launcher
                && game.container == work.container
                && game.game_directory().as_deref() == Some(directory)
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
        let Some(row) = self.cloud_library.work(work) else {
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
        self.download_registry.is_active() || self.cloud_archive_view
            .as_ref()
            .is_some_and(|v| v.tracking && v.busy())
    }
    pub(super) fn unlink_source(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| {
            !v.busy()
                && v.prepared.is_none()
                && v.committed.is_none()
                && v.recovered.is_empty()
                && !v.published_or_unknown()
        }) else {
            return;
        };
        let Ok(lease) = v.journal_lease() else {
            v.result = Some(Notice::Failed);
            cx.notify();
            return;
        };
        if data_root().and_then(|p| lease.cancel_pending(&p)).is_err() {
            v.result = Some(Notice::Failed);
            cx.notify();
            return;
        }
        if binding_store()
            .and_then(|store| store.unlink(&v.key))
            .is_err()
        {
            v.result = Some(Notice::Failed);
            cx.notify();
            return;
        }
        if let Some(id) = v.cloud_work.filter(|_| v.migration.is_some()) {
            let Ok(rows) = update_shelf(|works| {
                let link = works
                    .iter_mut()
                    .find(|w| w.id == id)
                    .and_then(|w| w.migration.as_mut())
                    .ok_or(io::ErrorKind::NotFound)?;
                link.unlink();
                Ok(())
            }) else {
                v.result = Some(Notice::Failed);
                cx.notify();
                return;
            };
            if let Some(form) = self.cloud_archive_shelf.as_mut() {
                form.works = rows.clone();
            }
            self.cloud_library.works = rows;
            v.migration.as_mut().unwrap().unlink();
        }
        v.durable = None;
        v.recovered_download = false;
        v.active_client = None;
        v.active_source = None;
        v.binding = None;
        v.tracking = false;
        v.batch = None;
        v.one = None;
        v.result = None;
        v.opening.clear();
        self.refresh_saved_downloads(cx);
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
        cx.notify();
    }
    pub(crate) fn cloud_search_reply(
        &mut self,
        container: &str,
        generation: u64,
        request: u64,
        result: Result<Vec<MetadataSearchGroupDto>, String>,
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
        match result {
            Err(reason) => search.message = Some(reason),
            Ok(groups) => {
                if form.container.as_deref() != Some(container)
                    || groups.iter().any(|group| group.source != source)
                {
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
                    search.message = Some(
                        if failed {
                            s().cloud_archive.failed
                        } else {
                            s().cloud_library.empty
                        }
                        .into(),
                    );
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
                button.primary()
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
                            .primary()
                            .label(s().common.search)
                            .disabled(disabled)
                            .on_click(cx.listener(move |this, _, _, cx| this.search_cloud(cx))),
                    ),
            )
            .child(buttons);
        if busy {
            body = body.child(Spinner::new());
        }
        if let Some(message) = &search.message {
            body = body.child(muted(message.clone()));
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
                    .danger()
                    .disabled(count == 0)
                    .label(format!("{}  ·  {}", s().common.delete, count))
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
        for game in self.games().iter().filter(|g| keys.contains(&key(g))) {
            if let Some(id) = cloud_id(game) {
                cloud.insert(id);
            } else if let Some(path) = game.game_directory().filter(|p| p.is_absolute()) {
                paths.insert((game.container.clone(), path.to_string_lossy().into_owned()));
            } else {
                self.show_notice(s().cloud_archive.failed, cx);
                return false;
            }
        }
        if !cloud.is_empty() && !self.unlink_works(cloud, cx) {
            return false;
        }
        self.write_exclusions(paths, true, cx);
        self.cloud_library.selected.retain(|k| !keys.contains(k));
        cx.notify();
        true
    }
    pub(super) fn unlink_works(&mut self, ids: BTreeSet<Uuid>, cx: &mut Context<Self>) -> bool {
        if self.cloud_library.removal.get().is_some_and(|intent| {
            intent.stage == super::removal::RemovalStage::Running && ids.contains(&intent.target.work)
        }) || self.cloud_library.removal_recoveries.iter().any(|pending| ids.contains(&pending.work)) {
            self.show_notice(s().cloud_library.busy, cx);
            return false;
        }
        if let Some(view) = self
            .cloud_archive_view
            .as_ref()
            .filter(|v| v.cloud_work.is_some_and(|id| ids.contains(&id)))
        {
            if view.busy()
                || view.cleanup_choice
                || view.committed.is_some()
                || !view.recovered.is_empty()
                || view.published_or_unknown()
            {
                self.show_notice(s().cloud_library.busy, cx);
                return false;
            }
            self.cloud_archive_view = None;
        }
        let leases = data_root().and_then(|r| {
            ids.iter()
                .map(|id| queue::Lease::acquire(&r, &cloud_work_key(*id)))
                .collect::<io::Result<Vec<_>>>()
        });
        let Ok(leases) = leases else {
            self.show_notice(s().cloud_library.busy, cx);
            return false;
        };
        if data_root()
            .and_then(|r| leases.iter().try_for_each(|l| l.cancel_pending(&r)))
            .is_err()
        {
            self.show_notice(s().cloud_archive.registration_pending, cx);
            return false;
        }
        let result = update_shelf(|rows| {
            rows.retain(|w| !ids.contains(&w.id));
            Ok(())
        });
        let Ok(rows) = result else {
            self.show_notice(s().cloud_archive.failed, cx);
            return false;
        };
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
        MetadataSearchGroupDto, Ordering, PreviewSheet, Provider, Sha256, Uuid, WhiskyApp, archive,
        binding_store, cloud_id, cloud_work_key, data_root, fs, io, key, load_archive_shelf,
        toggle,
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
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app)
        });
        let (_tx, rx) = smol::channel::unbounded();
        let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
        let w =
            cx.add_window(|window, cx| WhiskyApp::new_with_bridge(window, cx, bridge, rx, false));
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
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app)
        });
        let (_tx, rx) = smol::channel::unbounded();
        let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
        let w =
            cx.add_window(|window, cx| WhiskyApp::new_with_bridge(window, cx, bridge, rx, false));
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
                Err("stale".into()),
                cx,
            );
            assert!(
                app.cloud_archive_shelf
                    .as_ref()
                    .unwrap()
                    .search
                    .pending
                    .is_some()
            );
            app.cloud_search_reply(&container,generation,request,Ok(vec![MetadataSearchGroupDto{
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
        w.update(cx, |app, _, cx| {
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
            assert!(
                binding_store()
                    .unwrap()
                    .load(&cloud_work_key(id))
                    .unwrap()
                    .is_none()
            );
            assert_eq!(app.entries.len(), 1);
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
            let prompt = app.cloud_library.remove_prompt.as_ref().unwrap().id;
            app.keep_cloud_removal_files(prompt, cx);
            app.toggle_library_edit(cx);
            assert_eq!((app.mode, app.cover_width), (1, 210.));
            assert!(app.entries.is_empty() && load_archive_shelf().unwrap().is_empty());
            assert_eq!(fs::read(file).unwrap(), source.0);
        })
        .unwrap();
        // Other GPUI fixtures still have queue records and workers under the
        // process-private root. Only this fixture's empty bottle belongs here.
        fs::remove_dir(&container).unwrap();
    }
}
