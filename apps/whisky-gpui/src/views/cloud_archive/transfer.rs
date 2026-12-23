//! The app owns the job. Sheet navigation affects only its presentation.
use super::*;
use crate::{
    controls::text_tip,
    translation::{format_bytes_human as bytes, format_eta_human, format_speed_human},
};
use std::{collections::VecDeque, sync::Mutex, time::{Duration, Instant}};

struct TransferFile {
    name: String,
    length: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PartTransferState {
    Queued,
    Downloading,
    Verifying,
    Done,
}

impl From<archive::PartPhase> for PartTransferState {
    fn from(phase: archive::PartPhase) -> Self {
        match phase {
            archive::PartPhase::Queued => Self::Queued,
            archive::PartPhase::Downloading => Self::Downloading,
            archive::PartPhase::Verifying => Self::Verifying,
            archive::PartPhase::Done => Self::Done,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PartProgressView {
    pub(super) index: usize,
    pub(super) count: usize,
    pub(super) name: String,
    pub(super) done: u64,
    pub(super) total: u64,
    pub(super) state: PartTransferState,
}

/// The worker first announces the verified prefix for each active file, then
/// advances it only after an exact network range is synced and checkpointed.
/// Time those advances, not GUI repaints or bytes discovered in the cache.
#[derive(Default)]
pub(super) struct AttemptProgress {
    active: Option<archive::ActiveDownload>,
    verified: u64,
    parts: Vec<archive::PartProgress>,
    since: Option<Instant>,
    samples: VecDeque<(u64, Duration)>,
    last_sample: Option<Instant>,
}

impl AttemptProgress {
    fn expiry(&self) -> Duration {
        self.samples.back().map_or(Duration::ZERO, |s| s.1)
            .saturating_mul(3).clamp(Duration::from_secs(15), Duration::from_secs(180))
    }

    fn observe(&mut self, event: archive::DownloadProgress, now: Instant) {
        if self.active == event.active && self.verified == event.verified && self.parts == event.parts {
            return; // A duplicate notification is neither new work nor a new clock.
        }
        let network_bytes = if !event.parts.is_empty() && self.parts.len() == event.parts.len() {
            self.parts
                .iter()
                .zip(&event.parts)
                .filter(|(prev, _)| prev.phase == archive::PartPhase::Downloading)
                .map(|(prev, next)| next.verified.saturating_sub(prev.verified))
                .sum::<u64>()
        } else if let Some(previous) = self.active {
            event
                .verified
                .checked_sub(self.verified)
                .filter(|d| *d != 0)
                .filter(|bytes| {
                    event.active.is_none_or(|p| {
                        p.index == previous.index
                            && p.verified.checked_sub(previous.verified) == Some(*bytes)
                    })
                })
                .unwrap_or(0)
        } else {
            0
        };
        if network_bytes > 0
            && let Some(start) = self.since
        {
            let elapsed = now.saturating_duration_since(start);
            if !elapsed.is_zero() {
                if self.last_sample.is_some_and(|t| now.saturating_duration_since(t) >= self.expiry()) {
                    self.samples.clear();
                }
                if self.samples.len() == 6 { self.samples.pop_front(); }
                self.samples.push_back((network_bytes, elapsed));
                self.last_sample = Some(now);
            }
        }
        self.active = event.active;
        self.verified = event.verified;
        self.parts = event.parts;
        self.since = match (event.active, self.since) {
            (None, _) => None,
            (Some(_), Some(start)) if network_bytes == 0 => Some(start),
            (Some(_), _) => Some(now),
        };
    }

    fn rate(&self, now: Instant) -> Option<f64> {
        self.active?;
        if now.saturating_duration_since(self.last_sample?) >= self.expiry() { return None; }
        let bytes: f64 = self.samples.iter().map(|s| s.0 as f64).sum();
        let seconds: f64 = self.samples.iter().map(|s| s.1.as_secs_f64()).sum();
        (seconds > 0.).then(|| bytes / seconds)
    }

    pub(super) fn publish(&mut self, event: archive::DownloadProgress, aggregate: &AtomicU64) {
        let verified = event.verified;
        self.observe(event, Instant::now());
        aggregate.store(verified, Ordering::Relaxed);
    }
}

pub(super) struct Transfer {
    pub(super) total: u64,
    pub(super) downloaded: Arc<AtomicU64>,
    pub(super) paused: Arc<AtomicBool>,
    attempt: Arc<Mutex<AttemptProgress>>,
    files: Vec<TransferFile>,
}
impl Transfer {
    pub(super) fn new(total: u64, downloaded: Arc<AtomicU64>, paused: Arc<AtomicBool>) -> Self {
        Self { total, downloaded, paused, attempt: Default::default(), files: Vec::new() }
    }
    pub(super) fn start_attempt(&mut self) -> Arc<Mutex<AttemptProgress>> {
        // Late notifications from an old worker cannot seed a resumed job.
        self.attempt = Default::default();
        self.attempt.clone()
    }
    pub(super) fn with_manifest(mut self, objects: &[archive::RemoteObject]) -> Self {
        self.files = objects.iter().map(|o|TransferFile {
            name:o.name.clone(),length:o.length,
        }).collect();
        self
    }

    pub(super) fn reset_speed(&mut self) {
        if let Ok(mut p) = self.attempt.lock() {
            p.samples.clear();
            p.last_sample = None;
            p.since = None;
        }
    }

    pub(super) fn snapshot(&self) -> (u64, u64, Option<u64>, Option<PartProgressView>, Vec<PartProgressView>) {
        self.snapshot_at(Instant::now())
    }

    fn snapshot_at(&self, now: Instant) -> (u64, u64, Option<u64>, Option<PartProgressView>, Vec<PartProgressView>) {
        let Ok(p) = self.attempt.lock() else { return (0, 0, None, None, Vec::new()); };
        let done = self.downloaded.load(Ordering::Relaxed);
        let rate = (!self.paused.load(Ordering::Acquire)).then(|| p.rate(now)).flatten();
        let remaining = self.total.saturating_sub(done);
        let eta = rate.filter(|_| remaining > 0).map(|r| (remaining as f64 / r).ceil() as u64);
        let part = p.active.and_then(|current| {
            let file = self.files.get(current.index)?;
            Some(PartProgressView {
                index: current.index + 1, count: self.files.len(),
                name: file.name.clone(), done: current.verified, total: file.length,
                state: PartTransferState::Downloading,
            })
        });
        let count = self.files.len();
        let parts = p.parts.iter().filter_map(|item| {
            let file = self.files.get(item.index)?;
            Some(PartProgressView {
                index: item.index + 1,
                count,
                name: file.name.clone(),
                done: item.verified,
                total: file.length,
                state: item.phase.into(),
            })
        }).collect();
        (done, rate.unwrap_or(0.).round() as u64, eta, part, parts)
    }

    pub(super) fn breakdown(
        &self,
        app: &WhiskyApp,
        id: &'static str,
        stopping: bool,
        cx: &Context<WhiskyApp>,
    ) -> Div {
        let (_, rate, eta, part, parts) = self.snapshot();
        render_part_breakdown(
            app,
            id,
            None,
            part.as_ref(),
            &parts,
            rate,
            eta,
            stopping || self.paused.load(Ordering::Acquire),
            true,
            cx,
        )
    }
}

impl PartProgressView {
    pub(super) fn label(&self) -> String {
        let t = &s().cloud_archive;
        let current = self.index.to_string();
        let total = self.count.to_string();
        if archive::archive_candidate(&self.name) {
            t.downloading_numbered_archive(&current, &total)
        } else {
            t.downloading_numbered_file(&current, &total)
        }
    }
}

fn part_row(id_prefix: &str, item: &PartProgressView, detailed: bool, inactive: bool) -> Div {
    let t = &s().cloud_archive;
    let pct = (item.done.saturating_mul(100) / item.total.max(1)).min(100);
    let status = match item.state {
        PartTransferState::Done => t.part_status_done.to_owned(),
        PartTransferState::Queued => t.part_status_queued.to_owned(),
        PartTransferState::Verifying => t.part_status_verifying.to_owned(),
        PartTransferState::Downloading => format!("{pct}%"),
    };
    let status_color = match item.state {
        PartTransferState::Downloading | PartTransferState::Verifying if !inactive => theme::accent_fg(),
        _ => theme::subtext(),
    };
    let mut entry = col().gap(px(3.)).child(
        row()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .id(SharedString::from(format!("{id_prefix}-part-{}", item.index)))
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_xs()
                    .tooltip(text_tip(item.name.clone()))
                    .child(item.name.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(status_color))
                    .child(status),
            ),
    );
    if matches!(item.state, PartTransferState::Downloading | PartTransferState::Verifying) {
        let fill_color = if inactive { theme::subtext() } else { theme::accent_fg() };
        entry = entry.child(
            div()
                .h(px(3.))
                .rounded_full()
                .overflow_hidden()
                .bg(rgb(theme::surface_container_highest()))
                .child(div().h_full().w(relative(pct as f32 / 100.)).bg(rgb(fill_color))),
        );
        if detailed {
            entry = entry.child(muted(format!("{} / {}", bytes(item.done), bytes(item.total))));
        }
    }
    entry
}

pub(super) fn render_part_breakdown(
    app: &WhiskyApp,
    id: &'static str,
    toggle_key: Option<&str>,
    part: Option<&PartProgressView>,
    parts: &[PartProgressView],
    rate: u64,
    eta: Option<u64>,
    inactive: bool,
    detailed: bool,
    cx: &Context<WhiskyApp>,
) -> Div {
    let mut panel = col().gap(px(6.));
    let t = &s().cloud_archive;
    if parts.len() > 1 {
        let active_count = parts
            .iter()
            .filter(|p| matches!(p.state, PartTransferState::Downloading | PartTransferState::Verifying))
            .count();
        let done_count = parts
            .iter()
            .filter(|p| p.state == PartTransferState::Done)
            .count();
        let total_count = parts.len();
        if detailed {
            if !inactive {
                if active_count > 0 {
                    panel = panel.child(div().text_sm().child(t.concurrent_download_summary(
                        &active_count.to_string(),
                        &done_count.to_string(),
                        &total_count.to_string(),
                    )));
                } else if done_count < total_count {
                    panel = panel.child(muted(t.download_checking));
                }
            }
            let list = col()
                .gap(px(6.))
                .pr(px(10.))
                .children(parts.iter().map(|item| part_row(id, item, true, inactive)));
            panel = panel.child(app.bounded_scroll(id, px(220.), list, cx));
        } else {
            let expanded = toggle_key
                .is_some_and(|key| app.cloud_library.expanded_download_parts.contains(key));
            let summary_text = if !inactive && active_count > 0 {
                t.concurrent_download_summary(
                    &active_count.to_string(),
                    &done_count.to_string(),
                    &total_count.to_string(),
                )
            } else if !inactive && done_count < total_count {
                t.download_checking.to_owned()
            } else {
                t.archive_group_files(&total_count.to_string())
            };
            let toggle_id = SharedString::from(format!("{id}-toggle-{}", toggle_key.unwrap_or("")));
            let mut header = row()
                .id(toggle_id)
                .items_center()
                .gap(px(6.))
                .px(px(2.))
                .py(px(2.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|d| d.bg(rgba(theme::accent_subtle_bg())))
                .child(div().min_w_0().flex_1().truncate().text_xs().text_color(rgb(theme::subtext())).child(summary_text))
                .child(div().text_xs().text_color(rgb(theme::subtext())).child(if expanded { "⌄" } else { "›" }));
            if let Some(key) = toggle_key.map(str::to_owned) {
                header = header.on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_download_card_parts(&key, cx);
                }));
            }
            panel = panel.child(header);
            if expanded {
                let row_prefix = toggle_key.map_or_else(|| id.to_owned(), |k| format!("{id}-{k}"));
                panel = panel.child(
                    col()
                        .gap(px(4.))
                        .pl(px(6.))
                        .children(parts.iter().map(|item| part_row(&row_prefix, item, false, inactive))),
                );
            }
        }
        if active_count > 0 || !inactive {
            let eta = eta.filter(|_| !inactive);
            let hint = eta.map_or_else(
                || t.download_set_eta_unknown.into(),
                |seconds| t.download_set_eta(&format_eta_human(Some(seconds))),
            );
            if rate > 0 && !inactive {
                panel = panel.child(muted(format!("{} · {}", hint, format_speed_human(rate))));
            } else {
                panel = panel.child(muted(hint));
            }
        }
        return panel;
    }
    if let Some(part) = part {
        if !inactive { panel = panel.child(div().text_sm().child(part.label())); }
        let pct = (part.done.saturating_mul(100) / part.total.max(1)).min(100);
        panel = panel
            .child(div().id(id).truncate().text_sm().tooltip(text_tip(part.name.clone()))
                .child(part.name.clone()))
            .child(div().h(px(4.)).rounded_full().overflow_hidden().bg(rgb(theme::surface_container_highest()))
                .child(div().h_full().w(relative(pct as f32 / 100.)).bg(rgb(theme::accent_fg()))))
            .child(muted(t.active_file_progress(&bytes(part.done), &pct.to_string(), &bytes(part.total))));
        let eta = eta.filter(|_|!inactive);
        let hint = eta.map_or_else(||t.download_set_eta_unknown.into(),
            |seconds|t.download_set_eta(&format_eta_human(Some(seconds))));
        if rate > 0 && !inactive {
            panel=panel.child(muted(format!("{} · {}",hint,format_speed_human(rate))));
        }else{
            panel=panel.child(muted(hint));
        }
    } else if !inactive {
        panel=panel.child(muted(t.download_checking));
    }
    panel
}

const CANCEL_POLL_STEP: Duration = Duration::from_millis(50);

fn sleep_cancellable(total: Duration, cancel: &AtomicBool) -> bool {
    let deadline = Instant::now() + total;
    loop {
        if cancel.load(Ordering::Acquire) {
            return false;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return true;
        };
        if remaining.is_zero() {
            return true;
        }
        std::thread::sleep(remaining.min(CANCEL_POLL_STEP));
    }
}

fn retry_source_op<T>(
    cancel: &AtomicBool,
    policy: archive::download_retry::DownloadRetryPolicy,
    mut jitter: impl FnMut() -> f64,
    mut on_retry: impl FnMut(u32, &str, Duration),
    mut op: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    use archive::download_retry::{RetryAction, retry_action, retry_reason};
    let mut attempt = 0u32;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match op() {
            Ok(value) => return Ok(value),
            Err(err) => {
                if cancel.load(Ordering::Acquire) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let phase = queue::source_failure(&err);
                let retryable = archive::download_issue_retryable(&err)
                    || (matches!(
                        phase,
                        queue::Phase::DownloadFailed(queue::DownloadFailure::Connection)
                    ) && archive::download_issue_phase(&err).is_none());
                match retry_action(
                    phase,
                    retryable,
                    &policy,
                    attempt,
                    queue::unix_now(),
                    jitter(),
                ) {
                    RetryAction::GiveUp => return Err(archive::download_issue(phase)),
                    RetryAction::Wait(wait) => {
                        on_retry(attempt + 1, retry_reason(phase), wait);
                        attempt += 1;
                        if !sleep_cancellable(wait, cancel) {
                            return Err(io::ErrorKind::Interrupted.into());
                        }
                    }
                }
            }
        }
    }
}

fn retry_source_op_default<T>(
    cancel: &AtomicBool,
    mut op: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    retry_source_op(
        cancel,
        archive::download_retry::DownloadRetryPolicy::default(),
        archive::download_retry::unit_jitter,
        |attempt, reason, wait| {
            // Developer-facing only; never localized or persisted.
            eprintln!(
                "[cloud-archive] transient {reason} retry {attempt}/{}; backing off {:.3}s",
                archive::download_retry::MAX_TRANSIENT_RETRIES,
                wait.as_secs_f64()
            );
        },
        &mut op,
    )
}

pub(super) struct CancellableSource<'a> {
    pub(super) source: &'a dyn ArchiveSource,
    pub(super) cancel: &'a AtomicBool,
}
impl ArchiveSource for CancellableSource<'_> {
    fn refresh(&self, object: &archive::RemoteObject) -> io::Result<archive::RemoteObject> {
        retry_source_op_default(self.cancel, || self.source.refresh(object))
    }
    fn read_range(&self, object: &archive::RemoteObject, range: std::ops::Range<u64>) -> io::Result<Vec<u8>> {
        retry_source_op_default(self.cancel, || self.source.read_range(object, range.clone()))
    }
}
impl WhiskyApp {
    pub(super) fn resume_transfer_sheet(&mut self, cx: &mut Context<Self>) {
        self.cloud_library.expanded = false;
        if self.preview.sheet != Some(PreviewSheet::CloudArchive) {
            self.open_preview_sheet(PreviewSheet::CloudArchive, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{archive, Duration, Instant, Ordering, PartTransferState, Transfer};

    fn event(t: &Transfer, at: Instant, verified: u64, current: Option<(usize, u64)>) {
        let mut p = t.attempt.lock().unwrap();
        p.observe(archive::DownloadProgress {
            verified, total: t.total,
            active: current.map(|(index, verified)| archive::ActiveDownload { index, verified }),
            parts: Vec::new(),
        }, at);
        t.downloaded.store(verified, Ordering::Relaxed);
    }

    fn multipart_event(t: &Transfer, at: Instant, parts: Vec<(u64, u64, archive::PartPhase)>) {
        let verified: u64 = parts.iter().map(|p| p.0).sum();
        let active = parts.iter().enumerate()
            .find(|(_, p)| p.2 == archive::PartPhase::Downloading)
            .map(|(index, p)| archive::ActiveDownload { index, verified: p.0 });
        let parts = parts.into_iter().enumerate().map(|(index, (verified, total, phase))| {
            archive::PartProgress { index, verified, total, phase }
        }).collect();
        let mut p = t.attempt.lock().unwrap();
        p.observe(archive::DownloadProgress { verified, total: t.total, active, parts }, at);
        t.downloaded.store(verified, Ordering::Relaxed);
    }

    #[test]
    fn parallel_slow_ranges_measure_each_jobs_actual_goodput_and_group_eta() {
        const M: u64 = 1024 * 1024;
        let a = Transfer::new(100*M, Default::default(), Default::default());
        let b = Transfer::new(200*M, Default::default(), Default::default());
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        event(&a, at(0), 40*M, Some((0, 40*M))); // restored prefix
        event(&b, at(0), 80*M, Some((2, 0)));    // earlier files cached
        assert_eq!(a.snapshot_at(at(7)).1, 0);
        assert_eq!(b.snapshot_at(at(7)).2, None);
        event(&a, at(8), 44*M, Some((0, 44*M)));
        assert_eq!(a.snapshot_at(at(8)).1, M/2);
        assert_eq!(a.snapshot_at(at(8)).2, Some(112));
        event(&b, at(16), 84*M, Some((2, 4*M)));
        assert_eq!(b.snapshot_at(at(16)).1, M/4);
        assert_eq!(b.snapshot_at(at(16)).2, Some(464));
        // In-flight intervals exceed the old hard five-second expiry.
        assert_eq!(a.snapshot_at(at(15)).1, M/2);
        event(&a, at(16), 48*M, Some((0, 48*M)));
        assert_eq!(a.snapshot_at(at(16)).2, Some(104));
        event(&b, at(20), 84*M, Some((2, 4*M))); // duplicate: don't reset the clock
        event(&b, at(32), 88*M, Some((2, 8*M)));
        assert_eq!(b.snapshot_at(at(32)).1, M/4);
        assert_eq!(a.snapshot_at(at(41)).2, None); // genuinely stalled
        assert_eq!(b.snapshot_at(at(41)).2, Some(448));
    }

    #[test]
    fn pause_resume_verification_and_cache_do_not_create_or_reuse_a_rate() {
        let mut t = Transfer::new(2000, Default::default(), Default::default());
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        event(&t, at(0), 600, None);
        event(&t, at(1), 650, Some((1, 50)));
        assert_eq!(t.snapshot_at(at(1)).2, None);
        event(&t, at(3), 850, Some((1, 250)));
        assert_eq!(t.snapshot_at(at(3)).1, 100);
        t.paused.store(true, Ordering::Release);
        assert_eq!(t.snapshot_at(at(3)).1, 0);
        t.reset_speed();
        t.start_attempt();
        t.paused.store(false, Ordering::Release);
        event(&t, at(30), 850, Some((1, 250)));
        assert_eq!(t.snapshot_at(at(32)).2, None); // no accepted new bytes
        event(&t, at(34), 950, Some((1, 350)));
        assert_eq!(t.snapshot_at(at(34)).1, 25);
        event(&t, at(36), 1000, None); // checking, then fully cached remainder
        assert_eq!(t.snapshot_at(at(36)).1, 0);
        event(&t, at(38), 2000, None);
        assert_eq!(t.snapshot_at(at(38)).2, None);
    }

    #[test]
    fn concurrent_multipart_goodput_sums_active_parts_without_counting_cache_hits() {
        use archive::PartPhase::{Done, Downloading, Queued};
        const M: u64 = 1024 * 1024;
        let objects: Vec<_> = ["game.7z.001", "game.7z.002", "game.7z.003"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| archive::RemoteObject {
                provider: archive::Provider::GoogleDrive,
                account: "acc".into(),
                drive: "drv".into(),
                item: i.to_string(),
                revision: "r1".into(),
                name: name.into(),
                length: 20 * M,
                sha256: Some("a".repeat(64)),
                quick_xor: None,
                parent_key: Some("b".repeat(64)),
            })
            .collect();
        let t = Transfer::new(60 * M, Default::default(), Default::default()).with_manifest(&objects);
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        // Part 0 and Part 1 start downloading concurrently; Part 2 is queued.
        multipart_event(&t, at(0), vec![(0, 20 * M, Downloading), (0, 20 * M, Queued), (0, 20 * M, Queued)]);
        multipart_event(&t, at(1), vec![(0, 20 * M, Downloading), (0, 20 * M, Downloading), (0, 20 * M, Queued)]);
        // Part 2 is a cache hit (Queued -> Done): must not count toward network speed.
        multipart_event(&t, at(2), vec![(0, 20 * M, Downloading), (0, 20 * M, Downloading), (20 * M, 20 * M, Done)]);
        assert_eq!(t.snapshot_at(at(2)).1, 0);
        // Part 0 finishes a 4 MiB chunk at t=4 (4 MiB / 4s = 1 MiB/s).
        multipart_event(&t, at(4), vec![(4 * M, 20 * M, Downloading), (0, 20 * M, Downloading), (20 * M, 20 * M, Done)]);
        assert_eq!(t.snapshot_at(at(4)).1, M);
        // Part 1 finishes a 4 MiB chunk at t=8 (total 8 MiB / 8s = 1 MiB/s).
        multipart_event(&t, at(8), vec![(4 * M, 20 * M, Downloading), (4 * M, 20 * M, Downloading), (20 * M, 20 * M, Done)]);
        let (done, rate, eta, _, parts) = t.snapshot_at(at(8));
        assert_eq!(done, 28 * M);
        assert_eq!(rate, M);
        assert_eq!(eta, Some(32));
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].state, PartTransferState::Downloading);
        assert_eq!(parts[1].state, PartTransferState::Downloading);
        assert_eq!(parts[2].state, PartTransferState::Done);
    }

    #[test]
    fn transient_disconnect_retries_up_to_three_times_with_backoff() {
        use super::{AtomicBool, io, queue, retry_source_op};
        use archive::download_retry::DownloadRetryPolicy;
        let cancel = AtomicBool::new(false);
        let policy = DownloadRetryPolicy {
            initial_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(4),
            max_auto_retry_after: Duration::from_millis(4),
            ..DownloadRetryPolicy::default()
        };
        let mut attempts = 0u32;
        let mut events = Vec::new();
        let ok = retry_source_op(
            &cancel,
            policy,
            || 1.0,
            |attempt, reason, wait| events.push((attempt, reason.to_owned(), wait)),
            || {
                attempts += 1;
                if attempts < 4 {
                    Err(io::Error::from(io::ErrorKind::ConnectionReset))
                } else {
                    Ok(42usize)
                }
            },
        )
        .unwrap();
        assert_eq!(ok, 42);
        assert_eq!(attempts, 4);
        assert_eq!(events.len(), 3);
        assert!(events.iter().all(|(_, reason, _)| reason == "connection"));

        let mut persistent_attempts = 0u32;
        let err = retry_source_op(
            &cancel,
            policy,
            || 1.0,
            |_, _, _| {},
            || -> io::Result<()> {
                persistent_attempts += 1;
                Err(io::Error::from(io::ErrorKind::TimedOut))
            },
        )
        .unwrap_err();
        assert_eq!(persistent_attempts, 4);
        assert_eq!(
            archive::download_issue_phase(&err),
            Some(queue::Phase::DownloadFailed(queue::DownloadFailure::Connection))
        );

        let mut provider_attempts = 0u32;
        let provider_err = retry_source_op(
            &cancel,
            policy,
            || 1.0,
            |_, _, _| {},
            || -> io::Result<()> {
                provider_attempts += 1;
                Err(archive::provider_http_error(502, None).unwrap())
            },
        )
        .unwrap_err();
        assert_eq!(provider_attempts, 4);
        assert_eq!(
            archive::download_issue_phase(&provider_err),
            Some(queue::Phase::DownloadFailed(queue::DownloadFailure::Provider))
        );

        let mut malformed_attempts = 0u32;
        let malformed = retry_source_op(
            &cancel,
            policy,
            || 1.0,
            |_, _, _| {},
            || -> io::Result<()> {
                malformed_attempts += 1;
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "OneDrive archive response did not match the requested range",
                ))
            },
        )
        .unwrap_err();
        assert_eq!(malformed_attempts, 1);
        assert_eq!(
            archive::download_issue_phase(&malformed),
            Some(queue::Phase::DownloadFailed(queue::DownloadFailure::Provider))
        );

        let mut permanent_attempts = 0u32;
        let permanent = retry_source_op(
            &cancel,
            policy,
            || 1.0,
            |_, _, _| {},
            || -> io::Result<()> {
                permanent_attempts += 1;
                Err(archive::download_issue(queue::Phase::DownloadFailed(
                    queue::DownloadFailure::Provider,
                )))
            },
        )
        .unwrap_err();
        assert_eq!(permanent_attempts, 1);
        assert_eq!(
            archive::download_issue_phase(&permanent),
            Some(queue::Phase::DownloadFailed(queue::DownloadFailure::Provider))
        );

        let mut auth_attempts = 0u32;
        let auth_err = retry_source_op(
            &cancel,
            policy,
            || 1.0,
            |_, _, _| {},
            || -> io::Result<()> {
                auth_attempts += 1;
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            },
        )
        .unwrap_err();
        assert_eq!(auth_attempts, 1);
        assert_eq!(archive::download_issue_phase(&auth_err), Some(queue::Phase::NeedsLogin));
    }

    #[test]
    fn transfer_owns_single_retry_budget_for_transient_requests() {
        use super::{AtomicBool, io, queue, retry_source_op};
        use archive::download_retry::DownloadRetryPolicy;
        // Archive transport is single-shot. One wrapped source call equals one
        // underlying request, so four connection failures consume the transfer
        // budget once rather than multiplying an inner retry loop.
        let cancel = AtomicBool::new(false);
        let policy = DownloadRetryPolicy {
            initial_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(4),
            ..DownloadRetryPolicy::default()
        };
        let mut requests = 0u32;
        let err = retry_source_op(
            &cancel,
            policy,
            || 1.0,
            |_, _, _| {},
            || -> io::Result<()> {
                requests += 1;
                Err(io::Error::from(io::ErrorKind::ConnectionReset))
            },
        )
        .unwrap_err();
        assert_eq!(requests, 4);
        assert_eq!(
            archive::download_issue_phase(&err),
            Some(queue::Phase::DownloadFailed(queue::DownloadFailure::Connection))
        );
    }

    #[test]
    fn rate_limited_short_retry_after_is_honored_long_surfaces() {
        use super::{AtomicBool, io, queue, retry_source_op};
        use archive::download_retry::DownloadRetryPolicy;
        let cancel = AtomicBool::new(false);
        let policy = DownloadRetryPolicy {
            initial_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(4),
            max_auto_retry_after: Duration::from_secs(2),
            ..DownloadRetryPolicy::default()
        };
        let mut short_attempts = 0u32;
        let mut waited = Duration::ZERO;
        let ok = retry_source_op(
            &cancel,
            policy,
            || 0.0,
            |_, _, wait| waited = wait,
            || {
                short_attempts += 1;
                if short_attempts == 1 {
                    Err(archive::provider_http_error(429, Some(1)).unwrap())
                } else {
                    Ok(())
                }
            },
        )
        .unwrap();
        assert_eq!(ok, ());
        assert_eq!(short_attempts, 2);
        assert!(
            waited >= Duration::from_secs(1),
            "Retry-After is a floor even when jitter is zero, waited {waited:?}"
        );

        let mut long_attempts = 0u32;
        let err = retry_source_op(
            &cancel,
            policy,
            || 1.0,
            |_, _, _| {},
            || -> io::Result<()> {
                long_attempts += 1;
                Err(archive::provider_http_error(429, Some(90)).unwrap())
            },
        )
        .unwrap_err();
        assert_eq!(long_attempts, 1);
        assert!(matches!(
            archive::download_issue_phase(&err),
            Some(queue::Phase::DownloadFailed(queue::DownloadFailure::RateLimited { .. }))
        ));
    }

    #[test]
    fn backoff_retry_exits_immediately_when_cancelled() {
        use super::{AtomicBool, Arc, io, retry_source_op};
        use archive::download_retry::DownloadRetryPolicy;
        let cancel = Arc::new(AtomicBool::new(false));
        let stopper = cancel.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            stopper.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let err = retry_source_op(
            &cancel,
            DownloadRetryPolicy {
                initial_delay: Duration::from_secs(5),
                max_delay: Duration::from_secs(5),
                ..DownloadRetryPolicy::default()
            },
            || 1.0,
            |_, _, _| {},
            || -> io::Result<()> { Err(io::Error::from(io::ErrorKind::ConnectionAborted)) },
        )
        .unwrap_err();
        handle.join().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
