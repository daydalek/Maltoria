use super::*;
use std::fs;

#[test]
fn capture_reads_stable_hard_links_but_rejects_new_links_during_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let saves = root.join("saves");
    fs::create_dir(&saves).unwrap();
    let slot = saves.join("slot");
    let alias = root.join("alias");
    fs::write(&slot, b"save data").unwrap();
    let src = Source {
        location: crate::Location {
            id: crate::new_id(),
            ..Default::default()
        },
        physical: saves,
    };
    fs::hard_link(&slot, &alias).unwrap();
    let mut hashed = false;
    assert!(
        scan(
            std::slice::from_ref(&src),
            &root.join("repo"),
            &mut |p| {
                hashed |= p.stage == Stage::Hash;
                Ok(())
            },
            &mut |_, _, _, _| Ok(())
        )
        .is_ok()
    );
    assert!(hashed);
    fs::remove_file(&alias).unwrap();
    let mut copied = false;
    assert!(
        scan(
            std::slice::from_ref(&src),
            &root.join("repo"),
            &mut |p| {
                if p.stage == Stage::Hash && !alias.exists() {
                    fs::hard_link(&slot, &alias)?;
                }
                Ok(())
            },
            &mut |_, _, _, _| {
                copied = true;
                Ok(())
            }
        )
        .is_err()
    );
    assert!(!copied);
}
