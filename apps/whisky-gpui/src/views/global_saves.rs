//! The save catalog outlives the visible library, and imported snapshots may
//! have no installation at all. Never derive the inventory from visible cards.
use crate::{
    controls::{col, muted, row},
    i18n::s,
    state::WhiskyApp,
    theme,
};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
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
    tab: Tab,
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
}
impl GlobalSaves {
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
    Completed(Inventory, Batch),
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
fn stage(p: Stage) -> &'static str {
    let t = &s().global_saves;
    match p {
        Stage::Enumerate => t.enumerate,
        Stage::Hash => t.hash,
        Stage::Write => t.write,
        Stage::Verify => t.verify,
    }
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
                    Ok(ResultPage::Completed(data, b)) => {
                        g.data = data;
                        g.selected_batch = Some(b);
                        g.selected_version = None;
                        g.tab = Tab::History;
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
    fn run_global_batch(&mut self, ids: HashSet<String>, confirmed: bool, cx: &mut Context<Self>) {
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
                if let Some(v) =
                    smol::block_on(smol::future::race(async { rx.recv().await.ok() }, async {
                        smol::Timer::after(timeout).await;
                        None
                    }))
                    && v.key.container == key.0.to_string_lossy()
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
                confirm_large: if confirmed { ids } else { HashSet::new() },
            };
            let mut checked: Option<(String, Instant)> = None;
            let b = batch::run(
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
            Ok(ResultPage::Completed(inventory(&repo)?, b))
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
        let mut tabs = row().gap(px(theme::SPACE_SM)).flex_wrap();
        for (i, (tab, title)) in [
            (Tab::Library, t.title),
            (Tab::History, s().saves.history),
            (Tab::Clean, t.clean),
            (Tab::Packs, t.pack_tab),
            (Tab::Restore, t.restore_tab),
            (Tab::Remote, t.remote_tab),
        ]
        .into_iter()
        .enumerate()
        {
            tabs = tabs.child(
                Button::new(("global-save-tab", i))
                    .small()
                    .label(title)
                    .when(self.global_saves.tab == tab, |b| b.primary())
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
        let mut body = col().gap(px(theme::SPACE_MD));
        if self.demo {
            return body.child(muted(c.unavailable)).into_any_element();
        }
        let busy = self.global_saves.busy;
        let selected_version = self.global_saves.selected_version.clone();
        if busy {
            body = body.child(muted(c.processing));
            if let Some(cancel) = self.global_saves.cancel.clone() {
                let p = self.global_saves.progress.lock().ok().and_then(|p| *p);
                if let Some((i, n, p)) = p {
                    body = body.child(muted(format!(
                        "{i}/{n} · {} · {} · {}",
                        stage(p.stage),
                        p.files,
                        bytes(p.bytes)
                    )))
                }
                body = body.child(Button::new("global-stop").label(c.cancel).on_click(
                    cx.listener(move |_, _, _, _| cancel.store(true, Ordering::Release)),
                ));
            }
        }
        if let Some(e) = &self.global_saves.error {
            body = body.child(muted(e.clone()))
        }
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
                body =
                    body.child(
                        row()
                            .gap(px(theme::SPACE_SM))
                            .child(div().flex_1().child(Input::new(&field)))
                            .child(Button::new("global-find").label(c.search).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.global_saves.filter =
                                        field.read(cx).value().trim().to_lowercase();
                                    this.global_saves.page = 0;
                                    cx.notify()
                                }),
                            )),
                    );
                body = body.child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .flex_wrap()
                        .child(
                            Button::new("global-reload")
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
                                        false,
                                        cx,
                                    )
                                })),
                        )
                        .child(
                            Button::new("global-all")
                                .label(t.backup_all)
                                .primary()
                                .disabled(busy || self.global_saves.data.sets.is_empty())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.run_global_batch(
                                        this.global_saves.data.sets.keys().cloned().collect(),
                                        false,
                                        cx,
                                    )
                                })),
                        ),
                );
                body = body.child(muted(t.free_space(&bytes(self.global_saves.data.free))));
                if self.global_saves.data.damaged > 0 {
                    body = body.child(muted(t.legacy_damaged(self.global_saves.data.damaged)))
                }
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
                    if total > 0 {
                        body = body.child(muted(
                            t.eta((selected * b.elapsed_ms as u128).div_ceil(total * 1000)),
                        ))
                    }
                }
                let f = &self.global_saves.filter;
                let mut total = 0;
                for (key, v) in &self.global_saves.data.sets {
                    let g = &v.target.game;
                    let label = format!(
                        "{} · {} · {} · {}",
                        g.title,
                        g.container_label.as_deref().unwrap_or(t.unbound),
                        g.backend,
                        &key[..8]
                    );
                    if !label.to_lowercase().contains(f.as_str()) {
                        continue;
                    }
                    let n = total;
                    total += 1;
                    if n / 50 != self.global_saves.page {
                        continue;
                    }
                    let id = key.clone();
                    let b = Button::new(("global-set", n))
                        .label(label)
                        .when(self.global_saves.checked.contains(key), |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let g = &mut this.global_saves;
                            if !g.checked.remove(&id) {
                                g.checked.insert(id.clone());
                            }
                            g.selected_version = None;
                            g.selected_batch = None;
                            cx.notify()
                        }));
                    let mut line = col().child(b);
                    if let Err(r) = &v.target.sources {
                        line = line.child(muted(reason(r)))
                    }
                    for path in &v.paths {
                        line = line.child(muted(path.clone()))
                    }
                    body = body.child(line);
                }
                body = body
                    .child(self.save_pager(total, cx))
                    .child(self.save_relink_controls(cx));
            }
            Tab::History => {
                for (i, b) in self
                    .global_saves
                    .data
                    .batches
                    .iter()
                    .enumerate()
                    .skip(self.global_saves.page * 50)
                    .take(50)
                {
                    let batch = b.clone();
                    body = body.child(
                        Button::new(("global-batch", i))
                            .label(format!(
                                "{} · {} · {}",
                                date(b.created_ms),
                                b.items.len(),
                                if b.complete() { c.done } else { t.partial }
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.global_saves.selected_batch = Some(batch.clone());
                                this.global_saves.selected_version = None;
                                cx.notify()
                            })),
                    );
                }
                if let Some(b) = &self.global_saves.selected_batch {
                    let retry: HashSet<_> = b.retry_sets().into_iter().collect();
                    body = body.child(
                        Button::new("global-retry")
                            .label(c.retry)
                            .disabled(busy || retry.is_empty())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.run_global_batch(retry.clone(), false, cx)
                            })),
                    );
                    for (i, item) in b
                        .items
                        .iter()
                        .enumerate()
                        .skip(self.global_saves.page * 50)
                        .take(50)
                    {
                        let id = item.game.set_id.clone();
                        let label = format!(
                            "{} · {} · {} · {} · {} / {}",
                            item.game.title,
                            status(&item.status),
                            item.reason.as_ref().map_or("", reason),
                            item.snapshot_ms.map(date).unwrap_or_default(),
                            bytes(item.scanned),
                            bytes(item.new_bytes)
                        );
                        let mut line = col().child(muted(label));
                        if matches!(item.reason, Some(Reason::Large | Reason::Growth)) {
                            if let Some(row) = self.global_saves.data.sets.get(&id) {
                                for p in &row.paths {
                                    line = line.child(muted(p.clone()))
                                }
                            }
                            line = line.child(
                                Button::new(("global-approve", i))
                                    .label(t.confirm_large)
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.run_global_batch([id.clone()].into(), true, cx)
                                    })),
                            );
                        }
                        body = body.child(line);
                    }
                }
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
                let count = versions
                    .len()
                    .max(self.global_saves.data.batches.len())
                    .max(
                        self.global_saves
                            .selected_batch
                            .as_ref()
                            .map_or(0, |b| b.items.len()),
                    );
                for (i, v) in versions
                    .into_iter()
                    .enumerate()
                    .skip(self.global_saves.page * 50)
                    .take(50)
                {
                    let id = v.id.clone();
                    body = body.child(
                        Button::new(("global-version", i))
                            .label(format!("{} · {} · {}", v.title, date(v.date), &v.id[..8]))
                            .when(selected_version.as_ref() == Some(&id), |b| b.primary())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.global_saves.selected_version = Some(id.clone());
                                this.global_saves.selected_batch = None;
                                this.global_saves.note_input = None;
                                cx.notify()
                            })),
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
                    body = body.child(
                        Button::new("global-mark")
                            .label(if mark.pinned {
                                s().saves.unpin
                            } else {
                                t.pin_version
                            })
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.mark_global_version(key.clone(), pin.clone(), cx)
                            })),
                    );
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
                    body = body.child(
                        row().child(div().flex_1().child(Input::new(&field))).child(
                            Button::new("global-note")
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
                    );
                }
                body = body.child(self.save_pager(count, cx));
            }
            Tab::Clean => {
                body = body.child(
                    Button::new("global-integrity")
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
                    body = body.child(muted(
                        t.audit_result(a.damaged_manifests.len(), a.damaged_objects.len()),
                    ));
                    let count = ids.len();
                    for id in ids.into_iter().skip(self.global_saves.page * 50).take(50) {
                        body = body.child(muted(id))
                    }
                    body = body.child(self.save_pager(count, cx));
                }
                let keep = self.global_saves.keep_automatic.unwrap_or(10);
                let mut choices = row().flex_wrap().gap(px(theme::SPACE_SM));
                for n in [3usize, 10, 30] {
                    choices = choices.child(
                        Button::new(("global-keep", n))
                            .small()
                            .label(t.keep_auto(n))
                            .when(keep == n, |b| b.primary())
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.global_saves.keep_automatic = Some(n);
                                this.global_saves.review = None;
                                cx.notify()
                            })),
                    );
                }
                body = body.child(muted(t.retention_hint)).child(choices).child(
                    Button::new("global-gc-review")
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
                );
                if let Some(r) = self.global_saves.review.clone() {
                    body = body
                        .child(muted(t.cleanup_estimate(
                            &bytes(r.purge_bytes),
                            &bytes(r.quarantine_bytes),
                            r.snapshot_ids.len().to_string().as_str(),
                        )))
                        .child(
                            Button::new("global-gc-apply")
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
                        );
                }
            }
        }
        col()
            .size_full()
            .id("global-saves-scroll")
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .gap(px(theme::SPACE_LG))
            .p(px(theme::SPACE_XL))
            .child(tabs)
            .child(body)
            .into_any_element()
    }
    fn save_pager(&self, count: usize, cx: &Context<Self>) -> AnyElement {
        let p = self.global_saves.page;
        row()
            .gap(px(theme::SPACE_SM))
            .when(p > 0, |r| {
                r.child(
                    Button::new("save-global-prev")
                        .label(s().common.previous_page)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.global_saves.page = this.global_saves.page.saturating_sub(1);
                            cx.notify()
                        })),
                )
            })
            .when((p + 1) * 50 < count, |r| {
                r.child(
                    Button::new("save-global-next")
                        .label(s().common.next_page)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.global_saves.page += 1;
                            cx.notify()
                        })),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{batch, GameIdentity, Repository, Status, Trigger, WhiskyApp};
    use std::path::PathBuf;
    use gpui_kit::AppContext as _;
    use crate::state::PreviewSheet;
    use maltoria_saves::{Location, Source, new_id};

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
        cx.run_until_parked();
        cx.update_window(w.into(), |_, win, cx| win.draw(cx).clear(cx))
            .unwrap();
        w.update(cx, |this, _, cx| {
            assert!(this.preview.sheet == Some(PreviewSheet::GlobalSaves));
            assert_eq!(this.global_saves.set_count(), 1);
            this.run_global_batch([g.set_id.clone()].into(), false, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(w.into(), |_, win, cx| win.draw(cx).clear(cx))
            .unwrap();
        w.update(cx, |this, _, cx| {
            let b = this.global_saves.selected_batch.as_ref().unwrap();
            assert_eq!(b.items[0].status, Status::Previous);
            assert_eq!(b.items[0].snapshot_ms, Some(snap.created_ms));
            let ids = b.retry_sets().into_iter().collect();
            this.run_global_batch(ids, false, cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(batch::list(&repo).unwrap().len(), 2);
    }
}
