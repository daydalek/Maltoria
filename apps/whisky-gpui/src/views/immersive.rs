//! Immersive library presentation: an Apple TV-style full-bleed hero carousel
//! over horizontally scrolling game rows. Selection logic lives in
//! `crate::immersive`; this file only draws.

use gpui_kit::base::transition;
use gpui_kit::component::menu::ContextMenuExt;
use gpui_kit::component::{Sizable, spinner::Spinner};
use gpui_kit::{prelude::*, *};

use crate::controls::*;
use crate::immersive::{FEATURED_LIMIT, Row};
use crate::runtime::{RuntimeAction, RuntimeState};
use crate::state::WhiskyApp;
use crate::theme::*;
use crate::theme;
use crate::controls::TypeExt;

/// Hero slide crossfade.
const SLIDE_MS: u64 = 500;

/// The first shelf's heading and a sliver of its covers are the scroll cue.
const SHELF_PEEK: f32 = 56.;

/// Light text on the artwork scrims; the hero is always dark, whatever the
/// window theme resolves to.
const HERO_TEXT: u32 = 0xf4f4f6;
const HERO_MUTED: u32 = 0xffffffb0;
const HERO_SCRIM: u32 = 0x000000d0;
const HERO_CHIP: u32 = 0xffffff26;
const HERO_CHIP_HOVER: u32 = 0xffffff3d;

impl WhiskyApp {
    /// The whole page: hero plus rows inside the mode's scroll viewport. The
    /// hero scrolls away with the rest, like the TV app.
    pub(crate) fn immersive(
        &self,
        width: f32,
        viewport_h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Covers the persisted-mode launch path: `set_mode` starts the loop
        // for explicit switches, this lazy start for everything else.
        self.ensure_immersive_carousel(cx);
        let games = self.games();
        let ordered = self.ordered(cx);
        if ordered.is_empty() {
            return self.library_viewport(3, self.library_empty_surface(cx), cx);
        }
        let featured = crate::immersive::featured(games, &ordered, FEATURED_LIMIT);
        let current = if featured.is_empty() {
            0
        } else {
            self.immersive_slide % featured.len()
        };
        let sections = crate::immersive::rows_with_options(
            games,
            &ordered,
            self.selected_bottle,
            self.bottles.len(),
            |slot| self.bottle_name_at(slot).to_owned(),
            !self.tag_filter.is_active(),
            self.group_by_studio && !self.studio_filter.is_active(),
        );
        let mut content = col().w_full().flex_shrink_0();
        if !featured.is_empty() {
            // Preserve the old minimum so short windows can scroll to all controls.
            let peek = if sections.is_empty() { 0. } else { SHELF_PEEK };
            let hero_h = (viewport_h - peek).max(360.);
            content = content.child(self.immersive_hero(width, hero_h, &featured, current, window, cx));
        }
        content = content.child(self.immersive_rows(width, &sections, window, cx));
        self.library_viewport(3, content, cx)
    }

    /// Full-bleed crossfading carousel. Art layers sit below the scrims,
    /// content blocks above them, and every layer shares the slide alpha.
    fn immersive_hero(
        &self,
        width: f32,
        hero_h: f32,
        featured: &[usize],
        current: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = featured.len();
        let nav_opacity = transition(
            ElementId::from("immersive-nav"),
            if self.immersive_hero_hovered {
                1_f32
            } else {
                0.
            },
            self.timing(HOVER_MS, cx),
            window,
            cx,
        );
        let mut hero = div()
            .id("immersive-hero")
            .debug_selector(|| "immersive-library-hero".into())
            .relative()
            .w_full()
            .h(px(hero_h))
            .flex_shrink_0()
            .overflow_hidden()
            .bg(rgb(0x000000))
            .on_hover(cx.listener(|this, active, _, cx| {
                if this.immersive_hero_hovered != *active {
                    this.immersive_hero_hovered = *active;
                    cx.notify();
                }
            }));
        let mut alphas = Vec::with_capacity(count);
        for (position, &index) in featured.iter().enumerate() {
            let alpha = transition(
                ElementId::from(("immersive-slide", position)),
                if position == current { 1_f32 } else { 0. },
                self.timing(SLIDE_MS, cx),
                window,
                cx,
            );
            alphas.push(alpha);
            if alpha > 0.001 {
                hero = hero.child(self.immersive_slide_art(index, alpha, cx));
            }
        }
        // Scrims are shared across slides, so a crossfade never doubles the
        // darkening. GPUI gradients take exactly two stops, so each falloff is
        // stacked from two layers to approximate a smooth curve.
        hero = hero
            .child(
                div().absolute().size_full().bg(linear_gradient(
                    180.,
                    linear_color_stop(rgba(0x000000b0), 0.),
                    linear_color_stop(rgba(0x00000000), 0.22),
                )),
            )
            .child(
                div().absolute().size_full().bg(linear_gradient(
                    90.,
                    linear_color_stop(rgba(HERO_SCRIM), 0.),
                    linear_color_stop(rgba(0x00000000), 0.72),
                )),
            )
            .child(
                div().absolute().size_full().bg(linear_gradient(
                    90.,
                    linear_color_stop(rgba(0x00000066), 0.25),
                    linear_color_stop(rgba(0x00000000), 0.95),
                )),
            )
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .h(px(300.))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(rgba(0x00000000), 0.),
                        linear_color_stop(rgba(bg() << 8 | 0xff), 1.),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .h(px(160.))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(rgba(0x00000000), 0.3),
                        linear_color_stop(rgba(bg() << 8 | 0xff), 1.),
                    )),
            );
        for (position, &index) in featured.iter().enumerate() {
            if alphas[position] > 0.001 {
                hero = hero.child(self.immersive_hero_content(
                    index,
                    width,
                    hero_h,
                    alphas[position],
                    cx,
                ));
            }
        }
        if count > 1 {
            let mut dots = row().items_center().gap(px(theme::SPACE_MD));
            for position in 0..count {
                let active = position == current;
                dots = dots.child(
                    div()
                        .id(("immersive-dot", position))
                        .h(px(6.))
                        .w(px(if active { 18. } else { 6. }))
                        .rounded_full()
                        .bg(rgba(if active { 0xffffffe6 } else { 0xffffff66 }))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_immersive_slide(position, cx);
                        })),
                );
            }
            // The chevrons flank the dots rather than the corner, so they never
            // sit on a portrait poster. An idle slot keeps the dots from
            // shifting when the hero is hovered.
            let mut slot = |left: bool| {
                if nav_opacity > 0.001 {
                    let slide = if left {
                        (current + count - 1) % count
                    } else {
                        (current + 1) % count
                    };
                    self.immersive_hero_nav(
                        if left { "immersive-prev" } else { "immersive-next" },
                        if left { "chevron-left" } else { "chevron-right" },
                        slide,
                        left,
                        cx,
                    )
                    .opacity(nav_opacity)
                    .into_any_element()
                } else {
                    div().size(px(30.)).into_any_element()
                }
            };
            hero = hero.child(
                row()
                    .absolute()
                    .bottom(px(16.))
                    .left_0()
                    .right_0()
                    .justify_center()
                    .items_center()
                    .gap(px(theme::SPACE_LG))
                    .child(slot(true))
                    .child(dots)
                    .child(slot(false)),
            );
        }
        hero.into_any_element()
    }

    /// One compact carousel chevron shown while the hero is hovered.
    fn immersive_hero_nav(
        &self,
        id: &'static str,
        symbol: &'static str,
        slide: usize,
        left: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let lib = &crate::i18n::s().library;
        let tip: &'static str = if left { lib.prev_featured } else { lib.next_featured };
        row()
            .id(id)
            .justify_center()
            .size(px(30.))
            .rounded_full()
            .bg(rgba(hero_nav_bg()))
            .border_1()
            .border_color(rgba(art_control_border()))
            .text_color(rgb(art_control_fg()))
            .cursor_pointer()
            .tooltip(move |_, cx| cx.new(|_| gpui_kit::component::tooltip::Tooltip::new(tip)).into())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_immersive_slide(slide, cx);
            }))
            .child(icon(symbol, theme::ICON_MD))
    }

    /// The artwork layer of one slide. Landscape art fills the hero; portrait
    /// art also fills it but stays dimmed, and the content block draws a crisp
    /// poster on the right.
    fn immersive_slide_art(
        &self,
        index: usize,
        alpha: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(game) = self.game(index) else {
            return div().into_any_element();
        };
        div()
            .absolute()
            .size_full()
            .opacity(alpha)
            .child(match self.artwork(index) {
                Some(path) => self
                    .cover_image(path, cx)
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(crate::views::cover_placeholder(theme::ICON_3XL))
                    .into_any_element(),
                None => crate::views::cover_placeholder(theme::ICON_3XL).into_any_element(),
            })
            // Portrait art is dimmed by a scrim above it rather than by fading
            // the image itself, so the placeholder underneath stays hidden once
            // the cover decodes.
            .when(!game.landscape, |d| {
                d.child(div().absolute().size_full().bg(rgba(0x000000a6)))
            })
            .into_any_element()
    }

    /// Lower-left content of one slide: eyebrow, title, meta line, description
    /// and the action row, bottom-anchored like the TV app. Portrait games also
    /// get a crisp poster centred vertically against the right edge of the hero.
    fn immersive_hero_content(
        &self,
        index: usize,
        width: f32,
        hero_h: f32,
        alpha: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(game) = self.game(index) else {
            return div().into_any_element();
        };
        let text_w = 620_f32.min(width * 0.5);
        let mut block = col()
            .absolute()
            .left(px(theme::SPACE_7XL))
            .top(px(theme::SPACE_5XL))
            .bottom(px(theme::SPACE_6XL + theme::SPACE_4XL))
            .w(px(text_w))
            .justify_end()
            .gap(px(theme::SPACE_LG))
            .opacity(alpha);
        if let Some(state) = self.runtime_state(index) {
            if state == RuntimeState::Running {
                block = block.child(live_badge(self.runtime_badge_label(index, crate::i18n::s().runtime.running)));
            } else if state.is_active() {
                block =
                    block.child(phase_badge(self.runtime_badge_label(index, state.phase_label())));
            }
        }
        let studio = game.studio();
        if !studio.is_empty() {
            block = block.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .typ(theme::TypeRole::LabelLarge)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgba(HERO_MUTED))
                    .truncate()
                    .child(studio.to_owned()),
            );
        }
        block = block.child(
            div()
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .text_size(px(hero_title_size(&game.title, width)))
                .line_height(relative(1.15))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(HERO_TEXT))
                .line_clamp(2)
                .child(game.title.clone()),
        );
        let mut meta: Vec<String> = Vec::new();
        if let Some(year) = game.year() {
            meta.push(year.to_owned());
        }
        if game.bottle > 0 {
            let name = self.bottle_name_at(game.bottle);
            if !name.is_empty() {
                meta.push(name.to_owned());
            }
        }
        if let Some(play_time) = crate::model::format_play_time(game.play_time) {
            meta.push(play_time);
        }
        if !meta.is_empty() {
            block = block.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .typ(theme::TypeRole::BodyLarge)
                    .text_color(rgba(HERO_MUTED))
                    .truncate()
                    .child(meta.join(" · ")),
            );
        }
        if let Some(description) = &game.description {
            block = block.child(
                div()
                    .w_full()
                    .min_w_0()
                    .typ(theme::TypeRole::BodyLarge)
                    .text_color(rgba(HERO_MUTED))
                    .line_height(relative(1.5))
                    .line_clamp(2)
                    .child(
                        description
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" "),
                    ),
            );
        }
        let strings = crate::i18n::s();
        block = block.child(
            row()
                .flex_shrink_0()
                .gap(px(theme::SPACE_XL))
                .pt(px(theme::SPACE_SM))
                .child(self.immersive_hero_play(
                    ("immersive-play", index),
                    index,
                    strings.library.resume_play,
                    cx,
                ))
                .child(hero_chip_button(
                    ("immersive-detail", index),
                    "info",
                    strings.common.details,
                    cx.listener(move |this, _, window, cx| {
                        this.open_detail_from(index, window, cx);
                    }),
                ))
                .child(hero_chip_button(
                    ("immersive-translation", index),
                    "languages",
                    strings.capture.title,
                    cx.listener(move |this, _, _, cx| {
                        this.open_translation_for_game(index, cx);
                    }),
                )),
        );
        let mut layer = div().absolute().size_full().child(block);
        if !game.landscape
            && let Some(path) = self.artwork(index)
        {
            // The same gap above, below and to the right keeps the poster
            // optically centred in the hero instead of sinking to its bottom
            // edge.
            let inset = theme::SPACE_7XL;
            // A tall window must not grow the poster over the title and actions.
            let room_w = (width - text_w - inset * 2. - theme::SPACE_2XL).max(0.);
            let poster_h = (hero_h - inset * 2.).min(room_w * 1.5).max(0.);
            layer = layer.child(
                div()
                    .absolute()
                    .right(px(inset))
                    .top(px((hero_h - poster_h) / 2.))
                    .w(px(poster_h * 2. / 3.))
                    .h(px(poster_h))
                    .rounded(px(RADIUS_LG))
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgba(0xffffff38))
                    .shadow_2xl()
                    .opacity(alpha)
                    .child(
                        self.cover_image(path, cx)
                            .size_full()
                            .object_fit(ObjectFit::Cover),
                    ),
            );
        }
        layer.into_any_element()
    }

    /// The hero's primary action. Only "start" earns the solid accent pill;
    /// cancel, stop and pending states fall back to glass so the accent pill
    /// always means the same thing.
    fn immersive_hero_play(
        &self,
        id: impl Into<ElementId>,
        index: usize,
        demo_label: &'static str,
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
        let leading = match action {
            Some(RuntimeAction::Cancel) => icon("x", theme::ICON_LG),
            Some(RuntimeAction::Stop) => icon("square", theme::ICON_LG),
            _ => icon("play", theme::ICON_LG),
        };
        let mut button = row()
            .id(id.clone())
            .flex_shrink_0()
            .justify_center()
            .gap(px(theme::SPACE_MD))
            .px(px(theme::SPACE_4XL))
            .h(px(44.))
            .rounded_full()
            .typ(theme::TypeRole::TitleMedium)
            .font_weight(FontWeight::BOLD);
        if busy {
            button = button
                .bg(rgba(HERO_CHIP))
                .text_color(rgba(HERO_MUTED))
                .child(Spinner::new().with_size(px(14.)))
                .child(label);
        } else if enabled && matches!(action, None | Some(RuntimeAction::Launch)) {
            button = button
                .bg(rgb(ACCENT))
                .text_color(rgb(0xffffff))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(ACCENT_HOVER)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.demo {
                        this.show_notice(crate::state::demo_notice(), cx);
                    } else {
                        this.perform_runtime_action(index, action, cx);
                    }
                }))
                .child(leading.into_any_element())
                .child(label);
        } else if enabled {
            button = button
                .bg(rgba(HERO_CHIP))
                .text_color(rgb(HERO_TEXT))
                .cursor_pointer()
                .hover(|s| s.bg(rgba(HERO_CHIP_HOVER)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.perform_runtime_action(index, action, cx);
                }))
                .child(leading.into_any_element())
                .child(label);
        } else {
            button = button
                .bg(rgba(HERO_CHIP))
                .text_color(rgba(HERO_MUTED))
                .opacity(0.65)
                .child(leading.into_any_element())
                .child(label);
        }
        button.key_focus(id).tab_stop(enabled && !busy)
    }

    /// The section stack under the hero: headers plus horizontally scrolling
    /// card strips.
    fn immersive_rows(
        &self,
        width: f32,
        sections: &[Row],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut stack = col()
            .w_full()
            .flex_shrink_0()
            .px(px(theme::SPACE_7XL))
            .pt(px(theme::SPACE_LG))
            .pb(px(theme::SPACE_6XL))
            .gap(px(theme::SPACE_4XL));
        for section in sections {
            let key = section.key.name();
            let handle = self
                .immersive_row_scrolls
                .borrow_mut()
                .entry(key.clone())
                .or_insert_with(ScrollHandle::new)
                .clone();
            let tag_filter_name = match &section.key {
                crate::immersive::RowKey::Tag(tag) => Some(tag.clone()),
                _ => None,
            };
            let studio_filter_key = match &section.key {
                crate::immersive::RowKey::Studio(studio_key) => Some((studio_key.clone(), section.title.clone())),
                _ => None,
            };
            let header = row()
                .items_center()
                .gap(px(theme::SPACE_LG))
                .when(tag_filter_name.is_some(), |d| {
                    d.child(icon("tag", theme::ICON_MD).text_color(rgb(crate::theme::accent_fg())))
                })
                .when(studio_filter_key.is_some(), |d| {
                    d.child(icon("building-2", theme::ICON_MD).text_color(rgb(crate::theme::accent_fg())))
                })
                .child(
                    div()
                        .typ(theme::TypeRole::HeadlineMedium)
                        .font_weight(FontWeight::BOLD)
                        .child(section.title.clone()),
                )
                .child(
                    muted(section.indices.len().to_string())
                        .typ(theme::TypeRole::LabelLarge)
                        .mt(px(theme::SPACE_XS)),
                )
                .when_some(tag_filter_name, |d, tag_name| {
                    let row_key = key.clone();
                    d.child(
                        crate::controls::selectable_pill(
                            SharedString::from(format!("immersive-filter-{row_key}")),
                            crate::i18n::s().library.filter_this_tag,
                            false,
                            false,
                            cx.listener(move |this, _, _, cx| {
                                this.click_tag_filter(&tag_name, false, cx);
                            }),
                        ),
                    )
                })
                .when_some(studio_filter_key, |d, (studio_key, studio_label)| {
                    let row_key = key.clone();
                    d.child(
                        crate::controls::selectable_pill(
                            SharedString::from(format!("immersive-studio-filter-{row_key}")),
                            crate::i18n::s().library.filter_this_studio,
                            false,
                            false,
                            cx.listener(move |this, _, _, cx| {
                                if studio_key.is_empty() {
                                    this.toggle_unknown_studio_filter(cx);
                                } else {
                                    this.click_studio_filter(&studio_label, cx);
                                }
                            }),
                        ),
                    )
                })
                .child(div().flex_1())
                .child(self.immersive_row_chevron(
                    format!("immersive-row-prev-{key}"),
                    "chevron-left",
                    handle.clone(),
                    -1.,
                    cx,
                ))
                .child(self.immersive_row_chevron(
                    format!("immersive-row-next-{key}"),
                    "chevron-right",
                    handle.clone(),
                    1.,
                    cx,
                ));
            let mut strip = row()
                .id(SharedString::from(format!("immersive-row-{key}")))
                .items_start()
                .gap(px(theme::SPACE_2XL))
                .track_scroll(&handle)
                .overflow_x_scroll()
                // The strip is x-only: a vertical wheel over a row must keep
                // scrolling the page. Without this, GPUI maps the y delta to
                // the row's x axis and the cards drift sideways.
                .restrict_scroll_to_axis()
                // The page's vertical scroller would still translate the same
                // horizontal gesture into vertical motion, so stop the event
                // once the strip claims it.
                .on_scroll_wheel(|event: &ScrollWheelEvent, window, cx| {
                    let delta = event.delta.pixel_delta(window.line_height());
                    if delta.x.abs() > delta.y.abs() {
                        cx.stop_propagation();
                    }
                });
            for &index in &section.indices {
                strip = strip.child(self.immersive_card(&key, index, width, window, cx));
            }
            stack = stack.child(
                col()
                    .w_full()
                    .flex_shrink_0()
                    .gap(px(theme::SPACE_LG))
                    .child(header)
                    .child(strip),
            );
        }
        stack.into_any_element()
    }

    /// Header chevron scrolling its strip by ~80% of the visible width,
    /// clamped to the scrollable range.
    fn immersive_row_chevron(
        &self,
        id: String,
        symbol: &'static str,
        handle: ScrollHandle,
        direction: f32,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let lib = &crate::i18n::s().library;
        let tip: &'static str = if direction < 0. { lib.scroll_left } else { lib.scroll_right };
        row()
            .id(SharedString::from(id))
            .justify_center()
            .size(px(26.))
            .rounded_full()
            .bg(rgba(round_btn_bg()))
            .border_1()
            .border_color(rgba(round_btn_border()))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(round_btn_hover())))
            .tooltip(move |_, cx| cx.new(|_| gpui_kit::component::tooltip::Tooltip::new(tip)).into())
            .on_click(cx.listener(move |_, _, _, cx| {
                let step = f32::from(handle.bounds().size.width) * 0.8;
                let offset = f32::from(handle.offset().x);
                let max = f32::from(handle.max_offset().x);
                handle.set_offset(point(
                    px((offset - direction * step).clamp(-max, 0.)),
                    px(0.),
                ));
                cx.notify();
            }))
            .child(icon(symbol, theme::ICON_MD))
    }

    /// One card plus the title/subtitle pair underneath. Element ids carry the
    /// row key because the same game can appear in two rows at once.
    fn immersive_card(
        &self,
        row_key: &str,
        index: usize,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(game) = self.game(index) else {
            return div().into_any_element();
        };
        let compact = width < 1000.;
        let card_h = if compact { 192. } else { 225. };
        let card_w = if game.landscape {
            card_h * 16. / 9.
        } else {
            card_h * 2. / 3.
        };
        let hovering = self.hovered == Some(index) && !self.detail_open;
        let amount = transition(
            ElementId::from(format!("immersive-card-hover-{row_key}-{index}")),
            if hovering { 1_f32 } else { 0. },
            self.timing(HOVER_MS, cx),
            window,
            cx,
        );
        // Frame stays fixed; only the artwork grows.
        let iw = card_w * (1. + amount * 0.06);
        let ih = card_h * (1. + amount * 0.06);
        let artwork = self.artwork(index);
        let card_id = ElementId::from(format!("immersive-card-{row_key}-{index}"));
        let card = track_key_focus(
            div()
                .id(card_id.clone())
                .relative()
                .w(px(card_w))
                .h(px(card_h))
                .flex_shrink_0()
                .rounded(px(RADIUS_MD))
                .overflow_hidden()
                .border_1()
                .border_color(rgba(if hovering {
                    if is_dark() {
                        0xffffff65
                    } else {
                        0x00000045
                    }
                } else {
                    surface_border()
                }))
                .when(hovering, |d| d.shadow_lg())
                .cursor_pointer()
                .on_hover(cx.listener(move |this, active, _, cx| {
                    if *active {
                        this.ambient_index = index;
                        this.hovered = Some(index);
                    } else if this.hovered == Some(index) {
                        this.hovered = None;
                    }
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, window, cx| this.open_detail_from(index, window, cx))),
            card_id,
            0,
            ACCENT,
            window,
            cx,
        )
            .child(match artwork {
                Some(path) => self.cover_image(path, cx)
                    .absolute()
                    .left(px((card_w - iw) / 2.))
                    .top(px((card_h - ih) / 2.))
                    .w(px(iw))
                    .h(px(ih))
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(crate::views::cover_placeholder(theme::ICON_2XL))
                    .into_any_element(),
                None => crate::views::cover_placeholder(theme::ICON_2XL).into_any_element(),
            })
            // Running and pending states stay visible; the idle affordance
            // waits for hover, matching the shelf covers.
            .child(match self.runtime_state(index) {
                Some(RuntimeState::Running) => live_badge(self.runtime_badge_label(index, crate::i18n::s().runtime.running))
                    .absolute()
                    .top(px(9.))
                    .right(px(9.))
                    .into_any_element(),
                Some(state) if state.is_active() => {
                    phase_badge(self.runtime_badge_label(index, state.phase_label()))
                        .absolute()
                        .top(px(9.))
                        .right(px(9.))
                        .into_any_element()
                }
                _ => self.play_circle(
                    ElementId::from(format!("immersive-card-play-{row_key}-{index}")),
                    index,
                    amount,
                    cx,
                ),
            })
            .context_menu(self.game_menu(index, cx));
        let mut subtitle: Vec<String> = Vec::new();
        if game.bottle > 0 {
            let name = self.bottle_name_at(game.bottle);
            if !name.is_empty() {
                subtitle.push(name.to_owned());
            }
        }
        let activity = game
            .last_session_ended_at
            .or(game.last_played)
            .and_then(|unix| crate::model::format_last_played(Some(unix)))
            .or_else(|| crate::model::format_play_time(game.play_time));
        if let Some(activity) = activity {
            subtitle.push(activity);
        }
        col()
            .w(px(card_w))
            .flex_shrink_0()
            .gap(px(theme::SPACE_SM))
            .child(card)
            .child(
                div()
                    .w_full()
                    .truncate()
                    .typ(theme::TypeRole::BodyLarge)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(game.title.clone()),
            )
            .child(
                muted(subtitle.join(" · "))
                    .w_full()
                    .truncate()
                    .typ(theme::TypeRole::LabelLarge),
            )
            .into_any_element()
    }
}

fn hero_chip_button(
    id: impl Into<ElementId>,
    icon_name: &str,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> FocusableControl {
    let id = id.into();
    row()
        .id(id.clone())
        .flex_shrink_0()
        .justify_center()
        .gap(px(theme::SPACE_MD))
        .px(px(theme::SPACE_3XL))
        .h(px(44.))
        .rounded_full()
        .bg(rgba(HERO_CHIP))
        .border_1()
        .border_color(rgba(0xffffff33))
        .typ(theme::TypeRole::TitleMedium)
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(0xffffff))
        .cursor_pointer()
        .hover(|s| s.bg(rgba(HERO_CHIP_HOVER)))
        .on_click(on_click)
        .child(icon(icon_name, theme::ICON_LG))
        .child(label)
        .key_focus(id)
}

/// Long titles step down in size so a two-line clamp breaks between phrases
/// rather than mid-word; CJK glyphs are roughly square, so the character count
/// approximates the rendered width.
fn hero_title_size(title: &str, width: f32) -> f32 {
    let base: f32 = if width < 1000. { 34. } else { 48. };
    let weight: f32 = title.chars().map(|c| if c.is_ascii() { 0.55 } else { 1. }).sum();
    if weight > 22. {
        base * 0.66
    } else if weight > 12. {
        base * 0.8
    } else {
        base
    }
}
