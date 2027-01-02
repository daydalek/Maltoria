//! Download workers are keyed by work and cache. The foreground ArchiveView
//! still exclusively owns source selection, install review and registration.
use super::{parallel_core::Queue, transfer::PartProgressView, *};

#[cfg(test)]
#[path = "parallel_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DownloadStage {
    Queued,
    WaitingForSpace,
    Restoring,
    Running,
    Pausing,
    Paused,
    Stopping,
    Review,
    Installing,
    NeedsLogin,
    Failed(Phase),
    Attention,
    Cleanup,
    Activity(ArchiveActivity),
}

impl DownloadStage {
    pub(super) fn failure_stage(phase: Phase) -> Option<Self> {
        Some(match phase {
            Phase::NeedsLogin => Self::NeedsLogin,
            Phase::LowSpace | Phase::SourceChanged | Phase::IncompleteVolumes | Phase::DownloadFailed(_) => Self::Failed(phase),
            _ => return None,
        })
    }

    pub(crate) fn label(self, percent: Option<u8>) -> SharedString {
        let t = &s().cloud_library;
        match self {
            Self::Running => return percent.map_or_else(
                || s().cloud_archive.download_checking.into(),
                |n| t.download_running(&n.to_string()).into(),
            ),
            Self::Queued => t.download_queued,
            Self::WaitingForSpace => t.download_no_space,
            Self::Restoring => t.download_restoring,
            Self::Pausing => t.download_pausing,
            Self::Paused => t.paused,
            Self::Stopping => t.download_stopping,
            Self::Review if percent.is_none() => t.download_review_unverified,
            Self::Review => t.download_review,
            Self::Installing => s().dialogs.installing,
            Self::NeedsLogin => t.download_sign_in,
            Self::Failed(Phase::LowSpace) => t.download_no_space,
            Self::Failed(Phase::SourceChanged | Phase::IncompleteVolumes) => t.download_reselect,
            Self::Failed(Phase::DownloadFailed(queue::DownloadFailure::RateLimited { .. })) => t.download_rate_limited,
            Self::Failed(_) => t.download_failed,
            Self::Attention => t.download_attention,
            Self::Cleanup => t.cleanup_pending,
            Self::Activity(activity) => activity.label(),
        }.into()
    }
}

pub(super) struct DownloadJobUi {
    pub(super) key: String,
    pub(super) id: Uuid,
    pub(super) title: String,
    pub(super) stage: DownloadStage,
    pub(super) done: u64,
    pub(super) total: u64,
    pub(super) verified_progress: bool,
    pub(super) rate: u64,
    pub(super) eta: Option<u64>,
    pub(super) part: Option<PartProgressView>,
    pub(super) parts: Vec<PartProgressView>,
    pub(super) can_pause: bool,
    pub(super) can_cancel: bool,
    pub(super) space_shortfall: Option<archive::space_budget::SpaceShortfall>,
}

struct DownloadTask {
    durable: Durable,
    source: Arc<dyn ArchiveSource>,
    cancel: Arc<AtomicBool>,
    meter: Transfer,
    verified: Arc<AtomicBool>,
    /// UI actions target this generation; replacing it makes old clicks inert.
    action: Uuid,
    /// Separate from stable Job.id and task slot: only this worker may report completion.
    attempt: Option<Uuid>,
    foreground_install: Option<extraction::Foreground>,
    waiting_for_space: Option<archive::space_budget::CapacityWait>,
}

impl DownloadTask {
    fn stage(&self, running: bool) -> DownloadStage {
        if self.cancel.load(Ordering::Acquire) {
            if self.durable.job.phase == Phase::Paused {
                DownloadStage::Pausing
            } else {
                DownloadStage::Stopping
            }
        } else if self.durable.job.phase == Phase::Paused {
            DownloadStage::Paused
        } else if running {
            DownloadStage::Running
        } else if self.waiting_for_space.is_some() {
            DownloadStage::WaitingForSpace
        } else {
            DownloadStage::Queued
        }
    }
}

#[derive(Default)]
pub(crate) struct DownloadRegistry(
    Queue<Uuid, DownloadTask>,
    Arc<archive::space_budget::DiskBudget>,
    bool, // a single coalesced capacity watcher for this registry
);

impl DownloadRegistry {
    pub(super) fn managed_disk_budget(&self)->Arc<archive::space_budget::DiskBudget>{self.1.clone()}
    pub(super) fn install_budget(&self) -> archive::space_budget::InstallBudget {
        self.1.staging()
    }
    pub(super) fn has_capacity(&self) -> bool {
        self.0.has_capacity()
    }
    #[cfg(test)]
    pub(crate) fn is_active(&self) -> bool {
        self.0.ordered().next().is_some()
    }

    pub(super) fn worker(&self, key: &str) -> Option<Uuid> {
        self.0.find(key).map(|(id, _)| id)
    }

    pub(super) fn live_job(&self, key: &str) -> Option<(Uuid, Job)> {
        self.0.find(key).map(|(id, slot)| (id, slot.task.durable.job.clone()))
    }

    pub(super) fn work_state(&self, work: Uuid) -> Option<(Phase, Option<u8>, Option<DownloadStage>)> {
        self.0
            .ordered()
            .find(|(_, s)| s.task.durable.job.cloud_work == Some(work))
            .map(|(_, s)| {
                let t = &s.task;
                let percent = t.verified.load(Ordering::Acquire).then(|| {
                    let done = t.meter.downloaded.load(Ordering::Relaxed);
                    (done.saturating_mul(100) / t.meter.total.max(1)).min(100) as u8
                });
                (t.durable.job.phase, percent, Some(t.stage(s.running)))
            })
    }
}

impl WhiskyApp {
    pub(super) fn enqueue_parallel_download(
        &mut self,
        source: Arc<dyn ArchiveSource>,
        cx: &mut Context<Self>,
    ) {
        if self.offline() { return; }
        let Some(view) = self
            .cloud_archive_view
            .as_mut()
            .filter(|v| !v.busy() && !v.installed())
        else {
            return;
        };
        let Some(binding) = view.binding.clone() else {
            return;
        };
        if view.recovery_warning || !view.recovered.is_empty() || view.committed.is_some() {
            return;
        }
        if !self
            .download_registry
            .0
            .accepts(&view.key, binding.cache_id())
        {
            self.show_notice(s().cloud_library.busy, cx);
            return;
        }
        if view.begin_download(&binding).is_err() {
            view.result = Some(Notice::Failed);
            cx.notify();
            return;
        }
        let Some(durable) = view.durable.take() else {
            return;
        };
        let id = Uuid::new_v4();
        let selected = match binding.selected_objects(durable.job.group_entry) {
            Ok(selected) => selected,
            Err(_) => {
                view.durable = Some(durable);
                view.result = Some(Notice::SourceChanged);
                cx.notify();
                return;
            }
        };
        let total = selected.iter().map(|item| item.length).sum();
        let meter =
            Transfer::new(total, Default::default(), Default::default()).with_manifest(&selected);
        let intent = std::mem::take(&mut view.foreground_install_intent).then(||extraction::Foreground::new(view,&durable.job)).flatten();
        let task = DownloadTask {
            durable,
            source,
            cancel: Default::default(),
            meter,
            verified: Default::default(),
            action: id,
            attempt: None,
            foreground_install: intent,
            waiting_for_space: None,
        };
        if let Err(task) =
            self.download_registry
                .0
                .push(id, view.key.clone(), binding.cache_id(), task)
        {
            view.durable = Some(task.durable);
            view.result = Some(Notice::Failed);
            cx.notify();
            return;
        }
        view.worker = Some(id);
        view.tracking = true;
        view.result = None;
        view.active_source = None;
        self.pump_parallel_downloads(cx);
        self.advance_archive_startup(cx);
        cx.notify();
    }

    /// Keep already-dispatched reads to a safe checkpoint boundary; do not
    /// dispatch a later range after the user has switched the app offline.
    /// Coming back online leaves these explicitly paused jobs available for
    /// manual Resume, rather than conflating them with an untouched waiter.
    pub(crate) fn park_downloads_for_offline(&mut self, cx: &mut Context<Self>) {
        let ids = self.download_registry.0.ordered()
            .filter_map(|(id, slot)| (slot.running
                && slot.task.durable.job.phase == Phase::Downloading
                && !slot.task.cancel.load(Ordering::Acquire)).then_some(id))
            .collect::<Vec<_>>();
        let mut record_failed = false;
        for id in ids {
            let task = &mut self.download_registry.0.get_mut(id).unwrap().task;
            task.foreground_install = None;
            record_failed |= task.durable.update(|job| job.transition(Phase::Paused)).is_err();
            // Even on a journal I/O error, honor the offline boundary.
            task.cancel.store(true, Ordering::Release);
        }
        if record_failed {
            self.show_notice(s().cloud_archive.failed, cx);
        }
        cx.notify();
    }

    fn watch_parallel_capacity(&mut self, cx: &mut Context<Self>) {
        if self.download_registry.2 {
            return;
        }
        self.download_registry.2 = true;
        let events = self.download_registry.1.capacity_events();
        cx.spawn(async move |this, cx| {
            while events.recv().await.is_ok() {
                if !this.update(cx, |app, cx| {
                    app.pump_parallel_downloads(cx);
                    let waiting = app.download_registry.0.ordered()
                        .any(|(_, slot)| slot.task.waiting_for_space.is_some());
                    if !waiting {
                        app.download_registry.2 = false;
                    }
                    waiting
                }).unwrap_or(false) {
                    break;
                }
            }
        }).detach();
    }

    pub(crate) fn pump_parallel_downloads(&mut self, cx: &mut Context<Self>) {
        if self.offline() {
            return;
        }
        let budget = self.download_registry.1.clone();
        while let Some(id) = self.download_registry.0.reserve_next(|t| {
            t.durable.job.phase == Phase::Downloading && !t.cancel.load(Ordering::Acquire)
                && t.waiting_for_space.is_none_or(|wait| budget.capacity_changed(wait))
        }) {
            let attempt = Uuid::new_v4();
            let slot = self.download_registry.0.get_mut(id).unwrap();
            let t = &mut slot.task;
            t.attempt = Some(attempt);
            if t.foreground_install.as_mut().is_some_and(|it|!it.begin(attempt)){t.foreground_install=None;}
            // A queued or earlier worker's controls cannot act on this attempt.
            t.action = Uuid::new_v4();
            t.waiting_for_space = None;
            let binding = t.durable.job.binding.clone();
            let job = t.durable.job.clone();
            // Hold the per-work record lease until all I/O has left this worker,
            // even if the UI model/app is dropped meanwhile.
            let lease = t.durable.lease.clone();
            let source = t.source.clone();
            let budget = self.download_registry.1.clone();
            let cancel = t.cancel.clone();
            let telemetry = t.meter.start_attempt();
            let progress = t.meter.downloaded.clone();
            let verified = t.verified.clone();
            verified.store(false, Ordering::Release);
            let task = smol::unblock(move || {
                let _lease = lease;
                if !job.matches(&job.key, &binding, &job.container, job.cloud_work)
                    || !job.destination_valid()
                {
                    return Err(archive::download_issue(Phase::DownloadFailed(queue::DownloadFailure::Destination)));
                }
                // Pause requests cancel this attempt at a safe boundary instead
                // of parking a worker in one of the two network lanes.
                let source = transfer::CancellableSource {
                    source: source.as_ref(),
                    cancel: &cancel,
                };
                let group = binding.group_entry(job.group_entry)?;
                let batch = archive::download_group_reserved(
                    &data_root()?.join("downloads"),
                    &binding,
                    group,
                    &source,
                    &cancel,
                    &budget,
                    attempt,
                    |event| {
                        if let Ok(mut p) = telemetry.lock() {
                            p.publish(event, &progress);
                            verified.store(true, Ordering::Release);
                        }
                    },
                )?;
                let opening = batch.opening_entries()?;
                Ok((batch, opening))
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    this.finish_parallel_download(id, Some(attempt), result, cx)
                });
            })
            .detach();
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(300))
                        .await;
                    if !this
                        .update(cx, |this, cx| {
                            if !this.download_registry.0.get(id)
                                .is_some_and(|slot| slot.task.attempt == Some(attempt))
                            {
                                return false;
                            }
                            cx.notify();
                            true
                        })
                        .unwrap_or(false)
                    {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    fn finish_parallel_download(
        &mut self,
        id: Uuid,
        attempt: Option<Uuid>,
        result: io::Result<(DownloadBatch, Vec<PathBuf>)>,
        cx: &mut Context<Self>,
    ) {
        let Some(cur) = self
            .download_registry
            .0
            .get_mut(id)
            .filter(|s| s.task.attempt == attempt)
        else {
            return;
        };
        if cur.task.durable.job.phase == Phase::Downloading
            && !cur.task.cancel.load(Ordering::Acquire)
            && let Some(wait) = result.as_ref().err().and_then(archive::space_budget::download_waiting_for_space)
        {
            cur.task.attempt = None;
            cur.task.action = Uuid::new_v4();
            if let Some(token) = cur.task.foreground_install.as_mut() {
                token.reset_attempt();
            }
            cur.task.waiting_for_space = Some(wait);
            self.download_registry.0.release(id);
            self.watch_parallel_capacity(cx);
            // The reservation may have changed between the observation and
            // this callback. The per-volume generation prevents missed wakes
            // and retries without a capacity change.
            self.pump_parallel_downloads(cx);
            cx.notify();
            return;
        }
        if cur.task.durable.job.phase == Phase::Paused
            && attempt.is_some()
            && cur.task.cancel.load(Ordering::Acquire)
        {
            // The off-thread file writer is gone now. Its verified prefix is
            // durable, the same task remains visible, and a fresh Resume uses a new attempt.
            cur.task.attempt = None;
            cur.task.action = Uuid::new_v4();
            cur.task.cancel = Default::default();
            let summary = cur.task.durable.job.clone();
            self.download_registry.0.release(id);
            self.apply_parallel_summary(summary);
            self.pump_parallel_downloads(cx);
            self.advance_archive_startup(cx);
            cx.notify();
            return;
        }
        let Some(slot) = self.download_registry.0.remove(id) else {
            return;
        };
        let mut durable = slot.task.durable;
        let mut handoff = None;
        let mut notice = None;
        let mut journal_failed = false;
        if durable.job.phase == Phase::Downloading && !slot.task.cancel.load(Ordering::Acquire) {
            let shortfall = result.as_ref().err().and_then(archive::space_budget::space_shortfall);
            let transition = match result {
                Ok((batch, opening)) => {
                    handoff = Some((batch, opening));
                    Some(Phase::AwaitingReview)
                }
                Err(e) => Some(queue::download_failure(&e)),
            };
            if transition.is_some_and(|phase| durable.update(|job| {
                job.transition(phase)?;
                if phase == Phase::LowSpace { job.space_shortfall = shortfall; }
                Ok(())
            }).is_err())
            {
                handoff = None;
                journal_failed = true;
                // No claim that a new state reached disk; a later launch may
                // find the previous record if its volume could not be written.
                notice = Some(Notice::Failed);
                if let Some(phase) = transition.filter(|p| *p != Phase::AwaitingReview) {
                    durable.job.transition(phase).ok();
                    if phase == Phase::LowSpace { durable.job.space_shortfall = shortfall; }
                } else {
                    durable.job.transition(Phase::DownloadFailed(queue::DownloadFailure::Local)).ok();
                }
            }
        }
        let summary = durable.job.clone();
        let parked = self.cloud_library.parked_imports.get(&slot.key)
            .filter(|v| v.worker == Some(id)).map(|v| v.id);
        let previous = parked.and_then(|view| self.enter_parked_archive(view));
        let mut foreground = None;
        if let Some(view) = self
            .cloud_archive_view
            .as_mut()
            .filter(|v| v.worker == Some(id) && v.key == slot.key)
        {
            view.worker = None;
            view.restore_job_intent(&summary);
            view.recovered_download = !matches!(summary.phase, Phase::Cancelled | Phase::Complete);
            view.tracking = view.recovered_download;
            view.result = notice;
            if let Some((batch, opening)) = handoff {
                foreground = slot.task.foreground_install;
                view.active_source = Some(slot.task.source);
                view.batch = Some(batch);
                view.opening = opening;
                view.local_files.clear();
            }
            // The matching view exclusively owns the verified batch. A
            // separate, identity-checked approval permits private staging only.
            view.durable = Some(durable);
        }
        self.apply_parallel_summary(summary);
        if journal_failed {
            self.show_notice(s().cloud_archive.download_status_unsaved, cx);
        }
        if self.cloud_archive_view.as_ref().is_some_and(|v|
            foreground.as_ref().is_some_and(|token| token.authorizes_preparation(v, attempt)))
        {
            self.prepare_archive_with_intent(None, true, cx);
        }
        self.exit_parked_archive(previous);
        self.pump_parallel_downloads(cx);
        self.advance_archive_startup(cx);
        cx.notify();
    }

    pub(super) fn has_foreground_archive_intent(&self, worker: Uuid) -> bool {
        self.download_registry.0.get(worker)
            .is_some_and(|slot| slot.task.foreground_install.is_some())
    }

    pub(crate) fn revoke_foreground_install_intent(&mut self) {
        self.forget_archive_secrets();
        if let Some(view) = self.cloud_archive_view.as_mut() {
            view.foreground_install_intent = false;
            view.external.revoke();
        }
    }

    pub(crate) fn revoke_window_focus_intent(&mut self) {
        if let Some(view) = self.cloud_archive_view.as_mut() {
            view.external.revoke_auto();
        }
    }

    pub(super) fn apply_parallel_summary(&mut self, summary: Job) {
        if summary.phase.is_terminal() && !summary.needs_cleanup() {
            self.reconcile_terminal_download(&summary.key, summary.id);
            return;
        }
        self.cloud_library.task_scan_generation =
            self.cloud_library.task_scan_generation.wrapping_add(1);
        self.cloud_library.startup_queue
            .retain(|job| job.key != summary.key || job.id != summary.id);
        self.cloud_library
            .saved_tasks
            .retain(|j| j.key != summary.key);
        self.cloud_library.saved_tasks.push(summary);
    }

    pub(super) fn stop_parallel_for_provider(
        &mut self,
        provider: Provider,
        cx: &mut Context<Self>,
    ) {
        let jobs = self
            .download_registry
            .0
            .ordered()
            .filter_map(|(id, s)| (s.task.durable.job.binding.provider() == provider).then_some(id))
            .collect::<Vec<_>>();
        let mut waiting = Vec::new();
        // Mark every matching job before freeing a slot. Otherwise removing a
        // waiter could dispatch a different job with the just-revoked role.
        for id in jobs {
            let Some(slot) = self.download_registry.0.get_mut(id) else {
                continue;
            };
            if matches!(
                slot.task.durable.job.phase,
                Phase::Downloading | Phase::Paused
            ) {
                let _ = slot
                    .task
                    .durable
                    .update(|job| job.transition(Phase::NeedsLogin));
                slot.task.cancel.store(true, Ordering::Release);
                if !slot.running {
                    waiting.push(id);
                }
            }
        }
        for id in waiting {
            self.finish_parallel_download(id, None, Err(io::ErrorKind::Interrupted.into()), cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_archive_task_pause(
        &mut self,
        key: &str,
        action: Uuid,
        cx: &mut Context<Self>,
    ) {
        let offline = self.offline();
        let Some((id, _)) = self
            .download_registry
            .0
            .find(key)
            .filter(|(_, s)| s.task.action == action)
        else {
            return;
        };
        let Some(slot) = self
            .download_registry
            .0
            .get_mut(id)
            .filter(|s| !s.task.cancel.load(Ordering::Acquire))
        else {
            return;
        };
        let pause = match slot.task.durable.job.phase {
            Phase::Paused => false,
            Phase::Downloading => true,
            _ => return,
        };
        if !pause && offline {
            self.show_notice(s().cloud_archive.offline_resume, cx);
            return;
        }
        slot.task.foreground_install = None;
        let phase = if pause {
            Phase::Paused
        } else {
            Phase::Downloading
        };
        if slot
            .task
            .durable
            .update(|job| job.transition(phase))
            .is_err()
        {
            self.show_notice(s().cloud_archive.failed, cx);
            return;
        }
        slot.task.meter.paused.store(pause, Ordering::Release);
        slot.task.meter.reset_speed();
        slot.task.action = Uuid::new_v4();
        if pause && slot.running {
            slot.task.cancel.store(true, Ordering::Release);
        }
        if !pause {
            // The user may have freed unrelated files. Unlike an automatic
            // wake, Resume should probe this task's capacity again even if
            // no tracked promise on the volume has changed.
            slot.task.waiting_for_space = None;
            self.download_registry.0.await_at_back(id);
        }
        self.pump_parallel_downloads(cx);
        cx.notify();
    }

    pub(super) fn cancel_archive_task(&mut self, key: &str, epoch: Uuid, cx: &mut Context<Self>) {
        if let Some((id, _)) = self.download_registry.0.find(key) {
            let Some(slot) = self.download_registry.0.get_mut(id).filter(|s|
                s.task.action == epoch && !s.task.cancel.load(Ordering::Acquire)
                && matches!(s.task.durable.job.phase, Phase::Paused | Phase::Downloading)
            ) else {
                self.refresh_stale_archive_action(cx);
                return;
            };
            if slot.task.durable.update(|j| j.transition(Phase::Cancelled)).is_err() {
                self.show_notice(s().cloud_archive.download_status_unsaved, cx);
                return;
            }
            slot.task.cancel.store(true, Ordering::Release);
            if !slot.running {
                self.finish_parallel_download(id, None, Err(io::ErrorKind::Interrupted.into()), cx);
            }
            cx.notify();
            return;
        }

        // A foreground sheet may hold the lease; use it only if it still
        // owns the requested job. Otherwise acquire the same per-work lock.
        let opened = self.cloud_archive_view.as_ref().filter(|v| v.key == key);
        if opened.is_some_and(|v| v.busy() || v.recovery_warning || v.prepared.is_some()
            || v.committed.is_some() || !v.recovered.is_empty())
        {
            self.refresh_stale_archive_action(cx);
            return;
        }
        let result = data_root().and_then(|data| {
            if let Some(d) = opened.and_then(|v| v.durable.as_ref()) {
                if d.job.action_epoch() != epoch { return Ok(None); }
                d.lease.cancel_download(&data, epoch)
            } else {
                queue::Lease::acquire(&data, key)?.cancel_download(&data, epoch)
            }
        });
        match result {
            Ok(Some(job)) => {
                if let Some(v) = self.cloud_archive_view.as_mut().filter(|v| v.key == job.key)
                    && let Some(d) = v.durable.as_mut().filter(|d| d.job.action_epoch() == epoch)
                {
                    d.job = job.clone();
                    v.tracking = false;
                    v.recovered_download = false;
                    v.foreground_install_intent = false;
                    v.result = None;
                }
                self.apply_parallel_summary(job);
                self.advance_archive_startup(cx);
                cx.notify();
            }
            Ok(None) => self.refresh_stale_archive_action(cx),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.refresh_stale_archive_action(cx),
            Err(_) => self.show_notice(s().cloud_archive.download_status_unsaved, cx),
        }
    }

    fn refresh_stale_archive_action(&mut self, cx: &mut Context<Self>) {
        self.refresh_saved_downloads(cx);
        self.show_notice(s().cloud_archive.download_task_updated, cx);
        cx.notify();
    }

    /// Only the currently parked action may retry; a second click cannot
    /// start a duplicate worker. The fresh attempt remeasures the volume.
    pub(super) fn recheck_archive_space(&mut self, key: &str, action: Uuid, cx: &mut Context<Self>) {
        let Some(id) = self.download_registry.worker(key) else { return };
        let Some(slot) = self.download_registry.0.get_mut(id) else { return };
        if slot.task.action != action || slot.running || slot.task.stage(false) != DownloadStage::WaitingForSpace { return; }
        slot.task.waiting_for_space = None;
        slot.task.action = Uuid::new_v4();
        self.pump_parallel_downloads(cx);
        cx.notify();
    }

    pub(super) fn open_archive_task(&mut self, key: &str, id: Uuid, cx: &mut Context<Self>) {
        if let Some(v) = self.cloud_archive_view.iter()
            .chain(self.cloud_library.parked_imports.values())
            .find(|v| v.key == key && v.id == id)
        {
            let (title, container, work) = (v.title.clone(), v.container.clone(), v.cloud_work);
            self.open_archive_view_mode(title, key.to_owned(), container, work, true, false, cx);
        } else if let Some(job) = self
            .download_registry
            .0
            .find(key)
            .filter(|(_, s)| s.task.action == id)
            .map(|(_, s)| s.task.durable.job.clone())
        {
            if let Some(container) = job.container.to_str() {
                self.open_archive_view_mode(
                    job.title,
                    job.key,
                    container.into(),
                    job.cloud_work,
                    true,
                    false,
                    cx,
                );
            }
        } else if let Some(job) = self
            .cloud_library
            .saved_tasks
            .iter()
            .find(|j| j.key == key && j.action_epoch() == id)
            .cloned()
        {
            if self.open_saved_download(&job, true, false, cx) == OpenOutcome::Invalid {
                self.show_notice(durable::phase_label(job.phase), cx);
                self.refresh_saved_downloads(cx);
            }
        }
    }

    pub(super) fn archive_download_rows(&self) -> Vec<DownloadJobUi> {
        let mut rows = self
            .download_registry
            .0
            .ordered()
            .map(|(_, slot)| {
                let task = &slot.task;
                let verified_progress = task.verified.load(Ordering::Acquire);
                let (done, rate, eta, part, parts) = task.meter.snapshot();
                let stage = task.stage(slot.running);
                DownloadJobUi {
                    key: slot.key.clone(),
                    id: task.action,
                    title: task.durable.job.title.clone(),
                    stage,
                    done,
                    total: task.meter.total,
                    verified_progress,
                    rate,
                    eta,
                    part,
                    parts,
                    can_pause: !matches!(stage, DownloadStage::Stopping | DownloadStage::Pausing),
                    can_cancel: !matches!(stage, DownloadStage::Stopping | DownloadStage::Pausing),
                    space_shortfall: task.waiting_for_space.and_then(|w| w.shortfall()),
                }
            })
            .collect::<Vec<_>>();
        // Local work can outlive its sheet or start before the journal scan.
        // It supersedes the saved row, but never attests downloaded bytes.
        let mut activity_row = |key: &str, id, title: &str, activity| {
            rows.push(DownloadJobUi {
                key: key.to_owned(), id, title: title.to_owned(),
                stage: DownloadStage::Activity(activity),
                done: 0, total: 0, verified_progress: false, rate: 0, eta: None,
                part: None, parts: Vec::new(), can_pause: false, can_cancel: false,
                space_shortfall: None,
            });
        };
        for (key, task) in &self.cloud_library.cleaning {
            activity_row(key, task.id, &task.title, task.activity);
        }
        let active_views: Vec<_> = self.cloud_archive_view.iter()
            .chain(self.cloud_library.parked_imports.values())
            .filter(|v| v.activity.is_some() && self.download_registry.worker(&v.key).is_none())
            .collect();
        for v in &active_views {
            if let Some(activity) = v.activity {
                activity_row(&v.key, v.id, &v.title, activity);
            }
        }
        rows.extend(
            self.cloud_library
                .saved_tasks
                .iter()
                .filter(|j| self.download_registry.worker(&j.key).is_none())
                .filter(|j| !self.cloud_library.cleaning.contains_key(&j.key)
                    && !active_views.iter().any(|v| v.key == j.key))
                .filter_map(|saved| {
                    let view = self.cloud_archive_view.as_ref()
                        .filter(|v| v.key == saved.key)
                        .or_else(|| self.cloud_library.parked_imports.get(&saved.key));
                    // A bounded automatic disk scan cannot overwrite an
                    // already open transfer's current local transition.
                    let j = view.and_then(|v| v.durable.as_ref().map(|d| &d.job))
                        .filter(|job| job.id == saved.id).unwrap_or(saved);
                    if j.phase.is_terminal() && !j.needs_cleanup() {
                        return None;
                    }
                    let verified_progress = view.is_some_and(|v| v.batch.is_some())
                        && matches!(j.phase, Phase::AwaitingReview | Phase::Installing | Phase::Complete);
                    let total = j
                        .binding
                        .selected_objects(j.group_entry)
                        .ok()
                        .map_or(0, |files| files.iter().map(|o| o.length).sum());
                    let stage = match j.phase {
                        Phase::Downloading
                            if self.cloud_archive_view.as_ref().is_some_and(|v| {
                                v.key == j.key
                                    && v.local_busy()
                                    && v.committed.is_none()
                                    && v.prepared.is_none()
                            }) =>
                        {
                            DownloadStage::Restoring
                        }
                        Phase::Downloading
                            if self
                                .cloud_library
                                .startup_queue
                                .iter()
                                .any(|pending| pending.key == j.key) =>
                        {
                            DownloadStage::Queued
                        }
                        Phase::Complete if j.needs_cleanup() => DownloadStage::Cleanup,
                        Phase::Paused => DownloadStage::Paused,
                        Phase::Installing if self.archive_install_active(&j.key) => DownloadStage::Installing,
                        Phase::AwaitingReview | Phase::Installing => DownloadStage::Review,
                        phase => DownloadStage::failure_stage(phase).unwrap_or(DownloadStage::Attention),
                    };
                    Some(DownloadJobUi {
                        key: j.key.clone(),
                        id: j.action_epoch(),
                        title: j.title.clone(),
                        stage,
                        done: if verified_progress { total } else { 0 },
                        total,
                        verified_progress,
                        rate: 0,
                        eta: None,
                        part: None,
                        parts: Vec::new(),
                        can_pause: false,
                        can_cancel: j.phase.cancellable_download() && stage != DownloadStage::Restoring,
                        space_shortfall: j.space_shortfall,
                    })
                }),
        );
        #[cfg(all(test, feature = "visual-test", target_os = "linux"))]
        if let Some(v) = self.cloud_archive_view.as_ref().filter(|v| v.id.is_nil())
            && let Some(meter) = &v.transfer
        {
            let (done, rate, eta, part, parts) = meter.snapshot();
            rows.push(DownloadJobUi {
                key: v.key.clone(),
                id: v.id,
                title: v.title.clone(),
                stage: DownloadStage::Running,
                done,
                total: meter.total,
                verified_progress: true,
                rate,
                eta,
                part,
                parts,
                can_pause: true,
                can_cancel: true,
                space_shortfall: None,
            });
        }
        rows
    }

    #[cfg(test)]
    pub(super) fn archive_test_cancel_flag(&self, id: Uuid) -> Option<Arc<AtomicBool>> {
        self.download_registry
            .0
            .get(id)
            .map(|s| s.task.cancel.clone())
    }
}
