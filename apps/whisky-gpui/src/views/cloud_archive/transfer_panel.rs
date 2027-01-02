//! The panel consumes immutable snapshots; the runtime checks each work key and
//! job ID before running an action. Rendering never starts a transfer.
use super::{
    parallel::{DownloadJobUi, DownloadStage as Stage},
    transfer::render_part_breakdown,
    *,
};
use crate::{
    controls::{AnimatedProgressBar, FocusableExt, round_button, text_tip},
    state::SidebarMode,
    translation::format_bytes_human as bytes,
};

impl WhiskyApp {
    fn panel_download_rows(&self) -> Vec<DownloadJobUi> {
        #[cfg(all(test, feature = "visual-test", target_os = "linux"))]
        if let Some((title, multiple, unverified)) = &self.cloud_library.capture_transfers {
            use super::transfer::{PartProgressView, PartTransferState};
            let current = |id, title, done, total, name: &str, index| DownloadJobUi {
                id: Uuid::from_u128(id),
                key: format!("capture-{id}"),
                title,
                stage: Stage::Running,
                verified_progress: true,
                done,
                total,
                rate: 8 * 1024 * 1024,
                eta: Some((total - done) / (8 * 1024 * 1024)),
                part: Some(PartProgressView {
                    index,
                    count: 3,
                    name: name.into(),
                    done: done % (1024 * 1024 * 1024),
                    total: 1024 * 1024 * 1024,
                    state: PartTransferState::Downloading,
                }),
                parts: Vec::new(),
                can_pause: true,
                can_cancel: true,
                space_shortfall: None,
            };
            let mut jobs = vec![current(
                1,
                title.clone(),
                2 * 1024 * 1024 * 1024 + 384 * 1024 * 1024,
                3 * 1024 * 1024 * 1024,
                "Golden-Tide.part3.rar",
                3,
            )];
            if *multiple {
                jobs.push(current(
                    2,
                    crate::model::demo_data()[1].title.clone(),
                    768 * 1024 * 1024,
                    3 * 1024 * 1024 * 1024,
                    "Moonlit-Letters.part1.rar",
                    1,
                ));
            }
            if *unverified {
                for (i, task) in jobs.iter_mut().enumerate() {
                    task.stage = if i == 0 { Stage::Paused } else { Stage::Review };
                    task.verified_progress = false;
                    task.can_pause = false;
                    task.can_cancel = i == 0;
                }
            }
            return jobs;
        }
        self.archive_download_rows()
    }

    #[cfg(all(test, feature = "visual-test", target_os = "linux"))]
    pub(crate) fn capture_cloud_transfer_fixture(&mut self, title: String, multiple: bool) {
        self.cloud_library.capture_transfers = Some((title, multiple, false));
    }

    #[cfg(all(test, feature = "visual-test", target_os = "linux"))]
    pub(crate) fn capture_cloud_unverified_transfers_fixture(&mut self, title: String) {
        // Keep the synthetic byte counts and rates populated: the screenshot
        // demonstrates the view suppresses them, rather than relying on zeroes.
        self.cloud_library.capture_transfers = Some((title, true, true));
    }

    #[cfg(all(test, feature = "visual-test", target_os = "linux"))]
    pub(crate) fn clear_capture_cloud_transfer_fixture(&mut self) {
        self.cloud_library.capture_transfers = None;
    }

    pub(crate) fn archive_download_indicator(
        &self,
        rail: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let rows = self.panel_download_rows();
        if rows.is_empty() {
            return None;
        }
        let title = count_title(rows.len());
        let activity = rows.iter().find(|r| matches!(r.stage, Stage::Activity(_)))
            .or_else(|| rows.iter().find(|r| r.stage == Stage::Restoring
                || (r.stage == Stage::Running && !r.verified_progress)));
        let tip = if let Some(one) = activity.or_else(|| (rows.len() == 1).then(|| &rows[0])) {
            format!("{} · {}", one.title, stage_label(one))
        } else {
            title.clone()
        };
        let lanes = compact_lanes(&rows);
        if rail {
            return Some(
                row()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        round_button("download-rail-chip", "cloud")
                            .size(px(28.))
                            .tooltip(text_tip(tip))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_download_details_from(window, cx)
                            }))
                            .key_focus("sidebar-rail-cloud-download")
                            .tab_index(1),
                    )
                    .child(
                        row()
                            .gap(px(1.5))
                            .children(lanes.into_iter().filter_map(|r| meter(r, true))),
                    )
                    .into_any_element(),
            );
        }
        Some(
            col()
                .id("download-sidebar-chip")
                .cursor_pointer()
                .w_full()
                .gap(px(4.))
                .px(px(7.))
                .py(px(5.))
                .rounded(px(6.))
                .bg(rgba(theme::card_bg_subtle()))
                .hover(|d| d.bg(rgba(theme::accent_subtle_bg())))
                .tooltip(text_tip(tip))
                .on_click(
                    cx.listener(|this, _, window, cx| {
                        this.toggle_download_details_from(window, cx)
                    }),
                )
                .child(
                    row()
                        .gap(px(5.))
                        .child(icon("cloud", theme::ICON_SM).text_color(rgb(theme::subtext())))
                        .child(div().min_w_0().flex_1().truncate().text_xs().child(title))
                        .child(icon(
                            if self.cloud_library.expanded { "chevron-down" } else { "chevron-up" },
                            theme::ICON_XS,
                        ).text_color(rgb(theme::subtext()))),
                )
                .when_some(activity, |chip, task| {
                    chip.child(row().gap(px(5.)).items_center()
                        .child(Spinner::new().with_size(px(12.)))
                        .child(div().flex_1().min_w_0().text_xs()
                            .child(stage_label(task))))
                        .child(div().text_xs().truncate().child(task.title.clone()))
                })
                .child(
                    row()
                        .w_full()
                        .gap(px(3.))
                        .children(lanes.into_iter().filter_map(|r| meter(r, false))),
                )
                .key_focus("sidebar-expanded-cloud-download")
                .tab_index(1)
                .into_any_element(),
        )
    }

    pub(crate) fn collapse_archive_download_details(&mut self) {
        self.cloud_library.expanded = false;
        self.cloud_library.download_return_focus = None;
    }

    pub(crate) fn toggle_archive_download_details(&mut self, cx: &mut Context<Self>) {
        if self.sidebar != SidebarMode::Hidden
            && !self.has_library_overlay_open()
            && !self.panel_download_rows().is_empty()
        {
            if self.cloud_library.expanded {
                self.collapse_archive_download_details();
                self.advance_archive_startup(cx);
            } else {
                self.collapse_save_backup_details();
                self.cloud_library.expanded = true;
            }
            cx.notify();
        }
    }

    fn toggle_download_details_from(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dismiss_archive_download_details(window, cx) {
            self.toggle_archive_download_details(cx);
            if self.cloud_library.expanded {
                self.cloud_library.download_return_focus = window.focused(cx);
            }
        }
    }

    pub(crate) fn dismiss_archive_download_details(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.sidebar == SidebarMode::Hidden
            || !self.cloud_library.expanded
            || self.has_library_overlay_open()
            || self.panel_download_rows().is_empty()
        {
            return false;
        }
        let restore = self.cloud_library.download_return_focus.take();
        self.collapse_archive_download_details();
        if let Some(handle) = restore {
            window.focus(&handle, cx);
        }
        self.advance_archive_startup(cx);
        cx.notify();
        true
    }

    pub(super) fn toggle_download_card_parts(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.cloud_library.expanded_download_parts.remove(key) {
            self.cloud_library.expanded_download_parts.insert(key.to_owned());
        }
        cx.notify();
    }

    pub(crate) fn archive_download_widget(
        &self,
        left: f32,
        width: f32,
        height: f32,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if self.sidebar == SidebarMode::Hidden
            || !self.cloud_library.expanded
            || self.has_library_overlay_open()
            || width < 220.
            || height < 220.
        {
            return None;
        }
        let rows = self.panel_download_rows();
        (!rows.is_empty()).then(|| download_panel(self, rows, left, width, list_height_cap(height), cx))
    }
}

fn count_title(count: usize) -> String {
    format!("{} · {count}", s().cloud_library.download_tasks)
}

// Separate lanes do not jump backwards just because a second transfer starts.
// Prioritize running/paused lanes over queued or attention rows in limited space.
fn compact_lanes(rows: &[DownloadJobUi]) -> Vec<&DownloadJobUi> {
    let active = |r: &DownloadJobUi| {
        matches!(
            r.stage,
            Stage::Running | Stage::Pausing | Stage::Paused | Stage::Stopping
        )
    };
    rows.iter()
        .filter(|r| active(r))
        .chain(rows.iter().filter(|r| !active(r)))
        .filter(|r| verified_bytes(r).is_some())
        .take(3)
        .collect()
}

fn fraction(done: u64, total: u64) -> f32 {
    if total == 0 {
        0.
    } else {
        (done.min(total) as f64 / total as f64) as f32
    }
}
fn tone(stage: &Stage) -> u32 {
    match stage {
        Stage::Pausing | Stage::Paused | Stage::Stopping => theme::subtext(),
        Stage::WaitingForSpace | Stage::NeedsLogin | Stage::Failed(_) | Stage::Attention => {
            theme::warning_fg()
        }
        _ => theme::accent_fg(),
    }
}
fn verified_bytes(task: &DownloadJobUi) -> Option<(u64, u64)> {
    (task.verified_progress && task.total > 0).then(|| (task.done.min(task.total), task.total))
}

fn show_current_part(task: &DownloadJobUi) -> bool {
    verified_bytes(task).is_some()
        && matches!(
            task.stage,
            Stage::Running | Stage::Pausing | Stage::Paused | Stage::Stopping
        )
}

fn meter(task: &DownloadJobUi, vertical: bool) -> Option<Div> {
    let (done, total) = verified_bytes(task)?;
    let p = fraction(done, total);
    let fill = div().rounded_full().bg(rgb(tone(&task.stage)));
    let track = col()
        .rounded_full()
        .overflow_hidden()
        .bg(rgb(theme::surface_container_highest()));
    Some(if vertical {
        track
            .w(px(2.5))
            .h(px(22.))
            .justify_end()
            .child(fill.w_full().h(relative(p)))
    } else {
        track.flex_1().h(px(3.)).child(fill.h_full().w(relative(p)))
    })
}

/// Both the sidebar and the detailed archive sheet use the same truth gate:
/// a journal phase names the task, but does not attest cache bytes or rate.
pub(super) fn render_snapshot_progress(
    app: &WhiskyApp,
    task: &DownloadJobUi,
    file_id: &'static str,
    detailed: bool,
    cx: &Context<WhiskyApp>,
) -> Div {
    let mut progress = col().gap(px(theme::SPACE_XS)).font_features(theme::tabular_figures());
    if matches!(task.stage, Stage::Activity(_) | Stage::Restoring)
        || (task.stage == Stage::Running && !task.verified_progress)
    {
        return progress.child(row().items_center().gap(px(5.))
            .child(Spinner::new().with_size(px(14.)))
            .when(matches!(task.stage, Stage::Activity(_)), |r| r.child(muted(stage_label(task)))));
    }
    if matches!(task.stage, Stage::WaitingForSpace | Stage::Failed(Phase::LowSpace)) {
        let n = StorageNotice { target: SpaceTarget::Cache, reserved: task.stage == Stage::WaitingForSpace, shortfall: task.space_shortfall };
        return progress.child(div().text_xs().text_color(rgb(theme::warning_fg())).child(n.message(None)));
    }
    if let Stage::Failed(phase) = task.stage {
        return progress.child(muted(super::durable::phase_label(phase)));
    }
    if task.stage == Stage::NeedsLogin {
        return progress.child(muted(s().cloud_archive.sign_in_again));
    }
    match verified_bytes(task) {
        Some((done, total)) => {
            let p = fraction(done, total);
            let bar_id = SharedString::from(format!("transfer-bar-{}-{}", file_id, task.key));
            progress = progress
                .child(
                    AnimatedProgressBar::new(bar_id, Some(p))
                        .height(4.0)
                        .color(tone(&task.stage))
                        .motion(app.motion_enabled(cx)),
                )
                .child(muted(format!("{} / {}", bytes(done), bytes(total))).typ(theme::TypeRole::LabelMedium));
        }
        None => return progress.child(muted(s().cloud_library.download_unverified)),
    }
    if show_current_part(task) {
        progress = progress.child(render_part_breakdown(
            app,
            file_id,
            (!detailed).then_some(task.key.as_str()),
            task.part.as_ref(),
            &task.parts,
            task.rate,
            task.eta,
            !matches!(task.stage, Stage::Running),
            detailed,
            cx,
        ));
    }
    progress
}

pub(super) fn stage_label(task: &DownloadJobUi) -> String {
    let bytes = verified_bytes(task);
    let percent = bytes.map(|(done, total)| ((u128::from(done) * 100) / u128::from(total)) as u8);
    task.stage.label(percent).to_string()
}

pub(super) fn cache_button(container: &str, cx: &Context<WhiskyApp>) -> Button {
    let container = container.to_owned();
    Button::new("archive-open-download-cache").small().outline().label(s().cloud_archive.space_cache)
        .on_click(cx.listener(move |this, _, _, _| {
            if let Ok(root) = data_root() && let Some(path) = root.join("downloads").to_str() {
                this.bridge.open(&container, path);
            }
        }))
}

fn list_height_cap(height: f32) -> f32 {
    // Keep the popover within the app even in a short window. At the default
    // height both active downloads are visible at once; more rows scroll.
    (height - 164.).clamp(56., 480.)
}

fn download_panel(
    app: &WhiskyApp,
    rows: Vec<DownloadJobUi>,
    left: f32,
    width: f32,
    list_height: f32,
    cx: &Context<WhiskyApp>,
) -> AnyElement {
    let count = rows.len();
    let list = col()
        .pr(px(theme::SPACE_MD))
        .children(rows.into_iter().map(|r| task_card(app, r, cx)));
    col()
        .id("download-queue-panel")
        .absolute()
        .bottom(px(78.))
        .left(px(left))
        .w(px(width.min(420.)))
        .occlude()
        .p(px(theme::SPACE_2XL))
        .gap(px(theme::SPACE_MD))
        .rounded(px(theme::RADIUS_XL))
        .border_1()
        .border_color(rgba(theme::toast_border()))
        .shadow_lg()
        .bg(rgb(theme::toast_bg()))
        .text_color(rgb(theme::text()))
        .child(
            row()
                .id("download-queue-header")
                .gap(px(8.))
                .cursor_pointer()
                .px(px(3.))

                .child(
                    div()
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(count_title(count)),
                )
                .child(icon("chevron-down", theme::ICON_SM).text_color(rgb(theme::subtext())))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dismiss_archive_download_details(window, cx);
                }))
                .key_focus("cloud-download-header")
                .tab_index(1),
        )
        .child(app.bounded_scroll("download-queue-scroll", px(list_height), list, cx))
        .into_any_element()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CardAction {
    None,
    Recheck,
    Pause,
    Resume,
    Cancel,
    Import,
    Open,
}
fn task_action(task: &DownloadJobUi) -> CardAction {
    match task.stage {
        Stage::Running if task.can_pause => CardAction::Pause,
        Stage::Paused if task.can_pause => CardAction::Resume,
        Stage::WaitingForSpace => CardAction::Recheck,
        Stage::Queued if task.can_cancel => CardAction::Cancel,
        Stage::Activity(_) | Stage::Pausing | Stage::Restoring | Stage::Stopping | Stage::Installing => CardAction::None,
        Stage::Review => CardAction::Import,
        _ => CardAction::Open,
    }
}

fn task_card(app: &WhiskyApp, task: DownloadJobUi, cx: &Context<WhiskyApp>) -> AnyElement {
    let t = &s().cloud_library;
    let id = task.id;
    let key = task.key.clone();
    let pause_key = key.clone();
    let cancel_key = key.clone();
    let mut actions = row().gap(px(theme::SPACE_XS)).flex_wrap();
    let primary = task_action(&task);
    let label = match primary {
        CardAction::Recheck => s().cloud_archive.space_recheck,
        CardAction::Pause => t.pause,
        CardAction::Resume => t.resume,
        CardAction::Cancel => s().common.cancel,
        CardAction::Import => t.download_continue_import,
        CardAction::Open => t.download_open_task,
        CardAction::None => "",
    };
    if primary != CardAction::None {
        actions = actions.child(
            Button::new("queue-task-action")
                .small()
                .map(|b| match primary {
                    CardAction::Import | CardAction::Resume | CardAction::Recheck => b.outline(),
                    _ => b.ghost(),
                })
                .label(label)
                .on_click(cx.listener(move |this, _, window, cx| match primary {
                    CardAction::Pause | CardAction::Resume => {
                        this.toggle_archive_task_pause(&pause_key, id, cx)
                    }
                    CardAction::Recheck => this.recheck_archive_space(&pause_key, id, cx),
                    CardAction::Cancel => this.cancel_archive_task(&pause_key, id, cx),
                    CardAction::Import | CardAction::Open => {
                        this.dismiss_archive_download_details(window, cx);
                        this.open_archive_task(&key, id, cx);
                    }
                    CardAction::None => {}
                })),
        );
    }
    if matches!(primary, CardAction::Pause | CardAction::Resume | CardAction::Cancel | CardAction::Recheck) {
        let open_key = task.key.clone();
        actions = actions.child(Button::new("queue-open-task").small().ghost()
            .label(t.download_open_task)
            .on_click(cx.listener(move |this,_,window,cx| {
                this.dismiss_archive_download_details(window,cx);
                this.open_archive_task(&open_key,id,cx);
            })));
    }
    // Pausing/continuing is the prominent action, but explicit cancellation is
    // still available per eligible job as a lower-emphasis secondary control.
    if task.can_cancel && !matches!(primary, CardAction::Cancel | CardAction::None) {
        actions =
            actions.child(
                Button::new("queue-task-cancel")
                    .small()
                    .ghost()
                    .label(s().common.cancel)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.cancel_archive_task(&cancel_key, id, cx)
                    })),
            );
    }
    let body = col()
        .id(SharedString::from(task.key.clone()))
        .gap(px(theme::SPACE_SM))
        .py(px(theme::SPACE_XL))
        .border_t_1().border_color(rgba(theme::divider()))
        .child(
            row()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(task.title.clone()),
                )
                .when(!matches!(task.stage, Stage::Activity(_)), |r| r.child(
                    div()
                        .text_xs()
                        .font_features(theme::tabular_figures())
                        .text_color(rgb(match task.stage { Stage::Failed(_) | Stage::WaitingForSpace | Stage::NeedsLogin | Stage::Attention => theme::warning_fg(), _ => theme::subtext() }))
                        .child(stage_label(&task)),
                )),
        );
    body.child(render_snapshot_progress(app, &task, "queue-current-file", false, cx))
        .child(actions)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        ArchiveActivity, CardAction, DownloadJobUi, Stage, compact_lanes, download_panel, fraction, list_height_cap,
        render_snapshot_progress, show_current_part, stage_label, task_action, test_app_window,
        verified_bytes,
    };
    use crate::views::cloud_archive::transfer::{PartProgressView, PartTransferState};
    use uuid::Uuid;

    fn example(title: &str, stage: Stage, done: u64, total: u64) -> DownloadJobUi {
        DownloadJobUi {
            id: Uuid::new_v4(),
            key: title.to_owned(),
            title: title.to_owned(),
            stage,
            verified_progress: true,
            done,
            total,
            rate: 0,
            eta: None,
            part: None,
            parts: Vec::new(),
            can_pause: true,
            can_cancel: true,
            space_shortfall: None,
        }
    }

    #[test]
    fn active_parallel_downloads_keep_independent_sidebar_lanes() {
        let rows = [
            example("queued", Stage::Queued, 0, 300),
            example("Alpha", Stage::Running, 32, 64),
            example("Beta", Stage::Running, 40, 160),
            example("another", Stage::Queued, 0, 999),
        ];
        let lanes = compact_lanes(&rows);
        assert_eq!(
            lanes.iter().map(|j| j.title.as_str()).collect::<Vec<_>>(),
            ["Alpha", "Beta", "queued"]
        );
        assert_eq!(fraction(lanes[0].done, lanes[0].total), 0.5);
        assert_eq!(fraction(lanes[1].done, lanes[1].total), 0.25);
        assert_eq!(fraction(u64::MAX, 0), 0.);
        assert_eq!(fraction(u64::MAX, 5), 1.);
    }

    #[test]
    fn primary_action_follows_exact_job_state_without_claiming_installation() {
        for (stage, action) in [
            (Stage::Queued, CardAction::Cancel),
            (Stage::Running, CardAction::Pause),
            (Stage::WaitingForSpace, CardAction::Recheck),
            (Stage::Pausing, CardAction::None),
            (Stage::Paused, CardAction::Resume),
            (Stage::Restoring, CardAction::None),
            (Stage::Activity(ArchiveActivity::RemovingDownloads), CardAction::None),
            (Stage::Stopping, CardAction::None),
            (Stage::Review, CardAction::Import),
            (Stage::Installing, CardAction::None),
            (Stage::Attention, CardAction::Open),
        ] {
            assert_eq!(task_action(&example("fixture", stage, 0, 333)), action);
        }
        assert_eq!(list_height_cap(262.), 98.);
        assert_eq!(list_height_cap(920.), 480.);
    }

    #[test]
    fn restart_rows_never_render_unattested_progress_or_rate() {
        let mut paused = example("paused", Stage::Paused, 3, 100);
        let mut interrupted = example("interrupted", Stage::Attention, 0, 100);
        let mut review = example("review", Stage::Review, 100, 100);
        for cold in [&mut paused, &mut interrupted, &mut review] {
            // These fields, even when populated, are not evidence until the
            // live coordinator has checked this job's checkpoint.
            cold.verified_progress = false;
            cold.rate = 255;
            cold.eta = Some(5);
            assert_eq!(verified_bytes(cold), None);
            assert!(!show_current_part(cold));
        }
        assert_eq!(task_action(&paused), CardAction::Resume);
        assert_eq!(task_action(&interrupted), CardAction::Open);
        assert_eq!(task_action(&review), CardAction::Import);
        assert_ne!(
            stage_label(&review),
            stage_label(&example("review", Stage::Review, 100, 100))
        );
        let running = example("new", Stage::Running, 0, 100);
        assert_eq!(verified_bytes(&running), Some((0, 100)));
        assert!(show_current_part(&running));
        assert_eq!(
            compact_lanes(&[paused, interrupted, review, running]).len(),
            1
        );
    }

    #[gpui_kit::test]
    fn expanded_panel_keeps_each_running_or_paused_task_visible(cx: &mut gpui_kit::TestAppContext) {
        let win = test_app_window(cx);
        win.update(cx, |app, _, cx| {
            let make_rows = || {
                let mut alpha = example("Alpha", Stage::Running, 48, 64);
                alpha.rate = 4 * 1024 * 1024;
                alpha.eta = Some(4);
                alpha.parts = vec![
                    PartProgressView {
                        index: 1,
                        count: 4,
                        name: "alpha.7z.001".into(),
                        done: 16,
                        total: 16,
                        state: PartTransferState::Done,
                    },
                    PartProgressView {
                        index: 2,
                        count: 4,
                        name: "alpha.7z.002".into(),
                        done: 12,
                        total: 16,
                        state: PartTransferState::Downloading,
                    },
                    PartProgressView {
                        index: 3,
                        count: 4,
                        name: "alpha.7z.003".into(),
                        done: 8,
                        total: 16,
                        state: PartTransferState::Downloading,
                    },
                    PartProgressView {
                        index: 4,
                        count: 4,
                        name: "alpha.7z.004".into(),
                        done: 0,
                        total: 16,
                        state: PartTransferState::Queued,
                    },
                ];
                let beta = example("Beta", Stage::Paused, 40, 160);
                (alpha, beta)
            };
            let (alpha, beta) = make_rows();
            assert_ne!(alpha.id, beta.id);
            assert_ne!(stage_label(&alpha), stage_label(&beta));
            assert!(app.cloud_library.expanded_download_parts.is_empty());
            let _detailed = render_snapshot_progress(app, &alpha, "sheet-task-part", true, cx);
            let _collapsed = download_panel(app, vec![alpha, beta], 68., 340., list_height_cap(600.), cx);
            app.toggle_download_card_parts("Alpha", cx);
            assert!(app.cloud_library.expanded_download_parts.contains("Alpha"));
            assert!(!app.cloud_library.expanded_download_parts.contains("Beta"));
            let (alpha, beta) = make_rows();
            let _expanded = download_panel(app, vec![alpha, beta], 68., 340., list_height_cap(600.), cx);
            app.toggle_download_card_parts("Alpha", cx);
            assert!(app.cloud_library.expanded_download_parts.is_empty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn detached_settings_window_does_not_block_download_card_popover(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let win = test_app_window(cx);
        win.update(cx, |app, window, cx| {
            let obj = crate::cloud_archive::RemoteObject {
                provider: crate::cloud_archive::Provider::GoogleDrive,
                account: "test-user".into(),
                drive: "drive".into(),
                item: "item-1".into(),
                revision: "rev-1".into(),
                name: "sample.zip".into(),
                length: 1024,
                sha256: Some("b".repeat(64)),
                quick_xor: None,
                parent_key: Some("a".repeat(64)),
            };
            let binding = crate::cloud_archive::Binding::new(vec![obj]).unwrap();
            let dir = std::env::temp_dir().join(format!(
                "maltoria-transfer-panel-test-{}",
                Uuid::new_v4()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let dir = std::fs::canonicalize(&dir).unwrap();
            let node = crate::cloud_archive::container_identity(&dir).unwrap();
            let job = crate::cloud_archive::queue::Job::new(
                "c".repeat(64),
                "Sample Work".into(),
                None,
                dir.clone(),
                node,
                None,
                crate::cloud_archive::queue::Cleanup::Keep,
                binding,
                None,
            )
            .unwrap();
            app.cloud_library.saved_tasks = vec![job];
            app.settings = true;
            app.settings_window = crate::state::DetachedWindow::Opening;
            assert!(!app.has_library_overlay_open());

            app.toggle_download_details_from(window, cx);
            assert!(app.cloud_library.expanded);
            assert!(app.archive_download_widget(240., 600., 600., cx).is_some());

            // Inline settings on the main window still suppresses the popover.
            app.settings_window = crate::state::DetachedWindow::Closed;
            assert!(app.has_library_overlay_open());
            assert!(app.archive_download_widget(240., 600., 600., cx).is_none());
            let _ = std::fs::remove_dir_all(&dir);
        })
        .unwrap();
    }
}
