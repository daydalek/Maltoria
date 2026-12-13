# Maltoria

## App update release contract

- The application updater reads public unified releases in `daydalek/Maltoria`,
  including prereleases. Publish using `PublishCIRelease.yml`; do not overwrite
  published versions. Tags are exactly `vX.Y.Z` with canonical decimal components
  (no leading zeros, each fits a UInt32) and must match `version.env`, the
  packaged macOS `CFBundleShortVersionString` and Linux package/payload version.
  The split `app-v*`, `vn-v*`, and `linux-v*` streams and the separate Wine
  repository are not app update channels.
- Keep the exact update asset names: `Maltoria-X.Y.Z-universal.zip`,
  `Maltoria-X.Y.Z-x86_64.AppImage`, `maltoria_X.Y.Z_amd64.deb`, and
  `maltoria-X.Y.Z-1.x86_64.rpm`. Published releases through v0.9.0 keep the
  `whisky_X.Y.Z_amd64.deb` and `whisky-X.Y.Z-1.x86_64.rpm` names; those builds
  do not select a later release that publishes only the maltoria packages.
  The macOS ZIP contains `Maltoria.app` with
 bundle ID `com.daydalek.Maltoria`; ad-hoc signatures do not waive Gatekeeper.
 Also publish `Maltoria-X.Y.Z-arm64.zip` (byte-identical to the universal ZIP)
 with `SHA256SUMS-macos-arm64`: builds up to 0.8.x only read that name.
- Include `SHA256SUMS-macos-universal` and `SHA256SUMS-linux-amd64` with one
  lowercase SHA-256, two spaces, and the exact filename per line. The release
  promotion script checks the package/report inventories and compares every
  uploaded draft asset size and GitHub SHA-256 digest before publishing. Update
  the updater, its fixtures and the release-contract tests together if the
  contract changes.

```bash
python3 -m unittest discover -s scripts/distribution -p 'test_ci_release.py' -v
python3 scripts/distribution/publish-ci-release.py --check-source apps/whisky-gpui/version.env
```

## GPUI app (`apps/whisky-gpui`)

```bash
cargo check --locked --manifest-path apps/whisky-gpui/Cargo.toml
cargo test --locked --manifest-path apps/whisky-gpui/Cargo.toml
```

Standalone Cargo package (own `Cargo.lock`, exact `=` pinned deps). `build.rs`
compiles `locales/*.toml` into the i18n string tables.

## i18n

```bash
python3 scripts/i18n.py check        # CI gate: structure, unused keys, banned patterns, literals, bridge codes
python3 scripts/i18n.py stats        # key/allowlist/coverage counts
python3 scripts/i18n.py find <text>  # locate a UI string by content
python3 -m unittest discover -s scripts -p 'test_i18n.py' -v
```

Translations live in `apps/whisky-gpui/locales/{en,zh-Hans,ja,ko,fr,es,it,de,ru}.toml`;
`en` is the reference locale every other file must match. Exceptions go in
`apps/whisky-gpui/locales/i18n-allowlist.toml` with a reason. See the
Localization section of `CONTRIBUTING.md`.

### Working with i18n — rules

- **Never inline text.** All user-facing strings go in the TOML files. `tr()`,
  `pick()` and inline `match i18n::locale()` for text no longer exist — new
  ones will not compile. Access strings via `s().section.key`,
  `s().section.method(args)` or `i18n::lookup(s().maps.<name>, id)`.
- **Always update all 9 locale files.** `en` defines the key set and placeholder
  set; build.rs fails the build on missing/extra keys, wrong kinds, mismatched
  placeholders or invalid plural categories in any other file.
- **Name keys by role, not by their English text**: `snake_case`, max 40 chars
  (e.g. `llama_cpp_ready_detail`, `prevent_throttling_tip`; suffixes like
  `_title`/`_tip`/`_detail`/`_label`/`_notice`/`_error`). Placeholders get
  descriptive names (`{count}`, `{label}`), never `{n}`/`{p01}`. `i18n.py check`
  enforces both.
- **Value kinds**: plain string → `&'static str` field; string array →
  `[&str; N]`; string with `{name}` → generated method; table with
  `zero`/`one`/`few`/`many`/`other` → plural method picked by CLDR categories
  (`other` + `{count}` required everywhere; `zero` used for `n == 0`;
  zh-Hans/ja/ko allow `{zero,other}`, en/de/es/it/fr require `one`+`other`,
  ru requires `one`+`few`+`many`+`other`; missing optional categories fall
  back to `other`); `[maps.*]` → runtime-keyed lookup, no placeholders allowed
  in values.
- **Placeholder order trap**: method parameters are the placeholders in
  *alphabetical* order, not template order. When adding/renaming a placeholder,
  the generated signature may change silently — check every call site.
- **fmt.rs is logic-only.** Composition/formatting logic stays there; its
  literals belong in TOML (e.g. `maps.month_name`, `play_time_*` templates).
- **Runtime-keyed maps** (`provider_label`, `source_label`, `config_*`,
  `bridge_*`): when adding a runtime ID in Rust (provider kind, metadata
  source, config field, `BridgeFailure` code in Swift), add the map key in all
  locales or the coverage tests / `check` will fail.
- **Exceptions**: only permanent, justified ones (product names, native
  language names, wire-schema titles, glyphs). Never add "temporary/pending"
  allowlist entries — translate instead.
- **Gotchas**: non-ASCII characters in TOML strings are fine as UTF-8; escape
  literal braces as `{{`/`}}`. `s()` is `pub(crate)` — views in other files use
  `crate::i18n::s()`.

### Verifying i18n changes

- After touching locales or call sites: `cargo check --locked` (build.rs
  validation), then `python3 scripts/i18n.py check` (must be 0 errors, 0
  warnings) before considering the change done.
- `i18n.py find <visible text>` locates the key for a string seen in the UI.
- Linux-gated files (`linux_hud.rs`, `upscale/linux.rs`, `linux_overlay.rs`)
  do not compile on macOS hosts — keep edits there mechanical and grep-verify
  referenced keys exist in `en.toml`.

### ALWAYS USE RG instead of GREP (IF RIPGREP IS USABLE)
