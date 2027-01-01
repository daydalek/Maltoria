//! Portable catalogue, independent of source bottle paths and OAuth sessions.
use super::*;
use crate::{bridge::dto::MetadataDto, model::Game, translation::format_bytes_human as bytes};
use gpui_kit::component::switch::Switch;
use maltoria_saves::{
    Repository,
    archive_install::portable::Tree,
    identity::{EntryKey, Registry},
    pack::{
        GameSelection,
        library::{Output, Reader},
    },
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type Sets = BTreeMap<String, Vec<String>>;
type Bundle = Reader<Catalog>;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Profile {
    title: String,
    metadata: Option<MetadataDto>,
    tags: Vec<String>,
    hidden: bool,
    rating: Option<u8>,
    play_status: Option<String>,
    play_time: Option<u64>,
    daily_play_time: BTreeMap<String, f64>,
    last_played: Option<u64>,
    last_session_ended_at: Option<u64>,
}

impl Profile {
    pub(super) fn game(g: &Game) -> Self {
        let mut metadata = g.metadata.clone();
        if let Some(m) = &mut metadata {
            // Never copy provider auth state, file URLs or local artwork paths.
            m.extra.retain(|k, v| {
                matches!(k.as_str(), "source" | "sourceID") && v.as_str().is_some_and(portable_id)
            });
            for c in m.characters.iter_mut().flatten() {
                c.image_url = None;
            }
        }
        Self {
            title: g.title.clone(),
            metadata,
            tags: g.tags.clone(),
            hidden: g.hidden,
            rating: g.rating,
            play_status: g.play_status.map(|v| v.wire().into()),
            play_time: g.play_time,
            daily_play_time: g.daily_play_time.clone(),
            last_played: g.last_played,
            last_session_ended_at: g.last_session_ended_at,
        }
    }
    /// Registration consumes a portable local value only. Invalid or
    /// oversized decorations must never prevent installing the game.
    pub(super) fn cloud_install_value(game: &Game) -> Option<serde_json::Value> {
        let profile = Self::game(game);
        if !profile.valid() || profile.title.len() > 240 {
            return None;
        }
        serde_json::to_value(profile).ok()
    }

    fn valid(&self) -> bool {
        valid_title(&self.title)
            && self.rating.is_none_or(|v| v <= 10)
            && self
                .play_status
                .as_deref()
                .is_none_or(|s| crate::model::PlayStatus::from_wire(s).is_some())
            && self.tags.len() <= 32
            && self.tags.iter().all(|tag| tag.split_whitespace().collect::<Vec<_>>().join(" ") == *tag)
            && self.tags.iter().map(|tag| maltoria_saves::folded_path(tag))
                .collect::<BTreeSet<_>>().len() == self.tags.len()
            && self
                .tags
                .iter()
                .all(|t| valid_title(t) && t.chars().count() <= 32)
            && self.play_time.unwrap_or_default() < (1 << 42)
            && self.last_played.unwrap_or_default() < 253402300800
            && self.last_session_ended_at.unwrap_or_default() < 253402300800
            && self.daily_play_time.iter().all(|(d, v)| {
                d.len() == 10
                    && chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok()
                    && (0.0..=1e9).contains(v)
            })
            && self.metadata.as_ref().is_none_or(|m| {
                m.extra.iter().all(|(k, v)| {
                    matches!(k.as_str(), "source" | "sourceID")
                        && v.as_str().is_some_and(portable_id)
                }) && m.characters.iter().flatten().all(|c| c.image_url.is_none())
            })
            && serde_json::to_vec(self).is_ok_and(|b| b.len() <= 512 * 1024)
    }
}
fn portable_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    // Stable across re-export, independent of display name and destination.
    key: String,
    title: String,
    bottle: String,
    profile: Option<Profile>,
    objects: Vec<archive::RemoteObject>,
    sets: Sets,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    works: Vec<Record>,
    detached: Sets,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Link {
    record: Record,
    // All paths and binding IDs below are generated on the receiving machine.
    path: PathBuf,
    fingerprint: String,
    bytes: u64,
    binding: Option<Binding>,
    embedded: Vec<String>,
}
impl Link {
    pub(super) fn unlink(&mut self) {
        self.binding = None;
        self.record.objects.clear();
    }
    pub(super) fn metadata(&self) -> Option<MetadataDto> {
        self.record.profile.as_ref()?.metadata.clone()
    }
    pub(super) fn binding(&self) -> Option<Binding> {
        self.binding
            .as_ref()
            .filter(|b| b.verify().is_ok())
            .cloned()
    }
    pub(super) fn profile(&self) -> Option<serde_json::Value> {
        self.record.profile.as_ref().map(|p| serde_json::json!(p))
    }
    fn fresh(&self) -> io::Result<Bundle> {
        let r = Bundle::open(&self.path)?;
        if r.fingerprint() != self.fingerprint {
            return Err(invalid());
        }
        Ok(r)
    }
}
#[derive(Debug)]
struct InvalidExportProfile(String);
impl std::fmt::Display for InvalidExportProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid migration profile")
    }
}
impl std::error::Error for InvalidExportProfile {}
/// Titles whose save history cannot be packed: too large, too long or damaged.
#[derive(Debug)]
struct InvalidExportSaves(Vec<String>);
impl std::fmt::Display for InvalidExportSaves {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("save history cannot be exported")
    }
}
impl std::error::Error for InvalidExportSaves {}
/// Explain a failed review. Any other cause keeps the original error.
fn explain_saves(plan: &Plan, repo: &Repository, cancel: &AtomicBool, error: io::Error) -> io::Error {
    if matches!(
        error.kind(),
        io::ErrorKind::AlreadyExists | io::ErrorKind::StorageFull | io::ErrorKind::Interrupted
    ) {
        return error;
    }
    let mut titles = BTreeSet::new();
    for set in &plan.history {
        if cancel.load(Ordering::Relaxed) {
            return io::ErrorKind::Interrupted.into();
        }
        if maltoria_saves::pack::preflight(std::slice::from_ref(set), repo)
            .is_ok_and(|r| r.missing.is_empty())
        {
            continue;
        }
        let title = plan
            .records
            .works
            .iter()
            .find(|w| w.sets.contains_key(&set.game_id))
            .map(|w| w.title.clone())
            .or_else(|| {
                let id = set.snapshot_ids.last()?;
                Some(repo.read_snapshot(id).ok()?.game.title)
            })
            .unwrap_or_else(|| set.game_id.chars().take(8).collect());
        titles.insert(title.chars().take(100).collect());
    }
    if titles.is_empty() {
        error
    } else {
        io::Error::other(InvalidExportSaves(titles.into_iter().collect()))
    }
}
fn export_error(error: &io::Error) -> String {
    let t = &s().migration;
    let inner = error.get_ref();
    if let Some(bad) = inner.and_then(|e| e.downcast_ref::<InvalidExportProfile>()) {
        return t.preview_invalid(&bad.0);
    }
    if let Some(bad) = inner.and_then(|e| e.downcast_ref::<InvalidExportSaves>()) {
        let mut titles = bad.0.iter().take(3).cloned().collect::<Vec<_>>().join(" · ");
        if bad.0.len() > 3 {
            titles.push_str(&format!(" +{}", bad.0.len() - 3));
        }
        return t.saves_invalid(&titles);
    }
    t.failed.into()
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
impl Catalog {
    fn verify(&self) -> io::Result<()> {
        let mut keys = BTreeSet::new();
        if self.works.len() > 4096 || (self.works.is_empty() && self.detached.is_empty()) {
            return Err(invalid());
        }
        for w in &self.works {
            if !keys.insert(&w.key)
                || !maltoria_saves::is_hash(&w.key)
                || !valid_title(&w.title)
                || !valid_title(&w.bottle)
                || w.profile
                    .as_ref()
                    .is_some_and(|p| !p.valid() || p.title != w.title)
            {
                return Err(invalid());
            }
            if !w.objects.is_empty() {
                Binding::new(w.objects.clone())?;
            }
        }
        let mut ids = BTreeSet::new();
        for (k, versions) in self
            .works
            .iter()
            .flat_map(|w| &w.sets)
            .chain(&self.detached)
        {
            if !maltoria_saves::is_id(k)
                || !ids.insert(k)
                || versions.is_empty()
                || versions
                    .iter()
                    .any(|v| !maltoria_saves::is_id(v) || !ids.insert(v))
            {
                return Err(invalid());
            }
        }
        Ok(())
    }
}
struct Plan {
    records: Catalog,
    trees: BTreeMap<String, Tree>,
    unavailable: Vec<String>,
    history: Vec<GameSelection>,
}
fn game_key(g: &Game) -> String {
    EntryKey {
        container: g.container.clone(),
        entry: g.id.clone(),
    }
    .legacy_key()
}

fn plan(
    games: Vec<Game>,
    bottles: BTreeMap<String, String>,
    works: Vec<CloudWork>,
    store: BindingStore,
    repo: &Repository,
    options: Options,
    cancel: &AtomicBool,
) -> io::Result<Plan> {
    let registry = Registry::read(repo.root())?;
    let mut pending = Sets::new();
    for snap in repo.list_snapshots()? {
        pending.entry(snap.game.set_id).or_default().push(snap.id);
    }
    let history = if options.saves {
        pending
            .iter()
            .map(|(set, ids)| GameSelection {
                game_id: set.clone(),
                snapshot_ids: ids.clone(),
            })
            .collect()
    } else {
        vec![]
    };
    let mut works = works;
    let mut records = Catalog {
        works: vec![],
        detached: Sets::new(),
    };
    let mut unavailable = vec![];
    let mut trees = BTreeMap::new();
    for game in games {
        if game.is_launcher {
            continue;
        }
        let local = game_key(&game);
        let linked = works
            .iter()
            .position(|w| {
                w.container == game.container
                    && w.directory.is_some()
                    && w.directory == game.folder_path
            })
            .map(|i| works.remove(i));
        let old = linked.as_ref().and_then(|w| w.migration.as_ref());
        let mut sets = old.map(|l| l.record.sets.clone()).unwrap_or_default();
        for inst in registry
            .installations
            .iter()
            .filter(|i| i.key.as_ref().is_some_and(|k| k.legacy_key() == local))
        {
            for set in &inst.sets {
                if let Some(ids) = pending.remove(&set.id) {
                    sets.insert(set.id.clone(), ids);
                }
            }
        }
        for (k, ids) in &mut sets {
            if let Some(current) = pending.remove(k) {
                *ids = current;
            }
        }
        let mut binding = store.load(&local)?;
        if let Some(w) = &linked
            && binding.is_none()
        {
            binding = store
                .load(&cloud_work_key(w.id))?
                .or_else(|| old.and_then(Link::binding));
        }
        let key = old
            .map(|l| l.record.key.clone())
            .or_else(|| linked.as_ref().map(|w| cloud_work_key(w.id)))
            .unwrap_or(local);
        if binding.is_none() && options.games {
            let directory = game.game_directory();
            let root = directory.as_ref();
            if let Some(dir) = root.filter(|p| {
                p.is_absolute()
                    && local_install_path(p)
                    && !Path::new(&game.container).starts_with(p)
                    && !repo.root().starts_with(p)
                    && !p.starts_with(repo.root())
                    && std::env::var_os("HOME").is_none_or(|h| !Path::new(&h).starts_with(p))
            }) && let Ok(tree) = Tree::scan(dir, cancel)
            {
                trees.insert(key.clone(), tree);
            } else {
                unavailable.push(game.title.clone());
            }
        }
        records.works.push(Record {
            key,
            title: game.title.clone(),
            profile: Some(Profile::game(&game)),
            bottle: bottles.get(&game.container).cloned().ok_or_else(invalid)?,
            objects: binding.map_or_else(Vec::new, |b| b.objects().to_vec()),
            sets,
        });
    }
    for w in works {
        let key = cloud_work_key(w.id);
        let profile = w.metadata.as_ref().map(|_| Profile::game(&w.card(0)));
        let mut r = w.migration.map(|l| l.record).unwrap_or_else(|| Record {
            key: key.clone(),
            title: w.title,
            bottle: bottles
                .get(&w.container)
                .cloned()
                .unwrap_or_else(|| "—".into()),
            profile,
            objects: vec![],
            sets: Sets::new(),
        });
        if let Some(b) = store.load(&key)? {
            r.objects = b.objects().to_vec();
        }
        for (k, ids) in &mut r.sets {
            if let Some(current) = pending.remove(k) {
                *ids = current;
            }
        }
        if options.games && r.objects.is_empty() {
            unavailable.push(r.title.clone());
        }
        records.works.push(r);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    records.detached = pending;
    if let Some(work) = records.works.iter().find(|r| !valid_title(&r.title)
        || r.profile.as_ref().is_some_and(|p| !p.valid() || p.title != r.title)) {
        return Err(io::Error::other(InvalidExportProfile(work.title.chars().take(100).collect())));
    }
    records.verify()?;
    Ok(Plan {
        records,
        trees,
        unavailable,
        history,
    })
}
struct Opened {
    path: PathBuf,
    fingerprint: String,
    reader: Bundle,
}
impl Opened {
    fn open(path: PathBuf) -> io::Result<Self> {
        let reader = Bundle::open(&path)?;
        let c = reader.records();
        c.verify()?;
        let sets: BTreeMap<_, _> = c
            .works
            .iter()
            .flat_map(|w| &w.sets)
            .chain(&c.detached)
            .collect();
        let locals: BTreeSet<_> = c
            .works
            .iter()
            .filter(|w| w.objects.is_empty())
            .map(|w| w.key.as_str())
            .collect();
        if reader.games().any(|(k, _)| !locals.contains(k))
            || reader.saves().iter().any(|s| {
                !sets
                    .get(&s.game_id)
                    .is_some_and(|ids| ids.iter().eq(s.versions.iter().map(|v| &v.snapshot_id)))
            })
        {
            return Err(invalid());
        }
        Ok(Self {
            path,
            fingerprint: reader.fingerprint().into(),
            reader,
        })
    }
    fn merge(
        &self,
        rows: &mut Vec<CloudWork>,
        container: &str,
        installed: &BTreeSet<String>,
        targets: &BTreeMap<String, String>,
    ) -> io::Result<usize> {
        let embedded: BTreeSet<_> = self.reader.saves().iter().map(|g| &g.game_id).collect();
        let sizes: BTreeMap<_, _> = self.reader.games().collect();
        let mut added = 0;
        for r in &self.reader.records().works {
            if installed.contains(&r.key) {
                continue;
            }
            if let Some(old) = rows.iter_mut().find(|w| {
                w.migration
                    .as_ref()
                    .map_or_else(|| cloud_work_key(w.id) == r.key, |l| l.record.key == r.key)
            }) {
                if let Some(link) = old.migration.as_mut() {
                    // An identical catalog can be reopened after moving the
                    // bundle, or upgraded from metadata-only to embedded data.
                    if link.fingerprint == self.fingerprint
                        || (link.bytes == 0
                            && link.embedded.is_empty()
                            && serde_json::to_vec(&link.record)? == serde_json::to_vec(r)?)
                    {
                        link.path = self.path.clone();
                        link.fingerprint = self.fingerprint.clone();
                        link.bytes = sizes.get(r.key.as_str()).copied().unwrap_or_default();
                        link.embedded = r
                            .sets
                            .keys()
                            .filter(|id| embedded.contains(*id))
                            .cloned()
                            .collect();
                    }
                }
                continue;
            }
            let link = Link {
                record: r.clone(),
                path: self.path.clone(),
                fingerprint: self.fingerprint.clone(),
                bytes: sizes.get(r.key.as_str()).copied().unwrap_or_default(),
                binding: if r.objects.is_empty() {
                    None
                } else {
                    Some(Binding::new(r.objects.clone())?)
                },
                embedded: r
                    .sets
                    .keys()
                    .filter(|id| embedded.contains(*id))
                    .cloned()
                    .collect(),
            };
            rows.push(CloudWork {
                id: Uuid::new_v4(),
                metadata: None,
                art: None,
                presentation: None,
                title: r.title.clone(),
                container: targets
                    .get(&r.key)
                    .cloned()
                    .unwrap_or_else(|| container.into()),
                registered: false,
                directory: None,
                migration: Some(link),
                hidden: r.profile.as_ref().is_some_and(|p| p.hidden),
                tags: r
                    .profile
                    .as_ref()
                    .map(|p| p.tags.clone())
                    .unwrap_or_default(),
            });
            added += 1;
        }
        if rows.len() > 4096 {
            return Err(invalid());
        }
        Ok(added)
    }
}

#[derive(Clone, Copy)]
struct Options {
    games: bool,
    saves: bool,
}
impl Default for Options {
    // Leaving saves behind is the costly mistake when switching computers.
    fn default() -> Self {
        Self {
            games: false,
            saves: true,
        }
    }
}
#[derive(Default)]
pub(super) struct Panel {
    options: Options,
    targets: BTreeMap<String, String>,
    job: Option<Arc<Progress>>,
    picking: Option<Uuid>,
    state: Page,
    notice: Option<String>,
    imported: Vec<String>,
    page: usize,
}
#[derive(Default)]
enum Page {
    #[default]
    Start,
    Select(Arc<Plan>, BTreeSet<String>),
    Confirm(Arc<Plan>, BTreeSet<String>, Arc<Output>, PathBuf),
    Import(Arc<Opened>),
    /// The catalogue was added; the bundle's saves can still be retrieved.
    Added(Arc<Opened>),
}
#[derive(Default)]
struct Progress {
    cancel: AtomicBool,
    done: AtomicU64,
    total: u64,
}
impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed)
        }
    }
}
impl Panel {
    pub(super) fn occupied(&self) -> bool {
        self.job.is_some() || self.picking.is_some() || !matches!(self.state, Page::Start)
    }
}
impl Link {
    pub(super) fn has_game(&self) -> bool {
        self.bytes != 0
    }
}
impl Plan {
    fn selected(&self, keys: &BTreeSet<String>) -> Vec<(&str, &Tree)> {
        self.trees
            .iter()
            .filter(|(k, _)| keys.contains(*k))
            .map(|(k, t)| (k.as_str(), t))
            .collect()
    }
}
enum Done {
    Page(Page),
    Written(PathBuf),
    Merged(Arc<Opened>, Vec<CloudWork>, usize, usize),
    Saves(Vec<String>),
}
pub(super) const PAGE: usize = 15;
impl WhiskyApp {
    fn migration_panel(&mut self) -> Option<&mut Panel> {
        self.cloud_archive_shelf.as_mut().map(|s| &mut s.migration)
    }

    fn migration_job(
        &mut self,
        total: u64,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Progress) -> io::Result<Done> + Send + 'static,
    ) {
        let Some(p) = self
            .migration_panel()
            .filter(|p| p.job.is_none() && p.picking.is_none())
        else {
            return;
        };
        let progress = Arc::new(Progress {
            total,
            ..Default::default()
        });
        p.imported.clear();
        p.job = Some(progress.clone());
        p.notice = None;
        let marker = progress.clone();
        let task = cx
            .background_executor()
            .spawn(async move { work(&progress) });
        if total > 0 {
            let marker = marker.clone();
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                    if !this
                        .update(cx, |this, cx| {
                            let active = this.migration_panel().is_some_and(|p| {
                                p.job.as_ref().is_some_and(|j| Arc::ptr_eq(j, &marker))
                            });
                            if active {
                                cx.notify();
                            }
                            active
                        })
                        .unwrap_or(false)
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(shelf) = this.cloud_archive_shelf.as_mut() else {
                    return;
                };
                let p = &mut shelf.migration;
                if !p.job.as_ref().is_some_and(|j| Arc::ptr_eq(j, &marker)) {
                    return;
                }
                p.job = None;
                p.page = 0;
                let merged = matches!(result, Ok(Done::Merged(..)));
                p.notice = match result {
                    Ok(Done::Page(next)) => {
                        p.state = next;
                        None
                    }
                    Ok(Done::Written(path)) => {
                        *p = Panel::default();
                        Some(format!("{} · {}", s().common.done, path.display()))
                    }
                    Ok(Done::Merged(source, rows, n, skipped)) => {
                        shelf.works = rows;
                        shelf.manage = true;
                        *p = Panel::default();
                        if !source.reader.saves().is_empty() {
                            p.state = Page::Added(source);
                        }
                        Some(s().migration.merged(n, skipped))
                    }
                    Ok(Done::Saves(ids)) => {
                        p.imported = ids;
                        Some(s().save_center.imported.into())
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                        Some(s().migration.cancelled.into())
                    }
                    Err(e) if e.kind() == io::ErrorKind::StorageFull => {
                        Some(s().global_saves.low_space.into())
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        Some(s().migration.exists.into())
                    }
                    Err(e) => Some(export_error(&e)),
                };
                if merged {
                    this.refresh_cloud_cards();
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn preview_migration(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.migration_panel() else {
            return;
        };
        let options = p.options;
        let games = self.bottle_entries.values().flatten().cloned().collect();
        let bottles = self
            .bottles
            .iter()
            .map(|b| (b.path.clone(), b.name.clone()))
            .collect();
        self.migration_job(0, cx, move |job| {
            let plan = plan(
                games,
                bottles,
                load_archive_shelf()?,
                binding_store()?,
                &crate::saves::store()?,
                options,
                &job.cancel,
            )?;
            Ok(Done::Page(Page::Select(Arc::new(plan), BTreeSet::new())))
        });
    }
    pub(crate) fn receive_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_archive_shelf(window, cx);
        if self.preview.sheet == Some(PreviewSheet::CloudArchiveShelf) {
            self.migration_pick(false, cx)
        }
    }

    fn migration_pick(&mut self, export: bool, cx: &mut Context<Self>) {
        let Some(p) = self
            .migration_panel()
            .filter(|p| p.picking.is_none() && p.job.is_none())
        else {
            return;
        };
        let id = Uuid::new_v4();
        p.picking = Some(id);
        let dialog: std::pin::Pin<Box<dyn std::future::Future<Output = Option<PathBuf>>>> =
            if export {
                let home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_default();
                let dialog = cx.prompt_for_new_path(&home, Some("Library.maltlib"));
                Box::pin(async move { dialog.await.ok()?.ok()? })
            } else {
                let dialog = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some(s().migration.open.into()),
                });
                Box::pin(async move { dialog.await.ok()?.ok()??.into_iter().next() })
            };
        cx.spawn(async move |this, cx| {
            let path = dialog.await;
            let _ = this.update(cx, |this, cx| {
                let Some(p) = this.migration_panel().filter(|p| p.picking == Some(id)) else {
                    return;
                };
                p.picking = None;
                cx.notify();
                let Some(path) = path else { return };
                if export {
                    let Page::Select(plan, selected) = &p.state else {
                        return;
                    };
                    let (plan, selected) = (plan.clone(), selected.clone());
                    this.migration_job(0, cx, move |job| {
                        let repo = crate::saves::store()?;
                        let output = Output::review(
                            &path,
                            &repo,
                            &plan.records,
                            &plan.selected(&selected),
                            &plan.history,
                        )
                        .map_err(|e| explain_saves(&plan, &repo, &job.cancel, e))?;
                        Ok(Done::Page(Page::Confirm(
                            plan,
                            selected,
                            Arc::new(output),
                            path,
                        )))
                    });
                } else {
                    this.migration_job(0, cx, move |_| {
                        Ok(Done::Page(Page::Import(Arc::new(Opened::open(path)?))))
                    });
                }
            });
        })
        .detach();
        cx.notify()
    }
    fn export_migration(&mut self, cx: &mut Context<Self>) {
        let Some(Panel {
            state: Page::Confirm(plan, selected, out, path),
            ..
        }) = self.migration_panel()
        else {
            return;
        };
        let (plan, selected, out, path) =
            (plan.clone(), selected.clone(), out.clone(), path.clone());
        self.migration_job(out.estimate, cx, move |job| {
            out.export(
                &crate::saves::store()?,
                &plan.records,
                &plan.selected(&selected),
                &plan.history,
                &job.cancel,
                |n| job.done.store(n, Ordering::Relaxed),
            )?;
            Ok(Done::Written(path))
        })
    }
    fn import_migration(&mut self, cx: &mut Context<Self>) {
        let Some(shelf) = &self.cloud_archive_shelf else {
            return;
        };
        let Page::Import(source) = &shelf.migration.state else {
            return;
        };
        let Some(container) = shelf
            .container
            .clone()
            .filter(|p| self.bottles.iter().any(|b| b.available && b.path == *p))
        else {
            return;
        };
        let installed = self
            .bottle_entries
            .values()
            .flatten()
            .map(game_key)
            .collect();
        let targets = shelf.migration.targets.clone();
        if targets.values().any(|target| {
            !self
                .bottles
                .iter()
                .any(|b| b.available && b.path == *target)
        }) {
            return;
        }
        let source = source.clone();
        self.migration_job(0, cx, move |job| {
            if !Path::new(&container).is_dir()
                || targets.values().any(|p| !Path::new(p).is_dir())
                || Bundle::open(&source.path)?.fingerprint() != source.fingerprint
            {
                return Err(invalid());
            }
            let mut added = 0;
            let rows = update_shelf(|rows| {
                added = source.merge(rows, &container, &installed, &targets)?;
                if job.cancel.load(Ordering::Relaxed) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            })?;
            let skipped = source.reader.records().works.len() - added;
            Ok(Done::Merged(source, rows, added, skipped))
        });
    }
    fn import_sets(
        &mut self,
        path: PathBuf,
        fingerprint: String,
        sets: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.migration_job(0, cx, move |job| {
            let mut source = Bundle::open(&path)?;
            if source.fingerprint() != fingerprint {
                return Err(invalid());
            }
            let repo = crate::saves::store()?;
            let mut imported = vec![];
            for id in sets {
                if job.cancel.load(Ordering::Relaxed) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                imported.extend(source.import_saves(&id, &repo)?);
            }
            Ok(Done::Saves(imported))
        })
    }
    pub(super) fn install_migration_game(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self
            .cloud_archive_view
            .as_ref()
            .filter(|v| !v.busy() && v.committed.is_none() && v.recovered.is_empty())
        else {
            return;
        };
        let (Some(root), Some(link)) = (
            view.install_root.clone().filter(|p| local_install_path(p)),
            view.migration.clone(),
        ) else {
            return;
        };
        let Ok(approved)=view.install_approval(&root) else{return;};
        let mut budget = self.download_registry.install_budget();
        self.archive_prepare_job(
            cx,
            move |cancel| {
                approved.check()?;
                let stage=link.fresh()?.prepare_with_budget(&link.record.key,&root,&cancel,&mut budget)?;
                stage.revalidate_library(&approved.library,approved.library_node)?;
                Ok((stage,approved))
            },
            |this, result, cx| {
                let v = this.cloud_archive_view.as_mut().unwrap();
                match result {
                    Ok((stage,approved)) => {
                        v.prepared_approval=Some(approved);
                        v.batch = None;
                        v.local_files.clear();
                        v.opening.clear();
                        v.prepared = Some(stage);
                        v.result = Some(Notice::BeforeInstall);
                    }
                    Err(e) if archive::space_budget::stage_waiting_for_space(&e) => {
                        v.result = Some(Notice::VolumeBusy)
                    }
                    Err(e) if e.kind() == io::ErrorKind::StorageFull => {
                        v.result = Some(Notice::LowSpace)
                    }
                    Err(_) => v.result = Some(Notice::Failed),
                }
                cx.notify()
            },
        )
    }
    pub(super) fn migration_actions(
        &self,
        w: &CloudWork,
        i: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut body = col().gap(px(theme::SPACE_XS));
        let Some(link) = &w.migration else {
            return body.into_any_element();
        };
        let t = &s().migration;
        body = body.child(muted(summary(&link.record, link.bytes)));
        if let Some(profile) = &link.record.profile
            && let Some(note) = profile.metadata.as_ref().and_then(|m| m.notes.as_ref())
        {
            body = body.child(muted(note.clone()).truncate());
        }
        if !link.embedded.is_empty() {
            let (path, fp, sets) = (
                link.path.clone(),
                link.fingerprint.clone(),
                link.embedded.clone(),
            );
            body = body.child(
                Button::new(("library-saves", i))
                    .label(t.get_saves)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.import_sets(path.clone(), fp.clone(), sets.clone(), cx)
                    })),
            );
        }
        if !link.record.sets.is_empty() {
            let ids: BTreeSet<String> = link.record.sets.values().flatten().cloned().collect();
            let title = w.title.clone();
            body = body.child(
                Button::new(("library-remote", i))
                    .label(s().save_remote.title)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.leave_remote_panel();
                        this.save_remote = Default::default();
                        this.global_saves
                            .remote_for_migration(title.clone(), ids.clone());
                        this.open_preview_sheet(PreviewSheet::GlobalSaves, cx)
                    })),
            );
        }
        body.into_any_element()
    }

    fn all_saves_button(&self, open: &Opened, cx: &Context<Self>) -> Button {
        let (path, fp) = (open.path.clone(), open.fingerprint.clone());
        let sets: Vec<_> = open
            .reader
            .saves()
            .iter()
            .map(|s| s.game_id.clone())
            .collect();
        Button::new("migration-all-saves")
            .label(s().migration.all_saves)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.import_sets(path.clone(), fp.clone(), sets.clone(), cx)
            }))
    }

    pub(super) fn migration_controls(
        &self,
        shelf: &ArchiveShelf,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = &shelf.migration;
        let t = &s().migration;
        let c = &s().common;
        let mut body = col().gap(px(theme::SPACE_SM));
        if let Some(message) = &p.notice {
            body = body.child(muted(message.clone()));
        }
        if !p.imported.is_empty() {
            let ids = p.imported.clone();
            body =
                body.child(
                    Button::new("restore-imported-saves")
                        .primary()
                        .label(s().global_saves.restore_tab)
                        .disabled(self.save_restore.busy())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.show_imported_saves(ids.clone(), cx)
                        })),
                );
        }
        if p.picking.is_some() {
            return body.child(muted(c.loading)).into_any_element();
        }
        if let Some(job) = &p.job {
            let job = job.clone();
            body = body.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .child(Spinner::new())
                    .child(muted(if job.total > 0 {
                        let done = job.done.load(Ordering::Relaxed);
                        format!(
                            "{} / {} · {}%",
                            bytes(done),
                            bytes(job.total),
                            done.saturating_mul(100)
                                .checked_div(job.total)
                                .unwrap_or_default()
                                .min(99)
                        )
                    } else {
                        c.loading.to_string()
                    })),
            );
            return section_card(
                t.title,
                None,
                body.child(
                    Button::new("migration-stop")
                        .label(c.cancel)
                        .disabled(job.cancel.load(Ordering::Relaxed))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            job.cancel.store(true, Ordering::Relaxed);
                            cx.notify()
                        })),
                ),
            )
            .into_any_element();
        }
        let mut count = 0;
        let start = p.page * PAGE;
        match &p.state {
            Page::Start => {
                let ready = !self.loading
                    && self.failures.is_empty()
                    && self.load_error.is_none()
                    && self
                        .bottles
                        .iter()
                        .all(|b| b.available && self.bottle_entries.contains_key(&b.path));
                body = body
                    .child(muted(t.hint))
                    .child(
                        row()
                            .gap(px(theme::SPACE_MD))
                            .child(
                                col().flex_1().min_w_0().child(t.saves).child(muted(
                                    if p.options.saves {
                                        t.saves_hint
                                    } else {
                                        t.saves_missing
                                    },
                                )),
                            )
                            .child(
                                Switch::new("migration-saves")
                                    .accessibility_label(t.saves)
                                    .checked(p.options.saves)
                                    .on_change(cx.listener(|this, on, _, cx| {
                                        if let Some(p) = this.migration_panel() {
                                            p.options.saves = *on;
                                        }
                                        cx.notify()
                                    })),
                            ),
                    )
                    .child(
                        row()
                            .gap(px(theme::SPACE_MD))
                            .child(div().flex_1().min_w_0().child(t.games))
                            .child(
                                Switch::new("migration-games")
                                    .accessibility_label(t.games)
                                    .checked(p.options.games)
                                    .on_change(cx.listener(|this, on, _, cx| {
                                        if let Some(p) = this.migration_panel() {
                                            p.options.games = *on;
                                        }
                                        cx.notify()
                                    })),
                            ),
                    );
                if p.options.games {
                    body = body.child(muted(t.large))
                }
                if !ready {
                    body = body.child(muted(t.not_ready));
                }
                body = body.child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .flex_wrap()
                        .child(
                            Button::new("migration-preview")
                                .label(s().save_packs.preview_export)
                                .disabled(!ready)
                                .on_click(cx.listener(|this, _, _, cx| this.preview_migration(cx))),
                        )
                        .child(Button::new("migration-open").label(t.open).on_click(
                            cx.listener(|this, _, _, cx| this.migration_pick(false, cx)),
                        )),
                );
            }
            Page::Select(plan, selected) => {
                let folders = plan.selected(selected);
                let size = folders.iter().map(|(_, tree)| tree.bytes()).sum();
                count = plan.records.works.len();
                body = body
                    .child(muted(t.totals(count, plan.history.len(), folders.len())))
                    .child(muted(bytes(size)))
                    .child(muted(t.hint));
                if plan.history.is_empty() {
                    body = body.child(muted(t.saves_missing));
                }
                if let Some(note) = local_game_files_notice(p.options.games, folders.len()) {
                    body = body.child(muted(note));
                }
                if !plan.trees.is_empty() {
                    let all = selected.len() == plan.trees.len();
                    body = body.child(row().gap(px(theme::SPACE_SM))
                        .child(muted(format!("{} / {}", selected.len(), plan.trees.len())))
                        .child(Button::new("migration-select-all").small()
                            .label(if all { s().common.clear_selection } else { s().common.select_all })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(Panel { state: Page::Select(plan, sel), .. }) = this.migration_panel() {
                                    if all { sel.clear(); } else { sel.extend(plan.trees.keys().cloned()); }
                                    cx.notify();
                                }
                            }))));
                }
                if !plan.unavailable.is_empty() {
                    body = body.child(muted(t.excluded(&plan.unavailable.join(" · "))))
                }
                for (i, r) in plan.records.works.iter().enumerate().skip(start).take(PAGE) {
                    let tree = plan.trees.get(&r.key);
                    let mut info = col().child(muted(summary(r, tree.map_or(0, Tree::bytes))));
                    if let Some(tree) = tree {
                        let key = r.key.clone();
                        info = info.child(muted(tree.path().display().to_string())).child(muted(t.include_game)).child(
                            Switch::new(("migration-tree", i))
                                .checked(selected.contains(&key))
                                .on_change(cx.listener(move |this, on, _, cx| {
                                    if let Some(Panel {
                                        state: Page::Select(_, sel),
                                        ..
                                    }) = this.migration_panel()
                                    {
                                        if *on {
                                            sel.insert(key.clone());
                                        } else {
                                            sel.remove(&key);
                                        }
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    body = body.child(section_card(r.title.clone(), None, info));
                }
                body = body.child(
                    Button::new("migration-path")
                        .primary()
                        .label(t.destination)
                        .on_click(cx.listener(|this, _, _, cx| this.migration_pick(true, cx))),
                );
            }
            Page::Confirm(plan, selected, out, path) => {
                let folder_count = plan.selected(selected).len();
                body = body
                    .child(muted(path.display().to_string()))
                    .child(muted(t.totals(
                        plan.records.works.len(),
                        plan.history.len(),
                        folder_count,
                    )))
                    .child(muted(s().save_packs.estimate(&bytes(out.estimate))))
                    .child(muted(t.free(&bytes(out.available))))
                    .child(muted(t.hint));
                if plan.history.is_empty() {
                    body = body.child(muted(t.saves_missing));
                }
                if let Some(note) = local_game_files_notice(p.options.games, folder_count) {
                    body = body.child(muted(note));
                }
                if out.exceeds_file_limit() {
                    body = body.child(muted(t.fat_limit));
                } else if !out.fits() {
                    body = body.child(muted(s().global_saves.low_space));
                }
                body = body.child(
                    Button::new("migration-write")
                        .primary()
                        .label(t.start_export)
                        .disabled(!out.fits())
                        .on_click(cx.listener(|this, _, _, cx| this.export_migration(cx))),
                );
            }
            Page::Import(open) => {
                let r = &open.reader;
                count = r.records().works.len();
                let sizes: BTreeMap<_, _> = r.games().collect();
                body = body
                    .child(muted(open.path.display().to_string()))
                    .child(muted(t.totals(count, r.saves().len(), sizes.len())))
                    .child(muted(t.restore_hint))
                    .child(muted(s().cloud_archive.choose_bottle));
                for (i, b) in self.bottles.iter().filter(|b| b.available).enumerate() {
                    let path = b.path.clone();
                    body = body.child(
                        Button::new(("migration-bottle", i))
                            .label(b.name.clone())
                            .disabled(shelf.container.as_ref() == Some(&path))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(s) = this.cloud_archive_shelf.as_mut() {
                                    s.container = Some(path.clone());
                                    s.migration.targets.clear();
                                }
                                cx.notify();
                            })),
                    );
                }
                for (i, item) in r.records().works.iter().enumerate().skip(start).take(PAGE) {
                    body = body.child(muted(format!(
                        "{} · {}",
                        item.title,
                        summary(
                            item,
                            sizes.get(item.key.as_str()).copied().unwrap_or_default()
                        )
                    )));
                    if self.bottles.iter().filter(|b| b.available).count() > 1 {
                        let mut buttons = row().flex_wrap().gap(px(theme::SPACE_XS));
                        let target = p.targets.get(&item.key).or(shelf.container.as_ref());
                        for (j, b) in self.bottles.iter().enumerate().filter(|(_, b)| b.available) {
                            let path = b.path.clone();
                            let key = item.key.clone();
                            buttons = buttons.child(
                                Button::new(("migration-target", i * self.bottles.len() + j))
                                    .small()
                                    .label(b.name.clone())
                                    .disabled(target == Some(&path))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(p) = this.migration_panel() {
                                            p.targets.insert(key.clone(), path.clone());
                                            cx.notify();
                                        }
                                    })),
                            );
                        }
                        body = body.child(buttons);
                    }
                }
                body = body.child(
                    Button::new("migration-merge")
                        .primary()
                        .label(t.restore)
                        .disabled(
                            count == 0
                                || !self.bottles.iter().any(|b| {
                                    b.available && shelf.container.as_ref() == Some(&b.path)
                                }),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.import_migration(cx))),
                );
                if !r.saves().is_empty() {
                    body = body.child(self.all_saves_button(open, cx));
                }
            }
            Page::Added(open) => {
                if p.imported.is_empty() {
                    body = body
                        .child(t.saves_next)
                        .child(self.all_saves_button(open, cx).primary());
                }
            }
        }
        if count > PAGE {
            body = body.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .child(
                        Button::new("migration-prev")
                            .label(c.previous_page)
                            .disabled(p.page == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(p) = this.migration_panel() {
                                    p.page = p.page.saturating_sub(1)
                                }
                                cx.notify()
                            })),
                    )
                    .child(muted(format!("{} / {}", p.page + 1, count.div_ceil(PAGE))))
                    .child(
                        Button::new("migration-next")
                            .label(c.next_page)
                            .disabled(start + PAGE >= count)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(p) = this.migration_panel() {
                                    p.page += 1
                                }
                                cx.notify()
                            })),
                    ),
            );
        }
        if !matches!(p.state, Page::Start) {
            body = body.child(
                Button::new("migration-back")
                    .label(c.back)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(p) = this.migration_panel() {
                            p.state = match &p.state {
                                Page::Confirm(plan, selected, ..) => {
                                    Page::Select(plan.clone(), selected.clone())
                                }
                                _ => Page::Start,
                            };
                            p.page = 0;
                            p.targets.clear();
                            p.notice = None;
                        }
                        cx.notify()
                    })),
            );
        }
        section_card(t.title, None, body).into_any_element()
    }
}

fn local_game_files_notice(requested: bool, folders: usize) -> Option<&'static str> {
    match (requested, folders) {
        (true, 0) => Some(s().migration.no_game_files),
        (_, 0) => None,
        _ => Some(s().migration.large),
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn requested_but_empty_local_game_selection_warns_without_changing_export_options() {
    let t = &s().migration;
    assert_eq!(local_game_files_notice(true, 0), Some(t.no_game_files));
    assert_eq!(local_game_files_notice(false, 0), None);
    assert_eq!(local_game_files_notice(true, 1), Some(t.large));
}

fn summary(record: &Record, size: u64) -> String {
    let mut parts = vec![record.bottle.clone()];
    if let Some(o) = record.objects.first() {
        parts.push(platform_name(o.provider).into());
    } else if size > 0 {
        parts.push(bytes(size));
    } else {
        parts.push(s().migration.metadata.into());
    }
    if !record.sets.is_empty() {
        parts.push(format!(
            "{} × {}",
            s().saves.history,
            record.sets.values().map(Vec::len).sum::<usize>()
        ));
    }
    if let Some(p) = &record.profile {
        if let Some(r) = p.rating {
            parts.push(s().migration.rating(r))
        }
        if let Some(seconds) = p.play_time {
            parts.push(crate::i18n::fmt::statistics_duration(seconds / 60))
        }
        parts.extend(p.tags.clone());
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::{
        AtomicBool, BTreeMap, BTreeSet, Binding, BindingStore, MetadataDto, Opened, Options,
        Output, Path, Provider, Repository, Uuid, archive, fs, game_key, plan,
    };
    fn fixture(f: impl FnOnce(&Path)) {
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(Uuid::new_v4().to_string());
        fs::create_dir(&path).unwrap();
        f(&path);
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn migration_includes_saves_but_not_game_files_by_default() {
        let options = Options::default();
        assert!(options.saves && !options.games);
    }
    #[test]
    fn export_failure_names_only_the_games_with_unusable_saves() {
        use maltoria_saves::{GameIdentity, Location, Source, Trigger, new_id};
        fixture(|base| {
            let repo = Repository::open(base.join("repo")).unwrap();
            let mut objects = vec![];
            for title in ["Good", "Broken"] {
                let physical = base.join(title);
                fs::create_dir(&physical).unwrap();
                fs::write(physical.join("slot"), title).unwrap();
                let game = GameIdentity {
                    install_id: new_id(),
                    set_id: new_id(),
                    title: title.into(),
                    backend: "wine".into(),
                    source: "local".into(),
                    ..Default::default()
                };
                let location = Location { id: new_id(), root: "custom".into(), ..Default::default() };
                let snap = repo
                    .lock()
                    .unwrap()
                    .capture(&game, &[Source { physical, location }], Trigger::Manual, false, |_| Ok(()))
                    .unwrap()
                    .snapshot;
                objects.extend(snap.entries.into_iter().filter_map(|e| e.object));
            }
            let cancel = AtomicBool::new(false);
            let store = BindingStore::new(base.join("bindings"));
            let plan =
                plan(vec![], BTreeMap::new(), vec![], store, &repo, Options::default(), &cancel).unwrap();
            let review = || {
                Output::review(&base.join("move.maltlib"), &repo, &plan.records, &[], &plan.history)
            };
            assert!(review().is_ok());
            fs::remove_file(repo.object_path(&objects[1]).unwrap()).unwrap();
            let error = super::explain_saves(&plan, &repo, &cancel, review().err().unwrap());
            assert_eq!(super::export_error(&error), crate::i18n::s().migration.saves_invalid("Broken"));
        });
    }
    #[test]
    fn metadata_only_migration_has_no_payload_and_remaps_same_title_games() {
        fixture(|base| {
            let repo = Repository::open(base.join("repo")).unwrap();
            let folder = base.join("specific-folder");
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("play.exe"), b"MZprivate-bytes").unwrap();
            let mut a = crate::model::demo_data()[0].clone();
            a.container = base.join("secret-container").display().to_string();
            a.title = "Same title".into();
            a.tags = vec!["VN".into()];
            a.play_time = Some(4123);
            a.folder_path = Some(folder);
            a.is_folder = true;
            a.id = "game-1".into();
            let mut m = MetadataDto::default();
            m.extra.insert("token".into(), "never-copy-this".into());
            m.notes = Some("chapter 2".into());
            a.metadata = Some(m);
            let mut b = a.clone();
            b.id = "game-2".into();
            let store = || BindingStore::new(base.join("bindings"));
            let object = archive::RemoteObject {
                provider: Provider::GoogleDrive,
                account: "A".into(),
                drive: "B".into(),
                item: "C".into(),
                name: "media.zip".into(),
                revision: "v1".into(),
                length: 9,
                sha256: Some("c".repeat(64)),
                quick_xor: None,
                parent_key: None,
            };
            store()
                .save(&game_key(&b), &Binding::new(vec![object.clone()]).unwrap())
                .unwrap();
            let cancel = AtomicBool::new(false);
            let make = |options| {
                plan(
                    vec![a.clone(), b.clone()],
                    BTreeMap::from([(a.container.clone(), "Old bottle".into())]),
                    vec![],
                    store(),
                    &repo,
                    options,
                    &cancel,
                )
                .unwrap()
            };
            let plan = make(Options {
                games: false,
                saves: false,
            });
            assert!(plan.history.is_empty() && plan.trees.is_empty());
            let path = base.join("move.maltlib");
            Output::review(&path, &repo, &plan.records, &[], &[])
                .unwrap()
                .export(&repo, &plan.records, &[], &[], &cancel, |_| {})
                .unwrap();
            let raw = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
            for forbidden in [
                "secret-container",
                "specific-folder",
                "MZprivate-bytes",
                "never-copy-this",
            ] {
                assert!(!raw.contains(forbidden));
            }
            let opened = Opened::open(path).unwrap();
            let mut rows = vec![];
            let empty = BTreeSet::new();
            let targets = BTreeMap::from([(game_key(&b), "/second".into())]);
            assert_eq!(
                opened.merge(&mut rows, "/new", &empty, &targets).unwrap(),
                2
            );
            assert_eq!(
                opened
                    .merge(&mut rows, "/another", &empty, &BTreeMap::new())
                    .unwrap(),
                0
            );
            assert_eq!(rows.len(), 2);
            assert!(rows.iter().all(|w| !w.registered));
            assert_eq!(rows[0].container, "/new");
            assert_eq!(rows[1].container, "/second");
            let link = rows[0].migration.as_ref().unwrap();
            assert_eq!(link.profile().unwrap()["metadata"]["notes"], "chapter 2");
            assert_eq!(link.profile().unwrap()["playTime"], 4123);
            assert_eq!(
                rows[1]
                    .migration
                    .as_ref()
                    .unwrap()
                    .binding()
                    .unwrap()
                    .objects(),
                [object]
            );
            let plan = make(Options {
                games: true,
                saves: false,
            });
            assert_eq!(plan.trees.len(), 1);
            let trees = plan.selected(&BTreeSet::from([game_key(&a)]));
            let full = base.join("all.maltlib");
            Output::review(&full, &repo, &plan.records, &trees, &[])
                .unwrap()
                .export(&repo, &plan.records, &trees, &[], &cancel, |_| {})
                .unwrap();
            let full = Opened::open(full).unwrap();
            assert_eq!(
                full.merge(&mut rows, "/another", &empty, &BTreeMap::new())
                    .unwrap(),
                0
            );
            let link = rows[0].migration.as_ref().unwrap();
            assert!(link.has_game());
            assert!(link.fresh().is_ok());
            fs::copy(base.join("move.maltlib"), &link.path).unwrap();
            assert!(link.fresh().is_err());
        });
    }
}
