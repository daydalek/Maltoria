//! Window chrome drawn by the app itself: on Linux the toolbar doubles as the
//! title bar, so it owns dragging, double-click zoom, the window menu and the
//! window buttons. macOS keeps the native traffic lights and drag region.

use gpui_kit::{prelude::*, *};

use crate::controls::{icon, row};
use crate::theme;

/// Height of the toolbar row and of the sidebar header beside it; the macOS
/// traffic lights are centred on it.
pub(crate) const BAR_HEIGHT: f32 = 54.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Control {
    Minimize,
    Maximize,
    Close,
}

/// Which window buttons the app draws, in order, and on which edge.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ControlLayout {
    pub(crate) left: Vec<Control>,
    pub(crate) right: Vec<Control>,
}

impl ControlLayout {
    /// Parses a GNOME `button-layout` value such as
    /// `appmenu:minimize,maximize,close`. Unknown tokens (`appmenu`, `spacer`)
    /// are skipped; a value without close falls back to the default so the
    /// window can always be closed.
    pub(crate) fn parse(raw: &str) -> Self {
        let raw = raw.trim().trim_matches(|c| c == '\'' || c == '"');
        let (left, right) = raw.split_once(':').unwrap_or(("", raw));
        let side = |part: &str| -> Vec<Control> {
            part.split(',')
                .filter_map(|token| match token.trim() {
                    "minimize" => Some(Control::Minimize),
                    "maximize" => Some(Control::Maximize),
                    "close" => Some(Control::Close),
                    _ => None,
                })
                .collect()
        };
        let layout = Self { left: side(left), right: side(right) };
        if layout.left.contains(&Control::Close) || layout.right.contains(&Control::Close) {
            layout
        } else {
            Self::default_layout()
        }
    }

    fn default_layout() -> Self {
        Self {
            left: Vec::new(),
            right: vec![Control::Minimize, Control::Maximize, Control::Close],
        }
    }
}

#[cfg(target_os = "linux")]
fn desktop_layout() -> &'static ControlLayout {
    static LAYOUT: std::sync::OnceLock<ControlLayout> = std::sync::OnceLock::new();
    LAYOUT.get_or_init(|| {
        std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.wm.preferences", "button-layout"])
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| ControlLayout::parse(&String::from_utf8_lossy(&out.stdout)))
            .unwrap_or_else(ControlLayout::default_layout)
    })
}

/// Whether the app draws its own title bar for this window: Linux with
/// client-side decorations. Under server-side decorations the window manager
/// already draws one, and macOS keeps its native chrome.
pub(crate) fn draws_titlebar(window: &Window) -> bool {
    #[cfg(target_os = "linux")]
    {
        matches!(window.window_decorations(), Decorations::Client { .. })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
        false
    }
}

/// The window buttons for one edge, filtered to what the window manager
/// supports. Empty when the app does not draw its own title bar.
pub(crate) fn controls(
    left_edge: bool,
    window: &Window,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    if !draws_titlebar(window) {
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        let layout = desktop_layout();
        let side = if left_edge { &layout.left } else { &layout.right };
        if side.is_empty() {
            return None;
        }
        let supported = window.window_controls();
        let maximized = window.is_maximized();
        let on_close = std::rc::Rc::new(on_close);
        let mut group = row().flex_shrink_0().gap(px(theme::SPACE_SM));
        for &control in side {
            let (id, glyph) = match control {
                Control::Minimize if supported.minimize => ("window-minimize", "window-minimize"),
                Control::Maximize if supported.maximize => (
                    "window-maximize",
                    if maximized { "window-restore" } else { "window-maximize" },
                ),
                Control::Close => ("window-close", "window-close"),
                _ => continue,
            };
            let on_close = on_close.clone();
            group = group.child(
                row()
                    .id(id)
                    .justify_center()
                    .size(px(26.))
                    .rounded_full()
                    .bg(rgba(theme::round_btn_bg()))
                    .text_color(rgb(theme::subtext()))
                    .cursor_pointer()
                    .map(|button| {
                        if control == Control::Close {
                            button.hover(|s| s.bg(rgb(theme::danger_fg())).text_color(rgb(0xffffff)))
                        } else {
                            button.hover(|s| s.bg(rgba(theme::round_btn_hover())).text_color(rgb(theme::text())))
                        }
                    })
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        match control {
                            Control::Minimize => window.minimize_window(),
                            Control::Maximize => window.zoom_window(),
                            Control::Close => on_close(window, cx),
                        }
                    })
                    .child(icon(glyph, theme::ICON_SM)),
            );
        }
        Some(group.into_any_element())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (left_edge, on_close);
        None
    }
}

/// Pointer travel before a press on the bar becomes a window move, so a
/// click that jitters on a toolbar control still clicks.
#[cfg(target_os = "linux")]
const DRAG_THRESHOLD: f32 = 4.;

/// Makes `bar` move the window when dragged, zoom on double click and open the
/// window menu on right click, wherever a child control has not claimed the
/// press (buttons call `prevent_default`; inputs and sliders stop
/// propagation). A no-op unless the app draws its own title bar.
pub(crate) fn drag_region(
    bar: Stateful<Div>,
    key: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    if !draws_titlebar(window) {
        return bar;
    }
    #[cfg(target_os = "linux")]
    {
        let press = window.use_keyed_state(key, cx, |_, _| None::<Point<Pixels>>);
        let (down, moved, up) = (press.clone(), press.clone(), press);
        bar.on_mouse_down(MouseButton::Left, move |event, window, cx| {
            if window.default_prevented() {
                return;
            }
            let position = event.position;
            down.update(cx, |press, _| *press = Some(position));
            if event.click_count == 2 {
                down.update(cx, |press, _| *press = None);
                window.zoom_window();
            }
        })
        .on_mouse_move(move |event, window, cx| {
            let Some(origin) = *moved.read(cx) else { return };
            if event.pressed_button != Some(MouseButton::Left) {
                moved.update(cx, |press, _| *press = None);
                return;
            }
            let delta = event.position - origin;
            if f32::from(delta.x).abs() + f32::from(delta.y).abs() >= DRAG_THRESHOLD {
                moved.update(cx, |press, _| *press = None);
                window.start_window_move();
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            up.update(cx, |press, _| *press = None);
        })
        .on_mouse_down(MouseButton::Right, |event, window, _| {
            if !window.default_prevented() {
                window.show_window_menu(event.position);
            }
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (key, cx);
        bar
    }
}

#[cfg(test)]
mod tests {
    use super::{Control, ControlLayout};

    #[test]
    fn parses_gnome_button_layouts() {
        assert_eq!(
            ControlLayout::parse("'appmenu:minimize,maximize,close'\n"),
            ControlLayout {
                left: Vec::new(),
                right: vec![Control::Minimize, Control::Maximize, Control::Close],
            }
        );
        assert_eq!(
            ControlLayout::parse("'close,minimize,maximize:'"),
            ControlLayout {
                left: vec![Control::Close, Control::Minimize, Control::Maximize],
                right: Vec::new(),
            }
        );
        assert_eq!(
            ControlLayout::parse("'appmenu:close'"),
            ControlLayout { left: Vec::new(), right: vec![Control::Close] }
        );
        assert_eq!(ControlLayout::parse("'appmenu:'"), ControlLayout::default_layout());
    }
}
