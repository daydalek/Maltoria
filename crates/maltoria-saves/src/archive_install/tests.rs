use super::*;
use tempfile::TempDir;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn library() -> (TempDir, PathBuf, AtomicBool) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Library");
    fs::create_dir(&root).unwrap();
    (tmp, root, AtomicBool::new(false))
}
fn package(path: &Path, contents: &[(&str, &[u8])]) {
    let mut zip = ZipWriter::new(File::create(path).unwrap());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, bytes) in contents {
        zip.start_file(name.to_string(), options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}
#[test]
fn only_a_valid_encrypted_package_offers_the_explicit_zip_fallback() {
    let (tmp, root, cancel) = library();
    let zip = tmp.path().join("password.zip");
    let bytes: &[u8] = &include!("password-zip.inc");
    fs::write(&zip, bytes).unwrap();
    let result = prepare_archives(std::slice::from_ref(&zip), &root, &cancel).err().unwrap();
    assert!(needs_external_zip(&result));
    assert_eq!(fs::read(&zip).unwrap(), bytes);
    assert!(fs::read_dir(&root).unwrap().next().is_none());

    // A truncated download is not a password prompt / external opener.
    fs::write(&zip, &bytes[..bytes.len() - 10]).unwrap();
    let result = prepare_archives(&[zip], &root, &cancel).err().unwrap();
    assert!(!needs_external_zip(&result));
    assert!(fs::read_dir(&root).unwrap().next().is_none());
}

#[test]
fn prepare_cancel_keeps_input_and_no_install() {
    let (tmp, root, cancel) = library();
    let zip = tmp.path().join("game.zip");
    package(&zip, &[("作品/game.exe", b"MZsynthetic")]);
    let install = prepare_archives(&[zip.clone()], &root, &cancel).unwrap();
    assert_eq!(install.entrypoints(), &[PathBuf::from("作品/game.exe")]);
    assert!(recover_pending(&root).unwrap().is_empty());
    drop(install);
    assert!(zip.is_file());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        prepare_archives(&[zip], &root, &cancel)
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::Interrupted
    );
}
#[test]
fn install_recovers_until_acknowledged_and_does_not_clobber() {
    let (tmp, root, cancel) = library();
    let zip = tmp.path().join("game.zip");
    package(
        &zip,
        &[
            ("作品/game.exe", b"MZsynthetic"),
            ("作品/data.bin", b"data"),
        ],
    );
    fs::create_dir(root.join("Existing")).unwrap();
    fs::write(root.join("Existing/save.dat"), b"old-owned-by-player").unwrap();
    let install = prepare_archives(&[zip.clone()], &root, &cancel).unwrap();
    assert!(
        install
            .commit("existing", Path::new("作品/game.exe"))
            .is_err()
    );
    assert_eq!(
        fs::read(root.join("Existing/save.dat")).unwrap(),
        b"old-owned-by-player"
    );
    let install = prepare_archives(&[zip.clone()], &root, &cancel).unwrap();
    assert!(install.commit("New", Path::new("作品/data.bin")).is_err());
    let install = prepare_archives(&[zip.clone()], &root, &cancel).unwrap();
    let installed = install.commit("New", Path::new("作品/game.exe")).unwrap();
    assert_eq!(fs::read(installed.entrypoint()).unwrap(), b"MZsynthetic");
    assert_eq!(
        fs::read(installed.directory().join("作品/data.bin")).unwrap(),
        b"data"
    );
    let pending = recover_pending(&root).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].transaction_id(), installed.transaction_id());
    pending[0].finish_registration().unwrap();
    installed.finish_registration().unwrap();
    assert!(recover_pending(&root).unwrap().is_empty());
    assert!(installed.entrypoint().is_file() && zip.is_file());
}
#[test]
fn independent_zip_and_out_of_order_byte_split_form_one_install() {
    let (tmp, root, cancel) = library();
    let original = tmp.path().join("original.zip");
    package(
        &original,
        &[("vn/game.exe", b"MZfixture"), ("vn/data.txt", b"data")],
    );
    let bytes = fs::read(original).unwrap();
    let split: Vec<_> = bytes
        .chunks(bytes.len().div_ceil(3))
        .enumerate()
        .map(|(i, block)| {
            let p = tmp.path().join(format!("game.zip.{:03}", i + 1));
            fs::write(&p, block).unwrap();
            p
        })
        .collect();
    let addon = tmp.path().join("addon.zip");
    package(&addon, &[("vn/addon.txt", b"add")]);
    let mut sources = split.into_iter().rev().collect::<Vec<_>>();
    sources.push(addon);
    let prepared = prepare_archives(&sources, &root, &cancel).unwrap();
    let install = prepared
        .commit("Combined", Path::new("vn/game.exe"))
        .unwrap();
    assert_eq!(
        fs::read(install.directory().join("vn/addon.txt")).unwrap(),
        b"add"
    );
    assert!(sources.iter().all(|p| p.is_file()));
    sources.remove(1);
    assert!(prepare_archives(&sources, &root, &cancel).is_err());
}
#[test]
fn external_folder_import_keeps_originals_and_rejects_aliases() {
    let (tmp, root, cancel) = library();
    let source = tmp.path().join("Extracted");
    fs::create_dir_all(source.join("sub/empty")).unwrap();
    fs::write(source.join("sub/game.exe"), b"MZsynthetic").unwrap();
    std::os::unix::fs::symlink("sub/game.exe", source.join("extra")).unwrap();
    assert!(prepare_directory(&source, &root, &cancel).is_err());
    fs::remove_file(source.join("extra")).unwrap();
    fs::hard_link(source.join("sub/game.exe"), source.join("duplicate.exe")).unwrap();
    assert!(prepare_directory(&source, &root, &cancel).is_err());
    fs::remove_file(source.join("duplicate.exe")).unwrap();
    let install = prepare_directory(&source, &root, &cancel)
        .unwrap()
        .commit("Imported", Path::new("sub/game.exe"))
        .unwrap();
    assert!(install.directory().join("sub/empty").is_dir());
    assert_eq!(
        fs::read(source.join("sub/game.exe")).unwrap(),
        b"MZsynthetic"
    );
    assert!(prepare_directory(&root, &root, &cancel).is_err());
}
#[test]
fn ambiguity_never_publishes_a_new_install() {
    let (tmp, root, cancel) = library();
    let one = tmp.path().join("one.zip");
    let two = tmp.path().join("two.zip");
    package(&one, &[("Game/game.exe", b"MZsynthetic")]);
    package(&two, &[("game/asset.bin", b"data")]);
    assert!(prepare_archives(&[one, two], &root, &cancel).is_err());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
}

#[test]
fn a_reviewed_stage_survives_destination_collision_and_recovers_by_exact_transaction() {
    let (tmp, root, cancel) = library();
    let zip = tmp.path().join("data.zip");
    package(&zip, &[("Game.exe", b"MZsynthetic")]);
    fs::create_dir(root.join("Taken")).unwrap();
    fs::write(root.join("Taken/original"), b"keep").unwrap();
    let prepared = prepare_archives(&[zip], &root, &cancel).unwrap();
    let id = prepared.transaction_id();
    let exe = Path::new("Game.exe");
    assert_eq!(
        prepared.try_commit("Taken", exe).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert!(recover_transaction(&root, id).unwrap().is_none());
    let committed = prepared.try_commit("Available", exe).unwrap();
    assert_eq!(
        recover_transaction(&root, id).unwrap().unwrap().directory(),
        committed.directory()
    );
    assert!(
        recover_transaction(&root, uuid::Uuid::new_v4())
            .unwrap()
            .is_none()
    );
    committed.finish_registration().unwrap();
    assert!(recover_transaction(&root, id).unwrap().is_none());
    assert_eq!(fs::read(root.join("Taken/original")).unwrap(), b"keep");
}

#[test]
fn only_created_unchanged_content_can_be_removed_or_committed() {
    let (tmp, root, cancel) = library();
    let zip = tmp.path().join("game.zip");
    package(
        &zip,
        &[("Game.exe", b"MZoriginal"), ("Assets.dat", b"resources")],
    );
    for change in ["insert", "remove", "replace"] {
        let prepared = prepare_archives(std::slice::from_ref(&zip), &root, &cancel).unwrap();
        let stage = root.join(format!(
            ".maltoria-archive-stage-{}",
            prepared.transaction_id()
        ));
        let asset = stage.join("Assets.dat");
        match change {
            "insert" => fs::write(stage.join("unknown"), b"external").unwrap(),
            "remove" => fs::remove_file(&asset).unwrap(),
            _ => fs::write(&asset, b"different").unwrap(),
        }
        assert!(prepared.commit("Game", Path::new("Game.exe")).is_err());
        assert!(!root.join("Game").exists());
        if change == "insert" {
            assert_eq!(fs::read(stage.join("unknown")).unwrap(), b"external");
        }
        if change == "replace" {
            assert_eq!(fs::read(asset).unwrap(), b"different");
        }
    }
}
#[test]
fn staged_output_receipt_binds_imported_bytes_even_with_live_metadata() {
    use transaction::{output_snapshot, remove_output, staged_output_snapshot};

    let (tmp, library, cancel) = library();
    let output = tmp.path().join("output");
    fs::create_dir_all(output.join("data")).unwrap();
    fs::write(output.join("Game.exe"), b"MZgame").unwrap();
    let asset = output.join("data/asset");
    fs::write(&asset, b"original").unwrap();
    fs::write(output.join(".DS_Store"), b"finder").unwrap();
    let prepared = prepare_directory(&output, &library, &cancel).unwrap();
    let root = Root::open(&output).unwrap();
    let snapshot = |stage| staged_output_snapshot(&root.fd, root.mount, &[], stage);
    let (metadata, receipt) = snapshot(None).unwrap();
    assert!(receipt.is_none());
    let live = output_snapshot(&root.fd, root.mount, &[]).unwrap();
    assert_eq!(snapshot(Some(&prepared.stage)).unwrap(), (metadata, Some(live)));
    // Legacy metadata-only receipts must not authorize deletion.
    assert!(remove_output(&root.fd, root.mount, metadata).is_err());

    fs::write(&asset, b"modified").unwrap();
    // Both hashes now use the *same* current timestamps, even on precise filesystems.
    let (_, receipt) = snapshot(Some(&prepared.stage)).unwrap();
    let current = output_snapshot(&root.fd, root.mount, &[]).unwrap();
    assert_ne!(receipt, Some(current));
    assert!(remove_output(&root.fd, root.mount, receipt.unwrap()).is_err());
    assert_eq!(fs::read(&asset).unwrap(), b"modified");
    assert!(output.join("Game.exe").exists());

    fs::rename(&asset, output.join("data/other")).unwrap();
    assert!(snapshot(Some(&prepared.stage)).is_err());
    fs::rename(output.join("data/other"), &asset).unwrap();
    fs::remove_file(&asset).unwrap();
    assert!(snapshot(Some(&prepared.stage)).is_err());
}

#[test]
fn clone_hashing_observes_cancellation_between_chunks() {
    let cancel = AtomicBool::new(false);
    struct Reader<'a>(&'a AtomicBool);
    impl Read for Reader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            assert!(!self.0.swap(true, Ordering::Relaxed));
            Ok(buf.len())
        }
    }
    let result = stream_exact(&mut Reader(&cancel), &mut io::sink(), MAX_FILE, &cancel);
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
}

#[test]
fn dropping_directory_install_preserves_same_size_edits() {
    let (tmp, root, cancel) = library();
    let source = tmp.path().join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("Game.exe"), b"MZgame").unwrap();
    let prepared = prepare_directory(&source, &root, &cancel).unwrap();
    let exe = root.join(prepared.stage.path_leaf()).join("Game.exe");
    fs::write(&exe, b"MZedit").unwrap();
    drop(prepared);
    assert_eq!(fs::read(exe).unwrap(), b"MZedit");
}

#[test]
fn receipt_rejects_changed_executable_even_in_original_directory() {
    let (tmp, root, cancel) = library();
    let zip = tmp.path().join("game.zip");
    package(&zip, &[("Game.exe", b"MZoriginal")]);
    let install = prepare_archives(&[zip], &root, &cancel)
        .unwrap()
        .commit("Game", Path::new("Game.exe"))
        .unwrap();
    fs::rename(install.entrypoint(), tmp.path().join("old")).unwrap();
    fs::write(install.entrypoint(), b"MZreplaced").unwrap();
    assert!(recover_transaction(&root, install.transaction_id()).is_err());
    assert!(install.finish_registration().is_err());
}

#[test]
fn busy_library_preserves_retryable_stage() {
    let (tmp, root, cancel) = library();
    let zip = tmp.path().join("game.zip");
    package(&zip, &[("Game.exe", b"MZoriginal")]);
    let p = prepare_archives(&[zip], &root, &cancel).unwrap();
    let lock = File::open(&root).unwrap();
    lock.try_lock().unwrap();
    assert_eq!(
        p.try_commit("Game", Path::new("Game.exe"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(p.is_unpublished());
    drop(lock);
    p.commit("Game", Path::new("Game.exe"))
        .unwrap()
        .finish_registration()
        .unwrap();
}

#[test]
fn zip_paths_and_link_entries_are_rejected_before_extraction() {
    let (tmp, root, cancel) = library();
    let path = tmp.path().join("unsafe.zip");
    for name in [
        "../outside.dat",
        tmp.path().join("outside.dat").to_str().unwrap(),
        "link",
    ] {
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        let options = SimpleFileOptions::default();
        zip.start_file("Game.exe", options).unwrap();
        zip.write_all(b"MZfixture").unwrap();
        if name == "link" {
            zip.add_symlink(name, "Game.exe", options).unwrap();
        } else {
            zip.start_file(name, options).unwrap();
            zip.write_all(b"extra").unwrap();
        }
        zip.finish().unwrap();
        assert!(prepare_archives(std::slice::from_ref(&path), &root, &cancel).is_err());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        assert!(!tmp.path().join("outside.dat").exists());
    }
}

#[test]
fn cleanup_rechecks_for_publication_under_library_lock() {
    let (tmp, root, cancel) = library();
    let zip = tmp.path().join("game.zip");
    package(&zip, &[("Game.exe", b"MZoriginal")]);
    let prepared = prepare_archives(&[zip], &root, &cancel).unwrap();
    let id = prepared.transaction_id();
    let proof = prepared.registration_proof(Path::new("Game.exe")).unwrap();
    assert!(recover_transaction(&root, id).unwrap().is_none());
    assert!(discard_unpublished(&root, id, "Game.exe", &proof).is_err());
    let install = prepared.commit("Game", Path::new("Game.exe")).unwrap();
    assert!(discard_unpublished(&root, id, "Game.exe", &proof).is_err());
    assert!(recover_transaction(&root, id).unwrap().is_some());
    install.finish_registration().unwrap();
}

#[test]
fn metadata_only_reservation_requires_a_real_clone() {
    struct TightBudget;
    impl StagingBudget for TightBudget {
        fn reserve(&mut self, _: u64, payload: u64, overhead: u64,
                   _: &mut dyn FnMut() -> io::Result<u64>) -> io::Result<()> {
            assert!(overhead > 0);
            if payload == 0 { Ok(()) } else { Err(staged_space_full()) }
        }
        fn begin_file(&mut self, bytes: u64) -> io::Result<()> {
            assert_eq!(bytes, 0);
            Ok(())
        }
    }
    let (tmp, root, cancel) = library();
    let source = tmp.path().join("source");
    fs::create_dir(&source).unwrap();
    let exe = source.join("game.exe");
    fs::write(&exe, b"MZgame").unwrap();
    let file = File::open(&exe).unwrap();
    let parent = File::open(tmp.path()).unwrap();
    let (_, supported) = reflink::create(&file, &parent, "probe").unwrap();
    let root = root.canonicalize().unwrap();
    let m = root.metadata().unwrap();
    let result = prepare_directory_at_with_budget(
        &source, &root, (m.dev(), m.ino()), &cancel, &mut TightBudget,
    );
    if supported {
        let stage = result.unwrap();
        assert_eq!(stage.entrypoints(), &[PathBuf::from("game.exe")]);
    } else {
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::StorageFull);
    }
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    let archive = tmp.path().join("game.zip");
    package(&archive, &[("game.exe", b"MZgame")]);
    let result = prepare_archives_at_with_budget(
        &[archive], &root, (m.dev(), m.ino()), &cancel, &mut TightBudget,
    );
    assert_eq!(result.err().unwrap().kind(), io::ErrorKind::StorageFull);
}
