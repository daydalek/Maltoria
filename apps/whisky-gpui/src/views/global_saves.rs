//! The save catalog outlives the visible library, and imported snapshots may
//! have no installation at all. Never derive the inventory from visible cards.
mod center;
mod status;
pub(super) use status::record_uploads;
use status::{Check, minute};
use crate::{
    controls::{
        TypeExt, col, divider_line, filter_chip, icon, muted, pill_badge, row, section_card,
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
    latest_ms: Option<i64>,
    delivered: Option<i64>,
    automatic: Option<bool>,
    uploaded_ms: Option<i64>,
    latest_uploaded: bool,
}
#[derive(Clone)]
struct Version {
    id: String,
    set: String,
    title: String,
    date: i64,
    safety: bool,
}
#[derive(Default)]
struct Inventory {
    sets: BTreeMap<String, SetRow>,
    versions: Vec<Version>,
    batches: Vec<Batch>,
    marks: BTreeMap<String, Mark>,
    free: u64,
    damaged: usize,
    pending: bool,
    last_destination: Option<super::save_remote::Remembered>,
}
fn inventory(repo: &Repository) -> io::Result<Inventory> {
    let registry = Registry::read(repo.root())?;
    let mut out = Inventory {
        batches: batch::list(repo)?,
        pending: !maltoria_saves::restore::pending_transactions(repo.root())?.is_empty(),
        marks: retention::annotations(repo)?,
        free: batch::available_bytes(repo.root())?,
        last_destination: super::save_remote::Remembered::load(repo.root()),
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
                    latest_ms: None,
                    delivered: repo.last_delivery(&install.game(set)).ok().flatten().map(|s| s.created_ms),
                    automatic: crate::saves::preference(repo, &set.id, None).ok(),
                    uploaded_ms: None,
                    latest_uploaded: false,
                },
            );
        }
    }
    let uploads = status::uploads(repo);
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
                latest_ms: None,
                delivered: None,
                automatic: None,
                uploaded_ms: None,
                latest_uploaded: false,
            });
        if row.latest.is_none() && snap.trigger != Trigger::Safety {
            row.latest = Some(snap.id.clone());
            row.latest_ms = Some(snap.created_ms);
            row.latest_uploaded = uploads.contains_key(&snap.id);
        }
        row.uploaded_ms = row.uploaded_ms.max(uploads.get(&snap.id).copied());
        out.versions.push(Version {
            id: snap.id,
            set: snap.game.set_id,
            title: snap.game.title,
            date: snap.created_ms,
            safety: snap.trigger == Trigger::Safety,
        });
    }
    Ok(out)
}
#[derive(Clone, Copy, Default, PartialEq)]
pub(in crate::views) enum Tab {
    #[default]
    Library,
    Find,
    Copy,
    Transfer,
    Tools,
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
    /// Discard known states when the next inventory arrives.
    recheck: bool,
    checks: BTreeMap<String, Check>,
    checking: bool,
    check_task: Option<Task<()>>,
    last_warnings: Option<(String, BTreeMap<String, batch::WarningReview>)>,
    tab: Tab,
    outgoing: bool,
    pub(super) plan: Option<Arc<maltoria_saves::remote::StagedBackup>>,
    home_page: usize,
    incoming: Vec<String>,
    just_imported: bool,
    show_paths: bool,
    unset_only: bool,
    pub(super) migration_versions: Option<(String, std::collections::BTreeSet<String>)>,
    selected_version: Option<String>,
    pub(crate) selected_batch: Option<Batch>,
    pub(super) busy: bool,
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
        self.clear_selection();
        self.outgoing = false;
        self.tab = Tab::Remote;
        self.migration_versions = Some((title, ids));
    }
    #[cfg(test)]
    pub(super) fn open_remote_for_test(&mut self) {
        self.tab = Tab::Remote;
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
    pub(super) fn explicitly_selected_game(&self)->Option<maltoria_saves::identity::EntryKey>{
        if self.checked.len()!=1{return None}
        let row=self.data.sets.get(self.checked.iter().next()?)?;
        Some(maltoria_saves::identity::EntryKey{container:row.container.as_ref()?.to_str()?.into(),entry:row.entry.clone()?})
    }
    pub(crate) fn checked_sets(&self) -> Vec<String> {
        self.checked.iter().cloned().collect()
    }
    pub(crate) fn selected_snapshots(&self) -> Vec<String> {
        if let Some(plan) = &self.plan {
            return plan.ids();
        }
        if matches!(self.tab, Tab::Find | Tab::Transfer) || (!self.outgoing && matches!(self.tab, Tab::Remote | Tab::Packs)) {
            return Vec::new();
        }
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
    Prepared(maltoria_saves::remote::StagedBackup, HashSet<String>, Vec<String>),
    Data(Inventory),
    Completed(Inventory, Batch, BTreeMap<String, batch::WarningReview>, Vec<String>),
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
    pub(crate) fn showing_restore(&self) -> bool {
        self.global_saves.tab == Tab::Restore
    }

    fn global_job(
        &mut self,
        cx: &mut Context<Self>,
        task: impl FnOnce() -> io::Result<ResultPage> + Send + 'static,
    ) {
        if self.demo || self.global_saves.busy || self.save_restore.busy() {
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
                let mut check = false;
                match result {
                    Ok(ResultPage::Prepared(plan, ids, details)) => {
                        if !details.is_empty() {g.error=Some(details.join("\n"));}
                        if this.preview.sheet == Some(crate::state::PreviewSheet::GlobalSaves)
                            && g.tab == Tab::Library
                        {
                            g.clear_selection();
                            g.checked = ids;
                            g.outgoing = true;
                            g.plan = Some(Arc::new(plan));
                            this.navigate_saves(Tab::Remote, cx);
                            this.prefill_destination(cx);
                        }
                        cx.notify();
                        return;
                    }
                    Ok(ResultPage::Audited(v)) => {
                        g.audit = Some(v);
                        g.review = None;
                    }
                    Ok(ResultPage::Reviewed(r)) => g.review = Some(r),
                    Ok(ResultPage::Data(data)) => {
                        g.data = data;
                        if std::mem::take(&mut g.recheck) {
                            g.checks.clear();
                        }
                        check = true;
                        g.checked.retain(|k| g.data.sets.contains_key(k));
                        if !g.refresh_pending && !g.incoming.is_empty() {
                            let known: HashSet<_> = g.data.versions.iter().map(|v| &v.id).collect();
                            g.incoming.retain(|id| known.contains(id));
                        }
                        g.review = None;
                        if g.selected_version
                            .as_ref()
                            .is_some_and(|id| !g.data.versions.iter().any(|v| v.id == *id))
                        {
                            if g.outgoing {
                                g.tab = Tab::Library;
                                g.outgoing = false;
                                g.error = Some(s().common.unavailable.to_owned());
                            }
                            g.selected_version = None;
                            g.note_input = None;
                        }
                    }
                    Ok(ResultPage::Completed(data, b, warnings, details)) => {
                        if !details.is_empty() {g.error=Some(details.join("\n"));}
                        g.last_warnings = Some((b.id.clone(), warnings));
                        g.data = data;
                        g.apply_batch_checks(&b);
                        check = true;
                        g.selected_batch = Some(b);
                        g.selected_version = None;
                        if g.tab == Tab::Library && g.selected_batch.as_ref().is_some_and(|b| b.items.len() > 1) {
                            g.tab = Tab::History;
                        }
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
                } else if check {
                    this.start_save_checks(cx);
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
        self.global_saves.recheck = true;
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
        self.collect_saves(ids, confirmation, false, cx)
    }

    fn collect_saves(
        &mut self,
        ids: HashSet<String>,
        confirmation: Option<batch::WarningReview>,
        guided: bool,
        cx: &mut Context<Self>,
    ) {
        if ids.is_empty() || self.global_saves.busy || self.save_restore.busy() || self.demo {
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
        let mut probe = self.bridge.targeted_restore_probe();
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
                let paths = target.sources.as_ref().ok().map(|v| v.iter().map(|s|s.physical.clone()).collect::<Vec<_>>()).unwrap_or_default();
                let owner = row.container.as_ref().zip(row.entry.as_ref()).map(|(c,e)| maltoria_saves::identity::EntryKey { container:c.to_string_lossy().into_owned(),entry:e.clone() });
                targets.push(target);
                containers.insert(id.clone(), (row.container.clone(), owner, paths));
            }
            let opts = Options {
                confirm_large: confirmation
                    .into_iter()
                    .map(|ticket| (ticket.set_id().to_owned(), ticket))
                    .collect(),
            };
            let mut details = BTreeMap::<String,String>::new();
            let mut checked: Option<(String, Instant)> = None;
            let ready = |g: &GameIdentity| {
                if checked.as_ref().is_some_and(|(id, t)| {
                    *id == g.set_id && t.elapsed() < Duration::from_millis(900)
                }) {
                    return Ok(());
                }
                let (p, owner, paths) = containers.get(&g.set_id).ok_or(Reason::Unbound)?;
                let path = p.as_ref().ok_or(Reason::Unbound)?;
                if let Err(e) = probe(path, owner.as_ref(), paths) {
                    details.insert(g.set_id.clone(), format!("{}: {}", g.title, e));
                    return Err(Reason::Unknown);
                }
                checked = Some((g.set_id.clone(), Instant::now()));
                Ok(())
            };
            let observe = |i: usize, total: usize, p: &Progress| {
                if let Ok(mut state) = progress.lock() {
                    *state = Some((i + 1, total, *p))
                }
            };
            if guided {
                let staged = maltoria_saves::remote::StagedBackup::prepare(
                    &repo, &targets, &cancel, ready, observe,
                );
                let problems = details.into_values().collect::<Vec<_>>();
                return match staged {
                    Ok(plan) => Ok(ResultPage::Prepared(plan, ids, problems)),
                    Err(_) if !problems.is_empty() => Err(io::Error::other(problems.join("\n"))),
                    Err(e) => Err(e),
                };
            }
            let (b, warnings) = batch::run_reviewed(&repo, &targets, &opts, &cancel, ready, observe)?;
            Ok(ResultPage::Completed(inventory(&repo)?, b, warnings, details.into_values().collect()))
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
    pub(crate) fn global_save_sheet(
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

        let hub = &s().save_center;
        let g = &self.global_saves;
        let busy = g.busy || self.save_restore.busy();
        let selected_version = g.selected_version.clone();

        let configured = g
            .data
            .sets
            .values()
            .filter(|v| v.container.is_some())
            .count();
        let bound: HashSet<_> = g
            .data
            .sets
            .values()
            .filter_map(|v| Some((v.container.as_ref()?.as_path(), v.entry.as_deref()?)))
            .collect();
        let mut unconfigured: Vec<_> = self
            .games()
            .iter()
            .enumerate()
            .filter(|(_, g)| {
                !g.is_launcher
                    && !g.hidden
                    && !g.container.is_empty()
                    && !g.id.is_empty()
                    && crate::model::cloud_work_id(&g.id).is_none()
                    && !bound.contains(&(std::path::Path::new(&g.container), g.id.as_str()))
            })
            .map(|(i, _)| i)
            .collect();
        unconfigured.sort_by_key(|i| &self.games()[*i].title);
        let header_band = self.save_center_header(configured, unconfigured.len(), cx);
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

        if self.global_saves.outgoing && matches!(self.global_saves.tab, Tab::Packs | Tab::Remote) {
            body = body.child(self.copy_summary(cx));
        }
        if !self.global_saves.outgoing && self.global_saves.just_imported
            && !self.global_saves.incoming.is_empty()
            && matches!(self.global_saves.tab, Tab::Packs | Tab::Remote)
        {
            body = body.child(self.imported_actions(cx));
        }
        match self.global_saves.tab {
            Tab::Find | Tab::Transfer | Tab::Copy | Tab::Tools => {
                body = body.child(self.save_routes(cx))
            }
            Tab::Packs => body = body.child(self.save_pack_controls(cx)),
            Tab::Restore => body = body.child(self.save_restore_controls(cx)),
            Tab::Remote => body = body.child(self.save_remote_controls(cx)),
            Tab::Library => {
                body = body.children(self.save_handoff_card(cx));
                let has_cloud = self.global_saves.remembered().is_some();
                let has_configured = !self.global_saves.data.sets.is_empty();
                let has_autosync = self.save_sync.automatic || self.save_sync.restore_enabled();
                if !has_cloud || !has_configured || !has_autosync {
                    let h = &s().save_center;
                    let step_state = |done: bool, prev_done: bool| {
                        if done {
                            crate::controls::StepState::Done
                        } else if prev_done {
                            crate::controls::StepState::Active
                        } else {
                            crate::controls::StepState::Pending
                        }
                    };
                    let steps = vec![
                        crate::controls::StepperStep::new(
                            h.step_connect_cloud,
                            step_state(has_cloud, true),
                        ),
                        crate::controls::StepperStep::new(
                            h.step_find_saves,
                            step_state(has_configured, has_cloud),
                        ),
                        crate::controls::StepperStep::new(
                            h.step_auto_sync,
                            step_state(has_autosync, has_cloud && has_configured),
                        ),
                    ];
                    let stepper = crate::controls::GuidedStepper::new("saves-onboarding-stepper", steps)
                        .motion(self.motion_enabled(cx));
                    let cta = if !has_cloud {
                        Some(
                            Button::new("saves-onboard-connect")
                                .small()
                                .primary()
                                .icon(icon("cloud", theme::ICON_SM))
                                .label(h.step_connect_cloud)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.navigate_saves(Tab::Remote, cx);
                                })),
                        )
                    } else {
                        None
                    };
                    body = body.child(
                        col()
                            .gap(px(theme::SPACE_SM))
                            .p(px(theme::SPACE_LG))
                            .rounded(px(theme::RADIUS_MD))
                            .bg(rgb(theme::surface_container_low()))
                            .border_1()
                            .border_color(rgba(theme::card_border()))
                            .child(
                                row()
                                    .items_center()
                                    .gap(px(theme::SPACE_MD))
                                    .child(div().flex_1().min_w_0().child(stepper))
                                    .children(cta),
                            ),
                    );
                }
                if self.global_saves.data.pending || self.save_restore.has_queue() {
                    body = body.child(
                        Button::new("global-recover")
                            .icon(icon("triangle-alert", theme::ICON_SM))
                            .label(if self.global_saves.data.pending {
                                s().save_restore.recover
                            } else {
                                s().save_restore.apply
                            })
                            .on_click(
                                cx.listener(|this, _, _, cx| this.navigate_saves(Tab::Restore, cx)),
                            ),
                    );
                }
                if !self.global_saves.incoming.is_empty() {
                    body = body.child(self.imported_actions(cx));
                }
                let field = if let Some(existing) = self.global_saves.filter_input.clone() {
                    existing
                } else {
                    let input = cx.new(|cx| InputState::new(window, cx).placeholder(c.search));
                    cx.subscribe(&input, |this, input, event: &gpui_kit::component::input::InputEvent, cx| {
                        if matches!(event, gpui_kit::component::input::InputEvent::Change) {
                            let current = input.read(cx).value().trim().to_lowercase();
                            if this.global_saves.filter != current {
                                this.global_saves.filter = current;
                                this.global_saves.page = 0;
                                cx.notify();
                            }
                        }
                    })
                    .detach();
                    self.global_saves.filter_input = Some(input.clone());
                    input
                };
                if self.save_relink.search_input.is_none() && self.global_saves.checked_sets().len() == 1 {
                    let relink_input = cx.new(|cx| InputState::new(window, cx).placeholder(c.search));
                    cx.subscribe(
                        &relink_input,
                        |this, input, event: &gpui_kit::component::input::InputEvent, cx| {
                            if matches!(event, gpui_kit::component::input::InputEvent::Change) {
                                let current = input.read(cx).value().to_string();
                                if this.save_relink.search != current {
                                    this.save_relink.search = current;
                                    this.save_relink.page = 0;
                                    cx.notify();
                                }
                            }
                        },
                    )
                    .detach();
                    self.save_relink.search_input = Some(relink_input);
                }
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

                let g = &self.global_saves;
                let toolbar = col()
                    .gap(px(theme::SPACE_SM))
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
                            .child(Button::new("global-find").ghost().label(c.search).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.global_saves.filter =
                                        field_click.read(cx).value().trim().to_lowercase();
                                    this.global_saves.page = 0;
                                    cx.notify()
                                }),
                            ))
                            .child(
                                Button::new("global-reload")
                                    .ghost()
                                    .icon(icon("refresh-cw", theme::ICON_SM))
                                    .tooltip(c.refresh)
                                    .disabled(busy)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.refresh_global_saves(cx)),
                                    ),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(theme::SPACE_SM))
                            .flex_wrap()
                            .items_center()
                            .child(
                                Button::new("global-unset")
                                    .small()
                                    .label(format!("{} · {}", hub.unset, unconfigured.len()))
                                    .when(g.unset_only, |b| b.primary())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let g = &mut this.global_saves;
                                        g.unset_only = !g.unset_only;
                                        g.page = 0;
                                        cx.notify()
                                    })),
                            )
                            .child(
                                Button::new("global-paths")
                                    .small()
                                    .ghost()
                                    .label(c.location)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let g = &mut this.global_saves;
                                        g.show_paths = !g.show_paths;
                                        cx.notify()
                                    })),
                            )
                            .child(div().flex_1())
                            .child(self.route_button(
                                "global-history",
                                s().saves.history,
                                "clock-3",
                                Tab::History,
                                cx,
                            ))
                            .child(self.route_button(
                                "global-tools",
                                hub.tools,
                                "sliders-horizontal",
                                Tab::Tools,
                                cx,
                            )),
                    )
                    .when(!g.checked.is_empty(), |d| {
                        d.child(
                            row()
                                .items_center()
                                .flex_wrap()
                                .gap(px(theme::SPACE_SM))
                                .child(
                                    Button::new("global-clear")
                                        .ghost()
                                        .small()
                                        .label(format!("{} · {}", hub.clear, g.checked.len()))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.global_saves.clear_selection();
                                            cx.notify()
                                        })),
                                )
                                .when_some(eta_label, |r, label| r.child(muted(label)))
                                .child(div().flex_1())
                                .child(self.route_button(
                                    "global-copy",
                                    hub.copy,
                                    "package",
                                    Tab::Copy,
                                    cx,
                                ))
                                .child(
                                    Button::new("global-selected")
                                        .primary()
                                        .label(t.backup_selected)
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.collect_saves(
                                                this.global_saves.checked.clone(),
                                                None,
                                                true,
                                                cx,
                                            )
                                        })),
                                ),
                        )
                    });
                body = body.child(toolbar);

                let f = &self.global_saves.filter;
                let mut list = col().gap(px(theme::SPACE_SM));
                let game_indices: BTreeMap<_, _> = self
                    .games()
                    .iter()
                    .enumerate()
                    .map(|(i, g)| ((std::path::Path::new(&g.container), g.id.as_str()), i))
                    .collect();
                let mut profiles: Vec<_> = g
                    .data
                    .sets
                    .iter()
                    .filter(|_| !g.unset_only)
                    .filter(|(key, v)| {
                        let g = &v.target.game;
                        let container_label = g.container_label.as_deref().unwrap_or(t.unbound);
                        let search_blob = format!(
                            "{} · {} · {} · {}",
                            g.title,
                            container_label,
                            g.backend,
                            short_id(key)
                        );
                        search_blob.to_lowercase().contains(f.as_str())
                    })
                    .collect();
                profiles.sort_by_key(|(_, v)| &v.target.game.title);
                let filtered_unconfigured: Vec<usize> = unconfigured
                    .into_iter()
                    .filter(|index| {
                        self.games()[*index]
                            .title
                            .to_lowercase()
                            .contains(f.as_str())
                    })
                    .collect();
                let total = profiles.len() + filtered_unconfigured.len();
                let current_page = self.global_saves.pager(Pager::Main, total);
                let mut cursor = 0;
                for (key, v) in profiles {
                    let g = &v.target.game;
                    let container_label = g.container_label.as_deref().unwrap_or(t.unbound);
                    let n = cursor;
                    cursor += 1;
                    if n / 50 != current_page {
                        continue;
                    }
                    let id = key.clone();
                    let checked = self.global_saves.checked.contains(key);
                    let installed = v
                        .container
                        .as_deref()
                        .zip(v.entry.as_deref())
                        .and_then(|pair| game_indices.get(&pair).copied());
                    let mut label = format!("{} · {}", container_label, g.backend);
                    if let Some(account) = &g.account {
                        label.push_str(&format!(" · {account}"));
                    }
                    if self.global_saves.show_paths {
                        label.push_str(&format!(" · {}", short_id(key)));
                    }
                    let mut card_col = col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(theme::SPACE_XS))
                        .child(
                            div()
                                .typ(theme::TypeRole::TitleMedium)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme::text()))
                                .truncate()
                                .child(g.title.clone()),
                        )
                        .child(muted(label).truncate().typ(theme::TypeRole::LabelMedium));
                    let stamp = v
                        .latest_ms
                        .map(minute)
                        .unwrap_or_else(|| s().saves.no_history.into());
                    let problem = v.target.sources.as_ref().err();
                    let (state, tone) = problem.map_or_else(
                        || self.global_saves.backup_state(key, v),
                        |p| (reason(p), theme::warning_fg()),
                    );
                    let automatic = v.automatic.filter(|_| v.container.is_some());
                    let status = col()
                        .gap(px(theme::SPACE_XS))
                        .w(px(184.))
                        .child(
                            div()
                                .typ(theme::TypeRole::LabelLarge)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(tone))
                                .child(state),
                        )
                        .when(v.latest_ms.is_some() || problem.is_some(), |d| d.child(muted(stamp).typ(theme::TypeRole::LabelMedium)))
                        .when_some(automatic, |d, on| {
                            d.child(
                                muted(if on { hub.auto_on } else { hub.auto_off })
                                    .typ(theme::TypeRole::LabelMedium),
                            )
                        })
                        .when_some(v.upload_label(), |d, label| {
                            d.child(muted(label).typ(theme::TypeRole::LabelMedium))
                        });
                    for path in v.paths.iter().filter(|_| self.global_saves.show_paths) {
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
                            .items_center()
                            .flex_wrap()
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
                            .child(self.save_cover(installed, cx))
                            .child(card_col.min_w(px(120.)))
                            .child(status)
                            .child(self.profile_actions(n, key, v, installed, cx)),
                    );
                }

                for index in filtered_unconfigured {
                    let game = &self.games()[index];
                    let n = cursor;
                    cursor += 1;
                    if n / 50 != current_page {
                        continue;
                    }
                    let label = self
                        .bottles
                        .iter()
                        .find(|b| b.path == game.container)
                        .map(|b| b.name.clone())
                        .unwrap_or_default();
                    list = list.child(
                        row()
                            .items_center()
                            .gap(px(theme::SPACE_MD))
                            .p(px(theme::SPACE_LG))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(theme::card_bg_subtle()))
                            .child(div().w(px(18.)))
                            .child(self.save_cover(Some(index), cx))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::BodyLarge)
                                            .text_color(rgb(theme::text()))
                                            .truncate()
                                            .child(game.title.clone()),
                                    )
                                    .child(muted(format!("{} · {}", hub.unset, label))),
                            )
                            .child(self.setup_button(index, cx)),
                    );
                }
                if total == 0 && !busy {
                    list = list.child(muted(if f.is_empty() {
                        s().saves.no_history
                    } else {
                        c.unavailable
                    }));
                }
                body = body
                    .when(g.checked.len() == 1, |d| {
                        d.child(self.save_relink_controls(cx))
                    })
                    .child(list)
                    .child(self.save_pager(Pager::Main, total, cx));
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
                    body = body
                        .child(self.version_actions(cx))
                        .child(detail_col.child(self.save_pager(Pager::Items, b.items.len(), cx)));
                }

                if (self.global_saves.checked.is_empty()
                    && selected_version.is_none()
                    && !self.global_saves.data.batches.is_empty())
                    || self.global_saves.selected_batch.is_some()
                {
                    body = body.child(section_card(hub.batch, None, batches_body));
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
                    versions_body = col().gap(px(theme::SPACE_SM)).child(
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
                    let copy_id = id.clone();
                    let restore_id = id.clone();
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
                            .when(v.safety, |r| r.child(muted(s().save_packs.safety_copy)))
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
                            .child(
                                Button::new(("history-copy", i))
                                    .ghost()
                                    .small()
                                    .label(hub.copy)
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.save_version_action(copy_id.clone(), false, cx);
                                    })),
                            )
                            .child(
                                Button::new(("history-restore", i))
                                    .small()
                                    .label(hub.restore)
                                    .disabled(busy || self.save_restore.busy())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.save_version_action(restore_id.clone(), true, cx);
                                    })),
                            ),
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
                    versions_body = col()
                        .gap(px(theme::SPACE_SM))
                        .child(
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
                                                    hub.remove_pin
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
                                                            note: pin_note
                                                                .read(cx)
                                                                .value()
                                                                .to_string(),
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
                                                            note: field
                                                                .read(cx)
                                                                .value()
                                                                .to_string(),
                                                        },
                                                        cx,
                                                    )
                                                })),
                                        ),
                                ),
                        )
                        .child(versions_body);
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
                        for id in ids.into_iter().skip(self.global_saves.pager(Pager::Main, count) * 50).take(50) {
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

                let remote_busy = self.remote_busy();
                let usage = self.remote_usage();
                let mut remote_body = col()
                    .gap(px(theme::SPACE_MD))
                    .child(muted(t.remote_clean_hint))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(theme::SPACE_SM))
                            .child(
                                Button::new("global-remote-cache")
                                    .label(t.clear_remote_cache)
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let root = this.global_store_root();
                                        this.global_job(cx, move || {
                                            let repo = Repository::open(root?)?;
                                            maltoria_saves::remote::clear_metadata_cache(&repo)?;
                                            Ok(ResultPage::Data(inventory(&repo)?))
                                        })
                                    })),
                            )
                            .child(
                                Button::new("global-remote-usage")
                                    .label(t.remote_usage_action)
                                    .disabled(busy || remote_busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.check_remote_usage(cx);
                                        if this.remote_usage().is_none() && !this.remote_busy() {
                                            this.navigate_saves(Tab::Remote, cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new("global-open-remote")
                                    .label(t.open_remote_clean)
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.navigate_saves(Tab::Remote, cx)
                                    })),
                            ),
                    );
                if let Some(usage) = usage {
                    remote_body = remote_body.child(muted(s().save_remote.usage_summary(
                        &usage.games.to_string(),
                        &usage.history.to_string(),
                        &usage.data_objects.to_string(),
                        &bytes(usage.data_bytes),
                    )));
                }
                body = body.child(section_card(
                    t.remote_usage_action,
                    Some(t.remote_clean_hint.into()),
                    remote_body,
                ));
            }
        }

        let motion = self.motion_enabled(cx);
        let page = gpui_kit::base::Presence::new(ElementId::from(("save-task-enter", self.global_saves.tab as usize)), true)
            .transition(self.timing(theme::DURATION_SHORT_4, cx)).sample(window, cx);
        let progress = gpui_kit::base::Presence::new("save-progress", busy)
            .transition(self.timing(theme::DURATION_SHORT_4, cx)).sample(window,cx);
        let task_body = if motion && page.progress < 1.0 {
            gpui_kit::base::MotionReveal::new("save-task-mask", page.progress, body.opacity(page.progress).into_any_element()).into_any_element()
        } else { body.into_any_element() };
        col()
            .size_full()
            .min_h_0()
            .child(header_band)
            .child(div().when(busy, |b| b.opacity(progress.progress)).children(banners))
            .child(self.flex_scroll(self.global_saves.tab.scroll_id(), task_body, cx))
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
    fn transfer_and_restore_keep_exact_selections_separate() {
        let mut state = super::GlobalSaves::default();
        state.checked.insert("other".into());
        state.selected_version = Some("old".into());
        state.imported_versions(vec!["first".into(), "second".into()]);
        state.remote_for_migration("fixture".into(), ["first".into()].into());
        assert!(state.remote_tab_active());
        assert!(!state.exporting());
        assert!(state.selected_snapshots().is_empty());
        assert!(state.checked.is_empty());
        state.finish_imports(&["other".into()].into());
        assert_eq!(state.incoming.len(), 2);
        state.finish_imports(&["first".into()].into());
        state.home();
        assert_eq!(state.incoming, ["second"]);
        assert!(!state.remote_tab_active());
    }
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
            assert!(this.global_saves_open());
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
        // Traverse both transfer directions with a real (unbound) snapshot.
        // Rendering a destination must never start an upload or a restore.
        w.update(cx, |this, _, cx| {
            this.save_version_action(snap.id.clone(), false, cx);
            assert_eq!(this.global_saves.selected_snapshots(), [snap.id.clone()]);
            assert!(this.global_saves.selected_batch.is_none());
            assert!(this.global_saves.exporting());
        })
        .unwrap();
        for tab in [
            super::Tab::Packs,
            super::Tab::Copy,
            super::Tab::Remote,
            super::Tab::Library,
            super::Tab::Find,
            super::Tab::Remote,
            super::Tab::Transfer,
            super::Tab::Tools,
            super::Tab::Clean,
        ] {
            w.update(cx, |this, _, cx| {
                this.navigate_saves(tab, cx);
                if tab == super::Tab::Find {
                    assert!(!this.global_saves.exporting());
                    assert!(this.global_saves.selected_snapshots().is_empty());
                }
            })
            .unwrap();
            cx.update_window(w.into(), |_, win, cx| win.draw(cx).clear(cx))
                .unwrap();
        }
        // "Upload latest backups" selects every set but only opens the page.
        w.update(cx, |this, _, cx| {
            this.navigate_saves(super::Tab::Transfer, cx);
            this.upload_all_latest(cx);
            assert!(this.global_saves.remote_tab_active() && this.global_saves.exporting());
            assert_eq!(this.global_saves.selected_snapshots(), [snap.id.clone()]);
            assert!(this.save_remote_in_flight.is_none() && this.save_backup.task.is_none());
        })
        .unwrap();
        assert_eq!(repo.list_snapshots().unwrap().len(), 1);
        assert!(!repo.root().join("restores").exists());
    }
}
