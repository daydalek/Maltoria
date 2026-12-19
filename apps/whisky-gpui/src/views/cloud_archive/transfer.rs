//! The app owns the job. Sheet navigation affects only its presentation.
use super::*;
use crate::{
    controls::{FocusableExt, round_button, text_tip},
    state::SidebarMode,
    translation::{format_bytes_human as bytes, format_eta_human, format_speed_human},
};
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
    pub(crate) fn archive_download_indicator(&self, rail: bool, cx: &Context<Self>) -> Option<AnyElement> {
        let view = self.cloud_archive_view.as_ref().filter(|v| v.tracking)?;
        let status = transfer_status(view);
        let pct = progress_percent(view.transfer.as_ref());
        let button = if rail {
            row().items_center().gap(px(4.)).child(
                round_button("download-rail-chip", "cloud")
                    .size(px(28.))
                    .tooltip(text_tip(status))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_archive_download_details(cx)))
                    .key_focus("sidebar-rail-cloud-download")
                    .tab_index(1),
            ).child(
                col().w(px(2.5)).h(px(22.)).justify_end().rounded_full().overflow_hidden()
                    .bg(rgb(theme::surface_container_highest()))
                    .child(div().h(relative(pct as f32 / 100.)).w_full().bg(rgb(theme::accent_fg()))),
            ).into_any_element()
        } else {
            col()
                .id("download-sidebar-chip")
                .cursor_pointer()
                .w_full().gap(px(4.)).px(px(7.)).py(px(5.))
                .rounded(px(6.)).bg(rgba(theme::card_bg_subtle()))
                .hover(|d| d.bg(rgba(theme::accent_subtle_bg())))
                .tooltip(text_tip(status.clone()))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_archive_download_details(cx)))
                .child(row().items_center().gap(px(5.))
                    .child(icon("cloud", theme::ICON_SM).text_color(rgb(theme::accent_fg())))
                    .child(div().min_w_0().flex_1().truncate().text_xs().child(status))
                    .child(if self.cloud_library.expanded { "⌄" } else { "⌃" }))
                .child(div().h(px(2.)).rounded_full().overflow_hidden()
                    .bg(rgb(theme::surface_container_highest()))
                    .child(div().h_full().w(relative(pct as f32 / 100.)).bg(rgb(theme::accent_fg()))))
                .key_focus("sidebar-expanded-cloud-download")
                .tab_index(1)
                .into_any_element()
        };
        Some(button)
    }
    pub(crate) fn collapse_archive_download_details(&mut self) {
        self.cloud_library.expanded = false;
    }
    pub(crate) fn toggle_archive_download_details(&mut self, cx: &mut Context<Self>) {
        if self.sidebar != SidebarMode::Hidden && self.cloud_archive_view.as_ref().is_some_and(|v| v.tracking) {
            self.cloud_library.expanded ^= true;
            if !self.cloud_library.expanded { self.advance_archive_startup(cx); }
            cx.notify();
        }
    }
    pub(crate) fn archive_download_widget(&self, left: f32, width: f32, cx: &Context<Self>) -> Option<AnyElement> {
        if self.sidebar == SidebarMode::Hidden || !self.cloud_library.expanded || self.preview.sheet.is_some() || self.settings || width < 220. {
            return None;
        }
        let view = self.cloud_archive_view.as_ref().filter(|v| v.tracking)?;
        let t = &s().cloud_library;
        let transfer = view.transfer.as_ref();
        let paused = transfer.is_some_and(|d| d.paused.load(Ordering::Relaxed));
        let stopping=view.cancel.as_ref().is_some_and(|f|f.load(Ordering::Relaxed))
            || view.durable.as_ref().is_some_and(|d|d.job.phase==Phase::Cancelled);
        let done = transfer.map_or(0, |d| d.downloaded.load(Ordering::Relaxed));
        let pct = progress_percent(transfer);
        let status = transfer_status(view);
        let mut card = col()
            .absolute()
            .bottom(px(78.))
            .left(px(left))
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
                    .child("⌄")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_archive_download_details(cx);
                    })),
            );
        {
            card = card.w(px(width.min(324.))).child(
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
                        .disabled(stopping)
                        .on_click(cx.listener(move|this,_,_,cx|{
                            this.pause_archive_job(&flag);
                            cx.notify();
                        })),
                );
                if let Some(cancel) = view.cancel.clone() {
                    actions = actions.child(
                        Button::new("stop-transfer")
                            .small()
                            .danger()
                            .label(s().common.cancel)
                            .disabled(stopping)
                            .on_click(cx.listener(move|this,_,_,cx|{
                                this.cancel_archive_job(&cancel,cx);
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
fn progress_percent(transfer: Option<&Transfer>) -> u64 {
    transfer.map_or(0, |d| {
        d.downloaded.load(Ordering::Relaxed).saturating_mul(100) / d.total.max(1)
    }).min(100)
}

fn transfer_status(view: &ArchiveView) -> String {
    let t = &s().cloud_archive;
    if let Some(d) = view.transfer.as_ref() {
        let pct = progress_percent(Some(d));
        return if d.paused.load(Ordering::Relaxed) {
            format!("{} · {}%", s().cloud_library.paused, pct)
        } else {
            t.download_progress(&pct.to_string())
        };
    }
    if view.busy() { return s().common.processing.into(); }
    match view.result {
        Some(Notice::SignInAgain) => t.sign_in_again,
        Some(Notice::ClientChanged) => t.client_changed,
        Some(Notice::LowSpace) => s().global_saves.low_space,
        Some(Notice::SourceChanged) => t.source_changed,
        Some(Notice::BeforeInstall) => t.review,
        Some(Notice::OpenOutside) => t.open_hint,
        Some(Notice::RegistrationPending) => t.registration_pending,
        Some(Notice::Failed) => t.failed,
        _ if view.installed() => t.installed,
        _ => view.durable.as_ref().map_or(t.title, |d| super::durable::phase_label(d.job.phase)),
    }.into()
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

#[cfg(all(test, feature = "visual-test", target_os = "linux"))]
impl WhiskyApp {
    pub(crate) fn capture_cloud_transfer_fixture(&mut self, title: String) {
        // Pretend 768 MiB have already been verified out of 1.5 GiB. Nothing
        // here goes through the transport, filesystem journal, or provider.
        let done = 768 * 1024 * 1024;
        let total = 2 * done;
        let mut transfer = Transfer::new(
            total,
            Arc::new(AtomicU64::new(done)),
            Arc::new(AtomicBool::new(false)),
        );
        transfer.rate = (8 * 1024 * 1024) as f64;
        self.cloud_archive_view = Some(ArchiveView {
            id: Uuid::nil(),
            title,
            key: "visual-fixture".into(),
            cloud_work: None,
            migration: None,
            container: String::new(),
            binding: None,
            one_available: false,
            review_binding: None,
            authorizing: None,
            remembered: None,
            active_source: None,
            transfer: Some(transfer),
            durable: None,
            active_client: None,
            recovered_download: false,
            tracking: true,
            profile: None,
            local_files: Vec::new(),
            batch: None,
            opening: Vec::new(),
            prepared: None,
            prepared_approval: None,
            committed: None,
            recovered: Vec::new(),
            alternate_leaf: None,
            registration: Registration::default(),
            retry_on_connect: false,
            recovery_warning: false,
            timeout: None,
            cancel: Some(Arc::new(AtomicBool::new(false))),
            picker_pending: false,
            install_root: None,
            picked_target: None,
            container_node: None,
            result: None,
            cleanup_choice: false,
            cleanup_pref: Cleanup::Ask,
            one: None,
        });
    }
}
