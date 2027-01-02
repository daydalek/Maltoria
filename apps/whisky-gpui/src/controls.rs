//! Small shared widgets used by more than one surface.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::{MotionReveal, Presence, spring, transition};
use gpui_kit::component::Disableable;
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

/// Breathing phase for an active surface, in `0..=1`.
///
/// The Google AI-era cadence is "motion illuminates the surface": a listening,
/// reasoning, or syncing surface reads as alive without animating for decoration.
/// Returns a steady `1.0` when `motion` is `false` or the OS asks for reduced
/// motion.
pub(crate) fn energy_pulse_if(
    id: impl Into<ElementId>,
    motion: bool,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    if !motion || cx.reduce_motion() {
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

/// Breathing phase for an active AI energy surface, in `0..=1`.
///
/// Delegates to [`energy_pulse_if`] with `motion = true`; returns a steady
/// `1.0` when the OS asks for reduced motion.
pub(crate) fn energy_pulse(id: impl Into<ElementId>, window: &mut Window, cx: &mut App) -> f32 {
    energy_pulse_if(id, true, window, cx)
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
        .rounded(px(theme::RADIUS_MD))
        .bg(if selected {
            rgba(theme::hover())
        } else {
            rgba(0x00000000)
        })
        .border_1()
        .border_color(if selected {
            rgba(theme::card_border())
        } else {
            rgba(0x00000000)
        })
        .cursor_pointer()
        .interactive()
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

fn brand_mark_image() -> Option<Arc<RenderImage>> {
    crate::app_icon::current_brand_mark()
}

/// Square Maltoria app emblem clipped to an M3 expressive rounded square.
pub(crate) fn brand_mark(size: f32) -> Div {
    // The emblem keeps the app-icon curvature (22% of its edge) independent of
    // the UI shape scale, which is deliberately much tighter.
    let radius = (size * 0.24).max(theme::SPACE_XS);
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

/// Compact Maltoria emblem paired with the app wordmark for the sidebar header.
pub(crate) fn brand_wordmark() -> Div {
    row()
        .items_center()
        .gap(px(theme::SPACE_SM))
        .child(brand_mark(20.))
        .child(
            div()
                .typ(theme::TypeRole::LabelLarge)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme::text()))
                .child("Maltoria"),
        )
}

// MARK: - Animated M3 feedback, guidance & disclosure primitives

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
type StepClickHandler = Rc<dyn Fn(usize, &ClickEvent, &mut Window, &mut App) + 'static>;

/// Semantic tone for [`AlertBanner`] callouts.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CalloutTone {
    Info,
    Accent,
    Success,
    Warning,
    Danger,
    Busy,
}

impl CalloutTone {
    #[allow(dead_code)]
    fn palette(self) -> (u32, u32, u32, Option<&'static str>) {
        match self {
            Self::Info => (theme::info_bg(), theme::info_border(), theme::info_fg(), Some("info")),
            Self::Accent => (
                theme::accent_subtle_bg(),
                theme::accent_subtle_border(),
                theme::accent_fg(),
                Some("info"),
            ),
            Self::Success => (
                theme::installed_bg(),
                theme::installed_border(),
                theme::installed_fg(),
                Some("circle-check"),
            ),
            Self::Warning => (
                theme::warning_bg(),
                theme::warning_border(),
                theme::warning_fg(),
                Some("triangle-alert"),
            ),
            Self::Danger => (
                theme::danger_bg(),
                theme::danger_border(),
                theme::danger_fg(),
                Some("circle-alert"),
            ),
            Self::Busy => (
                theme::accent_subtle_bg(),
                theme::accent_subtle_border(),
                theme::accent_fg(),
                None,
            ),
        }
    }
}

/// Tonal inline callout banner with semantic styling, optional bold title,
/// inline recovery actions, and optional dismiss control.
#[allow(dead_code)]
#[derive(gpui_kit::IntoElement)]
pub(crate) struct AlertBanner {
    id: ElementId,
    tone: CalloutTone,
    icon_override: Option<&'static str>,
    title: Option<SharedString>,
    message: SharedString,
    actions: Vec<AnyElement>,
    dismiss: Option<(SharedString, ClickHandler)>,
    compact: bool,
    motion: bool,
}

#[allow(dead_code)]
impl AlertBanner {
    pub(crate) fn new(
        id: impl Into<ElementId>,
        tone: CalloutTone,
        message: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            tone,
            icon_override: None,
            title: None,
            message: message.into(),
            actions: Vec::new(),
            dismiss: None,
            compact: false,
            motion: true,
        }
    }

    pub(crate) fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub(crate) fn icon(mut self, name: &'static str) -> Self {
        self.icon_override = Some(name);
        self
    }

    pub(crate) fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    pub(crate) fn actions(mut self, actions: impl IntoIterator<Item = AnyElement>) -> Self {
        self.actions.extend(actions);
        self
    }

    pub(crate) fn on_dismiss(
        mut self,
        tooltip: impl Into<SharedString>,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.dismiss = Some((tooltip.into(), Rc::new(handler)));
        self
    }

    pub(crate) fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub(crate) fn motion(mut self, motion: bool) -> Self {
        self.motion = motion;
        self
    }
}

impl RenderOnce for AlertBanner {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (bg, border, fg, default_icon) = self.tone.palette();
        let enter = Presence::new((self.id.clone(), "banner-enter"), true)
            .transition(theme::transition_enter(theme::DURATION_SHORT_4, self.motion))
            .sample(window, cx);
        let icon_size = if self.compact {
            theme::ICON_SM
        } else {
            theme::ICON_MD
        };
        let leading: AnyElement = match (self.tone, self.icon_override.or(default_icon)) {
            (CalloutTone::Busy, None) => div()
                .id((self.id.clone(), "banner-spinner"))
                .flex_shrink_0()
                .child(Spinner::new().with_size(px(icon_size)))
                .into_any_element(),
            (_, Some(name)) => icon(name, icon_size)
                .text_color(rgb(fg))
                .into_any_element(),
            (_, None) => div().into_any_element(),
        };
        let text_role = if self.compact {
            theme::TypeRole::LabelLarge
        } else {
            theme::TypeRole::BodyMedium
        };
        let has_title = self.title.is_some();
        let body = col()
            .flex_1()
            .min_w_0()
            .gap(px(theme::SPACE_XXS))
            .when_some(self.title, |c, title| {
                c.child(
                    div()
                        .typ(theme::TypeRole::TitleSmall)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(fg))
                        .child(title),
                )
            })
            .child(
                div()
                    .typ_leading(text_role)
                    .font_weight(if has_title {
                        FontWeight::NORMAL
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(rgb(if has_title { theme::subtext() } else { fg }))
                    .child(self.message),
            );
        let mut container = row()
            .id(self.id.clone())
            .w_full()
            .gap(px(theme::SPACE_MD))
            .px(px(if self.compact {
                theme::SPACE_LG
            } else {
                theme::SPACE_XL
            }))
            .py(px(if self.compact {
                theme::SPACE_SM
            } else {
                theme::SPACE_LG
            }))
            .rounded(px(if self.compact {
                theme::RADIUS_SM
            } else {
                theme::RADIUS_MD
            }))
            .bg(rgba(bg))
            .border_1()
            .border_color(rgba(border))
            .opacity(enter.progress.clamp(0.0, 1.0))
            .when(has_title, |r| r.items_start())
            .when(!has_title, |r| r.items_center())
            .child(div().when(has_title, |d| d.pt(px(2.))).child(leading))
            .child(body);
        if !self.actions.is_empty() {
            container = container.child(
                row()
                    .flex_shrink_0()
                    .flex_wrap()
                    .gap(px(theme::SPACE_SM))
                    .items_center()
                    .children(self.actions),
            );
        }
        if let Some((tip, on_dismiss)) = self.dismiss {
            container = container.child(
                Button::new((self.id, "banner-dismiss"))
                    .ghost()
                    .xsmall()
                    .icon(icon("x", theme::ICON_SM))
                    .tooltip(tip)
                    .on_click(move |ev, window, cx| on_dismiss(ev, window, cx)),
            );
        }
        container
    }
}

/// Semantic state for [`SyncStatusPill`].
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncPillTone {
    Synced,
    LocalOnly,
    Pending,
    Syncing,
    Attention,
    Error,
    Offline,
    Unconfigured,
}

impl SyncPillTone {
    #[allow(dead_code)]
    fn colors(self) -> (u32, u32, u32) {
        match self {
            Self::Synced => (
                theme::installed_bg(),
                theme::installed_border(),
                theme::installed_fg(),
            ),
            Self::LocalOnly => (theme::badge_bg(), theme::card_border(), theme::subtext()),
            Self::Pending | Self::Attention => (
                theme::warning_bg(),
                theme::warning_border(),
                theme::warning_fg(),
            ),
            Self::Syncing => (
                theme::accent_subtle_bg(),
                theme::accent_subtle_border(),
                theme::accent_fg(),
            ),
            Self::Error => (theme::danger_bg(), theme::danger_border(), theme::danger_fg()),
            Self::Offline => (theme::card_bg(), theme::card_border(), theme::muted_color()),
            Self::Unconfigured => (theme::card_bg(), theme::card_border(), theme::subtext()),
        }
    }
}

/// Compact animated status pill for Cloud Saves, Cloud Accounts, and Archive
/// states. Pulses softly while pending/syncing and optionally rotates its sync
/// glyph, honoring both the in-app `motion` setting and OS reduced motion.
#[allow(dead_code)]
#[derive(gpui_kit::IntoElement)]
pub(crate) struct SyncStatusPill {
    id: ElementId,
    tone: SyncPillTone,
    label: SharedString,
    tooltip: Option<SharedString>,
    rotating_icon: bool,
    motion: bool,
    on_click: Option<ClickHandler>,
}

#[allow(dead_code)]
impl SyncStatusPill {
    pub(crate) fn new(
        id: impl Into<ElementId>,
        tone: SyncPillTone,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            tone,
            label: label.into(),
            tooltip: None,
            rotating_icon: true,
            motion: true,
            on_click: None,
        }
    }

    pub(crate) fn tooltip(mut self, tip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tip.into());
        self
    }

    pub(crate) fn rotating_icon(mut self, enabled: bool) -> Self {
        self.rotating_icon = enabled;
        self
    }

    pub(crate) fn motion(mut self, motion: bool) -> Self {
        self.motion = motion;
        self
    }

    pub(crate) fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for SyncStatusPill {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (bg, border, fg) = self.tone.colors();
        let animate = self.motion && !cx.reduce_motion();
        let breath = if matches!(self.tone, SyncPillTone::Pending | SyncPillTone::Syncing) {
            0.55 + 0.45 * energy_pulse_if((self.id.clone(), "sync-pulse"), self.motion, window, cx)
        } else {
            1.0
        };
        let indicator: AnyElement = match self.tone {
            SyncPillTone::Synced => icon("circle-check", theme::ICON_XS)
                .text_color(rgb(fg))
                .into_any_element(),
            SyncPillTone::LocalOnly => div()
                .size(px(6.))
                .rounded_full()
                .flex_shrink_0()
                .bg(rgb(fg))
                .into_any_element(),
            SyncPillTone::Pending => div()
                .size(px(6.))
                .rounded_full()
                .flex_shrink_0()
                .bg(rgb(fg))
                .opacity(breath)
                .into_any_element(),
            SyncPillTone::Syncing => {
                let mut group = row().gap(px(theme::SPACE_XS)).items_center().child(
                    div()
                        .size(px(6.))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(rgb(fg))
                        .opacity(breath),
                );
                if self.rotating_icon {
                    let glyph = icon("refresh-cw", theme::ICON_XS).text_color(rgb(fg));
                    group = group.child(if animate {
                        glyph
                            .with_animation(
                                (self.id.clone(), "sync-spin"),
                                Animation::new(Duration::from_millis(1400))
                                    .repeat()
                                    .with_max_fps(30.),
                                |this, delta| this.rotate(percentage(delta)),
                            )
                            .into_any_element()
                    } else {
                        glyph.into_any_element()
                    });
                }
                group.into_any_element()
            }
            SyncPillTone::Attention => icon("triangle-alert", theme::ICON_XS)
                .text_color(rgb(fg))
                .into_any_element(),
            SyncPillTone::Error => icon("circle-alert", theme::ICON_XS)
                .text_color(rgb(fg))
                .into_any_element(),
            SyncPillTone::Offline => icon("cloud-off", theme::ICON_XS)
                .text_color(rgb(fg))
                .into_any_element(),
            SyncPillTone::Unconfigured => icon("cloud", theme::ICON_XS)
                .text_color(rgb(fg))
                .into_any_element(),
        };
        let pill = row()
            .id(self.id.clone())
            .flex_shrink_0()
            .gap(px(theme::SPACE_SM))
            .px(px(theme::SPACE_LG))
            .py(px(theme::SPACE_XS))
            .rounded_full()
            .bg(rgba(bg))
            .border_1()
            .border_color(rgba(border))
            .child(indicator)
            .child(
                div()
                    .typ(theme::TypeRole::LabelLarge)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(fg))
                    .child(self.label),
            )
            .when_some(self.tooltip, |d, tip| d.tooltip(text_tip(tip)));

        if let Some(on_click) = self.on_click {
            pill.cursor_pointer()
                .interactive()
                .on_click(move |ev, window, cx| on_click(ev, window, cx))
                .key_focus(self.id)
                .into_any_element()
        } else {
            pill.into_any_element()
        }
    }
}

/// Completion state for one step inside [`GuidedStepper`].
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepState {
    Done,
    Active,
    Pending,
}

/// One step item rendered by [`GuidedStepper`].
#[allow(dead_code)]
#[derive(Clone)]
pub(crate) struct StepperStep {
    pub(crate) label: SharedString,
    pub(crate) subtitle: Option<SharedString>,
    pub(crate) state: StepState,
}

#[allow(dead_code)]
impl StepperStep {
    pub(crate) fn new(label: impl Into<SharedString>, state: StepState) -> Self {
        Self {
            label: label.into(),
            subtitle: None,
            state,
        }
    }

    pub(crate) fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }
}

/// Horizontal guided step bar with emerald checkmarks on completed steps,
/// malt-amber emphasis on the active step, smooth connector fill transitions,
/// and optional click navigation on completed steps.
#[allow(dead_code)]
#[derive(gpui_kit::IntoElement)]
pub(crate) struct GuidedStepper {
    id: ElementId,
    steps: Vec<StepperStep>,
    motion: bool,
    on_step_click: Option<StepClickHandler>,
}

#[allow(dead_code)]
impl GuidedStepper {
    pub(crate) fn new(id: impl Into<ElementId>, steps: Vec<StepperStep>) -> Self {
        Self {
            id: id.into(),
            steps,
            motion: true,
            on_step_click: None,
        }
    }

    pub(crate) fn motion(mut self, motion: bool) -> Self {
        self.motion = motion;
        self
    }

    /// Fires when the user clicks a completed (`StepState::Done`) step.
    pub(crate) fn on_step_click(
        mut self,
        handler: impl Fn(usize, &ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_step_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for GuidedStepper {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let total = self.steps.len();
        let mut bar = row().id(self.id.clone()).w_full().items_center().gap(px(theme::SPACE_SM));
        for (index, step) in self.steps.into_iter().enumerate() {
            let circle = match step.state {
                StepState::Done => row()
                    .justify_center()
                    .size(px(22.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(rgb(theme::installed_fg()))
                    .child(icon("check", theme::ICON_SM).text_color(rgb(0xffffff))),
                StepState::Active => row()
                    .justify_center()
                    .size(px(22.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(rgb(theme::accent_fg()))
                    .shadow(vec![gpui_kit::base::box_shadow(
                        px(0.),
                        px(0.),
                        px(0.),
                        px(3.),
                        rgba(theme::focus_halo()).into(),
                    )])
                    .child(
                        div()
                            .typ(theme::TypeRole::LabelMedium)
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xffffff))
                            .child((index + 1).to_string()),
                    ),
                StepState::Pending => row()
                    .justify_center()
                    .size(px(22.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(rgb(theme::surface_container_high()))
                    .border_1()
                    .border_color(rgba(theme::card_border()))
                    .child(
                        div()
                            .typ(theme::TypeRole::LabelMedium)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme::muted_color()))
                            .child((index + 1).to_string()),
                    ),
            };
            let label_col = col()
                .min_w_0()
                .gap(px(1.))
                .child(
                    div()
                        .typ(theme::TypeRole::LabelLarge)
                        .font_weight(match step.state {
                            StepState::Active => FontWeight::SEMIBOLD,
                            StepState::Done => FontWeight::MEDIUM,
                            StepState::Pending => FontWeight::NORMAL,
                        })
                        .text_color(rgb(match step.state {
                            StepState::Active | StepState::Done => theme::text(),
                            StepState::Pending => theme::muted_color(),
                        }))
                        .truncate()
                        .child(step.label),
                )
                .when_some(step.subtitle, |c, sub| {
                    c.child(
                        div()
                            .typ(theme::TypeRole::LabelSmall)
                            .text_color(rgb(theme::muted_color()))
                            .truncate()
                            .child(sub),
                    )
                });
            let step_id = ElementId::from((self.id.clone(), format!("step-{index}")));
            let clickable = step.state == StepState::Done && self.on_step_click.is_some();
            let node = row()
                .id(step_id.clone())
                .flex_shrink_0()
                .gap(px(theme::SPACE_SM))
                .px(px(theme::SPACE_XS))
                .py(px(theme::SPACE_XXS))
                .rounded(px(theme::RADIUS_SM))
                .child(circle)
                .child(label_col);
            let node_el: AnyElement = if clickable {
                let handler = self.on_step_click.clone().unwrap();
                node.cursor_pointer()
                    .interactive()
                    .on_click(move |ev, window, cx| handler(index, ev, window, cx))
                    .key_focus(step_id)
                    .into_any_element()
            } else {
                node.into_any_element()
            };
            bar = bar.child(node_el);
            if index + 1 < total {
                let fill_target = if step.state == StepState::Done {
                    1.0_f32
                } else {
                    0.0_f32
                };
                let fill_frac = transition(
                    (self.id.clone(), format!("conn-{index}")),
                    fill_target,
                    theme::transition_standard(theme::DURATION_SHORT_4, self.motion),
                    window,
                    cx,
                )
                .clamp(0.0, 1.0);
                bar = bar.child(
                    div()
                        .flex_1()
                        .min_w(px(16.))
                        .h(px(2.))
                        .rounded_full()
                        .overflow_hidden()
                        .bg(rgb(theme::surface_container_highest()))
                        .child(
                            div()
                                .h_full()
                                .w(relative(fill_frac))
                                .rounded_full()
                                .bg(rgb(theme::installed_fg())),
                        ),
                );
            }
        }
        bar
    }
}

/// Progressive disclosure container with a smoothly rotated chevron glyph and a
/// critically damped [`MotionReveal`] vertical height transition.
///
/// When settled closed (`!open && progress <= 0.002`), the body is unmounted so
/// hidden sections never trap keyboard focus or receive stray hit tests.
#[allow(dead_code)]
#[derive(gpui_kit::IntoElement)]
pub(crate) struct AnimatedDisclosure {
    id: ElementId,
    title: SharedString,
    subtitle: Option<SharedString>,
    badge: Option<AnyElement>,
    body: Option<AnyElement>,
    open: bool,
    card_framed: bool,
    motion: bool,
    on_toggle: Option<ClickHandler>,
}

#[allow(dead_code)]
impl AnimatedDisclosure {
    pub(crate) fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        open: bool,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            subtitle: None,
            badge: None,
            body: None,
            open,
            card_framed: false,
            motion: true,
            on_toggle: None,
        }
    }

    pub(crate) fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub(crate) fn badge(mut self, badge: impl IntoElement) -> Self {
        self.badge = Some(badge.into_any_element());
        self
    }

    pub(crate) fn body(mut self, body: impl IntoElement) -> Self {
        self.body = Some(body.into_any_element());
        self
    }

    /// Wraps the revealed body in the standard M3 low tonal section card.
    pub(crate) fn card_framed(mut self, framed: bool) -> Self {
        self.card_framed = framed;
        self
    }

    pub(crate) fn motion(mut self, motion: bool) -> Self {
        self.motion = motion;
        self
    }

    pub(crate) fn on_toggle(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for AnimatedDisclosure {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let chevron_t = transition(
            (self.id.clone(), "disclosure-chevron"),
            if self.open { 1.0_f32 } else { 0.0_f32 },
            theme::transition_standard(theme::DURATION_SHORT_4, self.motion),
            window,
            cx,
        )
        .clamp(0.0, 1.0);
        let reveal_progress = spring(
            (self.id.clone(), "disclosure-reveal"),
            if self.open { 1.0_f32 } else { 0.0_f32 },
            theme::spring_disclosure(self.motion),
            window,
            cx,
        )
        .clamp(0.0, 1.0);
        let chevron = icon("chevron-right", theme::ICON_SM)
            .text_color(rgb(theme::muted_color()))
            .rotate(radians(chevron_t * std::f32::consts::FRAC_PI_2));

        let mut header = row()
            .id(self.id.clone())
            .gap(px(theme::SPACE_MD))
            .px(px(theme::SPACE_XS))
            .py(px(theme::SPACE_SM))
            .rounded(px(theme::RADIUS_SM))
            .cursor_pointer()
            .interactive()
            .child(chevron)
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(theme::SPACE_XXS))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::text()))
                            .child(self.title),
                    )
                    .when_some(self.subtitle, |c, sub| {
                        c.child(muted(sub).typ(theme::TypeRole::LabelLarge))
                    }),
            )
            .when_some(self.badge, |r, badge| r.child(badge));
        if let Some(on_toggle) = self.on_toggle {
            header = header.on_click(move |ev, window, cx| on_toggle(ev, window, cx));
        }

        let mut container = col()
            .flex_shrink_0()
            .w_full()
            .gap(px(theme::SPACE_MD))
            .child(header.key_focus((self.id.clone(), "disclosure-focus")));

        let animate = self.motion && !cx.reduce_motion();
        if (self.open || (animate && reveal_progress > 0.002))
            && let Some(body) = self.body
        {
            let content = if self.card_framed {
                col()
                    .w_full()
                    .px(px(theme::SPACE_3XL))
                    .py(px(theme::SPACE_SM))
                    .rounded(px(theme::RADIUS_MD))
                    .bg(rgb(theme::surface_container_low()))
                    .border_1()
                    .border_color(rgba(theme::section_border()))
                    .opacity(if animate { reveal_progress } else { 1.0 })
                    .child(body)
            } else {
                div()
                    .w_full()
                    .opacity(if animate { reveal_progress } else { 1.0 })
                    .child(body)
            };
            if animate {
                container = container.child(MotionReveal::new(
                    (self.id, "disclosure-mask"),
                    reveal_progress,
                    content.into_any_element(),
                ));
            } else {
                container = container.child(content);
            }
        }
        container
    }
}

/// Smooth pill progress bar supporting both determinate (`Some(0.0..=1.0)`) and
/// indeterminate (`None`) states, with automatic emerald completion tint.
#[allow(dead_code)]
#[derive(gpui_kit::IntoElement)]
pub(crate) struct AnimatedProgressBar {
    id: ElementId,
    fraction: Option<f32>,
    height: f32,
    color_override: Option<u32>,
    complete_tone: bool,
    motion: bool,
}

#[allow(dead_code)]
impl AnimatedProgressBar {
    pub(crate) fn new(id: impl Into<ElementId>, fraction: Option<f32>) -> Self {
        Self {
            id: id.into(),
            fraction,
            height: 5.0,
            color_override: None,
            complete_tone: true,
            motion: true,
        }
    }

    pub(crate) fn height(mut self, height: f32) -> Self {
        self.height = height.clamp(3.0, 12.0);
        self
    }

    pub(crate) fn color(mut self, rgb_color: u32) -> Self {
        self.color_override = Some(rgb_color);
        self
    }

    pub(crate) fn complete_tone(mut self, enabled: bool) -> Self {
        self.complete_tone = enabled;
        self
    }

    pub(crate) fn motion(mut self, motion: bool) -> Self {
        self.motion = motion;
        self
    }
}

impl RenderOnce for AnimatedProgressBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let base_color = self.color_override.unwrap_or_else(theme::accent_fg);
        let track = div()
            .id(self.id.clone())
            .relative()
            .w_full()
            .h(px(self.height))
            .rounded_full()
            .overflow_hidden()
            .bg(rgb(theme::surface_container_highest()));

        match self.fraction {
            Some(raw) => {
                let target = if raw.is_finite() {
                    raw.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let fill = transition(
                    (self.id.clone(), "progress-fill"),
                    target,
                    theme::transition_standard(theme::DURATION_SHORT_4, self.motion),
                    window,
                    cx,
                )
                .clamp(0.0, 1.0);
                let complete_t = if self.complete_tone {
                    transition(
                        (self.id, "progress-complete"),
                        if target >= 0.999 { 1.0_f32 } else { 0.0_f32 },
                        theme::transition_standard(theme::DURATION_SHORT_4, self.motion),
                        window,
                        cx,
                    )
                    .clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let fill_color = crate::views::mix_rgb(base_color, theme::installed_fg(), complete_t);
                track.child(
                    div()
                        .h_full()
                        .w(relative(fill))
                        .rounded_full()
                        .bg(rgb(fill_color)),
                )
            }
            None => {
                if self.motion && !cx.reduce_motion() {
                    track.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .rounded_full()
                            .bg(rgb(base_color))
                            .with_animation(
                                (self.id, "progress-indeterminate"),
                                Animation::new(Duration::from_millis(1200)).repeat(),
                                |this, delta| {
                                    let start =
                                        ease_in_out(((delta - 0.45) / 0.55).clamp(0.0, 1.0));
                                    let end = ease_in_out((1.0 - delta).clamp(0.0, 1.0));
                                    this.left(relative(start)).right(relative(end))
                                },
                            ),
                    )
                } else {
                    track.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(0.32))
                            .w(relative(0.36))
                            .rounded_full()
                            .bg(rgb(base_color))
                            .opacity(0.75),
                    )
                }
            }
        }
    }
}

/// Compact summary strip presenting semantic file-change delta pills (`+add`,
/// `replace`, `remove`) alongside an optional safety-copy shield indicator.
#[allow(dead_code)]
#[derive(gpui_kit::IntoElement)]
pub(crate) struct RiskDiffSummary {
    added: Option<SharedString>,
    replaced: Option<SharedString>,
    removed: Option<SharedString>,
    safety_label: Option<SharedString>,
    compact: bool,
}

#[allow(dead_code)]
impl RiskDiffSummary {
    pub(crate) fn new() -> Self {
        Self {
            added: None,
            replaced: None,
            removed: None,
            safety_label: None,
            compact: false,
        }
    }

    pub(crate) fn added(mut self, label: impl Into<SharedString>) -> Self {
        self.added = Some(label.into());
        self
    }

    pub(crate) fn replaced(mut self, label: impl Into<SharedString>) -> Self {
        self.replaced = Some(label.into());
        self
    }

    pub(crate) fn removed(mut self, label: impl Into<SharedString>) -> Self {
        self.removed = Some(label.into());
        self
    }

    pub(crate) fn safety_badge(mut self, label: impl Into<SharedString>) -> Self {
        self.safety_label = Some(label.into());
        self
    }

    pub(crate) fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }
}

impl Default for RiskDiffSummary {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderOnce for RiskDiffSummary {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let icon_px = if self.compact {
            theme::ICON_XS
        } else {
            theme::ICON_SM
        };
        let px_pad = if self.compact {
            theme::SPACE_MD
        } else {
            theme::SPACE_LG
        };
        let py_pad = if self.compact {
            theme::SPACE_XXS
        } else {
            theme::SPACE_XS
        };
        let role = if self.compact {
            theme::TypeRole::LabelMedium
        } else {
            theme::TypeRole::LabelLarge
        };
        let chip = |glyph: &'static str, text: SharedString, bg: u32, border: u32, fg: u32| {
            row()
                .flex_shrink_0()
                .gap(px(theme::SPACE_XS))
                .px(px(px_pad))
                .py(px(py_pad))
                .rounded_full()
                .bg(rgba(bg))
                .border_1()
                .border_color(rgba(border))
                .child(icon(glyph, icon_px).text_color(rgb(fg)))
                .child(
                    div()
                        .typ(role)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(fg))
                        .child(text),
                )
        };
        row()
            .flex_wrap()
            .gap(px(theme::SPACE_SM))
            .items_center()
            .when_some(self.added, |r, text| {
                r.child(chip(
                    "plus",
                    text,
                    theme::installed_bg(),
                    theme::installed_border(),
                    theme::installed_fg(),
                ))
            })
            .when_some(self.replaced, |r, text| {
                r.child(chip(
                    "refresh-cw",
                    text,
                    theme::warning_bg(),
                    theme::warning_border(),
                    theme::warning_fg(),
                ))
            })
            .when_some(self.removed, |r, text| {
                r.child(chip(
                    "minus",
                    text,
                    theme::danger_bg(),
                    theme::danger_border(),
                    theme::danger_fg(),
                ))
            })
            .when_some(self.safety_label, |r, text| {
                r.child(chip(
                    "shield-check",
                    text,
                    theme::installed_bg(),
                    theme::installed_border(),
                    theme::installed_fg(),
                ))
            })
    }
}

/// Compact inline two-step confirmation control (`Action` -> `Confirm / Cancel`)
/// that replaces blocking modals for routine destructive or high-impact actions.
#[allow(dead_code)]
#[derive(gpui_kit::IntoElement)]
pub(crate) struct InlineConfirm {
    id: ElementId,
    confirming: bool,
    idle_label: Option<SharedString>,
    idle_icon: Option<&'static str>,
    confirm_label: SharedString,
    cancel_label: SharedString,
    tooltip: Option<SharedString>,
    danger: bool,
    disabled: bool,
    small: bool,
    motion: bool,
    on_request: Option<ClickHandler>,
    on_confirm: Option<ClickHandler>,
    on_cancel: Option<ClickHandler>,
}

#[allow(dead_code)]
impl InlineConfirm {
    pub(crate) fn new(
        id: impl Into<ElementId>,
        confirming: bool,
        confirm_label: impl Into<SharedString>,
        cancel_label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            confirming,
            idle_label: None,
            idle_icon: None,
            confirm_label: confirm_label.into(),
            cancel_label: cancel_label.into(),
            tooltip: None,
            danger: true,
            disabled: false,
            small: true,
            motion: true,
            on_request: None,
            on_confirm: None,
            on_cancel: None,
        }
    }

    pub(crate) fn idle_label(mut self, label: impl Into<SharedString>) -> Self {
        self.idle_label = Some(label.into());
        self
    }

    pub(crate) fn idle_icon(mut self, name: &'static str) -> Self {
        self.idle_icon = Some(name);
        self
    }

    pub(crate) fn tooltip(mut self, tip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tip.into());
        self
    }

    pub(crate) fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    pub(crate) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub(crate) fn small(mut self, small: bool) -> Self {
        self.small = small;
        self
    }

    pub(crate) fn motion(mut self, motion: bool) -> Self {
        self.motion = motion;
        self
    }

    pub(crate) fn on_request(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_request = Some(Rc::new(handler));
        self
    }

    pub(crate) fn on_confirm(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_confirm = Some(Rc::new(handler));
        self
    }

    pub(crate) fn on_cancel(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_cancel = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for InlineConfirm {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if !self.confirming {
            let mut trigger = Button::new((self.id, "trigger"))
                .ghost()
                .disabled(self.disabled);
            if self.small {
                trigger = trigger.small();
            }
            if let Some(name) = self.idle_icon {
                trigger = trigger.icon(icon(name, theme::ICON_SM));
            }
            if let Some(label) = self.idle_label {
                trigger = trigger.label(label);
            }
            if let Some(tip) = self.tooltip {
                trigger = trigger.tooltip(tip);
            }
            if let Some(on_request) = self.on_request {
                trigger = trigger.on_click(move |ev, window, cx| on_request(ev, window, cx));
            }
            return trigger.into_any_element();
        }

        let enter = Presence::new((self.id.clone(), "confirm-enter"), true)
            .transition(theme::transition_enter(theme::DURATION_SHORT_3, self.motion))
            .sample(window, cx);
        let (bg, border) = if self.danger {
            (theme::danger_bg(), theme::danger_border())
        } else {
            (theme::accent_subtle_bg(), theme::accent_subtle_border())
        };
        let mut confirm_btn = Button::new((self.id.clone(), "confirm"))
            .label(self.confirm_label)
            .disabled(self.disabled);
        confirm_btn = if self.danger {
            confirm_btn.danger()
        } else {
            confirm_btn.primary()
        };
        if self.small {
            confirm_btn = confirm_btn.small();
        }
        if let Some(on_confirm) = self.on_confirm {
            confirm_btn = confirm_btn.on_click(move |ev, window, cx| on_confirm(ev, window, cx));
        }

        let mut cancel_btn = Button::new((self.id.clone(), "cancel"))
            .ghost()
            .label(self.cancel_label)
            .disabled(self.disabled);
        if self.small {
            cancel_btn = cancel_btn.small();
        }
        if let Some(on_cancel) = self.on_cancel {
            cancel_btn = cancel_btn.on_click(move |ev, window, cx| on_cancel(ev, window, cx));
        }

        row()
            .id(self.id)
            .flex_shrink_0()
            .gap(px(theme::SPACE_XS))
            .px(px(theme::SPACE_XS))
            .py(px(theme::SPACE_XXS))
            .rounded(px(theme::RADIUS_SM))
            .bg(rgba(bg))
            .border_1()
            .border_color(rgba(border))
            .opacity(enter.progress.clamp(0.0, 1.0))
            .child(confirm_btn)
            .child(cancel_btn)
            .into_any_element()
    }
}

/// Structured comparison card for side-by-side decision surfaces (e.g. Cloud vs
/// Local save conflict resolution).
#[allow(dead_code)]
#[derive(gpui_kit::IntoElement)]
pub(crate) struct ComparisonCard {
    id: ElementId,
    title: SharedString,
    icon_name: Option<&'static str>,
    badge: Option<(SharedString, u32, u32, Option<u32>)>,
    timestamp: Option<SharedString>,
    metrics: Vec<SharedString>,
    details: Vec<SharedString>,
    highlighted: bool,
    action: Option<AnyElement>,
    motion: bool,
}

#[allow(dead_code)]
impl ComparisonCard {
    pub(crate) fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            icon_name: None,
            badge: None,
            timestamp: None,
            metrics: Vec::new(),
            details: Vec::new(),
            highlighted: false,
            action: None,
            motion: true,
        }
    }

    pub(crate) fn icon(mut self, name: &'static str) -> Self {
        self.icon_name = Some(name);
        self
    }

    pub(crate) fn badge(
        mut self,
        label: impl Into<SharedString>,
        bg_rgba: u32,
        fg_rgb: u32,
        border_rgba: Option<u32>,
    ) -> Self {
        self.badge = Some((label.into(), bg_rgba, fg_rgb, border_rgba));
        self
    }

    pub(crate) fn timestamp(mut self, ts: impl Into<SharedString>) -> Self {
        self.timestamp = Some(ts.into());
        self
    }

    pub(crate) fn metric(mut self, label: impl Into<SharedString>) -> Self {
        self.metrics.push(label.into());
        self
    }

    pub(crate) fn metrics(mut self, labels: impl IntoIterator<Item = SharedString>) -> Self {
        self.metrics.extend(labels);
        self
    }

    pub(crate) fn detail(mut self, line: impl Into<SharedString>) -> Self {
        self.details.push(line.into());
        self
    }

    pub(crate) fn details(mut self, lines: impl IntoIterator<Item = SharedString>) -> Self {
        self.details.extend(lines);
        self
    }

    pub(crate) fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
        self
    }

    pub(crate) fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }

    pub(crate) fn motion(mut self, motion: bool) -> Self {
        self.motion = motion;
        self
    }
}

impl RenderOnce for ComparisonCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let highlight_t = transition(
            (self.id.clone(), "card-highlight"),
            if self.highlighted { 1.0_f32 } else { 0.0_f32 },
            theme::transition_standard(theme::DURATION_SHORT_4, self.motion),
            window,
            cx,
        )
        .clamp(0.0, 1.0);
        let bg = crate::views::mix_rgb(
            theme::surface_container_low(),
            theme::surface_container(),
            highlight_t,
        );
        let border = crate::views::mix_rgba(
            theme::card_border(),
            theme::accent_subtle_border(),
            highlight_t,
        );
        let icon_fg = if self.highlighted {
            theme::accent_fg()
        } else {
            theme::subtext()
        };
        let icon_bg = if self.highlighted {
            theme::accent_subtle_bg()
        } else {
            theme::card_bg()
        };

        let header = row()
            .w_full()
            .gap(px(theme::SPACE_MD))
            .items_center()
            .when_some(self.icon_name, |r, name| {
                r.child(
                    row()
                        .justify_center()
                        .size(px(26.))
                        .flex_shrink_0()
                        .rounded(px(theme::RADIUS_SM))
                        .bg(rgba(icon_bg))
                        .border_1()
                        .border_color(rgba(border))
                        .child(icon(name, theme::ICON_MD).text_color(rgb(icon_fg))),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .typ(theme::TypeRole::TitleSmall)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::text()))
                    .truncate()
                    .child(self.title),
            )
            .when_some(self.badge, |r, (label, badge_bg, badge_fg, badge_border)| {
                r.child(pill_badge(label, badge_bg, badge_fg, badge_border))
            });

        let mut card = col()
            .id(self.id)
            .flex_1()
            .min_w_0()
            .p(px(theme::SPACE_2XL))
            .gap(px(theme::SPACE_MD))
            .rounded(px(theme::RADIUS_MD))
            .bg(rgb(bg))
            .border_1()
            .border_color(rgba(border))
            .child(header);

        if let Some(ts) = self.timestamp {
            card = card.child(
                row()
                    .gap(px(theme::SPACE_SM))
                    .items_center()
                    .child(icon("clock-3", theme::ICON_XS).text_color(rgb(theme::muted_color())))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .typ(theme::TypeRole::BodyMedium)
                            .text_color(rgb(theme::subtext()))
                            .truncate()
                            .child(ts),
                    ),
            );
        }

        if !self.metrics.is_empty() {
            card = card.child(
                row()
                    .flex_wrap()
                    .gap(px(theme::SPACE_SM))
                    .children(self.metrics.into_iter().map(|metric| {
                        div()
                            .px(px(theme::SPACE_MD))
                            .py(px(theme::SPACE_XXS))
                            .rounded(px(theme::RADIUS_XS))
                            .bg(rgba(theme::badge_bg()))
                            .typ(theme::TypeRole::LabelMedium)
                            .text_color(rgb(theme::badge_text()))
                            .child(metric)
                    })),
            );
        }

        if !self.details.is_empty() {
            card = card.child(
                col()
                    .gap(px(theme::SPACE_XS))
                    .children(self.details.into_iter().map(|line| {
                        div()
                            .typ_leading(theme::TypeRole::BodySmall)
                            .text_color(rgb(theme::muted_color()))
                            .truncate()
                            .child(line)
                    })),
            );
        }

        if let Some(action) = self.action {
            card = card.child(div().pt(px(theme::SPACE_XS)).child(action));
        }

        card
    }
}

#[cfg(test)]
mod brand_tests {
    use super::{
        AnimatedProgressBar, CalloutTone, ComparisonCard, GuidedStepper, StepState, StepperStep,
        SyncPillTone, brand_mark_image,
    };

    #[test]
    fn brand_mark_decodes_bundled_icon() {
        let image = brand_mark_image().expect("bundled Maltoria emblem must decode");
        let size = image.size(0);
        assert!(size.width.0 >= 128);
        assert!(size.height.0 >= 128);
    }

    #[test]
    fn callout_and_sync_tones_resolve_distinct_palettes() {
        for tone in [
            CalloutTone::Info,
            CalloutTone::Accent,
            CalloutTone::Success,
            CalloutTone::Warning,
            CalloutTone::Danger,
            CalloutTone::Busy,
        ] {
            let (bg, border, fg, glyph) = tone.palette();
            assert_ne!(bg, 0);
            assert_ne!(border, 0);
            assert_ne!(fg, 0);
            assert_eq!(glyph.is_none(), tone == CalloutTone::Busy);
        }
        for tone in [
            SyncPillTone::Synced,
            SyncPillTone::LocalOnly,
            SyncPillTone::Pending,
            SyncPillTone::Syncing,
            SyncPillTone::Attention,
            SyncPillTone::Error,
            SyncPillTone::Offline,
            SyncPillTone::Unconfigured,
        ] {
            let (bg, border, fg) = tone.colors();
            assert_ne!(bg, 0);
            assert_ne!(border, 0);
            assert_ne!(fg, 0);
        }
    }

    #[test]
    fn animated_progress_bar_clamps_height() {
        assert_eq!(AnimatedProgressBar::new("p1", Some(0.5)).height(1.0).height, 3.0);
        assert_eq!(AnimatedProgressBar::new("p2", None).height(99.0).height, 12.0);
        assert_eq!(AnimatedProgressBar::new("p3", Some(1.0)).height(6.0).height, 6.0);
    }

    #[test]
    fn guided_stepper_and_comparison_card_builders_preserve_fields() {
        let steps = vec![
            StepperStep::new("1", StepState::Done),
            StepperStep::new("2", StepState::Active).subtitle("active"),
            StepperStep::new("3", StepState::Pending),
        ];
        let stepper = GuidedStepper::new("gs", steps).motion(false);
        assert_eq!(stepper.steps.len(), 3);
        assert!(!stepper.motion);

        let card = ComparisonCard::new("cmp", "Local")
            .icon("hard-drive")
            .timestamp("2027-01-02")
            .metric("12 files")
            .detail("path")
            .highlighted(true)
            .motion(false);
        assert_eq!(card.metrics.len(), 1);
        assert_eq!(card.details.len(), 1);
        assert!(card.highlighted);
    }
}
