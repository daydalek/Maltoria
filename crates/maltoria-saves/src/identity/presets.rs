//! Picker shortcuts are not write permissions. Only narrow, unambiguous
//! paths below locally verified roots may become automatic bindings.
use super::*;
use crate::Snapshot;
use std::collections::BTreeSet;

#[derive(Clone, Debug)]
pub struct Shortcut {
    pub root: &'static str,
    pub path: PathBuf,
    pub profile: String,
}

impl Shortcut {
    pub fn suffix(&self) -> &'static str {
        PROFILES
            .iter()
            .find(|(_, root)| self.root == *root)
            .map_or(self.root, |(suffix, _)| suffix)
    }
}

pub fn shortcuts(ctx: &CatalogEntry) -> Vec<Shortcut> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |root, path: PathBuf, profile: &str| {
        if path.is_absolute() && path.is_dir() && seen.insert(path.clone()) {
            out.push(Shortcut {
                root,
                path,
                profile: profile.into(),
            });
        }
    };
    if let Some(game) = &ctx.game_directory {
        add("game", game.clone(), "");
    }
    for (kind, path, profile) in mapping::profile_roots(ctx) {
        add(kind, path, &profile);
    }

    out
}

/// Fresh installations have no local save UUID yet. Empty IDs never
/// match a validated remote UUID. A title is not a cross-device key.
pub fn lookup_identity(ctx: &CatalogEntry) -> GameIdentity {
    GameIdentity {
        title: ctx.work.title.clone(),
        original_title: ctx.work.original_title.clone(),
        developer: ctx.work.developer.clone(),
        backend: ctx.backend.clone(),
        account: ctx.account.clone(),
        bindings: ctx.work.bindings.clone(),
        steam_app_id: ctx.work.launch_steam_app_id.clone(),
        ..Default::default()
    }
}

#[derive(Clone, Debug)]
pub struct Preset {
    pub game: GameIdentity,
    pub locations: Vec<crate::Location>,
    pub created_ms: i64,
}

impl From<Snapshot> for Preset {
    fn from(s: Snapshot) -> Self {
        Self {
            game: s.game,
            locations: s.locations,
            created_ms: s.created_ms,
        }
    }
}

impl Preset {
    pub fn matches(&self, game: &GameIdentity) -> bool {
        crate::remote::matches_game(&self.game, game)
    }
}

/// Local, previously reviewed paths are reusable as picker suggestions.
/// For another installation only reuse logical paths, not its absolute paths.
pub fn learned(root: &Path, ctx: &CatalogEntry, _roots: &[Shortcut]) -> io::Result<Vec<PathBuf>> {
    let registry = Registry::read(root)?;
    let identity = lookup_identity(ctx);
    let mut paths = BTreeSet::new();
    for install in &registry.installations {
        for set in &install.sets {
            let same = install.key.as_ref() == Some(&ctx.key)
                && set.scope_path == ctx.scope_path
                && set.backend == ctx.backend
                && set.account == ctx.account;
            if !same && !crate::remote::matches_game(&install.game(set), &identity) {
                continue;
            }
            for loc in set.locations.iter().chain(&set.retired) {
                if same
                    && let (Some(selected), Some(physical)) = (&loc.selected, &loc.physical)
                    && selected.canonicalize().ok().as_ref() == Some(physical)
                    && (if loc.single_file {
                        physical.is_file()
                    } else {
                        physical.is_dir()
                    })
                {
                    paths.insert(selected.clone());
                } else {
                    if let Ok(m) = mapping::map_location(ctx, &loc.portable())
                        && m.physical.exists()
                    {
                        paths.insert(m.selected);
                    }
                }
            }
        }
    }
    Ok(paths.into_iter().collect())
}

/// A read-only, reviewable binding proposal. Neither paths nor empty databases
/// are created here. Existing user pins and snapshot history retain their IDs.
#[derive(Clone, Debug)]
pub struct Prepared {
    before: Registry,
    after: Registry,
    ctx: CatalogEntry,
    pub game: GameIdentity,
    pub locations: Vec<mapping::Mapped>,
    pub review_binding: bool,
    pub candidate: bool,
}
pub fn same_location(a: &crate::Location, b: &crate::Location) -> bool {
    a.single_file == b.single_file
        && a.root == b.root
        && (a.id == b.id
            || (!a.relative.is_empty()
                && crate::folded_path(&a.relative) == crate::folded_path(&b.relative)))
}
impl Prepared {
    pub fn context(&self) -> &CatalogEntry {
        &self.ctx
    }
    pub fn prior_containers(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.before
            .installations
            .iter()
            .filter(|i| {
                self.after
                    .installations
                    .iter()
                    .any(|next| next.id == i.id && next != *i)
            })
            .filter_map(|i| i.key.as_ref())
            .map(|k| PathBuf::from(&k.container))
            .filter(|p| p.is_dir())
    }

    fn check_paths(&self) -> io::Result<()> {
        for m in &self.locations {
            let mut next = if m.source.root == "custom" {
                mapping::explicit(&m.source, &m.selected)?
            } else {
                mapping::map_location(&self.ctx, &m.source)?
            };
            next.local = m.local.clone();
            if next != *m {
                return Err(invalid("save target changed after preview"));
            }
        }
        Ok(())
    }
    fn merge_into(&self, r: &mut Registry) -> io::Result<()> {
        for new in &self.after.installations {
            let old = self.before.installations.iter().find(|v| v.id == new.id);
            if old == Some(new) && new.id != self.game.install_id {
                continue;
            }
            let index = r.installations.iter().position(|v| v.id == new.id);
            if index.map(|i| &r.installations[i]) != old
                || (new.key.is_some()
                    && r.installations
                        .iter()
                        .any(|v| v.id != new.id && v.key == new.key))
            {
                return Err(invalid("save association changed after preview"));
            }
            if let Some(i) = index {
                r.installations[i] = new.clone()
            } else {
                r.installations.push(new.clone())
            }
        }
        let paths = self
            .locations
            .iter()
            .map(|m| m.physical.clone())
            .collect::<Vec<_>>();
        reject_foreign_locations(r, &self.game.install_id, &paths)?;
        r.validate()
    }
    pub fn projected(&self, root: &Path) -> io::Result<Registry> {
        let mut registry = Registry::read(root)?;
        self.check_paths()?;
        self.merge_into(&mut registry)?;
        Ok(registry)
    }
    pub fn publish(&self, root: &Path) -> io::Result<()> {
        Registry::update(root, |r| {
            self.check_paths()?;
            self.merge_into(r)
        })
    }
}
pub fn prepare(root: &Path, ctx: &CatalogEntry, preset: &Preset) -> io::Result<Prepared> {
    prepare_from(
        root,
        ctx,
        preset,
        Registry::read(root)?,
        false,
        &BTreeMap::new(),
    )
}
pub fn for_review(root: &Path, ctx: &CatalogEntry, preset: &Preset) -> io::Result<Prepared> {
    for_review_with_paths(root, ctx, preset, &BTreeMap::new())
}
#[derive(Debug)]
pub struct UnboundCustom(pub Vec<String>);
impl std::fmt::Display for UnboundCustom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("choose a destination for the custom save location")
    }
}
impl std::error::Error for UnboundCustom {}
pub fn for_review_with_paths(
    root: &Path,
    ctx: &CatalogEntry,
    preset: &Preset,
    paths: &BTreeMap<String, PathBuf>,
) -> io::Result<Prepared> {
    prepare_from(root, ctx, preset, Registry::read(root)?, true, paths)
}
fn prepare_from(
    root: &Path,
    ctx: &CatalogEntry,
    preset: &Preset,
    before: Registry,
    allow_candidate: bool,
    custom: &BTreeMap<String, PathBuf>,
) -> io::Result<Prepared> {
    if preset.locations.is_empty()
        || preset.locations.len() > crate::MAX_LOCATIONS
        || matches!(ctx.backend.as_str(), "" | "legacy" | "unknown")
    {
        return Err(missing());
    }
    let mut after = before.clone();
    let old = current_install(&before, ctx);
    let mut lookup = lookup_identity(ctx);
    if preset.game.account.is_some() {
        lookup.account = mapping::known_account(ctx);
    }
    if preset.locations.iter().any(|m| m.root == "steam_userdata") && lookup.account.is_none() {
        return Err(invalid("cannot confirm the Steam account"));
    }
    if let Some(install) = old
        && let Some(set) = install.select(ctx, false)
    {
        lookup.install_id = install.id.clone();
        lookup.set_id = set.id.clone();
        // Keep matching based on the live scraper metadata, not stale bindings.
    }
    let quality = work_match::classify(&lookup, &preset.game);
    let candidate = quality == work_match::WorkMatch::Candidate;
    if !quality.automatic() && !(allow_candidate && candidate) {
        return Err(invalid(
            "save identity does not match this game and account",
        ));
    }
    let index = if let Some(pos) = after
        .installations
        .iter()
        .position(|i| i.key.as_ref() == Some(&ctx.key))
    {
        pos
    } else {
        after.installations.push(Installation {
            id: id(),
            key: Some(ctx.key.clone()),
            work: ctx.work.clone(),
            container_name: ctx.container_name.clone(),
            executable: ctx.executable.clone(),
            sets: vec![],
            legacy_keys: vec![],
            selected_set: None,
        });
        after.installations.len() - 1
    };
    let owner = after.installations[index].id.clone();
    let install = &mut after.installations[index];
    let set_index = if let Some(pos) = install.sets.iter().position(|s| {
        !s.imported_only
            && s.backend == ctx.backend
            && s.scope_path == ctx.scope_path
            && s.account == lookup.account
    }) {
        pos
    } else {
        install.sets.push(set(
            &ctx.backend,
            lookup.account.clone(),
            ctx.scope_path.clone(),
        ));
        install.sets.len() - 1
    };
    let set = &mut install.sets[set_index];
    let prior = set.locations.clone();
    let mut next = Vec::new();
    let mut locations = Vec::new();
    let mut paths: Vec<PathBuf> = vec![];
    let mut review_binding = false;
    // Explicitly unconfigured profiles may be reclaimed by a reviewed proposal, never silently.
    review_binding |= old.is_some_and(|i| {
        i.sets
            .iter()
            .any(|s| s.id == set.id && s.locations.is_empty())
    });
    let mut unbound = vec![];
    for src in &preset.locations {
        let matches: Vec<_> = prior
            .iter()
            .filter(|l| {
                same_location(src, &l.portable())
                    || src.root == "custom"
                        && l.single_file == src.single_file
                        && l.custom_source_id.as_ref() == Some(&src.id)
            })
            .collect();
        let pin = match matches.as_slice() {
            [one] => Some(*one),
            [] => None,
            _ => return Err(invalid("ambiguous bound save location")),
        };
        let mut mapped = if src.root == "custom" {
            if let Some(path) = custom.get(&src.id) {
                mapping::explicit(src, path)?
            } else if let Some(pin) = pin {
                mapping::pinned(src, pin)?
            } else {
                unbound.push(src.id.clone());
                continue;
            }
        } else {
            mapping::map_location(ctx, src)?
        };
        check_target(&mapped.physical, root)?;
        if paths
            .iter()
            .any(|p| crate::restore::overlap_or_uncertain(p, &mapped.physical))
        {
            return Err(invalid("overlapping save locations"));
        }
        if let Some(account) = verified_steam_account(
            &mapped.selected,
            &mapped.physical,
            ctx.work.launch_steam_app_id.as_deref(),
        )? && Some(account) != lookup.account
        {
            return Err(invalid("Steam account mismatch"));
        }
        // Reuse an existing explicitly selected local pin at this exact path.
        let pin = pin.or_else(|| {
            prior.iter().find(|l| {
                custom.contains_key(&src.id)
                    && l.physical.as_ref() == Some(&mapped.physical)
                    && l.single_file == src.single_file
            })
        });
        let local_id = pin.map_or_else(id, |p| p.id.clone());
        review_binding |= pin.is_some_and(|p| p.physical.as_ref() != Some(&mapped.physical));
        let local = Location {
            id: local_id,
            logical: LogicalPath {
                root: src.root.clone(),
                relative: src.relative.clone(),
                label: src.label.clone(),
            },
            single_file: src.single_file,
            selected: Some(mapped.selected.clone()),
            physical: Some(mapped.physical.clone()),
            approved_root: Some(mapped.allowed.clone()),
            custom_source_id: (src.root == "custom").then(|| src.id.clone()),
        };
        mapped.local = local.portable();
        paths.push(mapped.physical.clone());
        locations.push(mapped);
        next.push(local);
    }
    if !unbound.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            UnboundCustom(unbound),
        ));
    }
    // An unmatched live pin is a user choice, not obsolete because the cloud
    // snapshot is smaller. Preserve it; the wizard can restore a subset.
    for prev in prior
        .iter()
        .filter(|p| next.iter().all(|n| n.id != p.id))
        .cloned()
        .collect::<Vec<_>>()
    {
        if prev
            .physical
            .as_ref()
            .is_some_and(|p| paths.iter().any(|q| crate::restore::targets_overlap(p, q)))
        {
            return Err(invalid("new save location overlaps an existing pin"));
        }
        next.push(prev);
    }
    set.locations = next;
    install.selected_set = Some(set.id.clone());
    install.work = ctx.work.clone();
    install.container_name = ctx.container_name.clone();
    install.executable = ctx.executable.clone();
    let game = install.game(&install.sets[set_index]);
    review_binding |= super::take_stale_claims(&mut after, &owner, ctx, &lookup, &paths)?;
    reject_foreign_locations(&after, &owner, &paths)?;
    after.validate()?;
    Ok(Prepared {
        before,
        after,
        ctx: ctx.clone(),
        game,
        locations,
        review_binding,
        candidate,
    })
}
pub fn plan(root: &Path, ctx: &CatalogEntry, preset: &Preset) -> io::Result<Vec<PathBuf>> {
    Ok(prepare(root, ctx, preset)?
        .locations
        .into_iter()
        .map(|m| m.selected)
        .collect())
}
