//! Exercise the public discovery → pin → snapshot → restore path without game files.
use maltoria_saves::{Repository, Trigger, discovery, identity, restore};
use std::{fs, os::unix::fs::symlink, path::Path};
use uuid::Uuid;

#[test]
fn loose_bgi_file_roundtrips_without_claiming_the_game_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let bottle = base.join("bottle");
    let game = bottle.join("Forest");
    fs::create_dir_all(&game).unwrap();
    let file = game.join("BGI.GDB");
    let sibling = game.join("assets.gdb");
    fs::write(&file, b"archived progress").unwrap();
    fs::write(&sibling, b"not a save").unwrap();
    fs::write(game.join("start.exe"), b"MZ").unwrap();
    symlink(&sibling, game.join("redirect.sav")).unwrap();
    let ctx = identity::CatalogEntry {
        key: identity::EntryKey {
            container: bottle.display().to_string(),
            entry: "forest".into(),
        },
        work: identity::Work {
            title: "Forest".into(),
            ..Default::default()
        },
        container_name: "fixture".into(),
        executable: None,
        profile_user: None, active_prefix: None, game_directory: Some(game.clone()),
        backend: "wine".into(),
        scope_path: None,
        account: None,
    };
    let repo = Repository::open(base.join("repo")).unwrap();
    let suggestions = discovery::suggest(&ctx, repo.root());
    assert_eq!(suggestions.len(), 1);
    assert_eq!((&suggestions[0].path, suggestions[0].files), (&file, 1));
    let picked = std::slice::from_ref(&file);
    assert!(identity::resolve_picked(repo.root(), &ctx, picked, picked, false).is_err());
    let (owner, sources) =
        identity::resolve_picked(repo.root(), &ctx, picked, picked, true).unwrap();
    let bound = &sources[0].location;
    assert!(bound.single_file);
    assert_eq!((&*bound.root, &*bound.relative), ("game", "BGI.GDB"));
    assert_eq!(
        identity::current(repo.root(), &ctx).unwrap().unwrap().1,
        [file.clone()]
    );
    let snap = repo
        .lock()
        .unwrap()
        .capture(&owner, &sources, Trigger::Manual, false, |_| Ok(()))
        .unwrap()
        .snapshot;
    assert_eq!(snap.entries.len(), 1);
    assert_eq!(snap.entries[0].path, "");
    assert!(snap.entries[0].object.is_some());
    // No file-root manifest can carry a sibling or descendant payload.
    let mut invalid = snap.clone();
    let mut extra = invalid.entries[0].clone();
    extra.path = "sibling".into();
    invalid.entries.push(extra);
    assert!(invalid.validate().is_err());
    let id: Uuid = bound.id.parse().unwrap();
    let request = |version: &str| restore::Request {
        game: owner.install_id.parse().unwrap(),
        containers: vec![bottle.clone()],
        repository: repo.root().into(),
        allowed_roots: vec![game.clone()],
        exact: false,
        locations: vec![restore::Location {
            id,
            target: file.clone(),
            sensitive: true,
            source: repo
                .root()
                .join("snapshots")
                .join(format!("{version}.json")),
            source_id: None,
            owned_files: Default::default(),
        }],
    };
    let approval = restore::Approval {
        confirmed: [id].into(),
        sensitive: [id].into(),
        ..Default::default()
    };
    let apply = |version: &str| {
        let req = request(version);
        let preview = restore::preview(&req).unwrap();
        assert_eq!(preview.changes().len(), 1);
        assert_eq!(preview.changes()[0].path, Path::new(""));
        restore::apply(&req, &preview, &approval, |_| Ok(())).unwrap()
    };
    fs::write(&file, b"current progress").unwrap();
    let safety = apply(&snap.id);
    assert_eq!(fs::read(&file).unwrap(), b"archived progress");
    assert_eq!(
        repo.read_snapshot(&safety.to_string()).unwrap().trigger,
        Trigger::Safety
    );
    apply(&safety.to_string());
    assert_eq!(fs::read(&file).unwrap(), b"current progress");
    fs::remove_file(&file).unwrap();
    apply(&snap.id);
    assert_eq!(fs::read(&file).unwrap(), b"archived progress");
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    fs::write(file.join("unrelated"), b"must stay out").unwrap();
    assert!(
        repo.lock()
            .unwrap()
            .capture(&owner, &sources, Trigger::Exit, false, |_| Ok(()))
            .is_err()
    );
    assert!(identity::resolve_current(repo.root(), &ctx, std::slice::from_ref(&file)).is_err());
    assert!(restore::preview(&request(&snap.id)).is_err());
    assert_eq!(fs::read(file.join("unrelated")).unwrap(), b"must stay out");
    assert_eq!(fs::read(sibling).unwrap(), b"not a save");
}

// Users with a previously pinned global file can add UserData without losing
// the original binding. Both locations must restore from the same snapshot.
#[test]
fn added_slots_restore_with_existing_single_file_and_safety_backup() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let bottle = base.join("bottle");
    let game = bottle.join("Forest");
    fs::create_dir_all(&game).unwrap();
    let file = game.join("BGI.GDB");
    fs::write(&file, b"archived progress").unwrap();
    let ctx = identity::CatalogEntry {
        key: identity::EntryKey {
            container: bottle.display().to_string(),
            entry: "forest".into(),
        },
        work: identity::Work {
            title: "Forest".into(),
            ..Default::default()
        },
        container_name: "fixture".into(),
        executable: None,
        profile_user: None, active_prefix: None, game_directory: Some(game.clone()),
        backend: "wine".into(),
        scope_path: None,
        account: None,
    };
    let repo = Repository::open(base.join("repo")).unwrap();
    let picked = std::slice::from_ref(&file);
    let (_, original_sources) =
        identity::resolve_picked(repo.root(), &ctx, picked, picked, true).unwrap();
    assert_eq!(original_sources.len(), 1);
    assert!(original_sources[0].location.single_file);
    let original_id = original_sources[0].location.id.clone();

    let slots = file.with_file_name("UserData");
    let slot = slots.join("Forest001.sud");
    fs::create_dir(&slots).unwrap();
    fs::write(&slot, b"slot").unwrap();
    let (owner, sources) = identity::resolve_picked(
        repo.root(),
        &ctx,
        &[file.to_owned(), slots.clone()],
        std::slice::from_ref(&slots),
        false,
    )
    .unwrap();
    assert_eq!(sources.len(), 2);
    let file_source = sources.iter().find(|s| s.physical == file).unwrap();
    assert!(file_source.location.single_file);
    assert_eq!(file_source.location.id, original_id);
    let snap = repo
        .lock()
        .unwrap()
        .capture(&owner, &sources, Trigger::Manual, false, |_| Ok(()))
        .unwrap()
        .snapshot;
    let file_id: Uuid = original_id.parse().unwrap();
    let slot_id: Uuid = sources
        .iter()
        .find(|s| s.physical == slots)
        .unwrap()
        .location
        .id
        .parse()
        .unwrap();
    let source = repo
        .root()
        .join("snapshots")
        .join(format!("{}.json", snap.id));
    let mut request = restore::Request {
        game: owner.install_id.parse().unwrap(),
        containers: vec![bottle],
        repository: repo.root().into(),
        allowed_roots: vec![game],
        exact: false,
        locations: [(file_id, file.clone()), (slot_id, slots)]
            .into_iter()
            .map(|(id, target)| restore::Location {
                id,
                target,
                sensitive: true,
                source: source.clone(),
                source_id: None,
                owned_files: Default::default(),
            })
            .collect(),
    };
    let approval = restore::Approval {
        confirmed: [file_id, slot_id].into(),
        sensitive: [file_id, slot_id].into(),
        ..Default::default()
    };
    fs::write(&file, b"new global").unwrap();
    fs::write(&slot, b"new slot").unwrap();
    let preview = restore::preview(&request).unwrap();
    let safety = restore::apply(&request, &preview, &approval, |_| Ok(())).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"archived progress");
    assert_eq!(fs::read(&slot).unwrap(), b"slot");
    let safety_snapshot = repo.read_snapshot(&safety.to_string()).unwrap();
    assert_eq!(safety_snapshot.trigger, Trigger::Safety);
    assert_eq!(safety_snapshot.locations.len(), 2);

    let safety_source = repo.root().join("snapshots").join(format!("{safety}.json"));
    for location in &mut request.locations {
        location.source = safety_source.clone();
    }
    let preview = restore::preview(&request).unwrap();
    restore::apply(&request, &preview, &approval, |_| Ok(())).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"new global");
    assert_eq!(fs::read(&slot).unwrap(), b"new slot");
}
