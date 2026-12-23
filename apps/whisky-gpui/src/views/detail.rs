//! Full-window immersive game detail view with adaptive cover-art palette,
//! fixed non-scrolling hero/action rail, and tabbed editorial canvas.

use gpui_kit::base::{FocusTrapElement as _, Presence};
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::Input,
    menu::{DropdownMenu, PopupMenuItem},
    spinner::Spinner,
};
use gpui_kit::{IntoElement, prelude::*, *};

use crate::controls::{TypeExt, col, icon, row, tag_chip, text_tip};
use crate::detail_palette::{CoverPalette, DetailSurfaceTokens};
use crate::runtime::RuntimeState;
use crate::state::{DetailTab, PreviewSheet, WhiskyApp};
use crate::theme::{self, ACCENT, BACKDROP_MS, RADIUS_LG, RADIUS_MD, RADIUS_SM, RADIUS_XL};
use crate::views::fade_rgb;

const CHARACTER_CARD_WIDTH: f32 = 164.;
const CHARACTER_CARD_PADDING: f32 = 10.;
const CHARACTER_PORTRAIT_HEIGHT: f32 = 144.;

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

fn character_portrait_placeholder(label: &'static str, muted_rgb: u32) -> AnyElement {
    col()
        .size_full()
        .items_center()
        .justify_center()
        .gap(px(theme::SPACE_SM))
        .child(icon("user", theme::ICON_2XL).text_color(rgb(muted_rgb)))
        .child(
            div()
                .typ(theme::TypeRole::LabelLarge)
                .text_color(rgb(muted_rgb))
                .child(label),
        )
        .into_any_element()
}

#[derive(IntoElement)]
struct CharacterPortrait {
    path: std::path::PathBuf,
    muted_rgb: u32,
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
                    .when(matches!(fit, ObjectFit::Contain), |d| {
                        d.p(px(theme::SPACE_XS))
                    })
                    .child(img(image).size_full().object_fit(fit))
                    .into_any_element()
            }
            Some(Err(_)) => character_portrait_placeholder(
                crate::i18n::s().library.avatar_failed,
                self.muted_rgb,
            ),
            None => character_portrait_placeholder(
                crate::i18n::s().common.loading,
                self.muted_rgb,
            ),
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

fn glass_card(tokens: DetailSurfaceTokens) -> Div {
    col()
        .flex_shrink_0()
        .rounded(px(RADIUS_LG))
        .bg(rgba(tokens.glass_bg))
        .border_1()
        .border_color(rgba(tokens.glass_border))
}

fn rail_menu_row(
    id: impl Into<ElementId>,
    symbol: &str,
    label: &str,
    row_h: f32,
    tokens: DetailSurfaceTokens,
) -> Stateful<Div> {
    row()
        .id(id)
        .w_full()
        .h(px(row_h))
        .px(px(theme::SPACE_XL))
        .gap(px(theme::SPACE_MD))
        .items_center()
        .cursor_pointer()
        .hover(move |s| s.bg(rgba(tokens.glass_hover)))
        .active(move |s| s.bg(rgba(tokens.glass_active)))
        .child(icon(symbol, theme::ICON_SM).text_color(rgb(tokens.muted)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .typ(theme::TypeRole::BodyMedium)
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(tokens.body))
                .child(strip_trailing_ellipsis(label).to_owned()),
        )
        .child(icon("chevron-right", theme::ICON_SM).text_color(rgb(tokens.muted)))
}

fn detail_tab_button(
    id: impl Into<ElementId>,
    symbol: &str,
    label: &'static str,
    count: Option<usize>,
    active: bool,
    tokens: DetailSurfaceTokens,
) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(32.))
        .px(px(theme::SPACE_XL))
        .gap(px(theme::SPACE_SM))
        .items_center()
        .rounded_full()
        .bg(rgba(if active {
            tokens.tab_active_bg
        } else {
            0x00000000
        }))
        .border_1()
        .border_color(rgba(if active {
            tokens.tab_active_border
        } else {
            0x00000000
        }))
        .text_color(rgb(if active {
            tokens.tab_active_text
        } else {
            tokens.muted
        }))
        .cursor_pointer()
        .hover(move |s| {
            s.bg(rgba(if active {
                tokens.tab_active_bg
            } else {
                tokens.glass_hover
            }))
            .text_color(rgb(tokens.text))
        })
        .child(icon(symbol, theme::ICON_SM).text_color(rgb(if active {
            tokens.tab_active_text
        } else {
            tokens.muted
        })))
        .child(
            div()
                .typ(theme::TypeRole::BodyMedium)
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .child(label),
        )
        .when_some(count, |d, c| {
            d.child(
                div()
                    .px(px(theme::SPACE_SM))
                    .py(px(1.))
                    .rounded_full()
                    .bg(rgba(tokens.badge_bg))
                    .typ(theme::TypeRole::LabelMedium)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if active {
                        tokens.tab_active_text
                    } else {
                        tokens.muted
                    }))
                    .child(c.to_string()),
            )
        })
}

fn runtime_info_row(
    icon_name: &'static str,
    label: &'static str,
    value: String,
    action: Option<AnyElement>,
    tokens: DetailSurfaceTokens,
) -> Div {
    row()
        .w_full()
        .min_h(px(40.))
        .px(px(theme::SPACE_2XL))
        .py(px(theme::SPACE_SM))
        .gap(px(theme::SPACE_MD))
        .items_center()
        .child(icon(icon_name, theme::ICON_SM).text_color(rgb(tokens.muted)))
        .child(
            div()
                .w(px(108.))
                .flex_shrink_0()
                .typ(theme::TypeRole::BodyMedium)
                .text_color(rgb(tokens.muted))
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .typ(theme::TypeRole::BodyMedium)
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(tokens.body))
                .child(value),
        )
        .when_some(action, |r, el| r.child(el))
}

fn runtime_row_action(
    id: impl Into<ElementId>,
    label: &str,
    tokens: DetailSurfaceTokens,
) -> Stateful<Div> {
    row()
        .id(id)
        .flex_shrink_0()
        .h(px(26.))
        .px(px(theme::SPACE_LG))
        .gap(px(theme::SPACE_XS))
        .items_center()
        .rounded_full()
        .bg(rgba(tokens.control_bg))
        .border_1()
        .border_color(rgba(tokens.control_border))
        .typ(theme::TypeRole::LabelLarge)
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(tokens.text))
        .cursor_pointer()
        .hover(move |s| s.bg(rgba(tokens.control_hover)))
        .child(strip_trailing_ellipsis(label).to_owned())
}

fn quick_action_tile(
    id: impl Into<ElementId>,
    symbol: &'static str,
    label: &str,
    tokens: DetailSurfaceTokens,
) -> Stateful<Div> {
    row()
        .id(id)
        .w(px(210.))
        .h(px(44.))
        .px(px(theme::SPACE_XL))
        .gap(px(theme::SPACE_MD))
        .items_center()
        .rounded(px(RADIUS_MD))
        .bg(rgba(tokens.glass_bg))
        .border_1()
        .border_color(rgba(tokens.glass_border))
        .cursor_pointer()
        .hover(move |s| s.bg(rgba(tokens.glass_hover)))
        .active(move |s| s.bg(rgba(tokens.glass_active)))
        .child(icon(symbol, theme::ICON_MD).text_color(rgb(tokens.accent_fg)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .typ(theme::TypeRole::BodyMedium)
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(tokens.text))
                .child(strip_trailing_ellipsis(label).to_owned()),
        )
        .child(icon("chevron-right", theme::ICON_SM).text_color(rgb(tokens.muted)))
}

impl WhiskyApp {
    /// Renders the full-window atmospheric game detail view.
    pub(crate) fn detail_panel(
        &self,
        index: usize,
        progress: f32,
        width: f32,
        height: f32,
        fullscreen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(g) = self.game(index) else {
            return div().into_any_element();
        };
        let lib = &crate::i18n::s().library;

        // Crossfade between extracted cover palettes using Presence so every
        // new generation cleanly animates 0 -> 1 (and snaps when reduced motion).
        let palette_t = Presence::new(
            format!("detail-palette-in-{}", self.detail_palette_gen),
            true,
        )
        .transition(self.timing(BACKDROP_MS, cx))
        .sample(window, cx)
        .progress;
        let active_palette: CoverPalette = self
            .detail_palette_from
            .lerp(self.detail_palette_to, palette_t);
        let tokens = DetailSurfaceTokens::from_palette(active_palette, theme::is_dark());

        let backdrop_art = if self.flag("backdrop-fill") {
            self.ambient_art(index).or_else(|| self.artwork(index))
        } else {
            None
        };
        let artwork = self.artwork(index);
        let characters: &[crate::bridge::dto::CharacterDto] = g
            .metadata
            .as_ref()
            .and_then(|m| m.characters.as_deref())
            .unwrap_or(&[]);
        let has_characters = !characters.is_empty();
        let active_tab = if self.detail_tab == DetailTab::Characters && !has_characters {
            DetailTab::Overview
        } else {
            self.detail_tab
        };

        let siblings = self.detail_sibling_games(cx);
        let sibling_pos = siblings.iter().position(|&idx| idx == index);
        let back_dest = self.detail_back_destination_label();
        let back_shortcut = format!("Esc / {}", crate::platform::BACK_SHORTCUT_LABEL);

        // Responsive proportions keeping the left rail strictly non-scrolling.
        let compact_h = height < 680.;
        let pad_x = if width < 920. { 24. } else { 40. };
        let split_gap = if width < 960. { 28. } else { 44. };
        let rail_w: f32 = if width < 920. {
            224.
        } else if width < 1120. {
            256.
        } else {
            284.
        };
        let avail_h = (height - 54. - 40.).max(320.);
        let below_budget = if self.demo {
            64.
        } else if compact_h {
            206.
        } else {
            238.
        };
        let (cover_w, cover_h) = if g.landscape {
            (rail_w, (rail_w * 0.62).clamp(132., 190.))
        } else {
            let max_cover_h = (avail_h - below_budget).clamp(160., 388.);
            let ch = (rail_w * 1.38).min(max_cover_h);
            let cw = (ch / 1.38).min(rail_w);
            (cw, ch)
        };
        let cta_h = if compact_h { 38. } else { 42. };
        let sec_cta_h = if compact_h { 34. } else { 38. };
        let rail_row_h = if compact_h { 32. } else { 38. };

        let trap_handle = window
            .use_keyed_state("detail-modal-trap", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();

        // Top navigation bar: back pill + draggable spacer + game stepper + more menu.
        let top_bar = row()
            .relative()
            .w_full()
            .h(px(54.))
            .flex_shrink_0()
            .pl(px(crate::platform::traffic_light_padding(
                0., 20., fullscreen,
            )))
            .pr(px(20.))
            .items_center()
            .gap(px(theme::SPACE_MD))
            .child(
                row()
                    .id("detail-back")
                    .h(px(30.))
                    .px(px(theme::SPACE_LG))
                    .gap(px(theme::SPACE_XS))
                    .items_center()
                    .rounded_full()
                    .bg(rgba(tokens.control_bg))
                    .border_1()
                    .border_color(rgba(tokens.control_border))
                    .text_color(rgb(tokens.text))
                    .cursor_pointer()
                    .hover(move |s| s.bg(rgba(tokens.control_hover)))
                    .tooltip(text_tip(lib.back_to(&back_dest, &back_shortcut)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_detail(window, cx);
                    }))
                    .child(icon("chevron-left", theme::ICON_MD).text_color(rgb(tokens.text)))
                    .child(
                        div()
                            .max_w(px(180.))
                            .truncate()
                            .typ(theme::TypeRole::BodyMedium)
                            .font_weight(FontWeight::MEDIUM)
                            .child(back_dest),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .when_some(
                sibling_pos.filter(|_| siblings.len() > 1),
                |r, pos| {
                    let total = siblings.len();
                    let can_prev = pos > 0;
                    let can_next = pos + 1 < total;
                    r.child(
                        row()
                            .h(px(30.))
                            .items_center()
                            .rounded_full()
                            .bg(rgba(tokens.control_bg))
                            .border_1()
                            .border_color(rgba(tokens.control_border))
                            .overflow_hidden()
                            .child(
                                div()
                                    .id("detail-prev-game")
                                    .w(px(28.))
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .when(!can_prev, |d| d.opacity(0.35))
                                    .when(can_prev, |d| {
                                        d.hover(move |s| s.bg(rgba(tokens.control_hover)))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.step_detail_game(-1, cx);
                                            }))
                                    })
                                    .tooltip(text_tip(
                                        lib.detail_prev_game_tip(
                                            crate::platform::PREV_GAME_SHORTCUT_LABEL,
                                        ),
                                    ))
                                    .child(
                                        icon("chevron-left", theme::ICON_SM)
                                            .text_color(rgb(tokens.text)),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(1.))
                                    .h(px(14.))
                                    .bg(rgba(tokens.hairline)),
                            )
                            .child(
                                div()
                                    .px(px(theme::SPACE_MD))
                                    .typ(theme::TypeRole::LabelLarge)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(tokens.muted))
                                    .child(format!("{} / {}", pos + 1, total)),
                            )
                            .child(
                                div()
                                    .w(px(1.))
                                    .h(px(14.))
                                    .bg(rgba(tokens.hairline)),
                            )
                            .child(
                                div()
                                    .id("detail-next-game")
                                    .w(px(28.))
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .when(!can_next, |d| d.opacity(0.35))
                                    .when(can_next, |d| {
                                        d.hover(move |s| s.bg(rgba(tokens.control_hover)))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.step_detail_game(1, cx);
                                            }))
                                    })
                                    .tooltip(text_tip(
                                        lib.detail_next_game_tip(
                                            crate::platform::NEXT_GAME_SHORTCUT_LABEL,
                                        ),
                                    ))
                                    .child(
                                        icon("chevron-right", theme::ICON_SM)
                                            .text_color(rgb(tokens.text)),
                                    ),
                            ),
                    )
                },
            )
            .child(
                row()
                    .h(px(30.))
                    .px(px(theme::SPACE_XXS))
                    .items_center()
                    .rounded_full()
                    .bg(rgba(tokens.control_bg))
                    .border_1()
                    .border_color(rgba(tokens.control_border))
                    .child(
                        Button::new(("detail-more", index))
                            .ghost()
                            .xsmall()
                            .icon(icon("ellipsis", theme::ICON_MD).text_color(rgb(tokens.text)))
                            .tooltip(crate::i18n::s().common.more)
                            .dropdown_menu(self.game_menu(index, cx)),
                    ),
            );

        // Left fixed hero rail (never scrolls).
        let left_rail = col()
            .w(px(rail_w))
            .flex_shrink_0()
            .pt(px((1. - progress) * 14.))
            .gap(px(if compact_h {
                theme::SPACE_MD
            } else {
                theme::SPACE_LG
            }))
            .child(
                div().w_full().flex().justify_center().child(
                    div()
                        .w(px(cover_w))
                        .h(px(cover_h))
                        .rounded(px(RADIUS_XL))
                        .overflow_hidden()
                        .border_1()
                        .border_color(rgba(tokens.cover_border))
                        .shadow_2xl()
                        .child(match artwork {
                            Some(path) => self
                                .cover_image(path, cx)
                                .size_full()
                                .object_fit(ObjectFit::Cover)
                                .with_fallback(crate::views::cover_placeholder(theme::ICON_3XL))
                                .into_any_element(),
                            None => crate::views::cover_placeholder(theme::ICON_3XL)
                                .into_any_element(),
                        }),
                ),
            )
            .child(
                self.play_button("detail-play", index, lib.resume_play, cx)
                    .w_full()
                    .h(px(cta_h))
                    .border_1()
                    .border_color(rgba(tokens.cta_border))
                    .when(tokens.warm_cta_contrast, |b| b.shadow_xl())
                    .when(!tokens.warm_cta_contrast, |b| b.shadow_lg())
                    .when(self.detail_open, |b| {
                        b.auto_focus_key(("detail-play-autofocus", self.detail_open_generation))
                    })
                    .when(!self.detail_open, |b| b.tab_stop(false)),
            )
            .when(!self.demo, |d| {
                d.child(
                    row()
                        .id("detail-translation")
                        .w_full()
                        .h(px(sec_cta_h))
                        .px(px(theme::SPACE_XL))
                        .gap(px(theme::SPACE_SM))
                        .justify_center()
                        .items_center()
                        .rounded_full()
                        .bg(rgba(tokens.control_bg))
                        .border_1()
                        .border_color(rgba(tokens.control_border))
                        .text_color(rgb(tokens.text))
                        .typ(theme::TypeRole::BodyMedium)
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgba(tokens.control_hover)))
                        .active(move |s| s.bg(rgba(tokens.glass_active)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_translation_for_game(index, cx);
                        }))
                        .child(icon("languages", theme::ICON_SM).text_color(rgb(tokens.muted)))
                        .child(
                            div()
                                .truncate()
                                .child(
                                    strip_trailing_ellipsis(lib.game_translation_capture_ellipsis)
                                        .to_owned(),
                                ),
                        ),
                )
                .child(
                    glass_card(tokens)
                        .w_full()
                        .overflow_hidden()
                        .child(
                            rail_menu_row(
                                "detail-run-settings",
                                "sliders-horizontal",
                                lib.run_settings_ellipsis,
                                rail_row_h,
                                tokens,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_preview_sheet(PreviewSheet::RunSettings(index), cx);
                            })),
                        )
                        .child(div().w_full().h(px(1.)).bg(rgba(tokens.hairline)))
                        .child(
                            rail_menu_row(
                                "detail-game-info",
                                "wand-sparkles",
                                lib.game_info_cover_ellipsis,
                                rail_row_h,
                                tokens,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_game_info(index, cx);
                            })),
                        )
                        .child(div().w_full().h(px(1.)).bg(rgba(tokens.hairline)))
                        .child(
                            rail_menu_row(
                                "detail-game-config",
                                "cpu",
                                lib.gamedb_recommended_ellipsis,
                                rail_row_h,
                                tokens,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_game_info_tab(
                                    index,
                                    crate::metadata_editor::GameInfoTab::Organize,
                                    cx,
                                );
                            })),
                        ),
                )
            });

        // Right column editorial header (fixed above scroll area).
        let meta_line = self.detail_meta_line(index, g, tokens, cx);
        let header = col()
            .flex_shrink_0()
            .gap(px(theme::SPACE_SM))
            .child(
                div()
                    .typ(theme::TypeRole::DisplayLarge)
                    .font_weight(FontWeight::BOLD)
                    .line_height(relative(1.16))
                    .line_clamp(2)
                    .text_color(rgb(tokens.text))
                    .child(g.title.clone()),
            )
            .when_some(
                g.original_title
                    .as_deref()
                    .filter(|orig| *orig != g.title)
                    .map(ToOwned::to_owned),
                |d, orig| {
                    d.child(
                        div()
                            .typ_leading(theme::TypeRole::BodyLarge)
                            .truncate()
                            .text_color(rgb(tokens.muted))
                            .child(orig),
                    )
                },
            )
            .child(div().pt(px(theme::SPACE_XXS)).child(meta_line));

        // Segmented tab bar.
        let tab_bar = row()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap(px(theme::SPACE_SM))
            .child(
                detail_tab_button(
                    "detail-tab-overview",
                    "book-open",
                    lib.detail_tab_overview,
                    None,
                    active_tab == DetailTab::Overview,
                    tokens,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.detail_tab != DetailTab::Overview {
                        this.detail_tab = DetailTab::Overview;
                        this.detail_scroll.set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    }
                })),
            )
            .when(has_characters, |r| {
                r.child(
                    detail_tab_button(
                        "detail-tab-characters",
                        "users",
                        lib.characters_title,
                        Some(characters.len()),
                        active_tab == DetailTab::Characters,
                        tokens,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.detail_tab != DetailTab::Characters {
                            this.detail_tab = DetailTab::Characters;
                            this.detail_scroll.set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        }
                    })),
                )
            })
            .child(
                detail_tab_button(
                    "detail-tab-runtime",
                    "cpu",
                    lib.detail_tab_runtime,
                    None,
                    active_tab == DetailTab::Runtime,
                    tokens,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.detail_tab != DetailTab::Runtime {
                        this.detail_tab = DetailTab::Runtime;
                        this.detail_scroll.set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    }
                })),
            );

        // Single scrollable right viewport for the active tab.
        let tab_body = match active_tab {
            DetailTab::Overview => self.detail_overview_tab(index, g, characters, tokens, window, cx),
            DetailTab::Characters => self.detail_characters_tab(index, g, characters, tokens, cx),
            DetailTab::Runtime => self.detail_runtime_tab(index, g, tokens, cx),
        };

        let right_col = col()
            .flex_1()
            .min_w_0()
            .h_full()
            .pt(px((1. - progress) * 24.))
            .gap(px(theme::SPACE_2XL))
            .child(header)
            .child(tab_bar)
            .child(
                div().relative().flex_1().min_h_0().w_full().child(
                    self.bouncing_scroll(
                        ("detail-scroll", index),
                        &self.detail_scroll,
                        col()
                            .w_full()
                            .flex_shrink_0()
                            .pb(px(theme::SPACE_5XL))
                            .gap(px(theme::SPACE_2XL))
                            .child(tab_body),
                        cx,
                    ),
                ),
            );

        // Full-bleed layered backdrop canvas.
        let backdrop_canvas = div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .bg(rgb(tokens.bg_base))
            .child(
                div().absolute().inset_0().bg(linear_gradient(
                    135.,
                    linear_color_stop(rgba(tokens.grad_primary), 0.),
                    linear_color_stop(rgba(tokens.grad_secondary), 1.),
                )),
            )
            .when_some(backdrop_art, |d, path| {
                d.child(
                    self.artwork_image(path)
                        .blur(crate::artwork::BLUR_LEVELS - 1)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .opacity(tokens.blur_art_opacity),
                )
            })
            .child(
                div().absolute().inset_0().bg(linear_gradient(
                    315.,
                    linear_color_stop(rgba(tokens.glow_tint), 0.),
                    linear_color_stop(rgba(fade_rgb(tokens.bg_base, 0.)), 1.),
                )),
            )
            .child(
                div().absolute().inset_0().bg(linear_gradient(
                    180.,
                    linear_color_stop(rgba(tokens.scrim_top), 0.),
                    linear_color_stop(rgba(tokens.scrim_bottom), 1.),
                )),
            );

        let page = col()
            .relative()
            .size_full()
            .child(backdrop_canvas)
            .child(top_bar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px(px(pad_x))
                    .pt(px(theme::SPACE_LG))
                    .child(
                        row()
                            .w_full()
                            .max_w(px(1240.))
                            .h_full()
                            .items_start()
                            .gap(px(split_gap))
                            .child(left_rail)
                            .child(right_col),
                    ),
            );

        let shell = div()
            .absolute()
            .inset_0()
            .occlude()
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, window, cx| {
                    if this.preview.sheet.is_some() || this.launch_chooser.is_some() {
                        return;
                    }
                    if this.detail_character.is_some() {
                        this.detail_character = None;
                        cx.notify();
                    } else {
                        this.close_detail(window, cx);
                    }
                }),
            )
            .bg(rgba(fade_rgb(0x000000, progress * 0.42)))
            .child(page.opacity(progress));

        if self.detail_open {
            shell
                .track_focus(&trap_handle)
                .focus_trap("detail-modal", &trap_handle)
                .into_any_element()
        } else {
            shell.into_any_element()
        }
    }

    fn detail_meta_line(
        &self,
        index: usize,
        g: &crate::model::Game,
        tokens: DetailSurfaceTokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut meta_items: Vec<AnyElement> = Vec::new();
        if let Some(studio_name) = g.studio_name() {
            let active = self.studio_filter.is_studio(&studio_name);
            let studio_click = studio_name.clone();
            meta_items.push(
                row()
                    .id(("detail-studio-link", index))
                    .items_center()
                    .gap(px(theme::SPACE_SM))
                    .px(px(theme::SPACE_MD))
                    .py(px(theme::SPACE_XXS))
                    .rounded_full()
                    .bg(rgba(if active {
                        tokens.accent_chip_bg
                    } else {
                        tokens.glass_bg
                    }))
                    .border_1()
                    .border_color(rgba(if active {
                        tokens.accent_chip_border
                    } else {
                        tokens.glass_border
                    }))
                    .cursor_pointer()
                    .hover(move |s| {
                        s.bg(rgba(if active {
                            tokens.accent_chip_hover
                        } else {
                            tokens.glass_hover
                        }))
                    })
                    .tooltip(text_tip(crate::i18n::s().library.click_filter_studio_tip))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.click_studio_filter(&studio_click, cx);
                        this.close_detail(window, cx);
                    }))
                    .child(icon("building-2", theme::ICON_SM).text_color(rgb(if active {
                        tokens.accent_fg
                    } else {
                        tokens.muted
                    })))
                    .child(
                        div()
                            .typ(theme::TypeRole::BodyMedium)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(if active {
                                tokens.accent_fg
                            } else {
                                tokens.body
                            }))
                            .child(studio_name),
                    )
                    .into_any_element(),
            );
        }
        if let Some(release) = g.release.clone().or_else(|| g.year().map(str::to_owned)) {
            meta_items.push(
                div()
                    .typ(theme::TypeRole::BodyMedium)
                    .text_color(rgb(tokens.muted))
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
                        .child(icon("package", theme::ICON_SM).text_color(rgb(tokens.muted)))
                        .child(
                            div()
                                .typ(theme::TypeRole::BodyMedium)
                                .text_color(rgb(tokens.muted))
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
                        .text_color(rgb(tokens.muted))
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
                        .text_color(rgb(tokens.muted))
                        .opacity(0.45)
                        .child("·"),
                );
            }
            meta_line = meta_line.child(item);
        }
        if let Some(state) = self.runtime_state(index) {
            if state == RuntimeState::Running {
                meta_line = meta_line.child(crate::controls::live_badge(
                    self.runtime_badge_label(index, crate::i18n::s().runtime.running),
                ));
            } else if state.is_active() {
                meta_line = meta_line.child(crate::controls::phase_badge(
                    self.runtime_badge_label(index, state.phase_label()),
                ));
            }
        }
        meta_line.into_any_element()
    }

    fn detail_overview_tab(
        &self,
        index: usize,
        g: &crate::model::Game,
        characters: &[crate::bridge::dto::CharacterDto],
        tokens: DetailSurfaceTokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lib = &crate::i18n::s().library;
        let play_time_label = crate::model::format_play_time(g.play_time);
        let last_played_label = crate::model::format_last_played(g.last_played);
        let has_description = g.description.is_some();
        let has_characters = !characters.is_empty();

        col()
            .w_full()
            .flex_shrink_0()
            .gap(px(theme::SPACE_2XL))
            // Activity & Rating glass strip
            .when(!self.demo, |d| {
                d.child(
                    row()
                        .flex_shrink_0()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(theme::SPACE_2XL))
                        .px(px(theme::SPACE_2XL))
                        .py(px(theme::SPACE_XL))
                        .rounded(px(RADIUS_LG))
                        .bg(rgba(tokens.glass_bg))
                        .border_1()
                        .border_color(rgba(tokens.glass_border))
                        .child(
                            row()
                                .flex_wrap()
                                .items_center()
                                .gap(px(theme::SPACE_2XL))
                                .child(self.detail_play_status_control(index, tokens, cx))
                                .when_some(play_time_label.clone(), |r, pt| {
                                    r.child(
                                        row()
                                            .items_center()
                                            .gap(px(theme::SPACE_SM))
                                            .child(
                                                icon("clock-3", theme::ICON_SM)
                                                    .text_color(rgb(tokens.muted)),
                                            )
                                            .child(
                                                div()
                                                    .typ(theme::TypeRole::BodyMedium)
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(rgb(tokens.body))
                                                    .child(pt),
                                            ),
                                    )
                                })
                                .when_some(last_played_label, |r, lp| {
                                    r.child(
                                        row()
                                            .items_center()
                                            .gap(px(theme::SPACE_SM))
                                            .child(
                                                icon("calendar", theme::ICON_SM)
                                                    .text_color(rgb(tokens.muted)),
                                            )
                                            .child(
                                                div()
                                                    .typ(theme::TypeRole::BodyMedium)
                                                    .text_color(rgb(tokens.muted))
                                                    .child(lp),
                                            ),
                                    )
                                }),
                        )
                        .child(self.detail_rating_row(index, tokens, cx)),
                )
                .when_some(self.detail_bangumi_conflict_bar(index, tokens, cx), |d, bar| {
                    d.child(bar)
                })
            })
            .when(self.demo && play_time_label.is_some(), |d| {
                d.child(
                    row()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(theme::SPACE_SM))
                        .px(px(theme::SPACE_XL))
                        .py(px(theme::SPACE_SM))
                        .rounded_full()
                        .bg(rgba(tokens.glass_bg))
                        .border_1()
                        .border_color(rgba(tokens.glass_border))
                        .child(icon("clock-3", theme::ICON_SM).text_color(rgb(tokens.muted)))
                        .child(
                            div()
                                .typ(theme::TypeRole::BodyMedium)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(tokens.body))
                                .child(play_time_label.unwrap_or_default()),
                        ),
                )
            })
            // Synopsis card or sparse-data metadata CTA
            .when_some(g.description.clone(), |d, description| {
                let cleaned = clean_synopsis_bbcode(&description);
                d.child(
                    glass_card(tokens)
                        .gap(px(theme::SPACE_LG))
                        .p(px(theme::SPACE_3XL))
                        .child(
                            row()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .typ(theme::TypeRole::TitleMedium)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(tokens.text))
                                        .child(lib.summary),
                                )
                                .when_some(
                                    g.metadata_sources.get("summary").cloned(),
                                    |r, source| {
                                        r.child(
                                            div()
                                                .px(px(theme::SPACE_MD))
                                                .py(px(theme::SPACE_XXS))
                                                .rounded_full()
                                                .bg(rgba(tokens.badge_bg))
                                                .typ(theme::TypeRole::LabelMedium)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(tokens.muted))
                                                .child(source),
                                        )
                                    },
                                ),
                        )
                        .child(
                            div()
                                .typ(theme::TypeRole::BodyLarge)
                                .text_color(rgb(tokens.body))
                                .line_height(relative(1.7))
                                .child(cleaned),
                        ),
                )
            })
            .when(!has_description && !has_characters && !self.demo, |d| {
                d.child(
                    glass_card(tokens)
                        .gap(px(theme::SPACE_LG))
                        .p(px(theme::SPACE_3XL))
                        .child(
                            row()
                                .items_center()
                                .gap(px(theme::SPACE_MD))
                                .child(
                                    icon("wand-sparkles", theme::ICON_LG)
                                        .text_color(rgb(tokens.accent_fg)),
                                )
                                .child(
                                    div()
                                        .typ(theme::TypeRole::TitleMedium)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(tokens.text))
                                        .child(lib.detail_empty_overview_title),
                                ),
                        )
                        .child(
                            div()
                                .typ(theme::TypeRole::BodyLarge)
                                .text_color(rgb(tokens.muted))
                                .line_height(relative(1.6))
                                .child(lib.detail_empty_overview_desc),
                        )
                        .child(
                            row().pt(px(theme::SPACE_XS)).child(
                                row()
                                    .id("detail-empty-fetch-metadata")
                                    .h(px(34.))
                                    .px(px(theme::SPACE_XL))
                                    .gap(px(theme::SPACE_SM))
                                    .items_center()
                                    .rounded_full()
                                    .bg(rgba(tokens.control_bg))
                                    .border_1()
                                    .border_color(rgba(tokens.control_border))
                                    .typ(theme::TypeRole::BodyMedium)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(tokens.text))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(rgba(tokens.control_hover)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_game_info(index, cx);
                                    }))
                                    .child(
                                        icon("wand-sparkles", theme::ICON_SM)
                                            .text_color(rgb(tokens.accent_fg)),
                                    )
                                    .child(lib.detail_fetch_metadata_btn),
                            ),
                        ),
                )
            })
            // Characters horizontal preview strip
            .when(has_characters, |d| {
                d.child(
                    glass_card(tokens)
                        .gap(px(theme::SPACE_XL))
                        .p(px(theme::SPACE_3XL))
                        .child(
                            row()
                                .justify_between()
                                .items_center()
                                .child(
                                    row()
                                        .gap(px(theme::SPACE_MD))
                                        .items_center()
                                        .child(
                                            icon("users", theme::ICON_LG)
                                                .text_color(rgb(tokens.accent_fg)),
                                        )
                                        .child(
                                            div()
                                                .typ(theme::TypeRole::TitleMedium)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(tokens.text))
                                                .child(lib.characters_title),
                                        )
                                        .child(
                                            div()
                                                .px(px(theme::SPACE_MD))
                                                .py(px(theme::SPACE_XXS))
                                                .rounded_full()
                                                .bg(rgba(tokens.badge_bg))
                                                .typ(theme::TypeRole::LabelLarge)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(tokens.muted))
                                                .child(characters.len().to_string()),
                                        ),
                                )
                                .child(
                                    row()
                                        .id("detail-view-all-characters")
                                        .h(px(26.))
                                        .px(px(theme::SPACE_MD))
                                        .gap(px(theme::SPACE_XXS))
                                        .items_center()
                                        .rounded_full()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(rgba(tokens.glass_hover)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.detail_tab = DetailTab::Characters;
                                            this.detail_scroll.set_offset(point(px(0.), px(0.)));
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .typ(theme::TypeRole::LabelLarge)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(tokens.muted))
                                                .child(lib.detail_view_all_characters),
                                        )
                                        .child(
                                            icon("chevron-right", theme::ICON_SM)
                                                .text_color(rgb(tokens.muted)),
                                        ),
                                ),
                        )
                        .child(self.detail_character_cards(
                            characters,
                            &g.character_images,
                            Some(index),
                            false,
                            Some(tokens),
                            cx,
                        )),
                )
            })
            // Personal notes card
            .when_some(g.notes.clone(), |d, notes| {
                let can_send_bgm = !self.demo
                    && g.bangumi_subject_id.is_some()
                    && self.bangumi_token.has_token
                    && self.service_available("metadata.bangumiSync.pushComment");
                let sending_bgm = self.bangumi_token.is_entry_syncing(&g.container, &g.id);
                let offline = self.offline();
                d.child(
                    glass_card(tokens)
                        .gap(px(theme::SPACE_LG))
                        .p(px(theme::SPACE_3XL))
                        .child(
                            row()
                                .justify_between()
                                .items_center()
                                .gap(px(theme::SPACE_MD))
                                .child(
                                    div()
                                        .typ(theme::TypeRole::TitleMedium)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(tokens.text))
                                        .child(crate::i18n::s().metadata.detail_notes_title),
                                )
                                .when(can_send_bgm, |r| {
                                    r.child(
                                        Button::new(("detail-notes-send-bgm", index))
                                            .xsmall()
                                            .ghost()
                                            .icon(icon("send", theme::ICON_XS))
                                            .label(lib.bangumi_send_comment)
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
                                .text_color(rgb(tokens.body))
                                .line_height(relative(1.7))
                                .child(notes),
                        ),
                )
            })
            // Collapsible tags glass card
            .when(!self.demo, |d| {
                d.child(self.detail_tags_section(index, tokens, window, cx))
            })
            .into_any_element()
    }

    fn detail_characters_tab(
        &self,
        index: usize,
        g: &crate::model::Game,
        characters: &[crate::bridge::dto::CharacterDto],
        tokens: DetailSurfaceTokens,
        cx: &Context<Self>,
    ) -> AnyElement {
        let lib = &crate::i18n::s().library;
        let selected_character = self
            .detail_character
            .as_deref()
            .and_then(|id| characters.iter().find(|c| c.id == id));

        col()
            .w_full()
            .flex_shrink_0()
            .gap(px(theme::SPACE_2XL))
            .when_some(selected_character, |d, character| {
                d.child(self.character_showcase_card_themed(
                    character,
                    characters,
                    &g.character_images,
                    false,
                    Some(tokens),
                    cx,
                ))
            })
            .child(
                glass_card(tokens)
                    .gap(px(theme::SPACE_2XL))
                    .p(px(theme::SPACE_3XL))
                    .child(
                        row()
                            .justify_between()
                            .items_center()
                            .child(
                                row()
                                    .gap(px(theme::SPACE_MD))
                                    .items_center()
                                    .child(
                                        icon("users", theme::ICON_LG)
                                            .text_color(rgb(tokens.accent_fg)),
                                    )
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::TitleMedium)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(tokens.text))
                                            .child(lib.characters_title),
                                    )
                                    .child(
                                        div()
                                            .px(px(theme::SPACE_MD))
                                            .py(px(theme::SPACE_XXS))
                                            .rounded_full()
                                            .bg(rgba(tokens.badge_bg))
                                            .typ(theme::TypeRole::LabelLarge)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(tokens.muted))
                                            .child(characters.len().to_string()),
                                    ),
                            )
                            .child(
                                div()
                                    .typ(theme::TypeRole::LabelLarge)
                                    .text_color(rgb(tokens.muted))
                                    .child(lib.click_character_tip),
                            ),
                    )
                    .child(self.detail_character_cards(
                        characters,
                        &g.character_images,
                        Some(index),
                        true,
                        Some(tokens),
                        cx,
                    )),
            )
            .into_any_element()
    }

    fn detail_runtime_tab(
        &self,
        index: usize,
        g: &crate::model::Game,
        tokens: DetailSurfaceTokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lib = &crate::i18n::s().library;
        let bottle_name = if g.bottle > 0 {
            let name = self.bottle_name_at(g.bottle);
            if name.is_empty() {
                lib.unlinked_bottle.to_owned()
            } else {
                name.to_owned()
            }
        } else {
            lib.unlinked_bottle.to_owned()
        };
        let status_label = match self.runtime_state(index) {
            Some(RuntimeState::Running) => {
                self.runtime_badge_label(index, crate::i18n::s().runtime.running)
            }
            Some(state) if state.is_active() => {
                self.runtime_badge_label(index, state.phase_label())
            }
            _ => match self.active_backends.get(&g.id) {
                Some(backend) if !backend.is_empty() => {
                    format!("{} · {}", lib.detail_status_idle, backend)
                }
                _ => lib.detail_status_idle.to_owned(),
            },
        };
        let executable_value = g
            .executable
            .as_ref()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .or_else(|| {
                g.last_executable.as_ref().and_then(|raw| {
                    std::path::Path::new(raw)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
            })
            .unwrap_or_else(|| crate::i18n::s().common.unknown.to_owned());
        let install_dir = g.game_directory();
        let location_value = install_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| crate::i18n::s().common.unknown.to_owned());

        let total_play = crate::model::format_play_time(g.play_time)
            .unwrap_or_else(|| lib.never_played.to_owned());
        let last_played = crate::model::format_last_played(g.last_session_ended_at.or(g.last_played))
            .unwrap_or_else(|| lib.never_played.to_owned());
        let today = chrono::Local::now().date_naive();
        let week_cutoff = today - chrono::Duration::days(7);
        let week_seconds = g
            .daily_play_time
            .iter()
            .filter(|(day, _)| {
                chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
                    .is_ok_and(|date| date > week_cutoff)
            })
            .map(|(_, secs)| *secs)
            .sum::<f64>() as u64;
        let week_play = crate::model::format_play_time(Some(week_seconds))
            .unwrap_or_else(|| lib.never_played.to_owned());

        let daily_bars: Vec<f64> = (0..14_i64)
            .rev()
            .map(|days_ago| {
                let key = (today - chrono::Duration::days(days_ago)).to_string();
                g.daily_play_time.get(&key).copied().unwrap_or(0.0).max(0.0)
            })
            .collect();
        let max_daily = daily_bars.iter().copied().fold(0.0_f64, f64::max);

        let can_manage_exe = !self.demo && (g.is_folder || g.multi_executable);
        let exe_btn_label = if g.multi_executable {
            lib.manage_launch_entries_ellipsis
        } else {
            lib.select_launch_exe_ellipsis
        };
        let can_move = !self.demo
            && g.executable.is_some()
            && self.service_available("entry.move")
            && !g.is_steam();
        let has_dir = install_dir.is_some();

        col()
            .w_full()
            .flex_shrink_0()
            .gap(px(theme::SPACE_2XL))
            // Environment & Files card
            .child(
                glass_card(tokens)
                    .overflow_hidden()
                    .child(
                        row()
                            .px(px(theme::SPACE_2XL))
                            .pt(px(theme::SPACE_2XL))
                            .pb(px(theme::SPACE_MD))
                            .gap(px(theme::SPACE_MD))
                            .items_center()
                            .child(icon("cpu", theme::ICON_LG).text_color(rgb(tokens.accent_fg)))
                            .child(
                                div()
                                    .typ(theme::TypeRole::TitleMedium)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(tokens.text))
                                    .child(lib.detail_runtime_section),
                            ),
                    )
                    .child(runtime_info_row(
                        "package",
                        lib.runtime_env,
                        bottle_name,
                        (!self.demo && g.bottle > 0).then(|| {
                            runtime_row_action("detail-runtime-bottle", lib.configure_bottle, tokens)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.command(crate::views::Command::Configure(index), cx);
                                }))
                                .into_any_element()
                        }),
                        tokens,
                    ))
                    .child(div().w_full().h(px(1.)).bg(rgba(tokens.hairline)))
                    .child(runtime_info_row(
                        "play",
                        crate::i18n::s().common.status,
                        status_label,
                        None,
                        tokens,
                    ))
                    .child(div().w_full().h(px(1.)).bg(rgba(tokens.hairline)))
                    .child(runtime_info_row(
                        "sliders-horizontal",
                        lib.detail_launch_executable,
                        executable_value,
                        can_manage_exe.then(|| {
                            runtime_row_action("detail-runtime-exe", exe_btn_label, tokens)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.command(crate::views::Command::Executable(index), cx);
                                }))
                                .into_any_element()
                        }),
                        tokens,
                    ))
                    .child(div().w_full().h(px(1.)).bg(rgba(tokens.hairline)))
                    .child(runtime_info_row(
                        "folder",
                        lib.install_location,
                        location_value,
                        (!self.demo && has_dir).then(|| {
                            runtime_row_action("detail-runtime-folder", lib.open_game_dir, tokens)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.command(
                                        crate::views::Command::OpenGameDirectory(index),
                                        cx,
                                    );
                                }))
                                .into_any_element()
                        }),
                        tokens,
                    )),
            )
            // Play Activity card with 14-day sparkline
            .child(
                glass_card(tokens)
                    .gap(px(theme::SPACE_2XL))
                    .p(px(theme::SPACE_2XL))
                    .child(
                        row()
                            .gap(px(theme::SPACE_MD))
                            .items_center()
                            .child(
                                icon("clock-3", theme::ICON_LG).text_color(rgb(tokens.accent_fg)),
                            )
                            .child(
                                div()
                                    .typ(theme::TypeRole::TitleMedium)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(tokens.text))
                                    .child(lib.detail_activity_section),
                            ),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(theme::SPACE_3XL))
                            .child(
                                col()
                                    .gap(px(theme::SPACE_XXS))
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::LabelLarge)
                                            .text_color(rgb(tokens.muted))
                                            .child(lib.total_playtime),
                                    )
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::TitleLarge)
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(tokens.text))
                                            .child(total_play),
                                    ),
                            )
                            .child(
                                col()
                                    .gap(px(theme::SPACE_XXS))
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::LabelLarge)
                                            .text_color(rgb(tokens.muted))
                                            .child(lib.last_7_days_play),
                                    )
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::TitleLarge)
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(tokens.text))
                                            .child(week_play),
                                    ),
                            )
                            .child(
                                col()
                                    .gap(px(theme::SPACE_XXS))
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::LabelLarge)
                                            .text_color(rgb(tokens.muted))
                                            .child(lib.last_played),
                                    )
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::TitleLarge)
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(tokens.text))
                                            .child(last_played),
                                    ),
                            ),
                    )
                    .child(
                        col()
                            .gap(px(theme::SPACE_SM))
                            .child(
                                div()
                                    .typ(theme::TypeRole::LabelLarge)
                                    .text_color(rgb(tokens.muted))
                                    .child(lib.detail_recent_14_days),
                            )
                            .child(
                                row()
                                    .w_full()
                                    .h(px(48.))
                                    .items_end()
                                    .gap(px(theme::SPACE_XS))
                                    .children(daily_bars.into_iter().map(|secs| {
                                        let active = secs > 0.0 && max_daily > 0.0;
                                        let bar_h = if active {
                                            6. + 42. * (secs / max_daily) as f32
                                        } else {
                                            4.
                                        };
                                        div()
                                            .flex_1()
                                            .h(px(bar_h))
                                            .rounded(px(3.))
                                            .bg(if active {
                                                rgba(fade_rgb(tokens.accent_fg, 0.85))
                                            } else {
                                                rgba(tokens.hairline)
                                            })
                                    })),
                            ),
                    ),
            )
            // Quick management actions
            .when(!self.demo, |d| {
                d.child(
                    col()
                        .gap(px(theme::SPACE_MD))
                        .child(
                            div()
                                .typ(theme::TypeRole::TitleMedium)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(tokens.text))
                                .child(lib.detail_quick_actions),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(theme::SPACE_MD))
                                .child(
                                    quick_action_tile(
                                        "detail-qa-run-settings",
                                        "sliders-horizontal",
                                        lib.run_settings_ellipsis,
                                        tokens,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_preview_sheet(
                                            PreviewSheet::RunSettings(index),
                                            cx,
                                        );
                                    })),
                                )
                                .child(
                                    quick_action_tile(
                                        "detail-qa-game-info",
                                        "wand-sparkles",
                                        lib.game_info_cover_ellipsis,
                                        tokens,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_game_info(index, cx);
                                    })),
                                )
                                .child(
                                    quick_action_tile(
                                        "detail-qa-gamedb",
                                        "cpu",
                                        lib.gamedb_recommended_ellipsis,
                                        tokens,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_game_info_tab(
                                            index,
                                            crate::metadata_editor::GameInfoTab::Organize,
                                            cx,
                                        );
                                    })),
                                )
                                .when(has_dir, |r| {
                                    r.child(
                                        quick_action_tile(
                                            "detail-qa-open-folder",
                                            "folder",
                                            lib.open_game_dir,
                                            tokens,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.command(
                                                crate::views::Command::OpenGameDirectory(index),
                                                cx,
                                            );
                                        })),
                                    )
                                })
                                .when(can_move, |r| {
                                    r.child(
                                        quick_action_tile(
                                            "detail-qa-move-bottle",
                                            "package",
                                            lib.move_to_bottle_ellipsis,
                                            tokens,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.command(crate::views::Command::Move(index), cx);
                                        })),
                                    )
                                })
                                .child(
                                    quick_action_tile(
                                        "detail-qa-tags",
                                        "tags",
                                        lib.edit_new_tag_ellipsis,
                                        tokens,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_game_tags_sheet(index, cx);
                                    })),
                                ),
                        ),
                )
            })
            .into_any_element()
    }

    fn detail_rating_row(
        &self,
        index: usize,
        tokens: DetailSurfaceTokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = self.game(index).and_then(|game| game.rating);
        let value = current.map_or(0, |rating| rating.min(10));
        let star = 20.;
        let mut stars = row().gap(px(theme::SPACE_XXS));
        for slot in 0..5_u8 {
            let covered = value.saturating_sub(slot * 2).min(2);
            let half = |id: usize, points: u8, left: f32| {
                div()
                    .id(("detail-rating", index * 32 + id))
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
                    .child(icon("star", star).text_color(rgba(tokens.star_empty)))
                    .child(
                        div()
                            .absolute()
                            .top(px(0.))
                            .left(px(0.))
                            .h(px(star))
                            .w(px(star * f32::from(covered) / 2.))
                            .overflow_hidden()
                            .child(
                                div()
                                    .w(px(star))
                                    .h(px(star))
                                    .child(icon("star", star).text_color(rgb(ACCENT))),
                            ),
                    )
                    .child(half(usize::from(slot) * 2, slot * 2 + 1, 0.))
                    .child(half(usize::from(slot) * 2 + 1, slot * 2 + 2, star / 2.)),
            );
        }
        row()
            .gap(px(theme::SPACE_LG))
            .items_center()
            .child(
                div()
                    .typ(theme::TypeRole::BodyMedium)
                    .text_color(rgb(tokens.muted))
                    .child(crate::i18n::s().library.rating),
            )
            .child(stars)
            .child(
                div()
                    .typ(theme::TypeRole::BodyMedium)
                    .text_color(rgb(tokens.muted))
                    .child(current.map_or_else(
                        || crate::i18n::s().library.unrated.to_owned(),
                        |rating| format!("{rating} / 10"),
                    )),
            )
            .into_any_element()
    }

    fn detail_play_status_control(
        &self,
        index: usize,
        tokens: DetailSurfaceTokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
                        "token_expired"
                            | "scope_missing_read"
                            | "scope_missing_write"
                            | "scope_missing"
                            | "email_unverified"
                    )
                });
        let label = current.map_or(lib.play_status_unset, |status| status.label());
        let symbol = current.map_or("bookmark", |status| status.icon_name());
        let view = cx.entity().downgrade();
        let menu_subject_id = subject_id.clone();
        let pill = Button::new(("detail-play-status-btn", index))
            .small()
            .ghost()
            .icon(icon(symbol, theme::ICON_SM).text_color(rgb(tokens.text)))
            .label(label)
            .text_color(rgb(tokens.text))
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
                    .child(icon("triangle-alert", 14.).text_color(rgb(theme::warning_fg())))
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
                    .child(icon("circle-alert", 14.).text_color(rgb(theme::warning_fg())))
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
                    .child(icon("cloud-upload", 14.).text_color(rgb(tokens.muted)))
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
                    .child(icon("cloud-check", 14.).text_color(rgb(tokens.muted)))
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

    fn detail_bangumi_conflict_bar(
        &self,
        index: usize,
        tokens: DetailSurfaceTokens,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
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
                .px(px(theme::SPACE_2XL))
                .py(px(theme::SPACE_MD))
                .rounded(px(RADIUS_MD))
                .bg(rgba(tokens.glass_elevated_bg))
                .border_1()
                .border_color(rgba(tokens.glass_border))
                .child(
                    row()
                        .items_center()
                        .gap(px(theme::SPACE_SM))
                        .child(
                            icon("triangle-alert", theme::ICON_SM)
                                .text_color(rgb(theme::warning_fg())),
                        )
                        .child(
                            div()
                                .typ(theme::TypeRole::BodyMedium)
                                .text_color(rgb(theme::warning_fg()))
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

    fn character_showcase_card_themed(
        &self,
        character: &crate::bridge::dto::CharacterDto,
        characters: &[crate::bridge::dto::CharacterDto],
        images: &std::collections::BTreeMap<String, String>,
        in_game_info: bool,
        tokens: Option<DetailSurfaceTokens>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let ordered = characters_in_display_order(characters, images);
        let total = ordered.len();
        let pos = ordered
            .iter()
            .position(|c| c.id == character.id)
            .unwrap_or(0);
        let prev_id = pos
            .checked_sub(1)
            .and_then(|i| ordered.get(i))
            .map(|c| c.id.clone());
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

        let card_surface = tokens.map_or(fade_rgb(theme::surface_container_low(), 1.0), |t| t.glass_elevated_bg);
        let card_border_c = tokens.map_or_else(theme::card_border, |t| t.glass_border);
        let divider_c = tokens.map_or_else(theme::divider, |t| t.hairline);
        let badge_bg_c = tokens.map_or_else(theme::badge_bg, |t| t.badge_bg);
        let portrait_bg_c = tokens.map_or_else(theme::portrait_bg, |t| t.portrait_bg);
        let text_c = tokens.map_or_else(theme::text, |t| t.text);
        let body_c = tokens.map_or_else(theme::subtext, |t| t.body);
        let muted_c = tokens.map_or_else(theme::muted_color, |t| t.muted);
        let accent_c = tokens.map_or(ACCENT, |t| t.accent_fg);
        let accent_bg_c = tokens.map_or_else(theme::accent_subtle_bg, |t| t.accent_chip_bg);
        let accent_border_c =
            tokens.map_or_else(theme::accent_subtle_border, |t| t.accent_chip_border);

        let portrait = match images.get(&character.id) {
            Some(path) => self
                .artwork_image(std::path::PathBuf::from(path))
                .w_full()
                .h_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => col()
                .size_full()
                .items_center()
                .justify_center()
                .gap(px(theme::SPACE_MD))
                .child(icon("user", theme::ICON_3XL).text_color(rgb(muted_c)))
                .child(
                    div()
                        .typ(theme::TypeRole::BodyMedium)
                        .text_color(rgb(muted_c))
                        .child(crate::i18n::s().library.no_portrait),
                )
                .into_any_element(),
        };

        let nav_bar = row()
            .justify_between()
            .items_center()
            .pb(px(theme::SPACE_LG))
            .border_b_1()
            .border_color(rgba(divider_c))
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
                        .rounded(px(RADIUS_SM))
                        .border_1()
                        .border_color(rgba(divider_c))
                        .bg(rgba(badge_bg_c))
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
                        .child(div().w(px(1.)).h(px(14.)).bg(rgba(divider_c)))
                        .child(
                            div()
                                .typ(theme::TypeRole::LabelLarge)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(muted_c))
                                .px(px(theme::SPACE_MD))
                                .child(format!("{} / {}", pos + 1, total)),
                        )
                        .child(div().w(px(1.)).h(px(14.)).bg(rgba(divider_c)))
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
            .rounded(px(RADIUS_LG))
            .bg(rgba(card_surface))
            .border_1()
            .border_color(rgba(card_border_c))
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
                                    .rounded(px(RADIUS_MD))
                                    .overflow_hidden()
                                    .bg(rgba(portrait_bg_c))
                                    .border_1()
                                    .border_color(rgba(card_border_c))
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
                                        .rounded(px(RADIUS_SM))
                                        .bg(rgba(badge_bg_c))
                                        .border_1()
                                        .border_color(rgba(card_border_c))
                                        .child(icon("mic", theme::ICON_SM).text_color(rgb(accent_c)))
                                        .child(
                                            div()
                                                .typ(theme::TypeRole::LabelLarge)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(accent_c))
                                                .child("CV"),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .typ(theme::TypeRole::BodyMedium)
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgb(text_c))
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
                                                    .text_color(rgb(text_c))
                                                    .child(character.name.clone()),
                                            )
                                            .when_some(role, |d, r| {
                                                d.child(
                                                    div()
                                                        .px(px(theme::SPACE_LG))
                                                        .py(px(theme::SPACE_XS))
                                                        .rounded_full()
                                                        .bg(rgba(accent_bg_c))
                                                        .border_1()
                                                        .border_color(rgba(accent_border_c))
                                                        .typ(theme::TypeRole::LabelLarge)
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(rgb(accent_c))
                                                        .child(r.to_owned()),
                                                )
                                            }),
                                    )
                                    .when_some(original_name, |d, orig| {
                                        d.child(
                                            div()
                                                .typ(theme::TypeRole::BodyLarge)
                                                .text_color(rgb(muted_c))
                                                .child(orig.to_owned()),
                                        )
                                    }),
                            )
                            .child(div().w_full().h(px(1.)).bg(rgba(divider_c)))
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
                                                    .bg(rgb(accent_c)),
                                            )
                                            .child(
                                                div()
                                                    .typ(theme::TypeRole::BodyMedium)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(muted_c))
                                                    .child(crate::i18n::s().library.character_bio),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .typ(theme::TypeRole::BodyLarge)
                                            .text_color(rgb(body_c))
                                            .line_height(relative(1.75))
                                            .child(summary),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn detail_character_cards(
        &self,
        characters: &[crate::bridge::dto::CharacterDto],
        images: &std::collections::BTreeMap<String, String>,
        open_game: Option<usize>,
        wrap_grid: bool,
        tokens: Option<DetailSurfaceTokens>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let selected_id = if open_game.is_some() {
            self.detail_character.as_deref()
        } else {
            self.game_info
                .as_ref()
                .and_then(|page| page.selected_character.as_deref())
        };
        let card_bg_c = tokens.map_or_else(theme::card_bg, |t| t.glass_bg);
        let card_sel_bg = tokens.map_or_else(theme::selected_bg, |t| t.tab_active_bg);
        let card_hover_bg = tokens.map_or_else(theme::hover_strong, |t| t.glass_hover);
        let card_border_c = tokens.map_or_else(theme::card_border, |t| t.glass_border);
        let card_sel_border = tokens.map_or(
            if theme::is_dark() {
                0xff891baa
            } else {
                0x00000038
            },
            |t| t.accent_chip_border,
        );
        let portrait_bg_c = tokens.map_or_else(theme::portrait_bg, |t| t.portrait_bg);
        let text_c = tokens.map_or_else(theme::text, |t| t.text);
        let muted_c = tokens.map_or_else(theme::muted_color, |t| t.muted);
        let accent_c = tokens.map_or_else(theme::accent_fg, |t| t.accent_fg);

        let mut container = if wrap_grid {
            row()
                .id("detail-character-grid")
                .w_full()
                .flex_wrap()
                .items_start()
                .gap(px(theme::SPACE_XL))
        } else {
            row()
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
                })
        };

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
                .rounded(px(RADIUS_SM))
                .overflow_hidden()
                .bg(rgba(portrait_bg_c))
                .border_1()
                .border_color(rgba(card_border_c))
                .child(match images.get(&character.id) {
                    Some(path) => CharacterPortrait {
                        path: path.into(),
                        muted_rgb: muted_c,
                    }
                    .into_any_element(),
                    None => character_portrait_placeholder(
                        crate::i18n::s().library.no_avatar,
                        muted_c,
                    ),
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
                            .bg(rgba(theme::role_chip_bg()))
                            .typ(theme::TypeRole::LabelMedium)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::role_chip_text()))
                            .child(r.to_owned()),
                    )
                });

            let mut info = col().flex_1().min_h_0().w_full().gap(px(theme::SPACE_XS));
            info = info.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .typ(theme::TypeRole::BodyLarge)
                    .text_color(rgb(text_c))
                    .truncate()
                    .child(character.name.clone()),
            );
            if let Some(orig) = original_name {
                info = info.child(
                    div()
                        .typ(theme::TypeRole::LabelLarge)
                        .text_color(rgb(muted_c))
                        .truncate()
                        .child(orig.to_owned()),
                );
            }
            if let Some(actor) = voice_actor {
                info = info.child(
                    row()
                        .gap(px(theme::SPACE_XS))
                        .items_center()
                        .child(icon("mic", theme::ICON_XS).text_color(rgb(accent_c)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .typ(theme::TypeRole::LabelLarge)
                                .text_color(rgb(accent_c))
                                .child(actor.to_owned()),
                        ),
                );
            }
            if let Some(summary) = summary {
                info = info.child(
                    div()
                        .mt(px(theme::SPACE_XXS))
                        .typ(theme::TypeRole::LabelLarge)
                        .text_color(rgb(muted_c))
                        .line_height(px(15.))
                        .overflow_hidden()
                        .line_clamp(2)
                        .child(summary),
                );
            }

            let card = col()
                .id(format!(
                    "detail-character:{}:{}",
                    if wrap_grid { "grid" } else { "strip" },
                    character.id
                ))
                .w(px(CHARACTER_CARD_WIDTH))
                .h(px(272.))
                .flex_shrink_0()
                .gap(px(theme::SPACE_MD))
                .p(px(CHARACTER_CARD_PADDING))
                .overflow_hidden()
                .rounded(px(RADIUS_MD))
                .border_1()
                .border_color(rgba(if is_selected {
                    card_sel_border
                } else {
                    card_border_c
                }))
                .bg(rgba(if is_selected {
                    card_sel_bg
                } else {
                    card_bg_c
                }))
                .cursor_pointer()
                .hover(move |style| {
                    style.bg(rgba(if is_selected {
                        card_sel_bg
                    } else {
                        card_hover_bg
                    }))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if open_game.is_some() {
                        if !wrap_grid {
                            // Clicking from the Overview preview strip jumps straight into the
                            // full Characters tab with the showcase card at the top.
                            this.detail_character = Some(id.clone());
                            this.detail_tab = DetailTab::Characters;
                            this.detail_scroll.set_offset(point(px(0.), px(0.)));
                        } else if this.detail_character.as_deref() == Some(id.as_str()) {
                            this.detail_character = None;
                        } else {
                            this.detail_character = Some(id.clone());
                            this.detail_scroll.set_offset(point(px(0.), px(0.)));
                        }
                    }
                    if let Some(page) = this.game_info.as_mut() {
                        page.selected_character = Some(id.clone());
                    }
                    cx.notify();
                }))
                .child(portrait_frame)
                .child(info);
            container = container.child(card);
        }
        container.into_any_element()
    }

    fn detail_tags_section(
        &self,
        index: usize,
        tokens: DetailSurfaceTokens,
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
                summary = summary.child(
                    div()
                        .typ(theme::TypeRole::BodyMedium)
                        .text_color(rgb(tokens.muted))
                        .child(crate::i18n::s().library.no_tags),
                );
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
                            .bg(rgba(tokens.accent_chip_bg))
                            .border_1()
                            .border_color(rgba(tokens.accent_chip_border))
                            .typ(theme::TypeRole::LabelLarge)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(tokens.accent_fg))
                            .cursor_pointer()
                            .hover(move |s| s.bg(rgba(tokens.accent_chip_hover)))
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
                        div()
                            .typ(theme::TypeRole::LabelLarge)
                            .text_color(rgb(tokens.muted))
                            .child(format!("+{}", game.tags.len() - PREVIEW_LIMIT)),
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
                .rounded(px(RADIUS_LG))
                .bg(rgba(tokens.glass_bg))
                .border_1()
                .border_color(rgba(tokens.glass_border))
                .cursor_pointer()
                .hover(move |s| s.bg(rgba(tokens.glass_hover)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.detail_tags_expanded = true;
                    cx.notify();
                }))
                .child(
                    row()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(theme::SPACE_SM))
                        .child(icon("tag", theme::ICON_MD).text_color(rgb(tokens.accent_fg)))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(tokens.text))
                                .child(crate::i18n::s().library.tab_tags),
                        ),
                )
                .child(summary)
                .child(
                    row()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(theme::SPACE_XS))
                        .child(
                            div()
                                .typ(theme::TypeRole::LabelLarge)
                                .text_color(rgb(tokens.muted))
                                .child(if game.tags.is_empty() {
                                    crate::i18n::s().common.add
                                } else {
                                    crate::i18n::s().common.edit
                                }),
                        )
                        .child(icon("chevron-right", theme::ICON_MD).text_color(rgb(tokens.muted))),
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
            tags_row = tags_row.child(
                div()
                    .typ(theme::TypeRole::BodyMedium)
                    .text_color(rgb(tokens.muted))
                    .child(crate::i18n::s().library.no_tags),
            );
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
                        .bg(rgba(tokens.accent_chip_bg))
                        .border_1()
                        .border_color(rgba(tokens.accent_chip_border))
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgba(tokens.accent_chip_hover)))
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
                                .text_color(rgb(tokens.accent_fg))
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
                                .hover(move |s| s.bg(rgba(tokens.glass_active)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_game_tag(index, &tag_remove, cx);
                                    cx.stop_propagation();
                                }))
                                .child(icon("x", theme::ICON_XS).text_color(rgb(tokens.accent_fg))),
                        ),
                );
            }
        }

        glass_card(tokens)
            .gap(px(theme::SPACE_XL))
            .p(px(theme::SPACE_2XL))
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
                            .child(icon("tag", theme::ICON_MD).text_color(rgb(tokens.accent_fg)))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(tokens.text))
                                    .child(crate::i18n::s().library.tab_tags),
                            )
                            .child(
                                icon("chevron-down", theme::ICON_MD).text_color(rgb(tokens.muted)),
                            ),
                    )
                    .child(
                        row()
                            .items_center()
                            .gap(px(theme::SPACE_MD))
                            .child(
                                div()
                                    .typ(theme::TypeRole::LabelLarge)
                                    .text_color(rgb(tokens.muted))
                                    .child(crate::i18n::s().library.tag_quick_hint),
                            )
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
                quick = quick.child(
                    div()
                        .typ(theme::TypeRole::LabelLarge)
                        .text_color(rgb(tokens.muted))
                        .child(crate::i18n::s().library.quick_add_prefix),
                );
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
/// appear on dedicated detail-panel action rows.
fn strip_trailing_ellipsis(label: &str) -> &str {
    label
        .trim_end_matches("...")
        .trim_end_matches('…')
        .trim_end()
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
            assert!(matches!(
                character_portrait_fit(width, height),
                ObjectFit::Cover
            ));
        }
    }

    #[test]
    fn full_body_and_extremely_tall_artwork_remains_complete() {
        for (width, height) in [(400, 650), (300, 1200), (1, 10000)] {
            assert!(matches!(
                character_portrait_fit(width, height),
                ObjectFit::Contain
            ));
        }
    }

    #[test]
    fn wide_artwork_remains_complete() {
        for (width, height) in [(800, 400), (10000, 1)] {
            assert!(matches!(
                character_portrait_fit(width, height),
                ObjectFit::Contain
            ));
        }
    }

    #[test]
    fn crop_limit_applies_in_both_directions() {
        // The drawable viewport is 140 × 142. These retain exactly 80%.
        for (width, height) in [(112, 142), (175, 142)] {
            assert!(matches!(
                character_portrait_fit(width, height),
                ObjectFit::Cover
            ));
        }
        for (width, height) in [(111, 142), (176, 142)] {
            assert!(matches!(
                character_portrait_fit(width, height),
                ObjectFit::Contain
            ));
        }
    }

    #[test]
    fn missing_dimensions_never_trigger_cropping() {
        for (width, height) in [(0, 0), (0, 400), (400, 0), (-1, 400), (400, -1)] {
            assert!(matches!(
                character_portrait_fit(width, height),
                ObjectFit::Contain
            ));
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
        assert_eq!(
            ordered
                .iter()
                .map(|character| character.id.as_str())
                .collect::<Vec<_>>(),
            ["first", "second", "missing", "failed"]
        );
    }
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
        assert_eq!(
            clean_synopsis_bbcode(input),
            "[Note] Chapter 1 [2026]\nSecret"
        );
    }

    #[test]
    fn strip_trailing_ellipsis_trims_ascii_and_unicode() {
        assert_eq!(strip_trailing_ellipsis("运行设置..."), "运行设置");
        assert_eq!(strip_trailing_ellipsis("Run Settings…"), "Run Settings");
        assert_eq!(strip_trailing_ellipsis("Launch"), "Launch");
    }
}
