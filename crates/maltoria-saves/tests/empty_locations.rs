use maltoria_saves::{
    EmptyConfirmation, GameIdentity, Location, Repository, Source, Trigger,
    batch::{self, Options, Reason, Status, Target},
    new_id,
};
use std::{fs, io, path::Path, sync::atomic::AtomicBool};

fn game() -> GameIdentity {
    GameIdentity {
        install_id: new_id(),
        set_id: new_id(),
        backend: "wine".into(),
        title: "Fixture".into(),
        ..Default::default()
    }
}
fn source(root: &Path, label: &str) -> Source {
    let physical = root.join(label);
    fs::create_dir(&physical).unwrap();
    Source {
        location: Location {
            single_file: false,
            id: new_id(),
            root: "custom".into(),
            relative: label.into(),
            label: label.into(),
        },
        physical,
    }
}
fn approval(e: &io::Error) -> &EmptyConfirmation {
    e.get_ref().unwrap().downcast_ref().unwrap()
}

#[test]
fn losing_one_populated_location_needs_a_fresh_specific_manual_confirmation() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = Repository::open(root.join("repo")).unwrap();
    let game = game();
    let roots = [source(&root, "a"), source(&root, "b"), source(&root, "new")];
    for s in &roots[..2] {
        fs::write(s.physical.join("slot"), b"save").unwrap();
    }
    let first = repo
        .lock()
        .unwrap()
        .capture(&game, &roots, Trigger::Manual, false, |_| Ok(()))
        .unwrap();
    assert!(first.created); // a new empty sibling is not an error
    fs::remove_file(roots[0].physical.join("slot")).unwrap();
    let e = repo
        .lock()
        .unwrap()
        .capture(&game, &roots, Trigger::Exit, false, |_| Ok(()))
        .unwrap_err();
    assert_eq!(approval(&e).locations(), &[roots[0].location.clone()]);
    assert_eq!(approval(&e).sources(), &roots[..1]);
    let inspected = repo.inspect(&game, &roots, |_| Ok(())).unwrap_err();
    assert_eq!(approval(&inspected), approval(&e));
    assert_eq!(repo.list_snapshots().unwrap().len(), 1);

    // A second location emptying invalidates the displayed single-location request.
    fs::remove_file(roots[1].physical.join("slot")).unwrap();
    let next = repo
        .lock()
        .unwrap()
        .capture_confirmed_empty(&game, &roots, approval(&e), |_| Ok(()))
        .unwrap_err();
    assert_eq!(approval(&next).locations().len(), 3);
    assert_eq!(repo.list_snapshots().unwrap().len(), 1);
    fs::write(roots[1].physical.join("slot"), b"updated sibling").unwrap();
    let result = repo
        .lock()
        .unwrap()
        .capture_confirmed_empty(&game, &roots, approval(&e), |_| Ok(()))
        .unwrap();
    assert!(result.created);
    assert!(
        result
            .snapshot
            .entries
            .iter()
            .any(|entry| { entry.location_id == roots[1].location.id && entry.object.is_some() })
    );
    assert_eq!(repo.list_snapshots().unwrap().len(), 2);
    assert!(
        repo.lock()
            .unwrap()
            .capture_confirmed_empty(&game, &roots, approval(&e), |_| Ok(()))
            .is_err()
    );
}

#[test]
fn first_wholly_empty_set_does_not_publish_until_confirmed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = Repository::open(root.join("repo")).unwrap();
    let game = game();
    let roots = [source(&root, "a"), source(&root, "b")];
    let e = repo
        .lock()
        .unwrap()
        .capture(&game, &roots, Trigger::Manual, false, |_| Ok(()))
        .unwrap_err();
    assert_eq!(approval(&e).locations().len(), 2);
    assert!(repo.list_snapshots().unwrap().is_empty());
    assert!(
        repo.lock()
            .unwrap()
            .capture_confirmed_empty(&game, &roots, approval(&e), |_| Ok(()))
            .unwrap()
            .created
    );
}

#[test]
fn batch_remapping_checks_each_sets_baseline_even_when_using_shared_capture() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = Repository::open(root.join("repo")).unwrap();
    let old_game = game();
    let old_roots = [source(&root, "A"), source(&root, "B")];
    for s in &old_roots {
        fs::write(s.physical.join("slot"), b"save").unwrap();
    }
    let old = repo
        .lock()
        .unwrap()
        .capture(&old_game, &old_roots, Trigger::Manual, false, |_| Ok(()))
        .unwrap();
    fs::remove_file(old_roots[0].physical.join("slot")).unwrap();
    let mut fresh = old_roots.clone();
    for s in &mut fresh {
        s.location.id = new_id();
    }
    let run = |targets: &[Target], observed: &mut Vec<usize>| {
        batch::run(
            &repo,
            targets,
            &Options::default(),
            &AtomicBool::new(false),
            |_| Ok(()),
            |i, _, _| observed.push(i),
        )
        .unwrap()
    };
    let previous = Target {
        game: old_game,
        sources: Ok(old_roots.to_vec()),
    };
    let mut only_previous = Vec::new();
    let trial = run(std::slice::from_ref(&previous), &mut only_previous);
    assert!(!only_previous.is_empty()); // ordinary scan follows same policy
    assert_eq!(trial.items[0].status, Status::Previous);
    assert_eq!(trial.items[0].reason, Some(Reason::EmptyLocation));
    let mut seen = Vec::new();
    let b = run(
        &[
            Target {
                game: game(),
                sources: Ok(fresh.to_vec()),
            },
            previous,
        ],
        &mut seen,
    );
    assert!(!seen.is_empty()); // first target scanned; second uses shared result
    assert!(seen.iter().all(|&i| i == 0));
    assert_eq!(b.items[0].status, Status::Captured);
    assert_eq!(b.items[1].status, Status::Previous);
    assert_eq!(b.items[1].reason, Some(Reason::EmptyLocation));
    assert_eq!(
        b.items[1].snapshot_id.as_deref(),
        Some(old.snapshot.id.as_str())
    );
    assert!(b.items[1].observed_ms.is_none());
    assert_eq!(repo.list_snapshots().unwrap().len(), 2);
}

#[test]
fn independently_opened_repositories_contend_for_the_same_lock_in_this_process() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("repo");
    let first = Repository::open(&path).unwrap();
    let second = Repository::open(&path).unwrap();
    let held = first.lock().unwrap();
    assert!(second.lock().is_err());
    drop(held);
    assert!(second.lock().is_ok());
}

#[test]
fn library_never_falls_back_to_another_account_or_the_previous_backend() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = Repository::open(root.join("repo")).unwrap();
    let mut current = game();
    current.account = Some("10000".into());
    let s = source(&root, "slots");
    fs::write(s.physical.join("slot"), b"save").unwrap();
    let before = repo
        .lock()
        .unwrap()
        .capture(
            &current,
            std::slice::from_ref(&s),
            Trigger::Manual,
            false,
            |_| Ok(()),
        )
        .unwrap();
    let run = |game, sources| {
        batch::run(
            &repo,
            &[Target { game, sources }],
            &Options::default(),
            &AtomicBool::new(false),
            |_| Ok(()),
            |_, _, _| {},
        )
    };
    let mut other = current.clone();
    other.account = Some("20000".into());
    assert!(run(other, Err(Reason::Offline)).is_err());
    assert!(batch::list(&repo).unwrap().is_empty());

    // A catalog rebind can keep history from the old backend. That history
    // must not prevent capturing the now-pinned backend or be used as fallback.
    current.backend = "adv-run-shared".into();
    let absent = run(current.clone(), Err(Reason::Offline)).unwrap();
    assert_eq!(absent.items[0].status, Status::Skipped);
    assert!(absent.items[0].snapshot_id.is_none());
    let after = run(current, Ok(vec![s])).unwrap();
    assert_eq!(after.items[0].status, Status::Captured);
    assert_ne!(
        after.items[0].snapshot_id.as_deref(),
        Some(before.snapshot.id.as_str())
    );
}

#[test]
fn status_comparison_ignores_the_writer_lock_and_reports_live_changes() {
    use maltoria_saves::Inspection;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = Repository::open(root.join("repo")).unwrap();
    let sources = [source(&root, "a")];
    let slot = sources[0].physical.join("slot");
    fs::write(&slot, b"save").unwrap();
    let lock = repo.lock().unwrap();
    let id = lock
        .capture(&game(), &sources, Trigger::Manual, false, |_| Ok(()))
        .unwrap()
        .snapshot
        .id;
    let compare = || repo.compare(&id, &sources, |_| Ok(())).unwrap();
    assert_eq!(compare(), Inspection::Current);
    fs::write(&slot, b"more").unwrap();
    assert_eq!(compare(), Inspection::Changed);
    fs::remove_file(&slot).unwrap();
    assert_eq!(compare(), Inspection::Empty);
    drop(lock);
    assert_eq!(repo.list_snapshots().unwrap().len(), 1);
}
