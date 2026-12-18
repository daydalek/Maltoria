use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use maltoria_saves::{Repository, Trigger, pack::*};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/pack_fixtures")
        .join(name)
}
fn hex(x: &[u8]) -> String {
    format!("{:x}", Sha256::digest(x))
}
fn uint(b: &[u8]) -> usize {
    u64::from_le_bytes(b.try_into().unwrap()) as usize
}
fn outsider(t: &Path) -> Repository {
    Repository::open(t.join("offline-repository")).unwrap()
}
fn rebuild(
    path: &Path,
    mutate: impl FnOnce(&mut Value),
    mutate_index: impl FnOnce(&mut Value),
    tail: &[u8],
) {
    let file = fs::read(fixture("v1.maltsave")).unwrap();
    let end = file.len() - 48;
    let at = end - uint(&file[end..end + 8]);
    let mut idx: Value = serde_json::from_slice(&file[at..end]).unwrap();
    let mut inner = vec![];
    GzDecoder::new(&file[8..at])
        .read_to_end(&mut inner)
        .unwrap();
    let len = uint(&inner[..8]);
    let mut m: Value = serde_json::from_slice(&inner[8..8 + len]).unwrap();
    mutate(&mut m);
    let man = serde_json::to_vec(&m).unwrap();
    let mut raw = (man.len() as u64).to_le_bytes().to_vec();
    raw.extend(&man);
    raw.extend(&inner[8 + len..]);
    let mut zip = GzEncoder::new(vec![], Compression::fast());
    zip.write_all(&raw).unwrap();
    let mut compressed = zip.finish().unwrap();
    compressed.extend(tail);
    let g = &mut idx["games"][0];
    g["compressed_bytes"] = json!(compressed.len());
    g["raw_bytes"] = json!(raw.len());
    g["sha256"] = json!(hex(&compressed));
    mutate_index(&mut idx);
    let trailer = serde_json::to_vec(&idx).unwrap();
    let mut out = b"MALTSAV1".to_vec();
    out.extend(compressed);
    out.extend(&trailer);
    out.extend((trailer.len() as u64).to_le_bytes());
    out.extend(Sha256::digest(&trailer));
    out.extend(b"MALTIDX1");
    fs::write(path, out).unwrap();
}
#[test]
fn independent_reference_offline_select_one_despite_other_corruption() {
    let t = tempfile::tempdir().unwrap();
    let r = outsider(t.path());
    let p = t.path().join("library");
    fs::copy(fixture("v1.maltbackup"), &p).unwrap();
    let mut b = fs::read(&p).unwrap();
    let list = PackReader::open(&p).unwrap().index().to_vec();
    assert_eq!(list.len(), 2);
    let first = &list[0];
    let second = &list[1];
    b[first.offset as usize] = 0;
    fs::write(&p, b).unwrap();
    let mut reader = PackReader::open(&p).unwrap();
    assert!(reader.import(&first.game_id, &r).is_err());
    assert!(r.list_snapshots().unwrap().is_empty());
    let standalone = t.path().join("second.maltsave");
    reader.extract(&second.game_id, &standalone).unwrap();
    let before = fs::read(&standalone).unwrap();
    assert!(reader.extract(&second.game_id, &standalone).is_err());
    assert_eq!(fs::read(&standalone).unwrap(), before);
    let mut single = PackReader::open(&standalone).unwrap();
    assert!(!single.is_library());
    let ids = single.import(&second.game_id, &r).unwrap();
    single.import(&second.game_id, &r).unwrap();
    let s = r.read_snapshot(&ids[0]).unwrap();
    assert_eq!(s.game.set_id, second.game_id);
    assert_eq!(s.created_ms, 111);
    assert_eq!(s.trigger, Trigger::LegacyExit);
    assert_eq!(s.game.bindings["unknown"], "001");
    assert_eq!(
        fs::read(r.object_path(&hex(b"second\n")).unwrap()).unwrap(),
        b"second\n"
    );
    assert!(!r.object_path(&hex(b"first\n")).unwrap().exists());
    assert_eq!(fs::read_dir(t.path()).unwrap().count(), 3); // packs and repository only
}
#[test]
fn explicit_history_preflight_publish_roundtrip() {
    let t = tempfile::tempdir().unwrap();
    let r = outsider(t.path());
    let mut input = PackReader::open(&fixture("v1.maltsave")).unwrap();
    let id = input.index()[0].game_id.clone();
    let ids = input.import(&id, &r).unwrap();
    let mut v = r.read_snapshot(&ids[0]).unwrap();
    v.id = maltoria_saves::new_id();
    v.created_ms = 222;
    r.lock().unwrap().publish_snapshot(&v).unwrap();
    let sel = select(&r, &[v.id.clone()]).unwrap();
    let pre = preflight(&sel, &r).unwrap();
    assert!(pre.missing.is_empty());
    let p = t.path().join("one");
    export(&p, &sel, &r).unwrap();
    assert_eq!(PackReader::open(&p).unwrap().index()[0].versions.len(), 1);
    let multi = select(&r, &[ids[0].clone(), v.id.clone()]).unwrap();
    let p = t.path().join("two");
    export(&p, &multi, &r).unwrap();
    assert_eq!(PackReader::open(&p).unwrap().index()[0].versions.len(), 2);
    fs::remove_file(r.object_path(&hex(b"first\n")).unwrap()).unwrap();
    assert_eq!(preflight(&sel, &r).unwrap().missing.len(), 1);
    let mut incomplete = sel.clone();
    incomplete[0].snapshot_ids.push(maltoria_saves::new_id());
    assert_eq!(preflight(&incomplete, &r).unwrap().missing.len(), 2);
    let absent = t.path().join("unpublished");
    assert!(export(&absent, &sel, &r).is_err());
    assert!(!absent.exists());
}
#[test]
fn invalid_content_never_publishes_a_snapshot() {
    let t = tempfile::tempdir().unwrap();
    let r = outsider(t.path());
    let p = t.path().join("bad");
    let reject = |p: &Path| {
        if let Ok(mut reader) = PackReader::open(p) {
            let id = reader.index()[0].game_id.clone();
            assert!(reader.import(&id, &r).is_err());
        }
        assert!(r.list_snapshots().unwrap().is_empty());
        assert_eq!(fs::read_dir(r.root().join("objects")).unwrap().count(), 0);
    };
    for name in [
        "../escape",
        "/usr/file",
        "C:/tmp",
        "\\\\host\\a",
        "nul.sav",
        "dir:stream",
        "x/y",
        "a.",
    ] {
        rebuild(
            &p,
            |m| m["snapshots"][0]["entries"][1]["path"] = json!(name),
            |_| {},
            &[],
        );
        reject(&p);
    }
    for (a, b) in [
        ("a", "A"),
        ("é", "e\u{301}"),
        ("Straße", "STRASSE"),
        ("x", "x"),
    ] {
        rebuild(
            &p,
            |m| {
                let es = m["snapshots"][0]["entries"].as_array_mut().unwrap();
                es[1]["path"] = json!(a);
                let mut e = es[1].clone();
                e["path"] = json!(b);
                es.push(e);
            },
            |_| {},
            &[],
        );
        reject(&p);
    }
    for kind in ["symlink", "fifo", "device", "hardlink"] {
        rebuild(
            &p,
            |m| m["snapshots"][0]["entries"][1]["kind"] = json!(kind),
            |_| {},
            &[],
        );
        reject(&p);
    }
    rebuild(&p, |m| m["required"] = json!(["unsupported"]), |_| {}, &[]);
    reject(&p);
    rebuild(&p, |_| {}, |i| i["required"] = json!(["unsupported"]), &[]);
    reject(&p);
    rebuild(&p, |_| {}, |i| i["games"][0]["raw_bytes"] = json!(8), &[]);
    reject(&p);
    rebuild(
        &p,
        |_| {},
        |i| i["games"][0]["offset"] = json!(u64::MAX),
        &[],
    );
    reject(&p);
    rebuild(&p, |_| {}, |_| {}, b"second stream or junk");
    reject(&p);
    rebuild(
        &p,
        |m| m["snapshots"][0]["entries"][1]["object"] = json!("f".repeat(64)),
        |_| {},
        &[],
    );
    reject(&p);
    rebuild(
        &p,
        |m| m["snapshots"][0]["game"]["container_label"] = json!("/Users/private"),
        |_| {},
        &[],
    );
    reject(&p);
}

#[test]
fn batch_preserves_unavailable_and_does_not_autobind() {
    use maltoria_saves::batch::{Batch, Item, Reason, Status};
    let t = tempfile::tempdir().unwrap();
    let r = outsider(t.path());
    let mut input = PackReader::open(&fixture("v1.maltsave")).unwrap();
    let id = input.index()[0].game_id.clone();
    let ids = input.import(&id, &r).unwrap();
    let registry = maltoria_saves::identity::Registry::read(r.root()).unwrap();
    assert!(registry.installations[0].key.is_none());
    assert!(
        registry.installations[0].sets[0].locations[0]
            .physical
            .is_none()
    );
    let s = r.read_snapshot(&ids[0]).unwrap();
    let mut other = s.game.clone();
    other.set_id = maltoria_saves::new_id();
    other.install_id = maltoria_saves::new_id();
    let b = Batch {
        version: 1,
        created_ms: 234,
        elapsed_ms: 15,
        id: maltoria_saves::new_id(),
        items: vec![
            Item {
                game: s.game.clone(),
                snapshot_id: Some(s.id.clone()),
                snapshot_ms: Some(s.created_ms),
                status: Status::Previous,
                reason: Some(Reason::Running),
                scanned: 0,
                observed_ms: Some(234),
                new_bytes: 0,
            },
            Item {
                game: other,
                snapshot_id: None,
                snapshot_ms: None,
                status: Status::Skipped,
                reason: Some(Reason::Missing),
                scanned: 0,
                observed_ms: Some(234),
                new_bytes: 0,
            },
        ],
    };
    let p = t.path().join("batch");
    export_batch(&p, &b, &r).unwrap();
    let pack = PackReader::open(&p).unwrap();
    assert!(pack.is_library());
    assert_eq!(pack.index().len(), 1);
    let carried = pack.batch().unwrap();
    assert_eq!(carried.id, b.id);
    assert_eq!(carried.items.len(), 2);
    assert_eq!(carried.items[1].reason, Some(Reason::Missing));
    let mut wrong = b;
    wrong.items[0].game.install_id = maltoria_saves::new_id();
    let p = t.path().join("bad");
    assert!(export_batch(&p, &wrong, &r).is_err());
    assert!(!p.exists());
}

#[test]
fn malformed_limits_fail_closed() {
    let t = tempfile::tempdir().unwrap();
    let r = outsider(t.path());
    let p = t.path().join("limits");
    let rejects = |p: &Path| {
        if let Ok(mut reader) = PackReader::open(p) {
            let id = reader.index()[0].game_id.clone();
            assert!(reader.import(&id, &r).is_err());
        }
        assert!(r.list_snapshots().unwrap().is_empty());
    };
    rebuild(
        &p,
        |_| {},
        |i| i["games"][0]["raw_bytes"] = json!(u64::MAX),
        &[],
    );
    rejects(&p);
    rebuild(
        &p,
        |m| m["snapshots"][0]["entries"][1]["path"] = json!(vec!["x"; 65].join("/")),
        |_| {},
        &[],
    );
    rejects(&p);
    rebuild(
        &p,
        |m| {
            let es = m["snapshots"][0]["entries"].as_array_mut().unwrap();
            let mut e = es[1].clone();
            for i in 0..9999 {
                e["path"] = json!(format!("extra-{i}"));
                es.push(e.clone());
            }
        },
        |_| {},
        &[],
    );
    rejects(&p);
    rebuild(
        &p,
        |_| {},
        |i| {
            let g = i["games"][0].clone();
            i["games"].as_array_mut().unwrap().push(g)
        },
        &[],
    );
    rejects(&p);
}

/// Two processes, distinct HOME/cwd, and no source repository. The receiver
/// gets only an archive produced by the independent fixture writer.
#[test]
fn second_profile_process_imports_one_game_without_installation() {
    const CHILD: &str = "MALTSAVE_FIXTURE_RECEIVER";
    if std::env::var_os(CHILD).is_some() {
        let home = std::env::current_dir().unwrap();
        let repo = outsider(&home);
        let mut reader = PackReader::open(&home.join("transfer.maltbackup")).unwrap();
        let g = reader.index()[1].clone();
        reader.import(&g.game_id, &repo).unwrap();
        assert_eq!(repo.list_snapshots().unwrap().len(), 1);
        assert!(!repo.object_path(&hex(b"first\n")).unwrap().exists());
        assert_eq!(fs::read_dir(home).unwrap().count(), 2);
        return;
    }
    let receiving = tempfile::tempdir().unwrap();
    fs::copy(
        fixture("v1.maltbackup"),
        receiving.path().join("transfer.maltbackup"),
    )
    .unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("second_profile_process_imports_one_game_without_installation")
        .current_dir(receiving.path())
        .env_clear()
        .env("HOME", receiving.path())
        // A valid import needs no writable system temporary file: object
        // payloads stream directly into the repository after bounded verification.
        .env("TMPDIR", receiving.path().join("no-system-temp"))
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
}
