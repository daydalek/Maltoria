use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};

use crate::controls::*;
use crate::library_layout::TIMELINE_PADDING;
use crate::runtime::RuntimeState;
use crate::state::{PreviewSheet, WhiskyApp};
use crate::theme::*;
use crate::theme;
use crate::controls::TypeExt;

/// One row of the summary's info card: a muted icon and label on the left,
/// the caller's value element pinned to the right edge.
fn info_row(icon_name: &'static str, label: &'static str, value: AnyElement) -> Div {
    row()
        .h(px(30.))
        .gap(px(theme::SPACE_MD))
        .flex_shrink_0()
        .child(icon(icon_name, theme::ICON_SM).text_color(rgb(muted_color())))
        .child(muted(label).typ(theme::TypeRole::BodyMedium))
        .child(div().flex_1().min_w_0())
        .child(value)
}

fn info_value(value: String) -> Div {
    div()
        .flex_shrink_0()
        .max_w(px(160.))
        .truncate()
        .typ(theme::TypeRole::BodyMedium)
        .font_weight(FontWeight::MEDIUM)
        .child(value)
}

fn detail_pane(content: AnyElement) -> AnyElement {
    col()
        .w_full()
        .flex_shrink_0()
        .overflow_hidden()
        .rounded(px(RADIUS_LG))
        .bg(rgb(surface_container_low()))
        .border_1()
        .border_color(rgba(card_border()))
        .child(energy_ribbon(3., true))
        .child(content)
        .into_any_element()
}

impl WhiskyApp {
    /// The pane the timeline opens beside its list: the selected game's
    /// summary card, with the control that closes it on the card's corner.
    pub(crate) fn timeline_detail(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w_full()
            .flex_shrink_0()
            // The list's first card sits one timeline gutter below the top of
            // the viewport, and the pane's left edge already stands a gap away
            // from the list column.
            .pt(px(TIMELINE_PADDING))
            .pr(px(TIMELINE_PADDING))
            .pb(px(TIMELINE_PADDING))
            .child(
                div()
                    .relative()
                    .w_full()
                    .child(detail_pane(self.timeline_summary(index, cx)))
                    .child(
                        div()
                            .absolute()
                            .top(px(theme::SPACE_MD))
                            .right(px(theme::SPACE_MD))
                            .child(detail_icon_btn(
                                ("timeline-detail-close", index),
                                "x",
                                crate::i18n::s().common.close,
                                false,
                                cx.listener(|this, _, _, cx| this.clear_timeline_selection(cx)),
                            )),
                    ),
            )
            .into_any_element()
    }

    fn timeline_summary(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(game) = self.game(index) else {
            return div().into_any_element();
        };
        let strings = crate::i18n::s();
        let artwork = self.artwork(index);
        let bottle = if game.bottle > 0 {
            let name = self.bottle_name_at(game.bottle);
            if name.is_empty() {
                strings.library.unlinked_bottle.to_owned()
            } else {
                name.to_owned()
            }
        } else {
            strings.library.unlinked_bottle.to_owned()
        };
        let last_played =
            crate::model::format_last_played(game.last_session_ended_at.or(game.last_played))
                .unwrap_or_else(|| strings.library.never_played.to_owned());
        let week_seconds = {
            let cutoff = chrono::Local::now().date_naive() - chrono::Duration::days(7);
            game.daily_play_time
                .iter()
                .filter(|(day, _)| {
                    chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
                        .is_ok_and(|date| date > cutoff)
                })
                .map(|(_, secs)| *secs)
                .sum::<f64>() as u64
        };
        let week_play = (week_seconds > 0)
            .then(|| crate::model::format_play_time(Some(week_seconds)))
            .flatten();
        let install_dir = game.game_directory();
        let mut badges = row().flex_shrink_0().flex_wrap().gap(px(theme::SPACE_SM));
        badges = badges.child(badge("package", "Wine"));
        if let Some(state) = self.runtime_state(index) {
            if state == RuntimeState::Running {
                badges = badges.child(live_badge(self.runtime_badge_label(index, strings.runtime.running)));
            } else if state.is_active() {
                badges = badges.child(phase_badge(
                    self.runtime_badge_label(index, state.phase_label()),
                ));
            }
        }
        let (poster_w, poster_h) = if game.landscape {
            (148., 96.)
        } else {
            (96., 140.)
        };
        let header_meta = {
            let studio_opt = game.studio_name();
            let year_opt = game.year().map(str::to_owned);
            let mut meta_col = col().flex_1().min_w_0().gap(px(theme::SPACE_SM));
            meta_col = meta_col.child(
                div()
                    .typ_leading(theme::TypeRole::HeadlineMedium)
                    .font_weight(FontWeight::BOLD)
                    .line_clamp(2)
                    .child(game.title.clone()),
            );
            if studio_opt.is_some() || year_opt.is_some() {
                let mut meta_row = row().flex_wrap().items_center().gap(px(theme::SPACE_SM));
                if let Some(studio_name) = studio_opt {
                    let active = self.studio_filter.is_studio(&studio_name);
                    let studio_click = studio_name.clone();
                    meta_row = meta_row.child(
                        row()
                            .id(("timeline-detail-studio", index))
                            .items_center()
                            .gap(px(theme::SPACE_XS))
                            .px(px(theme::SPACE_MD))
                            .py(px(theme::SPACE_XXS))
                            .rounded_full()
                            .bg(rgba(if active {
                                accent_subtle_bg()
                            } else {
                                card_bg()
                            }))
                            .border_1()
                            .border_color(rgba(if active {
                                accent_subtle_border()
                            } else {
                                card_border()
                            }))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(hover())))
                            .tooltip(move |_, cx| {
                                cx.new(|_| Tooltip::new(crate::i18n::s().library.click_filter_studio_tip)).into()
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.click_studio_filter(&studio_click, cx);
                            }))
                            .child(icon("building-2", theme::ICON_XS).text_color(rgb(if active {
                                accent_fg()
                            } else {
                                muted_color()
                            })))
                            .child(
                                div()
                                    .typ(theme::TypeRole::LabelLarge)
                                    .text_color(rgb(if active {
                                        accent_fg()
                                    } else {
                                        muted_color()
                                    }))
                                    .child(studio_name),
                            ),
                    );
                }
                if let Some(year) = year_opt {
                    meta_row = meta_row.child(muted(year));
                }
                meta_col = meta_col.child(meta_row);
            }
            meta_col.child(badges)
        };
        let atmospheric_header = div()
            .relative()
            .w_full()
            .flex_shrink_0()
            .rounded(px(RADIUS_MD))
            .overflow_hidden()
            .bg(rgb(surface_container()))
            .when_some(artwork.clone(), |d, path| {
                d.child(
                    self.cover_image(path, cx)
                        .blur(3)
                        .absolute()
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .opacity(if is_dark() { 0.42 } else { 0.28 }),
                )
            })
            .child(
                div()
                    .absolute()
                    .size_full()
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(rgba(if is_dark() { 0x00000040 } else { 0xffffff55 }), 0.),
                        linear_color_stop(rgba((surface_container_low() << 8) | 0xf0), 1.),
                    )),
            )
            .child(
                row()
                    .relative()
                    .w_full()
                    .items_end()
                    .p(px(theme::SPACE_XL))
                    .gap(px(theme::SPACE_XL))
                    .child(
                        div()
                            .w(px(poster_w))
                            .h(px(poster_h))
                            .flex_shrink_0()
                            .rounded(px(RADIUS_MD))
                            .overflow_hidden()
                            .border_1()
                            .border_color(rgba(if is_dark() { 0xffffff28 } else { 0x00000018 }))
                            .shadow_lg()
                            .child(match artwork {
                                Some(path) => self.cover_image(path, cx)
                                    .size_full()
                                    .object_fit(ObjectFit::Cover)
                                    .with_fallback(crate::views::cover_placeholder(theme::ICON_2XL))
                                    .into_any_element(),
                                None => crate::views::cover_placeholder(theme::ICON_2XL)
                                    .into_any_element(),
                            }),
                    )
                    .child(header_meta),
            );
        let action_bar = row()
            .w_full()
            .flex_shrink_0()
            .items_center()
            .gap(px(theme::SPACE_SM))
            .child(
                self.play_button(("timeline-detail-play", index), index, strings.library.launch_game, cx)
                    .flex_1()
                    .h(px(40.)),
            )
            .child(detail_icon_btn(
                ("timeline-detail-settings", index),
                "sliders-horizontal",
                strings.library.game_settings,
                false,
                cx.listener(move |this, _, _, cx| {
                    this.open_preview_sheet(PreviewSheet::RunSettings(index), cx);
                }),
            ))
            .child(detail_icon_btn(
                ("timeline-detail-translation", index),
                "sparkles",
                strings.library.game_translation_capture,
                true,
                cx.listener(move |this, _, _, cx| {
                    this.open_translation_for_game(index, cx);
                }),
            ))
            .child(detail_icon_btn(
                ("timeline-detail-details", index),
                "info",
                strings.library.view_full_details,
                false,
                cx.listener(move |this, _, window, cx| {
                    this.open_detail_from(index, window, cx);
                }),
            ));
        col()
            .w_full()
            .flex_shrink_0()
            .p(px(theme::SPACE_XL))
            .gap(px(theme::SPACE_LG))
            .child(atmospheric_header)
            .child(action_bar)
            .when(!self.demo && (!game.tags.is_empty() || !game.is_launcher), |d| {
                let mut tag_row = row().flex_shrink_0().flex_wrap().items_center().gap(px(theme::SPACE_SM));
                for (ti, tag) in game.tags.iter().enumerate() {
                    let tag_click = tag.clone();
                    let active = self.tag_filter.contains(&tag_click);
                    tag_row = tag_row.child(crate::controls::tag_chip(
                        ("timeline-detail-tag", index * 64 + ti),
                        tag.clone(),
                        active,
                        None,
                        cx.listener(move |this, event: &ClickEvent, _, cx| {
                            this.click_tag_filter(
                                &tag_click,
                                event.modifiers().platform || event.modifiers().shift,
                                cx,
                            );
                        }),
                    ));
                }
                tag_row = tag_row.child(crate::controls::selectable_pill(
                    ("timeline-detail-edit-tags", index),
                    if game.tags.is_empty() {
                        strings.library.add_tag_chip
                    } else {
                        strings.library.edit_tags_chip
                    },
                    false,
                    false,
                    cx.listener(move |this, _, _, cx| {
                        this.open_game_tags_sheet(index, cx);
                    }),
                ));
                d.child(tag_row)
            })
            .when_some(game.description.clone(), |d, description| {
                d.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex_shrink_0()
                        .typ(theme::TypeRole::BodyMedium)
                        .line_height(px(18.))
                        .text_color(rgb(subtext()))
                        .line_clamp(3)
                        // Metadata carries paragraph breaks, and a clamp only
                        // bounds wrapped lines; the pane previews the opening
                        // lines and the details view keeps the full text.
                        .child(description.split_whitespace().collect::<Vec<_>>().join(" ")),
                )
            })
            .child({
                // Grouped info card: icon + label on the left, value on the
                // right, hairlines between rows.
                let mut info_rows: Vec<AnyElement> = vec![
                    info_row("star", strings.library.rating, {
                        let value = game.rating.map_or_else(
                            || strings.library.unrated.to_owned(),
                            |rating| format!("{} / 10", rating.min(10)),
                        );
                        row()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(theme::SPACE_MD))
                            .child(self.rating_stars(index, 14., cx))
                            .child(muted(value).typ(theme::TypeRole::BodyMedium))
                            .into_any_element()
                    })
                    .into_any_element(),
                    info_row("container", strings.library.runtime_env, info_value(bottle).into_any_element())
                        .into_any_element(),
                    info_row("clock", strings.library.last_played, info_value(last_played).into_any_element())
                        .into_any_element(),
                ];
                if let Some(play_time) = crate::model::format_play_time(game.play_time) {
                    info_rows.push(
                        info_row("hourglass", strings.library.total_playtime, info_value(play_time).into_any_element())
                            .into_any_element(),
                    );
                }
                if let Some(play_time) = week_play {
                    info_rows.push(
                        info_row(
                            "calendar-clock",
                            strings.library.last_7_days_play,
                            info_value(play_time).into_any_element(),
                        )
                        .into_any_element(),
                    );
                }
                if let Some(dir) = install_dir {
                    info_rows.push(
                        row()
                            .id(("timeline-detail-install-dir", index))
                            .h(px(30.))
                            .gap(px(theme::SPACE_MD))
                            .flex_shrink_0()
                            .rounded(px(theme::RADIUS_SM))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(hover())))
                            .tooltip(move |_, cx| {
                                cx.new(|_| Tooltip::new(crate::platform::reveal_label())).into()
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.command(
                                    crate::views::Command::OpenGameDirectory(index),
                                    cx,
                                );
                            }))
                            .child(icon("folder", theme::ICON_SM).text_color(rgb(muted_color())))
                            .child(muted(strings.library.install_location).typ(theme::TypeRole::BodyMedium))
                            .child(div().flex_1().min_w_0())
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(160.))
                                    .truncate()
                                    .typ(theme::TypeRole::BodyMedium)
                                    .text_color(rgb(muted_color()))
                                    .child(dir.to_string_lossy().to_string()),
                            )
                            .child(icon("chevron-right", theme::ICON_XS).text_color(rgb(muted_color())))
                            .into_any_element(),
                    );
                }
                let mut card = col()
                    .w_full()
                    .flex_shrink_0()
                    .rounded(px(RADIUS_MD))
                    .bg(rgb(surface_container()))
                    .border_1()
                    .border_color(rgba(card_border()))
                    .px(px(theme::SPACE_XL));
                for (row_index, info) in info_rows.into_iter().enumerate() {
                    if row_index > 0 {
                        card = card.child(div().h(px(1.)).w_full().bg(rgba(divider())));
                    }
                    card = card.child(info);
                }
                card
            })
            .into_any_element()
    }
}

fn detail_icon_btn(
    id: impl Into<ElementId>,
    icon_name: &str,
    tip: &'static str,
    energy: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> FocusableControl {
    let id = id.into();
    row()
        .id(id.clone())
        .size(px(40.))
        .flex_shrink_0()
        .justify_center()
        .rounded_full()
        .bg(if energy {
            rgba(energy_surface_bg())
        } else {
            rgb(surface_container()).into()
        })
        .border_1()
        .border_color(rgba(if energy {
            energy_surface_border()
        } else {
            card_border()
        }))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(surface_container_high())))
        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(tip)).into())
        .on_click(on_click)
        .child(if energy {
            icon(icon_name, theme::ICON_MD).text_color(rgb(module_translation_fg()))
        } else {
            icon(icon_name, theme::ICON_MD)
        })
        .key_focus(id)
}
