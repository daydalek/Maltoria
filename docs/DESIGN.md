# Maltoria Design System

This document records the visual design language, token architecture, shared component primitives, and motion rules for the Maltoria GPUI desktop application (`apps/whisky-gpui`).

## Philosophy & Brand Identity

Maltoria pairs **Material Design 3** tonal surface hierarchy and expressive contours with the **Google AI-era "Energy"** color and motion language, anchored to Maltoria's indigo-violet and warm malt-amber brand identity (`Maltoria-logo.png`).

Three principles guide every surface:

1. **Utility-first restraint.** Maltoria is a desktop game launcher and translation workbench. Ambient color and motion should clarify state — never compete with game artwork or reading ergonomics.
2. **Hand-tuned color over blind math.** Pure algorithmic tonal interpolation washes out dark-mode surfaces and produces muddy midpoints in gradients. Both the dark cosmic-slate palette and the light warm-linen palette are tuned by hand.
3. **One implementation per pattern.** Dialogs, navigation rows, tab strips, chips, badges, and section cards each resolve to a single shared helper in [`controls.rs`](../apps/whisky-gpui/src/controls.rs) so state feedback stays consistent across every window.

### Brand Mark

The Maltoria emblem (`apps/whisky-gpui/resources/AppIcon.appiconset/128R128x1.png`, derived from `Maltoria-logo.png`) is bundled directly into the binary and decoded once into a cached `RenderImage`:

- `brand_mark(size)` — squircle-clipped emblem (`radius = clamp(size * 0.24, 4dp, 16dp)`) with a subtle hairline border (`card_border()`). Used at `48px` in the About Maltoria modal.
- `brand_wordmark()` — `20px` emblem paired with `Maltoria` in `TypeRole::LabelLarge` (`FontWeight::SEMIBOLD`, `subtext()`). Used in the expanded library sidebar footer.

## Color & Surface System

All color tokens live in [`theme.rs`](../apps/whisky-gpui/src/theme.rs) and adapt dynamically to `AppearanceMode` (`System`, `Light`, `Dark`).

### Base & Tonal Surface Hierarchy

Dark mode uses a deep cosmic slate-violet base; Light mode uses a low-glare warm alabaster/linen base to avoid harsh glare during long library sessions.

| Token | M3 Role | Dark | Light | Typical Use |
| --- | --- | --- | --- | --- |
| `bg()` | `surface` | `#16151a` | `#f4f1ea` | Window canvas |
| `surface_container_lowest()` | `surfaceContainerLowest` | `#131218` | `#f9f7f2` | Deepest recessed wells |
| `surface_container_low()` | `surfaceContainerLow` | `#1c1a24` | `#eeeae0` | Section cards, dialogs |
| `surface_container()` | `surfaceContainer` | `#22202c` | `#e8e3d8` | Default elevated panels |
| `surface_container_high()` | `surfaceContainerHigh` | `#2b2837` | `#e1dbd0` | Segmented tracks, chips, hover cards |
| `surface_container_highest()` | `surfaceContainerHighest` | `#353244` | `#d8d1c4` | Prominent switches, active pills |

`elevation_surface(level)` maps M3 elevation levels `0..=5` onto this tonal ladder (saturating at `surface_container_highest()` above level 3).

### Brand, Semantic & Category Tokens

- **Primary accent:** Malt amber (`#ff891b` dark / `#e8770f` light), paired with `accent_fg()`, `accent_subtle_bg()`, `accent_subtle_hover()`, `accent_subtle_border()`, and `pill_selected_text()`.
- **Status pairs:** `danger_fg` / `danger_bg` / `danger_border`, `warning_fg` / `warning_bg` / `warning_border`, `installed_fg` / `installed_bg`, `live_dot()`. Every pair defines both dark and light values.
- **Translation provider categories:** Local (`cat_local_*`, emerald), OAuth (`cat_oauth_*`, violet), API (`cat_api_*`, sky blue).

### AI-Era "Energy" Palette & Three-Stop Gradients

AI translation and capture surfaces use a dedicated hue-shifted Energy palette (`energy_indigo`, `energy_violet`, `energy_cyan`, `energy_coral`, `energy_spark`, `energy_surface_bg`, `energy_surface_border`) and two three-stop gradients:

- **`energy_intelligence_gradient()`**: violet → electric blue → electric cyan (`#9b6bff → #6f8bff → #38bdf8` dark; `#7c3aed → #5b6cf0 → #0ea5e9` light). The hand-picked electric-blue midpoint prevents the flat, washed-out periwinkle produced by a linear two-stop blend.
- **`energy_malt_gradient()`**: electric violet → coral-pink → malt amber (`#b490ff → #ff7597 → #ff891b` dark; `#7c3aed → #e11d48 → #e8770f` light). The coral-pink midpoint models the "1 + 1 = 3" chromatic intersection where violet energy meets warm malt light, avoiding the dusty rose (`#d98c8d`) of direct linear interpolation.

Because GPUI's `Background` carries two color stops, `energy_gradient_fill` splits each three-stop gradient at its midpoint into two adjacent piecewise-linear halves.

## Token Scales

Layout literals across `apps/whisky-gpui/src/` resolve to the scales in `theme.rs`.

### Spacing Scale

2dp-granular up to `12dp` for dense desktop rows, then 4dp-granular above `12dp`:

| Token | Value | Use |
| --- | --- | --- |
| `SPACE_XXS` | `2px` | Hairline glyph/label separation |
| `SPACE_XS` | `4px` | Tight inner chip/badge gap |
| `SPACE_SM` | `6px` | Compact row gap |
| `SPACE_MD` | `8px` | Default sibling gap |
| `SPACE_LG` | `10px` | Dense container padding |
| `SPACE_XL` | `12px` | Standard component padding |
| `SPACE_2XL` | `16px` | Card padding |
| `SPACE_3XL` | `20px` | Section padding |
| `SPACE_4XL` | `24px` | Gap between sections |
| `SPACE_5XL` | `32px` | Page gutter |
| `SPACE_6XL` | `40px` | Hero / empty-state gutter |
| `SPACE_7XL` | `48px` | Full-bleed showcase gutter |

### Type Scale (`TypeRole`)

Fifteen M3 roles fix font size (`type_size`) and relative line height (`type_leading`) together via `TypeExt::typ(role)` (single-line controls) and `TypeExt::typ_leading(role)` (multi-line prose). Font weight remains at the call site so controls can signal state (e.g., selected vs. unselected) without breaking the role.

| Role | Size | Leading | Role | Size | Leading |
| --- | --- | --- | --- | --- | --- |
| `DisplayLarge` | `28px` | `1.15` | `TitleSmall` | `13px` | `1.40` |
| `DisplayMedium` | `24px` | `1.15` | `BodyLarge` | `13px` | `1.50` |
| `DisplaySmall` | `22px` | `1.20` | `BodyMedium` | `12px` | `1.50` |
| `HeadlineLarge` | `19px` | `1.25` | `BodySmall` | `11px` | `1.45` |
| `HeadlineMedium` | `17px` | `1.25` | `LabelLarge` | `11px` | `1.35` |
| `HeadlineSmall` | `16px` | `1.30` | `LabelMedium` | `10px` | `1.35` |
| `TitleLarge` | `15px` | `1.35` | `LabelSmall` | `10px` | `1.30` |
| `TitleMedium` | `14px` | `1.40` | | | |

### Icon & Shape Scales

- **Icons:** `ICON_XS` (`10px`), `ICON_SM` (`12px`), `ICON_MD` (`14px`), `ICON_LG` (`16px`), `ICON_XL` (`20px`), `ICON_2XL` (`24px`), `ICON_3XL` (`32px`). All icons are monochrome outline glyphs from Lucide.
- **Corner radii:** `RADIUS_XS` (`8px`), `RADIUS_SM` (`12px`), `RADIUS_MD` (`16px`), `RADIUS_LG` (`24px`), `RADIUS_XL` (`28px`), plus `rounded_full()` for pills, chips, and circular icon buttons.

## Interaction States & Shared Primitives

All shared primitives live in [`controls.rs`](../apps/whisky-gpui/src/controls.rs):

- **State layers (`InteractiveExt`):** `.interactive()` and `.interactive_accent()` apply paired M3 hover (`hover()` / `accent_subtle_hover()`) and pressed (`pressed()` / `pressed_selected()`) state layers so presses read as a distinct step rather than a repeat of hover.
- **Keyboard focus:** `FocusableControl` and `track_key_focus` attach a persisted `FocusHandle` and draw `focus_ring()` + `focus_halo()` on `:focus-visible`, kept separate from `accent_fg()` so focus stays legible on accent-filled selections.
- **Modals:** `dialog_frame` and `dialog_frame_pinned` back all 12 modal dialogs with consistent header height, framing, backdrop scrim (`overlay()`), and keyboard focus trapping.
- **Navigation:** `nav_row` backs both the main library sidebar and the detached Settings window sidebar with a `36px` full-pill M3 Navigation Drawer row, active tonal indicator, and optional count badge.
- **Controls & containers:** `segmented_track` / `segmented_item` (`SegmentedStyle::Accent` or `SegmentedStyle::Tonal`), `filter_chip`, `pill_badge`, `divider_line`, and `section_card`.

## Motion & Reduce Motion

### Duration & Easing Tokens

`theme.rs` provides the M3 duration scale (`DURATION_SHORT_2` 100 ms through `DURATION_LONG_2` 500 ms) and M3 cubic-bezier easing curves (`easing_emphasized`, `easing_emphasized_decelerate`, `easing_emphasized_accelerate`, `easing_standard`, `easing_standard_decelerate`, `easing_standard_accelerate`, `easing_linear`) for new motion.

Existing transitions retain their app-tuned constants (kept aligned with `Presence` frame timing):

| Constant | Duration | Usage |
| --- | --- | --- |
| `HOVER_MS` | `180 ms` | Hover and micro state transitions |
| `NOTICE_MS` | `180 ms` | Toast presence |
| `FOCUS_MS` | `220 ms` | Staggered timeline card focus, node, and connector |
| `DETAIL_MS` | `240 ms` | Game detail panel presence |
| `SIDEBAR_MS` | `320 ms` | Sidebar collapse/expand width spring |
| `SPRING_MS` | `350 ms` | Default spatial spring response (`LIVELY_SPRING_MS`: `460 ms`) |
| `BACKDROP_MS` | `420 ms` | Ambient artwork backdrop crossfade |

### System Reduce Motion

`WhiskyApp::motion_enabled(cx)` evaluates `self.motion && !cx.reduce_motion()`, honouring both the OS Reduce Motion accessibility setting and the in-app `⌘⇧M` toggle. Every timing, spring-travel, scroll-bounce, and Energy pulse gate routes through this check.

### Conversational Cadence (`EnergyState`)

`energy_status_pill` expresses the four-stage AI cadence through motion rather than static icon swaps alone:

- **`Idle` / `Ready`:** Holds still so chrome recedes when AI is not actively working.
- **`Listening`:** Breathes its cyan presence dot using a wall-clock sine wave.
- **`Thinking`:** Breathes its spark glyph at twice the `Listening` cadence.
- **Reduced motion:** Pulse returns a steady `1.0` when `cx.reduce_motion()` is active.

`energy_banner` is deliberately static — it marks that a background job is active without pulling attention away from primary content.

## Deliberate Non-Goals & Known Follow-Ups

### Deliberate Non-Goals

- **Algorithmic tonal palette generation:** Rejected in favour of hand-tuned dark/light palettes and explicit three-stop gradients.
- **Desktop splash screen & audio cues:** Unnecessary friction for a desktop utility.
- **Dual-tone / filled icon overlays & onboarding illustrations:** Lucide monochrome outlines keep the UI quiet alongside dense game cover art.

### Known Follow-Ups

- Wire `elevation_surface(level)` into dialogs, popovers, and menus instead of fixed `surface_container_low()` calls.
- Extend pressed state layers from shared components to the remaining ad-hoc `.hover()` sites across individual views.
- Bridge Maltoria's `theme.rs` tokens into `gpui-kit`'s native `Theme` token structs where appropriate.
- Stabilize the visual-regression capture harness so async cover loading and spring settling produce deterministic screenshots.
