//! Reusable UI for guided Winetricks installations:
//! - `guided_install_card`: a non-intrusive floating card in the bottom-left corner.
//! - `guided_install_modal`: a centered progress modal opened when the user
//!   triggers the installation.

use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    spinner::Spinner,
};
use gpui_kit::{prelude::*, *};

use crate::controls::{TypeExt, col, dialog_frame, dialog_frame_pinned, icon, muted, row};
use crate::guided_install::{GuidedInstallPhase, GuidedInstallSession};
use crate::scan::JobStatus;
use crate::state::WhiskyApp;
use crate::theme;

impl WhiskyApp {
    /// Non-intrusive floating card anchored to the bottom-left corner of the main
    /// content area. Does not block scrolling or interaction with the rest of the app.
    pub(crate) fn guided_install_card(
        &self,
        session: &GuidedInstallSession,
        left_offset: f32,
        bottom_offset: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let spec = session.kind.spec();
        let g = &crate::i18n::s().guided_install;
        let container_label = g.target_bottle(&session.container_name);

        let card = col()
            .id("guided-install-card")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .absolute()
            .left(px(left_offset))
            .bottom(px(bottom_offset))
            .w(px(348.))
            .rounded(px(theme::RADIUS_LG))
            .overflow_hidden()
            .bg(rgb(theme::surface_container_high()))
            .border_1()
            .border_color(rgba(theme::accent_subtle_border()))
            .shadow_xl()
            // Subtle top energy accent bar
            .child(
                div()
                    .w_full()
                    .h(px(3.))
                    .bg(rgb(theme::ACCENT)),
            )
            .child(
                col()
                    .p(px(theme::SPACE_2XL))
                    .gap(px(theme::SPACE_MD))
                    // Header row: icon badge + pill + close button
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .items_center()
                            .gap(px(theme::SPACE_MD))
                            .child(
                                row()
                                    .items_center()
                                    .gap(px(theme::SPACE_MD))
                                    .child(
                                        div()
                                            .size(px(32.))
                                            .rounded(px(theme::RADIUS_MD))
                                            .bg(rgba(theme::accent_subtle_bg()))
                                            .border_1()
                                            .border_color(rgba(theme::accent_subtle_border()))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                icon(spec.icon, theme::ICON_MD)
                                                    .text_color(rgb(theme::ACCENT)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .px(px(theme::SPACE_MD))
                                            .py(px(theme::SPACE_XXS))
                                            .rounded(px(999.))
                                            .bg(rgba(theme::accent_subtle_bg()))
                                            .typ(theme::TypeRole::LabelMedium)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::ACCENT))
                                            .child(spec.badge),
                                    ),
                            )
                            .child(
                                Button::new("guided-install-close-x")
                                    .ghost()
                                    .xsmall()
                                    .icon(icon("x", theme::ICON_SM))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dismiss_guided_install(true, cx);
                                    })),
                            ),
                    )
                    // Title & friendly description
                    .child(
                        col()
                            .gap(px(theme::SPACE_XS))
                            .child(
                                div()
                                    .typ(theme::TypeRole::TitleSmall)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::text()))
                                    .child(spec.title),
                            )
                            .child(
                                div()
                                    .typ(theme::TypeRole::BodySmall)
                                    .text_color(rgb(theme::muted_color()))
                                    .child(spec.description),
                            ),
                    )
                    // Target bottle pill
                    .child(
                        row()
                            .items_center()
                            .gap(px(theme::SPACE_SM))
                            .px(px(theme::SPACE_MD))
                            .py(px(theme::SPACE_XS))
                            .rounded(px(theme::RADIUS_SM))
                            .bg(rgba(theme::card_bg_subtle()))
                            .border_1()
                            .border_color(rgba(theme::card_border()))
                            .child(
                                icon("container", theme::ICON_SM)
                                    .text_color(rgb(theme::muted_color())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .typ(theme::TypeRole::LabelMedium)
                                    .text_color(rgb(theme::muted_color()))
                                    .child(container_label),
                            ),
                    )
                    // Footer actions
                    .child(
                        row()
                            .w_full()
                            .justify_end()
                            .items_center()
                            .gap(px(theme::SPACE_MD))
                            .pt(px(theme::SPACE_XS))
                            .child(
                                Button::new("guided-install-later")
                                    .ghost()
                                    .small()
                                    .label(g.later_btn)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dismiss_guided_install(true, cx);
                                    })),
                            )
                            .child(
                                Button::new("guided-install-start")
                                    .primary()
                                    .small()
                                    .label(spec.action_label)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.start_guided_install(cx);
                                    })),
                            ),
                    ),
            );

        card.into_any_element()
    }

    /// Centered progress modal displayed while the guided Winetricks installation
    /// is running or displaying its final outcome.
    pub(crate) fn guided_install_modal(
        &self,
        session: &GuidedInstallSession,
        ww: f32,
        wh: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let spec = session.kind.spec();
        let g = &crate::i18n::s().guided_install;
        let job = self.guided_install_job();
        let running = job.is_some_and(crate::winetricks::InstallJob::running);
        let status = job.and_then(|j| j.status);
        let succeeded = job.is_some_and(|j| {
            j.finished
                && j.status == Some(JobStatus::Completed)
                && j.failed.is_empty()
                && j.error.is_none()
        });
        let cancelled = status == Some(JobStatus::Cancelled);
        let failed = job.is_some_and(|j| j.finished && !succeeded && !cancelled);

        let modal_title = if succeeded {
            g.install_modal_done_title(spec.title)
        } else if failed {
            g.install_modal_failed_title.to_owned()
        } else if cancelled {
            g.install_modal_cancelled_title.to_owned()
        } else {
            g.install_modal_title(spec.title)
        };

        let header_icon_name = if succeeded {
            "check"
        } else if failed {
            "triangle-alert"
        } else {
            spec.icon
        };
        let header_icon_color = if succeeded {
            theme::installed_fg()
        } else if failed {
            theme::danger_fg()
        } else {
            theme::ACCENT
        };

        let mut status_panel = col()
            .w_full()
            .p(px(theme::SPACE_2XL))
            .gap(px(theme::SPACE_MD))
            .rounded(px(theme::RADIUS_MD))
            .bg(rgba(theme::card_bg_subtle()))
            .border_1()
            .border_color(rgba(theme::card_border()));

        if let Some(job) = job {
            let mut status_row = row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(theme::SPACE_MD))
                .child(
                    row()
                        .items_center()
                        .gap(px(theme::SPACE_MD))
                        .when(running, |r| r.child(Spinner::new().with_size(px(15.))))
                        .when(succeeded, |r| {
                            r.child(
                                icon("check", theme::ICON_MD)
                                    .text_color(rgb(theme::installed_fg())),
                            )
                        })
                        .when(failed, |r| {
                            r.child(
                                icon("triangle-alert", theme::ICON_MD)
                                    .text_color(rgb(theme::danger_fg())),
                            )
                        })
                        .child(
                            div()
                                .typ(theme::TypeRole::BodyLarge)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme::text()))
                                .child(job.label()),
                        ),
                );
            if let Some(count) = job.progress.count_label() {
                status_row = status_row.child(muted(count));
            }
            status_panel = status_panel.child(status_row);

            if succeeded {
                let verbs_label = session.kind.verbs_label();
                status_panel = status_panel.child(
                    div()
                        .typ(theme::TypeRole::BodySmall)
                        .text_color(rgb(theme::muted_color()))
                        .child(g.install_success_detail(&session.container_name, &verbs_label)),
                );
            } else if running {
                status_panel = status_panel.child(
                    div()
                        .typ(theme::TypeRole::BodySmall)
                        .text_color(rgb(theme::muted_color()))
                        .child(g.install_running_hint),
                );
            }

            if let Some(output) = &job.progress.line
                && !output.trim().is_empty()
            {
                status_panel = status_panel.child(
                    div()
                        .w_full()
                        .px(px(theme::SPACE_LG))
                        .py(px(theme::SPACE_MD))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgb(theme::surface_container_lowest()))
                        .border_1()
                        .border_color(rgba(theme::surface_border()))
                        .truncate()
                        .font_family("monospace")
                        .typ(theme::TypeRole::LabelMedium)
                        .text_color(rgb(theme::muted_color()))
                        .child(output.clone()),
                );
            }

            for failure in &job.failed {
                status_panel = status_panel.child(
                    div()
                        .typ(theme::TypeRole::BodySmall)
                        .text_color(rgb(theme::danger_fg()))
                        .child(failure.label()),
                );
            }
            if let Some(error) = &job.error {
                status_panel = status_panel.child(
                    div()
                        .typ(theme::TypeRole::BodySmall)
                        .text_color(rgb(theme::danger_fg()))
                        .child(error.clone()),
                );
            }
        } else {
            status_panel = status_panel.child(
                row()
                    .items_center()
                    .gap(px(theme::SPACE_MD))
                    .child(Spinner::new().with_size(px(15.)))
                    .child(
                        div()
                            .typ(theme::TypeRole::BodyLarge)
                            .text_color(rgb(theme::text()))
                            .child(crate::i18n::s().winetricks.queued),
                    ),
            );
        }

        let footer = if running {
            row()
                .w_full()
                .justify_between()
                .items_center()
                .gap(px(theme::SPACE_MD))
                .child(
                    Button::new("guided-install-cancel")
                        .danger()
                        .small()
                        .label(crate::i18n::s().dialogs.cancel_install)
                        .disabled(status == Some(JobStatus::Cancelling))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_winetricks_install(cx);
                        })),
                )
                .child(
                    Button::new("guided-install-background")
                        .ghost()
                        .small()
                        .label(g.background_btn)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.minimize_guided_install(cx);
                        })),
                )
        } else if succeeded {
            row().w_full().justify_end().child(
                Button::new("guided-install-done")
                    .primary()
                    .small()
                    .label(g.done_btn)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dismiss_guided_install(true, cx);
                    })),
            )
        } else {
            row()
                .w_full()
                .justify_end()
                .gap(px(theme::SPACE_MD))
                .child(
                    Button::new("guided-install-close")
                        .ghost()
                        .small()
                        .label(g.close_btn)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dismiss_guided_install(true, cx);
                        })),
                )
                .child(
                    Button::new("guided-install-retry")
                        .primary()
                        .small()
                        .label(g.retry_btn)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.start_guided_install(cx);
                        })),
                )
        };

        let verbs_label = session.kind.verbs_label();
        let container_label = g.target_bottle(&session.container_name);

        let build_content = move |card: Stateful<Div>| {
            card.child(
                col()
                    .w_full()
                    .p(px(theme::SPACE_3XL))
                    .gap(px(theme::SPACE_2XL))
                    // Header
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .gap(px(theme::SPACE_XL))
                            .child(
                                div()
                                    .size(px(40.))
                                    .rounded(px(theme::RADIUS_MD))
                                    .bg(rgba(theme::accent_subtle_bg()))
                                    .border_1()
                                    .border_color(rgba(theme::accent_subtle_border()))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        icon(header_icon_name, theme::ICON_LG)
                                            .text_color(rgb(header_icon_color)),
                                    ),
                            )
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(theme::SPACE_XXS))
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::TitleMedium)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::text()))
                                            .child(modal_title),
                                    )
                                    .child(
                                        row()
                                            .items_center()
                                            .gap(px(theme::SPACE_MD))
                                            .child(
                                                div()
                                                    .typ(theme::TypeRole::LabelMedium)
                                                    .text_color(rgb(theme::muted_color()))
                                                    .child(container_label),
                                            )
                                            .child(
                                                div()
                                                    .px(px(theme::SPACE_SM))
                                                    .py(px(1.))
                                                    .rounded(px(theme::RADIUS_XS))
                                                    .bg(rgba(theme::accent_subtle_bg()))
                                                    .font_family("monospace")
                                                    .typ(theme::TypeRole::LabelSmall)
                                                    .text_color(rgb(theme::ACCENT))
                                                    .child(verbs_label),
                                            ),
                                    ),
                            ),
                    )
                    // Progress / result body
                    .child(status_panel)
                    // Footer actions
                    .child(footer),
            )
        };

        let card_w = 468.0_f32.min((ww - 48.).max(320.));
        let shell = if running {
            dialog_frame_pinned(
                "guided-install-modal",
                (card_w, 0.),
                (ww, wh),
                build_content,
            )
        } else {
            let view = cx.entity().downgrade();
            dialog_frame(
                "guided-install-modal",
                "guided-install-scrim",
                (card_w, 0.),
                (ww, wh),
                move |_, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        let persist = this
                            .guided_install
                            .as_ref()
                            .is_some_and(|s| s.phase == GuidedInstallPhase::ProgressModal);
                        this.dismiss_guided_install(persist, cx);
                    });
                },
                build_content,
            )
        };

        shell.into_any_element()
    }
}
