//! Production-library boundary: crate-internal synthetic fixtures can test
//! the engine, but the externally linked product cannot originate a move.
use maltoria_saves::archive_install::{prepare_directory, local_removal::{LocalRemoval, Protection, physical_removal_available}};
use std::{fs, io, os::unix::fs::MetadataExt, path::Path, sync::atomic::AtomicBool};
use uuid::Uuid;

#[test]
fn production_ownership_and_an_inactive_container_are_not_global_exclusivity() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let container = root.join("container");
    let library = root.join("library");
    let input = root.join("input");
    for dir in [&container, &library, &input] { fs::create_dir(dir).unwrap(); }
    fs::write(input.join("Game.exe"), b"MZsynthetic").unwrap();
    let committed = prepare_directory(&input, &library, &AtomicBool::new(false)).unwrap()
        .commit("Game", Path::new("Game.exe")).unwrap();
    let meta = fs::metadata(&container).unwrap();
    let owner = committed.completed_ownership(
        Uuid::new_v4(), &container, (meta.dev(), meta.ino()), "folder:fixture:actual".to_owned(),
    ).unwrap();
    assert!(!physical_removal_available());
    let blocked = LocalRemoval::stage_checked(&owner, &Protection::default(), || {
        panic!("unproved global ownership must stop before any runtime or filesystem work");
    }).err().unwrap();
    assert_eq!(blocked.kind(), io::ErrorKind::Unsupported);
    assert!(fs::read_dir(&container).unwrap().next().is_none());
    assert_eq!(fs::read(owner.executable()).unwrap(), b"MZsynthetic");
}
