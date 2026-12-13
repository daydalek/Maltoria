//! Application icon management: built-in presets, custom image import,
//! persistence, live in-app brand mark rendering, and macOS Dock / bundle icon
//! synchronization.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

use gpui_kit::RenderImage;
use image::{ImageFormat, RgbaImage};
use serde::{Deserialize, Serialize};

/// Bundled 256×256 PNGs for the default light/dark icons and preserved classic icon.
const DEFAULT_LIGHT_ICON_PNG: &[u8] =
    include_bytes!("../resources/AppIcon.appiconset/256R256x1.png");
const DEFAULT_DARK_ICON_PNG: &[u8] = include_bytes!("../resources/app-icons/default-dark.png");
const CLASSIC_ICON_PNG: &[u8] = include_bytes!("../resources/app-icons/classic.png");

/// Supported file extensions for the custom icon file picker.
#[cfg(target_os = "macos")]
pub(crate) const CUSTOM_ICON_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "icns", "heic", "tiff", "bmp", "ico",
];

#[cfg(not(target_os = "macos"))]
pub(crate) const CUSTOM_ICON_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "bmp", "ico",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PresetIcon {
    #[default]
    #[serde(alias = "minimal-light")]
    Default,
    #[serde(alias = "minimal-dark")]
    Dark,
    Classic,
}

impl PresetIcon {
    pub(crate) const ALL: [Self; 3] = [Self::Default, Self::Dark, Self::Classic];

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Dark => "dark",
            Self::Classic => "classic",
        }
    }

    pub(crate) fn png_bytes(self) -> &'static [u8] {
        match self {
            Self::Default => DEFAULT_LIGHT_ICON_PNG,
            Self::Dark => DEFAULT_DARK_ICON_PNG,
            Self::Classic => CLASSIC_ICON_PNG,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        let s = &crate::i18n::s().settings;
        match self {
            Self::Default => s.app_icon_preset_default,
            Self::Dark => s.app_icon_preset_dark,
            Self::Classic => s.app_icon_preset_classic,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum AppIconChoice {
    #[default]
    Default,
    Preset {
        id: PresetIcon,
    },
    Custom {
        path: String,
    },
}

impl AppIconChoice {
    pub(crate) fn normalized(self) -> Self {
        match self {
            Self::Preset {
                id: PresetIcon::Default,
            } => Self::Default,
            other => other,
        }
    }

    pub(crate) fn is_default(&self) -> bool {
        matches!(
            self,
            Self::Default
                | Self::Preset {
                    id: PresetIcon::Default
                }
        )
    }

    pub(crate) fn active_preset(&self) -> Option<PresetIcon> {
        match self {
            Self::Default => Some(PresetIcon::Default),
            Self::Preset { id } => Some(*id),
            Self::Custom { .. } => None,
        }
    }

    pub(crate) fn custom_path(&self) -> Option<&str> {
        match self {
            Self::Custom { path } => Some(path.as_str()),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct AppIconState {
    pub(crate) choice: AppIconChoice,
    pub(crate) auto_appearance_icon: bool,
    pub(crate) persist_bundle_icon: bool,
}

impl Default for AppIconState {
    fn default() -> Self {
        Self {
            choice: AppIconChoice::Default,
            auto_appearance_icon: true,
            persist_bundle_icon: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BundleSyncOutcome {
    /// Not applicable (non-macOS, not running from a `.app` bundle, or disabled).
    Skipped,
    /// Successfully updated or cleared the `.app` bundle icon via `NSWorkspace`.
    Updated,
    /// Failed to update the `.app` bundle icon (e.g. read-only volume or permissions).
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ApplyReport {
    pub(crate) bundle_sync: BundleSyncOutcome,
}

// MARK: - Persistence

fn support_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("WHISKY_GPUI_STATE") {
        return PathBuf::from(path).parent().map(Path::to_path_buf);
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    #[cfg(target_os = "macos")]
    let directory = home
        .join("Library")
        .join("Application Support")
        .join("Maltoria");
    #[cfg(not(target_os = "macos"))]
    let directory = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
        .join("maltoria");
    Some(directory)
}

fn state_file_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("WHISKY_GPUI_APP_ICON_STATE") {
        return Some(PathBuf::from(path));
    }
    if cfg!(test) {
        return None;
    }
    Some(support_dir()?.join("gpui-app-icon.json"))
}

fn custom_icon_storage_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("WHISKY_GPUI_APP_ICON_STATE") {
        return Some(PathBuf::from(path).with_file_name("custom-app-icon.png"));
    }
    if cfg!(test) {
        return None;
    }
    Some(support_dir()?.join("custom-app-icon.png"))
}

pub(crate) fn load_state() -> AppIconState {
    let Some(path) = state_file_path() else {
        return AppIconState::default();
    };
    load_state_from(&path)
}

fn load_state_from(path: &Path) -> AppIconState {
    let Ok(data) = std::fs::read(path) else {
        return AppIconState::default();
    };
    let mut state = serde_json::from_slice::<AppIconState>(&data).unwrap_or_default();
    state.choice = state.choice.normalized();
    // If a stored custom icon file was deleted externally, fall back cleanly.
    if let AppIconChoice::Custom { path: ref icon_path } = state.choice {
        if !Path::new(icon_path).is_file() {
            state.choice = AppIconChoice::Default;
        }
    }
    state
}

pub(crate) fn save_state(state: &AppIconState) {
    let Some(path) = state_file_path() else {
        return;
    };
    save_state_to(&path, state);
}

fn save_state_to(path: &Path, state: &AppIconState) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(data) = serde_json::to_vec(state) {
        let _ = std::fs::write(path, data);
    }
}

// MARK: - Image decoding & custom import

fn rgba_to_render_image(mut rgba: RgbaImage) -> Arc<RenderImage> {
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]))
}

fn decode_render_image(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let rgba = image::load_from_memory(bytes).ok()?.to_rgba8();
    Some(rgba_to_render_image(rgba))
}

/// Normalize an arbitrary RGBA image into a square PNG (max 512×512) without
/// clipping any non-square transparent artwork.
fn normalize_custom_rgba(src: RgbaImage) -> RgbaImage {
    let (w, h) = src.dimensions();
    let max_side = w.max(h);
    let target = max_side.clamp(128, 512);
    let scaled = if w == target && h == target {
        return src;
    } else if w == h {
        return image::imageops::resize(&src, target, target, image::imageops::FilterType::Lanczos3);
    } else {
        let scale = f64::from(target) / f64::from(max_side);
        let new_w = ((f64::from(w) * scale).round() as u32).clamp(1, target);
        let new_h = ((f64::from(h) * scale).round() as u32).clamp(1, target);
        image::imageops::resize(&src, new_w, new_h, image::imageops::FilterType::Lanczos3)
    };
    let mut canvas = RgbaImage::new(target, target);
    let offset_x = i64::from((target - scaled.width()) / 2);
    let offset_y = i64::from((target - scaled.height()) / 2);
    image::imageops::overlay(&mut canvas, &scaled, offset_x, offset_y);
    canvas
}

fn decode_source_image(source: &Path) -> Result<RgbaImage, String> {
    if let Ok(img) = image::open(source) {
        return Ok(img.to_rgba8());
    }
    #[cfg(target_os = "macos")]
    {
        // Support `.icns`, `.heic`, and other ImageIO formats via macOS `sips`.
        let temp_png = std::env::temp_dir().join(format!(
            "maltoria-icon-import-{}.png",
            uuid::Uuid::new_v4()
        ));
        let status = std::process::Command::new("/usr/bin/sips")
            .arg("-s")
            .arg("format")
            .arg("png")
            .arg("-Z")
            .arg("512")
            .arg(source)
            .arg("--out")
            .arg(&temp_png)
            .output();
        let decoded = match status {
            Ok(out) if out.status.success() => image::open(&temp_png)
                .map(|img| img.to_rgba8())
                .map_err(|err| err.to_string()),
            Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
            Err(err) => Err(err.to_string()),
        };
        let _ = std::fs::remove_file(&temp_png);
        return decoded;
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(format!("unsupported image format: {}", source.display()))
    }
}

/// Import a user-selected image file into Maltoria's support directory as a
/// normalized square PNG and return its stored path.
pub(crate) fn import_custom_icon(source: &Path) -> Result<PathBuf, String> {
    let dest = custom_icon_storage_path()
        .ok_or_else(|| "cannot resolve app support directory".to_owned())?;
    import_custom_icon_to(source, &dest)?;
    Ok(dest)
}

fn import_custom_icon_to(source: &Path, dest: &Path) -> Result<(), String> {
    let rgba = decode_source_image(source)?;
    let normalized = normalize_custom_rgba(rgba);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    normalized
        .save_with_format(dest, ImageFormat::Png)
        .map_err(|err| err.to_string())
}

// MARK: - Live RenderImage cache for in-app brand mark & Settings previews

struct IconCache {
    choice: AppIconChoice,
    auto_appearance_icon: bool,
    last_dark: Option<bool>,
    current: Option<Arc<RenderImage>>,
    default_light: Option<Arc<RenderImage>>,
    presets: HashMap<PresetIcon, Option<Arc<RenderImage>>>,
    custom: Option<(String, Option<Arc<RenderImage>>)>,
}

fn cache() -> &'static RwLock<IconCache> {
    static CACHE: OnceLock<RwLock<IconCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let dark = crate::theme::is_dark();
        let default_light = decode_render_image(DEFAULT_LIGHT_ICON_PNG);
        let default_dark = decode_render_image(DEFAULT_DARK_ICON_PNG);
        let classic = decode_render_image(CLASSIC_ICON_PNG);
        let mut presets = HashMap::new();
        presets.insert(PresetIcon::Dark, default_dark.clone());
        presets.insert(PresetIcon::Classic, classic);
        let current = if dark {
            default_dark
        } else {
            default_light.clone()
        };
        RwLock::new(IconCache {
            choice: AppIconChoice::Default,
            auto_appearance_icon: true,
            last_dark: Some(dark),
            current,
            default_light,
            presets,
            custom: None,
        })
    })
}

/// Current active Maltoria brand emblem for in-app chrome (`brand_mark`,
/// About dialog, Settings preview).
pub(crate) fn current_brand_mark() -> Option<Arc<RenderImage>> {
    cache().read().ok()?.current.clone()
}

fn default_light_image() -> Option<Arc<RenderImage>> {
    cache().read().ok()?.default_light.clone()
}

/// Cached `RenderImage` preview for a built-in preset.
pub(crate) fn preset_preview(preset: PresetIcon) -> Option<Arc<RenderImage>> {
    if preset == PresetIcon::Default {
        let auto = cache()
            .read()
            .map(|guard| guard.auto_appearance_icon)
            .unwrap_or(true);
        return if auto && crate::theme::is_dark() {
            preset_preview(PresetIcon::Dark)
        } else {
            default_light_image()
        };
    }
    if let Ok(guard) = cache().read() {
        if let Some(cached) = guard.presets.get(&preset) {
            return cached.clone();
        }
    }
    let decoded = decode_render_image(preset.png_bytes());
    if let Ok(mut guard) = cache().write() {
        guard.presets.insert(preset, decoded.clone());
    }
    decoded
}

/// Cached `RenderImage` preview for a custom icon file path.
pub(crate) fn custom_preview(path: &str) -> Option<Arc<RenderImage>> {
    if let Ok(guard) = cache().read() {
        if let Some((ref cached_path, ref img)) = guard.custom {
            if cached_path == path {
                return img.clone();
            }
        }
    }
    let bytes = std::fs::read(path).ok()?;
    let decoded = decode_render_image(&bytes);
    if let Ok(mut guard) = cache().write() {
        guard.custom = Some((path.to_owned(), decoded.clone()));
    }
    decoded
}

fn default_png_for_appearance(auto_appearance_icon: bool, dark: bool) -> &'static [u8] {
    if auto_appearance_icon && dark {
        DEFAULT_DARK_ICON_PNG
    } else {
        DEFAULT_LIGHT_ICON_PNG
    }
}

fn refresh_brand_mark_cache(choice: &AppIconChoice, auto_appearance_icon: bool) {
    let dark = crate::theme::is_dark();
    let image = match choice {
        AppIconChoice::Default => {
            if auto_appearance_icon && dark {
                preset_preview(PresetIcon::Dark)
            } else {
                default_light_image()
            }
        }
        AppIconChoice::Preset { id } => preset_preview(*id),
        AppIconChoice::Custom { path } => {
            // Invalidate cached custom preview since the file on disk may have changed.
            if let Ok(mut guard) = cache().write() {
                guard.custom = None;
            }
            custom_preview(path).or_else(default_light_image)
        }
    };
    if let Ok(mut guard) = cache().write() {
        guard.choice = choice.clone().normalized();
        guard.auto_appearance_icon = auto_appearance_icon;
        guard.last_dark = Some(dark);
        guard.current = image;
    }
}

/// Automatically switch the in-app brand mark (and macOS runtime Dock icon)
/// between the Light and Dark logos whenever the app's resolved appearance
/// changes while using the Default icon with auto-switching enabled.
pub(crate) fn sync_appearance(dark: bool) {
    let should_update = if let Ok(guard) = cache().read() {
        guard.choice.is_default() && guard.auto_appearance_icon && guard.last_dark != Some(dark)
    } else {
        false
    };
    if !should_update {
        return;
    }
    let image = if dark {
        preset_preview(PresetIcon::Dark)
    } else {
        default_light_image()
    };
    if let Ok(mut guard) = cache().write() {
        if !guard.choice.is_default() || !guard.auto_appearance_icon {
            return;
        }
        guard.last_dark = Some(dark);
        guard.current = image;
    }
    #[cfg(target_os = "macos")]
    if !cfg!(test) {
        let bundle_path = current_app_bundle_path();
        if bundle_path.is_some() && !dark {
            macos::set_runtime_dock_icon(None);
        } else {
            let prepared = prepare_macos_dock_png(default_png_for_appearance(true, dark));
            macos::set_runtime_dock_icon(Some(&prepared));
        }
    }
}

fn icon_png_bytes(choice: &AppIconChoice, auto_appearance_icon: bool) -> Option<Vec<u8>> {
    match choice {
        AppIconChoice::Default => {
            Some(default_png_for_appearance(auto_appearance_icon, crate::theme::is_dark()).to_vec())
        }
        AppIconChoice::Preset { id } => Some(id.png_bytes().to_vec()),
        AppIconChoice::Custom { path } => std::fs::read(path).ok(),
    }
}

// MARK: - Applying icon (in-app + macOS Dock + optional macOS .app bundle)

/// Initialize the active icon on app startup from persisted state.
pub(crate) fn init_on_startup() -> AppIconState {
    let state = load_state();
    refresh_brand_mark_cache(&state.choice, state.auto_appearance_icon);
    // On startup, apply the runtime Dock icon for non-default choices, when
    // Default resolves to Dark mode with auto-switching enabled, or for bare
    // dev binaries that have no `.app` bundle `AppIcon.icns`.
    #[cfg(target_os = "macos")]
    if (!state.choice.is_default()
        || (state.auto_appearance_icon && crate::theme::is_dark())
        || current_app_bundle_path().is_none())
        && !cfg!(test)
    {
        if let Some(png) = icon_png_bytes(&state.choice, state.auto_appearance_icon) {
            let prepared = prepare_macos_dock_png(&png);
            macos::set_runtime_dock_icon(Some(&prepared));
        }
    }
    state
}

/// Apply a new icon state: persist to disk, refresh in-app brand mark, update
/// the macOS runtime Dock icon, and (when enabled) update the `.app` bundle
/// icon via `NSWorkspace.setIcon`.
pub(crate) fn apply_state(state: &AppIconState) -> ApplyReport {
    let normalized = AppIconState {
        choice: state.choice.clone().normalized(),
        auto_appearance_icon: state.auto_appearance_icon,
        persist_bundle_icon: state.persist_bundle_icon,
    };
    save_state(&normalized);
    refresh_brand_mark_cache(&normalized.choice, normalized.auto_appearance_icon);

    #[cfg(target_os = "macos")]
    {
        if cfg!(test) {
            return ApplyReport {
                bundle_sync: BundleSyncOutcome::Skipped,
            };
        }
        let bundle_path = current_app_bundle_path();
        if normalized.choice.is_default() {
            let bundle_sync = match bundle_path.as_deref() {
                Some(path) if normalized.persist_bundle_icon => {
                    if macos::set_bundle_icon(path, None) {
                        BundleSyncOutcome::Updated
                    } else {
                        BundleSyncOutcome::Failed
                    }
                }
                _ => BundleSyncOutcome::Skipped,
            };
            // Inside a `.app` bundle in Light mode (or when auto-switch is off),
            // `nil` restores `AppIcon.icns`; in Dark mode with auto-switch on
            // (or bare dev binaries), apply the theme-matched icon.
            let use_dark = normalized.auto_appearance_icon && crate::theme::is_dark();
            if bundle_path.is_some() && !use_dark {
                macos::set_runtime_dock_icon(None);
            } else {
                let prepared = prepare_macos_dock_png(default_png_for_appearance(
                    normalized.auto_appearance_icon,
                    crate::theme::is_dark(),
                ));
                macos::set_runtime_dock_icon(Some(&prepared));
            }
            ApplyReport { bundle_sync }
        } else {
            let Some(png) = icon_png_bytes(&normalized.choice, normalized.auto_appearance_icon)
            else {
                return ApplyReport {
                    bundle_sync: BundleSyncOutcome::Skipped,
                };
            };
            let prepared = prepare_macos_dock_png(&png);
            macos::set_runtime_dock_icon(Some(&prepared));
            let bundle_sync = match bundle_path.as_deref() {
                Some(path) if normalized.persist_bundle_icon => {
                    if macos::set_bundle_icon(path, Some(&prepared)) {
                        BundleSyncOutcome::Updated
                    } else {
                        BundleSyncOutcome::Failed
                    }
                }
                _ => BundleSyncOutcome::Skipped,
            };
            ApplyReport { bundle_sync }
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        ApplyReport {
            bundle_sync: BundleSyncOutcome::Skipped,
        }
    }
}

/// Whether the process is running inside a macOS `.app` bundle.
#[cfg(target_os = "macos")]
pub(crate) fn running_in_app_bundle() -> bool {
    current_app_bundle_path().is_some()
}

/// Remove any custom Finder/bundle icon on the enclosing `.app` bundle.
#[cfg(target_os = "macos")]
pub(crate) fn clear_bundle_icon() -> BundleSyncOutcome {
    if cfg!(test) {
        return BundleSyncOutcome::Skipped;
    }
    match current_app_bundle_path().as_deref() {
        Some(path) => {
            if macos::set_bundle_icon(path, None) {
                BundleSyncOutcome::Updated
            } else {
                BundleSyncOutcome::Failed
            }
        }
        None => BundleSyncOutcome::Skipped,
    }
}

#[cfg(not(target_os = "macos"))]
#[allow(dead_code)]
pub(crate) fn running_in_app_bundle() -> bool {
    false
}

#[cfg(any(target_os = "macos", test))]
fn app_bundle_from_exe(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .find(|ancestor| {
            ancestor
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        })
        .map(Path::to_path_buf)
}

#[cfg(target_os = "macos")]
fn current_app_bundle_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    app_bundle_from_exe(&exe)
}

/// Prepare a PNG for macOS Dock / Finder icon display.
///
/// Full-bleed opaque square icons (like our built-in presets or regular photos)
/// receive a native macOS rounded-square (squircle) mask with standard ~9.5%
/// outer margin so they match neighboring Dock icons in size and silhouette.
/// Images that already have transparent corners (e.g. pre-masked `.icns`/PNG
/// icons) are kept untouched.
#[cfg(any(target_os = "macos", test))]
fn prepare_macos_dock_png(png_bytes: &[u8]) -> Vec<u8> {
    let Ok(decoded) = image::load_from_memory(png_bytes) else {
        return png_bytes.to_vec();
    };
    let rgba = decoded.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w < 16 || h < 16 {
        return png_bytes.to_vec();
    }
    let corners_opaque = [
        rgba.get_pixel(0, 0).0[3],
        rgba.get_pixel(w - 1, 0).0[3],
        rgba.get_pixel(0, h - 1).0[3],
        rgba.get_pixel(w - 1, h - 1).0[3],
    ]
    .into_iter()
    .all(|a| a > 240);

    if !corners_opaque {
        return png_bytes.to_vec();
    }

    // Standard macOS Big Sur+ app icon geometry: 824/1024 (~80.5%) inner body
    // centered in canvas with Apple HIG 185.4/824 (22.5%) rounded-rect corners.
    let size = w.max(h).clamp(256, 512);
    let inner = ((f32::from(size as u16) * (824.0 / 1024.0)).round() as u32).max(16);
    let margin = (size - inner) / 2;
    let resized = image::imageops::resize(&rgba, inner, inner, image::imageops::FilterType::Lanczos3);

    let mut out = RgbaImage::new(size, size);
    let half = inner as f32 / 2.0;
    let radius = inner as f32 * (185.4 / 824.0);
    let box_half = half - radius;
    for y in 0..inner {
        let qy = ((y as f32 + 0.5) - half).abs() - box_half;
        for x in 0..inner {
            let qx = ((x as f32 + 0.5) - half).abs() - box_half;
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            let inside = qx.max(qy).min(0.0);
            let sdf = outside + inside - radius;
            // Smooth 1.5px anti-aliased edge
            let coverage = (0.5 - sdf / 1.5).clamp(0.0, 1.0);
            if coverage > 0.0 {
                let mut px = *resized.get_pixel(x, y);
                px.0[3] = (f32::from(px.0[3]) * coverage).round() as u8;
                out.put_pixel(margin + x, margin + y, px);
            }
        }
    }

    let mut cursor = std::io::Cursor::new(Vec::new());
    if out.write_to(&mut cursor, ImageFormat::Png).is_ok() {
        cursor.into_inner()
    } else {
        png_bytes.to_vec()
    }
}

// MARK: - macOS AppKit FFI

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CString, c_char, c_void};
    use std::path::Path;

    #[link(name = "AppKit", kind = "framework")]
    #[link(name = "Foundation", kind = "framework")]
    #[link(name = "objc", kind = "dylib")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }

    struct AutoreleasePool(*mut c_void);

    impl AutoreleasePool {
        fn push() -> Self {
            Self(unsafe { objc_autoreleasePoolPush() })
        }
    }

    impl Drop for AutoreleasePool {
        fn drop(&mut self) {
            unsafe { objc_autoreleasePoolPop(self.0) };
        }
    }

    unsafe fn msg0(obj: *mut c_void, sel: *mut c_void) -> *mut c_void {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, sel) }
    }

    unsafe fn msg1_ptr(obj: *mut c_void, sel: *mut c_void, a1: *mut c_void) -> *mut c_void {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, sel, a1) }
    }

    unsafe fn msg1_void(obj: *mut c_void, sel: *mut c_void, a1: *mut c_void) {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, sel, a1) };
    }

    unsafe fn msg0_void(obj: *mut c_void, sel: *mut c_void) {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, sel) };
    }

    /// Create an owned (`+1` retained) `NSImage` from raw PNG bytes. Caller
    /// must release it with `release`.
    unsafe fn create_ns_image(png_bytes: &[u8]) -> *mut c_void {
        let ns_data_cls = unsafe { objc_getClass(c"NSData".as_ptr()) };
        let sel_data = unsafe { sel_registerName(c"dataWithBytes:length:".as_ptr()) };
        if ns_data_cls.is_null() || sel_data.is_null() {
            return std::ptr::null_mut();
        }
        let data_fn: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *const c_void,
            usize,
        ) -> *mut c_void = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        let ns_data = unsafe {
            data_fn(
                ns_data_cls,
                sel_data,
                png_bytes.as_ptr().cast::<c_void>(),
                png_bytes.len(),
            )
        };
        if ns_data.is_null() {
            return std::ptr::null_mut();
        }
        let ns_image_cls = unsafe { objc_getClass(c"NSImage".as_ptr()) };
        let sel_alloc = unsafe { sel_registerName(c"alloc".as_ptr()) };
        let sel_init = unsafe { sel_registerName(c"initWithData:".as_ptr()) };
        if ns_image_cls.is_null() || sel_alloc.is_null() || sel_init.is_null() {
            return std::ptr::null_mut();
        }
        let alloc = unsafe { msg0(ns_image_cls, sel_alloc) };
        if alloc.is_null() {
            return std::ptr::null_mut();
        }
        unsafe { msg1_ptr(alloc, sel_init, ns_data) }
    }

    pub(super) fn set_runtime_dock_icon(png_bytes: Option<&[u8]>) {
        let _pool = AutoreleasePool::push();
        unsafe {
            let ns_app_cls = objc_getClass(c"NSApplication".as_ptr());
            let sel_shared = sel_registerName(c"sharedApplication".as_ptr());
            let sel_set_icon = sel_registerName(c"setApplicationIconImage:".as_ptr());
            if ns_app_cls.is_null() || sel_shared.is_null() || sel_set_icon.is_null() {
                return;
            }
            let app = msg0(ns_app_cls, sel_shared);
            if app.is_null() {
                return;
            }
            match png_bytes {
                Some(bytes) => {
                    let image = create_ns_image(bytes);
                    if !image.is_null() {
                        msg1_void(app, sel_set_icon, image);
                        let sel_release = sel_registerName(c"release".as_ptr());
                        if !sel_release.is_null() {
                            msg0_void(image, sel_release);
                        }
                    }
                }
                None => {
                    msg1_void(app, sel_set_icon, std::ptr::null_mut());
                }
            }
        }
    }

    pub(super) fn set_bundle_icon(bundle_path: &Path, png_bytes: Option<&[u8]>) -> bool {
        let Ok(c_path) = CString::new(bundle_path.to_string_lossy().as_bytes()) else {
            return false;
        };
        let _pool = AutoreleasePool::push();
        unsafe {
            let ns_string_cls = objc_getClass(c"NSString".as_ptr());
            let sel_utf8 = sel_registerName(c"stringWithUTF8String:".as_ptr());
            let ns_workspace_cls = objc_getClass(c"NSWorkspace".as_ptr());
            let sel_shared = sel_registerName(c"sharedWorkspace".as_ptr());
            let sel_set_icon = sel_registerName(c"setIcon:forFile:options:".as_ptr());
            if ns_string_cls.is_null()
                || sel_utf8.is_null()
                || ns_workspace_cls.is_null()
                || sel_shared.is_null()
                || sel_set_icon.is_null()
            {
                return false;
            }
            let str_fn: unsafe extern "C" fn(
                *mut c_void,
                *mut c_void,
                *const c_char,
            ) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
            let ns_path = str_fn(ns_string_cls, sel_utf8, c_path.as_ptr());
            let workspace = msg0(ns_workspace_cls, sel_shared);
            if ns_path.is_null() || workspace.is_null() {
                return false;
            }
            let set_icon_fn: unsafe extern "C" fn(
                *mut c_void,
                *mut c_void,
                *mut c_void,
                *mut c_void,
                usize,
            ) -> i8 = std::mem::transmute(objc_msgSend as *const ());

            match png_bytes {
                Some(bytes) => {
                    let image = create_ns_image(bytes);
                    if image.is_null() {
                        return false;
                    }
                    let ok = set_icon_fn(workspace, sel_set_icon, image, ns_path, 0) != 0;
                    let sel_release = sel_registerName(c"release".as_ptr());
                    if !sel_release.is_null() {
                        msg0_void(image, sel_release);
                    }
                    ok
                }
                None => set_icon_fn(workspace, sel_set_icon, std::ptr::null_mut(), ns_path, 0) != 0,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_bundled_presets_decode_cleanly() {
        for preset in PresetIcon::ALL {
            let image = preset_preview(preset)
                .unwrap_or_else(|| panic!("preset {:?} must decode", preset));
            let size = image.size(0);
            assert_eq!(size.width.0, 256);
            assert_eq!(size.height.0, 256);
        }
    }

    #[test]
    fn state_round_trips_through_json() {
        let dir = std::env::temp_dir().join(format!("maltoria-app-icon-{}", uuid::Uuid::new_v4()));
        let path = dir.join("gpui-app-icon.json");
        let state = AppIconState {
            choice: AppIconChoice::Preset {
                id: PresetIcon::Classic,
            },
            auto_appearance_icon: false,
            persist_bundle_icon: false,
        };
        save_state_to(&path, &state);
        assert_eq!(load_state_from(&path), state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn auto_appearance_icon_defaults_to_true_for_legacy_json() {
        let dir = std::env::temp_dir().join(format!("maltoria-app-icon-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("gpui-app-icon.json");
        std::fs::write(
            &path,
            r#"{"choice":{"kind":"default"},"persist_bundle_icon":true}"#,
        )
        .unwrap();
        let loaded = load_state_from(&path);
        assert!(loaded.auto_appearance_icon);
        assert_eq!(loaded.choice, AppIconChoice::Default);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_custom_icon_falls_back_to_default() {
        let dir = std::env::temp_dir().join(format!("maltoria-app-icon-{}", uuid::Uuid::new_v4()));
        let path = dir.join("gpui-app-icon.json");
        let state = AppIconState {
            choice: AppIconChoice::Custom {
                path: dir.join("does-not-exist.png").to_string_lossy().into_owned(),
            },
            auto_appearance_icon: true,
            persist_bundle_icon: true,
        };
        save_state_to(&path, &state);
        assert_eq!(load_state_from(&path).choice, AppIconChoice::Default);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn default_png_respects_auto_appearance_toggle() {
        assert_eq!(
            default_png_for_appearance(true, false),
            DEFAULT_LIGHT_ICON_PNG
        );
        assert_eq!(default_png_for_appearance(true, true), DEFAULT_DARK_ICON_PNG);
        assert_eq!(
            default_png_for_appearance(false, true),
            DEFAULT_LIGHT_ICON_PNG
        );
    }

    #[test]
    fn custom_import_normalizes_non_square_image() {
        let dir = std::env::temp_dir().join(format!("maltoria-app-icon-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);
        let src = dir.join("wide.png");
        let dst = dir.join("custom-app-icon.png");
        let wide = RgbaImage::from_pixel(600, 300, image::Rgba([40, 120, 220, 255]));
        wide.save_with_format(&src, ImageFormat::Png).unwrap();
        import_custom_icon_to(&src, &dst).unwrap();
        let imported = image::open(&dst).unwrap().to_rgba8();
        assert_eq!(imported.dimensions(), (512, 512));
        // Top margin should be transparent; center should be opaque.
        assert_eq!(imported.get_pixel(256, 10).0[3], 0);
        assert_eq!(imported.get_pixel(256, 256).0[3], 255);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn app_bundle_ancestor_detection() {
        let exe = Path::new("/Applications/Maltoria.app/Contents/MacOS/Maltoria");
        assert_eq!(
            app_bundle_from_exe(exe),
            Some(PathBuf::from("/Applications/Maltoria.app"))
        );
        let dev = Path::new("/Users/dev/Maltoria/target/debug/whisky-gpui");
        assert_eq!(app_bundle_from_exe(dev), None);
    }

    #[test]
    fn macos_dock_mask_rounds_opaque_square_and_preserves_transparent() {
        let masked = prepare_macos_dock_png(DEFAULT_LIGHT_ICON_PNG);
        let img = image::load_from_memory(&masked).unwrap().to_rgba8();
        assert_eq!(img.get_pixel(0, 0).0[3], 0);
        assert_eq!(img.get_pixel(img.width() / 2, img.height() / 2).0[3], 255);
    }
}
