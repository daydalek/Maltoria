//! Visual tokens shared by every surface, with dynamic Light / Dark / System
//! appearance adaptation.
//!
//! Combines Material Design 3 tonal surface elevation and unified expressive
//! contours with the Google AI Era "Energy" color language (hand-tuned
//! hue-shifted pairings and "1 + 1 = 3" chromatic intersections) anchored to
//! Maltoria's indigo-violet and warm malt-gold identity.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui_kit::base::motion::{Easing, Spring, Transition};
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, RenderImage, Window, WindowAppearance};
use serde::{Deserialize, Serialize};

const WASHI_TEXTURE_JPG: &[u8] = include_bytes!("../resources/backgrounds/washi.jpg");
const WASHI_DARK_TEXTURE_JPG: &[u8] = include_bytes!("../resources/backgrounds/washi-dark.jpg");
const LINEN_TEXTURE_JPG: &[u8] = include_bytes!("../resources/backgrounds/linen.jpg");
const LINEN_DARK_TEXTURE_JPG: &[u8] = include_bytes!("../resources/backgrounds/linen-dark.jpg");
const PLASTER_TEXTURE_JPG: &[u8] = include_bytes!("../resources/backgrounds/plaster.jpg");
const PLASTER_DARK_TEXTURE_JPG: &[u8] = include_bytes!("../resources/backgrounds/plaster-dark.jpg");
const FROSTED_TEXTURE_JPG: &[u8] = include_bytes!("../resources/backgrounds/frosted.jpg");
const FROSTED_DARK_TEXTURE_JPG: &[u8] = include_bytes!("../resources/backgrounds/frosted-dark.jpg");

// MARK: - Core brand & M3 tonal baseline constants

/// Muted lavender-gray secondary label tone (M3 dark `onSurfaceVariant`).
pub(crate) const MUTED: u32 = 0x9b96a6;
/// Crisp off-white primary text (M3 dark `onSurface`).
pub(crate) const TEXT: u32 = 0xf0edf6;
/// Signature Maltoria warm malt-amber accent.
pub(crate) const ACCENT: u32 = 0xff891b;
pub(crate) const ACCENT_HOVER: u32 = 0xffa03d;
/// Light-mode accent: a deeper, less saturated amber so large filled
/// controls stay warm instead of reading as safety orange on a pale page.
pub(crate) const ACCENT_LIGHT: u32 = 0xdc6c12;
// Connection state. Added for the M1a status pill and failure dialog.
pub(crate) const SUCCESS: u32 = 0x3ecf8e;
pub(crate) const DANGER: u32 = 0xff5f57;

// Material Design 3 unified shape scale (expressive contours), tuned toward a
// rectangular language: every step stays inside 4–12 pt so a surface reads as
// a crisp rectangle and only its hierarchy changes.
/// Cover card curvature: tighter than the 10 pt macOS window corner so a cover
/// reads as a rectangle first and a rounded tile second.
pub(crate) const RADIUS_CARD: f32 = 8.;
pub(crate) const RADIUS_XS: f32 = 4.;
pub(crate) const RADIUS_SM: f32 = 6.;
pub(crate) const RADIUS_MD: f32 = 8.;
pub(crate) const RADIUS_LG: f32 = 10.;
pub(crate) const RADIUS_XL: f32 = 12.;

// MARK: - Material Design 3 Spacing Scale
//
// Every layout gap and padding in the app resolves to one of these steps.
// The scale is deliberately 2dp-granular at the low end (where dense desktop
// rows live) and 4dp-granular above 12dp, so no surface has to reach for an
// off-scale literal.

/// Hairline separation between a glyph and its label.
pub(crate) const SPACE_XXS: f32 = 2.;
/// Tight inner gap inside a chip or badge.
pub(crate) const SPACE_XS: f32 = 4.;
/// Compact row gap.
pub(crate) const SPACE_SM: f32 = 6.;
/// Default gap between sibling controls.
pub(crate) const SPACE_MD: f32 = 8.;
/// Dense container padding.
pub(crate) const SPACE_LG: f32 = 10.;
/// Standard component padding.
pub(crate) const SPACE_XL: f32 = 12.;
/// Card padding.
pub(crate) const SPACE_2XL: f32 = 16.;
/// Section padding.
pub(crate) const SPACE_3XL: f32 = 20.;
/// Gap between sections.
pub(crate) const SPACE_4XL: f32 = 24.;
/// Page gutter.
pub(crate) const SPACE_5XL: f32 = 32.;
/// Hero and empty-state gutter.
pub(crate) const SPACE_6XL: f32 = 40.;
/// Full-bleed showcase gutter.
pub(crate) const SPACE_7XL: f32 = 48.;

// MARK: - Material Design 3 Type Scale
//
// Roles rather than raw sizes: a role fixes size, weight and leading together
// so hierarchy stays coherent when a surface is retuned. Weights are exposed
// separately because most call sites already choose a weight for state
// (selected vs. unselected) and must keep that choice.

/// Material Design 3 type role. `Display*` is reserved for hero moments,
/// `Headline*` for page and dialog titles, `Title*` for section headers,
/// `Body*` for prose, and `Label*` for chips, badges and captions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TypeRole {
    DisplayLarge,
    DisplayMedium,
    DisplaySmall,
    HeadlineLarge,
    HeadlineMedium,
    HeadlineSmall,
    TitleLarge,
    TitleMedium,
    TitleSmall,
    BodyLarge,
    BodyMedium,
    BodySmall,
    LabelLarge,
    LabelMedium,
    LabelSmall,
}

/// Font size in px for a type role.
pub(crate) const fn type_size(role: TypeRole) -> f32 {
    match role {
        TypeRole::DisplayLarge => 28.,
        TypeRole::DisplayMedium => 24.,
        TypeRole::DisplaySmall => 22.,
        TypeRole::HeadlineLarge => 19.,
        TypeRole::HeadlineMedium => 17.,
        TypeRole::HeadlineSmall => 16.,
        TypeRole::TitleLarge => 15.,
        TypeRole::TitleMedium => 14.,
        TypeRole::TitleSmall => 13.,
        TypeRole::BodyLarge => 13.,
        TypeRole::BodyMedium => 12.,
        TypeRole::BodySmall => 11.,
        TypeRole::LabelLarge => 11.,
        TypeRole::LabelMedium => 10.,
        TypeRole::LabelSmall => 10.,
    }
}

/// Relative line height for a type role. Only applied through
/// [`crate::controls::typ_leading`], never implicitly, because single-line
/// chips and badges must keep their content-driven height.
pub(crate) const fn type_leading(role: TypeRole) -> f32 {
    match role {
        TypeRole::DisplayLarge | TypeRole::DisplayMedium => 1.15,
        TypeRole::DisplaySmall => 1.2,
        TypeRole::HeadlineLarge | TypeRole::HeadlineMedium => 1.25,
        TypeRole::HeadlineSmall => 1.3,
        TypeRole::TitleLarge => 1.35,
        TypeRole::TitleMedium | TypeRole::TitleSmall => 1.4,
        TypeRole::BodyLarge => 1.5,
        TypeRole::BodyMedium => 1.5,
        TypeRole::BodySmall => 1.45,
        TypeRole::LabelLarge | TypeRole::LabelMedium => 1.35,
        TypeRole::LabelSmall => 1.3,
    }
}

// MARK: - Material Design 3 Icon Size Scale

/// Inline glyph inside a chip or badge.
pub(crate) const ICON_XS: f32 = 10.;
/// Secondary action glyph.
pub(crate) const ICON_SM: f32 = 12.;
/// Default glyph for buttons and list rows.
pub(crate) const ICON_MD: f32 = 14.;
/// Navigation and toolbar glyph.
pub(crate) const ICON_LG: f32 = 16.;
/// Emphasized glyph.
pub(crate) const ICON_XL: f32 = 20.;
/// Empty-state and dialog-header glyph.
pub(crate) const ICON_2XL: f32 = 24.;
/// Hero glyph.
pub(crate) const ICON_3XL: f32 = 32.;

// Surfaces for the status pill and its dialog (M3 dark `surfaceContainer`).
pub(crate) const HOVER: u32 = 0xffffff12;
pub(crate) const SURFACE_BORDER: u32 = 0xffffff1c;
pub(crate) const OVERLAY: u32 = 0x0a090e99;

// MARK: - Material Design 3 Motion Tokens

// M3 duration tokens (the `short`/`medium`/`long` families). New motion should
// pick a token rather than a millisecond count.
pub(crate) const DURATION_SHORT_2: u64 = 100;
pub(crate) const DURATION_SHORT_3: u64 = 150;
pub(crate) const DURATION_SHORT_4: u64 = 200;
pub(crate) const DURATION_MEDIUM_1: u64 = 250;
pub(crate) const DURATION_MEDIUM_2: u64 = 300;
pub(crate) const DURATION_MEDIUM_3: u64 = 350;
pub(crate) const DURATION_MEDIUM_4: u64 = 400;
pub(crate) const DURATION_LONG_1: u64 = 450;
pub(crate) const DURATION_LONG_2: u64 = 500;

// The durations below are tuned to this app's feel and sit inside the M3
// short/medium/long families without landing exactly on a token. They are
// deliberately left at their tuned values: `Presence` only advances while it
// is still running, so shifting one of these by a few milliseconds is enough
// to change which frame an exit transition finishes on. Retune them together
// with the visual-test capture, never on their own.
/// Hover and other micro state changes.
pub(crate) const HOVER_MS: u64 = 180;
/// Card-focus transitions on the staggered timeline: opacity, node, connector.
pub(crate) const FOCUS_MS: u64 = 220;
/// Ambient backdrop crossfade.
pub(crate) const BACKDROP_MS: u64 = 420;
/// Detail panel presence.
pub(crate) const DETAIL_MS: u64 = 240;
/// Toast presence.
pub(crate) const NOTICE_MS: u64 = 180;
/// Sidebar width spring.
pub(crate) const SIDEBAR_MS: u64 = 320;
/// Default spatial spring response.
pub(crate) const SPRING_MS: u64 = 350;
/// Spatial spring response when "lively" motion is enabled.
pub(crate) const LIVELY_SPRING_MS: u64 = 460;

/// M3 `emphasized` — the default curve for on-screen movement and state
/// changes: a fast start that settles gently.
pub(crate) fn easing_emphasized() -> Easing {
    bezier(0.2, 0.0, 0.0, 1.0)
}

/// M3 `emphasizedDecelerate` — elements entering the screen.
pub(crate) fn easing_emphasized_decelerate() -> Easing {
    bezier(0.05, 0.7, 0.1, 1.0)
}

/// M3 `emphasizedAccelerate` — elements leaving the screen.
pub(crate) fn easing_emphasized_accelerate() -> Easing {
    bezier(0.3, 0.0, 0.8, 0.15)
}

/// M3 `standard` — small, utility-scale changes that must not draw attention.
pub(crate) fn easing_standard() -> Easing {
    bezier(0.2, 0.0, 0.0, 1.0)
}

/// M3 `standardDecelerate` — small elements entering.
pub(crate) fn easing_standard_decelerate() -> Easing {
    bezier(0.0, 0.0, 0.0, 1.0)
}

/// M3 `standardAccelerate` — small elements leaving.
pub(crate) fn easing_standard_accelerate() -> Easing {
    bezier(0.3, 0.0, 1.0, 1.0)
}

/// M3 `linear` — continuous, non-spatial progress such as a spinner sweep.
pub(crate) fn easing_linear() -> Easing {
    Easing::Linear
}

fn bezier(x1: f32, y1: f32, x2: f32, y2: f32) -> Easing {
    // The M3 control points above are all in range, so construction cannot
    // fail; fall back to the CSS default rather than panicking if that ever
    // changes.
    Easing::cubic_bezier(x1, y1, x2, y2).unwrap_or(Easing::Ease)
}

/// M3 standard transition for small, utility-scale UI updates (chevrons,
/// progress fills, border/surface tints). Snaps instantaneously when `motion`
/// is disabled.
#[allow(dead_code)]
pub(crate) fn transition_standard(ms: u64, motion: bool) -> Transition {
    Transition::new(Duration::from_millis(if motion { ms } else { 0 })).easing(easing_standard())
}

/// M3 emphasized-decelerate transition for entering panels, sheets, banners,
/// and inline confirmations.
#[allow(dead_code)]
pub(crate) fn transition_enter(ms: u64, motion: bool) -> Transition {
    Transition::new(Duration::from_millis(if motion { ms } else { 0 }))
        .easing(easing_emphasized_decelerate())
}

/// M3 emphasized-accelerate transition for dismissing panels, sheets, and
/// toasts.
#[allow(dead_code)]
pub(crate) fn transition_exit(ms: u64, motion: bool) -> Transition {
    Transition::new(Duration::from_millis(if motion { ms } else { 0 }))
        .easing(easing_emphasized_accelerate())
}

/// M3 emphasized transition for prominent on-screen state changes.
#[allow(dead_code)]
pub(crate) fn transition_emphasized(ms: u64, motion: bool) -> Transition {
    Transition::new(Duration::from_millis(if motion { ms } else { 0 })).easing(easing_emphasized())
}

/// Critically damped M3 spring for bounded disclosures and vertical reveals
/// (no overshoot, so height masks never bounce past content bounds).
#[allow(dead_code)]
pub(crate) fn spring_disclosure(motion: bool) -> Spring {
    Spring::new(Duration::from_millis(DURATION_MEDIUM_1))
        .with_damping(1.0)
        .with_epsilon(0.002)
        .with_travel(motion)
}

/// Responsive M3 spring for compact UI controls and micro-interactions.
#[allow(dead_code)]
pub(crate) fn spring_control(motion: bool) -> Spring {
    Spring::new(Duration::from_millis(DURATION_SHORT_4))
        .with_damping(0.9)
        .with_epsilon(0.002)
        .with_travel(motion)
}

static DARK_MODE: AtomicBool = AtomicBool::new(true);
/// Appearance mode the app currently resolves to, before the base tone has
/// its say: a black page in Light mode still renders with dark tokens.
static ACTIVE_MODE_DARK: AtomicBool = AtomicBool::new(true);
/// Base tone of the active appearance mode.
static ACTIVE_TONE: AtomicU8 = AtomicU8::new(0);
/// Tone chosen for Light appearance.
static LIGHT_TONE: AtomicU8 = AtomicU8::new(0);
/// Tone chosen for Dark appearance.
static DARK_TONE: AtomicU8 = AtomicU8::new(0);
/// `0` = uninitialized, `1` = Light, `2` = Dark, plus the active tone in the
/// high bits so a tone switch re-applies the palette.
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

/// Page background the tonal surface ramp is derived from. Light and dark
/// appearance keep independent choices, so the two modes never fight over a
/// single shared value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum BaseTone {
    #[default]
    Warm,
    White,
    Gray,
    Black,
    Washi,
    Linen,
    Plaster,
    Frosted,
}

impl BaseTone {
    const ALL: [BaseTone; 8] = [
        BaseTone::Warm,
        BaseTone::White,
        BaseTone::Gray,
        BaseTone::Black,
        BaseTone::Washi,
        BaseTone::Linen,
        BaseTone::Plaster,
        BaseTone::Frosted,
    ];

    fn to_index(self) -> u8 {
        self as u8
    }

    fn from_index(raw: u8) -> Self {
        Self::ALL.get(raw as usize).copied().unwrap_or(BaseTone::Warm)
    }

    pub(crate) fn from_wire(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "white" => Self::White,
            "gray" => Self::Gray,
            "black" => Self::Black,
            "washi" => Self::Washi,
            "linen" => Self::Linen,
            "plaster" => Self::Plaster,
            "frosted" => Self::Frosted,
            _ => Self::Warm,
        }
    }

    pub(crate) fn wire(self) -> &'static str {
        match self {
            Self::Warm => "warm",
            Self::White => "white",
            Self::Gray => "gray",
            Self::Black => "black",
            Self::Washi => "washi",
            Self::Linen => "linen",
            Self::Plaster => "plaster",
            Self::Frosted => "frosted",
        }
    }

    pub(crate) fn label(self, dark: bool) -> &'static str {
        let t = &crate::i18n::s().theme;
        match (self, dark) {
            (Self::Warm, false) => t.tone_warm,
            (Self::Warm, true) => t.tone_warm_dark,
            (Self::White, _) => t.tone_white,
            (Self::Gray, false) => t.tone_gray,
            (Self::Gray, true) => t.tone_gray_dark,
            (Self::Black, _) => t.tone_black,
            (Self::Washi, _) => t.tone_washi,
            (Self::Linen, _) => t.tone_linen,
            (Self::Plaster, _) => t.tone_plaster,
            (Self::Frosted, _) => t.tone_frosted,
        }
    }

    pub(crate) fn options(dark: bool) -> [(&'static str, &'static str); 8] {
        Self::ALL.map(|tone| (tone.label(dark), tone.wire()))
    }

    /// Page background plus the anchor the ramp moves toward: a darker warm
    /// neutral for a light page, a lighter one for a dark page. The anchor
    /// keeps each tone's character instead of greying every preset out.
    fn colors(self, dark: bool) -> (u32, u32) {
        match (self, dark) {
            (Self::Warm, false) => (0xf4f1ea, 0x2b2620),
            (Self::Warm, true) => (0x16151a, 0xcfcbf0),
            (Self::White, _) => (0xffffff, 0x000000),
            (Self::Gray, false) => (0xf2f2f4, 0x000000),
            (Self::Gray, true) => (0x1c1c1f, 0xffffff),
            (Self::Black, _) => (0x000000, 0xffffff),
            (Self::Washi, false) => (0xf9f7f4, 0x2b2620),
            (Self::Washi, true) => (0x222224, 0xe8e4dc),
            (Self::Linen, false) => (0xf5f4f1, 0x2a2824),
            (Self::Linen, true) => (0x202123, 0xe6e8ec),
            (Self::Plaster, false) => (0xf4f3f0, 0x282725),
            (Self::Plaster, true) => (0x2d2d2f, 0xe4e4e8),
            (Self::Frosted, false) => (0xf6f7f9, 0x1e222a),
            (Self::Frosted, true) => (0x1f1f27, 0xcfcbf0),
        }
    }

    fn texture_image(self, dark: bool) -> Option<Arc<RenderImage>> {
        static WASHI_LIGHT: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
        static WASHI_DARK: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
        static LINEN_LIGHT: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
        static LINEN_DARK: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
        static PLASTER_LIGHT: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
        static PLASTER_DARK: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
        static FROSTED_LIGHT: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
        static FROSTED_DARK: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
        match (self, dark) {
            (Self::Washi, false) => WASHI_LIGHT.get_or_init(|| decode_texture(WASHI_TEXTURE_JPG)).clone(),
            (Self::Washi, true) => WASHI_DARK.get_or_init(|| decode_texture(WASHI_DARK_TEXTURE_JPG)).clone(),
            (Self::Linen, false) => LINEN_LIGHT.get_or_init(|| decode_texture(LINEN_TEXTURE_JPG)).clone(),
            (Self::Linen, true) => LINEN_DARK.get_or_init(|| decode_texture(LINEN_DARK_TEXTURE_JPG)).clone(),
            (Self::Plaster, false) => PLASTER_LIGHT.get_or_init(|| decode_texture(PLASTER_TEXTURE_JPG)).clone(),
            (Self::Plaster, true) => PLASTER_DARK.get_or_init(|| decode_texture(PLASTER_DARK_TEXTURE_JPG)).clone(),
            (Self::Frosted, false) => FROSTED_LIGHT.get_or_init(|| decode_texture(FROSTED_TEXTURE_JPG)).clone(),
            (Self::Frosted, true) => FROSTED_DARK.get_or_init(|| decode_texture(FROSTED_DARK_TEXTURE_JPG)).clone(),
            (Self::Warm | Self::White | Self::Gray | Self::Black, _) => None,
        }
    }
}

fn decode_texture(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let mut rgba = image::load_from_memory(bytes).ok()?.to_rgba8();
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

pub(crate) fn base_tone(dark: bool) -> BaseTone {
    BaseTone::from_index(if dark {
        DARK_TONE.load(Ordering::Relaxed)
    } else {
        LIGHT_TONE.load(Ordering::Relaxed)
    })
}

pub(crate) fn set_base_tones(light: BaseTone, dark: BaseTone) {
    LIGHT_TONE.store(light.to_index(), Ordering::Relaxed);
    DARK_TONE.store(dark.to_index(), Ordering::Relaxed);
}

pub(crate) fn is_dark() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

pub(crate) fn set_dark(dark: bool) {
    DARK_MODE.store(dark, Ordering::Relaxed);
    ACTIVE_MODE_DARK.store(dark, Ordering::Relaxed);
    ACTIVE_TONE.store(base_tone(dark).to_index(), Ordering::Relaxed);
}

/// Make `tone` of the `mode_dark` appearance the active palette and return the
/// polarity the tokens must use: a black page renders dark whatever the OS
/// appearance says.
fn activate(mode_dark: bool, tone: BaseTone) -> bool {
    let (base, _) = tone.colors(mode_dark);
    let polarity = is_dark_color(base);
    DARK_MODE.store(polarity, Ordering::Relaxed);
    ACTIVE_MODE_DARK.store(mode_dark, Ordering::Relaxed);
    ACTIVE_TONE.store(tone.to_index(), Ordering::Relaxed);
    polarity
}

fn is_dark_color(color: u32) -> bool {
    let channel = |shift: u32| ((color >> shift) & 0xff) as f32;
    let luminance =
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0);
    luminance < 128.
}

fn active_colors() -> (u32, u32) {
    BaseTone::from_index(ACTIVE_TONE.load(Ordering::Relaxed))
        .colors(ACTIVE_MODE_DARK.load(Ordering::Relaxed))
}

/// Ramp amounts per tonal role, as `(light, dark)`. The dark palette climbs
/// further per step because its anchor sits much brighter than the light
/// palette's.
const RAMP_LOWEST: (f32, f32) = (-0.025, -0.016);
const RAMP_SURFACE: (f32, f32) = (0.03, 0.049);
const RAMP_LOW: (f32, f32) = (0.03, 0.032);
const RAMP_CONTAINER: (f32, f32) = (0.06, 0.065);
const RAMP_HIGH: (f32, f32) = (0.095, 0.113);
const RAMP_HIGHEST: (f32, f32) = (0.14, 0.168);

/// One rung of the tonal ramp: `amount` of the way from the page background
/// toward the tone's anchor. Negative amounts recede instead of elevate.
fn mix(base: u32, anchor: u32, amount: f32) -> u32 {
    let channel = |shift: u32| -> u32 {
        let from = ((base >> shift) & 0xff) as f32;
        let to = ((anchor >> shift) & 0xff) as f32;
        (from + (to - from) * amount).round().clamp(0., 255.) as u32
    };
    channel(16) << 16 | channel(8) << 8 | channel(0)
}

fn ramp(amount: f32) -> u32 {
    let (base, anchor) = active_colors();
    mix(base, anchor, amount)
}

fn step(role: (f32, f32)) -> f32 {
    if is_dark() { role.1 } else { role.0 }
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
    let mode_dark = resolved.is_dark();
    let tone = base_tone(mode_dark);
    let dark = activate(mode_dark, tone);
    crate::app_icon::sync_appearance(dark);
    let kit_mode = if dark { ThemeMode::Dark } else { ThemeMode::Light };
    let target_tag = (if dark { 2 } else { 1 }) | (tone.to_index() << 2);
    // `SYNCED_THEME_STATE` is process-wide while `Theme::global` is per-App:
    // a second `App` (tests, extra windows) whose tag already matches still
    // holds gpui-kit's default colors, so the brand tokens must be applied
    // whenever this app's theme doesn't already carry them.
    let expected_primary: gpui_kit::Hsla =
        gpui_kit::rgb(if dark { ACCENT } else { ACCENT_LIGHT }).into();
    if Theme::global(cx).mode != kit_mode
        || SYNCED_THEME_STATE.load(Ordering::Relaxed) != target_tag
        || Theme::global(cx).colors.primary != expected_primary
    {
        Theme::change(kit_mode, None, cx);
        Theme::update(cx, |theme| {
            let white: gpui_kit::Hsla = gpui_kit::rgb(0xffffff).into();
            let (primary, primary_hover, primary_active) = if dark {
                (ACCENT, ACCENT_HOVER, 0xe0740e)
            } else {
                (ACCENT_LIGHT, 0xe87a1f, 0xc35f0c)
            };
            let primary: gpui_kit::Hsla = gpui_kit::rgb(primary).into();
            let primary_hover: gpui_kit::Hsla = gpui_kit::rgb(primary_hover).into();
            let primary_active: gpui_kit::Hsla = gpui_kit::rgb(primary_active).into();
            let popover: gpui_kit::Hsla = gpui_kit::rgb(ramp(step((-0.015, 0.055)))).into();
            let tonal_container: gpui_kit::Hsla = gpui_kit::rgb(ramp(step((0.045, 0.11)))).into();
            let tonal_border: gpui_kit::Hsla = gpui_kit::rgb(ramp(step((0.09, 0.2)))).into();
            let border: gpui_kit::Hsla = gpui_kit::rgb(ramp(step((0.07, 0.1)))).into();
            theme.colors.background = gpui_kit::rgb(bg()).into();
            theme.colors.popover = popover;
            theme.colors.secondary = gpui_kit::rgb(ramp(step((0.03, 0.06)))).into();
            theme.colors.secondary_hover = gpui_kit::rgb(ramp(step((0.05, 0.08)))).into();
            theme.colors.secondary_active = gpui_kit::rgb(ramp(step((0.07, 0.1)))).into();
            theme.colors.muted = gpui_kit::rgb(ramp(step((0.03, 0.06)))).into();
            theme.colors.border = border;
            theme.colors.input = border;
            theme.colors.list = popover;
            theme.colors.list_hover = gpui_kit::rgb(ramp(step((0.03, 0.075)))).into();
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
            if dark {
                theme.colors.ring = gpui_kit::rgba(0xffb06699).into();
                theme.colors.selection = gpui_kit::rgba(0xff891b38).into();
            } else {
                theme.colors.ring = gpui_kit::rgba(0xc25a0070).into();
                theme.colors.selection = gpui_kit::rgba(0xff891b2e).into();
            }
        });
        SYNCED_THEME_STATE.store(target_tag, Ordering::Relaxed);
    }
    kit_mode
}

// MARK: - Material Design 3 Tonal Surface Hierarchy

pub(crate) fn bg() -> u32 {
    active_colors().0
}

pub(crate) fn bg_texture() -> Option<Arc<RenderImage>> {
    BaseTone::from_index(ACTIVE_TONE.load(Ordering::Relaxed))
        .texture_image(ACTIVE_MODE_DARK.load(Ordering::Relaxed))
}

pub(crate) fn surface() -> u32 {
    ramp(step(RAMP_SURFACE))
}

/// M3 `surfaceContainerLowest` — deepest recessed container.
pub(crate) fn surface_container_lowest() -> u32 {
    ramp(step(RAMP_LOWEST))
}

/// M3 `surfaceContainerLow` — primary section & card surface (replaces heavy borders).
pub(crate) fn surface_container_low() -> u32 {
    ramp(step(RAMP_LOW))
}

/// M3 `surfaceContainer` — default elevated panel surface.
pub(crate) fn surface_container() -> u32 {
    ramp(step(RAMP_CONTAINER))
}

/// M3 `surfaceContainerHigh` — interactive chips, cards on hover, dialogs.
pub(crate) fn surface_container_high() -> u32 {
    ramp(step(RAMP_HIGH))
}

/// M3 `surfaceContainerHighest` — prominent switches, active pills, snackbars.
pub(crate) fn surface_container_highest() -> u32 {
    ramp(step(RAMP_HIGHEST))
}

// MARK: - Material Design 3 Elevation
//
// M3 expresses elevation primarily as a tonal surface shift rather than a
// drop shadow; shadows are a secondary cue reserved for surfaces that float
// above content (dialogs, menus, toasts). Components ask for a level and let
// this mapping pick the tone.

/// The tonal container that carries M3 elevation `level` (0 = base surface,
/// 5 = highest). Levels above 3 saturate at `surfaceContainerHighest`.
pub(crate) fn elevation_surface(level: u8) -> u32 {
    match level {
        0 => bg(),
        1 => surface_container_low(),
        2 => surface_container(),
        3 => surface_container_high(),
        _ => surface_container_highest(),
    }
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

/// Pressed (active) state layer. M3 stacks a stronger state layer on top of
/// the hover layer, so a press reads as a distinct step rather than a repeat
/// of hover.
pub(crate) fn pressed() -> u32 {
    if is_dark() { 0xffffff2e } else { 0x00000022 }
}

/// Pressed state layer for an already-selected surface.
pub(crate) fn pressed_selected() -> u32 {
    if is_dark() { 0xff891b47 } else { 0xff891b38 }
}

/// Focus-visible ring. Kept separate from `accent_fg` so keyboard focus can
/// stay legible against an accent-filled selected surface.
pub(crate) fn focus_ring() -> u32 {
    if is_dark() { 0xffb066 } else { 0xc25a00 }
}

/// Translucent focus halo drawn outside the ring so focus never reads as a
/// border change on the component itself.
pub(crate) fn focus_halo() -> u32 {
    if is_dark() { 0xff891b3d } else { 0xe0740e33 }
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
    ramp(step((0.005, 0.035))) << 8 | 0xf2
}

pub(crate) fn sidebar_gradient() -> (u32, u32) {
    (
        ramp(step((0.035, 0.049))) << 8 | 0xff,
        ramp(step((0.07, 0.02))) << 8 | 0xff,
    )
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
    ramp(step((0.035, 0.13)))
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

/// One gradient colour stop: an `0xRRGGBBAA` value and its position in `0..=1`.
pub(crate) type Stop = (u32, f32);

/// Hue-shifted intelligence gradient (violet -> electric blue -> electric cyan).
///
/// The middle stop is hand-picked rather than interpolated. A straight
/// violet-to-cyan blend passes through a flat periwinkle that reads as a
/// washed-out midpoint; the electric-blue stop keeps the transition saturated
/// and lets the hue drift toward cyan the way blue light does as luminance
/// rises.
pub(crate) fn energy_intelligence_gradient() -> [Stop; 3] {
    if is_dark() {
        [(0x9b6bffff, 0.), (0x6f8bffff, 0.5), (0x38bdf8ff, 1.)]
    } else {
        [(0x7c3aedff, 0.), (0x5b6cf0ff, 0.5), (0x0ea5e9ff, 1.)]
    }
}

/// Hue-shifted Maltoria spark gradient (electric violet -> coral-pink -> malt amber).
///
/// The middle stop is the "1 + 1 = 3" intersection hue: where violet energy
/// and warm malt light overlap, coral-pink blooms. Interpolating violet
/// straight to amber instead passes through a dusty rose (`0xd98c8d`) that
/// loses the luminosity the identity depends on.
pub(crate) fn energy_malt_gradient() -> [Stop; 3] {
    if is_dark() {
        [(0xb490ffff, 0.), (0xff7597ff, 0.5), (0xff891bff, 1.)]
    } else {
        [(0x7c3aedff, 0.), (0xe11d48ff, 0.5), (0xe8770fff, 1.)]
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

/// Border for an [`installed_bg`] success container.
#[allow(dead_code)]
pub(crate) fn installed_border() -> u32 {
    if is_dark() { 0x3ecf8e55 } else { 0x16885245 }
}

/// Semantic informational foreground token (distinct from accent/warning).
#[allow(dead_code)]
pub(crate) fn info_fg() -> u32 {
    if is_dark() { 0x7dd3fc } else { 0x0369a1 }
}

/// Translucent informational container fill.
#[allow(dead_code)]
pub(crate) fn info_bg() -> u32 {
    if is_dark() { 0x38bdf81a } else { 0x0284c714 }
}

/// Border for an [`info_bg`] container.
#[allow(dead_code)]
pub(crate) fn info_border() -> u32 {
    if is_dark() { 0x38bdf84d } else { 0x0284c740 }
}

pub(crate) fn warning_fg() -> u32 {
    if is_dark() { 0xf5a623 } else { 0xb86e00 }
}

pub(crate) fn danger_fg() -> u32 {
    if is_dark() { 0xff6b63 } else { 0xd93830 }
}

/// Translucent danger container: the fill of an error banner or inline
/// failure row.
pub(crate) fn danger_bg() -> u32 {
    if is_dark() { 0xff5f571a } else { 0xd9383014 }
}

/// Border for a [`danger_bg`] container.
pub(crate) fn danger_border() -> u32 {
    if is_dark() { 0xff5f574d } else { 0xd9383040 }
}

/// Translucent warning container.
pub(crate) fn warning_bg() -> u32 {
    if is_dark() { 0xf5a62318 } else { 0xb86e0014 }
}

/// Border for a [`warning_bg`] container.
pub(crate) fn warning_border() -> u32 {
    if is_dark() { 0xf5a62344 } else { 0xb86e0040 }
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
    use std::sync::{Mutex, MutexGuard};

    /// The palette globals are process-wide, so the tests that flip them must
    /// not run concurrently.
    static PALETTE: Mutex<()> = Mutex::new(());

    fn lock_palette() -> MutexGuard<'static, ()> {
        PALETTE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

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
        let _guard = lock_palette();
        set_base_tones(BaseTone::Warm, BaseTone::Warm);
        set_dark(true);
        let dark_bg = bg();
        assert_eq!(text(), TEXT);

        set_dark(false);
        assert_ne!(bg(), dark_bg);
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
    fn base_tone_moves_the_page_and_keeps_the_ramp_ordered() {
        let luminance = |color: u32| {
            let channel = |shift: u32| ((color >> shift) & 0xff) as f32;
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        };
        // A black page renders dark whatever the OS appearance says, and a
        // white page renders light.
        assert!(is_dark_color(BaseTone::Black.colors(false).0));
        assert!(!is_dark_color(BaseTone::White.colors(true).0));
        for tone in BaseTone::ALL {
            for mode_dark in [false, true] {
                let (base, anchor) = tone.colors(mode_dark);
                let polarity = is_dark_color(base);
                assert_eq!(polarity, luminance(base) < 128.);
                let amount = |role: (f32, f32)| if polarity { role.1 } else { role.0 };
                let ladder = [
                    mix(base, anchor, amount(RAMP_LOWEST)),
                    base,
                    mix(base, anchor, amount(RAMP_LOW)),
                    mix(base, anchor, amount(RAMP_CONTAINER)),
                    mix(base, anchor, amount(RAMP_HIGH)),
                    mix(base, anchor, amount(RAMP_HIGHEST)),
                ];
                for pair in ladder.windows(2) {
                    let (lower, higher) = (luminance(pair[0]), luminance(pair[1]));
                    assert!(
                        if polarity { lower <= higher } else { lower >= higher },
                        "ramp out of order for {tone:?} dark={mode_dark}: {pair:#x?}"
                    );
                }
            }
        }
    }

    #[test]
    fn base_tone_wire_round_trip() {
        for tone in BaseTone::ALL {
            assert_eq!(BaseTone::from_wire(tone.wire()), tone);
        }
        assert_eq!(BaseTone::from_wire("unknown"), BaseTone::Warm);
    }

    #[test]
    fn textured_base_tones_decode_cleanly() {
        for dark in [false, true] {
            for tone in [BaseTone::Warm, BaseTone::White, BaseTone::Gray, BaseTone::Black] {
                assert!(tone.texture_image(dark).is_none());
            }
            for tone in [BaseTone::Washi, BaseTone::Linen, BaseTone::Plaster, BaseTone::Frosted] {
                let image = tone
                    .texture_image(dark)
                    .unwrap_or_else(|| panic!("texture {:?} (dark={dark}) must decode", tone));
                let size = image.size(0);
                assert!(size.width.0 > 0 && size.height.0 > 0);
            }
        }
    }

    #[test]
    fn provider_category_tokens_differ_across_themes() {
        let _guard = lock_palette();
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

    #[test]
    fn semantic_callout_tokens_differ_across_themes() {
        let _guard = lock_palette();
        set_dark(true);
        let dark = [installed_border(), info_fg(), info_bg(), info_border()];
        set_dark(false);
        let light = [installed_border(), info_fg(), info_bg(), info_border()];
        for (d, l) in dark.into_iter().zip(light) {
            assert_ne!(d, l);
        }
        set_dark(true);
    }

    #[test]
    fn motion_helpers_construct_valid_policies() {
        for motion in [false, true] {
            let _ = transition_standard(DURATION_SHORT_4, motion);
            let _ = transition_enter(DURATION_SHORT_4, motion);
            let _ = transition_exit(DURATION_SHORT_3, motion);
            let _ = transition_emphasized(DURATION_MEDIUM_1, motion);
            assert!(spring_disclosure(motion).epsilon() > 0.0);
            assert!(spring_control(motion).epsilon() > 0.0);
        }
    }
}
