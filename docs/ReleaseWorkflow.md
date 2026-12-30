# Release Workflow

This document describes the current release paths for `daydalek/Maltoria` and its companion Wine runtime.

## Release streams

| Stream | Repository | Tags | Main artifact |
| --- | --- | --- | --- |
| Maltoria (all platforms) | `daydalek/Maltoria` | `vX.Y.Z`, from successful CI | macOS ZIP, Linux deb/rpm/AppImage |
| macOS legacy stream | `daydalek/Maltoria` | `vn-vX.Y.Z`, `app-vX.Y.Z` | `Maltoria-X.Y.Z-arm64.zip` |
| Whisky Linux GPUI | `daydalek/Maltoria` | `linux-vX.Y.Z` | deb, rpm and AppImage |
| Wine Libraries | `daydalek/ge-proton-macos-wine` | `vX.Y.Z` | `Libraries.tar.gz` |
| Hitode Runtime (`adv-run`) | `daydalek/hitode` | `adv-run-vX.Y.Z` | `Hitode-X.Y.Z-adv-run-macos-arm64.tar.gz`, `wine11-sse-strip.tar.xz`, `wine11-win64.tar.xz` |

The app workflow publishes prereleases with ad-hoc signatures. Users download and replace the app manually. The current Wine runtime requires macOS 27+ on Apple Silicon with Rosetta 2; the app target itself has a macOS 15.0 deployment target.

## App release

The authoritative macOS GPUI workflow is [AppRelease.yml](../.github/workflows/AppRelease.yml), which invokes `./build.sh run whisky-macos-gpui-arm64`. Linux GPUI uses [LinuxRelease.yml](../.github/workflows/LinuxRelease.yml) and its reusable distribution and package acceptance jobs.

### Automatic CI packages

Every non-documentation push to `main` automatically builds installable packages in
[CI.yml](../.github/workflows/CI.yml), after SwiftLint, SwiftFormat, third-party checks
and WhiskyKit tests pass. No manual dispatch or file upload is required.

- macOS: `macos-arm64-X.Y.Z` contains the ad-hoc signed ZIP, source archive,
  `SHA256SUMS`, build information and release notes. The job verifies the app's
  resources and signatures before uploading.
- Linux: the reusable distribution workflow builds one Release payload and uploads
  `linux-deb`, `linux-rpm` and `linux-appimage`. Its package-manager and production
  window smoke jobs must pass before the complete CI run is green. Download packages
  from a successful CI run's **Artifacts** section, alongside the smoke evidence.

The shared development package version comes from
[`apps/whisky-gpui/version.env`](../apps/whisky-gpui/version.env). Update it when
preparing a new version. Linux tag builds still derive their version from
`linux-vX.Y.Z`; an explicit manual version overrides the development default.
Main pushes and pull requests run validation. CI builds distribution packages
for `vX.Y.Z` tag pushes and manual runs, with artifacts retained for seven days.
Tag builds take the package version from the tag.

To publish a unified GitHub prerelease, run [PublishCIRelease.yml](../.github/workflows/PublishCIRelease.yml)
with the `run_id` of a successful version-tag push or manual `main` CI run.
The workflow verifies both platforms' versions, source commits and checksums.
For a manual run it creates the version tag at the tested commit when needed.
Published versions are immutable.

The platform-specific tag workflows below remain available for separate releases.

### Prepare the release

1. Review the changes and update `CHANGELOG.md` for the app version.
2. Run the relevant checks before tagging. The macOS release workflow also runs WhiskyBridge and GPUI tests before building; Linux runs shared-core, bridge, GPUI and package checks.
3. Choose the app version `X.Y.Z`. The workflow derives the version from the tag and supplies the build number from `github.run_number` at build time. macOS and Linux use independent version streams.

### Build and publish

For example, after committing the release changes:

```sh
git tag -a vn-vX.Y.Z -m "Whisky X.Y.Z"
git push origin vn-vX.Y.Z
```

Pushing a matching tag runs the app release workflow. It builds an arm64 Release app, applies ad-hoc signatures to executable files and nested bundles, verifies the signatures, packages the ZIP, and verifies the extracted app again.

The workflow uploads these assets, checks `SHA256SUMS`, and publishes a GitHub prerelease in this repository:

- `Whisky-X.Y.Z-arm64.zip`
- `SHA256SUMS`
- `build-info.json`
- `RELEASE-NOTES.md`

An existing release for the same tag has its matching assets replaced and its prerelease metadata updated. Treat a tag push as authorization to publish those assets.

To build for review through Actions, run **Build and release Whisky app** with `workflow_dispatch` and supply `version: X.Y.Z`. Manual runs upload the `whisky-app-release` Actions artifact for inspection.

For a local package:

```sh
./build.sh run whisky-macos-gpui-arm64 --version X.Y.Z --build-number 123
```

Use a suitable numeric build number. Output goes to a fresh directory under `../Maltoria-build/distribution/whisky-macos-gpui-arm64/`, outside the checkout because the local LunaHook build requires its artifacts to stay out of the source tree. If the checkout's parent is not writable, output falls back to `$XDG_CACHE_HOME/maltoria-build/distribution/` or `~/.cache/maltoria-build/distribution/` when `XDG_CACHE_HOME` is unset. Local builds use the same ad-hoc signing and ZIP verification path.

### Signing and update behavior

Current ZIP releases use ad-hoc signatures and require the user's Gatekeeper approval where applicable. Apple notarization is a separate distribution step.

Maltoria can check the unified GitHub Releases stream, including prereleases,
once per launch when online. Automatic app checks are off by default; users can
enable them or check manually in Network & Updates. Wine checks have their own
toggle. Offline mode blocks both.
The updater verifies GitHub and published SHA-256 checksums. On macOS and
AppImage it replaces the app after quitting; Gatekeeper may still require the
user's approval on macOS. For deb and rpm it provides the verified file and
package-manager command rather than taking administrator privileges. Manual
downloads remain available at [app Releases](https://github.com/daydalek/Maltoria/releases).
The empty Sparkle appcast is not used.

`UpdateHomebrewTap.yml` is scoped to `github.repository == 'frankea/Whisky'` and updates the upstream maintainer's tap. This fork distributes its app through GitHub Releases.

## Wine Libraries release

Wine is built and published in [daydalek/ge-proton-macos-wine](https://github.com/daydalek/ge-proton-macos-wine). Its release workflow and `scripts/ci/build-release.sh` define the build inputs and packaging steps.

The current build compiles the locked CrossOver Wine 26.3 source with the GE multimedia port and compatibility patches, builds the locked dependencies, and assembles the Whisky Libraries tree with digest-pinned DXVK-macOS 1.10.3 and MoltenVK. The distributed tree contains `Wine/`, `DXVK/`, `GE-Media/`, and `WhiskyWineVersion.plist` under `Libraries/`.

1. Update and validate the maintained Wine source tree, source locks, dependency locks and license inventory in the Wine repository as required.
2. Run its source checks. Branch pushes and pull requests run source checks; `v*` tag pushes and full manual runs also build Libraries on the configured macOS 27+ runner with Rosetta 2.
3. Push a `vX.Y.Z` release tag in the Wine repository. The workflow builds, verifies, checks archive digests, publishes a prerelease and refreshes the public runtime channel.
4. Inspect the published assets and reports. Record target-device game playback acceptance separately from static build checks.

The release publishes:

- `Libraries.tar.gz` and `Libraries-sources.tar.gz`
- `WhiskyWineVersion.plist` and `SHA256SUMS`
- `release-manifest.json` and `RELEASE-NOTES.md`
- `Libraries-privacy-audit.json`, `Libraries-static-check.json`, and `Libraries-ffmpeg-capabilities.json`

The corresponding source archive carries the prepared source and build material. Use the Wine repository's locks, source archive and reports to audit the specific release.

The `libraries_only` manual option selects a legacy released-runtime packaging check. Use the full build path to validate the current source and FFmpeg configuration.

### Runtime channel

`scripts/ci/publish-runtime-channel.py` in the Wine repository validates published assets and writes `WhiskyWineVersion.plist` to the `runtime-channel` branch. It runs after a tagged build is published and through the separate **Publish Wine runtime channel** workflow on release publication/editing or manual dispatch.

The manifest records the exact release asset `downloadURL`, the archive SHA-256, runtime version and component metadata. Formal releases and prereleases can supply channel updates.

The runtime version is generated as `11.0.(POC_RUNTIME_VERSION_BASE + GITHUB_RUN_NUMBER)` and is independent of the public release tag. The migration base continues the published `11.0.x` sequence rather than restarting it. The app compares this runtime version for update prompts. Normal checks share a one-hour in-process manifest cache; setup and explicit retries request fresh metadata. The app validates the manifest URL and SHA-256 and verifies the downloaded archive before installing it.

The shared runtime installs at `~/Library/Application Support/com.daydalek.Maltoria/Libraries/`.

## Hitode (`adv-run`) runtime release

The optional Apple Silicon macOS Hitode backend is built and published in [daydalek/hitode](https://github.com/daydalek/hitode) by `.github/workflows/adv-run-runtime.yml`. Pushing an `adv-run-vX.Y.Z` tag builds:

- `Hitode-X.Y.Z-adv-run-macos-arm64.tar.gz` — standalone Apple Silicon `adv-run` CLI (static FFmpeg, GPU + Media, ad-hoc signed with Hardened Runtime + `allow-jit`).
- `wine11-sse-strip.tar.xz` — stripped i386 Wine 11.0 userland with Hitode and ported GE-Proton compatibility patches, prefix template, OpenAL Soft 1.19.1, and code identity tables.
- `wine11-win64.tar.xz` — optional AMD64 modules under `wine64-dist/` with the Wine64 inventory.
- `adv-run-manifest.json` and `SHA256SUMS.txt`.

`tools/release/publish_adv_run_channel.py` verifies draft assets before publication and updates `runtime-channel-v2` for stable tags or `runtime-channel-beta` for prereleases. Set `MALTORIA_HITODE_BETA=1` in the bridge environment for beta tests. Preserve the v1 `runtime-channel` branch and its release assets for older clients. New clients fall back to v1 only on an HTTP 404 from stable v2. A newer installed version is never automatically downgraded.

In Runtime settings, enable Windows x64 games and install/update Hitode to fetch Wine64. Both Wine archives are independently reusable by digest and staged together with the CLI before replacing `~/Library/Application Support/com.daydalek.Maltoria/Runtimes/adv-run/`. Disabling x64 keeps the installed files. Win64 uses the per-game `wine64-prefix` and does not share the Win32 registry or user directories. Keep existing saves in place.

Run `HitodeIntegration.yml` with the exact Hitode tag and independently verified manifest SHA-256. Set repository variables `HITODE_TAG` and `HITODE_MANIFEST_SHA256` to enable weekly acceptance against a pinned release. App promotion and the app updater retain their existing asset contract.

## Pages and distribution URLs

[Documentation.yml](../.github/workflows/Documentation.yml) is manually dispatched. It generates API documentation, overlays `dist/pages/`, and deploys the result through GitHub Pages. App and Wine release workflows publish their own artifacts independently of this Pages deployment.

| Purpose | URL |
| --- | --- |
| App downloads | `https://github.com/daydalek/Maltoria/releases` |
| App ZIP example | `https://github.com/daydalek/Maltoria/releases/download/vn-vX.Y.Z/Whisky-X.Y.Z-arm64.zip` |
| Active Wine manifest | `https://raw.githubusercontent.com/daydalek/ge-proton-macos-wine/runtime-channel/WhiskyWineVersion.plist` |
| Wine archive example | `https://github.com/daydalek/ge-proton-macos-wine/releases/download/vX.Y.Z/Libraries.tar.gz` |
| Active Hitode manifest | `https://raw.githubusercontent.com/daydalek/hitode/runtime-channel/adv-run-manifest.json` |
| Hitode CLI archive example | `https://github.com/daydalek/hitode/releases/download/adv-run-vX.Y.Z/Hitode-X.Y.Z-adv-run-macos-arm64.tar.gz` |
| Hitode Wine 11 archive example | `https://github.com/daydalek/hitode/releases/download/adv-run-vX.Y.Z/wine11-sse-strip.tar.xz` |
| Configured Sparkle feed | `https://daydalek.github.io/Maltoria/appcast.xml` |

`dist/pages/WhiskyWineVersion.plist` is a static Pages file. The app's active Wine update source is the `runtime-channel` URL defined in `DistributionConfig`.

## Packaging checks

- Keep `build-info.json`, release notes and `SHA256SUMS` together with the exact ZIP produced by the build. Repackaging changes the archive digest.
- Keep WhiskyKit's `.build` directory outside app resources. Build tools and intermediate products belong outside the distributed app bundle.
- Drain subprocess output pipes before calling `waitUntilExit()`. Verbose tar listings can fill the pipe buffer during runtime extraction or validation.
