//! Persist snapshot IDs for the destination selected at capture time. The queue
//! contains no credentials or live source paths and survives app restarts.
use super::*;
use crate::cloud_archive::{atomic_json, read_json};
use maltoria_saves::Repository;
use std::{collections::BTreeSet, path::Path};

fn queue_file(root: &Path, binding: &str) -> io::Result<PathBuf> {
    if binding.len() != 64 || !binding.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(root.join(format!("upload-queue-{binding}.json")))
}

fn edit_queue(repo: &Repository, file: &Path, id: &str, add: bool) -> io::Result<()> {
    let _guard = repo.lock()?;
    let mut queue = read_json::<BTreeSet<String>>(file, 8 << 20)?.unwrap_or_default();
    let changed = if add {
        queue.insert(id.to_owned())
    } else {
        queue.remove(id)
    };
    if changed && queue.is_empty() {
        std::fs::remove_file(file)?;
        std::fs::File::open(repo.root())?.sync_all()?;
    } else if changed {
        atomic_json(file, &queue)?;
    }
    Ok(())
}

pub(crate) fn queue_exit_upload(id: &str, offline: bool) -> io::Result<Option<TransferStats>> {
    let repo = crate::saves::store()?;
    enqueue_in(&repo, id, offline)
}

fn enqueue_in(repo: &Repository, id: &str, offline: bool) -> io::Result<Option<TransferStats>> {
    let sync = SaveSync::load_from(repo.root())?;
    let binding = sync.bound_target().ok_or(io::ErrorKind::NotConnected)?;
    let file = queue_file(repo.root(), binding)?;
    edit_queue(repo, &file, id, true)?;
    if offline {
        return Ok(None);
    }
    let last = Remembered::load(repo.root()).ok_or(io::ErrorKind::NotConnected)?;
    sync.check_target(&last)?;
    flush(repo, &last)
}

fn flush(repo: &Repository, last: &Remembered) -> io::Result<Option<TransferStats>> {
    static WORKER: Mutex<()> = Mutex::new(());
    let _worker = WORKER
        .lock()
        .map_err(|_| io::Error::other("upload worker unavailable"))?;
    let file = queue_file(repo.root(), &last.target_id()?)?;
    let queue = read_json::<BTreeSet<String>>(&file, 8 << 20)?.unwrap_or_default();
    if queue.is_empty() {
        return Ok(None);
    }
    let target = last.target_id()?;
    let remote = super::sync::open(last, false)?;
    let mut total = TransferStats::default();
    let mut snapshots = Vec::new();
    for id in queue {
        match repo.read_snapshot(&id) {
            Ok(snap) => snapshots.push((snap.created_ms, id)),
            // Local retention or explicit deletion wins over a queued upload.
            Err(e) if e.kind() == io::ErrorKind::NotFound => edit_queue(repo, &file, &id, false)?,
            Err(e) => return Err(e),
        }
    }
    snapshots.sort();
    for (_, id) in snapshots {
        let stats = repo.deliver_snapshot(&remote, &target, &id)?;
        total.added += stats.added;
        total.reused += stats.reused;
        edit_queue(repo, &file, &id, false)?;
    }
    Ok(Some(total))
}

impl WhiskyApp {
    pub(crate) fn start_save_upload_worker(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(enabled) =
                    this.read_with(cx, |app, _| app.save_sync.automatic && !app.offline())
                else {
                    break;
                };
                if enabled {
                    let completed = smol::unblock(|| -> io::Result<_> {
                        let root = crate::saves::store_root()?;
                        let Some(last) = Remembered::load(&root) else {
                            return Ok(None);
                        };
                        let settings = SaveSync::load_from(&root)?;
                        if !settings.automatic
                            || settings.check_target(&last).is_err()
                            || !queue_file(&root, &last.target_id()?)?.is_file()
                        {
                            return Ok(None);
                        }
                        flush(&crate::saves::store()?, &last)
                    })
                    .await;
                    if let Ok(Some(stats)) = completed {
                        let _ =
                            this.update(cx, |app, cx| app.show_notice(delivery_notice(&stats), cx));
                    }
                }
                smol::Timer::after(Duration::from_secs(60)).await;
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{enqueue_in, flush, atomic_json, PathBuf, Repository, Remembered, Remote};
    use crate::saves::{Action, Status, execute_for_game};
    use maltoria_saves::identity::{CatalogEntry, EntryKey, Work};
    use std::fs;

    #[test]
    fn offline_cloud_exit_survives_restart_and_uploads_the_captured_bytes() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(uuid::Uuid::new_v4().to_string());
        struct Clean(PathBuf);
        impl Drop for Clean {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _clean = Clean(root.clone());
        let bottle = root.join("bottle");
        let saves = bottle.join("save");
        let cloud = root.join("cloud");
        fs::create_dir_all(&saves).unwrap();
        fs::create_dir(&cloud).unwrap();
        let ctx = CatalogEntry {
            key: EntryKey {
                container: bottle.display().to_string(),
                entry: "game".into(),
            },
            work: Work {
                title: "Fixture".into(),
                ..Default::default()
            },
            container_name: "Test".into(),
            executable: None,
            active_prefix: None,
            profile_user: None,
            game_directory: Some(bottle),
            backend: "wine".into(),
            scope_path: None,
            account: None,
        };
        let legacy = root.join("backups").join(ctx.key.legacy_key());
        let run = |action| execute_for_game(Ok(legacy.clone()), action, Some(&ctx));
        let live = saves.join("slot");
        fs::write(&live, b"offline progress").unwrap();
        assert_eq!(run(Action::Pin(vec![saves])).state, Status::Changed);
        assert!(run(Action::Exit).captured.is_none());
        let captured = run(Action::CloudExit);
        assert!(!captured.settings.automatic);
        assert_eq!(captured.state, Status::Created);
        let id = captured.captured.unwrap();
        let repo_root = legacy.parent().unwrap().join("repository-v1");
        let repo = Repository::open(repo_root.clone()).unwrap();
        let target = Remembered::Folder {
            path: cloud.clone(),
        };
        target.save(repo.root()).unwrap();
        atomic_json(&repo.root().join("sync.json"), &serde_json::json!({"automatic":true,"restore":false,"preset_target":target.target_id().unwrap(),"overrides":{}})).unwrap();
        assert!(enqueue_in(&repo, &id, true).unwrap().is_none());
        drop(repo);
        fs::write(&live, b"new run, not captured").unwrap();
        let reopened = Repository::open(repo_root).unwrap();
        let different = Remembered::Folder {
            path: root.join("unrelated-account"),
        };
        assert!(flush(&reopened, &different).unwrap().is_none());
        assert!(flush(&reopened, &target).unwrap().is_some());
        assert!(flush(&reopened, &target).unwrap().is_none());
        let remote = Remote::folder(&cloud).unwrap();
        let received = Repository::open(root.join("receiving")).unwrap();
        let ids = remote
            .retrieve_selection(&received, &remote.versions().unwrap()[0], Some(&id))
            .unwrap();
        assert_eq!(ids, vec![id.clone()]);
        let snap = received.read_snapshot(&id).unwrap();
        let object = snap.entries.iter().find_map(|e| e.object.as_ref()).unwrap();
        assert_eq!(
            fs::read(received.object_path(object).unwrap()).unwrap(),
            b"offline progress"
        );
    }
}
