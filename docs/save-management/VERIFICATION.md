# Save-management acceptance record

This is a feature-branch report, **not release sign-off**. Synthetic data
contain no real saves. A test of a backend's path layout or Bridge response
is not a test with a running commercial game. The old M0 macOS result in
[PLAN.md](PLAN.md) applies only to its original commit.

See also the [review decisions and additional acceptance checks](AUDIT.md).

## Reproduce

On a disposable machine, after installing the repository's normal GPUI/Swift
dependencies, run:

```sh
cargo test --locked --manifest-path crates/maltoria-saves/Cargo.toml
cargo test --locked --manifest-path apps/whisky-gpui/Cargo.toml
python3 scripts/i18n.py check
python3 -m unittest discover -s scripts -p test_i18n.py -v
python3 scripts/check-gpui-foundation.py --output /your/temp/save-foundation
```

The [feature-branch workflow](../../.github/workflows/SaveManagement.yml)
builds the real Swift helper and tests Rust, Swift, GPUI and the nine bundled
locales on Linux and macOS. Its exchange jobs transfer one two-game
`.maltbackup` in each direction: on the receiving OS, import just one game,
verify it initially has no local owner or target, bind a new installation and
different physical directory, inspect a read-only preview, restore its Unicode
filename, >260-byte nested Unicode path and empty directory, and verify unrelated bytes survive. No real
game ever starts in that specific test. The offline producer and consumer
entry points can also be run separately:

```sh
cargo run --locked --manifest-path crates/maltoria-saves/Cargo.toml --example platform_exchange -- export /your/temp/demo.maltbackup
cargo run --locked --manifest-path crates/maltoria-saves/Cargo.toml --example platform_exchange -- import /your/temp/demo.maltbackup
```

## Verified with isolated Linux cloud fixtures

- Baseline first: fixed M0 bytes, two same-titled installations, duplicate
  directory labels, Chinese/Japanese paths, zero-length file, unknown/removed
  installation and damaged manifest. Three valid versions were independently
  migrated, one damaged item was isolated and a second pass published none.
- Identity: separate installation, backend and Steam account scopes; renamed
  metadata does not own history. Custom roots, physical alias detection and
  explicit rebind. Linux Swift 6.4 ApplicationService tests used a headless
  package fixture excluding the GTK picker, not a macOS runtime or a real game.
- CAS: see the measured A/B/C case below. Hash failure, simulated ENOSPC,
  actual free-space preflight, source changing during capture, concurrent
  writers, cancellation, corrupt object/index, empty saves and child-process
  exit during a partial object write. Reopening preserved the last complete
  snapshot and removed only the abandoned CAS temporary object.
- Bulk capture: 100 synthetic sets, one edit of 16 B, one offline. Last
  successful version remains distinguishable from current; terminating a batch
  does not publish a misleading latest result. Two installations with the same
  proven physical source read its content only once and retain separate owners.
- Packs: independent reference encoder and fixtures, per-game corruption
  isolation and fresh-process selective import with no source repository.
  Size and selective read trade-offs: [PACK.md](PACK.md).
- Restore: per-location confirmation, overlap and owner checks, default
  preservation of extra files and separate opt-in for exact removal;
  injected failure and real child-process death between writes roll back
  across directories. For a known owner, the successful restore's protected
  safety version is usable to put original and unrelated bytes back.
- Interrupted preparation: the repository records a preparation before
  writing private preimages. The restore view reports retained attempts
  separately from backups; older or unclassified attempts are not replayed
  or removed. The existing barrier is unchanged: private preimages and any
  bound safety version are made durable before a pending journal, container
  markers and the live-write sentinel. Regressions cover interruption on
  either side of safety publication and an unaffected subsequent restore.
  If a live-write sentinel lacks its journal, recovery stops. If rollback
  encounters unverified scratch bytes, it retains them and the previous
  safety copy and reports the location; a matching filename is not proof
  that the bytes are disposable. The game and sync must remain stopped
  while the interruption is reviewed. Linux fixtures are not real saves.
- Retention: shared objects and protected versions survive cleanup; invalid
  graphs block it; reviewed candidates are quarantined before the seven-day
  grace period. Cleanup does not reclaim space immediately on quarantine.
- Remote backup: local external folder and disposable loopback WebDAV server
  (including real socket interruption) retain both devices' immutable
  versions. A retry does not resend verified chunks. No provider login, real
  external disk, credentials, or real users' network storage was used.
  Protocol, limits, trust and authentication: [REMOTE.md](REMOTE.md).

### Measured storage and time

Linux on the cloud workspace filesystem, Rust debug test binary, synthetic
2 MiB objects. Allocated bytes sum `st_blocks × 512` over distinct device/inode
pairs in the **whole repository**, including directories and metadata; a fresh
empty repository allocated **4,096 B** on this filesystem. The logical column
does not count the verification pass a second time. Compare numbers within
this fixture; APFS allocation/sparsity and real workload timings can differ.

| Snapshot | Logical set bytes | New raw object bytes | Total allocated repository bytes |
| --- | ---: | ---: | ---: |
| A: duplicate 2 MiB file, 9-byte file, empty file and directory | 4,194,313 | 2,097,161 | 2,109,440 |
| B: same-size rewrite of one duplicate | 4,194,313 | 2,097,152 | 4,210,688 |
| C: rename rewritten file, remove 9-byte file | 4,194,304 | 0 | 4,214,784 |

After removing the intermediate B manifest, A and C both restored independently
with identical file bytes. C still consumes metadata space even with no new
object. Measured with the integration test `abc_full_manifests_are_independent`.

| Additional synthetic workload | Wall time | Peak resident memory |
| --- | ---: | ---: |
| 100-game batch, repeat with an offline set, and cancel | 2.043 s | 5,240 KiB |
| 501-file growth warning and sparse >1 GiB rejection | 0.048 s | 5,240 KiB |
| Retention, blocked cleanup and delayed purge | 0.019 s | 5,236 KiB |
| Two installations sharing a source, then same-size rewrite | 0.006 s | 5,240 KiB |

The hard limits remain conservative. These figures are for the fixture process,
not total GUI memory, a large production library or a hardware benchmark.

The Linux desktop suite ran with isolated HOME/XDG, the headless Swift helper
and no live Wine: 489 application tests and 5 CLI tests passed, 22 existing
optional renderer/RealCUGAN checks ignored. Additional direct regressions
verified the native picker handlers, the restore wizard refusing an unavailable
helper, and safe read-only degradation with an old helper. Locale validation
reported zero warnings; all 31 localization tool tests passed.

## Release gates not proven by Linux fixtures

Record run links and actual **both directions** before claiming cross-platform
exchange. For M6.3 use separately prepared non-live game-save copies only;
record OS version, filesystem, backend, account/profile layout, expected file
hashes and restored hashes. The required matrix is macOS Wine, shared and
independent Hitode, native, Steam; Linux Wine, Steam and custom data roots.
For an opaque runtime that cannot prove it is stopped, expect a safe refusal
instead of bypassing the guard. Do not claim apples-to-apples backend coverage
from static paths or from the host's unit tests. Until this matrix is recorded
the branch is not release-qualified.
