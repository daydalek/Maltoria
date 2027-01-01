//! Status shown on the save home: unsaved progress and past uploads.
//! Everything here is advisory. Backup and restore do their own checks.
use super::*;
use crate::{
    cloud_archive::{atomic_json, read_json},
    state::PreviewSheet,
};
use maltoria_saves::Inspection;
use std::path::Path;

/// Larger sets keep the neutral label instead of being hashed on every visit.
const CHECK_BYTES: u64 = 256 << 20;
const UPLOADS: &str = "uploads.json";
const UPLOADS_MAX: u64 = 4 << 20;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Check {
    Current,
    Changed,
    Empty,
    Unknown,
}

/// Snapshot ID to upload time. No destination, account or path is recorded.
pub(super) fn uploads(repo: &Repository) -> BTreeMap<String, i64> {
    read_json(&repo.root().join(UPLOADS), UPLOADS_MAX)
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub(crate) fn record_uploads(repo: &Repository, ids: &[String]) -> io::Result<()> {
    static WRITER: Mutex<()> = Mutex::new(());
    let _guard = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let now = chrono::Utc::now().timestamp_millis();
    let mut all = uploads(repo);
    all.extend(ids.iter().map(|id| (id.clone(), now)));
    let known: HashSet<_> = repo.list_snapshots()?.into_iter().map(|s| s.id).collect();
    all.retain(|id, _| known.contains(id));
    atomic_json(&repo.root().join(UPLOADS), &all)
}

fn check(root: &Path, game: &GameIdentity, snapshot: Option<&str>, sources: &[maltoria_saves::Source]) -> Check {
    let result = Repository::open(root).and_then(|repo| {
        let limit = |p: Progress| {
            if p.bytes > CHECK_BYTES {
                Err(io::ErrorKind::FileTooLarge.into())
            } else {
                Ok(())
            }
        };
        if let Some(id) = snapshot {
            return repo.compare(id, sources, limit);
        }
        let last = repo.last_delivery(game)?.ok_or(io::ErrorKind::NotFound)?;
        let entries = repo.live_entries(sources, limit)?;
        Ok(if entries == last.entries { Inspection::Current }
            else if entries.iter().all(|e| e.object.is_none()) { Inspection::Empty }
            else { Inspection::Changed })
    });
    match result {
        Ok(Inspection::Current) => Check::Current,
        Ok(Inspection::Changed) => Check::Changed,
        Ok(Inspection::Empty) => Check::Empty,
        Err(_) => Check::Unknown,
    }
}

impl GlobalSaves {
    /// A finished batch already knows the state of the sets it captured.
    pub(super) fn apply_batch_checks(&mut self, batch: &Batch) {
        for item in &batch.items {
            let id = &item.game.set_id;
            if matches!(item.status, Status::Captured | Status::Unchanged) {
                self.checks.insert(id.clone(), Check::Current);
            } else {
                self.checks.remove(id);
            }
        }
    }
    fn checkable(&self) -> impl Iterator<Item = (&String, &SetRow)> {
        self.data
            .sets
            .iter()
            .filter(|(_, r)| (r.latest.is_some() || r.delivered.is_some()) && r.target.sources.is_ok())
    }
    /// One line for the header, or nothing when the answer is not certain.
    pub(super) fn backup_summary(&self) -> Option<(String, bool)> {
        let h = &s().save_center;
        let changed = self
            .checkable()
            .filter(|(id, _)| self.checks.get(*id) == Some(&Check::Changed))
            .count();
        if changed > 0 {
            return Some((h.unsaved_count(changed), true));
        }
        if self.checking {
            return Some((h.checking.into(), false));
        }
        let mut bound = self.data.sets.iter().filter(|(_, r)| r.container.is_some()).peekable();
        (bound.peek().is_some()
            && bound.all(|(id, r)| {
                r.target.sources.is_ok() && self.checks.get(id) == Some(&Check::Current)
            }))
        .then(|| (h.all_saved.into(), false))
    }
    /// Label and colour for a set whose folders are available.
    pub(super) fn backup_state(&self, id: &str, row: &SetRow) -> (&'static str, u32) {
        let h = &s().save_center;
        if row.latest.is_none() && row.delivered.is_none() {
            return (s().saves.no_history, theme::subtext());
        }
        match self.checks.get(id) {
            Some(Check::Current) => (h.saved, theme::installed_fg()),
            Some(Check::Changed) => (h.unsaved, theme::warning_fg()),
            Some(Check::Empty) => (s().saves.empty, theme::warning_fg()),
            None if self.checking && row.target.sources.is_ok() => (h.checking, theme::subtext()),
            Some(Check::Unknown) | None => (h.local, theme::subtext()),
        }
    }
}

impl SetRow {
    pub(super) fn upload_label(&self) -> Option<String> {
        let h = &s().save_center;
        if let Some(ms) = self.delivered.filter(|ms| Some(*ms) >= self.latest_ms) {
            return Some(h.upload_current(&minute(ms)));
        }
        self.latest.as_ref()?;
        Some(match self.uploaded_ms {
            None => h.upload_none.into(),
            Some(ms) if self.latest_uploaded => h.upload_current(&minute(ms)),
            Some(ms) => h.upload_stale(&minute(ms)),
        })
    }
}

pub(super) fn minute(ms: i64) -> String {
    let date = date(ms);
    date.get(..16).unwrap_or(&date).to_owned()
}

impl WhiskyApp {
    /// Hash one set at a time while the sheet is open. Replacing or dropping
    /// the task ends the run after the set being read.
    pub(super) fn start_save_checks(&mut self, cx: &mut Context<Self>) {
        let g = &mut self.global_saves;
        g.check_task = None;
        g.checking = false;
        if self.preview.sheet != Some(PreviewSheet::GlobalSaves) {
            return;
        }
        let Ok(root) = self.global_store_root() else {
            return;
        };
        let g = &mut self.global_saves;
        let mut queue: Vec<_> = g
            .checkable()
            .filter(|(id, _)| !g.checks.contains_key(*id))
            .filter_map(|(id, r)| {
                Some((
                    r.target.game.title.clone(),
                    id.clone(),
                    r.target.game.clone(),
                    r.latest.clone().filter(|_| r.latest_ms > r.delivered),
                    r.target.sources.as_ref().ok()?.clone(),
                ))
            })
            .collect();
        if queue.is_empty() {
            return;
        }
        queue.sort_by(|a, b| a.0.cmp(&b.0));
        g.checking = true;
        g.check_task = Some(cx.spawn(async move |this, cx| {
            for (_, id, game, snapshot, sources) in queue {
                let root = root.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move { check(&root, &game, snapshot.as_deref(), &sources) })
                    .await;
                let open = this
                    .update(cx, |this, cx| {
                        this.global_saves.checks.insert(id, result);
                        cx.notify();
                        this.preview.sheet == Some(PreviewSheet::GlobalSaves)
                    })
                    .unwrap_or(false);
                if !open {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.global_saves.checking = false;
                cx.notify();
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Check, GameIdentity, PathBuf, PreviewSheet, Repository, Trigger, UPLOADS, WhiskyApp,
        inventory, record_uploads, s, uploads,
    };
    use gpui_kit::AppContext as _;
    use maltoria_saves::{Location, Source, new_id};

    fn fixture() -> (PathBuf, PathBuf, GameIdentity, Vec<Source>) {
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("maltoria-status-test-{}", new_id()));
        let physical = base.join("saves");
        std::fs::create_dir_all(&physical).unwrap();
        std::fs::write(physical.join("slot"), b"one").unwrap();
        let game = GameIdentity {
            install_id: new_id(),
            set_id: new_id(),
            title: "Fixture".into(),
            ..Default::default()
        };
        let location = Location { id: new_id(), root: "custom".into(), ..Default::default() };
        let root = base.join("repository-v1");
        (base, root, game, vec![Source { physical, location }])
    }
    fn capture(repo: &Repository, game: &GameIdentity, sources: &[Source]) -> String {
        let lock = repo.lock().unwrap();
        lock.capture(game, sources, Trigger::Manual, false, |_| Ok(())).unwrap().snapshot.id
    }

    #[test]
    fn upload_records_follow_the_latest_backup() {
        let (base, root, game, sources) = fixture();
        let repo = Repository::open(&root).unwrap();
        let first = capture(&repo, &game, &sources);
        let row = || inventory(&repo).unwrap().sets.remove(&game.set_id).unwrap();
        assert!(row().uploaded_ms.is_none());
        record_uploads(&repo, &[first, new_id()]).unwrap();
        assert_eq!(uploads(&repo).len(), 1, "unknown snapshots are not kept");
        assert!(row().latest_uploaded && row().uploaded_ms.is_some());
        std::fs::write(sources[0].physical.join("slot"), b"two").unwrap();
        let second = capture(&repo, &game, &sources);
        assert!(!row().latest_uploaded && row().uploaded_ms.is_some());
        // A damaged note is replaced and never blocks the inventory.
        std::fs::write(root.join(UPLOADS), b"{").unwrap();
        assert!(row().uploaded_ms.is_none());
        record_uploads(&repo, &[second]).unwrap();
        assert!(row().latest_uploaded);
        Repository::open(&root).unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }

    #[gpui_kit::test]
    fn home_reports_unsaved_progress_only_after_checking(cx: &mut gpui_kit::TestAppContext) {
        let (base, root, game, sources) = fixture();
        let repo = Repository::open(&root).unwrap();
        capture(&repo, &game, &sources);
        cx.update(|app| {
            gpui_kit::init(app);
            crate::bind_shortcuts(app)
        });
        let (_tx, rx) = smol::channel::unbounded();
        let bridge = crate::bridge::BridgeSupervisor::disconnected_for_tests();
        let w = cx.add_window(|window, cx| WhiskyApp::new_with_bridge(window, cx, bridge, rx, false));
        let mut data = inventory(&repo).unwrap();
        let row = data.sets.get_mut(&game.set_id).unwrap();
        row.target.sources = Ok(sources.clone());
        row.container = Some(base.clone());
        w.update(cx, |this, _, cx| {
            this.global_saves.use_fixture(root.clone());
            this.global_saves.data = data;
            this.start_save_checks(cx);
            assert!(!this.global_saves.checking, "nothing is read while the sheet is closed");
            this.preview.sheet = Some(PreviewSheet::GlobalSaves);
            this.start_save_checks(cx);
            assert!(this.global_saves.checking);
            let row = &this.global_saves.data.sets[&game.set_id];
            assert_eq!(this.global_saves.backup_state(&game.set_id, row).0, s().save_center.checking);
        })
        .unwrap();
        crate::saves::await_save_worker(cx, w, |app| app.global_saves.checking);
        w.update(cx, |this, _, cx| {
            assert_eq!(this.global_saves.checks[&game.set_id], Check::Current);
            assert_eq!(this.global_saves.backup_summary(), Some((s().save_center.all_saved.into(), false)));
            std::fs::write(sources[0].physical.join("slot"), b"two").unwrap();
            this.global_saves.checks.clear();
            this.start_save_checks(cx);
        })
        .unwrap();
        crate::saves::await_save_worker(cx, w, |app| app.global_saves.checking);
        cx.update_window(w.into(), |_, win, cx| win.draw(cx).clear(cx)).unwrap();
        w.update(cx, |this, _, _| {
            assert_eq!(this.global_saves.checks[&game.set_id], Check::Changed);
            assert!(this.global_saves.backup_summary().unwrap().1);
        })
        .unwrap();
        std::fs::remove_dir_all(base).unwrap();
    }
}
