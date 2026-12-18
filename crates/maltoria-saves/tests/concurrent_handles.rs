//! Two independently opened descriptions in the same process must contend,
//! just as separate clients do. Run on both hosted kernels and their native
//! temporary filesystems; this is not a claim about arbitrary network volumes.
use maltoria_saves::Repository;
use std::io::ErrorKind;

#[test]
fn independent_repository_handles_in_one_process_are_mutually_exclusive() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("library");
    let first = Repository::open(&root).unwrap();
    let second = Repository::open(&root).unwrap();
    let other = Repository::open(fixture.path().join("other-library")).unwrap();
    let held = first.lock().unwrap();
    assert!(matches!(second.lock(), Err(ref e) if e.kind() == ErrorKind::WouldBlock));
    let independent = other.lock().unwrap();
    // Releasing an unrelated directory or a failed contender cannot release the holder.
    drop(independent);
    let third = Repository::open(&root).unwrap();
    assert!(matches!(third.lock(), Err(ref e) if e.kind() == ErrorKind::WouldBlock));
    drop(held);
    let next = second.lock().unwrap();
    assert!(matches!(first.lock(), Err(ref e) if e.kind() == ErrorKind::WouldBlock));
    drop(next);
    assert!(third.lock().is_ok());
}
