# Perf ablation suite (GPUI library)

Branch `test/perf-ablation-suite`, based on `ui/library-polish` **including
its then-uncommitted working-tree perf changes** (ImageIO decode, artwork
prefetch queue, 40 MiB cache budget, finer EDGES ladder, virtual-window
culling, serialized upscale queue). The suite lives in three appended
`#[cfg(test)] mod perf_ablation` blocks:

| File | Cases |
|---|---|
| `src/artwork.rs` | `edge_buckets_never_exceed_pow2_bytes` (regular analytic test), `perf_decode_matrix`, `perf_imageio_vs_software`, `perf_eviction_budget_matrix`, `perf_slot_index_vs_scan`, `perf_prefetch_ordering`, `perf_decode_parallelism` |
| `src/library_layout.rs` | `pack_fast_matches_reference_pack` (regular equivalence test), `perf_pack_fast_vs_reference`, `perf_layout_scaling` |
| `src/library_view.rs` | `perf_library_aggregations` (tag/studio counts, studio clusters, sort, `CachedStatistics::build`) |

## Running

```bash
apps/whisky-gpui/tools/perf-ablation.sh            # release, all matrices
apps/whisky-gpui/tools/perf-ablation.sh --dev      # quick dev-profile smoke
apps/whisky-gpui/tools/perf-ablation.sh perf_decode # one family only
```

Every case prints `PERF|<case>|<median_micros>|<detail>`; the runner tees the
full log to `$TMPDIR/maltoria-perf-ablation-<timestamp>.log` and repeats the
PERF lines at the end. Regular `cargo test` is unaffected: perf cases are
`#[ignore]`d and the two analytic tests are cheap and deterministic.

## What each case ablates

- **Decode cost / EDGES ladder** — `perf_decode_matrix` times `decode()` for
  source sizes 512²…3000×2000 × edges 128…2048 (+ blur levels at
  `BLUR_EDGE`); `edge_buckets_never_exceed_pow2_bytes` proves the fine ladder
  never costs more decoded bytes than the old power-of-two ladder pointwise
  and prints the byte ratios. Note sources are synthetic PNGs (gradient +
  noise, not solid fills); real libraries are mostly JPEG, so treat absolute
  numbers as indicative and ratios as the signal.
- **ImageIO vs software decode** — `perf_imageio_vs_software` times
  `macos_decode::decode_imageio` against `decode_software` on macOS (prints a
  skip line elsewhere). This is the direct A/B for the FFI path.
- **Cache budget** — `perf_eviction_budget_matrix` runs
  `eviction_keys_with_budget` over a fixed 256-entry/256 MiB population at
  96/56/40/24 MiB budgets and reports evicted count + retained MiB + median
  sort cost. Smaller budget ⇒ fewer retained covers ⇒ more re-decodes on
  scroll-back; pair this with `perf_decode_matrix` prices to estimate the
  scroll-back penalty before changing `CACHE_BYTES`.
- **Slot index** — `perf_slot_index_vs_scan` simulates `fallback_image`'s two
  paths (HashMap bucket vs full scan) at 1000 originals × 2 variants.
- **Prefetch queue** — `perf_prefetch_ordering` fills the queue to
  `MAX_PREFETCH_QUEUED`, adds visible jobs, and asserts visible drains first
  while timing a full drain. Queue-depth sensitivity: edit
  `MAX_PREFETCH_QUEUED` and rerun; watch drain time vs the decode prices.
- **Decode concurrency** — `perf_decode_parallelism` decodes 36 fixed covers
  with 1/2/3/4/6/8 scoped threads and reports covers/sec, i.e. how much the
  `production_decode_concurrency` clamp (2..=4) leaves on the table.
- **Layout** — `perf_pack_fast_vs_reference` times the retained reference
  `pack` against `pack_for_each` (the regular equivalence test guards
  row-for-row identity on randomized spans); `perf_layout_scaling` times
  shelf/classic/timeline/staggered at 24…50k cards with ns/item.
- **Memoised aggregations** — `perf_library_aggregations` times the uncached
  compute behind `state.rs`'s `cached_*` wrappers (counts, clusters, sorts,
  `CachedStatistics::build`). The cache-hit cost is an `Arc` clone, so the
  gap between these medians and ~0 is the memoisation win at each library
  size; super-linear ns/item growth flags the next path worth caching.

## Not covered headlessly (manual follow-ups)

- **Frame times / scroll jank and sentinel repaints**: needs a scripted
  visual-test scroll; `virtual_window` overscan (1.4× viewport, min 1200px)
  and the 20%-overscan sentinel trigger in `views/library.rs` are currently
  only correct-by-construction. Ablate by editing those constants and
  recording with the motion-capture harness.
- **RSS/VRAM**: wrap an app launch + scroll session in `/usr/bin/time -l`.
  Budget claims in comments (e.g. "~42% lower RAM" for 56 vs 96 MiB) are
  budget arithmetic until measured this way.
- **Single-entry memo thrash**: alternating width/sort/view evicts the one
  cached layout per kind; reproduce by toggling views in the running app
  while watching `perf_library_aggregations` prices.
- **Linux parity**: the ImageIO path is macOS-only (software decode
  fallback); rerun the decode matrix on Linux before quoting numbers there.

## App-level ablation knobs

For end-to-end A/B in the real binary, flip one constant at a time, rerun
this suite, and diff the PERF tables: `CACHE_BYTES` / `CACHE_ENTRIES` /
`EDGES` / `MAX_PREFETCH_QUEUED` (`artwork.rs`),
`production_decode_concurrency` clamp (`artwork.rs`), overscan factors
(`views/library.rs::virtual_window` / `virtual_scroll_sentinel`).