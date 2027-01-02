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

mod labels;
use labels::Labels;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub single_file: bool,
    pub path: PathBuf,
    pub files: usize,
    pub bytes: u64,
    pub newest_ms: i64,
    pub example: String,
    node: (u64, u64),
    stamp: Vec<(String, u64, i64, i64, u64, u64, i64, i64)>,
}

fn member_stamp(
    name: String,
    m: &std::fs::Metadata,
) -> (String, u64, i64, i64, u64, u64, i64, i64) {
    (
        name,
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.dev(),
        m.ino(),
        m.ctime(),
        m.ctime_nsec(),
    )
}

impl Candidate {
    /// True when `other` refers to the same discovered filesystem node
    /// (`path`, `single_file`, and `(dev, ino)`), tolerating ordinary file
    /// timestamp or content updates between discovery and confirmation.
    pub fn same_node(&self, other: &Self) -> bool {
        self.single_file == other.single_file
            && self.path == other.path
            && self.node == other.node
    }

    /// Revalidate the exact node reviewed during discovery without following
    /// symlinks in any component of its path.
    pub fn verify_node(&self) -> std::io::Result<()> {
        let file = open_abs(&self.path, !self.single_file)
            .map_err(|_| std::io::Error::other("discovered save location changed"))?;
        let metadata = file.metadata()?;
        if (metadata.dev(), metadata.ino()) != self.node
            || if self.single_file { !metadata.is_file() } else { !metadata.is_dir() }
        {
            return Err(std::io::Error::other("discovered save location changed"));
        }
        Ok(())
    }
}

struct Search<'a> {
    repo: &'a Path,
    budget: usize,
    deadline: Instant,
    matches: Vec<(u8, Candidate)>,
    seen: BTreeSet<(u64, u64)>,
    labels: Labels,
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
        Some(
            "sav" | "save" | "rpgsave" | "rmmzsave" | "rvdata2" | "rxdata" | "lsd" | "vnd" | "ksd"
        )
    ) || (s.starts_with("save") && s.ends_with(".dat"))
        || s == "quick_save.dat"
        || numbered(&s, "quick_save_", ".dat")
}

// Installation-only heuristics; the preset allowlist is deliberately unchanged.
fn install_save_dir(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "savechs"
            | "save_chs"
            | "save_cn"
            | "savedata_cn"
            | "savedata_chs"
            | "userdata"
            | "userdata_cn_g4c"
            | "majiro_system"
            | "save_cn_gemini"
    )
}

fn excluded(name: &str) -> bool {
    let name = name.to_lowercase();
    [
        "全cg",
        "全ｃｇ",
        "patch",
        "backup",
        "back_up",
        "全线通关",
        "全線通關",
        "体验版",
        "体験版",
        "补丁",
        "補丁",
        "备份",
        "備份",
        "__macosx",
    ]
    .iter()
    .any(|word| name.contains(word))
        || name
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| matches!(word, "demo" | "trial"))
}

fn numbered(name: &str, prefix: &str, suffix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|s| s.strip_suffix(suffix))
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
}

fn steam_userdata(path: &Path) -> bool {
    let mut steam = false;
    for part in path.components() {
        let name = part.as_os_str().to_string_lossy();
        if steam && name.eq_ignore_ascii_case("userdata") {
            return true;
        }
        steam = name.eq_ignore_ascii_case("steam");
    }
    false
}

fn install_evidence(names: &[String], dir: &str) -> u8 {
    let files: Vec<_> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
    let has = |s: &str| files.iter().any(|n| n == s);
    if dir.starts_with("userdata") {
        let sud = files.iter().any(|n| {
            n.strip_suffix(".sud").is_some_and(|stem| {
                let prefix = stem.trim_end_matches(|c: char| c.is_ascii_digit());
                prefix.len() < stem.len() && prefix.bytes().all(|c| c.is_ascii_alphabetic())
            })
        });
        let db = has("adb") && has("qdb") && has("udb");
        return if sud || db { 3 } else { 0 };
    }
    let save_bin_pair = has("save.bin") && files.iter().any(|n| numbered(n, "s", ".bin"));
    if save_bin_pair
        || has("readmark.mss")
        || files.iter().any(|n| {
            n.ends_with(".ksd")
                || n == "bgi.gdb"
                || n == "bgi_cn.gdb"
                || n == "quick_save.dat"
                || numbered(n, "quick_save_", ".dat")
                || (n.starts_with("autosave") && n.ends_with(".dat"))
        })
    {
        3
    } else if files.iter().any(|n| likely_file(n)) {
        2
    } else if has("krenvprf.kep") {
        1
    } else {
        0
    }
}

// Loose engine state in an installation containing binaries/assets. In
// particular, .gdb by itself is not a save signature.
pub(crate) fn loose_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "bgi.gdb"
        || matches!(
            name.rsplit_once('.').map(|p| p.1),
            Some("sav" | "save" | "rpgsave" | "rmmzsave")
        )
        || (name.starts_with("save") && name.ends_with(".dat"))
}

impl Search<'_> {
    fn retain(&mut self, candidate: Candidate, rank: u8) {
        self.matches.push((rank, candidate));
        self.matches
            .sort_by_key(|(rank, c)| (std::cmp::Reverse(*rank), std::cmp::Reverse(c.newest_ms)));
        self.matches.truncate(24);
    }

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
    fn inspect(
        &mut self,
        dir: File,
        path: PathBuf,
        scope: Scope,
        depth: usize,
        explicit: bool,
        installation: bool,
    ) {
        if Instant::now() >= self.deadline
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
        let mut stamps = vec![];
        let mut evidence = false;
        let mut dirs = vec![];
        let mut safe_directory = true;
        let mut excluded_files = false;
        let mut loose = Vec::new();
        for name in self.list(&dir) {
            if Instant::now() >= self.deadline {
                return;
            }
            let Ok(info) = entry_stat(&dir, &name) else {
                return;
            };
            match info.st_mode & libc::S_IFMT {
                libc::S_IFREG => {
                    let size = info.st_size as u64;
                    if installation && excluded(&name) {
                        excluded_files = true;
                        continue;
                    }
                    // A directory candidate authorizes every member, not just
                    // the files that happen to look like saves. Installation
                    // roots cannot be directory candidates.
                    if explicit {
                        if let Ok(fd) = openat(&dir, &name, libc::O_RDONLY)
                            && let Ok(m) = fd.metadata()
                            && m.is_file()
                            && (m.dev(), m.ino()) == (info.st_dev as u64, info.st_ino as u64)
                            && Scope::of(&fd, &m).and_then(|s| scope.contains(s)).is_ok()
                        {
                            stamps.push(member_stamp(name.clone(), &m));
                        } else {
                            safe_directory = false;
                        }
                    }
                    if (!installation || !excluded(&name))
                        && (loose_file(&name)
                            || !installation && {
                                let n = name.to_ascii_lowercase();
                                n.ends_with(".ksd")
                                    || n == "quick_save.dat"
                                    || numbered(&n, "quick_save_", ".dat")
                            }
                            || installation && {
                                let n = name.to_ascii_lowercase();
                                n == "bgi_cn.gdb"
                                    || n.ends_with(".ksd")
                                    || n == "quick_save.dat"
                                    || numbered(&n, "quick_save_", ".dat")
                                    || (n.starts_with("autosave") && n.ends_with(".dat"))
                            })
                        && size <= 1 << 30
                    {
                        let child = path.join(&name);
                        if let Ok(fd) = openat(&dir, &name, libc::O_RDONLY)
                            && let Ok(m) = fd.metadata()
                            && m.is_file()
                            && (m.dev(), m.ino()) == (info.st_dev as u64, info.st_ino as u64)
                            && Scope::of(&fd, &m).and_then(|s| scope.contains(s)).is_ok()
                            && crate::restore::check_host_target(&child).is_ok()
                        {
                            loose.push(Candidate {
                                single_file: true,
                                path: child,
                                node: (m.dev(), m.ino()),
                                files: 1,
                                bytes: m.len(),
                                newest_ms: m
                                    .mtime()
                                    .saturating_mul(1000)
                                    .saturating_add(m.mtime_nsec() / 1_000_000),
                                example: name.clone(),
                                stamp: vec![member_stamp(name.clone(), &m)],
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
        let dirname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let install_rank = if installation {
            install_evidence(
                &files.iter().map(|f| f.0.clone()).collect::<Vec<_>>(),
                &dirname,
            )
        } else {
            0
        };
        let save_bin_pair = files.iter().any(|f| f.0.eq_ignore_ascii_case("save.bin"))
            && files
                .iter()
                .any(|f| numbered(&f.0.to_ascii_lowercase(), "s", ".bin"));
        let developer_container = !installation && self.labels.is_developer(&dirname);
        let install_special = installation && install_save_dir(&dirname);
        if installation && !explicit {
            let mut pair_files = Vec::new();
            for (name, size, _, _) in &files {
                if Instant::now() >= self.deadline {
                    return;
                }
                let n = name.to_ascii_lowercase();
                if !(n == "save.bin" || numbered(&n, "s", ".bin")) || *size > 1 << 30 {
                    continue;
                }
                let child = path.join(name);
                if let Ok(info) = entry_stat(&dir, name)
                    && let Ok(fd) = openat(&dir, name, libc::O_RDONLY)
                    && let Ok(m) = fd.metadata()
                    && m.is_file()
                    && (m.dev(), m.ino()) == (info.st_dev as u64, info.st_ino as u64)
                    && Scope::of(&fd, &m).and_then(|s| scope.contains(s)).is_ok()
                    && crate::restore::check_host_target(&child).is_ok()
                {
                    pair_files.push(Candidate {
                        single_file: true,
                        path: child,
                        node: (m.dev(), m.ino()),
                        files: 1,
                        bytes: m.len(),
                        newest_ms: m
                            .mtime()
                            .saturating_mul(1000)
                            .saturating_add(m.mtime_nsec() / 1_000_000),
                        example: name.clone(),
                        stamp: vec![member_stamp(name.clone(), &m)],
                    });
                }
            }
            if pair_files
                .iter()
                .any(|c| c.example.eq_ignore_ascii_case("save.bin"))
                && pair_files
                    .iter()
                    .any(|c| numbered(&c.example.to_ascii_lowercase(), "s", ".bin"))
            {
                loose.extend(pair_files);
            }
        }
        if installation && dirname.starts_with("userdata") && install_rank == 0 {
            return;
        }
        let container = installation
            && matches!(
                dirname.as_str(),
                "www" | "data" | "game" | "user" | "system" | "profiles"
            );
        if explicit
            && !container
            && !developer_container
            && safe_directory
            && !excluded_files
            && !files.is_empty()
            && dirs.is_empty()
            && (if install_special {
                install_rank > 0
            } else {
                evidence
                    || !installation && save_bin_pair
                    || path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(|s| save_dir(&label(s)) || s == "remote")
                    || installation && install_rank > 0
            })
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
            self.retain(
                Candidate {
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
                    stamp: stamps,
                },
                if installation { install_rank.max(1) } else { 2 },
            );
        } else {
            if !developer_container {
                for candidate in loose {
                    if Instant::now() >= self.deadline {
                        return;
                    }
                    let rank = install_evidence(&[candidate.example.clone()], "");
                    self.retain(candidate, if rank == 1 { 0 } else { rank.max(1) });
                }
            }
            if depth == 0 {
                return;
            }
            for name in dirs {
                if Instant::now() >= self.deadline {
                    return;
                }
                let key = label(&name);
                if (!installation || !excluded(&name))
                    && !(installation && dirname == "steam" && key == "userdata")
                    && (save_dir(&key)
                        || installation && install_save_dir(&name)
                        || matches!(
                            key.as_str(),
                            "www" | "data" | "game" | "user" | "system" | "profiles"
                        )
                        || self.labels.matches_game(&name)
                        || !installation && self.labels.is_developer(&name))
                    && let Some(child) = self.descend(&dir, scope, &name)
                {
                    self.inspect(child, path.join(name), scope, depth - 1, true, installation);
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
            self.profile_entries(&dir, root, scope, true);
        }
    }

    fn profile_entries(&mut self, dir: &File, root: &Path, scope: Scope, my_games: bool) {
        for name in self.list(dir) {
            let is_container = my_games && label(&name) == "mygames";
            let developer = self.labels.is_developer(&name);
            if !is_container && !developer && !self.labels.matches_game(&name) {
                continue;
            }
            let Some(child) = self.descend(dir, scope, &name) else {
                continue;
            };
            let path = root.join(&name);
            if is_container {
                self.profile_entries(&child, &path, scope, false);
            } else if developer {
                for game in self.list(&child) {
                    if self.labels.matches_child(&game)
                        && let Some(game_dir) = self.descend(&child, scope, &game)
                    {
                        self.inspect(game_dir, path.join(game), scope, 3, true, false);
                    }
                }
            } else {
                self.inspect(child, path, scope, 3, true, false);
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
        labels: Labels::new(ctx),
    };
    if let Some(game) = &ctx.game_directory
        && !steam_userdata(game)
        && crate::restore::check_host_target(game).is_ok()
        && let Ok(dir) = open_abs(game, true)
        && let Ok(scope) = dir.metadata().and_then(|m| Scope::of(&dir, &m))
    {
        // Walk from the already-open installation fd, rejecting links and mount
        // crossings at every component. Never inspect an executable outside it.
        if let Some(exe) = &ctx.executable
            && let Ok(relative) = exe.strip_prefix(game)
            && let Some(parent) = relative.parent()
            && let Some(filename) = relative.file_name().and_then(|s| s.to_str())
            && filename.to_ascii_lowercase().ends_with(".exe")
            && !excluded(filename)
        {
            let mut current = dir.try_clone().ok();
            let mut path = game.clone();
            let mut previous = game
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let mut depth = 0;
            for component in parent.components() {
                depth += 1;
                if depth > 3 || Instant::now() >= search.deadline {
                    current = None;
                    break;
                }
                let std::path::Component::Normal(part) = component else {
                    current = None;
                    break;
                };
                let Some(name) = part.to_str().filter(|n| !excluded(n)) else {
                    current = None;
                    break;
                };
                if previous == "steam" && name.eq_ignore_ascii_case("userdata") {
                    current = None;
                    break;
                }
                current = current.and_then(|fd| search.descend(&fd, scope, name));
                path.push(name);
                previous = name.to_ascii_lowercase();
            }
            if let Some(exe_dir) = current
                && let Ok(file) = openat(&exe_dir, filename, libc::O_RDONLY)
                && let Ok(meta) = file.metadata()
                && meta.is_file()
                && Scope::of(&file, &meta)
                    .and_then(|s| scope.contains(s))
                    .is_ok()
            {
                search.inspect(exe_dir, path, scope, 3, false, true);
            }
        }
        search.inspect(dir, game.clone(), scope, 3, false, true);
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
                search.inspect(dir, path, scope, 0, true, false);
            }
        }
    }
    search
        .matches
        .into_iter()
        .map(|(_, candidate)| candidate)
        .collect()
}

#[cfg(test)]
#[path = "discovery/membership_tests.rs"]
mod membership_tests;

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
            profile_user: None, active_prefix: None, game_directory: Some(root.join("game")),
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

    #[test]
    fn installation_signatures_and_executable_are_bounded() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let game = root.join("game");
        let nested = game.join("release");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("game.exe"), b"MZ").unwrap();
        let dirs = [
            ("savechs", "1.ksd"),
            ("save_chs", "slot.sav"),
            ("save_cn", "slot.sav"),
            ("savedata_cn", "slot.sav"),
            ("savedata_chs", "slot.sav"),
            ("save_cn_gemini", "slot.sav"),
            ("UserData", "Forest001.sud"),
            ("UserData_cn_g4c", "Forest900.sud"),
            ("majiro_system", "readmark.mss"),
            ("save", "krenvprf.kep"),
        ];
        for (dir, file) in dirs {
            fs::create_dir_all(nested.join(dir)).unwrap();
            fs::write(nested.join(dir).join(file), b"x").unwrap();
        }
        for file in [
            "BGI.gdb",
            "BGI_cn.gdb",
            "quick_save.dat",
            "autosave01.dat",
            "save.bin",
            "s001.bin",
        ] {
            fs::write(nested.join(file), b"x").unwrap();
        }
        for dir in [
            "全CG",
            "patch",
            "backup",
            "体验版",
            "__MACOSX",
            "save_cn_backup",
        ] {
            fs::create_dir_all(game.join(dir).join("save")).unwrap();
            fs::write(game.join(dir).join("save/slot.sav"), b"x").unwrap();
        }
        let outside = root.join("outside");
        fs::create_dir_all(outside.join("save")).unwrap();
        fs::write(outside.join("save/slot.sav"), b"x").unwrap();
        fs::write(outside.join("game.exe"), b"MZ").unwrap();
        symlink(&outside, game.join("linked")).unwrap();
        let mut ctx = CatalogEntry {
            key: EntryKey {
                container: String::new(),
                entry: "fixture".into(),
            },
            work: Work {
                title: "Fixture".into(),
                ..Default::default()
            },
            container_name: String::new(),
            backend: "wine".into(),
            account: None,
            executable: Some(nested.join("game.exe")),
            profile_user: None, active_prefix: None, game_directory: Some(game.clone()),
            scope_path: None,
        };
        let candidates = suggest(&ctx, &root.join("repo"));
        for (dir, _) in dirs {
            assert!(
                candidates.iter().any(|c| c.path == nested.join(dir)),
                "{dir}"
            );
        }
        for file in [
            "BGI.gdb",
            "BGI_cn.gdb",
            "quick_save.dat",
            "autosave01.dat",
            "save.bin",
            "s001.bin",
        ] {
            assert!(
                candidates
                    .iter()
                    .any(|c| c.path == nested.join(file) && c.single_file),
                "{file}"
            );
        }
        assert_eq!(candidates.last().unwrap().path, nested.join("save"));
        assert!(candidates.iter().all(|c| c.path.starts_with(&nested)));
        ctx.executable = Some(game.join("linked/game.exe"));
        assert!(suggest(&ctx, &root.join("repo")).is_empty());
        ctx.executable = Some(outside.join("game.exe"));
        assert!(suggest(&ctx, &root.join("repo")).is_empty());
    }

    #[test]
    fn installation_save_bin_pair_accepts_stable_linked_regular_files() {
        for linked in ["save.bin", "s001.bin"] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let game = root.join("game");
            fs::create_dir_all(&game).unwrap();
            for name in ["save.bin", "s001.bin"] {
                fs::write(game.join(name), b"fixture").unwrap();
            }
            let ctx = CatalogEntry {
                key: EntryKey {
                    container: String::new(),
                    entry: "fixture".into(),
                },
                work: Work {
                    title: "Fixture".into(),
                    ..Default::default()
                },
                container_name: String::new(),
                backend: "wine".into(),
                account: None,
                executable: None,
                profile_user: None, active_prefix: None, game_directory: Some(game.clone()),
                scope_path: None,
            };
            assert_eq!(suggest(&ctx, &root.join("repo")).len(), 2);
            fs::hard_link(game.join(linked), root.join("hardlink")).unwrap();
            assert_eq!(suggest(&ctx, &root.join("repo")).len(), 2, "{linked}");
        }
    }

    #[test]
    fn userdata_needs_correlated_evidence() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let game = root.join("game");
        for (dir, files) in [
            ("UserData", vec!["notes.sud", "slot.sav"]),
            ("UserData_cn_g4c", vec!["adb", "qdb", "udb"]),
        ] {
            fs::create_dir_all(game.join(dir)).unwrap();
            for file in files {
                fs::write(game.join(dir).join(file), b"x").unwrap();
            }
        }
        let ctx = CatalogEntry {
            key: EntryKey {
                container: String::new(),
                entry: "fixture".into(),
            },
            work: Work {
                title: "Fixture".into(),
                ..Default::default()
            },
            container_name: String::new(),
            backend: "wine".into(),
            account: None,
            executable: None,
            profile_user: None, active_prefix: None, game_directory: Some(game.clone()),
            scope_path: None,
        };
        let candidates = suggest(&ctx, &root.join("repo"));
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].path, game.join("UserData_cn_g4c"));
    }

    #[test]
    fn userdata_signatures_do_not_make_root_files_candidates() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let game = root.join("game");
        fs::create_dir_all(&game).unwrap();
        for name in ["adb", "qdb", "udb", "Forest001.sud"] {
            fs::write(game.join(name), b"x").unwrap();
        }
        let ctx = CatalogEntry {
            key: EntryKey {
                container: String::new(),
                entry: "fixture".into(),
            },
            work: Work {
                title: "Fixture".into(),
                ..Default::default()
            },
            container_name: String::new(),
            backend: "wine".into(),
            account: None,
            executable: None,
            profile_user: None, active_prefix: None, game_directory: Some(game),
            scope_path: None,
        };
        assert!(suggest(&ctx, &root.join("repo")).is_empty());
        assert_eq!(install_evidence(&["001.sud".into()], "userdata"), 3);
        assert_eq!(install_evidence(&["notes.sud".into()], "userdata"), 0);
    }

    #[test]
    fn installation_exclusions_containers_and_candidate_limit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let game = root.join("game");
        fs::create_dir_all(game.join("data")).unwrap();
        for n in 0..30 {
            fs::write(game.join(format!("{n:02}.sav")), b"x").unwrap();
        }
        for name in ["BGI.gdb", "BGI_cn.gdb"] {
            fs::write(game.join(name), b"x").unwrap();
        }
        fs::write(game.join("data/slot.sav"), b"x").unwrap();
        fs::write(game.join("data/全线通关.sav"), b"x").unwrap();
        for name in ["save_cn_other", "全线通关", "demo"] {
            fs::create_dir_all(game.join(name).join("save")).unwrap();
            fs::write(game.join(name).join("save/slot.sav"), b"x").unwrap();
        }
        let ctx = CatalogEntry {
            key: EntryKey {
                container: String::new(),
                entry: "fixture".into(),
            },
            work: Work {
                title: "Fixture".into(),
                ..Default::default()
            },
            container_name: String::new(),
            backend: "wine".into(),
            account: None,
            executable: None,
            profile_user: None, active_prefix: None, game_directory: Some(game.clone()),
            scope_path: None,
        };
        let candidates = suggest(&ctx, &root.join("repo"));
        assert_eq!(candidates.len(), 24);
        for name in ["BGI.gdb", "BGI_cn.gdb"] {
            assert!(candidates.iter().any(|c| c.path == game.join(name)));
        }
        assert!(candidates.iter().all(|c| c.path != game.join("data")));
        assert!(!excluded("DemonStory"));
        assert!(excluded("game-demo.exe"));
        assert!(!install_save_dir("save_cn_other"));
        for n in 0..30 {
            fs::remove_file(game.join(format!("{n:02}.sav"))).unwrap();
        }
        let candidates = suggest(&ctx, &root.join("repo"));
        assert!(
            candidates
                .iter()
                .any(|c| c.path == game.join("data/slot.sav"))
        );
        assert!(
            candidates
                .iter()
                .all(|c| !c.path.to_string_lossy().contains("全线通关"))
        );
        assert!(candidates.iter().all(|c| c.path != game.join("data")));
    }

    #[test]
    fn executable_entry_rejects_unsafe_and_deep_paths() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let game = root.join("game");
        let mut ctx = CatalogEntry {
            key: EntryKey {
                container: String::new(),
                entry: "fixture".into(),
            },
            work: Work {
                title: "Fixture".into(),
                ..Default::default()
            },
            container_name: String::new(),
            backend: "wine".into(),
            account: None,
            executable: None,
            profile_user: None, active_prefix: None, game_directory: Some(game.clone()),
            scope_path: None,
        };
        for exe in [
            "release/patch.exe",
            "Steam/userdata/17/46/game.exe",
            "a/b/c/d/game.exe",
        ] {
            let exe = game.join(exe);
            fs::create_dir_all(exe.parent().unwrap().join("save")).unwrap();
            fs::write(exe.parent().unwrap().join("save/slot.sav"), b"x").unwrap();
            fs::write(&exe, b"MZ").unwrap();
            ctx.executable = Some(exe);
            assert!(suggest(&ctx, &root.join("repo")).is_empty());
        }
    }

    #[test]
    fn wine_game_can_cross_developer_and_recognize_save_bin_pair() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let game = root.join("drive_c/users/wine/Documents/Forest");
        let save = game.join("Studio/save");
        fs::create_dir_all(&save).unwrap();
        fs::write(save.join("slot.sav"), b"x").unwrap();
        fs::write(game.join("save.bin"), b"x").unwrap();
        fs::write(game.join("s001.bin"), b"x").unwrap();
        let ctx = CatalogEntry {
            key: EntryKey {
                container: root.display().to_string(),
                entry: "fixture".into(),
            },
            work: Work {
                title: "Forest".into(),
                developer: Some("Studio".into()),
                ..Default::default()
            },
            container_name: String::new(),
            backend: "wine".into(),
            account: None,
            executable: None,
            profile_user: None, active_prefix: None, game_directory: None,
            scope_path: None,
        };
        assert!(
            suggest(&ctx, &root.join("repo"))
                .iter()
                .any(|c| c.path == save)
        );
        fs::remove_dir_all(game.join("Studio")).unwrap();
        assert!(
            suggest(&ctx, &root.join("repo"))
                .iter()
                .any(|c| c.path == game)
        );
        fs::remove_file(game.join("s001.bin")).unwrap();
        assert!(
            !suggest(&ctx, &root.join("repo"))
                .iter()
                .any(|c| c.path == game)
        );
    }

    #[test]
    fn wine_profiles_require_a_game_match_below_the_developer() {
        for (profile, developer, folder, title, install, exe, relative, files) in [
            (
                "AppData/Roaming",
                "架空社",
                "架空社",
                "月の架空物語2",
                "game",
                "fiction2.exe",
                "fiction2",
                &["001.ksd"][..],
            ),
            (
                "Documents",
                "Example Studio",
                "Example Studio",
                "廃村の架空物語2",
                "game",
                "fiction2.exe",
                "fiction2/save",
                &["quick_save_001.dat"],
            ),
            (
                "Documents",
                "架空社",
                "架空社",
                "青い架空物語",
                "game",
                "fiction_line.exe",
                "fiction_line/SaveData",
                &["AutoSave001.dat"],
            ),
            (
                "Documents",
                "示例社",
                "示例社",
                "【示例汉化组】虚构恋人2",
                "game",
                "game.exe",
                "虚构恋人2",
                &["001.ksd"],
            ),
            (
                "Documents",
                "示例社",
                "示例社",
                "【示例汉化组】虚构恋人2+",
                "game",
                "game.exe",
                "虚构恋人2＋",
                &["001.ksd"],
            ),
            (
                "Documents",
                "Imaginary Studio",
                "Imaginary Studio",
                "Imaginary Mosaic",
                "Imaginary Mosaic",
                "fiction_pm_en.exe",
                "Imaginary Mosaic (English edition)",
                &["quick_save_001.dat"],
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let docs = root.join("drive_c/users/wine").join(profile);
            let expected = docs.join(folder).join(relative);
            let other = docs.join(folder).join("Unrelated Game/save");
            let generic = docs.join(folder).join("game/save");
            for dir in [&expected, &other, &generic] {
                fs::create_dir_all(dir).unwrap();
                for file in files {
                    fs::write(dir.join(file), b"fixture").unwrap();
                }
            }
            if title.contains("虚构恋人") {
                let sibling = if title.contains('+') {
                    "虚构恋人2"
                } else {
                    "虚构恋人2+"
                };
                fs::create_dir_all(docs.join(folder).join(sibling)).unwrap();
                fs::write(docs.join(folder).join(sibling).join("001.ksd"), b"x").unwrap();
            }
            fs::write(docs.join(folder).join("slot.sav"), b"not a game").unwrap();
            let game = root.join("install").join(install);
            fs::create_dir_all(&game).unwrap();
            let ctx = CatalogEntry {
                key: EntryKey {
                    container: root.display().to_string(),
                    entry: "fixture".into(),
                },
                work: Work {
                    title: title.into(),
                    developer: Some(developer.into()),
                    ..Default::default()
                },
                container_name: String::new(),
                backend: "wine".into(),
                account: None,
                executable: Some(game.join(exe)),
                profile_user: None, active_prefix: None, game_directory: Some(game),
                scope_path: None,
            };
            let candidates = suggest(&ctx, &root.join("repo"));
            assert_eq!(
                candidates.iter().map(|c| &c.path).collect::<Vec<_>>(),
                vec![&expected],
                "{folder}/{relative}"
            );
        }
    }

    #[test]
    fn executable_alias_does_not_cross_plus_title_variants() {
        for plus in ["fiction2+", "fiction2＋"] {
            for (title, expected_name, sibling_name) in [
                ("fiction2", "fiction2", plus),
                (plus, plus, "fiction2"),
            ] {
                let temp = tempfile::tempdir().unwrap();
                let root = temp.path().canonicalize().unwrap();
                let developer = root.join("drive_c/users/wine/Documents/Imaginary Studio");
                let expected = developer.join(expected_name);
                let sibling = developer.join(sibling_name);
                for dir in [&expected, &sibling] {
                    fs::create_dir_all(dir).unwrap();
                    fs::write(dir.join("slot.sav"), b"fixture").unwrap();
                }
                let ctx = CatalogEntry {
                    key: EntryKey {
                        container: root.display().to_string(),
                        entry: "fixture".into(),
                    },
                    work: Work {
                        title: title.into(),
                        developer: Some("Imaginary Studio".into()),
                        ..Default::default()
                    },
                    container_name: String::new(),
                    backend: "wine".into(),
                    account: None,
                    executable: Some(root.join("install/game/fiction2.exe")),
                    profile_user: None, active_prefix: None, game_directory: None,
                    scope_path: None,
                };
                let candidates = suggest(&ctx, &root.join("repo"));
                assert_eq!(
                    candidates.iter().map(|c| &c.path).collect::<Vec<_>>(),
                    vec![&expected],
                    "{title}: {sibling_name} must not match"
                );
            }
        }
    }

    #[test]
    fn my_games_is_a_container_not_a_save_or_developer_wildcard() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let my_games = root.join("drive_c/users/wine/Documents/My Games");
        let expected = my_games.join("Studio/Forest/save");
        for path in [
            &expected,
            &my_games.join("Studio/Other/save"),
            &my_games.join("save"),
        ] {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join("slot.sav"), b"x").unwrap();
        }
        let ctx = CatalogEntry {
            key: EntryKey {
                container: root.display().to_string(),
                entry: "fixture".into(),
            },
            work: Work {
                title: "Forest".into(),
                developer: Some("Studio".into()),
                ..Default::default()
            },
            container_name: String::new(),
            backend: "wine".into(),
            account: None,
            executable: None,
            profile_user: None, active_prefix: None, game_directory: None,
            scope_path: None,
        };
        let candidates = suggest(&ctx, &root.join("repo"));
        assert_eq!(
            candidates.iter().map(|c| &c.path).collect::<Vec<_>>(),
            vec![&expected]
        );
    }

    #[test]
    fn candidate_same_node_tolerates_content_update_but_rejects_replaced_inode() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let save = root.join("game/save");
        fs::create_dir_all(&save).unwrap();
        fs::write(save.join("slot1.sav"), b"v1").unwrap();
        let ctx = CatalogEntry {
            key: EntryKey {
                container: root.display().to_string(),
                entry: "fixture".into(),
            },
            work: Work {
                title: "Forest".into(),
                ..Default::default()
            },
            container_name: String::new(),
            backend: "wine".into(),
            account: None,
            executable: None,
            profile_user: None,
            active_prefix: None,
            game_directory: Some(root.join("game")),
            scope_path: None,
        };
        let first = suggest(&ctx, &root.join("repo"))
            .into_iter()
            .find(|c| c.path == save)
            .unwrap();
        fs::write(save.join("slot1.sav"), b"v2-longer").unwrap();
        let second = suggest(&ctx, &root.join("repo"))
            .into_iter()
            .find(|c| c.path == save)
            .unwrap();
        assert_ne!(first, second);
        assert!(first.same_node(&second));
        assert!(first.verify_node().is_ok());

        // Replacing the directory inode changes `node` -> both `same_node` and `verify_node` reject.
        fs::remove_dir_all(&save).unwrap();
        fs::create_dir_all(&save).unwrap();
        fs::write(save.join("slot1.sav"), b"v3").unwrap();
        let third = suggest(&ctx, &root.join("repo"))
            .into_iter()
            .find(|c| c.path == save)
            .unwrap();
        assert!(!first.same_node(&third));
        assert!(first.verify_node().is_err());
    }
}

