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

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PartProgressView {
    pub(super) index: usize,
    pub(super) count: usize,
    pub(super) name: String,
    pub(super) done: u64,
    pub(super) total: u64,
}

/// The worker first announces the verified prefix for the current file, then
/// advances it only after an exact network range is synced and checkpointed.
/// Time those advances, not GUI repaints or bytes discovered in the cache.
#[derive(Default)]
pub(super) struct AttemptProgress {
    active: Option<archive::ActiveDownload>,
    verified: u64,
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
        if self.active == event.active && self.verified == event.verified {
            return; // A duplicate notification is neither new work nor a new clock.
        }
        if let (Some(previous), Some(start)) = (self.active, self.since)
            && let Some(bytes) = event.verified.checked_sub(self.verified).filter(|d| *d != 0)
            && event.active.is_none_or(|p| p.index == previous.index
                && p.verified.checked_sub(previous.verified) == Some(bytes))
        {
            let elapsed = now.saturating_duration_since(start);
            if !elapsed.is_zero() {
                if self.last_sample.is_some_and(|t| now.saturating_duration_since(t) >= self.expiry()) {
                    self.samples.clear();
                }
                if self.samples.len() == 4 { self.samples.pop_front(); }
                self.samples.push_back((bytes, elapsed));
                self.last_sample = Some(now);
            }
        }
        self.active = event.active;
        self.verified = event.verified;
        self.since = event.active.map(|_| now);
    }

    fn rate(&self, now: Instant) -> Option<f64> {
        self.active?;
        if now.saturating_duration_since(self.last_sample?) >= self.expiry() { return None; }
        let bytes: f64 = self.samples.iter().map(|s| s.0 as f64).sum();
        let seconds: f64 = self.samples.iter().map(|s| s.1.as_secs_f64()).sum();
        (seconds > 0.).then(|| bytes / seconds)
    }

    pub(super) fn publish(&mut self, event: archive::DownloadProgress, aggregate: &AtomicU64) {
        self.observe(event, Instant::now());
        aggregate.store(event.verified, Ordering::Relaxed);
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

    pub(super) fn snapshot(&self) -> (u64, u64, Option<u64>, Option<PartProgressView>) {
        self.snapshot_at(Instant::now())
    }

    fn snapshot_at(&self, now: Instant) -> (u64, u64, Option<u64>, Option<PartProgressView>) {
        let Ok(p) = self.attempt.lock() else { return (0, 0, None, None); };
        let done = self.downloaded.load(Ordering::Relaxed);
        let rate = (!self.paused.load(Ordering::Acquire)).then(|| p.rate(now)).flatten();
        let remaining = self.total.saturating_sub(done);
        let eta = rate.filter(|_| remaining > 0).map(|r| (remaining as f64 / r).ceil() as u64);
        let part = p.active.and_then(|current| {
            let file = self.files.get(current.index)?;
            Some(PartProgressView {
                index: current.index + 1, count: self.files.len(),
                name: file.name.clone(), done: current.verified, total: file.length,
            })
        });
        (done, rate.unwrap_or(0.).round() as u64, eta, part)
    }

    pub(super) fn breakdown(&self, id: impl Into<ElementId>, stopping: bool) -> Div {
        let (_, rate, eta, part) = self.snapshot();
        render_part_breakdown(id, part.as_ref(), rate, eta,
            stopping || self.paused.load(Ordering::Acquire))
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

pub(super) fn render_part_breakdown(
    id: impl Into<ElementId>, part: Option<&PartProgressView>, rate: u64, eta: Option<u64>,
    inactive: bool,
) -> Div {
    let mut panel = col().gap(px(6.));
    let t = &s().cloud_archive;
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

pub(super) struct CancellableSource<'a> {
    pub(super) source: &'a dyn ArchiveSource,
    pub(super) cancel: &'a AtomicBool,
}
impl ArchiveSource for CancellableSource<'_> {
    fn refresh(&self, object: &archive::RemoteObject) -> io::Result<archive::RemoteObject> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.source.refresh(object).map_err(|e| archive::download_issue(queue::source_failure(&e)))
    }
    fn read_range(&self, object: &archive::RemoteObject, range: std::ops::Range<u64>) -> io::Result<Vec<u8>> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.source.read_range(object, range).map_err(|e| archive::download_issue(queue::source_failure(&e)))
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
    use super::{archive, Duration, Instant, Ordering, Transfer};

    fn event(t: &Transfer, at: Instant, verified: u64, current: Option<(usize, u64)>) {
        let mut p = t.attempt.lock().unwrap();
        p.observe(archive::DownloadProgress {
            verified, total: t.total,
            active: current.map(|(index, verified)| archive::ActiveDownload { index, verified }),
        }, at);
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
}
