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
