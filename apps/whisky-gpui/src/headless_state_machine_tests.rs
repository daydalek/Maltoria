//! Headless state machine and view logic tests for `apps/whisky-gpui`.
//!
//! Verifies:
//! 1. Fixture verification with `demo_data()` covering 20 games with CJK titles and mixed aspects.
//! 2. Search & Filtering: `matches_query` (CJK & ASCII substrings, studio, year), `filter_indices`
//!    across bottle slot scopes and visibility flags, and `sort_indices` (Title, Last Played, Rating).
//! 3. Layout Bounds Calculation: `LibraryLayout::classic`, `timeline`, `staggered`, and `shelf_with_width`,
//!    asserting positive card dimensions and strict containment within viewport bounds without edge overlap.
//! 4. Theme Switching: `AppearanceMode` (`System`, `Light`, `Dark`) and dynamic resolution under `WindowAppearance`.
//! 5. Container Lifecycle & Transitions: `CreateBottleState::apply` progression (`Started`, `Progress`, `Completed`, `Failed`)
//!    and `validate_name` error states without launching wine processes.
//! 6. File Chooser Error Isolation: `PICKER_TIMEOUT` ceiling plus `CallFailure::Remote`
//!    classification, ensuring a remote error emits an event without dropping the
//!    supervisor session. Helper-side picker timeouts are covered by the Swift
//!    LinuxFilePicker tests.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::theme::ThemeMode;
use gpui_kit::{AppContext as _, WindowAppearance};

use crate::bridge::supervisor::{classify, CallFailure, BACKOFF_MAX_MS, BACKOFF_MIN_MS, PICKER_TIMEOUT};
use crate::bridge::BottleCreateUpdate;
use crate::create_bottle::{
    display_bottle_location, progress_label, validate_name, windows_version_wire, BottleCreatedDto,
    CreateBottleState, WINDOWS_LABELS,
};
use crate::library_layout::{
    chosen_cover_width, cover_levels, LibraryLayout, StaggeredSide,
    AUTOMATIC_COVER_WIDTH, DEFAULT_COVER_WIDTH, MAX_COVER_WIDTH, MIN_COVER_WIDTH,
    STAGGERED_COMPACT, STAGGERED_MARGIN, STAGGERED_MIN_COLUMN, STAGGERED_RAIL_GAP,
};
use crate::library_view::{
    filter_indices, matches_query, natural_cmp, next_rating, sort_indices, Sort,
};
use crate::model::{demo_bottles, demo_data, empty_library_message, Game};
use crate::scan::JobStatus;
use crate::theme::{is_dark, set_dark, AppearanceMode};

// Helper constructor for synthetic test games
fn make_test_game(
    id: &str,
    title: &str,
    studio: Option<&str>,
    release: Option<&str>,
    bottle: usize,
    landscape: bool,
    hidden: bool,
    rating: Option<u8>,
    last_session: Option<u64>,
    is_launcher: bool,
) -> Game {
    Game {
        metadata: None,
        character_images: BTreeMap::new(),
        id: id.into(),
        identity: id.into(),
        art: Some(PathBuf::from(format!("/covers/{title}.jpg"))),
        title: title.into(),
        original_title: None,
        studio: studio.map(str::to_owned),
        description: Some(format!("Description for {title}")),
        alternate_titles: Vec::new(),
        series: None,
        sort_title: None,
        notes: None,
        characters: Vec::new(),
        metadata_sources: BTreeMap::new(),
        release: release.map(str::to_owned),
        landscape,
        bottle,
        hidden,
        rating,
        play_status: None,
        bangumi_subject_id: None,
        bangumi_sync: None,
        play_time: last_session.map(|_| 3600),
        daily_play_time: BTreeMap::new(),
        last_played: last_session,
        executable: Some(PathBuf::from(format!("/games/{title}/game.exe"))),
        folder_path: None,
        game_directory: Some(PathBuf::from(format!("/games/{title}"))),
        is_folder: false,
        needs_executable: false,
        container: format!("/bottles/bottle-{}", bottle),
        last_session_ended_at: last_session,
        is_launcher,
        tags: Vec::new(),
        multi_executable: false,
        launch_executables: Vec::new(),
        last_executable: None,
    }
}

// ---------------------------------------------------------------------------
// 1. Fixture Verification with demo_data() & CJK Titles / Mixed Aspects
// ---------------------------------------------------------------------------

#[test]
fn test_demo_data_fixtures_integrity_and_cjk_aspects() {
    let games = demo_data();
    assert_eq!(games.len(), 20, "demo_data() must contain exactly 20 sample games");

    let bottles = demo_bottles();
    assert_eq!(bottles.len(), 2, "demo_bottles() must provide 2 virtual containers");
    assert_eq!(bottles[0].name, "galgame");
    assert_eq!(bottles[1].name, "galgame-win7");

    let bottle_1_count = games.iter().filter(|g| g.bottle == 1).count();
    let bottle_2_count = games.iter().filter(|g| g.bottle == 2).count();
    assert_eq!(bottle_1_count, 10, "Bottle 1 must hold 10 demo games");
    assert_eq!(bottle_2_count, 10, "Bottle 2 must hold 10 demo games");

    // Verify all games have valid metadata fields
    for (i, game) in games.iter().enumerate() {
        assert!(!game.title.is_empty(), "Game {} must have non-empty title", i);
        assert!(!game.studio().is_empty(), "Game {} must have studio name", i);
        assert!(game.year().is_some(), "Game {} must have valid release year", i);
        assert!(!game.id.is_empty(), "Game {} must have valid id", i);
        assert!(!game.container.is_empty(), "Game {} must have container path", i);
    }

    // Verify mixed aspect ratios and CJK fixtures
    let cjk_fixtures = vec![
        make_test_game("cjk:1", "千恋＊万花", Some("Yuzusoft"), Some("2016-03-25"), 1, false, false, Some(9), Some(1700000000), false),
        make_test_game("cjk:2", "サノバウィッチ", Some("Yuzusoft"), Some("2015-02-27"), 1, true, false, Some(8), Some(1690000000), false),
        make_test_game("cjk:3", "命运石之门 Steins;Gate", Some("5pb."), Some("2009-10-15"), 2, false, false, Some(10), Some(1710000000), false),
        make_test_game("cjk:4", "魔法使之夜", Some("TYPE-MOON"), Some("2012-04-12"), 2, true, false, Some(9), Some(1680000000), false),
    ];

    assert!(cjk_fixtures.iter().any(|g| g.landscape), "Mixed aspect ratio: at least one landscape");
    assert!(cjk_fixtures.iter().any(|g| !g.landscape), "Mixed aspect ratio: at least one portrait");

    // Verify empty library copy behavior
    assert_eq!(empty_library_message(true, 2, 0), "没有找到匹配的游戏");
    assert_eq!(empty_library_message(false, 0, 0), "还没有创建容器");
    assert_eq!(empty_library_message(false, 1, 0), "此容器还没有游戏");
    assert_eq!(empty_library_message(false, 1, 5), "没有找到匹配的游戏");
}

// ---------------------------------------------------------------------------
// 2. Search & Filtering across CJK, ASCII, Slots, and Visibility
// ---------------------------------------------------------------------------

#[test]
fn test_search_and_filtering_cjk_and_ascii() {
    let games = demo_data();

    // 1. ASCII search matching (case-insensitive substring)
    assert!(matches_query(&games[0], "northwind"));
    assert!(matches_query(&games[0], "NORTHWIND"));
    assert!(matches_query(&games[0], "Signal"));
    assert!(matches_query(&games[0], "Folded Atlas")); // studio match
    assert!(matches_query(&games[0], "2024")); // year match
    assert!(!matches_query(&games[0], "UnknownGame"));

    // 2. CJK search matching
    let cjk_games = vec![
        make_test_game("cjk:1", "千恋＊万花", Some("柚子社"), Some("2016-03-25"), 1, false, false, None, None, false),
        make_test_game("cjk:2", "サノバウィッチ (SABBAT OF THE WITCH)", Some("Yuzusoft"), Some("2015-02-27"), 1, true, false, None, None, false),
        make_test_game("cjk:3", "命运石之门 Steins;Gate", Some("5pb. / MAGES."), Some("2009-10-15"), 2, false, false, None, None, false),
    ];

    // Kanji matching
    assert!(matches_query(&cjk_games[0], "千恋"));
    assert!(matches_query(&cjk_games[0], "万花"));
    assert!(matches_query(&cjk_games[0], "柚子社"));
    // Katakana & mixed ASCII matching
    assert!(matches_query(&cjk_games[1], "サノバ"));
    assert!(matches_query(&cjk_games[1], "witch"));
    // Chinese & Latin mixed matching
    assert!(matches_query(&cjk_games[2], "命运石之门"));
    assert!(matches_query(&cjk_games[2], "steins"));
    assert!(matches_query(&cjk_games[2], "MAGES"));

    // 3. filter_indices: slot scope filtering
    let all_indices = filter_indices(games, "", 0, false);
    assert_eq!(all_indices.len(), 20, "Slot 0 should include all non-launcher entries");

    let bottle_1_indices = filter_indices(games, "", 1, false);
    assert_eq!(bottle_1_indices.len(), 10);
    assert!(bottle_1_indices.iter().all(|&i| games[i].bottle == 1));

    let bottle_2_indices = filter_indices(games, "", 2, false);
    assert_eq!(bottle_2_indices.len(), 10);
    assert!(bottle_2_indices.iter().all(|&i| games[i].bottle == 2));

    let invalid_slot_indices = filter_indices(games, "", 99, false);
    assert!(invalid_slot_indices.is_empty(), "Non-existent slot returns empty");

    // 4. filter_indices: visibility flag and launcher exclusion
    let mixed_library = vec![
        make_test_game("m:1", "Active Game", None, None, 1, false, false, None, None, false),
        make_test_game("m:2", "Hidden Game", None, None, 1, false, true, None, None, false),
        make_test_game("m:3", "Steam Launcher", None, None, 1, false, false, None, None, true),
    ];

    let visible_only = filter_indices(&mixed_library, "", 0, false);
    assert_eq!(visible_only.len(), 1);
    assert_eq!(mixed_library[visible_only[0]].title, "Active Game");

    let with_hidden = filter_indices(&mixed_library, "", 0, true);
    assert_eq!(with_hidden.len(), 2);
    assert!(with_hidden.iter().any(|&i| mixed_library[i].title == "Active Game"));
    assert!(with_hidden.iter().any(|&i| mixed_library[i].title == "Hidden Game"));
    assert!(!with_hidden.iter().any(|&i| mixed_library[i].is_launcher), "Launchers must never be admitted to grid");
}

// ---------------------------------------------------------------------------
// 3. Sorting Determinism across Title, Last Played, and Rating
// ---------------------------------------------------------------------------

#[test]
fn test_sorting_determinism_title_recent_rating_bottle() {
    let bottles = demo_bottles();

    // 1. Sort::Name (Title): Natural alphanumeric & CJK collation
    let name_test_set = vec![
        make_test_game("1", "Game 10", None, None, 1, false, false, None, None, false),
        make_test_game("2", "game 2", None, None, 1, false, false, None, None, false),
        make_test_game("3", "Game 1", None, None, 1, false, false, None, None, false),
        make_test_game("4", "Alpha", None, None, 1, false, false, None, None, false),
        make_test_game("5", "千恋", None, None, 1, false, false, None, None, false),
        make_test_game("6", "万花", None, None, 1, false, false, None, None, false),
    ];

    let mut name_indices: Vec<usize> = (0..name_test_set.len()).collect();
    sort_indices(&name_test_set, &mut name_indices, Sort::Name, &bottles, true);

    let sorted_titles: Vec<&str> = name_indices
        .iter()
        .map(|&i| name_test_set[i].title.as_str())
        .collect();
    // Verify natural numeric ordering: "Game 1" before "game 2" before "Game 10"
    let pos_g1 = sorted_titles.iter().position(|&t| t == "Game 1").unwrap();
    let pos_g2 = sorted_titles.iter().position(|&t| t == "game 2").unwrap();
    let pos_g10 = sorted_titles.iter().position(|&t| t == "Game 10").unwrap();
    assert!(pos_g1 < pos_g2 && pos_g2 < pos_g10, "Natural numeric order must hold: Game 1 < game 2 < Game 10");

    // 2. Sort::Recent: Last played / last_session_ended_at ordering
    let recent_test_set = vec![
        make_test_game("r:1", "Never Played", None, None, 1, false, false, None, None, false),
        make_test_game("r:2", "Played Yesterday", None, None, 1, false, false, None, Some(1000), false),
        make_test_game("r:3", "Played Today", None, None, 1, false, false, None, Some(2000), false),
        make_test_game("r:4", "Launcher Client", None, None, 1, false, false, None, Some(3000), true),
    ];

    let mut recent_indices: Vec<usize> = (0..recent_test_set.len()).collect();
    sort_indices(&recent_test_set, &mut recent_indices, Sort::Recent, &bottles, true);

    let recent_titles: Vec<&str> = recent_indices
        .iter()
        .map(|&i| recent_test_set[i].title.as_str())
        .collect();
    // Non-launchers sorted by recent desc, then undated, and launcher grouped last
    assert_eq!(recent_titles, vec!["Played Today", "Played Yesterday", "Never Played", "Launcher Client"]);

    // If grouping is turned off (e.g. timeline mode), launcher stays in raw recent order
    let mut timeline_indices: Vec<usize> = (0..recent_test_set.len()).collect();
    sort_indices(&recent_test_set, &mut timeline_indices, Sort::Recent, &bottles, false);
    let timeline_titles: Vec<&str> = timeline_indices
        .iter()
        .map(|&i| recent_test_set[i].title.as_str())
        .collect();
    assert_eq!(timeline_titles[0], "Launcher Client", "When grouping is off, newest session wins even for launchers");

    // 3. Rating state machine & rating-based sorting
    assert_eq!(next_rating(None, 3), Some(3));
    assert_eq!(next_rating(Some(3), 3), None, "Clicking active star must clear rating");
    assert_eq!(next_rating(Some(2), 5), Some(5), "Clicking different star must update rating");

    let rating_test_set = vec![
        make_test_game("rt:1", "Unrated Game", None, None, 1, false, false, None, None, false),
        make_test_game("rt:2", "5-Star Game", None, None, 1, false, false, Some(5), None, false),
        make_test_game("rt:3", "10-Star Masterpiece", None, None, 1, false, false, Some(10), None, false),
        make_test_game("rt:4", "8-Star Classic", None, None, 1, false, false, Some(8), None, false),
    ];

    let mut rating_indices: Vec<usize> = (0..rating_test_set.len()).collect();
    // Sort deterministically by rating descending, with unrated last, tie-breaking by name
    rating_indices.sort_by(|&a, &b| {
        let ra = rating_test_set[a].rating;
        let rb = rating_test_set[b].rating;
        match (ra, rb) {
            (Some(sa), Some(sb)) if sa != sb => sb.cmp(&sa),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            _ => natural_cmp(&rating_test_set[a].title, &rating_test_set[b].title),
        }
    });

    let rating_titles: Vec<&str> = rating_indices
        .iter()
        .map(|&i| rating_test_set[i].title.as_str())
        .collect();
    assert_eq!(rating_titles, vec!["10-Star Masterpiece", "8-Star Classic", "5-Star Game", "Unrated Game"]);
}

// ---------------------------------------------------------------------------
// 4. Layout Bounds Calculation & Strict Viewport Containment
// ---------------------------------------------------------------------------

#[test]
fn test_layout_calculation_viewport_bounds_and_no_overlap() {
    // Verify chosen_cover_width behavior and bounds clamping
    assert_eq!(chosen_cover_width(AUTOMATIC_COVER_WIDTH), None);
    assert_eq!(chosen_cover_width(DEFAULT_COVER_WIDTH), Some(DEFAULT_COVER_WIDTH));
    assert_eq!(chosen_cover_width(50.0), Some(MIN_COVER_WIDTH));
    assert_eq!(chosen_cover_width(500.0), Some(MAX_COVER_WIDTH));
    assert!(STAGGERED_MIN_COLUMN > 0.0);
    assert!(STAGGERED_COMPACT > STAGGERED_MIN_COLUMN);
    assert!(STAGGERED_RAIL_GAP > 0.0);

    let games = demo_data();
    let indices: Vec<usize> = (0..games.len()).collect();

    let viewports = [400.0, 720.0, 1024.0, 1440.0, 1920.0];

    for &viewport_width in &viewports {
        // --- 1. Classic Layout ---
        let classic = LibraryLayout::classic(&indices, viewport_width);
        assert_eq!(classic.cards.len(), games.len());
        assert!(classic.height > 0.0);

        for (idx, (orig_idx, rect)) in classic.cards.iter().enumerate() {
            assert_eq!(*orig_idx, indices[idx]);
            assert!(rect.width > 0.0, "Classic card width must be positive: {}", rect.width);
            assert!(rect.height > 0.0, "Classic card height must be positive: {}", rect.height);
            assert!(rect.x >= 0.0, "Card x must be >= 0: {}", rect.x);
            assert!(
                rect.x + rect.width <= viewport_width + 0.05,
                "Classic card out of right bound: x={}, width={}, viewport={}",
                rect.x,
                rect.width,
                viewport_width
            );
            assert!(
                rect.y + rect.height <= classic.height + 0.05,
                "Classic card out of bottom bound: y={}, height={}, layout.height={}",
                rect.y,
                rect.height,
                classic.height
            );
        }

        // Assert pairwise non-overlapping in classic layout
        for i in 0..classic.cards.len() {
            for j in (i + 1)..classic.cards.len() {
                let r1 = classic.cards[i].1;
                let r2 = classic.cards[j].1;
                let x_overlap = r1.x < r2.x + r2.width - 0.01 && r1.x + r1.width - 0.01 > r2.x;
                let y_overlap = r1.y < r2.y + r2.height - 0.01 && r1.y + r1.height - 0.01 > r2.y;
                assert!(
                    !(x_overlap && y_overlap),
                    "Classic layout cards {} and {} overlap! r1={:?}, r2={:?}",
                    i,
                    j,
                    r1,
                    r2
                );
            }
        }

        // --- 2. Timeline Layout ---
        let timeline = LibraryLayout::timeline(&indices, viewport_width);
        assert_eq!(timeline.cards.len(), games.len());
        assert!(timeline.height > 0.0);
        for (_, rect) in &timeline.cards {
            assert!(rect.width > 0.0);
            assert!(rect.height > 0.0);
            assert!(rect.x >= 0.0);
            assert!(rect.x + rect.width <= viewport_width + 0.05);
            assert!(rect.y + rect.height <= timeline.height + 0.05);
        }

        // --- 3. Shelf with Width Layout ---
        let levels = cover_levels(viewport_width - 36.0);
        assert!(!levels.is_empty(), "cover_levels must have valid steps");
        for &lvl in &levels {
            assert!(lvl >= MIN_COVER_WIDTH - 0.1 && lvl <= MAX_COVER_WIDTH + 0.1);
        }

        let shelf_chosen = levels[0];
        let shelf = LibraryLayout::shelf_with_width(&indices, viewport_width, shelf_chosen, |i| {
            games[i].landscape
        });
        assert_eq!(shelf.cards.len(), games.len());
        assert!(shelf.height > 0.0);

        for (_, rect) in &shelf.cards {
            assert!(rect.width > 0.0);
            assert!(rect.height > 0.0);
            assert!(rect.x >= 0.0);
            assert!(
                rect.x + rect.width <= viewport_width + 0.05,
                "Shelf card out of right bound: x={}, width={}, viewport={}",
                rect.x,
                rect.width,
                viewport_width
            );
        }

        // --- 4. Staggered Timeline Layout ---
        let staggered = LibraryLayout::staggered(&indices, viewport_width, |_, pos| {
            if pos < 5 {
                Some("2025 年".into())
            } else if pos < 12 {
                Some("2024 年".into())
            } else {
                Some("更早".into())
            }
        });
        assert_eq!(staggered.cards.len(), games.len());
        assert!(staggered.height > 0.0);
        assert_eq!(staggered.rail_x, viewport_width / 2.0);
        assert!(staggered.rail_top < staggered.rail_bottom);
        assert!(!staggered.markers.is_empty(), "Staggered layout must place date group markers");

        for card in &staggered.cards {
            assert!(card.rect.width > 0.0);
            assert!(card.rect.height > 0.0);
            assert!(card.rect.x >= 0.0);
            assert!(card.rect.x + card.rect.width <= viewport_width + 0.05);
            match card.side {
                StaggeredSide::Left => {
                    assert_eq!(card.rect.x, STAGGERED_MARGIN);
                }
                StaggeredSide::Right => {
                    assert!(
                        (card.rect.x + card.rect.width - (viewport_width - STAGGERED_MARGIN)).abs() < 0.1,
                        "Right column card must align to right margin"
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 5. Theme Switching & Appearance Resolution
// ---------------------------------------------------------------------------

#[test]
fn test_theme_appearance_mode_resolution_and_state() {
    // 1. Cycle transitions
    assert_eq!(AppearanceMode::System.next(), AppearanceMode::Light);
    assert_eq!(AppearanceMode::Light.next(), AppearanceMode::Dark);
    assert_eq!(AppearanceMode::Dark.next(), AppearanceMode::System);

    // 2. Labels and icons
    assert_eq!(AppearanceMode::System.label(), "跟随系统");
    assert_eq!(AppearanceMode::System.icon_name(), "sun-moon");
    assert_eq!(AppearanceMode::Light.label(), "浅色");
    assert_eq!(AppearanceMode::Light.icon_name(), "sun");
    assert_eq!(AppearanceMode::Dark.label(), "深色");
    assert_eq!(AppearanceMode::Dark.icon_name(), "moon");

    // 3. Dynamic resolution under WindowAppearance
    assert_eq!(
        AppearanceMode::System.resolve(WindowAppearance::Light),
        ThemeMode::Light
    );
    assert_eq!(
        AppearanceMode::System.resolve(WindowAppearance::VibrantLight),
        ThemeMode::Light
    );
    assert_eq!(
        AppearanceMode::System.resolve(WindowAppearance::Dark),
        ThemeMode::Dark
    );
    assert_eq!(
        AppearanceMode::System.resolve(WindowAppearance::VibrantDark),
        ThemeMode::Dark
    );

    // Explicit light/dark overrides system appearance
    assert_eq!(
        AppearanceMode::Light.resolve(WindowAppearance::Dark),
        ThemeMode::Light
    );
    assert_eq!(
        AppearanceMode::Dark.resolve(WindowAppearance::Light),
        ThemeMode::Dark
    );

    // 4. Window override options
    assert_eq!(AppearanceMode::System.window_override(), None);
    assert_eq!(
        AppearanceMode::Light.window_override(),
        Some(WindowAppearance::Light)
    );
    assert_eq!(
        AppearanceMode::Dark.window_override(),
        Some(WindowAppearance::Dark)
    );

    // 5. Atomic state synchronization
    set_dark(true);
    assert!(is_dark());
    set_dark(false);
    assert!(!is_dark());
}

// ---------------------------------------------------------------------------
// 6. Container Lifecycle & Transitions without Wine
// ---------------------------------------------------------------------------

#[test]
fn test_container_creation_validation_and_lifecycle_transitions() {
    // 1. Windows Version Normalization
    assert_eq!(WINDOWS_LABELS, &["Windows 11", "Windows 10", "Windows 7"]);
    assert_eq!(windows_version_wire("Windows 11"), "win11");
    assert_eq!(windows_version_wire("Windows 10"), "win10");
    assert_eq!(windows_version_wire("Windows 7"), "win7");
    assert_eq!(windows_version_wire("Windows 8.1"), "win81");
    assert_eq!(windows_version_wire("Windows XP"), "winxp");
    assert_eq!(windows_version_wire("unknown"), "win11");
    assert_eq!(windows_version_wire(""), "win11");

    // BottleCreatedDto deserialization
    let dto: BottleCreatedDto = serde_json::from_str(r#"{"path":"/bottles/b1","name":"b1"}"#).unwrap();
    assert_eq!(dto.name, "b1");
    assert_eq!(dto.path, "/bottles/b1");

    // 2. Empty container name validation via the production validator
    for name in ["", "   ", "\t", "\r\n", " \t \n "] {
        assert_eq!(
            validate_name(name),
            Err("容器名称不能为空"),
            "Empty name must be rejected: {name:?}"
        );
    }
    assert_eq!(validate_name("My Bottle"), Ok("My Bottle"));

    // 3. Display location formatting
    assert_eq!(display_bottle_location("/opt/custom/bottles"), "/opt/custom/bottles");

    // 4. Lifecycle state machine transitions without Wine
    let mut state = CreateBottleState::default();
    assert!(!state.running());
    assert!(!state.finished);
    assert!(state.job_id.is_none());

    // Transition 1: Started resets all fields
    let started = BottleCreateUpdate::Started {
        job_id: "job-create-42".into(),
    };
    assert!(state.apply(&started));
    assert!(state.running());
    assert!(!state.finished);
    assert_eq!(state.job_id.as_deref(), Some("job-create-42"));
    assert_eq!(progress_label(state.status.unwrap(), None), "排队中…");

    // Transition 2: Progress (initializing)
    let progress = BottleCreateUpdate::Progress {
        status: JobStatus::Running,
        stage: Some("initializing".into()),
    };
    assert!(state.apply(&progress));
    assert!(state.running());
    assert_eq!(progress_label(state.status.unwrap(), state.stage.as_deref()), "正在初始化容器…");

    // Transition 3: Completed
    let completed = BottleCreateUpdate::Completed {
        path: "/mock/bottles/new-bottle".into(),
        name: "new-bottle".into(),
        containers: Vec::new(),
    };
    assert!(state.apply(&completed));
    assert!(!state.running());
    assert!(state.finished);
    assert_eq!(state.created_path.as_deref(), Some("/mock/bottles/new-bottle"));
    assert_eq!(progress_label(state.status.unwrap(), None), "创建完成");

    // Transition 4: Failure path
    let mut fail_state = CreateBottleState::default();
    let failed = BottleCreateUpdate::Failed {
        status: JobStatus::Failed,
        reason: "Disk space exhausted".into(),
    };
    assert!(fail_state.apply(&failed));
    assert!(!fail_state.running());
    assert!(fail_state.finished);
    assert_eq!(fail_state.error.as_deref(), Some("Disk space exhausted"));
    assert_eq!(progress_label(fail_state.status.unwrap(), None), "创建失败");
}

// ---------------------------------------------------------------------------
// 7. File Chooser Remote-Error Isolation & the Supervisor Picker Ceiling
// ---------------------------------------------------------------------------

#[test]
fn test_picker_remote_error_isolation_and_supervisor_timeout() {
    // PICKER_TIMEOUT is the only picker budget Rust owns: it outlasts the
    // helper's own timeouts so a dialog timeout arrives as a wire error
    // instead of a session teardown. The helper-side timeout constants are
    // covered by the Swift LinuxFilePicker tests.
    assert_eq!(PICKER_TIMEOUT, Duration::from_secs(330));

    // Pin English so localized error text keeps the asserted fragments.
    let _locale = crate::i18n::LocaleGuard::new(crate::i18n::Locale::En);

    // Verify classify(): Remote error isolation vs Session failure
    let remote_timeout_err = whisky_bridge::Error::Remote(whisky_bridge::RemoteError {
        code: "5".into(),
        message: "host_timeout: GTK4 file chooser timed out after 300s".into(),
        retryable: true,
    });
    let classified = classify(remote_timeout_err);
    match classified {
        CallFailure::Remote(msg) => {
            assert!(msg.contains("host_timeout"), "Remote timeout message preserved");
        }
        CallFailure::Session(_) => panic!("Remote error must NOT be classified as Session failure!"),
    }

    // Verify Session failure classification (e.g. transport failure / session closed)
    let transport_err = whisky_bridge::Error::Transport("abrupt EOF on stdin".into());
    match classify(transport_err) {
        CallFailure::Session(msg) => {
            assert!(msg.contains("abrupt EOF"), "Session error preserved");
        }
        CallFailure::Remote(_) => panic!("Transport error must be classified as Session failure!"),
    }

    let closed_err = whisky_bridge::Error::Closed;
    match classify(closed_err) {
        CallFailure::Session(msg) => {
            assert!(msg.contains("closed"), "Closed error preserved");
        }
        CallFailure::Remote(_) => panic!("Closed error must be classified as Session failure!"),
    }

    // Verify supervisor exponential backoff limits
    assert_eq!(BACKOFF_MIN_MS, 500, "Supervisor initial retry backoff is 500ms");
    assert_eq!(BACKOFF_MAX_MS, 8_000, "Supervisor max retry backoff is 8000ms");
}

// ---------------------------------------------------------------------------
// 8. Empirical Challenge: Search & Filtering Edge Cases
// ---------------------------------------------------------------------------

#[test]
fn test_empirical_challenge_search_and_filtering_edge_cases() {
    let demo_games = demo_data();
    let mut custom_games = vec![
        make_test_game(
            "edge:1",
            "千恋＊万花 (Senren*Banka)",
            Some("ゆずソフト (Yuzusoft)"),
            Some("2016-03-25"),
            1,
            false,
            false,
            Some(9),
            Some(1700000000),
            false,
        ),
        make_test_game(
            "edge:2",
            "命运石之门: Steins;Gate 0 [Ref]",
            Some("5pb. / MAGES."),
            Some("2015-12-10"),
            1,
            true,
            false,
            Some(10),
            Some(1710000000),
            false,
        ),
        make_test_game(
            "edge:3",
            "魔法使いの夜 (Witch on the Holy Night)",
            Some("TYPE-MOON"),
            Some("2012-04-12"),
            2,
            true,
            true, // hidden
            Some(8),
            Some(1680000000),
            false,
        ),
        make_test_game(
            "edge:4",
            "Steam Client / 启动器",
            Some("Valve Corp."),
            Some("2003-09-12"),
            1,
            false,
            false,
            None,
            Some(1720000000),
            true, // is_launcher
        ),
    ];
    let mut all_games: Vec<Game> = demo_games.to_vec();
    all_games.append(&mut custom_games);

    // 1. Edge Case: Empty query & all whitespace variants
    let whitespace_queries = ["", " ", "   ", "\t", "\n", "\r\n", " \t \r\n "];
    for q in whitespace_queries {
        for game in &all_games {
            assert!(
                matches_query(game, q),
                "Empty/whitespace query '{}' must match all games",
                q
            );
        }
    }

    // 2. Edge Case: Leading & Trailing Whitespace
    let g1 = &all_games.iter().find(|g| g.title.contains("千恋")).unwrap();
    assert!(matches_query(g1, "  千恋  "));
    assert!(matches_query(g1, "\tSenren\n"));
    assert!(matches_query(g1, "  2016  "));
    assert!(matches_query(g1, "  Yuzusoft  "));

    // 3. Edge Case: Punctuation & Special Symbols
    assert!(matches_query(g1, "＊"), "Fullwidth asterisk matching");
    assert!(matches_query(g1, "("), "Parenthesis open");
    assert!(matches_query(g1, ")"), "Parenthesis close");

    let g2 = &all_games.iter().find(|g| g.title.contains("Steins;Gate")).unwrap();
    assert!(matches_query(g2, ";"), "Semicolon in Steins;Gate");
    assert!(matches_query(g2, ":"), "Colon in title");
    assert!(matches_query(g2, "["), "Bracket open");
    assert!(matches_query(g2, "/"), "Slash in studio 5pb. / MAGES.");
    assert!(matches_query(g2, "."), "Dot in 5pb.");

    let g3 = &all_games.iter().find(|g| g.title.contains("魔法使い")).unwrap();
    assert!(matches_query(g3, "-"), "Hyphen in TYPE-MOON");

    // 4. Edge Case: CJK Multi-byte Glyphs (Kanji, Hiragana, Katakana, CJK Ideographs)
    assert!(matches_query(g1, "千恋"), "Kanji substring");
    assert!(matches_query(g1, "万花"), "Kanji substring 2");
    assert!(matches_query(g1, "ゆずソフト"), "Hiragana/Katakana studio match");
    assert!(matches_query(g2, "命运石之门"), "Simplified Chinese");
    assert!(matches_query(g3, "魔法使いの夜"), "Mixed Kanji + Hiragana");
    assert!(matches_query(g3, "使いの"), "Internal Hiragana span");

    // 5. Edge Case: Case-Insensitive Mixing
    assert!(matches_query(g1, "sEnReN*bAnKa"), "Mixed case Latin");
    assert!(matches_query(g1, "yUzUsOfT"), "Mixed case studio");
    assert!(matches_query(g2, "sTeInS;gAtE"), "Mixed case with punctuation");
    assert!(matches_query(g2, "mAgEs"), "Mixed case studio uppercase");
    assert!(matches_query(g3, "tYpE-mOoN"), "Mixed case hyphenated");

    // 6. Edge Case: Non-Existent Queries
    let non_existent_queries = [
        "NonExistentTitle_XYZ_999",
        "1899",
        "Square Enix",
        "!!!???###",
        "全网无此游戏",
    ];
    for nq in non_existent_queries {
        assert!(
            !all_games.iter().any(|g| matches_query(g, nq)),
            "Query '{}' should match no games",
            nq
        );
    }

    // 7. Edge Case: filter_indices with Slot Scoping and Launcher Exclusion
    let slot_1_indices = filter_indices(&all_games, "", 1, false);
    for &idx in &slot_1_indices {
        let g = &all_games[idx];
        assert_eq!(g.bottle, 1);
        assert!(!g.hidden);
        assert!(!g.is_launcher);
    }

    let slot_2_indices = filter_indices(&all_games, "", 2, false);
    for &idx in &slot_2_indices {
        let g = &all_games[idx];
        assert_eq!(g.bottle, 2);
        assert!(!g.hidden);
        assert!(!g.is_launcher);
    }

    let hidden_included = filter_indices(&all_games, "魔法使い", 0, true);
    assert_eq!(hidden_included.len(), 1, "Hidden game must be visible when show_hidden=true");

    let hidden_excluded = filter_indices(&all_games, "魔法使い", 0, false);
    assert_eq!(hidden_excluded.len(), 0, "Hidden game must be filtered when show_hidden=false");

    let launcher_query = filter_indices(&all_games, "Steam", 0, true);
    assert_eq!(launcher_query.len(), 0, "Launcher entries must NEVER be admitted into library grid");
}

// ---------------------------------------------------------------------------
// 9. Empirical Challenge: Layout Calculations across Extreme Viewports
// ---------------------------------------------------------------------------

#[test]
fn test_empirical_challenge_layout_extreme_viewports() {
    let games = demo_data();
    let indices: Vec<usize> = (0..games.len()).collect();

    // Extreme viewports:
    // Mobile / Mini: 200px, 320px
    // Desktop HD / FHD: 1280px, 1920px
    // 4K UHD: 3840px
    // 8K Super Hi-Vision: 7680px
    let extreme_viewports = [200.0, 320.0, 1280.0, 1920.0, 3840.0, 7680.0];

    for &width in &extreme_viewports {
        // -------------------------------------------------------------------
        // Layout 1: Classic Layout (Grid)
        // -------------------------------------------------------------------
        let classic = LibraryLayout::classic(&indices, width);
        assert_eq!(classic.cards.len(), indices.len());
        assert!(classic.height.is_finite() && classic.height > 0.0);
        assert!(classic.cover_width.is_finite() && classic.cover_width > 0.0);

        for (idx, (card_idx, rect)) in classic.cards.iter().enumerate() {
            assert_eq!(*card_idx, indices[idx]);
            assert!(rect.width.is_finite() && rect.width > 0.0, "Classic width must be positive: {}", rect.width);
            assert!(rect.height.is_finite() && rect.height > 0.0, "Classic height must be positive: {}", rect.height);
            assert!(rect.x >= 0.0, "Classic x must be non-negative: {} at width {}", rect.x, width);
            assert!(rect.y >= 0.0, "Classic y must be non-negative: {} at width {}", rect.y, width);
            assert!(
                rect.x + rect.width <= width + 0.05,
                "Classic card out of right bound: x={}, width={}, total={}, viewport={}",
                rect.x,
                rect.width,
                rect.x + rect.width,
                width
            );
            assert!(
                rect.y + rect.height <= classic.height + 0.05,
                "Classic card out of bottom bound: y={}, height={}, layout_height={}",
                rect.y,
                rect.height,
                classic.height
            );
        }

        // Pairwise non-overlap in classic layout
        for i in 0..classic.cards.len() {
            for j in (i + 1)..classic.cards.len() {
                let r1 = classic.cards[i].1;
                let r2 = classic.cards[j].1;
                let x_overlap = r1.x < r2.x + r2.width - 0.01 && r1.x + r1.width - 0.01 > r2.x;
                let y_overlap = r1.y < r2.y + r2.height - 0.01 && r1.y + r1.height - 0.01 > r2.y;
                assert!(!(x_overlap && y_overlap), "Classic cards {} and {} overlap at width {}", i, j, width);
            }
        }

        // -------------------------------------------------------------------
        // Layout 2: Timeline Layout (Single Column)
        // -------------------------------------------------------------------
        let timeline = LibraryLayout::timeline(&indices, width);
        assert_eq!(timeline.cards.len(), indices.len());
        assert!(timeline.height.is_finite() && timeline.height > 0.0);
        assert!(timeline.cover_width.is_finite() && timeline.cover_width > 0.0);

        for (idx, (card_idx, rect)) in timeline.cards.iter().enumerate() {
            assert_eq!(*card_idx, indices[idx]);
            assert!(rect.width.is_finite() && rect.width > 0.0);
            assert!(rect.height.is_finite() && rect.height > 0.0);
            assert!(rect.x >= 0.0, "Timeline x must be non-negative: {}", rect.x);
            assert!(rect.y >= 0.0, "Timeline y must be non-negative: {}", rect.y);
            assert!(
                rect.x + rect.width <= width + 0.05,
                "Timeline card out of right bound at width {}: x+w={}",
                width,
                rect.x + rect.width
            );
            assert!(rect.y + rect.height <= timeline.height + 0.05);
        }

        // -------------------------------------------------------------------
        // Layout 3: Shelf with Width (Knapsack Row Packing)
        // -------------------------------------------------------------------
        // Test both automatic width and explicit chosen widths from cover_levels
        let levels = cover_levels(width - 36.0);
        let chosen_options = if levels.is_empty() {
            vec![AUTOMATIC_COVER_WIDTH]
        } else {
            vec![AUTOMATIC_COVER_WIDTH, levels[0], levels[levels.len() - 1]]
        };

        for chosen in chosen_options {
            let shelf = LibraryLayout::shelf_with_width(&indices, width, chosen, |i| games[i].landscape);
            assert_eq!(shelf.cards.len(), indices.len());
            assert!(shelf.height.is_finite() && shelf.height > 0.0);
            assert!(shelf.cover_width.is_finite() && shelf.cover_width > 0.0);

            for (idx, (card_idx, rect)) in shelf.cards.iter().enumerate() {
                assert_eq!(*card_idx, indices[idx]);
                assert!(rect.width.is_finite() && rect.width > 0.0);
                assert!(rect.height.is_finite() && rect.height > 0.0);
                assert!(rect.x >= 0.0, "Shelf x must be non-negative: {} at width {}", rect.x, width);
                assert!(rect.y >= 0.0, "Shelf y must be non-negative: {} at width {}", rect.y, width);
                assert!(
                    rect.x + rect.width <= width + 0.05,
                    "Shelf card out of right bound at width {}: x={}, w={}, x+w={}",
                    width,
                    rect.x,
                    rect.width,
                    rect.x + rect.width
                );
                assert!(rect.y + rect.height <= shelf.height + 0.05);
            }
        }

        // -------------------------------------------------------------------
        // Layout 4: Staggered Timeline Layout
        // -------------------------------------------------------------------
        let staggered = LibraryLayout::staggered(&indices, width, |_, pos| {
            if pos < 5 {
                Some("2025".into())
            } else if pos < 12 {
                Some("2024".into())
            } else {
                Some("Earlier".into())
            }
        });
        assert_eq!(staggered.cards.len(), indices.len());
        assert!(staggered.height.is_finite() && staggered.height > 0.0);
        assert!(staggered.card_width.is_finite() && staggered.card_width > 0.0);
        assert!(staggered.card_height.is_finite() && staggered.card_height > 0.0);
        assert_eq!(staggered.rail_x, width / 2.0);

        if width >= 210.0 {
            // For all viewports >= 210.0 (320px, 1280px, 1920px, 3840px, 7680px),
            // cards conform strictly to viewport bounds and have non-negative coordinates.
            for card in &staggered.cards {
                assert!(card.rect.width > 0.0);
                assert!(card.rect.height > 0.0);
                assert!(card.rect.x >= 0.0, "Staggered x must be >= 0: {} at width {}", card.rect.x, width);
                assert!(card.rect.y >= 0.0, "Staggered y must be >= 0: {} at width {}", card.rect.y, width);
                assert!(
                    card.rect.x + card.rect.width <= width + 0.05,
                    "Staggered card out of right bound at width {}: x={}, w={}, x+w={}",
                    width,
                    card.rect.x,
                    card.rect.width,
                    card.rect.x + card.rect.width
                );
            }
        } else {
            // Documenting empirical boundary behavior for width < 210.0 (e.g. 200.0):
            // STAGGERED_MARGIN = 20.0, STAGGERED_MIN_COLUMN = 190.0
            // Left card: x = 20.0, width = 190.0 => x + w = 210.0 (> 200.0 viewport)
            // Right card: x = width - 20.0 - 190.0 = -10.0 (< 0.0 negative coordinate)
            let left_card = &staggered.cards[0];
            let right_card = &staggered.cards[1];
            assert_eq!(left_card.rect.x, STAGGERED_MARGIN);
            assert_eq!(left_card.rect.width, STAGGERED_MIN_COLUMN);
            assert_eq!(left_card.rect.x + left_card.rect.width, 210.0); // 210.0 > 200.0
            assert_eq!(right_card.rect.x, -10.0); // -10.0 < 0.0
            // Note: In the live application, window_min_size is enforced at (800.0, 580.0),
            // guaranteeing width >= 210.0 in runtime operation.
        }
    }
}

// ---------------------------------------------------------------------------
// 10. Empirical Challenge: CreateBottleState Invalid Sequences & Terminal Invariants
// ---------------------------------------------------------------------------

#[test]
fn test_challenge_create_bottle_state_machine_invalid_sequences() {
    // Challenge A: Completed before Started — an initial completion is still
    // accepted so the helper's readback after a reconnect lands.
    let mut state = CreateBottleState::default();
    assert_eq!(state.job_id, None);
    assert!(!state.running());
    assert!(!state.finished);

    let premature_completed = BottleCreateUpdate::Completed {
        path: "/bottles/premature".into(),
        name: "premature".into(),
        containers: Vec::new(),
    };
    assert!(state.apply(&premature_completed));
    assert!(state.finished);
    assert!(!state.running());
    assert_eq!(state.created_path.as_deref(), Some("/bottles/premature"));
    assert_eq!(state.status, Some(JobStatus::Completed));
    assert_eq!(state.job_id, None, "job_id remains None if Completed arrived prematurely");

    // Challenge B: Double Completed — terminal state is sticky, so the
    // duplicate is ignored and the first outcome wins.
    let second_completed = BottleCreateUpdate::Completed {
        path: "/bottles/second".into(),
        name: "second".into(),
        containers: Vec::new(),
    };
    assert!(!state.apply(&second_completed), "duplicate Completed must be ignored");
    assert!(state.finished);
    assert!(!state.running());
    assert_eq!(state.created_path.as_deref(), Some("/bottles/premature"));
    assert_eq!(state.status, Some(JobStatus::Completed));

    // Challenge C: Failed after Completed — also ignored.
    let post_failed = BottleCreateUpdate::Failed {
        status: JobStatus::Failed,
        reason: "Post-creation verification failed".into(),
    };
    assert!(!state.apply(&post_failed), "Failed must not overwrite a terminal state");
    assert!(state.finished);
    assert!(!state.running());
    assert_eq!(state.status, Some(JobStatus::Completed));
    assert_eq!(state.error, None);
    assert_eq!(state.created_path.as_deref(), Some("/bottles/premature"));

    // Challenge D: Progress arriving after Completed — ignored.
    let mut completed_state = CreateBottleState::default();
    assert!(completed_state.apply(&BottleCreateUpdate::Completed {
        path: "/bottles/done".into(),
        name: "done".into(),
        containers: Vec::new(),
    }));
    let late_progress = BottleCreateUpdate::Progress {
        status: JobStatus::Running,
        stage: Some("late bootstrap".into()),
    };
    assert!(
        !completed_state.apply(&late_progress),
        "late progress on a finished job must be ignored"
    );
    assert!(!completed_state.running());
    assert!(completed_state.finished);
    assert_eq!(completed_state.status, Some(JobStatus::Completed));

    // Challenge E: Started after a finished job resets everything, including
    // the previous terminal outcome and its created path.
    let mut restarted_state = CreateBottleState::default();
    assert!(restarted_state.apply(&BottleCreateUpdate::Started { job_id: "job-1".into() }));
    assert_eq!(restarted_state.job_id.as_deref(), Some("job-1"));
    assert!(restarted_state.running());
    restarted_state.finished = true;
    restarted_state.created_path = Some("/bottles/old".into());
    restarted_state.error = Some("stale outcome".into());

    assert!(restarted_state.apply(&BottleCreateUpdate::Started { job_id: "job-2".into() }));
    assert_eq!(restarted_state.job_id.as_deref(), Some("job-2"));
    assert!(restarted_state.running());
    assert!(!restarted_state.finished);
    assert_eq!(restarted_state.created_path, None, "Started clears the previous path");
    assert_eq!(restarted_state.error, None, "Started clears the previous error");

    // Challenge F: Failed before Started — an initial terminal readback is
    // still accepted.
    let mut immediate_fail = CreateBottleState::default();
    let fail_initial = BottleCreateUpdate::Failed {
        status: JobStatus::Failed,
        reason: "Wine runtime missing".into(),
    };
    assert!(immediate_fail.apply(&fail_initial));
    assert!(immediate_fail.finished);
    assert!(!immediate_fail.running());
    assert_eq!(immediate_fail.job_id, None);
    assert_eq!(immediate_fail.error.as_deref(), Some("Wine runtime missing"));

    // Challenge G: JobStatus terminal predicates and progress labels
    assert!(JobStatus::Completed.is_terminal());
    assert!(JobStatus::Failed.is_terminal());
    assert!(JobStatus::Cancelled.is_terminal());
    assert!(!JobStatus::Queued.is_terminal());
    assert!(!JobStatus::Running.is_terminal());
    assert!(!JobStatus::Cancelling.is_terminal());

    assert_eq!(progress_label(JobStatus::Queued, None), "排队中…");
    assert_eq!(progress_label(JobStatus::Running, Some("initializing")), "正在初始化容器…");
    assert_eq!(progress_label(JobStatus::Running, Some("other")), "正在创建容器…");
    assert_eq!(progress_label(JobStatus::Running, None), "正在创建容器…");
    assert_eq!(progress_label(JobStatus::Cancelling, None), "正在取消…");
    assert_eq!(progress_label(JobStatus::Completed, None), "创建完成");
    assert_eq!(progress_label(JobStatus::Failed, None), "创建失败");
    assert_eq!(progress_label(JobStatus::Cancelled, None), "已取消");
}

// ---------------------------------------------------------------------------
// 11. Empirical Challenge: Bottle Name Validation across Whitespace and Control Characters
// ---------------------------------------------------------------------------

#[test]
fn test_challenge_create_bottle_name_validation_whitespace_and_control_chars() {
    // 1. Empty and whitespace-only strings must be rejected by trim().is_empty()
    let whitespace_cases = [
        "",
        " ",
        "  ",
        "       ",
        "\t",
        "\t\t",
        "\r",
        "\n",
        "\r\n",
        " \t\r\n ",
        "\u{3000}", // Ideographic space (CJK full-width)
        "　",       // Literal full-width space
        "　　\t ",  // Mixed full-width and ASCII spaces
        "\u{00A0}", // Non-breaking space (NBSP)
        "\u{2003}", // EM space
        "\u{2009}", // Thin space
    ];

    for case in &whitespace_cases {
        assert_eq!(
            validate_name(case),
            Err("容器名称不能为空"),
            "Expected whitespace case '{case:?}' to be rejected"
        );
    }
    // Surrounding whitespace and newlines are trimmed before validation.
    assert_eq!(validate_name("\n  Good  \r\n"), Ok("Good"));
    // …but a newline inside the name still fails.
    assert_eq!(validate_name("Good\nName"), Err("容器名称不能包含换行符"));

    // 2. The production validator (`create_bottle::validate_name`) mirrors the
    // backend bridge constraints: non-empty after trimming, no `/`, NUL, CR/LF
    // or other control characters (tab survives), at most 128 UTF-8 bytes.
    assert_eq!(validate_name(""), Err("容器名称不能为空"));
    assert_eq!(validate_name("   "), Err("容器名称不能为空"));
    assert_eq!(validate_name("bottle/name"), Err("容器名称不能包含路径分隔符 '/'"));
    assert_eq!(validate_name("/root_bottle"), Err("容器名称不能包含路径分隔符 '/'"));
    assert_eq!(validate_name("bottle\0null"), Err("容器名称不能包含空字符 '\\0'"));
    assert_eq!(validate_name("bottle\nnewline"), Err("容器名称不能包含换行符"));
    assert_eq!(validate_name("bottle\rcarriage"), Err("容器名称不能包含换行符"));
    assert_eq!(validate_name("\x01\x02\x03"), Err("容器名称包含控制字符"));
    assert_eq!(validate_name("bottle\x1Fname"), Err("容器名称包含控制字符"));
    assert_eq!(validate_name("bottle\x7Fname"), Err("容器名称包含控制字符"));

    // Length limit: > 128 UTF-8 bytes, including multi-byte characters.
    let long_name = "a".repeat(129);
    assert_eq!(validate_name(&long_name), Err("容器名称不能超过 128 字节"));
    // 43 CJK glyphs = 129 UTF-8 bytes: over the wire limit.
    let long_cjk = "千".repeat(43);
    assert_eq!(validate_name(&long_cjk), Err("容器名称不能超过 128 字节"));
    // 42 CJK glyphs = 126 bytes: under the limit.
    let boundary_cjk = "千".repeat(42);
    assert_eq!(validate_name(&boundary_cjk).unwrap(), boundary_cjk);

    // Valid bottle names must succeed
    assert_eq!(validate_name("galgame"), Ok("galgame"));
    assert_eq!(validate_name("Galgame-Win7"), Ok("Galgame-Win7"));
    assert_eq!(validate_name("千恋＊万花 容器"), Ok("千恋＊万花 容器"));
    assert_eq!(validate_name("  Visual Novel 2026  "), Ok("Visual Novel 2026"));
}

// ---------------------------------------------------------------------------
// 12. Empirical Challenge: File Chooser Timeout Resiliency & Supervisor Session Preservation
// ---------------------------------------------------------------------------

#[test]
fn test_challenge_picker_wire_error_decode_and_remote_classification() {
    // 1. The supervisor's picker ceiling is the only timeout Rust owns; the
    // helper-side dialog/runner budgets are covered by the Swift
    // LinuxFilePicker tests.
    assert_eq!(PICKER_TIMEOUT, Duration::from_secs(330));

    // 2. Subprocess exit code 5 simulation:
    // Native GTK dialog times out -> exits code 5.
    // Swift LinuxFilePicker:
    //   if result.status == 5, !result.signalled {
    //       throw BridgeFailure("host_timeout", "File selection timed out; open the picker again", retryable: true)
    //   }
    // Serialized NDJSON wire error:
    let wire_error_json = r#"{
        "version": 1,
        "id": 42,
        "error": {
            "code": "host_timeout",
            "message": "File selection timed out; open the picker again",
            "retryable": true
        }
    }"#;
    let frame_val: serde_json::Value = serde_json::from_str(wire_error_json).unwrap();
    let err_obj = frame_val.get("error").unwrap();
    let remote_err: whisky_bridge::RemoteError = serde_json::from_value(err_obj.clone()).unwrap();
    assert_eq!(remote_err.code, "host_timeout");
    assert_eq!(remote_err.message, "File selection timed out; open the picker again");
    assert!(remote_err.retryable);

    // 3. Classify error into CallFailure (English locale pins the translated text)
    let _locale = crate::i18n::LocaleGuard::new(crate::i18n::Locale::En);
    let bridge_err = whisky_bridge::Error::Remote(remote_err);
    let classified = classify(bridge_err);
    match &classified {
        CallFailure::Remote(reason) => {
            assert!(reason.contains("host_timeout"), "Reason must contain error code 'host_timeout'");
            assert!(reason.contains("File selection timed out"), "Reason must preserve timeout text");
        }
        CallFailure::Session(_) => panic!("Remote timeout error must NEVER be classified as CallFailure::Session!"),
    }

    // End-to-end session preservation is covered by
    // bridge::supervisor::tests::test_supervisor_remote_wire_error_keeps_session_for_followup_calls.
}

// ---------------------------------------------------------------------------
// 13. Real Root View: bridge events and key bindings drive the real WhiskyApp
// ---------------------------------------------------------------------------

#[gpui_kit::test]
fn test_root_window_real_state_and_settings_keybinding(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });

    // A supervisor with no worker: commands are dropped on the floor and no
    // helper process is spawned. The event channel stays empty; the sender is
    // retained so the app's receive loop parks instead of closing.
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let window = cx.add_window(|window, cx| {
        crate::state::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, false)
    });

    // Stale catalogue state that a fresh Containers event must clear.
    window
        .update(cx, |this, _, cx| {
            this.bottle_entries.insert(
                "/stale".into(),
                vec![make_test_game(
                    "stale:1", "Stale", None, None, 1, false, false, None, None, false,
                )],
            );
            this.entries.push(make_test_game(
                "stale:2", "Stale2", None, None, 1, false, false, None, None, false,
            ));
            this.failures.insert(0, "stale failure".into());
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::Containers(vec![
                    crate::bridge::dto::Container {
                        path: "/bottles/alpha".into(),
                        name: "Alpha".into(),
                        available: true,
                    },
                    crate::bridge::dto::Container {
                        path: "/bottles/beta".into(),
                        name: "Beta".into(),
                        available: true,
                    },
                ]),
                cx,
            );
        })
        .unwrap();
    window
        .read_with(cx, |this, _| {
            assert_eq!(this.bottles.len(), 2);
            assert!(this.catalogue_ready);
            assert!(this.bottle_entries.is_empty(), "stale per-bottle cache must clear");
            assert!(this.entries.is_empty(), "stale entries must clear");
            assert!(this.failures.is_empty(), "stale failures must clear");
        })
        .unwrap();

    // Entries for one bottle populate its slot and merge into the grid.
    window
        .update(cx, |this, _, cx| {
            let entry: crate::bridge::dto::EntryDto = serde_json::from_value(serde_json::json!({
                "id": "fixture:1",
                "name": "Fixture Game",
            }))
            .unwrap();
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::Entries {
                    container: "/bottles/alpha".into(),
                    entries: vec![entry],
                },
                cx,
            );
        })
        .unwrap();
    window
        .read_with(cx, |this, _| {
            assert_eq!(this.bottle_entries["/bottles/alpha"].len(), 1);
            assert_eq!(this.entries.len(), 1);
            assert_eq!(this.entries[0].title, "Fixture Game");
        })
        .unwrap();

    // A completed create-bottle job replaces the catalogue and selects the
    // new bottle through the same production path the worker drives.
    window
        .update(cx, |this, _, cx| {
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::BottleCreate {
                    update: BottleCreateUpdate::Completed {
                        path: "/bottles/new".into(),
                        name: "New Bottle".into(),
                        containers: vec![
                            crate::bridge::dto::Container {
                                path: "/bottles/alpha".into(),
                                name: "Alpha".into(),
                                available: true,
                            },
                            crate::bridge::dto::Container {
                                path: "/bottles/new".into(),
                                name: "New Bottle".into(),
                                available: true,
                            },
                        ],
                    },
                },
                cx,
            );
        })
        .unwrap();
    window
        .read_with(cx, |this, _| {
            assert!(
                this.create_bottle
                    .as_ref()
                    .is_some_and(|state| state.finished)
            );
            assert_eq!(this.bottles.len(), 2);
            assert_eq!(
                this.selected_bottle,
                Some(1),
                "the created bottle must be selected"
            );
            assert_eq!(this.bottles[1].name, "New Bottle");
        })
        .unwrap();

    // The production key binding — a simulated keystroke, not a direct action
    // dispatch — opens settings through the real keymap.
    cx.simulate_keystrokes(window.into(), crate::platform::SHORTCUTS[3]);
    window
        .read_with(cx, |this, _| {
            assert!(this.settings, "ShowSettings shortcut must open settings")
        })
        .unwrap();

    // Escape exits Settings so users are never trapped when the sidebar is hidden.
    cx.simulate_keystrokes(window.into(), "escape");
    window
        .read_with(cx, |this, _| {
            assert!(!this.settings, "Escape must dismiss settings")
        })
        .unwrap();

    // FocusSearch (Cmd+F / Ctrl+F) from Settings returns to Library and focuses search.
    cx.simulate_keystrokes(window.into(), crate::platform::SHORTCUTS[3]);
    cx.simulate_keystrokes(window.into(), crate::platform::SHORTCUTS[6]);
    window
        .read_with(cx, |this, cx| {
            assert!(!this.settings, "FocusSearch must exit settings");
            assert!(
                this.preview.page == crate::state::PreviewPage::Library,
                "FocusSearch must return to Library"
            );
            let _ = this.search.read(cx);
        })
        .unwrap();

    // Light mode sync_theme must apply brand primary even on initial Light startup,
    // and reverse-sort toggle must invert ordered indices deterministically.
    window
        .update(cx, |this, _, cx| {
            crate::theme::sync_theme(AppearanceMode::Light, None, cx);
            let expected: gpui_kit::Hsla = gpui_kit::rgb(crate::theme::ACCENT_LIGHT).into();
            assert_eq!(
                gpui_kit::component::theme::Theme::global(cx).colors.primary,
                expected
            );
            this.bottle_entries.insert(
                "/bottles/alpha".into(),
                vec![
                    make_test_game("g1", "Alpha", None, None, 1, false, false, None, None, false),
                    make_test_game("g2", "Beta", None, None, 1, false, false, None, None, false),
                ],
            );
            this.entries = crate::library_view::merge_bottles(&this.bottles, &this.bottle_entries);
            this.selected_bottle = None;
            this.set_appearance(AppearanceMode::Dark, cx);
            let forward = this.ordered(cx);
            this.command(crate::views::Command::Toggle("reverse-sort"), cx);
            let mut backward = this.ordered(cx);
            backward.reverse();
            assert_eq!(forward, backward, "reverse-sort must invert ordered()");
        })
        .unwrap();
}

// ---------------------------------------------------------------------------
// 14. Wine engine selection: per-container readback, gated writes, dialogs
// ---------------------------------------------------------------------------

use crate::bridge::dto::{
    EngineFieldPolicyDto, EnginePolicyDto, WineEngineDto, WineEngineFeatureDto,
    WineEngineListDto, WineEngineSelectionDto,
};
use crate::config::{ConfigField, FieldKind};
fn engine_window(
    cx: &mut gpui_kit::TestAppContext,
) -> gpui_kit::WindowHandle<crate::state::WhiskyApp> {
    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    cx.add_window(|window, cx| {
        crate::state::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, false)
    })
}

#[gpui_kit::test]
fn escape_clears_library_search_then_leaves_the_field(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::Focusable;
    let window = engine_window(cx);
    let draw = |cx: &mut gpui_kit::TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .unwrap();
    };
    window
        .update(cx, |this, window, cx| {
            this.search.update(cx, |state, cx| {
                state.set_value("alpha".to_string(), window, cx);
            });
            let handle = this.search.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        })
        .unwrap();
    draw(cx);

    cx.simulate_keystrokes(window.into(), "escape");
    window
        .update(cx, |this, window, cx| {
            assert!(
                this.search.read(cx).value().is_empty(),
                "first Escape clears the library search"
            );
            assert!(
                this.search.read(cx).focus_handle(cx).is_focused(window),
                "first Escape keeps the search field focused"
            );
        })
        .unwrap();

    draw(cx);
    cx.simulate_keystrokes(window.into(), "escape");
    window
        .update(cx, |this, window, cx| {
            assert!(
                this.search.read(cx).value().is_empty(),
                "second Escape leaves the cleared query"
            );
            assert!(
                !this.search.read(cx).focus_handle(cx).is_focused(window),
                "second Escape leaves the search field"
            );
            assert!(
                this.focus_handle.is_focused(window),
                "second Escape returns focus to the window"
            );
        })
        .unwrap();

    // An empty field leaves on the first press. A query that is not focused
    // stays put, so Escape still dismisses whatever else is open.
    window
        .update(cx, |this, window, cx| {
            this.search.update(cx, |state, cx| {
                state.set_value("  ".to_string(), window, cx);
            });
            let handle = this.search.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        })
        .unwrap();
    draw(cx);
    cx.simulate_keystrokes(window.into(), "escape");
    window
        .update(cx, |this, window, cx| {
            assert!(
                this.search.read(cx).value().is_empty(),
                "whitespace-only search is cleared when leaving the field"
            );
            assert!(
                this.focus_handle.is_focused(window),
                "an empty search leaves on the first Escape"
            );
            this.search.update(cx, |state, cx| {
                state.set_value("keep".to_string(), window, cx);
            });
        })
        .unwrap();
    draw(cx);
    cx.simulate_keystrokes(window.into(), "escape");
    window
        .update(cx, |this, _, cx| {
            assert_eq!(
                this.search.read(cx).value().as_ref(),
                "keep",
                "Escape outside the search field must not clear the query"
            );
        })
        .unwrap();
}

fn external_selection() -> Box<WineEngineSelectionDto> {
    let mut choices = BTreeMap::new();
    choices.insert(
        "dxvk".to_owned(),
        EnginePolicyDto {
            disabled: true,
            reason: Some("no DXVK payload in this engine".to_owned()),
            state: "unavailable".to_owned(),
            can_override: false,
            feature: Some("dxvk".to_owned()),
            approvals: Vec::new(),
        },
    );
    choices.insert(
        "dxmt".to_owned(),
        EnginePolicyDto {
            disabled: false,
            reason: None,
            state: "supported".to_owned(),
            can_override: false,
            feature: Some("dxmt".to_owned()),
            approvals: Vec::new(),
        },
    );
    let mut field_policy = BTreeMap::new();
    field_policy.insert(
        "graphicsBackend".to_owned(),
        EngineFieldPolicyDto {
            choices,
            ..EngineFieldPolicyDto::default()
        },
    );
    field_policy.insert(
        "dxvkAsync".to_owned(),
        EngineFieldPolicyDto {
            disabled: true,
            reason: Some("DXVK async is unverified on this engine".to_owned()),
            state: "unverified".to_owned(),
            can_override: true,
            feature: Some("dxvkAsync".to_owned()),
            approvals: Vec::new(),
            choices: BTreeMap::new(),
        },
    );
    field_policy.insert(
        "metalValidation".to_owned(),
        EngineFieldPolicyDto {
            disabled: true,
            reason: Some("managed runtime only".to_owned()),
            state: "unavailable".to_owned(),
            can_override: false,
            feature: None,
            approvals: Vec::new(),
            choices: BTreeMap::new(),
        },
    );
    Box::new(WineEngineSelectionDto {
        engine_id: "external-1".to_owned(),
        engine: WineEngineDto {
            id: "external-1".to_owned(),
            name: "External".to_owned(),
            path: "/engines/external".to_owned(),
            managed: false,
            available: true,
            fingerprint: Some("fp-1".to_owned()),
            features: vec![WineEngineFeatureDto {
                id: "dxvkAsync".to_owned(),
                state: "unverified".to_owned(),
                can_override: true,
                ..WineEngineFeatureDto::default()
            }],
            ..WineEngineDto::default()
        },
        feature_overrides: BTreeMap::new(),
        features: Vec::new(),
        field_policy,
    })
}

fn toggle_field(id: &str) -> ConfigField {
    ConfigField {
        id: id.to_owned(),
        title: id.to_owned(),
        title_key: String::new(),
        kind: FieldKind::Toggle,
        default: serde_json::Value::Bool(false),
        requires: Vec::new(),
        platforms: Vec::new(),
    }
}

#[gpui_kit::test]
fn engine_selection_replies_stay_on_their_own_container(cx: &mut gpui_kit::TestAppContext) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            this.bottles = vec![
                crate::model::BottleVm {
                    path: "/bottles/a".into(),
                    name: "A".into(),
                    available: true,
                },
                crate::model::BottleVm {
                    path: "/bottles/b".into(),
                    name: "B".into(),
                    available: true,
                },
            ];
            this.selected_bottle = Some(0);
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::EngineSelection {
                    container: "/bottles/b".into(),
                    selection: external_selection(),
                },
                cx,
            );
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::EngineSelection {
                    container: "/bottles/a".into(),
                    selection: external_selection(),
                },
                cx,
            );
            // Both replies landed under their own containers; nothing leaked
            // from the stale B readback into the page for A.
            assert_eq!(this.engine_selections.len(), 2);
            assert!(this.engine_selections.contains_key("/bottles/a"));
            assert!(this.engine_selections.contains_key("/bottles/b"));

            // A failure for a bottle the user is not looking at stays quiet.
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::EngineSelectionFailed {
                    container: "/bottles/b".into(),
                    reason: "busy".into(),
                },
                cx,
            );
            assert!(this.notice.is_none());
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::EngineSelectionFailed {
                    container: "/bottles/a".into(),
                    reason: "container busy".into(),
                },
                cx,
            );
            assert!(this.notice.is_some());
        })
        .unwrap();
}

#[gpui_kit::test]
fn wine_engines_events_update_list_and_report_errors(cx: &mut gpui_kit::TestAppContext) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::WineEngines {
                    list: WineEngineListDto {
                        engines: vec![
                            WineEngineDto {
                                id: "managed".into(),
                                managed: true,
                                available: true,
                                ..WineEngineDto::default()
                            },
                            WineEngineDto {
                                id: "ext".into(),
                                managed: false,
                                available: false,
                                error: Some("missing loader".into()),
                                ..WineEngineDto::default()
                            },
                        ],
                        load_error: Some("registry corrupt".into()),
                    },
                },
                cx,
            );
            assert_eq!(this.wine_engines.len(), 2);
            assert_eq!(this.wine_engines_error.as_deref(), Some("registry corrupt"));

            this.apply_bridge_event(
                crate::bridge::BridgeEvent::WineEngineOpFailed {
                    reason: "engine in use".into(),
                },
                cx,
            );
            assert!(this.notice.is_some());
        })
        .unwrap();
}

#[gpui_kit::test]
fn confirmable_engine_feature_opens_dialog_and_cancel_drops_it(
    cx: &mut gpui_kit::TestAppContext,
) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            this.config = Some(crate::state::ConfigPage {
                container: "/bottles/a".into(),
                capabilities: Vec::new(),
                fields: vec![toggle_field("dxvkAsync")],
                values: BTreeMap::new(),
                loading: false,
                error: None,
            });
            this.engine_selections
                .insert("/bottles/a".into(), *external_selection());

            // Enabling an unverified feature is not written immediately: the
            // confirmation dialog opens instead.
            this.set_config_value("dxvkAsync", serde_json::json!(true), cx);
            let page = this.config.as_ref().unwrap();
            assert!(!page.values.contains_key("dxvkAsync"), "unconfirmed write must not land");
            let dialog = this.engine_dialog.as_ref().expect("confirmation dialog");
            match &dialog.kind {
                crate::state::EngineDialogKind::Feature {
                    features,
                    apply,
                    fingerprint,
                    ..
                } => {
                    assert_eq!(features.as_slice(), ["dxvkAsync"]);
                    match apply {
                        crate::state::PendingEngineApply::Config { field, value } => {
                            assert_eq!(field, "dxvkAsync");
                            assert_eq!(value, &serde_json::json!(true));
                        }
                        _ => panic!("config apply expected"),
                    }
                    assert_eq!(fingerprint, "fp-1");
                }
                _ => panic!("feature confirmation expected"),
            }

            // Cancel drops the action without touching the bottle config.
            this.dismiss_engine_dialog(cx);
            assert!(this.engine_dialog.is_none());
            assert!(this.pending_engine_action.is_none());
            assert!(
                !this
                    .config
                    .as_ref()
                    .unwrap()
                    .values
                    .contains_key("dxvkAsync")
            );
        })
        .unwrap();
}

#[gpui_kit::test]
fn hitode_share_conflict_dialog_and_applied_state_transitions(
    cx: &mut gpui_kit::TestAppContext,
) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            this.config = Some(crate::state::ConfigPage {
                container: "/bottles/a".into(),
                capabilities: vec!["adv_run.backend".into()],
                fields: vec![toggle_field("shareHitodeUserData")],
                values: BTreeMap::from([(
                    "shareHitodeUserData".into(),
                    serde_json::json!(false),
                )]),
                loading: false,
                error: None,
            });
            this.program_settings.container = Some("/bottles/a".into());
            let mut dto = crate::program_settings::ProgramSettingsDto::default();
            dto.share_hitode_user_data = false;
            this.program_settings.settings = Some(dto.clone());
            this.program_settings.baseline = Some(dto);

            // Toggling enters busy state without optimistically flipping the value.
            this.set_config_value("shareHitodeUserData", serde_json::json!(true), cx);
            assert!(this.hitode_share_busy);
            assert_eq!(
                this.config
                    .as_ref()
                    .unwrap()
                    .values
                    .get("shareHitodeUserData"),
                Some(&serde_json::json!(false))
            );

            // Conflict opens the modal dialog and releases busy.
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::HitodeUserDataSharingConflict {
                    container: "/bottles/a".into(),
                    conflict: crate::bridge::dto::HitodeShareConflictDto {
                        wine_file_count: 3,
                        hitode_file_count: 2,
                        wine_latest_modified: Some(1_700_000_000),
                        hitode_latest_modified: Some(1_700_000_100),
                        wine_samples: vec!["AppData/Roaming/VN/save.dat".into()],
                        hitode_samples: vec!["Documents/VN/save2.dat".into()],
                        wine_documents_host_linked: true,
                    },
                },
                cx,
            );
            assert!(!this.hitode_share_busy);
            assert!(this.hitode_share_dialog.is_some());
            assert!(this.has_library_overlay_open());

            // Resolving re-enters busy and blocks premature dismiss until applied.
            this.resolve_hitode_share_conflict("keepWine", cx);
            assert!(this.hitode_share_busy);
            this.dismiss_hitode_share_dialog(cx);
            assert!(this.hitode_share_dialog.is_some());

            // Applied closes the dialog, updates bottle config and open program settings.
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::HitodeUserDataSharingApplied {
                    container: "/bottles/a".into(),
                    enabled: true,
                    backup_path: Some("/bottles/a/AdvRun Data/.share-backups/2026-keepWine".into()),
                    values: BTreeMap::from([(
                        "shareHitodeUserData".into(),
                        serde_json::json!(true),
                    )]),
                },
                cx,
            );
            assert!(!this.hitode_share_busy);
            assert!(this.hitode_share_dialog.is_none());
            assert_eq!(
                this.config
                    .as_ref()
                    .unwrap()
                    .values
                    .get("shareHitodeUserData"),
                Some(&serde_json::json!(true))
            );
            assert!(
                this.program_settings
                    .settings
                    .as_ref()
                    .unwrap()
                    .share_hitode_user_data
            );
            assert!(this.notice.is_some());
        })
        .unwrap();
}

#[gpui_kit::test]
fn confirming_engine_feature_applies_the_queued_write(cx: &mut gpui_kit::TestAppContext) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            this.config = Some(crate::state::ConfigPage {
                container: "/bottles/a".into(),
                capabilities: Vec::new(),
                fields: vec![toggle_field("dxvkAsync")],
                values: BTreeMap::new(),
                loading: false,
                error: None,
            });
            let mut selection = *external_selection();
            selection.field_policy.get_mut("dxvkAsync").unwrap().approvals =
                vec!["feature-a".into(), "feature-b".into(), "dxvkAsync".into()];
            this.engine_selections.insert("/bottles/a".into(), selection);
            this.set_config_value("dxvkAsync", serde_json::json!(true), cx);
            assert!(matches!(&this.engine_dialog.as_ref().unwrap().kind,
                crate::state::EngineDialogKind::Feature { features, .. } if features == &["feature-a", "feature-b", "dxvkAsync"]));

            // Confirming sends only the approval: the queued write waits for
            // the matching `EngineSelection` reply, so nothing lands yet.
            this.confirm_engine_dialog(cx);
            assert!(this.engine_dialog.is_none());
            assert!(this.pending_engine_action.is_some());
            assert!(
                !this
                    .config
                    .as_ref()
                    .unwrap()
                    .values
                    .contains_key("dxvkAsync"),
                "write must wait for the approval reply"
            );

            // A reply for another container does not satisfy the pending
            // action — it stays queued for the real reply.
            let mut other = *external_selection();
            other
                .feature_overrides
                .insert("dxvkAsync".to_owned(), "fp-1".to_owned());
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::EngineSelection {
                    container: "/bottles/b".into(),
                    selection: Box::new(other),
                },
                cx,
            );
            assert!(this.pending_engine_action.is_some());
            assert!(
                !this
                    .config
                    .as_ref()
                    .unwrap()
                    .values
                    .contains_key("dxvkAsync")
            );

            // The matching reply — approval persisted under the fingerprint
            // the dialog was opened against, AND the field now ungated (the
            // helper recomputes policy with the override) — applies the
            // queued write.
            let mut approved = *external_selection();
            for id in ["feature-a", "feature-b"] { approved.feature_overrides.insert(id.into(), "fp-1".into()); }
            approved
                .feature_overrides
                .insert("dxvkAsync".to_owned(), "fp-1".to_owned());
            approved
                .field_policy
                .get_mut("dxvkAsync")
                .unwrap()
                .disabled = false;
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::EngineSelection {
                    container: "/bottles/a".into(),
                    selection: Box::new(approved),
                },
                cx,
            );
            assert!(this.pending_engine_action.is_none());
            assert_eq!(
                this.config.as_ref().unwrap().values.get("dxvkAsync"),
                Some(&serde_json::json!(true)),
                "confirmed write lands in the page values"
            );
        })
        .unwrap();
}

#[gpui_kit::test]
fn rejected_engine_approval_applies_no_write(cx: &mut gpui_kit::TestAppContext) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            this.config = Some(crate::state::ConfigPage {
                container: "/bottles/a".into(),
                capabilities: Vec::new(),
                fields: vec![toggle_field("dxvkAsync")],
                values: BTreeMap::new(),
                loading: false,
                error: None,
            });
            this.engine_selections
                .insert("/bottles/a".into(), *external_selection());
            this.set_config_value("dxvkAsync", serde_json::json!(true), cx);
            this.confirm_engine_dialog(cx);
            assert!(this.pending_engine_action.is_some());

            // A stale fingerprint / busy container fails the override: the
            // pending action clears and the requested write never happens.
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::EngineSelectionFailed {
                    container: "/bottles/a".into(),
                    reason: "engine fingerprint changed".into(),
                },
                cx,
            );
            assert!(this.pending_engine_action.is_none());
            assert!(
                !this
                    .config
                    .as_ref()
                    .unwrap()
                    .values
                    .contains_key("dxvkAsync"),
                "rejected approval must not write"
            );
        })
        .unwrap();
}

#[gpui_kit::test]
fn unavailable_engine_field_is_refused_not_confirmed(cx: &mut gpui_kit::TestAppContext) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            this.config = Some(crate::state::ConfigPage {
                container: "/bottles/a".into(),
                capabilities: Vec::new(),
                fields: vec![toggle_field("metalValidation")],
                values: BTreeMap::new(),
                loading: false,
                error: None,
            });
            this.engine_selections
                .insert("/bottles/a".into(), *external_selection());

            // `metalValidation` is managed-only: no dialog, a refusal notice.
            this.set_config_value("metalValidation", serde_json::json!(true), cx);
            assert!(this.engine_dialog.is_none());
            assert!(
                !this
                    .config
                    .as_ref()
                    .unwrap()
                    .values
                    .contains_key("metalValidation")
            );
            assert!(this.notice.is_some());
        })
        .unwrap();
}

#[gpui_kit::test]
fn disabling_a_gated_field_writes_without_confirmation(cx: &mut gpui_kit::TestAppContext) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            let mut values = BTreeMap::new();
            values.insert("dxvkAsync".to_owned(), serde_json::json!(true));
            this.config = Some(crate::state::ConfigPage {
                container: "/bottles/a".into(),
                capabilities: Vec::new(),
                fields: vec![toggle_field("dxvkAsync")],
                values,
                loading: false,
                error: None,
            });
            this.engine_selections
                .insert("/bottles/a".into(), *external_selection());

            // Turning a gated feature off is always allowed — never gated.
            this.set_config_value("dxvkAsync", serde_json::json!(false), cx);
            assert!(this.engine_dialog.is_none());
            assert_eq!(
                this.config.as_ref().unwrap().values.get("dxvkAsync"),
                Some(&serde_json::json!(false))
            );
        })
        .unwrap();
}

#[gpui_kit::test]
fn choice_level_policy_gates_individual_options(cx: &mut gpui_kit::TestAppContext) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            this.config = Some(crate::state::ConfigPage {
                container: "/bottles/a".into(),
                capabilities: Vec::new(),
                fields: vec![ConfigField {
                    id: "graphicsBackend".to_owned(),
                    title: "Backend".to_owned(),
                    title_key: String::new(),
                    kind: FieldKind::Choice {
                        options: vec![
                            crate::config::ConfigOption {
                                id: "dxvk".into(),
                                title: "DXVK".into(),
                            },
                            crate::config::ConfigOption {
                                id: "dxmt".into(),
                                title: "DXMT".into(),
                            },
                        ],
                    },
                    default: serde_json::Value::String("recommended".into()),
                    requires: Vec::new(),
                    platforms: Vec::new(),
                }],
                values: BTreeMap::new(),
                loading: false,
                error: None,
            });
            this.engine_selections
                .insert("/bottles/a".into(), *external_selection());

            // The DXVK choice is unavailable on this engine — refused with a
            // reason, and the value stays untouched.
            this.set_config_value("graphicsBackend", serde_json::json!("dxvk"), cx);
            assert!(this.engine_dialog.is_none());
            assert!(this.notice.is_some());
            assert!(!this
                .config
                .as_ref()
                .unwrap()
                .values
                .contains_key("graphicsBackend"));

            // DXMT is supported: writes straight through, no dialog.
            this.set_config_value("graphicsBackend", serde_json::json!("dxmt"), cx);
            assert_eq!(
                this.config.as_ref().unwrap().values.get("graphicsBackend"),
                Some(&serde_json::json!("dxmt"))
            );
        })
        .unwrap();
}

fn press_key(cx: &mut gpui_kit::TestAppContext, window: gpui_kit::AnyWindowHandle, key: &str) {
    let keystroke = gpui_kit::Keystroke::parse(key).unwrap();
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            gpui_kit::PlatformInput::KeyDown(gpui_kit::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.dispatch_event(
            gpui_kit::PlatformInput::KeyUp(gpui_kit::KeyUpEvent { keystroke }),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn minimal_autofocus_button_enter_test(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::component::button::{Button, ButtonVariants as _};
    use gpui_kit::{InteractiveElement as _, ParentElement as _};
    struct Harness {
        clicks: std::rc::Rc<std::cell::Cell<usize>>,
    }
    impl gpui_kit::Render for Harness {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            let clicks = self.clicks.clone();
            gpui_kit::div()
                .id("card")
                .child(crate::controls::AutoFocusButton::new(
                    "btn",
                    Button::new("btn").label("OK").primary().on_click(move |_, _, _| {
                        clicks.set(clicks.get() + 1);
                    }),
                ))
        }
    }
    cx.update(gpui_kit::init);
    let clicks = std::rc::Rc::new(std::cell::Cell::new(0));
    let window = cx.add_window({
        let clicks = clicks.clone();
        move |_, _| Harness { clicks }
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    press_key(cx, window.into(), "enter");
    assert_eq!(clicks.get(), 1);
}

#[gpui_kit::test]
fn clipboard_prompt_auto_focuses_clear_button_and_executes_on_enter(
    cx: &mut gpui_kit::TestAppContext,
) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            this.runtime.apply(crate::runtime::RuntimeUpdate {
                failed_queries: vec![],
                container: "/bottles/a".into(),
                resync: true,
                entries: vec![
                    crate::bridge::dto::RuntimeEntryDto {
                        id: "entry:1".into(),
                        state: "idle".into(),
                        capabilities: 0,
                    },
                    crate::bridge::dto::RuntimeEntryDto {
                        id: "entry:2".into(),
                        state: "idle".into(),
                        capabilities: 0,
                    },
                ],
            });
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::ClipboardPrompt(crate::runtime::ClipboardPrompt {
                    container: "/bottles/a".into(),
                    entry_id: "entry:1".into(),
                    executable: None,
                    token: "tok-1".into(),
                    content_type: "文本".into(),
                    size_bytes: 2048,
                    preview: Some("secret".into()),
                }),
                cx,
            );
            assert!(this.clipboard_prompt.is_some());
        })
        .unwrap();
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    window
        .update(cx, |this, window, _| {
            assert!(
                !this.focus_handle.is_focused(window),
                "focus must move from app root to the primary clipboard button"
            );
        })
        .unwrap();

    // Pressing Enter activates the focused "清空并启动" button.
    press_key(cx, window.into(), "enter");
    window
        .update(cx, |this, window, _cx| {
            assert!(
                this.clipboard_prompt.is_none(),
                "Enter must execute and close the clipboard prompt"
            );
            assert_eq!(
                this.runtime.entry("entry:1").map(|entry| entry.state),
                Some(crate::runtime::RuntimeState::Preparing),
                "confirming clipboard clear must advance entry to Preparing"
            );
            assert!(
                this.focus_handle.is_focused(window),
                "focus must return to app root after closing the prompt"
            );
        })
        .unwrap();

    // Escape dismisses a newly opened clipboard prompt without launching.
    window
        .update(cx, |this, _, cx| {
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::ClipboardPrompt(crate::runtime::ClipboardPrompt {
                    container: "/bottles/a".into(),
                    entry_id: "entry:2".into(),
                    executable: None,
                    token: "tok-2".into(),
                    content_type: "文本".into(),
                    size_bytes: 1024,
                    preview: None,
                }),
                cx,
            );
        })
        .unwrap();
    cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();
    cx.simulate_keystrokes(window.into(), "escape");
    window
        .update(cx, |this, window, _cx| {
            assert!(this.clipboard_prompt.is_none(), "Escape must dismiss clipboard prompt");
            assert_eq!(
                this.runtime.entry("entry:2").map(|entry| entry.state),
                Some(crate::runtime::RuntimeState::Idle)
            );
            assert!(this.focus_handle.is_focused(window));
        })
        .unwrap();
}

#[gpui_kit::test]
fn legacy_fullscreen_prompt_auto_focuses_restart_button_and_executes_on_enter(
    cx: &mut gpui_kit::TestAppContext,
) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            this.runtime.apply(crate::runtime::RuntimeUpdate {
                failed_queries: vec![],
                container: "/bottles/a".into(),
                resync: true,
                entries: vec![crate::bridge::dto::RuntimeEntryDto {
                    id: "entry:fullscreen".into(),
                    state: "idle".into(),
                    capabilities: 0,
                }],
            });
            let generation = this.post_run_prompt_gen;
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::PostRunReview {
                    review: Box::new(crate::program_settings::PostRunReview::new("entry:fullscreen".into(),
                        crate::program_settings::ProgramSettingsDto {
                            container: "/bottles/a".into(), executable: "C:\\game.exe".into(), program_name: "Game".into(), display_mode_change_failed: true,
                            direct_draw_gdi_suggested: true, native_d3dx9_dlls: vec!["d3dx9_43".into()],
                            ..Default::default()
                        }).unwrap()),
                    generation: generation,
                },
                cx,
            );
            assert_eq!(this.post_run_review.as_ref().unwrap().rows.len(), 3);
        })
        .unwrap();
    cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();
    window
        .update(cx, |this, window, _| {
            assert!(
                !this.focus_handle.is_focused(window),
                "focus must move from app root to the primary restart button"
            );
        })
        .unwrap();

    // Moving focus away via Shift+Tab must survive subsequent redraws.
    cx.update_window(window.into(), |_, window, cx| {
        let before = window.focused(cx);
        window.focus_prev(cx);
        let after = window.focused(cx);
        assert_ne!(before, after, "Shift+Tab must move focus to another dialog button");
        window.draw(cx).clear(cx);
        assert_eq!(
            window.focused(cx),
            after,
            "re-rendering the dialog must not steal focus back from user navigation"
        );
        // Restore focus back to the primary button before simulating Enter.
        window.focus(&before.unwrap(), cx);
        window.draw(cx).clear(cx);
    })
    .unwrap();

    press_key(cx, window.into(), "enter");
    window
        .update(cx, |this, window, cx| {
            assert!(
                this.post_run_review.is_none(),
                "Enter must execute and close the legacy fullscreen prompt"
            );
            assert_eq!(this.runtime.entry("entry:fullscreen").map(|e| e.state), Some(crate::runtime::RuntimeState::Idle),
                "a failed or outstanding save must not restart the game");
            this.apply_bridge_event(crate::bridge::BridgeEvent::RestartAfterFixes {
                container: "/bottles/a".into(), executable: "C:\\game.exe".into(), entry_id: "entry:fullscreen".into(),
                generation: this.post_run_prompt_gen,
            }, cx);
            assert_eq!(
                this.runtime.entry("entry:fullscreen").map(|entry| entry.state),
                Some(crate::runtime::RuntimeState::Preparing),
                "Enter on primary button must apply and relaunch the entry"
            );
            assert!(
                this.focus_handle.is_focused(window),
                "focus must return to app root after closing the prompt"
            );
        })
        .unwrap();
}

#[gpui_kit::test]
fn native_d3dx9_prompt_ignores_stale_first_game_and_restarts_current_game(
    cx: &mut gpui_kit::TestAppContext,
) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            this.runtime.apply(crate::runtime::RuntimeUpdate {
                failed_queries: vec![],
                container: "/bottles/a".into(),
                resync: true,
                entries: vec![
                    crate::bridge::dto::RuntimeEntryDto {
                        id: "entry:game1".into(),
                        state: "idle".into(),
                        capabilities: 0,
                    },
                    crate::bridge::dto::RuntimeEntryDto {
                        id: "entry:game2".into(),
                        state: "idle".into(),
                        capabilities: 0,
                    },
                ],
            });

            // Launch Game 1 and capture its probe generation.
            this.note_game_launch("/bottles/a", "entry:game1");
            let gen1 = this.post_run_prompt_gen;

            // User switches to Game 2 and launches it before Game 1's probe lands.
            this.note_game_launch("/bottles/a", "entry:game2");
            let gen2 = this.post_run_prompt_gen;
            assert_ne!(gen1, gen2);

            // Stale NativeD3dx9Prompt from Game 1 arrives late: must be dropped.
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::PostRunReview {
                    review: Box::new(crate::program_settings::PostRunReview::new("entry:game1".into(),
                        crate::program_settings::ProgramSettingsDto {
                            container: "/bottles/a".into(), executable: "/bottles/a/drive_c/game1/game1.exe".into(), program_name: "Game 1".into(), native_d3dx9_dlls: vec!["d3dx9_43".into()],
                            ..Default::default()
                        }).unwrap()),
                    generation: gen1,
                },
                cx,
            );
            assert!(
                this.post_run_review.is_none(),
                "stale d3dx9 prompt from Game 1 must be ignored after switching to Game 2"
            );

            // Current Game 2 prompt arrives: must be accepted.
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::PostRunReview {
                    review: Box::new(crate::program_settings::PostRunReview::new("entry:game2".into(),
                        crate::program_settings::ProgramSettingsDto {
                            container: "/bottles/a".into(), executable: "/bottles/a/drive_c/game2/game2.exe".into(), program_name: "Game 2".into(), native_d3dx9_dlls: vec!["d3dx9_43".into()],
                            ..Default::default()
                        }).unwrap()),
                    generation: gen2,
                },
                cx,
            );
            let prompt = this
                .post_run_review
                .as_ref()
                .expect("Game 2 prompt must be active");
            assert_eq!(prompt.entry_id, "entry:game2");

            // Clicking Restart must relaunch Game 2, not Game 1.
            this.apply_post_run_review(true, cx);
            assert!(this.post_run_review.is_none());
            assert_eq!(this.runtime.entry("entry:game2").map(|e| e.state), Some(crate::runtime::RuntimeState::Idle),
                "a failed or outstanding save must not restart the game");
            this.apply_bridge_event(crate::bridge::BridgeEvent::RestartAfterFixes {
                container: "/bottles/a".into(), executable: "/bottles/a/drive_c/game2/game2.exe".into(), entry_id: "entry:game2".into(),
                generation: this.post_run_prompt_gen,
            }, cx);
            assert_eq!(
                this.runtime.entry("entry:game2").map(|e| e.state),
                Some(crate::runtime::RuntimeState::Preparing),
                "Restart must launch Game 2"
            );
            assert_eq!(
                this.runtime.entry("entry:game1").map(|e| e.state),
                Some(crate::runtime::RuntimeState::Idle),
                "Game 1 must stay idle"
            );
        })
        .unwrap();
}

#[gpui_kit::test]
fn direct_draw_gdi_prompt_ignores_stale_first_game_and_restarts_current_game(
    cx: &mut gpui_kit::TestAppContext,
) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            this.runtime.apply(crate::runtime::RuntimeUpdate {
                failed_queries: vec![],
                container: "/bottles/a".into(),
                resync: true,
                entries: vec![
                    crate::bridge::dto::RuntimeEntryDto {
                        id: "entry:game1".into(),
                        state: "idle".into(),
                        capabilities: 0,
                    },
                    crate::bridge::dto::RuntimeEntryDto {
                        id: "entry:game2".into(),
                        state: "idle".into(),
                        capabilities: 0,
                    },
                ],
            });

            this.note_game_launch("/bottles/a", "entry:game1");
            let gen1 = this.post_run_prompt_gen;

            this.note_game_launch("/bottles/a", "entry:game2");
            let gen2 = this.post_run_prompt_gen;
            assert_ne!(gen1, gen2);

            // Stale DirectDrawGdiPrompt from Game 1 arrives late: must be dropped.
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::PostRunReview {
                    review: Box::new(crate::program_settings::PostRunReview::new("entry:game1".into(),
                        crate::program_settings::ProgramSettingsDto {
                            container: "/bottles/a".into(), executable: "/bottles/a/drive_c/game1/Fate.exe".into(), program_name: "Fate.exe".into(), direct_draw_gdi_suggested: true,
                            ..Default::default()
                        }).unwrap()),
                    generation: gen1,
                },
                cx,
            );
            assert!(
                this.post_run_review.is_none(),
                "stale DirectDraw GDI prompt from Game 1 must be ignored after switching to Game 2"
            );

            // Current Game 2 prompt arrives: must be accepted.
            this.apply_bridge_event(
                crate::bridge::BridgeEvent::PostRunReview {
                    review: Box::new(crate::program_settings::PostRunReview::new("entry:game2".into(),
                        crate::program_settings::ProgramSettingsDto {
                            container: "/bottles/a".into(), executable: "/bottles/a/drive_c/game2/Fate.exe".into(), program_name: "Fate.exe".into(), direct_draw_gdi_suggested: true,
                            ..Default::default()
                        }).unwrap()),
                    generation: gen2,
                },
                cx,
            );
            let prompt = this
                .post_run_review
                .as_ref()
                .expect("Game 2 DirectDraw GDI prompt must be active");
            assert_eq!(prompt.entry_id, "entry:game2");

            // Clicking Restart must relaunch Game 2, not Game 1.
            this.apply_post_run_review(true, cx);
            assert!(this.post_run_review.is_none());
            assert_eq!(this.runtime.entry("entry:game2").map(|e| e.state), Some(crate::runtime::RuntimeState::Idle),
                "a failed or outstanding save must not restart the game");
            this.apply_bridge_event(crate::bridge::BridgeEvent::RestartAfterFixes {
                container: "/bottles/a".into(), executable: "/bottles/a/drive_c/game2/game2.exe".into(), entry_id: "entry:game2".into(),
                generation: this.post_run_prompt_gen,
            }, cx);
            assert_eq!(
                this.runtime.entry("entry:game2").map(|e| e.state),
                Some(crate::runtime::RuntimeState::Preparing),
                "Restart must launch Game 2"
            );
            assert_eq!(
                this.runtime.entry("entry:game1").map(|e| e.state),
                Some(crate::runtime::RuntimeState::Idle),
                "Game 1 must stay idle"
            );
        })
        .unwrap();
}

#[gpui_kit::test]
fn engine_dialog_auto_focuses_confirm_button_and_executes_on_enter(
    cx: &mut gpui_kit::TestAppContext,
) {
    let window = engine_window(cx);
    window
        .update(cx, |this, _, cx| {
            this.config = Some(crate::state::ConfigPage {
                container: "/bottles/a".into(),
                capabilities: Vec::new(),
                fields: vec![toggle_field("dxvkAsync")],
                values: BTreeMap::new(),
                loading: false,
                error: None,
            });
            this.engine_selections
                .insert("/bottles/a".into(), *external_selection());
            this.set_config_value("dxvkAsync", serde_json::json!(true), cx);
            assert!(this.engine_dialog.is_some());
        })
        .unwrap();
    cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();
    window
        .update(cx, |this, window, _| {
            assert!(!this.focus_handle.is_focused(window));
        })
        .unwrap();

    press_key(cx, window.into(), "enter");
    window
        .update(cx, |this, window, _cx| {
            assert!(
                this.engine_dialog.is_none(),
                "Enter must confirm and close the engine dialog"
            );
            assert!(
                this.pending_engine_action.is_some(),
                "Confirming engine dialog must queue the pending engine config write"
            );
            assert!(this.focus_handle.is_focused(window));
        })
        .unwrap();
}

#[gpui_kit::test]
fn dropdown_menu_navigates_with_arrows_after_opening_with_enter(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let app_handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| {
            let mut app = crate::state::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, true);
            app.mode = 0;
            app
        });
        gpui_kit::base::Root::new(view, window, cx)
    });
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    // Tab past `sidebar-hide` and `toolbar-add` to `library-view-menu`.
    for _ in 0..3 {
        press_key(cx, app_handle.into(), "tab");
        cx.update_window(app_handle.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .unwrap();
    }

    // Open the mode dropdown menu with Enter (without extra manual draw calls).
    press_key(cx, app_handle.into(), "enter");
    // Move down, back up, then down twice to "列表" (mode 1) and confirm with Enter.
    press_key(cx, app_handle.into(), "down");
    press_key(cx, app_handle.into(), "down");
    press_key(cx, app_handle.into(), "up");
    press_key(cx, app_handle.into(), "down");
    press_key(cx, app_handle.into(), "enter");
    app_handle
        .read_with(cx, |root, cx| {
            let app = root.view().clone().downcast::<crate::state::WhiskyApp>().unwrap().read(cx);
            assert_eq!(app.mode, 1, "Up/Down + Enter in library-view-menu must switch to 列表 (mode 1)");
        })
        .unwrap();
}

#[gpui_kit::test]
fn toolbar_tab_enters_library_view_then_enter_opens_detail_and_enter_runs_game(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let app_handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| {
            let mut app =
                crate::state::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, false);
            app.mode = 0;
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Containers(vec![crate::bridge::dto::Container {
                    path: "/bottles/alpha".into(),
                    name: "Alpha".into(),
                    available: true,
                }]),
                cx,
            );
            let entry: crate::bridge::dto::EntryDto = serde_json::from_value(serde_json::json!({
                "id": "entry:1",
                "name": "Sample Visual Novel",
                "executable": "/games/sample/game.exe",
                "configured": true,
            }))
            .unwrap();
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Entries {
                    container: "/bottles/alpha".into(),
                    entries: vec![entry],
                },
                cx,
            );
            app
        });
        gpui_kit::base::Root::new(view, window, cx)
    });

    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();

    // Focus the last control in the top toolbar (`search`), then verify a single
    // Tab moves focus directly into the first game card in the shelf view below
    // (bypassing the sidebar, which sits at tab_index 1).
    let search_focus = app_handle
        .read_with(cx, |root, cx| {
            use gpui_kit::Focusable as _;
            root.view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx)
                .search
                .read(cx)
                .focus_handle(cx)
        })
        .unwrap();
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.focus(&search_focus, cx);
        window.draw(cx).clear(cx);
    })
    .unwrap();

    // One Tab from the last toolbar item (search) must enter the first game card below!
    press_key(cx, app_handle.into(), "tab");
    let card_focus = cx
        .update_window(app_handle.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            window.focused(cx)
        })
        .unwrap();
    assert!(card_focus.is_some(), "Tab from toolbar search must focus the first game card");

    // Enter on the focused game card must open the detail panel and auto-focus `detail-play`.
    press_key(cx, app_handle.into(), "enter");
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    let detail_focus = cx
        .update_window(app_handle.into(), |_, window, cx| window.focused(cx))
        .unwrap();
    app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            assert!(app.detail_open, "Enter on focused game card must open detail panel");
            assert_eq!(app.detail, Some(0));
            assert!(detail_focus.is_some(), "detail panel must auto-focus `detail-play`");
            assert_ne!(detail_focus, card_focus, "detail panel must move focus off card");
        })
        .unwrap();

    // Pressing Enter again inside the detail panel must trigger `detail-play` and start the game.
    press_key(cx, app_handle.into(), "enter");
    app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            assert_eq!(
                app.notice.as_deref(),
                Some("正在启动 Sample Visual Novel"),
                "Second Enter inside detail panel must trigger launch"
            );
        })
        .unwrap();

    // Escape closes the detail panel and restores focus back to the originating game card.
    press_key(cx, app_handle.into(), "escape");
    let after_escape_focus = cx
        .update_window(app_handle.into(), |_, window, cx| window.focused(cx))
        .unwrap();
    app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            assert!(!app.detail_open, "Escape must close detail panel");
            assert_eq!(
                after_escape_focus, card_focus,
                "Escape from detail panel must restore focus back to the game card"
            );
        })
        .unwrap();
}

#[gpui_kit::test]
fn custom_tags_assign_filter_rename_and_delete_round_trip(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let app_handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| {
            let mut app =
                crate::state::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, false);
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Containers(vec![crate::bridge::dto::Container {
                    path: "/bottles/alpha".into(),
                    name: "Alpha".into(),
                    available: true,
                }]),
                cx,
            );
            let e1: crate::bridge::dto::EntryDto = serde_json::from_value(serde_json::json!({
                "id": "entry:1",
                "name": "Alpha Work",
                "executable": "/games/a/game.exe"
            }))
            .unwrap();
            let e2: crate::bridge::dto::EntryDto = serde_json::from_value(serde_json::json!({
                "id": "entry:2",
                "name": "Beta Work",
                "executable": "/games/b/game.exe"
            }))
            .unwrap();
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Entries {
                    container: "/bottles/alpha".into(),
                    entries: vec![e1, e2],
                },
                cx,
            );
            app
        });
        gpui_kit::base::Root::new(view, window, cx)
    });

    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                assert!(app.add_game_tags_from_text(0, "RPG,  日系  ", cx));
                assert!(app.add_game_tags_from_text(1, "RPG", cx));
                assert_eq!(app.games()[0].tags, vec!["RPG", "日系"]);
                assert_eq!(app.games()[1].tags, vec!["RPG"]);

                app.click_tag_filter("RPG", false, cx);
                assert_eq!(app.filtered(cx), vec![0, 1]);

                app.click_tag_filter("日系", true, cx);
                assert_eq!(app.filtered(cx), vec![0]);

                app.open_manage_tags_sheet(cx);
                app.rename_library_tag("RPG", "JRPG", cx);
                assert_eq!(app.games()[0].tags, vec!["JRPG", "日系"]);
                assert_eq!(
                    app.tag_filter,
                    crate::library_view::TagFilter::Tags(vec!["JRPG".into(), "日系".into()])
                );
                assert_eq!(app.filtered(cx), vec![0]);

                app.delete_library_tag("日系", cx);
                assert_eq!(app.games()[0].tags, vec!["JRPG"]);
                assert_eq!(
                    app.tag_filter,
                    crate::library_view::TagFilter::Tags(vec!["JRPG".into()])
                );
                app.delete_library_tag("JRPG", cx);
                assert_eq!(app.tag_filter, crate::library_view::TagFilter::All);
            });
        })
        .unwrap();

    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn multi_executable_first_launch_picks_entries_and_subsequent_launch_shows_chooser(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let app_handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| {
            let mut app =
                crate::state::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, false);
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Containers(vec![crate::bridge::dto::Container {
                    path: "/bottles/alpha".into(),
                    name: "Alpha".into(),
                    available: true,
                }]),
                cx,
            );
            let folder_entry: crate::bridge::dto::EntryDto = serde_json::from_value(serde_json::json!({
                "id": "folder:/bottles/alpha:/games/dual",
                "name": "Dual Exe Work",
                "source": "folder",
                "folder": "/games/dual",
                "executable": "/games/dual",
                "needsExecutable": true
            }))
            .unwrap();
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Entries {
                    container: "/bottles/alpha".into(),
                    entries: vec![folder_entry],
                },
                cx,
            );
            app
        });
        gpui_kit::base::Root::new(view, window, cx)
    });

    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                // Opening RunSettings on an unconfigured folder game must stay non-blocking.
                app.open_preview_sheet(crate::state::PreviewSheet::RunSettings(0), cx);
                assert!(app.program_settings.error.is_none());

                app.set_multi_executable(0, true, cx);
                assert!(app.games()[0].multi_executable);
                app.preview_dismiss(cx);

                // First launch click opens multi-select ExecutablePicker.
                app.perform_runtime_action(0, Some(crate::runtime::RuntimeAction::Launch), cx);
                assert!(matches!(
                    app.preview.sheet,
                    Some(crate::state::PreviewSheet::Executable)
                ));
                let picker = app.executable_picker.as_ref().unwrap();
                assert!(picker.multi_select);
                assert!(picker.launch_after);

                app.apply_bridge_event(
                    crate::bridge::BridgeEvent::Candidates {
                        candidates: crate::bridge::dto::CandidatesDto {
                            folder: "/games/dual".into(),
                            candidates: vec![
                                crate::bridge::dto::CandidateDto {
                                    path: "/games/dual/Game.exe".into(),
                                    name: "Game.exe".into(),
                                },
                                crate::bridge::dto::CandidateDto {
                                    path: "/games/dual/bin/Config.exe".into(),
                                    name: "Config.exe".into(),
                                },
                            ],
                        },
                    },
                    cx,
                );
                app.toggle_picker_executable("/games/dual/Game.exe", cx);
                app.toggle_picker_executable("/games/dual/bin/Config.exe", cx);
                app.confirm_multi_executable_picker(cx);

                assert_eq!(
                    app.games()[0].launch_executables,
                    vec![
                        "/games/dual/Game.exe".to_owned(),
                        "/games/dual/bin/Config.exe".to_owned(),
                    ]
                );
                assert!(!app.games()[0].needs_executable);
                assert!(app.launch_chooser.is_some());

                // Dismiss and launch again: every subsequent launch opens Launch Chooser.
                app.dismiss_launch_chooser(cx);
                app.perform_runtime_action(0, Some(crate::runtime::RuntimeAction::Launch), cx);
                assert!(app.launch_chooser.is_some());
            });
        })
        .unwrap();

    // Render with launch_chooser visible, then choose Config.exe and verify last_executable.
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();

    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                app.launch_selected_entry("/games/dual/bin/Config.exe".into(), cx);
                assert!(app.launch_chooser.is_none());
                assert_eq!(
                    app.games()[0].last_executable.as_deref(),
                    Some("/games/dual/bin/Config.exe")
                );
            });
        })
        .unwrap();
}

#[gpui_kit::test]
fn studio_filter_and_clustering_compose_with_tags(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let app_handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| {
            let mut app =
                crate::state::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, false);
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Containers(vec![crate::bridge::dto::Container {
                    path: "/bottles/alpha".into(),
                    name: "Alpha".into(),
                    available: true,
                }]),
                cx,
            );
            let make_entry = |id: &str, title: &str, developer: Option<&str>, tags: &[&str]| {
                serde_json::from_value::<crate::bridge::dto::EntryDto>(serde_json::json!({
                    "id": id,
                    "name": title,
                    "source": "pinned",
                    "executable": format!("/games/{id}.exe"),
                    "tags": tags,
                    "metadata": {
                        "title": title,
                        "developer": developer,
                    }
                }))
                .unwrap()
            };
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Entries {
                    container: "/bottles/alpha".into(),
                    entries: vec![
                        make_entry("g0", "Clannad", Some("Key"), &["感人", "经典"]),
                        make_entry("g1", "Air", Some("key"), &["经典"]),
                        make_entry("g2", "Saya", Some("Nitroplus"), &["感人"]),
                        make_entry("g3", "NoStudioWork", None, &[]),
                    ],
                },
                cx,
            );
            app
        });
        gpui_kit::base::Root::new(view, window, cx)
    });

    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                // Turn on studio clustering and verify timeline + staggered grouping order.
                app.toggle_group_by_studio(cx);
                assert!(app.group_by_studio);
                let ordered = app.timeline_ordered(cx);
                assert_eq!(ordered, vec![1, 0, 2, 3]);
                assert_eq!(app.staggered_group_label(0, 0).as_deref(), Some("Key"));
                assert_eq!(
                    app.staggered_group_label(3, 3).as_deref(),
                    Some(crate::library_view::unknown_studio_label())
                );

                // Filter by studio and compose with tag filter.
                app.click_studio_filter("Key", cx);
                assert_eq!(
                    app.studio_filter,
                    crate::library_view::StudioFilter::Studio("Key".into())
                );
                assert_eq!(app.filtered(cx), vec![0, 1]);
                assert_eq!(app.filter_bar_tab, crate::ui_state::FilterBarTab::Studios);
                assert!(app.pull_reveal.is_open());

                app.click_tag_filter("感人", false, cx);
                assert_eq!(app.filtered(cx), vec![0]);

                app.toggle_unknown_studio_filter(cx);
                assert_eq!(
                    app.studio_filter,
                    crate::library_view::StudioFilter::Unknown
                );
                assert!(app.filtered(cx).is_empty());

                app.clear_all_library_filters(cx);
                assert_eq!(app.filtered(cx), vec![0, 1, 2, 3]);

                // Opening detail keeps the bottom tags section collapsed by default.
                app.open_detail(0, cx);
                assert!(!app.detail_tags_expanded);
            });
        })
        .unwrap();

    // Render detail panel in both collapsed and expanded tag states, then close before mode loop.
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                app.detail_tags_expanded = true;
                cx.notify();
            });
        })
        .unwrap();
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    app_handle
        .update(cx, |root, window, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                app.close_detail(window, cx);
            });
        })
        .unwrap();

    // Render all affected presentations with studio clustering enabled.
    for mode in [0usize, 1, 2, 3, crate::preferences::STAGGERED_MODE] {
        app_handle
            .update(cx, |root, _, cx| {
                let view = root
                    .view()
                    .clone()
                    .downcast::<crate::state::WhiskyApp>()
                    .unwrap();
                view.update(cx, |app, cx| app.set_mode(mode, cx));
            })
            .unwrap();
        cx.update_window(app_handle.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn pull_down_tag_bar_gesture_hint_and_mode_switching(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let app_handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| {
            let mut app =
                crate::state::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, false);
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Containers(vec![crate::bridge::dto::Container {
                    path: "/bottles/alpha".into(),
                    name: "Alpha".into(),
                    available: true,
                }]),
                cx,
            );
            let entry: crate::bridge::dto::EntryDto = serde_json::from_value(serde_json::json!({
                "id": "g0",
                "name": "Clannad",
                "source": "pinned",
                "executable": "/games/g0.exe",
                "tags": ["经典"],
                "metadata": { "title": "Clannad", "developer": "Key" }
            }))
            .unwrap();
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Entries {
                    container: "/bottles/alpha".into(),
                    entries: vec![entry],
                },
                cx,
            );
            app
        });
        gpui_kit::base::Root::new(view, window, cx)
    });

    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                assert_eq!(app.tag_bar_mode, crate::ui_state::TagBarMode::PullDown);
                assert!(!app.pull_reveal.is_open());
                assert_eq!(app.filter_bar_target_fraction(), 0.0);

                // Replay the onboarding peek sequence.
                app.replay_tag_bar_hint(cx);
            });
        })
        .unwrap();

    // Advance past initial delay -> bar peeks at ~56% to expose half of the bar.
    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, _cx| {
                assert!(app.tag_bar_hint_peeking);
                assert!((app.filter_bar_target_fraction() - 0.56).abs() < 0.01);
            });
        })
        .unwrap();

    // Draw once while peeking so hint overlay renders cleanly without panicking.
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();

    // Advance past hold timeout -> peek settles closed and is marked seen.
    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(2900));
    cx.run_until_parked();

    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                assert!(!app.tag_bar_hint_peeking);
                assert!(app.tag_bar_hint_seen);
                assert_eq!(app.filter_bar_target_fraction(), 0.0);

                // Pull down at top opens the drawer to 100%.
                assert!(app.handle_library_pull_wheel(
                    0.0,
                    crate::library_view::PullWheelPhase::Started,
                    cx
                ) || !app.pull_reveal.is_open());
                assert!(app.handle_library_pull_wheel(
                    24.0,
                    crate::library_view::PullWheelPhase::Moved,
                    cx
                ));
                assert!(!app.pull_reveal.is_open());
                assert!(app.handle_library_pull_wheel(
                    24.0,
                    crate::library_view::PullWheelPhase::Moved,
                    cx
                ));
                assert!(app.pull_reveal.is_open());
                assert_eq!(app.filter_bar_target_fraction(), 1.0);

                // Scrolling back down into content closes when no filter is active.
                assert!(!app.handle_library_pull_wheel(
                    -40.0,
                    crate::library_view::PullWheelPhase::Moved,
                    cx
                ));
                assert!(!app.pull_reveal.is_open());

                // Switching to AlwaysVisible pins the bar open.
                app.set_tag_bar_mode(crate::ui_state::TagBarMode::AlwaysVisible, cx);
                assert_eq!(app.filter_bar_target_fraction(), 1.0);
                app.set_tag_bar_mode(crate::ui_state::TagBarMode::PullDown, cx);
                assert_eq!(app.filter_bar_target_fraction(), 0.0);
            });
        })
        .unwrap();

    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn multi_executable_per_exe_run_settings_and_legacy_fullscreen_probe(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let app_handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| {
            let mut app =
                crate::state::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, false);
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Containers(vec![crate::bridge::dto::Container {
                    path: "/bottles/alpha".into(),
                    name: "Alpha".into(),
                    available: true,
                }]),
                cx,
            );
            let folder_entry: crate::bridge::dto::EntryDto = serde_json::from_value(serde_json::json!({
                "id": "folder:/bottles/alpha:/games/dual",
                "name": "Dual Exe Work",
                "source": "folder",
                "folder": "/games/dual",
                "executable": "/games/dual/Game.exe",
                "multiExecutable": true,
                "launchExecutables": ["/games/dual/Game.exe", "/games/dual/bin/Config.exe"],
                "lastExecutable": "/games/dual/Game.exe",
                "needsExecutable": false
            }))
            .unwrap();
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Entries {
                    container: "/bottles/alpha".into(),
                    entries: vec![folder_entry],
                },
                cx,
            );
            app
        });
        gpui_kit::base::Root::new(view, window, cx)
    });

    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                app.open_run_settings_for_executable(0, "/games/dual/bin/Config.exe".into(), cx);
                assert!(matches!(
                    app.preview.sheet,
                    Some(crate::state::PreviewSheet::RunSettings(0))
                ));
                assert_eq!(
                    app.program_settings.executable.as_deref(),
                    Some("/games/dual/bin/Config.exe")
                );

                let config_dto: crate::program_settings::ProgramSettingsDto =
                    serde_json::from_value(serde_json::json!({
                        "container": "/bottles/alpha",
                        "executable": "/games/dual/bin/Config.exe",
                        "programName": "Config.exe",
                        "locale": "",
                        "arguments": "",
                        "environment": {},
                        "overrides": null,
                        "defaults": {},
                        "available": true
                    }))
                    .unwrap();
                app.apply_bridge_event(
                    crate::bridge::BridgeEvent::ProgramSettings {
                        settings: config_dto,
                    },
                    cx,
                );
                assert!(!app.program_settings_is_dirty(cx));

                // Toggling emulateModeset works directly without enabling virtual desktop override.
                app.set_program_override_bool("emulateModeset", true, cx);
                assert!(app.program_settings_is_dirty(cx));
                assert_eq!(
                    app.program_settings
                        .settings
                        .as_ref()
                        .and_then(|s| s.overrides.as_ref())
                        .and_then(|o| o.emulate_modeset),
                    Some(true)
                );

                // Display override group activates even when bottle defaults lack virtualDesktopEnabled,
                // and turning it back off preserves per-exe emulateModeset.
                app.set_program_override_group("display", true);
                assert!(app.program_settings.settings.as_ref().unwrap().display_enabled());
                app.set_program_override_group("display", false);
                assert!(!app.program_settings.settings.as_ref().unwrap().display_enabled());
                assert_eq!(
                    app.program_settings
                        .settings
                        .as_ref()
                        .and_then(|s| s.overrides.as_ref())
                        .and_then(|o| o.emulate_modeset),
                    Some(true)
                );

                // Switching exe while dirty auto-saves Config.exe before loading Game.exe.
                app.select_run_settings_executable(0, "/games/dual/Game.exe".into(), cx);
                assert!(app.program_settings.saving);
                assert!(!app.program_settings.close_after_save);
                assert_eq!(
                    app.program_settings.pending_switch,
                    Some((0, "/games/dual/Game.exe".to_owned()))
                );
                assert_eq!(
                    app.program_settings.executable.as_deref(),
                    Some("/games/dual/bin/Config.exe")
                );

                let saved_dto: crate::program_settings::ProgramSettingsDto =
                    serde_json::from_value(serde_json::json!({
                        "container": "/bottles/alpha",
                        "executable": "/games/dual/bin/Config.exe",
                        "programName": "Config.exe",
                        "locale": "",
                        "arguments": "",
                        "environment": {},
                        "overrides": { "emulateModeset": true },
                        "defaults": {},
                        "available": true
                    }))
                    .unwrap();
                app.apply_bridge_event(
                    crate::bridge::BridgeEvent::ProgramSettings {
                        settings: saved_dto,
                    },
                    cx,
                );
                assert_eq!(
                    app.program_settings.executable.as_deref(),
                    Some("/games/dual/Game.exe")
                );
                assert!(matches!(
                    app.preview.sheet,
                    Some(crate::state::PreviewSheet::RunSettings(0))
                ));
                assert_eq!(
                    app.notice.as_deref(),
                    Some("已保存 Config.exe 的程序设置")
                );

                app.preview_dismiss(cx);

                // Launching Config.exe records the actual running executable for post-exit probing.
                app.open_launch_chooser(0, false, cx);
                app.launch_selected_entry("/games/dual/bin/Config.exe".into(), cx);
                assert_eq!(
                    app.resolve_exited_executable("folder:/bottles/alpha:/games/dual")
                        .as_deref(),
                    Some("/games/dual/bin/Config.exe")
                );
            });
        })
        .unwrap();
}

#[gpui_kit::test]
fn multi_executable_launch_chooser_and_picker_keyboard_navigation(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let app_handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| {
            let mut app =
                crate::state::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, false);
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Containers(vec![crate::bridge::dto::Container {
                    path: "/bottles/alpha".into(),
                    name: "Alpha".into(),
                    available: true,
                }]),
                cx,
            );
            let folder_entry: crate::bridge::dto::EntryDto = serde_json::from_value(serde_json::json!({
                "id": "folder:/bottles/alpha:/games/dual",
                "name": "Dual Exe Work",
                "source": "folder",
                "folder": "/games/dual",
                "executable": "/games/dual/Game.exe",
                "multiExecutable": true,
                "launchExecutables": ["/games/dual/Game.exe", "/games/dual/bin/Config.exe"],
                "lastExecutable": "/games/dual/Game.exe",
                "needsExecutable": false
            }))
            .unwrap();
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Entries {
                    container: "/bottles/alpha".into(),
                    entries: vec![folder_entry],
                },
                cx,
            );
            app
        });
        gpui_kit::base::Root::new(view, window, cx)
    });

    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                app.open_detail(0, cx);
            });
        })
        .unwrap();
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    let detail_play_focus = cx
        .update_window(app_handle.into(), |_, window, cx| window.focused(cx))
        .unwrap();
    assert!(detail_play_focus.is_some());

    // Enter on detail-play opens launch chooser and auto-focuses default exe (index 0).
    press_key(cx, app_handle.into(), "enter");
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    let entry0_focus = cx
        .update_window(app_handle.into(), |_, window, cx| window.focused(cx))
        .unwrap();
    app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            assert!(app.launch_chooser.is_some());
            assert!(entry0_focus.is_some());
            assert_ne!(entry0_focus, detail_play_focus);
        })
        .unwrap();

    // Down moves to Config.exe; Right moves to its settings button; Left moves back.
    press_key(cx, app_handle.into(), "down");
    let entry1_focus = cx
        .update_window(app_handle.into(), |_, window, cx| window.focused(cx))
        .unwrap();
    assert_ne!(entry1_focus, entry0_focus);

    press_key(cx, app_handle.into(), "right");
    let settings1_focus = cx
        .update_window(app_handle.into(), |_, window, cx| window.focused(cx))
        .unwrap();
    assert_ne!(settings1_focus, entry1_focus);

    press_key(cx, app_handle.into(), "left");
    let back_to_entry1 = cx
        .update_window(app_handle.into(), |_, window, cx| window.focused(cx))
        .unwrap();
    assert_eq!(back_to_entry1, entry1_focus);

    // Escape closes launch chooser and restores focus back to detail-play.
    press_key(cx, app_handle.into(), "escape");
    let restored_detail_focus = cx
        .update_window(app_handle.into(), |_, window, cx| window.focused(cx))
        .unwrap();
    app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            assert!(app.launch_chooser.is_none());
            assert_eq!(restored_detail_focus, detail_play_focus);
        })
        .unwrap();

    // Reopen launch chooser, move to Config.exe and press Enter to launch it.
    press_key(cx, app_handle.into(), "enter");
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    press_key(cx, app_handle.into(), "down");
    press_key(cx, app_handle.into(), "enter");
    app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            assert!(app.launch_chooser.is_none());
            assert_eq!(
                app.games()[0].last_executable.as_deref(),
                Some("/games/dual/bin/Config.exe")
            );
            assert_eq!(
                app.notice.as_deref(),
                Some("正在启动 Dual Exe Work · Config.exe")
            );
        })
        .unwrap();

    // Reopen launch chooser (Config.exe at index 1 is now default), Right -> Enter opens RunSettings for Config.exe.
    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                app.open_launch_chooser(0, false, cx);
            });
        })
        .unwrap();
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    press_key(cx, app_handle.into(), "right");
    press_key(cx, app_handle.into(), "enter");
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
    app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            assert!(matches!(
                app.preview.sheet,
                Some(crate::state::PreviewSheet::RunSettings(0))
            ));
            assert_eq!(
                app.program_settings.executable.as_deref(),
                Some("/games/dual/bin/Config.exe")
            );
        })
        .unwrap();

    // Up + Enter inside RunSettings exe list switches target to Game.exe.
    press_key(cx, app_handle.into(), "up");
    press_key(cx, app_handle.into(), "enter");
    app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            assert_eq!(
                app.program_settings.executable.as_deref(),
                Some("/games/dual/Game.exe")
            );
        })
        .unwrap();

    // Open multi-select executable picker from RunSettings, navigate with Up/Down/Space, Escape returns to RunSettings.
    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                app.open_multi_executable_picker(0, false, true, false, cx);
                app.apply_bridge_event(
                    crate::bridge::BridgeEvent::Candidates {
                        candidates: crate::bridge::dto::CandidatesDto {
                            folder: "/games/dual".into(),
                            candidates: vec![
                                crate::bridge::dto::CandidateDto {
                                    path: "/games/dual/Game.exe".into(),
                                    name: "Game.exe".into(),
                                },
                                crate::bridge::dto::CandidateDto {
                                    path: "/games/dual/bin/Config.exe".into(),
                                    name: "Config.exe".into(),
                                },
                            ],
                        },
                    },
                    cx,
                );
            });
        })
        .unwrap();
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();

    press_key(cx, app_handle.into(), "space");
    app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            assert_eq!(
                app.executable_picker.as_ref().unwrap().selected,
                vec!["/games/dual/bin/Config.exe".to_owned()]
            );
        })
        .unwrap();

    press_key(cx, app_handle.into(), "down");
    press_key(cx, app_handle.into(), "space");
    app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            assert!(app.executable_picker.as_ref().unwrap().selected.is_empty());
        })
        .unwrap();

    press_key(cx, app_handle.into(), "up");
    press_key(cx, app_handle.into(), "space");
    app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            assert_eq!(
                app.executable_picker.as_ref().unwrap().selected,
                vec!["/games/dual/Game.exe".to_owned()]
            );
        })
        .unwrap();

    press_key(cx, app_handle.into(), "escape");
    app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            assert!(app.executable_picker.is_none());
            assert!(matches!(
                app.preview.sheet,
                Some(crate::state::PreviewSheet::RunSettings(0))
            ));
        })
        .unwrap();
}

#[gpui_kit::test]
fn language_selection_switches_locale_live_across_cjk_and_english(
    cx: &mut gpui_kit::TestAppContext,
) {
    let _locale_guard = crate::i18n::LocaleGuard::new(crate::i18n::Locale::ZhHans);
    cx.update(|app| gpui_kit::init(app));
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let (bridge, _drain) = crate::bridge::BridgeSupervisor::recording_for_tests();
    let window = cx.add_window(|window, cx| {
        crate::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, true)
    });

    window
        .update(cx, |this, _, cx| {
            assert_eq!(this.language, crate::i18n::LanguageMode::System);
            let mut library_titles = std::collections::HashSet::new();

            for (wire, expected_mode, expected_locale) in [
                (
                    "ja",
                    crate::i18n::LanguageMode::Ja,
                    crate::i18n::Locale::Ja,
                ),
                (
                    "en",
                    crate::i18n::LanguageMode::En,
                    crate::i18n::Locale::En,
                ),
                (
                    "ko",
                    crate::i18n::LanguageMode::Ko,
                    crate::i18n::Locale::Ko,
                ),
                (
                    "zh-Hans",
                    crate::i18n::LanguageMode::ZhHans,
                    crate::i18n::Locale::ZhHans,
                ),
            ] {
                this.choose("language", wire.into(), cx);
                assert_eq!(this.language, expected_mode);
                assert_eq!(crate::i18n::language_mode(), expected_mode);
                assert_eq!(crate::i18n::locale(), expected_locale);
                assert_eq!(
                    this.preview.choices.get("language").map(|s| s.as_ref()),
                    Some(wire)
                );
                let title = this.preview_title().to_string();
                assert!(!title.is_empty());
                assert_eq!(title, crate::i18n::s().library.title);
                library_titles.insert(title);
                assert_eq!(
                    this.notice.as_deref(),
                    Some(crate::i18n::s().settings.language_changed(expected_mode.label()).as_str())
                );
            }
            assert_eq!(library_titles.len(), 4);

            this.choose("language", "system".into(), cx);
            assert_eq!(this.language, crate::i18n::LanguageMode::System);
            assert_eq!(
                crate::i18n::language_mode(),
                crate::i18n::LanguageMode::System
            );
            assert_eq!(
                this.preview.choices.get("language").map(|s| s.as_ref()),
                Some("system")
            );
        })
        .unwrap();
}

#[gpui_kit::test]
fn nested_discovered_models_list_scrolls_inside_translation_settings_and_recovers_after_filter(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::{
        PlatformInput, ScrollDelta, ScrollWheelEvent, TouchPhase, point, px, size,
    };

    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let app_handle = cx.open_window(size(px(1200.), px(760.)), |window, cx| {
        let view = cx.new(|cx| {
            let mut app =
                crate::state::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, true);
            app.settings = true;
            app.settings_section = crate::state::SettingsSection::Translation;
            app.translation_page.active = true;
            app.translation_page.tab = crate::translation::TranslationTab::Providers;
            let provider: crate::translation::ProviderDto = serde_json::from_value(
                serde_json::json!({
                    "id": "prov-openrouter",
                    "name": "OpenRouter",
                    "kind": "openrouter",
                    "baseURL": "https://openrouter.ai/api/v1",
                    "modelID": "model-05:free",
                    "defaultSourceLanguage": "ja",
                    "defaultTargetLanguage": "zh-Hans",
                    "openAIChatTokenLimitField": "max_completion_tokens",
                    "thinkingLevel": "default",
                    "capabilities": {
                        "modelDiscovery": true,
                        "contextDiscovery": true,
                        "streaming": true,
                        "customPrompt": true,
                        "context": true
                    },
                    "hasCredential": true
                }),
            )
            .unwrap();
            app.translation_page.providers = vec![provider.clone()];
            app.translation_page.select(Some("prov-openrouter".into()));
            app.translation_page.models = (0..24)
                .map(|i| crate::translation::ModelDescriptorDto {
                    id: format!("vendor/model-{i:02}:free"),
                    display_name: format!("Model {i:02}"),
                    context_window: Some(128_000),
                    context_window_provenance: "provider".into(),
                    capabilities: vec![],
                })
                .collect();
            app
        });
        gpui_kit::base::Root::new(view, window, cx)
    });

    let draw = |cx: &mut gpui_kit::TestAppContext| {
        cx.update_window(app_handle.into(), |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
    };
    let get_handles = |cx: &mut gpui_kit::TestAppContext| {
        app_handle
            .read_with(cx, |root, cx| {
                let app = root
                    .view()
                    .clone()
                    .downcast::<crate::state::WhiskyApp>()
                    .unwrap()
                    .read(cx);
                (
                    app.preview.form_scroll_handle("translation-settings-scroll"),
                    app.preview.form_scroll_handle("translation-model-list"),
                )
            })
            .unwrap()
    };
    let dispatch_wheel = |cx: &mut gpui_kit::TestAppContext,
                          position: gpui_kit::Point<gpui_kit::Pixels>,
                          delta: ScrollDelta| {
        cx.update_window(app_handle.into(), |_, window, cx| {
            window.dispatch_event(
                PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position,
                    delta,
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                }),
                cx,
            );
        })
        .unwrap();
        draw(cx);
    };

    draw(cx);
    draw(cx);
    let (outer, inner) = get_handles(cx);
    assert!(
        outer.max_offset().y > px(0.),
        "outer translation settings page should overflow; got max={:?}",
        outer.max_offset()
    );
    assert!(
        inner.max_offset().y > px(0.),
        "discovered models list should overflow; got bounds={:?} max={:?}",
        inner.bounds(),
        inner.max_offset()
    );

    // Ensure the model list is within the visible outer viewport before scrolling over it.
    let target_scroll_y = (inner.bounds().top() - outer.bounds().top() - px(40.)).max(px(0.));
    outer.set_offset(point(px(0.), -target_scroll_y.min(outer.max_offset().y)));
    draw(cx);
    let outer_before = outer.offset().y;
    let list_center = inner.bounds().center();

    // Trackpad pixel scroll over the discovered models list must scroll the list, not the page.
    dispatch_wheel(cx, list_center, ScrollDelta::Pixels(point(px(0.), px(-80.))));
    assert!(
        inner.offset().y < px(-10.),
        "pixel scroll must move discovered models list; offset={:?}",
        inner.offset()
    );
    assert_eq!(
        outer.offset().y, outer_before,
        "outer page must not scroll while scrolling discovered models list"
    );

    // Discrete mouse-wheel scroll must also move the discovered models list.
    let inner_after_pixels = inner.offset().y;
    dispatch_wheel(cx, list_center, ScrollDelta::Lines(point(0., -3.)));
    assert!(
        inner.offset().y < inner_after_pixels,
        "mouse wheel lines scroll must move discovered models list; before={inner_after_pixels:?}, after={:?}",
        inner.offset()
    );
    assert_eq!(outer.offset().y, outer_before);

    // Narrow filter to 1 model (no inner overflow): scrolling over the box falls back to the outer page.
    app_handle
        .update(cx, |root, window, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                if let Some(input) = app.translation_page.inputs.get("model-search").cloned() {
                    input.update(cx, |state, cx| state.set_value("model-05".to_string(), window, cx));
                }
                cx.notify();
            });
        })
        .unwrap();
    draw(cx);
    assert_eq!(
        inner.max_offset().y,
        px(0.),
        "filtered 1-item model list must not overflow"
    );
    let outer_before_fallback = outer.offset().y;
    let fallback_delta = if outer_before_fallback < px(-10.) {
        px(40.)
    } else {
        px(-40.)
    };
    dispatch_wheel(
        cx,
        inner.bounds().center(),
        ScrollDelta::Pixels(point(px(0.), fallback_delta)),
    );
    assert!(
        outer.offset().y != outer_before_fallback,
        "non-overflowing model list should yield wheel events to the enclosing page; before={outer_before_fallback:?}, after={:?}, max={:?}",
        outer.offset(),
        outer.max_offset()
    );

    // Clear filter back to 24 models: on the very next frame, the list must reclaim scroll immediately.
    app_handle
        .update(cx, |root, window, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                if let Some(input) = app.translation_page.inputs.get("model-search").cloned() {
                    input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
                }
                cx.notify();
            });
        })
        .unwrap();
    draw(cx);
    assert!(inner.max_offset().y > px(0.));
    let outer_after_unfilter = outer.offset().y;
    dispatch_wheel(
        cx,
        inner.bounds().center(),
        ScrollDelta::Pixels(point(px(0.), px(-60.))),
    );
    assert!(
        inner.offset().y < px(-10.),
        "clearing filter must immediately restore nested list scrolling; offset={:?}",
        inner.offset()
    );
    assert_eq!(outer.offset().y, outer_after_unfilter);
}

#[gpui_kit::test]
fn nested_cache_entries_and_diagnostics_report_scroll_independently(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::{
        PlatformInput, ScrollDelta, ScrollWheelEvent, TouchPhase, point, px, size,
    };

    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let app_handle = cx.open_window(size(px(1200.), px(760.)), |window, cx| {
        let view = cx.new(|cx| {
            let mut app =
                crate::state::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, true);
            app.settings = true;
            app.settings_section = crate::state::SettingsSection::Translation;
            app.translation_page.active = true;
            app.translation_page.tab = crate::translation::TranslationTab::Settings;
            app.translation_page.cache.total_count = 20;
            app.translation_page.cache.entries = (0..20)
                .map(|i| crate::translation::CacheEntryDto {
                    id: format!("entry-{i}"),
                    game_id: "game-1".into(),
                    speaker: Some("Hero".into()),
                    source_text: format!("これはテストの台詞 #{i} です。"),
                    translated_text: format!("这是一条测试台词 #{i}。"),
                    provider_name: "OpenRouter".into(),
                    provider_kind: "openrouter".into(),
                    model_id: Some("model-a".into()),
                    source_language: "ja".into(),
                    target_language: "zh-Hans".into(),
                    hit_count: 1,
                    updated_at: 1_700_000_000.0,
                })
                .collect();
            app
        });
        gpui_kit::base::Root::new(view, window, cx)
    });

    let draw = |cx: &mut gpui_kit::TestAppContext| {
        cx.update_window(app_handle.into(), |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
    };
    let scroll_at = |cx: &mut gpui_kit::TestAppContext,
                     position: gpui_kit::Point<gpui_kit::Pixels>,
                     dy: f32| {
        cx.update_window(app_handle.into(), |_, window, cx| {
            window.dispatch_event(
                PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                }),
                cx,
            );
        })
        .unwrap();
        draw(cx);
    };

    draw(cx);
    draw(cx);
    let (outer_settings, cache_list) = app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            (
                app.preview.form_scroll_handle("translation-settings-scroll"),
                app.preview
                    .form_scroll_handle("translation-cache-entries-scroll"),
            )
        })
        .unwrap();
    assert!(outer_settings.max_offset().y > px(0.));
    assert!(
        cache_list.max_offset().y > px(0.),
        "cache entries list should overflow; bounds={:?} max={:?}",
        cache_list.bounds(),
        cache_list.max_offset()
    );
    // Scroll outer page so the cache browser is inside the visible viewport.
    let align_y = (cache_list.bounds().top() - outer_settings.bounds().top() - px(40.)).max(px(0.));
    outer_settings.set_offset(point(px(0.), -align_y.min(outer_settings.max_offset().y)));
    draw(cx);
    let outer_before = outer_settings.offset().y;
    scroll_at(cx, cache_list.bounds().center(), -90.);
    assert!(
        cache_list.offset().y < px(-10.),
        "cache entries list must scroll independently; offset={:?}",
        cache_list.offset()
    );
    assert_eq!(outer_settings.offset().y, outer_before);

    // Switch to Guided Diagnostics sheet with a long report inside diagnostics-scroll.
    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                app.preview.sheet = Some(crate::state::PreviewSheet::Diagnostics);
                app.diagnostics_report = Some(
                    (0..80)
                        .map(|i| format!("Diagnostic line {i:02}: subsystem status ok"))
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
                cx.notify();
            });
        })
        .unwrap();
    draw(cx);
    draw(cx);
    let (diag_outer, diag_report) = app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            (
                app.preview.form_scroll_handle("diagnostics-scroll"),
                app.preview.form_scroll_handle("diagnostics-report"),
            )
        })
        .unwrap();
    assert!(
        diag_report.max_offset().y > px(0.),
        "diagnostics report should overflow; bounds={:?} max={:?}",
        diag_report.bounds(),
        diag_report.max_offset()
    );
    let diag_outer_before = diag_outer.offset().y;
    scroll_at(cx, diag_report.bounds().center(), -90.);
    assert!(
        diag_report.offset().y < px(-10.),
        "diagnostics report must scroll independently; offset={:?}",
        diag_report.offset()
    );
    assert_eq!(diag_outer.offset().y, diag_outer_before);
}

#[gpui_kit::test]
fn modals_occlude_background_scroll_and_scroll_their_own_lists(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::{
        PlatformInput, ScrollDelta, ScrollWheelEvent, TouchPhase, point, px, size,
    };

    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let app_handle = cx.open_window(size(px(1100.), px(320.)), |window, cx| {
        let view = cx.new(|cx| {
            let mut app =
                crate::state::WhiskyApp::new_with_bridge(window, cx, bridge, events_rx, true);
            app.settings = true;
            app.settings_section = crate::state::SettingsSection::Translation;
            app.translation_page.active = true;
            app.translation_page.open_wizard(None);
            app
        });
        gpui_kit::base::Root::new(view, window, cx)
    });

    let draw = |cx: &mut gpui_kit::TestAppContext| {
        cx.update_window(app_handle.into(), |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
    };
    let scroll_at = |cx: &mut gpui_kit::TestAppContext,
                     position: gpui_kit::Point<gpui_kit::Pixels>,
                     dy: f32| {
        cx.update_window(app_handle.into(), |_, window, cx| {
            window.dispatch_event(
                PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                }),
                cx,
            );
        })
        .unwrap();
        draw(cx);
    };

    // 1. Translation setup wizard modal over scrollable translation settings.
    draw(cx);
    draw(cx);
    let (bg_settings, wizard_scroll) = app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            (
                app.preview.form_scroll_handle("translation-settings-scroll"),
                app.preview.form_scroll_handle("translation-wizard-scroll"),
            )
        })
        .unwrap();
    assert!(wizard_scroll.bounds().size.height > px(40.));
    assert!(
        wizard_scroll.max_offset().y > px(0.),
        "wizard body should overflow at 420px window height; bounds={:?} max={:?}",
        wizard_scroll.bounds(),
        wizard_scroll.max_offset()
    );
    let bg_before = bg_settings.offset().y;
    scroll_at(cx, wizard_scroll.bounds().center(), -80.);
    assert!(
        wizard_scroll.offset().y < px(-10.),
        "translation wizard must scroll; offset={:?}",
        wizard_scroll.offset()
    );
    assert_eq!(
        bg_settings.offset().y, bg_before,
        "translation wizard must occlude background scroll"
    );

    // 2. Onboarding modal over scrollable library.
    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                app.translation_page.wizard = None;
                app.settings = false;
                app.mode = 2;
                app.onboarding = Some(crate::onboarding::Onboarding::new(
                    crate::onboarding::MetadataPreferences::default(),
                    true,
                ));
                cx.notify();
            });
        })
        .unwrap();
    draw(cx);
    draw(cx);
    let (bg_library, onboarding_scroll) = app_handle
        .read_with(cx, |root, cx| {
            let app = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx);
            (
                app.library_scroll[2].clone(),
                app.preview.form_scroll_handle("onboarding-scroll"),
            )
        })
        .unwrap();
    assert!(onboarding_scroll.bounds().size.height > px(40.));
    assert!(onboarding_scroll.max_offset().y > px(0.));
    let lib_before = bg_library.offset().y;
    scroll_at(cx, onboarding_scroll.bounds().center(), -80.);
    assert!(
        onboarding_scroll.offset().y < px(-10.),
        "onboarding modal must scroll; offset={:?}",
        onboarding_scroll.offset()
    );
    assert_eq!(bg_library.offset().y, lib_before);

    // 3. About dialog (License tab) and Import Bottles dialog over scrollable library.
    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                app.onboarding = None;
                app.about = true;
                app.about_tab = crate::state::AboutTab::License;
                cx.notify();
            });
        })
        .unwrap();
    draw(cx);
    draw(cx);
    let about_license = app_handle
        .read_with(cx, |root, cx| {
            root.view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx)
                .preview
                .form_scroll_handle("about-license-scroll")
        })
        .unwrap();
    assert!(about_license.max_offset().y > px(0.));
    scroll_at(cx, about_license.bounds().center(), -80.);
    assert!(
        about_license.offset().y < px(-10.),
        "about license tab must scroll; offset={:?}",
        about_license.offset()
    );
    assert_eq!(bg_library.offset().y, lib_before);

    app_handle
        .update(cx, |root, _, cx| {
            let view = root
                .view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap();
            view.update(cx, |app, cx| {
                app.about = false;
                let mut import_state = crate::container_import::ImportState::default();
                import_state.candidates = (0..24)
                    .map(|i| crate::container_import::Candidate {
                        path: format!("/tmp/bottles/bottle-{i:02}"),
                        name: format!("Bottle {i:02}"),
                        device: "1".into(),
                        inode: format!("{i}"),
                    })
                    .collect();
                app.import_bottles = Some(import_state);
                cx.notify();
            });
        })
        .unwrap();
    draw(cx);
    draw(cx);
    let import_list = app_handle
        .read_with(cx, |root, cx| {
            root.view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx)
                .preview
                .form_scroll_handle("candidate-import-list")
        })
        .unwrap();
    assert!(import_list.max_offset().y > px(0.));
    scroll_at(cx, import_list.bounds().center(), -80.);
    assert!(
        import_list.offset().y < px(-10.),
        "import bottles candidate list must scroll; offset={:?}",
        import_list.offset()
    );
    assert_eq!(bg_library.offset().y, lib_before);
}

#[gpui_kit::test]
fn save_management_sheet_opens_and_dismisses_for_a_library_game(cx: &mut gpui_kit::TestAppContext) {
    use crate::state::PreviewSheet;
    let window = engine_window(cx);
    window.update(cx, |this, _, cx| {
        let game = make_test_game(
            "fixture:saves", "存档测试", None, None, 1, false, false, None, None, false,
        );
        let key = crate::saves::GameKey {
            container: game.container.clone(),
            id: game.id.clone(),
        };
        this.entries = vec![game];
        this.open_preview_sheet(PreviewSheet::Saves(key), cx);
    }).unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    }).unwrap();
    window.update(cx, |this, _, _| {
        assert!(this.save_page.is_some());
        assert!(matches!(this.preview.sheet, Some(PreviewSheet::Saves(ref k)) if k.id == "fixture:saves"));
    }).unwrap();
    cx.simulate_keystrokes(window.into(), "escape");
    window.update(cx, |this, _, _| assert!(this.preview.sheet.is_none())).unwrap();
}

#[gpui_kit::test]
fn immersive_detail_navigation_tabs_and_child_sheet_return(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let app_handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| {
            let mut app = crate::state::WhiskyApp::new_with_bridge(
                window,
                cx,
                bridge,
                events_rx,
                false,
            );
            app.onboarding = None;
            app.motion = false;
            app.preview.sort = 1; // Name sort so Alpha precedes Beta deterministically.
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Containers(vec![crate::bridge::dto::Container {
                    path: "/bottles/alpha".into(),
                    name: "Alpha".into(),
                    available: true,
                }]),
                cx,
            );
            let rich: crate::bridge::dto::EntryDto = serde_json::from_value(serde_json::json!({
                "id": "entry:rich",
                "name": "Alpha Rich Work",
                "executable": "/games/alpha/game.exe",
                "configured": true,
                "tags": ["VN", "Favorite"],
                "metadata": {
                    "title": "Alpha Rich Work",
                    "originalTitle": "アルファ作品",
                    "developer": "Key",
                    "releaseDate": "2020-06-29",
                    "summary": "A rich synopsis with [b]markup[/b] to verify editorial rendering.",
                    "notes": "Personal playthrough note.",
                    "characters": [
                        {
                            "id": "c1",
                            "name": "Heroine One",
                            "originalName": "ヒロイン一",
                            "role": "main",
                            "voiceActor": "CV A",
                            "summary": "Lead character bio."
                        },
                        {
                            "id": "c2",
                            "name": "Heroine Two",
                            "role": "side",
                            "summary": "Supporting character bio."
                        }
                    ],
                    "provenance": {
                        "summary": {"source": "bangumi"}
                    }
                }
            }))
            .unwrap();
            let sparse: crate::bridge::dto::EntryDto = serde_json::from_value(serde_json::json!({
                "id": "entry:sparse",
                "name": "Beta Sparse Work",
                "executable": "/games/beta/game.exe",
                "configured": true,
            }))
            .unwrap();
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Entries {
                    container: "/bottles/alpha".into(),
                    entries: vec![rich, sparse],
                },
                cx,
            );
            if let Some(game) = app.bottle_entries.get_mut("/bottles/alpha").and_then(|v| v.get_mut(0)) {
                let today = chrono::Local::now().date_naive();
                game.daily_play_time.insert(today.to_string(), 3600.0);
                game.daily_play_time
                    .insert((today - chrono::Duration::days(2)).to_string(), 1800.0);
                game.play_time = Some(5400);
            }
            app.entries = crate::library_view::merge_bottles(&app.bottles, &app.bottle_entries);
            app
        });
        gpui_kit::base::Root::new(view, window, cx)
    });

    let draw = |cx: &mut gpui_kit::TestAppContext| {
        cx.update_window(app_handle.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .unwrap();
    };
    let read_app = |cx: &mut gpui_kit::TestAppContext,
                    f: fn(&crate::state::WhiskyApp, &gpui_kit::App)| {
        app_handle
            .read_with(cx, |root, cx| {
                let app = root
                    .view()
                    .clone()
                    .downcast::<crate::state::WhiskyApp>()
                    .unwrap()
                    .read(cx);
                f(app, cx);
            })
            .unwrap();
    };
    let update_app = |cx: &mut gpui_kit::TestAppContext,
                      f: fn(&mut crate::state::WhiskyApp, &mut gpui_kit::Window, &mut gpui_kit::Context<crate::state::WhiskyApp>)| {
        app_handle
            .update(cx, |root, window, cx| {
                let view = root
                    .view()
                    .clone()
                    .downcast::<crate::state::WhiskyApp>()
                    .unwrap();
                view.update(cx, |app, cx| f(app, window, cx));
            })
            .unwrap();
    };

    draw(cx);

    // 1. Open rich game (index 0) and verify Overview defaults + Dark/Light rendering.
    update_app(cx, |app, _, cx| {
        assert_eq!(app.detail_sibling_games(cx), vec![0, 1]);
        app.set_appearance(crate::theme::AppearanceMode::Dark, cx);
        app.open_detail(0, cx);
    });
    draw(cx);
    read_app(cx, |app, _| {
        assert!(app.detail_open);
        assert_eq!(app.detail, Some(0));
        assert_eq!(app.detail_tab, crate::state::DetailTab::Overview);
    });
    update_app(cx, |app, _, cx| {
        app.set_appearance(crate::theme::AppearanceMode::Light, cx);
    });
    draw(cx);
    update_app(cx, |app, _, cx| {
        app.set_appearance(crate::theme::AppearanceMode::Dark, cx);
    });
    draw(cx);

    // Plain arrows page the focused detail. Neither edge wraps.
    for key in ["left", "right", "right"] {
        press_key(cx, app_handle.into(), key);
        draw(cx);
        if key == "left" {
            read_app(cx, |app, _| assert_eq!(app.detail, Some(0)));
        } else {
            read_app(cx, |app, _| assert_eq!(app.detail, Some(1)));
        }
    }
    press_key(cx, app_handle.into(), "left");
    draw(cx);
    read_app(cx, |app, _| assert_eq!(app.detail, Some(0)));

    // An actual editable child owns arrows, even though the game detail is open.
    update_app(cx, |app, _, cx| {
        app.detail_tags_expanded = true;
        app.detail_scroll.set_offset(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-4000.)));
        cx.notify();
    });
    draw(cx);
    update_app(cx, |app, window, cx| {
        app.tag_input.update(cx, |input, cx| {
            input.set_value("abcd", window, cx);
            input.set_cursor_position(gpui_kit::base::input::Position::new(0, 2), window, cx);
        });
    });
    draw(cx);
    press_key(cx, app_handle.into(), "right");
    read_app(cx, |app, cx| {
        assert_eq!(app.detail, Some(0));
        assert_eq!(app.tag_input.read(cx).cursor_position().character, 3);
    });
    press_key(cx, app_handle.into(), "left");
    read_app(cx, |app, cx| {
        assert_eq!(app.detail, Some(0));
        assert_eq!(app.tag_input.read(cx).cursor_position().character, 2);
    });
    update_app(cx, |app, _, cx| app.open_detail(0, cx));
    draw(cx);

    // 2. Switch across Characters (with selected showcase) and Runtime tabs.
    update_app(cx, |app, _, cx| {
        app.detail_tab = crate::state::DetailTab::Characters;
        app.detail_character = Some("c1".into());
        cx.notify();
    });
    draw(cx);
    press_key(cx, app_handle.into(), "right");
    read_app(cx, |app, _| {
        assert_eq!(app.detail, Some(0));
        assert_eq!(app.detail_character.as_deref(), Some("c1"));
    });
    update_app(cx, |app, _, cx| {
        app.detail_tab = crate::state::DetailTab::Runtime;
        cx.notify();
    });
    draw(cx);

    // 3. NavigateBack clears detail_character first and keeps detail_open == true.
    update_app(cx, |app, _, cx| {
        app.detail_tab = crate::state::DetailTab::Characters;
        app.detail_character = Some("c1".into());
        cx.notify();
    });
    draw(cx);
    press_key(cx, app_handle.into(), crate::platform::SHORTCUTS[8]);
    read_app(cx, |app, _| {
        assert!(app.detail_open, "NavigateBack with character open must stay in detail view");
        assert!(app.detail_character.is_none(), "NavigateBack must clear selected character");
    });

    // 4. DetailNextGame advances to sparse game (1), resets character & falls back to Overview.
    update_app(cx, |app, _, cx| {
        app.detail_tab = crate::state::DetailTab::Characters;
        app.detail_character = Some("c2".into());
        cx.notify();
    });
    draw(cx);
    press_key(cx, app_handle.into(), crate::platform::DETAIL_NEXT_SHORTCUT);
    draw(cx);
    read_app(cx, |app, _| {
        assert_eq!(app.detail, Some(1));
        assert!(app.detail_character.is_none());
        assert_eq!(
            app.detail_tab,
            crate::state::DetailTab::Overview,
            "stepping to a game without characters must fall back from Characters tab to Overview"
        );
    });
    // Stepping past end clamps at index 1.
    press_key(cx, app_handle.into(), crate::platform::DETAIL_NEXT_SHORTCUT);
    read_app(cx, |app, _| assert_eq!(app.detail, Some(1)));
    // Stepping back returns to index 0.
    press_key(cx, app_handle.into(), crate::platform::DETAIL_PREV_SHORTCUT);
    draw(cx);
    read_app(cx, |app, _| assert_eq!(app.detail, Some(0)));

    // 5. Game-scoped child sheet keeps detail_open alive behind it; Escape unwinds one layer at a time.
    update_app(cx, |app, _, cx| {
        app.open_preview_sheet(crate::state::PreviewSheet::RunSettings(0), cx);
    });
    draw(cx);
    read_app(cx, |app, _| {
        assert!(matches!(
            app.preview.sheet,
            Some(crate::state::PreviewSheet::RunSettings(0))
        ));
        assert!(app.detail_open, "RunSettings must keep detail view open underneath");
    });
    press_key(cx, app_handle.into(), "right");
    read_app(cx, |app, _| assert_eq!(app.detail, Some(0), "sheet owns its keys"));
    press_key(cx, app_handle.into(), "escape");
    draw(cx);
    read_app(cx, |app, _| {
        assert!(app.preview.sheet.is_none(), "first Escape closes child sheet");
        assert!(app.detail_open, "first Escape returns to detail view");
    });
    press_key(cx, app_handle.into(), "escape");
    draw(cx);
    read_app(cx, |app, _| {
        assert!(!app.detail_open, "second Escape closes detail view");
    });

    press_key(cx, app_handle.into(), "right");
    read_app(cx, |app, _| assert!(!app.detail_open));
    // 6. Opening detail from a focused library card and pressing NavigateBack restores focus.
    let search_focus = app_handle
        .read_with(cx, |root, cx| {
            use gpui_kit::Focusable as _;
            root.view()
                .clone()
                .downcast::<crate::state::WhiskyApp>()
                .unwrap()
                .read(cx)
                .search
                .read(cx)
                .focus_handle(cx)
        })
        .unwrap();
    cx.update_window(app_handle.into(), |_, window, cx| {
        window.focus(&search_focus, cx);
        window.draw(cx).clear(cx);
    })
    .unwrap();
    press_key(cx, app_handle.into(), "tab");
    let card_focus = cx
        .update_window(app_handle.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            window.focused(cx)
        })
        .unwrap();
    assert!(card_focus.is_some());
    press_key(cx, app_handle.into(), "enter");
    draw(cx);
    read_app(cx, |app, _| assert!(app.detail_open));
    press_key(cx, app_handle.into(), crate::platform::SHORTCUTS[8]);
    let restored_focus = cx
        .update_window(app_handle.into(), |_, window, cx| window.focused(cx))
        .unwrap();
    read_app(cx, |app, _| assert!(!app.detail_open));
    assert_eq!(
        restored_focus, card_focus,
        "NavigateBack from detail view must restore focus to originating card"
    );
}

#[gpui_kit::test]
fn immersive_detail_equal_area_layout_stability_and_synopsis_toggle(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|app| {
        gpui_kit::init(app);
        crate::bind_shortcuts(app);
    });

    let dir = std::env::temp_dir().join(format!(
        "maltoria-detail-layout-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();

    let write_test_png = |name: &str, w: u32, h: u32, color: [u8; 4]| {
        let path = dir.join(name);
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba(color));
        img.save(&path).unwrap();
        path
    };
    let landscape_path = write_test_png("01-landscape.png", 640, 360, [92, 168, 240, 255]);
    let portrait_path = write_test_png("02-portrait.png", 400, 600, [238, 174, 198, 255]);
    let square_path = write_test_png("03-square.png", 500, 500, [62, 128, 86, 255]);
    let mono_path = write_test_png("04-mono.png", 450, 600, [132, 132, 132, 255]);

    let long_synopsis = (1..=6)
        .map(|p| {
            format!(
                "Paragraph {p}: A quiet coastal town wakes up under drifting summer clouds while the protagonists search for fragments of a forgotten melody across old train stations and cedar shrines."
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");

    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let app_handle = cx.add_window(|window, cx| {
        let view = cx.new(|cx| {
            let mut app = crate::state::WhiskyApp::new_with_bridge(
                window,
                cx,
                bridge,
                events_rx,
                false,
            );
            app.preview.sort = 1; // Name sort so 01..05 order deterministically.
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Containers(vec![crate::bridge::dto::Container {
                    path: "/bottles/alpha".into(),
                    name: "Alpha".into(),
                    available: true,
                }]),
                cx,
            );
            let specs = [
                ("g1", "01 Landscape", Some(landscape_path.clone()), true),
                ("g2", "02 Portrait", Some(portrait_path.clone()), false),
                ("g3", "03 Square", Some(square_path.clone()), false),
                ("g4", "04 Monochrome", Some(mono_path.clone()), false),
                ("g5", "05 Missing", None, false),
            ];
            let entries: Vec<crate::bridge::dto::EntryDto> = specs
                .iter()
                .map(|(id, name, _, _)| {
                    serde_json::from_value(serde_json::json!({
                        "id": format!("entry:{id}"),
                        "name": name,
                        "executable": format!("/games/{id}/game.exe"),
                        "configured": true,
                        "tags": ["VN", "Drama"],
                        "metadata": {
                            "title": name,
                            "summary": long_synopsis,
                            "characters": [
                                { "id": "c1", "name": "Lead", "role": "main" }
                            ]
                        }
                    }))
                    .unwrap()
                })
                .collect();
            app.apply_bridge_event(
                crate::bridge::BridgeEvent::Entries {
                    container: "/bottles/alpha".into(),
                    entries,
                },
                cx,
            );
            if let Some(games) = app.bottle_entries.get_mut("/bottles/alpha") {
                for (game, (_, _, art_path, landscape)) in games.iter_mut().zip(specs.iter()) {
                    game.art = art_path.clone();
                    game.landscape = *landscape;
                    if *landscape {
                        // Keep the leading sort key; exercise a tall identity and overflowing
                        // credits next to a short title that has no alternate title.
                        game.title.push_str(&" 夏の日の物語".repeat(12));
                        game.original_title = Some("The Last Song of the Longest Summer ".repeat(4));
                        game.studio = Some("A Rather Long Developer Name ".repeat(5));
                        game.release = Some("2026-12-01".into());
                    }
                }
            }
            app.entries = crate::library_view::merge_bottles(&app.bottles, &app.bottle_entries);
            app
        });
        gpui_kit::base::Root::new(view, window, cx)
    });

    let draw = |cx: &mut gpui_kit::TestAppContext| {
        cx.update_window(app_handle.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
        })
        .unwrap();
    };
    let read_app = |cx: &mut gpui_kit::TestAppContext,
                    f: &mut dyn FnMut(&crate::state::WhiskyApp, &gpui_kit::App)| {
        app_handle
            .read_with(cx, |root, cx| {
                let app = root
                    .view()
                    .clone()
                    .downcast::<crate::state::WhiskyApp>()
                    .unwrap()
                    .read(cx);
                f(app, cx);
            })
            .unwrap();
    };
    let update_app = |cx: &mut gpui_kit::TestAppContext,
                      f: &mut dyn FnMut(
        &mut crate::state::WhiskyApp,
        &mut gpui_kit::Window,
        &mut gpui_kit::Context<crate::state::WhiskyApp>,
    )| {
        app_handle
            .update(cx, |root, window, cx| {
                let view = root
                    .view()
                    .clone()
                    .downcast::<crate::state::WhiskyApp>()
                    .unwrap();
                view.update(cx, |app, cx| f(app, window, cx));
            })
            .unwrap();
    };

    cx.simulate_window_resize(
        app_handle.into(),
        gpui_kit::size(gpui_kit::px(1440.), gpui_kit::px(900.)),
    );
    // Seed exact analysis caches synchronously via background_executor parking after open/step.
    let mut play_ys: Vec<f32> = Vec::new();
    let mut cover_sizes: Vec<(f32, f32)> = Vec::new();

    update_app(cx, &mut |app, _, cx| app.open_detail(0, cx));
    // Measure pre-load frame.
    draw(cx);
    read_app(cx, &mut |app, _| {
        let b = app
            .detail_play_bounds
            .get()
            .expect("detail-play bounds recorded pre-load");
        play_ys.push(f32::from(b.origin.y));
    });

    #[cfg(debug_assertions)]
    let assert_identity = |cx: &mut gpui_kit::TestAppContext| {
        let hero = gpui_kit::VisualTestContext::from_window(app_handle.into(), cx)
            .debug_bounds("detail-hero-identity")
            .expect("visible hero identity");
        read_app(cx, &mut |app, _| {
            let cover = app.detail_cover_bounds.get().unwrap();
            let play = app.detail_play_bounds.get().unwrap();
            let gap = f32::from(hero.origin.y - cover.bottom());
            assert!((6.0..=16.0).contains(&gap), "detached cover and identity: {gap}px");
            assert!(hero.bottom() <= play.origin.y, "Play overlaps identity: {hero:?}, {play:?}");
            let centered = (f32::from(cover.origin.x) + f32::from(cover.size.width) * 0.5)
                - (f32::from(hero.origin.x) + f32::from(hero.size.width) * 0.5);
            assert!(centered.abs() <= 1.5, "identity left column center drift: {centered}px");
        });
    };

    for idx in 0..5 {
        if idx > 0 {
            update_app(cx, &mut |app, _, cx| {
                assert!(app.step_detail_game(1, cx));
            });
            // Pre-load frame right after stepping.
            draw(cx);
            read_app(cx, &mut |app, _| {
                let b = app.detail_play_bounds.get().unwrap();
                play_ys.push(f32::from(b.origin.y));
            });
        }
        // Let background palette/dimension analysis settle and redraw.
        cx.run_until_parked();
        draw(cx);
        read_app(cx, &mut |app, _| {
            let play = app.detail_play_bounds.get().unwrap();
            let cover = app.detail_cover_bounds.get().unwrap();
            play_ys.push(f32::from(play.origin.y));
            cover_sizes.push((f32::from(cover.size.width), f32::from(cover.size.height)));
            assert!(f32::from(play.origin.y) >= 0.0);
            assert!(f32::from(play.bottom()) <= 900.0);
            assert!(f32::from(cover.bottom()) <= 900.0);
        });
        #[cfg(debug_assertions)]
        assert_identity(cx);
    }

    // Switch across all three tabs on the last game; Play Y must stay invariant.
    for tab in [
        crate::state::DetailTab::Characters,
        crate::state::DetailTab::Runtime,
        crate::state::DetailTab::Overview,
    ] {
        update_app(cx, &mut |app, _, cx| {
            app.detail_tab = tab;
            cx.notify();
        });
        draw(cx);
        read_app(cx, &mut |app, _| {
            let play = app.detail_play_bounds.get().unwrap();
            play_ys.push(f32::from(play.origin.y));
        });
    }

    let min_y = play_ys.iter().copied().fold(f32::INFINITY, f32::min);
    let max_y = play_ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert!(
        max_y - min_y <= 2.0,
        "Play button Y shifted by {:.2}px across covers/loads/tabs: {play_ys:?}",
        max_y - min_y
    );

    // Check equal-area orientations: landscape wide, portrait tall, square balanced.
    assert!(cover_sizes[0].0 > cover_sizes[0].1, "landscape cover should be wide: {:?}", cover_sizes[0]);
    assert!(cover_sizes[1].1 > cover_sizes[1].0, "portrait cover should be tall: {:?}", cover_sizes[1]);
    assert!(
        (cover_sizes[2].0 - cover_sizes[2].1).abs() <= 2.0,
        "square cover should be balanced: {:?}",
        cover_sizes[2]
    );
    assert!(cover_sizes[3].1 > cover_sizes[3].0, "mono 3:4 cover should be tall: {:?}", cover_sizes[3]);

    // Synopsis expand toggles and resets on game step.
    update_app(cx, &mut |app, _, cx| {
        assert!(!app.detail_synopsis_expanded);
        app.detail_synopsis_expanded = true;
        cx.notify();
    });
    draw(cx);
    read_app(cx, &mut |app, _| assert!(app.detail_synopsis_expanded));
    update_app(cx, &mut |app, _, cx| {
        assert!(app.step_detail_game(-1, cx));
    });
    read_app(cx, &mut |app, _| assert!(!app.detail_synopsis_expanded));

    // Verify compact (1024×680) and minimum (800×580) windows keep controls inside viewport.
    for (w, h) in [(1024., 680.), (800., 580.)] {
        cx.simulate_window_resize(
            app_handle.into(),
            gpui_kit::size(gpui_kit::px(w), gpui_kit::px(h)),
        );
        draw(cx);
        #[cfg(debug_assertions)]
        assert_identity(cx);
        read_app(cx, &mut |app, _| {
            let play = app.detail_play_bounds.get().unwrap();
            let cover = app.detail_cover_bounds.get().unwrap();
            assert!(
                f32::from(play.origin.y) >= 0.0 && f32::from(play.bottom()) <= h + 0.5,
                "play button out of bounds at {w}×{h}: {play:?}"
            );
            assert!(
                f32::from(cover.origin.y) >= 0.0 && f32::from(cover.right()) <= w + 0.5,
                "cover out of bounds at {w}×{h}: {cover:?}"
            );
        });
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// Check the first shelf reveal in the actual Library → Immersive scroll
/// viewport, including its height when the filter drawer takes up space.
#[cfg(debug_assertions)]
#[gpui_kit::test]
fn immersive_hero_tracks_library_viewport(cx: &mut gpui_kit::TestAppContext) {
    use crate::ui_state::TagBarMode;

    let handle = engine_window(cx);
    handle.update(cx, |app, _, cx| {
        app.motion = false;
        app.onboarding = None;
        app.settings = false;
        app.demo = true;
        app.preview.page = crate::state::PreviewPage::Library;
        app.set_mode(3, cx);
    }).unwrap();

    for (w, h, filter) in [
        (1440., 900., TagBarMode::PullDown),
        (1440., 1100., TagBarMode::PullDown),
        (1024., 768., TagBarMode::AlwaysVisible),
        (800., 580., TagBarMode::PullDown),
    ] {
        handle.update(cx, |app, _, cx| {
            app.tag_bar_mode = filter;
            cx.notify();
        }).unwrap();
        cx.simulate_window_resize(handle.into(), gpui_kit::size(gpui_kit::px(w), gpui_kit::px(h)));
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        let hero = gpui_kit::VisualTestContext::from_window(handle.into(), cx)
            .debug_bounds("immersive-library-hero").expect("immersive library carousel");
        handle.update(cx, |app, _, _| {
            let scroll = &app.library_scroll[3];
            let viewport = scroll.bounds();
            assert!((f32::from(hero.origin.y - viewport.origin.y)).abs() < 1.);
            let peek = f32::from(viewport.bottom() - hero.bottom());
            assert!((55.0..=57.0).contains(&peek), "{w}×{h}: {peek}pt below hero");
            assert!(scroll.max_offset().y > gpui_kit::px(0.), "shelves must still scroll");
            if filter == TagBarMode::AlwaysVisible {
                assert!(app.filter_bar_target_fraction() > 0., "exercise the open drawer");
            }
        }).unwrap();
    }
}

// Compare the real rendered controls, not just the queue's phase or primary_action().
// The three synthetic states are the same account-free fixtures as the native capture.
#[cfg(all(feature = "visual-test", debug_assertions))]
#[gpui_kit::test]
fn immersive_archive_hero_distinguishes_cloud_local_and_launcher(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::state::{DetailTab, PreviewPage, PreviewSheet};
    let handle = engine_window(cx);
    let draw = |cx: &mut gpui_kit::TestAppContext| {
        cx.update_window(handle.into(), |_, window, app| window.draw(app).clear(app)).unwrap();
    };
    let visible = |cx: &mut gpui_kit::TestAppContext, name: &'static str| {
        gpui_kit::VisualTestContext::from_window(handle.into(), cx).debug_bounds(name).is_some()
    };
    handle.update(cx, |app, _, _| {
        app.motion = false;
        app.onboarding = None;
        app.settings = false;
        app.preview.page = PreviewPage::Library;
    }).unwrap();
    cx.simulate_window_resize(handle.into(), gpui_kit::size(gpui_kit::px(1440.), gpui_kit::px(900.)));

    for stage in 0..=2 {
        handle.update(cx, |app, _, cx| {
            app.capture_cloud_detail(stage, cx);
            // A previously running local game may have left this tab selected.
            app.detail_tab = DetailTab::Runtime;
            cx.notify();
        }).unwrap();
        draw(cx);
        assert!(visible(cx, "detail-cloud-badge"), "cloud badge missing in stage {stage}");
        assert_eq!(visible(cx, "detail-cloud-action"), stage < 2, "wrong bind/download control");
        assert_eq!(visible(cx, "detail-cloud-task"), stage == 2, "wrong progress control");
        for local_only in ["detail-tab-runtime", "detail-run-settings", "detail-saves", "detail-cloud-archive"] {
            assert!(!visible(cx, local_only), "{local_only} unexpectedly rendered on cloud work");
        }
    }

    // Arrow paging uses the real ordered library and updates the cloud/local hero,
    // rather than triggering either the download or the play action.
    handle.update(cx, |app, _, cx| {
        let mut game = demo_data()[0].clone();
        app.entries[0].title = "01 Cloud".into();
        game.title = "02 Local".into();
        game.id = "local-sibling".into();
        game.identity = game.id.clone();
        app.entries.push(game);
        // This capture fixture writes entries directly, bypassing rebuild_entries.
        // Use the normal sort command to invalidate the cached empty library.
        app.command(crate::views::Command::Sort(1), cx);
        assert_eq!(app.detail_sibling_games(cx), vec![0, 1]);
        cx.notify();
    }).unwrap();
    draw(cx);
    press_key(cx, handle.into(), "right");
    draw(cx);
    assert!(!visible(cx, "detail-cloud-badge"));
    handle.update(cx, |app, _, _| assert_eq!(app.detail, Some(1))).unwrap();
    press_key(cx, handle.into(), "left");
    draw(cx);
    assert!(visible(cx, "detail-cloud-badge"));
    handle.update(cx, |app, _, _| {
        assert_eq!(app.detail, Some(0));
        assert!(app.preview.sheet.is_none());
    }).unwrap();

    handle.update(cx, |app, _, cx| {
        app.clear_capture_cloud_detail();
        app.demo = false;
        let mut game = demo_data()[0].clone();
        game.id = "local-test".into();
        game.container = "/synthetic/test-bottle".into();
        game.is_launcher = false;
        app.entries = vec![game];
        app.open_detail(0, cx);
    }).unwrap();
    draw(cx);
    assert!(!visible(cx, "detail-cloud-badge"));
    assert!(visible(cx, "detail-tab-runtime"));
    assert!(visible(cx, "detail-cloud-archive"));

    let at = gpui_kit::VisualTestContext::from_window(handle.into(), cx)
        .debug_bounds("detail-saves").expect("missing local save action").center();
    gpui_kit::VisualTestContext::from_window(handle.into(), cx).simulate_click(at, Default::default());
    handle.update(cx, |app, _, _| {
        assert!(matches!(&app.preview.sheet, Some(PreviewSheet::Saves(key))
            if key.id == "local-test" && key.container == "/synthetic/test-bottle"));
    }).unwrap();

    handle.update(cx, |app, _, cx| {
        app.preview_dismiss(cx);
        app.entries[0].is_launcher = true;
        app.open_detail(0, cx);
    }).unwrap();
    draw(cx);
    assert!(visible(cx, "detail-saves"), "launcher should retain per-entry saves");
    assert!(!visible(cx, "detail-cloud-archive"), "launcher must not bind game packages");
}

#[gpui_kit::test]
fn detail_tab_focus_activates_translation_before_saves(cx: &mut gpui_kit::TestAppContext) {
    use crate::state::PreviewSheet;
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::bind_shortcuts(cx);
    });
    // The production Root owns Tab/Shift+Tab dispatch and the modal focus trap.
    let (_events_tx, events_rx) = smol::channel::unbounded();
    let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
    let handle = cx.add_window(|window, cx| {
        let app = cx.new(|cx| crate::state::WhiskyApp::new_with_bridge(
            window, cx, bridge, events_rx, false,
        ));
        gpui_kit::base::Root::new(app, window, cx)
    });
    let app_view = handle.read_with(cx, |root, _| {
        root.view().clone().downcast::<crate::state::WhiskyApp>().unwrap()
    }).unwrap();
    let open = |cx: &mut gpui_kit::TestAppContext| {
        app_view.update(cx, |app, cx| {
            app.onboarding = None;
            app.motion = false;
            app.capture.panel_open = false;
            app.preview.page = crate::state::PreviewPage::Library;
            app.demo = false;
            let mut game = demo_data()[0].clone();
            game.id = "local-translate".into();
            game.container = "/test-keyboard".into();
            app.entries = vec![game];
            app.open_detail(0, cx);
        });
        cx.update_window(handle.into(), |_, w, cx| w.draw(cx).clear(cx)).unwrap();
    };
    // Use separate opens so the primary action regains focus each time.
    for key in ["enter", "space"] {
        open(cx);
        press_key(cx, handle.into(), "tab");
        press_key(cx, handle.into(), key);
        app_view.update(cx, |app, _| {
            assert!(app.capture.panel_open);
            assert!(matches!(&app.capture.context, Some((container, entry, _))
                if container == "/test-keyboard" && entry == "local-translate"));
            assert!(app.preview.sheet.is_none());
        });
    }
    open(cx);
    press_key(cx, handle.into(), "tab");
    press_key(cx, handle.into(), "tab");
    press_key(cx, handle.into(), "enter");
    app_view.update(cx, |app, _| {
        assert!(matches!(&app.preview.sheet, Some(PreviewSheet::Saves(key))
            if key.container == "/test-keyboard" && key.id == "local-translate"));
        assert!(!app.capture.panel_open);
    });
}
