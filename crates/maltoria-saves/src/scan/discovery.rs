//! Opt-in suggestions. Only read directory metadata, never file contents.
//! A suggestion is neither an identity binding nor capture authorization.
use super::{Scope, entry_stat, names, open_abs, openat};
use crate::identity::CatalogEntry;
use std::{
    collections::BTreeSet,
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub single_file: bool,
    pub path: PathBuf,
    pub files: usize,
    pub bytes: u64,
    pub newest_ms: i64,
    pub example: String,
    node: (u64, u64),
    stamp: Vec<(String, u64, i64, i64)>,
}

struct Search<'a> {
    repo: &'a Path,
    budget: usize,
    deadline: Instant,
    matches: Vec<Candidate>,
    seen: BTreeSet<(u64, u64)>,
    labels: BTreeSet<String>,
}

fn label(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
pub(crate) fn save_dir(s: &str) -> bool {
    matches!(
        s,
        "save"
            | "saves"
            | "savedata"
            | "savegames"
            | "savedatas"
            | "savedgame"
            | "savedgames"
            | "saved"
            | "セーブデータ"
            | "存档"
    )
}
fn likely_file(s: &str) -> bool {
    let s = s.to_ascii_lowercase();
    matches!(
        s.rsplit('.').next(),
        Some("sav" | "save" | "rpgsave" | "rmmzsave" | "rvdata2" | "rxdata" | "lsd" | "vnd")
    ) || (s.starts_with("save") && s.ends_with(".dat"))
}

// Loose engine state in an installation containing binaries/assets. In
// particular, .gdb by itself is not a save signature.
pub(crate) fn loose_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "bgi.gdb"
        || matches!(name.rsplit_once('.').map(|p| p.1), Some("sav" | "save" | "rpgsave" | "rmmzsave"))
        || (name.starts_with("save") && name.ends_with(".dat"))
}

impl Search<'_> {
    fn list(&mut self, dir: &File) -> Vec<String> {
        if self.budget == 0 || Instant::now() >= self.deadline {
            return vec![];
        }
        let limit = self.budget.min(1500);
        match names(dir, limit) {
            Ok(entries) => {
                self.budget -= entries.len();
                entries
            }
            Err(_) => {
                self.budget -= limit;
                vec![]
            }
        }
    }

    fn descend(&self, dir: &File, scope: Scope, name: &str) -> Option<File> {
        let child = openat(dir, name, libc::O_DIRECTORY).ok()?;
        scope
            .contains(Scope::of(&child, &child.metadata().ok()?).ok()?)
            .ok()?;
        Some(child)
    }

    // Only specific installation subtrees, never an entire profile or game root.
    fn inspect(&mut self, dir: File, path: PathBuf, scope: Scope, depth: usize, explicit: bool) {
        if self.matches.len() >= 24
            || Instant::now() >= self.deadline
            || path.starts_with(self.repo)
            || self.repo.starts_with(&path)
        {
            return;
        }
        let Ok(meta) = dir.metadata() else { return };
        let node = (meta.dev(), meta.ino());
        if !self.seen.insert(node) {
            return;
        }
        let mut files = vec![];
        let mut evidence = false;
        let mut dirs = vec![];
        let mut safe_directory = true;
        let mut loose = Vec::new();
        for name in self.list(&dir) {
            let Ok(info) = entry_stat(&dir, &name) else {
                return;
            };
            match info.st_mode & libc::S_IFMT {
                libc::S_IFREG => {
                    let size = info.st_size as u64;
                    if loose_file(&name) && size <= 1 << 30 && self.matches.len() + loose.len() < 24 {
                        let child = path.join(&name);
                        if let Ok(fd) = openat(&dir, &name, libc::O_RDONLY)
                            && let Ok(m) = fd.metadata()
                            && m.is_file() && m.nlink() == 1
                            && (m.dev(), m.ino()) == (info.st_dev as u64, info.st_ino as u64)
                            && Scope::of(&fd, &m).and_then(|s| scope.contains(s)).is_ok()
                            && crate::restore::check_host_target(&child).is_ok()
                        {
                            loose.push(Candidate {
                                single_file: true, path: child, node: (m.dev(), m.ino()), files: 1, bytes: m.len(),
                                newest_ms: m.mtime().saturating_mul(1000).saturating_add(m.mtime_nsec() / 1_000_000),
                                example: name.clone(),
                                stamp: vec![(name.clone(), m.len(), m.mtime(), m.mtime_nsec())],
                            });
                        }
                    }
                    evidence |= likely_file(&name);
                    files.push((name, size, info.st_mtime as i64, info.st_mtime_nsec as i64));
                }
                libc::S_IFDIR => dirs.push(name),
                _ => safe_directory = false,
            }
        }
        // Keep the existing fail-closed rule for scoped save/profile directories.
        // At the installation root only individual, verified regular files qualify.
        if explicit && !safe_directory {
            return;
        }
        if explicit
            && !files.is_empty()
            && dirs.is_empty()
            && (evidence
                || path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| save_dir(&label(s)) || s == "remote"))
            && !files.iter().any(|(n, ..)| {
                matches!(
                    n.to_ascii_lowercase().rsplit('.').next(),
                    Some("exe" | "dll" | "so" | "dylib")
                )
            })
            && crate::restore::check_host_target(&path).is_ok()
        {
            let bytes = files.iter().fold(0u64, |sum, f| sum.saturating_add(f.1));
            if bytes > 1 << 30 {
                return;
            }
            let newest = files.iter().max_by_key(|f| (f.2, f.3)).unwrap();
            self.matches.push(Candidate {
                single_file: false,
                path,
                node,
                files: files.len(),
                bytes,
                newest_ms: newest
                    .2
                    .saturating_mul(1000)
                    .saturating_add(newest.3 / 1_000_000),
                example: newest.0.clone(),
                stamp: files,
            });
        } else {
            self.matches.extend(loose);
            if depth == 0 { return; }
            for name in dirs {
                let key = label(&name);
                if (save_dir(&key)
                    || matches!(
                        key.as_str(),
                        "www" | "data" | "game" | "user" | "system" | "profiles"
                    )
                    || self.labels.contains(&key))
                    && let Some(child) = self.descend(&dir, scope, &name)
                {
                    self.inspect(child, path.join(name), scope, depth - 1, true);
                }
            }
        }
    }

    fn profile(&mut self, root: &Path, scope: Scope) {
        if let Ok(dir) = open_abs(root, true)
            && dir
                .metadata()
                .and_then(|m| Scope::of(&dir, &m))
                .and_then(|s| scope.contains(s))
                .is_ok()
        {
            for name in self.list(&dir) {
                let key = label(&name);
                if (self.labels.contains(&key) || key == "mygames")
                    && let Some(child) = self.descend(&dir, scope, &name)
                {
                    self.inspect(child, root.join(name), scope, 3, key != "mygames");
                }
            }
        }
    }
}

/// Return plausible, bounded, most recently modified locations. Do not
/// traverse links, arbitrary home directories or another Steam account.
pub fn suggest(ctx: &CatalogEntry, repository: &Path) -> Vec<Candidate> {
    let mut search = Search {
        repo: repository,
        budget: 8000,
        deadline: Instant::now() + Duration::from_secs(2),
        matches: vec![],
        seen: BTreeSet::new(),
        labels: [
            Some(ctx.work.title.as_str()),
            ctx.work.original_title.as_deref(),
            ctx.work.developer.as_deref(),
            ctx.game_directory
                .as_deref()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str()),
        ]
        .into_iter()
        .flatten()
        .map(label)
        .filter(|s| s.chars().count() >= 2)
        .collect(),
    };
    if let Some(game) = &ctx.game_directory
        && crate::restore::check_host_target(game).is_ok()
        && let Ok(dir) = open_abs(game, true)
        && let Ok(scope) = dir.metadata().and_then(|m| Scope::of(&dir, &m))
    {
        search.inspect(dir, game.clone(), scope, 3, false);
    }
    for prefix in crate::identity::prefixes(ctx) {
        let Ok(dir) = open_abs(&prefix, true) else {
            continue;
        };
        let Ok(scope) = dir.metadata().and_then(|m| Scope::of(&dir, &m)) else {
            continue;
        };
        let users = prefix.join("drive_c/users");
        if let Ok(dir) = open_abs(&users, true)
            && dir
                .metadata()
                .and_then(|m| Scope::of(&dir, &m))
                .and_then(|s| scope.contains(s))
                .is_ok()
        {
            for user in search
                .list(&dir)
                .into_iter()
                .filter(|u| {
                    !matches!(
                        u.to_ascii_lowercase().as_str(),
                        "public" | "default" | "all users"
                    )
                })
                .take(8)
            {
                for sub in [
                    "Saved Games",
                    "Documents",
                    "AppData/Roaming",
                    "AppData/LocalLow",
                    "AppData/Local",
                ] {
                    search.profile(&users.join(&user).join(sub), scope);
                }
            }
        }
        if let (Some(account), Some(app)) = (&ctx.account, &ctx.work.launch_steam_app_id)
            && [account, app]
                .iter()
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            let path = prefix
                .join("drive_c/Program Files (x86)/Steam/userdata")
                .join(account)
                .join(app)
                .join("remote");
            if let Ok(dir) = open_abs(&path, true)
                && dir
                    .metadata()
                    .and_then(|m| Scope::of(&dir, &m))
                    .and_then(|s| scope.contains(s))
                    .is_ok()
            {
                search.inspect(dir, path, scope, 0, true);
            }
        }
    }
    search
        .matches
        .sort_by_key(|c| std::cmp::Reverse(c.newest_ms));
    search.matches
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{EntryKey, Work};
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn local_suggestions_are_scoped_read_only_and_require_fresh_evidence() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let data = root.join("game/www/save");
        let docs = root.join("drive_c/users/wine/Documents");
        let named = docs.join("Forest");
        let other = docs.join("Other");
        let steam = root.join("drive_c/Program Files (x86)/Steam/userdata");
        let remote = steam.join("17/46/remote");
        let wrong = steam.join("18/46/remote");
        for d in [&data, &named, &other, &remote, &wrong] {
            fs::create_dir_all(d).unwrap();
            fs::write(d.join("slot.sav"), b"one").unwrap();
        }
        fs::write(root.join("game/start.exe"), b"MZ").unwrap();
        let ctx = CatalogEntry {
            key: EntryKey {
                container: root.display().to_string(),
                entry: "fixture".into(),
            },
            work: Work {
                title: "Forest".into(),
                launch_steam_app_id: Some("46".into()),
                ..Default::default()
            },
            container_name: String::new(),
            backend: "wine".into(),
            account: Some("17".into()),
            executable: None,
            game_directory: Some(root.join("game")),
            scope_path: None,
        };
        let initial = suggest(&ctx, &repo);
        let paths: BTreeSet<_> = initial.iter().map(|c| &c.path).collect();
        assert_eq!(paths, BTreeSet::from([&named, &remote, &data]));
        assert!(!repo.exists());
        let review = initial.iter().find(|c| c.path == data).unwrap();
        fs::write(data.join("slot.sav"), b"two changed").unwrap();
        assert!(!suggest(&ctx, &repo).contains(review));
        fs::rename(&data, root.join("displaced")).unwrap();
        symlink(&other, &data).unwrap();
        symlink(other.join("slot.sav"), named.join("link")).unwrap();
        let candidates = suggest(&ctx, &repo);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].path, remote);
        assert_eq!(fs::read(other.join("slot.sav")).unwrap(), b"one");
    }
}
