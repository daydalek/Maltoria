//! Library surface: sidebar, toolbar, three presentations, and the detail panel.

use std::time::Duration;

use gpui_kit::base::{FocusTrapElement as _, Spring, spring, transition};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::Input,
    menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
    spinner::Spinner,
};
use gpui_kit::{IntoElement, prelude::*, *};

use crate::bridge::BridgeStatus;
use crate::controls::*;
use crate::library_layout::{
    CardRect, LibraryLayout, TIMELINE_CARD_PADDING, TIMELINE_DETAIL_GAP, TIMELINE_RAIL_COMPACT,
    timeline_card_height, timeline_cover_width, timeline_list_width, timeline_rail,
};
use crate::model::{ambient, art};
use crate::runtime::{RuntimeAction, RuntimeState};
use crate::state::{PreviewPage, PreviewSheet, SidebarMode, WhiskyApp};
use crate::theme::*;
use crate::views::{
    ConnectorPaint, connector_curve, fade_rgb, mix_rgb, mix_rgba, paint_connectors,
};
use crate::theme;
use crate::controls::TypeExt;

const CHARACTER_CARD_WIDTH: f32 = 164.;
const CHARACTER_CARD_PADDING: f32 = 10.;
const CHARACTER_PORTRAIT_HEIGHT: f32 = 144.;

/// Cover size track and thumb, in points.
const COVER_SLIDER_WIDTH: f32 = 118.;
const COVER_SLIDER_THUMB: f32 = 12.;

/// Overscan multiplier relative to viewport height for virtualized library scrolling.
pub(crate) const VIRTUAL_OVERSCAN_MULTIPLIER: f32 = 1.4;
/// Minimum overscan margin (in pixels) above and below the viewport.
pub(crate) const VIRTUAL_OVERSCAN_MIN_PX: f32 = 1200.0;
/// Fraction of `overscan` scrolled before the sentinel requests a repaint.
/// At 0.42, >50% overscan margin (>700 px at 900 px viewport) remains before blank
/// edges, nearly halving scroll-driven sentinel repaints vs 0.20 with 0 blank frames.
pub(crate) const VIRTUAL_SENTINEL_TRIGGER_RATIO: f32 = 0.42;
/// Minimum scroll distance (in pixels) before the sentinel requests a repaint.
pub(crate) const VIRTUAL_SENTINEL_MIN_PX: f32 = 120.0;

#[inline]
pub(crate) fn virtual_overscan_px(viewport_h: f32) -> f32 {
    (viewport_h * VIRTUAL_OVERSCAN_MULTIPLIER).max(VIRTUAL_OVERSCAN_MIN_PX)
}

#[inline]
fn virtual_sentinel_trigger_for_ratio(overscan: f32, trigger_ratio: f32) -> f32 {
    (overscan * trigger_ratio).max(VIRTUAL_SENTINEL_MIN_PX)
}

#[inline]
pub(crate) fn virtual_sentinel_trigger_px(overscan: f32) -> f32 {
    virtual_sentinel_trigger_for_ratio(overscan, VIRTUAL_SENTINEL_TRIGGER_RATIO)
}

/// Pointer x on the cover size track, snapped to the nearest level the shelf
/// can draw flush. `bounds` is `[origin x, width]`; `levels` is narrowest
/// first, matching the track's left-to-right growth.
fn cover_slider_value(x: f32, bounds: [f32; 2], levels: &[f32]) -> f32 {
    let fraction = if bounds[1] > 0. {
        ((x - bounds[0]) / bounds[1]).clamp(0., 1.)
    } else {
        0.
    };
    match levels.len() {
        0 => 0.,
        1 => levels[0],
        count => levels[(fraction * (count - 1) as f32).round() as usize],
    }
}

/// Index of the level nearest `current` — where the control's thumb sits.
fn cover_level_index(levels: &[f32], current: f32) -> usize {
    levels
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (*a - current).abs().total_cmp(&(*b - current).abs()))
        .map(|(index, _)| index)
        .unwrap_or(0)
}

/// Cover only when at least 80% of the artwork remains visible. Both the card
/// and portrait have a one-pixel border, which is excluded from the viewport.
fn character_portrait_fit(width: i32, height: i32) -> ObjectFit {
    if width <= 0 || height <= 0 {
        return ObjectFit::Contain;
    }
    let viewport_width = CHARACTER_CARD_WIDTH - 2. * (CHARACTER_CARD_PADDING + 2.);
    let viewport_height = CHARACTER_PORTRAIT_HEIGHT - 2.;
    let relative_width = f64::from(width) * f64::from(viewport_height);
    let relative_height = f64::from(height) * f64::from(viewport_width);
    // Cross-multiply the 4/5 threshold so exactly 20% cropping is stable.
    if 5. * relative_width.min(relative_height) >= 4. * relative_width.max(relative_height) {
        ObjectFit::Cover
    } else {
        ObjectFit::Contain
    }
}

fn character_portrait_placeholder(label: &'static str) -> AnyElement {
    col()
        .size_full()
        .items_center()
        .justify_center()
        .gap(px(theme::SPACE_SM))
        .child(icon("user", theme::ICON_2XL).text_color(rgb(muted_color())))
        .child(muted(label).typ(theme::TypeRole::LabelLarge))
        .into_any_element()
}

#[derive(IntoElement)]
struct CharacterPortrait {
    path: std::path::PathBuf,
}

impl RenderOnce for CharacterPortrait {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Reuse GPUI's asynchronous image cache: no file reads or second image
        // decode on the render thread just to discover the artwork's dimensions.
        match window.use_asset::<ImgResourceLoader>(&self.path.into(), cx) {
            Some(Ok(image)) => {
                let dimensions = image.size(0);
                let fit = character_portrait_fit(dimensions.width.0, dimensions.height.0);
                div()
                    .size_full()
                    .when(matches!(fit, ObjectFit::Contain), |d| d.p(px(theme::SPACE_XS)))
                    .child(img(image).size_full().object_fit(fit))
                    .into_any_element()
            }
            Some(Err(_)) => character_portrait_placeholder(crate::i18n::s().library.avatar_failed),
            None => character_portrait_placeholder(crate::i18n::s().common.loading),
        }
    }
}

fn characters_in_display_order<'a>(
    characters: &'a [crate::bridge::dto::CharacterDto],
    images: &std::collections::BTreeMap<String, String>,
) -> Vec<&'a crate::bridge::dto::CharacterDto> {
    let mut ordered: Vec<_> = characters.iter().collect();
    ordered.sort_by_key(|character| !images.contains_key(&character.id));
    ordered
}

#[cfg(test)]
mod character_presentation_tests {
    use super::{character_portrait_fit, characters_in_display_order};
    use crate::bridge::dto::CharacterDto;
    use gpui_kit::ObjectFit;
    use std::collections::BTreeMap;

    #[test]
    fn ordinary_portraits_fill_the_fixed_viewport() {
        for (width, height) in [(400, 400), (450, 500), (500, 450)] {
            assert!(matches!(character_portrait_fit(width, height), ObjectFit::Cover));
        }
    }

    #[test]
    fn full_body_and_extremely_tall_artwork_remains_complete() {
        for (width, height) in [(400, 650), (300, 1200), (1, 10000)] {
            assert!(matches!(character_portrait_fit(width, height), ObjectFit::Contain));
        }
    }

    #[test]
    fn wide_artwork_remains_complete() {
        for (width, height) in [(800, 400), (10000, 1)] {
            assert!(matches!(character_portrait_fit(width, height), ObjectFit::Contain));
        }
    }

    #[test]
    fn crop_limit_applies_in_both_directions() {
        // The drawable viewport is 140 × 142. These retain exactly 80%.
        for (width, height) in [(112, 142), (175, 142)] {
            assert!(matches!(character_portrait_fit(width, height), ObjectFit::Cover));
        }
        for (width, height) in [(111, 142), (176, 142)] {
            assert!(matches!(character_portrait_fit(width, height), ObjectFit::Contain));
        }
    }

    #[test]
    fn missing_dimensions_never_trigger_cropping() {
        for (width, height) in [(0, 0), (0, 400), (400, 0), (-1, 400), (400, -1)] {
            assert!(matches!(character_portrait_fit(width, height), ObjectFit::Contain));
        }
    }

    #[test]
    fn cached_portraits_come_first_and_each_group_keeps_its_order() {
        let characters: Vec<CharacterDto> = ["missing", "first", "failed", "second"]
            .into_iter()
            .map(|id| CharacterDto {
                id: id.into(),
                image_url: Some("https://example.com/portrait.png".into()),
                ..Default::default()
            })
            .collect();
        let images = BTreeMap::from([
            ("first".into(), "/cache/first.png".into()),
            ("second".into(), "/cache/second.png".into()),
        ]);
        let ordered = characters_in_display_order(&characters, &images);
        assert_eq!(ordered.iter().map(|character| character.id.as_str()).collect::<Vec<_>>(),
            ["first", "second", "missing", "failed"]);
    }
}

/// Single dominant hue per navigation domain (Google Design iconography guide:
/// distinct tool hues improve recognition speed over monochrome lists).
fn sidebar_symbol_color(symbol: &str) -> u32 {
    match symbol {
        "rows-3" => energy_cyan(),
        "store" => energy_violet(),
        "tag" | "tag-x" => energy_coral(),
        _ => accent_fg(),
    }
}

/// One Material 3 Navigation Drawer pill row. Active items receive a full-pill
/// tonal indicator; each domain keeps a single dominant hue on its icon.
fn sidebar_row(
    id: impl Into<ElementId>,
    label: &str,
    symbol: &str,
    count: usize,
    selected: bool,
) -> Stateful<Div> {
    nav_row(
        id,
        label.to_owned(),
        symbol,
        sidebar_symbol_color(symbol),
        Some(count),
        selected,
    )
}

/// One Material 3 Navigation Rail pill indicator, mirroring a `sidebar_row` icon.
fn sidebar_icon(id: impl Into<ElementId>, symbol: &str, selected: bool) -> Stateful<Div> {
    let icon_color = sidebar_symbol_color(symbol);
    row()
        .id(id)
        .w(px(44.))
        .h(px(32.))
        .justify_center()
        .rounded(px(theme::RADIUS_MD))
        .bg(if selected {
            rgba(hover())
        } else {
            rgba(0x00000000)
        })
        .border_1()
        .border_color(if selected {
            rgba(card_border())
        } else {
            rgba(0x00000000)
        })
        .cursor_pointer()
        .hover(|s| s.bg(rgba(hover())))
        .child(icon(symbol, theme::ICON_LG).text_color(rgb(icon_color)))
}

impl WhiskyApp {
    /// Existing artwork only; the demo keeps its bundled sample covers.
    pub(crate) fn artwork(&self, index: usize) -> Option<std::path::PathBuf> {
        if self.demo {
            Some(art(index))
        } else {
            self.game(index).and_then(|game| game.art.clone())
        }
    }

    /// The blurred backdrop is derived from the same artwork.
    pub(crate) fn ambient_art(&self, index: usize) -> Option<std::path::PathBuf> {
        if self.demo {
            Some(ambient(index))
        } else {
            self.artwork(index)
        }
    }

    /// The library body plus the shared loading/error surfaces.
    pub(crate) fn library_page(
        &self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(error) = self.visible_load_error() {
            return self.library_error_surface(error, cx);
        }
        if self.games().is_empty() && self.loading {
            return col()
                .size_full()
                .items_center()
                .justify_center()
                .p(px(theme::SPACE_5XL))
                .gap(px(theme::SPACE_XL))
                .child(Spinner::new().with_size(px(20.)))
                .child(muted(crate::i18n::s().library.loading_library))
                .into_any_element();
        }
        let content = match self.mode {
            1 => self.timeline(width, window, cx),
            2 => self.classic(width, window, cx),
            3 => self.immersive(width, window, cx),
            crate::preferences::STAGGERED_MODE => self.staggered(width, window, cx),
            _ => self.shelf(width, window, cx),
        };
        const FILTER_BAR_HEIGHT: f32 = 44.;
        let target_frac = self.filter_bar_target_fraction();
        let dragging_pull = self.tag_bar_mode == crate::ui_state::TagBarMode::PullDown
            && !self.pull_reveal.is_open()
            && self.pull_reveal.pull_fraction() > 0.0;
        let drawer_spring = Spring::new(Duration::from_millis(if dragging_pull { 60 } else { 260 }))
            .with_damping(0.88)
            .with_epsilon(0.002)
            .with_travel(self.motion_enabled(cx));
        let reveal_frac = spring(
            ElementId::from("library-filter-drawer-reveal"),
            target_frac,
            drawer_spring,
            window,
            cx,
        )
        .clamp(0.0, 1.0);
        let hint_opacity = transition(
            ElementId::from("library-pull-hint-opacity"),
            if self.tag_bar_hint_peeking { 1_f32 } else { 0.0 },
            self.timing(NOTICE_MS, cx),
            window,
            cx,
        );

        let view = cx.entity().downgrade();
        let pull_observer = canvas(
            move |bounds, window, _| {
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                (bounds, hitbox.id)
            },
            move |_, (bounds, hitbox): (Bounds<Pixels>, HitboxId), window, _| {
                window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture
                        || !bounds.contains(&event.position)
                        || !hitbox.should_handle_scroll(window)
                    {
                        return;
                    }
                    let delta = event.delta.pixel_delta(window.line_height());
                    if delta.x.abs() > delta.y.abs() {
                        return;
                    }
                    let pull_phase = match event.touch_phase {
                        TouchPhase::Started => crate::library_view::PullWheelPhase::Started,
                        TouchPhase::Ended | TouchPhase::Cancelled => {
                            crate::library_view::PullWheelPhase::Ended
                        }
                        TouchPhase::Moved => crate::library_view::PullWheelPhase::Moved,
                    };
                    let consumed = view
                        .update(cx, |this, cx| {
                            if this.mode == 1 && this.timeline_selection.is_some() {
                                let detail_bounds = this.timeline_detail_scroll.bounds();
                                if detail_bounds.size.height > px(0.)
                                    && detail_bounds.contains(&event.position)
                                {
                                    return false;
                                }
                            }
                            this.handle_library_pull_wheel(f32::from(delta.y), pull_phase, cx)
                        })
                        .unwrap_or(false);
                    if consumed {
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .inset_0();

        col()
            .relative()
            .size_full()
            .child(pull_observer)
            .when(reveal_frac > 0.004, |d| {
                d.child(
                    div()
                        .id("library-filter-drawer-clip")
                        .w_full()
                        .h(px(FILTER_BAR_HEIGHT * reveal_frac))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .justify_end()
                        .when(self.tag_bar_hint_peeking, |clip| {
                            clip.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_tag_bar_hint(true, cx);
                            }))
                        })
                        .child(self.library_filter_drawer(cx)),
                )
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(content)
                    .when(hint_opacity > 0.01, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(8.))
                                .left_0()
                                .right_0()
                                .flex()
                                .justify_center()
                                .opacity(hint_opacity)
                                .child(
                                    row()
                                        .id("library-pull-hint-pill")
                                        .occlude()
                                        .items_center()
                                        .gap(px(theme::SPACE_MD))
                                        .px(px(theme::SPACE_XL))
                                        .py(px(theme::SPACE_SM))
                                        .rounded_full()
                                        .bg(rgb(crate::theme::surface()))
                                        .border_1()
                                        .border_color(rgba(accent_subtle_border()))
                                        .shadow_md()
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.dismiss_tag_bar_hint(true, cx);
                                        }))
                                        .child(
                                            icon("chevrons-down", theme::ICON_SM)
                                                .text_color(rgb(accent_fg())),
                                        )
                                        .child(
                                            div()
                                                .typ(theme::TypeRole::BodyMedium)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(text()))
                                                .child(crate::i18n::s().library.pull_down_hint),
                                        )
                                        .child(
                                            div()
                                                .px(px(theme::SPACE_MD))
                                                .py(px(theme::SPACE_XXS))
                                                .rounded_full()
                                                .bg(rgba(accent_subtle_bg()))
                                                .typ(theme::TypeRole::LabelLarge)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(accent_fg()))
                                                .child(crate::i18n::s().library.expand_now),
                                        )
                                        .child(
                                            div()
                                                .id("library-pull-hint-close")
                                                .size(px(18.))
                                                .rounded_full()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .hover(|s| s.bg(rgba(hover())))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.dismiss_tag_bar_hint(false, cx);
                                                    cx.stop_propagation();
                                                }))
                                                .child(
                                                    icon("x", theme::ICON_XS)
                                                        .text_color(rgb(muted_color())),
                                                ),
                                        ),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(crate) fn library_empty_surface(&self, cx: &mut Context<Self>) -> AnyElement {
        let strings = crate::i18n::s();
        let query = self.search.read(cx).value().trim().to_owned();
        let hidden = self.hidden_count();
        let no_bottles = !self.demo && self.bottles.is_empty();
        let empty_scope = !self.demo && !no_bottles && self.scope_entry_count() == 0;

        let (symbol, title, detail) = if no_bottles {
            (
                "package",
                strings.library.no_bottles_title,
                strings.library.no_bottles_desc.to_owned(),
            )
        } else if empty_scope {
            (
                "folder-search",
                if self.selected_bottle.is_some() {
                    strings.library.bottle_empty_title
                } else {
                    strings.library.library_empty_title
                },
                strings.library.library_empty_desc.to_owned(),
            )
        } else if !query.is_empty() {
            (
                "search-x",
                strings.library.search_empty_title,
                crate::i18n::s().library.empty_search_detail(&query),
            )
        } else if self.tag_filter.is_active() || self.studio_filter.is_active() {
            if self.studio_filter.is_active() && self.tag_filter.is_active() {
                (
                    "building-2",
                    strings.library.filter_combo_empty_title,
                    crate::i18n::s().library.empty_studio_and_tag_detail(&self.studio_filter.display_label(), &self.tag_filter.display_label()),
                )
            } else if self.studio_filter.is_active() {
                (
                    "building-2",
                    strings.library.filter_studio_empty_title,
                    crate::i18n::s().library.empty_studio_detail(&self.studio_filter.display_label()),
                )
            } else {
                (
                    "tag",
                    strings.library.filter_tag_empty_title,
                    crate::i18n::s().library.empty_tag_detail(&self.tag_filter.display_label()),
                )
            }
        } else if hidden > 0 && !self.show_hidden() {
            (
                "search-x",
                strings.library.all_hidden_title,
                crate::i18n::s().library.empty_hidden_detail(hidden),
            )
        } else {
            (
                "search-x",
                self.empty_library_message(),
                strings.library.filter_empty_desc.to_owned(),
            )
        };

        let mut actions = row().flex_wrap().justify_center().gap(px(theme::SPACE_LG)).mt(px(theme::SPACE_XS));
        if no_bottles {
            actions = actions
                .child(
                    Button::new("empty-create-bottle")
                        .label(strings.library.create_bottle_btn)
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_preview_sheet(crate::state::PreviewSheet::CreateBottle, cx);
                        })),
                )
                .when(!self.demo, |d| {
                    d.child(
                        Button::new("empty-import-bottle")
                            .label(strings.library.import_bottles_btn)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.begin_import_scan(None, cx);
                            })),
                    )
                });
        } else if empty_scope {
            actions = actions
                .child(
                    Button::new("empty-scan-folders")
                        .label(strings.library.manage_scan_folders_btn)
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_preview_sheet(crate::state::PreviewSheet::Scan, cx);
                        })),
                )
                .when(self.selected_bottle.is_some(), |d| {
                    d.child(
                        Button::new("empty-add-program")
                            .label(strings.library.add_program_btn)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.command(crate::views::Command::AddProgram, cx);
                            })),
                    )
                });
        } else {
            if !query.is_empty() {
                actions = actions.child(
                    Button::new("empty-clear-search")
                        .label(strings.library.clear_search)
                        .primary()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.search.update(cx, |state, cx| state.clean(window, cx));
                            cx.notify();
                        })),
                );
            }
            if self.studio_filter.is_active() {
                actions = actions.child(
                    Button::new("empty-clear-studio-filter")
                        .label(strings.library.clear_studio_filter)
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clear_studio_filter(cx);
                        })),
                );
            }
            if self.tag_filter.is_active() {
                actions = actions.child(
                    Button::new("empty-clear-tag-filter")
                        .label(strings.library.clear_tag_filter)
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clear_tag_filter(cx);
                        })),
                );
            }
            if hidden > 0 && !self.show_hidden() {
                actions = actions.child(
                    Button::new("empty-show-hidden")
                        .label(crate::i18n::s().library.show_hidden_short(hidden))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.command(crate::views::Command::Toggle("show-hidden"), cx);
                        })),
                );
            }
        }

        col()
            .w_full()
            .min_h(px(360.))
            .items_center()
            .justify_center()
            .p(px(theme::SPACE_5XL))
            .child(
                col()
                    .max_w(px(440.))
                    .items_center()
                    .gap(px(theme::SPACE_XL))
                    .p(px(theme::SPACE_4XL))
                    .rounded(px(RADIUS_LG))
                    .bg(rgb(surface_container_low()))
                    .border_1()
                    .border_color(rgba(card_border()))
                    .child(
                        div()
                            .size(px(52.))
                            .rounded(px(RADIUS_MD))
                            .bg(rgba(accent_subtle_bg()))
                            .border_1()
                            .border_color(rgba(accent_subtle_border()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(symbol, theme::ICON_2XL).text_color(rgb(accent_fg()))),
                    )
                    .child(
                        div()
                            .typ(theme::TypeRole::HeadlineMedium)
                            .font_weight(FontWeight::BOLD)
                            .text_center()
                            .child(title),
                    )
                    .child(
                        muted(detail)
                            .text_center()
                            .line_height(relative(1.55)),
                    )
                    .child(actions),
            )
            .into_any_element()
    }

    pub(crate) fn library_error_surface(&self, reason: &str, cx: &mut Context<Self>) -> AnyElement {
        col()
            .size_full()
            .items_center()
            .justify_center()
            .p(px(theme::SPACE_5XL))
            .child(
                col()
                    .w(px(420.))
                    .gap(px(theme::SPACE_2XL))
                    .p(px(theme::SPACE_4XL))
                    .rounded(px(RADIUS_LG))
                    .bg(rgb(crate::theme::surface()))
                    .border_1()
                    .border_color(rgba(surface_border()))
                    .child(
                        row()
                            .gap(px(theme::SPACE_MD))
                            .child(icon("triangle-alert", theme::ICON_LG).text_color(rgb(danger_fg())))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(crate::i18n::s().library.load_error_title)),
                    )
                    .child(
                        muted(reason)
                            .line_height(relative(1.5))
                            .line_clamp(4),
                    )
                    .child(
                        row().justify_end().child(
                            Button::new("library-retry")
                                .label(crate::i18n::s().common.retry)
                                .primary()
                                .on_click(cx.listener(|this, _, _, cx| this.retry_library(cx))),
                        ),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.sidebar == SidebarMode::Icons {
            self.sidebar_rail(window, cx)
        } else {
            // `Hidden` keeps the expanded rows: they slide out under the clip.
            self.sidebar_expanded(window, cx)
        }
    }

    /// Right-click on a sidebar affordance picks the presentation directly;
    /// the buttons keep their one-click behaviour.
    fn sidebar_mode_menu(
        &self,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let view = cx.entity().downgrade();
        let current = self.sidebar;
        move |mut menu, _, _| {
            let lib = &crate::i18n::s().library;
            for (label, mode) in [
                (lib.sidebar_expand, SidebarMode::Expanded),
                (lib.sidebar_icons_only, SidebarMode::Icons),
                (lib.sidebar_hide, SidebarMode::Hidden),
            ] {
                let view = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .checked(current == mode)
                        .on_click(move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.set_sidebar(mode, cx);
                            });
                        }),
                );
            }
            menu
        }
    }

    /// The rail's container picker: one submenu per bottle — its first item
    /// selects the container, the rest are the expanded row's bottle actions.
    fn container_menu(
        &self,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let view = cx.entity().downgrade();
        let selected = self.selected_bottle;
        let bottles: Vec<_> = self
            .bottles
            .iter()
            .enumerate()
            .map(|(index, bottle)| {
                (index, bottle.name.clone(), self.bottle_menu_entries(index, cx))
            })
            .collect();
        move |mut menu, window, cx| {
            menu = menu.scrollable(true);
            let lib = &crate::i18n::s().library;
            if bottles.is_empty() {
                menu = menu.item(PopupMenuItem::new(lib.no_bottles_menu).disabled(true));
            }
            for (index, name, items) in &bottles {
                let (index, name, items) = (*index, name.clone(), items.clone());
                let view = view.clone();
                let show_label = lib.sidebar_show_sub;
                menu = menu.submenu(name, window, cx, move |mut sub, _, _| {
                    let view = view.clone();
                    sub = sub
                        .item(
                            PopupMenuItem::new(show_label)
                                .checked(selected == Some(index))
                                .on_click(move |_, _, cx| {
                                    let _ = view.update(cx, |this, cx| {
                                        this.select_bottle(Some(index), cx);
                                    });
                                }),
                        )
                        .separator();
                    for item in &items {
                        sub = sub.item(item.build());
                    }
                    sub
                });
            }
            menu
        }
    }

    /// The collapsed rail: every expanded entry mapped to its icon, with the
    /// name and count carried by the row's tooltip.
    fn sidebar_rail(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let lib = &crate::i18n::s().library;
        let games = self.games();
        let mut entries = col().items_center().gap(px(theme::SPACE_XXS)).px(px(theme::SPACE_LG));
        entries = entries.child(
            track_key_focus(
                sidebar_icon("sidebar-expand", "panel-left-open", false)
                    .tooltip(text_tip(lib.rail_expand_tip))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_sidebar(SidebarMode::Expanded, cx);
                    })),
                "sidebar-rail-expand",
                1,
                ACCENT,
                window,
                cx,
            )
            .context_menu(self.sidebar_mode_menu(cx)),
        );
        entries = entries.child(
            sidebar_icon(
                "library",
                "layout-grid",
                !self.inline_settings_active()
                    && self.preview.page == PreviewPage::Library
                    && self.selected_bottle.is_none(),
            )
            .tooltip(text_tip(format!(
                "{} · {}",
                lib.title,
                games.iter().filter(|game| !game.is_launcher).count()
            )))
            .on_click(cx.listener(|this, _, _, cx| this.select_bottle(None, cx)))
            .key_focus("sidebar-rail-library")
            .tab_index(1),
        );
        entries = entries.child(
            sidebar_icon(
                "statistics",
                "rows-3",
                !self.inline_settings_active() && self.preview.page == PreviewPage::Statistics,
            )
            .tooltip(text_tip(format!(
                "{} · {}",
                lib.statistics,
                games
                    .iter()
                    .filter(|game| !game.is_launcher && game.play_time.unwrap_or(0) > 0)
                    .count()
            )))
            .on_click(cx.listener(|this, _, _, cx| {
                this.navigate(PreviewPage::Statistics, cx);
            }))
            .key_focus("sidebar-rail-statistics")
            .tab_index(1),
        );
        if !self.demo {
        entries = entries.child(
            sidebar_icon("global-saves", "archive", false)
                .tooltip(text_tip(crate::i18n::s().global_saves.title))
                .on_click(cx.listener(|this, _, _, cx| this.open_preview_sheet(PreviewSheet::GlobalSaves, cx)))
                .key_focus("sidebar-rail-global-saves").tab_index(1),
        );
        }
        entries = entries.child(
            sidebar_icon(
                "launchers",
                "store",
                !self.inline_settings_active() && self.preview.page == PreviewPage::Launchers,
            )
            .tooltip(text_tip(format!(
                "{} · {}",
                lib.launchers,
                games.iter().filter(|game| game.is_launcher).count()
            )))
            .on_click(cx.listener(|this, _, _, cx| {
                this.navigate(PreviewPage::Launchers, cx);
            }))
            .key_focus("sidebar-rail-launchers")
            .tab_index(1),
        );
        // The expanded "Bottles" caption becomes a hairline at rail width.
        entries = entries.child(div().h(px(1.)).w(px(24.)).my(px(theme::SPACE_SM)).bg(rgba(divider())));
        // One container affordance: left-click reopens the active bottle,
        // right-click lists every container so one pick selects it.
        let container_tip = match self.selected_bottle.and_then(|index| self.bottles.get(index)) {
            Some(bottle) => crate::i18n::s().library.rail_bottle_tooltip(&bottle.name),
            None => lib.rail_bottles_tip.to_owned(),
        };
        entries = entries.child(
            track_key_focus(
                sidebar_icon(
                    "containers",
                    "package",
                    !self.inline_settings_active() && self.selected_bottle.is_some(),
                )
                .tooltip(text_tip(container_tip))
                .on_click(cx.listener(|this, _, _, cx| {
                    let target = this
                        .selected_bottle
                        .or_else(|| (!this.bottles.is_empty()).then_some(0));
                    if target.is_some() {
                        this.select_bottle(target, cx);
                    }
                })),
                "sidebar-rail-containers",
                1,
                ACCENT,
                window,
                cx,
            )
            .context_menu(self.container_menu(cx)),
        );
        let rail_tags_cached = self.cached_tag_counts(self.show_hidden());
        let rail_tags = &rail_tags_cached.0;
        if !rail_tags.is_empty() || self.tag_filter.is_active() {
            let tag_tip = if self.tag_filter.is_active() {
                crate::i18n::s().library.rail_tag_active_tooltip(&self.tag_filter.display_label())
            } else {
                crate::i18n::s().library.rail_tag_count_tooltip(rail_tags.len())
            };
            entries = entries.child(
                sidebar_icon("tags", "tag", self.tag_filter.is_active())
                    .tooltip(text_tip(tag_tip))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.tag_filter.is_active() {
                            this.clear_tag_filter(cx);
                        } else {
                            this.open_manage_tags_sheet(cx);
                        }
                    }))
                    .context_menu(self.tag_filter_menu(cx)),
            );
        }
        let (grad_start, grad_end) = sidebar_gradient();
        col()
            .id("sidebar-rail")
            .size_full()
            .items_center()
            .bg(gradient(grad_start, grad_end))
            .border_r_1()
            .border_color(rgba(divider()))
            // The full-width toolbar covers the traffic lights, so the rail's
            // entries start directly under it instead of below an empty band.
            .child(entries)
            .child(div().flex_1())
            .child(
                col()
                    .items_center()
                    .gap(px(theme::SPACE_SM))
                    .pb(px(theme::SPACE_MD))
                    .when_some(self.save_backup_indicator(true, cx), |footer, chip| footer.child(chip))
                    .when_some(self.archive_download_indicator(true, cx), |footer, chip| footer.child(chip))
                    .child(self.bridge_dot(cx))
                    .child(
                        round_button("appearance-toggle", self.appearance.icon_name())
                            .size(px(28.))
                            .tooltip(text_tip(crate::i18n::s().theme.appearance_tooltip(self.appearance.label())))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cycle_appearance(cx);
                            }))
                            .key_focus("sidebar-rail-appearance")
                            .tab_index(1),
                    )
                    .child(
                        round_button("settings", "settings-2")
                            .size(px(28.))
                            .tooltip(text_tip(crate::platform::settings_tip()))
                            .on_click(cx.listener(|this, _, _window, cx| {
                                #[cfg(not(target_os = "linux"))]
                                this.open_settings(cx);
                                #[cfg(target_os = "linux")]
                                if this.settings {
                                    this.close_settings(Some(_window), cx);
                                } else {
                                    this.open_settings(cx);
                                }
                            }))
                            .key_focus("sidebar-rail-settings")
                            .tab_index(1),
                    ),
            )
            .context_menu(self.sidebar_mode_menu(cx))
            .into_any_element()
    }

    fn sidebar_expanded(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let lib = &crate::i18n::s().library;
        let games = self.games();
        let mut entries = col().gap(px(theme::SPACE_XXS));
        entries = entries.child(
            sidebar_row(
                "library",
                lib.title,
                "layout-grid",
                games.iter().filter(|game| !game.is_launcher).count(),
                !self.inline_settings_active()
                    && self.preview.page == PreviewPage::Library
                    && self.selected_bottle.is_none(),
            )
            .on_click(cx.listener(|this, _, _, cx| this.select_bottle(None, cx)))
            .key_focus("sidebar-expanded-library")
            .tab_index(1),
        );
        entries = entries.child(
            sidebar_row(
                "statistics", lib.statistics, "rows-3",
                games.iter().filter(|game| !game.is_launcher && game.play_time.unwrap_or(0) > 0).count(),
                !self.inline_settings_active() && self.preview.page == PreviewPage::Statistics,
            ).on_click(cx.listener(|this, _, _, cx| {
                this.navigate(PreviewPage::Statistics, cx);
            }))
            .key_focus("sidebar-expanded-statistics")
            .tab_index(1),
        );
        if !self.demo {
        entries = entries.child(
            sidebar_row("global-saves", crate::i18n::s().global_saves.title, "archive",
                self.global_saves.set_count(), false)
                .on_click(cx.listener(|this, _, _, cx| this.open_preview_sheet(PreviewSheet::GlobalSaves, cx)))
                .key_focus("sidebar-expanded-global-saves").tab_index(1),
        );
        }
        entries = entries.child(
            sidebar_row(
                "launchers", lib.launchers, "store",
                games.iter().filter(|game| game.is_launcher).count(),
                !self.inline_settings_active() && self.preview.page == PreviewPage::Launchers,
            ).on_click(cx.listener(|this, _, _, cx| {
                this.navigate(PreviewPage::Launchers, cx);
            }))
            .key_focus("sidebar-expanded-launchers")
            .tab_index(1),
        );
        entries = entries.child(
            muted(lib.bottles_section)
                .typ(theme::TypeRole::LabelLarge)
                .font_weight(FontWeight::SEMIBOLD)
                .mt(px(theme::SPACE_3XL))
                .mb(px(theme::SPACE_XS))
                .px(px(theme::SPACE_2XL)),
        );
        for (index, bottle) in self.bottles.iter().enumerate() {
            let count = games
                .iter()
                .filter(|game| game.bottle == index + 1 && !game.is_launcher)
                .count();
            entries = entries.child(
                track_key_focus(
                    sidebar_row(
                        ("bottle", index),
                        &bottle.name,
                        "package",
                        count,
                        !self.inline_settings_active() && self.selected_bottle == Some(index),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_bottle(Some(index), cx);
                    })),
                    ("sidebar-expanded-bottle", index),
                    1,
                    ACCENT,
                    window,
                    cx,
                )
                .context_menu(self.bottle_menu(index, cx)),
            );
        }
        let sidebar_tags_cached = self.cached_tag_counts(self.show_hidden());
        let sidebar_tags = &sidebar_tags_cached.0;
        if !sidebar_tags.is_empty() || self.tag_filter.is_active() {
            entries = entries.child(
                row()
                    .mt(px(theme::SPACE_3XL))
                    .mb(px(theme::SPACE_XS))
                    .px(px(theme::SPACE_2XL))
                    .items_center()
                    .justify_between()
                    .child(muted(lib.tags_section).typ(theme::TypeRole::LabelLarge).font_weight(FontWeight::SEMIBOLD))
                    .when(!self.demo, |d| {
                        d.child(
                            div()
                                .id("sidebar-manage-tags")
                                .px(px(theme::SPACE_SM))
                                .py(px(theme::SPACE_XXS))
                                .rounded(px(theme::RADIUS_XS))
                                .typ(theme::TypeRole::LabelMedium)
                                .text_color(rgb(muted_color()))
                                .cursor_pointer()
                                .hover(|s| s.bg(rgba(hover())).text_color(rgb(text())))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_manage_tags_sheet(cx);
                                }))
                                .child(lib.manage),
                        )
                    }),
            );
            for (ti, (tag, count)) in sidebar_tags.iter().enumerate() {
                let count = *count;
                let active = self.tag_filter.contains(&tag);
                let tag_click = tag.clone();
                let tag_menu = tag.clone();
                entries = entries.child(
                    sidebar_row(("sidebar-tag", ti), &tag, "tag", count, active)
                        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                            this.click_tag_filter(
                                &tag_click,
                                event.modifiers().platform || event.modifiers().shift,
                                cx,
                            );
                        }))
                        .context_menu(self.tag_context_menu(tag_menu, cx)),
                );
            }
            let untagged = sidebar_tags_cached.1;
            if untagged > 0 || self.tag_filter == crate::library_view::TagFilter::Untagged {
                let active = self.tag_filter == crate::library_view::TagFilter::Untagged;
                entries = entries.child(
                    sidebar_row("sidebar-tag-untagged", lib.untagged, "tag-x", untagged, active)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let next = if active {
                                crate::library_view::TagFilter::All
                            } else {
                                crate::library_view::TagFilter::Untagged
                            };
                            this.set_tag_filter(next, cx);
                        })),
                );
            }
        }
        let (grad_start, grad_end) = sidebar_gradient();
        col()
            .size_full()
            .bg(gradient(grad_start, grad_end))
            .border_r_1()
            .border_color(rgba(divider()))
            // The collapse button lives in the sidebar header (or the
            // toolbar when collapsed), so the rows start directly under it.
            .child(self.flex_scroll(
                "sidebar-entries-scroll",
                entries.px(px(theme::SPACE_SM)).pt(px(theme::SPACE_SM)).pb(px(theme::SPACE_LG)), cx,
            ))
            .child(
                col()
                    .gap(px(theme::SPACE_XXS))
                    .px(px(theme::SPACE_MD))
                    .pb(px(theme::SPACE_MD))
                    .when_some(self.save_backup_indicator(false, cx), |footer, chip| footer.child(chip))
                    .when_some(self.archive_download_indicator(false, cx), |footer, chip| footer.child(chip))
                    .when_some(
                        (!matches!(self.bridge_status, BridgeStatus::Connected { .. }))
                            .then(|| self.bridge_pill(cx)),
                        |footer, pill| footer.child(pill),
                    )
                    .child(
                        row()
                            .px(px(theme::SPACE_XS))
                            .py(px(theme::SPACE_XS))
                            .child(
                                row()
                                    .gap(px(theme::SPACE_SM))
                                    .child(
                                        round_button(
                                            "appearance-toggle",
                                            self.appearance.icon_name(),
                                        )
                                        .size(px(28.))
                                        .tooltip(text_tip(crate::i18n::s().theme.appearance_tooltip(self.appearance.label())))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cycle_appearance(cx);
                                        }))
                                        .key_focus("sidebar-expanded-appearance")
                                        .tab_index(1),
                                    )
                                    .child(
                                        round_button("settings", "settings-2")
                                            .size(px(28.))
                                            .tooltip(text_tip(crate::platform::settings_tip()))
                                            .on_click(cx.listener(|this, _, _window, cx| {
                                                #[cfg(not(target_os = "linux"))]
                                                this.open_settings(cx);
                                                #[cfg(target_os = "linux")]
                                                if this.settings {
                                                    this.close_settings(Some(_window), cx);
                                                } else {
                                                    this.open_settings(cx);
                                                }
                                            }))
                                            .key_focus("sidebar-expanded-settings")
                                            .tab_index(1),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
    /// The bridge indicator's (dot colour, clickable-failure) pair, shared by
    /// the expanded pill and the rail's dot.
    fn bridge_status_style(&self) -> (u32, bool) {
        match &self.bridge_status {
            BridgeStatus::Connected { .. } => (SUCCESS, false),
            BridgeStatus::Failed { .. } => (DANGER, true),
            BridgeStatus::Stopped => (DANGER, false),
            BridgeStatus::Locating | BridgeStatus::Starting => (muted_color(), false),
        }
    }
    /// The rail's bridge indicator: the pill's dot alone, still opening the
    /// recovery dialog after a failure.
    fn bridge_dot(&self, cx: &mut Context<Self>) -> AnyElement {
        let (dot, failed) = self.bridge_status_style();
        div()
            .id("bridge-status")
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .when(failed, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgba(hover())))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.bridge_dialog = true;
                        cx.notify();
                    }))
            })
            .tooltip(text_tip(self.bridge_status.label()))
            .child(div().size(px(6.)).rounded_full().bg(rgb(dot)))
            .into_any_element()
    }
    fn bridge_pill(&self, cx: &mut Context<Self>) -> AnyElement {
        let (dot, failed) = self.bridge_status_style();
        row()
            .id("bridge-status")
            .px(px(theme::SPACE_LG))
            .py(px(theme::SPACE_SM))
            .gap(px(theme::SPACE_MD))
            .rounded(px(RADIUS_SM))
            .when(failed, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgba(hover())))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.bridge_dialog = true;
                        cx.notify();
                    }))
            })
            .child(div().size(px(6.)).rounded_full().bg(rgb(dot)))
            .child(
                div()
                    .typ(theme::TypeRole::LabelLarge)
                    .text_color(rgb(muted_color()))
                    .child(self.bridge_status.label()),
            )
            .into_any_element()
    }
    /// With the sidebar expanded it runs the full window height and its header
    /// carries the traffic lights and the collapse button, so the toolbar only
    /// spans the content column.
    pub(crate) fn sidebar_owns_chrome(&self) -> bool {
        matches!(self.sidebar, SidebarMode::Expanded)
    }

    /// Pages whose content opens with its own large heading drop the toolbar
    /// for a bare drag strip when the sidebar owns the window chrome.
    pub(crate) fn page_uses_toolbar(&self) -> bool {
        !self.sidebar_owns_chrome()
            || self.inline_settings_active()
            || self.inline_capture_active()
            || self.can_navigate_back()
            || !matches!(self.preview.page, PreviewPage::Statistics | PreviewPage::Launchers)
    }

    fn window_controls(&self, left_edge: bool, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let app = cx.entity().downgrade();
        crate::window_chrome::controls(left_edge, window, move |window, cx| {
            let _ = app.update(cx, |this, cx| this.request_quit(window, cx));
        })
    }

    /// Top of the expanded sidebar: native traffic lights (macOS) or
    /// left-edge window buttons (Linux), the app brand and the collapse button.
    pub(crate) fn sidebar_header(
        &self,
        fullscreen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (grad_start, _) = sidebar_gradient();
        let left_controls = self.window_controls(true, window, cx);
        // Centres the emblem and the collapse button on the rows' icon and
        // count columns.
        let inset = theme::SPACE_XL + theme::SPACE_LG;
        let lead = crate::platform::traffic_light_padding(0., inset, fullscreen);
        // Beside the traffic lights or left-edge buttons the 200px column only
        // fits the emblem; the wordmark text needs the full width.
        let brand = if left_controls.is_some() || lead > inset {
            brand_mark(20.).into_any_element()
        } else {
            brand_wordmark().into_any_element()
        };
        let bar = row()
            .id("sidebar-header")
            .h(px(crate::window_chrome::BAR_HEIGHT))
            .flex_shrink_0()
            .pl(px(lead))
            .pr(px(inset))
            .gap(px(theme::SPACE_MD))
            .bg(rgba(grad_start))
            .border_r_1()
            .border_color(rgba(divider()))
            .children(left_controls)
            .child(brand)
            .child(div().flex_1())
            .child(
                track_key_focus(
                    row()
                        .id("sidebar-hide")
                        .justify_center()
                        .size(px(28.))
                        .rounded(px(theme::RADIUS_CARD))
                        .cursor_pointer()
                        .text_color(rgb(muted_color()))
                        .hover(|s| s.bg(rgba(hover())).text_color(rgb(theme::text())))
                        .child(icon("panel-left", theme::ICON_MD))
                        .tooltip(text_tip(crate::i18n::s().library.collapse_sidebar_tip))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let style = this.sidebar_collapsed_style;
                            this.set_sidebar(style, cx);
                        })),
                    "sidebar-hide",
                    0,
                    ACCENT,
                    window,
                    cx,
                )
                .context_menu(self.sidebar_mode_menu(cx)),
            );
        crate::window_chrome::drag_region(bar, "sidebar-header-drag", window, cx).into_any_element()
    }

    /// The toolbar's stand-in on pages that title themselves: a transparent
    /// strip that still moves the window and holds the right-edge buttons.
    pub(crate) fn chrome_strip(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let controls = self.window_controls(false, window, cx);
        let height = if controls.is_some() { 44. } else { theme::SPACE_XL };
        let strip = row()
            .id("chrome-strip")
            .h(px(height))
            .flex_shrink_0()
            .justify_end()
            .px(px(theme::SPACE_3XL))
            .children(controls);
        crate::window_chrome::drag_region(strip, "chrome-strip-drag", window, cx).into_any_element()
    }

    pub(crate) fn toolbar(
        &self,
        left_padding: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // Classic stays hidden in GPUI; immersive is GPUI-only. Labelled
        // segments read better than bare icons: each mode names its layout.
        let inline_settings = self.inline_settings_active();
        let inline_capture = self.inline_capture_active();
        let is_library =
            self.preview.page == PreviewPage::Library && !inline_settings && !inline_capture;
        let can_back = self.can_navigate_back();
        let back_dest = self.back_destination_label();
        let editing = is_library && self.cloud_library.editing();
        let modes = self.library_mode_menu(cx);
        let in_content = self.sidebar_owns_chrome();
        let left_controls = if in_content { None } else { self.window_controls(true, window, cx) };
        let right_controls = self.window_controls(false, window, cx);
        let bar = row()
            .id("toolbar")
            .h(px(crate::window_chrome::BAR_HEIGHT))
            .flex_shrink_0()
            .pl(px(left_padding))
            .pr(px(theme::SPACE_3XL))
            .gap(px(theme::SPACE_LG))
            .map(|bar| {
                if !in_content {
                    bar.bg(rgb(surface_container_low())).border_b_1().border_color(rgba(divider()))
                } else if is_library {
                    bar.border_b_1().border_color(rgba(divider()))
                } else {
                    bar
                }
            })
            .children(left_controls)
            .when(matches!(self.sidebar, SidebarMode::Hidden), |d| {
                d.child(
                    track_key_focus(
                        round_button("sidebar-show", "panel-left")
                            .tooltip(text_tip(crate::i18n::s().library.show_sidebar_tip))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_sidebar(SidebarMode::Expanded, cx);
                            })),
                        "sidebar-show",
                        0,
                        ACCENT,
                        window,
                        cx,
                    )
                    .context_menu(self.sidebar_mode_menu(cx)),
                )
            })
            .when(matches!(self.sidebar, SidebarMode::Expanded) && !in_content, |d| {
                d.child(
                    track_key_focus(
                        round_button("sidebar-hide", "panel-left")
                            .tooltip(text_tip(crate::i18n::s().library.collapse_sidebar_tip))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let style = this.sidebar_collapsed_style;
                                this.set_sidebar(style, cx);
                            })),
                        "sidebar-hide",
                        0,
                        ACCENT,
                        window,
                        cx,
                    )
                    .context_menu(self.sidebar_mode_menu(cx)),
                )
            })
            .when(can_back, |d| {
                d.child(
                    round_button("toolbar-back", "chevron-left")
                        .size(px(28.))
                        .rounded(px(theme::RADIUS_SM))
                        .tooltip(text_tip(crate::i18n::s().library.back_to(&back_dest, crate::platform::BACK_SHORTCUT_LABEL)))
                        .on_click(cx.listener(|this, _, _, cx| this.navigate_back(cx))),
                )
            })
            .when(inline_settings, |d| {
                let lib = &crate::i18n::s().library;
                let back_tip = if self.translation_page.active {
                    if self.translation_page.return_to_capture {
                        lib.back_to_translation
                    } else {
                        lib.back_to_settings
                    }
                } else {
                    lib.back_to_library
                };
                d.child(
                    round_button("settings-back", "chevron-left")
                        .size(px(28.))
                        .rounded(px(theme::RADIUS_SM))
                        .tooltip(text_tip(back_tip))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.translation_page.active {
                                this.close_translation_settings(window, cx);
                            } else {
                                this.close_settings(Some(window), cx);
                            }
                        })),
                )
            })
            .child(if can_back {
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(theme::SPACE_XS))
                    .items_center()
                    .child(
                        div()
                            .id("toolbar-breadcrumb-parent")
                            .px(px(theme::SPACE_SM))
                            .py(px(theme::SPACE_XXS))
                            .rounded(px(theme::RADIUS_XS))
                            .cursor_pointer()
                            .typ(theme::TypeRole::TitleMedium)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(muted_color()))
                            .hover(|s| s.bg(rgba(hover())).text_color(rgb(text())))
                            .on_click(cx.listener(|this, _, _, cx| this.navigate_back(cx)))
                            .child(back_dest),
                    )
                    .child(icon("chevron-right", theme::ICON_SM).text_color(rgb(muted_color())))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .typ(theme::TypeRole::TitleLarge)
                            .font_weight(FontWeight::BOLD)
                            .child(self.preview_title()),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .typ(theme::TypeRole::TitleLarge)
                    .font_weight(FontWeight::BOLD)
                    .child(self.preview_title())
                    .into_any_element()
            })
            .when(!editing && !inline_settings && !inline_capture, |d| {
                d.child(
                    row()
                        .id("add")
                        .size(px(32.))
                        .justify_center()
                        .rounded(px(RADIUS_SM))
                        .bg(rgba(accent_subtle_bg()))
                        .border_1()
                        .border_color(rgba(accent_subtle_border()))
                        .text_color(rgb(accent_fg()))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(accent_subtle_hover())))
                        .tooltip(text_tip(crate::i18n::s().library.create_bottle_btn))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_preview_sheet(crate::state::PreviewSheet::CreateBottle, cx)
                        }))
                        .child(icon("plus", theme::ICON_LG))
                        .key_focus("toolbar-add"),
                )
            })
            .when(is_library && !editing && !self.demo, |d| {
                d.child(round_button("toolbar-cloud-works", "cloud")
                    .tooltip(text_tip(format!("{} · {}", crate::i18n::s().cloud_archive.shelf, crate::i18n::s().migration.title)))
                    .on_click(cx.listener(|this, _, window, cx| this.open_archive_shelf(window, cx))))
            })
            .when(editing, |d| d.child(self.edit_actions(cx)))
            .when(is_library && !editing, |d| d.child(modes))
            .when(
                // The list owns both timeline layouts; the switch picks
                // single or staggered columns.
                is_library && (self.mode == 1 || self.mode == crate::preferences::STAGGERED_MODE),
                |d| d.child(self.timeline_layout_control(cx)),
            )
            .when(
                // Only the shelf has a cover size; the timeline and the classic
                // list draw fixed rows.
                is_library && !editing && self.mode == 0,
                |d| d.child(self.cover_size_control(cx)),
            )
            .when(!editing && !inline_settings && !inline_capture, |d| {
                d.child(self.options_menu(cx))
            })
            .when(is_library, |d| {
                d.child(
                    div()
                        .w(px(210.))
                        .flex_shrink_0()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .rounded_full()
                        .overflow_hidden()
                        .bg(rgb(surface_container_high()))
                        .border_1()
                        .border_color(rgba(surface_border()))
                        .child(
                            gpui_kit::component::input::Input::new(&self.search)
                                .prefix(icon("search", theme::ICON_SM).text_color(rgb(accent_fg())))
                                .cleanable(true),
                        ),
                )
            })
            .children(right_controls);
        crate::window_chrome::drag_region(bar, "toolbar-drag", window, cx)
    }

    /// 单列/双列 segmented switch for the timeline family. The staggered rail
    /// is a variant of the list rather than its own picker entry, so the
    /// switch just moves the mode slot between 1 and STAGGERED_MODE.
    fn timeline_layout_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let staggered = self.mode == crate::preferences::STAGGERED_MODE;
        let mut group = segmented_track()
            .border_1()
            .border_color(rgba(divider()));
        let lib = &crate::i18n::s().library;
        for (target, icon_name, label) in [
            (1usize, "rows-3", lib.column_single),
            (
                crate::preferences::STAGGERED_MODE,
                "git-commit-vertical",
                lib.column_double,
            ),
        ] {
            let active = (target == crate::preferences::STAGGERED_MODE) == staggered;
            group = group.child(
                segmented_item(
                    ("timeline-layout", target),
                    label,
                    active,
                    SegmentedStyle::Tonal,
                    Some(icon_name),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_mode(target, cx);
                }))
                .key_focus(("timeline-layout", target)),
            );
        }
        group.into_any_element()
    }

    /// Stepped cover size for the shelf. The thumb sits on the level the covers
    /// actually draw, so an automatic shelf still reads truthfully; dragging or
    /// double-clicking leaves that mode. Every level fills the row, so the
    /// shelf never leaves a gap at the edges.
    fn cover_size_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let automatic = self.cover_width <= f32::EPSILON;
        let levels = crate::library_layout::cover_levels(self.cover_span.get());
        let current = if automatic {
            self.cover_unit.get()
        } else {
            self.cover_width
        };
        let position = cover_level_index(&levels, current);
        let fraction = if levels.len() > 1 {
            position as f32 / (levels.len() - 1) as f32
        } else {
            0.
        };
        let thumb = fraction * COVER_SLIDER_WIDTH - COVER_SLIDER_THUMB / 2.;
        let tip: SharedString = if automatic {
            crate::i18n::s().library.cover_auto.into()
        } else {
            format!("{:.0}px", levels[position]).into()
        };
        // Hit testing needs the track's window position; prepaint is the only
        // place GPUI hands it out.
        let bounds = std::rc::Rc::new(std::cell::Cell::new([0f32; 2]));
        let measured = bounds.clone();
        let down = bounds.clone();
        let moved = bounds.clone();
        let down_levels = levels.clone();
        let moved_levels = levels.clone();
        row()
            .gap(px(theme::SPACE_SM))
            .flex_shrink_0()
            .child(
                div()
                    .id("cover-size-track")
                    .relative()
                    .w(px(COVER_SLIDER_WIDTH))
                    .h(px(COVER_SLIDER_THUMB + 6.))
                    .cursor_pointer()
                    .tooltip(move |_, cx| {
                        cx.new(|_| gpui_kit::component::tooltip::Tooltip::new(tip.clone()))
                            .into()
                    })
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                measured.set([
                                    f32::from(bounds.origin.x),
                                    f32::from(bounds.size.width),
                                ]);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(COVER_SLIDER_THUMB / 2. + 1.))
                            .h(px(4.))
                            .w_full()
                            .rounded_full()
                            .bg(rgba(slider_track_bg())),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(COVER_SLIDER_THUMB / 2. + 1.))
                            .h(px(4.))
                            .w(px(COVER_SLIDER_WIDTH * fraction))
                            .rounded_full()
                            .bg(rgba(round_btn_hover())),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(thumb.clamp(
                                0.,
                                COVER_SLIDER_WIDTH - COVER_SLIDER_THUMB,
                            )))
                            .top(px(3.))
                            .size(px(COVER_SLIDER_THUMB))
                            .rounded_full()
                            .bg(rgb(if is_dark() { 0xe5e5ea } else { 0xffffff }))
                            .border_1()
                            .border_color(rgba(card_border()))
                            .shadow_sm(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if event.click_count >= 2 {
                                this.reset_cover_width(cx);
                                return;
                            }
                            this.set_cover_width(
                                cover_slider_value(
                                    f32::from(event.position.x),
                                    down.get(),
                                    &down_levels,
                                ),
                                cx,
                            );
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                        if !event.dragging() {
                            return;
                        }
                        this.set_cover_width(
                            cover_slider_value(
                                f32::from(event.position.x),
                                moved.get(),
                                &moved_levels,
                            ),
                            cx,
                        );
                    })),
            )
            .into_any_element()
    }
    pub(crate) fn backdrop(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // Track only hovered + currently fading-out channels (typically 0-3 instead of all N games),
        // preserving identical continuous A → B → C cross-fading with O(1) per-frame cost and RAM.
        let mut layers = div().absolute().size_full().overflow_hidden().bg(rgb(bg()));
        if let Some(texture) = bg_texture() {
            layers = layers.child(
                img(texture)
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            );
        }
        if !self.flag("backdrop-fill") {
            return layers.into_any_element();
        }
        let total = self.games().len();
        let mut active = self.ambient_active.borrow_mut();
        active.retain(|&i| i < total);
        if self.hovered.is_some()
            && self.ambient_index < total
            && !active.contains(&self.ambient_index)
        {
            active.push(self.ambient_index);
        }
        if active.is_empty() {
            return layers.into_any_element();
        }
        let timing = self.timing(BACKDROP_MS, cx);
        let mut keep = Vec::with_capacity(active.len());
        for &i in active.iter() {
            let target = if self.hovered.is_some() && self.ambient_index == i {
                0.24_f32
            } else {
                0.0
            };
            let alpha = transition(
                ElementId::from(("ambient", i)),
                target,
                timing.clone(),
                window,
                cx,
            );
            if alpha > 0.001 || target > 0.0 {
                keep.push(i);
            }
            if alpha > 0.001
                && let Some(path) = self.ambient_art(i)
            {
                layers = layers.child(
                    self.artwork_image(path)
                        .blur(self.backdrop_blur)
                        .absolute()
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .opacity(alpha),
                );
            }
        }
        *active = keep;
        layers.into_any_element()
    }
    pub(crate) fn cover(
        &self,
        index: usize,
        width: f32,
        height: f32,
        title_overlay: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hovering = self.hovered == Some(index) && !self.detail_open;
        let amount = transition(
            ElementId::from(("cover-hover", index)),
            if hovering { 1_f32 } else { 0.0 },
            self.timing(HOVER_MS, cx),
            window,
            cx,
        );
        // Frame stays fixed; only artwork expands, avoiding shelf reflow.
        let iw = width * (1. + amount * 0.045);
        let ih = height * (1. + amount * 0.045);
        let artwork = self.artwork(index);
        let title = if title_overlay {
            self.game(index)
                .map(|game| game.title.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
        track_key_focus(
            div()
                .id(("cover", index))
                .relative()
                .w(px(width))
                .h(px(height))
                .flex_shrink_0()
                .rounded(px(RADIUS_MD))
                .overflow_hidden()
                .border_1()
                .border_color(rgba(if hovering {
                    energy_surface_border()
                } else {
                    surface_border()
                }))
                .when(hovering, |d| d.shadow_lg())
                .cursor_pointer()
                .on_hover(cx.listener(move |this, active, _, cx| {
                    let changed = if *active {
                        let prev = (this.hovered, this.ambient_index);
                        this.ambient_index = index;
                        this.hovered = Some(index);
                        prev != (this.hovered, this.ambient_index)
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
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_detail_from(index, window, cx)
                })),
            ("cover", index),
            0,
            ACCENT,
            window,
            cx,
        )
            .child(match artwork {
                Some(path) => self.cover_image(path, cx)
                    .absolute()
                    .left(px((width - iw) / 2.))
                    .top(px((height - ih) / 2.))
                    .w(px(iw))
                    .h(px(ih))
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(crate::views::cover_placeholder(theme::ICON_2XL))
                    .into_any_element(),
                // Same frame, same gradient language as the demo covers.
                None => crate::views::cover_placeholder(theme::ICON_2XL).into_any_element(),
            })
            .when(amount > 0.001, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(rgba(fade_rgb(0x000000, 0.28 * amount))),
                )
            })
            // Overlay title is used by the classic card; the shelf draws its
            // label below the artwork instead.
            .when(title_overlay, |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .w_full()
                        .h(px(96.))
                        .bg(gradient(0x00000000, 0x000000dc)),
                )
                .child(
                    div()
                        .absolute()
                        .bottom(px(10.))
                        .left(px(12.))
                        .right(px(12.))
                        .typ(theme::TypeRole::BodyMedium)
                        .text_color(rgb(0xf5f5f7))
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(self.preview_single_line(), |d| d.truncate())
                        .when(!self.preview_single_line(), |d| d.line_clamp(2))
                        // `libraryCenterWideCoverText`: wide covers get a
                        // centered label instead of the leading one.
                        .when(
                            self.flag("center-cover-text")
                                && self
                                    .game(index)
                                    .is_some_and(|game| game.landscape),
                            |d| d.text_center(),
                        )
                        .child(title),
                )
            })
            // Running and pending states are always visible; only the idle
            // affordance waits for hover, as it did before.
            .child(match self.runtime_state(index) {
                Some(RuntimeState::Running) => {
                    live_badge(self.runtime_badge_label(index, crate::i18n::s().runtime.running))
                    .absolute()
                    .top(px(9.))
                    .right(px(9.))
                    .into_any_element()
                }
                Some(state) if state.is_active() => {
                    phase_badge(self.runtime_badge_label(index, state.phase_label()))
                        .absolute()
                        .top(px(9.))
                        .right(px(9.))
                        .into_any_element()
                }
                _ if !self.cloud_library.editing() && self.game(index).and_then(super::cloud_archive::cloud_id).is_none() && amount > 0.001 => self.cover_play_circle(index, amount, cx),
                _ => div().into_any_element(),
            })
            .context_menu(self.game_menu(index, cx))
            .into_any_element()
    }
    /// Equal-height shelf card: a rounded cover with a fixed two-line caption
    /// (title plus studio/year) below it. The caption band is reserved whether
    /// or not the meta line has text, so every row keeps one baseline and no
    /// divider or hover lift breaks it.
    fn shelf_card(
        &self,
        index: usize,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hovering = self.hovered == Some(index) && !self.detail_open;
        let amount = transition(
            ElementId::from(("cover-hover", index)),
            if hovering { 1_f32 } else { 0. },
            self.timing(HOVER_MS, cx),
            window,
            cx,
        );
        let caption_h = crate::library_layout::SHELF_CAPTION_HEIGHT;
        let art_h = (height - caption_h).max(40.);
        let artwork = self.artwork(index);
        let title = self
            .game(index)
            .map(|game| game.title.clone())
            .unwrap_or_default();
        let subtitle = self
            .game(index)
            .map(|game| {
                if self.cloud_library.editing() {
                    let label = self.bottle_name_at(game.bottle);
                    return if super::cloud_archive::cloud_id(game).is_some() {
                        format!("{} · {}", crate::i18n::s().cloud_archive.cloud_only, label)
                    } else {
                        label.to_owned()
                    };
                }
                let mut parts: Vec<String> = Vec::new();
                if let Some(studio) = game.studio_name() {
                    parts.push(studio);
                }
                if let Some(year) = game.year() {
                    parts.push(year.to_owned());
                }
                parts.join(" · ")
            })
            .unwrap_or_default();
        let center_wide = self.flag("center-cover-text")
            && self.game(index).is_some_and(|game| game.landscape);
        // Frame stays fixed; artwork zooms inside overflow so the grid never reflows.
        let iw = width * (1. + amount * 0.045);
        let ih = art_h * (1. + amount * 0.045);
        let stage = div()
            .relative()
            .w(px(width))
            .h(px(art_h))
            .flex_shrink_0()
            .child(
                div()
                    .relative()
                    .w(px(width))
                    .h(px(art_h))
                    .rounded(px(RADIUS_CARD))
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgba(if hovering {
                        hover_strong()
                    } else {
                        surface_border()
                    }))
                    .map(|d| if hovering { d.shadow_lg() } else { d.shadow_sm() })
                    .child(match artwork {
                        Some(path) => self
                            .cover_image(path, cx)
                            .absolute()
                            .left(px((width - iw) / 2.))
                            .top(px((art_h - ih) / 2.))
                            .w(px(iw))
                            .h(px(ih))
                            .object_fit(ObjectFit::Cover)
                            .with_fallback(crate::views::cover_placeholder(theme::ICON_2XL))
                            .into_any_element(),
                        None => crate::views::cover_placeholder(theme::ICON_2XL)
                            .into_any_element(),
                    })
                    .when(amount > 0.001, |d| {
                        d.child(
                            div()
                                .absolute()
                                .inset_0()
                                .bg(rgba(fade_rgb(0x000000, 0.28 * amount))),
                        )
                    }),
            )
            .when(self.cloud_library.editing(), |d| {
                let selected = self.game(index).is_some_and(|g| self.cloud_library.selected(g));
                d.child(div().absolute().inset_0().rounded(px(RADIUS_CARD))
                    .when(selected, |d| d.border_2().border_color(rgb(ACCENT)).bg(rgba(fade_rgb(ACCENT,0.22))))
                    .child(row().absolute().top(px(8.)).right(px(8.)).size(px(22.)).justify_center().items_center()
                        .rounded_full().border_1().border_color(rgb(0xffffff))
                        .bg(if selected { rgb(ACCENT) } else { rgb(0x292931) })
                        .text_color(rgb(0xffffff)).child(if selected { "✓" } else { "" })))
            })
            .when(self.game(index).and_then(super::cloud_archive::cloud_id).is_some(), |d| {
                d.child(row().absolute().top(px(8.)).left(px(8.)).p(px(5.)).rounded(px(7.))
                    .bg(rgba(0x181820dc)).text_color(rgb(0xffffff)).child(icon("cloud",theme::ICON_SM)))
            })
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
                _ if !self.cloud_library.editing() && self.game(index).and_then(super::cloud_archive::cloud_id).is_none() && amount > 0.001 => self.cover_play_circle(index, amount, cx),
                _ => div().into_any_element(),
            });
        track_key_focus(
            col()
                .id(("cover", index))
                .relative()
                .w(px(width))
                .h(px(height))
                .flex_shrink_0()
                .cursor_pointer()
                .on_hover(cx.listener(move |this, active, _, cx| {
                    let changed = if *active {
                        let prev = (this.hovered, this.ambient_index);
                        this.ambient_index = index;
                        this.hovered = Some(index);
                        prev != (this.hovered, this.ambient_index)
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
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_detail_from(index, window, cx)
                })),
            ("cover", index),
            0,
            ACCENT,
            window,
            cx,
        )
            .child(stage)
            .child(
                col()
                    .w_full()
                    .h(px(caption_h))
                    .flex_shrink_0()
                    .pt(px(SPACE_LG))
                    .child(
                        div()
                            .w_full()
                            .h(px(20.))
                            .typ(theme::TypeRole::BodyLarge)
                            .font_weight(if hovering {
                                FontWeight::BOLD
                            } else {
                                FontWeight::SEMIBOLD
                            })
                            .text_color(rgb(text()))
                            .truncate()
                            .when(center_wide, |d| d.text_center())
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(16.))
                            .mt(px(SPACE_XXS))
                            .typ(theme::TypeRole::BodySmall)
                            .text_color(rgb(if hovering { subtext() } else { muted_color() }))
                            .truncate()
                            .when(center_wide, |d| d.text_center())
                            .child(subtitle),
                    ),
            )
            .context_menu(self.game_menu(index, cx))
            .into_any_element()
    }
    /// The hover play circle. It dispatches the runtime action when there is
    /// one and stops the click so the card does not also open the details.
    fn cover_play_circle(
        &self,
        index: usize,
        amount: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.play_circle(("cover-play", index), index, amount, cx)
    }
    /// Same circle under a caller-chosen id: the immersive page draws the
    /// same game in more than one row, so `cover-play` alone would collide.
    pub(crate) fn play_circle(
        &self,
        id: impl Into<ElementId>,
        index: usize,
        amount: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let action = if self.demo {
            None
        } else {
            self.primary_action(index).action
        };
        let mut circle = row()
            .id(id)
            .absolute()
            .top(px(10. + (1. - amount) * 5.))
            .right(px(10.))
            .justify_center()
            .size(px(36.))
            .rounded(px(RADIUS_SM))
            // Material 3 Expressive Play FAB: fades in translucent and saturates
            // to the brand accent as hover peaks.
            .bg(rgba(mix_rgba(
                play_circle_bg(),
                fade_rgb(ACCENT, 0.98),
                amount,
            )))
            .border_1()
            .border_color(rgba(mix_rgba(
                art_control_border(),
                fade_rgb(0xffffff, 0.28),
                amount,
            )))
            .text_color(rgb(mix_rgb(art_control_fg(), 0xffffff, amount)))
            .shadow_md()
            .opacity(amount)
            .child(icon("play", theme::ICON_LG));
        if let Some(action) = action {
            let view = cx.entity().downgrade();
            circle = circle
                .cursor_pointer()
                .hover(|s| s.bg(rgb(ACCENT_HOVER)).text_color(rgb(0xffffff)))
                .on_click(move |_, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.perform_runtime_action(index, Some(action), cx)
                    });
                    // The card behind this control opens the details panel.
                    cx.stop_propagation();
                });
        }
        circle.into_any_element()
    }
    pub(crate) fn animated_rect(
        &self,
        index: usize,
        target: CardRect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CardRect {
        // Identity follows the game across order/column/layout changes. Base retains
        // position AND velocity on retarget; dimensions use critical damping.
        let response = Duration::from_millis(if self.lively {
            LIVELY_SPRING_MS
        } else {
            SPRING_MS
        });
        let geometry = Spring::new(response)
            .with_epsilon(0.1)
            .with_travel(self.motion_enabled(cx));
        let travel = geometry.with_damping(if self.lively { 0.68 } else { 0.86 });
        let rect = CardRect {
            x: spring(
                ElementId::from(("library-card-x", index)),
                target.x,
                travel,
                window,
                cx,
            ),
            y: spring(
                ElementId::from(("library-card-y", index)),
                target.y,
                travel,
                window,
                cx,
            ),
            width: spring(
                ElementId::from(("library-card-w", index)),
                target.width,
                geometry,
                window,
                cx,
            )
            .max(1.),
            height: spring(
                ElementId::from(("library-card-h", index)),
                target.height,
                geometry,
                window,
                cx,
            )
            .max(1.),
        };
        #[cfg(feature = "visual-test")]
        self.motion_samples.borrow_mut().insert(index, rect);
        rect
    }
    pub(crate) fn card_slot(
        &self,
        index: usize,
        rect: CardRect,
        child: impl IntoElement,
    ) -> Stateful<Div> {
        div()
            .id(("library-slot", index))
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.width))
            .h(px(rect.height))
            .child(child)
    }
    fn studio_cluster_header(
        &self,
        cluster_pos: usize,
        cluster: &crate::library_view::StudioCluster,
        top: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key_toggle = cluster.key.clone();
        let collapsed = self.collapsed_studios.contains(&cluster.key);
        let is_filtered = if cluster.is_unknown {
            self.studio_filter == crate::library_view::StudioFilter::Unknown
        } else {
            self.studio_filter.is_studio(&cluster.label)
        };
        let label = cluster.label.clone();
        let is_unknown = cluster.is_unknown;
        let lib = &crate::i18n::s().library;
        row()
            .id(("studio-cluster-header", cluster_pos))
            .absolute()
            .top(px(top))
            .left(px(18.))
            .right(px(18.))
            .h(px(34.))
            .px(px(theme::SPACE_2XL))
            .gap(px(theme::SPACE_MD))
            .rounded_full()
            .bg(rgb(surface_container_low()))
            .border_1()
            .border_color(rgba(card_border()))
            .items_center()
            .child(
                row()
                    .id(("studio-cluster-collapse", cluster_pos))
                    .flex_1()
                    .min_w_0()
                    .gap(px(theme::SPACE_MD))
                    .items_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_studio_collapsed(&key_toggle, cx);
                    }))
                    .child(
                        icon(
                            if collapsed { "chevron-right" } else { "chevron-down" },
                            14.,
                        )
                        .text_color(rgb(muted_color())),
                    )
                    .child(icon("building-2", theme::ICON_MD).text_color(rgb(accent_fg())))
                    .child(
                        div()
                            .truncate()
                            .typ(theme::TypeRole::BodyLarge)
                            .font_weight(FontWeight::BOLD)
                            .child(cluster.label.clone()),
                    )
                    .child(
                        muted(crate::i18n::s().library.studio_count(cluster.indices.len()))
                            .typ(theme::TypeRole::LabelLarge)
                            .flex_shrink_0(),
                    ),
            )
            .child(selectable_pill(
                ("studio-cluster-filter", cluster_pos),
                if is_filtered { lib.all_studios } else { lib.only_this_studio },
                is_filtered,
                false,
                cx.listener(move |this, _, _, cx| {
                    if is_unknown {
                        this.toggle_unknown_studio_filter(cx);
                    } else {
                        this.click_studio_filter(&label, cx);
                    }
                }),
            ))
            .into_any_element()
    }

    /// Returns `(vis_top, vis_bottom, overscan)` when viewport culling should run.
    /// Uses `window.viewport_size().height` as fallback on cold-start frame 1 before scroll
    /// bounds are measured, avoiding building all N cards on startup.
    pub(crate) fn virtual_window(
        &self,
        mode: usize,
        total_cards: usize,
        window: &Window,
    ) -> Option<(f32, f32, f32)> {
        if cfg!(feature = "visual-test") || total_cards <= 24 {
            return None;
        }
        let handle = &self.library_scroll[mode];
        let measured_h = f32::from(handle.bounds().size.height);
        let viewport_h = if measured_h > 0.0 {
            measured_h
        } else {
            f32::from(window.viewport_size().height)
        };
        if viewport_h <= 0.0 {
            return None;
        }
        let scroll_y = (-f32::from(handle.offset().y)).max(0.0);
        self.rendered_scroll_y[mode].set(scroll_y);
        let overscan = virtual_overscan_px(viewport_h);
        Some(((scroll_y - overscan).max(0.0), scroll_y + viewport_h + overscan, overscan))
    }

    /// Lightweight zero-size canvas that watches `library_scroll[mode]` during paint and requests a
    /// refresh early (at 42% of overscan, leaving >50% margin) so upcoming rows enter the prefetch
    /// pipeline before fast scrolling reaches them without excessive sentinel repaints.
    pub(crate) fn virtual_scroll_sentinel(
        &self,
        mode: usize,
        overscan: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handle = self.library_scroll[mode].clone();
        let rendered_y = self.rendered_scroll_y[mode].get();
        let trigger = virtual_sentinel_trigger_px(overscan);
        let view = cx.entity().downgrade();
        canvas(
            move |_, _, cx| {
                let current_y = (-f32::from(handle.offset().y)).max(0.0);
                if (current_y - rendered_y).abs() > trigger {
                    let _ = view.update(cx, |_, cx| cx.notify());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .w_0()
        .h_0()
        .into_any_element()
    }

    pub(crate) fn shelf(&self, width: f32, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let indices = self.ordered_arc(cx);
        if indices.is_empty() {
            return self.library_viewport(0, self.library_empty_surface(cx), cx);
        }
        let virt = self.virtual_window(0, indices.len(), window);
        if self.group_by_studio {
            let clusters = self.cached_studio_clusters(cx);
            let mut y_cursor = 14_f32;
            let mut items: Vec<AnyElement> = Vec::new();
            let mut updated_cover_metrics = false;
            for (ci, cluster) in clusters.iter().enumerate() {
                let header_visible = virt.is_none_or(|(vt, vb, _)| y_cursor + 34. >= vt && y_cursor <= vb);
                if header_visible {
                    items.push(self.studio_cluster_header(ci, cluster, y_cursor, cx));
                }
                y_cursor += 34.;
                if !self.collapsed_studios.contains(&cluster.key) {
                    let layout = LibraryLayout::shelf_with_width(
                        &cluster.indices,
                        width,
                        self.cover_width,
                        |i| self.mixed && self.game(i).is_some_and(|game| game.landscape),
                    );
                    if !updated_cover_metrics {
                        self.cover_unit.set(layout.cover_width);
                        self.cover_span.set(crate::library_layout::shelf_available(width));
                        updated_cover_metrics = true;
                    }
                    let y_shift = y_cursor + 10. - crate::library_layout::SHELF_MARGIN;
                    for (index, mut target) in layout.cards {
                        target.y += y_shift;
                        if let Some((vt, vb, _)) = virt
                            && self.hovered != Some(index)
                            && (target.y + target.height < vt || target.y > vb)
                        {
                            continue;
                        }
                        let rect = self.animated_rect(index, target, window, cx);
                        items.push(
                            self.card_slot(
                                index,
                                rect,
                                self.shelf_card(index, rect.width, rect.height, window, cx),
                            )
                            .into_any_element(),
                        );
                    }
                    y_cursor += 10.
                        + (layout.height - crate::library_layout::SHELF_MARGIN * 2.).max(0.)
                        + 18.;
                } else {
                    y_cursor += 10.;
                }
            }
            if !updated_cover_metrics {
                let fallback = self.cached_shelf_layout(width, cx);
                self.cover_unit.set(fallback.cover_width);
                self.cover_span.set(crate::library_layout::shelf_available(width));
            }
            if let Some((_, _, overscan)) = virt {
                items.push(self.virtual_scroll_sentinel(0, overscan, cx));
            }
            let content = div()
                .relative()
                .w_full()
                .h(px(y_cursor.max(100.)))
                .flex_shrink_0()
                .children(items);
            return self.library_viewport(0, content, cx);
        }
        let layout = self.cached_shelf_layout(width, cx);
        // The control reads these to show the size an automatic shelf picked
        // and which flush levels the current row width offers.
        self.cover_unit.set(layout.cover_width);
        self.cover_span.set(crate::library_layout::shelf_available(width));
        let mut content = div()
            .relative()
            .w_full()
            .h(px(layout.height.max(100.)))
            .flex_shrink_0();
        for &(index, target) in &layout.cards {
            if let Some((vt, vb, _)) = virt
                && self.hovered != Some(index)
                && (target.y + target.height < vt || target.y > vb)
            {
                continue;
            }
            let rect = self.animated_rect(index, target, window, cx);
            content = content.child(self.card_slot(
                index,
                rect,
                self.shelf_card(index, rect.width, rect.height, window, cx),
            ));
        }
        if let Some((_, _, overscan)) = virt {
            content = content.child(self.virtual_scroll_sentinel(0, overscan, cx));
        }
        self.library_viewport(0, content, cx)
    }
    /// Focal primary run button (Detail panel, Gallery summary, Immersive hero):
    /// filled with the brand accent at rest so the primary CTA never reads as disabled.
    pub(crate) fn play_button(
        &self,
        id: impl Into<ElementId>,
        index: usize,
        demo_label: &'static str,
        cx: &mut Context<Self>,
    ) -> FocusableControl {
        self.play_button_toned(id, index, demo_label, 1., cx)
    }
    /// A play button whose accent fades in with `lit` (0 idle → 1 hot). The
    /// timeline family keeps a row of these calm: they stay legible glass until
    /// their own card is hovered, so the accent lands where the cursor is.
    pub(crate) fn play_button_toned(
        &self,
        id: impl Into<ElementId>,
        index: usize,
        demo_label: &'static str,
        lit: f32,
        cx: &mut Context<Self>,
    ) -> FocusableControl {
        let id = id.into();
        // The demo has no runtime; it keeps its own label and its notice.
        let (label, enabled, busy, action) = if self.demo {
            (demo_label, true, false, None)
        } else {
            let action = self.primary_action(index);
            (action.label, action.enabled, action.busy, action.action)
        };
        let mut button = row()
            .id(id.clone())
            .flex_shrink_0()
            .justify_center()
            .gap(px(theme::SPACE_SM))
            .px(px(theme::SPACE_2XL))
            .h(px(30.))
            .rounded_full()
            .typ(theme::TypeRole::BodyMedium)
            .font_weight(FontWeight::BOLD);
        if busy {
            button = button
                .bg(rgba(hover_strong()))
                .text_color(rgb(subtext()))
                .child(Spinner::new().with_size(px(12.)))
                .child(label);
        } else if enabled {
            let is_destructive = matches!(action, Some(RuntimeAction::Stop | RuntimeAction::Cancel));
            let leading = match action {
                Some(RuntimeAction::Cancel) => icon("x", theme::ICON_SM),
                Some(RuntimeAction::Stop) => icon("square", theme::ICON_SM),
                _ => icon("play", theme::ICON_SM),
            };
            let active_rgb = if is_destructive { DANGER } else { ACCENT };
            let hover_rgb = if is_destructive { 0xff736b } else { ACCENT_HOVER };
            button = button
                .bg(rgba(mix_rgba(hover_strong(), fade_rgb(active_rgb, 1.), lit)))
                .text_color(rgb(mix_rgb(subtext(), 0xffffff, lit)))
                .cursor_pointer()
                .hover(move |s| s.bg(rgb(hover_rgb)).text_color(rgb(0xffffff)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.demo {
                        this.show_notice(crate::state::demo_notice(), cx);
                    } else {
                        this.perform_runtime_action(index, action, cx);
                    }
                }))
                .child(leading.into_any_element())
                .child(label);
        } else {
            let leading = match action {
                Some(RuntimeAction::Stop) => icon("square", theme::ICON_SM),
                _ => icon("play", theme::ICON_SM),
            };
            button = button
                .bg(rgba(card_bg()))
                .border_1()
                .border_color(rgba(card_border()))
                .text_color(rgb(muted_color()))
                .opacity(0.65)
                .child(leading.into_any_element())
                .child(label);
        }
        let mut focusable = button.key_focus(id).tab_stop(enabled && !busy);
        if lit > 0.5 && enabled && !busy {
            focusable = focusable.light_ring();
        }
        focusable
    }
    /// Ordered indices for the timeline family (list and staggered). The demo
    /// keeps its hand-tuned featured order for the default sort; every other
    /// case uses the same memoised order as the other modes.
    pub(crate) fn timeline_ordered(&self, cx: &mut Context<Self>) -> Vec<usize> {
        let games = self.games();
        let mut indices = if self.demo && self.preview.sort == 0 {
            let mut indices = self.filtered(cx);
            let featured = [
                "Northwind Signal",
                "Saltlight",
                "Quiet Frequency",
                "Emberline",
            ];
            indices.sort_by_key(|&i| {
                featured
                    .iter()
                    .position(|s| games[i].title.starts_with(s))
                    .unwrap_or(10 + i)
            });
            if self.reversed {
                indices.reverse();
            }
            indices
        } else {
            self.ordered(cx)
        };
        if self.group_by_studio {
            if !(self.demo && self.preview.sort == 0) {
                let clusters = self.cached_studio_clusters(cx);
                indices = clusters
                    .iter()
                    .flat_map(|cluster| cluster.indices.iter().copied())
                    .collect();
            } else {
                indices = crate::library_view::group_indices_by_studio(games, &indices)
                    .into_iter()
                    .flat_map(|cluster| cluster.indices)
                    .collect();
            }
        }
        indices
    }
    pub(crate) fn timeline(&self, width: f32, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let games = self.games();
        let selected = self.timeline_selected_index(&self.timeline_ordered(cx));
        // The list keeps the left of the window; a selected card hands the
        // rest to its detail pane.
        let list_width = timeline_list_width(width, selected.is_some());
        let rail = timeline_rail(list_width);
        let cw = timeline_cover_width(list_width);
        let ch = timeline_card_height(list_width);
        // The rail line sits near the card edge so the date stack can use the
        // whole rail width.
        let node_x = rail - 20.;
        let layout = self.cached_timeline_layout(list_width, cx);
        let virt = self.virtual_window(1, layout.cards.len(), window);
        let mut content = div()
            .relative()
            .w_full()
            .h(px(layout.height.max(100.)))
            .flex_shrink_0();
        // Node → card links, collected while the rows build and painted by one
        // overlay canvas afterwards (the canvas has no hitboxes).
        let mut links = Vec::new();
        let mut previous_group: Option<String> = None;
        for (position, &(index, target)) in layout.cards.iter().enumerate() {
            let group = self.staggered_group_label(index, position);
            let rail_label = if position == 0 || group != previous_group {
                group.clone().unwrap_or_default()
            } else {
                String::new()
            };
            previous_group = group;
            if let Some((vt, vb, _)) = virt
                && self.hovered != Some(index)
                && selected != Some(index)
                && (target.y + target.height < vt || target.y > vb)
            {
                continue;
            }
            let rect = self.animated_rect(index, target, window, cx);
            let g = &games[index];
            // A played entry splits into a big day and a month/year line; every
            // other grouping keeps its plain label.
            let date = if self.demo || self.group_by_studio {
                None
            } else {
                crate::model::last_played_date(g.last_played)
            };
            let rail_text = if rail_label.is_empty() {
                None
            } else {
                Some(match date {
                    Some((day, month, year)) => {
                        let month = crate::i18n::fmt::statistics_month(month);
                        // The narrow rail cannot hold the combined month/year
                        // line beside its node, so it stacks the two instead.
                        let secondary = if rail > TIMELINE_RAIL_COMPACT {
                            vec![crate::i18n::s().library.timeline_month_year(month, year)]
                        } else {
                            vec![month, year.to_string()]
                        };
                        (day.to_string(), secondary)
                    }
                    None => (rail_label.clone(), Vec::new()),
                })
            };
            let mut meta_parts: Vec<String> = Vec::new();
            if self.demo {
                meta_parts.push(
                    if position == 0 {
                        crate::i18n::s().library.demo_time_even
                    } else if position == 1 {
                        crate::i18n::s().library.demo_time_odd
                    } else {
                        crate::i18n::s().library.demo_time_evening
                    }
                    .to_owned(),
                );
                meta_parts.push(self.bottle_name_at(g.bottle).to_owned());
                meta_parts.push(crate::i18n::s().library.demo_duration_8m.to_owned());
            } else {
                if g.bottle > 0 {
                    meta_parts.push(self.bottle_name_at(g.bottle).to_owned());
                }
                if let Some(label) = crate::model::format_play_time(g.play_time) {
                    meta_parts.push(label);
                }
            }
            let mut meta = row()
                .w_full()
                .min_w_0()
                .flex_nowrap()
                .items_center()
                .gap(px(theme::SPACE_MD));
            meta = meta.child(
                muted(meta_parts.join(" · "))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .typ(theme::TypeRole::LabelLarge),
            );
            if !g.tags.is_empty() {
                for (ti, tag) in g.tags.iter().take(2).enumerate() {
                    let tag_click = tag.clone();
                    meta = meta.child(
                        crate::controls::tag_badge_subtle(tag.clone())
                            .id(("timeline-tag", index * 16 + ti))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(hover())))
                            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                                this.click_tag_filter(
                                    &tag_click,
                                    event.modifiers().platform || event.modifiers().shift,
                                    cx,
                                );
                                cx.stop_propagation();
                            })),
                    );
                }
                if g.tags.len() > 2 {
                    meta = meta.child(
                        crate::controls::tag_badge_subtle(format!("+{}", g.tags.len() - 2))
                            .flex_shrink_0(),
                    );
                }
            }
            if let Some(state) = self.runtime_state(index) {
                meta = if state == RuntimeState::Running {
                    meta.child(live_badge(self.runtime_badge_label(index, crate::i18n::s().runtime.running)).flex_shrink_0())
                } else if state.is_active() {
                    meta.child(phase_badge(
                        self.runtime_badge_label(index, state.phase_label()),
                    ).flex_shrink_0())
                } else {
                    meta
                };
            }
            let hover = transition(
                ElementId::from(("timeline-hover", index)),
                if self.hovered == Some(index) {
                    1_f32
                } else {
                    0.0
                },
                self.timing(HOVER_MS, cx),
                window,
                cx,
            );
            // The selected card stays lit, so its accent eases in and out
            // instead of snapping when the pane opens or closes.
            let focus = transition(
                ElementId::from(("timeline-focus", index)),
                if selected == Some(index) { 1_f32 } else { 0.0 },
                self.timing(FOCUS_MS, cx),
                window,
                cx,
            );
            let hot = hover.max(focus);
            // A hot row grows its link from the rail node to the card edge;
            // the same curve as the staggered rail, always left→right.
            if hot > 0.005 {
                let node_y = rect.y + ch / 2.;
                links.push(connector_curve(
                    (rect.x + node_x + 4.5, node_y),
                    (rect.x + rail + 17., node_y),
                    hot,
                ));
            }
            content = content.child(
                self.card_slot(
                    index,
                    rect,
                    row()
                        .size_full()
                        .items_start()
                        .gap(px(theme::SPACE_3XL))
                        .child(
                            div()
                                .relative()
                                .w(px(rail))
                                .h(px(ch))
                                .flex_shrink_0()
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(node_x))
                                        .top(px(-12.))
                                        .bottom(px(-12.))
                                        .w(px(1.))
                                        .bg(rgba(surface_border())),
                                )
                                .when_some(rail_text, |d, (primary, secondary)| {
                                    d.child(
                                        col()
                                            .absolute()
                                            .top(px(4.))
                                            .left_0()
                                            .w(px(node_x - 14.))
                                            .items_end()
                                            .gap(px(theme::SPACE_XXS))
                                            .child(
                                                div()
                                                    .max_w_full()
                                                    .truncate()
                                                    .text_size(px(if secondary.is_empty() {
                                                        13.
                                                    } else {
                                                        22.
                                                    }))
                                                    .line_height(relative(1.1))
                                                    .font_weight(FontWeight::BOLD)
                                                    .child(primary),
                                            )
                                            .children(secondary.into_iter().map(|line| {
                                                muted(line)
                                                    .max_w_full()
                                                    .truncate()
                                                    .typ(theme::TypeRole::LabelLarge)
                                            })),
                                    )
                                })
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(node_x - 4.))
                                        .top(px(ch / 2. - 4.))
                                        .size(px(8.))
                                        .rounded_full()
                                        .bg(rgb(if position == 0 || hot > 0.5 {
                                            ACCENT
                                        } else {
                                            timeline_dot_idle()
                                        })),
                                ),
                        )
                        .child(
                            row()
                                .id(("timeline", index))
                                .flex_1()
                                .min_w_0()
                                .h(px(ch))
                                .gap(px(theme::SPACE_3XL))
                                .p(px(TIMELINE_CARD_PADDING))
                                .rounded(px(RADIUS_LG))
                                .bg(rgb(if hover > 0.1 {
                                    surface_container_high()
                                } else {
                                    surface_container_low()
                                }))
                                .border_1()
                                .border_color(rgba(if focus > 0.1 {
                                    (ACCENT << 8) | 0xd8
                                } else if hover > 0.1 {
                                    energy_surface_border()
                                } else {
                                    card_border()
                                }))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select_timeline_game(index, cx);
                                }))
                                .on_hover(cx.listener(move |this, active, _, cx| {
                                    let changed = if *active {
                                        let prev = (this.hovered, this.ambient_index);
                                        this.hovered = Some(index);
                                        this.ambient_index = index;
                                        prev != (this.hovered, this.ambient_index)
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
                                .child(
                                    div()
                                        .id(("timeline-art", index))
                                        .w(px(cw))
                                        .h(px(cw * 1.5))
                                        .flex_shrink_0()
                                        .rounded(px(RADIUS_MD))
                                        .overflow_hidden()
                                        .shadow_sm()
                                        .child(match self.artwork(index) {
                                            Some(path) => self.artwork_image(path)
                                                .size_full()
                                                .object_fit(ObjectFit::Cover)
                                                .with_fallback(crate::views::cover_placeholder(
                                                    theme::ICON_2XL,
                                                ))
                                                .into_any_element(),
                                            None => crate::views::cover_placeholder(
                                                theme::ICON_2XL,
                                            )
                                            .into_any_element(),
                                        })
                                        .context_menu(self.game_menu(index, cx)),
                                )
                                .child(
                                    track_key_focus(
                                        col()
                                            .id(("timeline-body", index))
                                            .flex_1()
                                            .min_w_0()
                                            .justify_center()
                                            .h_full()
                                            .gap(px(theme::SPACE_SM))
                                            .rounded(px(theme::RADIUS_SM)),
                                        ("timeline-body", index),
                                        0,
                                        ACCENT,
                                        window,
                                        cx,
                                    )
                                        .child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .truncate()
                                                .typ_leading(theme::TypeRole::HeadlineLarge)
                                                .font_weight(FontWeight::BOLD)
                                                .flex_shrink_0()
                                                .child(g.title.clone()),
                                        )
                                        .child(meta)
                                        .when(g.description.is_some(), |d| {
                                            d.child(
                                                div()
                                                    .w_full()
                                                    .min_w_0()
                                                    .mt(px(theme::SPACE_XS))
                                                    .typ(theme::TypeRole::BodyLarge)
                                                    .text_color(rgb(subtext()))
                                                    .line_height(relative(1.5))
                                                    .max_h(px(13. * 1.5 * 2.))
                                                    .overflow_hidden()
                                                    .line_clamp(2)
                                                    // Metadata contains paragraph breaks; a card uses one
                                                    // bounded preview, while details retain the full text.
                                                    .child(
                                                        g.description
                                                            .as_deref()
                                                            .unwrap_or_default()
                                                            .split_whitespace()
                                                            .collect::<Vec<_>>()
                                                            .join(" "),
                                                    ),
                                            )
                                        }),
                                )
                                // The row stays quiet until the cursor is on
                                // it: the actions fade in with the hover and
                                // stay while the card owns the pane.
                                .child(
                                    col()
                                        .id(("timeline-actions", index))
                                        .justify_center()
                                        .items_end()
                                        .gap(px(theme::SPACE_XL))
                                        .w(px(106.))
                                        .flex_shrink_0()
                                        .opacity(hot)
                                        // Launching or opening the menu must not
                                        // also toggle the card's pane.
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            cx.stop_propagation();
                                        }))
                                        .child(self.play_button_toned(
                                            ("timeline-play", index),
                                            index,
                                            crate::i18n::s().library.resume_play,
                                            hover,
                                            cx,
                                        ))
                                        .child(self.game_options(index, cx)),
                                ),
                        ),
                ),
            );
        }
        if layout.cards.is_empty() {
            return self.library_viewport(1, self.library_empty_surface(cx), cx);
        }
        content = content.child(
            canvas(
                move |_, _, _| links,
                move |bounds, links: Vec<ConnectorPaint>, window, _| {
                    paint_connectors(bounds.origin, &links, window)
                },
            )
            .absolute()
            .inset_0(),
        );
        if let Some((_, _, overscan)) = virt {
            content = content.child(self.virtual_scroll_sentinel(1, overscan, cx));
        }
        let list = self.library_viewport(1, content, cx);
        let Some(index) = selected else {
            return list;
        };
        row()
            .size_full()
            .min_h_0()
            .items_start()
            .gap(px(TIMELINE_DETAIL_GAP))
            .child(div().w(px(list_width)).h_full().min_h_0().child(list))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .min_h_0()
                    .child(self.bouncing_scroll(
                        ("timeline-detail", index),
                        &self.timeline_detail_scroll,
                        self.timeline_detail(index, cx),
                        cx,
                    )),
            )
            .into_any_element()
    }
    pub(crate) fn classic(&self, width: f32, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let indices = self.ordered_arc(cx);
        if indices.is_empty() {
            return self.library_viewport(2, self.library_empty_surface(cx), cx);
        }
        let virt = self.virtual_window(2, indices.len(), window);
        if self.group_by_studio {
            let clusters = self.cached_studio_clusters(cx);
            let mut y_cursor = 14_f32;
            let mut items: Vec<AnyElement> = Vec::new();
            for (ci, cluster) in clusters.iter().enumerate() {
                if virt.is_none_or(|(vt, vb, _)| y_cursor + 34. >= vt && y_cursor <= vb) {
                    items.push(self.studio_cluster_header(ci, cluster, y_cursor, cx));
                }
                y_cursor += 34.;
                if !self.collapsed_studios.contains(&cluster.key) {
                    let layout = LibraryLayout::classic(&cluster.indices, width);
                    let y_shift = y_cursor + 10. - 18.;
                    for (i, mut target) in layout.cards {
                        target.y += y_shift;
                        if let Some((vt, vb, _)) = virt
                            && self.hovered != Some(i)
                            && (target.y + target.height < vt || target.y > vb)
                        {
                            continue;
                        }
                        let rect = self.animated_rect(i, target, window, cx);
                        let hover = transition(
                            ElementId::from(("classic-hover", i)),
                            if self.hovered == Some(i) { 1_f32 } else { 0. },
                            self.timing(HOVER_MS, cx),
                            window,
                            cx,
                        );
                        let studio = self
                            .game(i)
                            .map(|game| game.studio.clone().unwrap_or_default());
                        let card = col()
                            .size_full()
                            .gap(px(theme::SPACE_LG))
                            .pb(px(theme::SPACE_2XL))
                            .rounded(px(RADIUS_MD))
                            .overflow_hidden()
                            .bg(rgb(surface_container_low()))
                            .border_1()
                            .border_color(rgba(card_border()))
                            .child(self.cover(i, rect.width, (rect.height - 55.).max(1.), true, window, cx))
                            .child(
                                row()
                                    .px(px(theme::SPACE_XL))
                                    .justify_between()
                                    .when(self.demo || studio.is_some(), |d| {
                                        d.child(
                                            muted(studio.clone().unwrap_or_default())
                                                .flex_1()
                                                .min_w_0()
                                                .truncate(),
                                        )
                                    })
                                    .child(self.play_button_toned(("classic-play", i), i, crate::i18n::s().library.play, hover, cx)),
                            );
                        items.push(self.card_slot(i, rect, card).into_any_element());
                    }
                    y_cursor += 10. + (layout.height - 36.).max(0.) + 18.;
                } else {
                    y_cursor += 10.;
                }
            }
            if let Some((_, _, overscan)) = virt {
                items.push(self.virtual_scroll_sentinel(2, overscan, cx));
            }
            let content = div()
                .relative()
                .w_full()
                .h(px(y_cursor.max(100.)))
                .flex_shrink_0()
                .children(items);
            return self.library_viewport(2, content, cx);
        }
        let layout = self.cached_classic_layout(width, cx);
        let mut content = div()
            .relative()
            .w_full()
            .h(px(layout.height.max(100.)))
            .flex_shrink_0();
        for &(i, target) in &layout.cards {
            if let Some((vt, vb, _)) = virt
                && self.hovered != Some(i)
                && (target.y + target.height < vt || target.y > vb)
            {
                continue;
            }
            let rect = self.animated_rect(i, target, window, cx);
            let hover = transition(
                ElementId::from(("classic-hover", i)),
                if self.hovered == Some(i) { 1_f32 } else { 0. },
                self.timing(HOVER_MS, cx),
                window,
                cx,
            );
            // The demo always rendered the studio line, even when it was empty.
            let studio = self
                .game(i)
                .map(|game| game.studio.clone().unwrap_or_default());
            let card = col()
                .size_full()
                .gap(px(theme::SPACE_LG))
                .pb(px(theme::SPACE_2XL))
                .rounded(px(RADIUS_MD))
                .overflow_hidden()
                .bg(rgb(surface_container_low()))
                .border_1()
                .border_color(rgba(card_border()))
                .child(self.cover(i, rect.width, (rect.height - 55.).max(1.), true, window, cx))
                .child(
                    row()
                        .px(px(theme::SPACE_XL))
                        .justify_between()
                        .when(self.demo || studio.is_some(), |d| {
                            d.child(
                                muted(studio.clone().unwrap_or_default())
                                    .flex_1()
                                    .min_w_0()
                                    .truncate(),
                            )
                        })
                        .child(self.play_button_toned(("classic-play", i), i, crate::i18n::s().library.play, hover, cx)),
                );
            content = content.child(self.card_slot(i, rect, card));
        }
        if let Some((_, _, overscan)) = virt {
            content = content.child(self.virtual_scroll_sentinel(2, overscan, cx));
        }
        self.library_viewport(2, content, cx)
    }
    /// Rating control for the detail panel: five stars with half-star steps,
    /// which maps onto the 1–10 stored value. Re-clicking the current value
    /// writes `null`, matching "unrated" in the SwiftUI menu.
    /// The five interactive stars alone, sized by `star`; callers add their
    /// own label and numeric value around it.
    pub(crate) fn rating_stars(
        &self,
        index: usize,
        star: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = self.game(index).and_then(|game| game.rating);
        let value = current.map_or(0, |rating| rating.min(10));
        let mut stars = row().gap(px(theme::SPACE_XXS));
        for slot in 0..5_u8 {
            // Points covered by this star: 0, 1 (half) or 2 (full).
            let covered = value.saturating_sub(slot * 2).min(2);
            let half = |id: usize, points: u8, left: f32| {
                div()
                    .id(("rating", index * 32 + id))
                    .absolute()
                    .left(px(left))
                    .top(px(0.))
                    .w(px(star / 2.))
                    .h(px(star))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.set_rating(index, points, cx)))
            };
            stars = stars.child(
                div()
                    .relative()
                    .w(px(star))
                    .h(px(star))
                    .child(icon("star", star).text_color(rgba(star_empty())))
                    .child(
                        div()
                            .absolute()
                            .top(px(0.))
                            .left(px(0.))
                            .h(px(star))
                            .w(px(star * f32::from(covered) / 2.))
                            .overflow_hidden()
                            .child(div().w(px(star)).h(px(star)).child(icon("star", star).text_color(rgb(ACCENT)))),
                    )
                    .child(half(usize::from(slot) * 2, slot * 2 + 1, 0.))
                    .child(half(usize::from(slot) * 2 + 1, slot * 2 + 2, star / 2.)),
            );
        }
        stars.into_any_element()
    }

    pub(crate) fn rating_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let current = self.game(index).and_then(|game| game.rating);
        row()
            .gap(px(theme::SPACE_LG))
            .items_center()
            .child(muted(crate::i18n::s().library.rating))
            .child(self.rating_stars(index, 20., cx))
            .child(
                muted(current.map_or_else(|| crate::i18n::s().library.unrated.to_owned(), |rating| format!("{rating} / 10")))
                    .typ(theme::TypeRole::BodyMedium),
            )
            .into_any_element()
    }

    fn detail_play_status_control(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(game) = self.game(index) else {
            return div().into_any_element();
        };
        let lib = &crate::i18n::s().library;
        let current = game.play_status;
        let subject_id = game.bangumi_subject_id.clone();
        let has_token = self.bangumi_token.has_token;
        let sync_info = game.bangumi_sync.clone();
        let is_syncing = self.bangumi_token.is_entry_syncing(&game.container, &game.id);
        let auth_failed = self.bangumi_token.sync_paused_due_to_auth
            || sync_info
                .as_ref()
                .and_then(|s| s.last_error_code.as_deref())
                .is_some_and(|code| {
                    matches!(
                        code,
                        "token_expired" | "scope_missing_read" | "scope_missing_write" | "scope_missing" | "email_unverified"
                    )
                });
        let label = current.map_or(lib.play_status_unset, |status| status.label());
        let symbol = current.map_or("bookmark", |status| status.icon_name());
        let view = cx.entity().downgrade();
        let menu_subject_id = subject_id.clone();
        let pill = Button::new(("detail-play-status-btn", index))
            .small()
            .ghost()
            .icon(icon(symbol, theme::ICON_SM))
            .label(label)
            .dropdown_menu(move |mut menu, _, _| {
                let lib = &crate::i18n::s().library;
                for status in crate::model::PlayStatus::ALL {
                    let v = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(status.label())
                            .checked(current == Some(status))
                            .on_click(move |_, _, cx| {
                                let _ = v.update(cx, |this, cx| {
                                    this.set_play_status(index, Some(status), cx);
                                });
                            }),
                    );
                }
                if current.is_some() {
                    let v = view.clone();
                    menu = menu.separator().item(
                        PopupMenuItem::new(lib.play_status_clear).on_click(move |_, _, cx| {
                            let _ = v.update(cx, |this, cx| {
                                this.set_play_status(index, None, cx);
                            });
                        }),
                    );
                }
                menu = menu.separator();
                if let Some(sid) = menu_subject_id.clone() {
                    if has_token {
                        let v = view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(lib.bangumi_pull_now).on_click(move |_, _, cx| {
                                let _ = v.update(cx, |this, cx| {
                                    this.pull_bangumi_status(index, cx);
                                });
                            }),
                        );
                        let v = view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(lib.bangumi_push_now)
                                .disabled(current.is_none())
                                .on_click(move |_, _, cx| {
                                    let _ = v.update(cx, |this, cx| {
                                        this.push_bangumi_status(index, cx);
                                    });
                                }),
                        );
                    } else {
                        let v = view.clone();
                        menu = menu.item(
                            PopupMenuItem::new(lib.bangumi_configure_token).on_click(
                                move |_, _, cx| {
                                    let _ = v.update(cx, |this, cx| {
                                        this.open_bangumi_settings(cx);
                                    });
                                },
                            ),
                        );
                    }
                    let url = format!("https://bgm.tv/subject/{sid}");
                    menu = menu.item(PopupMenuItem::new(lib.bangumi_open_page).on_click(
                        move |_, _, cx| {
                            cx.open_url(&url);
                        },
                    ));
                } else {
                    menu = menu.item(PopupMenuItem::new(lib.bangumi_not_bound_menu).disabled(true));
                }
                menu
            });

        let indicator: Option<AnyElement> = if subject_id.is_none() {
            None
        } else if is_syncing {
            Some(
                div()
                    .id(("detail-bgm-syncing", index))
                    .flex()
                    .items_center()
                    .tooltip(text_tip(lib.bangumi_syncing_tip))
                    .child(Spinner::new().with_size(px(14.)))
                    .into_any_element(),
            )
        } else if sync_info.as_ref().is_some_and(|s| s.conflict) {
            Some(
                div()
                    .id(("detail-bgm-conflict", index))
                    .flex()
                    .items_center()
                    .tooltip(text_tip(lib.bangumi_sync_conflict_tip))
                    .child(icon("triangle-alert", 14.).text_color(rgb(warning_fg())))
                    .into_any_element(),
            )
        } else if auth_failed && has_token {
            Some(
                div()
                    .id(("detail-bgm-auth-err", index))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .tooltip(text_tip(lib.bangumi_sync_auth_tip))
                    .on_click(cx.listener(|this, _, _, cx| this.open_bangumi_settings(cx)))
                    .child(icon("circle-alert", 14.).text_color(rgb(warning_fg())))
                    .into_any_element(),
            )
        } else if sync_info.as_ref().is_some_and(|s| s.pending_push) && has_token {
            let tip = sync_info
                .as_ref()
                .and_then(|s| s.last_error_code.as_deref())
                .map(|code| {
                    crate::bangumi_token::describe_bangumi_error(
                        code,
                        sync_info.as_ref().and_then(|s| s.last_error_message.as_deref()),
                    )
                })
                .unwrap_or_else(|| lib.bangumi_sync_pending_tip.to_owned());
            Some(
                div()
                    .id(("detail-bgm-pending", index))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .tooltip(text_tip(tip))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.push_bangumi_status(index, cx);
                    }))
                    .child(icon("cloud-upload", 14.).text_color(rgb(muted_color())))
                    .into_any_element(),
            )
        } else if current.is_some()
            && sync_info
                .as_ref()
                .is_some_and(|s| s.synced_status == current && !s.pending_push && !s.conflict)
        {
            Some(
                div()
                    .id(("detail-bgm-synced", index))
                    .flex()
                    .items_center()
                    .tooltip(text_tip(lib.bangumi_sync_synced_tip))
                    .child(icon("cloud-check", 14.).text_color(rgb(muted_color())))
                    .into_any_element(),
            )
        } else {
            None
        };

        row()
            .items_center()
            .gap(px(theme::SPACE_XS))
            .child(pill)
            .when_some(indicator, |r, ind| r.child(ind))
            .into_any_element()
    }

    fn detail_bangumi_conflict_bar(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.demo {
            return None;
        }
        let game = self.game(index)?;
        let sync = game.bangumi_sync.as_ref()?;
        if !sync.conflict {
            return None;
        }
        let lib = &crate::i18n::s().library;
        let format_side = |status: Option<crate::model::PlayStatus>, rating: Option<u8>| {
            let mut parts = vec![status.map_or(lib.play_status_unset, |s| s.label()).to_owned()];
            if self.flag("bangumi-sync-rating") && game.rating != sync.remote_rating {
                let rate_str = rating.map_or_else(|| lib.unrated.to_owned(), |r| format!("{r}/10"));
                parts.push(rate_str);
            }
            parts.join(" · ")
        };
        let local_label = format_side(game.play_status, game.rating);
        let remote_label = format_side(sync.remote_status, sync.remote_rating);
        let busy = self.bangumi_token.is_entry_syncing(&game.container, &game.id);
        Some(
            row()
                .flex_shrink_0()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(theme::SPACE_LG))
                .px(px(theme::SPACE_3XL))
                .py(px(theme::SPACE_MD))
                .rounded(px(RADIUS_MD))
                .bg(rgb(badge_bg()))
                .border_1()
                .border_color(rgba(card_border()))
                .child(
                    row()
                        .items_center()
                        .gap(px(theme::SPACE_SM))
                        .child(icon("triangle-alert", theme::ICON_SM).text_color(rgb(warning_fg())))
                        .child(
                            div()
                                .typ(theme::TypeRole::BodyMedium)
                                .text_color(rgb(warning_fg()))
                                .child(lib.bangumi_conflict_summary(&local_label, &remote_label)),
                        ),
                )
                .child(
                    row()
                        .items_center()
                        .gap(px(theme::SPACE_SM))
                        .child(
                            Button::new(("detail-bgm-keep-local", index))
                                .small()
                                .label(lib.bangumi_keep_local)
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.resolve_bangumi_conflict(index, "keep_local", cx);
                                })),
                        )
                        .child(
                            Button::new(("detail-bgm-use-remote", index))
                                .small()
                                .ghost()
                                .label(lib.bangumi_use_remote)
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.resolve_bangumi_conflict(index, "use_remote", cx);
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn detail_panel(
        &self,
        index: usize,
        progress: f32,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(g) = self.game(index) else {
            return div().into_any_element();
        };
        let cloud_work = crate::model::cloud_work_id(&g.id);
        // The hero backdrop follows the user's backdrop-fill preference.
        let backdrop = if self.flag("backdrop-fill") {
            self.ambient_art(index).or_else(|| self.artwork(index))
        } else {
            None
        };
        // The hero cover is a fixed 196 points wide.
        let artwork = self.artwork(index);
        let play_time_label = crate::model::format_play_time(g.play_time);
        let last_played_label = crate::model::format_last_played(g.last_played);
        let mut meta_items: Vec<AnyElement> = Vec::new();
        if let Some(studio_name) = g.studio_name() {
            let active = self.studio_filter.is_studio(&studio_name);
            let studio_click = studio_name.clone();
            meta_items.push(
                row()
                    .id(("detail-studio-link", index))
                    .items_center()
                    .gap(px(theme::SPACE_SM))
                    .px(px(theme::SPACE_SM))
                    .py(px(theme::SPACE_XXS))
                    .rounded_full()
                    .when(active, |el| el.bg(rgba(accent_subtle_bg())).interactive_accent())
                    .when(!active, |el| el.interactive())
                    .cursor_pointer()
                    .tooltip(text_tip(crate::i18n::s().library.click_filter_studio_tip))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.click_studio_filter(&studio_click, cx);
                        this.close_detail(window, cx);
                    }))
                    .child(icon("building-2", theme::ICON_SM).text_color(rgb(if active {
                        accent_fg()
                    } else {
                        muted_color()
                    })))
                    .child(
                        div()
                            .typ(theme::TypeRole::BodyMedium)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if active { accent_fg() } else { subtext() }))
                            .child(studio_name),
                    )
                    .into_any_element(),
            );
        }
        if let Some(release) = g.release.clone().or_else(|| g.year().map(str::to_owned)) {
            meta_items.push(
                div()
                    .typ(theme::TypeRole::BodyMedium)
                    .text_color(rgb(muted_color()))
                    .child(release)
                    .into_any_element(),
            );
        }
        if g.bottle > 0 {
            let bottle_name = self.bottle_name_at(g.bottle).to_owned();
            if !bottle_name.is_empty() {
                meta_items.push(
                    row()
                        .items_center()
                        .gap(px(theme::SPACE_XS))
                        .child(icon("package", theme::ICON_SM).text_color(rgb(muted_color())))
                        .child(
                            div()
                                .typ(theme::TypeRole::BodyMedium)
                                .text_color(rgb(muted_color()))
                                .child(bottle_name),
                        )
                        .into_any_element(),
                );
            }
        }
        if !self.demo {
            if let Some(series) = g.series.as_deref() {
                meta_items.push(
                    div()
                        .typ(theme::TypeRole::BodyMedium)
                        .text_color(rgb(muted_color()))
                        .child(series.to_owned())
                        .into_any_element(),
                );
            }
        }
        let mut meta_line = row().flex_wrap().items_center().gap(px(theme::SPACE_MD));
        for (mi, item) in meta_items.into_iter().enumerate() {
            if mi > 0 {
                meta_line = meta_line.child(
                    div()
                        .typ(theme::TypeRole::BodyMedium)
                        .text_color(rgb(muted_color()))
                        .opacity(0.45)
                        .child("·"),
                );
            }
            meta_line = meta_line.child(item);
        }
        if let Some(state) = self.runtime_state(index) {
            meta_line = if state == RuntimeState::Running {
                meta_line.child(live_badge(self.runtime_badge_label(index, crate::i18n::s().runtime.running)))
            } else if state.is_active() {
                meta_line.child(phase_badge(
                    self.runtime_badge_label(index, state.phase_label()),
                ))
            } else {
                meta_line
            };
        }
        let pw = (width - 100.).clamp(620., 920.).min(width - 36.);
        let ph = (height - 90.).clamp(480., 700.).min(height - 36.);
        let panel_bg = surface_container();
        div()
            .absolute()
            .inset_0()
            // Modal hitboxes must also block wheel events, including at scroll boundaries.
            .occlude()
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .bg(rgba(overlay()))
            .opacity(progress)
            .child(
                div()
                    .id("detail-dismiss")
                    .absolute()
                    .inset_0()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_detail(window, cx);
                    })),
            )
            .child({
                let trap_handle = window
                    .use_keyed_state("detail-modal-trap", cx, |_, cx| cx.focus_handle())
                    .read(cx)
                    .clone();
                let panel = col()
                    // Keep clicks inside the panel from reaching the dismiss layer.
                    .occlude()
                    .relative()
                    .absolute()
                    .left(px((width - pw) / 2.))
                    .top(px((height - ph) / 2. + (1. - progress) * 20.))
                    .w(px(pw))
                    .h(px(ph))
                    .rounded(px(RADIUS_XL))
                    .overflow_hidden()
                    .shadow_2xl()
                    .border_1()
                    .border_color(rgba(surface_border()))
                    .bg(rgb(panel_bg))
                    // Editorial Hero backdrop: softly blurred cover art that melts into the panel surface.
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .w_full()
                            .h(px(380.))
                            .overflow_hidden()
                            .when_some(backdrop, |d, path| {
                                d.child(
                                    self.artwork_image(path)
                                        .blur(crate::artwork::BLUR_LEVELS - 1)
                                        .size_full()
                                        .object_fit(ObjectFit::Cover)
                                        .opacity(if is_dark() { 0.5 } else { 0.42 }),
                                )
                            })
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .bg(gradient(
                                        fade_rgb(panel_bg, 0.0),
                                        fade_rgb(panel_bg, 1.0),
                                    )),
                            ),
                    )
                    .child(
                        div().relative().flex_1().min_h_0().child(
                            self.bouncing_scroll(
                                ("detail-scroll", index),
                                &self.detail_scroll,
                                col()
                                    .w_full()
                                    .flex_shrink_0()
                                    .px(px(theme::SPACE_5XL))
                                    .pt(px(theme::SPACE_5XL))
                                    .pb(px(theme::SPACE_5XL))
                                    .gap(px(theme::SPACE_4XL))
                                    .child(
                                        row()
                                            .flex_shrink_0()
                                            .items_start()
                                            .gap(px(theme::SPACE_4XL))
                                            .child(
                                                div()
                                                    .relative()
                                                    .w(px(196.))
                                                    .h(px(286.))
                                                    .flex_shrink_0()
                                                    .rounded(px(RADIUS_MD))
                                                    .overflow_hidden()
                                                    .shadow_2xl()
                                                    .border_1()
                                                    .border_color(rgba(if artwork.is_some() {
                                                        art_control_border()
                                                    } else {
                                                        card_border()
                                                    }))
                                                    .child(match artwork {
                                                        Some(path) => self.cover_image(path, cx)
                                                            .size_full()
                                                            .object_fit(ObjectFit::Cover)
                                                            .with_fallback(
                                                                crate::views::cover_placeholder(
                                                                    theme::ICON_3XL,
                                                                ),
                                                            )
                                                            .into_any_element(),
                                                        None => crate::views::cover_placeholder(
                                                            theme::ICON_3XL,
                                                        )
                                                        .into_any_element(),
                                                    })
                                                    .when(cloud_work.is_some(), |poster| poster.child(
                                                        div().absolute().top(px(8.)).right(px(8.))
                                                            .rounded_full().p(px(5.)).bg(rgba(0x161311d9))
                                                            .child(icon("cloud", theme::ICON_SM).text_color(rgb(0xffffff))),
                                                    ))
                                                    .into_any_element(),
                                            )
                                            .child(
                                                col()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .min_h(px(286.))
                                                    .justify_between()
                                                    .gap(px(theme::SPACE_4XL))
                                                    .pt(px(theme::SPACE_XS))
                                                    .pb(px(theme::SPACE_XS))
                                                    .pr(px(theme::SPACE_6XL))
                                                    // Upper block: title lockup + quiet inline metadata
                                                    .child(
                                                        col()
                                                            .gap(px(theme::SPACE_XL))
                                                            .child(
                                                                col()
                                                                    .gap(px(theme::SPACE_SM))
                                                                    .child(
                                                                        div()
                                                                            .typ(theme::TypeRole::DisplayLarge)
                                                                            .font_weight(FontWeight::BOLD)
                                                                            .line_height(relative(1.18))
                                                                            .text_color(rgb(text()))
                                                                            .child(g.title.clone()),
                                                                    )
                                                                    .when_some(
                                                                        g.original_title
                                                                            .as_deref()
                                                                            .filter(|orig| *orig != g.title)
                                                                            .map(ToOwned::to_owned),
                                                                        |d, orig| {
                                                                            d.child(
                                                                                muted(orig)
                                                                                    .typ_leading(theme::TypeRole::BodyLarge),
                                                                            )
                                                                        },
                                                                    ),
                                                            )
                                                            .child(meta_line),
                                                    )
                                                    // Lower block: primary action row + borderless secondary actions, bottom-aligned with poster
                                                    .child(
                                                        col()
                                                            .gap(px(theme::SPACE_LG))
                                                            .child(
                                                                row()
                                                                    .flex_wrap()
                                                                    .items_center()
                                                                    .gap(px(theme::SPACE_LG))
                                                                    .child(
                                                                        div().flex_shrink_0().min_w(px(140.)).child(
                                                                            if let Some(work) = cloud_work {
                                                                                self.cloud_detail_capsule(work, cx)
                                                                            } else {
                                                                                self.play_button(
                                                                                    "detail-play",
                                                                                    index,
                                                                                    crate::i18n::s().library.resume_play,
                                                                                    cx,
                                                                                )
                                                                                .when(self.detail_open, |b| b.auto_focus_key((
                                                                                    "detail-play-autofocus",
                                                                                    self.detail_open_generation,
                                                                                )))
                                                                                .when(!self.detail_open, |b| b.tab_stop(false))
                                                                                .into_any_element()
                                                                            },
                                                                        ),
                                                                    )
                                                                    .when(!self.demo && cloud_work.is_none(), |d| {
                                                                        d.child(
                                                                            row()
                                                                                .id("detail-translation")
                                                                                .h(px(30.))
                                                                                .px(px(theme::SPACE_2XL))
                                                                                .gap(px(theme::SPACE_SM))
                                                                                .rounded_full()
                                                                                .bg(rgb(surface_container_high()))
                                                                                .border_1()
                                                                                .border_color(rgba(card_border()))
                                                                                .text_color(rgb(text()))
                                                                                .typ(theme::TypeRole::BodyMedium)
                                                                                .font_weight(FontWeight::MEDIUM)
                                                                                .cursor_pointer()
                                                                                .interactive()
                                                                                .on_click(cx.listener(
                                                                                    move |this, _, _, cx| {
                                                                                        this.open_translation_for_game(index, cx);
                                                                                    },
                                                                                ))
                                                                                .child(icon("languages", theme::ICON_SM).text_color(rgb(muted_color())))
                                                                                .child(
                                                                                    strip_trailing_ellipsis(
                                                                                        crate::i18n::s().library.game_translation_capture_ellipsis,
                                                                                    )
                                                                                    .to_owned(),
                                                                                ),
                                                                        )
                                                                    }),
                                                            )
                                                            .when(!self.demo && cloud_work.is_none(), |d| {
                                                                d.child(
                                                                    row()
                                                                        .flex_wrap()
                                                                        .items_center()
                                                                        .gap(px(theme::SPACE_XS))
                                                                        .child(
                                                                            detail_action_pill(
                                                                                "detail-run-settings",
                                                                                "sliders-horizontal",
                                                                                crate::i18n::s().library.run_settings_ellipsis,
                                                                            )
                                                                            .on_click(cx.listener(
                                                                                move |this, _, _, cx| {
                                                                                    this.open_preview_sheet(
                                                                                        crate::state::PreviewSheet::RunSettings(index),
                                                                                        cx,
                                                                                    );
                                                                                },
                                                                            )),
                                                                        )
                                                                        .when(!self.demo, |row| {
                                                                            let save_key = crate::saves::GameKey {
                                                                                container: g.container.clone(),
                                                                                id: g.id.clone(),
                                                                            };
                                                                            row.child(
                                                                                detail_action_pill(
                                                                                    "detail-saves",
                                                                                    "hard-drive",
                                                                                    crate::i18n::s().saves.title,
                                                                                )
                                                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                                                    this.open_preview_sheet(crate::state::PreviewSheet::Saves(save_key.clone()), cx);
                                                                                })),
                                                                            )
                                                                        })
                                                                        .when(!self.demo && !g.is_launcher, |row| row.child(
                                                                            detail_action_pill(
                                                                                "detail-cloud-archive",
                                                                                "cloud",
                                                                                crate::i18n::s().cloud_archive.title,
                                                                            ).on_click(cx.listener(move |this, _, _, cx| {
                                                                                this.open_cloud_archive(index, cx);
                                                                            })),
                                                                        ))
                                                                        .child(
                                                                            detail_action_pill(
                                                                                "detail-game-info",
                                                                                "wand-sparkles",
                                                                                crate::i18n::s().library.game_info_cover_ellipsis,
                                                                            )
                                                                            .on_click(cx.listener(
                                                                                move |this, _, _, cx| {
                                                                                    this.open_game_info(index, cx);
                                                                                },
                                                                            )),
                                                                        )
                                                                        .child(
                                                                            detail_action_pill(
                                                                                "detail-game-config",
                                                                                "cpu",
                                                                                crate::i18n::s().library.gamedb_recommended_ellipsis,
                                                                            )
                                                                            .on_click(cx.listener(
                                                                                move |this, _, _, cx| {
                                                                                    this.open_game_info_tab(
                                                                                        index,
                                                                                        crate::metadata_editor::GameInfoTab::Organize,
                                                                                        cx,
                                                                                    );
                                                                                },
                                                                            )),
                                                                        ),
                                                                )
                                                            }),
                                                    ),
                                            ),
                                    )
                                    // Full-width Activity & Rating band bridging the Hero and Synopsis
                                    .when(!self.demo && cloud_work.is_none(), |d| {
                                        d.child(
                                            row()
                                                .flex_shrink_0()
                                                .flex_wrap()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(theme::SPACE_2XL))
                                                .px(px(theme::SPACE_3XL))
                                                .py(px(theme::SPACE_XL))
                                                .rounded(px(RADIUS_MD))
                                                .bg(rgb(surface_container_low()))
                                                .border_1()
                                                .border_color(rgba(card_border()))
                                                .child(
                                                    row()
                                                        .flex_wrap()
                                                        .items_center()
                                                        .gap(px(theme::SPACE_2XL))
                                                        .child(self.detail_play_status_control(index, cx))
                                                        .when_some(play_time_label, |r, pt| {
                                                            r.child(
                                                                row()
                                                                    .items_center()
                                                                    .gap(px(theme::SPACE_SM))
                                                                    .child(icon("clock-3", theme::ICON_SM).text_color(rgb(muted_color())))
                                                                    .child(
                                                                        div()
                                                                            .typ(theme::TypeRole::BodyMedium)
                                                                            .font_weight(FontWeight::MEDIUM)
                                                                            .text_color(rgb(subtext()))
                                                                            .child(pt),
                                                                    ),
                                                            )
                                                        })
                                                        .when_some(last_played_label, |r, lp| {
                                                            r.child(
                                                                row()
                                                                    .items_center()
                                                                    .gap(px(theme::SPACE_SM))
                                                                    .child(icon("calendar", theme::ICON_SM).text_color(rgb(muted_color())))
                                                                    .child(
                                                                        div()
                                                                            .typ(theme::TypeRole::BodyMedium)
                                                                            .text_color(rgb(muted_color()))
                                                                            .child(lp),
                                                                    ),
                                                            )
                                                        }),
                                                )
                                                .child(self.rating_row(index, cx)),
                                        )
                                        .when_some(self.detail_bangumi_conflict_bar(index, cx), |d, bar| {
                                            d.child(bar)
                                        })
                                    })
                                    .when_some(g.description.clone(), |d, description| {
                                        let cleaned = clean_synopsis_bbcode(&description);
                                        d.child(
                                            col()
                                                .flex_shrink_0()
                                                .gap(px(theme::SPACE_XL))
                                                .p(px(theme::SPACE_3XL))
                                                .rounded(px(RADIUS_MD))
                                                .bg(rgb(surface_container_low()))
                                                .border_1()
                                                .border_color(rgba(card_border()))
                                                .child(
                                                    row()
                                                        .justify_between()
                                                        .items_center()
                                                        .child(
                                                            div()
                                                                .typ(theme::TypeRole::TitleMedium)
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(rgb(text()))
                                                                .child(crate::i18n::s().library.summary),
                                                        )
                                                        .when_some(g.metadata_sources.get("summary").cloned(), |row, source| {
                                                            row.child(
                                                                div()
                                                                    .px(px(theme::SPACE_MD))
                                                                    .py(px(theme::SPACE_XXS))
                                                                    .rounded_full()
                                                                    .bg(rgba(badge_bg()))
                                                                    .typ(theme::TypeRole::LabelMedium)
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(rgb(muted_color()))
                                                                    .child(source),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .typ(theme::TypeRole::BodyLarge)
                                                        .text_color(rgb(subtext()))
                                                        .line_height(relative(1.7))
                                                        .child(cleaned),
                                                ),
                                        )
                                    })
                                    .when_some(g.notes.clone(), |d, notes| {
                                        let can_send_bgm = !self.demo
                                            && g.bangumi_subject_id.is_some()
                                            && self.bangumi_token.has_token
                                            && self.service_available("metadata.bangumiSync.pushComment");
                                        let sending_bgm = self
                                            .bangumi_token
                                            .is_entry_syncing(&g.container, &g.id);
                                        let offline = self.offline();
                                        d.child(
                                            col()
                                                .flex_shrink_0()
                                                .gap(px(theme::SPACE_LG))
                                                .p(px(theme::SPACE_3XL))
                                                .rounded(px(RADIUS_MD))
                                                .bg(rgb(surface_container_low()))
                                                .border_1()
                                                .border_color(rgba(card_border()))
                                                .child(
                                                    row()
                                                        .justify_between()
                                                        .items_center()
                                                        .gap(px(theme::SPACE_MD))
                                                        .child(
                                                            div()
                                                                .typ(theme::TypeRole::TitleMedium)
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(rgb(text()))
                                                                .child(crate::i18n::s().metadata.detail_notes_title),
                                                        )
                                                        .when(can_send_bgm, |r| {
                                                            r.child(
                                                                Button::new(("detail-notes-send-bgm", index))
                                                                    .xsmall()
                                                                    .ghost()
                                                                    .icon(icon("send", theme::ICON_XS))
                                                                    .label(crate::i18n::s().library.bangumi_send_comment)
                                                                    .disabled(sending_bgm || offline)
                                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                                        this.push_bangumi_comment(index, cx);
                                                                    })),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .typ(theme::TypeRole::BodyLarge)
                                                        .text_color(rgb(subtext()))
                                                        .line_height(relative(1.7))
                                                        .child(notes),
                                                ),
                                        )
                                    })
                                    .child(self.detail_character_cards(index, cx))
                                    .when(!self.demo && cloud_work.is_none(), |d| {
                                        d.child(self.detail_tags_section(index, window, cx))
                                    }), cx,
                            ),
                        ),
                    )
                    // Floating editorial controls in the top-right corner (no form header bar).
                    .child(
                        row()
                            .absolute()
                            .top(px(theme::SPACE_2XL))
                            .right(px(theme::SPACE_2XL))
                            .gap(px(theme::SPACE_MD))
                            .when(cloud_work.is_none(), |row| row.child(self.game_options(index, cx)))
                            .child(
                                round_button("detail-close", "x")
                                    .size(px(28.))
                                    .tooltip(text_tip(crate::i18n::s().common.close_esc))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_detail(window, cx);
                                    }))
                                    .key_focus("detail-close"),
                            ),
                    );
                if self.detail_open {
                    panel
                        .track_focus(&trap_handle)
                        .focus_trap("detail-modal", &trap_handle)
                        .into_any_element()
                } else {
                    panel.into_any_element()
                }
            })
            .into_any_element()
    }

    fn cloud_detail_capsule(&self, work: uuid::Uuid, cx: &mut Context<Self>) -> AnyElement {
        use crate::cloud_archive::queue::Phase;
        let strings = crate::i18n::s();
        let pill = row().relative().overflow_hidden().min_w(px(140.)).h(px(30.))
            .justify_center().items_center().rounded_full().gap(px(theme::SPACE_SM))
            .px(px(theme::SPACE_2XL)).typ(theme::TypeRole::BodyMedium)
            .font_weight(FontWeight::BOLD);
        let task = self.cloud_detail_progress(work);
        let binding = self.cloud_detail_bound(work);
        if (task.is_none() || task.is_some_and(|(phase, _, _)| phase == Phase::Cancelled))
            && let Some(bound) = binding
        {
            return pill.id("detail-cloud-action").bg(rgb(ACCENT)).text_color(rgb(0xffffff))
                .cursor_pointer().hover(|style| style.bg(rgb(ACCENT_HOVER)))
                .child(icon(if bound { "download" } else { "cloud" }, theme::ICON_SM))
                .child(if bound { strings.cloud_archive.download_install } else { strings.cloud_library.bind_source })
                .on_click(cx.listener(move |this, _, _, cx| this.open_cloud_detail_source(work, cx)))
                .key_focus("detail-cloud-action")
                .when(self.detail_open, |control| control.auto_focus_key(("detail-cloud-focus", self.detail_open_generation)))
                .when(!self.detail_open, |control| control.tab_stop(false))
                .into_any_element();
        }
        let progress = task.and_then(|(_, percent, _)| percent).unwrap_or_default().min(100);
        let label: SharedString = match task {
            Some((_, percent, Some(stage))) => stage.label(percent),
            Some((phase, _, _)) => crate::views::cloud_archive::download_phase_label(phase).into(),
            None => strings.common.not_installed.into(),
        };
        pill.id("detail-cloud-task").cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.open_cloud_detail_source(work, cx)))
            .bg(rgba(hover_strong())).text_color(rgb(text()))
            .child(div().absolute().left_0().top_0().bottom_0().w(relative(f32::from(progress) / 100.)).bg(rgb(ACCENT)))
            .child(div().relative().text_color(rgb(if progress >= 60 { 0xffffff } else { text() })).child(label))
            .key_focus("detail-cloud-task")
            .when(!self.detail_open, |control| control.tab_stop(false))
            .into_any_element()
    }

    fn detail_character_cards(&self, index: usize, cx: &Context<Self>) -> AnyElement {
        let Some(game) = self.game(index) else {
            return div().into_any_element();
        };
        let Some(characters) = game
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.characters.as_ref())
            .filter(|characters| !characters.is_empty())
        else {
            return div().into_any_element();
        };
        let selected_character = self
            .detail_character
            .as_deref()
            .and_then(|id| characters.iter().find(|c| c.id == id));
        col()
            .gap(px(theme::SPACE_2XL))
            .p(px(theme::SPACE_3XL))
            .rounded(px(theme::RADIUS_MD))
            .bg(rgba(card_bg()))
            .border_1()
            .border_color(rgba(card_border()))
            .child(
                row()
                    .justify_between()
                    .items_center()
                    .child(
                        row()
                            .gap(px(theme::SPACE_MD))
                            .items_center()
                            .child(icon("users", theme::ICON_LG).text_color(rgb(ACCENT)))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(crate::i18n::s().library.characters_title))
                            .child(
                                div()
                                    .px(px(theme::SPACE_MD))
                                    .py(px(theme::SPACE_XXS))
                                    .rounded_full()
                                    .bg(rgba(badge_bg()))
                                    .typ(theme::TypeRole::LabelLarge)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(muted_color()))
                                    .child(characters.len().to_string()),
                            ),
                    )
                    .child(muted(crate::i18n::s().library.click_character_tip).typ(theme::TypeRole::LabelLarge)),
            )
            .when_some(selected_character, |d, character| {
                d.child(self.character_showcase_card(
                    character,
                    characters,
                    &game.character_images,
                    false,
                    cx,
                ))
            })
            .child(self.character_cards(characters, &game.character_images, Some(index), cx))
            .into_any_element()
    }

    /// Rich character showcase card shared by the Game Detail panel and the Game Info modal.
    pub(crate) fn character_showcase_card(
        &self,
        character: &crate::bridge::dto::CharacterDto,
        characters: &[crate::bridge::dto::CharacterDto],
        images: &std::collections::BTreeMap<String, String>,
        in_game_info: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let ordered = characters_in_display_order(characters, images);
        let total = ordered.len();
        let pos = ordered
            .iter()
            .position(|c| c.id == character.id)
            .unwrap_or(0);
        let prev_id = pos.checked_sub(1).and_then(|i| ordered.get(i)).map(|c| c.id.clone());
        let next_id = ordered.get(pos + 1).map(|c| c.id.clone());

        let original_name = character
            .original_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != character.name);
        let role = character
            .role
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let voice_actor = character
            .voice_actor
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let summary = character
            .summary
            .as_deref()
            .map(clean_synopsis_bbcode)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| crate::i18n::s().library.no_character_bio.to_owned());

        let portrait = match images.get(&character.id) {
            Some(path) => self.artwork_image(std::path::PathBuf::from(path))
                .w_full()
                .h_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => col()
                .size_full()
                .items_center()
                .justify_center()
                .gap(px(theme::SPACE_MD))
                .child(icon("user", theme::ICON_3XL).text_color(rgb(muted_color())))
                .child(muted(crate::i18n::s().library.no_portrait).typ(theme::TypeRole::BodyMedium))
                .into_any_element(),
        };

        let nav_bar = row()
            .justify_between()
            .items_center()
            .pb(px(theme::SPACE_LG))
            .border_b_1()
            .border_color(rgba(divider()))
            .child(
                Button::new("character-back")
                    .ghost()
                    .small()
                    .icon(icon("chevron-left", theme::ICON_MD))
                    .label(crate::i18n::s().library.character_list_btn)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if in_game_info {
                            if let Some(page) = this.game_info.as_mut() {
                                page.selected_character = None;
                            }
                        } else {
                            this.detail_character = None;
                        }
                        cx.notify();
                    })),
            )
            .when(total > 1, |d| {
                d.child(
                    row()
                        .items_center()
                        .rounded(px(theme::RADIUS_SM))
                        .border_1()
                        .border_color(rgba(divider()))
                        .bg(rgba(card_bg()))
                        .child(
                            Button::new("character-prev")
                                .ghost()
                                .xsmall()
                                .icon(icon("chevron-left", theme::ICON_SM))
                                .tooltip(crate::i18n::s().library.previous_character)
                                .disabled(prev_id.is_none())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(id) = prev_id.clone() {
                                        if in_game_info {
                                            if let Some(page) = this.game_info.as_mut() {
                                                page.selected_character = Some(id);
                                            }
                                        } else {
                                            this.detail_character = Some(id);
                                        }
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(div().w(px(1.)).h(px(14.)).bg(rgba(divider())))
                        .child(
                            muted(format!("{} / {}", pos + 1, total))
                                .typ(theme::TypeRole::LabelLarge)
                                .font_weight(FontWeight::MEDIUM)
                                .px(px(theme::SPACE_MD)),
                        )
                        .child(div().w(px(1.)).h(px(14.)).bg(rgba(divider())))
                        .child(
                            Button::new("character-next")
                                .ghost()
                                .xsmall()
                                .icon(icon("chevron-right", theme::ICON_SM))
                                .tooltip(crate::i18n::s().library.next_character)
                                .disabled(next_id.is_none())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(id) = next_id.clone() {
                                        if in_game_info {
                                            if let Some(page) = this.game_info.as_mut() {
                                                page.selected_character = Some(id);
                                            }
                                        } else {
                                            this.detail_character = Some(id);
                                        }
                                        cx.notify();
                                    }
                                })),
                        ),
                )
            });

        col()
            .id("character-showcase")
            .gap(px(theme::SPACE_2XL))
            .p(px(theme::SPACE_3XL))
            .rounded(px(RADIUS_MD))
            .bg(rgb(surface_container_low()))
            .border_1()
            .border_color(rgba(card_border()))
            .child(nav_bar)
            .child(
                row()
                    .items_start()
                    .gap(px(theme::SPACE_4XL))
                    .child(
                        col()
                            .w(px(180.))
                            .flex_shrink_0()
                            .gap(px(theme::SPACE_LG))
                            .child(
                                div()
                                    .w(px(180.))
                                    .h(px(246.))
                                    .rounded(px(theme::RADIUS_MD))
                                    .overflow_hidden()
                                    .bg(rgba(portrait_bg()))
                                    .border_1()
                                    .border_color(rgba(surface_border()))
                                    .p(px(theme::SPACE_SM))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(portrait),
                            )
                            .when_some(voice_actor, |d, actor| {
                                d.child(
                                    row()
                                        .w_full()
                                        .gap(px(theme::SPACE_MD))
                                        .px(px(theme::SPACE_LG))
                                        .py(px(theme::SPACE_MD))
                                        .rounded(px(theme::RADIUS_SM))
                                        .bg(rgba(badge_bg()))
                                        .border_1()
                                        .border_color(rgba(card_border()))
                                        .child(icon("mic", theme::ICON_SM).text_color(rgb(ACCENT)))
                                        .child(
                                            div()
                                                .typ(theme::TypeRole::LabelLarge)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(ACCENT))
                                                .child("CV"),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .typ(theme::TypeRole::BodyMedium)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(text()))
                                                .child(actor.to_owned()),
                                        ),
                                )
                            }),
                    )
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(theme::SPACE_XL))
                            .child(
                                col()
                                    .gap(px(theme::SPACE_SM))
                                    .child(
                                        row()
                                            .flex_wrap()
                                            .gap(px(theme::SPACE_LG))
                                            .items_center()
                                            .child(
                                                div()
                                                    .typ(theme::TypeRole::DisplaySmall)
                                                    .font_weight(FontWeight::BOLD)
                                                    .line_height(relative(1.25))
                                                    .text_color(rgb(text()))
                                                    .child(character.name.clone()),
                                            )
                                            .when_some(role, |d, r| {
                                                d.child(
                                                    div()
                                                        .px(px(theme::SPACE_LG))
                                                        .py(px(theme::SPACE_XS))
                                                        .rounded_full()
                                                        .bg(rgba(accent_subtle_bg()))
                                                        .border_1()
                                                        .border_color(rgba(accent_subtle_border()))
                                                        .typ(theme::TypeRole::LabelLarge)
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(rgb(accent_fg()))
                                                        .child(r.to_owned()),
                                                )
                                            }),
                                    )
                                    .when_some(original_name, |d, orig| {
                                        d.child(muted(orig).typ(theme::TypeRole::BodyLarge))
                                    }),
                            )
                            .child(div().w_full().h(px(1.)).bg(rgba(divider())))
                            .child(
                                col()
                                    .gap(px(theme::SPACE_MD))
                                    .child(
                                        row()
                                            .gap(px(theme::SPACE_SM))
                                            .items_center()
                                            .child(
                                                div()
                                                    .w(px(3.))
                                                    .h(px(13.))
                                                    .rounded_full()
                                                    .bg(rgb(ACCENT)),
                                            )
                                            .child(
                                                div()
                                                    .typ(theme::TypeRole::BodyMedium)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(muted_color()))
                                                    .child(crate::i18n::s().library.character_bio),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::BodyLarge)
                                            .text_color(rgb(subtext()))
                                            .line_height(relative(1.75))
                                            .child(summary.to_owned()),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn character_cards(
        &self,
        characters: &[crate::bridge::dto::CharacterDto],
        images: &std::collections::BTreeMap<String, String>,
        open_game: Option<usize>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let selected_id = if open_game.is_some() {
            self.detail_character.as_deref()
        } else {
            self.game_info
                .as_ref()
                .and_then(|page| page.selected_character.as_deref())
        };
        let mut cards = row()
            .id("detail-character-cards")
            .items_start()
            .gap(px(theme::SPACE_2XL))
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .on_scroll_wheel(|event: &ScrollWheelEvent, window, cx| {
                let delta = event.delta.pixel_delta(window.line_height());
                if delta.x.abs() > delta.y.abs() {
                    cx.stop_propagation();
                }
            });
        // Match the portrait lookup below and retain provider order within each group.
        for character in characters_in_display_order(characters, images) {
            let id = character.id.clone();
            let is_selected = selected_id == Some(character.id.as_str());
            let role = character
                .role
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let original_name = character
                .original_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != character.name);
            let voice_actor = character
                .voice_actor
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let summary = character
                .summary
                .as_deref()
                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty());

            let portrait_frame = div()
                .relative()
                .w_full()
                .h(px(CHARACTER_PORTRAIT_HEIGHT))
                .flex_shrink_0()
                .rounded(px(theme::RADIUS_SM))
                .overflow_hidden()
                .bg(rgba(portrait_bg()))
                .border_1()
                .border_color(rgba(card_border()))
                .child(match images.get(&character.id) {
                    Some(path) => CharacterPortrait { path: path.into() }.into_any_element(),
                    None => character_portrait_placeholder(crate::i18n::s().library.no_avatar),
                })
                .when_some(role, |d, r| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(6.))
                            .left(px(6.))
                            .px(px(theme::SPACE_MD))
                            .py(px(theme::SPACE_XXS))
                            .rounded_full()
                            .bg(rgba(role_chip_bg()))
                            .typ(theme::TypeRole::LabelMedium)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(role_chip_text()))
                            .child(r.to_owned()),
                    )
                });

            let mut info = col().flex_1().min_h_0().w_full().gap(px(theme::SPACE_XS));
            info = info.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .typ(theme::TypeRole::BodyLarge)
                    .truncate()
                    .child(character.name.clone()),
            );
            if let Some(orig) = original_name {
                info = info.child(muted(orig).typ(theme::TypeRole::LabelLarge).truncate());
            }
            if let Some(actor) = voice_actor {
                info = info.child(
                    row()
                        .gap(px(theme::SPACE_XS))
                        .items_center()
                        .child(icon("mic", theme::ICON_XS).text_color(rgb(accent_fg())))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .typ(theme::TypeRole::LabelLarge)
                                .text_color(rgb(accent_fg()))
                                .child(actor.to_owned()),
                        ),
                );
            }
            if let Some(summary) = summary {
                info = info.child(
                    muted(summary)
                        .mt(px(theme::SPACE_XXS))
                        .typ(theme::TypeRole::LabelLarge)
                        .line_height(px(15.))
                        .overflow_hidden()
                        .line_clamp(2),
                );
            }

            let card = col()
                .id(format!("detail-character:{}", character.id))
                .w(px(CHARACTER_CARD_WIDTH))
                .h(px(272.))
                .flex_shrink_0()
                .gap(px(theme::SPACE_MD))
                .p(px(CHARACTER_CARD_PADDING))
                .overflow_hidden()
                .rounded(px(theme::RADIUS_MD))
                .border_1()
                .border_color(rgba(if is_selected {
                    if is_dark() { 0xff891baa } else { 0x00000038 }
                } else {
                    card_border()
                }))
                .bg(rgba(if is_selected { selected_bg() } else { card_bg() }))
                .cursor_pointer()
                .hover(|style| {
                    style.bg(rgba(if is_selected {
                        selected_bg()
                    } else {
                        hover_strong()
                    }))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if open_game.is_some() {
                        if this.detail_character.as_deref() == Some(id.as_str()) {
                            this.detail_character = None;
                        } else {
                            this.detail_character = Some(id.clone());
                        }
                    }
                    if let Some(page) = this.game_info.as_mut() {
                        page.selected_character = Some(id.clone());
                    }
                    cx.notify();
                }))
                .child(portrait_frame)
                .child(info);
            cards = cards.child(card);
        }
        cards.into_any_element()
    }

    fn tag_filter_menu(
        &self,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let view = cx.entity().downgrade();
        let cached_tags = self.cached_tag_counts(self.show_hidden());
        let untagged = cached_tags.1;
        let current = self.tag_filter.clone();
        move |mut menu, _, _| {
            menu = menu.scrollable(true);
            let v = view.clone();
            menu = menu.item(
                PopupMenuItem::new(crate::i18n::s().library.all_games)
                    .checked(!current.is_active())
                    .on_click(move |_, _, cx| {
                        let _ = v.update(cx, |this, cx| this.clear_tag_filter(cx));
                    }),
            );
            let tags = &cached_tags.0;
            if !tags.is_empty() {
                menu = menu.separator();
            }
            for (tag, count) in tags.iter() {
                let checked = current.contains(tag);
                let tag_click = tag.clone();
                let v = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(format!("{tag} ({count})"))
                        .checked(checked)
                        .on_click(move |_, _, cx| {
                            let _ = v.update(cx, |this, cx| {
                                this.click_tag_filter(&tag_click, false, cx);
                            });
                        }),
                );
            }
            if untagged > 0 || current == crate::library_view::TagFilter::Untagged {
                let v = view.clone();
                menu = menu.item(
                    PopupMenuItem::new(crate::i18n::s().library.untagged_count(untagged))
                        .checked(current == crate::library_view::TagFilter::Untagged)
                        .on_click(move |_, _, cx| {
                            let _ = v.update(cx, |this, cx| {
                                this.set_tag_filter(
                                    crate::library_view::TagFilter::Untagged,
                                    cx,
                                );
                            });
                        }),
                );
            }
            menu = menu.separator();
            let v = view.clone();
            menu.item(PopupMenuItem::new(crate::i18n::s().library.manage_tags).on_click(move |_, _, cx| {
                let _ = v.update(cx, |this, cx| this.open_manage_tags_sheet(cx));
            }))
        }
    }

    fn tag_context_menu(
        &self,
        tag: String,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let view = cx.entity().downgrade();
        let active = self.tag_filter.contains(&tag);
        let is_demo = self.demo;
        move |mut menu, _, _| {
            let tag_filter = tag.clone();
            let v = view.clone();
            menu = menu.item(
                PopupMenuItem::new(if active { crate::i18n::s().library.clear_tag_item } else { crate::i18n::s().library.only_this_tag })
                    .on_click(move |_, _, cx| {
                        let _ = v.update(cx, |this, cx| {
                            this.click_tag_filter(&tag_filter, false, cx);
                        });
                    }),
            );
            if !is_demo {
                menu = menu.separator();
                let tag_rename = tag.clone();
                let v = view.clone();
                menu = menu.item(PopupMenuItem::new(crate::i18n::s().library.rename_ellipsis).on_click(move |_, _, cx| {
                    let _ = v.update(cx, |this, cx| {
                        this.open_manage_tags_sheet(cx);
                        this.begin_rename_library_tag(&tag_rename, None, cx);
                    });
                }));
                let tag_delete = tag.clone();
                let v = view.clone();
                menu = menu.item(PopupMenuItem::new(crate::i18n::s().library.delete_tag).on_click(move |_, _, cx| {
                    let _ = v.update(cx, |this, cx| {
                        this.delete_library_tag(&tag_delete, cx);
                    });
                }));
            }
            menu
        }
    }

    fn library_filter_drawer(&self, cx: &Context<Self>) -> AnyElement {
        let show_hidden = self.show_hidden();
        let slot = self.bottle_slot();
        let cached_tags = self.cached_tag_counts(show_hidden);
        let (tags, untagged) = (&cached_tags.0, cached_tags.1);
        let cached_studios = self.cached_studio_counts(slot, show_hidden);
        let (studios, unknown_studios) = (&cached_studios.0, cached_studios.1);
        let has_tags = !tags.is_empty() || self.tag_filter.is_active();
        let has_studios = !studios.is_empty() || self.studio_filter.is_active();
        let active_tab = self.effective_filter_bar_tab(has_tags, has_studios);

        let mut strip = row()
            .id("library-tag-bar-scroll")
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(theme::SPACE_SM))
            .overflow_x_scroll()
            .restrict_scroll_to_axis();

        match active_tab {
            crate::ui_state::FilterBarTab::Tags => {
                strip = strip.child(tag_chip(
                    "library-tag-all",
                    crate::i18n::s().library.all_tags,
                    !self.tag_filter.is_active(),
                    None,
                    cx.listener(|this, _, _, cx| {
                        this.clear_tag_filter(cx);
                    }),
                ));
                for (ti, (tag, count)) in tags.iter().enumerate() {
                    let active = self.tag_filter.contains(&tag);
                    let tag_click = tag.clone();
                    strip = strip.child(tag_chip(
                        ("library-tag-pill", ti),
                        tag,
                        active,
                        Some(*count),
                        cx.listener(move |this, event: &ClickEvent, _, cx| {
                            this.click_tag_filter(
                                &tag_click,
                                event.modifiers().platform || event.modifiers().shift,
                                cx,
                            );
                        }),
                    ));
                }
                if untagged > 0 || self.tag_filter == crate::library_view::TagFilter::Untagged {
                    let active = self.tag_filter == crate::library_view::TagFilter::Untagged;
                    strip = strip.child(tag_chip(
                        "library-tag-untagged",
                        crate::i18n::s().library.untagged,
                        active,
                        Some(untagged),
                        cx.listener(move |this, _, _, cx| {
                            let next = if active {
                                crate::library_view::TagFilter::All
                            } else {
                                crate::library_view::TagFilter::Untagged
                            };
                            this.set_tag_filter(next, cx);
                        }),
                    ));
                }
            }
            crate::ui_state::FilterBarTab::Studios => {
                strip = strip.child(tag_chip(
                    "library-studio-all",
                    crate::i18n::s().library.all_studios,
                    !self.studio_filter.is_active(),
                    None,
                    cx.listener(|this, _, _, cx| {
                        this.clear_studio_filter(cx);
                    }),
                ));
                for (si, (studio, count)) in studios.iter().enumerate() {
                    let active = self.studio_filter.is_studio(&studio);
                    let studio_click = studio.clone();
                    strip = strip.child(tag_chip(
                        ("library-studio-pill", si),
                        studio,
                        active,
                        Some(*count),
                        cx.listener(move |this, _, _, cx| {
                            this.click_studio_filter(&studio_click, cx);
                        }),
                    ));
                }
                if unknown_studios > 0
                    || self.studio_filter == crate::library_view::StudioFilter::Unknown
                {
                    let active =
                        self.studio_filter == crate::library_view::StudioFilter::Unknown;
                    strip = strip.child(tag_chip(
                        "library-studio-unknown",
                        crate::library_view::unknown_studio_label(),
                        active,
                        Some(unknown_studios),
                        cx.listener(|this, _, _, cx| {
                            this.toggle_unknown_studio_filter(cx);
                        }),
                    ));
                }
            }
        }

        let show_switcher = (has_tags && has_studios)
            || (self.tag_filter.is_active() || self.studio_filter.is_active());
        let mut bar = row()
            .id("library-filter-drawer")
            .w_full()
            .h(px(44.))
            .flex_shrink_0()
            .items_center()
            .px(px(theme::SPACE_3XL))
            .gap(px(theme::SPACE_MD))
            .bg(rgba(toolbar_bg()))
            .border_b_1()
            .border_color(rgba(divider()));

        if show_switcher {
            let mut switcher = segmented_track()
                .flex_shrink_0()
                .border_1()
                .border_color(rgba(divider()));
            for (tab, icon_name, label, has_dot) in [
                (
                    crate::ui_state::FilterBarTab::Tags,
                    "tag",
                    crate::i18n::s().library.tab_tags,
                    self.tag_filter.is_active()
                        && active_tab != crate::ui_state::FilterBarTab::Tags,
                ),
                (
                    crate::ui_state::FilterBarTab::Studios,
                    "building-2",
                    crate::i18n::s().library.tab_studios,
                    self.studio_filter.is_active()
                        && active_tab != crate::ui_state::FilterBarTab::Studios,
                ),
            ] {
                let selected = active_tab == tab;
                switcher = switcher.child(
                    segmented_item(
                        match tab {
                            crate::ui_state::FilterBarTab::Tags => "filter-tab-tags",
                            crate::ui_state::FilterBarTab::Studios => "filter-tab-studios",
                        },
                        label,
                        selected,
                        SegmentedStyle::Tonal,
                        Some(icon_name),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_filter_bar_tab(tab, cx);
                    }))
                    .when(has_dot, |d| {
                        d.child(div().size(px(5.)).rounded_full().bg(rgb(ACCENT)))
                    }),
                );
            }
            bar = bar.child(switcher);
        }

        bar = bar.child(strip);

        if active_tab == crate::ui_state::FilterBarTab::Tags && self.studio_filter.is_active() {
            bar = bar.child(selectable_pill(
                "library-cross-studio-clear",
                crate::i18n::s().library.chip_studio(&self.studio_filter.display_label()),
                true,
                false,
                cx.listener(|this, _, _, cx| {
                    this.clear_studio_filter(cx);
                }),
            ));
        } else if active_tab == crate::ui_state::FilterBarTab::Studios
            && self.tag_filter.is_active()
        {
            bar = bar.child(selectable_pill(
                "library-cross-tag-clear",
                crate::i18n::s().library.chip_tag(&self.tag_filter.display_label()),
                true,
                false,
                cx.listener(|this, _, _, cx| {
                    this.clear_tag_filter(cx);
                }),
            ));
        }

        if self.has_active_library_filter() {
            bar = bar.child(selectable_pill(
                "library-tag-clear",
                crate::i18n::s().library.clear_filters,
                false,
                false,
                cx.listener(|this, _, _, cx| {
                    this.clear_all_library_filters(cx);
                }),
            ));
        }

        bar = bar.child(selectable_pill(
            "library-studio-cluster-toggle",
            crate::i18n::s().library.group_by_studio,
            self.group_by_studio,
            false,
            cx.listener(|this, _, _, cx| {
                this.toggle_group_by_studio(cx);
            }),
        ));

        if !self.demo && active_tab == crate::ui_state::FilterBarTab::Tags {
            bar = bar.child(selectable_pill(
                "library-tag-manage",
                crate::i18n::s().library.manage,
                false,
                false,
                cx.listener(|this, _, _, cx| {
                    this.open_manage_tags_sheet(cx);
                }),
            ));
        }

        if self.tag_bar_mode == crate::ui_state::TagBarMode::PullDown {
            bar = bar.child(
                row()
                    .id("library-filter-drawer-close")
                    .size(px(26.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(rgba(card_bg()))
                    .border_1()
                    .border_color(rgba(card_border()))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(hover())))
                    .tooltip(text_tip(crate::i18n::s().library.collapse_filter_tip))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_tag_drawer_open(false, cx);
                    }))
                    .child(icon("chevron-up", theme::ICON_SM).text_color(rgb(muted_color()))),
            );
        }

        bar.into_any_element()
    }

    fn detail_tags_section(
        &self,
        index: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(game) = self.game(index).cloned() else {
            return div().into_any_element();
        };

        if !self.detail_tags_expanded {
            let mut summary = row()
                .flex_1()
                .min_w_0()
                .flex_wrap()
                .items_center()
                .gap(px(theme::SPACE_SM));
            if game.tags.is_empty() {
                summary = summary.child(muted(crate::i18n::s().library.no_tags).typ(theme::TypeRole::BodyMedium));
            } else {
                const PREVIEW_LIMIT: usize = 4;
                for (ti, tag) in game.tags.iter().take(PREVIEW_LIMIT).enumerate() {
                    let tag_filter = tag.clone();
                    summary = summary.child(
                        div()
                            .id(("detail-tag-summary-chip", ti))
                            .h(px(22.))
                            .px(px(theme::SPACE_MD))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .bg(rgba(accent_subtle_bg()))
                            .border_1()
                            .border_color(rgba(accent_subtle_border()))
                            .typ(theme::TypeRole::LabelLarge)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(accent_fg()))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgba(accent_subtle_hover())))
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                this.click_tag_filter(
                                    &tag_filter,
                                    event.modifiers().platform || event.modifiers().shift,
                                    cx,
                                );
                                this.close_detail(window, cx);
                                cx.stop_propagation();
                            }))
                            .child(tag.clone()),
                    );
                }
                if game.tags.len() > PREVIEW_LIMIT {
                    summary = summary.child(
                        muted(format!("+{}", game.tags.len() - PREVIEW_LIMIT)).typ(theme::TypeRole::LabelLarge),
                    );
                }
            }

            return row()
                .id("detail-tags-collapsed")
                .flex_shrink_0()
                .items_center()
                .gap(px(theme::SPACE_LG))
                .px(px(theme::SPACE_2XL))
                .py(px(theme::SPACE_XL))
                .rounded(px(theme::RADIUS_MD))
                .bg(rgba(card_bg()))
                .border_1()
                .border_color(rgba(card_border()))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(hover())))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.detail_tags_expanded = true;
                    cx.notify();
                }))
                .child(
                    row()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(theme::SPACE_SM))
                        .child(icon("tag", theme::ICON_MD).text_color(rgb(accent_fg())))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(crate::i18n::s().library.tab_tags)),
                )
                .child(summary)
                .child(
                    row()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(theme::SPACE_XS))
                        .child(
                            muted(if game.tags.is_empty() { crate::i18n::s().common.add } else { crate::i18n::s().common.edit })
                                .typ(theme::TypeRole::LabelLarge),
                        )
                        .child(icon("chevron-right", theme::ICON_MD).text_color(rgb(muted_color()))),
                )
                .into_any_element();
        }

        let library_tags: Vec<(String, usize)> =
            crate::library_view::collect_tag_counts(self.games(), true)
                .into_iter()
                .filter(|(tag, _)| !game.has_tag(tag))
                .take(12)
                .collect();

        let mut tags_row = row().flex_wrap().items_center().gap(px(theme::SPACE_SM));
        if game.tags.is_empty() {
            tags_row = tags_row.child(muted(crate::i18n::s().library.no_tags).typ(theme::TypeRole::BodyMedium));
        } else {
            for (ti, tag) in game.tags.iter().enumerate() {
                let tag_filter = tag.clone();
                let tag_remove = tag.clone();
                tags_row = tags_row.child(
                    row()
                        .id(("detail-tag-chip", ti))
                        .items_center()
                        .gap(px(theme::SPACE_SM))
                        .h(px(26.))
                        .pl(px(theme::SPACE_LG))
                        .pr(px(theme::SPACE_SM))
                        .rounded_full()
                        .bg(rgba(accent_subtle_bg()))
                        .border_1()
                        .border_color(rgba(accent_subtle_border()))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(accent_subtle_hover())))
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            this.click_tag_filter(
                                &tag_filter,
                                event.modifiers().platform || event.modifiers().shift,
                                cx,
                            );
                            this.close_detail(window, cx);
                        }))
                        .child(
                            div()
                                .typ(theme::TypeRole::LabelLarge)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(accent_fg()))
                                .child(tag.clone()),
                        )
                        .child(
                            div()
                                .id(("detail-tag-remove", ti))
                                .size(px(16.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(rgba(hover_strong())))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_game_tag(index, &tag_remove, cx);
                                    cx.stop_propagation();
                                }))
                                .child(icon("x", theme::ICON_XS).text_color(rgb(accent_fg()))),
                        ),
                );
            }
        }

        col()
            .flex_shrink_0()
            .gap(px(theme::SPACE_XL))
            .p(px(theme::SPACE_2XL))
            .rounded(px(theme::RADIUS_MD))
            .bg(rgba(card_bg()))
            .border_1()
            .border_color(rgba(card_border()))
            .child(
                row()
                    .id("detail-tags-header")
                    .items_center()
                    .justify_between()
                    .gap(px(theme::SPACE_MD))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.detail_tags_expanded = false;
                        cx.notify();
                    }))
                    .child(
                        row()
                            .items_center()
                            .gap(px(theme::SPACE_SM))
                            .child(icon("tag", theme::ICON_MD).text_color(rgb(accent_fg())))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(crate::i18n::s().library.tab_tags))
                            .child(icon("chevron-down", theme::ICON_MD).text_color(rgb(muted_color()))),
                    )
                    .child(
                        row()
                            .items_center()
                            .gap(px(theme::SPACE_MD))
                            .child(muted(crate::i18n::s().library.tag_quick_hint).typ(theme::TypeRole::LabelLarge))
                            .child(
                                Button::new("detail-manage-tags")
                                    .label(crate::i18n::s().library.manage_all_ellipsis)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_manage_tags_sheet(cx);
                                        cx.stop_propagation();
                                    })),
                            ),
                    ),
            )
            .child(tags_row)
            .child(
                row()
                    .gap(px(theme::SPACE_MD))
                    .items_center()
                    .child(div().flex_1().min_w_0().child(Input::new(&self.tag_input)))
                    .child(
                        Button::new("detail-add-tag-btn")
                            .label(crate::i18n::s().common.add)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_tag_input(Some(window), cx);
                            })),
                    ),
            )
            .when(!library_tags.is_empty(), |d| {
                let mut quick = row().flex_wrap().items_center().gap(px(theme::SPACE_SM));
                quick = quick.child(muted(crate::i18n::s().library.quick_add_prefix).typ(theme::TypeRole::LabelLarge));
                for (qi, (tag, _)) in library_tags.into_iter().enumerate() {
                    let tag_add = tag.clone();
                    quick = quick.child(tag_chip(
                        ("detail-quick-tag", qi),
                        format!("+ {tag}"),
                        false,
                        None,
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_game_tag(index, &tag_add, cx);
                        }),
                    ));
                }
                d.child(quick)
            })
            .into_any_element()
    }
}

/// Strips VNDB / BBCode markup (`[url=...]label[/url]`, `[b]`, `[i]`, `[u]`,
/// `[s]`, `[spoiler]`, `[quote]`, `[code]`, `[raw]`) so synopses and character
/// bios render as clean prose. Unrecognized bracketed text is preserved verbatim.
fn clean_synopsis_bbcode(raw: &str) -> String {
    const TAGS: &[&str] = &["url", "b", "i", "u", "s", "spoiler", "quote", "code", "raw"];
    let normalized = raw.replace("\r\n", "\n");
    let bytes = normalized.as_bytes();
    let mut out = String::with_capacity(normalized.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(rel_end) = normalized[i + 1..].find(']') {
                let inner = &normalized[i + 1..i + 1 + rel_end];
                let candidate = inner.strip_prefix('/').unwrap_or(inner);
                let tag_name = candidate
                    .split_once('=')
                    .map_or(candidate, |(name, _)| name);
                let is_closing = inner.starts_with('/');
                let has_param = candidate.contains('=');
                let recognized = TAGS.iter().any(|t| t.eq_ignore_ascii_case(tag_name))
                    && (!is_closing || !has_param)
                    && (!has_param || tag_name.eq_ignore_ascii_case("url"));
                if recognized {
                    i += rel_end + 2;
                    continue;
                }
            }
        }
        let ch = normalized[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out.trim().to_owned()
}

/// Removes trailing ASCII `...` or Unicode `…` from menu-style labels when they
/// appear on dedicated detail-panel action pills.
fn strip_trailing_ellipsis(label: &str) -> &str {
    label
        .trim_end_matches("...")
        .trim_end_matches('…')
        .trim_end()
}

/// Quiet borderless ghost pill for secondary actions inside the Game Detail panel;
/// stays visually silent at rest and lifts into a pill on hover/press.
fn detail_action_pill(
    id: impl Into<ElementId>,
    symbol: &str,
    label: &str,
) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(28.))
        .px(px(theme::SPACE_MD))
        .gap(px(theme::SPACE_SM))
        .rounded_full()
        .text_color(rgb(subtext()))
        .typ(theme::TypeRole::BodyMedium)
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .interactive()
        .child(icon(symbol, theme::ICON_SM).text_color(rgb(muted_color())))
        .child(strip_trailing_ellipsis(label).to_owned())
}

#[cfg(test)]
mod detail_text_tests {
    use super::{clean_synopsis_bbcode, strip_trailing_ellipsis};

    #[test]
    fn clean_synopsis_strips_vndb_url_and_style_tags() {
        let input = "The protagonist, [url=/c161706]Houzuki Enju[/url], meets [b][url=/c161702]Yoruno Sakura[/url][/b] in [i]Academy[/i].";
        assert_eq!(
            clean_synopsis_bbcode(input),
            "The protagonist, Houzuki Enju, meets Yoruno Sakura in Academy."
        );
    }

    #[test]
    fn clean_synopsis_preserves_non_bbcode_brackets_and_normalizes_newlines() {
        let input = "  [Note] Chapter 1 [2026]\r\n[spoiler]Secret[/spoiler]  ";
        assert_eq!(clean_synopsis_bbcode(input), "[Note] Chapter 1 [2026]\nSecret");
    }

    #[test]
    fn strip_trailing_ellipsis_trims_ascii_and_unicode() {
        assert_eq!(strip_trailing_ellipsis("运行设置..."), "运行设置");
        assert_eq!(strip_trailing_ellipsis("Run Settings…"), "Run Settings");
        assert_eq!(strip_trailing_ellipsis("Launch"), "Launch");
    }
}

#[cfg(test)]
mod virtual_scroll_tests {
    use super::{
        perf_virtualization::{build_scroll_trace, run_virtual_scroll_trace},
        virtual_overscan_px, virtual_sentinel_trigger_px, VIRTUAL_OVERSCAN_MIN_PX,
        VIRTUAL_SENTINEL_MIN_PX, VIRTUAL_SENTINEL_TRIGGER_RATIO,
    };
    use crate::library_layout::{LibraryLayout, AUTOMATIC_COVER_WIDTH};

    #[test]
    fn virtual_sentinel_trigger_matches_formula_and_preserves_floor() {
        // Below floor threshold: (overscan * 0.42) <= 120.0 => clamped to 120.0.
        for overscan in [0.0f32, 100.0, 200.0, 285.0] {
            assert_eq!(
                virtual_sentinel_trigger_px(overscan),
                VIRTUAL_SENTINEL_MIN_PX,
                "overscan={overscan} should clamp to VIRTUAL_SENTINEL_MIN_PX"
            );
        }

        // Above floor threshold: exact (overscan * 0.42).max(120.0).
        for overscan in [300.0f32, 1200.0, 1260.0, 2000.0, 3024.0] {
            let expected = (overscan * VIRTUAL_SENTINEL_TRIGGER_RATIO).max(VIRTUAL_SENTINEL_MIN_PX);
            let actual = virtual_sentinel_trigger_px(overscan);
            assert!(
                (actual - expected).abs() < 1e-4,
                "overscan={overscan}: expected {expected}, got {actual}"
            );
        }
    }

    #[test]
    fn virtual_sentinel_trigger_leaves_over_half_overscan_margin_for_all_viewports() {
        for viewport_h in [
            1.0f32, 200.0, 480.0, 600.0, 720.0, 857.0, 900.0, 1080.0, 1440.0, 2160.0, 4320.0,
        ] {
            let overscan = virtual_overscan_px(viewport_h);
            let trigger = virtual_sentinel_trigger_px(overscan);
            let remaining = overscan - trigger;

            assert!(
                overscan >= VIRTUAL_OVERSCAN_MIN_PX,
                "viewport_h={viewport_h}: overscan {overscan} below min {VIRTUAL_OVERSCAN_MIN_PX}"
            );
            assert!(
                trigger < overscan,
                "viewport_h={viewport_h}: trigger {trigger} must be strictly less than overscan {overscan}"
            );
            assert!(
                remaining > overscan * 0.5,
                "viewport_h={viewport_h}: remaining margin {remaining} must exceed 50% of overscan {overscan}"
            );
        }

        // Default 900px viewport has >700px safety headroom before blank edges.
        let default_overscan = virtual_overscan_px(900.0);
        let default_trigger = virtual_sentinel_trigger_px(default_overscan);
        assert!(
            default_overscan - default_trigger > 700.0,
            "900px viewport headroom {} should exceed 700px",
            default_overscan - default_trigger
        );
    }

    fn make_bounce_trace(layout_height: f32, viewport_h: f32, step_px: f32, frames: usize) -> Vec<f32> {
        let max_scroll = (layout_height - viewport_h).max(0.0);
        let mut trace = Vec::with_capacity(frames + 1);
        let mut y = 0.0f32;
        let mut dir = 1.0f32;
        trace.push(y);
        for _ in 0..frames {
            let next = y + dir * step_px;
            if next >= max_scroll {
                y = max_scroll;
                dir = -1.0;
            } else if next <= 0.0 {
                y = 0.0;
                dir = 1.0;
            } else {
                y = next;
            }
            trace.push(y);
        }
        trace
    }

    fn make_inertial_fling_trace(layout_height: f32, viewport_h: f32) -> Vec<f32> {
        let max_scroll = (layout_height - viewport_h).max(0.0);
        let mut trace = Vec::with_capacity(73);
        let mut y = 0.0f32;
        let mut dir = 1.0f32;
        trace.push(y);
        // Six back-to-back fast inertial flings (peak 600 px/frame decaying smoothly).
        const SPEEDS: [f32; 12] = [
            600.0, 560.0, 510.0, 460.0, 410.0, 360.0, 310.0, 260.0, 210.0, 160.0, 110.0, 60.0,
        ];
        for _ in 0..6 {
            for &step in &SPEEDS {
                let next = y + dir * step;
                if next >= max_scroll {
                    y = max_scroll;
                    dir = -1.0;
                } else if next <= 0.0 {
                    y = 0.0;
                    dir = 1.0;
                } else {
                    y = next;
                }
                trace.push(y);
            }
        }
        trace
    }

    #[test]
    fn virtual_scroll_trajectories_have_zero_blanks_and_fewer_repaints_than_legacy() {
        const VIEWPORT_W: f32 = 1440.0;
        let indices: Vec<usize> = (0..2000).collect();
        let layout = LibraryLayout::shelf_with_width(
            &indices,
            VIEWPORT_W,
            AUTOMATIC_COVER_WIDTH,
            |i| i % 3 == 0,
        );

        for viewport_h in [720.0f32, 900.0, 1080.0] {
            let overscan = Some(virtual_overscan_px(viewport_h));
            let strictly_fewer_trajectories: [(&str, Vec<f32>); 4] = [
                ("slow_40px", make_bounce_trace(layout.height, viewport_h, 40.0, 120)),
                ("medium_160px", make_bounce_trace(layout.height, viewport_h, 160.0, 80)),
                ("fast_inertial_fling", make_inertial_fling_trace(layout.height, viewport_h)),
                ("steady_plus_fling", build_scroll_trace(layout.height, viewport_h)),
            ];

            for (name, trace) in strictly_fewer_trajectories {
                let prod = run_virtual_scroll_trace(
                    &layout,
                    viewport_h,
                    &trace,
                    overscan,
                    VIRTUAL_SENTINEL_TRIGGER_RATIO,
                );
                let legacy = run_virtual_scroll_trace(&layout, viewport_h, &trace, overscan, 0.20);

                assert_eq!(
                    prod.blank_frames, 0,
                    "viewport_h={viewport_h} trajectory={name}: prod (0.42) incurred blank frames"
                );
                assert!(
                    prod.sentinel_repaints < legacy.sentinel_repaints,
                    "viewport_h={viewport_h} trajectory={name}: expected prod repaints ({}) < legacy 0.20 repaints ({})",
                    prod.sentinel_repaints,
                    legacy.sentinel_repaints
                );
            }

            // Sustained worst-case 600 px/frame ballistic fling: still 0 blank frames and never more repaints.
            let ballistic = make_bounce_trace(layout.height, viewport_h, 600.0, 60);
            let prod_ballistic = run_virtual_scroll_trace(
                &layout,
                viewport_h,
                &ballistic,
                overscan,
                VIRTUAL_SENTINEL_TRIGGER_RATIO,
            );
            let legacy_ballistic =
                run_virtual_scroll_trace(&layout, viewport_h, &ballistic, overscan, 0.20);
            assert_eq!(
                prod_ballistic.blank_frames, 0,
                "viewport_h={viewport_h} ballistic 600px/frame fling incurred blank frames"
            );
            assert!(
                prod_ballistic.sentinel_repaints <= legacy_ballistic.sentinel_repaints,
                "viewport_h={viewport_h} ballistic repaints ({}) exceeded legacy ({})",
                prod_ballistic.sentinel_repaints,
                legacy_ballistic.sentinel_repaints
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Perf ablation suite (`virtualization`).
//
// Ablates viewport culling (`virtual_window` + `virtual_scroll_sentinel`),
// sparse `ambient_active` backdrop tracking, and lazy `game_menu` closure
// capture. Module is named `perf_virtualization` so `--suite virtualization`
// or `perf_virtualization` filters all 3 tests cleanly.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod perf_virtualization {
    use super::{
        virtual_overscan_px, virtual_sentinel_trigger_for_ratio, VIRTUAL_SENTINEL_MIN_PX,
        VIRTUAL_SENTINEL_TRIGGER_RATIO,
    };
    use crate::library_layout::{CardRect, LibraryLayout, AUTOMATIC_COVER_WIDTH};
    use crate::perf_harness::{measure_us, reps, PerfRecord, SummaryStats};
    use std::hint::black_box;

    /// Lightweight stand-in representing per-card GPUI element assembly work
    /// (card slot rect + title/badge metadata) executed for every mounted card.
    #[allow(dead_code)]
    #[derive(Clone, Debug)]
    struct MountedCard {
        index: usize,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        title_hash: u64,
    }

    #[inline]
    fn mount_card(index: usize, rect: CardRect) -> MountedCard {
        let mut h = 0xcbf2_9ce4_8422_2325_u64 ^ (index as u64);
        for b in rect.x.to_bits().to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100_0000_01b3);
        }
        MountedCard {
            index,
            x: rect.x,
            y: rect.y,
            w: rect.width,
            h: rect.height,
            title_hash: h,
        }
    }

    #[derive(Clone, Copy, Debug)]
    pub(super) struct VirtualStats {
        pub(super) avg_rendered_cards: f64,
        pub(super) max_rendered_cards: usize,
        pub(super) cull_ratio: f64,
        pub(super) sentinel_repaints: usize,
        pub(super) blank_frames: usize,
        pub(super) checksum: u64,
    }

    pub(super) fn run_virtual_scroll_trace(
        layout: &LibraryLayout,
        viewport_h: f32,
        scroll_trace: &[f32],
        overscan_px: Option<f32>,
        trigger_frac: f32,
    ) -> VirtualStats {
        let total = layout.cards.len();
        let mut rendered_y = scroll_trace.first().copied().unwrap_or(0.0);
        let mut sentinel_repaints = 0usize;
        let mut blank_frames = 0usize;
        let mut total_rendered_cards = 0usize;
        let mut max_rendered_cards = 0usize;
        let mut checksum = 0u64;

        let mount_window = |anchor_y: f32| -> (f32, f32, usize, u64) {
            let (vt, vb) = match overscan_px {
                Some(os) => ((anchor_y - os).max(0.0), anchor_y + viewport_h + os),
                None => (0.0, f32::INFINITY),
            };
            let mut mounted = Vec::with_capacity(if overscan_px.is_some() { 64 } else { total });
            for &(index, target) in &layout.cards {
                if overscan_px.is_some() && (target.y + target.height < vt || target.y > vb) {
                    continue;
                }
                mounted.push(mount_card(index, target));
            }
            let acc = mounted
                .iter()
                .fold(0u64, |a, c| a.wrapping_add(c.title_hash ^ c.index as u64));
            (vt, vb, mounted.len(), acc)
        };

        // Initial render at frame 0.
        let (mut vis_top, mut vis_bottom, count0, acc0) = mount_window(rendered_y);
        sentinel_repaints += 1;
        total_rendered_cards += count0;
        max_rendered_cards = max_rendered_cards.max(count0);
        checksum = checksum.wrapping_add(acc0);

        let trigger = overscan_px.map(|os| virtual_sentinel_trigger_for_ratio(os, trigger_frac));
        let max_y = (layout.height - viewport_h).max(0.0);

        for &current_y in scroll_trace.iter().skip(1) {
            // Paint current frame using previously mounted window (sentinel notifies for NEXT frame).
            if overscan_px.is_some() && max_y > 0.0 {
                let top_clipped = current_y < vis_top && vis_top > 0.0;
                let bot_clipped =
                    current_y + viewport_h > vis_bottom && vis_bottom < layout.height;
                if top_clipped || bot_clipped {
                    blank_frames += 1;
                }
            }
            // Check sentinel trigger (unculled path rebuilds all N cards on scroll repaint too).
            let should_repaint = match trigger {
                Some(trig) => (current_y - rendered_y).abs() > trig,
                None => (current_y - rendered_y).abs() > VIRTUAL_SENTINEL_MIN_PX,
            };
            if should_repaint {
                rendered_y = current_y;
                let (vt, vb, cnt, acc) = mount_window(rendered_y);
                vis_top = vt;
                vis_bottom = vb;
                sentinel_repaints += 1;
                total_rendered_cards += cnt;
                max_rendered_cards = max_rendered_cards.max(cnt);
                checksum = checksum.wrapping_add(acc);
            }
        }

        let avg_rendered_cards = total_rendered_cards as f64 / sentinel_repaints.max(1) as f64;
        let cull_ratio = if total > 0 {
            1.0 - (avg_rendered_cards / total as f64)
        } else {
            0.0
        };
        VirtualStats {
            avg_rendered_cards,
            max_rendered_cards,
            cull_ratio,
            sentinel_repaints,
            blank_frames,
            checksum,
        }
    }

    pub(super) fn build_scroll_trace(layout_height: f32, viewport_h: f32) -> Vec<f32> {
        let max_scroll = (layout_height - viewport_h).max(0.0);
        let mut trace = Vec::with_capacity(61);
        let mut y = 0.0f32;
        trace.push(y);
        // 30 steady scroll frames @ 120 px/frame
        for _ in 0..30 {
            y = (y + 120.0).min(max_scroll);
            trace.push(y);
        }
        // 30 fast fling frames @ 600 px/frame (reversing when hitting bottom)
        let mut dir = 1.0f32;
        for _ in 0..30 {
            let next = y + dir * 600.0;
            if next >= max_scroll {
                y = max_scroll;
                dir = -1.0;
            } else if next <= 0.0 {
                y = 0.0;
                dir = 1.0;
            } else {
                y = next;
            }
            trace.push(y);
        }
        trace
    }

    #[test]
    #[ignore = "perf ablation: virtual_window culling + overscan/sentinel sensitivity"]
    fn perf_virtual_window_culling() {
        const VIEWPORT_W: f32 = 1440.0;
        const VIEWPORT_H: f32 = 900.0;

        let prod_overscan = Some(virtual_overscan_px(VIEWPORT_H));
        let configs: [(&str, Option<f32>, f32, bool); 8] = [
            ("unculled", None, 0.20, true),
            ("overscan_0.5x_trig_0.20", Some(VIEWPORT_H * 0.5), 0.20, false),
            ("overscan_1.0x_trig_0.20", Some(VIEWPORT_H * 1.0), 0.20, false),
            ("overscan_1.4x_trig_0.20", prod_overscan, 0.20, false),
            ("overscan_2.0x_trig_0.20", Some(VIEWPORT_H * 2.0), 0.20, false),
            ("overscan_1.4x_trig_0.10", prod_overscan, 0.10, false),
            (
                "overscan_1.4x_trig_0.42_prod",
                prod_overscan,
                VIRTUAL_SENTINEL_TRIGGER_RATIO,
                false,
            ),
            ("overscan_1.4x_trig_0.50", prod_overscan, 0.50, false),
        ];

        for &n in &[100usize, 500, 2000, 10000] {
            let indices: Vec<usize> = (0..n).collect();
            let layout = LibraryLayout::shelf_with_width(
                &indices,
                VIEWPORT_W,
                AUTOMATIC_COVER_WIDTH,
                |i| i % 3 == 0,
            );
            let trace = build_scroll_trace(layout.height, VIEWPORT_H);
            let n_reps = if n >= 10000 { reps(7, 3) } else { reps(21, 5) };
            let group = format!("virtual_window_culling_n{n}");

            for &(variant, overscan_px, trig_frac, is_base) in &configs {
                let mut last_stats = VirtualStats {
                    avg_rendered_cards: 0.0,
                    max_rendered_cards: 0,
                    cull_ratio: 0.0,
                    sentinel_repaints: 0,
                    blank_frames: 0,
                    checksum: 0,
                };
                let samples = measure_us(1, n_reps, || {
                    let st = run_virtual_scroll_trace(
                        black_box(&layout),
                        VIEWPORT_H,
                        black_box(&trace),
                        overscan_px,
                        trig_frac,
                    );
                    last_stats = st;
                    st.checksum
                });
                PerfRecord::from_samples(
                    "virtualization",
                    format!("virtual_window_n{n}__{variant}"),
                    &group,
                    variant,
                    is_base,
                    serde_json::json!({
                        "n": n,
                        "viewport_w": VIEWPORT_W,
                        "viewport_h": VIEWPORT_H,
                        "frames": trace.len(),
                        "overscan_px": overscan_px.unwrap_or(0.0).round() as i64,
                        "trigger_frac": (f64::from(trig_frac) * 100.0).round() / 100.0,
                    }),
                    "us",
                    samples,
                    serde_json::json!({
                        "avg_rendered_cards": last_stats.avg_rendered_cards,
                        "max_rendered_cards": last_stats.max_rendered_cards,
                        "cull_ratio": last_stats.cull_ratio,
                        "sentinel_repaints": last_stats.sentinel_repaints,
                        "blank_frames": last_stats.blank_frames,
                    }),
                )
                .emit(&format!(
                    "n={n} variant={variant} avg_cards={:.1} repaints={} blanks={}",
                    last_stats.avg_rendered_cards,
                    last_stats.sentinel_repaints,
                    last_stats.blank_frames,
                ));
            }
        }
    }

    #[test]
    #[ignore = "perf ablation: sparse ambient_active backdrop tracking vs O(N) loop"]
    fn perf_ambient_backdrop_tracking() {
        const FRAMES: usize = 60;
        const TARGET_ALPHA: f32 = 0.24;
        const STEP: f32 = 0.24 / 14.0; // ~240ms cross-fade at 60fps

        let hover_at = |frame: usize, n: usize| -> Option<usize> {
            if frame < 20 {
                Some(0)
            } else if frame < 40 {
                Some((n / 3).min(n.saturating_sub(1)))
            } else {
                Some(((n * 2) / 3).min(n.saturating_sub(1)))
            }
        };

        let run_full_scan = |n: usize| -> (Vec<(usize, f32)>, usize) {
            let mut alphas = vec![0.0f32; n];
            let mut last_drawn = Vec::new();
            let mut total_checked = 0usize;
            for frame in 0..FRAMES {
                let hovered = hover_at(frame, n);
                last_drawn.clear();
                for (i, alpha) in alphas.iter_mut().enumerate() {
                    total_checked += 1;
                    let target = if hovered == Some(i) { TARGET_ALPHA } else { 0.0 };
                    if *alpha < target {
                        *alpha = (*alpha + STEP).min(target);
                    } else if *alpha > target {
                        *alpha = (*alpha - STEP).max(target);
                    }
                    if *alpha > 0.001 {
                        last_drawn.push((i, *alpha));
                    }
                }
            }
            (last_drawn, total_checked)
        };

        let run_sparse_active = |n: usize| -> (Vec<(usize, f32)>, usize) {
            let mut active: Vec<(usize, f32)> = Vec::with_capacity(4);
            let mut last_drawn = Vec::new();
            let mut total_checked = 0usize;
            for frame in 0..FRAMES {
                let hovered = hover_at(frame, n);
                if let Some(h) = hovered
                    && h < n
                    && !active.iter().any(|&(idx, _)| idx == h)
                {
                    active.push((h, 0.0));
                }
                last_drawn.clear();
                let mut keep = Vec::with_capacity(active.len());
                for &(i, mut alpha) in &active {
                    total_checked += 1;
                    let target = if hovered == Some(i) { TARGET_ALPHA } else { 0.0 };
                    if alpha < target {
                        alpha = (alpha + STEP).min(target);
                    } else if alpha > target {
                        alpha = (alpha - STEP).max(target);
                    }
                    if alpha > 0.001 || target > 0.0 {
                        keep.push((i, alpha));
                    }
                    if alpha > 0.001 {
                        last_drawn.push((i, alpha));
                    }
                }
                active = keep;
            }
            (last_drawn, total_checked)
        };

        for &n in &[100usize, 500, 2000, 10000] {
            // Verify bit-for-bit identical active cross-fade output before timing.
            let (mut full_out, _) = run_full_scan(n);
            let (mut sparse_out, sparse_checked) = run_sparse_active(n);
            full_out.sort_by_key(|&(i, _)| i);
            sparse_out.sort_by_key(|&(i, _)| i);
            assert_eq!(full_out.len(), sparse_out.len());
            for (a, b) in full_out.iter().zip(sparse_out.iter()) {
                assert_eq!(a.0, b.0);
                assert!((a.1 - b.1).abs() < 1e-6);
            }

            let n_reps = if n >= 10000 { reps(9, 3) } else { reps(21, 5) };
            let group = format!("ambient_backdrop_tracking_n{n}");
            let params = serde_json::json!({"n": n, "frames": FRAMES});

            let full_samples = measure_us(2, n_reps, || {
                let (drawn, checked) = run_full_scan(black_box(n));
                drawn.len() + checked
            });
            PerfRecord::from_samples(
                "virtualization",
                format!("ambient_backdrop_n{n}__full_scan_on"),
                &group,
                "full_scan_on",
                true,
                params.clone(),
                "us",
                full_samples,
                serde_json::json!({"avg_active_channels": n as f64, "frames": FRAMES}),
            )
            .emit(&format!("n={n} variant=full_scan_on"));

            let sparse_samples = measure_us(2, n_reps, || {
                let (drawn, checked) = run_sparse_active(black_box(n));
                drawn.len() + checked
            });
            PerfRecord::from_samples(
                "virtualization",
                format!("ambient_backdrop_n{n}__sparse_active"),
                &group,
                "sparse_active",
                false,
                params,
                "us",
                sparse_samples,
                serde_json::json!({
                    "avg_active_channels": sparse_checked as f64 / FRAMES as f64,
                    "frames": FRAMES,
                }),
            )
            .emit(&format!(
                "n={n} variant=sparse_active avg_channels={:.2}",
                sparse_checked as f64 / FRAMES as f64
            ));
        }
    }

    #[test]
    #[ignore = "perf ablation: lazy game_menu closure capture vs eager per-card menu build"]
    fn perf_lazy_context_menu() {
        const VISIBLE_CARDS: usize = 40;
        const TAG_COUNT: usize = 60;
        let library_tags: Vec<String> = (0..TAG_COUNT).map(|t| format!("Tag-{t:02}")).collect();
        let card_tags: Vec<Vec<String>> = (0..VISIBLE_CARDS)
            .map(|c| {
                (0..4)
                    .map(|k| library_tags[(c * 3 + k) % TAG_COUNT].clone())
                    .collect()
            })
            .collect();

        #[allow(dead_code)]
        struct EagerMenu {
            items: Vec<(String, usize)>,
            library_tags: Vec<String>,
            entry_tags: Vec<String>,
        }

        let build_eager_menu = |card_idx: usize| -> EagerMenu {
            let items = vec![
                ("Run".to_owned(), card_idx),
                ("Hide".to_owned(), card_idx),
                ("Details".to_owned(), card_idx),
                ("Filter Same Studio".to_owned(), card_idx),
                ("Game Info & Cover".to_owned(), card_idx),
                ("Run Settings".to_owned(), card_idx),
                ("Translation".to_owned(), card_idx),
                ("Reveal in Finder".to_owned(), card_idx),
                ("Open Game Directory".to_owned(), card_idx),
                ("Configure Bottle".to_owned(), card_idx),
                ("Move to Bottle".to_owned(), card_idx),
            ];
            EagerMenu {
                items,
                library_tags: library_tags.clone(),
                entry_tags: card_tags[card_idx].clone(),
            }
        };

        let n_reps = reps(21, 5);
        let group = "lazy_context_menu_40cards_60tags";
        let params = serde_json::json!({
            "visible_cards": VISIBLE_CARDS,
            "library_tags": TAG_COUNT,
        });

        // Baseline: eager per-card menu build on every render frame.
        let eager_samples = measure_us(2, n_reps, || {
            let mut menus = Vec::with_capacity(VISIBLE_CARDS);
            for card_idx in 0..VISIBLE_CARDS {
                menus.push(build_eager_menu(black_box(card_idx)));
            }
            let total_tags: usize = menus
                .iter()
                .map(|m| m.items.len() + m.library_tags.len() + m.entry_tags.len())
                .sum();
            (menus.len(), total_tags)
        });
        let eager_med = SummaryStats::compute(&eager_samples).median;
        PerfRecord::from_samples(
            "virtualization",
            "lazy_context_menu__eager_per_card",
            group,
            "eager_per_card",
            true,
            params.clone(),
            "us",
            eager_samples,
            serde_json::json!({"ns_per_card": (eager_med * 1000.0) / VISIBLE_CARDS as f64}),
        )
        .emit("variant=eager_per_card cards=40 tags=60");

        // Optimized: lazy closure capture `(view_handle_id, card_idx)` per card.
        let lazy_samples = measure_us(2, n_reps, || {
            let view_handle_id = black_box(0x1234_5678_u64);
            let mut builders: Vec<Box<dyn FnOnce() -> usize>> = Vec::with_capacity(VISIBLE_CARDS);
            for card_idx in 0..VISIBLE_CARDS {
                let idx = black_box(card_idx);
                builders.push(Box::new(move || (view_handle_id as usize) ^ idx));
            }
            builders.len()
        });
        let lazy_med = SummaryStats::compute(&lazy_samples).median;
        PerfRecord::from_samples(
            "virtualization",
            "lazy_context_menu__lazy_closure",
            group,
            "lazy_closure",
            false,
            params,
            "us",
            lazy_samples,
            serde_json::json!({"ns_per_card": (lazy_med * 1000.0) / VISIBLE_CARDS as f64}),
        )
        .emit("variant=lazy_closure cards=40 tags=60");
    }
}
