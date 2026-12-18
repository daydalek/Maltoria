use maltoria_saves::{
    Repository, new_id,
    retention::{self, Policy},
};
use std::fs;

#[test]
fn finder_metadata_is_preserved_but_unknown_manifests_still_block_pruning() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repository::open(tmp.path().join("repo")).unwrap();
    let manifests = repo.root().join("snapshots");
    let finder = manifests.join(".DS_Store");
    fs::write(&finder, b"finder").unwrap();
    let plan = retention::review(&repo, Policy::default()).unwrap();
    retention::apply(&repo, &plan).unwrap();
    assert_eq!(fs::read(&finder).unwrap(), b"finder");
    fs::write(manifests.join(".unknown"), b"keep").unwrap();
    assert!(retention::review(&repo, Policy::default()).is_err());
}

#[test]
fn abandoned_private_tree_is_preserved_and_unknown_staging_still_blocks_gc() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repository::open(tmp.path().join("repo")).unwrap();
    let staging = repo.root().join("staging");
    let dir = ".malt-materialize-g1F23a";
    fs::create_dir(staging.join(dir)).unwrap();
    fs::write(staging.join(dir).join("save"), b"preserve").unwrap();
    retention::review(&repo, Policy::default()).unwrap();
    assert!(!staging.join(dir).exists());
    let mut recovered = fs::read_dir(repo.root().join("recovered-staging")).unwrap();
    let bucket = recovered.next().unwrap().unwrap().path();
    assert!(recovered.next().is_none());
    assert_eq!(
        fs::read(bucket.join(dir).join("save")).unwrap(),
        b"preserve"
    );
    fs::create_dir(staging.join(".malt-materialize-other-job")).unwrap();
    assert!(retention::review(&repo, Policy::default()).is_err());
}

#[test]
fn undated_quarantine_gets_a_full_new_grace_period() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repository::open(tmp.path().join("repo")).unwrap();
    let q = repo.root().join("quarantine");
    let nonce = new_id();
    let name = format!("snap-{}", new_id());
    let group = q.join(format!("0_{nonce}"));
    fs::create_dir_all(&group).unwrap();
    fs::write(group.join(&name), b"keep").unwrap();
    let review = retention::review(&repo, Policy::default()).unwrap();
    assert_eq!(review.purge_bytes, 0);
    retention::apply(&repo, &review).unwrap();
    assert!(!group.exists());
    let mut recovered = fs::read_dir(q).unwrap();
    let generation = recovered.next().unwrap().unwrap();
    assert!(recovered.next().is_none());
    let filename = generation.file_name().into_string().unwrap();
    let (stamp, id) = filename.split_once('_').unwrap();
    assert_eq!(id, nonce);
    assert!(stamp.parse::<i64>().unwrap() > 0);
    assert_eq!(fs::read(generation.path().join(name)).unwrap(), b"keep");
    assert_eq!(
        retention::review(&repo, Policy::default())
            .unwrap()
            .purge_bytes,
        0
    );
}
