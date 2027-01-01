use super::*;
use crate::identity::{EntryKey, Work};
use std::fs;

#[test]
fn linked_regular_members_are_discoverable_but_replacements_change_the_review_stamp() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let game = root.join("game");
    let saves = game.join("save");
    fs::create_dir_all(&saves).unwrap();
    let slot = saves.join("slot.sav");
    let other = saves.join("notes.txt");
    fs::write(&slot, b"one").unwrap();
    fs::write(&other, b"abc").unwrap();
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
        profile_user: None, active_prefix: None, game_directory: Some(game),
        scope_path: None,
    };
    let repo = root.join("repo");
    let initial = suggest(&ctx, &repo);
    let candidate = initial
        .iter()
        .find(|c| c.path == saves && !c.single_file)
        .unwrap()
        .clone();
    let mtime = fs::metadata(&other).unwrap().modified().unwrap();
    let replacement = root.join("replacement");
    fs::write(&replacement, b"xyz").unwrap();
    fs::File::open(&replacement)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(mtime))
        .unwrap();
    fs::rename(&replacement, &other).unwrap();
    assert!(!suggest(&ctx, &repo).contains(&candidate));
    fs::hard_link(&other, root.join("alias")).unwrap();
    assert!(
        suggest(&ctx, &repo)
            .iter()
            .any(|c| c.path == saves && !c.single_file)
    );
}
