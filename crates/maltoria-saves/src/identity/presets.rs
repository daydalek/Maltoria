//! Picker shortcuts are not write permissions. Only narrow, unambiguous
//! paths below locally verified roots may become automatic bindings.
use super::*;
use crate::{Snapshot, scan};
use std::{collections::BTreeSet, os::fd::AsRawFd};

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
    for prefix in prefixes(ctx) {
        add("documents", prefix.join("Documents"), "");
        let users = prefix.join("drive_c/users");
        let Ok(dir) = scan::open_abs(&users, true) else {
            continue;
        };
        let Ok(names) = scan::names(&dir, 64) else {
            continue;
        };
        for user in names {
            if !crate::safe_component(&user)
                || user.starts_with('.')
                || matches!(
                    user.to_ascii_lowercase().as_str(),
                    "public" | "default" | "default user" | "all users"
                )
                || scan::openat(&dir, &user, libc::O_DIRECTORY).is_err()
            {
                continue;
            }
            let profile = users.join(&user);
            for (suffix, root) in PROFILES {
                add(root, profile.join(suffix), &user);
            }
        }
    }
    out
}

/// Fresh installations have no local save UUID yet. Empty IDs never
/// match a validated remote UUID. A title is not a cross-device key.
pub fn lookup_identity(ctx: &CatalogEntry) -> GameIdentity {
    GameIdentity {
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

fn narrow(ctx: &CatalogEntry, loc: &crate::Location) -> bool {
    if !crate::portable_relative(&loc.relative) || loc.relative.is_empty() {
        return false;
    }
    let mut parts = loc.relative.split('/').collect::<Vec<_>>();
    if parts.len() > 5 || parts.iter().any(|p| p.starts_with('.')) {
        return false;
    }
    let leaf = parts.pop().unwrap();
    let save_dir = crate::discovery::save_dir(&leaf.to_lowercase());
    if loc.root == "game" {
        return (if loc.single_file { crate::discovery::loose_file(leaf) } else { save_dir })
            && parts.iter().all(|p| {
                matches!(
                    p.to_ascii_lowercase().as_str(),
                    "www" | "data" | "game" | "user" | "system" | "profiles"
                )
            });
    }
    // Do not let metadata from another device name a sibling application.
    let local_name = |part: &str| {
        [
            Some(ctx.work.title.as_str()),
            ctx.work.original_title.as_deref(),
            ctx.game_directory
                .as_deref()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str()),
        ]
        .into_iter()
        .flatten()
        .any(|name| name.len() >= 2 && name.eq_ignore_ascii_case(part))
    };
    if loc.single_file && !crate::discovery::loose_file(leaf) { return false; }
    if !save_dir && !loc.single_file {
        parts.push(leaf);
    }
    if parts
        .first()
        .is_some_and(|p| p.eq_ignore_ascii_case("My Games"))
    {
        parts.remove(0);
    }
    if parts.len() == 2
        && ctx
            .work
            .developer
            .as_ref()
            .is_some_and(|d| d.eq_ignore_ascii_case(parts[0]))
    {
        parts.remove(0);
    }
    parts.len() == 1 && local_name(parts[0])
}

fn candidates(ctx: &CatalogEntry, loc: &crate::Location, roots: &[Shortcut]) -> Vec<PathBuf> {
    if !narrow(ctx, loc) {
        return Vec::new();
    }
    roots
        .iter()
        .filter(|r| r.root == loc.root)
        .map(|r| r.path.join(&loc.relative))
        .filter(|p| {
            scan::open_abs(p, !loc.single_file).is_ok_and(|f| f.metadata().is_ok_and(|m| m.is_file() == loc.single_file))
                || (matches!(p.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
                    && p.parent()
                        .is_some_and(|parent| scan::open_abs(parent, true).is_ok()))
        })
        .collect()
}

/// Local, previously reviewed paths are reusable as picker suggestions.
/// For another installation only reuse logical paths, not its absolute paths.
pub fn learned(root: &Path, ctx: &CatalogEntry, roots: &[Shortcut]) -> io::Result<Vec<PathBuf>> {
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
                    && (if loc.single_file { physical.is_file() } else { physical.is_dir() })
                {
                    paths.insert(selected.clone());
                } else {
                    paths.extend(
                        candidates(ctx, &loc.portable(), roots)
                            .into_iter()
                            .filter(|p| if loc.single_file { p.is_file() } else { p.is_dir() }),
                    );
                }
            }
        }
    }
    Ok(paths.into_iter().collect())
}

/// Does not create directories or change the registry during discovery.
pub fn plan(root: &Path, ctx: &CatalogEntry, preset: &Preset) -> io::Result<Vec<PathBuf>> {
    if !preset.matches(&lookup_identity(ctx))
        || preset.locations.is_empty()
        || preset.locations.len() > 16
        || matches!(ctx.backend.as_str(), "" | "legacy" | "unknown")
    {
        return Err(missing());
    }
    let registry = Registry::read(root)?;
    let owner = current_install(&registry, ctx);
    if owner.is_some_and(|i| {
        i.sets
            .iter()
            .any(|s| !s.imported_only && s.backend == ctx.backend && s.scope_path == ctx.scope_path)
    }) {
        return Err(missing());
    }
    let roots = shortcuts(ctx);
    let mut paths = Vec::<PathBuf>::new();
    for loc in &preset.locations {
        let options = candidates(ctx, loc, &roots);
        let [path] = options.as_slice() else {
            return Err(missing());
        };
        check_target(path, root)?;
        // A guessed path must not silently take ownership of pre-existing
        // files. Ask for an explicit pin when the destination isn't empty.
        // Do not manufacture an empty database or silently claim an existing
        // one. A single-file preset uses explicit restore mapping or local pin.
        if loc.single_file { return Err(invalid("select the save file explicitly")); }
        if path.try_exists()? && !scan::names(&scan::open_abs(path, true)?, 1)?.is_empty() {
            return Err(invalid("existing files require an explicit pin"));
        }
        if paths
            .iter()
            .any(|p| crate::restore::overlap_or_uncertain(path, p))
        {
            return Err(invalid("overlapping presets"));
        }
        paths.push(path.clone());
    }
    reject_foreign_locations(&registry, owner.map_or("", |i| &i.id), &paths)?;
    Ok(paths)
}

/// Called only after opt-in, verified download and a stopped-runtime probe.
/// A new game may not have created its save folder yet. Only create a
/// single leaf relative to an opened, non-symlink directory.
pub fn bind(root: &Path, ctx: &CatalogEntry, preset: &Preset) -> io::Result<GameIdentity> {
    let paths = plan(root, ctx, preset)?;
    for path in &paths {
        if !path.try_exists()? {
            let parent = scan::open_abs(path.parent().ok_or_else(missing)?, true)?;
            let leaf =
                std::ffi::CString::new(path.file_name().ok_or_else(missing)?.as_encoded_bytes())?;
            // SAFETY: live directory descriptor and one validated name component.
            if unsafe { libc::mkdirat(parent.as_raw_fd(), leaf.as_ptr(), 0o700) } != 0 {
                return Err(io::Error::last_os_error());
            }
            parent.sync_all()?;
        }
    }
    if plan(root, ctx, preset)? != paths {
        return Err(missing());
    }
    let expected: Vec<_> = paths.iter().cloned().map(|path| (path, false)).collect();
    resolve(root, ctx, &paths, true, Some(&expected), None).map(|(game, _)| game)
}
