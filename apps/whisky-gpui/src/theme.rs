//! Visual tokens shared by every surface, with dynamic Light / Dark / System
//! appearance adaptation.
//!
//! Combines Material Design 3 tonal surface elevation and unified expressive
//! contours with the Google AI Era "Energy" color language (hand-tuned
//! hue-shifted pairings and "1 + 1 = 3" chromatic intersections) anchored to
//! Maltoria's indigo-violet and warm malt-gold identity.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, Window, WindowAppearance};
use serde::{Deserialize, Serialize};

// MARK: - Core brand & M3 tonal baseline constants

/// Deep cosmic slate-violet base surface (M3 dark `surface`).
pub(crate) const BG: u32 = 0x16151a;
/// Muted lavender-gray secondary label tone (M3 dark `onSurfaceVariant`).
pub(crate) const MUTED: u32 = 0x9b96a6;
/// Crisp off-white primary text (M3 dark `onSurface`).
pub(crate) const TEXT: u32 = 0xf0edf6;
/// Signature Maltoria warm malt-amber accent.
pub(crate) const ACCENT: u32 = 0xff891b;
pub(crate) const ACCENT_HOVER: u32 = 0xffa03d;
// Connection state. Added for the M1a status pill and failure dialog.
pub(crate) const SUCCESS: u32 = 0x3ecf8e;
pub(crate) const DANGER: u32 = 0xff5f57;

// Material Design 3 unified shape scale (expressive contours).
pub(crate) const RADIUS_XS: f32 = 8.;
pub(crate) const RADIUS_SM: f32 = 12.;
pub(crate) const RADIUS_MD: f32 = 16.;
pub(crate) const RADIUS_LG: f32 = 24.;
#[allow(dead_code)]
pub(crate) const RADIUS_XL: f32 = 28.;

// Surfaces for the status pill and its dialog (M3 dark `surfaceContainer`).
pub(crate) const HOVER: u32 = 0xffffff12;
pub(crate) const SURFACE: u32 = 0x1f1d26;
pub(crate) const SURFACE_BORDER: u32 = 0xffffff1c;
pub(crate) const OVERLAY: u32 = 0x0a090e99;

// Animation durations (aligned with M3 Emphasized / Standard motion).
pub(crate) const HOVER_MS: u64 = 180;
/// Card-focus transitions on the staggered timeline: opacity, node, connector.
pub(crate) const FOCUS_MS: u64 = 220;
pub(crate) const BACKDROP_MS: u64 = 420;
pub(crate) const DETAIL_MS: u64 = 240;
pub(crate) const NOTICE_MS: u64 = 180;
pub(crate) const SIDEBAR_MS: u64 = 320;
pub(crate) const SPRING_MS: u64 = 350;
pub(crate) const LIVELY_SPRING_MS: u64 = 460;

static DARK_MODE: AtomicBool = AtomicBool::new(true);
/// `0` = uninitialized, `1` = Light, `2` = Dark.
/// `gpui_kit::init` defaults to `ThemeMode::Light`, so checking `Theme::global(cx).mode`
/// alone would skip applying our palette when the app launches in Light mode.
static SYNCED_THEME_STATE: AtomicU8 = AtomicU8::new(0);

/// User-facing appearance preference: follow OS appearance or force Light/Dark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AppearanceMode {
    #[default]
    System,
    Light,
    Dark,
}

pub(crate) fn appearance_options() -> [(&'static str, &'static str); 3] {
    let t = &crate::i18n::s().theme;
    [(t.system, "system"), (t.light, "light"), (t.dark, "dark")]
}

impl AppearanceMode {
    pub(crate) fn from_wire(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    pub(crate) fn wire(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        let t = &crate::i18n::s().theme;
        match self {
            Self::System => t.system,
            Self::Light => t.light,
            Self::Dark => t.dark,
        }
    }

    pub(crate) fn icon_name(self) -> &'static str {
        match self {
            Self::System => "sun-moon",
            Self::Light => "sun",
            Self::Dark => "moon",
        }
    }

    pub(crate) fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }

    pub(crate) fn resolve(self, system: WindowAppearance) -> ThemeMode {
        match self {
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
            Self::System => match system {
                WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeMode::Light,
                WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
            },
        }
    }

    pub(crate) fn window_override(self) -> Option<WindowAppearance> {
        match self {
            Self::System => None,
            Self::Light => Some(WindowAppearance::Light),
            Self::Dark => Some(WindowAppearance::Dark),
        }
    }
}

pub(crate) fn is_dark() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

pub(crate) fn set_dark(dark: bool) {
    DARK_MODE.store(dark, Ordering::Relaxed);
}

/// Synchronize the global `gpui-kit` component theme and local M3 tonal surface
/// tokens with `mode` and the current OS `WindowAppearance`.
pub(crate) fn sync_theme(
    mode: AppearanceMode,
    window: Option<&Window>,
    cx: &mut App,
) -> ThemeMode {
    let system = window
        .map(Window::appearance)
        .unwrap_or_else(|| cx.window_appearance());
    let resolved = mode.resolve(system);
    let dark = resolved.is_dark();
    set_dark(dark);
    let target_tag = if dark { 2 } else { 1 };
    // `SYNCED_THEME_STATE` is process-wide while `Theme::global` is per-App:
    // a second `App` (tests, extra windows) whose tag already matches still
    // holds gpui-kit's default colors, so the brand tokens must be applied
    // whenever this app's theme doesn't already carry them.
    let expected_primary: gpui_kit::Hsla =
        gpui_kit::rgb(if dark { ACCENT } else { 0xe8770f }).into();
    if Theme::global(cx).mode != resolved
        || SYNCED_THEME_STATE.load(Ordering::Relaxed) != target_tag
        || Theme::global(cx).colors.primary != expected_primary
    {
        Theme::change(resolved, None, cx);
        Theme::update(cx, |theme| {
            let white: gpui_kit::Hsla = gpui_kit::rgb(0xffffff).into();
            if dark {
                let primary: gpui_kit::Hsla = gpui_kit::rgb(ACCENT).into();
                let primary_hover: gpui_kit::Hsla = gpui_kit::rgb(ACCENT_HOVER).into();
                let primary_active: gpui_kit::Hsla = gpui_kit::rgb(0xe0740e).into();
                let tonal_container: gpui_kit::Hsla = gpui_kit::rgb(0x2b2835).into();
                let tonal_border: gpui_kit::Hsla = gpui_kit::rgb(0x3b3748).into();
                theme.colors.primary = primary;
                theme.colors.primary_hover = primary_hover;
                theme.colors.primary_active = primary_active;
                theme.colors.primary_foreground = white;
                theme.colors.button_primary = primary;
                theme.colors.button_primary_hover = primary_hover;
                theme.colors.button_primary_active = primary_active;
                theme.colors.button_primary_foreground = white;
                theme.colors.progress_bar = primary;
                theme.colors.slider_bar = primary;
                theme.colors.caret = primary;
                theme.colors.accent = tonal_container;
                theme.tokens.accent = tonal_container.into();
                theme.colors.list_active = tonal_container;
                theme.colors.list_active_border = tonal_border;
                theme.colors.ring = gpui_kit::rgba(0xa78bfa99).into();
                theme.colors.selection = gpui_kit::rgba(0xff891b38).into();
                theme.colors.popover = gpui_kit::rgb(0x23212d).into();
            } else {
                // Soft Solarized-inspired warm alabaster/linen light palette
                // (low-glare neutral warmth without a heavy yellow cast).
                let primary: gpui_kit::Hsla = gpui_kit::rgb(0xe8770f).into();
                let primary_hover: gpui_kit::Hsla = gpui_kit::rgb(0xf4841b).into();
                let primary_active: gpui_kit::Hsla = gpui_kit::rgb(0xd16808).into();
                let tonal_container: gpui_kit::Hsla = gpui_kit::rgb(0xe6e1d7).into();
                let tonal_border: gpui_kit::Hsla = gpui_kit::rgb(0xd4cec2).into();
                let soft_bg: gpui_kit::Hsla = gpui_kit::rgb(0xf4f1ea).into();
                let soft_popover: gpui_kit::Hsla = gpui_kit::rgb(0xf8f6f0).into();
                let soft_secondary: gpui_kit::Hsla = gpui_kit::rgb(0xebe6dc).into();
                let soft_secondary_hover: gpui_kit::Hsla = gpui_kit::rgb(0xe3ddd1).into();
                let soft_secondary_active: gpui_kit::Hsla = gpui_kit::rgb(0xdad3c6).into();
                let soft_border: gpui_kit::Hsla = gpui_kit::rgb(0xdcd6ca).into();
                theme.colors.background = soft_bg;
                theme.colors.popover = soft_popover;
                theme.colors.secondary = soft_secondary;
                theme.colors.secondary_hover = soft_secondary_hover;
                theme.colors.secondary_active = soft_secondary_active;
                theme.colors.muted = soft_secondary;
                theme.colors.border = soft_border;
                theme.colors.input = soft_border;
                theme.colors.list = soft_popover;
                theme.colors.list_hover = gpui_kit::rgb(0xede8df).into();
                theme.colors.primary = primary;
                theme.colors.primary_hover = primary_hover;
                theme.colors.primary_active = primary_active;
                theme.colors.primary_foreground = white;
                theme.colors.button_primary = primary;
                theme.colors.button_primary_hover = primary_hover;
                theme.colors.button_primary_active = primary_active;
                theme.colors.button_primary_foreground = white;
                theme.colors.progress_bar = primary;
                theme.colors.slider_bar = primary;
                theme.colors.caret = primary;
                theme.colors.accent = tonal_container;
                theme.tokens.accent = tonal_container.into();
                theme.colors.list_active = tonal_container;
                theme.colors.list_active_border = tonal_border;
                theme.colors.table_active = tonal_container;
                theme.colors.table_active_border = tonal_border;
                theme.colors.selection = gpui_kit::rgba(0xff891b2e).into();
                theme.colors.ring = gpui_kit::rgba(0x7c3aed70).into();
            }
        });
        SYNCED_THEME_STATE.store(target_tag, Ordering::Relaxed);
    }
    resolved
}

// MARK: - Material Design 3 Tonal Surface Hierarchy

pub(crate) fn bg() -> u32 {
    if is_dark() { BG } else { 0xf4f1ea }
}

pub(crate) fn surface() -> u32 {
    if is_dark() { SURFACE } else { 0xeeeae1 }
}

/// M3 `surfaceContainerLowest` — deepest recessed container.
#[allow(dead_code)]
pub(crate) fn surface_container_lowest() -> u32 {
    if is_dark() { 0x131218 } else { 0xf9f7f2 }
}

/// M3 `surfaceContainerLow` — primary section & card surface (replaces heavy borders).
pub(crate) fn surface_container_low() -> u32 {
    if is_dark() { 0x1c1a24 } else { 0xeeeae0 }
}

/// M3 `surfaceContainer` — default elevated panel surface.
#[allow(dead_code)]
pub(crate) fn surface_container() -> u32 {
    if is_dark() { 0x22202c } else { 0xe8e3d8 }
}

/// M3 `surfaceContainerHigh` — interactive chips, cards on hover, dialogs.
#[allow(dead_code)]
pub(crate) fn surface_container_high() -> u32 {
    if is_dark() { 0x2b2837 } else { 0xe1dbd0 }
}

/// M3 `surfaceContainerHighest` — prominent switches, active pills, snackbars.
#[allow(dead_code)]
pub(crate) fn surface_container_highest() -> u32 {
    if is_dark() { 0x353244 } else { 0xd8d1c4 }
}

pub(crate) fn surface_border() -> u32 {
    if is_dark() { SURFACE_BORDER } else { 0x00000014 }
}

pub(crate) fn divider() -> u32 {
    if is_dark() { 0xffffff0d } else { 0x0000000f }
}

pub(crate) fn text() -> u32 {
    if is_dark() { TEXT } else { 0x262522 }
}

pub(crate) fn subtext() -> u32 {
    if is_dark() { 0xc9c4d4 } else { 0x535049 }
}

pub(crate) fn muted_color() -> u32 {
    if is_dark() { MUTED } else { 0x7a766e }
}

pub(crate) fn hover() -> u32 {
    if is_dark() { HOVER } else { 0x0000000a }
}

pub(crate) fn hover_strong() -> u32 {
    if is_dark() { 0xffffff1a } else { 0x00000012 }
}

pub(crate) fn selected_bg() -> u32 {
    if is_dark() { 0xffffff1a } else { 0x00000010 }
}

pub(crate) fn card_bg() -> u32 {
    if is_dark() { 0xffffff09 } else { 0x00000006 }
}

pub(crate) fn card_bg_subtle() -> u32 {
    if is_dark() { 0xffffff05 } else { 0x00000004 }
}

pub(crate) fn card_border() -> u32 {
    if is_dark() { 0xffffff0e } else { 0x0000000e }
}

#[allow(dead_code)]
pub(crate) fn section_bg() -> u32 {
    if is_dark() { 0xffffff08 } else { 0x00000005 }
}

pub(crate) fn section_border() -> u32 {
    if is_dark() { 0xffffff0c } else { 0x0000000e }
}

pub(crate) fn toolbar_bg() -> u32 {
    if is_dark() { 0x1b1922f5 } else { 0xf3f0e8f2 }
}

pub(crate) fn sidebar_gradient() -> (u32, u32) {
    if is_dark() {
        (0x1f1d28ff, 0x181620ff)
    } else {
        (0xede9e0ff, 0xe6e1d6ff)
    }
}

pub(crate) fn placeholder_gradient() -> (u32, u32) {
    if is_dark() {
        (0xffffff12, 0xffffff04)
    } else {
        (0x0000000b, 0x00000004)
    }
}

pub(crate) fn portrait_bg() -> u32 {
    if is_dark() { 0x181620ff } else { 0x00000008 }
}

pub(crate) fn badge_bg() -> u32 {
    if is_dark() { 0xffffff0d } else { 0x00000009 }
}

pub(crate) fn badge_text() -> u32 {
    if is_dark() { 0xc1bccb } else { 0x49454f }
}

pub(crate) fn round_btn_bg() -> u32 {
    if is_dark() { 0xffffff0b } else { 0x00000008 }
}

pub(crate) fn round_btn_border() -> u32 {
    if is_dark() { 0xffffff10 } else { 0x00000010 }
}

pub(crate) fn round_btn_hover() -> u32 {
    if is_dark() { 0xffffff1f } else { 0x00000014 }
}

pub(crate) fn toast_bg() -> u32 {
    if is_dark() { 0x2e2b38 } else { 0xede9e0 }
}

pub(crate) fn toast_border() -> u32 {
    if is_dark() { 0xffffff1e } else { 0x00000016 }
}

pub(crate) fn overlay() -> u32 {
    if is_dark() { OVERLAY } else { 0x00000044 }
}

pub(crate) fn star_empty() -> u32 {
    if is_dark() { 0xffffff26 } else { 0x00000020 }
}

pub(crate) fn timeline_dot_idle() -> u32 {
    if is_dark() { 0x5c5769 } else { 0xb5afc2 }
}

pub(crate) fn code_bg() -> u32 {
    if is_dark() { 0x00000040 } else { 0x00000007 }
}

pub(crate) fn pill_selected_text() -> u32 {
    if is_dark() { 0xffffff } else { 0x262522 }
}

// MARK: - Google AI Era "Energy" Palette (Hue-Shifted + "1 + 1 = 3" Activation)

/// Cosmic indigo anchor for AI reasoning / translation surfaces.
#[allow(dead_code)]
pub(crate) fn energy_indigo() -> u32 {
    if is_dark() { 0x7c7eff } else { 0x4f46e5 }
}

/// Luminous violet midpoint for AI active states.
pub(crate) fn energy_violet() -> u32 {
    if is_dark() { 0xb490ff } else { 0x7c3aed }
}

/// Hue-shifted high-luminance electric cyan (blues bend toward cyan as luminance rises).
pub(crate) fn energy_cyan() -> u32 {
    if is_dark() { 0x38bdf8 } else { 0x0284c7 }
}

/// Hue-shifted luminous coral-pink (warm amber/red curves into coral-pink as luminance rises).
#[allow(dead_code)]
pub(crate) fn energy_coral() -> u32 {
    if is_dark() { 0xff7597 } else { 0xe11d48 }
}

/// "1 + 1 = 3" chromatic intersection hue sparked where violet & warm/cyan energy layers overlap.
pub(crate) fn energy_spark() -> u32 {
    if is_dark() { 0xe879f9 } else { 0xc026d3 }
}

/// Subtle translucent surface container for active AI energy pills and banners.
pub(crate) fn energy_surface_bg() -> u32 {
    if is_dark() { 0x8b5cf624 } else { 0x7c3aed14 }
}

/// Translucent violet-spark border for active AI energy containers.
pub(crate) fn energy_surface_border() -> u32 {
    if is_dark() { 0xb490ff66 } else { 0x7c3aed4d }
}

/// Hue-shifted intelligence gradient stops (violet -> electric cyan) for `linear_gradient`.
pub(crate) fn energy_intelligence_gradient() -> (u32, u32) {
    if is_dark() {
        (0x9b6bffff, 0x38bdf8ff)
    } else {
        (0x7c3aedff, 0x0ea5e9ff)
    }
}

/// Hue-shifted Maltoria spark gradient stops (electric violet -> luminous malt coral/amber).
pub(crate) fn energy_malt_gradient() -> (u32, u32) {
    if is_dark() {
        (0xb490ffff, 0xff891bff)
    } else {
        (0x7c3aedff, 0xe8770fff)
    }
}

/// Single dominant hue for the Translation / LunaHook AI module.
pub(crate) fn module_translation_fg() -> u32 {
    energy_violet()
}

// Frosted controls drawn over cover artwork (status badges, play circles,
// hero navigation). Dark values match the M0 baseline verbatim.
pub(crate) fn art_chip_bg() -> u32 {
    if is_dark() { 0x000000a8 } else { 0xffffffc8 }
}

pub(crate) fn play_circle_bg() -> u32 {
    if is_dark() { 0x141416bb } else { 0xffffffd0 }
}

pub(crate) fn hero_nav_bg() -> u32 {
    if is_dark() { 0x14141699 } else { 0xffffffb0 }
}

pub(crate) fn art_control_fg() -> u32 {
    if is_dark() { 0xffffff } else { 0x1c1c1e }
}

pub(crate) fn art_control_border() -> u32 {
    if is_dark() { 0xffffff22 } else { 0x00000020 }
}

pub(crate) fn role_chip_bg() -> u32 {
    if is_dark() { 0x141416cc } else { 0xffffffcc }
}

pub(crate) fn role_chip_text() -> u32 {
    if is_dark() { 0xffa347 } else { 0xd05c00 }
}

pub(crate) fn live_dot() -> u32 {
    if is_dark() { SUCCESS } else { 0x1d9d63 }
}

pub(crate) fn accent_fg() -> u32 {
    if is_dark() { ACCENT } else { 0xd86b06 }
}

pub(crate) fn accent_subtle_bg() -> u32 {
    if is_dark() { 0xff891b24 } else { 0xff891b1a }
}

pub(crate) fn accent_subtle_hover() -> u32 {
    if is_dark() { 0xff891b33 } else { 0xff891b29 }
}

pub(crate) fn accent_subtle_border() -> u32 {
    if is_dark() { 0xff891b88 } else { 0xe0740e70 }
}

pub(crate) fn installed_fg() -> u32 {
    if is_dark() { 0x52d184 } else { 0x168852 }
}

pub(crate) fn installed_bg() -> u32 {
    if is_dark() { 0x3ecf8e1f } else { 0x1d9d631a }
}

pub(crate) fn warning_fg() -> u32 {
    if is_dark() { 0xf5a623 } else { 0xb86e00 }
}

pub(crate) fn danger_fg() -> u32 {
    if is_dark() { 0xff6b63 } else { 0xd93830 }
}

pub(crate) fn slider_track_bg() -> u32 {
    if is_dark() { 0xffffff18 } else { 0x00000016 }
}

pub(crate) fn slider_thumb_border() -> u32 {
    if is_dark() { 0xffffff33 } else { 0x0000002e }
}

// Provider category semantic colors (Local = Emerald, OAuth = Violet, API = Sky Blue).
pub(crate) fn cat_local_fg() -> u32 {
    if is_dark() { 0x4ade80 } else { 0x15803d }
}

pub(crate) fn cat_local_bg() -> u32 {
    if is_dark() { 0x22c55e1f } else { 0x16a34a16 }
}

pub(crate) fn cat_local_border() -> u32 {
    if is_dark() { 0x22c55e55 } else { 0x16a34a45 }
}

pub(crate) fn cat_oauth_fg() -> u32 {
    if is_dark() { 0xc084fc } else { 0x7c3aed }
}

pub(crate) fn cat_oauth_bg() -> u32 {
    if is_dark() { 0xa855f724 } else { 0x7c3aed16 }
}

pub(crate) fn cat_oauth_border() -> u32 {
    if is_dark() { 0xa855f75c } else { 0x7c3aed45 }
}

pub(crate) fn cat_api_fg() -> u32 {
    if is_dark() { 0x60a5fa } else { 0x2563eb }
}

pub(crate) fn cat_api_bg() -> u32 {
    if is_dark() { 0x3b82f624 } else { 0x2563eb16 }
}

pub(crate) fn cat_api_border() -> u32 {
    if is_dark() { 0x3b82f65c } else { 0x2563eb45 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_mode_wire_and_cycle_round_trip() {
        for mode in [AppearanceMode::System, AppearanceMode::Light, AppearanceMode::Dark] {
            assert_eq!(AppearanceMode::from_wire(mode.wire()), mode);
        }
        assert_eq!(AppearanceMode::from_wire("unknown"), AppearanceMode::System);
        assert_eq!(AppearanceMode::System.next(), AppearanceMode::Light);
        assert_eq!(AppearanceMode::Light.next(), AppearanceMode::Dark);
        assert_eq!(AppearanceMode::Dark.next(), AppearanceMode::System);
    }

    #[test]
    fn appearance_mode_resolves_system_and_explicit_overrides() {
        assert_eq!(
            AppearanceMode::System.resolve(WindowAppearance::Light),
            ThemeMode::Light
        );
        assert_eq!(
            AppearanceMode::System.resolve(WindowAppearance::VibrantLight),
            ThemeMode::Light
        );
        assert_eq!(
            AppearanceMode::System.resolve(WindowAppearance::Dark),
            ThemeMode::Dark
        );
        assert_eq!(
            AppearanceMode::System.resolve(WindowAppearance::VibrantDark),
            ThemeMode::Dark
        );
        assert_eq!(
            AppearanceMode::Light.resolve(WindowAppearance::Dark),
            ThemeMode::Light
        );
        assert_eq!(
            AppearanceMode::Dark.resolve(WindowAppearance::Light),
            ThemeMode::Dark
        );
    }

    #[test]
    fn dynamic_tokens_switch_between_dark_and_light() {
        set_dark(true);
        assert_eq!(bg(), BG);
        assert_eq!(surface(), SURFACE);
        assert_eq!(text(), TEXT);

        set_dark(false);
        assert_ne!(bg(), BG);
        assert_ne!(surface(), SURFACE);
        assert_ne!(text(), TEXT);
        for rgba_token in [
            surface_border(),
            divider(),
            hover(),
            hover_strong(),
            selected_bg(),
            card_bg(),
            card_bg_subtle(),
            card_border(),
            section_bg(),
            section_border(),
            portrait_bg(),
            badge_bg(),
            round_btn_bg(),
            round_btn_border(),
            round_btn_hover(),
            toast_border(),
            overlay(),
            star_empty(),
            code_bg(),
        ] {
            let color = gpui_kit::rgba(rgba_token);
            assert!(
                (color.r - color.g).abs() < 0.02 && (color.g - color.b).abs() < 0.02,
                "expected neutral gray rgba token, got 0x{rgba_token:08x} -> {color:?}"
            );
        }

        set_dark(true);
    }

    #[test]
    fn provider_category_tokens_differ_across_themes() {
        set_dark(true);
        let dark = [
            cat_local_fg(),
            cat_local_bg(),
            cat_local_border(),
            cat_oauth_fg(),
            cat_oauth_bg(),
            cat_oauth_border(),
            cat_api_fg(),
            cat_api_bg(),
            cat_api_border(),
        ];

        set_dark(false);
        let light = [
            cat_local_fg(),
            cat_local_bg(),
            cat_local_border(),
            cat_oauth_fg(),
            cat_oauth_bg(),
            cat_oauth_border(),
            cat_api_fg(),
            cat_api_bg(),
            cat_api_border(),
        ];
        for (d, l) in dark.into_iter().zip(light) {
            assert_ne!(d, l);
        }

        set_dark(true);
    }
}
