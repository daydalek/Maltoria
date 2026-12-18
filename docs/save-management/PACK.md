# Portable save packs v1 (M4)

From the desktop save manager, choose games in **Library**, or choose a specific
game version or library batch in **History**. Under **Offline packs**, preview
the export and check the included versions, unavailable items and size estimate.
The current selection does not imply its older history: explicitly enable
**Include all history** to add it. A historical batch always uses its pinned
versions. The output must be a *new* file outside the repository. Existing
files are never overwritten. Leave room for the output in the chosen directory. Verification uses no
member-sized temporary file.

On the other machine, browse the pack and search the catalog. Select one game
to extract it as a standalone pack, or select one or more to import their
snapshots into Maltoria's repository. Uninstalled games are retained by UUID;
a matching title is not an instruction to associate a game or change its
files. Only the separate restore flow writes to installation directories.
The file is **not encrypted or signed**. Its contents and index can be read by
anyone who has it; hashes detect corruption, not malicious authorship.

## Layout

All lengths/offsets are unsigned 64-bit little endian. There are no OS paths
or executable archive entries. UTF-8 JSON is compact on write, not canonical.
SHA-256 covers the exact bytes as stored. Unknown version, required feature,
struct field or trigger is rejected.

1. Eight ASCII magic bytes: `MALTSAV1` (one game) or `MALTBAK1` (library).
2. One independent RFC 1952 gzip stream per game, level 3 by default. The gzip flags byte must be zero (no optional filename,
   comment, or metadata fields). Exactly one stream per member; extra compressed bytes or concatenated gzip streams
   are rejected. Extents are contiguous, non-overlapping, and begin at byte 8.
3. UTF-8 JSON index: `version:1`, `required:[]`, ordered `games`. Each entry
   has the set UUID (`game_id`), title, portable identity, version previews
   (UUID, signed Unix milliseconds, trigger), compressed offset/size, raw size,
   and lowercase hex SHA-256 of **that entire compressed member**. A library
   snapshot additionally records its portable batch manifest, including any
   skipped/failed items, reasons, sources, actual snapshot times and IDs.
4. Fixed 48-byte footer: index byte length, 32 binary SHA-256 bytes of the
   index, then ASCII `MALTIDX1`. Opening a pack reads the header, footer and
   bounded index only. One corrupt member does not prevent opening the index
   or reading an intact member. A corrupt index invalidates the archive.

An inflated member is `manifestLength || UTF8_JSON || objects`. Version 1 JSON
contains `version`, empty `required`, and an explicit list of complete game
snapshot manifests. Objects occur once per game, in ascending bytewise order
of lowercase SHA-256 strings. Lengths come from file entries; all declarations
for one digest must agree. Empty directories, empty files, stable installation,
set and location UUIDs, raw platform binding IDs, trigger and timestamp survive
a round trip. Binding paths, physical folders, credentials and scraping caches
are not serialized. No capture, installation or network lookup runs on import.

## Limits and publication

4 MiB index; 8 MiB inner manifest; 4,096 games; 256 explicit versions per
member; 10,000 entries across those versions; 1 GiB of logical file data per
version, 1 GiB of unique file data plus bounded metadata per member; 64 GiB
archive and aggregate inflated budget. Maximum 64 path components, 255 UTF-8
bytes per component and 4,096 bytes per path. Links, devices, DOS special
names, absolute paths, traversal, file/directory shadows and canonical Unicode
or full-case-fold collisions are rejected. Scope is per location and version.
Member verification first reads the bounded manifest and checks the exact
object inventory. It streams the declared objects through SHA-256, checks
for trailing output, validates the gzip trailer and compressed digest.
Import then replays the selected member under the repository lock, rechecking
its objects and compressed digest before publishing immutable manifests. If storage fails midway, existing
snapshots stay usable, any newly published versions are complete, and
repeating import is idempotent. Per-game import does not pretend to register
an entire remote library batch. Publication of an export uses a private temp
file in the chosen destination directory, reopens it to verify every member
and object, then publishes without clobbering and syncs the directory.

## Compatibility and measurement

`crates/maltoria-saves/tests/pack_fixtures/` contains byte fixtures from an
independent Python writer and its reproducible generator. The two records
intentionally have the same title but distinct installation and set UUIDs.
Reference test commands:

```sh
python3 crates/maltoria-saves/tests/pack_fixtures/reference.py --bench
cargo test --locked --manifest-path crates/maltoria-saves/Cargo.toml --test pack_io
```

Synthetic Linux benchmark (100 games × 20,000 B; per game a common 16,000 B
prefix and a unique 4,000 B suffix; gzip 3; last-game retrieval, 100 trials):

| Compression layout | Stored payload bytes | Bytes read for last game | Bytes inflated | Mean decode |
| --- | ---: | ---: | ---: | ---: |
| Independent members | 2,002,800 | 20,028 | 20,000 | 0.011 ms |
| One grouped stream | 434,039 | 434,039 | 2,000,000 | 2.62 ms |

This deliberately gives cross-game compression an advantage and excludes
catalog metadata and filesystem I/O from the timings. It is not a game-library
size forecast. Independent compression was chosen to bound selective reads
and isolate corruption, not because it always creates the smallest archive.
Linux synthetic fresh-repository tests are not macOS/Linux physical-device
interoperability or real-game release signoff.

The desktop test
`views::save_packs::tests::native_picker_preview_and_extract_do_not_require_an_install`
uses GPUI's simulated native open/save dialogs and the two-game v1 fixture. It
checks the index has both games, nothing is selected by default, and the
published standalone output contains only the explicitly chosen second game.
