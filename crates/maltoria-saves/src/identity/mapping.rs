//! Rebase a portable location using this launch's roots. No mutation, no
//! recursive search, and no absolute path from a save pack is accepted.
use super::*;
use std::{collections::BTreeSet, fs, os::unix::fs::MetadataExt};
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapped {
    pub selected: PathBuf,
    pub physical: PathBuf,
    pub allowed: PathBuf,
    pub source: crate::Location,
    pub local: crate::Location,
    anchor: (PathBuf, u64, u64),
}

pub fn active_prefix(ctx: &CatalogEntry) -> Option<PathBuf> {
    if let Some(p) = &ctx.active_prefix {
        return p.is_absolute().then(|| p.clone());
    }
    if ctx.backend == "wine" {
        return Some(ctx.key.container.as_str().into());
    }
    if ctx.backend.starts_with("adv-run") {
        let available = prefixes(ctx)
            .filter(|p| p.is_dir())
            .collect::<BTreeSet<_>>();
        if available.len() == 1 {
            return available.into_iter().next();
        }
    }
    None
}
fn numbered(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}
fn steam_root(prefix: &Path) -> PathBuf {
    prefix.join("drive_c/Program Files (x86)/Steam/userdata")
}
pub fn known_account(ctx: &CatalogEntry) -> Option<String> {
    if let Some(a) = &ctx.account {
        return numbered(a).then(|| a.clone());
    }
    let app = ctx
        .work
        .launch_steam_app_id
        .as_deref()
        .filter(|s| numbered(s))?;
    let root = steam_root(&active_prefix(ctx)?);
    let accounts = fs::read_dir(root)
        .ok()?
        .take(257)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if accounts.len() > 256 {
        return None;
    }
    let mut found = accounts.into_iter().filter_map(|e| {
        let n = e.file_name().into_string().ok()?;
        (numbered(&n) && e.file_type().ok()?.is_dir() && e.path().join(app).is_dir()).then_some(n)
    });
    let a = found.next()?;
    found.next().is_none().then_some(a)
}

fn windows_profile(relative: &str) -> Option<(&'static str, String)> {
    let parts: Vec<_> = relative.split('/').collect();
    if parts.len() < 5
        || !parts[0].eq_ignore_ascii_case("drive_c")
        || !parts[1].eq_ignore_ascii_case("users")
    {
        return None;
    }
    for (suffix, key) in PROFILES {
        let n = suffix.split('/').count();
        if parts.len() > 3 + n && parts[3..3 + n].join("/").eq_ignore_ascii_case(suffix) {
            return Some((key, parts[3 + n..].join("/")));
        }
    }
    None
}
/// Canonical existing prefix plus a literal missing suffix. Reject dangling
/// links; an absent final file is legitimate, not permission to create a dir.
pub fn prospective(p: &Path) -> io::Result<(PathBuf, PathBuf)> {
    if !p.is_absolute()
        || p.components()
            .any(|x| matches!(x, std::path::Component::ParentDir))
    {
        return Err(invalid("invalid save path"));
    }
    for a in p.ancestors() {
        match a.symlink_metadata() {
            Ok(_) => {
                let real = a.canonicalize()?;
                let suffix = p.strip_prefix(a).map_err(io::Error::other)?;
                return Ok((crate::entry_path(&real, suffix), real));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Err(missing())
}

fn executable(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase()
            .rsplit_once('.')
            .map(|(_, ext)| ext),
        Some(
            "exe"
                | "dll"
                | "so"
                | "dylib"
                | "bat"
                | "cmd"
                | "sh"
                | "com"
                | "ps1"
                | "lnk"
                | "app"
                | "desktop"
        )
    )
}
/// Unusual executable payloads can be reviewed; dotfiles and arbitrary
/// engine-specific directory names are not reasons to reject a save.
pub fn executable_payload(s: &crate::Snapshot) -> bool {
    s.entries
        .iter()
        .any(|e| e.object.is_some() && executable(&e.path))
        || s.locations
            .iter()
            .any(|l| l.single_file && executable(&l.relative))
}
fn confined_root(path: &Path, trusted: &[PathBuf]) -> io::Result<(PathBuf, PathBuf)> {
    let (base, existing) = prospective(path)?;
    if !trusted
        .iter()
        .filter_map(|p| p.canonicalize().ok())
        .any(|a| base.starts_with(a))
    {
        return Err(invalid(
            "save shortcut resolves outside the current local roots",
        ));
    }
    Ok((base, existing))
}

pub(super) fn profile_roots(ctx: &CatalogEntry) -> Vec<(&'static str, PathBuf, String)> {
    let Some(prefix) = active_prefix(ctx) else {
        return vec![];
    };
    // First launch needn't have created users/ yet. Only use the runtime's
    // locally determined profile, never a username supplied by a snapshot.
    if let Some(user) = ctx
        .profile_user
        .as_deref()
        .filter(|u| crate::safe_component(u) && !u.starts_with('.'))
    {
        let profile = prefix.join("drive_c/users").join(user);
        return PROFILES
            .into_iter()
            .map(|(suffix, kind)| (kind, profile.join(suffix), user.to_owned()))
            .collect();
    }
    let mut out = vec![];
    let users = prefix.join("drive_c/users");
    if let Ok(iter) = fs::read_dir(&users) {
        for (i, e) in iter.enumerate() {
            if i >= 128 {
                return vec![];
            }
            let Ok(e) = e else { return vec![] };
            let Ok(n) = e.file_name().into_string() else {
                continue;
            };
            if n.starts_with('.')
                || ["public", "default", "default user", "all users"]
                    .iter()
                    .any(|v| n.eq_ignore_ascii_case(v))
                || !e.path().is_dir()
            {
                continue;
            }
            for (sub, kind) in PROFILES {
                out.push((kind, e.path().join(sub), n.clone()));
            }
        }
    }
    if out.is_empty() && prefix.join("Documents").is_dir() {
        out.push(("documents", prefix.join("Documents"), String::new()));
    }
    out
}
fn roots(ctx: &CatalogEntry, kind: &str) -> io::Result<Vec<(PathBuf, Vec<PathBuf>)>> {
    let game = ctx.game_directory.clone();
    let prefix = active_prefix(ctx);
    let bottle = PathBuf::from(&ctx.key.container);
    let mut trusted = vec![bottle.clone()];
    if let Some(scope) = &ctx.scope_path
        && let Some(parent) = scope.parent()
    {
        if parent.is_dir() {
            trusted.push(parent.to_owned());
        }
    }
    if let Some(p) = &prefix {
        trusted.push(p.clone());
    }
    if kind == "game" {
        let base = game.ok_or_else(missing)?;
        return Ok(vec![(base.clone(), vec![base])]);
    }
    if kind == "container" {
        let base = prefix.unwrap_or(bottle);
        return Ok(vec![(base, trusted)]);
    }
    if kind == "steam_userdata" {
        let pre = prefix.ok_or_else(missing)?;
        let a = known_account(ctx).ok_or_else(missing)?;
        let app = ctx
            .work
            .launch_steam_app_id
            .as_deref()
            .filter(|s| numbered(s))
            .ok_or_else(missing)?;
        return Ok(vec![(steam_root(&pre).join(a).join(app), vec![pre])]);
    }
    let _ = PROFILES
        .into_iter()
        .find(|(_, k)| *k == kind)
        .ok_or_else(missing)?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if matches!(kind, "documents" | "saved_games")
        && let Some(home) = &home
    {
        trusted.push(home.join(if kind == "documents" {
            "Documents"
        } else {
            "Saved Games"
        }));
    }
    if ctx.backend.starts_with("native:") {
        if kind == "documents"
            && let Some(home) = home
        {
            let d = home.join("Documents");
            return Ok(vec![(d.clone(), vec![d])]);
        }
        return Err(missing());
    }
    Ok(profile_roots(ctx)
        .into_iter()
        .filter(|(k, ..)| *k == kind)
        .map(|(_, path, _)| (path, trusted.clone()))
        .collect())
}
fn with_spelling(base: &Path, physical_root: &Path, rel: &str) -> io::Result<PathBuf> {
    let mut out = base.to_owned();
    for c in rel.split('/') {
        // On a case-sensitive destination, match an unambiguous existing
        // canonical spelling. Never let archive components select a sibling.
        if !prospective(&out)?.0.starts_with(physical_root) {
            return Err(invalid("save path escapes local root"));
        }
        if out.join(c).try_exists()? {
            out.push(c);
            continue;
        }
        if out.is_dir() {
            let mut found = None;
            for (idx, e) in fs::read_dir(&out)?.enumerate() {
                if idx >= 8192 {
                    return Err(invalid("save path directory exceeds lookup limit"));
                }
                let n = e?.file_name();
                if n.to_str().is_some_and(|s| s.nfc().eq(c.nfc())) {
                    if found.replace(n).is_some() {
                        return Err(invalid("ambiguous Unicode save path"));
                    }
                }
            }
            if let Some(n) = found {
                out.push(n);
                continue;
            }
        }
        out.push(c);
    }
    Ok(out)
}
fn finish(
    raw: PathBuf,
    selected: PathBuf,
    physical: PathBuf,
    allowed: PathBuf,
    loc: &crate::Location,
) -> io::Result<Mapped> {
    if !physical.starts_with(&allowed) || physical == allowed {
        return Err(invalid("save location exceeds approved root"));
    }
    crate::restore::check_host_target(&physical)?;
    if let Ok(m) = selected.symlink_metadata()
        && (m.is_symlink()
            || !(if loc.single_file {
                m.is_file()
            } else {
                m.is_dir()
            }))
    {
        return Err(invalid("save target type mismatch or redirected leaf"));
    }
    let (_, nearest) = prospective(&physical)?;
    let anchor = if nearest.is_dir() {
        nearest
    } else {
        nearest.parent().ok_or_else(missing)?.to_owned()
    };
    let md = std::fs::metadata(&anchor)?;
    Ok(Mapped {
        selected: raw,
        physical,
        allowed,
        source: loc.clone(),
        local: loc.clone(),
        anchor: (anchor, md.dev(), md.ino()),
    })
}
pub fn map_location(ctx: &CatalogEntry, loc: &crate::Location) -> io::Result<Mapped> {
    let (kind, rel) = if loc.root == "container" {
        windows_profile(&loc.relative).unwrap_or((&*loc.root, loc.relative.clone()))
    } else {
        (&*loc.root, loc.relative.clone())
    };
    if !crate::portable_relative(&rel) || rel.is_empty() || rel.split('/').count() > 64 {
        return Err(invalid("unsafe or non-portable save location"));
    }
    // Whole drive/profile roots are not per-game locations.
    if kind == "container" {
        let f = crate::folded_path(&rel);
        if matches!(
            f.as_str(),
            "drive_c" | "drive_c/users" | "drive_c/program files" | "drive_c/program files (x86)"
        ) || f.starts_with("drive_c/users/")
            || f.starts_with("drive_c/windows/")
            || f == "drive_c/windows"
            || f == "dosdevices"
            || f.starts_with("dosdevices/")
            || f.split('/')
                .collect::<Vec<_>>()
                .windows(2)
                .any(|p| p == ["steam", "userdata"])
            || matches!(
                f.as_str(),
                "metadata.plist" | "user.reg" | "userdef.reg" | "system.reg"
            )
        {
            return Err(invalid("protected prefix location"));
        }
    }
    let mut options = Vec::new();
    for (raw, trusted) in roots(ctx, kind)? {
        let Ok((base, anchor)) = confined_root(&raw, &trusted) else {
            continue;
        };
        if !anchor.is_dir() {
            continue;
        }
        let path = with_spelling(&raw, &base, &rel)?;
        let (physical, _) = prospective(&path)?;
        // Symlinks within the subtree are fine; never accept an escaping descendant.
        if !physical.starts_with(&base) || physical == base {
            return Err(invalid("save path escapes its local logical root"));
        }
        let item = finish(path.clone(), path, physical, anchor, loc)?;
        if !options.iter().any(|m: &Mapped| m.physical == item.physical) {
            options.push(item)
        }
    }
    if options.len() > 1 {
        // Only an already existing exact target can disambiguate multiple accounts.
        let existing: Vec<_> = options.iter().filter(|m| m.physical.exists()).collect();
        if existing.len() == 1 {
            return Ok(existing[0].clone());
        }
    }
    if options.len() == 1 {
        return Ok(options.remove(0));
    }
    Err(invalid(
        "save location is missing or has multiple local profiles",
    ))
}
pub(super) fn explicit(loc: &crate::Location, selected: &Path) -> io::Result<Mapped> {
    let (real, _) = prospective(selected)?;
    let (_, parent) = prospective(real.parent().ok_or_else(missing)?)?;
    finish(selected.into(), selected.into(), real, parent, loc)
}
pub(super) fn pinned(loc: &crate::Location, pin: &Location) -> io::Result<Mapped> {
    let selected = pin.selected.as_ref().ok_or_else(missing)?;
    let original = pin.physical.as_ref().ok_or_else(missing)?;
    let (real, _) = prospective(selected)?;
    if real != *original {
        return Err(invalid("bound save location redirected"));
    }
    explicit(loc, selected)
}
