//! Local bindings, user approvals and archive metadata are intentionally separate.
//! A pack can suggest a label, never a physical target or a deletion.
use crate::{
    controls::{TypeExt, col, divider_line, icon, muted, pill_badge, row, section_card},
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
    Snapshot,
    identity::{Installation, Registry},
    restore::{self, Approval, Kind, Location, Preview, Request},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct SaveRestore {
    versions: Vec<Snapshot>,
    registry: Registry,
    root: PathBuf,
    version: Option<usize>,
    target: Option<(usize, usize)>,
    paths: BTreeMap<String, PathBuf>,
    automatic: BTreeMap<String, PathBuf>,
    picker: Option<(String, String, Option<String>)>,
    folder_name: Option<(String, Entity<InputState>)>,
    create_only: BTreeSet<String>,
    owned: BTreeSet<(Uuid, PathBuf)>,
    preview: Option<(Request, Preview)>,
    approval: Approval,
    expanded: bool,
    /// Browsing all history starts with the newest backup of each set.
    latest_only: bool,
    all_targets: bool,
    has_pending: bool,
    recovery: Vec<(Uuid, String, RestoreInput)>,
    retained_preparations: usize,
    queued: Vec<(Request, Preview, Approval, Installation)>,
    page: usize,
    generation: u64,
    busy: bool,
    message: Option<String>,
}
fn safe_folder_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 200 && s.trim() == s && !s.ends_with('.')
        && !s.starts_with('.') && !s.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !s.chars().any(char::is_control)
}

fn invalid(s: &str) -> io::Error {
    io::Error::other(s)
}
fn describe_restore_error(error: &io::Error) -> String {
    if let Some(path) = restore::unverified_stage(error) {
        s().save_restore
            .unverified_stage(&path.display().to_string())
    } else {
        crate::saves::describe_error(error)
    }
}
fn date(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}
impl SaveRestore {
    fn invalidate(&mut self) {
        self.expanded = false;
        self.owned.clear();
        self.preview = None;
        self.approval = Approval::default();
        self.picker = None;
        self.folder_name = None;
        self.page = 0
    }
    fn visible_versions(&self) -> Vec<usize> {
        if !self.latest_only {
            return (0..self.versions.len()).collect();
        }
        // Versions are newest first. Safety copies are not a game's latest backup.
        let mut newest = BTreeMap::new();
        for (i, snap) in self.versions.iter().enumerate() {
            let safety = snap.trigger == maltoria_saves::Trigger::Safety;
            let best = newest.entry(&snap.game.set_id).or_insert((safety, i));
            if best.0 && !safety {
                *best = (false, i);
            }
        }
        let mut shown: Vec<_> = newest.into_values().map(|(_, i)| i).collect();
        shown.sort_unstable();
        shown
    }
    /// Every location already has a folder, so a read-only preview can start.
    fn fully_mapped(&self) -> bool {
        !self.has_pending
            && self.target.is_some()
            && self.version.and_then(|i| self.versions.get(i)).is_some_and(|snap| {
                !snap.locations.is_empty()
                    && snap.locations.iter().all(|l| self.paths.contains_key(&l.id))
            })
    }
    fn select_version(&mut self, i: usize) {
        self.invalidate();
        self.all_targets = false;
        self.paths.clear();
        self.create_only.clear();
        self.automatic.clear();
        self.target = None;
        self.version = Some(i);
    }
    /// Titles and platform bindings only rank manual choices. Even an exact
    /// match only authorizes a preview, never a write.
    fn select_exact(&mut self) -> bool {
        let Some(snap) = self.version.and_then(|i| self.versions.get(i)) else {
            return false;
        };
        let mut found = None;
        for (i, install) in self.registry.installations.iter().enumerate() {
            if install.key.is_none() || install.id != snap.game.install_id {
                continue;
            }
            for (j, set) in install.sets.iter().enumerate() {
                if set.id != snap.game.set_id
                    || set.imported_only
                    || set.backend != snap.game.backend
                    || set.account != snap.game.account
                    || matches!(set.backend.as_str(), "" | "legacy" | "unknown")
                    || snap.locations.is_empty()
                    || snap.locations.len() != set.locations.len()
                    || !snap.locations.iter().all(|l| {
                        set.locations.iter().any(|m| {
                            m.portable() == *l && m.physical.is_some() && m.selected.is_some()
                        })
                    })
                {
                    continue;
                }
                if found.replace((i, j)).is_some() {
                    return false;
                }
            }
        }
        if let Some((i, j)) = found {
            self.select_target(i, j);
            true
        } else {
            false
        }
    }

    fn removals_approved(&self) -> bool {
        self.preview.as_ref().is_some_and(|(r, p)| {
            !r.locations.is_empty()
                && p.changes().iter().all(|c| {
                    c.kind != Kind::Remove
                        || self.approval.remove.contains(&(c.location, c.path.clone()))
                })
        })
    }

    fn approve_locations_for_overwrite(&mut self) -> bool {
        if !self.removals_approved() {
            return false;
        }
        let Some((r, _)) = &self.preview else {
            return false;
        };
        for l in &r.locations {
            self.approval.confirmed.insert(l.id);
            self.approval.sensitive.insert(l.id);
        }
        true
    }

    fn approved(&self) -> bool {
        self.preview.as_ref().is_some_and(|(r, p)| {
            !r.locations.is_empty()
                && r.locations.iter().all(|l| {
                    self.approval.confirmed.contains(&l.id)
                        && self.approval.sensitive.contains(&l.id)
                })
                && p.changes().iter().all(|c| {
                    c.kind != Kind::Remove
                        || self.approval.remove.contains(&(c.location, c.path.clone()))
                })
        })
    }
    fn enqueue(&mut self) -> bool {
        if self.busy || !self.approved() {
            return false;
        }
        let Some((i, _)) = self.target else {
            return false;
        };
        let Some((r, p)) = self.preview.take() else {
            return false;
        };
        self.queued.push((
            r,
            p,
            std::mem::take(&mut self.approval),
            self.registry.installations[i].clone(),
        ));
        self.target = None;
        self.version = None;
        self.paths.clear();
        self.create_only.clear();
        self.invalidate();
        true
    }
    pub(crate) fn cancel_idle(&mut self) {
        if !self.busy {
            *self = Self { generation: self.generation.wrapping_add(1), ..Self::default() };
        }
    }

    pub(crate) fn busy(&self) -> bool {
        self.busy
    }
    pub(super) fn has_queue(&self) -> bool {
        !self.queued.is_empty()
    }

    fn select_target(&mut self, i: usize, j: usize) {
        self.invalidate();
        self.paths.clear();
        self.create_only.clear();
        self.automatic.clear();
        self.target = Some((i, j));
        let Some(s) = self.version.and_then(|v| self.versions.get(v)) else {
            return;
        };
        let set = &self.registry.installations[i].sets[j];
        for loc in &s.locations {
            if let Some(l) = set.locations.iter().find(|x| x.id == loc.id && x.single_file == loc.single_file)
                && let (Some(p), Some(selected)) = (&l.physical, &l.selected)
            {
                self.automatic.insert(loc.id.clone(), selected.clone());
                self.paths.insert(loc.id.clone(), p.clone());
            }
        }
    }
    // Only copy UI selections/identities here. Filesystem access, including
    // canonicalization on potentially offline mounts, belongs on the worker.
    fn request_input(&self) -> io::Result<RestoreInput> {
        let s = self
            .versions
            .get(self.version.ok_or_else(|| invalid("choose a snapshot"))?)
            .ok_or_else(|| invalid("missing snapshot"))?;
        let (i, j) = self
            .target
            .ok_or_else(|| invalid("choose the target installation and account"))?;
        let install = self
            .registry
            .installations
            .get(i)
            .ok_or_else(|| invalid("invalid installation"))?;
        install
            .sets
            .get(j)
            .ok_or_else(|| invalid("invalid save set"))?;
        Ok(RestoreInput {
            registry: self.registry.clone(),
            install_index: i,
            root: self.root.clone(),
            version: s.id.clone(),
            ids: s.locations.iter().map(|l| l.id.clone()).collect(),
            paths: self.paths.clone(),
            create_only: self.create_only.clone(),
            automatic: self.automatic.clone(),
            owned: self.owned.clone(),
        })
    }
}
#[derive(Clone)]
struct RestoreInput {
    registry: Registry,
    install_index: usize,
    root: PathBuf,
    version: String,
    create_only: BTreeSet<String>,
    ids: Vec<String>,
    paths: BTreeMap<String, PathBuf>,
    automatic: BTreeMap<String, PathBuf>,
    owned: BTreeSet<(Uuid, PathBuf)>,
}
#[derive(Clone)]
pub(super) struct ConflictDetails {
    pub(super) game: maltoria_saves::GameIdentity,
    pub(super) snapshot: Snapshot,
    pub(super) target_id: String,
    pub(super) add_count: usize,
    pub(super) replace_count: usize,
    pub(super) cloud_created_ms: i64,
}

/// Only local pins choose physical targets. Never use remote paths or list order.
pub(super) fn resume_snapshot(
    repo: &maltoria_saves::Repository,
    game: &maltoria_saves::GameIdentity,
    snapshot: &Snapshot,
    target_id: &str,
    known: &[PathBuf],
    probe: impl FnMut(&std::path::Path) -> io::Result<()>,
) -> io::Result<()> {
    match resume_snapshot_ex(repo, game, snapshot, target_id, known, probe, false)? {
        None => Ok(()),
        Some(_) => Err(invalid("unprotected local changes")),
    }
}

/// Same safety guarantees as `resume_snapshot`, except when `allow_overwrite`
/// is explicitly confirmed by the user (existing files are still backed up to
/// `restores/<txn>/before` by `restore::apply`).
pub(super) fn resume_snapshot_ex(
    repo: &maltoria_saves::Repository,
    game: &maltoria_saves::GameIdentity,
    snapshot: &Snapshot,
    target_id: &str,
    known: &[PathBuf],
    probe: impl FnMut(&std::path::Path) -> io::Result<()>,
    allow_overwrite: bool,
) -> io::Result<Option<ConflictDetails>> {
    let registry = Registry::read(repo.root())?;
    let i = registry.installations.iter().position(|v| v.id == game.install_id && v.key.is_some())
        .ok_or_else(|| invalid("missing installation"))?;
    let set = registry.installations[i].sets.iter().find(|set| set.id == game.set_id && !set.imported_only
        && set.account == game.account && set.backend == game.backend)
        .ok_or_else(|| invalid("missing local profile"))?;
    let sources = set.sources_for_app(game.steam_app_id.as_deref())?;
    if sources.len() != snapshot.locations.len() {
        return Err(invalid("different save layouts"));
    }
    let mut paths = BTreeMap::new();
    let mut automatic = BTreeMap::new();
    for loc in &snapshot.locations {
        let mut matching = set.locations.iter().filter(|l| {
            if l.single_file != loc.single_file { return false; }
            if snapshot.game.set_id == game.set_id {
                l.portable() == *loc
            } else {
                sources.len() == 1 || (l.logical.root == loc.root && l.logical.relative == loc.relative
                    && !loc.relative.is_empty())
            }
        });
        let local = matching.next().ok_or_else(|| invalid("unbound location"))?;
        if matching.next().is_some() || paths.values().any(|p| Some(p) == local.physical.as_ref()) {
            return Err(invalid("ambiguous location"));
        }
        paths.insert(loc.id.clone(), local.physical.clone().ok_or_else(|| invalid("no root"))?);
        automatic.insert(loc.id.clone(), local.selected.clone().ok_or_else(|| invalid("no pin"))?);
    }
    let request = RestoreInput {
        registry, install_index: i, root: repo.root().into(), version: snapshot.id.clone(),
        ids: paths.keys().cloned().collect(), paths, automatic,
        create_only: Default::default(), owned: Default::default(),
    }.build(known)?;
    let preview = restore::preview(&request)?;
    let add_count = preview.changes().iter().filter(|c| c.kind == Kind::Add).count();
    let replace_count = preview.changes().iter().filter(|c| c.kind == Kind::Replace).count();
    let live = repo.live_entries(&sources, crate::saves::capture_limit)?;
    if !allow_overwrite
        && replace_count > 0
        && !repo.last_delivery(game)?.is_some_and(|old| old.entries == live)
        && !repo.list_snapshots()?.iter().rev()
            .find(|s| s.game == *game && s.trigger != maltoria_saves::Trigger::Safety && s.id != snapshot.id)
            .is_some_and(|old| old.entries == live)
    {
        return Ok(Some(ConflictDetails {
            game: game.clone(),
            snapshot: snapshot.clone(),
            target_id: target_id.to_owned(),
            add_count,
            replace_count,
            cloud_created_ms: snapshot.created_ms,
        }));
    }
    let ids: BTreeSet<_> = request.locations.iter().map(|l| l.id).collect();
    let approval = Approval { confirmed: ids.clone(), sensitive: ids, ..Default::default() };
    if add_count > 0 || replace_count > 0 {
        restore::apply(&request, &preview, &approval, probe)?;
    }
    repo.record_delivery(&Snapshot {
        game: game.clone(), id: Uuid::new_v4().to_string(),
        entries: repo.live_entries(&sources, crate::saves::capture_limit)?,
        locations: sources.into_iter().map(|s| s.location).collect(),
        ..snapshot.clone()
    }, target_id)?;
    Ok(None)
}
impl RestoreInput {
    fn recovery(root: &std::path::Path, registry: &Registry, txn: Uuid) -> Option<(Uuid, String, Self)> {
        let (game, locations) = restore::pending_binding(root, txn).ok()?;
        let (index, owner) = registry.installations.iter().enumerate()
            .find(|(_, i)| i.key.is_some() && i.id == game.to_string())?;
        let ids: Vec<_> = locations.iter().map(Uuid::to_string).collect();
        let mut matches = owner.sets.iter().filter(|set| !set.imported_only
            && ids.iter().all(|id| set.locations.iter().any(|l| l.id == *id)));
        let set = matches.next()?;
        if matches.next().is_some() { return None; }
        let mut paths = BTreeMap::new();
        let mut automatic = BTreeMap::new();
        for id in &ids {
            let loc = set.locations.iter().find(|l| &l.id == id)?;
            paths.insert(id.clone(), loc.physical.clone()?);
            automatic.insert(id.clone(), loc.selected.clone()?);
        }
        Some((txn, owner.work.title.clone(), Self {
            registry: registry.clone(), install_index: index, root: root.into(),
            // Recovery never reads a snapshot. Only target bindings are used.
            version: String::new(), create_only: BTreeSet::new(), ids, paths, automatic, owned: BTreeSet::new(),
        }))
    }

    fn build(&self, known: &[PathBuf]) -> io::Result<Request> {
        let install = &self.registry.installations[self.install_index];
        let container = PathBuf::from(
            &install
                .key
                .as_ref()
                .ok_or_else(|| invalid("installation is not bound"))?
                .container,
        )
        .canonicalize()?;
        let game = Uuid::parse_str(&install.id).map_err(io::Error::other)?;
        let mut roots = BTreeSet::new();
        let mut locations = vec![];
        for id in &self.ids {
            let Some(p) = self.paths.get(id) else {
                continue;
            };
            if self.create_only.contains(id)
                && !matches!(p.symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound)
            {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            if let Some(selected) = self.automatic.get(id) {
                match selected.canonicalize() {
                    Ok(real) if &real == p => (),
                    Err(e)
                        if e.kind() == io::ErrorKind::NotFound
                            && selected == p
                            && matches!(p.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound) =>
                    {
                        ()
                    }
                    _ => {
                        return Err(invalid(
                            "bound save directory was redirected; reselect the target",
                        ));
                    }
                }
            }
            let parent = p
                .parent()
                .ok_or_else(|| invalid("unsafe restore target"))?
                .canonicalize()?;
            // Reject changed selectors rather than silently canonicalizing a redirected target.
            if p.parent() != Some(parent.as_path()) {
                return Err(invalid(
                    "redirected restore target; reselect its physical directory",
                ));
            }
            roots.insert(parent);
            // An imported manifest is never sufficient evidence of deletion ownership.
            // Only per-file ownership declarations in this live preview may opt in.
            locations.push(Location {
                id: Uuid::parse_str(id).map_err(io::Error::other)?,
                source: self
                    .root
                    .join("snapshots")
                    .join(format!("{}.json", self.version)),
                target: p.clone(),
                owned_files: self
                    .owned
                    .iter()
                    .filter(|(owned, _)| owned.to_string() == *id)
                    .map(|(_, p)| p.clone())
                    .collect(),
                sensitive: true,
            });
        }
        if locations.is_empty() {
            return Err(invalid("no restore location selected"));
        }
        let paths: Vec<_> = locations.iter().map(|l| l.target.clone()).collect();
        let mut containers = restore::required_containers(&self.registry, game, known, &paths)?;
        containers.insert(container);
        Ok(Request {
            game,
            containers: containers.into_iter().collect(),
            repository: self.root.clone(),
            allowed_roots: roots.into_iter().collect(),
            locations,
            exact: !self.owned.is_empty(),
        })
    }
}
impl WhiskyApp {
    pub(super) fn restore_load(&mut self, cx: &mut Context<Self>) {
        if self.demo || self.save_restore.busy {
            return;
        }
        let ids = self.global_saves.selected_snapshots();
        self.restore_ids(ids, cx)
    }
    pub(super) fn restore_ids(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        if self.demo || self.save_restore.busy || self.global_saves.busy {
            return;
        }
        let requested = ids.len() == 1;
        self.save_restore.latest_only = ids.is_empty();
        let root = self.global_store_root();
        self.save_restore.generation = self.save_restore.generation.wrapping_add(1);
        let generation = self.save_restore.generation;
        self.save_restore.busy = true;
        let job = cx.background_executor().spawn(async move {
            let repo = maltoria_saves::Repository::open(root?)?;
            let registry = Registry::read(repo.root())?;
            let mut list = if let [id] = ids.as_slice() {
                vec![repo.read_snapshot(id)?]
            } else {
                repo.list_snapshots()?
            };
            list.reverse();
            if !ids.is_empty() {
                let selected: BTreeSet<_> = ids.into_iter().collect();
                list.retain(|s| selected.contains(&s.id))
            }
            let pending = restore::pending_transactions(repo.root())?;
            let recovery = pending.iter().filter_map(|id| RestoreInput::recovery(repo.root(), &registry, *id)).collect::<Vec<_>>();
            // This advisory inventory does not block browsing backups while
            // another writer is active or a preparation cannot be classified.
            let retained = restore::retained_preparations(repo.root())
                .ok()
                .flatten()
                .map_or(0, |p| p.recorded.len().saturating_add(p.unclassified.len()));
            Ok::<_, io::Error>((repo.root().to_owned(), registry, list, pending, recovery, retained))
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                let w = &mut this.save_restore;
                if w.generation != generation {
                    return;
                }
                w.busy = false;
                w.invalidate();
                w.paths.clear();
                w.create_only.clear();
                w.version = None;
                w.target = None;
                w.versions.clear();
                w.retained_preparations = 0;
                w.recovery.clear();
                match result {
                    Ok((root, registry, versions, pending, recovery, retained)) => {
                        w.recovery = recovery;
                        w.root = root;
                        w.registry = registry;
                        w.versions = versions;
                        w.has_pending = !pending.is_empty();
                        w.retained_preparations = retained;
                        if requested && w.versions.len() == 1 {
                            w.select_version(0);
                            if pending.is_empty() && w.select_exact() {
                                this.restore_preview_job(false, cx);
                                return;
                            }
                        }
                        w.message = if pending.is_empty() && w.versions.is_empty() {
                            Some(s().saves.no_history.into())
                        } else {
                            (pending.len() > w.recovery.len()).then(|| {
                                format!("{} · {}", s().save_restore.recover, s().save_restore.choose_install)
                            })
                        }
                    }
                    Err(e) => w.message = Some(crate::saves::describe_error(&e)),
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    pub(crate) fn receive_restore_folder(
        &mut self,
        purpose: &str,
        paths: &[String],
        cx: &mut Context<Self>,
    ) {
        let w = &mut self.save_restore;
        let Some((token, id, create)) = w.picker.clone() else {
            return;
        };
        if token != purpose {
            return;
        }
        w.picker = None;
        if paths.len() != 1 || w.busy {
            return;
        }
        let mut p = PathBuf::from(&paths[0]);
        if let Some(name) = create {
            if !safe_folder_name(&name) { return; }
            p.push(name);
            w.create_only.insert(id.clone());
        } else {
            w.create_only.remove(&id);
        }
        w.automatic.remove(&id);
        w.paths.insert(id, p);
        w.invalidate();
        cx.notify()
    }
    fn restore_preview_job(&mut self, recover: bool, cx: &mut Context<Self>) {
        self.restore_preview_or_recover(recover, None, cx);
    }

    fn restore_preview_or_recover(&mut self, recover: bool, txn: Option<Uuid>, cx: &mut Context<Self>) {
        if self.demo || self.save_restore.busy || self.global_saves.busy {
            return;
        }
        let w = &mut self.save_restore;
        let mut probe = self.bridge.restore_probe();
        let request = match txn {
            Some(id) => w.recovery.iter().find(|(key, _, _)| *key == id)
                .map(|(_, _, input)| input.clone()).ok_or_else(|| invalid("recovery no longer available")),
            None => w.request_input(),
        };
        let input = match request {
            Ok(v) => v,
            Err(e) => {
                w.message = Some(crate::saves::describe_error(&e));
                cx.notify();
                return;
            }
        };
        w.generation = w.generation.wrapping_add(1);
        let generation = w.generation;
        w.busy = true;
        let previous = w.preview.take();
        let mut approval = std::mem::take(&mut w.approval);
        w.message = None;
        let known: Vec<_> = self
            .bottles
            .iter()
            .map(|b| PathBuf::from(&b.path))
            .collect();
        let job = cx.background_executor().spawn(async move {
            if let Some(id) = txn {
                let registry = Registry::read(&input.root)?;
                if registry != input.registry || restore::pending_binding(&input.root, id)?.0.to_string()
                    != registry.installations[input.install_index].id {
                    return Err(invalid("recovery binding changed"));
                }
            }
            let request = input.build(&known)?;
            if recover {
                let ids = restore::recover(&request, &mut probe)?;
                if ids.is_empty() { return Err(invalid("no matching interrupted restore")); }
                return Ok((None, Some(format!("{} · {}", s().common.done, ids.len()))));
            }
            let p = restore::preview(&request)?;
            Ok::<_, io::Error>((Some((request, p)), None))
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                let w = &mut this.save_restore;
                if w.generation != generation {
                    return;
                }
                w.busy = false;
                match result {
                    Ok((p, message)) => {
                        if let (Some((_, before)), Some((_, after))) = (&previous, &p)
                            && before.same_restore_inputs(after)
                        {
                            let removals = |preview: &Preview| preview.changes().iter()
                                .filter(|c| c.kind == Kind::Remove)
                                .map(|c| (c.location, c.path.clone()))
                                .collect::<BTreeSet<_>>();
                            let old = removals(before);
                            let new = removals(after);
                            for (location, _) in old.symmetric_difference(&new) {
                                approval.confirmed.remove(location);
                                approval.sensitive.remove(location);
                            }
                            approval.remove.retain(|key| old.contains(key) && new.contains(key));
                            w.approval = approval;
                        }
                        w.page = 0;
                        w.preview = p;
                        w.message = message;
                        if recover {
                            w.recovery.retain(|(id, _, _)| Some(*id) != txn);
                            this.refresh_global_saves(cx);
                        }
                    }
                    Err(e) => w.message = Some(describe_restore_error(&e)),
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn apply_restore_queue(&mut self, cx: &mut Context<Self>) {
        if self.demo || self.save_restore.busy || self.global_saves.busy || self.save_restore.queued.is_empty() {
            return;
        }
        let w = &mut self.save_restore;
        let queue = std::mem::take(&mut w.queued);
        w.generation = w.generation.wrapping_add(1);
        w.busy = true;
        w.message = None;
        let mut probe = self.bridge.restore_probe();
        let known: Vec<_> = self
            .bottles
            .iter()
            .map(|b| PathBuf::from(&b.path))
            .collect();
        let job = cx.background_executor().spawn(async move {
            let preflight = (|| -> io::Result<()> {
                let requests = queue
                    .iter()
                    .map(|(r, _, _, _)| r.clone())
                    .collect::<Vec<_>>();
                restore::validate_batch(&requests)?;
                for (r, _, _, owner) in &queue {
                    let registry = Registry::read(&r.repository)?;
                    if !registry.installations.iter().any(|i| i == owner) {
                        return Err(invalid(
                            "installation or account binding changed; review again",
                        ));
                    }
                    let paths: Vec<_> = r.locations.iter().map(|l| l.target.clone()).collect();
                    let required = restore::required_containers(&registry, r.game, &known, &paths)?;
                    if required.iter().any(|c| !r.containers.contains(c)) {
                        return Err(invalid("shared target scope changed; review again"));
                    }
                }
                Ok(())
            })();
            if let Err(e) = preflight {
                return (queue, crate::saves::describe_error(&e), BTreeSet::new());
            }
            let mut results = vec![];
            let mut retry = vec![];
            let mut applied = BTreeSet::new();
            for entry in queue {
                let (r, v, a, _) = &entry;
                let msg = match restore::apply(r, v, a, &mut probe) {
                    Ok(id) => r
                        .repository
                        .join("restores")
                        .join(id.to_string())
                        .join("before")
                        .display()
                        .to_string(),
                    Err(e) => {
                        results.push(format!(
                            "{}: {}: {}",
                            entry.3.work.title,
                            s().common.error,
                            describe_restore_error(&e)
                        ));
                        retry.push(entry);
                        continue;
                    }
                };
                if let Some(id) = r
                    .locations
                    .first()
                    .and_then(|l| l.source.file_stem())
                    .and_then(|id| id.to_str())
                {
                    applied.insert(id.to_owned());
                }
                results.push(format!(
                    "{} · {}",
                    entry.3.work.title,
                    s().save_center.restored(&msg)
                ))
            }
            (retry, results.join("\n"), applied)
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                let w = &mut this.save_restore;
                w.busy = false;
                let (retry, message, applied) = result;
                this.global_saves.finish_imports(&applied);
                w.queued = retry;
                w.message = Some(message);
                this.refresh_global_saves(cx);
                this.refresh_visible_save(cx);
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    pub(crate) fn save_restore_controls(&self, cx: &Context<Self>) -> AnyElement {
        let w = &self.save_restore;
        let t = &s().save_restore;
        let c = &s().common;

        let warning_header = row()
            .gap(px(theme::SPACE_MD))
            .px(px(theme::SPACE_LG))
            .py(px(theme::SPACE_MD))
            .rounded(px(theme::RADIUS_SM))
            .bg(rgba(theme::warning_bg()))
            .border_1()
            .border_color(rgba(theme::warning_border()))
            .items_center()
            .child(icon("triangle-alert", theme::ICON_MD).text_color(rgb(theme::warning_fg())))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .typ_leading(theme::TypeRole::LabelLarge)
                    .text_color(rgb(theme::warning_fg()))
                    .child(t.warning),
            )
            .child(
                Button::new("restore-open")
                    .primary()
                    .small()
                    .icon(icon("refresh-cw", theme::ICON_SM))
                    .label(t.choose_version)
                    .disabled(w.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.restore_load(cx))),
            );

        let mut body = col().gap(px(theme::SPACE_XL)).child(warning_header);

        if w.busy {
            return body
                .child(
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
                                .child(c.processing),
                        ),
                )
                .into_any_element();
        }

        if let Some(m) = &w.message {
            body = body.child(
                row()
                    .gap(px(theme::SPACE_MD))
                    .px(px(theme::SPACE_LG))
                    .py(px(theme::SPACE_MD))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::card_bg_subtle()))
                    .border_1()
                    .border_color(rgba(theme::card_border()))
                    .items_start()
                    .child(icon("info", theme::ICON_SM).text_color(rgb(theme::subtext())))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family("monospace")
                            .typ_leading(theme::TypeRole::LabelLarge)
                            .text_color(rgb(theme::text()))
                            .child(m.clone()),
                    ),
            );
        }

        for (index, (txn, title, input)) in w.recovery.iter().enumerate() {
            let id = *txn;
            let mut details = col().gap(px(theme::SPACE_SM));
            for path in input.paths.values() {
                details = details.child(muted(path.display().to_string()));
            }
            body = body.child(section_card(title.clone(), None, details.child(
                Button::new(("restore-interrupted", index)).label(t.recover)
                    .disabled(self.global_saves.busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.restore_preview_or_recover(true, Some(id), cx);
                    })),
            )));
        }

        if w.retained_preparations != 0 {
            body = body.child(muted(
                s().save_restore
                    .preparations_retained(&w.retained_preparations.to_string()),
            ));
        }

        // Step 1: Version list
        if !w.versions.is_empty() && w.version.is_none() {
            let mut ver_list = col().gap(px(theme::SPACE_SM));
            let shown = w.visible_versions();
            let older = w.versions.len() - shown.len();
            for i in shown {
                let snap = &w.versions[i];
                let selected = w.version == Some(i);
                ver_list = ver_list.child(
                    row()
                        .id(("restore-ver", i))
                        .w_full()
                        .gap(px(theme::SPACE_MD))
                        .px(px(theme::SPACE_LG))
                        .py(px(theme::SPACE_MD))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgba(if selected {
                            theme::accent_subtle_bg()
                        } else {
                            theme::card_bg_subtle()
                        }))
                        .border_1()
                        .border_color(rgba(if selected {
                            theme::accent_subtle_border()
                        } else {
                            theme::card_border()
                        }))
                        .items_center()
                        .cursor_pointer()
                        .hover(|d| d.bg(rgba(theme::hover())))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let w = &mut this.save_restore;
                            w.select_version(i);
                            if !w.has_pending && w.select_exact() {
                                this.restore_preview_job(false, cx)
                            }
                            cx.notify()
                        }))
                        .child(icon("clock-3", theme::ICON_SM).text_color(rgb(if selected {
                            theme::accent_fg()
                        } else {
                            theme::muted_color()
                        })))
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
                                        .child(snap.game.title.clone()),
                                )
                                .child(
                                    muted(date(snap.created_ms)).typ(theme::TypeRole::LabelMedium),
                                ),
                        )
                        .child(pill_badge(
                            snap.game.backend.clone(),
                            theme::badge_bg(),
                            theme::badge_text(),
                            None,
                        )),
                );
            }
            if older > 0 {
                ver_list = ver_list.child(
                    row().child(
                        Button::new("restore-older")
                            .small()
                            .ghost()
                            .label(t.older_versions(&older.to_string()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_restore.latest_only = false;
                                cx.notify()
                            })),
                    ),
                );
            }
            body = body.child(section_card(t.choose_version, None, ver_list));
        }

        // Step 2: Target installation & account
        if let Some(snap) = w.version.and_then(|i| w.versions.get(i)) {
            if w.preview.is_none() {
                let snap_summary = row()
                    .gap(px(theme::SPACE_XS))
                    .flex_wrap()
                    .items_center()
                    .px(px(theme::SPACE_MD))
                    .py(px(theme::SPACE_SM))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::accent_subtle_bg()))
                    .border_1()
                    .border_color(rgba(theme::accent_subtle_border()))
                    .child(
                        div()
                            .typ(theme::TypeRole::BodyMedium)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::accent_fg()))
                            .child(format!("{} · {}", snap.game.title, date(snap.created_ms))),
                    )
                    .child(pill_badge(
                        snap.game.container_label.as_deref().unwrap_or(c.unknown),
                        theme::card_bg(),
                        theme::subtext(),
                        Some(theme::card_border()),
                    ))
                    .child(pill_badge(
                        snap.game.backend.clone(),
                        theme::card_bg(),
                        theme::subtext(),
                        Some(theme::card_border()),
                    ))
                    .child(pill_badge(
                        snap.game.account.as_deref().unwrap_or(c.default_label),
                        theme::card_bg(),
                        theme::subtext(),
                        Some(theme::card_border()),
                    ));

                let mut choices = vec![];
                for (i, install) in w.registry.installations.iter().enumerate() {
                    if install.key.is_none() {
                        continue;
                    }
                    for (j, set) in install.sets.iter().enumerate() {
                        let rank =
                            if install.id == snap.game.install_id && set.id == snap.game.set_id {
                                0
                            } else if install.id == snap.game.install_id {
                                1
                            } else if snap
                                .game
                                .bindings
                                .iter()
                                .any(|(k, v)| install.work.bindings.get(k) == Some(v))
                            {
                                2
                            } else if install.work.title == snap.game.title {
                                3
                            } else {
                                4
                            };
                        choices.push((rank, i, j));
                    }
                }
                choices.sort();
                // Unrelated games stay one click away unless nothing else matches.
                let related = choices.iter().filter(|(rank, _, _)| *rank < 4).count();
                let others = if related == 0 || w.all_targets { 0 } else { choices.len() - related };
                let mut target_col = col().gap(px(theme::SPACE_SM)).child(snap_summary);
                if !choices.iter().any(|(rank, _, _)| *rank == 0) {
                    let set = snap.game.set_id.clone();
                    target_col = target_col.child(
                        row()
                            .items_center()
                            .flex_wrap()
                            .gap(px(theme::SPACE_MD))
                            .child(muted(s().save_identity.relink_hint).flex_1().min_w_0())
                            .child(
                                Button::new("restore-link")
                                    .label(s().save_identity.relink)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.link_imported_save(set.clone(), cx)
                                    })),
                            ),
                    );
                }
                let listed = choices.len() - others;
                for (idx, (_, i, j)) in choices.into_iter().take(listed).enumerate() {
                    let install = &w.registry.installations[i];
                    let set = &install.sets[j];
                    let selected = w.target == Some((i, j));
                    target_col = target_col.child(
                        row()
                            .id(("restore-bind", idx))
                            .w_full()
                            .gap(px(theme::SPACE_MD))
                            .px(px(theme::SPACE_LG))
                            .py(px(theme::SPACE_MD))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(if selected {
                                theme::accent_subtle_bg()
                            } else {
                                theme::card_bg_subtle()
                            }))
                            .border_1()
                            .border_color(rgba(if selected {
                                theme::accent_subtle_border()
                            } else {
                                theme::card_border()
                            }))
                            .items_center()
                            .cursor_pointer()
                            .hover(|d| d.bg(rgba(theme::hover())))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.save_restore.select_target(i, j);
                                if this.save_restore.fully_mapped() {
                                    this.restore_preview_job(false, cx);
                                }
                                cx.notify()
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .typ(theme::TypeRole::BodyMedium)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme::text()))
                                    .truncate()
                                    .child(install.work.title.clone()),
                            )
                            .child(pill_badge(
                                install.container_name.clone(),
                                theme::badge_bg(),
                                theme::badge_text(),
                                None,
                            ))
                            .child(pill_badge(
                                set.backend.clone(),
                                theme::card_bg(),
                                theme::subtext(),
                                Some(theme::card_border()),
                            ))
                            .child(pill_badge(
                                set.account.as_deref().unwrap_or(c.default_label),
                                theme::card_bg(),
                                theme::muted_color(),
                                Some(theme::card_border()),
                            )),
                    );
                }
                if others > 0 {
                    target_col = target_col.child(
                        row().child(
                            Button::new("restore-others")
                                .small()
                                .ghost()
                                .label(t.other_games(&others.to_string()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_restore.all_targets = true;
                                    cx.notify()
                                })),
                        ),
                    );
                }
                body = body.child(section_card(t.choose_install, None, target_col));

                // Step 3: Folder mapping
                if w.target.is_some() {
                    let mut map_col = col().gap(px(theme::SPACE_SM));
                    for (i, l) in snap.locations.iter().enumerate() {
                        let id = l.id.clone();
                        let skip = id.clone();
                        let mapped = w.paths.get(&id).map(|p| p.display().to_string());
                        let mut buttons = row().gap(px(theme::SPACE_SM)).flex_wrap();
                        let single_file = l.single_file;
                        for (create, label) in [(false, if single_file { s().saves.pin_file } else { t.choose_folder }),
                                                (true, if single_file { s().saves.new_file } else { t.create_folder })] {
                            let id = id.clone();
                            let suggestion = std::path::Path::new(&l.relative).file_name()
                                .and_then(|p| p.to_str()).or(Some(l.label.as_str())).filter(|s| safe_folder_name(s))
                                .unwrap_or_default().to_owned();
                            buttons = buttons.child(
                                Button::new((
                                    if create {
                                        "restore-create"
                                    } else {
                                        "restore-pick"
                                    },
                                    i,
                                ))
                                .small()
                                .label(label)
                                .disabled(!self.service_available(if single_file && !create { "system.choosePath" } else { "system.chooseFolders" }))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        let w = &mut this.save_restore;
                                        if w.busy { return; }
                                        if create {
                                            let field = cx.new(|cx| InputState::new(window, cx));
                                            field.update(cx, |s, cx| s.set_value(suggestion.clone(), window, cx));
                                            w.folder_name = Some((id.clone(), field));
                                            cx.notify();
                                            return;
                                        }
                                        let token = format!("save-restore-{}", Uuid::new_v4());
                                        let start = w
                                            .paths
                                            .get(&id)
                                            .map(|p| p.display().to_string())
                                            .unwrap_or_default();
                                        w.picker = Some((token.clone(), id.clone(), None));
                                        if single_file {
                                            let parent = std::path::Path::new(&start).parent().and_then(|p| p.to_str());
                                            this.bridge.choose_path(&token, "file", parent, None, &[]);
                                        } else {
                                            this.bridge.choose_folders(&token, &start);
                                        }
                                    },
                                )),
                            );
                        }
                        if let Some((_, field)) = w.folder_name.as_ref().filter(|(key, _)| key == &id) {
                            let field = field.clone();
                            let target = id.clone();
                            map_col = map_col.child(muted(t.new_folder_hint))
                                .child(row().gap(px(theme::SPACE_SM))
                                    .child(Input::new(&field))
                                    .child(Button::new(("restore-parent", i)).label(t.choose_folder)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let name = field.read(cx).value().to_string();
                                            if !safe_folder_name(&name) {
                                                this.show_notice(s().save_restore.new_folder_hint, cx);
                                                return;
                                            }
                                            let w = &mut this.save_restore;
                                            if w.busy || w.folder_name.as_ref().is_none_or(|(key, current)| key != &target || current != &field) { return; }
                                            let token = format!("save-restore-{}", Uuid::new_v4());
                                            w.picker = Some((token.clone(), target.clone(), Some(name)));
                                            this.bridge.choose_folders(&token, "");
                                        }))));
                        }
                        buttons = buttons.child(
                            Button::new(("restore-skip", i))
                                .small()
                                .ghost()
                                .label(t.keep_in_repo)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.save_restore.paths.remove(&skip);
                                    this.save_restore.create_only.remove(&skip);
                                    this.save_restore.invalidate();
                                    cx.notify()
                                })),
                        );
                        map_col = map_col.child(
                            col()
                                .gap(px(theme::SPACE_SM))
                                .p(px(theme::SPACE_LG))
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
                                                .typ(theme::TypeRole::BodyMedium)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(theme::text()))
                                                .child(l.label.clone()),
                                        )
                                        .child(pill_badge(
                                            format!("{}/{}", l.root, l.relative),
                                            theme::badge_bg(),
                                            theme::badge_text(),
                                            None,
                                        )),
                                )
                                .child(
                                    row()
                                        .gap(px(theme::SPACE_SM))
                                        .items_center()
                                        .child(
                                            icon("arrow-right", theme::ICON_XS)
                                                .text_color(rgb(theme::muted_color())),
                                        )
                                        .child(match mapped {
                                            Some(path) => div()
                                                .flex_1()
                                                .min_w_0()
                                                .font_family("monospace")
                                                .typ(theme::TypeRole::LabelLarge)
                                                .text_color(rgb(theme::text()))
                                                .truncate()
                                                .child(path)
                                                .into_any_element(),
                                            None => pill_badge(
                                                c.skipped,
                                                theme::warning_bg(),
                                                theme::warning_fg(),
                                                Some(theme::warning_border()),
                                            )
                                            .into_any_element(),
                                        }),
                                )
                                .child(buttons),
                        );
                    }
                    map_col = map_col.child(divider_line()).child(
                        row()
                            .gap(px(theme::SPACE_SM))
                            .child(
                                Button::new("restore-diff")
                                    .primary()
                                    .label(t.preview)
                                    .disabled(w.paths.is_empty())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.restore_preview_job(false, cx)
                                    })),
                            )
                            .when(w.has_pending || self.global_saves.restore_pending(), |r| {
                                r.child(
                                    Button::new("restore-recover")
                                        .label(t.recover)
                                        .disabled(w.paths.is_empty())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.restore_preview_job(true, cx)
                                        })),
                                )
                            }),
                    );
                    body = body.child(section_card(t.choose_folder, None, map_col));
                }
            }
        }
        // Step 4: Diff Preview & Approval
        if let Some((r, p)) = &w.preview {
            let mut diff_col = col().gap(px(theme::SPACE_MD));
            if let (Some(snap), Some((i, j))) =
                (w.version.and_then(|n| w.versions.get(n)), w.target)
            {
                let install = &w.registry.installations[i];
                let set = &install.sets[j];
                diff_col = diff_col.child(
                    row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(theme::SPACE_SM))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .typ(theme::TypeRole::TitleMedium)
                                        .text_color(rgb(theme::text()))
                                        .child(format!(
                                            "{} · {}",
                                            snap.game.title,
                                            date(snap.created_ms)
                                        )),
                                )
                                .child(muted(format!(
                                    "→ {} · {} · {} · {}",
                                    install.work.title,
                                    install.container_name,
                                    set.backend,
                                    set.account.as_deref().unwrap_or(c.default_label)
                                ))),
                        )
                        .child(
                            Button::new("restore-edit")
                                .small()
                                .ghost()
                                .label(c.edit)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let w = &mut this.save_restore;
                                    w.invalidate();
                                    cx.notify()
                                })),
                        ),
                );
            }
            let mut counts = row().gap(px(theme::SPACE_SM)).items_center().flex_wrap();
            for (kind, label, color) in [
                (Kind::Add, c.add, theme::installed_fg()),
                (Kind::Replace, t.replace, theme::accent_fg()),
                (Kind::Keep, t.keep, theme::subtext()),
                (Kind::Remove, c.remove, theme::danger_fg()),
            ] {
                let n = p.changes().iter().filter(|x| x.kind == kind).count();
                if n > 0 {
                    counts = counts.child(pill_badge(
                        format!("{label} · {n}"),
                        theme::badge_bg(),
                        color,
                        None,
                    ));
                }
            }
            diff_col = diff_col.child(
                counts.child(
                    Button::new("restore-details")
                        .small()
                        .ghost()
                        .label(if w.expanded { c.collapse } else { c.details })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save_restore.expanded = !this.save_restore.expanded;
                            this.save_restore.page = 0;
                            cx.notify()
                        })),
                ),
            );
            if w.expanded || p.changes().iter().any(|c| c.kind == Kind::Remove) {
                let visible = p.changes().iter().enumerate().filter(|(_, c)| w.expanded || c.kind == Kind::Remove);
                let visible_count = visible.clone().count();
                for (idx, change) in visible.skip(w.page * 40).take(40) {
                    let (kind, k_bg, k_fg, k_border) = match change.kind {
                        Kind::Add => (c.add, theme::installed_bg(), theme::installed_fg(), None),
                        Kind::Replace => (
                            t.replace,
                            theme::accent_subtle_bg(),
                            theme::accent_fg(),
                            Some(theme::accent_subtle_border()),
                        ),
                        Kind::Keep => (t.keep, theme::badge_bg(), theme::badge_text(), None),
                        Kind::Remove => (
                            c.remove,
                            theme::danger_bg(),
                            theme::danger_fg(),
                            Some(theme::danger_border()),
                        ),
                    };
                    let mut change_box = col()
                        .gap(px(theme::SPACE_XS))
                        .px(px(theme::SPACE_MD))
                        .py(px(theme::SPACE_SM))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgba(theme::card_bg_subtle()))
                        .border_1()
                        .border_color(rgba(theme::card_border()));
                    if let Some(l) = r.locations.iter().find(|l| l.id == change.location) {
                        change_box = change_box.child(
                            row()
                                .gap(px(theme::SPACE_SM))
                                .items_center()
                                .child(pill_badge(kind, k_bg, k_fg, k_border))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .font_family("monospace")
                                        .typ(theme::TypeRole::LabelMedium)
                                        .text_color(rgb(theme::text()))
                                        .truncate()
                                        .child(l.target.join(&change.path).display().to_string()),
                                ),
                        );
                    }
                    if p.live_extra_file(change) {
                        let own = (change.location, change.path.clone());
                        if change.kind == Kind::Keep {
                            change_box = change_box.child(
                                row().child(
                                    Button::new(("restore-owned", idx))
                                        .small()
                                        .label(t.own_file)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.save_restore.owned.insert(own.clone());
                                            this.restore_preview_job(false, cx);
                                        })),
                                ),
                            );
                        } else if change.kind == Kind::Remove {
                            let undo = own.clone();
                            change_box = change_box.child(
                                row()
                                    .gap(px(theme::SPACE_SM))
                                    .child(
                                        Button::new(("restore-preserve", idx))
                                            .small()
                                            .label(t.keep)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.save_restore.owned.remove(&undo);
                                                this.restore_preview_job(false, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new(("restore-delete", idx))
                                            .small()
                                            .label(t.confirm_delete)
                                            .disabled(w.approval.remove.contains(&own))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.save_restore
                                                    .approval
                                                    .remove
                                                    .insert(own.clone());
                                                cx.notify()
                                            })),
                                    ),
                            );
                        }
                    }
                    diff_col = diff_col.child(change_box);
                }

                if visible_count > 40 {
                    diff_col = diff_col.child(
                        row()
                            .gap(px(theme::SPACE_SM))
                            .justify_end()
                            .child(
                                Button::new("restore-prev")
                                    .small()
                                    .label(c.previous_page)
                                    .disabled(w.page == 0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_restore.page =
                                            this.save_restore.page.saturating_sub(1);
                                        cx.notify()
                                    })),
                            )
                            .child(
                                Button::new("restore-next")
                                    .small()
                                    .label(c.next_page)
                                    .disabled((w.page + 1) * 40 >= visible_count)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_restore.page += 1;
                                        cx.notify()
                                    })),
                            ),
                    );
                }
            }
            diff_col = diff_col.child(divider_line());

            for (i, l) in r.locations.iter().enumerate() {
                let id = l.id;
                let accepted = w.approval.confirmed.contains(&id);
                let risk_accepted = w.approval.sensitive.contains(&id);
                diff_col = diff_col.child(
                    row()
                        .gap(px(theme::SPACE_SM))
                        .px(px(theme::SPACE_MD))
                        .py(px(theme::SPACE_SM))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgba(if risk_accepted {
                            theme::installed_bg()
                        } else {
                            theme::card_bg()
                        }))
                        .border_1()
                        .border_color(rgba(theme::card_border()))
                        .items_center()
                        .flex_wrap()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family("monospace")
                                .typ(theme::TypeRole::LabelMedium)
                                .text_color(rgb(theme::text()))
                                .child(l.target.display().to_string()),
                        )
                        .child(
                            Button::new(("restore-risk", i))
                                .small()
                                .label(t.confirm_risk)
                                .disabled(accepted && risk_accepted)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.save_restore.approval.confirmed.insert(id);
                                    this.save_restore.approval.sensitive.insert(id);
                                    cx.notify()
                                })),
                        ),
                );
            }

            diff_col = diff_col.child(
                row()
                    .flex_wrap()
                    .gap(px(theme::SPACE_SM))
                    .justify_end()
                    .child(
                        Button::new("restore-queue")
                            .label(t.queue)
                            .disabled(!w.approved())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_restore.enqueue();
                                cx.notify()
                            })),
                    )
                    .when(w.queued.is_empty(), |r| {
                        let can_overwrite = w.removals_approved();
                        r.child(
                            Button::new("restore-now")
                                .primary()
                                .label(s().save_center.apply)
                                .disabled(!can_overwrite)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if !this.demo
                                        && this.save_restore.queued.is_empty()
                                        && this.save_restore.approve_locations_for_overwrite()
                                        && this.save_restore.enqueue()
                                    {
                                        this.apply_restore_queue(cx);
                                    }
                                })),
                        )
                    }),
            );
            body = body.child(section_card(t.preview, None, diff_col));
        }

        // Step 5: Queued restores
        if !w.queued.is_empty() {
            let mut queue_col = col().gap(px(theme::SPACE_SM));
            for (r, _, _, installation) in &w.queued {
                for l in &r.locations {
                    queue_col = queue_col.child(
                        row()
                            .gap(px(theme::SPACE_SM))
                            .px(px(theme::SPACE_MD))
                            .py(px(theme::SPACE_SM))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(theme::accent_subtle_bg()))
                            .border_1()
                            .border_color(rgba(theme::accent_subtle_border()))
                            .items_center()
                            .child(
                                icon("shield-check", theme::ICON_SM)
                                    .text_color(rgb(theme::accent_fg())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family("monospace")
                                    .typ(theme::TypeRole::LabelLarge)
                                    .text_color(rgb(theme::text()))
                                    .truncate()
                                    .child(format!("{} · {}", installation.work.title, l.target.display())),
                            ),
                    );
                }
            }
            queue_col = queue_col.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .pt(px(theme::SPACE_XS))
                    .justify_end()
                    .child(
                        Button::new("restore-clear")
                            .ghost()
                            .label(c.cancel)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_restore.queued.clear();
                                cx.notify()
                            })),
                    )
                    .child(
                        Button::new("restore-apply")
                            .primary()
                            .icon(icon("check", theme::ICON_SM))
                            .label(t.apply)
                            .on_click(cx.listener(|this, _, _, cx| this.apply_restore_queue(cx))),
                    ),
            );
            body = body.child(section_card(t.apply, None, queue_col));
        }

        body.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{PathBuf, Registry, Uuid, WhiskyApp, restore};
    use gpui_kit::TestAppContext;
    use maltoria_saves::{GameIdentity, Repository, Source, Trigger, identity::EntryKey};
    use std::fs;

    #[test]
    fn continuation_uses_local_pins_and_protects_unsaved_changes() {
        let root = std::env::temp_dir().canonicalize().unwrap()
            .join(format!("continuation-{}", Uuid::new_v4()));
        let bottle = root.join("bottle");
        let local = bottle.join("saves");
        let other = root.join("other");
        fs::create_dir_all(&local).unwrap();
        fs::create_dir(&other).unwrap();
        let repo = Repository::open(root.join("repo")).unwrap();
        let ctx = maltoria_saves::identity::CatalogEntry {
            key: EntryKey { container: bottle.display().to_string(), entry: "game".into() },
            work: Default::default(), container_name: "fixture".into(), executable: None,
            game_directory: None, backend: "wine".into(), scope_path: None, account: None,
        };
        let (game, _) = maltoria_saves::identity::resolve_current(repo.root(), &ctx, std::slice::from_ref(&local)).unwrap();
        let source = Source {
            location: maltoria_saves::Location {
                id: Uuid::new_v4().to_string(), root: "custom".into(), ..Default::default()
            },
            physical: other.clone(),
        };
        let foreign = GameIdentity {
            install_id: Uuid::new_v4().to_string(), set_id: Uuid::new_v4().to_string(), ..game.clone()
        };
        let capture = || repo.lock().unwrap().capture(&foreign, std::slice::from_ref(&source), Trigger::Manual, false, |_| Ok(())).unwrap().snapshot;
        let apply = |snap: &maltoria_saves::Snapshot| super::resume_snapshot(&repo, &game, snap, "fixture", std::slice::from_ref(&bottle), |_| Ok(()));
        fs::write(other.join("slot"), b"one").unwrap();
        apply(&capture()).unwrap();
        assert_eq!(fs::read(local.join("slot")).unwrap(), b"one");
        fs::write(other.join("slot"), b"two").unwrap();
        apply(&capture()).unwrap();
        assert_eq!(fs::read(local.join("slot")).unwrap(), b"two");
        fs::write(local.join("slot"), b"unsaved").unwrap();
        fs::write(other.join("slot"), b"three").unwrap();
        assert!(apply(&capture()).is_err());
        assert_eq!(fs::read(local.join("slot")).unwrap(), b"unsaved");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn proposed_folder_is_one_safe_component() {
        assert!(super::safe_folder_name("SaveData"));
        for name in ["", "..", ".hidden", "sub/path", "sub\\path", "C:", "name.", " foo", "a\0b"] {
            assert!(!super::safe_folder_name(name));
        }
    }

    // Drive the real GPUI background action, including its helper callback.
    // A reviewed, legitimate plan is still not authority to overwrite a game
    // when the connected helper disappears between preview and Apply.
    #[gpui_kit::test]
    fn reviewed_restore_wizard_fails_closed_if_helper_disconnects(cx: &mut TestAppContext) {
        wizard_fixture(cx, false);
    }

    #[cfg(target_os = "linux")]
    #[gpui_kit::test]
    #[ignore = "requires the current real Swift helper and an isolated test home"]
    fn reviewed_restore_wizard_applies_through_real_swift_helper(cx: &mut TestAppContext) {
        wizard_fixture(cx, true);
    }

    fn wizard_fixture(cx: &mut TestAppContext, real_helper: bool) {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("maltoria-wizard-test-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let bottle = root.join("bottle");
        let target = bottle.join("slotdir");
        fs::create_dir_all(&target).unwrap();
        let repo = Repository::open(root.join("repo")).unwrap();
        let game = GameIdentity {
            install_id: Uuid::new_v4().to_string(),
            set_id: Uuid::new_v4().to_string(),
            title: "Synthetic".into(),
            backend: "wine".into(),
            ..Default::default()
        };
        let loc = maltoria_saves::Location {
            single_file: false,
            id: Uuid::new_v4().to_string(),
            root: "game".into(),
            label: "slot".into(),
            relative: "slotdir".into(),
        };
        Registry::update(repo.root(), |r| {
            r.remember_import(&game, std::slice::from_ref(&loc))?;
            r.bind_catalog(
                &game.set_id,
                &maltoria_saves::identity::CatalogEntry {
                    key: EntryKey {
                        container: bottle.display().to_string(),
                        entry: "synthetic".into(),
                    },
                    work: Default::default(),
                    container_name: "fixture".into(),
                    executable: None,
                    game_directory: None,
                    backend: game.backend.clone(),
                    scope_path: None,
                    account: game.account.clone(),
                },
                None,
            )?;
            r.bind_folder(&game.set_id, &loc.id, &target, repo.root())
        })
        .unwrap();
        fs::write(target.join("slot"), b"archived").unwrap();
        let snap = repo
            .lock()
            .unwrap()
            .capture(
                &game,
                &[Source {
                    location: loc,
                    physical: target.clone(),
                }],
                Trigger::Manual,
                false,
                |_| Ok(()),
            )
            .unwrap()
            .snapshot;
        fs::write(target.join("slot"), b"live").unwrap();
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app);
        });
        let (_events, rx) = smol::channel::unbounded();
        let fixture_probe = root.join("runtime/bin/wineserver.seen");
        let bridge = if real_helper {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let helper = std::env::var_os("WHISKY_BRIDGE_HELPER")
                .map(PathBuf::from)
                .expect("build the real Swift helper before running this test")
                .canonicalize()
                .unwrap();
            let runtime = root.join("runtime");
            let bin = runtime.join("bin");
            fs::create_dir_all(&bin).unwrap();
            // A host-native ELF suffices to detect the architecture. No game or Wine is run.
            fs::copy("/bin/false", bin.join("wine")).unwrap();
            let server = bin.join("wineserver");
            fs::write(&server, b"#!/bin/sh\n[ \"$#\" = 1 ] && [ \"$1\" = -k0 ] || exit 42\nprintf '%s\\n' \"$WINEPREFIX\" >> \"$0.seen\"\nexit 1\n").unwrap();
            fs::set_permissions(&server, fs::Permissions::from_mode(0o700)).unwrap();
            let alias = root.join("registered-bottle");
            symlink(&bottle, &alias).unwrap();
            let mut args = vec!["-u".to_owned(), "WHISKY_BRIDGE_NO_WINE".into()];
            for (key, relative) in [
                ("HOME", "home"),
                ("XDG_DATA_HOME", "data"),
                ("XDG_CONFIG_HOME", "config"),
                ("XDG_CACHE_HOME", "cache"),
                ("XDG_RUNTIME_DIR", "run"),
            ] {
                let path = root.join(relative);
                fs::create_dir(&path).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
                args.push(format!("{key}={}", path.display()));
            }
            args.extend([
                helper.display().to_string(),
                "--container".into(),
                alias.display().to_string(),
                "--registry".into(),
                root.join("registry.json").display().to_string(),
                "--wine-runtime".into(),
                runtime.display().to_string(),
            ]);
            let (bridge, _events) =
                crate::bridge::BridgeSupervisor::start_with_spawner(move || {
                    whisky_bridge::Client::spawn(
                        std::path::Path::new("/usr/bin/env"),
                        &args,
                        std::time::Duration::from_secs(8),
                    )
                    .map_err(|e| e.to_string())
                });
            bridge
        } else {
            crate::bridge::BridgeSupervisor::disconnected_for_tests()
        };
        let window =
            cx.add_window(|window, cx| WhiskyApp::new_with_bridge(window, cx, bridge, rx, false));
        window
            .update(cx, |app, _, cx| {
                let w = &mut app.save_restore;
                w.root = repo.root().into();
                w.registry = Registry::read(repo.root()).unwrap();
                w.versions = vec![snap];
                w.select_version(0);
                assert!(w.request_input().is_err());
                // Matching titles, stale paths and different Steam identities
                // cannot enter the direct preview.
                w.versions[0].game.account = Some("another".into());
                assert!(!w.select_exact());
                w.versions[0].game.account = None;
                let physical = w.registry.installations[0].sets[0].locations[0]
                    .physical
                    .take();
                assert!(!w.select_exact());
                w.registry.installations[0].sets[0].locations[0].physical = physical;
                assert!(w.select_exact());
                assert!(w.fully_mapped());
                w.has_pending = true;
                assert!(!w.fully_mapped(), "an interrupted restore comes first");
                w.has_pending = false;
                let mapped = std::mem::take(&mut w.paths);
                assert!(!w.fully_mapped());
                w.paths = mapped;
                // Newest first: safety copy, latest backup, older backup, another set.
                let first = w.versions[0].clone();
                let mut safety = first.clone();
                safety.trigger = Trigger::Safety;
                let mut other = first.clone();
                other.game.set_id = Uuid::new_v4().to_string();
                let saved = std::mem::replace(
                    &mut w.versions,
                    vec![safety, first.clone(), first, other],
                );
                w.latest_only = true;
                assert_eq!(w.visible_versions(), [1, 3]);
                w.latest_only = false;
                assert_eq!(w.visible_versions().len(), 4);
                w.versions = saved;
                let req = w.request_input().unwrap().build(&[]).unwrap();
                let preview = restore::preview(&req).unwrap();
                let id = req.locations[0].id;
                w.preview = Some((req, preview));
                assert!(!w.enqueue());
                w.approval.confirmed.insert(id);
                assert!(!w.enqueue());
                w.approval.sensitive.insert(id);
                assert!(w.enqueue());
                assert!(!w.enqueue());
                assert_eq!(w.queued.len(), 1);
                app.apply_restore_queue(cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |app, _, _| {
                assert!(!app.save_restore.busy);
                let message = app.save_restore.message.as_deref().unwrap();
                if real_helper {
                    assert!(app.save_restore.queued.is_empty(), "{message}");
                    assert!(message.contains("/before"), "{message}");
                } else {
                    assert!(message.contains("helper unavailable"), "{message}");
                    assert_eq!(app.save_restore.queued.len(), 1);
                }
            })
            .unwrap();
        if real_helper {
            assert_eq!(fs::read(target.join("slot")).unwrap(), b"archived");
            assert!(repo.root().join("restores").is_dir());
            let checked = fs::read_to_string(fixture_probe)
                .expect("real helper must invoke its non-starting runtime status provider");
            assert!(
                checked
                    .lines()
                    .any(|p| std::path::Path::new(p).canonicalize().ok().as_ref() == Some(&bottle)),
                "{checked}"
            );
        } else {
            assert_eq!(fs::read(target.join("slot")).unwrap(), b"live");
            assert!(!repo.root().join("restores").exists());
        }
    }
}
