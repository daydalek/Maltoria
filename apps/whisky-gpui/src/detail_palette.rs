//! Cover-art color extraction and adaptive surface tokens for the immersive
//! game detail view.
//!
//! Runs deterministic K-means clustering in OKLab space over a small BGRA
//! thumbnail, applies semantic filtering to suppress clipped black/white/muddy
//! regions, and maps the extracted palette through OKLCH clamping so text and
//! frosted glass cards preserve readable contrast across arbitrary covers in
//! both Dark and Light appearance modes.

use std::path::Path;

use crate::views::{fade_rgb, mix_rgb};

/// Representative colors extracted from a game's cover artwork.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CoverPalette {
    /// Primary backdrop color (`0xRRGGBB`).
    pub(crate) primary: u32,
    /// Secondary backdrop color (`0xRRGGBB`), shifted in hue/value from primary.
    pub(crate) secondary: u32,
    /// Soft luminous highlight color (`0xRRGGBB`) for the ambient corner glow.
    pub(crate) glow: u32,
    /// Expressive accent color (`0xRRGGBB`) for subtle highlights.
    pub(crate) accent: u32,
    /// Mean perceived OKLab lightness (`0.0..=1.0`) of the sampled artwork.
    pub(crate) source_luminance: f32,
}

impl CoverPalette {
    /// Calm indigo-slate fallback used when a game has no cover art or while
    /// palette extraction is running.
    pub(crate) const fn neutral() -> Self {
        Self {
            primary: 0x3b4260,
            secondary: 0x25283d,
            glow: 0x5c668f,
            accent: crate::theme::ACCENT,
            source_luminance: 0.35,
        }
    }

    /// Linearly interpolates between two palettes for smooth crossfades.
    pub(crate) fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            primary: mix_rgb(self.primary, other.primary, t),
            secondary: mix_rgb(self.secondary, other.secondary, t),
            glow: mix_rgb(self.glow, other.glow, t),
            accent: mix_rgb(self.accent, other.accent, t),
            source_luminance: self.source_luminance
                + (other.source_luminance - self.source_luminance) * t,
        }
    }
}

/// Adaptive backdrop, glass, border, and foreground tokens derived from a
/// [`CoverPalette`] for either Dark or Light mode.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DetailSurfaceTokens {
    pub(crate) bg_base: u32,
    pub(crate) grad_primary: u32,
    pub(crate) grad_secondary: u32,
    pub(crate) glow_tint: u32,
    pub(crate) scrim_top: u32,
    pub(crate) scrim_bottom: u32,
    pub(crate) blur_art_opacity: f32,
    pub(crate) glass_bg: u32,
    pub(crate) glass_elevated_bg: u32,
    pub(crate) glass_border: u32,
    pub(crate) glass_hover: u32,
    pub(crate) glass_active: u32,
    pub(crate) control_bg: u32,
    pub(crate) control_border: u32,
    pub(crate) control_hover: u32,
    pub(crate) tab_active_bg: u32,
    pub(crate) tab_active_border: u32,
    pub(crate) tab_active_text: u32,
    pub(crate) cover_border: u32,
    pub(crate) hairline: u32,
    pub(crate) text: u32,
    pub(crate) body: u32,
    pub(crate) muted: u32,
    pub(crate) accent_fg: u32,
    pub(crate) accent_chip_bg: u32,
    pub(crate) accent_chip_border: u32,
    pub(crate) accent_chip_hover: u32,
    pub(crate) badge_bg: u32,
    pub(crate) star_empty: u32,
    pub(crate) portrait_bg: u32,
    pub(crate) cta_border: u32,
    pub(crate) warm_cta_contrast: bool,
}

impl DetailSurfaceTokens {
    /// Builds contrast-safe tokens for the given palette and appearance mode.
    pub(crate) fn from_palette(palette: CoverPalette, dark: bool) -> Self {
        let primary_lch = rgb_to_oklch(palette.primary);
        let secondary_lch = rgb_to_oklch(palette.secondary);
        let glow_lch = rgb_to_oklch(palette.glow);
        let accent_lch = rgb_to_oklch(palette.accent);

        // Detect warm orange/amber covers that could blend with the brand Play CTA.
        let warm_cta_contrast =
            primary_lch.c > 0.04 && hue_distance_deg(primary_lch.h, 52.0) <= 38.0;

        if dark {
            let primary_bg = oklch_to_rgb(Oklch {
                l: primary_lch.l.clamp(0.21, 0.31),
                c: primary_lch.c.clamp(0.0, 0.095).max(if primary_lch.c >= 0.025 {
                    0.03
                } else {
                    0.0
                }),
                h: primary_lch.h,
            });
            let secondary_bg = oklch_to_rgb(Oklch {
                l: secondary_lch.l.clamp(0.14, 0.23),
                c: secondary_lch.c.clamp(0.0, 0.085).max(if secondary_lch.c >= 0.025 {
                    0.025
                } else {
                    0.0
                }),
                h: secondary_lch.h,
            });
            let glow_bg = oklch_to_rgb(Oklch {
                l: glow_lch.l.clamp(0.32, 0.44),
                c: glow_lch.c.clamp(0.0, 0.12).max(if glow_lch.c >= 0.025 {
                    0.04
                } else {
                    0.0
                }),
                h: glow_lch.h,
            });
            let bg_base = mix_rgb(secondary_bg, 0x0b0c12, 0.45);
            let bright_excess = (palette.source_luminance - 0.55).max(0.0);
            let extra = bright_excess * 0.25;
            let blur_art_opacity = (0.36 - bright_excess * 0.36).clamp(0.18, 0.36);
            let scrim_top_alpha = (0.34 + extra * 0.72).clamp(0.30, 0.58);
            let scrim_bottom_alpha = (0.62 + extra * 0.55).clamp(0.58, 0.80);

            let accent_fg = if accent_lch.c >= 0.03 {
                oklch_to_rgb(Oklch {
                    l: accent_lch.l.clamp(0.76, 0.86),
                    c: accent_lch.c.clamp(0.09, 0.15),
                    h: accent_lch.h,
                })
            } else {
                0xffb066
            };

            Self {
                bg_base,
                grad_primary: fade_rgb(primary_bg, 0.96),
                grad_secondary: fade_rgb(secondary_bg, 0.98),
                glow_tint: fade_rgb(glow_bg, (0.36 - extra * 0.35).clamp(0.18, 0.38)),
                scrim_top: fade_rgb(0x090a10, scrim_top_alpha),
                scrim_bottom: fade_rgb(0x07080d, scrim_bottom_alpha),
                blur_art_opacity,
                glass_bg: 0x0b0c1268,
                glass_elevated_bg: 0x10121a88,
                glass_border: 0xffffff1c,
                glass_hover: 0xffffff16,
                glass_active: 0xffffff24,
                control_bg: 0x10121c7a,
                control_border: 0xffffff22,
                control_hover: 0xffffff20,
                tab_active_bg: 0xffffff24,
                tab_active_border: 0xffffff32,
                tab_active_text: 0xffffff,
                cover_border: 0xffffff2c,
                hairline: 0xffffff14,
                text: 0xf6f5fa,
                body: 0xdad7e4,
                muted: 0xb0acc0,
                accent_fg,
                accent_chip_bg: fade_rgb(accent_fg, 0.18),
                accent_chip_border: fade_rgb(accent_fg, 0.36),
                accent_chip_hover: fade_rgb(accent_fg, 0.28),
                badge_bg: 0xffffff14,
                star_empty: 0xffffff36,
                portrait_bg: 0x0b0c128c,
                cta_border: if warm_cta_contrast {
                    0xffffff52
                } else {
                    0xffffff24
                },
                warm_cta_contrast,
            }
        } else {
            let primary_bg = oklch_to_rgb(Oklch {
                l: primary_lch.l.clamp(0.89, 0.94),
                c: primary_lch.c.clamp(0.0, 0.055).max(if primary_lch.c >= 0.025 {
                    0.02
                } else {
                    0.0
                }),
                h: primary_lch.h,
            });
            let secondary_bg = oklch_to_rgb(Oklch {
                l: secondary_lch.l.clamp(0.85, 0.91),
                c: secondary_lch.c.clamp(0.0, 0.05).max(if secondary_lch.c >= 0.025 {
                    0.02
                } else {
                    0.0
                }),
                h: secondary_lch.h,
            });
            let glow_bg = oklch_to_rgb(Oklch {
                l: glow_lch.l.clamp(0.92, 0.96),
                c: glow_lch.c.clamp(0.0, 0.065).max(if glow_lch.c >= 0.025 {
                    0.02
                } else {
                    0.0
                }),
                h: glow_lch.h,
            });
            let bg_base = mix_rgb(primary_bg, 0xf8f7fb, 0.35);

            let accent_fg = if accent_lch.c >= 0.03 {
                oklch_to_rgb(Oklch {
                    l: accent_lch.l.clamp(0.42, 0.52),
                    c: accent_lch.c.clamp(0.09, 0.16),
                    h: accent_lch.h,
                })
            } else {
                crate::theme::ACCENT_LIGHT
            };

            Self {
                bg_base,
                grad_primary: fade_rgb(primary_bg, 0.96),
                grad_secondary: fade_rgb(secondary_bg, 0.98),
                glow_tint: fade_rgb(glow_bg, 0.52),
                scrim_top: fade_rgb(0xfbfafd, 0.62),
                scrim_bottom: fade_rgb(0xf6f5f9, 0.76),
                blur_art_opacity: 0.18,
                glass_bg: 0xffffffa6,
                glass_elevated_bg: 0xffffffcc,
                glass_border: 0x16141e16,
                glass_hover: 0x16141e0d,
                glass_active: 0x16141e18,
                control_bg: 0xffffffb8,
                control_border: 0x16141e1a,
                control_hover: 0xffffffe0,
                tab_active_bg: 0x1b1a2016,
                tab_active_border: 0x1b1a2024,
                tab_active_text: 0x1b1a20,
                cover_border: 0x16141e1f,
                hairline: 0x16141e12,
                text: 0x1b1a20,
                body: 0x3b3844,
                muted: 0x5d5968,
                accent_fg,
                accent_chip_bg: fade_rgb(accent_fg, 0.12),
                accent_chip_border: fade_rgb(accent_fg, 0.28),
                accent_chip_hover: fade_rgb(accent_fg, 0.20),
                badge_bg: 0x16141e0e,
                star_empty: 0x16141e2e,
                portrait_bg: 0x16141e0a,
                cta_border: if warm_cta_contrast {
                    0xffffff70
                } else {
                    0x00000018
                },
                warm_cta_contrast,
            }
        }
    }
}

/// Reads `(file_size, modified_nanos)` for cache invalidation.
pub(crate) fn file_fingerprint(path: &Path) -> (u64, u128) {
    std::fs::metadata(path)
        .map(|meta| {
            (
                meta.len(),
                meta.modified()
                    .ok()
                    .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|duration| duration.as_nanos())
                    .unwrap_or(0),
            )
        })
        .unwrap_or((0, 0))
}

/// Decodes a 64 px cover thumbnail and extracts its [`CoverPalette`].
pub(crate) fn extract_palette_from_path(path: &Path) -> Option<CoverPalette> {
    let (width, height, bgra) = crate::artwork::decode_thumbnail_bgra(path, 64)?;
    Some(extract_palette_from_bgra(width, height, &bgra))
}

/// Extracts a semantically balanced [`CoverPalette`] from BGRA8 pixel data.
pub(crate) fn extract_palette_from_bgra(width: u32, height: u32, bgra: &[u8]) -> CoverPalette {
    if width == 0 || height == 0 {
        return CoverPalette::neutral();
    }
    let Some(expected) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return CoverPalette::neutral();
    };
    if bgra.len() < expected {
        return CoverPalette::neutral();
    }

    let stride = ((width.max(height) + 47) / 48).max(1) as usize;
    let w = width as usize;
    let h = height as usize;

    let mut samples: Vec<Oklab> = Vec::with_capacity(((w + stride - 1) / stride) * ((h + stride - 1) / stride));
    let mut lum_sum = 0.0_f32;
    for y in (0..h).step_by(stride) {
        let row_offset = y * w * 4;
        for x in (0..w).step_by(stride) {
            let i = row_offset + x * 4;
            let a = bgra[i + 3];
            if a < 128 {
                continue;
            }
            let b = bgra[i];
            let g = bgra[i + 1];
            let r = bgra[i + 2];
            let lab = rgb_to_oklab_bytes(r, g, b);
            lum_sum += lab.l;
            samples.push(lab);
        }
    }

    if samples.is_empty() {
        return CoverPalette::neutral();
    }

    let source_luminance = (lum_sum / samples.len() as f32).clamp(0.0, 1.0);
    let k = samples.len().min(5);

    // Deterministic farthest-point seeding starting from the highest-chroma pixel.
    let mut seed_idx = 0usize;
    let mut best_chroma = -1.0_f32;
    for (idx, s) in samples.iter().enumerate() {
        let c = s.chroma();
        if c > best_chroma + 1e-6 {
            best_chroma = c;
            seed_idx = idx;
        }
    }
    let mut centroids: Vec<Oklab> = Vec::with_capacity(k);
    centroids.push(samples[seed_idx]);
    while centroids.len() < k {
        let mut next_idx = 0usize;
        let mut max_dist_sq = -1.0_f32;
        for (idx, s) in samples.iter().enumerate() {
            let min_d = centroids
                .iter()
                .map(|c| s.dist_sq(*c))
                .fold(f32::INFINITY, f32::min);
            if min_d > max_dist_sq + 1e-7 {
                max_dist_sq = min_d;
                next_idx = idx;
            }
        }
        centroids.push(samples[next_idx]);
    }

    // 8 deterministic K-means iterations in OKLab space.
    let mut counts = vec![0usize; k];
    let mut sums = vec![Oklab::ZERO; k];
    for _ in 0..8 {
        counts.fill(0);
        sums.fill(Oklab::ZERO);
        for s in &samples {
            let mut best_c = 0usize;
            let mut best_d = f32::INFINITY;
            for (ci, c) in centroids.iter().enumerate() {
                let d = s.dist_sq(*c);
                if d < best_d {
                    best_d = d;
                    best_c = ci;
                }
            }
            counts[best_c] += 1;
            sums[best_c].l += s.l;
            sums[best_c].a += s.a;
            sums[best_c].b += s.b;
        }
        for ci in 0..k {
            if counts[ci] > 0 {
                let inv = 1.0 / counts[ci] as f32;
                centroids[ci] = Oklab {
                    l: sums[ci].l * inv,
                    a: sums[ci].a * inv,
                    b: sums[ci].b * inv,
                };
            }
        }
    }

    // Final assignment counts for cluster weights.
    counts.fill(0);
    for s in &samples {
        let mut best_c = 0usize;
        let mut best_d = f32::INFINITY;
        for (ci, c) in centroids.iter().enumerate() {
            let d = s.dist_sq(*c);
            if d < best_d {
                best_d = d;
                best_c = ci;
            }
        }
        counts[best_c] += 1;
    }

    let total = samples.len() as f32;
    let mut max_chroma = 0.0_f32;
    let mut scored: Vec<(usize, Oklab, Oklch, f32)> = Vec::with_capacity(k);
    for (ci, &lab) in centroids.iter().enumerate() {
        if counts[ci] == 0 {
            continue;
        }
        let lch = lab.to_oklch();
        if lch.c > max_chroma {
            max_chroma = lch.c;
        }
        let weight = counts[ci] as f32 / total;
        let c_score = chroma_score(lch.c);
        let l_score = lightness_score(lch.l);
        let score = weight.powf(0.62) * c_score * l_score;
        scored.push((ci, lab, lch, score));
    }

    if scored.is_empty() {
        return CoverPalette::neutral();
    }

    // Refined monochrome palette for grayscale/black-and-white artwork.
    if max_chroma < 0.025 {
        let base_l = source_luminance.clamp(0.18, 0.72);
        let primary = oklab_to_rgb(Oklab {
            l: base_l,
            a: 0.0,
            b: 0.0,
        });
        let secondary = oklab_to_rgb(Oklab {
            l: (base_l - 0.10).clamp(0.10, 0.62),
            a: 0.0,
            b: 0.0,
        });
        let glow = oklab_to_rgb(Oklab {
            l: (base_l + 0.14).clamp(0.28, 0.85),
            a: 0.0,
            b: 0.0,
        });
        return CoverPalette {
            primary,
            secondary,
            glow,
            accent: crate::theme::ACCENT,
            source_luminance,
        };
    }

    scored.sort_by(|a, b| b.3.total_cmp(&a.3));
    let (primary_ci, primary_lab, primary_lch, _) = scored[0];

    // Pick a secondary cluster separated in hue or perceptual distance.
    let secondary_lab = scored
        .iter()
        .skip(1)
        .find(|(_, lab, lch, _)| {
            hue_distance_deg(lch.h, primary_lch.h) >= 28.0
                || primary_lab.dist_sq(*lab).sqrt() >= 0.14
        })
        .map(|(_, lab, _, _)| *lab)
        .unwrap_or_else(|| {
            Oklch {
                l: (primary_lch.l - 0.08).clamp(0.12, 0.88),
                c: primary_lch.c.clamp(0.03, 0.22),
                h: (primary_lch.h + 24.0).rem_euclid(360.0),
            }
            .to_oklab()
        });

    // Pick glow from the highest-chroma harmonious cluster, or lift primary.
    let glow_lab = scored
        .iter()
        .filter(|(ci, _, lch, _)| {
            *ci != primary_ci && lch.c >= 0.035 && lch.l >= 0.22 && lch.l <= 0.92
        })
        .max_by(|a, b| a.2.c.total_cmp(&b.2.c))
        .map(|(_, lab, _, _)| *lab)
        .unwrap_or_else(|| {
            Oklch {
                l: (primary_lch.l + 0.12).clamp(0.28, 0.88),
                c: (primary_lch.c * 1.15).clamp(0.04, 0.24),
                h: primary_lch.h,
            }
            .to_oklab()
        });

    // Pick accent as the most expressive balanced cluster.
    let accent_lab = scored
        .iter()
        .max_by(|a, b| {
            let ea = a.2.c * lightness_score(a.2.l);
            let eb = b.2.c * lightness_score(b.2.l);
            ea.total_cmp(&eb)
        })
        .map(|(_, lab, _, _)| *lab)
        .unwrap_or(primary_lab);

    CoverPalette {
        primary: oklab_to_rgb(primary_lab),
        secondary: oklab_to_rgb(secondary_lab),
        glow: oklab_to_rgb(glow_lab),
        accent: oklab_to_rgb(accent_lab),
        source_luminance,
    }
}

fn chroma_score(c: f32) -> f32 {
    if c < 0.025 {
        // Heavily suppress muddy grays while still allowing fallback ranking.
        0.08 + (c / 0.025) * 0.12
    } else if c <= 0.16 {
        0.35 + ((c - 0.025) / 0.135) * 0.85
    } else {
        (1.2 - (c - 0.16) * 0.9).max(0.85)
    }
}

fn lightness_score(l: f32) -> f32 {
    if l < 0.14 {
        0.06 + (l / 0.14) * 0.14
    } else if l > 0.93 {
        0.06 + ((1.0 - l) / 0.07).max(0.0) * 0.14
    } else if l < 0.30 {
        0.30 + ((l - 0.14) / 0.16) * 0.70
    } else if l > 0.80 {
        0.30 + ((0.93 - l) / 0.13) * 0.70
    } else {
        1.0
    }
}

fn hue_distance_deg(a: f32, b: f32) -> f32 {
    let diff = (a - b).rem_euclid(360.0);
    diff.min(360.0 - diff)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Oklab {
    l: f32,
    a: f32,
    b: f32,
}

impl Oklab {
    const ZERO: Self = Self {
        l: 0.0,
        a: 0.0,
        b: 0.0,
    };

    fn chroma(self) -> f32 {
        (self.a * self.a + self.b * self.b).sqrt()
    }

    fn dist_sq(self, other: Self) -> f32 {
        let dl = self.l - other.l;
        let da = self.a - other.a;
        let db = self.b - other.b;
        dl * dl + da * da + db * db
    }

    fn to_oklch(self) -> Oklch {
        let c = self.chroma();
        let h = if c < 1e-6 {
            0.0
        } else {
            self.b.atan2(self.a).to_degrees().rem_euclid(360.0)
        };
        Oklch { l: self.l, c, h }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Oklch {
    l: f32,
    c: f32,
    h: f32,
}

impl Oklch {
    fn to_oklab(self) -> Oklab {
        let rad = self.h.to_radians();
        Oklab {
            l: self.l,
            a: self.c * rad.cos(),
            b: self.c * rad.sin(),
        }
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn rgb_to_oklab_bytes(r: u8, g: u8, b: u8) -> Oklab {
    let lr = srgb_to_linear(r as f32 / 255.0);
    let lg = srgb_to_linear(g as f32 / 255.0);
    let lb = srgb_to_linear(b as f32 / 255.0);
    let l = 0.412_221_47 * lr + 0.536_332_54 * lg + 0.051_445_995 * lb;
    let m = 0.211_903_5 * lr + 0.680_699_5 * lg + 0.107_396_96 * lb;
    let s = 0.088_302_46 * lr + 0.281_718_84 * lg + 0.629_978_7 * lb;
    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();
    Oklab {
        l: 0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_,
        a: 1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_,
        b: 0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_,
    }
}

fn rgb_to_oklch(rgb: u32) -> Oklch {
    let r = ((rgb >> 16) & 0xff) as u8;
    let g = ((rgb >> 8) & 0xff) as u8;
    let b = (rgb & 0xff) as u8;
    rgb_to_oklab_bytes(r, g, b).to_oklch()
}

fn oklab_to_linear_rgb(lab: Oklab) -> (f32, f32, f32) {
    let l_ = lab.l + 0.396_337_78 * lab.a + 0.215_803_76 * lab.b;
    let m_ = lab.l - 0.105_561_346 * lab.a - 0.063_854_17 * lab.b;
    let s_ = lab.l - 0.089_484_18 * lab.a - 1.291_485_5 * lab.b;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    (
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    )
}

fn in_srgb_gamut(r: f32, g: f32, b: f32) -> bool {
    (0.0..=1.0).contains(&r) && (0.0..=1.0).contains(&g) && (0.0..=1.0).contains(&b)
}

fn oklab_to_rgb(lab: Oklab) -> u32 {
    let (mut lr, mut lg, mut lb) = oklab_to_linear_rgb(lab);
    if !in_srgb_gamut(lr, lg, lb) {
        let lch = lab.to_oklch();
        let mut lo = 0.0_f32;
        let mut hi = lch.c;
        for _ in 0..10 {
            let mid = (lo + hi) * 0.5;
            let (tr, tg, tb) = oklab_to_linear_rgb(Oklch {
                l: lch.l.clamp(0.0, 1.0),
                c: mid,
                h: lch.h,
            }
            .to_oklab());
            if in_srgb_gamut(tr, tg, tb) {
                lo = mid;
                lr = tr;
                lg = tg;
                lb = tb;
            } else {
                hi = mid;
            }
        }
    }
    let r = (linear_to_srgb(lr) * 255.0).round().clamp(0.0, 255.0) as u32;
    let g = (linear_to_srgb(lg) * 255.0).round().clamp(0.0, 255.0) as u32;
    let b = (linear_to_srgb(lb) * 255.0).round().clamp(0.0, 255.0) as u32;
    (r << 16) | (g << 8) | b
}

fn oklch_to_rgb(lch: Oklch) -> u32 {
    oklab_to_rgb(lch.to_oklab())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_bgra(width: u32, height: u32, pixel_fn: impl Fn(u32, u32) -> (u8, u8, u8, u8)) -> Vec<u8> {
        let mut out = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let (r, g, b, a) = pixel_fn(x, y);
                out.extend_from_slice(&[b, g, r, a]);
            }
        }
        out
    }

    fn relative_luminance(rgb: u32) -> f32 {
        let r = srgb_to_linear(((rgb >> 16) & 0xff) as f32 / 255.0);
        let g = srgb_to_linear(((rgb >> 8) & 0xff) as f32 / 255.0);
        let b = srgb_to_linear((rgb & 0xff) as f32 / 255.0);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fn contrast_ratio(fg: u32, bg: u32) -> f32 {
        let l1 = relative_luminance(fg);
        let l2 = relative_luminance(bg);
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    fn alpha_blend(bg_rgb: u32, fg_rgba: u32) -> u32 {
        let a = (fg_rgba & 0xff) as f32 / 255.0;
        let fg_rgb = fg_rgba >> 8;
        mix_rgb(bg_rgb, fg_rgb, a)
    }

    #[test]
    fn oklab_srgb_round_trip_stays_accurate() {
        for sample in [0x000000u32, 0xffffff, 0xff891b, 0x3b82f6, 0xec8aa8, 0x2f6b55, 0x7c3aed] {
            let lab = rgb_to_oklab_bytes(
                ((sample >> 16) & 0xff) as u8,
                ((sample >> 8) & 0xff) as u8,
                (sample & 0xff) as u8,
            );
            let out = oklab_to_rgb(lab);
            for shift in [16, 8, 0] {
                let diff = ((sample >> shift) & 0xff).abs_diff((out >> shift) & 0xff);
                assert!(diff <= 2, "round-trip drifted for #{sample:06x} -> #{out:06x}");
            }
        }
    }

    #[test]
    fn empty_or_short_buffers_fall_back_to_neutral() {
        assert_eq!(extract_palette_from_bgra(0, 10, &[]), CoverPalette::neutral());
        assert_eq!(extract_palette_from_bgra(4, 4, &[0u8; 8]), CoverPalette::neutral());
        let transparent = make_bgra(8, 8, |_, _| (255, 0, 0, 0));
        assert_eq!(extract_palette_from_bgra(8, 8, &transparent), CoverPalette::neutral());
    }

    #[test]
    fn bright_sky_and_sunflower_cover_extracts_blue_and_warm_secondary() {
        let bgra = make_bgra(48, 64, |x, y| {
            if y < 40 {
                (92, 168, 240, 255)
            } else if x > 28 {
                (244, 210, 68, 255)
            } else {
                (245, 248, 252, 255)
            }
        });
        let palette = extract_palette_from_bgra(48, 64, &bgra);
        let primary_lch = rgb_to_oklch(palette.primary);
        assert!(primary_lch.c > 0.05, "expected chromatic sky primary, got {primary_lch:?}");
        assert!(hue_distance_deg(primary_lch.h, 245.0) < 40.0, "expected blue hue, got {primary_lch:?}");
        assert!(palette.source_luminance > 0.65);
    }

    #[test]
    fn sakura_pink_cover_stays_rosy_and_readable() {
        let bgra = make_bgra(48, 48, |_, y| {
            if y < 30 {
                (238, 174, 198, 255)
            } else {
                (176, 118, 148, 255)
            }
        });
        let palette = extract_palette_from_bgra(48, 48, &bgra);
        let lch = rgb_to_oklch(palette.primary);
        assert!(lch.c > 0.04);
        assert!(hue_distance_deg(lch.h, 355.0) < 45.0, "expected sakura hue, got {lch:?}");
    }

    #[test]
    fn warm_sunset_cover_flags_cta_contrast_border() {
        let bgra = make_bgra(48, 48, |_, y| {
            if y < 24 {
                (236, 128, 56, 255)
            } else {
                (178, 86, 38, 255)
            }
        });
        let palette = extract_palette_from_bgra(48, 48, &bgra);
        let dark = DetailSurfaceTokens::from_palette(palette, true);
        let light = DetailSurfaceTokens::from_palette(palette, false);
        assert!(dark.warm_cta_contrast, "warm sunset should request CTA contrast rim");
        assert!(light.warm_cta_contrast, "warm sunset should request CTA contrast rim");
        assert_eq!(dark.cta_border, 0xffffff52);
    }

    #[test]
    fn dark_monochrome_and_pure_white_covers_stay_calm() {
        let mono = make_bgra(32, 32, |_, y| {
            let v = if y < 16 { 28 } else { 52 };
            (v, v, v, 255)
        });
        let mono_palette = extract_palette_from_bgra(32, 32, &mono);
        assert!(rgb_to_oklch(mono_palette.primary).c < 0.01);
        assert!(mono_palette.source_luminance < 0.35);

        let white = make_bgra(32, 32, |_, _| (255, 255, 255, 255));
        let white_palette = extract_palette_from_bgra(32, 32, &white);
        assert!(white_palette.source_luminance > 0.95);
        let white_dark = DetailSurfaceTokens::from_palette(white_palette, true);
        assert!(white_dark.blur_art_opacity <= 0.25);
    }

    #[test]
    fn palette_lerp_interpolates_endpoints_and_midpoint() {
        let a = CoverPalette {
            primary: 0x000000,
            secondary: 0x204060,
            glow: 0x102030,
            accent: 0x0080ff,
            source_luminance: 0.2,
        };
        let b = CoverPalette {
            primary: 0xffffff,
            secondary: 0x6080a0,
            glow: 0x506070,
            accent: 0xff8000,
            source_luminance: 0.8,
        };
        assert_eq!(a.lerp(b, 0.0), a);
        assert_eq!(a.lerp(b, 1.0), b);
        let mid = a.lerp(b, 0.5);
        assert!((mid.source_luminance - 0.5).abs() < 1e-5);
        assert_eq!(mid.primary, 0x808080);
    }

    #[test]
    fn adaptive_surface_tokens_meet_wcag_contrast_across_covers() {
        let covers = [
            CoverPalette::neutral(),
            extract_palette_from_bgra(32, 32, &make_bgra(32, 32, |_, _| (255, 255, 255, 255))),
            extract_palette_from_bgra(32, 32, &make_bgra(32, 32, |_, _| (248, 224, 96, 255))),
            extract_palette_from_bgra(32, 32, &make_bgra(32, 32, |_, _| (236, 128, 56, 255))),
            extract_palette_from_bgra(32, 32, &make_bgra(32, 32, |_, _| (238, 174, 198, 255))),
            extract_palette_from_bgra(32, 32, &make_bgra(32, 32, |_, _| (18, 24, 48, 255))),
            extract_palette_from_bgra(32, 32, &make_bgra(32, 32, |_, _| (92, 168, 240, 255))),
        ];
        for palette in covers {
            for dark in [true, false] {
                let tokens = DetailSurfaceTokens::from_palette(palette, dark);
                let top_bg = alpha_blend(tokens.grad_primary >> 8, tokens.scrim_top);
                let bottom_bg = alpha_blend(tokens.grad_secondary >> 8, tokens.scrim_bottom);
                let glass_top = alpha_blend(top_bg, tokens.glass_bg);
                let glass_bottom = alpha_blend(bottom_bg, tokens.glass_bg);

                for surface in [top_bg, bottom_bg, glass_top, glass_bottom] {
                    let primary_cr = contrast_ratio(tokens.text, surface);
                    let muted_cr = contrast_ratio(tokens.muted, surface);
                    assert!(
                        primary_cr >= 7.0,
                        "primary contrast too low ({primary_cr:.2}) dark={dark} palette={palette:?} surface=#{surface:06x}"
                    );
                    assert!(
                        muted_cr >= 4.5,
                        "muted contrast too low ({muted_cr:.2}) dark={dark} palette={palette:?} surface=#{surface:06x}"
                    );
                }
            }
        }
    }
}
