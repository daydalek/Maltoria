//! The app owns the job. Sheet navigation affects only its presentation.
use super::*;
use crate::translation::{format_bytes_human as bytes, format_eta_human, format_speed_human};
use std::time::{Duration, Instant};

pub(super) struct Transfer {
    pub(super) total: u64,
    pub(super) downloaded: Arc<AtomicU64>,
    pub(super) paused: Arc<AtomicBool>,
    pub(super) received: Arc<AtomicU64>,
    sample: (Instant, u64),
    rate: f64,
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
        }
    }
    pub(super) fn sample(&mut self, now: Instant) {
        let done = self.received.load(Ordering::Relaxed);
        let elapsed = now.duration_since(self.sample.0).as_secs_f64();
        if self.paused.load(Ordering::Relaxed) {
            self.rate = 0.;
            self.sample = (now, done);
        } else if elapsed >= 1. {
            let rate = done.saturating_sub(self.sample.1) as f64 / elapsed;
            self.rate = if self.rate == 0. {
                rate
            } else {
                self.rate * 0.7 + rate * 0.3
            };
            self.sample = (now, done);
        }
    }
    fn eta(&self, done: u64) -> Option<u64> {
        (self.rate >= 1.)
            .then(|| (self.total.saturating_sub(done) as f64 / self.rate).ceil() as u64)
    }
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
        self.source.refresh(object)
    }
    fn read_range(
        &self,
        object: &archive::RemoteObject,
        range: std::ops::Range<u64>,
    ) -> io::Result<Vec<u8>> {
        pause_gate(self.paused, self.cancel);
        if self.cancel.load(Ordering::Relaxed) {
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
    pub(crate) fn archive_download_widget(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let view = self.cloud_archive_view.as_ref().filter(|v| v.tracking)?;
        if !view.busy() && self.preview.sheet == Some(PreviewSheet::CloudArchive) {
            return None;
        }
        let t = &s().cloud_library;
        let expanded = self.cloud_library.expanded;
        let transfer = view.transfer.as_ref();
        let paused = transfer.is_some_and(|d| d.paused.load(Ordering::Relaxed));
        let done = transfer.map_or(0, |d| d.downloaded.load(Ordering::Relaxed));
        let pct = transfer
            .map_or(0, |d| done.saturating_mul(100) / d.total.max(1))
            .min(100);
        let status = if transfer.is_some() {
            if paused {
                format!("{} · {}%", t.paused, pct)
            } else {
                s().cloud_archive.download_progress(&pct.to_string())
            }
        } else if view.busy() {
            s().common.processing.into()
        } else if view.installed() {
            s().cloud_archive.installed.into()
        } else if matches!(
            view.result,
            Some(Notice::Failed | Notice::SignInAgain | Notice::LowSpace)
        ) {
            s().cloud_archive.failed.into()
        } else {
            s().cloud_archive.title.into()
        };
        let mut card = col()
            .absolute()
            .bottom(px(84.))
            .left(px(18.))
            .occlude()
            .p(px(12.))
            .gap(px(10.))
            .rounded(px(12.))
            .border_1()
            .border_color(rgba(theme::toast_border()))
            .shadow_lg()
            .bg(rgb(theme::toast_bg()))
            .text_color(rgb(theme::text()))
            .child(
                row()
                    .id("download-chip")
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .child(icon("cloud", theme::ICON_MD).text_color(rgb(theme::accent_fg())))
                    .child(status)
                    .child(if expanded { "⌄" } else { "⌃" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cloud_library.expanded ^= true;
                        cx.notify();
                    })),
            );
        if expanded {
            card = card.w(px(324.)).child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(view.title.clone()),
            );
            let mut actions = row().gap(px(6.)).flex_wrap();
            if let Some(d) = transfer {
                let flag = d.paused.clone();
                card = card
                    .child(
                        div()
                            .h(px(5.))
                            .rounded_full()
                            .bg(rgb(theme::surface_container_highest()))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(pct as f32 / 100.))
                                    .rounded_full()
                                    .bg(rgb(theme::accent_fg())),
                            ),
                    )
                    .child(muted(format!("{} / {}", bytes(done), bytes(d.total))));
                if !paused {
                    card = card.child(muted(format!(
                        "{}  ·  {}",
                        format_speed_human(d.rate as u64),
                        format_eta_human(d.eta(done))
                    )));
                }
                actions = actions.child(
                    Button::new("pause-transfer")
                        .small()
                        .primary()
                        .label(if paused { t.resume } else { t.pause })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            flag.fetch_xor(true, Ordering::Relaxed);
                            cx.notify();
                        })),
                );
                if let Some(cancel) = view.cancel.clone() {
                    actions = actions.child(
                        Button::new("stop-transfer")
                            .small()
                            .danger()
                            .label(s().common.cancel)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cancel.store(true, Ordering::Relaxed);
                                cx.notify();
                            })),
                    );
                }
            }
            card = card.child(
                actions.child(
                    Button::new("show-transfer")
                        .small()
                        .ghost()
                        .label(s().cloud_archive.title)
                        .on_click(cx.listener(|this, _, _, cx| this.resume_transfer_sheet(cx))),
                ),
            );
        }
        Some(card.into_any_element())
    }
}
#[cfg(test)]
mod tests {
    use super::{AtomicBool, Duration, Ordering, Transfer, pause_gate};
    #[test]
    fn paused_time_and_cancel_are_independent_of_the_sheet() {
        let mut d = Transfer::new(900, Default::default(), Default::default());
        let now = d.sample.0;
        d.received.store(300, Ordering::Relaxed);
        d.sample(now + Duration::from_secs(2));
        assert_eq!(d.eta(300), Some(4));
        d.paused.store(true, Ordering::Relaxed);
        d.sample(now + Duration::from_secs(52));
        assert_eq!(d.eta(300), None);
        pause_gate(&d.paused, &AtomicBool::new(true));
        d.paused.store(false, Ordering::Relaxed);
        d.received.store(500, Ordering::Relaxed);
        d.sample(now + Duration::from_secs(53));
        assert_eq!(d.eta(500), Some(2));
    }
}
