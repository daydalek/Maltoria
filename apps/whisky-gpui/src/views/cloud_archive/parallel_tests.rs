use super::super::{
    ArchiveSource, Binding, Durable, OpenOutcome, PathBuf, Provider, Transfer, Uuid, archive,
    binding_store, data_root, queue, test_app_window,
};
use super::{DownloadStage, DownloadTask};
use crate::state::WhiskyApp;
use gpui_kit::{Context, TestAppContext};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const SAMPLE: &[u8] = b"PK\x03\x04synthetic file for two separate download jobs";

#[derive(Default)]
struct Concurrency {
    live: AtomicUsize,
    peak: AtomicUsize,
}

struct Source {
    started: AtomicUsize,
    release: AtomicBool,
    pass_first: AtomicBool,
    tail_failures: AtomicUsize,
    last_requested: AtomicU64,
    shared: Arc<Concurrency>,
    bytes: Vec<u8>,
}
impl Source {
    fn new(shared: Arc<Concurrency>) -> Arc<Self> {
        Self::with_bytes(shared, SAMPLE.to_vec())
    }

    fn with_bytes(shared: Arc<Concurrency>, bytes: Vec<u8>) -> Arc<Self> {
        Arc::new(Self {
            started: AtomicUsize::new(0),
            release: AtomicBool::new(false),
            pass_first: AtomicBool::new(false),
            tail_failures: AtomicUsize::new(0),
            last_requested: AtomicU64::new(0),
            shared,
            bytes,
        })
    }
}
impl ArchiveSource for Source {
    fn refresh(&self, item: &archive::RemoteObject) -> io::Result<archive::RemoteObject> {
        Ok(item.clone())
    }
    fn read_range(&self, _: &archive::RemoteObject, range: Range<u64>) -> io::Result<Vec<u8>> {
        let actual = self.shared.live.fetch_add(1, Ordering::SeqCst) + 1;
        self.shared.peak.fetch_max(actual, Ordering::SeqCst);
        self.last_requested.store(range.start, Ordering::Release);
        let first = self.started.fetch_add(1, Ordering::Release) == 0;
        let ready = || (first && self.pass_first.load(Ordering::Acquire)) || self.release.load(Ordering::Acquire);
        let deadline = Instant::now() + Duration::from_secs(9);
        while !ready() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        self.shared.live.fetch_sub(1, Ordering::SeqCst);
        if !ready() || (range.start > 0 && self.tail_failures
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1)).is_ok()) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(self.bytes[range.start as usize..range.end as usize].to_vec())
    }
}

fn queue_test_work(
    app: &mut WhiskyApp,
    title: &str,
    container: PathBuf,
    source: Arc<Source>,
    cx: &mut Context<WhiskyApp>,
) -> (String, Uuid) {
    let key = format!("{:x}", Sha256::digest(Uuid::new_v4().as_bytes()));
    let binding = Binding::new(vec![archive::RemoteObject {
        provider: Provider::GoogleDrive,
        account: "test-account".into(),
        drive: "test-drive".into(),
        item: title.into(),
        revision: "1".into(),
        name: "fixture.zip".into(),
        length: source.bytes.len() as u64,
        sha256: Some(format!("{:x}", Sha256::digest(&source.bytes))),
        quick_xor: None,
        parent_key: None,
    }])
    .unwrap();
    let mut job = queue::Job::new(
        key.clone(),
        title.into(),
        None,
        container.clone(),
        archive::container_identity(&container).unwrap(),
        None,
        queue::Cleanup::Ask,
        binding.clone(),
        Some("a".repeat(64)),
    )
    .unwrap();
    job.group_entry = binding.group_entry(None).ok();
    let lease = Arc::new(queue::Lease::acquire(&data_root().unwrap(), &key).unwrap());
    lease.save(&job).unwrap();
    let durable = Durable { job, lease };
    let meter = Transfer::new(
        source.bytes.len() as u64,
        Default::default(),
        Default::default(),
    )
    .with_manifest(binding.objects());
    let id = Uuid::new_v4();
    assert!(
        app.download_registry
            .0
            .push(
                id,
                key.clone(),
                binding.cache_id(),
                DownloadTask {
                    durable,
                    source,
                    cancel: Default::default(),
                    meter,
                    verified: Default::default(),
                    action: id,
                    attempt: None,
                    foreground_install: None,
                    waiting_for_space: None,

                }
            )
            .is_ok()
    );
    app.pump_parallel_downloads(cx);
    (key, id)
}

#[gpui_kit::test]
fn two_archive_ranges_overlap_and_pause_acknowledgement_admits_the_next_job(
    cx: &mut TestAppContext,
) {
    // This integration fixture deliberately runs real blocking I/O workers.
    cx.executor().allow_parking();
    let w = test_app_window(cx);
    let container = data_root()
        .unwrap()
        .join(format!("parallel-test-{}", Uuid::new_v4()));
    fs::create_dir(&container).unwrap();
    let shared = Arc::new(Concurrency::default());
    let a = Source::new(shared.clone());
    let b = Source::new(shared.clone());
    let c = Source::new(shared.clone());
    let (key_a, slot_a) = w
        .update(cx, |app, _, cx| {
            queue_test_work(app, "First test novel", container.clone(), a.clone(), cx)
        })
        .unwrap();
    crate::saves::await_save_worker(cx, w, |_| a.started.load(Ordering::Acquire) == 0);
    let work_c = Uuid::new_v4();
    let (key_b, slot_b, key_c) = w
        .update(cx, |app, _, cx| {
            let (key_b, slot_b) =
                queue_test_work(app, "Second test novel", container.clone(), b.clone(), cx);
            let (key_c, slot_c) =
                queue_test_work(app, "Third test novel", container.clone(), c.clone(), cx);
            app.download_registry
                .0
                .get_mut(slot_c)
                .unwrap()
                .task
                .durable
                .update(|job| {
                    job.cloud_work = Some(work_c);
                    Ok(())
                })
                .unwrap();
            (key_b, slot_b, key_c)
        })
        .unwrap();
    crate::saves::await_save_worker(cx, w, |_| b.started.load(Ordering::Acquire) == 0);
    assert_eq!(shared.peak.load(Ordering::SeqCst), 2);
    assert_eq!(c.started.load(Ordering::Acquire), 0);
    let old_attempt = w
        .update(cx, |app, _, cx| {
            let old_task = &app.download_registry.0.get(slot_a).unwrap().task;
            let old_attempt = old_task.attempt;
            app.toggle_archive_task_pause(&key_a, old_task.action, cx);
            let rows = app.archive_download_rows();
            assert_eq!(
                rows.iter().find(|row| row.key == key_a).unwrap().stage,
                DownloadStage::Pausing
            );
            assert_eq!(
                rows.iter().find(|row| row.key == key_b).unwrap().stage,
                DownloadStage::Running
            );
            let queued = rows.iter().find(|row| row.key == key_c).unwrap();
            let (_, percent, stage) = app.cloud_work_task(work_c).unwrap();
            assert_eq!(queued.stage, DownloadStage::Queued);
            assert_eq!(stage, Some(queued.stage));
            assert!(!queued.verified_progress);
            assert_eq!(percent, None);
            old_attempt
        })
        .unwrap();
    a.release.store(true, Ordering::Release);
    crate::saves::await_save_worker(cx, w, |_| c.started.load(Ordering::Acquire) == 0);
    w.update(cx, |app, _, cx| {
        // A late event from the old attempt cannot overwrite Paused or release
        // either of the independently occupied lanes.
        app.finish_parallel_download(
            slot_a,
            old_attempt,
            Err(io::ErrorKind::PermissionDenied.into()),
            cx,
        );
        let paused = app
            .archive_download_rows()
            .into_iter()
            .find(|row| row.key == key_a)
            .unwrap();
        assert_eq!(paused.stage, DownloadStage::Paused);
        app.toggle_archive_task_pause(&key_a, paused.id, cx);
        assert_eq!(
            app.archive_download_rows()
                .iter()
                .find(|row| row.key == key_a)
                .unwrap()
                .stage,
            DownloadStage::Queued
        );
        let active_action = app.download_registry.0.get(slot_b).unwrap().task.action;
        app.cancel_archive_task(&key_b, active_action, cx);
        assert_eq!(
            app.archive_download_rows()
                .iter()
                .find(|row| row.key == key_b)
                .unwrap()
                .stage,
            DownloadStage::Stopping
        );
    })
    .unwrap();
    b.release.store(true, Ordering::Release);
    crate::saves::await_save_worker(cx, w, |_| a.started.load(Ordering::Acquire) < 2);
    c.release.store(true, Ordering::Release);
    crate::saves::await_save_worker(cx, w, |app| app.download_registry.is_active());
    w.update(cx, |app, _, _| {
        let rows = app.archive_download_rows();
        assert_eq!(
            rows.iter().find(|row| row.key == key_a).unwrap().stage,
            DownloadStage::Review
        );
        assert_eq!(
            rows.iter().find(|row| row.key == key_c).unwrap().stage,
            DownloadStage::Review
        );
        assert!(!rows.iter().any(|row| row.key == key_b));
    })
    .unwrap();
    assert_eq!(
        queue::load(&data_root().unwrap(), &key_b)
            .unwrap()
            .unwrap()
            .phase,
        queue::Phase::Cancelled
    );
    assert_eq!(shared.peak.load(Ordering::SeqCst), 2);
}

// Exercise the production queue -> checkpoint -> sidebar model path. No UI timer
// sample, artificial rate, provider account, or wall-clock sleep is needed.
#[gpui_kit::test]
fn two_live_task_cards_report_speed_and_group_eta_after_one_checkpoint(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let w = test_app_window(cx);
    let container = data_root().unwrap().join(format!("goodput-{}", Uuid::new_v4()));
    fs::create_dir(&container).unwrap();
    let shared = Arc::new(Concurrency::default());
    let chunk = 4 * 1024 * 1024;
    let source = |fill| {
        let mut bytes = SAMPLE.to_vec();
        bytes.resize(chunk + 37, fill);
        let s = Source::with_bytes(shared.clone(), bytes);
        s.pass_first.store(true, Ordering::Release);
        s
    };
    let a = source(0xab);
    let b = source(0xcd);
    let keys = w.update(cx, |app, _, cx| [
        queue_test_work(app, "Speed A", container.clone(), a.clone(), cx).0,
        queue_test_work(app, "Speed B", container.clone(), b.clone(), cx).0,
    ]).unwrap();
    crate::saves::await_save_worker(cx, w, |_| [ &a, &b ].iter().any(|s| s.started.load(Ordering::Acquire) < 2));
    w.update(cx, |app, _, _| {
        let rows = app.archive_download_rows();
        for key in &keys {
            let r = rows.iter().find(|r| &r.key == key).unwrap();
            assert_eq!(r.stage, DownloadStage::Running);
            assert!(r.verified_progress && r.rate > 0 && r.eta == Some(1));
            assert_eq!(r.part.as_ref().unwrap().done, chunk as u64);
        }
    }).unwrap();
    a.release.store(true, Ordering::Release);
    b.release.store(true, Ordering::Release);
    crate::saves::await_save_worker(cx, w, |app| app.download_registry.is_active());
}

#[gpui_kit::test]
fn worker_retries_only_the_interrupted_tail_after_a_route_switch(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let w = test_app_window(cx);
    let data = data_root().unwrap();
    let container = data.join(format!("recovery-{}", Uuid::new_v4()));
    fs::create_dir(&container).unwrap();
    let chunk = 4 * 1024 * 1024;
    let mut bytes = SAMPLE.to_vec();
    bytes.resize(chunk + 11, 0xab);
    let source = Source::with_bytes(Default::default(), bytes);
    source.tail_failures.store(4, Ordering::Release);
    source.release.store(true, Ordering::Release);
    let (key, _) = w.update(cx, |app, _, cx|
        queue_test_work(app, "Fixture recovery", container, source.clone(), cx)
    ).unwrap();
    crate::saves::await_save_worker(cx, w, |app| app.download_registry.is_active());
    assert_eq!(queue::load(&data, &key).unwrap().unwrap().phase, queue::Phase::AwaitingReview);
    assert_eq!(source.started.load(Ordering::Acquire), 6);
    assert_eq!(source.last_requested.load(Ordering::Acquire), chunk as u64);
}

#[gpui_kit::test]
fn actual_failed_worker_keeps_checkpoint_and_requires_user_retry(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let w = test_app_window(cx);
    let data = data_root().unwrap();
    let container = data.join(format!("failure-{}", Uuid::new_v4()));
    fs::create_dir(&container).unwrap();
    let chunk = 4 * 1024 * 1024;
    let mut bytes = SAMPLE.to_vec();
    bytes.resize(chunk + 11, 0xab);
    let source = Source::with_bytes(Default::default(), bytes);
    source.pass_first.store(true, Ordering::Release);
    source.tail_failures.store(usize::MAX, Ordering::Release);
    let (key, token) = w.update(cx, |app, _, cx|
        queue_test_work(app, "Fixture timeout", container, source.clone(), cx)
    ).unwrap();
    crate::saves::await_save_worker(cx, w, |_| source.started.load(Ordering::Acquire) < 2);
    w.update(cx, |app, _, cx| {
        let attempt = app.download_registry.0.get(token).unwrap().task.attempt;
        app.cancel_archive_task(&key, Uuid::new_v4(), cx);
        let task = &app.download_registry.0.get(token).unwrap().task;
        assert!(!task.cancel.load(Ordering::Acquire));
        assert_eq!(task.attempt, attempt);
    }).unwrap();
    source.release.store(true, Ordering::Release);
    crate::saves::await_save_worker(cx, w, |app| app.download_registry.is_active());
    let failed = queue::Phase::DownloadFailed(queue::DownloadFailure::Connection);
    let job = queue::load(&data, &key).unwrap().unwrap();
    assert_eq!(job.phase, failed);
    assert!(!job.can_auto_resume());
    w.update(cx, |app, _, _| {
        assert_eq!(archive_stage(app, &key), DownloadStage::Failed(failed));
        assert!(!app.cloud_library.startup_queue.iter().any(|p| p.key == key));
    }).unwrap();
    source.tail_failures.store(0, Ordering::Release);
    archive::download_with_progress(&data.join("downloads"), &job.binding, source.as_ref(),
        &AtomicBool::new(false), |_| {}).unwrap();
    // 1st chunk (1) + failed tail initial attempt (1) + 6 backoff retries (6) + manual resume (1).
    assert_eq!(source.started.load(Ordering::Acquire), 9);
    assert_eq!(source.last_requested.load(Ordering::Acquire), chunk as u64);
}

fn archive_stage(app: &WhiskyApp, key: &str) -> DownloadStage {
    app.archive_download_rows()
        .into_iter()
        .find(|row| row.key == key)
        .unwrap()
        .stage
}

#[gpui_kit::test]
fn offline_parks_existing_workers_without_starting_another_range(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let w = test_app_window(cx);
    let container = data_root()
        .unwrap()
        .join(format!("parallel-offline-{}", Uuid::new_v4()));
    fs::create_dir(&container).unwrap();
    let mut bytes = SAMPLE.to_vec();
    bytes.resize(4 * 1024 * 1024 + 11, 0xab);
    let source = Source::with_bytes(Default::default(), bytes);
    let (key, _) = w
        .update(cx, |app, _, cx| {
            queue_test_work(app, "First fixture", container, source.clone(), cx)
        })
        .unwrap();
    crate::saves::await_save_worker(cx, w, |_| source.started.load(Ordering::Acquire) == 0);
    w.update(cx, |app, _, cx| {
        app.preview.toggles.insert("offline", true);
        app.park_downloads_for_offline(cx);
        assert_eq!(archive_stage(app, &key), DownloadStage::Pausing);
    })
    .unwrap();
    source.release.store(true, Ordering::Release);
    crate::saves::await_save_worker(cx, w, |app| {
        archive_stage(app, &key) == DownloadStage::Pausing
    });
    w.update(cx, |app, _, cx| {
        let row = app
            .archive_download_rows()
            .into_iter()
            .find(|r| r.key == key)
            .unwrap();
        assert_eq!(row.stage, DownloadStage::Paused);
        app.toggle_archive_task_pause(&row.key, row.id, cx);
        assert_eq!(
            app.notice.as_deref(),
            Some(crate::i18n::s().cloud_archive.offline_resume)
        );
        assert_eq!(archive_stage(app, &key), DownloadStage::Paused);
        app.preview.toggles.insert("offline", false);
        app.pump_parallel_downloads(cx);
        assert_eq!(archive_stage(app, &key), DownloadStage::Paused);
    })
    .unwrap();
    assert_eq!(source.started.load(Ordering::Acquire), 1);
    assert_eq!(
        queue::load(&data_root().unwrap(), &key)
            .unwrap()
            .unwrap()
            .phase,
        queue::Phase::Paused
    );
}

#[gpui_kit::test]
fn reattaching_two_jobs_keeps_each_approved_group_destination_and_cleanup(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let w = test_app_window(cx);
    let container = data_root()
        .unwrap()
        .join(format!("parallel-reattach-{}", Uuid::new_v4()));
    fs::create_dir(&container).unwrap();
    let shared = Arc::new(Concurrency::default());
    let a = Source::new(shared.clone());
    let b = Source::new(shared);
    let mut jobs = Vec::new();
    w.update(cx, |app, _, cx| {
        app.preview.toggles.insert("offline", true);
        for (title, source, group, cleanup) in [
            ("First fixture", a.clone(), 1, queue::Cleanup::Keep),
            ("Second fixture", b.clone(), 0, queue::Cleanup::Auto),
        ] {
            let target = container.join(title);
            fs::create_dir(&target).unwrap();
            let (key, id) = queue_test_work(app, title, container.clone(), source, cx);
            let work = Uuid::new_v4();
            let task = &mut app.download_registry.0.get_mut(id).unwrap().task;
            let approved = archive::InstallApproval::capture(&container, &target).unwrap();
            let original = &task.durable.job.binding.objects()[0];
            let binding = Binding::new(vec![
                original.clone(),
                archive::RemoteObject {
                    name: "other.zip".into(),
                    item: format!("{title}-other"),
                    ..original.clone()
                },
            ])
            .unwrap();
            task.durable
                .update(|job| {
                    job.binding = binding.clone();
                    job.group_entry = Some(group);
                    job.cleanup = cleanup;
                    job.cloud_work = Some(work);
                    job.destination(&approved)
                })
                .unwrap();
            binding_store().unwrap().save(&key, &binding).unwrap();
            jobs.push((title, key, work, group, target, cleanup));
        }
        app.preview.toggles.insert("offline", false);
        app.pump_parallel_downloads(cx);
        for index in [0, 1, 0] {
            let (title, key, work, group, target, cleanup) = &jobs[index];
            assert_eq!(
                app.open_archive_view_mode(
                    (*title).into(),
                    key.clone(),
                    container.to_str().unwrap().into(),
                    Some(*work),
                    false,
                    false,
                    cx
                ),
                OpenOutcome::Opened
            );
            let view = app.cloud_archive_view.as_ref().unwrap();
            assert_eq!(view.bound_group(), Some(*group));
            assert_eq!(view.install_root.as_deref(), Some(target.as_path()));
            assert_eq!(view.cleanup_pref, *cleanup);
            assert!(view.picked_target.is_some());
            // The live worker, not this borrowed view, still controls the lease.
            assert!(view.durable.is_none());
        }
    })
    .unwrap();
    a.release.store(true, Ordering::Release);
    b.release.store(true, Ordering::Release);
    crate::saves::await_save_worker(cx, w, |app| app.download_registry.is_active());
}

#[gpui_kit::test]
fn physical_shortfall_survives_worker_exit_and_journal_reload(cx: &mut TestAppContext) {
    physical_shortfall_survives_worker_exit_and_journal_reload_scenario(cx);
}

fn physical_shortfall_survives_worker_exit_and_journal_reload_scenario(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let w = test_app_window(cx);
    let container = data_root().unwrap().join(format!("shortfall-{}", Uuid::new_v4()));
    fs::create_dir(&container).unwrap();
    let source = Source::new(Default::default());
    let key = w.update(cx, |app, _, cx| {
        app.download_registry.1 = Arc::new(archive::space_budget::DiskBudget::with_available_limit(128));
        queue_test_work(app, "Low space", container, source.clone(), cx).0
    }).unwrap();
    crate::saves::await_save_worker(cx, w, |app| app.download_registry.is_active());
    let job = queue::load(&data_root().unwrap(), &key).unwrap().unwrap();
    assert_eq!(job.phase, queue::Phase::LowSpace);
    let sf = job.space_shortfall.unwrap();
    assert_eq!(sf.available, 128);
    assert!(sf.missing() >= SAMPLE.len() as u64);
    w.update(cx, |app, _, _| {
        let row = app.archive_download_rows().into_iter().find(|r| r.key == key).unwrap();
        assert_eq!(row.space_shortfall, Some(sf));
        assert_eq!(row.stage, DownloadStage::Failed(queue::Phase::LowSpace));
    }).unwrap();
    assert_eq!(source.started.load(Ordering::Acquire), 0);
}

#[gpui_kit::test]
fn download_waits_for_same_volume_promise_then_starts_after_release(cx: &mut TestAppContext) {
    use maltoria_saves::archive_install::StagingBudget;
    cx.executor().allow_parking();
    let w = test_app_window(cx);
    let container = data_root()
        .unwrap()
        .join(format!("parallel-reserved-{}", Uuid::new_v4()));
    fs::create_dir(&container).unwrap();
    let source = Source::new(Default::default());
    let limit = (16 << 20) + SAMPLE.len() as u64;
    let (install, key, slot) = w.update(cx, |app, _, cx| {
        app.download_registry.1 = Arc::new(archive::space_budget::DiskBudget::with_available_limit(limit));
        let mut install = app.download_registry.install_budget();
        install.reserve(archive::container_identity(&container).unwrap().0, 1, 0, &mut || Ok(limit)).unwrap();
        let (key, slot) = queue_test_work(app, "Reserved destination fixture", container.clone(), source.clone(), cx);
        (install, key, slot)
    }).unwrap();
    crate::saves::await_save_worker(cx, w, |app| {
        app.download_registry.0.get(slot).unwrap().task.waiting_for_space.is_none()
    });
    let stale_action = w.update(cx, |app, _, cx| {
        let before = app.download_registry.0.get(slot).unwrap().task.action;
        assert_eq!(app.download_registry.0.get(slot).unwrap().task.durable.job.phase, queue::Phase::Downloading);
        app.pump_parallel_downloads(cx);
        assert_eq!(app.download_registry.0.get(slot).unwrap().task.action, before);
        before
    }).unwrap();
    assert_eq!(source.started.load(Ordering::Acquire), 0);
    w.update(cx, |app, _, cx| {
        app.toggle_archive_task_pause(&key, stale_action, cx);
        let paused = app.download_registry.0.get(slot).unwrap();
        assert_eq!(paused.task.durable.job.phase, queue::Phase::Paused);
        assert!(paused.task.waiting_for_space.is_some());
        let resume_action = paused.task.action;
        app.toggle_archive_task_pause(&key, resume_action, cx);
        let resumed = app.download_registry.0.get(slot).unwrap();
        assert!(resumed.task.waiting_for_space.is_none());
        assert!(resumed.task.attempt.is_some() && resumed.task.foreground_install.is_none());
    }).unwrap();
    crate::saves::await_save_worker(cx, w, |app| {
        app.download_registry.0.get(slot).unwrap().task.waiting_for_space.is_none()
    });
    assert_eq!(source.started.load(Ordering::Acquire), 0);
    drop(install);
    // The real worker wakes from the capacity event without an explicit pump.
    crate::saves::await_save_worker(cx, w, |_| source.started.load(Ordering::Acquire) == 0);
    w.update(cx, |app, _, cx| {
        assert_ne!(app.download_registry.0.get(slot).unwrap().task.action, stale_action);
        app.cancel_archive_task(&key, stale_action, cx);
        assert!(!app.download_registry.0.get(slot).unwrap().task.cancel.load(Ordering::Acquire));
    }).unwrap();
    source.release.store(true, Ordering::Release);
    crate::saves::await_save_worker(cx, w, |app| app.download_registry.is_active());
}

#[gpui_kit::test]
fn terminal_archive_summary_does_not_return_or_retire_a_new_attempt(cx: &mut TestAppContext) {
    let w = test_app_window(cx);
    let container = data_root()
        .unwrap()
        .join(format!("terminal-summary-{}", Uuid::new_v4()));
    fs::create_dir(&container).unwrap();
    let key = format!("{:x}", Sha256::digest(Uuid::new_v4().as_bytes()));
    let binding = Binding::new(vec![archive::RemoteObject {
        provider: Provider::GoogleDrive,
        account: "test-account".into(),
        drive: "test-drive".into(),
        item: "terminal fixture".into(),
        revision: "1".into(),
        name: "fixture.zip".into(),
        length: 16,
        sha256: Some(format!("{:x}", Sha256::digest([0u8; 16]))),
        quick_xor: None,
        parent_key: None,
    }]).unwrap();
    let mut first = queue::Job::new(
        key.clone(), "Finished game".into(), None, container.clone(),
        archive::container_identity(&container).unwrap(), None, queue::Cleanup::Keep, binding, None,
    ).unwrap();
    first.phase = queue::Phase::AwaitingReview;
    let mut next = first.clone();
    next.id = Uuid::new_v4();
    next.phase = queue::Phase::Paused;
    w.update(cx, |app, _, cx| {
        let scan = app.cloud_library.task_scan_generation;
        assert!(app.accept_saved_task_scan(scan, vec![first.clone()]));
        assert_eq!(app.archive_download_rows()[0].id, first.id);
        app.cloud_library.startup_queue.push_back(first.clone());
        app.reconcile_terminal_download(&key, first.id);
        assert!(app.archive_download_rows().is_empty());
        assert!(app.cloud_library.startup_queue.is_empty());

        // A cold scan predating the terminal commit cannot resurrect the row.
        assert!(!app.accept_saved_task_scan(scan, vec![first.clone()]));
        let generation = app.cloud_library.task_scan_generation;
        let mut complete = first.clone();
        complete.phase = queue::Phase::Complete;
        // Cleanup runs independently of the sheet and of saved-task scans.
        let mut pending = complete.clone();
        pending.cleanup = queue::Cleanup::Ask;
        pending.cleanup_pending = true;
        assert!(app.accept_saved_task_scan(generation, vec![pending]));
        assert_eq!(app.archive_download_rows()[0].stage, DownloadStage::Cleanup);
        let activity = super::ArchiveActivity::RemovingCopies;
        app.cloud_library.cleaning.insert(key.clone(), super::CleanupTask {
            id: Uuid::new_v4(), title: first.title.clone(), activity,
        });
        for _ in 0..2 {
            let rows = app.archive_download_rows();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].stage, DownloadStage::Activity(activity));
            assert_eq!(rows[0].title, first.title);
            assert!(!rows[0].verified_progress && !rows[0].can_cancel && !rows[0].can_pause);
            app.cloud_library.saved_tasks.clear();
        }
        app.cloud_library.cleaning.remove(&key);
        assert!(app.archive_download_rows().is_empty());
        let mut cancelled = first.clone();
        cancelled.phase = queue::Phase::Cancelled;
        assert!(app.accept_saved_task_scan(generation, vec![complete, cancelled, next.clone()]));
        app.reconcile_terminal_download(&key, first.id);
        let rows = app.archive_download_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, next.id);
        assert_eq!(rows[0].stage, DownloadStage::Paused);

        // A UI scan has overtaken startup. One exact task became terminal
        // while the stale startup scan still carried both A and B.
        let mut a = first.clone();
        a.phase = queue::Phase::Downloading;
        let mut b = next;
        b.key = format!("{:x}", Sha256::digest(Uuid::new_v4().as_bytes()));
        b.phase = queue::Phase::Downloading;
        b.client = Some(format!("{:x}", Sha256::digest(b"fixture-client")));
        assert!(b.can_auto_resume());
        let mut c = b.clone();
        c.key = format!("{:x}", Sha256::digest(Uuid::new_v4().as_bytes()));
        c.id = Uuid::new_v4();
        // This request was marked failed in the latest read. The older read
        // still calls it Downloading, but must not schedule an implicit retry.
        let earlier_c = c.clone();
        c.transition(queue::Phase::DownloadFailed(queue::DownloadFailure::Connection)).unwrap();
        assert!(!c.can_auto_resume());
        let startup = app.cloud_library.startup_generation;
        let stale = app.cloud_library.task_scan_generation;
        app.cloud_library.task_scan_generation += 1;
        assert!(app.accept_saved_task_scan(stale + 1, vec![a.clone(), b.clone(), c.clone()]));
        app.reconcile_terminal_download(&a.key, a.id);
        app.preview.toggles.insert("offline", true);
        app.finish_archive_startup_scan(startup, stale, true, Some(vec![a, b.clone(), earlier_c]), cx);
        assert!(app.cloud_library.startup_enabled);
        assert_eq!(app.cloud_library.startup_queue.len(), 1);
        assert_eq!(app.cloud_library.startup_queue.front().unwrap().id, b.id);
        assert!(app.archive_download_rows().iter().any(|row|
            row.key == c.key && row.stage == DownloadStage::Failed(c.phase)));
        app.disable_archive_startup();
        app.finish_archive_startup_scan(startup, stale, true, Some(vec![b]), cx);
        assert!(!app.cloud_library.startup_enabled);
        assert!(app.cloud_library.startup_queue.is_empty());
    }).unwrap();
}


// A regular stored ZIP, containing only a synthetic test file.
const PREPARE_SAMPLE: &[u8] = &[80, 75, 3, 4, 20, 0, 0, 0, 0, 0, 112, 42, 151, 93, 49, 115, 195, 59, 36, 0, 0, 0, 36, 0, 0, 0, 8, 0, 0, 0, 103, 97, 109, 101, 46, 101, 120, 101, 77, 90, 98, 101, 110, 105, 103, 110, 32, 110, 111, 110, 45, 101, 120, 101, 99, 117, 116, 97, 98, 108, 101, 32, 116, 101, 115, 116, 32, 102, 105, 120, 116, 117, 114, 101, 80, 75, 1, 2, 20, 3, 20, 0, 0, 0, 0, 0, 112, 42, 151, 93, 49, 115, 195, 59, 36, 0, 0, 0, 36, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128, 1, 0, 0, 0, 0, 103, 97, 109, 101, 46, 101, 120, 101, 80, 75, 5, 6, 0, 0, 0, 0, 1, 0, 1, 0, 54, 0, 0, 0, 74, 0, 0, 0, 0, 0];

#[gpui_kit::test]
fn explicit_import_preparation_survives_switching_works(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let w = test_app_window(cx);
    let container = data_root().unwrap().join(format!("parked-imports-{}", Uuid::new_v4()));
    fs::create_dir(&container).unwrap();
    let shared = Arc::new(Concurrency::default());
    let source_a = Source::with_bytes(shared.clone(), PREPARE_SAMPLE.to_vec());
    let source_b = Source::with_bytes(shared, PREPARE_SAMPLE.to_vec());
    let mut keys = Vec::new();
    for (title, source) in [("Prepared A", source_a.clone()), ("Prepared B", source_b.clone())] {
        let key = format!("{:x}", Sha256::digest(Uuid::new_v4().as_bytes()));
        let binding = Binding::new(vec![archive::RemoteObject {
            provider: Provider::GoogleDrive,
            account: "test-account".into(),
            drive: "test-drive".into(),
            item: title.into(),
            revision: "1".into(),
            name: "fixture.zip".into(),
            length: source.bytes.len() as u64,
            sha256: Some(format!("{:x}", Sha256::digest(&source.bytes))),
            quick_xor: None,
            parent_key: None,
        }]).unwrap();
        binding_store().unwrap().save(&key, &binding).unwrap();
        w.update(cx, |app, _, cx| {
            assert_eq!(app.open_archive_view_mode(title.into(), key.clone(),
                container.to_str().unwrap().into(), None, true, false, cx), OpenOutcome::Opened);
        }).unwrap();
        crate::saves::await_save_worker(cx, w, |a| a.cloud_archive_view.as_ref().unwrap().busy());
        w.update(cx, |app, _, cx| {
            app.cloud_archive_view.as_mut().unwrap().foreground_install_intent = true;
            app.enqueue_parallel_download(source.clone(), cx);
        }).unwrap();
        keys.push(key);
    }
    let third = format!("{:x}", Sha256::digest(Uuid::new_v4().as_bytes()));
    let foreground = w.update(cx, |app, _, cx| {
        assert_eq!(app.open_archive_view_mode("Unrelated work".into(), third.clone(),
            container.to_str().unwrap().into(), None, true, false, cx), OpenOutcome::Opened);
        assert!(keys.iter().all(|k| app.cloud_library.parked_imports.contains_key(k)));
        app.cloud_archive_view.as_ref().unwrap().id
    }).unwrap();
    source_a.release.store(true, Ordering::Release);
    source_b.release.store(true, Ordering::Release);
    crate::saves::await_save_worker(cx, w, |app| {
        app.cloud_archive_view.as_ref().is_some_and(|v| v.busy())
            || keys.iter().any(|k| app.cloud_library.parked_imports.get(k).is_some_and(|v| v.busy()))
    });
    let (owner, transaction, cached) = w.update(cx, |app, _, cx| {
        assert_eq!(app.cloud_archive_view.as_ref().unwrap().id, foreground);
        for key in &keys {
            let parked = app.cloud_library.parked_imports.get(key).unwrap();
            assert_eq!(parked.prepared.as_ref().unwrap().entrypoints(), &[PathBuf::from("game.exe")]);
            assert!(parked.committed.is_none());
            assert_eq!(parked.durable.as_ref().unwrap().job.phase, queue::Phase::AwaitingReview);
        }
        assert_eq!(app.open_archive_view_mode("Prepared A".into(), keys[0].clone(),
            container.to_str().unwrap().into(), None, true, false, cx), OpenOutcome::Opened);
        assert_eq!(app.cloud_archive_view.as_ref().unwrap().key, keys[0]);
        let view = app.cloud_archive_view.as_ref().unwrap();
        assert!(view.prepared.is_some());
        let owner = view.id;
        let transaction = view.prepared.as_ref().unwrap().transaction_id();
        let cached: Vec<_> = view.batch.as_ref().unwrap().files().to_vec();
        let other = app.cloud_library.parked_imports.get(&keys[1]).unwrap();
        let other_owner = other.id;
        let other_transaction = other.prepared.as_ref().unwrap().transaction_id();

        // A click captured in another work, or for an older transaction in this
        // work, is ignored even after the intended work was parked and reopened.
        app.discard_archive_stage(other_owner, other_transaction, cx);
        app.discard_archive_stage(owner, Uuid::new_v4(), cx);
        assert_eq!(app.cloud_archive_view.as_ref().unwrap().prepared.as_ref().unwrap().transaction_id(), transaction);

        app.discard_archive_stage(owner, transaction, cx);
        let view = app.cloud_archive_view.as_ref().unwrap();
        assert!(view.prepared.is_none() && !view.has_active_work());
        assert_eq!(view.batch.as_ref().unwrap().files(), cached.as_slice());
        assert_eq!(view.durable.as_ref().unwrap().job.phase, queue::Phase::AwaitingReview);
        assert!(cached.iter().all(|path| fs::read(path).unwrap() == PREPARE_SAMPLE));
        assert_eq!(app.cloud_library.parked_imports[&keys[1]].prepared.as_ref().unwrap().transaction_id(), other_transaction);

        // Discarded stage stays unpublished. Retrying accepts the same verified
        // bytes into a new transaction; stale clicks still cannot discard it.
        app.prepare_archive(None, cx);
        (owner, transaction, cached)
    }).unwrap();
    crate::saves::await_save_worker(cx, w, |app| app.cloud_archive_view.as_ref().unwrap().busy());
    w.update(cx, |app, _, cx| {
        let fresh = app.cloud_archive_view.as_ref().unwrap().prepared.as_ref().unwrap().transaction_id();
        assert_ne!(fresh, transaction);
        app.discard_archive_stage(owner, transaction, cx);
        let view = app.cloud_archive_view.as_ref().unwrap();
        assert_eq!(view.prepared.as_ref().unwrap().transaction_id(), fresh);
        assert_eq!(view.batch.as_ref().unwrap().files(), cached.as_slice());
        assert!(view.committed.is_none());
    }).unwrap();
}
