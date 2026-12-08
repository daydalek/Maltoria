//! Shared benchmark & ablation harness for `whisky-gpui` performance suites.
//!
//! Emits structured `PERF_JSON|{...}` records (`schema_version = 1`) alongside
//! legacy `PERF|<case>|<median_int>|<detail>` lines for compatibility with
//! existing tooling. Compiled only under `#[cfg(test)]`.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use crate::model::{BottleVm, Game};

pub(crate) const SCHEMA_VERSION: u32 = 1;

/// Wire record serialized after `PERF_JSON|` (exact 17 top-level fields).
#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct PerfRecord {
    pub(crate) schema_version: u32,
    pub(crate) suite: String,
    pub(crate) case: String,
    pub(crate) ablation_group: String,
    pub(crate) variant: String,
    pub(crate) is_baseline: bool,
    pub(crate) params: serde_json::Value,
    pub(crate) unit: String,
    pub(crate) samples: Vec<f64>,
    pub(crate) median: f64,
    pub(crate) mean: f64,
    pub(crate) stddev: f64,
    pub(crate) p95: f64,
    pub(crate) p99: f64,
    pub(crate) min: f64,
    pub(crate) max: f64,
    pub(crate) extra: serde_json::Value,
}

impl PerfRecord {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_samples(
        suite: &str,
        case: impl Into<String>,
        ablation_group: impl Into<String>,
        variant: impl Into<String>,
        is_baseline: bool,
        params: serde_json::Value,
        unit: &str,
        samples: Vec<f64>,
        extra: serde_json::Value,
    ) -> Self {
        let stats = SummaryStats::compute(&samples);
        Self {
            schema_version: SCHEMA_VERSION,
            suite: suite.to_owned(),
            case: case.into(),
            ablation_group: ablation_group.into(),
            variant: variant.into(),
            is_baseline,
            params,
            unit: unit.to_owned(),
            samples,
            median: stats.median,
            mean: stats.mean,
            stddev: stats.stddev,
            p95: stats.p95,
            p99: stats.p99,
            min: stats.min,
            max: stats.max,
            extra,
        }
    }

    pub(crate) fn skipped(
        suite: &str,
        case: impl Into<String>,
        ablation_group: impl Into<String>,
        variant: impl Into<String>,
        is_baseline: bool,
        params: serde_json::Value,
        unit: &str,
        reason: &str,
    ) -> Self {
        Self::from_samples(
            suite,
            case,
            ablation_group,
            variant,
            is_baseline,
            params,
            unit,
            Vec::new(),
            serde_json::json!({
                "skipped": true,
                "skip_reason": reason,
            }),
        )
    }

    /// Prints both `PERF_JSON|{...}` and legacy `PERF|<case>|<median_int>|<detail>`.
    /// A leading newline ensures the first record emitted by a test under
    /// `cargo test -- --nocapture` never shares a line with `test <name> ... `.
    pub(crate) fn emit(&self, legacy_detail: &str) {
        let json = serde_json::to_string(self).expect("PerfRecord must serialize cleanly");
        println!("\nPERF_JSON|{json}");
        let median_int = if self.median.is_finite() && self.median >= 0.0 {
            self.median.round() as u128
        } else {
            0
        };
        println!("PERF|{}|{}|{}", self.case, median_int, legacy_detail);
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SummaryStats {
    pub(crate) median: f64,
    pub(crate) mean: f64,
    pub(crate) stddev: f64,
    pub(crate) p95: f64,
    pub(crate) p99: f64,
    pub(crate) min: f64,
    pub(crate) max: f64,
}

impl SummaryStats {
    pub(crate) fn compute(samples: &[f64]) -> Self {
        if samples.is_empty() {
            return Self {
                median: 0.0,
                mean: 0.0,
                stddev: 0.0,
                p95: 0.0,
                p99: 0.0,
                min: 0.0,
                max: 0.0,
            };
        }
        let n = samples.len();
        let mut sorted = samples.to_vec();
        sorted.sort_by(f64::total_cmp);
        let mean = samples.iter().sum::<f64>() / n as f64;
        let stddev = if n > 1 {
            let sum_sq = samples
                .iter()
                .map(|&x| {
                    let d = x - mean;
                    d * d
                })
                .sum::<f64>();
            (sum_sq / (n - 1) as f64).sqrt()
        } else {
            0.0
        };
        Self {
            median: percentile(&sorted, 0.50),
            mean,
            stddev,
            p95: percentile(&sorted, 0.95),
            p99: percentile(&sorted, 0.99),
            min: sorted[0],
            max: sorted[n - 1],
        }
    }
}

/// Linear-interpolated percentile with `idx = p * (n - 1)`.
pub(crate) fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = p.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = idx - lo as f64;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

/// Returns true when `MALTORIA_PERF_QUICK=1` is set for fast `--dev` smoke runs.
pub(crate) fn is_quick() -> bool {
    std::env::var("MALTORIA_PERF_QUICK")
        .ok()
        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "TRUE" | "yes"))
}

/// Picks repetition count for normal vs `MALTORIA_PERF_QUICK=1` smoke mode.
pub(crate) fn reps(normal: usize, quick: usize) -> usize {
    if is_quick() {
        quick.max(1)
    } else {
        normal.max(1)
    }
}

/// Runs `warmup` unmeasured iterations, then `sample_count` timed iterations
/// returning raw samples in microseconds (`f64`).
pub(crate) fn measure_us<R>(
    warmup: usize,
    sample_count: usize,
    mut f: impl FnMut() -> R,
) -> Vec<f64> {
    for _ in 0..warmup {
        std::hint::black_box(f());
    }
    let mut out = Vec::with_capacity(sample_count);
    for _ in 0..sample_count {
        let t0 = Instant::now();
        let res = f();
        let elapsed = t0.elapsed();
        std::hint::black_box(res);
        out.push(elapsed.as_secs_f64() * 1_000_000.0);
    }
    out
}

/// Like [`measure_us`], but invokes `setup()` before each iteration outside the
/// timed region so setup allocations never pollute the measured kernel.
pub(crate) fn measure_us_with_setup<S, R>(
    warmup: usize,
    sample_count: usize,
    mut setup: impl FnMut() -> S,
    mut f: impl FnMut(S) -> R,
) -> Vec<f64> {
    for _ in 0..warmup {
        let state = setup();
        std::hint::black_box(f(std::hint::black_box(state)));
    }
    let mut out = Vec::with_capacity(sample_count);
    for _ in 0..sample_count {
        let state = setup();
        let t0 = Instant::now();
        let res = f(std::hint::black_box(state));
        let elapsed = t0.elapsed();
        std::hint::black_box(res);
        out.push(elapsed.as_secs_f64() * 1_000_000.0);
    }
    out
}

/// Deterministic Xorshift64 PRNG for reproducible fixtures and traces.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Xorshift64(u64);

impl Xorshift64 {
    pub(crate) fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    #[inline]
    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    #[inline]
    pub(crate) fn next_usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            0
        } else {
            (self.next_u64() as usize) % bound
        }
    }
}

/// RAII temporary directory removed automatically on drop (including panics).
pub(crate) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub(crate) fn new(name: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "whisky-perf-{}-{}-{name}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst),
        ));
        std::fs::create_dir_all(&path).expect("create perf temp dir");
        Self { path }
    }

    #[allow(dead_code)]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn join(&self, rel: impl AsRef<Path>) -> PathBuf {
        self.path.join(rel)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Synthesizes a realistic procedural cover image (RGB) with smooth gradient,
/// geometric poster bands/emblem, and mid-frequency texture (neither flat fill
/// nor incompressible white noise).
pub(crate) fn synth_cover_rgb(width: u32, height: u32, seed: u64) -> image::RgbImage {
    let w = width.max(1);
    let h = height.max(1);
    let mut rng = Xorshift64::new(seed ^ 0xA5A5_5A5A_1234_5678);
    let accent_r = (80 + (rng.next_u64() % 140)) as i32;
    let accent_g = (60 + (rng.next_u64() % 140)) as i32;
    let accent_b = (90 + (rng.next_u64() % 140)) as i32;
    let cx = (w / 2) as i32;
    let cy = ((h * 2) / 5) as i32;
    let radius_sq = ((w.min(h) / 3) as i64).pow(2).max(1);
    let title_top = (h * 72) / 100;
    let title_bot = (h * 86) / 100;

    let mut raw = vec![0u8; (w as usize) * (h as usize) * 3];
    for y in 0..h {
        let gy = ((y * 220) / h) as i32;
        let in_title_band = y >= title_top && y <= title_bot;
        let dy = y as i32 - cy;
        let dy2 = i64::from(dy) * i64::from(dy);
        let row_base = (y as usize) * (w as usize) * 3;
        let tile_y = (y >> 2) & 7;
        for x in 0..w {
            let gx = ((x * 200) / w) as i32;
            let dx = x as i32 - cx;
            let dist2 = i64::from(dx) * i64::from(dx) + dy2;
            let tile_x = (x >> 2) & 7;
            // Deterministic mid-frequency hatch texture + light dither.
            let tex = (((tile_x ^ tile_y) * 7) & 31) as i32 - 16;
            let dither = ((rng.next_u64() >> 58) as i32) - 32;

            let (mut r, mut g, mut b) = (
                28 + gx / 2 + gy / 3 + tex / 2 + dither / 6,
                24 + gy / 2 + gx / 4 + tex / 3 + dither / 6,
                42 + (200 - gx) / 2 + gy / 4 + tex / 2 + dither / 6,
            );
            if dist2 < radius_sq {
                let blend = (256 - ((dist2 * 256) / radius_sq)) as i32;
                r += (accent_r * blend) >> 9;
                g += (accent_g * blend) >> 9;
                b += (accent_b * blend) >> 9;
            }
            if in_title_band && x > w / 10 && x < (w * 9) / 10 {
                // Simulated title banner with subtle glyph-like bars.
                let bar = if ((x >> 3) + (y >> 3)) % 5 == 0 { 36 } else { -28 };
                r += bar;
                g += bar;
                b += bar;
            }
            let off = row_base + (x as usize) * 3;
            raw[off] = r.clamp(0, 255) as u8;
            raw[off + 1] = g.clamp(0, 255) as u8;
            raw[off + 2] = b.clamp(0, 255) as u8;
        }
    }
    image::RgbImage::from_raw(w, h, raw).expect("valid rgb buffer")
}

/// Synthesizes a realistic RGBA procedural cover; when `translucent_band` is
/// true, the top 10% carries semi-transparent alpha (160..=230) so alpha
/// unpremultiplication is genuinely exercised while 90% remains opaque (255).
pub(crate) fn synth_cover_rgba(
    width: u32,
    height: u32,
    seed: u64,
    translucent_band: bool,
) -> image::RgbaImage {
    let rgb = synth_cover_rgb(width, height, seed);
    let w = rgb.width();
    let h = rgb.height();
    let band_h = if translucent_band { (h / 10).max(1) } else { 0 };
    let mut raw = vec![0u8; (w as usize) * (h as usize) * 4];
    let src = rgb.as_raw();
    for y in 0..h {
        let alpha = if y < band_h {
            (160 + ((y * 70) / band_h.max(1))).min(254) as u8
        } else {
            255
        };
        let row_px = (y as usize) * (w as usize);
        for x in 0..w as usize {
            let s = (row_px + x) * 3;
            let d = (row_px + x) * 4;
            raw[d] = src[s];
            raw[d + 1] = src[s + 1];
            raw[d + 2] = src[s + 2];
            raw[d + 3] = alpha;
        }
    }
    image::RgbaImage::from_raw(w, h, raw).expect("valid rgba buffer")
}

pub(crate) fn write_jpeg(path: &Path, width: u32, height: u32, seed: u64, quality: u8) -> u64 {
    let img = synth_cover_rgb(width, height, seed);
    let mut buf = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
    enc.encode_image(&img).expect("encode jpeg fixture");
    let len = buf.len() as u64;
    std::fs::write(path, buf).expect("write jpeg fixture");
    len
}

pub(crate) fn write_png(
    path: &Path,
    width: u32,
    height: u32,
    seed: u64,
    translucent_band: bool,
) -> u64 {
    let img = synth_cover_rgba(width, height, seed, translucent_band);
    let mut cursor = Cursor::new(Vec::new());
    img.write_to(&mut cursor, image::ImageFormat::Png)
        .expect("encode png fixture");
    let bytes = cursor.into_inner();
    let len = bytes.len() as u64;
    std::fs::write(path, bytes).expect("write png fixture");
    len
}

pub(crate) fn write_webp(path: &Path, width: u32, height: u32, seed: u64) -> u64 {
    let img = synth_cover_rgba(width, height, seed, false);
    let mut cursor = Cursor::new(Vec::new());
    img.write_to(&mut cursor, image::ImageFormat::WebP)
        .expect("encode webp fixture");
    let bytes = cursor.into_inner();
    let len = bytes.len() as u64;
    std::fs::write(path, bytes).expect("write webp fixture");
    len
}

/// Realistic deterministic library fixtures: mixed ASCII/CJK/Japanese/numbered
/// titles, Zipf-skewed studios and tags, 4 bottles, daily play history.
pub(crate) fn realistic_bottles() -> Vec<BottleVm> {
    vec![
        BottleVm {
            path: "/bottles/galgame-main".into(),
            name: "Galgame Main".into(),
            available: true,
        },
        BottleVm {
            path: "/bottles/steam-win11".into(),
            name: "Steam Win11".into(),
            available: true,
        },
        BottleVm {
            path: "/bottles/jp-legacy".into(),
            name: "JP Legacy".into(),
            available: true,
        },
        BottleVm {
            path: "/bottles/indie-box".into(),
            name: "Indie Box".into(),
            available: true,
        },
    ]
}

pub(crate) fn realistic_games(n: usize, seed: u64) -> Vec<Game> {
    // CJK test fixture titles/tags written as Unicode escapes so scripts/i18n.py
    // never mistakes test-only fixture data for hard-coded UI literals.
    const PREFIXES: &[&str] = &[
        "Chronicle",
        "Starlight",
        "Echoes of",
        "\u{6625}\u{4E4B}\u{56DE}\u{58F0}",
        "\u{767D}\u{663C}\u{5922}\u{306E}\u{9752}\u{5199}\u{771F}",
        "\u{84BC}\u{306E}\u{5F7C}\u{65B9}",
        "Aether Gate",
        "Winter Signal",
        "\u{5E7B}\u{60F3}\u{90F7}\u{306E}\u{8A18}\u{61B6}",
        "Crimson Vale",
    ];
    const STUDIOS: &[&str] = &[
        "Key",
        "Type-Moon",
        "Nitroplus",
        "Sprite",
        "Purple Software",
        "Yuzusoft",
        "Frontwing",
        "Alicesoft",
        "Mages",
        "Minori",
        "Laplacian",
        "August",
        "Navel",
        "Circus",
        "Lump of Sugar",
        "Studio Palette",
        "Hooksoft",
        "Whirlpool",
        "Overdrive",
        "Innocent Grey",
    ];
    const TAGS: &[&str] = &[
        "Visual Novel",
        "RPG",
        "ADV",
        "\u{50AC}\u{6CEA}",
        "\u{65E5}\u{7CFB}",
        "Sci-Fi",
        "Mystery",
        "Romance",
        "Slice of Life",
        "Fantasy",
        "Action",
        "Soundtrack",
        "Completed",
        "Backlog",
        "Favorite",
        "Classic",
        "Indie",
        "Horror",
        "Comedy",
        "Drama",
    ];
    let bottles = realistic_bottles();
    let mut rng = Xorshift64::new(seed);
    let base_date = chrono::NaiveDate::from_ymd_opt(2023, 1, 1).unwrap();
    let mut games = Vec::with_capacity(n);

    for i in 0..n {
        let bottle_idx = rng.next_usize(bottles.len());
        let bottle_slot = bottle_idx + 1;
        let container = &bottles[bottle_idx].path;
        let prefix = PREFIXES[rng.next_usize(PREFIXES.len())];
        let sequel = 1 + rng.next_usize(40);
        let title = format!("{prefix} {sequel} #{i}");
        // Zipf-like studio skew (first few studios appear much more often).
        let studio_roll = rng.next_usize(100);
        let studio = if studio_roll < 8 {
            None
        } else if studio_roll < 48 {
            Some(STUDIOS[rng.next_usize(4)].to_owned())
        } else if studio_roll < 78 {
            Some(STUDIOS[4 + rng.next_usize(8)].to_owned())
        } else {
            Some(format!("Studio {}", rng.next_usize(45)))
        };

        let tag_count = if i % 9 == 0 {
            0
        } else {
            1 + rng.next_usize(4)
        };
        let mut tags = Vec::with_capacity(tag_count);
        for k in 0..tag_count {
            let t_idx = (rng.next_usize(TAGS.len()) + k * 3) % TAGS.len();
            tags.push(TAGS[t_idx].to_owned());
        }

        let mut daily_play_time = BTreeMap::new();
        for j in 0..24usize {
            let offset = ((i * 7 + j * 13 + rng.next_usize(5)) % 900) as i64;
            let day = base_date + chrono::Duration::days(offset);
            daily_play_time.insert(day.to_string(), (15 + (i + j) % 180) as f64 * 60.0);
        }

        let year = 2000 + (i % 26);
        let last_session = if i % 4 == 0 {
            None
        } else {
            Some(1_700_000_000_u64 + (rng.next_u64() % 50_000_000))
        };

        games.push(Game {
            metadata: None,
            character_images: BTreeMap::new(),
            id: format!("perf:{container}:{i}"),
            identity: format!("perf:{i}"),
            art: Some(PathBuf::from(format!(
                "{container}/drive_c/covers/c{i}.jpg"
            ))),
            title,
            original_title: (i % 3 == 0).then(|| format!("\u{539F}\u{984C}\u{30FB}\u{4F5C}\u{54C1}{i}")),
            studio,
            description: None,
            alternate_titles: if i % 4 == 0 {
                vec![format!("Alias-{i}"), format!("\u{522B}\u{540D}{i}")]
            } else {
                Vec::new()
            },
            series: (i % 5 == 0).then(|| format!("Series {}", i % 15)),
            sort_title: None,
            notes: (i % 6 == 0).then(|| format!("Route note {i} complete")),
            characters: Vec::new(),
            metadata_sources: BTreeMap::new(),
            release: Some(format!("{year}-04-15")),
            landscape: i % 3 == 0,
            bottle: bottle_slot,
            hidden: i % 20 == 0,
            rating: Some(((i % 5) + 1) as u8),
            play_status: None,
            bangumi_subject_id: None,
            bangumi_sync: None,
            play_time: Some(3600 * (i % 60 + 1) as u64),
            daily_play_time,
            last_played: Some(1_700_000_000 + (i as u64 % 100_000)),
            executable: Some(PathBuf::from(format!(
                "{container}/drive_c/Games/g{i}/game.exe"
            ))),
            folder_path: None,
            game_directory: Some(PathBuf::from(format!("{container}/drive_c/Games/g{i}"))),
            is_folder: false,
            needs_executable: false,
            container: container.clone(),
            last_session_ended_at: last_session,
            is_launcher: i % 50 == 49,
            tags,
            multi_executable: false,
            launch_executables: Vec::new(),
            last_executable: None,
        });
    }
    games
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_record_serializes_exact_17_schema_v1_fields() {
        let rec = PerfRecord::from_samples(
            "artwork",
            "example__opt",
            "example_group",
            "opt",
            false,
            serde_json::json!({"n": 100}),
            "us",
            vec![10.0, 20.0, 30.0, 40.0, 50.0],
            serde_json::json!({"ns_per_item": 300.0}),
        );
        let val = serde_json::to_value(&rec).unwrap();
        let obj = val.as_object().unwrap();
        assert_eq!(obj.len(), 17);
        assert_eq!(obj["schema_version"], 1);
        assert_eq!(obj["median"], 30.0);
        assert_eq!(obj["mean"], 30.0);
        assert!((obj["stddev"].as_f64().unwrap() - 15.811388300841896).abs() < 1e-9);
        assert_eq!(obj["min"], 10.0);
        assert_eq!(obj["max"], 50.0);
        assert!((obj["p95"].as_f64().unwrap() - 48.0).abs() < 1e-9);
        assert!((obj["p99"].as_f64().unwrap() - 49.6).abs() < 1e-9);
    }

    #[test]
    fn procedural_cover_fixtures_encode_valid_jpeg_png_and_webp() {
        let dir = TempDir::new("fixture-smoke");
        let jpg = dir.join("c.jpg");
        let png = dir.join("c.png");
        let webp = dir.join("c.webp");
        assert!(write_jpeg(&jpg, 256, 192, 1, 88) > 1000);
        assert!(write_png(&png, 256, 192, 2, true) > 1000);
        assert!(write_webp(&webp, 256, 192, 3) > 500);
        for p in [&jpg, &png, &webp] {
            let dims = image::ImageReader::open(p)
                .unwrap()
                .with_guessed_format()
                .unwrap()
                .into_dimensions()
                .unwrap();
            assert_eq!(dims, (256, 192));
        }
    }
}
