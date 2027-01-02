# Maltoria desktop design

Maltoria is a collection of works first and a runtime manager second. The work supplies the color and the character; the surrounding UI is paper or graphite, with a single warm malt accent. Keep existing user choices of base tone, texture, library layout, scale and motion.

## Composition

- **Library:** place title and studio/year *under* the artwork, never over its subject. A landscape cover can occupy two columns. A stable caption slot accommodates two lines of CJK or Latin title text without moving adjacent covers. Only selection, running state or an actual cloud entry needs a marker. Library counters are text aligned along the trailing edge, not separate badges.
- **Immersive:** give the active work the viewport, leaving a 56 px shelf cue when there is more content. Landscape images may run full bleed; portrait art is shown intact against its own atmospheric background. Scrims belong behind white type, not over the entire right-hand illustration. The frame can dissolve, but there is only one interactive set of actions. Previous/next are available without hovering.
- **Detail:** keep cover, title and play together. Artwork dimensions may change without moving the primary action. Summary and credits read as a column, not as a stack of nested cards. The detail palette may borrow from the cover; label contrast must survive light, dark, low-quality and missing artwork alike.
- **Workflows:** give each operation one visible primary action and a stable place to report progress or recovery. Use semantic color for real results and warnings, not feature categories. A background task should not seize focus; preserve user control during transfers.
- **Focus and return:** keyboard focus, hover and selection are distinct. Use existing focus handles, context menus, scroll restoration and action routing. Preserve all domain behavior; never drop an action to make the view simpler.

## Where to make changes

Use [theme.rs](../apps/whisky-gpui/src/theme.rs) and [controls.rs](../apps/whisky-gpui/src/controls.rs). Do not create a second theme or duplicate a local collection of arbitrary colors.

| Need | Existing vocabulary |
|---|---|
| Canvas / surface / selected item / overlay | `bg()`, tonal `surface_container_*`, `selected_bg()`, `overlay()` |
| Primary and secondary text | `text()`, `subtext()`, `muted_color()`; type roles from `Display` to `Label` |
| Action or focus | `accent_fg()`, `ACCENT`, `ON_MALT`, `focus_ring()`; distinguish glyph/label colors from fill colors |
| Quantities that change in place | `font_features(theme::tabular_figures())` preserves the normal font for surrounding text |
| Space and size | 4/8/12/16/24/32/48 px for grouping; 2 or 6 px for glyph alignment; retain minimum targets and resize behavior |
| Shapes and elevation | 4–12 px corner tokens. Hairlines mark divisions; shadows are for overlays. A permanent row or a heading rarely needs its own background |
| Interaction | `FocusableControl`, `track_key_focus`, `InteractiveExt`, actual button states and available-action checks |
| Motion | policy through `motion_enabled`; 140 ms hover, 210 ms sidebar, 240 ms detail/ambient change. Loading animation indicates actual work, not service identity |

The original cover fixtures are generated locally and licensed with the project; do not include real user libraries, real cloud accounts or personal saves in presentation captures.

## Visual acceptance

Use the actual desktop application and the same fixture, language, window size and appearance on both revisions. Inspect artwork framing, low-contrast copy, long titles, pointer and keyboard feedback and returns from detail. Probe both a compact and a wider window. A passing unit test or a plausible rendered mockup is not evidence that a native screen looks right. Record the build, screenshots, tested states and platform limitations alongside the change.
