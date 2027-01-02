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

#[test]
fn additive_continuation_classification_allows_non_destructive_adds_and_flags_risks() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().canonicalize().unwrap();
    let bottle = root.join("bottle");
    let game_dir = bottle.join("game");
    let save_dir = game_dir.join("Save");
    fs::create_dir_all(&save_dir).unwrap();
    let repo = Repository::open(root.join("store")).unwrap();
    let ctx = maltoria_saves::identity::CatalogEntry {
        key: maltoria_saves::identity::EntryKey {
            container: bottle.display().to_string(),
            entry: "vn-additive".into(),
        },
        work: maltoria_saves::identity::Work {
            title: "Additive VN".into(),
            original_title: Some("Additive VN".into()),
            bindings: [("vndb".into(), "v999".into())].into(),
            ..Default::default()
        },
        container_name: "Default".into(),
        executable: None,
        game_directory: Some(game_dir.clone()),
        profile_user: None,
        active_prefix: Some(bottle.clone()),
        backend: "wine".into(),
        scope_path: None,
        account: None,
    };

    // Capture a clean cloud snapshot containing `slot01.sav`.
    let src_dir = root.join("source-device-save");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(src_dir.join("slot01.sav"), b"cloud-save").unwrap();
    let foreign_game = GameIdentity {
        install_id: Uuid::new_v4().to_string(),
        set_id: Uuid::new_v4().to_string(),
        ..maltoria_saves::identity::presets::lookup_identity(&ctx)
    };
    let loc_id = Uuid::new_v4();
    let snap = repo
        .lock()
        .unwrap()
        .capture(
            &foreign_game,
            &[Source {
                location: Location {
                    single_file: false,
                    id: loc_id.to_string(),
                    root: "game".into(),
                    relative: "Save".into(),
                    label: "Save".into(),
                },
                physical: src_dir.clone(),
            }],
            Trigger::Manual,
            false,
            |_| Ok(()),
        )
        .unwrap()
        .snapshot;

    let build_preview = |snap: &maltoria_saves::Snapshot,
                         ctx: &maltoria_saves::identity::CatalogEntry| {
        let proposal = maltoria_saves::identity::presets::for_review(
            repo.root(),
            ctx,
            &snap.clone().into(),
        )
        .unwrap();
        let owner = Uuid::parse_str(&proposal.game.install_id).unwrap();
        let req = restore::Request {
            game: owner,
            repository: repo.root().into(),
            containers: vec![bottle.clone()],
            allowed_roots: proposal.locations.iter().map(|m| m.allowed.clone()).collect(),
            exact: false,
            locations: proposal
                .locations
                .iter()
                .map(|m| restore::Location {
                    id: Uuid::parse_str(&m.local.id).unwrap(),
                    source_id: Some(Uuid::parse_str(&m.source.id).unwrap()),
                    source: repo.root().join("snapshots").join(format!("{}.json", snap.id)),
                    target: m.physical.clone(),
                    owned_files: BTreeSet::new(),
                    sensitive: true,
                })
                .collect(),
        };
        let preview = restore::preview_for_binding(&req, &proposal).unwrap();
        (proposal, preview)
    };

    // 1. Existing unmanaged local file `config.ini` + brand-new cloud `slot01.sav` -> SafeAdditive!
    fs::write(save_dir.join("config.ini"), b"volume=100").unwrap();
    let (proposal, preview) = build_preview(&snap, &ctx);
    assert!(preview.has_existing_files());
    assert!(preview.is_purely_additive());
    assert_eq!(
        preview.counts(),
        restore::ChangeCounts {
            add: 1,
            replace: 0,
            keep: 2,
            remove: 0
        }
    );
    assert_eq!(
        preview.classify_continuation(&snap, &proposal),
        restore::ContinuationSafety::SafeAdditive
    );
    assert!(preview.is_safe_additive_continuation(&snap, &proposal));

    // 2. Conflicting local `slot01.sav` -> NeedsReview(ReplacesExistingFiles).
    fs::write(save_dir.join("slot01.sav"), b"local-progress").unwrap();
    let (proposal, preview) = build_preview(&snap, &ctx);
    assert!(!preview.is_purely_additive());
    assert_eq!(
        preview.classify_continuation(&snap, &proposal),
        restore::ContinuationSafety::NeedsReview(restore::ReviewReason::ReplacesExistingFiles)
    );
    fs::remove_file(save_dir.join("slot01.sav")).unwrap();

    // 3. Candidate-only title match -> NeedsReview(CandidateMatch).
    let mut candidate_ctx = ctx.clone();
    candidate_ctx.work.bindings.clear();
    candidate_ctx.work.original_title = Some("Additive VN Deluxe".into());
    let (proposal, preview) = build_preview(&snap, &candidate_ctx);
    assert_eq!(
        preview.classify_continuation(&snap, &proposal),
        restore::ContinuationSafety::NeedsReview(restore::ReviewReason::CandidateMatch)
    );

    // 4. Executable payload -> NeedsReview(ExecutablePayload) even when purely additive.
    fs::write(src_dir.join("patch.exe"), b"MZ").unwrap();
    let exe_snap = repo
        .lock()
        .unwrap()
        .capture(
            &foreign_game,
            &[Source {
                location: Location {
                    single_file: false,
                    id: loc_id.to_string(),
                    root: "game".into(),
                    relative: "Save".into(),
                    label: "Save".into(),
                },
                physical: src_dir.clone(),
            }],
            Trigger::Manual,
            false,
            |_| Ok(()),
        )
        .unwrap()
        .snapshot;
    let (proposal, preview) = build_preview(&exe_snap, &ctx);
    assert!(preview.is_purely_additive());
    assert_eq!(
        preview.classify_continuation(&exe_snap, &proposal),
        restore::ContinuationSafety::NeedsReview(restore::ReviewReason::ExecutablePayload)
    );
}

