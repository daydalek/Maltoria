//! The save catalog outlives the visible library, and imported snapshots may
//! have no installation at all. Never derive the inventory from visible cards.
use crate::{
    controls::{
        SegmentedStyle, TypeExt, col, divider_line, filter_chip, icon, muted, pill_badge, row,
        section_card, segmented_item, segmented_track,
    },
    i18n::s,
    state::WhiskyApp,
    theme,
};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
    spinner::Spinner,
};
use gpui_kit::{prelude::*, *};
use maltoria_saves::{
    GameIdentity, Progress, Repository, Stage, Trigger,
    batch::{self, Batch, Options, Reason, Status, Target},
    identity::Registry,
    retention::{self, Mark, Policy, Review},
};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone)]
struct SetRow {
    target: Target,
    container: Option<PathBuf>,
    entry: Option<String>,
    paths: Vec<String>,
    latest: Option<String>,
}
#[derive(Clone)]
struct Version {
    id: String,
    set: String,
    title: String,
    date: i64,
}
#[derive(Default)]
struct Inventory {
    sets: BTreeMap<String, SetRow>,
    versions: Vec<Version>,
    batches: Vec<Batch>,
    marks: BTreeMap<String, Mark>,
    free: u64,
    damaged: usize,
}
fn inventory(repo: &Repository) -> io::Result<Inventory> {
    let registry = Registry::read(repo.root())?;
    let mut out = Inventory {
        batches: batch::list(repo)?,
        marks: retention::annotations(repo)?,
        free: batch::available_bytes(repo.root())?,
        ..Default::default()
    };
    for install in registry.installations {
        for set in &install.sets {
            if set.locations.is_empty() {
                continue;
            }
            let container = install.key.as_ref().map(|k| PathBuf::from(&k.container));
            let sources = match &container {
                None => Err(Reason::Unbound),
                Some(p) if !p.is_dir() => Err(Reason::Offline),
                _ => set
                    .sources_for_app(install.work.launch_steam_app_id.as_deref())
                    .map_err(|_| Reason::Missing),
            };
            let paths = set
                .locations
                .iter()
                .filter_map(|l| l.physical.as_ref())
                .map(|p| p.display().to_string())
                .collect();
            out.sets.insert(
                set.id.clone(),
                SetRow {
                    target: Target {
                        game: install.game(set),
                        sources,
                    },
                    paths,
                    entry: install.key.as_ref().map(|k| k.entry.clone()),
                    container,
                    latest: None,
                },
            );
        }
    }
    for snap in repo.list_snapshots()?.into_iter().rev() {
        let row = out
            .sets
            .entry(snap.game.set_id.clone())
            .or_insert_with(|| SetRow {
                target: Target {
                    game: snap.game.clone(),
                    sources: Err(Reason::Unbound),
                },
                container: None,
                entry: None,
                paths: vec![],
                latest: None,
            });
        if row.latest.is_none() && snap.trigger != Trigger::Safety {
            row.latest = Some(snap.id.clone());
        }
        out.versions.push(Version {
            id: snap.id,
            set: snap.game.set_id,
            title: snap.game.title,
            date: snap.created_ms,
        });
    }
    Ok(out)
}
#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Library,
    History,
    Clean,
    Packs,
    Restore,
    Remote,
}

#[derive(Default)]
pub(crate) struct GlobalSaves {
    #[cfg(test)]
    fixture_repository: Option<PathBuf>,
    data: Inventory,
    checked: HashSet<String>,
    refresh_pending: bool,
    last_warnings: Option<(String, BTreeMap<String, batch::WarningReview>)>,
    tab: Tab,
    pub(super) migration_versions: Option<(String, std::collections::BTreeSet<String>)>,
    selected_version: Option<String>,
    pub(crate) selected_batch: Option<Batch>,
    busy: bool,
    cancel: Option<Arc<AtomicBool>>,
    progress: Arc<Mutex<Option<(usize, usize, Progress)>>>,
    error: Option<String>,
    review: Option<Review>,
    keep_automatic: Option<usize>,
    audit: Option<maltoria_saves::Inventory>,
    filter: String,
    filter_input: Option<Entity<InputState>>,
    note_input: Option<Entity<InputState>>,
    page: usize,
    batch_page: usize,
    item_page: usize,
    version_page: usize,
}
#[derive(Clone, Copy)]
enum Pager {
    Main,
    Batches,
    Items,
    Versions,
}
impl GlobalSaves {
    fn pager(&self, section: Pager, count: usize) -> usize {
        (match section {
            Pager::Main => self.page,
            Pager::Batches => self.batch_page,
            Pager::Items => self.item_page,
            Pager::Versions => self.version_page,
        })
        .min(count.saturating_sub(1) / 50)
    }
    fn set_pager(&mut self, section: Pager, page: usize) {
        match section {
            Pager::Main => self.page = page,
            Pager::Batches => self.batch_page = page,
            Pager::Items => self.item_page = page,
            Pager::Versions => self.version_page = page,
        }
    }
    #[cfg(test)]
    pub(super) fn use_fixture(&mut self, root: PathBuf) {
        self.fixture_repository = Some(root);
    }
    #[cfg(test)]
    pub(super) fn refreshing(&self) -> bool {
        self.busy
    }
    pub(super) fn remote_for_migration(
        &mut self,
        title: String,
        ids: std::collections::BTreeSet<String>,
    ) {
        self.tab = Tab::Remote;
        self.migration_versions = Some((title, ids));
    }
    pub(crate) fn remote_tab_active(&self) -> bool {
        self.tab == Tab::Remote
    }
    pub(crate) fn set_count(&self) -> usize {
        self.data.sets.len()
    }
    pub(crate) fn missing_selected(&self) -> Vec<String> {
        if self.selected_version.is_some() {
            return vec![];
        }
        if let Some(b) = &self.selected_batch {
            return b
                .items
                .iter()
                .filter(|i| i.snapshot_id.is_none())
                .map(|i| i.game.title.clone())
                .collect();
        }
        self.data
            .sets
            .iter()
            .filter(|(k, row)| self.checked.contains(*k) && row.latest.is_none())
            .map(|(_, r)| r.target.game.title.clone())
            .collect()
    }
    pub(crate) fn checked_sets(&self) -> Vec<String> {
        self.checked.iter().cloned().collect()
    }
    pub(crate) fn selected_snapshots(&self) -> Vec<String> {
        if let Some(id) = &self.selected_version {
            return vec![id.clone()];
        }
        if let Some(b) = &self.selected_batch {
            return b
                .items
                .iter()
                .filter_map(|i| i.snapshot_id.clone())
                .collect();
        }
        self.data
            .sets
            .iter()
            .filter(|(k, _)| self.checked.contains(*k))
            .filter_map(|(_, row)| row.latest.clone())
            .collect()
    }
}
enum ResultPage {
    Data(Inventory),
    Completed(Inventory, Batch, BTreeMap<String, batch::WarningReview>),
    Reviewed(Review),
    Audited(maltoria_saves::Inventory),
}
fn date(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|v| {
            v.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| s().common.unknown.into())
}
fn bytes(n: u64) -> String {
    crate::translation::format_bytes_human(n)
}
fn reason(r: &Reason) -> &'static str {
    let t = &s().global_saves;
    match r {
        Reason::Unbound => t.unbound,
        Reason::Offline => t.offline,
        Reason::Running => s().saves.running,
        Reason::Unknown => t.unverified,
        Reason::Missing => t.missing,
        Reason::Large | Reason::Growth => t.warning,
        Reason::LowSpace => t.low_space,
        Reason::Unsafe => s().saves.too_large,
        Reason::ReadError => s().common.error,
        Reason::EmptyLocation => s().saves.empty,
    }
}
fn status(s0: &Status) -> &'static str {
    match s0 {
        Status::Captured => s().saves.created,
        Status::Unchanged => s().saves.current,
        Status::Previous => s().global_saves.previous,
        Status::Skipped => s().common.skipped,
        Status::Failed => s().common.error,
    }
}
fn status_colors(s0: &Status) -> (u32, u32, Option<u32>) {
    match s0 {
        Status::Captured | Status::Unchanged => {
            (theme::installed_bg(), theme::installed_fg(), None)
        }
        Status::Previous => (theme::badge_bg(), theme::badge_text(), None),
        Status::Skipped => (
            theme::warning_bg(),
            theme::warning_fg(),
            Some(theme::warning_border()),
        ),
        Status::Failed => (
            theme::danger_bg(),
            theme::danger_fg(),
            Some(theme::danger_border()),
        ),
    }
}
fn stage(p: Stage) -> &'static str {
    let t = &s().global_saves;
    match p {
        Stage::Enumerate => t.enumerate,
        Stage::Hash => t.hash,
        Stage::Write => t.write,
        Stage::Verify => t.verify,
    }
}
fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}
impl WhiskyApp {
    fn global_job(
        &mut self,
        cx: &mut Context<Self>,
        task: impl FnOnce() -> io::Result<ResultPage> + Send + 'static,
    ) {
        if self.demo || self.global_saves.busy {
            return;
        }
        self.global_saves.busy = true;
        self.global_saves.error = None;
        let job = cx.background_executor().spawn(async move { task() });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                let g = &mut this.global_saves;
                g.busy = false;
                g.cancel = None;
                if let Ok(mut p) = g.progress.lock() {
                    *p = None
                }
                match result {
                    Ok(ResultPage::Audited(v)) => {
                        g.audit = Some(v);
                        g.review = None;
                    }
                    Ok(ResultPage::Reviewed(r)) => g.review = Some(r),
                    Ok(ResultPage::Data(data)) => {
                        g.data = data;
                        g.review = None;
                        if g.selected_version
                            .as_ref()
                            .is_some_and(|id| !g.data.versions.iter().any(|v| v.id == *id))
                        {
                            g.selected_version = None;
                            g.note_input = None;
                        }
                    }
                    Ok(ResultPage::Completed(data, b, warnings)) => {
                        g.last_warnings = Some((b.id.clone(), warnings));
                        g.data = data;
                        g.selected_batch = Some(b);
                        g.selected_version = None;
                        g.tab = Tab::History;
                        g.batch_page = 0;
                        g.item_page = 0;
                        g.version_page = 0;
                        g.note_input = None;
                        g.page = 0;
                    }
                    Err(e) => {
                        g.review = None;
                        g.error = Some(if e.kind() == io::ErrorKind::Interrupted {
                            s().global_saves.canceled.to_owned()
                        } else {
                            s().saves.io_error(&e.to_string())
                        })
                    }
                }
                if std::mem::take(&mut g.refresh_pending) {
                    this.refresh_global_saves(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
    pub(super) fn global_store_root(&self) -> io::Result<PathBuf> {
        #[cfg(test)]
        if let Some(root) = &self.global_saves.fixture_repository {
            return Ok(root.clone());
        }
        crate::saves::store_root()
    }
    pub(crate) fn refresh_global_saves(&mut self, cx: &mut Context<Self>) {
        if self.global_saves.busy {
            self.global_saves.refresh_pending = true;
            return;
        }
        let root = self.global_store_root();
        self.global_job(cx, move || {
            let repo = Repository::open(root?)?;
            let report = maltoria_saves::legacy::migrate_all(
                &repo,
                repo.root()
                    .parent()
                    .ok_or_else(|| io::Error::other("invalid repository root"))?,
            )?;
            let mut data = inventory(&repo)?;
            data.damaged = report.damaged.len();
            Ok(ResultPage::Data(data))
        })
    }
    fn run_global_batch(
        &mut self,
        ids: HashSet<String>,
        confirmation: Option<batch::WarningReview>,
        cx: &mut Context<Self>,
    ) {
        if ids.is_empty() || self.global_saves.busy || self.demo {
            return;
        }
        let mut contexts = BTreeMap::new();
        let mut running = HashSet::new();
        for id in &ids {
            let Some(row) = self.global_saves.data.sets.get(id) else {
                continue;
            };
            let (Some(container), Some(entry)) = (&row.container, &row.entry) else {
                continue;
            };
            if self
                .runtime
                .entry(entry)
                .is_some_and(|r| r.state.is_active())
            {
                running.insert(id.clone());
            }
            if row.target.sources.is_ok() && self.service_available("library.saveContext") {
                let key = (container.clone(), entry.clone());
                contexts.entry(key).or_insert_with(|| {
                    self.bridge
                        .save_context(&container.to_string_lossy(), entry)
                });
            }
        }
        let mut probe = self.bridge.restore_probe();
        let cancel = Arc::new(AtomicBool::new(false));
        self.global_saves.cancel = Some(cancel.clone());
        let progress = self.global_saves.progress.clone();
        let watching = cancel.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(270))
                    .await;
                if !this
                    .update(cx, |this, cx| {
                        let same = this
                            .global_saves
                            .cancel
                            .as_ref()
                            .is_some_and(|c| Arc::ptr_eq(&watching, c));
                        if same {
                            cx.notify()
                        }
                        same
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
        let root = self.global_store_root();
        self.global_job(cx, move || {
            let repo = Repository::open(root?)?;
            // Re-resolve local paths and ownership instead of acting on a stale preview.
            let all = inventory(&repo)?;
            let mut targets = Vec::new();
            let mut containers = BTreeMap::new();
            let mut fresh = BTreeMap::new();
            let deadline = Instant::now() + Duration::from_secs(15);
            for (key, rx) in contexts {
                if cancel.load(Ordering::Acquire) {
                    return Err(io::Error::from(io::ErrorKind::Interrupted));
                }
                let timeout = deadline.saturating_duration_since(Instant::now());
                if let Some(v) = smol::block_on(smol::future::race(
                    async { rx.recv().await.ok().flatten() },
                    async {
                        smol::Timer::after(timeout).await;
                        None
                    },
                )) && v.key.container == key.0.to_string_lossy()
                    && v.key.entry == key.1
                {
                    fresh.insert(key, v);
                }
            }
            for id in &ids {
                let row = all
                    .sets
                    .get(id)
                    .ok_or_else(|| io::Error::other("set no longer configured"))?;
                let mut target = row.target.clone();
                if let (Some(container), Some(entry)) = (&row.container, &row.entry)
                    && let Some(meta) = fresh.get(&(container.clone(), entry.clone()))
                {
                    // Catalog metadata changes the *library* record, not UUIDs or
                    // already-published versions of identical file content.
                    let game = &mut target.game;
                    game.title = meta.work.title.clone();
                    game.original_title = meta.work.original_title.clone();
                    game.developer = meta.work.developer.clone();
                    game.bindings = meta.work.bindings.clone();
                    game.steam_app_id = meta.work.launch_steam_app_id.clone();
                    game.source = meta.work.source.clone();
                    game.container_label = Some(meta.container_name.clone());
                }
                if running.contains(id) {
                    target.sources = Err(Reason::Running)
                }
                targets.push(target);
                containers.insert(id.clone(), row.container.clone());
            }
            let opts = Options {
                confirm_large: confirmation
                    .into_iter()
                    .map(|ticket| (ticket.set_id().to_owned(), ticket))
                    .collect(),
            };
            let mut checked: Option<(String, Instant)> = None;
            let (b, warnings) = batch::run_reviewed(
                &repo,
                &targets,
                &opts,
                &cancel,
                |g: &GameIdentity| {
                    if checked.as_ref().is_some_and(|(id, t)| {
                        *id == g.set_id && t.elapsed() < Duration::from_millis(900)
                    }) {
                        return Ok(());
                    }
                    let p = containers
                        .get(&g.set_id)
                        .and_then(Option::as_ref)
                        .ok_or(Reason::Unbound)?;
                    probe(p).map_err(|_| Reason::Unknown)?;
                    checked = Some((g.set_id.clone(), Instant::now()));
                    Ok(())
                },
                |i, total, p| {
                    if let Ok(mut state) = progress.lock() {
                        *state = Some((i + 1, total, *p))
                    }
                },
            )?;
            Ok(ResultPage::Completed(inventory(&repo)?, b, warnings))
        })
    }
    fn mark_global_version(&mut self, id: String, mark: Mark, cx: &mut Context<Self>) {
        let root = self.global_store_root();
        self.global_job(cx, move || {
            let r = Repository::open(root?)?;
            retention::annotate(&r, &id, mark)?;
            Ok(ResultPage::Data(inventory(&r)?))
        })
    }
    pub(super) fn global_save_sheet(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &s().global_saves;
        let c = &s().common;
        if self.demo {
            return col()
                .size_full()
                .items_center()
                .justify_center()
                .p(px(theme::SPACE_3XL))
                .child(muted(c.unavailable))
                .into_any_element();
        }

        // Fixed summary header band (matching GameInfo sheet).
        let set_count = self.global_saves.data.sets.len();
        let version_count = self.global_saves.data.versions.len();
        let damaged = self.global_saves.data.damaged;
        let free_label = t.free_space(&bytes(self.global_saves.data.free));
        let header_band = row()
            .flex_shrink_0()
            .gap(px(theme::SPACE_XL))
            .px(px(theme::SPACE_3XL))
            .py(px(theme::SPACE_XL))
            .items_center()
            .bg(rgb(theme::surface_container()))
            .border_b_1()
            .border_color(rgba(theme::divider()))
            .child(
                div()
                    .size(px(38.))
                    .flex_shrink_0()
                    .rounded(px(theme::RADIUS_MD))
                    .bg(rgba(theme::accent_subtle_bg()))
                    .border_1()
                    .border_color(rgba(theme::accent_subtle_border()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("archive", theme::ICON_LG).text_color(rgb(theme::accent_fg()))),
            )
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(theme::SPACE_XS))
                    .child(
                        row()
                            .gap(px(theme::SPACE_SM))
                            .items_center()
                            .flex_wrap()
                            .child(
                                div()
                                    .typ(theme::TypeRole::TitleLarge)
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(theme::text()))
                                    .child(t.title),
                            )
                            .child(pill_badge(
                                format!("{set_count} / {version_count}"),
                                theme::badge_bg(),
                                theme::badge_text(),
                                None,
                            )),
                    )
                    .child(
                        row()
                            .gap(px(theme::SPACE_SM))
                            .items_center()
                            .flex_wrap()
                            .child(pill_badge(
                                free_label,
                                theme::card_bg_subtle(),
                                theme::subtext(),
                                Some(theme::card_border()),
                            ))
                            .when(damaged > 0, |r| {
                                r.child(pill_badge(
                                    t.legacy_damaged(damaged),
                                    theme::warning_bg(),
                                    theme::warning_fg(),
                                    Some(theme::warning_border()),
                                ))
                            }),
                    ),
            );

        // Fixed centered M3 segmented tab bar.
        let mut segmented = segmented_track()
            .border_1()
            .border_color(rgba(theme::card_border()));
        for (i, (tab, title, icon_name)) in [
            (Tab::Library, t.title, "archive"),
            (Tab::History, s().saves.history, "clock-3"),
            (Tab::Clean, t.clean, "sliders-horizontal"),
            (Tab::Packs, t.pack_tab, "package"),
            (Tab::Restore, t.restore_tab, "refresh-cw"),
            (Tab::Remote, t.remote_tab, "cloud-upload"),
        ]
        .into_iter()
        .enumerate()
        {
            let active = self.global_saves.tab == tab;
            segmented = segmented.child(
                segmented_item(
                    ("global-save-tab", i),
                    title,
                    active,
                    SegmentedStyle::Accent,
                    Some(icon_name),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if tab != Tab::Remote {
                        this.leave_remote_panel();
                    }
                    this.global_saves.tab = tab;
                    this.global_saves.page = 0;
                    cx.notify()
                })),
            );
        }
        let tab_bar = row()
            .flex_shrink_0()
            .justify_center()
            .px(px(theme::SPACE_2XL))
            .py(px(theme::SPACE_MD))
            .border_b_1()
            .border_color(rgba(theme::divider()))
            .child(segmented);

        let busy = self.global_saves.busy;
        let selected_version = self.global_saves.selected_version.clone();

        // Shared progress & error banners.
        let mut banners: Vec<AnyElement> = Vec::new();
        if busy {
            let cancel = self.global_saves.cancel.clone();
            let progress_detail =
                self.global_saves
                    .progress
                    .lock()
                    .ok()
                    .and_then(|p| *p)
                    .map(|(i, n, p)| {
                        format!(
                            "{i}/{n} · {} · {} · {}",
                            stage(p.stage),
                            p.files,
                            bytes(p.bytes)
                        )
                    });
            banners.push(
                row()
                    .flex_shrink_0()
                    .gap(px(theme::SPACE_MD))
                    .mx(px(theme::SPACE_3XL))
                    .mt(px(theme::SPACE_LG))
                    .px(px(theme::SPACE_LG))
                    .py(px(theme::SPACE_MD))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::accent_subtle_bg()))
                    .border_1()
                    .border_color(rgba(theme::accent_subtle_border()))
                    .items_center()
                    .child(Spinner::new().with_size(px(14.)))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(theme::SPACE_XXS))
                            .child(
                                div()
                                    .typ(theme::TypeRole::BodyMedium)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme::accent_fg()))
                                    .child(c.processing),
                            )
                            .when_some(progress_detail, |col, detail| {
                                col.child(
                                    muted(detail)
                                        .font_family("monospace")
                                        .typ(theme::TypeRole::LabelLarge),
                                )
                            }),
                    )
                    .when_some(cancel, |r, cancel| {
                        r.child(Button::new("global-stop").small().label(c.cancel).on_click(
                            cx.listener(move |_, _, _, _| cancel.store(true, Ordering::Release)),
                        ))
                    })
                    .into_any_element(),
            );
        }
        if let Some(e) = &self.global_saves.error {
            banners.push(
                row()
                    .flex_shrink_0()
                    .gap(px(theme::SPACE_MD))
                    .mx(px(theme::SPACE_3XL))
                    .mt(px(theme::SPACE_LG))
                    .px(px(theme::SPACE_LG))
                    .py(px(theme::SPACE_MD))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::danger_bg()))
                    .border_1()
                    .border_color(rgba(theme::danger_border()))
                    .items_center()
                    .child(
                        icon("triangle-alert", theme::ICON_SM).text_color(rgb(theme::danger_fg())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .typ_leading(theme::TypeRole::BodyMedium)
                            .text_color(rgb(theme::danger_fg()))
                            .child(e.clone()),
                    )
                    .into_any_element(),
            );
        }

        let mut body = col()
            .w_full()
            .p(px(theme::SPACE_3XL))
            .gap(px(theme::SPACE_XL));

        match self.global_saves.tab {
            Tab::Packs => body = body.child(self.save_pack_controls(cx)),
            Tab::Restore => body = body.child(self.save_restore_controls(cx)),
            Tab::Remote => body = body.child(self.save_remote_controls(cx)),
            Tab::Library => {
                let field = self
                    .global_saves
                    .filter_input
                    .get_or_insert_with(|| {
                        cx.new(|cx| InputState::new(window, cx).placeholder(c.search))
                    })
                    .clone();
                let field_enter = field.clone();
                let field_click = field.clone();

                let eta_label = {
                    let ids = &self.global_saves.checked;
                    if !ids.is_empty()
                        && let Some(b) = self.global_saves.data.batches.iter().find(|b| {
                            b.complete()
                                && b.elapsed_ms >= 1000
                                && ids.iter().all(|id| {
                                    b.items
                                        .iter()
                                        .any(|i| i.game.set_id == *id && i.scanned > 0)
                                })
                        })
                    {
                        let total: u128 = b.items.iter().map(|i| i.scanned as u128).sum();
                        let selected: u128 = b
                            .items
                            .iter()
                            .filter(|i| ids.contains(&i.game.set_id))
                            .map(|i| i.scanned as u128)
                            .sum();
                        (total > 0).then(|| {
                            t.eta((selected * b.elapsed_ms as u128).div_ceil(total * 1000))
                        })
                    } else {
                        None
                    }
                };

                let toolbar = col()
                    .gap(px(theme::SPACE_MD))
                    .p(px(theme::SPACE_XL))
                    .rounded(px(theme::RADIUS_MD))
                    .bg(rgb(theme::surface_container_low()))
                    .border_1()
                    .border_color(rgba(theme::section_border()))
                    .child(
                        row()
                            .id("global-search-row")
                            .gap(px(theme::SPACE_SM))
                            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                                if event.keystroke.key == "enter" {
                                    this.global_saves.filter =
                                        field_enter.read(cx).value().trim().to_lowercase();
                                    this.global_saves.page = 0;
                                    cx.notify();
                                }
                            }))
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&field)
                                        .prefix(
                                            icon("search", theme::ICON_SM)
                                                .text_color(rgb(theme::muted_color())),
                                        )
                                        .cleanable(true),
                                ),
                            )
                            .child(Button::new("global-find").label(c.search).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.global_saves.filter =
                                        field_click.read(cx).value().trim().to_lowercase();
                                    this.global_saves.page = 0;
                                    cx.notify()
                                }),
                            )),
                    )
                    .child(
                        row()
                            .gap(px(theme::SPACE_SM))
                            .flex_wrap()
                            .items_center()
                            .child(
                                Button::new("global-reload")
                                    .icon(icon("refresh-cw", theme::ICON_SM))
                                    .label(c.refresh)
                                    .disabled(busy)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.refresh_global_saves(cx)),
                                    ),
                            )
                            .child(
                                Button::new("global-selected")
                                    .label(t.backup_selected)
                                    .disabled(busy || self.global_saves.checked.is_empty())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_global_batch(
                                            this.global_saves.checked.clone(),
                                            None,
                                            cx,
                                        )
                                    })),
                            )
                            .child(div().flex_1())
                            .when_some(eta_label, |r, eta| {
                                r.child(pill_badge(
                                    eta,
                                    theme::accent_subtle_bg(),
                                    theme::accent_fg(),
                                    Some(theme::accent_subtle_border()),
                                ))
                            })
                            .child(
                                Button::new("global-all")
                                    .icon(icon("shield-check", theme::ICON_SM))
                                    .label(t.backup_all)
                                    .primary()
                                    .disabled(busy || self.global_saves.data.sets.is_empty())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_global_batch(
                                            this.global_saves.data.sets.keys().cloned().collect(),
                                            None,
                                            cx,
                                        )
                                    })),
                            ),
                    );
                body = body.child(toolbar);

                let f = &self.global_saves.filter;
                let mut total = 0;
                let mut list = col().gap(px(theme::SPACE_SM));
                for (key, v) in &self.global_saves.data.sets {
                    let g = &v.target.game;
                    let container_label = g.container_label.as_deref().unwrap_or(t.unbound);
                    let search_blob = format!(
                        "{} · {} · {} · {}",
                        g.title,
                        container_label,
                        g.backend,
                        short_id(key)
                    );
                    if !search_blob.to_lowercase().contains(f.as_str()) {
                        continue;
                    }
                    let n = total;
                    total += 1;
                    if n / 50 != self.global_saves.page {
                        continue;
                    }
                    let id = key.clone();
                    let checked = self.global_saves.checked.contains(key);
                    let mut card_col = col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(theme::SPACE_XS))
                        .child(
                            div()
                                .typ(theme::TypeRole::BodyLarge)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme::text()))
                                .truncate()
                                .child(g.title.clone()),
                        )
                        .child(
                            row()
                                .gap(px(theme::SPACE_XS))
                                .flex_wrap()
                                .items_center()
                                .child(pill_badge(
                                    container_label,
                                    theme::badge_bg(),
                                    theme::badge_text(),
                                    None,
                                ))
                                .child(pill_badge(
                                    g.backend.clone(),
                                    theme::card_bg(),
                                    theme::subtext(),
                                    Some(theme::card_border()),
                                ))
                                .child(pill_badge(
                                    short_id(key).to_owned(),
                                    theme::card_bg(),
                                    theme::muted_color(),
                                    Some(theme::card_border()),
                                ))
                                .when_some(v.target.sources.as_ref().err(), |r, err| {
                                    r.child(pill_badge(
                                        reason(err),
                                        theme::warning_bg(),
                                        theme::warning_fg(),
                                        Some(theme::warning_border()),
                                    ))
                                }),
                        );
                    for path in &v.paths {
                        card_col = card_col.child(
                            row()
                                .gap(px(theme::SPACE_XS))
                                .items_center()
                                .child(
                                    icon("folder", theme::ICON_XS)
                                        .text_color(rgb(theme::muted_color())),
                                )
                                .child(
                                    muted(path.clone())
                                        .flex_1()
                                        .min_w_0()
                                        .font_family("monospace")
                                        .typ(theme::TypeRole::LabelMedium)
                                        .truncate(),
                                ),
                        );
                    }

                    list = list.child(
                        row()
                            .id(("global-set", n))
                            .w_full()
                            .gap(px(theme::SPACE_MD))
                            .p(px(theme::SPACE_LG))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(if checked {
                                theme::accent_subtle_bg()
                            } else {
                                theme::card_bg_subtle()
                            }))
                            .border_1()
                            .border_color(rgba(if checked {
                                theme::accent_subtle_border()
                            } else {
                                theme::card_border()
                            }))
                            .items_start()
                            .cursor_pointer()
                            .hover(|d| {
                                d.bg(rgba(if checked {
                                    theme::accent_subtle_hover()
                                } else {
                                    theme::hover()
                                }))
                                .border_color(rgba(if checked {
                                    theme::accent_subtle_border()
                                } else {
                                    theme::hover_strong()
                                }))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let g = &mut this.global_saves;
                                if !g.checked.remove(&id) {
                                    g.checked.insert(id.clone());
                                }
                                g.selected_version = None;
                                g.selected_batch = None;
                                cx.notify()
                            }))
                            .child(
                                div()
                                    .mt(px(2.))
                                    .size(px(18.))
                                    .flex_shrink_0()
                                    .rounded(px(theme::RADIUS_XS))
                                    .border_1()
                                    .border_color(rgba(if checked {
                                        theme::accent_subtle_border()
                                    } else {
                                        theme::surface_border()
                                    }))
                                    .bg(rgba(if checked {
                                        theme::accent_subtle_hover()
                                    } else {
                                        theme::card_bg()
                                    }))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(checked, |b| {
                                        b.child(
                                            icon("check", theme::ICON_SM)
                                                .text_color(rgb(theme::accent_fg())),
                                        )
                                    }),
                            )
                            .child(card_col),
                    );
                }

                body = body
                    .child(list)
                    .child(self.save_pager(Pager::Main, total, cx))
                    .child(self.save_relink_controls(cx));
            }
            Tab::History => {
                // 1. Batches section
                let mut batches_body = col().gap(px(theme::SPACE_SM));
                let selected_batch_id = self
                    .global_saves
                    .selected_batch
                    .as_ref()
                    .map(|b| b.id.clone());
                for (i, b) in self
                    .global_saves
                    .data
                    .batches
                    .iter()
                    .enumerate()
                    .skip(
                        self.global_saves
                            .pager(Pager::Batches, self.global_saves.data.batches.len())
                            * 50,
                    )
                    .take(50)
                {
                    let batch = b.clone();
                    let active = selected_batch_id.as_deref() == Some(b.id.as_str());
                    let complete = b.complete();
                    batches_body = batches_body.child(
                        row()
                            .id(("global-batch", i))
                            .w_full()
                            .gap(px(theme::SPACE_MD))
                            .px(px(theme::SPACE_LG))
                            .py(px(theme::SPACE_MD))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(if active {
                                theme::accent_subtle_bg()
                            } else {
                                theme::card_bg_subtle()
                            }))
                            .border_1()
                            .border_color(rgba(if active {
                                theme::accent_subtle_border()
                            } else {
                                theme::card_border()
                            }))
                            .items_center()
                            .cursor_pointer()
                            .hover(|d| d.bg(rgba(theme::hover())))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.global_saves.selected_batch = Some(batch.clone());
                                this.global_saves.selected_version = None;
                                this.global_saves.note_input = None;
                                this.global_saves.item_page = 0;
                                cx.notify()
                            }))
                            .child(icon("clock-3", theme::ICON_SM).text_color(rgb(if active {
                                theme::accent_fg()
                            } else {
                                theme::muted_color()
                            })))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .typ(theme::TypeRole::BodyMedium)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme::text()))
                                    .truncate()
                                    .child(date(b.created_ms)),
                            )
                            .child(pill_badge(
                                b.items.len().to_string(),
                                theme::badge_bg(),
                                theme::badge_text(),
                                None,
                            ))
                            .child(pill_badge(
                                if complete { c.done } else { t.partial },
                                if complete {
                                    theme::installed_bg()
                                } else {
                                    theme::warning_bg()
                                },
                                if complete {
                                    theme::installed_fg()
                                } else {
                                    theme::warning_fg()
                                },
                                (!complete).then_some(theme::warning_border()),
                            )),
                    );
                }

                batches_body = batches_body.child(self.save_pager(
                    Pager::Batches,
                    self.global_saves.data.batches.len(),
                    cx,
                ));
                if let Some(b) = &self.global_saves.selected_batch {
                    let retry: HashSet<_> = b.retry_sets().into_iter().collect();
                    let mut detail_col = col()
                        .gap(px(theme::SPACE_SM))
                        .p(px(theme::SPACE_LG))
                        .mt(px(theme::SPACE_XS))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgba(theme::card_bg()))
                        .border_1()
                        .border_color(rgba(theme::accent_subtle_border()))
                        .child(
                            row()
                                .gap(px(theme::SPACE_MD))
                                .items_center()
                                .child(
                                    div()
                                        .flex_1()
                                        .typ(theme::TypeRole::TitleSmall)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(theme::text()))
                                        .child(date(b.created_ms)),
                                )
                                .child(
                                    Button::new("global-retry")
                                        .small()
                                        .icon(icon("refresh-cw", theme::ICON_SM))
                                        .label(c.retry)
                                        .disabled(busy || retry.is_empty())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.run_global_batch(retry.clone(), None, cx)
                                        })),
                                ),
                        );
                    for (i, item) in b
                        .items
                        .iter()
                        .enumerate()
                        .skip(self.global_saves.pager(Pager::Items, b.items.len()) * 50)
                        .take(50)
                    {
                        let id = item.game.set_id.clone();
                        let (s_bg, s_fg, s_border) = status_colors(&item.status);
                        let mut item_box = col()
                            .gap(px(theme::SPACE_XS))
                            .p(px(theme::SPACE_MD))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(theme::card_bg_subtle()))
                            .border_1()
                            .border_color(rgba(theme::card_border()))
                            .child(
                                row()
                                    .gap(px(theme::SPACE_SM))
                                    .items_center()
                                    .flex_wrap()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .typ(theme::TypeRole::BodyMedium)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::text()))
                                            .truncate()
                                            .child(item.game.title.clone()),
                                    )
                                    .child(pill_badge(status(&item.status), s_bg, s_fg, s_border))
                                    .when_some(item.reason.as_ref(), |r, err| {
                                        r.child(pill_badge(
                                            reason(err),
                                            theme::warning_bg(),
                                            theme::warning_fg(),
                                            Some(theme::warning_border()),
                                        ))
                                    }),
                            )
                            .child(
                                row()
                                    .gap(px(theme::SPACE_MD))
                                    .items_center()
                                    .flex_wrap()
                                    .when_some(item.snapshot_ms, |r, ts| {
                                        r.child(muted(date(ts)).typ(theme::TypeRole::LabelMedium))
                                    })
                                    .child(
                                        muted(format!(
                                            "{} / {}",
                                            bytes(item.scanned),
                                            bytes(item.new_bytes)
                                        ))
                                        .font_family("monospace")
                                        .typ(theme::TypeRole::LabelMedium),
                                    ),
                            );
                        if let Some(ticket) = self
                            .global_saves
                            .last_warnings
                            .as_ref()
                            .filter(|(batch, _)| *batch == b.id)
                            .and_then(|(_, items)| items.get(&id))
                            .cloned()
                        {
                            let mut approve_box = col()
                                .gap(px(theme::SPACE_XS))
                                .mt(px(theme::SPACE_XS))
                                .p(px(theme::SPACE_MD))
                                .rounded(px(theme::RADIUS_SM))
                                .bg(rgba(theme::warning_bg()))
                                .border_1()
                                .border_color(rgba(theme::warning_border()));
                            {
                                approve_box = approve_box.child(muted(t.warning_inventory(
                                    &ticket.nodes().to_string(),
                                    &bytes(ticket.bytes()),
                                )));
                                for p in ticket.paths() {
                                    approve_box = approve_box.child(
                                        muted(p.display().to_string())
                                            .font_family("monospace")
                                            .typ(theme::TypeRole::LabelMedium),
                                    );
                                }
                            }
                            approve_box = approve_box.child(
                                row().pt(px(theme::SPACE_XS)).child(
                                    Button::new(("global-approve", i))
                                        .small()
                                        .primary()
                                        .label(t.confirm_large)
                                        .disabled(busy)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.run_global_batch(
                                                [id.clone()].into(),
                                                Some(ticket.clone()),
                                                cx,
                                            )
                                        })),
                                ),
                            );
                            item_box = item_box.child(approve_box);
                        }
                        detail_col = detail_col.child(item_box);
                    }
                    batches_body = batches_body.child(detail_col.child(self.save_pager(
                        Pager::Items,
                        b.items.len(),
                        cx,
                    )));
                }

                if !self.global_saves.data.batches.is_empty()
                    || self.global_saves.selected_batch.is_some()
                {
                    body = body.child(section_card(s().saves.backup, None, batches_body));
                }

                // 2. Versions section
                let versions = self
                    .global_saves
                    .data
                    .versions
                    .iter()
                    .filter(|v| {
                        self.global_saves.checked.is_empty()
                            || self.global_saves.checked.contains(&v.set)
                    })
                    .collect::<Vec<_>>();
                let count = versions.len();
                let mut versions_body = col().gap(px(theme::SPACE_SM));
                if versions.is_empty() {
                    versions_body = versions_body.child(
                        col()
                            .w_full()
                            .py(px(theme::SPACE_2XL))
                            .items_center()
                            .gap(px(theme::SPACE_SM))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(theme::card_bg_subtle()))
                            .border_1()
                            .border_color(rgba(theme::card_border()))
                            .child(
                                icon("clock-3", theme::ICON_LG)
                                    .text_color(rgb(theme::muted_color())),
                            )
                            .child(muted(s().saves.no_history)),
                    );
                }
                for (i, v) in versions
                    .into_iter()
                    .enumerate()
                    .skip(self.global_saves.pager(Pager::Versions, count) * 50)
                    .take(50)
                {
                    let id = v.id.clone();
                    let active = selected_version.as_ref() == Some(&id);
                    let mark = self.global_saves.data.marks.get(&id);
                    let pinned = mark.is_some_and(|m| m.pinned);
                    let note = mark
                        .map(|m| m.note.trim())
                        .filter(|n| !n.is_empty())
                        .map(str::to_owned);
                    versions_body = versions_body.child(
                        row()
                            .id(("global-version", i))
                            .w_full()
                            .gap(px(theme::SPACE_MD))
                            .px(px(theme::SPACE_LG))
                            .py(px(theme::SPACE_MD))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(if active {
                                theme::accent_subtle_bg()
                            } else {
                                theme::card_bg_subtle()
                            }))
                            .border_1()
                            .border_color(rgba(if active {
                                theme::accent_subtle_border()
                            } else {
                                theme::card_border()
                            }))
                            .items_center()
                            .cursor_pointer()
                            .hover(|d| d.bg(rgba(theme::hover())))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.global_saves.selected_version = Some(id.clone());
                                this.global_saves.selected_batch = None;
                                this.global_saves.note_input = None;
                                cx.notify()
                            }))
                            .child(
                                icon(if pinned { "star" } else { "clock-3" }, theme::ICON_SM)
                                    .text_color(rgb(if pinned || active {
                                        theme::accent_fg()
                                    } else {
                                        theme::muted_color()
                                    })),
                            )
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(theme::SPACE_XXS))
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::BodyMedium)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme::text()))
                                            .truncate()
                                            .child(v.title.clone()),
                                    )
                                    .child(
                                        row()
                                            .gap(px(theme::SPACE_SM))
                                            .items_center()
                                            .child(
                                                muted(date(v.date))
                                                    .typ(theme::TypeRole::LabelMedium),
                                            )
                                            .when_some(note, |r, note_text| {
                                                r.child(
                                                    muted(note_text)
                                                        .typ(theme::TypeRole::LabelMedium)
                                                        .truncate(),
                                                )
                                            }),
                                    ),
                            )
                            .child(pill_badge(
                                short_id(&v.id).to_owned(),
                                theme::badge_bg(),
                                theme::badge_text(),
                                None,
                            )),
                    );
                }

                if let Some(id) = selected_version {
                    let mark = self
                        .global_saves
                        .data
                        .marks
                        .get(&id)
                        .cloned()
                        .unwrap_or_default();
                    let key = id.clone();
                    let mut pin = mark.clone();
                    pin.pinned = !pin.pinned;
                    let field = self
                        .global_saves
                        .note_input
                        .get_or_insert_with(|| {
                            cx.new(|cx| {
                                InputState::new(window, cx)
                                    .default_value(mark.note.clone())
                                    .placeholder(t.note)
                            })
                        })
                        .clone();
                    let pin_note = field.clone();
                    versions_body = versions_body.child(
                        col()
                            .gap(px(theme::SPACE_MD))
                            .mt(px(theme::SPACE_XS))
                            .p(px(theme::SPACE_LG))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(theme::card_bg()))
                            .border_1()
                            .border_color(rgba(theme::accent_subtle_border()))
                            .child(
                                row()
                                    .gap(px(theme::SPACE_SM))
                                    .items_center()
                                    .child(
                                        Button::new("global-mark")
                                            .small()
                                            .icon(icon("star", theme::ICON_SM))
                                            .label(if mark.pinned {
                                                s().saves.unpin
                                            } else {
                                                t.pin_version
                                            })
                                            .when(mark.pinned, |b| b.primary())
                                            .disabled(busy)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.mark_global_version(
                                                    key.clone(),
                                                    Mark {
                                                        pinned: pin.pinned,
                                                        note: pin_note.read(cx).value().to_string(),
                                                    },
                                                    cx,
                                                )
                                            })),
                                    )
                                    .child(div().flex_1().min_w_0().child(Input::new(&field)))
                                    .child(
                                        Button::new("global-note")
                                            .small()
                                            .primary()
                                            .label(c.save)
                                            .disabled(busy)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.mark_global_version(
                                                    id.clone(),
                                                    Mark {
                                                        pinned: mark.pinned,
                                                        note: field.read(cx).value().to_string(),
                                                    },
                                                    cx,
                                                )
                                            })),
                                    ),
                            ),
                    );
                }

                body = body
                    .child(section_card(s().saves.history, None, versions_body))
                    .child(self.save_pager(Pager::Versions, count, cx));
            }
            Tab::Clean => {
                // 1. Integrity Audit card
                let mut audit_body = col().gap(px(theme::SPACE_MD)).child(
                    row().child(
                        Button::new("global-integrity")
                            .icon(icon("shield-check", theme::ICON_SM))
                            .label(t.audit_action)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let root = this.global_store_root();
                                this.global_job(cx, move || {
                                    Ok(ResultPage::Audited(
                                        Repository::open(root?)?.rebuild_index()?,
                                    ))
                                })
                            })),
                    ),
                );
                if let Some(a) = &self.global_saves.audit {
                    let mut ids = a
                        .damaged_manifests
                        .keys()
                        .cloned()
                        .collect::<std::collections::BTreeSet<_>>();
                    for members in a.damaged_objects.values() {
                        ids.extend(members.iter().cloned())
                    }
                    let ok = ids.is_empty();
                    audit_body = audit_body.child(
                        row()
                            .gap(px(theme::SPACE_MD))
                            .px(px(theme::SPACE_LG))
                            .py(px(theme::SPACE_MD))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(if ok {
                                theme::installed_bg()
                            } else {
                                theme::warning_bg()
                            }))
                            .border_1()
                            .border_color(rgba(if ok {
                                theme::card_border()
                            } else {
                                theme::warning_border()
                            }))
                            .items_center()
                            .child(
                                icon(
                                    if ok { "circle-check" } else { "triangle-alert" },
                                    theme::ICON_SM,
                                )
                                .text_color(rgb(if ok {
                                    theme::installed_fg()
                                } else {
                                    theme::warning_fg()
                                })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .typ(theme::TypeRole::BodyMedium)
                                    .text_color(rgb(if ok {
                                        theme::installed_fg()
                                    } else {
                                        theme::warning_fg()
                                    }))
                                    .child(t.audit_result(
                                        a.damaged_manifests.len(),
                                        a.damaged_objects.len(),
                                    )),
                            ),
                    );
                    let count = ids.len();
                    if count > 0 {
                        let mut id_box = col()
                            .gap(px(theme::SPACE_XS))
                            .p(px(theme::SPACE_LG))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(theme::code_bg()))
                            .border_1()
                            .border_color(rgba(theme::card_border()));
                        for id in ids.into_iter().skip(self.global_saves.page * 50).take(50) {
                            id_box = id_box.child(
                                muted(id)
                                    .font_family("monospace")
                                    .typ(theme::TypeRole::LabelMedium),
                            );
                        }
                        audit_body =
                            audit_body
                                .child(id_box)
                                .child(self.save_pager(Pager::Main, count, cx));
                    }
                }
                body = body.child(section_card(t.audit_action, None, audit_body));

                // 2. Retention / GC card
                let keep = self.global_saves.keep_automatic.unwrap_or(10);
                let mut choices = row().flex_wrap().gap(px(theme::SPACE_SM));
                for n in [3usize, 10, 30] {
                    choices = choices.child(
                        filter_chip(("global-keep", n), t.keep_auto(n), keep == n).on_click(
                            cx.listener(move |this, _, _, cx| {
                                if this.global_saves.busy {
                                    return;
                                }
                                this.global_saves.keep_automatic = Some(n);
                                this.global_saves.review = None;
                                cx.notify()
                            }),
                        ),
                    );
                }
                let mut gc_body = col()
                    .gap(px(theme::SPACE_MD))
                    .child(choices)
                    .child(divider_line())
                    .child(
                        row().child(
                            Button::new("global-gc-review")
                                .icon(icon("sliders-horizontal", theme::ICON_SM))
                                .label(t.estimate)
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let root = this.global_store_root();
                                    this.global_job(cx, move || {
                                        Ok(ResultPage::Reviewed(retention::review(
                                            &Repository::open(root?)?,
                                            Policy {
                                                keep_automatic: keep,
                                            },
                                        )?))
                                    })
                                })),
                        ),
                    );
                if let Some(r) = self.global_saves.review.clone() {
                    gc_body = gc_body.child(
                        col()
                            .gap(px(theme::SPACE_MD))
                            .p(px(theme::SPACE_LG))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(theme::warning_bg()))
                            .border_1()
                            .border_color(rgba(theme::warning_border()))
                            .child(
                                row()
                                    .gap(px(theme::SPACE_SM))
                                    .items_center()
                                    .child(
                                        icon("triangle-alert", theme::ICON_SM)
                                            .text_color(rgb(theme::warning_fg())),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .typ_leading(theme::TypeRole::BodyMedium)
                                            .text_color(rgb(theme::warning_fg()))
                                            .child(t.cleanup_estimate(
                                                &bytes(r.purge_bytes),
                                                &bytes(r.quarantine_bytes),
                                                r.snapshot_ids.len().to_string().as_str(),
                                            )),
                                    ),
                            )
                            .child(
                                row().child(
                                    Button::new("global-gc-apply")
                                        .primary()
                                        .label(c.confirm)
                                        .disabled(busy)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let r = r.clone();
                                            let root = this.global_store_root();
                                            this.global_job(cx, move || {
                                                let repo = Repository::open(root?)?;
                                                retention::apply(&repo, &r)?;
                                                Ok(ResultPage::Data(inventory(&repo)?))
                                            })
                                        })),
                                ),
                            ),
                    );
                }
                body = body.child(section_card(
                    t.clean,
                    Some(t.retention_hint.into()),
                    gc_body,
                ));
            }
        }

        col()
            .size_full()
            .min_h_0()
            .child(header_band)
            .child(tab_bar)
            .children(banners)
            .child(self.flex_scroll("global-saves-scroll", body, cx))
            .into_any_element()
    }
    fn save_pager(&self, section: Pager, count: usize, cx: &Context<Self>) -> AnyElement {
        let p = self.global_saves.pager(section, count);
        let has_prev = p > 0;
        let has_next = (p + 1) * 50 < count;
        if !has_prev && !has_next {
            return div().into_any_element();
        }
        row()
            .gap(px(theme::SPACE_SM))
            .justify_end()
            .when(has_prev, |r| {
                r.child(
                    Button::new(("save-global-prev", section as usize))
                        .small()
                        .label(s().common.previous_page)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.global_saves.set_pager(section, p.saturating_sub(1));
                            cx.notify()
                        })),
                )
            })
            .when(has_next, |r| {
                r.child(
                    Button::new(("save-global-next", section as usize))
                        .small()
                        .label(s().common.next_page)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.global_saves.set_pager(section, p + 1);
                            cx.notify()
                        })),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{GameIdentity, Repository, Status, Trigger, WhiskyApp, batch};
    use crate::state::PreviewSheet;
    use gpui_kit::AppContext as _;
    use maltoria_saves::{Location, Source, new_id};
    use std::path::PathBuf;

    #[test]
    fn history_sections_have_independent_clamped_pages() {
        use super::{GlobalSaves, Pager};
        let mut state = GlobalSaves::default();
        state.set_pager(Pager::Batches, 3);
        state.set_pager(Pager::Items, 1);
        assert_eq!(state.pager(Pager::Batches, 102), 2);
        assert_eq!(state.pager(Pager::Items, 70), 1);
        assert_eq!(state.pager(Pager::Versions, 70), 0);
        assert_eq!(state.pager(Pager::Main, 0), 0);
    }

    /// Enter the same sheet as the sidebar, render it with no installed games,
    /// run "Back Up All", and show that the offline item retains its old date.
    /// Never read the test machine's normal repository or application prefix.
    #[gpui_kit::test]
    fn global_sheet_lists_and_retries_an_uninstalled_game(cx: &mut gpui_kit::TestAppContext) {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(
            std::env::temp_dir()
                .canonicalize()
                .unwrap()
                .join(format!("maltoria-global-test-{}", new_id())),
        );
        std::fs::create_dir(&fixture.0).unwrap();
        let root = fixture.0.join("repository-v1");
        let repo = Repository::open(&root).unwrap();
        let source = fixture.0.join("synthetic");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("s"), b"synthetic").unwrap();
        let g = GameIdentity {
            install_id: new_id(),
            set_id: new_id(),
            title: "Fixture".into(),
            ..Default::default()
        };
        let snap = repo
            .lock()
            .unwrap()
            .capture(
                &g,
                &[Source {
                    physical: source,
                    location: Location {
                        id: new_id(),
                        root: "custom".into(),
                        ..Default::default()
                    },
                }],
                Trigger::Manual,
                false,
                |_| Ok(()),
            )
            .unwrap()
            .snapshot;
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app)
        });
        let (_tx, rx) = smol::channel::unbounded();
        let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
        let w =
            cx.add_window(|window, cx| WhiskyApp::new_with_bridge(window, cx, bridge, rx, false));
        w.update(cx, |this, _, cx| {
            this.global_saves.fixture_repository = Some(root);
            this.open_preview_sheet(PreviewSheet::GlobalSaves, cx);
        })
        .unwrap();
        crate::saves::await_save_worker(cx, w, |app| app.global_saves.busy);
        cx.update_window(w.into(), |_, win, cx| win.draw(cx).clear(cx))
            .unwrap();
        w.update(cx, |this, _, cx| {
            assert!(this.preview.sheet == Some(PreviewSheet::GlobalSaves));
            assert_eq!(this.global_saves.set_count(), 1);
            this.run_global_batch([g.set_id.clone()].into(), None, cx);
        })
        .unwrap();
        crate::saves::await_save_worker(cx, w, |app| app.global_saves.busy);
        cx.update_window(w.into(), |_, win, cx| win.draw(cx).clear(cx))
            .unwrap();
        w.update(cx, |this, _, cx| {
            let b = this.global_saves.selected_batch.as_ref().unwrap();
            assert_eq!(b.items[0].status, Status::Previous);
            assert_eq!(b.items[0].snapshot_ms, Some(snap.created_ms));
            let ids = b.retry_sets().into_iter().collect();
            this.run_global_batch(ids, None, cx);
        })
        .unwrap();
        crate::saves::await_save_worker(cx, w, |app| app.global_saves.busy);
        assert_eq!(batch::list(&repo).unwrap().len(), 2);
    }
}
