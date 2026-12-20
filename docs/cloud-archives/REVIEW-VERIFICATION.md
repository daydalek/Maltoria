# Cloud archive and save verification

This is a feature-branch hardening pass. Passing automated checks does not release
the feature or establish the user experience of a published build.

- **Cloud sign-in and transfer:** configuration and callback errors are distinct.
  Loopback accepts only local clients and rejects incomplete requests without
  abandoning the authorization. Content and cursors remain bound to their
  provider, account and location. Transient read retries do not replay writes.
- **Game import:** a new recoverable installation receipt is tied to the exact
  work, container, transaction and filesystem identity. An older receipt that
  does not prove that ownership is not automatically registered. Registration
  copies cloud-work artwork into an independent local cover while preserving
  user-edited covers, and reinstalling to a removed path retires stale
  ownership only after verifying the recorded identity and filesystem state.
  Pending post-install cleanup persists across restarts, retires recorded
  external extraction copies idempotently, and never selects unconfirmed,
  replaced, or unrelated files for cleanup.
- **Save and runtime:** large backup approval covers the reviewed roots and size
  bounds. Transient helper failures do not masquerade as unconfigured saves.
  Known pre-publication I/O failures can discard the operation's own incomplete
  scratch file; an unknown residual after process death remains for review.
  The Winetricks lease already had an RAII release path; the rejection path is
  now explicit and covered by a lease regression. Steam launches that already
  wait for observed client/game state are distinct from the direct Wine handoff.
- **Distribution:** [publisher setup](PUBLISHER.md) is a release task, not a
  player installation step. Official packaging verifies that independent OAuth
  registrations are configured. Linux save CI checks the upstream Swift release
  signature before privileged extraction.

Before merging or releasing: run the macOS and Linux verification suites,
exercise real Google Drive and OneDrive Personal accounts with isolated
test files, and try the actual browser and system archive handlers on both
platforms. Do not use production save files as a regression fixture. Keep
cloud-backed and local save UI acceptance separate from library-level tests.
