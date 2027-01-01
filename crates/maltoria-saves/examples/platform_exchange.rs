//! Producer and consumer run on different CI hosts; the only transfer is the named pack.
//! All simulated game paths, including the receiving installation, live in a fresh sandbox.
use maltoria_saves::{
    identity::{CatalogEntry, EntryKey, Registry, Work},
    pack, restore, *,
};
use std::{collections::BTreeSet, error::Error, fs, io, path::Path};
type Result<T> = std::result::Result<T, Box<dyn Error>>;
const TARGET: &str = "星の軌跡";
const ORIGINAL: &[u8] = b"synthetic slot\0\xfe\x10";
fn deep_dir() -> std::path::PathBuf {
    // > 260 bytes to exercise longer-than-Win32-legacy paths on both hosts,
    // without approaching macOS's kernel absolute-path limit.
    let mut p = std::path::PathBuf::new();
    for i in 0..5 {
        p.push(format!("{i}-{}", "長い道".repeat(7)));
    }
    assert!(p.as_os_str().len() > 260);
    p
}
fn export(root: &Path, dest: &Path) -> Result<()> {
    let repo = Repository::open(root.join("source-store"))?;
    let mut ids = vec![];
    for (idx, title) in ["春灯", TARGET].into_iter().enumerate() {
        let physical = root.join(title);
        fs::create_dir_all(physical.join("空"))?;
        fs::write(
            physical.join("記録.sav"),
            if idx == 1 { ORIGINAL } else { b"not selected" },
        )?;
        if idx == 1 {
            let deep = physical.join(deep_dir());
            fs::create_dir_all(&deep)?;
            fs::write(deep.join("長い保存.sav"), b"long path fixture")?;
        }
        let game = GameIdentity {
            install_id: new_id(),
            set_id: new_id(),
            title: title.into(),
            source: "local".into(),
            backend: "wine".into(),
            ..Default::default()
        };
        let src = Source {
            physical,
            location: Location {
                single_file: false,
                id: new_id(),
                root: "game".into(),
                relative: "save".into(),
                label: "save".into(),
            },
        };
        let s = repo
            .lock()?
            .capture(&game, &[src], Trigger::Manual, false, |_| Ok(()))?
            .snapshot;
        ids.push(s.id);
    }
    pack::export(dest, &pack::select(&repo, &ids)?, &repo)?;
    Ok(())
}
fn import(root: &Path, file: &Path) -> Result<()> {
    let repo = Repository::open(root.join("receiver-store"))?;
    let mut reader = pack::PackReader::open(file)?;
    assert!(reader.is_library());
    assert_eq!(reader.index().len(), 2);
    let info = reader
        .index()
        .iter()
        .find(|i| i.title == TARGET)
        .ok_or("missing fixture game")?
        .clone();
    let ids = reader.import(&info.game_id, &repo)?;
    let s = repo.read_snapshot(&ids[0])?;
    assert_eq!((ids.len(), repo.list_snapshots()?.len()), (1, 1));
    let reg = Registry::read(repo.root())?;
    assert_eq!(reg.installations.len(), 1);
    assert!(reg.installations[0].key.is_none() && reg.installations[0].sets[0].imported_only);
    let bottle = root.join("synthetic-prefix");
    let dest = bottle.join("異なる場所");
    assert!(!bottle.exists());
    fs::create_dir_all(&dest)?;
    fs::write(dest.join("unrelated.txt"), b"remain")?;
    let ctx = CatalogEntry {
        key: EntryKey {
            container: bottle.display().to_string(),
            entry: "new-local-entry".into(),
        },
        container_name: "synthetic-prefix".into(),
        backend: "wine".into(),
        work: Work {
            title: TARGET.into(),
            source: "local".into(),
            ..Default::default()
        },
        scope_path: None,
        account: None,
        executable: None,
        profile_user: None, active_prefix: None, game_directory: Some(bottle.clone()),
    };
    let loc = &s.locations[0].id;
    Registry::update(repo.root(), |reg| {
        reg.bind_catalog(&s.game.set_id, &ctx, Some(&s))?;
        reg.bind_folder(&s.game.set_id, loc, &dest, repo.root())
    })?;
    let uuid = uuid::Uuid::parse_str(loc)?;
    let req = restore::Request {
        game: uuid::Uuid::parse_str(&s.game.install_id)?,
        containers: vec![bottle.clone()],
        allowed_roots: vec![bottle.clone()],
        repository: repo.root().to_owned(),
        exact: false,
        locations: vec![restore::Location {
            id: uuid,
            source: repo.root().join("snapshots").join(format!("{}.json", s.id)),
            target: dest.clone(),
            source_id: None,
            owned_files: BTreeSet::new(),
            sensitive: true,
        }],
    };
    restore::validate_batch(std::slice::from_ref(&req))?;
    let preview = restore::preview(&req)?;
    assert!(!dest.join("記録.sav").exists());
    let approval = restore::Approval {
        confirmed: [uuid].into(),
        sensitive: [uuid].into(),
        remove: BTreeSet::new(),
    };
    // This newly-created synthetic container never starts a runtime.
    restore::apply(&req, &preview, &approval, |container| {
        if container == bottle {
            Ok(())
        } else {
            Err(io::Error::other("out-of-sandbox container"))
        }
    })?;
    assert_eq!(fs::read(dest.join("記録.sav"))?, ORIGINAL);
    assert_eq!(fs::read(dest.join("unrelated.txt"))?, b"remain");
    assert!(dest.join("空").is_dir());
    assert_eq!(
        fs::read(dest.join(deep_dir()).join("長い保存.sav"))?,
        b"long path fixture"
    );
    assert!(repo.audit()?.is_empty());
    Ok(())
}
fn main() -> Result<()> {
    let a: Vec<_> = std::env::args_os().skip(1).collect();
    let [op, path] = a.as_slice() else {
        return Err("expected export|import PATH".into());
    };
    let sandbox = tempfile::tempdir()?;
    let root = sandbox.path().canonicalize()?;
    match op.to_str() {
        Some("export") => export(&root, Path::new(path)),
        Some("import") => import(&root, Path::new(path)),
        _ => Err("expected export or import".into()),
    }
}
