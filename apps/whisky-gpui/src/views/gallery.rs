use gpui_kit::component::menu::ContextMenuExt;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};

use crate::controls::*;
use crate::gallery::GalleryLayout;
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
    pub(crate) fn gallery(
        &self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let games = self.games();
        let indices = self.ordered_arc(cx);
        let Some(selected) =
            crate::gallery::selected_index(games, &indices, self.gallery_selection.as_ref())
        else {
            return self.library_viewport(4, self.library_empty_surface(cx), cx);
        };
        let layout = GalleryLayout::new(width);
        let wall = self.gallery_wall(&indices, selected, layout, window, cx);
        let summary =
            detail_pane(self.gallery_summary(selected, layout.detail_width, !layout.stacked, cx));
        if layout.stacked {
            self.library_viewport(
                4,
                col()
                    .w_full()
                    .flex_shrink_0()
                    .p(px(theme::SPACE_3XL))
                    .gap(px(theme::SPACE_3XL))
                    .child(summary)
                    .child(wall), cx,
            )
        } else {
            row()
                .size_full()
                .min_h_0()
                .items_start()
                .p(px(theme::SPACE_3XL))
                .gap(px(theme::SPACE_3XL))
                .child(
                    div()
                        .w(px(layout.wall_width))
                        .h_full()
                        .min_h_0()
                        .child(self.library_viewport(4, wall, cx)),
                )
                .child(div().w(px(layout.detail_width)).h_full().min_h_0().child(
                    self.bouncing_scroll("gallery-detail", &self.gallery_detail_scroll, summary, cx),
                ))
                .into_any_element()
        }
    }

    fn gallery_wall(
        &self,
        indices: &[usize],
        selected: usize,
        layout: GalleryLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut parts: Vec<String> = Vec::new();
        if self.selected_bottle.is_some() {
            parts.push(self.bottle_name().to_owned());
        }
        if self.studio_filter.is_active() {
            parts.push(crate::i18n::s().library.title_studio(&self.studio_filter.display_label()));
        }
        if self.tag_filter.is_active() {
            parts.push(self.tag_filter.display_label());
        }
        let strings = crate::i18n::s();
        let heading: SharedString = if parts.is_empty() {
            if self.group_by_studio {
                strings.library.group_by_studio.into()
            } else {
                strings.library.all_games.into()
            }
        } else {
            parts.join(" · ").into()
        };
        let mut grid = col().relative().w_full().flex_shrink_0().gap(px(if self.group_by_studio { 18. } else { 12. }));
        if self.group_by_studio {
            let clusters = self.cached_studio_clusters(cx);
            for (ci, cluster) in clusters.iter().enumerate()
            {
                let mut cluster_col = col().w_full().flex_shrink_0().gap(px(theme::SPACE_LG));
                let is_filtered = if cluster.is_unknown {
                    self.studio_filter == crate::library_view::StudioFilter::Unknown
                } else {
                    self.studio_filter.is_studio(&cluster.label)
                };
                let filter_label = if is_filtered {
                    strings.library.all_studios
                } else {
                    strings.library.only_this_studio
                };
                let cluster_label = cluster.label.clone();
                let is_unknown = cluster.is_unknown;
                cluster_col = cluster_col.child(
                    row()
                        .items_center()
                        .gap(px(theme::SPACE_MD))
                        .px(px(theme::SPACE_XL))
                        .py(px(theme::SPACE_SM))
                        .rounded_full()
                        .bg(rgb(surface_container_low()))
                        .border_1()
                        .border_color(rgba(card_border()))
                        .child(icon("building-2", theme::ICON_MD).text_color(rgb(accent_fg())))
                        .child(
                            div()
                                .typ(theme::TypeRole::BodyLarge)
                                .font_weight(FontWeight::BOLD)
                                .child(cluster.label.clone()),
                        )
                        .child(muted(crate::i18n::s().library.studio_count(cluster.indices.len())).typ(theme::TypeRole::LabelLarge))
                        .child(div().flex_1())
                        .child(crate::controls::selectable_pill(
                            ("gallery-studio-filter", ci),
                            filter_label,
                            is_filtered,
                            false,
                            cx.listener(move |this, _, _, cx| {
                                if is_unknown {
                                    this.toggle_unknown_studio_filter(cx);
                                } else {
                                    this.click_studio_filter(&cluster_label, cx);
                                }
                            }),
                        )),
                );
                for strip_indices in cluster.indices.chunks(layout.columns) {
                    let mut strip = row().items_start().gap(px(theme::SPACE_XL));
                    for &index in strip_indices {
                        strip = strip.child(self.gallery_card(
                            index,
                            index == selected,
                            layout.card_width,
                            layout.card_height,
                            window,
                            cx,
                        ));
                    }
                    cluster_col = cluster_col.child(strip);
                }
                grid = grid.child(cluster_col);
            }
        } else {
            let row_pitch = layout.card_height + 12.0;
            let total_rows = indices.len().div_ceil(layout.columns);
            let virt = self.virtual_window(4, indices.len(), window);
            // In stacked narrow layout, the summary card sits above the wall in the same scroller.
            let stacked_top_pad = if layout.stacked { 720.0 } else { 0.0 };
            let (first_row, last_row_excl) = if let Some((vt, vb, _)) = virt {
                let adj_vt = (vt - stacked_top_pad).max(0.0);
                let start = ((adj_vt / row_pitch).floor() as usize).min(total_rows);
                let end = (((vb / row_pitch).ceil() as usize) + 1).min(total_rows);
                (start, end.max(start))
            } else {
                (0, total_rows)
            };
            if first_row > 0 {
                let top_h = (first_row as f32 * row_pitch - 12.0).max(0.0);
                grid = grid.child(div().w_full().h(px(top_h)).flex_shrink_0());
            }
            for row_idx in first_row..last_row_excl {
                let start = row_idx * layout.columns;
                let end = (start + layout.columns).min(indices.len());
                let mut strip = row().items_start().gap(px(theme::SPACE_XL));
                for &index in &indices[start..end] {
                    strip = strip.child(self.gallery_card(
                        index,
                        index == selected,
                        layout.card_width,
                        layout.card_height,
                        window,
                        cx,
                    ));
                }
                grid = grid.child(strip);
            }
            if last_row_excl < total_rows {
                let remaining = total_rows - last_row_excl;
                let bottom_h = (remaining as f32 * row_pitch - 12.0).max(0.0);
                grid = grid.child(div().w_full().h(px(bottom_h)).flex_shrink_0());
            }
            if let Some((_, _, overscan)) = virt {
                grid = grid.child(self.virtual_scroll_sentinel(4, overscan, cx));
            }
        }
        col()
            .w_full()
            .flex_shrink_0()
            .gap(px(theme::SPACE_2XL))
            .child(
                row()
                    .items_baseline()
                    .gap(px(theme::SPACE_MD))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .typ(theme::TypeRole::HeadlineMedium)
                            .font_weight(FontWeight::BOLD)
                            .child(heading),
                    )
                    .child(muted(indices.len().to_string()).typ(theme::TypeRole::LabelLarge)),
            )
            .child(grid)
            .into_any_element()
    }

    fn gallery_card(
        &self,
        index: usize,
        selected: bool,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(game) = self.game(index) else {
            return div().into_any_element();
        };
        let title = game.title.clone();
        let artwork = self.artwork(index);
        let (ph_start, ph_end) = placeholder_gradient();
        let is_hovered = self.hovered == Some(index);
        track_key_focus(
            div()
                .id(("gallery-card", index))
                .relative()
                .w(px(width))
                .h(px(height))
                .flex_shrink_0()
                .rounded(px(RADIUS_MD))
                .overflow_hidden()
                .border_2()
                .border_color(if selected {
                    rgba((ACCENT << 8) | 0xd8)
                } else if is_hovered {
                    rgba(energy_surface_border())
                } else {
                    rgba(card_border())
                })
                .when(selected, |d| d.shadow_md())
                .cursor_pointer()
                .on_hover(cx.listener(move |this, active, _, cx| {
                    let changed = if *active {
                        let prev = this.hovered;
                        this.hovered = Some(index);
                        prev != this.hovered
                    } else if this.hovered == Some(index) {
                        this.hovered = None;
                        true
                    } else {
                        false
                    };
                    if changed {
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_gallery_game(index, cx);
                })),
            ("gallery-card", index),
            0,
            ACCENT,
            window,
            cx,
        )
            .child(match artwork {
                Some(path) => self.cover_image(path, cx)
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                None => div()
                    .absolute()
                    .size_full()
                    .bg(gradient(ph_start, ph_end))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("package", theme::ICON_2XL).text_color(rgb(muted_color())))
                    .into_any_element(),
            })
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(48.))
                    .bg(gradient(0x00000000, 0x000000cc)),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(6.))
                    .left(px(8.))
                    .right(px(8.))
                    .typ(theme::TypeRole::LabelLarge)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xf5f5f7))
                    .truncate()
                    .child(title.clone()),
            )
            .child(match self.runtime_state(index) {
                Some(RuntimeState::Running) => {
                    live_badge(self.runtime_badge_label(index, crate::i18n::s().runtime.running))
                        .absolute()
                        .top(px(7.))
                        .right(px(7.))
                        .into_any_element()
                }
                Some(state) if state.is_active() => {
                    phase_badge(self.runtime_badge_label(index, state.phase_label()))
                        .absolute()
                        .top(px(7.))
                        .right(px(7.))
                        .into_any_element()
                }
                _ => div().into_any_element(),
            })
            .tooltip(move |_, cx| cx.new(|_| Tooltip::new(title.clone())).into())
            .context_menu(self.game_menu(index, cx))
            .into_any_element()
    }

    /// `fill` stretches the column to the pane's full height so the action
    /// block pins to the bottom; the stacked layout keeps natural height.
    fn gallery_summary(
        &self,
        index: usize,
        _width: f32,
        fill: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(game) = self.game(index) else {
            return div().into_any_element();
        };
        let strings = crate::i18n::s();
        let artwork = self.artwork(index);
        let (ph_start, ph_end) = placeholder_gradient();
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
                            .id(("gallery-studio-link", index))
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
                                    .into_any_element(),
                                None => div()
                                    .size_full()
                                    .bg(gradient(ph_start, ph_end))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon("package", theme::ICON_2XL).text_color(rgb(muted_color())))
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
                self.play_button(("gallery-play", index), index, strings.library.launch_game, cx)
                    .flex_1()
                    .h(px(40.)),
            )
            .child(gallery_icon_btn(
                ("gallery-settings", index),
                "sliders-horizontal",
                strings.library.game_settings,
                false,
                cx.listener(move |this, _, _, cx| {
                    this.open_preview_sheet(PreviewSheet::RunSettings(index), cx);
                }),
            ))
            .child(gallery_icon_btn(
                ("gallery-translation", index),
                "sparkles",
                strings.library.game_translation_capture,
                true,
                cx.listener(move |this, _, _, cx| {
                    this.open_translation_for_game(index, cx);
                }),
            ))
            .child(gallery_icon_btn(
                ("gallery-details-link", index),
                "info",
                strings.library.view_full_details,
                false,
                cx.listener(move |this, _, window, cx| {
                    this.open_detail_from(index, window, cx);
                }),
            ));
        col()
            .w_full()
            .when(fill, |d| d.h_full())
            .when(!fill, |d| d.flex_shrink_0())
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
                        ("gallery-summary-tag", index * 64 + ti),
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
                    ("gallery-edit-tags", index),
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
                        .flex_shrink_0()
                        .typ(theme::TypeRole::BodyMedium)
                        .line_height(px(18.))
                        .text_color(rgb(subtext()))
                        .line_clamp(3)
                        .child(description),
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
                            .id(("gallery-install-dir", index))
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

fn gallery_icon_btn(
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
