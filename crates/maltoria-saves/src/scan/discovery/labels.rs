//! Conservative directory labels. A developer label is only a traversal hint:
//! it must not, by itself, identify a game's save directory.
use super::label;
use crate::identity::CatalogEntry;
use std::collections::BTreeSet;

pub(super) struct Labels {
    games: BTreeSet<String>,
    developers: BTreeSet<String>,
    executable: BTreeSet<String>,
}

fn insert(set: &mut BTreeSet<String>, value: &str) {
    let value = label(value);
    if value.chars().count() >= 2 {
        set.insert(value);
    }
}

fn game_key(value: &str) -> String {
    value
        .chars()
        .filter_map(|c| match c {
            '+' | '＋' => Some('+'),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn insert_game(set: &mut BTreeSet<String>, value: &str) {
    let key = game_key(value);
    if key.chars().count() >= 2 {
        set.insert(key);
    }
}

fn game(set: &mut BTreeSet<String>, value: &str) {
    insert_game(set, value);
    // Only strip a clearly delimited translation-group prefix, not arbitrary
    // bracketed text. All comparisons remain whole-label comparisons.
    if let Some(rest) = value.strip_prefix('【')
        && let Some((group, title)) = rest.split_once('】')
        && group.ends_with("汉化组")
    {
        insert_game(set, title);
    }
    let key = game_key(value);
    if let Some(base) = key.strip_suffix("englishedition")
        && base.chars().count() >= 5
    {
        insert_game(set, base);
    }
}

// Executable names are weaker evidence than catalog titles. Reject generic
// programs and profile/container names even under a matching developer.
fn safe_stem(stem: &str) -> bool {
    let key = label(stem);
    stem.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && key.len() >= 5
        && key.bytes().any(|b| b.is_ascii_alphabetic())
        && !generic_label(&key)
}

fn generic_label(key: &str) -> bool {
    matches!(
            key,
            "game"
                | "games"
                | "gameexe"
                | "gamex64"
                | "gamex86"
                | "game64"
                | "game32"
                | "start"
                | "startgame"
                | "startup"
                | "launch"
                | "launcher"
                | "gamelauncher"
                | "setup"
                | "install"
                | "installer"
                | "uninstall"
                | "uninstaller"
                | "update"
                | "updater"
                | "patch"
                | "config"
                | "configuration"
                | "settings"
                | "engine"
                | "main"
                | "application"
                | "player"
                | "unity"
                | "unityplayer"
                | "unitycrashhandler64"
                | "siglusengine"
                | "system"
                | "save"
                | "saves"
                | "savedata"
                | "savegame"
                | "savegames"
                | "data"
                | "userdata"
                | "user"
                | "users"
                | "profile"
                | "profiles"
                | "documents"
                | "mygames"
                | "common"
                | "program"
                | "programfiles"
                | "windows"
                | "desktop"
                | "local"
                | "locallow"
                | "roaming"
                | "appdata"
                | "default"
                | "public"
        )
}

impl Labels {
    pub(super) fn new(ctx: &CatalogEntry) -> Self {
        let mut games = BTreeSet::new();
        let mut developers = BTreeSet::new();
        let mut executable = BTreeSet::new();
        game(&mut games, &ctx.work.title);
        if let Some(title) = &ctx.work.original_title {
            game(&mut games, title);
        }
        if let Some(name) = ctx
            .game_directory
            .as_deref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .filter(|name| !generic_label(&label(name)))
        {
            game(&mut games, name);
        }
        if let Some(developer) = &ctx.work.developer {
            // Retain the original full label as well as explicit co-developers.
            insert(&mut developers, developer);
            for part in developer.split(['/', '／', ',', '，', '、', '&', '＆', ';', '；']) {
                insert(&mut developers, part.trim());
            }
        }

        // EXE-derived labels are only used below a matching developer directory.
        // Steam launch executables are not evidence for this heuristic.
        if !ctx.work.source.eq_ignore_ascii_case("steam")
            && ctx.work.launch_steam_app_id.is_none()
            && let Some(path) = &ctx.executable
            && let Some(raw) = path.to_str()
            && let Some(name) = raw.rsplit(['/', '\\']).next()
            && let Some((stem, ext)) = name.rsplit_once('.')
            && ext.eq_ignore_ascii_case("exe")
        {
            let lower = stem.to_ascii_lowercase();
            let base = lower
                .rsplit_once(['_', '-'])
                .filter(|(_, suffix)| {
                    matches!(*suffix, "chs" | "cht" | "cn" | "zh" | "en")
                })
                .map_or(lower.as_str(), |(base, _)| base);
            if safe_stem(&lower) && safe_stem(base) {
                insert_game(&mut executable, &lower);
                insert_game(&mut executable, base);
            }
        }
        Self {
            games,
            developers,
            executable,
        }
    }

    /// Original union semantics, including developer labels. Do not treat a
    /// match here as proof that a profile-root directory belongs to a game.
    #[cfg(test)]
    pub(super) fn matches(&self, name: &str) -> bool {
        self.matches_game(name) || self.is_developer(name)
    }

    /// Use for game directories at a profile root or in an installation.
    pub(super) fn matches_game(&self, name: &str) -> bool {
        let mut candidates = BTreeSet::new();
        game(&mut candidates, name);
        !self.games.is_disjoint(&candidates)
    }

    /// Use only for a direct child of a positively matched developer directory.
    pub(super) fn matches_child(&self, name: &str) -> bool {
        let key = game_key(name);
        // An EXE alias must not override the distinction between a title and
        // its plus-marked variant, even if the executable omits the marker.
        self.matches_game(name)
            || (self.executable.contains(&key)
                && !self.games.iter().any(|game| {
                    game != &key && game.replace('+', "") == key.replace('+', "")
                }))
    }

    /// At a profile root, traverse this directory only to find matching game
    /// children; never inspect the developer directory itself as a save.
    pub(super) fn is_developer(&self, name: &str) -> bool {
        self.developers.contains(&label(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{EntryKey, Work};
    use std::path::PathBuf;

    fn entry(title: &str) -> CatalogEntry {
        CatalogEntry {
            key: EntryKey {
                container: String::new(),
                entry: String::new(),
            },
            work: Work {
                title: title.into(),
                ..Default::default()
            },
            container_name: String::new(),
            executable: None,
            profile_user: None, active_prefix: None, game_directory: None,
            backend: "wine".into(),
            scope_path: None,
            account: None,
        }
    }

    #[test]
    fn exact_labels_and_developers_are_distinct() {
        let mut ctx = entry("A Game");
        ctx.work.original_title = Some("原題".into());
        ctx.work.developer = Some("架空社 / Example Studio".into());
        ctx.game_directory = Some(PathBuf::from("/games/Install Name"));
        let labels = Labels::new(&ctx);
        for name in [
            "A-Game",
            "原題",
            "Install Name",
            "架空社",
            "Example Studio",
            "架空社 / Example Studio",
        ] {
            assert!(labels.matches(name), "{name}");
        }
        assert!(labels.is_developer("架空社"));
        assert!(!labels.matches_game("架空社"));
        assert!(!labels.matches_game("Another Game"));
        assert!(!labels.matches("A Game 2"));
        assert!(!labels.matches(""));
    }

    #[test]
    fn title_aliases_do_not_match_sequels() {
        for (title, alias, other) in [
            ("【示例汉化组】虚构物语2", "虚构物语2", "虚构物语"),
            (
                "Imaginary Mosaic (English edition)",
                "Imaginary Mosaic",
                "Imaginary Mosaic 2",
            ),
        ] {
            assert!(Labels::new(&entry(title)).matches_game(alias));
            assert!(Labels::new(&entry(alias)).matches_game(title));
            assert!(!Labels::new(&entry(title)).matches_game(other));
        }
        assert!(!Labels::new(&entry("【限定版】虚构物语")).matches_game("虚构物语"));
        for title in ["虚构恋人2", "【示例汉化组】虚构恋人2"] {
            for plus in ["虚构恋人2+", "虚构恋人2＋", "【示例汉化组】虚构恋人2+"] {
                assert!(!Labels::new(&entry(title)).matches_game(plus));
                assert!(!Labels::new(&entry(plus)).matches_game(title));
            }
        }
        assert!(Labels::new(&entry("虚构恋人2+")).matches_game("虚构恋人2＋"));
    }

    #[test]
    fn generic_install_names_are_not_game_labels() {
        for name in ["game", "save", "data", "common", "SaveData", "Unity"] {
            let mut ctx = entry("Unrelated title");
            ctx.game_directory = Some(PathBuf::from("/install").join(name));
            assert!(!Labels::new(&ctx).matches_game(name), "{name}");
        }
    }

    #[test]
    fn executable_aliases_are_restricted_and_not_for_steam() {
        for (exe, expected) in [
            ("fiction2.exe", "fiction2"),
            ("imaginary_chs.exe", "imaginary"),
            ("invented_line.exe", "invented_line"),
            ("story_pm_en.exe", "story_pm"),
        ] {
            let mut ctx = entry("Unrelated title");
            ctx.executable = Some(PathBuf::from(format!(r"C:\games\{exe}")));
            assert!(Labels::new(&ctx).matches_child(expected), "{exe}");
            assert!(!Labels::new(&ctx).matches_game(expected), "{exe}");
            ctx.work.source = "Steam".into();
            assert!(!Labels::new(&ctx).matches_child(expected), "{exe}");
            ctx.work.source.clear();
            ctx.work.launch_steam_app_id = Some("123".into());
            assert!(!Labels::new(&ctx).matches_child(expected), "{exe}");
        }
        for exe in [
            "game.exe",
            "setup.exe",
            "launcher.exe",
            "fiction2.dll",
            "game_chs.exe",
            "savedata.exe",
            "unity.exe",
            "SiglusEngine.exe",
        ] {
            let mut ctx = entry("Unrelated title");
            ctx.executable = Some(PathBuf::from(exe));
            assert!(
                !Labels::new(&ctx).matches_child(exe.trim_end_matches(".exe")),
                "{exe}"
            );
            assert!(!Labels::new(&ctx).matches_child("game"));
        }
    }

    #[test]
    fn line_suffix_is_not_removed() {
        let mut ctx = entry("Unrelated title");
        ctx.work.developer = Some("Example Studio".into());
        ctx.executable = Some("fiction_Line.exe".into());
        assert!(!Labels::new(&ctx).matches_child("fiction"));
        assert!(Labels::new(&ctx).matches_child("fiction_Line"));
        ctx.executable = Some("fiction_Other_Line.exe".into());
        assert!(!Labels::new(&ctx).matches_child("fiction_Other"));
    }
}
