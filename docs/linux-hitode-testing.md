# Testing a local Hitode build on Linux ARM64

Use the Linux ARM64 build of Maltoria on an AArch64 Linux desktop. This is a manual testing path, not a managed Hitode release. Do not import an untrusted runner: selecting only inspects local files, but launching a game runs the binary with your user permissions.

1. Prepare **one folder** containing an executable native Linux AArch64 `adv-run` and its **complete Hitode guest Wine distribution**. For example:

   ```text
   my-hitode/
     bin/adv-run
     wine11-sse-strip/
       lib/wine/...
       share/hitode/...
   ```

   A top-level `adv-run` is also accepted. For a Hitode source checkout, select its root with `target/release/adv-run` (or `target/aarch64-unknown-linux-gnu/release/adv-run`) and `target/wine/wine11-sse-strip/`. The Wine directory is the matching Hitode userland used by `adv-run --wine`, **not** a system Wine executable, Wine prefix, or an archive file. Runtime preflight checks executable format and required distribution markers, not the runner's graphics, audio or shared-library dependencies.

2. In Maltoria open **Settings → Runtime → Hitode**, choose the folder, and check that its executable path appears. If a Wine runtime installation prompt appears when opening the app, you may dismiss it before configuring Hitode. **Clear Selection** forgets only the path. Maltoria never installs, updates, or removes files in this runtime directory through these controls.
3. Choose a test game in an **existing Maltoria/Whisky bottle**. On a clean machine, choose **Import Existing Bottles…** on the empty library screen and select a disposable local copy of such a bottle. A Maltoria/Whisky bottle has a regular `Metadata.plist` with a bottle name; a bare Wine prefix, Hitode runtime folder, or arbitrary game folder is not a bottle. Re-select a game folder or pin its executable if imported paths no longer exist.
4. In the game's **Run Settings** select **Hitode (adv-run)**, save, and launch a 32-bit Windows title. This path runs the selected native runner directly; the game does not launch through a host Wine process. Its writable data is kept under the bottle's `AdvRun Data` by default. Existing macOS Wine/Hitode save-sharing metadata is not applied on Linux. Leave `WHISKY_BRIDGE_NO_WINE` unset: it is a diagnostic mode which disables the Linux library execution service, not a selector for Hitode.

The test integration targets the [Linux branch CLI](https://github.com/daydalek/hitode/blob/4a2af1cfac9d00294c2e1d5553a7300890e2d68d/crates/adv-shell/src/lib.rs). The macOS upscaler/scaling extensions are not supported by that runner. If you enter guest launch arguments, Maltoria passes the Windows command line intact. Use a graphical build of the runner for interactive games; optional GPU/media support depends on how you built Hitode.

**Fresh library limitation:** Creating a new bottle still bootstraps a Wine prefix using a runnable host Wine engine. Selecting a Hitode directory does not satisfy that requirement, and the ARM64 testing build does not synthesize a Wine prefix. Import an existing test bottle as above, or create one using a working Wine engine first. This change neither bundles Hitode nor changes which Windows executable architectures Hitode can run.

## Experimental Windows x64 games on ARM64 Linux and Apple Silicon

On macOS, use the same directory layout with a native arm64 or universal macOS executable. A source checkout may also use `target/aarch64-apple-darwin/release/adv-run`. A selected folder takes precedence over automatic discovery. Clear it to resume automatic discovery on macOS. If a selected folder becomes unavailable, reselect or clear it. Maltoria keeps managed updates separate from the local build.

1. Select a trusted local directory in **Settings → Runtime → Hitode**. Check the displayed runner path. The companion Wine directory must still include the usual 32-bit userland files.
2. Enable **Windows x64 games (experimental)** only for a build with graphical AMD64 game support. The switch is off initially. Selecting a folder again or clearing the selection resets it.
3. Choose Hitode in the game's Run Settings. An existing Wine choice stays on Wine until changed. For a new game inheriting Hitode, an AMD64 PE32+ executable can now use the same game launch options as a 32-bit title. Other PE32+ architectures still use Wine. Turning off the switch restores Wine fallback for x64 games, including games pinned to Hitode.
4. Verify a 32-bit title still launches, then check a known x64 title for a window, input, clean exit and a second launch using the same game data. Use a disposable bottle for testing.

The switch records the user's choice. It cannot verify the runner's guest support. [Hitode b746c051b](https://github.com/daydalek/hitode/blob/b746c051b/crates/adv-shell/src/win64.rs) only supports experimental AMD64 console probes and rejects ordinary game options. Maltoria passes the usual `--wine`, `--data-dir` and `--exe` arguments and does not switch to headless mode. A successful console probe does not establish game compatibility.
