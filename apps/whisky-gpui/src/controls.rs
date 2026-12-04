//! Small shared widgets used by more than one surface.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui_kit::component::Icon;
use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{prelude::*, *};
use crate::theme;


/// Wraps a `Button` so it receives focus once on mount without stealing focus
/// back on subsequent re-renders, allowing keyboard Tab navigation afterward.
#[derive(gpui_kit::IntoElement)]
pub(crate) struct AutoFocusButton {
    id: ElementId,
    button: Button,
    active: bool,
}

impl AutoFocusButton {
    pub(crate) fn new(id: impl Into<ElementId>, button: Button) -> Self {
        Self {
            id: id.into(),
            button,
            active: true,
        }
    }

    pub(crate) fn when_focusable(mut self, active: bool) -> Self {
        self.active = active;
        self
    }
}

impl RenderOnce for AutoFocusButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.active {
            let focused_once = window.use_keyed_state(
                (self.id.clone(), "auto-focused"),
                cx,
                |_, _| std::cell::Cell::new(false),
            );
            if !focused_once.read(cx).replace(true) {
                let button_id = self.id.clone();
                // Match `gpui-fast`'s stateless `ViewElement<Button>` ID scope so
                // `AutoFocusButton` focuses the exact `FocusHandle` created by `Button`.
                let focus_handle = window.with_id(
                    ElementId::Name(std::any::type_name::<Button>().into()),
                    |window| {
                        window
                            .use_keyed_state(button_id, cx, |_, cx| cx.focus_handle())
                            .read(cx)
                            .clone()
                    },
                );
                window.focus(&focus_handle, cx);
            }
        }
        self.button
    }
}

/// Wires a persisted `FocusHandle` and focus ring directly onto a `Stateful<Div>`,
/// preserving builder chaining (such as `.context_menu(...)`) while making the
/// element join `Tab` navigation and activate `on_click` on `Enter` / `Space`.
pub(crate) fn track_key_focus(
    el: Stateful<Div>,
    id: impl Into<ElementId>,
    tab_index: isize,
    ring_color: u32,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let focus_handle = window
        .use_keyed_state((id.into(), "focus-handle"), cx, |_, cx| {
            cx.focus_handle().tab_stop(true).tab_index(tab_index)
        })
        .read(cx)
        .clone();
    el.track_focus(&focus_handle)
        .focus_visible(move |s| focus_ring_style(s, ring_color))
}

/// Wraps any `Stateful<Div>` with a persisted `FocusHandle`, Tab order, and an
/// accessible focus border for keyboard navigation and `Enter`/`Space` activation.
#[derive(gpui_kit::IntoElement)]
pub(crate) struct FocusableControl {
    id: ElementId,
    inner: Stateful<Div>,
    tab_index: isize,
    tab_stop: bool,
    ring_color: u32,
    auto_focus_key: Option<ElementId>,
}

impl FocusableControl {
    pub(crate) fn new(id: impl Into<ElementId>, inner: Stateful<Div>) -> Self {
        Self {
            id: id.into(),
            inner,
            tab_index: 0,
            tab_stop: true,
            ring_color: theme::focus_ring(),
            auto_focus_key: None,
        }
    }

    pub(crate) fn tab_index(mut self, tab_index: isize) -> Self {
        self.tab_index = tab_index;
        self
    }

    pub(crate) fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.tab_stop = tab_stop;
        self
    }

    /// Uses a translucent white ring suitable for solid orange primary buttons.
    pub(crate) fn light_ring(mut self) -> Self {
        self.ring_color = 0xffffff;
        self
    }

    /// Requests focus once per distinct `key` mount (e.g. a dialog or detail generation).
    pub(crate) fn auto_focus_key(mut self, key: impl Into<ElementId>) -> Self {
        self.auto_focus_key = Some(key.into());
        self
    }
}

impl Styled for FocusableControl {
    fn style(&mut self) -> &mut StyleRefinement {
        self.inner.style()
    }
}

impl RenderOnce for FocusableControl {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus_handle = window
            .use_keyed_state((self.id.clone(), "focus-handle"), cx, |_, cx| {
                cx.focus_handle()
                    .tab_stop(self.tab_stop)
                    .tab_index(self.tab_index)
            })
            .read(cx)
            .clone();
        if let Some(auto_key) = self.auto_focus_key {
            let focused_once =
                window.use_keyed_state(auto_key, cx, |_, _| std::cell::Cell::new(false));
            if !focused_once.read(cx).replace(true) {
                window.focus(&focus_handle, cx);
            }
        }
        let ring_color = self.ring_color;
        self.inner
            .track_focus(&focus_handle)
            .focus_visible(move |s| focus_ring_style(s, ring_color))
    }
}

pub(crate) trait FocusableExt {
    fn key_focus(self, id: impl Into<ElementId>) -> FocusableControl;
}

impl FocusableExt for Stateful<Div> {
    fn key_focus(self, id: impl Into<ElementId>) -> FocusableControl {
        FocusableControl::new(id, self)
    }
}

pub(crate) fn row() -> Div {
    div().flex().items_center()
}
pub(crate) fn col() -> Div {
    div().flex().flex_col()
}

// MARK: - Material Design 3 interaction state layers

/// Material 3 state layers for a clickable surface.
///
/// M3 stacks a stronger state layer for press on top of hover, so a press
/// reads as a distinct step rather than a repeat of hover. Focus is handled
/// separately by [`FocusableControl`], which only paints a ring for keyboard
/// navigation.
pub(crate) trait InteractiveExt: Sized {
    /// Hover and pressed layers for an unselected surface.
    fn interactive(self) -> Self;
    /// Hover and pressed layers for a surface that is already selected.
    fn interactive_selected(self) -> Self;
    /// Hover and pressed layers for a surface tinted with an accent hue.
    fn interactive_accent(self) -> Self;
}

impl InteractiveExt for Stateful<Div> {
    fn interactive(self) -> Self {
        self.hover(|s| s.bg(rgba(theme::hover())))
            .active(|s| s.bg(rgba(theme::pressed())))
    }

    fn interactive_selected(self) -> Self {
        self.hover(|s| s.bg(rgba(theme::hover_strong())))
            .active(|s| s.bg(rgba(theme::pressed())))
    }

    fn interactive_accent(self) -> Self {
        self.hover(|s| s.bg(rgba(theme::accent_subtle_hover())))
            .active(|s| s.bg(rgba(theme::pressed_selected())))
    }
}

/// The M3 focus-visible ring: a 2dp ring in the focus hue plus a translucent
/// halo spread outside it, so focus never reads as a border change on the
/// component itself.
fn focus_ring_style(s: StyleRefinement, ring: u32) -> StyleRefinement {
    s.border_2()
        .border_color(rgb(ring))
        .shadow(vec![gpui_kit::base::box_shadow(
            px(0.),
            px(0.),
            px(0.),
            px(3.),
            rgba(theme::focus_halo()).into(),
        )])
}

pub(crate) fn icon(name: &str, size: f32) -> Icon {
    Icon::default()
        .path(format!("icons/{name}.svg"))
        .size(px(size))
        .flex_shrink_0()
}
pub(crate) fn muted(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(theme::type_size(theme::TypeRole::BodyMedium)))
        .text_color(rgb(theme::muted_color()))
        .child(text.into())
}
pub(crate) fn gradient(top: u32, bottom: u32) -> Background {
    linear_gradient(
        180.,
        linear_color_stop(rgba(top), 0.),
        linear_color_stop(rgba(bottom), 1.),
    )
}

/// Two-stop linear gradient.
///
/// Prefer [`energy_gradient_fill`] for the hue-shifted Energy gradients: GPUI's
/// `Background` carries exactly two colour stops, so a hand-picked middle hue
/// cannot be expressed here. This helper remains for fades between a surface
/// and transparency.
pub(crate) fn energy_gradient(angle_deg: f32, start: u32, end: u32) -> Background {
    linear_gradient(
        angle_deg,
        linear_color_stop(rgba(start), 0.),
        linear_color_stop(rgba(end), 1.),
    )
}

/// Three-stop hue-shifted gradient, rendered as an absolutely positioned fill
/// for the caller's `relative()` container.
///
/// The gradient is split at its middle stop into two adjacent halves, each a
/// two-stop gradient — piecewise linear, so the result is identical to a true
/// three-stop gradient. The container is painted with the middle colour so a
/// sub-pixel seam between the halves can never show through.
///
/// `angle_deg` must be `0`, `90` or `180`; any other angle falls back to a
/// straight two-stop blend of the endpoints.
pub(crate) fn energy_gradient_fill(angle_deg: f32, stops: &[theme::Stop; 3]) -> Div {
    let [(first, _), (middle, _), (last, _)] = *stops;
    if !matches!(angle_deg as i32, 0 | 90 | 180) {
        return div()
            .absolute()
            .size_full()
            .bg(energy_gradient(angle_deg, first, last));
    }
    let left = linear_gradient(
        angle_deg,
        linear_color_stop(rgba(first), 0.),
        linear_color_stop(rgba(middle), 1.),
    );
    let right = linear_gradient(
        angle_deg,
        linear_color_stop(rgba(middle), 0.),
        linear_color_stop(rgba(last), 1.),
    );
    // `0` runs bottom-to-top, so the first stop belongs in the lower half.
    let (head, tail) = if angle_deg as i32 == 0 {
        (right, left)
    } else {
        (left, right)
    };
    let mut fill = div().absolute().size_full().bg(rgba(middle));
    fill = if angle_deg as i32 == 90 {
        fill.flex()
            .child(div().flex_1().h_full().bg(head))
            .child(div().flex_1().h_full().bg(tail))
    } else {
        fill.flex()
            .flex_col()
            .child(div().flex_1().w_full().bg(head))
            .child(div().flex_1().w_full().bg(tail))
    };
    fill
}

// MARK: - Material Design 3 type scale

/// Applies a Material Design 3 type role to any text-bearing element.
///
/// Size only: weight stays with the call site, because most surfaces choose a
/// weight to express state (selected vs. unselected) rather than role. Use
/// [`TypeExt::typ_leading`] for multi-line prose, which is the only place a
/// role's line height should change layout.
pub(crate) trait TypeExt: Sized + Styled {
    fn typ(self, role: theme::TypeRole) -> Self;

    /// Applies the role's size and line height. Reserve this for wrapping
    /// text; single-line chips and badges must keep their content-driven
    /// height.
    fn typ_leading(self, role: theme::TypeRole) -> Self {
        self.typ(role)
            .line_height(relative(theme::type_leading(role)))
    }
}

impl TypeExt for Div {
    fn typ(self, role: theme::TypeRole) -> Self {
        self.text_size(px(theme::type_size(role)))
    }
}

impl TypeExt for Stateful<Div> {
    fn typ(self, role: theme::TypeRole) -> Self {
        self.text_size(px(theme::type_size(role)))
    }
}

/// Four-stage conversational cadence for AI-assisted surfaces (Google AI Era
/// visual language): idle standby, listening/capturing, active reasoning, and
/// ready/receding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnergyState {
    Idle,
    Listening,
    Thinking,
    Ready,
}

/// Luminous hue-shifted accent ribbon placed at the top edge of AI surfaces
/// while active, receding cleanly when idle so content stays primary.
pub(crate) fn energy_ribbon(height: f32, intelligence_spectrum: bool) -> Div {
    let stops = if intelligence_spectrum {
        theme::energy_intelligence_gradient()
    } else {
        theme::energy_malt_gradient()
    };
    div()
        .relative()
        .w_full()
        .h(px(height))
        .rounded_full()
        .overflow_hidden()
        .child(energy_gradient_fill(90., &stops))
}

/// How long one breath of an active energy surface takes.
const ENERGY_PULSE_PERIOD: Duration = Duration::from_millis(2400);

/// Breathing phase for an active AI energy surface, in `0..=1`.
///
/// The Google AI-era cadence is "motion illuminates the surface": a listening
/// or reasoning surface should read as alive without animating for decoration.
/// The phase comes from the wall clock rather than stored state, and
/// `request_animation_frame` keeps the surface repainting while it breathes.
/// Returns a steady `1.0` when the OS asks for reduced motion.
pub(crate) fn energy_pulse(id: impl Into<ElementId>, window: &mut Window, cx: &mut App) -> f32 {
    if cx.reduce_motion() {
        return 1.0;
    }
    let started = *window
        .use_keyed_state((id.into(), "energy-pulse"), cx, |_, cx| {
            cx.background_executor().now()
        })
        .read(cx);
    window.request_animation_frame();
    let elapsed = cx
        .background_executor()
        .now()
        .saturating_duration_since(started);
    let phase = elapsed.as_secs_f32() / ENERGY_PULSE_PERIOD.as_secs_f32();
    0.5 + 0.5 * (phase * std::f32::consts::TAU).sin()
}

/// Material 3 capsule conveying the current AI Energy cadence state.
///
/// `Idle` and `Ready` are the receded states: they hold still, because energy
/// should step back once the assistant is no longer working. `Listening` and
/// `Thinking` breathe — the former slowly, as presence gathering, the latter
/// faster, as processing.
pub(crate) fn energy_status_pill(
    id: impl Into<ElementId>,
    state: EnergyState,
    label: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let pulse = match state {
        EnergyState::Idle | EnergyState::Ready => 1.0,
        EnergyState::Listening | EnergyState::Thinking => energy_pulse(id, window, cx),
    };
    // `Thinking` breathes twice as fast as `Listening` by folding the phase.
    let pulse = if state == EnergyState::Thinking {
        0.5 + 0.5 * (pulse * 2. - 1.).abs()
    } else {
        pulse
    };
    let breath = 0.55 + 0.45 * pulse;
    match state {
        EnergyState::Idle => row()
            .flex_shrink_0()
            .gap(px(theme::SPACE_SM))
            .px(px(theme::SPACE_LG))
            .py(px(theme::SPACE_XS))
            .rounded_full()
            .bg(rgba(theme::badge_bg()))
            .child(icon("sparkles", theme::ICON_XS).text_color(rgb(theme::muted_color())))
            .child(
                div()
                    .typ(theme::TypeRole::LabelLarge)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::badge_text()))
                    .child(label.into()),
            ),
        EnergyState::Listening => row()
            .flex_shrink_0()
            .gap(px(theme::SPACE_SM))
            .px(px(theme::SPACE_LG))
            .py(px(theme::SPACE_XS))
            .rounded_full()
            .bg(rgba(theme::energy_surface_bg()))
            .border_1()
            .border_color(rgba(theme::energy_surface_border()))
            .child(
                div()
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(theme::energy_cyan()))
                    .opacity(breath),
            )
            .child(
                div()
                    .typ(theme::TypeRole::LabelLarge)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::energy_violet()))
                    .child(label.into()),
            ),
        EnergyState::Thinking => row()
            .flex_shrink_0()
            .gap(px(theme::SPACE_SM))
            .px(px(theme::SPACE_LG))
            .py(px(theme::SPACE_XS))
            .rounded_full()
            .bg(rgba(theme::energy_surface_bg()))
            .border_1()
            .border_color(rgba(theme::energy_surface_border()))
            .child(
                icon("sparkles", theme::ICON_XS)
                    .text_color(rgb(theme::energy_spark()))
                    .opacity(breath),
            )
            .child(Spinner::new().with_size(px(10.)))
            .child(
                div()
                    .typ(theme::TypeRole::LabelLarge)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::energy_violet()))
                    .child(label.into()),
            ),
        EnergyState::Ready => row()
            .flex_shrink_0()
            .gap(px(theme::SPACE_SM))
            .px(px(theme::SPACE_LG))
            .py(px(theme::SPACE_XS))
            .rounded_full()
            .bg(rgba(theme::installed_bg()))
            .child(icon("check", theme::ICON_XS).text_color(rgb(theme::installed_fg())))
            .child(
                div()
                    .typ(theme::TypeRole::LabelLarge)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::installed_fg()))
                    .child(label.into()),
            ),
    }
}

/// Active AI processing banner: muted M3 tonal container crowned by a luminous
/// hue-shifted energy ribbon, clearly distinguishing AI intelligence work from
/// generic IO/runtime loading.
pub(crate) fn energy_banner(label: impl Into<SharedString>) -> Div {
    col()
        .overflow_hidden()
        .rounded(px(theme::RADIUS_SM))
        .bg(rgba(theme::energy_surface_bg()))
        .border_1()
        .border_color(rgba(theme::energy_surface_border()))
        .child(energy_ribbon(2.5, true))
        .child(
            row()
                .gap(px(theme::SPACE_MD))
                .px(px(theme::SPACE_XL))
                .py(px(theme::SPACE_MD))
                .child(icon("sparkles", theme::ICON_SM).text_color(rgb(theme::energy_spark())))
                .child(Spinner::new().with_size(px(12.)))
                .child(
                    div()
                        .typ(theme::TypeRole::BodyMedium)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme::text()))
                        .child(label.into()),
                ),
        )
}

pub(crate) fn text_tip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tooltip::new(text.clone())).into()
}

pub(crate) fn badge(name: &str, text: impl Into<SharedString>) -> Div {
    row()
        .gap(px(theme::SPACE_SM))
        .px(px(theme::SPACE_LG))
        .py(px(theme::SPACE_XS))
        .rounded_full()
        .bg(rgba(theme::badge_bg()))
        .typ(theme::TypeRole::LabelLarge)
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme::badge_text()))
        .child(icon(name, theme::ICON_SM))
        .child(text.into())
}
pub(crate) fn round_button(id: &'static str, name: &str) -> Stateful<Div> {
    row()
        .id(id)
        .justify_center()
        .size(px(34.))
        .rounded_full()
        .bg(rgba(theme::round_btn_bg()))
        .border_1()
        .border_color(rgba(theme::round_btn_border()))
        .cursor_pointer()
        .hover(|s| s.bg(rgba(theme::round_btn_hover())))
        .child(icon(name, theme::ICON_LG))
}

/// Running indicator: the status pill's live dot inside the existing badge
/// capsule. No new art — the dot is the bridge pill's, the capsule is `badge`.
pub(crate) fn live_badge(text: impl Into<SharedString>) -> Div {
    row()
        .flex_shrink_0()
        .gap(px(theme::SPACE_SM))
        .px(px(theme::SPACE_LG))
        .py(px(theme::SPACE_XS))
        .rounded_full()
        .bg(rgba(theme::art_chip_bg()))
        .child(div().size(px(6.)).rounded_full().bg(rgb(theme::live_dot())))
        .child(
            div()
                .typ(theme::TypeRole::LabelMedium)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme::live_dot()))
                .child(text.into()),
        )
}

/// Pre-launch phase: the toolkit spinner plus the phase name, same capsule.
pub(crate) fn phase_badge(label: impl Into<SharedString>) -> Div {
    row()
        .flex_shrink_0()
        .gap(px(theme::SPACE_SM))
        .px(px(theme::SPACE_LG))
        .py(px(theme::SPACE_XS))
        .rounded_full()
        .bg(rgba(theme::art_chip_bg()))
        .child(Spinner::new().with_size(px(10.)))
        .child(
            div()
                .typ(theme::TypeRole::LabelMedium)
                .text_color(rgb(theme::text()))
                .child(label.into()),
        )
}

pub(crate) fn selectable_pill(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id = id.into();
    let pill = row()
        .id(id.clone())
        .gap(px(theme::SPACE_SM))
        .px(px(theme::SPACE_XL))
        .py(px(theme::SPACE_SM))
        .rounded_full()
        .bg(rgba(if active {
            theme::accent_subtle_bg()
        } else {
            theme::card_bg()
        }))
        .border_1()
        .border_color(rgba(if active {
            theme::accent_subtle_border()
        } else {
            theme::card_border()
        }))
        .when(active, |d| {
            d.child(icon("check", theme::ICON_SM).text_color(rgb(theme::accent_fg())))
        })
        .child(
            div()
                .typ(theme::TypeRole::BodyMedium)
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(rgb(if active {
                    theme::accent_fg()
                } else {
                    theme::text()
                }))
                .child(label.into()),
        );
    if disabled {
        pill.opacity(0.5).into_any_element()
    } else {
        pill.cursor_pointer()
            .hover(|s| if active { s } else { s.bg(rgba(theme::hover())) })
            .on_click(on_click)
            .key_focus(id)
            .into_any_element()
    }
}

pub(crate) fn tag_badge_subtle(label: impl Into<SharedString>) -> Div {
    div()
        .flex_shrink_0()
        .max_w(px(120.))
        .px(px(theme::SPACE_MD))
        .py(px(theme::SPACE_XXS))
        .rounded(px(theme::RADIUS_XS))
        .bg(rgba(theme::card_bg()))
        .border_1()
        .border_color(rgba(theme::card_border()))
        .typ(theme::TypeRole::LabelMedium)
        .line_height(px(14.))
        .text_color(rgb(theme::muted_color()))
        .truncate()
        .child(label.into())
}

pub(crate) fn tag_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    count: Option<usize>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let id = id.into();
    let chip = row()
        .id(id.clone())
        .flex_shrink_0()
        .items_center()
        .gap(px(theme::SPACE_SM))
        .h(px(26.))
        .px(px(theme::SPACE_LG))
        .rounded_full()
        .bg(rgba(if active {
            theme::accent_subtle_bg()
        } else {
            theme::card_bg()
        }))
        .border_1()
        .border_color(rgba(if active {
            theme::accent_subtle_border()
        } else {
            theme::card_border()
        }))
        .cursor_pointer()
        .hover(|s| if active { s } else { s.bg(rgba(theme::hover())) })
        .on_click(on_click)
        .child(
            div()
                .typ(theme::TypeRole::LabelLarge)
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(rgb(if active {
                    theme::accent_fg()
                } else {
                    theme::text()
                }))
                .child(label.into()),
        )
        .when_some(count, |d, count| {
            d.child(
                div()
                    .typ(theme::TypeRole::LabelMedium)
                    .text_color(rgb(if active {
                        theme::accent_fg()
                    } else {
                        theme::muted_color()
                    }))
                    .child(count.to_string()),
            )
        })
        .key_focus(id);
    chip.into_any_element()
}

// MARK: - Material Design 3 navigation

/// One Material 3 Navigation Drawer pill row.
///
/// The active item gets a full-pill tonal indicator with an accent border; every
/// row carries the M3 hover and pressed state layers. `count` renders the
/// trailing badge when present.
pub(crate) fn nav_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    symbol: &str,
    icon_color: u32,
    count: Option<usize>,
    selected: bool,
) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(36.))
        .px(px(theme::SPACE_2XL))
        .gap(px(theme::SPACE_LG))
        .rounded_full()
        .bg(if selected {
            rgba(theme::accent_subtle_bg())
        } else {
            rgba(0x00000000)
        })
        .border_1()
        .border_color(if selected {
            rgba(theme::accent_subtle_border())
        } else {
            rgba(0x00000000)
        })
        .cursor_pointer()
        .when(selected, |d| d.interactive_accent())
        .when(!selected, |d| d.interactive())
        .child(icon(symbol, theme::ICON_LG).text_color(rgb(icon_color)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .typ(theme::TypeRole::BodyLarge)
                .font_weight(if selected {
                    FontWeight::BOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(rgb(if selected {
                    theme::text()
                } else {
                    theme::subtext()
                }))
                .child(label.into()),
        )
        .when_some(count, |d, count| {
            d.child(
                div()
                    .px(px(theme::SPACE_MD))
                    .py(px(theme::SPACE_XXS))
                    .rounded_full()
                    .bg(rgba(if selected {
                        theme::badge_bg()
                    } else {
                        0x00000000
                    }))
                    .typ(theme::TypeRole::LabelLarge)
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(if selected {
                        theme::accent_fg()
                    } else {
                        theme::muted_color()
                    }))
                    .child(count.to_string()),
            )
        })
}

// MARK: - Material Design 3 dialog

/// M3 dialog header height. One value for every dialog, so a header never
/// drifts between surfaces.
pub(crate) const DIALOG_HEADER_HEIGHT: f32 = 48.;

/// The shared modal shell: scrim, optional click-to-dismiss layer, and a
/// centred card on `surfaceContainerLow` at the extra-large radius.
///
/// Every dialog in the app goes through this, so the scrim, card elevation and
/// corner radius cannot drift apart. `decorate` receives the card so a dialog
/// can add its own key handling or extra styling before its content is added.
pub(crate) fn dialog_frame(
    card_id: impl Into<ElementId>,
    dismiss_id: impl Into<ElementId>,
    card_size: (f32, f32),
    viewport: (f32, f32),
    on_dismiss: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    decorate: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
) -> Div {
    dialog_shell(
        card_id,
        card_size,
        viewport,
        Some((dismiss_id.into(), Box::new(on_dismiss))),
        decorate,
    )
}

/// A modal that cannot be dismissed by clicking the scrim, because it is
/// waiting on a decision the user has to make explicitly.
pub(crate) fn dialog_frame_pinned(
    card_id: impl Into<ElementId>,
    card_size: (f32, f32),
    viewport: (f32, f32),
    decorate: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
) -> Div {
    dialog_shell(card_id, card_size, viewport, None, decorate)
}

type DismissHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

fn dialog_shell(
    card_id: impl Into<ElementId>,
    card_size: (f32, f32),
    viewport: (f32, f32),
    dismiss: Option<(ElementId, DismissHandler)>,
    decorate: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
) -> Div {
    let (card_w, card_h) = card_size;
    let (width, height) = viewport;
    let mut shell = div()
        .absolute()
        .inset_0()
        .occlude()
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        .bg(rgba(theme::overlay()));
    if let Some((id, on_dismiss)) = dismiss {
        shell = shell.child(div().id(id).absolute().inset_0().on_click(on_dismiss));
    }
    let card = decorate(
        col()
            .id(card_id)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(card_w))
            .rounded(px(theme::RADIUS_XL))
            .overflow_hidden()
            .bg(rgb(theme::surface_container_low()))
            .border_1()
            .border_color(rgba(theme::card_border()))
            .shadow_xl(),
    );
    // A zero height means the dialog is sized by its content, so it is centred
    // by layout rather than by a computed offset.
    let stage = div().absolute().inset_0();
    shell.child(if card_h > 0. {
        stage.child(
            card.absolute()
                .left(px((width - card_w) / 2.))
                .top(px((height - card_h) / 2.))
                .h(px(card_h)),
        )
    } else {
        stage
            .flex()
            .items_center()
            .justify_center()
            .child(card)
    })
}

/// Dialog header row: title on the left, trailing actions appended by the
/// caller.
pub(crate) fn dialog_header(title: impl Into<SharedString>) -> Div {
    row()
        .flex_shrink_0()
        .h(px(DIALOG_HEADER_HEIGHT))
        .px(px(theme::SPACE_2XL))
        .gap(px(theme::SPACE_XL))
        .border_b_1()
        .border_color(rgba(theme::surface_border()))
        .child(
            div()
                .flex_1()
                .typ(theme::TypeRole::TitleMedium)
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
}

/// The standard dialog close affordance.
pub(crate) fn dialog_close_button(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(icon("x", theme::ICON_MD))
        .tooltip(crate::i18n::s().common.close_esc)
}

/// Dialog footer row: trailing actions, separated from the body by a divider.
pub(crate) fn dialog_footer() -> Div {
    row()
        .flex_shrink_0()
        .justify_end()
        .gap(px(theme::SPACE_MD))
        .px(px(theme::SPACE_3XL))
        .py(px(theme::SPACE_2XL))
        .border_t_1()
        .border_color(rgba(theme::surface_border()))
}

// MARK: - Material Design 3 card

/// M3 card surface: `surfaceContainerLow`, hairline border, medium radius.
pub(crate) fn card() -> Div {
    div()
        .rounded(px(theme::RADIUS_MD))
        .bg(rgb(theme::surface_container_low()))
        .border_1()
        .border_color(rgba(theme::card_border()))
}

/// A titled card section: heading, optional subtitle, then body content.
pub(crate) fn section_card(
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    body: impl IntoElement,
) -> Div {
    col()
        .p(px(theme::SPACE_3XL))
        .gap(px(theme::SPACE_XL))
        .rounded(px(theme::RADIUS_MD))
        .bg(rgb(theme::surface_container_low()))
        .border_1()
        .border_color(rgba(theme::card_border()))
        .child(
            col()
                .gap(px(theme::SPACE_XS))
                .child(
                    div()
                        .typ(theme::TypeRole::TitleMedium)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::text()))
                        .child(title.into()),
                )
                .when_some(subtitle, |d, sub| {
                    d.child(muted(sub).line_height(relative(1.4)))
                }),
        )
        .child(body)
}

/// M3 capsule badge: a tinted, non-interactive label. Used for status, source
/// and category markers, which all share one shape.
pub(crate) fn pill_badge(
    label: impl Into<SharedString>,
    bg_rgba: u32,
    fg_rgb: u32,
    border_rgba: Option<u32>,
) -> Div {
    let badge = row()
        .flex_shrink_0()
        .px(px(theme::SPACE_LG))
        .py(px(theme::SPACE_XS))
        .rounded_full()
        .bg(rgba(bg_rgba))
        .typ(theme::TypeRole::LabelLarge)
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(fg_rgb))
        .child(label.into());
    match border_rgba {
        Some(border) => badge.border_1().border_color(rgba(border)),
        None => badge,
    }
}

/// Hairline separator between rows inside a card.
pub(crate) fn divider_line() -> Div {
    div().w_full().h(px(1.)).bg(rgba(theme::divider()))
}

// MARK: - Material Design 3 chips and tabs

/// Chip geometry shared by every chip in the app. M3 chips are full-radius
/// capsules at a fixed 26dp height, so a chip's shape never depends on which
/// surface it sits on.
pub(crate) fn chip_base(id: impl Into<ElementId>) -> Stateful<Div> {
    row()
        .id(id)
        .h(px(CHIP_HEIGHT))
        .px(px(theme::SPACE_XL))
        .gap(px(theme::SPACE_SM))
        .rounded_full()
        .border_1()
        .cursor_pointer()
}

/// M3 chip height.
pub(crate) const CHIP_HEIGHT: f32 = 26.;

/// M3 filter chip: accent-tinted when selected, tonal otherwise, carrying the
/// hover and pressed state layers.
///
/// Every selectable chip in the app resolves to this, so a selected chip looks
/// the same wherever it appears.
pub(crate) fn filter_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    let chip = chip_base(id)
        .typ(theme::TypeRole::BodyMedium)
        .bg(rgba(if selected {
            theme::accent_subtle_bg()
        } else {
            theme::card_bg()
        }))
        .border_color(rgba(if selected {
            theme::accent_subtle_border()
        } else {
            theme::card_border()
        }))
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(rgb(if selected {
            theme::accent_fg()
        } else {
            theme::text()
        }))
        .when(selected, |d| d.interactive_accent())
        .when(!selected, |d| d.interactive());
    if selected {
        chip.child(icon("check", theme::ICON_SM))
    } else {
        chip
    }
    .child(label.into())
}

/// M3 segmented control: a tonal track holding full-radius segments.
///
/// Every tab strip in the app resolves to this, so a selected tab looks the
/// same whether it is in the About dialog, the game info sheet or the library
/// toolbar.
pub(crate) fn segmented_track() -> Div {
    row()
        .p(px(theme::SPACE_XS))
        .gap(px(theme::SPACE_XXS))
        .rounded_full()
        .bg(rgb(theme::surface_container_high()))
}

/// How a selected segment is marked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SegmentedStyle {
    /// Filled with the accent hue: the segment is the primary action in view.
    Accent,
    /// A tonal lift only, for switches that sit inside an already accent-heavy
    /// toolbar and must not compete with it.
    Tonal,
}

/// One segment of a [`segmented_track`], with an optional leading glyph.
pub(crate) fn segmented_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    style: SegmentedStyle,
    leading_icon: Option<&str>,
) -> Stateful<Div> {
    let (fill, text) = match (style, selected) {
        (SegmentedStyle::Accent, true) => (rgb(theme::accent_fg()), theme::pill_selected_text()),
        (SegmentedStyle::Tonal, true) => (rgba(theme::hover_strong()), theme::text()),
        (_, false) => (rgba(0x00000000), theme::muted_color()),
    };
    let segment = row()
        .id(id)
        .h(px(theme::SPACE_5XL - theme::SPACE_XS))
        .px(px(theme::SPACE_2XL))
        .gap(px(theme::SPACE_SM))
        .rounded_full()
        .cursor_pointer()
        .typ(theme::TypeRole::LabelLarge)
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(rgb(text))
        .bg(fill);
    let segment = match leading_icon {
        Some(name) => segment.child(icon(name, theme::ICON_SM)),
        None => segment,
    };
    let segment = segment.child(label.into());
    if selected {
        segment
    } else {
        segment.interactive()
    }
}

// MARK: - Maltoria brand mark

/// Bundled 128×128 Maltoria app emblem (derived from the root `Maltoria-logo.png`).
const BRAND_MARK_PNG: &[u8] = include_bytes!("../resources/AppIcon.appiconset/128R128x1.png");

fn brand_mark_image() -> Option<Arc<RenderImage>> {
    static IMAGE: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
    IMAGE
        .get_or_init(|| {
            let mut rgba = image::load_from_memory(BRAND_MARK_PNG).ok()?.to_rgba8();
            for pixel in rgba.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
        })
        .clone()
}

/// Square Maltoria app emblem clipped to an M3 expressive rounded square.
pub(crate) fn brand_mark(size: f32) -> Div {
    let radius = (size * 0.24).clamp(theme::SPACE_XS, theme::RADIUS_MD);
    let container = div()
        .size(px(size))
        .flex_shrink_0()
        .rounded(px(radius))
        .overflow_hidden()
        .border_1()
        .border_color(rgba(theme::card_border()));
    match brand_mark_image() {
        Some(image) => container.child(img(image).size_full().object_fit(ObjectFit::Cover)),
        None => container.bg(rgb(theme::ACCENT)),
    }
}

/// Compact Maltoria emblem paired with the app wordmark for chrome footers.
pub(crate) fn brand_wordmark() -> Div {
    row()
        .items_center()
        .gap(px(theme::SPACE_SM))
        .child(brand_mark(20.))
        .child(
            div()
                .typ(theme::TypeRole::LabelLarge)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme::subtext()))
                .child("Maltoria"),
        )
}

#[cfg(test)]
mod brand_tests {
    use super::brand_mark_image;

    #[test]
    fn brand_mark_decodes_bundled_icon() {
        let image = brand_mark_image().expect("bundled Maltoria emblem must decode");
        let size = image.size(0);
        assert_eq!(size.width.0, 128);
        assert_eq!(size.height.0, 128);
    }
}
