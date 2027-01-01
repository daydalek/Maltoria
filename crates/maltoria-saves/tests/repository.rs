use maltoria_saves::*;
use std::{fs, io, path::Path};
fn allocated(root: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    fn walk(p: &Path, seen: &mut std::collections::BTreeSet<(u64, u64)>) -> u64 {
        let m = fs::symlink_metadata(p).unwrap();
        if !seen.insert((m.dev(), m.ino())) {
            return 0;
        }
        let mut total = m.blocks() * 512;
        if m.is_dir() {
            for e in fs::read_dir(p).unwrap() {
                total += walk(&e.unwrap().path(), seen);
            }
        }
        total
    }
    walk(root, &mut Default::default())
}
fn setup() -> (tempfile::TempDir, Repository, GameIdentity, Source) {
    let t = tempfile::tempdir().unwrap();
    let repo = Repository::open(t.path().canonicalize().unwrap().join("store")).unwrap();
    let g = GameIdentity {
        install_id: new_id(),
        set_id: new_id(),
        title: "灯".into(),
        backend: "wine".into(),
        ..Default::default()
    };
    let s = Source {
        location: Location {
            single_file: false,
            id: new_id(),
            root: "game".into(),
            relative: "saves".into(),
            label: "saves".into(),
        },
        physical: t.path().canonicalize().unwrap().join("saves"),
    };
    fs::create_dir(&s.physical).unwrap();
    (t, repo, g, s)
}
#[test]
fn abc_full_manifests_are_independent() {
    let (t, r, g, s) = setup();
    let path = &s.physical;
    let bytes = vec![42; 2 << 20];
    fs::write(path.join("slot.bin"), &bytes).unwrap();
    fs::write(path.join("duplicate"), &bytes).unwrap();
    fs::write(path.join("消す"), b"delete me").unwrap();
    fs::create_dir(path.join("空")).unwrap();
    fs::write(path.join("empty"), b"").unwrap();
    let take = || {
        r.lock()
            .unwrap()
            .capture(&g, std::slice::from_ref(&s), Trigger::Manual, false, |_| {
                Ok(())
            })
            .unwrap()
    };
    let baseline = allocated(r.root());
    let a = take();
    let a_disk = allocated(r.root());
    assert_eq!(a.new_bytes, (2 << 20) + 9);
    assert_eq!(a.new_objects, 3);
    fs::write(path.join("slot.bin"), vec![41; 2 << 20]).unwrap();
    let b = take();
    let b_disk = allocated(r.root());
    assert_eq!(b.new_bytes, 2 << 20);
    assert_eq!(b.new_objects, 1);
    fs::rename(path.join("slot.bin"), path.join("移動")).unwrap();
    fs::remove_file(path.join("消す")).unwrap();
    let c = take();
    let c_disk = allocated(r.root());
    eprintln!(
        "Linux/Darwin fixture: scanned logical bytes A/B/C = {}/{}/{}; new raw {} / {} / {}; allocated repository bytes fresh/A/B/C = {baseline}/{a_disk}/{b_disk}/{c_disk}",
        a.scanned, b.scanned, c.scanned, a.new_bytes, b.new_bytes, c.new_bytes
    );
    assert_eq!(c.new_bytes, 0);
    assert_eq!(c.new_objects, 0);
    assert!(!take().created);
    fs::remove_file(
        r.root()
            .join("snapshots")
            .join(format!("{}.json", b.snapshot.id)),
    )
    .unwrap();
    for (o, filename, amount) in [(a, "slot.bin", 42u8), (c, "移動", 41u8)] {
        let v = t.path().canonicalize().unwrap().join(&o.snapshot.id);
        r.materialize(&o.snapshot, &v).unwrap();
        let root = v.join(&s.location.id);
        assert_eq!(
            fs::read(root.join(filename)).unwrap(),
            vec![amount; 2 << 20]
        );
        assert!(root.join("空").is_dir());
        assert_eq!(fs::read(root.join("empty")).unwrap(), b"");
        assert!(r.materialize(&o.snapshot, &v).is_err());
        assert!(!v.join("repo").exists());
    }
    assert!(r.audit().unwrap().is_empty())
}
#[test]
fn cancellation_lock_mutation_and_empty_are_fail_closed() {
    let (t, r, g, s) = setup();
    let path = &s.physical;
    fs::write(path.join("slot"), b"original").unwrap();
    let locked = r.lock().unwrap();
    assert!(r.lock().is_err());
    let first = locked
        .capture(&g, std::slice::from_ref(&s), Trigger::Manual, false, |_| {
            Ok(())
        })
        .unwrap();
    fs::write(path.join("slot"), b"modified").unwrap();
    assert!(
        locked
            .capture(&g, std::slice::from_ref(&s), Trigger::Manual, false, |p| {
                if p.stage == Stage::Write {
                    Err(io::Error::from_raw_os_error(libc::ENOSPC))
                } else {
                    Ok(())
                }
            })
            .is_err()
    );
    let mut changed = false;
    assert!(
        locked
            .capture(&g, std::slice::from_ref(&s), Trigger::Manual, false, |p| {
                if !changed && p.stage == Stage::Verify {
                    fs::write(path.join("slot"), b"another!")?;
                    changed = true
                }
                Ok(())
            })
            .is_err()
    );
    assert_eq!(r.list_snapshots().unwrap().len(), 1);
    fs::remove_file(path.join("slot")).unwrap();
    assert!(
        locked
            .capture(&g, std::slice::from_ref(&s), Trigger::Exit, false, |_| Ok(
                ()
            ))
            .is_err()
    );
    let error = locked
        .capture(&g, std::slice::from_ref(&s), Trigger::Manual, true, |_| {
            Ok(())
        })
        .unwrap_err();
    let approval = error
        .get_ref()
        .unwrap()
        .downcast_ref::<EmptyConfirmation>()
        .unwrap();
    assert!(
        locked
            .capture_confirmed_empty(&g, std::slice::from_ref(&s), approval, |_| Ok(()))
            .is_ok()
    );
    let h = first
        .snapshot
        .entries
        .iter()
        .find_map(|e| e.object.clone())
        .unwrap();
    fs::write(r.object_path(&h).unwrap(), b"corrupt!").unwrap();
    assert_eq!(r.audit().unwrap()[&h], vec![first.snapshot.id.clone()]);
    drop(locked);
    assert!(
        r.materialize(
            &first.snapshot,
            &t.path().canonicalize().unwrap().join("no-partial")
        )
        .is_err()
    );
    assert!(!t.path().canonicalize().unwrap().join("no-partial").exists())
}
fn cp(a: &Path, b: &Path) {
    fs::create_dir(b).unwrap();
    for e in fs::read_dir(a).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            cp(&e.path(), &b.join(e.file_name()))
        } else {
            fs::copy(e.path(), b.join(e.file_name())).unwrap();
        }
    }
}
#[test]
fn migrate_fixed_m0_read_only_damaged_and_rerun() {
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap().join("v0");
    cp(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/m0")
            .as_path(),
        &base,
    );
    let r = Repository::open(t.path().canonicalize().unwrap().join("v1")).unwrap();
    let out = legacy::migrate_all(&r, &base).unwrap();
    assert_eq!(out.damaged.len(), 1, "{:?}", out);
    assert_eq!(out.imported.len(), 3, "{:?}", out);
    let out = legacy::migrate_all(&r, &base).unwrap();
    assert!(out.imported.is_empty());
    assert_eq!(out.existing.len(), 3);
    let expected: serde_json::Value =
        serde_json::from_slice(&fs::read(base.join("expectations.json")).unwrap()).unwrap();
    for row in expected.as_array().unwrap() {
        let name = row["snapshot"].as_str().unwrap();
        let id = name.splitn(3, '-').nth(2).unwrap();
        let s = r.read_snapshot(id).unwrap();
        let dir = t.path().canonicalize().unwrap().join(id);
        r.materialize(&s, &dir).unwrap();
        let old = base.join(row["repo"].as_str().unwrap()).join(name);
        assert!(old.join("manifest.json").is_file());
        for (k, v) in row["bytes_hex"].as_object().unwrap() {
            let (label, path) = k.split_once('/').unwrap();
            let i: usize = label.split('-').next().unwrap().parse().unwrap();
            let b = fs::read(dir.join(&s.locations[i - 1].id).join(path)).unwrap();
            let hex = b.iter().map(|p| format!("{p:02x}")).collect::<String>();
            assert_eq!(hex, v.as_str().unwrap());
            assert_eq!(b, fs::read(old.join(k)).unwrap());
        }
    }
}

#[test]
fn future_dated_import_does_not_hide_new_current_snapshot() {
    let (_t, r, g, s) = setup();
    fs::write(s.physical.join("slot"), b"one").unwrap();
    let lock = r.lock().unwrap();
    let first = lock
        .capture_at(
            &g,
            std::slice::from_ref(&s),
            Trigger::Manual,
            false,
            Some((new_id(), now_ms() + 30000)),
            |_| Ok(()),
        )
        .unwrap();
    fs::write(s.physical.join("slot"), b"two").unwrap();
    let next = lock
        .capture(&g, std::slice::from_ref(&s), Trigger::Manual, false, |_| {
            Ok(())
        })
        .unwrap();
    assert!(next.snapshot.created_ms > first.snapshot.created_ms);
    assert!(
        !lock
            .capture(&g, &[s], Trigger::Exit, false, |_| Ok(()))
            .unwrap()
            .created
    );
}
#[test]
fn rebuild_damaged_index_and_name_corrupt_refs() {
    let (_t, r, g, s) = setup();
    fs::write(s.physical.join("file"), b"test data").unwrap();
    let o = r
        .lock()
        .unwrap()
        .capture(&g, &[s], Trigger::Manual, false, |_| Ok(()))
        .unwrap();
    fs::write(r.root().join("index-v1.json"), b"broken").unwrap();
    assert!(r.rebuild_index().unwrap().healthy());
    let h = o
        .snapshot
        .entries
        .iter()
        .find_map(|x| x.object.as_ref())
        .unwrap();
    fs::remove_file(r.object_path(h).unwrap()).unwrap();
    let bad = new_id();
    fs::write(r.root().join("snapshots").join(format!("{bad}.json")), b"{").unwrap();
    let index = r.rebuild_index().unwrap();
    assert_eq!(index.damaged_objects[h], vec![o.snapshot.id]);
    assert!(index.damaged_manifests.contains_key(&format!("{bad}.json")));
}

#[test]
fn capture_restart_reaps_only_abandoned_staging_and_preserves_last_generation() {
    const CHILD: &str = "MALTORIA_SYNTHETIC_CAPTURE_CRASH_ROOT";
    if let Some(root) = std::env::var_os(CHILD) {
        let tmp = std::path::PathBuf::from(root);
        let repo = Repository::open(tmp.join("store")).unwrap();
        let first = repo.list_snapshots().unwrap().pop().unwrap();
        let source = Source {
            physical: tmp.join("saves"),
            location: first.locations[0].clone(),
        };
        repo.lock()
            .unwrap()
            .capture(&first.game, &[source], Trigger::Manual, false, |p| {
                if p.stage == Stage::Write {
                    // Real subprocess death: no destructors or tempfile cleanup run.
                    std::process::exit(73);
                }
                Ok(())
            })
            .unwrap();
        panic!("child did not reach object write");
    }
    let (tmp, r, g, s) = setup();
    fs::write(s.physical.join("slot"), b"committed").unwrap();
    let first = r
        .lock()
        .unwrap()
        .capture(&g, std::slice::from_ref(&s), Trigger::Manual, false, |_| {
            Ok(())
        })
        .unwrap();
    fs::write(s.physical.join("slot"), vec![3; 256 * 1024]).unwrap();
    let user_stage = r.root().join("staging/unrelated-staging-job");
    fs::write(&user_stage, b"other").unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "capture_restart_reaps_only_abandoned_staging_and_preserves_last_generation",
        ])
        .env(CHILD, tmp.path().canonicalize().unwrap())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(73));
    assert_eq!(r.list_snapshots().unwrap(), [first.snapshot.clone()]);
    assert_eq!(fs::read_dir(r.root().join("staging")).unwrap().count(), 2);
    // Interrupted metadata publications use the same exclusive lock and live
    // in staging, never among the snapshots or objects walked by retention.
    let staging = r.root().join("staging");
    fs::write(staging.join(".cas-manifest-unpublished"), b"{").unwrap();
    fs::write(staging.join(format!("record-{}", new_id())), b"{").unwrap();
    let restarted = Repository::open(r.root()).unwrap();
    let dest = tmp.path().canonicalize().unwrap().join("last-good");
    restarted.materialize(&first.snapshot, &dest).unwrap();
    assert_eq!(
        fs::read(dest.join(&s.location.id).join("slot")).unwrap(),
        b"committed"
    );
    assert_eq!(fs::read_dir(r.root().join("staging")).unwrap().count(), 1);
    assert_eq!(fs::read(user_stage).unwrap(), b"other");
    let new = restarted
        .lock()
        .unwrap()
        .capture(&g, &[s], Trigger::Manual, false, |_| Ok(()))
        .unwrap();
    assert!(new.created && restarted.audit().unwrap().is_empty());
}
#[test]
fn disk_reservation_refuses_write_larger_than_available() {
    let (_t, r, _, _) = setup();
    let free = batch::available_bytes(r.root()).unwrap();
    let err = r
        .lock()
        .unwrap()
        .put_object(io::empty(), &"a".repeat(64), free.saturating_add(1))
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::StorageFull);
    assert!(r.list_snapshots().unwrap().is_empty());
}

#[test]
fn a_foreign_devices_clock_never_drives_local_capture_order() {
    let (_t, repo, game, source) = setup();
    let g = repo.lock().unwrap();
    fs::write(source.physical.join("slot"), b"original").unwrap();
    let first = g
        .capture(
            &game,
            std::slice::from_ref(&source),
            Trigger::Manual,
            false,
            |_| Ok(()),
        )
        .unwrap()
        .snapshot;
    let mut foreign = first.clone();
    foreign.id = new_id();
    foreign.created_ms = now_ms() + 7 * 24 * 60 * 60 * 1000;
    g.publish_snapshot(&foreign).unwrap();
    fs::write(source.physical.join("slot"), b"changed").unwrap();
    let local = g
        .capture(&game, &[source], Trigger::Manual, false, |_| Ok(()))
        .unwrap()
        .snapshot;
    assert!(local.created_ms >= first.created_ms && local.created_ms < foreign.created_ms);
    assert_eq!(repo.read_snapshot(&foreign.id).unwrap(), foreign);
    assert_eq!(repo.list_snapshots().unwrap().last().unwrap().id, local.id);
}

#[test]
fn materialization_publishes_only_outside_the_store_and_never_replaces_a_directory() {
    let (t, r, g, s) = setup();
    fs::write(s.physical.join("slot"), b"gold").unwrap();
    let snap = r
        .lock()
        .unwrap()
        .capture(&g, &[s], Trigger::Manual, false, |_| Ok(()))
        .unwrap()
        .snapshot;
    assert!(
        r.materialize(&snap, &r.root().join("staging/view"))
            .is_err()
    );
    assert!(!r.root().join("staging/view").exists());
    let existing = t.path().join("empty destination");
    fs::create_dir(&existing).unwrap();
    use std::os::unix::fs::MetadataExt;
    let ino = fs::metadata(&existing).unwrap().ino();
    assert_eq!(
        r.materialize(&snap, &existing).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::metadata(&existing).unwrap().ino(), ino);
    assert_eq!(fs::read_dir(existing).unwrap().count(), 0);
}

#[test]
fn ordinary_finder_metadata_is_not_a_library_or_restore_record() {
    let (_t, r, _, _) = setup();
    for n in ["library", "restores"] {
        fs::create_dir_all(r.root().join(n)).unwrap();
        fs::write(r.root().join(n).join(".DS_Store"), b"Finder").unwrap();
    }
    assert!(batch::list(&r).unwrap().is_empty());
    assert!(restore::pending_transactions(r.root()).unwrap().is_empty());
    fs::write(r.root().join("library/invalid"), b"not a manifest").unwrap();
    assert!(batch::list(&r).is_err());
}

#[test]
fn failed_legacy_integrity_check_does_not_register_an_installation() {
    let (t, r, _, _) = setup();
    let key = "a".repeat(64);
    let old = t.path().join(&key);
    let src = old.join(format!("snapshot-1-{}", new_id()));
    fs::create_dir_all(src.join("01-save")).unwrap();
    fs::write(src.join("01-save/slot"), b"fixture").unwrap();
    fs::write(src.join("manifest.json"),serde_json::to_vec(&serde_json::json!({
        "folders":["/historical/save"],"digest":"0".repeat(64),"bytes":7,"automatic":false,"created_ms":1
    })).unwrap()).unwrap();
    assert_eq!(legacy::migrate_entry(&r, &old).unwrap().damaged.len(), 1);
    assert!(
        identity::Registry::read(r.root())
            .unwrap()
            .installations
            .is_empty()
    );
    assert!(r.list_snapshots().unwrap().is_empty());
}
