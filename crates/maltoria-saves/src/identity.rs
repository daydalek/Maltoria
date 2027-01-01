//! Local save ownership. Only GameIdentity and portable Location leave this
//! machine. Titles and provider bindings are display hints, never lookup keys.
use crate::{GameIdentity, Source};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;
pub mod presets;
pub mod work_match;
pub mod mapping;

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
/// A save target could overlap another installation's writable footprint.
#[derive(Debug)]
pub struct ForeignLocation;
impl std::fmt::Display for ForeignLocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("save directory could overlap another installation's registered folder; choose a separate, non-overlapping folder")
    }
}
impl std::error::Error for ForeignLocation {}

fn missing() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "save association not found")
}
fn id() -> String {
    Uuid::new_v4().to_string()
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct EntryKey {
    pub container: String,
    pub entry: String,
}
impl EntryKey {
    pub fn legacy_key(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.container.as_bytes());
        h.update([0]);
        h.update(self.entry.as_bytes());
        format!("{:x}", h.finalize())
    }
}
#[derive(Default, Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct Work {
    pub title: String,
    pub original_title: Option<String>,
    pub developer: Option<String>,
    pub bindings: BTreeMap<String, String>,
    pub launch_steam_app_id: Option<String>,
    pub source: String,
}

/// Skinny projection of library.saveContext. No credentials, environment,
/// metadata caches or launch arguments. `scope_path` is local-only and
/// distinguishes independently configured Hitode data directories.
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub key: EntryKey,
    pub work: Work,
    pub container_name: String,
    pub executable: Option<PathBuf>,
    pub game_directory: Option<PathBuf>,
    /// Authoritative runtime prefix from the selected launch configuration.
    #[serde(default)]
    pub active_prefix: Option<PathBuf>,
    #[serde(default)]
    pub profile_user: Option<String>,
    pub backend: String,
    pub scope_path: Option<PathBuf>,
    pub account: Option<String>,
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct LogicalPath {
    pub root: String,
    pub relative: String,
    pub label: String,
}
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct Location {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub single_file: bool,
    pub id: String,
    pub logical: LogicalPath,
    /// Original selection may contain a Wine profile symlink; never let a later
    /// retargeting change its verified destination silently.
    pub selected: Option<PathBuf>,
    pub physical: Option<PathBuf>,
    /// Trusted local directory that authorized creating missing ancestors.
    /// Not exported. Recovery must not infer this from an untrusted journal.
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub approved_root: Option<PathBuf>,
    /// A user-chosen destination for this otherwise unmappable custom source.
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub custom_source_id: Option<String>,
}
impl Location {
    pub fn portable(&self) -> crate::Location {
        crate::Location {
            single_file: self.single_file,
            id: self.id.clone(),
            root: self.logical.root.clone(),
            relative: self.logical.relative.clone(),
            label: self.logical.label.clone(),
        }
    }
}
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct SaveSet {
    /// Imported placeholders are not selected as a writable local configuration.
    #[serde(default)]
    pub imported_only: bool,
    pub id: String,
    pub backend: String,
    pub account: Option<String>,
    pub scope_path: Option<PathBuf>,
    pub locations: Vec<Location>,
    #[serde(default)]
    pub retired: Vec<Location>,
}
impl SaveSet {
    pub fn sources(&self) -> io::Result<Vec<Source>> {
        self.sources_for_app(None)
    }
    pub fn sources_for_app(&self, expected_app: Option<&str>) -> io::Result<Vec<Source>> {
        if self.imported_only {
            return Err(missing());
        }

        self.locations
            .iter()
            .map(|l| {
                let p = l.physical.as_ref().ok_or_else(missing)?;
                let selected = l.selected.as_ref().ok_or_else(missing)?;
                if selected.canonicalize()? != *p || !(if l.single_file { p.is_file() } else { p.is_dir() }) {
                    return Err(invalid("save directory was redirected"));
                }
                let account = verified_steam_account(selected, p, expected_app)?;
                if account.is_some() && account != self.account {
                    return Err(invalid(
                        "save directory does not match the bound Steam account",
                    ));
                }
                Ok(Source {
                    location: l.portable(),
                    physical: p.clone(),
                })
            })
            .collect()
    }
}
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct Installation {
    pub id: String,
    pub key: Option<EntryKey>,
    pub work: Work,
    pub container_name: String,
    pub executable: Option<PathBuf>,
    pub sets: Vec<SaveSet>,
    pub legacy_keys: Vec<String>,
    #[serde(default)]
    pub selected_set: Option<String>,
}
impl Installation {
    pub fn game(&self, set: &SaveSet) -> GameIdentity {
        GameIdentity {
            install_id: self.id.clone(),
            set_id: set.id.clone(),
            title: self.work.title.clone(),
            original_title: self.work.original_title.clone(),
            developer: self.work.developer.clone(),
            bindings: self.work.bindings.clone(),
            backend: set.backend.clone(),
            account: set.account.clone(),
            source: self.work.source.clone(),
            steam_app_id: self.work.launch_steam_app_id.clone(),
            container_label: (!self.container_name.is_empty()).then(|| self.container_name.clone()),
        }
    }
    fn select(&self, ctx: &CatalogEntry, exact_account: bool) -> Option<&SaveSet> {
        let matches = |s: &SaveSet| {
            !s.imported_only
                && s.backend == ctx.backend
                && s.scope_path == ctx.scope_path
                && ((!exact_account && ctx.account.is_none()) || s.account == ctx.account)
        };
        self.sets
            .iter()
            .find(|s| matches(s) && self.selected_set.as_ref() == Some(&s.id))
            .or_else(|| {
                self.sets
                    .iter()
                    .find(|s| matches(s) && s.account == ctx.account)
            })
    }
}
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct Registry {
    pub version: u32,
    pub installations: Vec<Installation>,
}
impl Default for Registry {
    fn default() -> Self {
        Self {
            version: 1,
            installations: vec![],
        }
    }
}
impl Registry {
    pub fn read(root: &Path) -> io::Result<Self> {
        let file = match File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(root.join("identity-v1.json"))
        {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            other => other?,
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > 64 * 1024 * 1024 {
            return Err(invalid("oversized identity registry"));
        }
        let r: Self = serde_json::from_reader(file)?;
        r.validate()?;
        Ok(r)
    }
    pub(crate) fn validate(&self) -> io::Result<()> {
        if self.version != 1 {
            return Err(invalid("unsupported identity registry"));
        }
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        for i in &self.installations {
            if let Some(key) = &i.key
                && !keys.insert(key.legacy_key())
            {
                return Err(invalid("duplicate installation key"));
            }
            for uid in std::iter::once(&i.id).chain(i.sets.iter().flat_map(|s| {
                std::iter::once(&s.id).chain(s.locations.iter().chain(&s.retired).map(|l| &l.id))
            })) {
                if !crate::is_id(uid) || !ids.insert(uid) {
                    return Err(invalid("invalid or duplicate identity"));
                }
            }
        }
        Ok(())
    }
    pub fn update<T>(root: &Path, f: impl FnOnce(&mut Self) -> io::Result<T>) -> io::Result<T> {
        // Root is an existing opened repository. Never create a game directory.
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .mode(0o600)
            .open(root.join(".identity.lock"))?;
        if !lock.metadata()?.is_file() {
            return Err(invalid("invalid registry lock"));
        }
        lock.lock()?;
        let mut r = Self::read(root)?;
        let before = r.clone();
        let v = f(&mut r)?;
        if r != before {
            r.validate()?;
            let mut tmp = tempfile::NamedTempFile::new_in(root)?;
            serde_json::to_writer(&mut tmp, &r)?;
            tmp.flush()?;
            if tmp.as_file().metadata()?.len() > 64 * 1024 * 1024 {
                return Err(invalid("oversized identity registry"));
            }
            tmp.as_file().sync_all()?;
            tmp.persist(root.join("identity-v1.json"))
                .map_err(|e| e.error)?;
            File::open(root)?.sync_all()?;
        }
        Ok(v)
    }
    /// Explicit move/rebind. A path previously occupied by a different game is
    /// not proof of ownership. Keep logical hints but require repinning every
    /// physical destination, including custom paths outside the container.
    pub fn rebind(&mut self, install: &str, target: EntryKey) -> io::Result<()> {
        if self
            .installations
            .iter()
            .any(|i| i.id != install && i.key.as_ref() == Some(&target))
        {
            return Err(invalid("target is already associated"));
        }
        let i = self
            .installations
            .iter_mut()
            .find(|i| i.id == install)
            .ok_or_else(missing)?;
        if i.key.as_ref() == Some(&target) {
            return Ok(());
        }
        if let Some(old) = i.key.take() {
            let alias = old.legacy_key();
            if !i.legacy_keys.contains(&alias) {
                i.legacy_keys.push(alias);
            }
        }
        clear_physical(i);
        i.key = Some(target);
        Ok(())
    }
    pub fn detach(&mut self, install: &str) -> io::Result<()> {
        let i = self
            .installations
            .iter_mut()
            .find(|i| i.id == install)
            .ok_or_else(missing)?;
        if let Some(old) = i.key.take() {
            let alias = old.legacy_key();
            if !i.legacy_keys.contains(&alias) {
                i.legacy_keys.push(alias);
            }
        }
        clear_physical(i);
        Ok(())
    }
    /// Adopt an imported manifest into local discovery without selecting any
    /// physical targets. Never change the binding of an installed game.
    pub fn remember_import(
        &mut self,
        game: &GameIdentity,
        locations: &[crate::Location],
    ) -> io::Result<()> {
        let pos = if let Some(p) = self
            .installations
            .iter()
            .position(|i| i.id == game.install_id)
        {
            p
        } else {
            self.installations.push(Installation {
                id: game.install_id.clone(),
                key: None,
                work: Work {
                    title: game.title.clone(),
                    original_title: game.original_title.clone(),
                    developer: game.developer.clone(),
                    bindings: game.bindings.clone(),
                    launch_steam_app_id: game.steam_app_id.clone(),
                    source: game.source.clone(),
                },
                container_name: game.container_label.clone().unwrap_or_default(),
                executable: None,
                sets: vec![],
                legacy_keys: vec![],
                selected_set: None,
            });
            self.installations.len() - 1
        };
        let i = &mut self.installations[pos];
        let pos = if let Some(p) = i.sets.iter().position(|s| s.id == game.set_id) {
            p
        } else {
            let mut x = set(&game.backend, game.account.clone(), None);
            x.id = game.set_id.clone();
            x.imported_only = true;
            i.sets.push(x);
            i.sets.len() - 1
        };
        let s = &mut i.sets[pos];
        if !s.imported_only {
            return Ok(());
        }
        for l in locations {
            if s.locations.iter().chain(&s.retired).all(|v| v.id != l.id) {
                s.locations.push(Location {
                    single_file: l.single_file,
                    id: l.id.clone(),
                    logical: LogicalPath {
                        root: l.root.clone(),
                        relative: l.relative.clone(),
                        label: l.label.clone(),
                    },
                    custom_source_id: None, approved_root: None,
                    physical: None,
                    selected: None,
                });
            }
        }
        Ok(())
    }
    /// User-confirmed association across machines. Installed and imported
    /// UUIDs remain independent when they disagree: no automatic merge.
    pub fn bind_catalog(
        &mut self,
        set_id: &str,
        ctx: &CatalogEntry,
        snapshot: Option<&crate::Snapshot>,
    ) -> io::Result<()> {
        // A rejected rebind must not mutate a caller's live registry, even
        // when the caller catches the error inside a larger update.
        let mut candidate = self.clone();
        candidate.bind_catalog_in_place(set_id, ctx, snapshot)?;
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }
    fn bind_catalog_in_place(
        &mut self,
        set_id: &str,
        ctx: &CatalogEntry,
        snapshot: Option<&crate::Snapshot>,
    ) -> io::Result<()> {
        if matches!(ctx.backend.as_str(), "" | "legacy" | "unknown") {
            return Err(invalid("unknown target backend"));
        }
        if let Some(s) = snapshot {
            s.validate()?;
            if s.game.set_id != set_id {
                return Err(invalid("selected snapshot differs"));
            }
            self.remember_import(&s.game, &s.locations)?;
        }
        let idx = self
            .installations
            .iter()
            .position(|i| i.sets.iter().any(|s| s.id == set_id))
            .ok_or_else(missing)?;
        let original=self.installations[idx].sets.iter().find(|s|s.id==set_id).map(|s|self.installations[idx].game(s)).ok_or_else(missing)?;
        let mut target=presets::lookup_identity(ctx);
        // The explicit re-link may keep a known Steam account only if the
        // current app/user pair is independently verified, never from a title.
        if target.account.is_none() && ctx.account.is_some(){target.account=ctx.account.clone();}
        if work_match::classify(&original,&target)==work_match::WorkMatch::Conflict {
            return Err(invalid("conflicting game provider or Steam account"));
        }
        let id = self.installations[idx].id.clone();
        self.rebind(&id, ctx.key.clone())?;
        let i = &mut self.installations[idx];
        let selected_account = i
            .sets
            .iter()
            .find(|s| s.id == set_id)
            .and_then(|s| s.account.clone());
        if ctx
            .account
            .as_ref()
            .is_some_and(|a| selected_account.as_ref().is_some_and(|old| old != a))
        {
            return Err(invalid("target belongs to a different Steam account"));
        }
        if i.sets.iter().any(|s| {
            s.id != set_id
                && !s.imported_only
                && s.backend == ctx.backend
                && s.scope_path == ctx.scope_path
                && s.account == selected_account
        }) {
            return Err(invalid(
                "another local profile is already associated with this backend and account",
            ));
        }
        let s = i
            .sets
            .iter_mut()
            .find(|s| s.id == set_id)
            .ok_or_else(missing)?;
        // Once migrated, M0's synthetic historical set must stay immutable
        // for repeatable import. Let the restore wizard pair its locations;
        // ordinary snapshots have stable original set identifiers.
        if s.backend == "legacy" {
            return Err(invalid(
                "legacy history has no backend; restore into an explicitly selected current set",
            ));
        }
        let changed = s.backend != ctx.backend || s.scope_path != ctx.scope_path;
        if changed {
            for l in &mut s.locations {
                l.selected = None;
                l.approved_root = None;
            l.physical = None;
            }
        }
        s.imported_only = false;
        s.backend = ctx.backend.clone();
        s.scope_path = ctx.scope_path.clone();
        i.selected_set = Some(set_id.into());
        i.executable = ctx.executable.clone();
        i.work = ctx.work.clone();
        i.container_name = ctx.container_name.clone();
        Ok(())
    }
    /// Explicitly bind an existing location UUID, retaining its original logical
    /// path even when a different physical target has been selected.
    pub fn bind_folder(
        &mut self,
        set_id: &str,
        loc_id: &str,
        folder: &Path,
        repo: &Path,
    ) -> io::Result<()> {
        if !folder.is_absolute()
            || folder
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            return Err(invalid(
                "expected absolute save directory without traversal",
            ));
        }
        let p = folder.canonicalize()?;
        check_target(&p, repo)?;
        if !(p.is_dir() || p.is_file()) {
            return Err(invalid("unsafe save directory"));
        }
        let index = self
            .installations
            .iter()
            .position(|i| i.sets.iter().any(|s| s.id == set_id))
            .ok_or_else(missing)?;
        reject_foreign_locations(
            self,
            &self.installations[index].id,
            std::slice::from_ref(&p),
        )?;
        let owner = &mut self.installations[index];
        let account =
            verified_steam_account(folder, &p, owner.work.launch_steam_app_id.as_deref())?;
        let s = owner
            .sets
            .iter_mut()
            .find(|s| s.id == set_id)
            .ok_or_else(missing)?;
        if s.imported_only || s.backend == "legacy" {
            return Err(invalid(
                "associate history with a current local profile before binding folders",
            ));
        }
        if account.is_some() && account != s.account {
            return Err(invalid("target belongs to a different Steam account"));
        }
        for other in s.locations.iter().filter(|l| l.id != loc_id) {
            let (Some(selected), Some(physical)) = (&other.selected, &other.physical) else {
                continue;
            };
            if crate::restore::overlap_or_uncertain(physical, &p) {
                return Err(invalid("overlapping save directories"));
            }
            let other_account = verified_steam_account(
                selected,
                physical,
                owner.work.launch_steam_app_id.as_deref(),
            )?;
            if other_account.is_some() && other_account != s.account {
                return Err(invalid("pin account-scoped and other locations separately"));
            }
        }
        let l = s
            .locations
            .iter_mut()
            .find(|l| l.id == loc_id)
            .ok_or_else(missing)?;
        if l.single_file != p.is_file() { return Err(invalid("save location type mismatch")); }
        l.selected = Some(folder.to_owned());
        l.approved_root = p.parent().map(Path::to_owned);
        l.physical = Some(p);
        Ok(())
    }
    /// Set the local data root of a known Hitode profile after moving it.
    pub fn bind_scope(&mut self, set_id: &str, scope: &Path) -> io::Result<()> {
        if !scope.is_absolute()
            || scope
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
            || !scope.is_dir()
        {
            return Err(invalid("expected existing data directory"));
        }
        let canonical = scope.canonicalize()?;
        let idx = self
            .installations
            .iter()
            .position(|i| i.sets.iter().any(|s| s.id == set_id))
            .ok_or_else(missing)?;
        let (backend, account, imported_only) = {
            let s = self.installations[idx]
                .sets
                .iter()
                .find(|s| s.id == set_id)
                .ok_or_else(missing)?;
            if !s.backend.starts_with("adv-run") {
                return Err(invalid("only Hitode scopes have a data directory"));
            }
            (s.backend.clone(), s.account.clone(), s.imported_only)
        };
        if !imported_only
            && self.installations[idx].sets.iter().any(|other| {
                other.id != set_id
                    && !other.imported_only
                    && other.backend == backend
                    && other.account == account
                    && other.scope_path.as_deref() == Some(canonical.as_path())
            })
        {
            return Err(invalid(
                "another local profile is already associated with this backend and data directory",
            ));
        }
        let s = self.installations[idx]
            .sets
            .iter_mut()
            .find(|s| s.id == set_id)
            .ok_or_else(missing)?;
        if s.scope_path.as_deref() != Some(canonical.as_path()) {
            for l in &mut s.locations {
                l.selected = None;
                l.approved_root = None;
            l.physical = None;
            }
            s.scope_path = Some(canonical);
        }
        Ok(())
    }
    pub fn select_set(&mut self, install: &str, set: &str) -> io::Result<()> {
        let i = self
            .installations
            .iter_mut()
            .find(|i| i.id == install)
            .ok_or_else(missing)?;
        if !i.sets.iter().any(|s| s.id == set) {
            return Err(missing());
        }
        i.selected_set = Some(set.to_owned());
        Ok(())
    }
}
pub fn identity_command(root: &Path, args: &[String]) -> io::Result<String> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["list"] => return Ok(serde_json::to_string_pretty(&Registry::read(root)?)?),
        ["move", install, container, entry] if Path::new(container).is_absolute() => {
            Registry::update(root, |r| {
                r.rebind(
                    install,
                    EntryKey {
                        container: (*container).into(),
                        entry: (*entry).into(),
                    },
                )
            })?
        }
        ["detach", install] => Registry::update(root, |r| r.detach(install))?,
        ["select", install, set] => Registry::update(root, |r| r.select_set(install, set))?,
        ["bind-folder", set, location, folder] => Registry::update(root, |r| {
            r.bind_folder(set, location, Path::new(folder), root)
        })?,
        ["bind-scope", set, scope] => {
            Registry::update(root, |r| r.bind_scope(set, Path::new(scope)))?
        }
        _ => {
            return Err(invalid(
                "expected list, move INSTALL CONTAINER ENTRY, detach INSTALL, select INSTALL SET, bind-folder SET LOCATION PATH, or bind-scope SET DIRECTORY",
            ));
        }
    }
    Ok(String::new())
}
fn clear_physical(i: &mut Installation) {
    i.executable = None;
    for s in &mut i.sets {
        // Keep the previous profile selector (including custom Hitode data directories)
        // until the operator explicitly reassociates the set on the new machine.
        if s.backend == "legacy" {
            continue;
        }
        for l in s.locations.iter_mut().chain(s.retired.iter_mut()) {
            l.approved_root = None;
            l.physical = None;
            l.selected = None;
        }
    }
}
fn set(backend: &str, account: Option<String>, scope_path: Option<PathBuf>) -> SaveSet {
    SaveSet {
        imported_only: false,
        id: id(),
        backend: backend.into(),
        account,
        scope_path,
        locations: vec![],
        retired: vec![],
    }
}
fn leaf(p: &Path) -> String {
    p.file_name()
        .and_then(|x| x.to_str())
        .filter(|s| !s.contains(['/', '\\', ':']) && !s.chars().any(char::is_control))
        .unwrap_or("save")
        .to_string()
}
fn check_target(path: &Path, repo: &Path) -> io::Result<()> {
    let repo = repo.canonicalize()?;
    crate::restore::check_host_target(path)?;
    if path.parent().is_none() || crate::restore::overlap_or_uncertain(path, &repo) {
        return Err(invalid("unsafe save directory"));
    }
    Ok(())
}
fn components(p: &Path) -> Option<Vec<&str>> {
    p.iter().map(|s| s.to_str()).collect()
}
const PROFILES: [(&str, &str); 5] = [
    ("AppData/Roaming", "roaming"),
    ("AppData/Local", "local"),
    ("AppData/LocalLow", "local_low"),
    ("Saved Games", "saved_games"),
    ("Documents", "documents"),
];
pub(crate) fn prefixes(ctx: &CatalogEntry) -> impl Iterator<Item = PathBuf> {
    // Older bridges have no bitness field. They may read legacy stored hints,
    // but never guess an active Hitode prefix for a write when ambiguous.
    let mut roots = Vec::new();
    if let Some(p) = &ctx.active_prefix {
        roots.push(p.clone());
    } else if ctx.backend == "wine" {
        roots.push(PathBuf::from(&ctx.key.container));
    } else if ctx.backend.starts_with("adv-run") && let Some(data) = &ctx.scope_path {
        if let Some(parent) = data.parent() { roots.push(parent.join("wine")); }
        roots.push(data.join("wine64-prefix"));
        // Compatibility with older custom directory layouts for discovery only.
        roots.push(data.join("wine"));
        roots.dedup();
    }
    roots.into_iter()
}
/// A Steam user-data owner is identified by the actual install's app ID, not
/// a metadata binding. Detect the account and app together so a different app
/// can't accidentally be treated as an ordinary unscoped directory.
fn steam_scope(path: &Path) -> Option<(&str, &str, &Path)> {
    for base in path.ancestors() {
        let account = base.parent()?;
        let app = base.file_name()?.to_str()?;
        if !app.is_empty()
            && app.bytes().all(|b| b.is_ascii_digit())
            && account
                .parent()?
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("userdata"))
            && account
                .parent()?
                .parent()?
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("steam"))
            && let Some(a) = account
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|a| !a.is_empty() && a.bytes().all(|b| b.is_ascii_digit()))
        {
            return Some((a, app, base));
        }
    }
    None
}
fn verified_steam_account(
    selected: &Path,
    physical: &Path,
    expected_app: Option<&str>,
) -> io::Result<Option<String>> {
    let lexical = steam_scope(selected).map(|(a, g, _)| (a, g));
    let resolved = steam_scope(physical).map(|(a, g, _)| (a, g));
    if lexical.is_some() && lexical != resolved {
        return Err(invalid(
            "Steam save directory changed account or app; choose its verified location",
        ));
    }
    if let Some((account, app)) = resolved {
        if expected_app.is_some_and(|expected| expected != app) {
            return Err(invalid("save directory belongs to a different Steam app"));
        }
        return Ok(Some(account.to_owned()));
    }
    Ok(None)
}
fn logical(ctx: &CatalogEntry, path: &Path, canonical: &Path) -> LogicalPath {
    let label = leaf(path);
    let mut roots = vec![];
    if let Some(game) = &ctx.game_directory {
        roots.push(("game", game.clone()));
    }
    if let Some((_, _, base)) = steam_scope(canonical) {
        roots.push(("steam_userdata", base.to_owned()));
    }
    let bottle = Path::new(&ctx.key.container);
    for prefix in prefixes(ctx) {
        roots.push(("documents", prefix.join("Documents")));
        let users = prefix.join("drive_c/users");
        // No disk enumeration: inspect components of the path actually pinned.
        for selected in [path, canonical] {
            if let Ok(relative) = selected.strip_prefix(&users)
                && let Some(user) = relative.components().next()
            {
                let profile = users.join(user);
                for (suffix, k) in PROFILES {
                    roots.push((k, profile.join(suffix)));
                }
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(("documents", PathBuf::from(home).join("Documents")));
    }
    roots.sort_by_key(|(_, p)| std::cmp::Reverse(p.components().count()));
    for (k, anchor) in roots {
        // A symlinked Documents may deliberately redirect outside the bottle.
        if let Ok(rel) = path
            .strip_prefix(&anchor)
            .or_else(|_| canonical.strip_prefix(&anchor))
            && let Some(rel) = components(rel)
        {
            return LogicalPath {
                root: k.into(),
                relative: rel.join("/"),
                label,
            };
        }
    }
    let current_prefix = mapping::active_prefix(ctx);
    let container_root = current_prefix.as_deref().unwrap_or(bottle);
    if let Ok(rel) = path.strip_prefix(container_root)
        && let Some(rel) = components(rel)
        && !rel.first().is_some_and(|s|s.eq_ignore_ascii_case("AdvRun Data"))
        && !rel.windows(2).any(|w|(w[0].eq_ignore_ascii_case("steam") && w[1].eq_ignore_ascii_case("userdata")) ||
            (w[0].eq_ignore_ascii_case("drive_c") && w[1].eq_ignore_ascii_case("users")))
    {
        return LogicalPath {
            root: "container".into(),
            relative: rel.join("/"),
            label,
        };
    }
    LogicalPath {
        root: "custom".into(),
        relative: String::new(),
        label,
    }
}
fn current_install<'a>(r: &'a Registry, ctx: &CatalogEntry) -> Option<&'a Installation> {
    r.installations
        .iter()
        .find(|i| i.key.as_ref() == Some(&ctx.key))
}
/// Infer a profile only from the *newly selected* directories, never from a
/// scraper binding or the last account that happened to play this title. A
/// mixed picker selection is ambiguous and must be split into separate pins.
pub fn account_for_selection(
    ctx: &CatalogEntry,
    folders: &[PathBuf],
) -> io::Result<Option<String>> {
    let verified = verified_folders(folders)?;
    selection_account(ctx, &verified)
}
fn verified_folders(folders: &[PathBuf]) -> io::Result<Vec<(&PathBuf, PathBuf)>> {
    folders
        .iter()
        .map(|p| {
            if !p.is_absolute()
                || p.components()
                    .any(|x| matches!(x, std::path::Component::ParentDir))
            {
                return Err(invalid("invalid selected directory"));
            }
            Ok((p, p.canonicalize()?))
        })
        .collect()
}
fn selection_account(
    ctx: &CatalogEntry,
    verified: &[(&PathBuf, PathBuf)],
) -> io::Result<Option<String>> {
    let mut account: Option<String> = None;

    for (selected, physical) in verified {
        if let Some(a) =
            verified_steam_account(selected, physical, ctx.work.launch_steam_app_id.as_deref())?
        {
            if account.as_ref().is_some_and(|old| old != &a)
                || ctx.account.as_ref().is_some_and(|old| old != &a)
            {
                return Err(invalid("mixed Steam accounts"));
            }
            account = Some(a);
        }
    }

    Ok(account)
}
/// A manual profile choice is not evidence of which account just exited.
pub fn account_ambiguous(root: &Path, ctx: &CatalogEntry) -> io::Result<bool> {
    if ctx.account.is_some() {
        return Ok(false);
    }
    let registry = Registry::read(root)?;
    Ok(current_install(&registry, ctx).is_some_and(|i| {
        i.sets.iter().any(|s| {
            !s.imported_only
                && s.backend == ctx.backend
                && s.scope_path == ctx.scope_path
                && s.account.is_some()
                && !s.locations.is_empty()
        })
    }))
}
/// A missing/offline pin should not prevent looking for a verified replacement
/// in the current runtime. Capture still requires every physical source.
pub fn configured_identity(root:&Path,ctx:&CatalogEntry)->io::Result<Option<(GameIdentity,bool)>>{
    let r=Registry::read(root)?;
    Ok(current_install(&r,ctx).and_then(|i|i.select(ctx,false).map(|s|(i.game(s),!s.locations.is_empty()))))
}
pub fn current(
    root: &Path,
    ctx: &CatalogEntry,
) -> io::Result<Option<(GameIdentity, Vec<PathBuf>)>> {
    current_profile(root, ctx, false)
}
/// Starting a pin is not the same as displaying a previously selected profile:
/// a picker with no account evidence must start from the unscoped set.
pub fn current_for_pin(
    root: &Path,
    ctx: &CatalogEntry,
) -> io::Result<Option<(GameIdentity, Vec<PathBuf>)>> {
    current_profile(root, ctx, true)
}
fn current_profile(
    root: &Path,
    ctx: &CatalogEntry,
    exact_account: bool,
) -> io::Result<Option<(GameIdentity, Vec<PathBuf>)>> {
    let r = Registry::read(root)?;
    let Some(i) = current_install(&r, ctx) else {
        return Ok(None);
    };
    let Some(s) = i.select(ctx, exact_account) else {
        return Ok(None);
    };
    let paths = s
        .locations
        .iter()
        .map(|l| {
            l.selected
                .clone()
                .ok_or_else(|| invalid("confirm all rebound location folders first"))
        })
        .collect::<io::Result<_>>()?;
    Ok(Some((i.game(s), paths)))
}
pub fn resolve_current(
    root: &Path,
    ctx: &CatalogEntry,
    folders: &[PathBuf],
) -> io::Result<(GameIdentity, Vec<Source>)> {
    resolve(root, ctx, folders, false, None, None)
}

/// Keep the kind reviewed in the chooser or by discovery through to the
/// registry write. A file that has since become a directory must not expand
/// a one-file grant into a recursive directory binding.
pub fn resolve_picked(
    root: &Path, ctx: &CatalogEntry, paths: &[PathBuf], picked: &[PathBuf], single_file: bool,
) -> io::Result<(GameIdentity, Vec<Source>)> {
    let expected: Vec<_> = picked.iter().cloned().map(|p| (p, single_file)).collect();
    resolve(root, ctx, paths, false, Some(&expected), None)
}

/// Resolve a reviewed selection whose entries have different path types.
pub fn resolve_picked_mixed(
    root: &Path, ctx: &CatalogEntry, paths: &[PathBuf], picked: &[(PathBuf, bool)],
) -> io::Result<(GameIdentity, Vec<Source>)> {
    resolve(root, ctx, paths, false, Some(picked), None)
}

/// Bind discovered nodes only if the inferred target profile is still empty.
pub fn resolve_discovered(
    root: &Path, ctx: &CatalogEntry, candidates: &[crate::discovery::Candidate],
) -> io::Result<(GameIdentity, Vec<Source>)> {
    let paths: Vec<_> = candidates.iter().map(|c| c.path.clone()).collect();
    let expected: Vec<_> = candidates.iter().map(|c| (c.path.clone(), c.single_file)).collect();
    resolve(root, ctx, &paths, false, Some(&expected), Some(candidates))
}

fn resolve(
    root: &Path,
    ctx: &CatalogEntry,
    folders: &[PathBuf],
    new_only: bool,
    expected: Option<&[(PathBuf, bool)]>,
    discovered: Option<&[crate::discovery::Candidate]>,
) -> io::Result<(GameIdentity, Vec<Source>)> {
    if matches!(ctx.backend.as_str(), "" | "unknown" | "legacy") {
        return Err(invalid("unknown save backend"));
    }
    Registry::update(root, |r| {
        if new_only && current_install(r, ctx).is_some_and(|i| i.sets.iter().any(|s|
            !s.imported_only && s.backend == ctx.backend && s.scope_path == ctx.scope_path
        )) {
            return Err(invalid("save profile already configured or explicitly removed"));
        }
        let idx = if let Some(idx) = r
            .installations
            .iter()
            .position(|i| i.key.as_ref() == Some(&ctx.key))
        {
            idx
        } else {
            r.installations.push(Installation {
                id: id(),
                key: Some(ctx.key.clone()),
                work: ctx.work.clone(),
                container_name: ctx.container_name.clone(),
                executable: ctx.executable.clone(),
                sets: vec![],
                legacy_keys: vec![ctx.key.legacy_key()],
                selected_set: None,
            });
            r.installations.len() - 1
        };
        let verified = verified_folders(folders)?;
        if let Some(candidates) = discovered {
            if verified.iter().any(|(path, physical)| path.as_path() != physical) {
                return Err(invalid("discovered save location changed"));
            }
            for candidate in candidates {
                candidate.verify_node()?;
            }
        }
        if new_only && verified.iter().any(|(p, real)| p.as_path() != real) {
            return Err(invalid("automatic save target redirected"));
        }
        let account = selection_account(ctx, &verified)?.or_else(|| ctx.account.clone());
        let existing = r.installations[idx].sets.iter().position(|s| {
            !s.imported_only
                && s.backend == ctx.backend
                && s.account == account
                && s.scope_path == ctx.scope_path
        });
        if discovered.is_some()
            && existing.is_some_and(|index| !r.installations[idx].sets[index].locations.is_empty())
        {
            return Err(invalid("save profile already configured"));
        }
        let prior = existing.map(|index| &r.installations[idx].sets[index].locations);
        let changed = verified
            .iter()
            .filter(|(selected, physical)| {
                !prior.is_some_and(|locations| {
                    locations.iter().any(|loc| {
                        loc.selected.as_ref() == Some(*selected)
                            && loc.physical.as_ref() == Some(physical)
                    })
                })
            })
            .map(|(_, physical)| physical.clone())
            .collect::<Vec<_>>();
        let owner=r.installations[idx].id.clone();
        // Explicit manual re-pin of the same reinstalled game can transfer a
        // verified stale claim, never one belonging to another active work.
        if expected.is_some() && discovered.is_none() && !changed.is_empty() {
            let mut work=presets::lookup_identity(ctx);work.account=account.clone();
            take_stale_claims(r,&owner,ctx,&work,&changed)?;
        }
        reject_foreign_locations(r,&owner,&changed)?;
        let i = &mut r.installations[idx];
        i.work = ctx.work.clone();
        i.container_name = ctx.container_name.clone();
        i.executable = ctx.executable.clone();
        // Verify every previously bound selected spelling before deduplicating
        // physical aliases or selecting an account. A later choice must not
        // consume another record just because it now has the same destination.
        let selections: BTreeMap<_, _> = verified
            .iter()
            .map(|(p, physical)| (p.as_path(), physical.as_path()))
            .collect();
        for previous in i
            .sets
            .iter()
            .filter(|s| s.backend == ctx.backend && s.scope_path == ctx.scope_path)
            .flat_map(|s| s.locations.iter().chain(&s.retired))
        {
            if let (Some(selected), Some(original)) = (&previous.selected, &previous.physical)
                && selections
                    .get(selected.as_path())
                    .is_some_and(|physical| *physical != original.as_path())
            {
                return Err(invalid("save directory was redirected"));
            }
        }
        let index = if let Some(x) = existing {
            x
        } else {
            i.sets
                .push(set(&ctx.backend, account, ctx.scope_path.clone()));
            i.sets.len() - 1
        };
        let s = &mut i.sets[index];
        let mut next = Vec::<Location>::new();
        let mut pool = std::mem::take(&mut s.locations);
        pool.append(&mut s.retired);
        for (p, physical) in verified {
            check_target(&physical, root)?;
            let single_file = physical.is_file();
            if expected.is_some_and(|entries| entries.iter().any(|(path, file)| path == p && *file != single_file)) {
                return Err(invalid("save location type changed after selection"));
            }
            if !single_file && !physical.is_dir() {
                return Err(invalid("not a save directory"));
            }
            if next.iter().any(|l| l.physical.as_ref() == Some(&physical)) {
                continue;
            }
            if next
                .iter()
                .filter_map(|l| l.physical.as_ref())
                .any(|previous| crate::restore::overlap_or_uncertain(previous, &physical))
            {
                return Err(invalid("overlapping save directories"));
            }
            let logical = logical(ctx, p, &physical);
            if !crate::safe_component(&logical.label)
                || !crate::portable_relative(&logical.relative)
            {
                return Err(invalid(
                    "save directory name or relative path is not portable",
                ));
            }
            let found = pool
                .iter()
                .position(|l| l.selected.as_ref() == Some(p))
                .or_else(|| {
                    pool.iter()
                        .position(|l| l.physical.as_ref() == Some(&physical))
                });
            let mut l = if let Some(n) = found {
                pool.remove(n)
            } else {
                Location {
                    single_file,
                    id: id(),
                    logical: logical.clone(),
                    selected: None,
                    custom_source_id: None, approved_root: None,
                    physical: None,
                }
            };
            if l.selected.as_ref() == Some(p)
                && l.physical.as_ref().is_some_and(|old| old != &physical)
            {
                return Err(invalid("save directory was redirected"));
            }
            if l.single_file != single_file { return Err(invalid("save location type changed")); }
            if l.physical.as_ref()!=Some(&physical) || l.approved_root.is_none(){
                l.approved_root=physical.parent().map(Path::to_owned);
            }
            l.physical = Some(physical);
            l.selected = Some(p.clone());
            next.push(l)
        }
        s.locations = next;
        s.retired = pool;
        i.selected_set = Some(s.id.clone());
        let sources = s.sources_for_app(ctx.work.launch_steam_app_id.as_deref())?;
        Ok((i.game(&i.sets[index]), sources))
    })
}
/// Retire only overlapping claims for a verified reinstallation. A missing
/// removable drive alone is not evidence that a *different* game is obsolete.
fn take_stale_claims(r:&mut Registry,owner:&str,ctx:&CatalogEntry,work:&GameIdentity,paths:&[PathBuf])->io::Result<bool>{
    let mut changed=false;
    for old in r.installations.iter_mut().filter(|i|i.id!=owner) {
        let inaccessible=old.key.as_ref().is_none_or(|k|matches!(Path::new(&k.container).try_exists(),Ok(false))) ||
            old.executable.as_ref().is_some_and(|p|matches!(p.try_exists(),Ok(false)));
        let same_exe=old.executable.as_ref().zip(ctx.executable.as_ref()).is_some_and(|(a,b)|a==b && a.is_absolute());
        let mut eligible=BTreeSet::new();
        for set in &old.sets {
            if (inaccessible || same_exe) && work_match::classify(work,&old.game(set)).automatic() {
                eligible.insert(set.id.clone());
            }
        }
        for set in old.sets.iter_mut().filter(|s|eligible.contains(&s.id)) {
            let mut keep=vec![];
            for mut loc in std::mem::take(&mut set.locations){
                if loc.physical.as_ref().is_some_and(|p|paths.iter().any(|q|crate::restore::targets_overlap(p,q))) {
                    loc.approved_root=None;loc.physical=None;loc.selected=None;set.retired.push(loc);changed=true;
                } else {keep.push(loc)}
            }
            set.locations=keep;
        }
    }
    Ok(changed)
}
/// Check local directory ownership, without mutating existing associations.
/// New/rebound pins and restore share this rule while holding the registry
/// lock. A set of the same installation may have verified native/Wine aliases;
/// neither a parent nor a subset of another installation's claim is writable.
/// Retired locations and imported metadata with no local physical path are not
/// claims. Preserve legacy conflicts in the registry so they can be unpinned.
pub(crate) fn reject_foreign_locations(
    registry: &Registry,
    owner: &str,
    targets: &[PathBuf],
) -> io::Result<()> {
    if targets.is_empty() {
        return Ok(());
    }
    let overlaps = |path: &Path| {
        targets
            .iter()
            .any(|target| crate::restore::overlap_or_uncertain(path, target))
    };
    let conflict = || io::Error::new(io::ErrorKind::InvalidInput, ForeignLocation);
    for loc in registry
        .installations
        .iter()
        .filter(|install| install.id != owner)
        .flat_map(|install| &install.sets)
        .flat_map(|set| &set.locations)
    {
        let Some(physical) = loc.physical.as_deref() else {
            continue;
        };
        // The last verified directory remains reserved even if offline. Check
        // the selected spelling too, because a user can move a symlink after
        // registration; a stale spelling must not hide another game's files.
        for path in std::iter::once(physical).chain(
            loc.selected
                .as_deref()
                .filter(|selected| *selected != physical),
        ) {
            if !path.is_absolute()
                || path.parent().is_none()
                || path
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir))
            {
                return Err(invalid("invalid registered save directory"));
            }
            if targets.iter().any(|target|crate::restore::targets_overlap(path,target)){return Err(conflict());}
            let resolved=match resolve_registry_claim(path){
                Ok(real)=>real,
                Err(_) if matches!(path.metadata(),Err(e) if e.kind()==io::ErrorKind::NotFound)=>continue,
                Err(e)=>return Err(e),
            };
            if overlaps(&resolved) {
                return Err(conflict());
            }
        }
    }
    Ok(())
}
fn resolve_registry_claim(path: &Path) -> io::Result<PathBuf> {
    // Ordinary missing components retain their claim relative to a verified
    // ancestor. A broken symlink gives no proof that the unresolved path
    // remains under that ancestor; remove or rebind it before writing.
    for ancestor in path.ancestors() {
        match ancestor.canonicalize() {
            Ok(prefix) => return Ok(crate::entry_path(&prefix, path.strip_prefix(ancestor).unwrap())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                match std::fs::symlink_metadata(ancestor) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e),
                    Ok(_) => {
                        return Err(invalid(
                            "cannot resolve a registered save directory; unpin or rebind it",
                        ));
                    }
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(invalid(
        "cannot resolve the parent of a registered save directory",
    ))
}
/// Historical v0 packages lack backend/account/title proof. Preserve stable
/// location IDs even across missing folders; never open any path from v0 JSON.
pub fn resolve_legacy(
    root: &Path,
    key: &str,
    folders: &[PathBuf],
) -> io::Result<(GameIdentity, Vec<Source>)> {
    Registry::update(root, |r| plan_legacy(r, key, folders))
}
pub(crate) fn plan_legacy(
    r: &mut Registry,
    key: &str,
    folders: &[PathBuf],
) -> io::Result<(GameIdentity, Vec<Source>)> {
    if key.len() != 64
        || !key
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(invalid("invalid legacy identity"));
    }
    let idx = if let Some(i) = r.installations.iter().position(|i| {
        i.sets.iter().any(|s| s.backend == "legacy") && i.legacy_keys.iter().any(|k| k == key)
    }) {
        i
    } else {
        r.installations.push(Installation {
            id: id(),
            key: None,
            work: Work {
                title: format!("M0 {}", &key[..12]),
                source: "legacy".into(),
                ..Default::default()
            },
            container_name: String::new(),
            executable: None,
            sets: vec![set("legacy", None, None)],
            legacy_keys: vec![key.into()],
            selected_set: None,
        });
        r.installations.len() - 1
    };
    let i = &mut r.installations[idx];
    let n = i
        .sets
        .iter()
        .position(|s| s.backend == "legacy")
        .ok_or_else(missing)?;
    let s = &mut i.sets[n];
    let mut sources = vec![];
    for folder in folders {
        if !folder.is_absolute() || folder.file_name().is_none() {
            return Err(invalid("invalid legacy folder"));
        }
        let pos = if let Some(p) = s
            .retired
            .iter()
            .position(|l| l.selected.as_ref() == Some(folder))
        {
            p
        } else {
            s.retired.push(Location {
                single_file: false,
                id: id(),
                logical: LogicalPath {
                    root: "custom".into(),
                    relative: String::new(),
                    label: {
                        let name = leaf(folder);
                        if crate::safe_component(&name) {
                            name
                        } else {
                            "save".into()
                        }
                    },
                },
                selected: Some(folder.clone()),
                custom_source_id: None, approved_root: None,
                physical: None,
            });
            s.retired.len() - 1
        };
        sources.push(Source {
            location: s.retired[pos].portable(),
            physical: folder.clone(),
        })
    }
    Ok((i.game(&i.sets[n]), sources))
}
