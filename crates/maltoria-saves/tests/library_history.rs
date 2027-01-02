use maltoria_saves::{
    batch::{self, Options, Reason, Status, Target},
    retention::{self, Mark, Policy},
    *,
};
use std::{
    collections::HashSet,
    fs, io,
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::tempdir;

fn fixture(root: &std::path::Path, i: usize) -> (GameIdentity, Source) {
    let src = root.canonicalize().unwrap().join(format!("game{i}"));
    fs::create_dir(&src).unwrap();
    fs::write(src.join("slot1"), format!("game data {i}")).unwrap();
    (
        GameIdentity {
            title: format!("ゲーム{i}"),
            set_id: new_id(),
            install_id: new_id(),
            backend: "wine".into(),
            ..Default::default()
        },
        Source {
            location: Location {
                single_file: false,
                id: new_id(),
                root: "custom".into(),
                label: "セーブ".into(),
                relative: String::new(),
            },
            physical: src,
        },
    )
}
#[test]
fn hundred_configured_games_one_changed_one_offline_and_metadata_only() {
    let tmp = tempdir().unwrap();
    let repo = Repository::open(tmp.path().join("repo")).unwrap();
    let mut targets = (0..100)
        .map(|i| {
            let (g, s) = fixture(tmp.path(), i);
            Target {
                game: g,
                sources: Ok(vec![s]),
            }
        })
        .collect::<Vec<_>>();
    let canceled = AtomicBool::new(false);
    let run = |ts: &[Target]| {
        batch::run(
            &repo,
            ts,
            &Options::default(),
            &canceled,
            |_| Ok(()),
            |_, _, _| {},
        )
        .unwrap()
    };
    let first = run(&targets);
    assert!(first.complete());
    assert_eq!(first.items.len(), 100);
    targets[0].sources = Err(Reason::Offline);
    fs::write(
        targets[1].sources.as_ref().unwrap()[0]
            .physical
            .join("slot1"),
        b"one changed save",
    )
    .unwrap();
    targets[2]
        .game
        .bindings
        .insert("unknown-service".into(), "001234".into());
    let second = run(&targets);
    assert!(!second.complete());
    assert_eq!(second.retry_sets(), [targets[0].game.set_id.clone()]);
    assert_eq!(second.items[0].status, Status::Previous);
    assert_eq!(second.items[0].snapshot_ms, first.items[0].snapshot_ms);
    assert_eq!(second.items[0].snapshot_id, first.items[0].snapshot_id);
    assert_eq!(second.items[1].status, Status::Captured);
    assert_eq!(second.items[2].status, Status::Unchanged);
    assert_eq!(second.items[2].game.bindings["unknown-service"], "001234");
    assert_eq!(
        second
            .items
            .iter()
            .filter(|i| i.status == Status::Unchanged)
            .count(),
        98
    );
    assert_eq!(second.items.iter().map(|i| i.new_bytes).sum::<u64>(), 16);
    assert_eq!(batch::list(&repo).unwrap().len(), 2);
    assert_eq!(repo.list_snapshots().unwrap().len(), 101);
    let canceled = AtomicBool::new(false);
    let err = batch::run(
        &repo,
        &targets,
        &Options::default(),
        &canceled,
        |_| Ok(()),
        |_, _, _| canceled.store(true, Ordering::Release),
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    assert_eq!(batch::list(&repo).unwrap().len(), 2);
}
#[test]
fn suspicious_growth_requires_specific_confirmation_and_never_lifts_hard_limit() {
    let t = tempdir().unwrap();
    let repo = Repository::open(t.path().join("repo")).unwrap();
    let (g, s) = fixture(t.path(), 0);
    let ts = [Target {
        game: g.clone(),
        sources: Ok(vec![s.clone()]),
    }];
    let run = |confirm_large| {
        batch::run_reviewed(
            &repo,
            &ts,
            &Options { confirm_large },
            &AtomicBool::new(false),
            |_| Ok(()),
            |_, _, _| {},
        )
        .unwrap()
    };
    assert!(run(Default::default()).0.complete());
    for i in 0..501 {
        fs::write(s.physical.join(format!("save{i}")), b"x").unwrap();
    }
    let (batch, first) = run(Default::default());
    assert_eq!(batch.items[0].reason, Some(Reason::Growth));
    // Excessive post-review growth beyond the drift margin still requires fresh approval.
    for i in 0..(batch::WARNING_MAX_EXTRA_NODES + 8) {
        fs::write(s.physical.join(format!("excess-slot-{i}")), b"added").unwrap();
    }
    let (batch, second) = run(first);
    assert_eq!(batch.items[0].reason, Some(Reason::Growth));
    let new_root = t.path().join("replacement");
    fs::rename(&s.physical, &new_root).unwrap();
    fs::create_dir(&s.physical).unwrap();
    fs::write(s.physical.join("slot1"), b"x").unwrap();
    assert_eq!(
        run(second.clone()).0.items[0].reason,
        Some(Reason::ReadError)
    );
    for p in fs::read_dir(&new_root).unwrap() {
        let p = p.unwrap();
        fs::copy(p.path(), s.physical.join(p.file_name())).unwrap();
    }
    let (batch, third) = run(second);
    assert_eq!(batch.items[0].reason, Some(Reason::Growth));
    // Modest incidental growth (e.g. a small game log or extra slot) stays covered by approval.
    fs::write(s.physical.join("incidental.log"), b"small log update").unwrap();
    assert!(run(third.clone()).0.complete());
    fs::File::create(s.physical.join("large"))
        .unwrap()
        .set_len((1 << 30) + 1)
        .unwrap();
    assert_eq!(run(third).0.items[0].reason, Some(Reason::Unsafe));
}
#[test]
fn fail_closed_and_two_phase_quarantine_preserve_all_references() {
    let tmp = tempdir().unwrap();
    let repo = Repository::open(tmp.path().join("repo")).unwrap();
    let (g, source) = fixture(tmp.path(), 0);
    let input = source.physical.join("slot1");
    let mut stamp = now_ms() - 1000;
    let mut capture = |body: &[u8], why: Trigger| {
        stamp += 1;
        fs::write(&input, body).unwrap();
        repo.lock()
            .unwrap()
            .capture_at(
                &g,
                std::slice::from_ref(&source),
                why,
                false,
                Some((new_id(), stamp)),
                |_| Ok(()),
            )
            .unwrap()
            .snapshot
    };
    let dead = capture(b"discard after seven days", Trigger::Exit);
    let pinned = capture(b"pinned", Trigger::Exit);
    retention::annotate(
        &repo,
        &pinned.id,
        Mark {
            pinned: true,
            note: "ending A".into(),
        },
    )
    .unwrap();
    let manual = capture(b"manual", Trigger::Manual);
    let safety = capture(b"before restore", Trigger::Safety);
    let referenced = capture(b"library", Trigger::Exit);
    let b = batch::run(
        &repo,
        &[Target {
            game: g.clone(),
            sources: Ok(vec![source.clone()]),
        }],
        &Options::default(),
        &AtomicBool::new(false),
        |_| Ok(()),
        |_, _, _| {},
    )
    .unwrap();
    assert_eq!(b.items[0].snapshot_id.as_ref(), Some(&referenced.id));
    let latest = capture(b"latest", Trigger::Exit);
    let review = || retention::review(&repo, Policy { keep_automatic: 0 });
    let r = review().unwrap();
    assert_eq!(r.snapshot_ids, [dead.id.clone()]);
    assert_eq!(r.object_ids.len(), 1);
    assert!(r.quarantine_bytes > 0);
    assert_eq!(r.purge_bytes, 0);
    let guard = repo.lock().unwrap();
    assert!(review().is_err());
    drop(guard);
    let journal = repo.root().join("restores").join(new_id());
    fs::create_dir_all(&journal).unwrap();
    fs::write(journal.join("pending.json"), b"{}").unwrap();
    assert!(review().is_err());
    fs::remove_file(journal.join("pending.json")).unwrap();
    fs::write(
        repo.root()
            .join("library")
            .join(format!("{}.json", new_id())),
        b"broken",
    )
    .unwrap();
    assert!(retention::apply(&repo, &r).is_err());
    assert_eq!(repo.list_snapshots().unwrap().len(), 6);
    for e in fs::read_dir(repo.root().join("library")).unwrap() {
        let p = e.unwrap().path();
        if fs::read(&p).unwrap() == b"broken" {
            fs::remove_file(p).unwrap();
        }
    }
    let survive = repo
        .object_path(
            safety
                .entries
                .iter()
                .find_map(|e| e.object.as_ref())
                .unwrap(),
        )
        .unwrap();
    fs::rename(&survive, tmp.path().join("aside")).unwrap();
    assert!(review().is_err());
    fs::rename(tmp.path().join("aside"), &survive).unwrap();
    retention::annotate(
        &repo,
        &dead.id,
        Mark {
            pinned: true,
            note: "".into(),
        },
    )
    .unwrap();
    assert!(retention::apply(&repo, &r).is_err());
    retention::annotate(&repo, &dead.id, Mark::default()).unwrap();
    retention::apply(&repo, &review().unwrap()).unwrap();
    assert!(repo.read_snapshot(&dead.id).is_err());
    let r = review().unwrap();
    assert!(r.object_ids.is_empty());
    assert_eq!(r.purge_bytes, 0);
    let base = repo.root().join("quarantine");
    let group = fs::read_dir(&base).unwrap().next().unwrap().unwrap().path();
    fs::rename(
        &group,
        base.join(format!(
            "{}_{}",
            now_ms() - retention::QUARANTINE_MS - 5000,
            new_id()
        )),
    )
    .unwrap();
    let r = review().unwrap();
    assert!(r.purge_bytes > 0);
    retention::apply(&repo, &r).unwrap();
    assert_eq!(fs::read_dir(&base).unwrap().count(), 0);
    for (s, want) in [
        (pinned, b"pinned".as_slice()),
        (manual, b"manual"),
        (safety, b"before restore"),
        (referenced, b"library"),
        (latest, b"latest"),
    ] {
        let dst = tmp.path().join(&s.id);
        repo.materialize(&s, &dst).unwrap();
        assert_eq!(
            fs::read(dst.join(&source.location.id).join("slot1")).unwrap(),
            want
        );
    }
}

#[test]
fn shared_prefix_coalesces_content_not_ownership_and_invalidates_on_mutation() {
    let tmp = tempdir().unwrap();
    let repo = Repository::open(tmp.path().join("repo")).unwrap();
    let (g1, s1) = fixture(tmp.path(), 1);
    let (g2, mut s2) = fixture(tmp.path(), 2);
    s2.physical = s1.physical.clone();
    // The fast path for the second player shares only content, not chronology.
    let safety_time = now_ms() + 10_000;
    repo.lock()
        .unwrap()
        .capture_at(
            &g2,
            std::slice::from_ref(&s2),
            Trigger::Safety,
            false,
            Some((new_id(), safety_time)),
            |_| Ok(()),
        )
        .unwrap();
    let targets = vec![
        Target {
            game: g1.clone(),
            sources: Ok(vec![s1.clone()]),
        },
        Target {
            game: g2.clone(),
            sources: Ok(vec![s2.clone()]),
        },
    ];
    let c = AtomicBool::new(false);
    let mut hash_passes = HashSet::new();
    let b = batch::run(
        &repo,
        &targets,
        &Options::default(),
        &c,
        |_| Ok(()),
        |i, _, p| {
            if p.stage == Stage::Hash {
                hash_passes.insert(i);
            }
        },
    )
    .unwrap();
    assert_eq!(hash_passes, HashSet::from([0]));
    assert_eq!(b.items[1].scanned, 0);
    assert_eq!(b.items[0].observed_ms, b.items[1].observed_ms);
    assert_ne!(b.items[0].snapshot_id, b.items[1].snapshot_id);
    for (i, (s, g)) in [(&s1, &g1), (&s2, &g2)].into_iter().enumerate() {
        let snap = repo
            .read_snapshot(b.items[i].snapshot_id.as_ref().unwrap())
            .unwrap();
        assert_eq!(snap.game, *g);
        if i == 1 {
            assert!(snap.created_ms > safety_time);
        }
        let root = tmp.path().join(format!("restore{i}"));
        repo.materialize(&snap, &root).unwrap();
        assert_eq!(
            fs::read(root.join(&s.location.id).join("slot1")).unwrap(),
            b"game data 1"
        );
    }
    let mut changed = false;
    let mut hash_passes = HashSet::new();
    let b = batch::run(
        &repo,
        &targets,
        &Options::default(),
        &c,
        |g| {
            if g.set_id == g2.set_id && !changed {
                fs::write(s2.physical.join("slot1"), b"game data 2").unwrap();
                changed = true;
            }
            Ok(())
        },
        |i, _, p| {
            if p.stage == Stage::Hash {
                hash_passes.insert(i);
            }
        },
    )
    .unwrap();
    assert_eq!(hash_passes, HashSet::from([0, 1]));
    assert_eq!(b.items[0].status, Status::Unchanged);
    assert_eq!(b.items[1].status, Status::Captured);
}

#[test]
fn a_conflicting_owner_cannot_publish_a_broken_library_manifest() {
    let t = tempdir().unwrap();
    let r = Repository::open(t.path().join("repo")).unwrap();
    let (mut g, source) = fixture(t.path(), 0);
    let run = |g: GameIdentity| {
        batch::run(
            &r,
            &[Target {
                game: g,
                sources: Ok(vec![source.clone()]),
            }],
            &Options::default(),
            &AtomicBool::new(false),
            |_| Ok(()),
            |_, _, _| {},
        )
    };
    let original = run(g.clone()).unwrap();
    g.install_id = new_id();
    assert!(run(g).is_err());
    let history = batch::list(&r).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, original.id);
}

#[test]
fn automatic_retention_keeps_undated_imports_without_displacing_local_history() {
    let tmp = tempdir().unwrap();
    let repo = Repository::open(tmp.path().join("repo")).unwrap();
    let (game, source) = fixture(tmp.path(), 0);
    let save = |stamp| {
        repo.lock()
            .unwrap()
            .capture_at(
                &game,
                std::slice::from_ref(&source),
                Trigger::Exit,
                false,
                Some((new_id(), stamp)),
                |_| Ok(()),
            )
            .unwrap()
            .snapshot
    };
    let old = save(1);
    let current = save(now_ms());
    let foreign = save(i64::MAX);
    let review = retention::review(&repo, Policy { keep_automatic: 1 }).unwrap();
    assert_eq!(review.snapshot_ids, [old.id]);
    assert!(repo.read_snapshot(&current.id).is_ok());
    assert_eq!(
        repo.read_snapshot(&foreign.id).unwrap().created_ms,
        i64::MAX
    );
}
