//! Restart does not extract, install, open or clean cached archives.
use super::*;

pub(super) struct Durable {
    pub(super) job: Job,
    pub(super) lease: Arc<queue::Lease>,
}
impl Durable {
    pub(super) fn update(&mut self, f: impl FnOnce(&mut Job) -> io::Result<()>) -> io::Result<()> {
        let mut next = self.job.clone();
        f(&mut next)?;
        self.lease.save(&next)?;
        self.job = next;
        Ok(())
    }
}
pub(crate) fn phase_label(p: Phase) -> &'static str {
    match p {
        Phase::Downloading => s().cloud_archive.resume_pending,
        Phase::Paused => s().cloud_library.paused,
        Phase::Cancelled => s().common.cancel,
        Phase::NeedsLogin => s().cloud_archive.sign_in_again,
        Phase::LowSpace => s().global_saves.low_space,
        Phase::SourceChanged => s().cloud_archive.source_changed,
        Phase::IncompleteVolumes => s().cloud_archive.incomplete_volumes,
        Phase::DownloadFailed(reason) => {
            use queue::DownloadFailure::*;
            let t = &s().cloud_archive;
            match reason {
                Connection => t.download_connection_failed,
                Provider => t.download_provider_failed,
                Integrity => t.download_integrity_failed,
                Local => t.download_local_failed,
                Destination => t.download_destination_changed,
                RateLimited { .. } => t.download_rate_limited,
            }
        },
        Phase::AwaitingReview => s().cloud_archive.review_download,
        Phase::Installing => s().cloud_archive.install_interrupted,
        Phase::Complete => s().cloud_archive.installed,
    }
}
impl ArchiveView {
    pub(super) fn install_approval(&self, path: &Path) -> io::Result<archive::InstallApproval> {
        match &self.durable {
            Some(d) => d.job.approved_install(path),
            None => {
                let approval=self.picked_target.as_ref()
                    .filter(|a|a.library==path && a.container==Path::new(&self.container)
                        && Some(a.container_node)==self.container_node)
                    .ok_or(io::ErrorKind::InvalidInput)?;
                approval.check()?;
                Ok(approval.clone())
            }
        }
    }
    pub(super) fn published_or_unknown(&self) -> bool {
        self.durable
            .as_ref()
            .is_some_and(|d| d.job.phase == Phase::Installing)
    }
    pub(super) fn mark_job(&mut self, phase: Phase) -> bool {
        if self
            .durable
            .as_mut()
            .is_some_and(|d| d.update(|j| j.transition(phase)).is_err())
        {
            self.result = Some(Notice::Failed);
            return false;
        }
        true
    }
    pub(super) fn journal_lease(&self) -> io::Result<Arc<queue::Lease>> {
        if let Some(d) = &self.durable {
            Ok(d.lease.clone())
        } else {
            Ok(Arc::new(queue::Lease::acquire(&data_root()?, &self.key)?))
        }
    }
    pub(super) fn mark_destination(&mut self, path: &Path) -> bool {
        if self.published_or_unknown() || self.committed.is_some() || !self.recovered.is_empty() {
            return false;
        }
        let approval=archive::InstallApproval::capture(Path::new(&self.container),path)
            .ok().filter(|approval|Some(approval.container_node)==self.container_node);
        let Some(approval)=approval else {
            self.result=Some(Notice::Failed);return false;
        };
        if self.durable.as_mut().is_some_and(|d|d.update(|j|j.destination(&approval)).is_err()){
            self.result=Some(Notice::Failed);return false;
        }
        self.picked_target=Some(approval);
        true
    }
    pub(super) fn restore_job_intent(&mut self, job: &Job) {
        self.install_root = job
            .destination
            .clone()
            .filter(|p| local_install_path(p) && job.destination_valid());
        self.picked_target=self.install_root.as_deref().and_then(|root|job.approved_install(root).ok());
        self.chosen_archive_group=job.group_entry;
        self.cleanup_pref = job.cleanup;
    }
    pub(super) fn restore_journal(&mut self) -> io::Result<()> {
        let Some(binding) = &self.binding else {
            return Ok(());
        };
        let data = data_root()?;
        if queue::load(&data, &self.key)?.is_none() {
            return Ok(());
        }
        let lease = self.journal_lease()?;
        let Some(job) = queue::load(&data, &self.key)? else {
            return Ok(());
        };
        if !job.matches(
            &self.key,
            binding,
            Path::new(&self.container),
            self.cloud_work,
        ) {
            if job.binding.same_id(binding) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(());
        }
        // A terminal download is not proof of an installation. Only a
        // separate, explicit cleanup decision needs to reopen its lease.
        if job.phase.is_terminal() && !job.needs_cleanup() { return Ok(()); }
        self.cleanup_choice = job.needs_cleanup();
        self.restore_job_intent(&job);
        self.recovered_download = !matches!(job.phase, Phase::Cancelled | Phase::Complete);
        self.tracking = self.recovered_download;
        self.result = match job.phase {
            Phase::Complete => Some(Notice::Installed),
            _ => self.result,
        };
        self.durable = Some(Durable { job, lease });
        Ok(())
    }
    pub(super) fn begin_download(&mut self, binding: &Binding) -> io::Result<()> {
        let entry=binding.group_entry(self.chosen_archive_group)?;
        let lease = self.journal_lease()?;
        let mut current = binding_store()?.load(&self.key)?;
        if current.is_none()
            && let Some(work) = self.cloud_work
        {
            current = load_archive_shelf()?
                .into_iter()
                .find(|w| w.id == work && w.container == self.container && !w.registered)
                .and_then(|w| w.migration.and_then(|m| m.binding()));
        }
        if !current.is_some_and(|b| b.same_id(binding) && b.objects() == binding.objects()) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if self
            .durable
            .as_ref()
            .is_some_and(|d| matches!(d.job.phase, Phase::Complete | Phase::Cancelled))
        {
            self.durable = None;
        }
        if self.durable.is_none() {
            let old = queue::load(&data_root()?, &self.key)?;
            let job = if let Some(old) = old.filter(|j| {
                j.binding.same_id(binding)
                    && !matches!(j.phase, Phase::Complete | Phase::Cancelled)
            }) {
                old
            } else {
                Job::new(
                    self.key.clone(),
                    self.title.clone(),
                    self.cloud_work,
                    self.container.clone().into(),
                    self.container_node.ok_or(io::ErrorKind::InvalidInput)?,
                    self.install_root.as_deref().map(|p|self.install_approval(p)).transpose()?,
                    self.cleanup_pref,
                    binding.clone(),
                    self.active_client.clone(),
                )?
            };
            self.durable = Some(Durable { job, lease });
        }
        let d = self.durable.as_mut().unwrap();
        if !d.job.matches(
            &self.key,
            binding,
            Path::new(&self.container),
            self.cloud_work,
        ) || matches!(
            d.job.phase,
            Phase::Installing | Phase::Complete | Phase::AwaitingReview
        ) || d
            .job
            .client
            .as_deref()
            .is_some_and(|f| self.active_client.as_deref() != Some(f))
            || d.job.destination != self.install_root
            || !d.job.destination_valid()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        d.update(|j| {
            j.start_download()?;
            j.group_entry=Some(entry);
            j.client = self.active_client.clone();
            j.cleanup = self.cleanup_pref;
            Ok(())
        })
    }
}
impl WhiskyApp {
    pub(super) fn archive_install_active(&self, key: &str) -> bool {
        self.cloud_archive_view.as_ref().is_some_and(|v| {
            v.key == key && (v.registration.active.is_some()
                || (v.local_busy() && v.published_or_unknown()))
        })
    }

    pub(crate) fn cloud_work_task(&self, work: Uuid) -> Option<(Phase, Option<u8>, Option<DownloadStage>)> {
        if let Some(task) = self.download_registry.work_state(work) {
            return Some(task);
        }
        let view = self.cloud_archive_view.as_ref().filter(|v| v.cloud_work == Some(work));
        let j = view.and_then(|v| v.durable.as_ref().map(|d| &d.job))
            .or_else(|| self.cloud_library.saved_tasks.iter().find(|j| j.cloud_work == Some(work)))?;
        let stage = match j.phase {
            Phase::Downloading if view.is_some_and(|v| v.local_busy()) => Some(DownloadStage::Restoring),
            Phase::Downloading if self.cloud_library.startup_queue.iter().any(|p| p.key == j.key) => Some(DownloadStage::Queued),
            Phase::Installing if self.archive_install_active(&j.key) => Some(DownloadStage::Installing),
            Phase::AwaitingReview => Some(DownloadStage::Review),
            phase => DownloadStage::failure_stage(phase),
        };
        let percent = view.is_some_and(|v| v.batch.is_some() && matches!(j.phase,
            Phase::AwaitingReview | Phase::Installing | Phase::Complete)).then_some(100);
        Some((j.phase, percent, stage))
    }
    pub(crate) fn archive_download_client(&self) -> Option<&str> {
        self.cloud_archive_view
            .as_ref()?
            .durable
            .as_ref()?
            .job
            .client
            .as_deref()
    }
    pub(crate) fn archive_download_needs_login(&mut self) {
        if let Some(v) = self.cloud_archive_view.as_mut().filter(|v| {
            v.durable
                .as_ref()
                .is_some_and(|d| d.job.phase.cancellable_download())
        }) && v.mark_job(Phase::NeedsLogin)
        {
            v.result = Some(Notice::SignInAgain);
        }
    }
    pub(super) fn pause_archive_job(&mut self, flag: &Arc<AtomicBool>) {
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| {
            v.transfer
                .as_ref()
                .is_some_and(|t| Arc::ptr_eq(&t.paused, flag))
                && v.cancel
                    .as_ref()
                    .is_some_and(|f| !f.load(Ordering::Relaxed))
                && v.durable
                    .as_ref()
                    .is_some_and(|d| matches!(d.job.phase, Phase::Downloading | Phase::Paused))
        }) else {
            return;
        };
        let paused = !flag.load(Ordering::Relaxed);
        if v.mark_job(if paused {
            Phase::Paused
        } else {
            Phase::Downloading
        }) {
            flag.store(paused, Ordering::Relaxed);
            if let Some(transfer) = v.transfer.as_mut() {
                transfer.reset_speed();
            }
        }
    }
    pub(super) fn cancel_archive_job(&mut self, flag: &Arc<AtomicBool>, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_mut().filter(|v| {
            v.cancel.as_ref().is_some_and(|f| Arc::ptr_eq(f, flag))
                && v.committed.is_none()
                && v.recovered.is_empty()
                && !v.published_or_unknown()
        }) else {
            return;
        };
        let cancelling_job = v.preparation.is_none()
            && (v.transfer.is_some()
                || v.durable.as_ref().is_some_and(|d| {
                    matches!(d.job.phase, Phase::Downloading | Phase::Paused)
                }));
        if cancelling_job && !v.mark_job(Phase::Cancelled) {
            return;
        }
        flag.store(true, Ordering::Relaxed);
        self.refresh_saved_downloads(cx);
    }
    /// Retire only the authoritative journal attempt. A quick rebind may
    /// already have created a new task with the same work key.
    pub(super) fn reconcile_terminal_download(&mut self, key: &str, id: Uuid) {
        self.cloud_library.task_scan_generation =
            self.cloud_library.task_scan_generation.wrapping_add(1);
        self.cloud_library
            .saved_tasks
            .retain(|job| job.key != key || job.id != id);
        self.cloud_library
            .startup_queue
            .retain(|job| job.key != key || job.id != id);
    }

    pub(super) fn accept_saved_task_scan(&mut self, generation: u64, mut rows: Vec<Job>) -> bool {
        if self.cloud_library.task_scan_generation != generation {
            return false;
        }
        rows.retain(|job| !job.phase.is_terminal() || job.needs_cleanup());
        self.cloud_library.saved_tasks = rows;
        self.cloud_library.saved_tasks_scanned = true;
        self.seed_archive_startup();
        true
    }

    fn seed_archive_startup(&mut self) {
        let library = &mut self.cloud_library;
        if library.startup_enabled && library.startup_needs_rows && library.saved_tasks_scanned {
            library.startup_needs_rows = false;
            library.startup_queue = library.saved_tasks.iter()
                .filter(|row| row.can_auto_resume())
                .cloned().collect();
        }
    }

    pub(super) fn refresh_saved_downloads(&mut self, cx: &mut Context<Self>) {
        self.cloud_library.task_scan_generation =
            self.cloud_library.task_scan_generation.wrapping_add(1);
        let generation = self.cloud_library.task_scan_generation;
        let scan = cx
            .background_executor()
            .spawn(async { data_root().and_then(|p| queue::pending(&p)) });
        cx.spawn(async move |this, cx| {
            if let Ok(rows) = scan.await {
                let _ = this.update(cx, |this, cx| {
                    if this.accept_saved_task_scan(generation, rows) {
                        this.advance_archive_startup(cx);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn restore_archive_startup(&mut self, cx: &mut Context<Self>) {
        if self.demo {
            return;
        }
        self.cloud_library.startup_generation = self.cloud_library.startup_generation.wrapping_add(1);
        let startup = self.cloud_library.startup_generation;
        self.cloud_library.task_scan_generation =
            self.cloud_library.task_scan_generation.wrapping_add(1);
        let generation = self.cloud_library.task_scan_generation;
        let scan = cx.background_executor().spawn(async {
            let enabled =
                crate::cloud_preferences::CloudPreferences::load().resume_downloads_on_startup;
            (enabled, data_root().and_then(|p| queue::pending(&p)).ok())
        });
        cx.spawn(async move |this, cx| {
            let (enabled, rows) = scan.await;
            let _ = this.update(cx, |this, cx| {
                this.finish_archive_startup_scan(startup, generation, enabled, rows, cx);
            });
        })
        .detach();
    }

    pub(super) fn finish_archive_startup_scan(
        &mut self,
        startup: u64,
        row_generation: u64,
        enabled: bool,
        rows: Option<Vec<Job>>,
        cx: &mut Context<Self>,
    ) {
        if self.cloud_library.startup_generation != startup {
            return;
        }
        // A shelf refresh may supersede the snapshot, never initialization of
        // startup preferences. Use the newer accepted rows (with any exact
        // terminal reconciliations) or wait for a fresh full read.
        self.cloud_library.startup_enabled = enabled;
        self.cloud_library.startup_needs_rows = enabled;
        if !enabled {
            self.cloud_library.startup_queue.clear();
        }
        if let Some(rows) = rows {
            self.accept_saved_task_scan(row_generation, rows);
        }
        self.seed_archive_startup();
        if self.cloud_library.startup_needs_rows {
            self.refresh_saved_downloads(cx);
        }
        self.advance_archive_startup(cx);
        cx.notify();
    }

    pub(crate) fn disable_archive_startup(&mut self) {
        self.cloud_library.startup_generation = self.cloud_library.startup_generation.wrapping_add(1);
        self.cloud_library.startup_enabled = false;
        self.cloud_library.startup_needs_rows = false;
        self.cloud_library.startup_queue.clear();
    }
    pub(crate) fn advance_archive_startup(&mut self, cx: &mut Context<Self>) {
        if !self.cloud_library.startup_enabled
            || self.cloud_library.startup_queue.is_empty()
            || !self.download_registry.has_capacity()
            || self.cloud_pref_pending()
            || self.offline()
            || self.settings
            || self.preview.sheet.is_some()
            || self.cloud_library.expanded
            || self.cloud_archive_view.as_ref().is_some_and(|v| {
                v.local_busy()
                    || v.cleanup_choice
                    || v.committed.is_some()
                    || v.prepared.is_some()
                    || !v.recovered.is_empty()
                    || v.published_or_unknown()
                    || v.recovery_warning
                    || (v.tracking && v.worker.is_none() && !v.recovered_download)
            })
        {
            return;
        }
        while let Some(job) = self.cloud_library.startup_queue.front().cloned() {
            if self.download_registry.worker(&job.key).is_some() || self
                .cloud_archive_view
                .as_ref()
                .is_some_and(|v| v.key == job.key)
            {
                self.cloud_library.startup_queue.pop_front();
                continue;
            }
            match self.open_saved_download(&job, false, true, cx) {
                OpenOutcome::Deferred => return,
                OpenOutcome::Opened => {
                    self.cloud_library.startup_queue.pop_front();
                    return;
                }
                OpenOutcome::Invalid => {
                    self.cloud_library.startup_queue.pop_front();
                }
            }
        }
    }
    pub(super) fn open_saved_download(
        &mut self,
        j: &Job,
        present: bool,
        auto: bool,
        cx: &mut Context<Self>,
    ) -> OpenOutcome {
        let Some(container) = j.container.to_str() else {
            return OpenOutcome::Invalid;
        };
        let mut current = match binding_store().and_then(|s| s.load(&j.key)) {
            Ok(b) => b,
            Err(_) => return OpenOutcome::Invalid,
        };
        if let Some(id) = j.cloud_work {
            let Some(w) = self.cloud_library.work(id).filter(|w| {
                w.container == container
                    && cloud_work_key(w.id) == j.key
                    && (!w.registered || j.phase == Phase::Installing || j.needs_cleanup())
            }) else {
                return OpenOutcome::Invalid;
            };
            current = current.or_else(|| w.migration.as_ref()?.binding());
        }
        if !current.is_some_and(|b| j.matches(&j.key, &b, &j.container, j.cloud_work)) {
            return OpenOutcome::Invalid;
        }
        self.open_archive_view_mode(
            j.title.clone(),
            j.key.clone(),
            container.into(),
            j.cloud_work,
            present,
            auto,
            cx,
        )
    }
    pub(crate) fn schedule_archive_retry(&mut self, cx: &mut Context<Self>) {
        let Some(Phase::DownloadFailed(queue::DownloadFailure::RateLimited { retry_after })) =
            self.cloud_archive_view.as_ref().and_then(|v| v.durable.as_ref()).map(|d| d.job.phase)
        else { return };
        let wait = retry_after.saturating_sub(queue::unix_now());
        if wait == 0 || self.cloud_library.retry_wakeup == Some(retry_after) { return; }
        self.cloud_library.retry_wakeup = Some(retry_after);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(wait.min(3600))).await;
            let _ = this.update(cx, |this, cx| {
                if this.cloud_library.retry_wakeup == Some(retry_after) {
                    this.cloud_library.retry_wakeup = None;
                    cx.notify();
                }
            });
        }).detach();
    }

    pub(super) fn archive_retry_allowed(&self) -> bool {
        self.cloud_archive_view.as_ref().and_then(|v| v.durable.as_ref())
            .is_none_or(|d| d.job.phase.download_retry_allowed(queue::unix_now()))
    }

    pub(super) fn restore_download_action(&mut self, auto: bool, cx: &mut Context<Self>) {
        let Some(v) = self.cloud_archive_view.as_ref() else {
            return;
        };
        let Some(d) = &v.durable else {
            return;
        };
        match d.job.phase {
            Phase::Downloading if auto && d.job.can_auto_resume() && !self.offline() => {
                match d.job.binding.provider() {
                    Provider::GoogleDrive => self.resume_google_download(cx),
                    Provider::OneDrive => self.resume_onedrive_download(cx),
                }
            }
            Phase::AwaitingReview => {
                let binding = d.job.binding.clone();
                let group_entry=d.job.group_entry;
                self.archive_job(
                    cx,
                    move |cancel| {
                        let root=data_root()?.join("downloads");
                        let b=match group_entry{
                            Some(entry)=>archive::reopen_group_batch(&root,&binding,entry,&cancel)?,
                            None=>archive::reopen_batch(&root,&binding,&cancel)?,
                        };
                        let opening = b.opening_entries()?;
                        Ok((b, opening))
                    },
                    |this, r, cx| {
                        let v = this.cloud_archive_view.as_mut().unwrap();
                        match r {
                            Ok((b, op)) => {
                                if b.group_count()==1 && b.external_required(){v.result=Some(Notice::OpenOutside);}
                                v.batch = Some(b);
                                v.opening = op;
                                this.recover_external_result(cx);
                            }
                            Err(_) => {
                                if v.mark_job(Phase::Paused) {
                                    v.result = Some(Notice::Failed);
                                }
                            }
                        }
                    },
                );
            }
            _ => (),
        }
    }
}
