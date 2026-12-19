//! The app owns the job. Sheet navigation affects only its presentation.
use super::*;
use crate::{
    controls::text_tip,
    translation::{format_bytes_human as bytes, format_eta_human, format_speed_human},
};
use std::{sync::Mutex,time::{Duration, Instant}};

const ETA_STALE: Duration = Duration::from_secs(5);
const ETA_SAMPLES: u8 = 2;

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

pub(super) fn publish_download_progress(
    progress: archive::DownloadProgress, aggregate: &AtomicU64,
    current: &Mutex<Option<archive::ActiveDownload>>,
) {
    if let Ok(mut active) = current.lock() {
        *active = progress.active;
        aggregate.store(progress.verified, Ordering::Relaxed);
    }
}


pub(super) struct Transfer {
    pub(super) total: u64,
    pub(super) downloaded: Arc<AtomicU64>,
    pub(super) paused: Arc<AtomicBool>,
    pub(super) received: Arc<AtomicU64>,
    sample: (Instant, u64),
    rate: f64,
    positive_samples: u8,
    last_bytes: Option<Instant>,
    files: Vec<TransferFile>,
    // A single lock keeps the file index and verified numerator from crossing
    // when the worker changes files. A transfer owns its own snapshot.
    pub(super) active: Arc<Mutex<Option<archive::ActiveDownload>>>,
}
impl Transfer {
    pub(super) fn new(total: u64, downloaded: Arc<AtomicU64>, paused: Arc<AtomicBool>) -> Self {
        Self {
            total,
            downloaded,
            paused,
            received: Default::default(),
            sample: (Instant::now(), 0),
            rate: 0.,
            positive_samples: 0,
            last_bytes: None,
            files: Vec::new(),
            active: Default::default(),
        }
    }
    pub(super) fn with_manifest(mut self, objects: &[archive::RemoteObject]) -> Self {
        self.files = objects.iter().map(|o|TransferFile {
            name:o.name.clone(),length:o.length,
        }).collect();
        self
    }

    pub(super) fn reset_speed(&mut self, now: Instant) {
        self.rate = 0.;
        self.positive_samples = 0;
        self.last_bytes = None;
        self.sample = (now, self.received.load(Ordering::Relaxed));
    }

    pub(super) fn sample(&mut self, now: Instant) {
        if self.paused.load(Ordering::Relaxed) {
            self.reset_speed(now);
            return;
        }
        let elapsed = now.saturating_duration_since(self.sample.0).as_secs_f64();
        if elapsed < 1. {return;}
        let bytes = self.received.load(Ordering::Relaxed);
        let gained = bytes.saturating_sub(self.sample.1);
        if self.last_bytes.is_some_and(|last| now.saturating_duration_since(last) >= ETA_STALE) {
            self.rate = 0.;
            self.positive_samples = 0;
            self.last_bytes = None;
        }
        if gained > 0 {
            let rate = gained as f64 / elapsed;
            self.rate = if self.rate == 0. {rate} else {self.rate * 0.7 + rate * 0.3};
            self.positive_samples = self.positive_samples.saturating_add(1);
            self.last_bytes = Some(now);
        }
        self.sample = (now, bytes);
    }

    fn live_rate(&self, now: Instant) -> Option<f64> {
        (!self.paused.load(Ordering::Relaxed) && self.positive_samples >= ETA_SAMPLES
            && self.rate >= 1. && self.last_bytes.is_some_and(|t|now.saturating_duration_since(t)<ETA_STALE))
            .then_some(self.rate)
    }

    pub(super) fn speed(&self) -> u64 { self.live_rate(Instant::now()).unwrap_or(0.) as u64 }

    pub(super) fn eta(&self, done: u64) -> Option<u64> {
        self.eta_at(done, Instant::now())
    }

    fn eta_at(&self, done: u64, now: Instant) -> Option<u64> {
        let remaining = self.total.saturating_sub(done);
        if remaining == 0 {return None;}
        Some((remaining as f64 / self.live_rate(now)?).ceil() as u64)
    }

    pub(super) fn part_snapshot(&self) -> Option<PartProgressView> {
        let current = (*self.active.lock().ok()?)?;
        let file = self.files.get(current.index)?;
        Some(PartProgressView {
            index: current.index + 1,
            count: self.files.len(),
            name: file.name.clone(),
            done: current.verified,
            total: file.length,
        })
    }

    pub(super) fn breakdown(&self, id: impl Into<ElementId>, stopping: bool) -> Div {
        let inactive=stopping || self.paused.load(Ordering::Relaxed);
        render_part_breakdown(id, self.part_snapshot().as_ref(), self.speed(),
            self.eta(self.downloaded.load(Ordering::Relaxed)), inactive)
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
        if rate > 0 && eta.is_some() {
            panel=panel.child(muted(format!("{} · {}",hint,format_speed_human(rate))));
        }else{
            panel=panel.child(muted(hint));
        }
    } else if !inactive {
        panel=panel.child(muted(t.download_checking));
    }
    panel
}

// Count network reads separately from verified bytes. Including an existing
// partial file in the throughput would give a misleading ETA after resuming.
pub(super) struct Metered<'a> {
    pub(super) source: &'a dyn ArchiveSource,
    pub(super) received: &'a AtomicU64,
    pub(super) paused: &'a AtomicBool,
    pub(super) cancel: &'a AtomicBool,
}
impl ArchiveSource for Metered<'_> {
    fn refresh(&self, object: &archive::RemoteObject) -> io::Result<archive::RemoteObject> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.source.refresh(object)
    }
    fn read_range(
        &self,
        object: &archive::RemoteObject,
        range: std::ops::Range<u64>,
    ) -> io::Result<Vec<u8>> {
        pause_gate(self.paused, self.cancel);
        if self.cancel.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let bytes = self.source.read_range(object, range)?;
        self.received
            .fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Ok(bytes)
    }
}
// Only called by the blocking worker, never on the GPUI thread. A cancelled
// transfer wakes even when paused, leaving the last synced checkpoint usable.
pub(super) fn pause_gate(paused: &AtomicBool, cancel: &AtomicBool) {
    while paused.load(Ordering::Relaxed) && !cancel.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(80));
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
    use super::{AtomicBool, Duration, Ordering, Transfer, pause_gate};
    #[test]
    fn eta_uses_remaining_set_bytes_and_recent_network_samples_only() {
        let mut d = Transfer::new(1200, Default::default(), Default::default());
        let start = d.sample.0;
        // A restored prefix isn't network throughput.
        d.downloaded.store(600, Ordering::Relaxed);
        d.sample(start + Duration::from_secs(1));
        assert_eq!(d.eta_at(600, start + Duration::from_secs(1)), None);
        d.received.store(100, Ordering::Relaxed);
        d.sample(start + Duration::from_secs(2));
        assert_eq!(d.eta_at(700, start + Duration::from_secs(2)), None);
        d.received.store(200, Ordering::Relaxed);
        d.sample(start + Duration::from_secs(3));
        // Two actual 100 bytes/s samples, 400 verified bytes remain across files.
        assert_eq!(d.eta_at(800, start + Duration::from_secs(3)), Some(4));
        assert_eq!(d.eta_at(800, start + Duration::from_secs(8)), None);
        assert_eq!(d.eta_at(1200, start + Duration::from_secs(3)), None);
        d.paused.store(true, Ordering::Relaxed);
        assert_eq!(d.eta_at(800, start + Duration::from_secs(4)), None);
        d.sample(start + Duration::from_secs(52));
        pause_gate(&d.paused, &AtomicBool::new(true));
        d.paused.store(false, Ordering::Relaxed);
        d.received.store(250, Ordering::Relaxed);
        d.sample(start + Duration::from_secs(53));
        assert_eq!(d.eta_at(850, start + Duration::from_secs(53)), None);
    }
}
