//! Daily play journal & Bento activity dashboard.
//! Cumulative legacy time is never assigned to invented dates.

use std::collections::BTreeMap;
use chrono::{Datelike, Duration, Local, NaiveDate};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    progress::Progress,
};
use gpui_kit::{prelude::*, *};

use super::Command;
use crate::controls::*;
use crate::model::Game;
use crate::state::{PreviewPage, WhiskyApp};
use crate::theme;
use crate::controls::TypeExt;

/// Fast `YYYY-MM-DD` parser avoiding `chrono` format-string parsing on the hot path.
#[inline]
pub(crate) fn parse_ymd(key: &str) -> Option<NaiveDate> {
    let b = key.as_bytes();
    if b.len() == 10 && b[4] == b'-' && b[7] == b'-' {
        let d = |i: usize| -> Option<u32> {
            let v = b[i].wrapping_sub(b'0');
            (v <= 9).then_some(v as u32)
        };
        if let (Some(y0), Some(y1), Some(y2), Some(y3), Some(m0), Some(m1), Some(d0), Some(d1)) =
            (d(0), d(1), d(2), d(3), d(5), d(6), d(8), d(9))
        {
            let year = (y0 * 1000 + y1 * 100 + y2 * 10 + y3) as i32;
            let month = m0 * 10 + m1;
            let day = d0 * 10 + d1;
            return NaiveDate::from_ymd_opt(year, month, day);
        }
    }
    NaiveDate::parse_from_str(key, "%Y-%m-%d").ok()
}

#[derive(Default)]
pub(crate) struct Journal {
    days: BTreeMap<NaiveDate, Vec<(usize, f64)>>,
    lifetime: u64,
}

pub(crate) struct CachedStatistics {
    pub(crate) journal: Journal,
    pub(crate) top_games: Vec<(usize, u64)>,
}

impl CachedStatistics {
    pub(crate) fn build(games: &[Game], today: NaiveDate) -> Self {
        Self {
            journal: Journal::build(games, today),
            top_games: top_games(games, 5),
        }
    }
}

impl Journal {
    fn build(games: &[Game], today: NaiveDate) -> Self {
        let mut journal = Self::default();
        for (index, game) in games.iter().enumerate().filter(|(_, game)| !game.is_launcher) {
            journal.lifetime = journal.lifetime.saturating_add(game.play_time.unwrap_or(0));
            for (key, &seconds) in &game.daily_play_time {
                let Some(date) = parse_ymd(key) else { continue };
                if date > today || !seconds.is_finite() || seconds <= 0. {
                    continue;
                }
                journal.days.entry(date).or_default().push((index, seconds));
            }
        }
        for games in journal.days.values_mut() {
            games.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        }
        journal
    }

    fn seconds(&self, date: NaiveDate) -> f64 {
        self.days.get(&date).map_or(0., |games| games.iter().map(|(_, seconds)| seconds).sum())
    }

    /// Consecutive active days ending today (or yesterday if today has no playtime yet).
    fn current_streak(&self, today: NaiveDate) -> usize {
        let mut cursor = if self.seconds(today) > 0. {
            today
        } else if self.seconds(today - Duration::days(1)) > 0. {
            today - Duration::days(1)
        } else {
            return 0;
        };
        let mut streak = 0usize;
        while self.seconds(cursor) > 0. {
            streak += 1;
            cursor -= Duration::days(1);
        }
        streak
    }
}

/// Top non-launcher games ranked by cumulative playtime (seconds).
fn top_games(games: &[Game], limit: usize) -> Vec<(usize, u64)> {
    let mut ranked: Vec<(usize, u64)> = games
        .iter()
        .enumerate()
        .filter(|(_, game)| !game.is_launcher)
        .filter_map(|(index, game)| {
            let daily_sum = game
                .daily_play_time
                .values()
                .copied()
                .filter(|s| s.is_finite() && *s > 0.)
                .sum::<f64>()
                .floor() as u64;
            let total = game.play_time.unwrap_or(0).max(daily_sum);
            (total > 0).then_some((index, total))
        })
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    ranked.truncate(limit);
    ranked
}

fn duration(seconds: f64) -> String {
    let minutes = (seconds.max(0.) / 60.).floor() as u64;
    if seconds > 0. && minutes == 0 {
        crate::i18n::s().statistics.under_one_minute.into()
    } else {
        crate::i18n::fmt::statistics_duration(minutes)
    }
}

fn panel() -> Div {
    col()
        .gap(px(theme::SPACE_2XL))
        .p(px(theme::SPACE_3XL))
        .rounded(px(theme::RADIUS_LG))
        .bg(rgb(theme::surface_container_low()))
        .border_1()
        .border_color(rgba(theme::card_border()))
}

fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .typ(theme::TypeRole::HeadlineSmall)
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

/// Google AI Era hue-shifted 5-level heatmap ramp:
/// empty -> indigo -> violet -> electric cyan -> warm malt peak.
fn heat_color(seconds: f64) -> Rgba {
    if seconds <= 0. {
        rgb(theme::surface_container_high())
    } else if seconds < 1800. {
        rgb(theme::energy_indigo()).opacity(0.45)
    } else if seconds < 3600. {
        rgb(theme::energy_violet()).opacity(0.76)
    } else if seconds < 7200. {
        rgb(theme::energy_cyan()).opacity(0.90)
    } else {
        rgb(theme::ACCENT)
    }
}

impl WhiskyApp {
    pub(crate) fn statistics_page(&self, width: f32, cx: &Context<Self>) -> AnyElement {
        let today = Local::now().date_naive();
        let cached_stats = self.cached_statistics(today);
        let journal = &cached_stats.journal;
        let selected = self.preview.statistics_day.unwrap_or(today).min(today);
        // Monday-first calendar: 26 complete columns, with future cells disabled.
        let start = today - Duration::days(today.weekday().num_days_from_monday() as i64 + 25 * 7);
        let week_days: Vec<NaiveDate> = (0..7)
            .map(|offset| today - Duration::days(6 - offset))
            .collect();
        let week_seconds: Vec<(NaiveDate, f64)> = week_days
            .iter()
            .map(|&date| (date, journal.seconds(date)))
            .collect();
        let weekly: f64 = week_seconds.iter().map(|(_, s)| *s).sum();
        let daily_avg = weekly / 7.;
        let peak_7d = week_seconds
            .iter()
            .map(|(_, s)| *s)
            .fold(0.0_f64, f64::max);
        let streak = journal.current_streak(today);
        let active = journal.days.range(start..=today).count();
        let daily_games = journal.days.get(&selected).cloned().unwrap_or_default();
        let ranked_games = &cached_stats.top_games;

        let strings = crate::i18n::s();
        let wide_middle = width >= 1060.;
        let wide_bottom = width >= 960.;

        // 26-week activity heatmap
        let mut calendar = row().items_start().gap(px(theme::SPACE_SM));
        calendar = calendar.child(
            col()
                .gap(px(theme::SPACE_SM))
                .pt(px(theme::SPACE_4XL))
                .children(strings.statistics.weekdays.map(|day| {
                    muted(day).h(px(17.)).w(px(18.)).typ(theme::TypeRole::LabelMedium)
                })),
        );
        for week in 0..26 {
            let first = start + Duration::weeks(week);
            let label = if week == 0 || first.month() != (first - Duration::weeks(1)).month() {
                crate::i18n::fmt::statistics_month(first.month())
            } else {
                String::new()
            };
            let mut column = col()
                .gap(px(theme::SPACE_SM))
                .child(muted(label).typ(theme::TypeRole::LabelMedium).h(px(18.)));
            for day in 0..7 {
                let date = first + Duration::days(day);
                let seconds = journal.seconds(date);
                let count = journal.days.get(&date).map_or(0, Vec::len);
                let is_selected = date == selected;
                column = column.child(
                    Button::new(SharedString::from(format!("play-day-{date}")))
                        .ghost()
                        .label("")
                        .p_0()
                        .w(px(17.))
                        .h(px(17.))
                        .rounded(px(theme::RADIUS_XS))
                        .bg(heat_color(seconds))
                        .border_1()
                        .border_color(if is_selected {
                            if seconds >= 7200. {
                                rgb(theme::energy_spark()).into()
                            } else {
                                rgb(theme::ACCENT).into()
                            }
                        } else {
                            rgba(0x00000000)
                        })
                        .disabled(date > today)
                        .tooltip(
                            crate::i18n::s()
                                .statistics
                                .statistics_day_tooltip(count, date, &duration(seconds)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.preview.statistics_day = Some(date);
                            cx.notify();
                        })),
                );
            }
            calendar = calendar.child(column);
        }

        // Compact, expressive 4-card KPI strip (Card 1 is the luminous Hero KPI)
        let summaries = [
            (
                true,
                "hourglass",
                theme::accent_fg(),
                strings.statistics.total_playtime,
                duration(journal.lifetime as f64),
                strings.statistics.total_playtime_sub,
            ),
            (
                false,
                "calendar-clock",
                theme::energy_cyan(),
                strings.statistics.last_7_days,
                duration(weekly),
                strings.statistics.last_7_days_sub,
            ),
            (
                false,
                "sparkles",
                theme::energy_violet(),
                strings.statistics.active_days,
                crate::i18n::s().statistics.statistics_active_days(active),
                strings.statistics.active_days_sub,
            ),
            (
                false,
                "clock-3",
                theme::energy_coral(),
                strings.statistics.today,
                duration(journal.seconds(today)),
                strings.statistics.today_sub,
            ),
        ];
        let summary = div()
            .grid()
            .grid_cols(if width < 920. { 2 } else { 4 })
            .gap(px(theme::SPACE_XL))
            .children(summaries.into_iter().map(
                |(hero, icon_name, hue, label, value, subtitle)| {
                    let mut card = col()
                        .min_w_0()
                        .gap(px(theme::SPACE_MD))
                        .p(px(theme::SPACE_2XL))
                        .rounded(px(theme::RADIUS_LG))
                        .bg(rgb(theme::surface_container_low()))
                        .border_1()
                        .border_color(rgba(if hero {
                            theme::energy_surface_border()
                        } else {
                            theme::card_border()
                        }));
                    if hero {
                        card = card.bg(energy_gradient(
                            135.,
                            theme::energy_surface_bg(),
                            0x00000000,
                        ));
                    }
                    card.child(
                        row()
                            .gap(px(theme::SPACE_MD))
                            .child(
                                div()
                                    .size(px(26.))
                                    .rounded_full()
                                    .bg(rgb(hue).opacity(0.16))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(icon_name, theme::ICON_SM).text_color(rgb(hue))),
                            )
                            .child(muted(label).typ(theme::TypeRole::BodyMedium).font_weight(FontWeight::MEDIUM)),
                    )
                    .child(
                        div()
                            .typ(theme::TypeRole::DisplaySmall)
                            .font_weight(FontWeight::BOLD)
                            .child(value),
                    )
                    .child(muted(subtitle).typ(theme::TypeRole::LabelLarge))
                },
            ));

        // Middle Left: Play Calendar Card
        let calendar_card = col()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(theme::RADIUS_LG))
            .bg(rgb(theme::surface_container_low()))
            .border_1()
            .border_color(rgba(theme::card_border()))
            .child(energy_ribbon(3., true))
            .child(
                col()
                    .gap(px(theme::SPACE_2XL))
                    .p(px(theme::SPACE_3XL))
                    .child(
                        row()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(theme::SPACE_MD))
                            .child(heading(strings.statistics.play_calendar))
                            .child(
                                div()
                                    .px(px(theme::SPACE_LG))
                                    .py(px(theme::SPACE_XS))
                                    .rounded_full()
                                    .bg(rgb(theme::surface_container()))
                                    .border_1()
                                    .border_color(rgba(theme::card_border()))
                                    .child(
                                        muted(format!(
                                            "{} — {}",
                                            start.format("%Y.%m.%d"),
                                            today.format("%Y.%m.%d")
                                        ))
                                        .typ(theme::TypeRole::LabelLarge),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("statistics-calendar-scroll")
                            .overflow_x_scroll()
                            .restrict_scroll_to_axis()
                            .on_scroll_wheel(|event: &ScrollWheelEvent, window, cx| {
                                let delta = event.delta.pixel_delta(window.line_height());
                                if delta.x.abs() > delta.y.abs() {
                                    cx.stop_propagation();
                                }
                            })
                            .child(calendar),
                    )
                    .child(
                        row()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(theme::SPACE_LG))
                            .child(
                                muted(strings.statistics.calendar_legend).typ(theme::TypeRole::LabelLarge),
                            )
                            .child(
                                row()
                                    .gap(px(theme::SPACE_SM))
                                    .child(muted(strings.statistics.less).typ(theme::TypeRole::LabelLarge))
                                    .children([0., 600., 1800., 3600., 7200.].map(|seconds| {
                                        div()
                                            .size(px(11.))
                                            .rounded(px(theme::RADIUS_XS))
                                            .bg(heat_color(seconds))
                                    }))
                                    .child(muted(strings.statistics.more).typ(theme::TypeRole::LabelLarge)),
                            ),
                    ),
            );

        // Middle Right: 7-Day Activity Bar Chart & Streak Bento Card
        let max_bar_s = peak_7d.max(1.);
        let intel_stops = theme::energy_intelligence_gradient();
        let malt_stops = theme::energy_malt_gradient();
        let trend_bars = row()
            .w_full()
            .justify_between()
            .items_end()
            .gap(px(theme::SPACE_MD))
            .pt(px(theme::SPACE_XS))
            .children(week_seconds.into_iter().map(|(date, seconds)| {
                let is_selected = date == selected;
                let count = journal.days.get(&date).map_or(0, Vec::len);
                let ratio = if seconds > 0. {
                    ((seconds / max_bar_s) as f32).clamp(0.10, 1.0)
                } else {
                    0.0
                };
                let bar_h = 104. * ratio;
                let weekday_idx = date.weekday().num_days_from_monday() as usize;
                let weekday_label = strings
                    .statistics
                    .weekdays
                    .get(weekday_idx)
                    .copied()
                    .unwrap_or("");
                let bar_stops = if is_selected {
                    &malt_stops
                } else {
                    &intel_stops
                };
                Button::new(SharedString::from(format!("trend-day-{date}")))
                    .ghost()
                    .p_0()
                    .flex_1()
                    .h_auto()
                    .tooltip(
                        crate::i18n::s()
                            .statistics
                            .statistics_day_tooltip(count, date, &duration(seconds)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.preview.statistics_day = Some(date);
                        cx.notify();
                    }))
                    .child(
                        col()
                            .w_full()
                            .items_center()
                            .gap(px(theme::SPACE_SM))
                            .child(
                                div()
                                    .w(px(20.))
                                    .h(px(104.))
                                    .rounded_full()
                                    .bg(rgb(theme::surface_container_high()))
                                    .border_1()
                                    .border_color(if is_selected {
                                        rgb(theme::ACCENT).into()
                                    } else {
                                        rgba(0x00000000)
                                    })
                                    .flex()
                                    .flex_col()
                                    .justify_end()
                                    .overflow_hidden()
                                    .when(bar_h > 0., |d| {
                                        d.child(
                                            div()
                                                .relative()
                                                .w_full()
                                                .h(px(bar_h))
                                                .rounded_full()
                                                .overflow_hidden()
                                                .child(energy_gradient_fill(0., bar_stops)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .typ(theme::TypeRole::LabelMedium)
                                    .font_weight(if is_selected {
                                        FontWeight::BOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(rgb(if is_selected {
                                        theme::accent_fg()
                                    } else {
                                        theme::muted_color()
                                    }))
                                    .child(weekday_label),
                            ),
                    )
            }));

        let streak_pill = row()
            .gap(px(theme::SPACE_SM))
            .px(px(theme::SPACE_LG))
            .py(px(theme::SPACE_XS))
            .rounded_full()
            .bg(rgba(theme::energy_surface_bg()))
            .border_1()
            .border_color(rgba(theme::energy_surface_border()))
            .child(icon("flame", theme::ICON_SM).text_color(rgb(theme::accent_fg())))
            .child(
                div()
                    .typ(theme::TypeRole::LabelLarge)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::text()))
                    .child(format!(
                        "{} · {}",
                        strings.statistics.current_streak,
                        crate::i18n::s().statistics.statistics_active_days(streak)
                    )),
            );

        let mut trend_card = col()
            .overflow_hidden()
            .rounded(px(theme::RADIUS_LG))
            .bg(rgb(theme::surface_container_low()))
            .border_1()
            .border_color(rgba(theme::card_border()))
            .child(energy_ribbon(3., false))
            .child(
                col()
                    .flex_1()
                    .justify_between()
                    .gap(px(theme::SPACE_2XL))
                    .p(px(theme::SPACE_3XL))
                    .child(
                        row()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(theme::SPACE_MD))
                            .child(heading(strings.statistics.weekly_trend))
                            .child(streak_pill),
                    )
                    .child(trend_bars)
                    .child(
                        row()
                            .gap(px(theme::SPACE_LG))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(theme::SPACE_XS))
                                    .px(px(theme::SPACE_XL))
                                    .py(px(theme::SPACE_LG))
                                    .rounded(px(theme::RADIUS_MD))
                                    .bg(rgb(theme::surface_container()))
                                    .child(
                                        muted(strings.statistics.daily_average).typ(theme::TypeRole::LabelMedium),
                                    )
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::BodyLarge)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .truncate()
                                            .child(duration(daily_avg)),
                                    ),
                            )
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(theme::SPACE_XS))
                                    .px(px(theme::SPACE_XL))
                                    .py(px(theme::SPACE_LG))
                                    .rounded(px(theme::RADIUS_MD))
                                    .bg(rgb(theme::surface_container()))
                                    .child(muted(strings.statistics.peak_day).typ(theme::TypeRole::LabelMedium))
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::BodyLarge)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .truncate()
                                            .child(duration(peak_7d)),
                                    ),
                            ),
                    ),
            );
        if wide_middle {
            trend_card = trend_card.w(px(340.)).flex_shrink_0();
        } else {
            trend_card = trend_card.w_full();
        }

        let middle_bento = if wide_middle {
            row()
                .w_full()
                .items_stretch()
                .gap(px(theme::SPACE_2XL))
                .child(calendar_card)
                .child(trend_card)
        } else {
            col().w_full().gap(px(theme::SPACE_2XL)).child(calendar_card).child(trend_card)
        };

        // Bottom Left: Selected Day Details
        let mut details = panel()
            .flex_1()
            .min_w_0()
            .child(
                row()
                    .justify_between()
                    .gap(px(theme::SPACE_XL))
                    .child(
                        col()
                            .gap(px(theme::SPACE_XS))
                            .child(heading(format!("{selected}")))
                            .child(muted(
                                crate::i18n::s().statistics.statistics_day_summary(
                                    daily_games.len(),
                                    &duration(journal.seconds(selected)),
                                ),
                            )),
                    )
                    .child(
                        Button::new("statistics-today")
                            .label(strings.statistics.back_to_today)
                            .rounded_full()
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.preview.statistics_day = None;
                                cx.notify();
                            })),
                    ),
            );
        if daily_games.is_empty() {
            details = details.child(
                col()
                    .items_center()
                    .gap(px(theme::SPACE_LG))
                    .py(px(theme::SPACE_4XL))
                    .child(icon("package", theme::ICON_3XL).text_color(rgb(theme::muted_color())))
                    .child(heading(strings.statistics.empty_day_title))
                    .child(muted(strings.statistics.empty_day_desc))
                    .child(
                        Button::new("statistics-library")
                            .label(strings.statistics.go_to_library)
                            .rounded_full()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.command(Command::Page(PreviewPage::Library), cx);
                            })),
                    ),
            );
        }
        let total = journal.seconds(selected).max(1.);
        for (index, seconds) in daily_games {
            let game = &self.games()[index];
            let primary = self.primary_action(index);
            let mut entry = row()
                .gap(px(theme::SPACE_2XL))
                .px(px(theme::SPACE_2XL))
                .py(px(theme::SPACE_XL))
                .rounded(px(theme::RADIUS_MD))
                .bg(rgb(theme::surface_container()))
                .border_1()
                .border_color(rgba(theme::card_border()));
            entry = entry.child(match self.artwork(index) {
                Some(path) => self
                    .artwork_image(path)
                    .w(px(44.))
                    .h(px(58.))
                    .rounded(px(theme::RADIUS_SM))
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                None => div()
                    .w(px(44.))
                    .h(px(58.))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(rgba(theme::badge_bg()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("package", theme::ICON_XL))
                    .into_any_element(),
            });
            details = details.child(
                entry
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(theme::SPACE_MD))
                            .child(
                                row()
                                    .justify_between()
                                    .gap(px(theme::SPACE_LG))
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(game.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::BodyMedium)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::energy_cyan()))
                                            .child(duration(seconds)),
                                    ),
                            )
                            .child(
                                Progress::new(("statistics-progress", index))
                                    .value((seconds / total * 100.) as f32)
                                    .small()
                                    .color(rgb(theme::energy_cyan()))
                                    .accessibility_label(
                                        crate::i18n::s()
                                            .statistics
                                            .statistics_progress_aria(&game.title),
                                    ),
                            )
                            .child(row().child(badge(
                                "package",
                                self.bottles
                                    .iter()
                                    .find(|b| b.path == game.container)
                                    .map_or(strings.statistics.bottle_unavailable, |b| {
                                        b.name.as_str()
                                    })
                                    .to_owned(),
                            ))),
                    )
                    .child(
                        Button::new(("statistics-resume", index))
                            .label(if self.demo || primary.label == strings.runtime.launch {
                                strings.library.resume_play
                            } else {
                                primary.label
                            })
                            .rounded_full()
                            .small()
                            .primary()
                            .disabled(!self.demo && !primary.enabled)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.command(Command::Runtime(index), cx);
                            })),
                    ),
            );
        }

        // Bottom Right: Top 5 Most Played Games Leaderboard
        let mut leaderboard = panel().child(
            col()
                .gap(px(theme::SPACE_XS))
                .child(
                    row()
                        .gap(px(theme::SPACE_MD))
                        .child(icon("trophy", theme::ICON_MD).text_color(rgb(theme::accent_fg())))
                        .child(heading(strings.statistics.most_played)),
                )
                .child(muted(strings.statistics.most_played_sub)),
        );
        if wide_bottom {
            leaderboard = leaderboard.w(px(380.)).flex_shrink_0();
        } else {
            leaderboard = leaderboard.w_full();
        }
        if ranked_games.is_empty() {
            leaderboard = leaderboard.child(
                col()
                    .items_center()
                    .gap(px(theme::SPACE_MD))
                    .py(px(theme::SPACE_4XL))
                    .child(icon("hourglass", theme::ICON_2XL).text_color(rgb(theme::muted_color())))
                    .child(muted(strings.statistics.most_played_empty)),
            );
        } else {
            let max_total = ranked_games[0].1.max(1) as f64;
            for (rank, &(index, total_secs)) in ranked_games.iter().enumerate() {
                let game = &self.games()[index];
                let rank_hue = match rank {
                    0 => theme::accent_fg(),
                    1 => theme::energy_cyan(),
                    2 => theme::energy_violet(),
                    _ => theme::muted_color(),
                };
                let thumb = match self.artwork(index) {
                    Some(path) => self
                        .artwork_image(path)
                        .w(px(36.))
                        .h(px(48.))
                        .rounded(px(theme::RADIUS_XS))
                        .object_fit(ObjectFit::Cover)
                        .into_any_element(),
                    None => div()
                        .w(px(36.))
                        .h(px(48.))
                        .rounded(px(theme::RADIUS_XS))
                        .bg(rgba(theme::badge_bg()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("package", theme::ICON_LG))
                        .into_any_element(),
                };
                leaderboard = leaderboard.child(
                    div()
                        .id(("statistics-top-game", index))
                        .cursor_pointer()
                        .rounded(px(theme::RADIUS_MD))
                        .bg(rgb(theme::surface_container()))
                        .border_1()
                        .border_color(rgba(theme::card_border()))
                        .hover(|s| s.bg(rgb(theme::surface_container_high())))
                        .px(px(theme::SPACE_XL))
                        .py(px(theme::SPACE_LG))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.command(Command::Details(index), cx);
                        }))
                        .child(
                            row()
                                .gap(px(theme::SPACE_XL))
                                .child(
                                    div()
                                        .w(px(24.))
                                        .h(px(24.))
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .bg(rgb(rank_hue).opacity(0.16))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .typ(theme::TypeRole::LabelLarge)
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(rank_hue))
                                        .child(format!("{}", rank + 1)),
                                )
                                .child(thumb)
                                .child(
                                    col()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(theme::SPACE_SM))
                                        .child(
                                            row()
                                                .justify_between()
                                                .gap(px(theme::SPACE_MD))
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .typ(theme::TypeRole::BodyLarge)
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .child(game.title.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .typ(theme::TypeRole::LabelLarge)
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(rgb(rank_hue))
                                                        .child(duration(total_secs as f64)),
                                                ),
                                        )
                                        .child(
                                            Progress::new(("statistics-top-progress", index))
                                                .value((total_secs as f64 / max_total * 100.) as f32)
                                                .small()
                                                .color(rgb(rank_hue)),
                                        ),
                                ),
                        ),
                );
            }
        }

        let bottom_bento = if wide_bottom {
            row()
                .w_full()
                .items_start()
                .gap(px(theme::SPACE_2XL))
                .child(details)
                .child(leaderboard)
        } else {
            col().w_full().gap(px(theme::SPACE_2XL)).child(details).child(leaderboard)
        };

        self.preview_scroll(
            "statistics-scroll",
            col()
                .w_full()
                .p(px(theme::SPACE_4XL))
                .gap(px(theme::SPACE_3XL))
                .child(
                    row()
                        .justify_between()
                        .gap(px(theme::SPACE_XL))
                        .flex_wrap()
                        .child(
                            col()
                                .gap(px(theme::SPACE_XS))
                                .child(
                                    div()
                                        .typ(theme::TypeRole::DisplayMedium)
                                        .font_weight(FontWeight::BOLD)
                                        .child(strings.statistics.page_title),
                                )
                                .child(muted(strings.statistics.page_subtitle)),
                        )
                        .child(
                            Button::new("statistics-refresh")
                                .label(strings.statistics.refresh_records)
                                .icon(icon("refresh-cw", theme::ICON_SM))
                                .rounded_full()
                                .outline()
                                .disabled(!self.command_available(Command::RefreshLibrary))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.command(Command::RefreshLibrary, cx);
                                })),
                        ),
                )
                .child(summary)
                .child(middle_bento)
                .child(bottom_bento)
                .child(muted(strings.statistics.footer_note)), cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Journal, duration, top_games};
    use std::collections::BTreeMap;
    use chrono::NaiveDate;
    use crate::model::demo_data;

    #[test]
    fn journal_keeps_legacy_time_separate_and_rejects_bad_days() {
        let today = NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
        let mut game = demo_data()[0].clone();
        game.play_time = Some(7200);
        game.daily_play_time = BTreeMap::from([
            ("2026-10-30".into(), 1200.),
            ("2026-10-29".into(), 600.),
            ("2026-10-31".into(), 100.),
            ("invalid".into(), 100.),
            ("2026-10-28".into(), f64::NAN),
            ("2026-10-27".into(), -1.),
        ]);
        let journal = Journal::build(&[game.clone()], today);
        assert_eq!(journal.lifetime, 7200);
        assert_eq!(journal.days.len(), 2);
        assert_eq!(journal.seconds(today), 1200.);
        assert_eq!(journal.current_streak(today), 2);
        game.is_launcher = true;
        assert!(Journal::build(&[game], today).days.is_empty());
    }

    #[test]
    fn top_games_ranks_non_launchers_by_playtime() {
        let mut games = demo_data().to_vec();
        for g in &mut games {
            g.play_time = Some(0);
            g.daily_play_time.clear();
            g.is_launcher = false;
        }
        games[0].play_time = Some(1800);
        games[1].play_time = Some(5400);
        games[2].play_time = Some(9999);
        games[2].is_launcher = true;
        let ranked = top_games(&games, 5);
        assert_eq!(ranked, vec![(1, 5400), (0, 1800)]);
    }

    #[test]
    fn sub_minute_play_is_not_displayed_as_zero() {
        assert_eq!(duration(30.), "不足 1 分钟");
        assert_eq!(duration(0.), "0 分钟");
        assert_eq!(duration(3660.), "1 小时 1 分钟");
    }
}
