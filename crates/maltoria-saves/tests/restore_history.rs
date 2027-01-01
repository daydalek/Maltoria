//! Exercise the same manifest-backed path and protected Safety version used by
//! the desktop wizard. No materialized source, native helper, or real saves.
use maltoria_saves::{
    GameIdentity, Location, Repository, Source, Trigger, identity::Registry, restore,
};
use std::{collections::BTreeSet, fs, path::PathBuf};
use uuid::Uuid;

#[test]
fn committed_safety_version_is_readable_and_restorable_through_history() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap();
    let bottle = root.join("bottle");
    let target = bottle.join("game-save");
    fs::create_dir_all(&target).unwrap();
    let repo = Repository::open(root.join("store")).unwrap();
    let game_id = Uuid::new_v4();
    let loc_id = Uuid::new_v4();
    let set_id = Uuid::new_v4().to_string();
    let game = GameIdentity {
        install_id: game_id.to_string(),
        set_id: set_id.clone(),
        title: "Synthetic".into(),
        backend: "wine".into(),
        ..Default::default()
    };
    let location = Location {
        single_file: false,
        id: loc_id.to_string(),
        root: "game".into(),
        relative: "game-save".into(),
        label: "slot".into(),
    };
    Registry::update(repo.root(), |reg| {
        reg.remember_import(&game, std::slice::from_ref(&location))?;
        let ctx = maltoria_saves::identity::CatalogEntry {
            key: maltoria_saves::identity::EntryKey {
                container: bottle.to_str().unwrap().into(),
                entry: "synthetic".into(),
            },
            work: Default::default(),
            container_name: "fixture".into(),
            executable: None,
            profile_user: None, active_prefix: None, game_directory: None,
            backend: game.backend.clone(),
            scope_path: None,
            account: game.account.clone(),
        };
        reg.bind_catalog(&set_id, &ctx, None)?;
        reg.bind_folder(&set_id, &location.id, &target, repo.root())
    })
    .unwrap();
    fs::write(target.join("slot"), b"archived").unwrap();
    let snap = repo
        .lock()
        .unwrap()
        .capture(
            &game,
            &[Source {
                location,
                physical: target.clone(),
            }],
            Trigger::Manual,
            false,
            |_| Ok(()),
        )
        .unwrap()
        .snapshot;
    fs::write(target.join("slot"), b"live before restore").unwrap();
    fs::write(target.join("notes"), b"unmanaged").unwrap();
    fs::write(target.join("notes:local"), b"local-only").unwrap();
    let make = |version: &str| restore::Request {
        game: game_id,
        repository: repo.root().into(),
        containers: vec![bottle.clone()],
        allowed_roots: vec![bottle.clone()],
        locations: vec![restore::Location {
            id: loc_id,
            source: repo
                .root()
                .join("snapshots")
                .join(format!("{version}.json")),
            target: target.clone(),
            source_id: None,
            owned_files: BTreeSet::<PathBuf>::new(),
            sensitive: true,
        }],
        exact: false,
    };
    let approval = restore::Approval {
        confirmed: [loc_id].into(),
        sensitive: [loc_id].into(),
        ..Default::default()
    };
    let first = make(&snap.id);
    let p = restore::preview(&first).unwrap();
    let safety_id = restore::apply(&first, &p, &approval, |_| Ok(()))
        .unwrap()
        .to_string();
    assert_eq!(fs::read(target.join("slot")).unwrap(), b"archived");
    let safety = repo.read_snapshot(&safety_id).unwrap();
    assert_eq!(safety.trigger, Trigger::Safety);
    assert!(!safety.entries.iter().any(|e| e.path == "notes:local"));
    assert_eq!(
        fs::read(
            repo.root()
                .join("restores")
                .join(&safety_id)
                .join("before/0/notes:local")
        )
        .unwrap(),
        b"local-only"
    );
    assert_eq!(safety.game.install_id, game_id.to_string());
    let second = make(&safety_id);
    let p = restore::preview(&second).unwrap();
    restore::apply(&second, &p, &approval, |_| Ok(())).unwrap();
    assert_eq!(
        fs::read(target.join("slot")).unwrap(),
        b"live before restore"
    );
    assert_eq!(fs::read(target.join("notes")).unwrap(), b"unmanaged");
    assert_eq!(fs::read(target.join("notes:local")).unwrap(), b"local-only");
}

#[test]
fn overlapping_physical_ancestors_and_missing_leaves_are_detected_before_writes() {
    use std::os::unix::fs::symlink;
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap();
    let actual = root.join("actual");
    let alias = root.join("alias");
    fs::create_dir(&actual).unwrap();
    symlink(&actual, &alias).unwrap();
    // A symlink destination would separately be rejected by restore. Here it
    // models two names pointing at the same existing directory inode, including
    // filesystems that expose that situation via mounts rather than symlinks.
    assert!(restore::targets_overlap(
        &actual.join("Saves"),
        &alias.join("saves/sub")
    ));
    assert!(restore::targets_overlap(
        &actual.join("Café"),
        &alias.join("cafe\u{301}")
    ));
    assert!(!restore::targets_overlap(
        &actual.join("alpha"),
        &alias.join("beta")
    ));
}
