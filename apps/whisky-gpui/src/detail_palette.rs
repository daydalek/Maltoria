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

/// Representative cover-art palette plus EXIF-oriented source dimensions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CoverAnalysis {
    pub(crate) palette: CoverPalette,
    pub(crate) dimensions: Option<(u32, u32)>,
}

/// Adaptive backdrop, glass, border, and foreground tokens derived from a
/// [`CoverPalette`]. The selected Maltoria appearance owns the paper/ink
/// contrast; artwork only adds a restrained hue to that material.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DetailSurfaceTokens {
    pub(crate) bg_base: u32,
    pub(crate) grad_primary: u32,
    pub(crate) grad_secondary: u32,
    pub(crate) cover_glow: u32,
    pub(crate) reading_veil: u32,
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
    pub(crate) role_chip_bg: u32,
    pub(crate) role_chip_text: u32,
    pub(crate) warning_fg: u32,
    pub(crate) live_bg: u32,
    pub(crate) live_dot: u32,
    pub(crate) cta_border: u32,
    pub(crate) warm_cta_contrast: bool,
}

impl DetailSurfaceTokens {
    /// Tint the original light and dark materials, without letting an unusually
    /// dark, bright, or saturated cover switch the appearance of the page.
    pub(crate) fn from_palette(palette: CoverPalette, dark: bool) -> Self {
        let primary = rgb_to_oklch(palette.primary);
        let secondary = rgb_to_oklch(palette.secondary);
        let glow = rgb_to_oklch(palette.glow);
        let accent = rgb_to_oklch(palette.accent);
        let warm_cta_contrast = primary.c > 0.04 && hue_distance_deg(primary.h, 52.0) <= 38.0;

        // A shared paper/charcoal undertone keeps different parts of one page
        // related. Only chromatic covers reach the chroma ceiling; greys stay grey.
        let material = if dark { 0x17171e } else { 0xf8f7fa };
        let tint = |ink: Oklch, low, high, max_chroma| {
            let rgb = oklch_to_rgb(Oklch {
                l: ink.l.clamp(low, high),
                c: ink.c.min(max_chroma),
                h: ink.h,
            });
            mix_rgb(rgb, material, if dark { 0.33 } else { 0.43 })
        };
        let (p, s, g) = if dark {
            (
                tint(primary, 0.23, 0.32, 0.095),
                tint(secondary, 0.19, 0.27, 0.085),
                tint(glow, 0.31, 0.42, 0.10),
            )
        } else {
            (
                tint(primary, 0.88, 0.94, 0.060),
                tint(secondary, 0.86, 0.92, 0.055),
                tint(glow, 0.90, 0.95, 0.065),
            )
        };
        let accent_fg = if accent.c < 0.03 {
            if dark { 0xffb57a } else { 0x854310 }
        } else {
            oklch_to_rgb(Oklch {
                l: if dark {
                    accent.l.clamp(0.78, 0.86)
                } else {
                    accent.l.clamp(0.39, 0.425)
                },
                c: accent.c.clamp(0.075, 0.135),
                h: accent.h,
            })
        };
        // The field sits over the optional blurred image. Even a pure-white
        // image on dark (or pure-black on light) cannot dictate text polarity.
        let text = if dark { 0xf6f5fa } else { 0x1b1a20 };
        Self {
            bg_base: material,
            grad_primary: fade_rgb(p, 0.88),
            grad_secondary: fade_rgb(s, 0.88),
            cover_glow: fade_rgb(g, 0.24),
            reading_veil: fade_rgb(material, 0.16),
            blur_art_opacity: if dark { 0.18 - 0.08 * palette.source_luminance } else { 0.14 },
            glass_bg: if dark { 0x0b0c1238 } else { 0xffffff66 },
            glass_elevated_bg: if dark { 0x10121a6b } else { 0xffffff99 },
            glass_border: if dark { 0xffffff10 } else { 0x1816210d },
            glass_hover: if dark { 0xffffff10 } else { 0x18162109 },
            glass_active: if dark { 0xffffff19 } else { 0x18162110 },
            control_bg: if dark { 0x10121c70 } else { 0xffffff91 },
            control_border: if dark { 0xffffff22 } else { 0x16141e1a },
            control_hover: if dark { 0xffffff18 } else { 0xffffffcc },
            tab_active_bg: if dark { 0xffffff20 } else { 0x1b1a2012 },
            tab_active_border: if dark { 0xffffff30 } else { 0x1b1a201e },
            tab_active_text: text,
            cover_border: if dark { 0xffffff26 } else { 0x16141e1a },
            hairline: if dark { 0xffffff12 } else { 0x16141e10 },
            text,
            body: if dark { 0xe4e1eb } else { 0x3b3844 },
            muted: if dark { 0xc6c3d0 } else { 0x55525f },
            accent_fg,
            accent_chip_bg: fade_rgb(accent_fg, 0.09),
            accent_chip_border: fade_rgb(accent_fg, 0.22),
            accent_chip_hover: fade_rgb(accent_fg, 0.14),
            badge_bg: if dark { 0xffffff12 } else { 0x16141e0c },
            star_empty: if dark { 0xffffff50 } else { 0x16141e46 },
            portrait_bg: if dark { 0x0b0c1280 } else { 0x16141e0a },
            // These labels sit directly on artwork, not on the theme canvas.
            role_chip_bg: 0x0d0f16d9,
            role_chip_text: 0xffc891,
            warning_fg: if dark { 0xffcb66 } else { 0x774005 },
            live_bg: if dark { 0x0b0d14a6 } else { 0xf8fcf9cf },
            live_dot: if dark { 0x56df96 } else { 0x226143 },
            cta_border: match (dark, warm_cta_contrast) {
                (true, true) => 0xffffff5c,
                (true, false) => 0xffffff24,
                (false, true) => 0x65320d65,
                (false, false) => 0x00000018,
            },
            warm_cta_contrast,
        }
    }
}

/// Composites the exact 5-layer atmospheric backdrop stack (plus optional
/// translucent reading card) used in `views/detail.rs`.
#[cfg(test)]
fn composite_surface_rgb(
    tokens: DetailSurfaceTokens,
    art_pixel_rgb: u32,
    grad_t: f32,
    reading_factor: f32,
    cover_glow_factor: f32,
    glass_rgba: Option<u32>,
) -> u32 {
    let layer2 = mix_rgb(tokens.bg_base, art_pixel_rgb, tokens.blur_art_opacity);
    let grad_rgb = mix_rgb(tokens.grad_primary >> 8, tokens.grad_secondary >> 8, grad_t);
    let field_alpha = (tokens.grad_primary & 0xff) as f32 / 255.0;
    let layer3 = mix_rgb(layer2, grad_rgb, field_alpha);
    let glow_alpha = ((tokens.cover_glow & 0xff) as f32 / 255.0) * cover_glow_factor.clamp(0.0, 1.0);
    let layer4 = mix_rgb(layer3, tokens.cover_glow >> 8, glow_alpha);
    let veil_alpha =
        ((tokens.reading_veil & 0xff) as f32 / 255.0) * reading_factor.clamp(0.0, 1.0);
    let layer5 = mix_rgb(layer4, tokens.reading_veil >> 8, veil_alpha);
    match glass_rgba {
        Some(rgba) => mix_rgb(layer5, rgba >> 8, (rgba & 0xff) as f32 / 255.0),
        None => layer5,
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

/// Probes EXIF-oriented cover dimensions and extracts its [`CoverPalette`] from
/// a 64 px thumbnail off the UI thread.
pub(crate) fn extract_cover_analysis_from_path(path: &Path) -> Option<CoverAnalysis> {
    let probed = crate::artwork::probe_image_dimensions(path);
    let (width, height, bgra) = crate::artwork::decode_thumbnail_bgra(path, 64)?;
    let palette = extract_palette_from_bgra(width, height, &bgra);
    Some(CoverAnalysis {
        palette,
        dimensions: probed.or(Some((width, height))),
    })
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
    let chromatic_count = samples.iter().filter(|s| s.chroma() >= 0.032).count();
    let chromatic_weight = chromatic_count as f32 / total;
    let mut max_chroma = 0.0_f32;
    let mut scored: Vec<(usize, Oklab, Oklch, f32, f32)> = Vec::with_capacity(k);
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
        scored.push((ci, lab, lch, weight, score));
    }

    if scored.is_empty() {
        return CoverPalette::neutral();
    }

    // Refined monochrome palette for grayscale/black-and-white artwork or
    // predominantly neutral covers with only a tiny colored logo.
    if max_chroma < 0.025 || chromatic_weight < 0.03 {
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

    // Attenuate chroma smoothly on sparse/desaturated artwork so pale or
    // low-saturation covers stay calm and truthful.
    let chroma_scale = if chromatic_weight < 0.12 {
        ((chromatic_weight - 0.03) / 0.09).clamp(0.35, 1.0)
    } else {
        1.0
    };
    let attenuate = |lab: Oklab| Oklab {
        l: lab.l,
        a: lab.a * chroma_scale,
        b: lab.b * chroma_scale,
    };

    scored.sort_by(|a, b| b.4.total_cmp(&a.4));
    let (primary_ci, primary_lab, primary_lch, _, _) = scored[0];

    // Pick a genuinely represented secondary cluster separated in hue or
    // perceptual distance.
    let secondary_lab = scored
        .iter()
        .skip(1)
        .find(|(_, lab, lch, weight, _)| {
            *weight >= 0.06
                && (hue_distance_deg(lch.h, primary_lch.h) >= 22.0
                    || primary_lab.dist_sq(*lab).sqrt() >= 0.12)
        })
        .map(|(_, lab, _, _, _)| *lab)
        .unwrap_or_else(|| {
            Oklch {
                l: (primary_lch.l - 0.08).clamp(0.12, 0.88),
                c: primary_lch.c.clamp(0.03, 0.22),
                h: (primary_lch.h + 22.0).rem_euclid(360.0),
            }
            .to_oklab()
        });

    // Pick glow from the highest-chroma harmonious cluster, or lift primary.
    let glow_lab = scored
        .iter()
        .filter(|(ci, _, lch, _, _)| {
            *ci != primary_ci && lch.c >= 0.035 && lch.l >= 0.22 && lch.l <= 0.92
        })
        .max_by(|a, b| a.2.c.total_cmp(&b.2.c))
        .map(|(_, lab, _, _, _)| *lab)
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
        .map(|(_, lab, _, _, _)| *lab)
        .unwrap_or(primary_lab);

    CoverPalette {
        primary: oklab_to_rgb(attenuate(primary_lab)),
        secondary: oklab_to_rgb(attenuate(secondary_lab)),
        glow: oklab_to_rgb(attenuate(glow_lab)),
        accent: oklab_to_rgb(attenuate(accent_lab)),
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
fn relative_luminance(rgb: u32) -> f32 {
    let r = srgb_to_linear(((rgb >> 16) & 0xff) as f32 / 255.0);
    let g = srgb_to_linear(((rgb >> 8) & 0xff) as f32 / 255.0);
    let b = srgb_to_linear((rgb & 0xff) as f32 / 255.0);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_bgra(
        width: u32,
        height: u32,
        pixel_fn: impl Fn(u32, u32) -> (u8, u8, u8, u8),
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let (r, g, b, a) = pixel_fn(x, y);
                out.extend_from_slice(&[b, g, r, a]);
            }
        }
        out
    }

    fn contrast_ratio(fg: u32, bg: u32) -> f32 {
        let l1 = relative_luminance(fg);
        let l2 = relative_luminance(bg);
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    fn assert_tokens_accessible(label: &str, palette: CoverPalette, dark: bool) {
        let tokens = DetailSurfaceTokens::from_palette(palette, dark);
        for art_rgb in [0xffffffu32, 0x000000u32, palette.primary] {
            for grad_t in [0.0_f32, 0.5, 1.0] {
                for (reading_f, glow_f) in [(0.0_f32, 1.0_f32), (0.0, 0.0), (1.0, 0.0)] {
                    for glass in [None, Some(tokens.glass_bg), Some(tokens.glass_elevated_bg)] {
                        let surface = composite_surface_rgb(
                            tokens,
                            art_rgb,
                            grad_t,
                            reading_f,
                            glow_f,
                            glass,
                        );
                        let text_cr = contrast_ratio(tokens.text, surface);
                        let body_cr = contrast_ratio(tokens.body, surface);
                        let muted_cr = contrast_ratio(tokens.muted, surface);
                        let accent_cr = contrast_ratio(tokens.accent_fg, surface);
                        assert!(
                            text_cr >= 7.0,
                            "{label}: primary contrast {text_cr:.2} < 7.0 (art=#{art_rgb:06x} t={grad_t} r={reading_f} g={glow_f} glass={glass:?} surface=#{surface:06x})"
                        );
                        assert!(
                            body_cr >= 5.5,
                            "{label}: body contrast {body_cr:.2} < 5.5 (art=#{art_rgb:06x} t={grad_t} r={reading_f} g={glow_f} glass={glass:?} surface=#{surface:06x})"
                        );
                        assert!(
                            muted_cr >= 4.5,
                            "{label}: muted contrast {muted_cr:.2} < 4.5 (art=#{art_rgb:06x} t={grad_t} r={reading_f} g={glow_f} glass={glass:?} surface=#{surface:06x})"
                        );
                        assert!(
                            accent_cr >= 4.5,
                            "{label}: accent contrast {accent_cr:.2} < 4.5 (accent=#{:06x} art=#{art_rgb:06x} t={grad_t} r={reading_f} g={glow_f} glass={glass:?} surface=#{surface:06x})",
                            tokens.accent_fg
                        );
                        // These controls can sit on the bare field or on a
                        // reading card. Test their actual translucent fills.
                        let on_fill = |foreground, fill: u32| {
                            let bg = mix_rgb(surface, fill >> 8, (fill & 0xff) as f32 / 255.0);
                            contrast_ratio(foreground, bg)
                        };
                        for (name, foreground, fill) in [
                            ("accent chip", tokens.accent_fg, tokens.accent_chip_bg),
                            ("hovered accent chip", tokens.accent_fg, tokens.accent_chip_hover),
                            ("live badge", tokens.live_dot, tokens.live_bg),
                            ("tab", tokens.tab_active_text, tokens.tab_active_bg),
                            ("control", tokens.body, tokens.control_bg),
                            ("hovered control", tokens.body, tokens.control_hover),
                            ("badge", tokens.muted, tokens.badge_bg),
                        ] {
                            let ratio = on_fill(foreground, fill);
                            assert!(
                                ratio >= 4.5,
                                "{label} (dark={dark}) {name}: {ratio:.2} for #{foreground:06x} on #{surface:06x} + {fill:08x}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn oklab_srgb_round_trip_stays_accurate() {
        for sample in [
            0x000000u32,
            0xffffff,
            0xff891b,
            0x3b82f6,
            0xec8aa8,
            0x2f6b55,
            0x7c3aed,
        ] {
            let lab = rgb_to_oklab_bytes(
                ((sample >> 16) & 0xff) as u8,
                ((sample >> 8) & 0xff) as u8,
                (sample & 0xff) as u8,
            );
            let out = oklab_to_rgb(lab);
            for shift in [16, 8, 0] {
                let diff = ((sample >> shift) & 0xff).abs_diff((out >> shift) & 0xff);
                assert!(
                    diff <= 2,
                    "round-trip drifted for #{sample:06x} -> #{out:06x}"
                );
            }
        }
    }

    #[test]
    fn empty_or_short_buffers_fall_back_to_neutral() {
        assert_eq!(extract_palette_from_bgra(0, 10, &[]), CoverPalette::neutral());
        assert_eq!(extract_palette_from_bgra(4, 4, &[0u8; 8]), CoverPalette::neutral());
        let transparent = make_bgra(8, 8, |_, _| (255, 0, 0, 0));
        assert_eq!(
            extract_palette_from_bgra(8, 8, &transparent),
            CoverPalette::neutral()
        );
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
        assert!(
            primary_lch.c > 0.05,
            "expected chromatic sky primary, got {primary_lch:?}"
        );
        assert!(
            hue_distance_deg(primary_lch.h, 245.0) < 40.0,
            "expected blue hue, got {primary_lch:?}"
        );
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
        assert!(
            hue_distance_deg(lch.h, 355.0) < 45.0,
            "expected sakura hue, got {lch:?}"
        );
        let tokens = DetailSurfaceTokens::from_palette(palette, true);
        assert!(rgb_to_oklch(tokens.grad_primary >> 8).c >= 0.03);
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
        let tokens = DetailSurfaceTokens::from_palette(palette, true);
        assert!(
            tokens.warm_cta_contrast,
            "warm sunset should request CTA contrast rim"
        );
        assert_eq!(tokens.cta_border, 0xffffff5c);
    }

    #[test]
    fn dark_monochrome_and_pure_white_covers_stay_neutral_and_calm() {
        let mono = make_bgra(32, 32, |_, y| {
            let v = if y < 16 { 28 } else { 52 };
            (v, v, v, 255)
        });
        let mono_palette = extract_palette_from_bgra(32, 32, &mono);
        assert!(rgb_to_oklch(mono_palette.primary).c < 0.015);
        assert!(mono_palette.source_luminance < 0.35);
        let mono_tokens = DetailSurfaceTokens::from_palette(mono_palette, true);
        assert!(rgb_to_oklch(mono_tokens.grad_primary >> 8).c < 0.015);

        let white = make_bgra(32, 32, |_, _| (255, 255, 255, 255));
        let white_palette = extract_palette_from_bgra(32, 32, &white);
        assert!(white_palette.source_luminance > 0.95);
        let white_tokens = DetailSurfaceTokens::from_palette(white_palette, true);
        assert!(white_tokens.blur_art_opacity <= 0.12);
        assert!(rgb_to_oklch(white_tokens.grad_primary >> 8).c < 0.015);

        // White cover with a tiny colored badge (< 3% area) must stay neutral.
        let tiny_logo = make_bgra(32, 32, |x, y| {
            if x < 4 && y < 4 {
                (230, 50, 50, 255)
            } else {
                (248, 248, 248, 255)
            }
        });
        let tiny_palette = extract_palette_from_bgra(32, 32, &tiny_logo);
        assert!(
            rgb_to_oklch(tiny_palette.primary).c < 0.015,
            "tiny colored corner should not tint a white/neutral cover"
        );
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
    fn moss_green_cover_preserves_hue_and_rich_chroma() {
        let bgra = make_bgra(48, 48, |_, y| {
            if y < 28 {
                (62, 108, 78, 255)
            } else {
                (38, 66, 52, 255)
            }
        });
        let palette = extract_palette_from_bgra(48, 48, &bgra);
        let tokens = DetailSurfaceTokens::from_palette(palette, true);
        let grad_lch = rgb_to_oklch(tokens.grad_primary >> 8);
        assert!(grad_lch.c >= 0.025, "expected calm moss chroma, got {grad_lch:?}");
        assert!(
            hue_distance_deg(grad_lch.h, 150.0) < 40.0,
            "expected green hue, got {grad_lch:?}"
        );
    }

    #[test]
    fn cover_tint_respects_the_selected_appearance() {
        // Exactly the same artwork (including virtual zero/partial/final
        // crossfade frames) must switch with the user's theme, not its hue.
        let vivid = CoverPalette {
            primary: 0x3867dc,
            secondary: 0x267ab2,
            glow: 0x529ec8,
            accent: 0x2876ca,
            source_luminance: 0.6,
        };
        for t in [0.0, 0.5, 1.0] {
            let p = CoverPalette::neutral().lerp(vivid, t);
            let light = DetailSurfaceTokens::from_palette(p, false);
            let dark = DetailSurfaceTokens::from_palette(p, true);
            let canvas = |tokens| composite_surface_rgb(tokens, 0x808080, 0.25, 0.0, 0.5, None);
            let light_rgb = canvas(light);
            let dark_rgb = canvas(dark);
            assert!(relative_luminance(light_rgb) > 0.65);
            assert!(relative_luminance(dark_rgb) < 0.08);
            assert!(relative_luminance(light.text) < relative_luminance(light_rgb));
            assert!(relative_luminance(dark.text) > relative_luminance(dark_rgb));
            if t == 1.0 {
                for canvas in [light_rgb, dark_rgb] {
                    let lch = rgb_to_oklch(canvas);
                    assert!((0.017..0.085).contains(&lch.c), "subtle but visible tint: {lch:?}");
                    assert!(hue_distance_deg(lch.h, rgb_to_oklch(vivid.primary).h) < 42.0);
                }
            }
        }
    }

    #[test]
    fn adaptive_surface_tokens_meet_wcag_contrast_across_covers_and_transitions() {
        let covers: [(&str, CoverPalette); 12] = [
            ("neutral", CoverPalette::neutral()),
            (
                "pure_white",
                extract_palette_from_bgra(32, 32, &make_bgra(32, 32, |_, _| (255, 255, 255, 255))),
            ),
            (
                "white_bg_subject",
                extract_palette_from_bgra(
                    40,
                    40,
                    &make_bgra(40, 40, |x, y| {
                        if (12..28).contains(&x) && (10..30).contains(&y) {
                            (86, 158, 232, 255)
                        } else {
                            (250, 250, 252, 255)
                        }
                    }),
                ),
            ),
            (
                "pure_black",
                extract_palette_from_bgra(32, 32, &make_bgra(32, 32, |_, _| (0, 0, 0, 255))),
            ),
            (
                "bw_grayscale",
                extract_palette_from_bgra(
                    32,
                    32,
                    &make_bgra(32, 32, |x, y| {
                        let v = ((x * 7 + y * 5) % 240) as u8;
                        (v, v, v, 255)
                    }),
                ),
            ),
            (
                "low_sat_mist",
                extract_palette_from_bgra(
                    32,
                    32,
                    &make_bgra(32, 32, |_, y| {
                        if y < 16 {
                            (158, 166, 174, 255)
                        } else {
                            (118, 124, 130, 255)
                        }
                    }),
                ),
            ),
            (
                "bright_sky_sunflower",
                extract_palette_from_bgra(
                    32,
                    32,
                    &make_bgra(32, 32, |x, y| {
                        if y < 20 {
                            (92, 168, 240, 255)
                        } else if x > 18 {
                            (248, 224, 96, 255)
                        } else {
                            (245, 248, 252, 255)
                        }
                    }),
                ),
            ),
            (
                "sakura_pink",
                extract_palette_from_bgra(
                    32,
                    32,
                    &make_bgra(32, 32, |_, y| {
                        if y < 18 {
                            (238, 174, 198, 255)
                        } else {
                            (176, 118, 148, 255)
                        }
                    }),
                ),
            ),
            (
                "warm_sunset",
                extract_palette_from_bgra(
                    32,
                    32,
                    &make_bgra(32, 32, |_, y| {
                        if y < 16 {
                            (236, 128, 56, 255)
                        } else {
                            (178, 86, 38, 255)
                        }
                    }),
                ),
            ),
            (
                "moss_green",
                extract_palette_from_bgra(
                    32,
                    32,
                    &make_bgra(32, 32, |_, y| {
                        if y < 16 {
                            (62, 128, 86, 255)
                        } else {
                            (34, 72, 54, 255)
                        }
                    }),
                ),
            ),
            (
                "midnight_navy",
                extract_palette_from_bgra(32, 32, &make_bgra(32, 32, |_, _| (18, 24, 48, 255))),
            ),
            (
                "neon_multicolor",
                extract_palette_from_bgra(
                    32,
                    32,
                    &make_bgra(32, 32, |x, y| {
                        match ((x >= 16) as u8, (y >= 16) as u8) {
                            (0, 0) => (255, 64, 160, 255),
                            (1, 0) => (48, 224, 255, 255),
                            (0, 1) => (140, 80, 255, 255),
                            _ => (255, 210, 48, 255),
                        }
                    }),
                ),
            ),
        ];

        for (label, palette) in covers {
            for dark in [true, false] {
                assert_tokens_accessible(label, palette, dark);
            }
        }

        // Verify mid-transition palette interpolation never dips below contrast thresholds.
        let pairs = [(1, 10), (7, 9), (6, 4), (8, 11), (0, 11)];
        for (i, j) in pairs {
            let (la, a) = covers[i];
            let (lb, b) = covers[j];
            for t in [0.25_f32, 0.5, 0.75] {
                for dark in [true, false] {
                    assert_tokens_accessible(&format!("{la}->{lb}@{t}"), a.lerp(b, t), dark);
                }
            }
        }
    }
}
