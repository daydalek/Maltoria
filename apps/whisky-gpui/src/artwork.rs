use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::{prelude::*, *};
use image::ImageDecoder;

const CACHE_BYTES: usize = 40 * 1024 * 1024;
const CACHE_ENTRIES: usize = 128;
/// Hard cap on how many recently-visible entries can be shielded from eviction at once.
/// 64 comfortably covers dense grids and Immersive mode (Hero + multi-row strips) without
/// evicting on-screen covers, while still bounding compositor-only scrolls where `frame` stays flat.
const MAX_PROTECTED_VISIBLE: usize = 64;
const MAX_DECODES: usize = 2;
const MAX_QUEUED: usize = 64;
const MAX_PREFETCH_QUEUED: usize = 24;
const MAX_SOURCE_BYTES: u64 = 128 * 1024 * 1024;
/// Finer buckets keep decoded bitmaps close to exact display pixels (30-45% less RAM/VRAM
/// than power-of-two jumps) with zero loss in Retina sharpness.
const EDGES: [u32; 13] = [
    128, 192, 256, 320, 384, 512, 640, 768, 896, 1024, 1280, 1536, 2048,
];
/// Blur levels the backdrop control can pick; level 0 is the sharp image.
pub(crate) const BLUR_LEVELS: u8 = 5;
/// Blur erases high-frequency detail, so variants decode at a small fixed
/// edge instead of the display edge — cheap to compute and ~25× less memory.
const BLUR_EDGE: u32 = 384;
/// `fast_blur` sigma per level at `BLUR_EDGE` resolution.
const BLUR_SIGMAS: [f32; BLUR_LEVELS as usize - 1] = [1.4, 2.8, 5.0, 8.0];
/// Dedicated ultra-soft ambient blur tier for the immersive detail backdrop so
/// faces and text are completely unrecognizable while keeping organic color fields.
pub(crate) const DETAIL_AMBIENT_BLUR: u8 = BLUR_LEVELS;
const DETAIL_BLUR_EDGE: u32 = 96;
const DETAIL_BLUR_SIGMA: f32 = 14.0;

/// The level a stored number selects, clamped to the supported range.
pub(crate) fn blur_level(value: f64) -> u8 {
    if value.is_finite() {
        value.round().clamp(0., f64::from(BLUR_LEVELS - 1)) as u8
    } else {
        0
    }
}

/// Sigma applied at decode resolution; level 0 draws the sharp image.
fn blur_sigma(level: u8) -> Option<f32> {
    if level == DETAIL_AMBIENT_BLUR {
        return Some(DETAIL_BLUR_SIGMA);
    }
    level
        .checked_sub(1)
        .and_then(|index| BLUR_SIGMAS.get(usize::from(index)))
        .copied()
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Key {
    original: PathBuf,
    upscale_variant: bool,
    resolved: PathBuf,
    edge: u32,
    blur: u8,
    length: u64,
    modified_ns: u128,
}

struct Entry {
    image: Option<Arc<RenderImage>>,
    finished: bool,
    bytes: usize,
    touched: u64,
    seen_frame: u64,
    /// Last frame this entry was requested as actively visible (never evicted while visible).
    visible_frame: u64,
    waiters: HashSet<EntityId>,
}

const FINGERPRINT_TTL: std::time::Duration = std::time::Duration::from_secs(2);
const MAX_FINGERPRINTS: usize = 512;
/// Protect entries painted in the current or immediately preceding painted frame
/// (`begin_frame` only advances after an actual prepaint, so 1 painted frame is exact
/// without retaining hundreds of scrolled-past covers across fast scrolling).
const ACTIVE_FRAME_GRACE: u64 = 1;

enum CacheHit {
    Ready(Option<Arc<RenderImage>>),
    Pending,
}

fn production_decode_concurrency() -> usize {
    // Keep decode worker count modest (2..=4) to avoid spawning excess smol threads and
    // per-thread malloc/ImageIO magazines on cold start; ImageIO decodes ~8ms/cover so
    // 3-4 workers still decode 350-500 covers/sec.
    std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 4))
        .unwrap_or(3)
}

pub(crate) struct ArtworkCache {
    entries: HashMap<Key, Entry>,
    /// Secondary index by `original` path (typically 1-2 variants per path) for zero-alloc O(1) hits & supersede.
    slot_index: HashMap<PathBuf, Vec<Key>>,
    slot_indexed_count: usize,
    fingerprints: HashMap<PathBuf, (std::time::Instant, (u64, u128))>,
    /// FIFO queue for visible on-screen covers & backdrops (always drained first).
    queue: VecDeque<Key>,
    /// Low-priority FIFO queue for scroll-margin lookahead prefetches.
    prefetch_queue: VecDeque<Key>,
    jobs: HashMap<Key, Task<()>>,
    pending_notify: HashSet<EntityId>,
    notify_scheduled: bool,
    bytes: usize,
    byte_budget: usize,
    max_decodes: usize,
    clock: u64,
    frame: u64,
    prepainted_since_begin: bool,
}

fn visible(bounds: Bounds<Pixels>, clip: Bounds<Pixels>) -> bool {
    let overlap = bounds.intersect(&clip);
    overlap.size.width > px(0.) && overlap.size.height > px(0.)
}

fn target_edge(width: f32, height: f32, scale: f32) -> u32 {
    let needed = (width.max(height) * scale).ceil();
    if !needed.is_finite() || needed <= 0. {
        return EDGES[0];
    }
    EDGES
        .iter()
        .copied()
        .find(|edge| *edge as f32 >= needed)
        .unwrap_or(2048)
}

fn fingerprint(path: &Path) -> (u64, u128) {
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

fn size_allowed(total_bytes: u64, width: u32, height: u32) -> bool {
    width != 0 && height != 0 && total_bytes <= MAX_SOURCE_BYTES
}

#[cfg(target_os = "macos")]
mod macos_decode {
    use std::ffi::c_void;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;
    use std::sync::Arc;

    use gpui_kit::RenderImage;

    type CFTypeRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFURLRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFBooleanRef = *const c_void;
    type CGImageSourceRef = *const c_void;
    type CGImageRef = *const c_void;
    type CGColorSpaceRef = *const c_void;
    type CGContextRef = *const c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    const K_CF_NUMBER_SINT32_TYPE: isize = 3;
    // kCGImageAlphaPremultipliedFirst (2) | kCGBitmapByteOrder32Little (2 << 12 = 0x2000) => BGRA8
    const BITMAP_INFO_BGRA8_PREMUL: u32 = 2 | (2 << 12);
    const K_CG_INTERPOLATION_HIGH: i32 = 4;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanTrue: CFBooleanRef;
        static kCFBooleanFalse: CFBooleanRef;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFRelease(cf: CFTypeRef);
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: CFAllocatorRef,
            buffer: *const u8,
            buf_len: isize,
            is_directory: u8,
        ) -> CFURLRef;
        fn CFNumberCreate(
            allocator: CFAllocatorRef,
            the_type: isize,
            value_ptr: *const c_void,
        ) -> CFNumberRef;
        fn CFNumberGetValue(
            number: CFNumberRef,
            the_type: isize,
            value_ptr: *mut c_void,
        ) -> u8;
        fn CFDictionaryGetValue(
            the_dict: CFDictionaryRef,
            key: *const c_void,
        ) -> *const c_void;
        fn CFDictionaryCreate(
            allocator: CFAllocatorRef,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
    }

    #[link(name = "ImageIO", kind = "framework")]
    unsafe extern "C" {
        static kCGImageSourceCreateThumbnailFromImageAlways: CFStringRef;
        static kCGImageSourceCreateThumbnailWithTransform: CFStringRef;
        static kCGImageSourceThumbnailMaxPixelSize: CFStringRef;
        static kCGImageSourceShouldCache: CFStringRef;
        static kCGImageSourceShouldCacheImmediately: CFStringRef;
        static kCGImagePropertyPixelWidth: CFStringRef;
        static kCGImagePropertyPixelHeight: CFStringRef;
        fn CGImageSourceCreateWithURL(
            url: CFURLRef,
            options: CFDictionaryRef,
        ) -> CGImageSourceRef;
        fn CGImageSourceGetCount(isrc: CGImageSourceRef) -> usize;
        fn CGImageSourceCopyPropertiesAtIndex(
            isrc: CGImageSourceRef,
            index: usize,
            options: CFDictionaryRef,
        ) -> CFDictionaryRef;
        fn CGImageSourceCreateThumbnailAtIndex(
            isrc: CGImageSourceRef,
            index: usize,
            options: CFDictionaryRef,
        ) -> CGImageRef;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        static kCGColorSpaceSRGB: CFStringRef;
        fn CGImageGetWidth(image: CGImageRef) -> usize;
        fn CGImageGetHeight(image: CGImageRef) -> usize;
        fn CGColorSpaceCreateWithName(name: CFStringRef) -> CGColorSpaceRef;
        fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: CGColorSpaceRef,
            bitmap_info: u32,
        ) -> CGContextRef;
        fn CGContextSetInterpolationQuality(c: CGContextRef, quality: i32);
        fn CGContextDrawImage(c: CGContextRef, rect: CGRect, image: CGImageRef);
    }

    #[link(name = "objc", kind = "dylib")]
    unsafe extern "C" {
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }

    struct AutoreleasePool(*mut c_void);
    impl AutoreleasePool {
        #[inline]
        fn new() -> Self {
            Self(unsafe { objc_autoreleasePoolPush() })
        }
    }
    impl Drop for AutoreleasePool {
        #[inline]
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { objc_autoreleasePoolPop(self.0) };
            }
        }
    }

    struct CfGuard(CFTypeRef);
    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    /// Hardware-accelerated direct-thumbnail decode via Apple ImageIO + CoreGraphics:
    /// decodes directly at `edge` (JPEG DCT downsampling, zero full-res intermediate buffer,
    /// high-quality resampling, native EXIF transform, direct BGRA8 output).
    pub(super) fn decode_imageio(path: &Path, edge: u32, blur: u8) -> Option<Arc<RenderImage>> {
        // Background smol threads have no NSAutoreleasePool; drain autoreleased ImageIO/CG
        // objects immediately on every decode so IOSurfaces/bitmaps never leak across scrolls.
        let _pool = AutoreleasePool::new();
        let meta = std::fs::metadata(path).ok()?;
        if meta.len() == 0 || meta.len() > super::MAX_SOURCE_BYTES {
            return None;
        }
        let path_bytes = path.as_os_str().as_bytes();
        if path_bytes.is_empty() {
            return None;
        }
        unsafe {
            let url = CfGuard(CFURLCreateFromFileSystemRepresentation(
                ptr::null(),
                path_bytes.as_ptr(),
                path_bytes.len() as isize,
                0,
            ));
            if url.0.is_null() {
                return None;
            }
            let src_keys = [kCGImageSourceShouldCache as *const c_void];
            let src_vals = [kCFBooleanFalse as *const c_void];
            let src_opts = CfGuard(CFDictionaryCreate(
                ptr::null(),
                src_keys.as_ptr(),
                src_vals.as_ptr(),
                1,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            ));
            let source = CfGuard(CGImageSourceCreateWithURL(url.0, src_opts.0));
            if source.0.is_null() || CGImageSourceGetCount(source.0) == 0 {
                return None;
            }
            // Reject decompression bombs before ImageIO allocates decode buffers.
            let props = CfGuard(CGImageSourceCopyPropertiesAtIndex(source.0, 0, ptr::null()));
            if !props.0.is_null() {
                let mut pw: i32 = 0;
                let mut ph: i32 = 0;
                let w_val = CFDictionaryGetValue(props.0, kCGImagePropertyPixelWidth.cast::<c_void>());
                let h_val = CFDictionaryGetValue(props.0, kCGImagePropertyPixelHeight.cast::<c_void>());
                if !w_val.is_null()
                    && !h_val.is_null()
                    && CFNumberGetValue(w_val, K_CF_NUMBER_SINT32_TYPE, (&mut pw as *mut i32).cast::<c_void>()) != 0
                    && CFNumberGetValue(h_val, K_CF_NUMBER_SINT32_TYPE, (&mut ph as *mut i32).cast::<c_void>()) != 0
                {
                    let total_rgba = (pw.max(0) as u64).saturating_mul(ph.max(0) as u64).saturating_mul(4);
                    if pw <= 0 || ph <= 0 || pw > 16_384 || ph > 16_384 || total_rgba > super::MAX_SOURCE_BYTES {
                        return None;
                    }
                }
            }
            let max_edge = edge.clamp(1, 16_384) as i32;
            let max_edge_num = CfGuard(CFNumberCreate(
                ptr::null(),
                K_CF_NUMBER_SINT32_TYPE,
                (&max_edge as *const i32).cast::<c_void>(),
            ));
            if max_edge_num.0.is_null() {
                return None;
            }
            let keys = [
                kCGImageSourceCreateThumbnailFromImageAlways as *const c_void,
                kCGImageSourceCreateThumbnailWithTransform as *const c_void,
                kCGImageSourceThumbnailMaxPixelSize as *const c_void,
                kCGImageSourceShouldCache as *const c_void,
                kCGImageSourceShouldCacheImmediately as *const c_void,
            ];
            let values = [
                kCFBooleanTrue as *const c_void,
                kCFBooleanTrue as *const c_void,
                max_edge_num.0,
                kCFBooleanFalse as *const c_void,
                kCFBooleanFalse as *const c_void,
            ];
            let thumb_opts = CfGuard(CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                keys.len() as isize,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            ));
            let cg_image = CfGuard(CGImageSourceCreateThumbnailAtIndex(source.0, 0, thumb_opts.0));
            if cg_image.0.is_null() {
                return None;
            }
            let w = CGImageGetWidth(cg_image.0);
            let h = CGImageGetHeight(cg_image.0);
            if w == 0 || h == 0 || w > 16_384 || h > 16_384 {
                return None;
            }
            let byte_len = w.checked_mul(h)?.checked_mul(4)?;
            let mut buf = vec![0u8; byte_len];
            let mut color_space = CfGuard(CGColorSpaceCreateWithName(kCGColorSpaceSRGB));
            if color_space.0.is_null() {
                color_space = CfGuard(CGColorSpaceCreateDeviceRGB());
            }
            if color_space.0.is_null() {
                return None;
            }
            let ctx = CfGuard(CGBitmapContextCreate(
                buf.as_mut_ptr().cast::<c_void>(),
                w,
                h,
                8,
                w * 4,
                color_space.0,
                BITMAP_INFO_BGRA8_PREMUL,
            ));
            if ctx.0.is_null() {
                return None;
            }
            CGContextSetInterpolationQuality(ctx.0, K_CG_INTERPOLATION_HIGH);
            CGContextDrawImage(
                ctx.0,
                CGRect {
                    origin: CGPoint { x: 0.0, y: 0.0 },
                    size: CGSize {
                        width: w as f64,
                        height: h as f64,
                    },
                },
                cg_image.0,
            );
            drop(ctx);
            drop(color_space);
            drop(cg_image);

            // Unpremultiply only translucent pixels (opaque covers skip all math).
            for px in buf.chunks_exact_mut(4) {
                let a = px[3];
                if a != 255 && a != 0 {
                    let a32 = u32::from(a);
                    let half = a32 / 2;
                    px[0] = ((u32::from(px[0]) * 255 + half) / a32).min(255) as u8;
                    px[1] = ((u32::from(px[1]) * 255 + half) / a32).min(255) as u8;
                    px[2] = ((u32::from(px[2]) * 255 + half) / a32).min(255) as u8;
                }
            }
            let mut bgra = image::RgbaImage::from_raw(w as u32, h as u32, buf)?;
            if let Some(sigma) = super::blur_sigma(blur) {
                bgra = image::imageops::fast_blur(&bgra, sigma);
            }
            Some(Arc::new(RenderImage::new(vec![image::Frame::new(bgra)])))
        }
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ImageFormatHint {
    Jpeg,
    Heic,
    Other,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum JpegDimProbe {
    Dimensions(u32, u32),
    NeedMore,
    Invalid,
}

#[cfg(any(target_os = "macos", test))]
fn is_heic_brand(brand: &[u8]) -> bool {
    matches!(
        brand,
        b"heic"
            | b"heix"
            | b"hevc"
            | b"hevx"
            | b"heim"
            | b"heis"
            | b"hevm"
            | b"hevs"
            | b"mif1"
            | b"msf1"
    )
}

#[cfg(any(target_os = "macos", test))]
fn is_heic_header(header: &[u8]) -> bool {
    if header.len() < 12 || &header[4..8] != b"ftyp" {
        return false;
    }
    let box_size = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    let box_end = if box_size == 0 {
        header.len()
    } else if box_size >= 12 {
        (box_size as usize).min(header.len())
    } else {
        return false;
    };
    if is_heic_brand(&header[8..12]) {
        return true;
    }
    if box_end >= 20 {
        for brand in header[16..box_end].chunks_exact(4) {
            if is_heic_brand(brand) {
                return true;
            }
        }
    }
    false
}

#[cfg(any(target_os = "macos", test))]
fn sniff_image_format(header: &[u8]) -> ImageFormatHint {
    if header.len() >= 3 && header[0] == 0xFF && header[1] == 0xD8 && header[2] == 0xFF {
        return ImageFormatHint::Jpeg;
    }
    if is_heic_header(header) {
        return ImageFormatHint::Heic;
    }
    ImageFormatHint::Other
}

/// Parses width and height from a JPEG header prefix without reading or decoding pixel data.
#[cfg(any(target_os = "macos", test))]
fn probe_jpeg_dimensions_prefix(buf: &[u8]) -> JpegDimProbe {
    if buf.len() < 2 || buf[0] != 0xFF || buf[1] != 0xD8 {
        return JpegDimProbe::Invalid;
    }
    let mut pos = 2usize;
    loop {
        if pos >= buf.len() {
            return JpegDimProbe::NeedMore;
        }
        if buf[pos] != 0xFF {
            return JpegDimProbe::Invalid;
        }
        while pos < buf.len() && buf[pos] == 0xFF {
            pos += 1;
        }
        if pos >= buf.len() {
            return JpegDimProbe::NeedMore;
        }
        let marker = buf[pos];
        pos += 1;
        match marker {
            0x00 => return JpegDimProbe::Invalid,
            0x01 | 0xD0..=0xD8 => continue,
            0xD9 | 0xDA => return JpegDimProbe::Invalid,
            // SOF0..SOF15 excluding DHT (0xC4), JPG (0xC8), and DAC (0xCC).
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                if pos + 7 > buf.len() {
                    return JpegDimProbe::NeedMore;
                }
                let seg_len = u16::from_be_bytes([buf[pos], buf[pos + 1]]) as usize;
                if seg_len < 7 {
                    return JpegDimProbe::Invalid;
                }
                let height = u16::from_be_bytes([buf[pos + 3], buf[pos + 4]]) as u32;
                let width = u16::from_be_bytes([buf[pos + 5], buf[pos + 6]]) as u32;
                if width == 0 || height == 0 {
                    return JpegDimProbe::Invalid;
                }
                return JpegDimProbe::Dimensions(width, height);
            }
            _ => {
                if pos + 2 > buf.len() {
                    return JpegDimProbe::NeedMore;
                }
                let seg_len = u16::from_be_bytes([buf[pos], buf[pos + 1]]) as usize;
                if seg_len < 2 {
                    return JpegDimProbe::Invalid;
                }
                let Some(next) = pos.checked_add(seg_len) else {
                    return JpegDimProbe::Invalid;
                };
                if next > buf.len() {
                    return JpegDimProbe::NeedMore;
                }
                pos = next;
            }
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn probe_jpeg_dimensions_fallback(path: &Path) -> Option<(u32, u32)> {
    image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

fn effective_decode_edge(edge: u32, blur: u8) -> u32 {
    if blur == DETAIL_AMBIENT_BLUR {
        edge.min(DETAIL_BLUR_EDGE)
    } else if blur_sigma(blur).is_some() {
        edge.min(BLUR_EDGE)
    } else {
        edge
    }
}

/// Format- and scale-gated dispatch policy for macOS ImageIO:
/// - JPEG: ImageIO DCT downsampling is 2.7x-4.0x faster when downscaling (`src_max_edge > effective_edge`),
///   while 1:1/upscaled JPEGs are faster in Rust `decode_software` (which also applies EXIF orientation).
/// - HEIC/HEIF: Rust `image` crate has no HEIC decoder, so macOS ImageIO handles all scales.
/// - PNG, WebP, GIF, BMP, etc.: Rust `decode_software` consistently outperforms ImageIO.
#[cfg(any(target_os = "macos", test))]
fn should_use_imageio(
    format: ImageFormatHint,
    src_dimensions: Option<(u32, u32)>,
    edge: u32,
    blur: u8,
) -> bool {
    let target = effective_decode_edge(edge, blur);
    match format {
        ImageFormatHint::Jpeg => src_dimensions.is_some_and(|(w, h)| w.max(h) > target),
        ImageFormatHint::Heic => true,
        ImageFormatHint::Other => false,
    }
}

fn decode_software_reader(
    reader: std::io::BufReader<std::fs::File>,
    edge: u32,
    blur: u8,
) -> Option<Arc<RenderImage>> {
    let mut reader = image::ImageReader::new(reader).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if !size_allowed(decoder.total_bytes(), width, height) {
        return None;
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded = image::DynamicImage::from_decoder(decoder).ok()?;
    decoded.apply_orientation(orientation);
    if decoded.width().max(decoded.height()) > edge {
        decoded = decoded.resize(edge, edge, image::imageops::FilterType::Triangle);
    }
    let mut rgba = decoded.into_rgba8();
    if let Some(sigma) = blur_sigma(blur) {
        rgba = image::imageops::fast_blur(&rgba, sigma);
    }
    for chunk in (&mut *rgba).chunks_exact_mut(4) {
        chunk.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

fn decode_software(path: &Path, edge: u32, blur: u8) -> Option<Arc<RenderImage>> {
    let file = std::fs::File::open(path).ok()?;
    let reader = std::io::BufReader::with_capacity(64 * 1024, file);
    decode_software_reader(reader, edge, blur)
}

fn decode(path: &Path, edge: u32, blur: u8) -> Option<Arc<RenderImage>> {
    let effective_edge = effective_decode_edge(edge, blur);
    #[cfg(target_os = "macos")]
    {
        use std::io::BufRead;
        let file = std::fs::File::open(path).ok()?;
        let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
        let header = reader.fill_buf().ok()?;
        let format = sniff_image_format(header);
        let dims = match format {
            ImageFormatHint::Jpeg => match probe_jpeg_dimensions_prefix(header) {
                JpegDimProbe::Dimensions(w, h) => Some((w, h)),
                JpegDimProbe::NeedMore => probe_jpeg_dimensions_fallback(path),
                JpegDimProbe::Invalid => None,
            },
            ImageFormatHint::Heic | ImageFormatHint::Other => None,
        };
        if should_use_imageio(format, dims, edge, blur) {
            drop(reader);
            if let Some(image) = macos_decode::decode_imageio(path, effective_edge, blur) {
                return Some(image);
            }
            return decode_software(path, effective_edge, blur);
        }
        return decode_software_reader(reader, effective_edge, blur);
    }
    #[cfg(not(target_os = "macos"))]
    decode_software(path, effective_edge, blur)
}

/// Decodes a small BGRA8 thumbnail for cover palette extraction, reusing the
/// platform-aware decode pipeline (ImageIO fast downscale on macOS, `image`
/// crate on Linux, EXIF orientation, and `MAX_SOURCE_BYTES` limits).
pub(crate) fn decode_thumbnail_bgra(path: &Path, edge: u32) -> Option<(u32, u32, Vec<u8>)> {
    let image = decode(path, edge, 0)?;
    let size = image.size(0);
    let width = u32::try_from(size.width.0).ok()?;
    let height = u32::try_from(size.height.0).ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    let expected = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    let bytes = image.as_bytes(0)?;
    if bytes.len() < expected {
        return None;
    }
    Some((width, height, bytes[..expected].to_vec()))
}

/// Probes EXIF-oriented natural dimensions without decoding full pixel buffers.
/// Returns `None` for formats not supported by the `image` crate (such as HEIC
/// on macOS), allowing callers to fall back to decoded thumbnail dimensions.
pub(crate) fn probe_image_dimensions(path: &Path) -> Option<(u32, u32)> {
    let file = std::fs::File::open(path).ok()?;
    let reader = std::io::BufReader::with_capacity(16 * 1024, file);
    let mut reader = image::ImageReader::new(reader).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if !size_allowed(decoder.total_bytes(), width, height) {
        return None;
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    match orientation {
        image::metadata::Orientation::Rotate90
        | image::metadata::Orientation::Rotate270
        | image::metadata::Orientation::Rotate90FlipH
        | image::metadata::Orientation::Rotate270FlipH => Some((height, width)),
        _ => Some((width, height)),
    }
}

fn render_image_bytes(image: &RenderImage) -> usize {
    let size = image.size(0);
    size.width.0.max(0) as usize * size.height.0.max(0) as usize * 4
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
fn release_decode_scratch() {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let Ok(mut last) = LAST.try_lock() else {
        return;
    };
    if last.is_some_and(|at| at.elapsed() < Duration::from_secs(2)) {
        return;
    }
    *last = Some(Instant::now());
    drop(last);
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        unsafe {
            malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        unsafe {
            let _ = malloc_trim(0);
        }
    }
}

fn eviction_keys_with_budget(
    entries: &HashMap<Key, Entry>,
    mut bytes: usize,
    budget: usize,
    current_frame: u64,
) -> Vec<Key> {
    let mut keys = Vec::new();
    if entries.len() <= CACHE_ENTRIES && bytes <= budget {
        return keys;
    }
    let visible_floor = current_frame.saturating_sub(ACTIVE_FRAME_GRACE);
    let recent_floor = current_frame.saturating_sub(1);
    // Protect at most the newest MAX_PROTECTED_VISIBLE actively-visible entries,
    // strictly prioritizing current-frame covers over previous-frame covers so
    // on-screen cards never enter an evict-decode flicker loop.
    let mut visible_ranks: Vec<(bool, u64)> = entries
        .values()
        .filter(|entry| entry.visible_frame > 0 && entry.visible_frame >= visible_floor)
        .map(|entry| (entry.visible_frame == current_frame, entry.touched))
        .collect();
    let protected_rank_floor = if visible_ranks.len() > MAX_PROTECTED_VISIBLE {
        visible_ranks.sort_unstable_by(|a, b| b.cmp(a));
        Some(visible_ranks[MAX_PROTECTED_VISIBLE - 1])
    } else {
        None
    };
    let mut sorted: Vec<_> = entries
        .iter()
        .filter(|(_, entry)| {
            let is_recent_visible =
                entry.visible_frame > 0 && entry.visible_frame >= visible_floor;
            if !is_recent_visible {
                return true;
            }
            match protected_rank_floor {
                None => false,
                Some(floor) => (entry.visible_frame == current_frame, entry.touched) < floor,
            }
        })
        .collect();
    // Evict stale off-screen entries first, then prefetches, then overflow previous-frame entries.
    sorted.sort_by_key(|(_, entry)| {
        (
            entry.visible_frame > 0 && entry.visible_frame >= visible_floor,
            entry.seen_frame >= recent_floor,
            entry.touched,
        )
    });
    let mut remaining = entries.len();
    for (key, entry) in sorted {
        if remaining <= CACHE_ENTRIES && bytes <= budget {
            break;
        }
        keys.push(key.clone());
        remaining -= 1;
        bytes = bytes.saturating_sub(entry.bytes);
    }
    keys
}

#[cfg(test)]
fn eviction_keys(entries: &HashMap<Key, Entry>, bytes: usize) -> Vec<Key> {
    eviction_keys_with_budget(entries, bytes, CACHE_BYTES, 0)
}

impl ArtworkCache {
    pub(crate) fn new(cx: &mut App) -> Entity<Self> {
        let cache = cx.new(|_| Self {
            entries: HashMap::new(),
            slot_index: HashMap::new(),
            slot_indexed_count: 0,
            fingerprints: HashMap::new(),
            queue: VecDeque::new(),
            prefetch_queue: VecDeque::new(),
            jobs: HashMap::new(),
            pending_notify: HashSet::new(),
            notify_scheduled: false,
            bytes: 0,
            byte_budget: CACHE_BYTES,
            max_decodes: production_decode_concurrency(),
            clock: 0,
            frame: 0,
            prepainted_since_begin: false,
        });
        cx.observe_release(&cache, |cache, cx| {
            for entry in cache.entries.values_mut() {
                if let Some(image) = entry.image.take() {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        cache
    }

    pub(crate) fn begin_frame(&mut self, _cx: &mut Context<Self>) {
        // Only advance the frame counter after at least one Artwork prepaint ran,
        // so bursty render() calls on startup never age out visible covers.
        if self.prepainted_since_begin {
            self.frame = self.frame.wrapping_add(1);
            self.prepainted_since_begin = false;
        }
    }

    fn cached_fingerprint(&mut self, path: &Path) -> (u64, u128) {
        let now = std::time::Instant::now();
        if let Some(&(at, fp)) = self.fingerprints.get(path)
            && now.saturating_duration_since(at) < FINGERPRINT_TTL
        {
            return fp;
        }
        let fp = fingerprint(path);
        if self.fingerprints.len() >= MAX_FINGERPRINTS {
            self.fingerprints.clear();
        }
        self.fingerprints.insert(path.to_path_buf(), (now, fp));
        fp
    }

    /// Returns natural dimensions of an already-decoded unblurred image for
    /// `original`, avoiding disk I/O when opening a cover from the library.
    pub(crate) fn cached_dimensions(&self, original: &Path) -> Option<(u32, u32)> {
        let keys = self.slot_index.get(original)?;
        for key in keys {
            if key.blur != 0 {
                continue;
            }
            if let Some(entry) = self.entries.get(key)
                && entry.finished
                && let Some(image) = entry.image.as_ref()
            {
                let size = image.size(0);
                let w = u32::try_from(size.width.0).ok()?;
                let h = u32::try_from(size.height.0).ok()?;
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
        }
        None
    }

    /// Fast O(1) zero-allocation cache hit check without eviction work.
    fn touch_hit(
        &mut self,
        original: &Path,
        upscale_variant: bool,
        resolved: &Path,
        edge: u32,
        blur: u8,
        length: u64,
        modified_ns: u128,
        view: Option<EntityId>,
    ) -> Option<CacheHit> {
        if self.slot_indexed_count != self.entries.len() {
            return None;
        }
        let keys = self.slot_index.get(original)?;
        let existing_key = keys.iter().find(|k| {
            k.upscale_variant == upscale_variant
                && k.edge == edge
                && k.blur == blur
                && k.resolved == resolved
                && k.length == length
                && k.modified_ns == modified_ns
        })?;
        let existing_key = existing_key.clone();
        let entry = self.entries.get_mut(&existing_key)?;
        self.clock = self.clock.wrapping_add(1);
        entry.touched = self.clock;
        entry.seen_frame = self.frame;
        let finished = entry.finished;
        let image = entry.image.clone();
        if let Some(view) = view {
            entry.visible_frame = self.frame;
            if !finished {
                entry.waiters.insert(view);
                // Promote a queued prefetch job into the visible queue once it enters the viewport.
                if !self.jobs.contains_key(&existing_key) {
                    if let Some(pos) = self.prefetch_queue.iter().position(|q| *q == existing_key) {
                        if self.queue.len() >= MAX_QUEUED {
                            self.prune_stale_visible_queue();
                        }
                        if self.queue.len() < MAX_QUEUED {
                            self.prefetch_queue.remove(pos);
                            self.queue.push_back(existing_key);
                        }
                    } else if !self.queue.contains(&existing_key) {
                        if self.queue.len() >= MAX_QUEUED {
                            self.prune_stale_visible_queue();
                        }
                        if self.queue.len() < MAX_QUEUED {
                            self.queue.push_back(existing_key);
                        }
                    }
                }
            }
        }
        if finished {
            Some(CacheHit::Ready(image))
        } else {
            Some(CacheHit::Pending)
        }
    }

    /// Returns the best already-decoded image for `(original, blur)` so derivative upgrades
    /// (e.g. original -> upscaled) or edge bucket transitions never flash black while decoding.
    fn fallback_image(
        &mut self,
        original: &Path,
        upscale_variant: bool,
        edge: u32,
        blur: u8,
    ) -> Option<Arc<RenderImage>> {
        let best_key = if self.slot_indexed_count == self.entries.len() {
            self.slot_index
                .get(original)?
                .iter()
                .filter(|k| k.blur == blur)
                .filter_map(|k| {
                    let entry = self.entries.get(k)?;
                    entry.image.as_ref()?;
                    let variant_rank = u8::from(k.upscale_variant != upscale_variant);
                    let edge_diff = k.edge.abs_diff(edge);
                    let smaller_penalty = u8::from(k.edge < edge);
                    Some(((variant_rank, edge_diff, smaller_penalty), k))
                })
                .min_by_key(|(rank, _)| *rank)
                .map(|(_, k)| k.clone())?
        } else {
            self.entries
                .iter()
                .filter(|(k, entry)| k.original == original && k.blur == blur && entry.image.is_some())
                .map(|(k, _)| {
                    let variant_rank = u8::from(k.upscale_variant != upscale_variant);
                    let edge_diff = k.edge.abs_diff(edge);
                    let smaller_penalty = u8::from(k.edge < edge);
                    ((variant_rank, edge_diff, smaller_penalty), k)
                })
                .min_by_key(|(rank, _)| *rank)
                .map(|(_, k)| k.clone())?
        };
        let entry = self.entries.get_mut(&best_key)?;
        self.clock = self.clock.wrapping_add(1);
        entry.touched = self.clock;
        entry.seen_frame = self.frame;
        entry.visible_frame = self.frame;
        entry.image.clone()
    }

    fn index_insert(&mut self, key: &Key) {
        let bucket = self.slot_index.entry(key.original.clone()).or_default();
        if !bucket.contains(key) {
            bucket.push(key.clone());
            self.slot_indexed_count += 1;
        }
    }

    fn index_remove(&mut self, key: &Key) {
        if let Some(bucket) = self.slot_index.get_mut(&key.original) {
            if let Some(pos) = bucket.iter().position(|k| k == key) {
                bucket.swap_remove(pos);
                self.slot_indexed_count = self.slot_indexed_count.saturating_sub(1);
            }
            if bucket.is_empty() {
                self.slot_index.remove(&key.original);
            }
        }
    }

    fn request(
        &mut self,
        original: &Path,
        upscale_variant: bool,
        resolved: PathBuf,
        edge: u32,
        blur: u8,
        view: EntityId,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        self.prepainted_since_begin = true;
        let (length, modified_ns) = self.cached_fingerprint(&resolved);
        if let Some(hit) = self.touch_hit(
            original,
            upscale_variant,
            &resolved,
            edge,
            blur,
            length,
            modified_ns,
            Some(view),
        ) {
            if (!self.queue.is_empty() || !self.prefetch_queue.is_empty()) && self.can_start_job() {
                self.start_jobs(cx);
            }
            return match hit {
                CacheHit::Ready(image) => image,
                CacheHit::Pending => self.fallback_image(original, upscale_variant, edge, blur),
            };
        }
        let key = Key {
            original: original.to_path_buf(),
            upscale_variant,
            resolved,
            edge,
            blur,
            length,
            modified_ns,
        };
        // Keep any existing decoded derivative/edge live until the new decode completes in finish().
        if !self.enqueue_with_priority(key.clone(), Some(view), true) {
            return self.fallback_image(original, upscale_variant, edge, blur);
        }
        self.start_jobs(cx);
        self.entries
            .get(&key)
            .and_then(|entry| entry.image.clone())
            .or_else(|| self.fallback_image(original, upscale_variant, edge, blur))
    }

    /// Refreshes any already-cached or in-flight variant for `(original, upscale_variant, edge, blur)`.
    /// Prevents an off-screen prefetch (which skips `resolver` and passes `original`) from
    /// decoding the un-upscaled file and superseding an upscaled derivative already displayed
    /// in another row (e.g. Immersive view where the same game appears in multiple rows).
    fn touch_any_variant(
        &mut self,
        original: &Path,
        upscale_variant: bool,
        edge: u32,
        blur: u8,
    ) -> bool {
        let existing_key = if self.slot_indexed_count == self.entries.len() {
            self.slot_index.get(original).and_then(|keys| {
                keys.iter()
                    .find(|k| {
                        k.upscale_variant == upscale_variant && k.edge == edge && k.blur == blur
                    })
                    .cloned()
            })
        } else {
            self.entries
                .keys()
                .find(|k| {
                    k.original == original
                        && k.upscale_variant == upscale_variant
                        && k.edge == edge
                        && k.blur == blur
                })
                .cloned()
        };
        let Some(existing_key) = existing_key else {
            return false;
        };
        if let Some(entry) = self.entries.get_mut(&existing_key) {
            self.clock = self.clock.wrapping_add(1);
            entry.touched = self.clock;
            entry.seen_frame = self.frame;
            return true;
        }
        false
    }

    fn has_ready_derivative(&self, key: &Key) -> bool {
        if self.slot_indexed_count == self.entries.len() {
            self.slot_index.get(&key.original).is_some_and(|keys| {
                keys.iter().any(|candidate| {
                    *candidate != *key
                        && candidate.upscale_variant == key.upscale_variant
                        && candidate.edge == key.edge
                        && candidate.blur == key.blur
                        && candidate.resolved != candidate.original
                        && self
                            .entries
                            .get(candidate)
                            .is_some_and(|entry| entry.finished && entry.image.is_some())
                })
            })
        } else {
            self.entries.iter().any(|(candidate, entry)| {
                *candidate != *key
                    && candidate.original == key.original
                    && candidate.upscale_variant == key.upscale_variant
                    && candidate.edge == key.edge
                    && candidate.blur == key.blur
                    && candidate.resolved != candidate.original
                    && entry.finished
                    && entry.image.is_some()
            })
        }
    }

    /// Background lookahead decode for cards in the scroll overscan margin:
    /// low priority (separate FIFO queue) and no UI waiter so completions never cause mid-scroll re-renders.
    fn prefetch(
        &mut self,
        original: &Path,
        upscale_variant: bool,
        resolved: PathBuf,
        edge: u32,
        blur: u8,
        front: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prepainted_since_begin = true;
        let (length, modified_ns) = self.cached_fingerprint(&resolved);
        // Always refresh already-cached entries in the prefetch margin first (O(1)),
        // so budget gating never lets nearby cached covers go stale and get evicted.
        if self
            .touch_hit(
                original,
                upscale_variant,
                &resolved,
                edge,
                blur,
                length,
                modified_ns,
                None,
            )
            .is_some()
        {
            return;
        }
        // If an upscaled derivative (or any other resolved variant) for the same slot is already
        // cached or decoding, keep it warm instead of prefetching the un-upscaled original.
        if self.touch_any_variant(original, upscale_variant, edge, blur) {
            return;
        }
        // Allow prefetching while scrolling whenever stale off-screen entries can be evicted,
        // but stop once entries touched in the current frame already fill the budget.
        if self.bytes >= self.byte_budget && self.current_frame_working_set_bytes() >= self.byte_budget {
            return;
        }
        if self.prefetch_queue.len() >= MAX_PREFETCH_QUEUED {
            self.prune_stale_prefetches();
            if self.prefetch_queue.len() >= MAX_PREFETCH_QUEUED {
                if !front {
                    return;
                }
                // Scrolling up: drop the farthest queued prefetch so closer rows above are never starved.
                if let Some(dropped) = self.prefetch_queue.pop_back() {
                    if let Some(entry) = self.entries.get(&dropped)
                        && !entry.finished
                        && !self.jobs.contains_key(&dropped)
                        && entry.waiters.is_empty()
                    {
                        self.index_remove(&dropped);
                        self.entries.remove(&dropped);
                    }
                }
            }
        }
        let key = Key {
            original: original.to_path_buf(),
            upscale_variant,
            resolved,
            edge,
            blur,
            length,
            modified_ns,
        };
        if self.enqueue_prefetch(key, front) {
            self.start_jobs(cx);
        }
    }

    fn current_frame_working_set_bytes(&self) -> usize {
        self.entries
            .values()
            .filter(|e| e.seen_frame == self.frame)
            .map(|e| e.bytes)
            .sum()
    }

    fn prune_stale_prefetches(&mut self) {
        let recent_floor = self.frame.saturating_sub(1);
        let mut stale = Vec::new();
        self.prefetch_queue.retain(|key| {
            let keep = self
                .entries
                .get(key)
                .is_some_and(|e| !e.finished && e.seen_frame >= recent_floor);
            if !keep {
                stale.push(key.clone());
            }
            keep
        });
        for key in stale {
            if let Some(entry) = self.entries.get(&key)
                && !entry.finished
                && !self.jobs.contains_key(&key)
                && entry.waiters.is_empty()
            {
                self.index_remove(&key);
                self.entries.remove(&key);
            }
        }
    }

    fn enqueue_prefetch(&mut self, key: Key, front: bool) -> bool {
        if !self.enqueue_with_priority(key.clone(), None, false) {
            return false;
        }
        if front
            && let Some(pos) = self.prefetch_queue.iter().position(|q| *q == key)
            && pos > 0
        {
            self.prefetch_queue.remove(pos);
            self.prefetch_queue.push_front(key);
        }
        true
    }

    #[cfg(test)]
    fn enqueue(&mut self, key: Key, view: EntityId) -> bool {
        self.enqueue_with_priority(key, Some(view), true)
    }

    fn enqueue_with_priority(&mut self, key: Key, view: Option<EntityId>, high_priority: bool) -> bool {
        self.clock = self.clock.wrapping_add(1);
        let touched = self.clock;
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.touched = touched;
            entry.seen_frame = self.frame;
            if high_priority {
                entry.visible_frame = self.frame;
            }
            if !entry.finished {
                if let Some(view) = view {
                    entry.waiters.insert(view);
                }
                // Promote a queued prefetch job into the visible queue once it enters the viewport.
                if high_priority && !self.jobs.contains_key(&key) {
                    if let Some(pos) = self.prefetch_queue.iter().position(|q| *q == key) {
                        if self.queue.len() >= MAX_QUEUED {
                            self.prune_stale_visible_queue();
                        }
                        if self.queue.len() < MAX_QUEUED {
                            self.prefetch_queue.remove(pos);
                            self.queue.push_back(key);
                        }
                    } else if !self.queue.contains(&key) {
                        if self.queue.len() >= MAX_QUEUED {
                            self.prune_stale_visible_queue();
                        }
                        if self.queue.len() < MAX_QUEUED {
                            self.queue.push_back(key);
                        }
                    }
                }
            }
            return true;
        }
        if high_priority {
            if self.queue.len() >= MAX_QUEUED {
                return false;
            }
        } else if self.prefetch_queue.len() >= MAX_PREFETCH_QUEUED {
            return false;
        }
        let mut waiters = HashSet::new();
        if let Some(view) = view {
            waiters.insert(view);
        }
        self.index_insert(&key);
        self.entries.insert(
            key.clone(),
            Entry {
                image: None,
                finished: false,
                bytes: 0,
                touched,
                seen_frame: self.frame,
                visible_frame: if high_priority { self.frame } else { 0 },
                waiters,
            },
        );
        if high_priority {
            self.queue.push_back(key);
        } else {
            self.prefetch_queue.push_back(key);
        }
        true
    }

    fn can_start_job(&self) -> bool {
        self.jobs.len() < self.max_decodes
    }

    fn supersede(&mut self, key: &Key) -> Vec<Arc<RenderImage>> {
        if self.slot_indexed_count == self.entries.len() {
            let stale: Vec<Key> = self
                .slot_index
                .get(&key.original)
                .map(|bucket| {
                    bucket
                        .iter()
                        .filter(|candidate| {
                            **candidate != *key
                                && candidate.upscale_variant == key.upscale_variant
                                && candidate.edge == key.edge
                                && candidate.blur == key.blur
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if stale.is_empty() {
                return Vec::new();
            }
            return self.remove_entries(stale);
        }
        let stale: Vec<Key> = self
            .entries
            .keys()
            .filter(|candidate| {
                **candidate != *key
                    && candidate.original == key.original
                    && candidate.upscale_variant == key.upscale_variant
                    && candidate.edge == key.edge
                    && candidate.blur == key.blur
            })
            .cloned()
            .collect();
        self.remove_entries(stale)
    }

    fn remove_entries(&mut self, keys: Vec<Key>) -> Vec<Arc<RenderImage>> {
        let mut released = Vec::new();
        for key in keys {
            self.queue.retain(|queued| *queued != key);
            self.prefetch_queue.retain(|queued| *queued != key);
            if let Some(entry) = self.entries.remove(&key) {
                self.index_remove(&key);
                self.bytes = self.bytes.saturating_sub(entry.bytes);
                if let Some(image) = entry.image {
                    released.push(image);
                }
            }
        }
        released
    }

    fn evict_to_budget(&mut self) -> Vec<Arc<RenderImage>> {
        if self.entries.len() <= CACHE_ENTRIES && self.bytes <= self.byte_budget {
            return Vec::new();
        }
        let keys = eviction_keys_with_budget(&self.entries, self.bytes, self.byte_budget, self.frame);
        self.remove_entries(keys)
    }

    fn prune_stale_visible_queue(&mut self) {
        let visible_floor = self.frame.saturating_sub(1);
        let mut stale = Vec::new();
        self.queue.retain(|key| {
            let keep = self
                .entries
                .get(key)
                .is_some_and(|e| !e.finished && e.seen_frame >= visible_floor);
            if !keep {
                stale.push(key.clone());
            }
            keep
        });
        for key in stale {
            if let Some(entry) = self.entries.get(&key)
                && !entry.finished
                && !self.jobs.contains_key(&key)
            {
                self.index_remove(&key);
                self.entries.remove(&key);
            }
        }
    }

    fn next_job(&mut self) -> Option<Key> {
        // Always drain current-frame visible covers (top-to-bottom) before older frames or prefetches,
        // and immediately discard scrolled-past jobs older than frame - 1 so fast scrolling never
        // builds up a backlog of stale decodes ahead of what is currently on screen.
        let visible_job_floor = self.frame.saturating_sub(1);
        if let Some(pos) = self.queue.iter().position(|key| {
            self.entries
                .get(key)
                .is_some_and(|e| !e.finished && e.seen_frame == self.frame)
        }) {
            return self.queue.remove(pos);
        }
        while let Some(key) = self.queue.pop_front() {
            match self.entries.get(&key) {
                Some(entry) if !entry.finished && entry.seen_frame >= visible_job_floor => {
                    return Some(key);
                }
                Some(entry) => {
                    self.bytes = self.bytes.saturating_sub(entry.bytes);
                    self.index_remove(&key);
                    self.entries.remove(&key);
                }
                None => {}
            }
        }
        while let Some(key) = self.prefetch_queue.pop_front() {
            match self.entries.get(&key) {
                Some(entry)
                    if !entry.finished && entry.seen_frame >= self.frame.saturating_sub(1) =>
                {
                    return Some(key);
                }
                Some(entry) => {
                    self.bytes = self.bytes.saturating_sub(entry.bytes);
                    self.index_remove(&key);
                    self.entries.remove(&key);
                }
                None => {}
            }
        }
        None
    }

    fn start_jobs(&mut self, cx: &mut Context<Self>) {
        while self.can_start_job() {
            let Some(key) = self.next_job() else {
                break;
            };
            if self.jobs.contains_key(&key) {
                continue;
            }
            let job_key = key.clone();
            let resolved = key.resolved.clone();
            let edge = key.edge;
            let blur = key.blur;
            let task = cx.spawn(async move |this, cx| {
                let decoded = cx
                    .background_spawn(async move { decode(&resolved, edge, blur) })
                    .await;
                let _ = this.update(cx, |cache, cx| cache.complete(&job_key, decoded, cx));
            });
            self.jobs.insert(key, task);
        }
    }

    fn finish(
        &mut self,
        key: &Key,
        decoded: Option<Arc<RenderImage>>,
    ) -> (Vec<EntityId>, Vec<Arc<RenderImage>>) {
        self.jobs.remove(key);
        self.queue.retain(|queued| *queued != *key);
        self.prefetch_queue.retain(|queued| *queued != *key);
        let mut waiters = Vec::new();
        let mut released = Vec::new();
        let mut replaced_ready = false;
        // Never let a late-finishing off-screen un-upscaled prefetch supersede a ready
        // upscaled derivative already displayed for the same cover.
        let stale_unupscaled_prefetch = key.upscale_variant
            && key.resolved == key.original
            && self
                .entries
                .get(key)
                .is_some_and(|e| e.visible_frame == 0 && e.waiters.is_empty())
            && self.has_ready_derivative(key);
        if stale_unupscaled_prefetch {
            self.index_remove(key);
            self.entries.remove(key);
            if let Some(image) = decoded {
                released.push(image);
            }
        } else if let Some(entry) = self.entries.get_mut(key) {
            entry.finished = true;
            waiters.extend(entry.waiters.drain());
            if let Some(image) = decoded {
                let bytes = render_image_bytes(&image);
                entry.bytes = bytes;
                self.bytes = self.bytes.saturating_add(bytes);
                entry.image = Some(image);
                replaced_ready = true;
            }
        } else if let Some(image) = decoded {
            released.push(image);
        }
        if replaced_ready {
            released.extend(self.supersede(key));
        }
        released.extend(self.evict_to_budget());
        (waiters, released)
    }

    fn complete(&mut self, key: &Key, decoded: Option<Arc<RenderImage>>, cx: &mut Context<Self>) {
        let (waiters, released) = self.finish(key, decoded);
        let evicted_any = !released.is_empty();
        for image in released {
            cx.drop_image(image, None);
        }
        if !waiters.is_empty() {
            self.pending_notify.extend(waiters);
            if !self.notify_scheduled {
                self.notify_scheduled = true;
                cx.spawn(async move |this, cx| {
                    let _ = this.update(cx, |cache, cx| {
                        cache.notify_scheduled = false;
                        for waiter in cache.pending_notify.drain() {
                            App::notify(cx, waiter);
                        }
                    });
                })
                .detach();
            }
        }
        self.start_jobs(cx);
        let _ = evicted_any;
        // Reclaim allocator pages only when decode queues are idle (never mid-scroll, where
        // malloc_zone_pressure_relief takes global libmalloc locks and stalls ImageIO workers).
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        if self.jobs.is_empty() && self.queue.is_empty() && self.prefetch_queue.is_empty() {
            cx.background_spawn(async {
                release_decode_scratch();
            })
            .detach();
        }
    }
}

pub(crate) struct Artwork {
    cache: Entity<ArtworkCache>,
    source: PathBuf,
    resolver: Option<Box<dyn Fn(&Path, &mut App) -> PathBuf>>,
    fit: ObjectFit,
    blur: u8,
    style: StyleRefinement,
    fallback: Option<AnyElement>,
}
impl Artwork {
    pub(crate) fn new(cache: Entity<ArtworkCache>, source: PathBuf) -> Self {
        Self {
            cache,
            source,
            resolver: None,
            fit: ObjectFit::Contain,
            blur: 0,
            style: StyleRefinement::default(),
            fallback: None,
        }
    }
    pub(crate) fn with_resolver(
        mut self,
        resolver: impl Fn(&Path, &mut App) -> PathBuf + 'static,
    ) -> Self {
        self.resolver = Some(Box::new(resolver));
        self
    }
    pub(crate) fn object_fit(mut self, fit: ObjectFit) -> Self {
        self.fit = fit;
        self
    }
    /// A blurred variant: a separate cache entry decoded at `BLUR_EDGE` with
    /// the level's sigma applied once, off the render thread.
    pub(crate) fn blur(mut self, level: u8) -> Self {
        self.blur = level;
        self
    }
    /// Drawn underneath the image, so a cover that is still decoding — or one
    /// that never decodes — shows the placeholder instead of an empty box.
    pub(crate) fn with_fallback(mut self, fallback: impl IntoElement) -> Self {
        self.fallback = Some(fallback.into_any_element());
        self
    }
}
impl Styled for Artwork {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}
impl IntoElement for Artwork {
    type Element = Div;
    fn into_element(self) -> Self::Element {
        let mut computed = Style::default();
        computed.refine(&self.style);
        let corners = computed.corner_radii;
        let own_opacity = computed.opacity.unwrap_or(1.);
        let fit = self.fit;
        let blur = self.blur;
        let cache = self.cache;
        let original = self.source;
        let upscale_variant = self.resolver.is_some();
        let resolver = self.resolver;
        let mut outer = div();
        *outer.style() = self.style;
        let image = canvas(
                move |bounds, window, cx| {
                    if own_opacity <= 0.001 {
                        return None;
                    }
                    let clip = window.content_mask().bounds;
                    let is_visible = visible(bounds, clip);
                    if !is_visible {
                        if blur > 0 {
                            return None;
                        }
                        // Keep ~1.5 rows ahead decoded without over-decoding on cold start.
                        let margin = (clip.size.height * 0.75).clamp(px(450.), px(750.));
                        let prefetch_clip = Bounds {
                            origin: point(clip.origin.x, clip.origin.y - margin),
                            size: size(clip.size.width, clip.size.height + margin * 2.),
                        };
                        if !visible(bounds, prefetch_clip) {
                            return None;
                        }
                    }
                    let mut edge = target_edge(
                        f32::from(bounds.size.width),
                        f32::from(bounds.size.height),
                        window.scale_factor(),
                    );
                    edge = effective_decode_edge(edge, blur);
                    if !is_visible {
                        // Never invoke `resolver` (which triggers heavy Metal/ncnn cover upscaling)
                        // for off-screen prefetch cards; decode the original via ImageIO so cards
                        // appear instantly when scrolled into view, then upgrade seamlessly in place.
                        let above_viewport = bounds.origin.y < clip.origin.y;
                        cache.update(cx, |cache, cx| {
                            cache.prefetch(
                                &original,
                                upscale_variant,
                                original.clone(),
                                edge,
                                blur,
                                above_viewport,
                                window,
                                cx,
                            );
                        });
                        return None;
                    }
                    let path = resolver
                        .as_ref()
                        .map_or_else(|| original.clone(), |resolve| resolve(&original, cx));
                    let view = window.current_view();
                    cache.update(cx, |cache, cx| {
                        cache.request(
                            &original,
                            upscale_variant,
                            path,
                            edge,
                            blur,
                            view,
                            window,
                            cx,
                        )
                    })
                },
                move |bounds, image: Option<Arc<RenderImage>>, window, _| {
                    if let Some(image) = image {
                        let image_bounds = fit.get_bounds(bounds, image.size(0));
                        let _ = window.paint_image(
                            bounds,
                            image_bounds,
                            corners.to_pixels(window.rem_size()),
                            image,
                            0,
                            false,
                        );
                    }
                },
            )
            .size_full();
        match self.fallback {
            Some(fallback) => outer.child(
                div()
                    .relative()
                    .size_full()
                    .child(div().absolute().inset_0().child(fallback))
                    .child(image),
            ),
            None => outer.child(image),
        }
    }
}


#[cfg(test)]
mod tests {
    use super::{
        ArtworkCache, BLUR_EDGE, BLUR_LEVELS, CACHE_BYTES, CACHE_ENTRIES, DETAIL_AMBIENT_BLUR,
        DETAIL_BLUR_EDGE, DETAIL_BLUR_SIGMA, Entry, ImageFormatHint, JpegDimProbe, Key, MAX_QUEUED,
        MAX_SOURCE_BYTES, blur_level, blur_sigma, decode, effective_decode_edge, eviction_keys,
        probe_image_dimensions, probe_jpeg_dimensions_fallback, probe_jpeg_dimensions_prefix,
        render_image_bytes, should_use_imageio, size_allowed, sniff_image_format, target_edge,
        visible,
    };
    use gpui_kit::{Bounds, EntityId, RenderImage, Task, point, px, size};
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn key(
        original: &str,
        upscale_variant: bool,
        resolved: &str,
        edge: u32,
        length: u64,
        modified_ns: u128,
    ) -> Key {
        blurred_key(original, upscale_variant, resolved, edge, 0, length, modified_ns)
    }

    fn blurred_key(
        original: &str,
        upscale_variant: bool,
        resolved: &str,
        edge: u32,
        blur: u8,
        length: u64,
        modified_ns: u128,
    ) -> Key {
        Key {
            original: PathBuf::from(original),
            upscale_variant,
            resolved: PathBuf::from(resolved),
            edge,
            blur,
            length,
            modified_ns,
        }
    }

    fn entry(bytes: usize, touched: u64, finished: bool) -> Entry {
        let image = if bytes > 0 {
            Some(Arc::new(RenderImage::new(vec![image::Frame::new(
                image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 0])),
            )])))
        } else {
            None
        };
        Entry {
            image,
            finished,
            bytes,
            touched,
            seen_frame: 0,
            visible_frame: 0,
            waiters: HashSet::new(),
        }
    }

    fn cache() -> ArtworkCache {
        ArtworkCache {
            entries: HashMap::new(),
            slot_index: HashMap::new(),
            slot_indexed_count: 0,
            fingerprints: HashMap::new(),
            queue: VecDeque::new(),
            prefetch_queue: VecDeque::new(),
            jobs: HashMap::new(),
            pending_notify: HashSet::new(),
            notify_scheduled: false,
            bytes: 0,
            byte_budget: CACHE_BYTES,
            max_decodes: super::MAX_DECODES,
            clock: 0,
            frame: 0,
            prepainted_since_begin: false,
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "whisky-artwork-{}-{}-{name}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst),
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_png(path: &Path, width: u32, height: u32, pixel: image::Rgba<u8>) {
        let buffer = image::RgbaImage::from_pixel(width, height, pixel);
        let mut bytes = std::io::Cursor::new(Vec::new());
        buffer
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(path, bytes.into_inner()).unwrap();
    }

    #[test]
    fn target_edge_quantizes_up_to_fixed_buckets() {
        assert_eq!(target_edge(140., 210., 2.), 512);
        assert_eq!(target_edge(320., 480., 2.), 1024);
        assert_eq!(target_edge(960., 540., 2.), 2048);
        assert_eq!(target_edge(0., 0., 2.), 128);
        assert_eq!(target_edge(-5., 3., 2.), 128);
        assert_eq!(target_edge(f32::NAN, 3., 2.), 128);
        assert_eq!(target_edge(64., 64., 1.), 128);
        assert_eq!(target_edge(900., 900., 4.), 2048);
    }

    #[test]
    fn visible_requires_positive_overlap_with_clip() {
        let clip = Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(100.), px(100.)),
        };
        let outside = [
            Bounds {
                origin: point(px(-120.), px(10.)),
                size: size(px(100.), px(50.)),
            },
            Bounds {
                origin: point(px(150.), px(10.)),
                size: size(px(100.), px(50.)),
            },
            Bounds {
                origin: point(px(10.), px(-120.)),
                size: size(px(50.), px(100.)),
            },
            Bounds {
                origin: point(px(10.), px(150.)),
                size: size(px(50.), px(100.)),
            },
            Bounds {
                origin: point(px(10.), px(10.)),
                size: size(px(0.), px(50.)),
            },
            Bounds {
                origin: point(px(10.), px(10.)),
                size: size(px(50.), px(0.)),
            },
        ];
        for bounds in outside {
            assert!(!visible(bounds, clip), "unexpected visible {bounds:?}");
        }
        let inside = [
            Bounds {
                origin: point(px(-50.), px(10.)),
                size: size(px(100.), px(50.)),
            },
            Bounds {
                origin: point(px(90.), px(-40.)),
                size: size(px(50.), px(100.)),
            },
            Bounds {
                origin: point(px(10.), px(90.)),
                size: size(px(50.), px(50.)),
            },
            Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(100.), px(100.)),
            },
        ];
        for bounds in inside {
            assert!(visible(bounds, clip), "expected visible {bounds:?}");
        }
        let zero_clip = Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(0.), px(0.)),
        };
        assert!(!visible(
            Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(10.), px(10.)),
            },
            zero_clip
        ));
    }

    #[test]
    fn decode_resizes_to_display_edge_and_preserves_aspect() {
        let dir = temp_dir("resize");
        let path = dir.join("cover.png");
        write_png(&path, 3600, 4800, image::Rgba([9, 30, 60, 255]));
        let image = decode(&path, 512, 0).unwrap();
        let size = image.size(0);
        assert_eq!(size.width.0, 384);
        assert_eq!(size.height.0, 512);
        assert_eq!(render_image_bytes(&image), 384 * 512 * 4);
        let small = dir.join("small.png");
        write_png(&small, 16, 12, image::Rgba([9, 30, 60, 255]));
        let image = decode(&small, 512, 0).unwrap();
        let size = image.size(0);
        assert_eq!(size.width.0, 16);
        assert_eq!(size.height.0, 12);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn decode_uses_content_not_extension() {
        let dir = temp_dir("extensionless");
        let path = dir.join("a1b2c3");
        write_png(&path, 32, 32, image::Rgba([1, 2, 3, 255]));
        let image = decode(&path, 128, 0).unwrap();
        assert_eq!(image.size(0).width.0, 32);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn blur_level_rounds_and_clamps_to_the_supported_range() {
        assert_eq!(blur_level(0.), 0);
        assert_eq!(blur_level(1.6), 2);
        assert_eq!(blur_level(2.), 2);
        assert_eq!(blur_level(99.), BLUR_LEVELS - 1);
        assert_eq!(blur_level(-3.), 0);
        assert_eq!(blur_level(f64::NAN), 0);
    }

    #[test]
    fn blurred_decode_keeps_size_and_softens_edges() {
        let dir = temp_dir("blur");
        let path = dir.join("step.png");
        let mut buffer = image::RgbaImage::from_pixel(64, 32, image::Rgba([0, 0, 0, 255]));
        for y in 0..32 {
            for x in 32..64 {
                buffer.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
            }
        }
        buffer.save(&path).unwrap();
        // The level-0 variant keeps the hard edge at x=32.
        let sharp = decode(&path, 128, 0).unwrap();
        let sharp_bytes = sharp.as_bytes(0).unwrap();
        let edge_at = |bytes: &[u8]| bytes[(16 * 64 + 32) * 4];
        assert_eq!(edge_at(sharp_bytes), 255);
        // The blurred variant lands between the two halves (BGRA symmetric).
        let blurred = decode(&path, 128, 2).unwrap();
        assert_eq!(blurred.size(0).width.0, 64);
        let blurred_bytes = blurred.as_bytes(0).unwrap();
        assert!(edge_at(blurred_bytes) > 20 && edge_at(blurred_bytes) < 235);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn decode_swaps_rgba_to_bgra_and_keeps_alpha() {
        let dir = temp_dir("bgra");
        let path = dir.join("red.png");
        write_png(&path, 4, 2, image::Rgba([255, 0, 0, 128]));
        let image = decode(&path, 128, 0).unwrap();
        let bytes = image.as_bytes(0).unwrap();
        assert_eq!(&bytes[..4], &[0, 0, 255, 128]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn decode_rejects_missing_corrupt_and_oversized_sources() {
        let dir = temp_dir("reject");
        assert_eq!(decode(&dir.join("missing.png"), 128, 0), None);
        let corrupt = dir.join("corrupt.png");
        std::fs::write(&corrupt, b"not an image").unwrap();
        assert_eq!(decode(&corrupt, 128, 0), None);
        assert!(!size_allowed(MAX_SOURCE_BYTES + 1, 10, 10));
        assert!(!size_allowed(4, 0, 10));
        assert!(!size_allowed(4, 10, 0));
        assert!(size_allowed(16, 2, 2));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn key_identity_distinguishes_resolved_path_edge_and_fingerprint() {
        let base = key("/bottle/cover.png", true, "/cache/x4.png", 512, 10, 20);
        assert_ne!(
            base,
            key("/bottle/cover.png", true, "/cache/x2.png", 512, 10, 20)
        );
        assert_ne!(
            base,
            key("/bottle/cover.png", true, "/cache/x4.png", 1024, 10, 20)
        );
        assert_ne!(
            base,
            key("/bottle/cover.png", true, "/cache/x4.png", 512, 11, 20)
        );
        assert_ne!(
            base,
            key("/bottle/cover.png", true, "/cache/x4.png", 512, 10, 21)
        );
        assert_ne!(
            base,
            key("/bottle/cover.png", false, "/cache/x4.png", 512, 10, 20)
        );
        assert_eq!(base, base.clone());
    }

    #[test]
    fn eviction_removes_least_touched_until_within_budget() {
        let mut entries = HashMap::new();
        let old = key("/a.png", false, "/a.png", 512, 1, 1);
        let fresh = key("/b.png", false, "/b.png", 512, 1, 1);
        let newest = key("/c.png", false, "/c.png", 512, 1, 1);
        entries.insert(old.clone(), entry(CACHE_BYTES + 1024, 1, true));
        entries.insert(fresh.clone(), entry(1024, 2, true));
        entries.insert(newest.clone(), entry(1024, 3, true));
        let bytes = entries.values().map(|entry| entry.bytes).sum();
        let evicted = eviction_keys(&entries, bytes);
        assert_eq!(evicted, vec![old]);
    }

    #[test]
    fn entry_limit_evicts_zero_byte_failures() {
        let mut entries = HashMap::new();
        for index in 0..CACHE_ENTRIES + 1 {
            entries.insert(
                key("/a.png", false, "/a.png", 512, index as u64, index as u128),
                entry(0, index as u64, true),
            );
        }
        let evicted = eviction_keys(&entries, 0);
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].modified_ns, 0);
    }

    #[test]
    fn supersede_replaces_same_variant_edge_exactly_once() {
        let mut cache = cache();
        let old = key("/a.png", true, "/a-x4.png", 512, 1, 1);
        let new = key("/a.png", true, "/a-x4.png", 512, 2, 2);
        let other_edge = key("/a.png", true, "/a-x4.png", 1024, 1, 1);
        let other_variant = key("/a.png", false, "/a.png", 512, 1, 1);
        cache.bytes = 40 * 1024 * 1024 * 2 + 8;
        cache
            .entries
            .insert(old.clone(), entry(40 * 1024 * 1024, 1, true));
        cache
            .entries
            .insert(other_edge.clone(), entry(40 * 1024 * 1024, 2, true));
        cache
            .entries
            .insert(other_variant.clone(), entry(8, 3, true));
        let released = cache.supersede(&new);
        assert_eq!(released.len(), 1);
        assert!(!cache.entries.contains_key(&old));
        assert!(cache.entries.contains_key(&other_edge));
        assert!(cache.entries.contains_key(&other_variant));
        assert_eq!(cache.bytes, 40 * 1024 * 1024 + 8);
        assert!(cache.supersede(&new).is_empty());
    }

    #[test]
    fn supersede_keeps_sibling_blur_levels_cached() {
        let mut cache = cache();
        let old = blurred_key("/a.png", false, "/a.png", 384, 2, 1, 1);
        let sibling = blurred_key("/a.png", false, "/a.png", 384, 3, 1, 1);
        cache.entries.insert(old.clone(), entry(1024, 1, true));
        cache
            .entries
            .insert(sibling.clone(), entry(1024, 2, true));
        let released = cache.supersede(&blurred_key("/a.png", false, "/a.png", 384, 2, 2, 2));
        assert_eq!(released.len(), 1);
        assert!(!cache.entries.contains_key(&old));
        assert!(cache.entries.contains_key(&sibling));
    }

    #[test]
    fn resolved_change_supersedes_previous_derivative() {
        let mut cache = cache();
        let original_hit = key("/a.png", true, "/cache/v1.png", 512, 1, 1);
        let regenerated = key("/a.png", true, "/cache/v2.png", 512, 1, 1);
        cache
            .entries
            .insert(original_hit.clone(), entry(1024, 1, true));
        let released = cache.supersede(&regenerated);
        assert_eq!(released.len(), 1);
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn next_job_skips_stale_and_missing_entries_once_each() {
        let mut cache = cache();
        cache.frame = 5;
        let stale = key("/stale.png", false, "/stale.png", 512, 1, 1);
        let missing = key("/gone.png", false, "/gone.png", 512, 1, 1);
        let fresh = key("/fresh.png", false, "/fresh.png", 512, 1, 1);
        cache.entries.insert(stale.clone(), entry(0, 1, false));
        let mut fresh_entry = entry(0, 2, false);
        fresh_entry.seen_frame = 5;
        cache.entries.insert(fresh.clone(), fresh_entry);
        cache.queue.push_back(stale.clone());
        cache.queue.push_back(missing.clone());
        cache.queue.push_back(fresh.clone());
        assert_eq!(cache.next_job(), Some(fresh));
        assert_eq!(cache.next_job(), None);
        assert!(!cache.entries.contains_key(&stale));
        assert!(cache.queue.is_empty());
    }

    #[test]
    fn finish_releases_decoded_image_for_removed_entry() {
        let mut cache = cache();
        let key = key("/a.png", false, "/a.png", 512, 1, 1);
        let decoded = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 0])),
        )]));
        let weak = Arc::downgrade(&decoded);
        let (waiters, released) = cache.finish(&key, Some(decoded));
        assert!(waiters.is_empty());
        assert_eq!(released.len(), 1);
        drop(released);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn finish_records_failure_within_entry_cap() {
        let mut cache = cache();
        let key = key("/a.png", false, "/a.png", 512, 1, 1);
        cache.entries.insert(key.clone(), entry(0, 1, false));
        let (waiters, released) = cache.finish(&key, None);
        assert!(waiters.is_empty());
        assert!(released.is_empty());
        let entry = cache.entries.get(&key).unwrap();
        assert!(entry.finished);
        assert!(entry.image.is_none());
    }

    #[test]
    fn enqueue_admits_once_and_reuses_pending_entry() {
        let mut cache = cache();
        let view = EntityId::from(7);
        let key = key("/a.png", false, "/a.png", 512, 1, 1);
        assert!(cache.enqueue(key.clone(), view));
        assert!(cache.enqueue(key.clone(), view));
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.queue.len(), 1);
        assert_eq!(cache.next_job(), Some(key.clone()));
        cache.jobs.insert(key.clone(), Task::ready(()));
        assert!(cache.enqueue(key.clone(), view));
        assert!(cache.queue.is_empty());
        assert_eq!(cache.jobs.len(), 1);
        assert!(!cache.entries.get(&key).unwrap().finished);
        let (_, released) = cache.finish(&key, None);
        assert!(released.is_empty());
        assert!(cache.entries.get(&key).unwrap().finished);
        assert!(cache.enqueue(key, view));
    }

    #[test]
    fn queue_cap_rejects_beyond_max_queued() {
        let mut cache = cache();
        let view = EntityId::from(7);
        for index in 0..MAX_QUEUED {
            let key = key("/a.png", false, "/a.png", 512, index as u64, index as u128);
            assert!(cache.enqueue(key, view));
        }
        assert_eq!(cache.queue.len(), MAX_QUEUED);
        let extra = key("/a.png", false, "/a.png", 512, 999, 999);
        assert!(!cache.enqueue(extra.clone(), view));
        assert!(!cache.entries.contains_key(&extra));
        let started = cache.next_job().unwrap();
        cache.jobs.insert(started, Task::ready(()));
        assert!(cache.enqueue(extra, view));
        assert_eq!(cache.queue.len(), MAX_QUEUED);
    }

    #[test]
    fn can_start_job_tracks_active_decode_count() {
        let mut cache = cache();
        let key_a = key("/a.png", false, "/a.png", 512, 1, 1);
        let key_b = key("/b.png", false, "/b.png", 512, 1, 1);
        assert!(cache.can_start_job());
        cache.jobs.insert(key_a.clone(), Task::ready(()));
        cache.jobs.insert(key_b, Task::ready(()));
        assert!(!cache.can_start_job());
        cache.entries.insert(key_a.clone(), entry(0, 1, false));
        let _ = cache.finish(&key_a, None);
        assert!(cache.can_start_job());
    }

    #[test]
    fn pending_job_survives_entry_replacement() {
        let mut cache = cache();
        cache.frame = 5;
        let view = EntityId::from(7);
        let key = key("/a.png", false, "/a.png", 512, 1, 1);
        assert!(cache.enqueue(key.clone(), view));
        assert_eq!(cache.next_job(), Some(key.clone()));
        cache.jobs.insert(key.clone(), Task::ready(()));
        cache.entries.remove(&key);
        assert_eq!(cache.jobs.len(), 1);
        assert!(cache.enqueue(key.clone(), view));
        assert_eq!(cache.jobs.len(), 1);
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 0])),
        )]));
        let (waiters, released) = cache.finish(&key, Some(image));
        assert_eq!(waiters, vec![view]);
        assert!(released.is_empty());
        let entry = cache.entries.get(&key).unwrap();
        assert!(entry.finished);
        assert!(entry.image.is_some());
        assert!(cache.jobs.is_empty());
        assert!(cache.queue.is_empty());
    }

    #[test]
    fn finish_eviction_releases_cpu_arc() {
        let mut cache = cache();
        let big = key("/big.png", false, "/big.png", 512, 1, 1);
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 0])),
        )]));
        let weak = Arc::downgrade(&image);
        cache.entries.insert(
            big.clone(),
            Entry {
                image: Some(image),
                finished: true,
                bytes: CACHE_BYTES + 1,
                touched: 1,
                seen_frame: 0,
                visible_frame: 0,
                waiters: HashSet::new(),
            },
        );
        cache.bytes = CACHE_BYTES + 1;
        let released = cache.evict_to_budget();
        assert_eq!(released.len(), 1);
        drop(released);
        assert!(weak.upgrade().is_none());
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn high_priority_promotes_and_preempts_prefetch() {
        let mut cache = cache();
        cache.frame = 5;
        let view = EntityId::from(9);
        let prefetch_a = key("/a.png", false, "/a.png", 512, 1, 1);
        let prefetch_b = key("/b.png", false, "/b.png", 512, 1, 1);
        let visible_c = key("/c.png", false, "/c.png", 512, 1, 1);
        let visible_d = key("/d.png", false, "/d.png", 512, 1, 1);
        assert!(cache.enqueue_with_priority(prefetch_a.clone(), None, false));
        assert!(cache.enqueue_with_priority(prefetch_b.clone(), None, false));
        // Visible cards C and D preempt queued prefetches in top-to-bottom FIFO order.
        assert!(cache.enqueue_with_priority(visible_c.clone(), Some(view), true));
        assert!(cache.enqueue_with_priority(visible_d.clone(), Some(view), true));
        assert_eq!(cache.next_job(), Some(visible_c));
        assert_eq!(cache.next_job(), Some(visible_d));
        // Promoting already-queued prefetch B moves it ahead of A.
        assert!(cache.enqueue_with_priority(prefetch_b.clone(), Some(view), true));
        assert_eq!(cache.next_job(), Some(prefetch_b));
        assert_eq!(cache.next_job(), Some(prefetch_a));
    }

    #[test]
    fn eviction_never_evicts_actively_visible_entries() {
        let mut entries = HashMap::new();
        let visible_older = key("/vis.png", false, "/vis.png", 512, 1, 1);
        let offscreen_newer = key("/off.png", false, "/off.png", 512, 1, 1);
        let mut e_vis = entry(CACHE_BYTES + 1024, 1, true);
        e_vis.seen_frame = 10;
        e_vis.visible_frame = 10;
        let mut e_off = entry(1024, 99, true);
        e_off.seen_frame = 2;
        entries.insert(visible_older, e_vis);
        entries.insert(offscreen_newer.clone(), e_off);
        let evicted = super::eviction_keys_with_budget(&entries, CACHE_BYTES + 2048, CACHE_BYTES, 10);
        // Only the off-screen entry is evicted; the actively visible entry is never evicted.
        assert_eq!(evicted, vec![offscreen_newer]);
    }

    #[test]
    fn fallback_image_prevents_flash_during_derivative_and_edge_transitions() {
        let mut cache = cache();
        cache.frame = 5;
        let view = EntityId::from(11);
        let original_key = key("/cover.png", true, "/cover.png", 512, 10, 10);
        let upscaled_key = key("/cover.png", true, "/cache/cover-x4.png", 512, 20, 20);
        let original_img = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 255])),
        )]));
        let upscaled_img = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::from_pixel(16, 16, image::Rgba([4, 5, 6, 255])),
        )]));

        assert!(cache.enqueue_with_priority(original_key.clone(), Some(view), true));
        let (_, released) = cache.finish(&original_key, Some(original_img.clone()));
        assert!(released.is_empty());

        // Enqueue upscaled derivative without prematurely dropping the original image.
        assert!(cache.enqueue_with_priority(upscaled_key.clone(), Some(view), true));
        let fb_same_edge = cache
            .fallback_image(Path::new("/cover.png"), true, 512, 0)
            .expect("original image should stay visible while upscaled derivative decodes");
        assert!(Arc::ptr_eq(&fb_same_edge, &original_img));

        // Crossing an edge bucket (e.g. 512 -> 768 on hover or resize) also falls back cleanly.
        let fb_new_edge = cache
            .fallback_image(Path::new("/cover.png"), true, 768, 0)
            .expect("smaller decoded edge should stay visible while larger edge decodes");
        assert!(Arc::ptr_eq(&fb_new_edge, &original_img));

        // Once the upscaled derivative finishes decoding, the superseded original is released.
        let (waiters, released) = cache.finish(&upscaled_key, Some(upscaled_img.clone()));
        assert_eq!(waiters, vec![view]);
        assert_eq!(released.len(), 1);
        assert!(Arc::ptr_eq(&released[0], &original_img));
        assert!(!cache.entries.contains_key(&original_key));
        assert!(Arc::ptr_eq(
            cache.entries.get(&upscaled_key).unwrap().image.as_ref().unwrap(),
            &upscaled_img
        ));
    }

    #[test]
    fn eviction_strictly_reclaims_scrolled_past_entries() {
        let mut entries = HashMap::new();
        let current_vis = key("/vis.png", false, "/vis.png", 512, 1, 1);
        let scrolled_past = key("/past.png", false, "/past.png", 512, 1, 1);
        let mut e_vis = entry(1024, 1, true);
        e_vis.seen_frame = 20;
        e_vis.visible_frame = 20;
        let mut e_past = entry(CACHE_BYTES + 1024, 99, true);
        e_past.seen_frame = 18;
        e_past.visible_frame = 18;
        entries.insert(current_vis, e_vis);
        entries.insert(scrolled_past.clone(), e_past);
        // Covers scrolled past 2 painted frames ago are immediately evictable so memory stays bounded.
        let evicted = super::eviction_keys_with_budget(&entries, CACHE_BYTES + 2048, CACHE_BYTES, 20);
        assert_eq!(evicted, vec![scrolled_past]);
    }

    #[test]
    fn eviction_protects_current_frame_visible_over_previous_frame_overflow() {
        let mut entries = HashMap::new();
        // 40 current-frame visible covers (> old 24 cap) + 40 previous-frame covers = 80 > 64.
        for i in 0..40u64 {
            let k = key(&format!("/cur-{i}.png"), false, &format!("/cur-{i}.png"), 512, 1, 1);
            let mut e = entry(1024 * 1024, i + 1, true);
            e.seen_frame = 20;
            e.visible_frame = 20;
            entries.insert(k, e);
        }
        for i in 0..40u64 {
            let k = key(&format!("/prev-{i}.png"), false, &format!("/prev-{i}.png"), 512, 1, 1);
            let mut e = entry(1024 * 1024, 100 + i, true);
            e.seen_frame = 19;
            e.visible_frame = 19;
            entries.insert(k, e);
        }
        let total_bytes: usize = entries.values().map(|e| e.bytes).sum();
        let evicted = super::eviction_keys_with_budget(&entries, total_bytes, CACHE_BYTES, 20);
        assert!(!evicted.is_empty());
        // None of the 40 current-frame visible entries may be evicted even though previous-frame
        // entries had higher `touched` timestamps.
        assert!(
            evicted.iter().all(|k| k.original.to_string_lossy().contains("/prev-")),
            "expected only previous-frame overflow to be evicted, got {evicted:?}"
        );
    }

    #[test]
    fn prefetch_never_supersedes_ready_upscaled_derivative() {
        let mut cache = cache();
        cache.frame = 5;
        let view = EntityId::from(12);
        let upscaled_key = key("/cover.png", true, "/cache/cover-x4.png", 896, 20, 20);
        let original_prefetch_key = key("/cover.png", true, "/cover.png", 896, 10, 10);
        let upscaled_img = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::from_pixel(16, 16, image::Rgba([4, 5, 6, 255])),
        )]));
        let original_img = Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 255])),
        )]));

        // Visible row finishes decoding the upscaled cover.
        assert!(cache.enqueue_with_priority(upscaled_key.clone(), Some(view), true));
        let (_, released) = cache.finish(&upscaled_key, Some(upscaled_img.clone()));
        assert!(released.is_empty());

        // Off-screen row in the prefetch margin sees the same game and touches the existing variant
        // rather than enqueueing an un-upscaled decode.
        assert!(cache.touch_any_variant(Path::new("/cover.png"), true, 896, 0));

        // Even if an un-upscaled off-screen prefetch was already in flight and finishes late,
        // it must be discarded without superseding the ready upscaled derivative.
        assert!(cache.enqueue_with_priority(original_prefetch_key.clone(), None, false));
        let (waiters, released) = cache.finish(&original_prefetch_key, Some(original_img.clone()));
        assert!(waiters.is_empty());
        assert_eq!(released.len(), 1);
        assert!(Arc::ptr_eq(&released[0], &original_img));
        assert!(!cache.entries.contains_key(&original_prefetch_key));
        assert!(cache.entries.contains_key(&upscaled_key));
        assert!(Arc::ptr_eq(
            cache.entries.get(&upscaled_key).unwrap().image.as_ref().unwrap(),
            &upscaled_img
        ));
    }

    fn write_jpeg(path: &Path, width: u32, height: u32, pixel: image::Rgb<u8>) {
        let buffer = image::RgbImage::from_pixel(width, height, pixel);
        let mut bytes = std::io::Cursor::new(Vec::new());
        buffer
            .write_to(&mut bytes, image::ImageFormat::Jpeg)
            .unwrap();
        std::fs::write(path, bytes.into_inner()).unwrap();
    }

    fn write_webp(path: &Path, width: u32, height: u32, pixel: image::Rgba<u8>) {
        let buffer = image::RgbaImage::from_pixel(width, height, pixel);
        let mut bytes = std::io::Cursor::new(Vec::new());
        buffer
            .write_to(&mut bytes, image::ImageFormat::WebP)
            .unwrap();
        std::fs::write(path, bytes.into_inner()).unwrap();
    }

    #[test]
    fn sniff_image_format_identifies_jpeg_heic_and_other_formats() {
        assert_eq!(
            sniff_image_format(&[0xFF, 0xD8, 0xFF, 0xE0]),
            ImageFormatHint::Jpeg
        );
        for brand in [
            b"heic", b"heix", b"hevc", b"hevx", b"mif1", b"msf1",
        ] {
            let mut ftyp = Vec::new();
            ftyp.extend_from_slice(&20u32.to_be_bytes());
            ftyp.extend_from_slice(b"ftyp");
            ftyp.extend_from_slice(brand);
            ftyp.extend_from_slice(&0u32.to_be_bytes());
            ftyp.extend_from_slice(b"isom");
            assert_eq!(sniff_image_format(&ftyp), ImageFormatHint::Heic);
        }
        // Compatible brand in ftyp box (major=isom, compatible=heic).
        let mut compat_heic = Vec::new();
        compat_heic.extend_from_slice(&24u32.to_be_bytes());
        compat_heic.extend_from_slice(b"ftyp");
        compat_heic.extend_from_slice(b"isom");
        compat_heic.extend_from_slice(&0u32.to_be_bytes());
        compat_heic.extend_from_slice(b"mp41");
        compat_heic.extend_from_slice(b"heic");
        assert_eq!(sniff_image_format(&compat_heic), ImageFormatHint::Heic);

        // PNG, WebP, GIF, BMP, MP4, and truncated headers map to Other.
        assert_eq!(
            sniff_image_format(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            ImageFormatHint::Other
        );
        assert_eq!(
            sniff_image_format(b"RIFF\x24\x00\x00\x00WEBPVP8 "),
            ImageFormatHint::Other
        );
        assert_eq!(sniff_image_format(b"GIF89a"), ImageFormatHint::Other);
        assert_eq!(sniff_image_format(b"BM\x00\x00"), ImageFormatHint::Other);
        assert_eq!(
            sniff_image_format(b"\x00\x00\x00\x14ftypisom\x00\x00\x00\x00mp42"),
            ImageFormatHint::Other
        );
        assert_eq!(sniff_image_format(&[]), ImageFormatHint::Other);
    }

    #[test]
    fn probe_jpeg_dimensions_prefix_parses_sof_and_large_header_fallback() {
        let dir = temp_dir("jpeg-probe");
        let path = dir.join("sample.jpg");
        write_jpeg(&path, 640, 480, image::Rgb([40, 80, 120]));
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(
            probe_jpeg_dimensions_prefix(&bytes),
            JpegDimProbe::Dimensions(640, 480)
        );
        // Truncated right after SOI needs more bytes.
        assert_eq!(
            probe_jpeg_dimensions_prefix(&bytes[..4]),
            JpegDimProbe::NeedMore
        );
        // Synthetic JPEG with APP1 + padding 0xFF bytes + SOF2 (progressive).
        let mut synthetic = vec![0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x06, 1, 2, 3, 4];
        synthetic.extend_from_slice(&[0xFF, 0xFF, 0xC2, 0x00, 0x0B, 8]);
        synthetic.extend_from_slice(&768u16.to_be_bytes());
        synthetic.extend_from_slice(&1024u16.to_be_bytes());
        synthetic.extend_from_slice(&[1, 1, 0x11, 0]);
        assert_eq!(
            probe_jpeg_dimensions_prefix(&synthetic),
            JpegDimProbe::Dimensions(1024, 768)
        );
        // SOS before SOF is invalid.
        assert_eq!(
            probe_jpeg_dimensions_prefix(&[0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x02]),
            JpegDimProbe::Invalid
        );
        // Large APP1 segment (> prefix slice) returns NeedMore, and fallback resolves it.
        let mut with_big_app1 = vec![0xFF, 0xD8];
        // Insert two 40 KiB APP1 segments (> 64 KiB total) before the rest of the valid JPEG.
        for _ in 0..2 {
            with_big_app1.extend_from_slice(&[0xFF, 0xE1]);
            with_big_app1.extend_from_slice(&(40_002u16).to_be_bytes());
            with_big_app1.resize(with_big_app1.len() + 40_000, 0);
        }
        with_big_app1.extend_from_slice(&bytes[2..]);
        assert_eq!(
            probe_jpeg_dimensions_prefix(&with_big_app1[..64 * 1024]),
            JpegDimProbe::NeedMore
        );
        let big_hdr_path = dir.join("big_header.jpg");
        std::fs::write(&big_hdr_path, &with_big_app1).unwrap();
        assert_eq!(
            probe_jpeg_dimensions_fallback(&big_hdr_path),
            Some((640, 480))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn detail_ambient_blur_and_dimension_probe_work() {
        assert_eq!(blur_sigma(DETAIL_AMBIENT_BLUR), Some(DETAIL_BLUR_SIGMA));
        assert_eq!(effective_decode_edge(1024, DETAIL_AMBIENT_BLUR), DETAIL_BLUR_EDGE);
        assert_eq!(effective_decode_edge(64, DETAIL_AMBIENT_BLUR), 64);
        assert_eq!(blur_level(99.), BLUR_LEVELS - 1);

        let dir = temp_dir("dim-probe");
        let portrait = dir.join("portrait.png");
        let landscape = dir.join("landscape.png");
        let square = dir.join("square.png");
        write_png(&portrait, 200, 300, image::Rgba([20, 40, 80, 255]));
        write_png(&landscape, 640, 360, image::Rgba([80, 40, 20, 255]));
        write_png(&square, 256, 256, image::Rgba([40, 80, 40, 255]));
        assert_eq!(probe_image_dimensions(&portrait), Some((200, 300)));
        assert_eq!(probe_image_dimensions(&landscape), Some((640, 360)));
        assert_eq!(probe_image_dimensions(&square), Some((256, 256)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn should_use_imageio_gates_by_format_and_scale() {
        assert_eq!(effective_decode_edge(1024, 0), 1024);
        assert_eq!(effective_decode_edge(1024, 2), BLUR_EDGE);
        assert_eq!(effective_decode_edge(256, 2), 256);

        // JPEG downscale -> ImageIO
        assert!(should_use_imageio(
            ImageFormatHint::Jpeg,
            Some((2048, 1536)),
            512,
            0
        ));
        assert!(should_use_imageio(
            ImageFormatHint::Jpeg,
            Some((768, 1024)),
            512,
            0
        ));
        // JPEG 1:1 -> software
        assert!(!should_use_imageio(
            ImageFormatHint::Jpeg,
            Some((1024, 768)),
            1024,
            0
        ));
        // JPEG upscaled (smaller than target edge) -> software
        assert!(!should_use_imageio(
            ImageFormatHint::Jpeg,
            Some((640, 480)),
            1024,
            0
        ));
        // JPEG blurred with src > BLUR_EDGE -> ImageIO even if caller passes edge >= src
        assert!(should_use_imageio(
            ImageFormatHint::Jpeg,
            Some((1024, 768)),
            1024,
            2
        ));
        assert!(should_use_imageio(
            ImageFormatHint::Jpeg,
            Some((1024, 768)),
            BLUR_EDGE,
            1
        ));
        // JPEG blurred with src <= BLUR_EDGE -> software
        assert!(!should_use_imageio(
            ImageFormatHint::Jpeg,
            Some((BLUR_EDGE, 256)),
            1024,
            2
        ));
        // JPEG with unknown dimensions -> software
        assert!(!should_use_imageio(ImageFormatHint::Jpeg, None, 512, 0));

        // HEIC -> ImageIO (software crate has no HEIC decoder)
        assert!(should_use_imageio(
            ImageFormatHint::Heic,
            Some((2048, 1536)),
            512,
            0
        ));
        assert!(should_use_imageio(ImageFormatHint::Heic, None, 1024, 0));

        // PNG and WebP (mapped to Other by magic sniff) -> software for both downscale and 1:1
        assert!(!should_use_imageio(
            ImageFormatHint::Other,
            Some((2048, 1536)),
            512,
            0
        ));
        assert!(!should_use_imageio(
            ImageFormatHint::Other,
            Some((1024, 768)),
            1024,
            0
        ));
        assert!(!should_use_imageio(
            ImageFormatHint::Other,
            Some((1024, 768)),
            BLUR_EDGE,
            2
        ));
    }

    #[test]
    fn decode_output_parity_for_jpeg_png_and_webp() {
        let dir = temp_dir("dispatch-parity");
        let jpg_path = dir.join("cover.jpg");
        let png_path = dir.join("cover.png");
        let webp_path = dir.join("cover.webp");
        // Distinct R, G, B values to verify BGRA8 channel order.
        write_jpeg(&jpg_path, 640, 480, image::Rgb([220, 40, 20]));
        write_png(&png_path, 640, 480, image::Rgba([220, 40, 20, 255]));
        write_webp(&webp_path, 640, 480, image::Rgba([220, 40, 20, 255]));

        let assert_valid_bgra = |img: &Arc<RenderImage>, exp_w: i32, exp_h: i32| {
            let size = img.size(0);
            assert_eq!((size.width.0, size.height.0), (exp_w, exp_h));
            let bytes = img.as_bytes(0).expect("bgra bytes");
            assert_eq!(bytes.len(), (exp_w as usize) * (exp_h as usize) * 4);
            let mid = ((exp_h as usize / 2) * (exp_w as usize) + (exp_w as usize / 2)) * 4;
            let [b, g, r, a] = [bytes[mid], bytes[mid + 1], bytes[mid + 2], bytes[mid + 3]];
            assert!(r > 180 && g < 80 && b < 80 && a == 255, "unexpected BGRA [{b}, {g}, {r}, {a}]");
        };

        // JPEG downscale (ImageIO on macOS) and JPEG 1:1 / upscaled (software)
        assert_valid_bgra(&decode(&jpg_path, 256, 0).unwrap(), 256, 192);
        assert_valid_bgra(&decode(&jpg_path, 640, 0).unwrap(), 640, 480);
        assert_valid_bgra(&decode(&jpg_path, 1024, 0).unwrap(), 640, 480);
        // JPEG blurred downscales to BLUR_EDGE (384) even when caller passes edge=640.
        assert_valid_bgra(&decode(&jpg_path, 640, 2).unwrap(), 384, 288);

        // PNG downscale and 1:1 (both software)
        assert_valid_bgra(&decode(&png_path, 256, 0).unwrap(), 256, 192);
        assert_valid_bgra(&decode(&png_path, 640, 0).unwrap(), 640, 480);

        // WebP downscale and 1:1 (both software)
        assert_valid_bgra(&decode(&webp_path, 256, 0).unwrap(), 256, 192);
        assert_valid_bgra(&decode(&webp_path, 640, 0).unwrap(), 640, 480);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn decode_preserves_exif_orientation_on_jpeg_software_and_imageio_paths() {
        use image::ImageEncoder;
        let dir = temp_dir("jpeg-exif");
        let path = dir.join("rotated.jpg");
        let raw = image::RgbImage::from_pixel(320, 160, image::Rgb([30, 180, 60]));
        // Minimal little-endian TIFF EXIF payload with IFD0 Orientation = 6 (90° CW).
        let exif: Vec<u8> = vec![
            b'I', b'I', 0x2A, 0x00, // TIFF header LE
            0x08, 0x00, 0x00, 0x00, // IFD0 offset = 8
            0x01, 0x00, // 1 IFD entry
            0x12, 0x01, // tag 0x0112 (Orientation)
            0x03, 0x00, // type SHORT
            0x01, 0x00, 0x00, 0x00, // count = 1
            0x06, 0x00, 0x00, 0x00, // value = 6 (Rotate 90 CW)
            0x00, 0x00, 0x00, 0x00, // next IFD = 0
        ];
        let mut encoded = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 90);
        encoder.set_exif_metadata(exif).unwrap();
        encoder
            .write_image(&raw, 320, 160, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(&path, &encoded).unwrap();

        // 1:1 (edge=320 -> software path): 320x160 rotated 90° CW becomes 160x320.
        let full = decode(&path, 320, 0).unwrap();
        assert_eq!((full.size(0).width.0, full.size(0).height.0), (160, 320));

        // Downscaled (edge=160 -> ImageIO path on macOS): 320x160 rotated & scaled becomes 80x160.
        let down = decode(&path, 160, 0).unwrap();
        assert_eq!((down.size(0).width.0, down.size(0).height.0), (80, 160));

        std::fs::remove_dir_all(&dir).unwrap();
    }
}

// ---------------------------------------------------------------------------
// Perf ablation suite (`artwork`).
//
// Emits structured `PERF_JSON|{...}` (`schema_version = 1`) and legacy
// `PERF|<case>|<median_int>|<detail>` lines. Heavy cases are `#[ignore]`d so
// normal `cargo test --locked` stays fast and deterministic.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod perf_ablation {
    // Explicit imports only: `use super::*` would re-export gpui_kit's
    // globbed `test` macro and make every #[test] below self-recursive.
    use super::{
        decode, decode_software, eviction_keys_with_budget, fingerprint,
        production_decode_concurrency, render_image_bytes, ArtworkCache, Entry, Key,
        ACTIVE_FRAME_GRACE, BLUR_EDGE, CACHE_BYTES, CACHE_ENTRIES, EDGES, MAX_DECODES,
        MAX_PREFETCH_QUEUED, MAX_PROTECTED_VISIBLE,
    };
    use crate::perf_harness::{
        measure_us, measure_us_with_setup, reps, write_jpeg, write_png, write_webp, PerfRecord,
        TempDir,
    };
    use gpui_kit::{EntityId, RenderImage};
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::hint::black_box;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    fn perf_key(original: &str, edge: u32) -> Key {
        Key {
            original: PathBuf::from(original),
            upscale_variant: false,
            resolved: PathBuf::from(original),
            edge,
            blur: 0,
            length: 1,
            modified_ns: 1,
        }
    }

    fn perf_entry(bytes: usize, touched: u64, seen_frame: u64, visible_frame: u64) -> Entry {
        Entry {
            image: None,
            finished: true,
            bytes,
            touched,
            seen_frame,
            visible_frame,
            waiters: HashSet::new(),
        }
    }

    fn stub_image() -> Arc<RenderImage> {
        Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 255])),
        )]))
    }

    fn empty_cache() -> ArtworkCache {
        ArtworkCache {
            entries: HashMap::new(),
            slot_index: HashMap::new(),
            slot_indexed_count: 0,
            fingerprints: HashMap::new(),
            queue: VecDeque::new(),
            prefetch_queue: VecDeque::new(),
            jobs: HashMap::new(),
            pending_notify: HashSet::new(),
            notify_scheduled: false,
            bytes: 0,
            byte_budget: CACHE_BYTES,
            max_decodes: MAX_DECODES,
            clock: 0,
            frame: 0,
            prepainted_since_begin: false,
        }
    }

    /// Test-only parameterised mirror of `eviction_keys_with_budget` so we can
    /// ablate both byte budget AND entry cap (`96MiB/192` vs `40MiB/128`)
    /// without altering production code.
    fn eviction_keys_with_limits(
        entries: &HashMap<Key, Entry>,
        mut bytes: usize,
        budget: usize,
        entries_cap: usize,
        current_frame: u64,
    ) -> Vec<Key> {
        let mut keys = Vec::new();
        if entries.len() <= entries_cap && bytes <= budget {
            return keys;
        }
        let visible_floor = current_frame.saturating_sub(ACTIVE_FRAME_GRACE);
        let recent_floor = current_frame.saturating_sub(1);
        let mut visible_ranks: Vec<(bool, u64)> = entries
            .values()
            .filter(|entry| entry.visible_frame > 0 && entry.visible_frame >= visible_floor)
            .map(|entry| (entry.visible_frame == current_frame, entry.touched))
            .collect();
        let protected_rank_floor = if visible_ranks.len() > MAX_PROTECTED_VISIBLE {
            visible_ranks.sort_unstable_by(|a, b| b.cmp(a));
            Some(visible_ranks[MAX_PROTECTED_VISIBLE - 1])
        } else {
            None
        };
        let mut sorted: Vec<_> = entries
            .iter()
            .filter(|(_, entry)| {
                let is_recent_visible =
                    entry.visible_frame > 0 && entry.visible_frame >= visible_floor;
                if !is_recent_visible {
                    return true;
                }
                match protected_rank_floor {
                    None => false,
                    Some(floor) => (entry.visible_frame == current_frame, entry.touched) < floor,
                }
            })
            .collect();
        sorted.sort_by_key(|(_, entry)| {
            (
                entry.visible_frame > 0 && entry.visible_frame >= visible_floor,
                entry.seen_frame >= recent_floor,
                entry.touched,
            )
        });
        let mut remaining = entries.len();
        for (key, entry) in sorted {
            if remaining <= entries_cap && bytes <= budget {
                break;
            }
            keys.push(key.clone());
            remaining -= 1;
            bytes = bytes.saturating_sub(entry.bytes);
        }
        keys
    }

    fn pick_ladder(ladder: &[u32], needed: f32) -> u32 {
        let needed = needed.ceil();
        if !needed.is_finite() || needed <= 0.0 {
            return ladder[0];
        }
        ladder
            .iter()
            .copied()
            .find(|&edge| edge as f32 >= needed)
            .unwrap_or(2048)
    }

    /// Regular (non-ignored) equivalence check: `eviction_keys_with_limits`
    /// matches production `eviction_keys_with_budget` at `CACHE_ENTRIES`.
    #[test]
    fn eviction_limits_matches_production_budget() {
        let frame = 20u64;
        let mut entries: HashMap<Key, Entry> = HashMap::new();
        let mut total = 0usize;
        for i in 0..200usize {
            let key = perf_key(&format!("/covers/eq{i}.png"), 512);
            let seen_frame = if i % 5 == 0 { frame } else { frame - 5 };
            let visible_frame = if i % 5 == 0 { frame } else { 0 };
            entries.insert(
                key,
                perf_entry(512 * 1024, i as u64, seen_frame, visible_frame),
            );
            total += 512 * 1024;
        }
        for budget in [96 * 1024 * 1024, 40 * 1024 * 1024, 24 * 1024 * 1024] {
            let expected = eviction_keys_with_budget(&entries, total, budget, frame);
            let got = eviction_keys_with_limits(&entries, total, budget, CACHE_ENTRIES, frame);
            assert_eq!(got, expected);
        }
    }

    /// Regular (non-ignored) analytic check: every bucket of the fine EDGES
    /// ladder must cost no more decoded bytes than the old power-of-two
    /// ladder for the same needed edge, pointwise.
    #[test]
    fn edge_buckets_never_exceed_pow2_bytes() {
        let pow2 = [128u32, 256, 512, 1024, 2048];
        let old = [128u32, 256, 512, 768, 1024, 1536, 2048];
        let pick = |ladder: &[u32], needed: u32| {
            ladder
                .iter()
                .copied()
                .find(|edge| *edge >= needed)
                .unwrap_or(2048)
        };
        let (mut fine_bytes, mut pow2_bytes, mut old_bytes) = (0u64, 0u64, 0u64);
        for needed in (1..=2048).step_by(7) {
            let fine = pick(&EDGES, needed) as u64;
            assert!(fine >= u64::from(needed));
            assert!(fine <= u64::from(pick(&pow2, needed)));
            fine_bytes += fine * fine;
            let p2 = pick(&pow2, needed) as u64;
            pow2_bytes += p2 * p2;
            let o7 = pick(&old, needed) as u64;
            old_bytes += o7 * o7;
        }
        println!(
            "PERF|edge_buckets_analytic|0|fine_vs_pow2_bytes={:.3} fine_vs_old7_bytes={:.3} buckets={}",
            fine_bytes as f64 / pow2_bytes as f64,
            fine_bytes as f64 / old_bytes as f64,
            EDGES.len()
        );
        assert!(fine_bytes < pow2_bytes);
        assert!(fine_bytes <= old_bytes);
    }

    #[test]
    #[ignore = "perf ablation: ImageIO vs software decode across JPEG/PNG/WebP and blur levels"]
    fn perf_artwork_decode_backend() {
        let dir = TempDir::new("decode-backend");
        let sizes = [(1024u32, 768u32), (2048, 1536), (3000, 2000)];
        let edges = [256u32, 512, 1024];

        for (idx, &(w, h)) in sizes.iter().enumerate() {
            let seed = 100 + idx as u64;
            let jpg_path = dir.join(format!("cover_{w}x{h}.jpg"));
            let png_path = dir.join(format!("cover_{w}x{h}.png"));
            let webp_path = dir.join(format!("cover_{w}x{h}.webp"));
            let jpg_len = write_jpeg(&jpg_path, w, h, seed, 88);
            let png_len = write_png(&png_path, w, h, seed + 10, true);
            let webp_len = write_webp(&webp_path, w, h, seed + 20);

            let n_reps = if w * h > 2_000_000 {
                reps(5, 3)
            } else {
                reps(9, 3)
            };

            for (fmt, path, file_bytes) in [
                ("jpeg", jpg_path.as_path(), jpg_len),
                ("png", png_path.as_path(), png_len),
                ("webp", webp_path.as_path(), webp_len),
            ] {
                for &edge in &edges {
                    if edge > w.max(h) {
                        continue;
                    }
                    let group = format!("decode_backend_{fmt}_{w}x{h}_e{edge}");
                    let params = serde_json::json!({
                        "format": fmt,
                        "width": w,
                        "height": h,
                        "edge": edge,
                        "blur": 0,
                    });

                    // Baseline: software decode
                    let mut sw_bytes = 0usize;
                    let sw_samples = measure_us(1, n_reps, || {
                        let img = decode_software(black_box(path), black_box(edge), 0)
                            .expect("software decode");
                        sw_bytes = render_image_bytes(&img);
                        img
                    });
                    PerfRecord::from_samples(
                        "artwork",
                        format!("decode_{fmt}_{w}x{h}_e{edge}__software"),
                        &group,
                        "software",
                        true,
                        params.clone(),
                        "us",
                        sw_samples,
                        serde_json::json!({
                            "decoded_bytes": sw_bytes,
                            "file_bytes": file_bytes,
                        }),
                    )
                    .emit(&format!(
                        "group={group} variant=software bytes={sw_bytes} file_bytes={file_bytes}"
                    ));

                    // Optimized: macOS ImageIO direct-thumbnail decode
                    #[cfg(target_os = "macos")]
                    {
                        if super::macos_decode::decode_imageio(path, edge, 0).is_some() {
                            let mut io_bytes = 0usize;
                            let io_samples = measure_us(1, n_reps, || {
                                let img = super::macos_decode::decode_imageio(
                                    black_box(path),
                                    black_box(edge),
                                    0,
                                )
                                .expect("imageio decode");
                                io_bytes = render_image_bytes(&img);
                                img
                            });
                            PerfRecord::from_samples(
                                "artwork",
                                format!("decode_{fmt}_{w}x{h}_e{edge}__imageio"),
                                &group,
                                "imageio",
                                false,
                                params.clone(),
                                "us",
                                io_samples,
                                serde_json::json!({
                                    "decoded_bytes": io_bytes,
                                    "file_bytes": file_bytes,
                                }),
                            )
                            .emit(&format!(
                                "group={group} variant=imageio bytes={io_bytes} file_bytes={file_bytes}"
                            ));
                        } else {
                            PerfRecord::skipped(
                                "artwork",
                                format!("decode_{fmt}_{w}x{h}_e{edge}__imageio"),
                                &group,
                                "imageio",
                                false,
                                params.clone(),
                                "us",
                                "imageio_unsupported_format",
                            )
                            .emit(&format!("group={group} variant=imageio skipped=true"));
                        }
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        PerfRecord::skipped(
                            "artwork",
                            format!("decode_{fmt}_{w}x{h}_e{edge}__imageio"),
                            &group,
                            "imageio",
                            false,
                            params.clone(),
                            "us",
                            "non_macos",
                        )
                        .emit(&format!("group={group} variant=imageio skipped=non_macos"));
                    }

                    // Production dispatched decode (format + scale gated ImageIO vs software)
                    let mut disp_bytes = 0usize;
                    let disp_samples = measure_us(1, n_reps, || {
                        let img = decode(black_box(path), black_box(edge), 0)
                            .expect("dispatched decode");
                        disp_bytes = render_image_bytes(&img);
                        img
                    });
                    PerfRecord::from_samples(
                        "artwork",
                        format!("decode_{fmt}_{w}x{h}_e{edge}__dispatched"),
                        &group,
                        "dispatched",
                        false,
                        params,
                        "us",
                        disp_samples,
                        serde_json::json!({
                            "decoded_bytes": disp_bytes,
                            "file_bytes": file_bytes,
                        }),
                    )
                    .emit(&format!(
                        "group={group} variant=dispatched bytes={disp_bytes} file_bytes={file_bytes}"
                    ));
                }
            }
        }

        // JPEG 1024x768 blur levels 0..=4 at BLUR_EDGE (384).
        let blur_jpg = dir.join("blur_1024x768.jpg");
        let blur_len = write_jpeg(&blur_jpg, 1024, 768, 777, 88);
        let blur_reps = reps(9, 3);
        for blur in 0u8..=4 {
            let group = format!("decode_backend_blur{blur}_jpeg_1024x768_e{BLUR_EDGE}");
            let params = serde_json::json!({
                "format": "jpeg",
                "width": 1024,
                "height": 768,
                "edge": BLUR_EDGE,
                "blur": blur,
            });
            let mut sw_bytes = 0usize;
            let sw_samples = measure_us(1, blur_reps, || {
                let img = decode_software(black_box(blur_jpg.as_path()), BLUR_EDGE, blur)
                    .expect("software blur decode");
                sw_bytes = render_image_bytes(&img);
                img
            });
            PerfRecord::from_samples(
                "artwork",
                format!("decode_blur{blur}_jpeg_1024x768_e{BLUR_EDGE}__software"),
                &group,
                "software",
                true,
                params.clone(),
                "us",
                sw_samples,
                serde_json::json!({
                    "decoded_bytes": sw_bytes,
                    "file_bytes": blur_len,
                }),
            )
            .emit(&format!("group={group} variant=software blur={blur}"));

            #[cfg(target_os = "macos")]
            {
                let mut io_bytes = 0usize;
                let io_samples = measure_us(1, blur_reps, || {
                    let img = super::macos_decode::decode_imageio(
                        black_box(blur_jpg.as_path()),
                        BLUR_EDGE,
                        blur,
                    )
                    .expect("imageio blur decode");
                    io_bytes = render_image_bytes(&img);
                    img
                });
                PerfRecord::from_samples(
                    "artwork",
                    format!("decode_blur{blur}_jpeg_1024x768_e{BLUR_EDGE}__imageio"),
                    &group,
                    "imageio",
                    false,
                    params.clone(),
                    "us",
                    io_samples,
                    serde_json::json!({
                        "decoded_bytes": io_bytes,
                        "file_bytes": blur_len,
                    }),
                )
                .emit(&format!("group={group} variant=imageio blur={blur}"));
            }
            #[cfg(not(target_os = "macos"))]
            {
                PerfRecord::skipped(
                    "artwork",
                    format!("decode_blur{blur}_jpeg_1024x768_e{BLUR_EDGE}__imageio"),
                    &group,
                    "imageio",
                    false,
                    params.clone(),
                    "us",
                    "non_macos",
                )
                .emit(&format!("group={group} variant=imageio skipped=non_macos"));
            }

            let mut disp_bytes = 0usize;
            let disp_samples = measure_us(1, blur_reps, || {
                let img = decode(black_box(blur_jpg.as_path()), BLUR_EDGE, blur)
                    .expect("dispatched blur decode");
                disp_bytes = render_image_bytes(&img);
                img
            });
            PerfRecord::from_samples(
                "artwork",
                format!("decode_blur{blur}_jpeg_1024x768_e{BLUR_EDGE}__dispatched"),
                &group,
                "dispatched",
                false,
                params,
                "us",
                disp_samples,
                serde_json::json!({
                    "decoded_bytes": disp_bytes,
                    "file_bytes": blur_len,
                }),
            )
            .emit(&format!("group={group} variant=dispatched blur={blur}"));
        }
    }

    #[test]
    #[ignore = "perf ablation: fine 13-bucket EDGES ladder vs pow2 and old7"]
    fn perf_artwork_edge_ladder() {
        let pow2: &[u32] = &[128, 256, 512, 1024, 2048];
        let old7: &[u32] = &[128, 256, 512, 768, 1024, 1536, 2048];
        let fine13: &[u32] = &EDGES;

        // 1. Analytic byte ratio over needed edges 1..=2048 step 7.
        let sum_sq = |ladder: &[u32]| -> f64 {
            (1..=2048u32)
                .step_by(7)
                .map(|needed| {
                    let e = f64::from(pick_ladder(ladder, needed as f32));
                    e * e
                })
                .sum()
        };
        let pow2_sq = sum_sq(pow2);
        for (variant, ladder, is_base) in [
            ("pow2", pow2, true),
            ("old7", old7, false),
            ("fine13", fine13, false),
        ] {
            let ratio = sum_sq(ladder) / pow2_sq;
            PerfRecord::from_samples(
                "artwork",
                format!("edge_ladder_analytic__{variant}"),
                "edge_ladder_analytic_bytes",
                variant,
                is_base,
                serde_json::json!({"buckets": ladder.len()}),
                "ratio",
                vec![ratio],
                serde_json::json!({"buckets": ladder.len()}),
            )
            .emit(&format!("ratio={ratio:.4} buckets={}", ladder.len()));
        }

        // 2. Real Retina cover sizes (110..320pt @2x + 600pt hero @2x) on a 2048x1536 JPEG.
        let dir = TempDir::new("edge-ladder");
        let jpg_path = dir.join("cover_2048x1536.jpg");
        let file_bytes = write_jpeg(&jpg_path, 2048, 1536, 303, 88);
        let slots: [(f32, f32, f32); 6] = [
            (110.0, 165.0, 2.0),
            (140.0, 210.0, 2.0),
            (180.0, 270.0, 2.0),
            (240.0, 360.0, 2.0),
            (320.0, 480.0, 2.0),
            (600.0, 338.0, 2.0),
        ];
        let n_reps = reps(7, 3);
        for (variant, ladder, is_base) in [
            ("pow2", pow2, true),
            ("old7", old7, false),
            ("fine13", fine13, false),
        ] {
            let chosen_edges: Vec<u32> = slots
                .iter()
                .map(|&(w, h, scale)| pick_ladder(ladder, w.max(h) * scale))
                .collect();
            let mut total_bytes = 0usize;
            let samples = measure_us(1, n_reps, || {
                let mut sum = 0usize;
                for &edge in &chosen_edges {
                    let img = decode(black_box(jpg_path.as_path()), black_box(edge), 0)
                        .expect("ladder decode");
                    sum += render_image_bytes(&img);
                    black_box(img);
                }
                total_bytes = sum;
                sum
            });
            PerfRecord::from_samples(
                "artwork",
                format!("edge_ladder_retina_bytes__{variant}"),
                "edge_ladder_retina_bytes",
                variant,
                is_base,
                serde_json::json!({"slots": slots.len(), "edges": chosen_edges}),
                "bytes",
                vec![total_bytes as f64],
                serde_json::json!({
                    "decoded_bytes": total_bytes,
                    "decoded_mib": total_bytes as f64 / 1_048_576.0,
                    "buckets": ladder.len(),
                }),
            )
            .emit(&format!("bytes={total_bytes} edges={chosen_edges:?}"));

            PerfRecord::from_samples(
                "artwork",
                format!("edge_ladder_retina_decode__{variant}"),
                "edge_ladder_retina_decode",
                variant,
                is_base,
                serde_json::json!({"slots": slots.len(), "edges": chosen_edges}),
                "us",
                samples,
                serde_json::json!({
                    "decoded_bytes": total_bytes,
                    "file_bytes": file_bytes,
                    "buckets": ladder.len(),
                }),
            )
            .emit(&format!("bytes={total_bytes} edges={chosen_edges:?}"));
        }
    }

    #[test]
    #[ignore = "perf ablation: eviction sort cost + 200-cover scroll-back budget tradeoff"]
    fn perf_artwork_eviction_scrollback() {
        // (a) Static 256 x 1 MiB eviction sort across budgets.
        let frame = 20u64;
        let mut entries: HashMap<Key, Entry> = HashMap::new();
        let mut total = 0usize;
        for i in 0..256usize {
            let key = perf_key(&format!("/covers/c{i}.png"), 512);
            let seen_frame = if i % 4 == 0 { frame } else { frame - 10 };
            let visible_frame = if i % 4 == 0 { frame } else { 0 };
            entries.insert(
                key,
                perf_entry(1024 * 1024, i as u64, seen_frame, visible_frame),
            );
            total += 1024 * 1024;
        }
        let sort_reps = reps(21, 5);
        for &(label, budget, is_base) in &[
            ("96MiB", 96 * 1024 * 1024usize, true),
            ("56MiB", 56 * 1024 * 1024, false),
            ("40MiB", 40 * 1024 * 1024, false),
            ("24MiB", 24 * 1024 * 1024, false),
        ] {
            let mut evicted = 0usize;
            let mut retained = 0usize;
            let samples = measure_us(2, sort_reps, || {
                let keys = eviction_keys_with_budget(
                    black_box(&entries),
                    black_box(total),
                    black_box(budget),
                    frame,
                );
                evicted = keys.len();
                retained = total
                    - keys
                        .iter()
                        .map(|k| entries.get(k).map_or(0, |e| e.bytes))
                        .sum::<usize>();
                keys
            });
            let retained_mib = retained as f64 / 1_048_576.0;
            PerfRecord::from_samples(
                "artwork",
                format!("eviction_sort_256x1mib__{label}"),
                "eviction_sort_256x1mib",
                label,
                is_base,
                serde_json::json!({"budget_mib": budget / 1_048_576, "population": 256}),
                "us",
                samples,
                serde_json::json!({
                    "evicted": evicted,
                    "retained_mib": retained_mib,
                    "entries_cap": CACHE_ENTRIES,
                    "prod_concurrency": production_decode_concurrency(),
                }),
            )
            .emit(&format!(
                "evicted={evicted} retained_mib={retained_mib:.1} entries_cap={CACHE_ENTRIES}"
            ));
        }

        // (b) Deterministic 200-cover scroll-down (0->200) + scroll-back (200->0) + bounce trace.
        // Price re-decodes using actual measured JPEG 512px decode time on this machine.
        let dir = TempDir::new("scrollback-price");
        let sample_jpg = dir.join("price_2048x1536.jpg");
        write_jpeg(&sample_jpg, 2048, 1536, 909, 88);
        let decode_samples = measure_us(1, reps(9, 3), || {
            decode(black_box(sample_jpg.as_path()), 512, 0).expect("jpeg 512 decode")
        });
        let jpeg_512_us = crate::perf_harness::SummaryStats::compute(&decode_samples).median;
        let jpeg_512_ms = jpeg_512_us / 1000.0;

        const TOTAL_COVERS: usize = 200;
        const VISIBLE_COUNT: usize = 20;
        const PREFETCH_AHEAD: usize = 8;
        const PREFETCH_BEHIND: usize = 8;
        const COVER_BYTES: usize = 768 * 1024; // ~0.75 MiB per decoded Retina cover

        let mut trace_starts: Vec<usize> = Vec::new();
        let max_start = TOTAL_COVERS - VISIBLE_COUNT;
        // Down 0 -> 180
        for s in (0..=max_start).step_by(4) {
            trace_starts.push(s);
        }
        // Back 180 -> 0
        for s in (0..=max_start).rev().step_by(4) {
            trace_starts.push(s);
        }
        // Bounce 0 -> 80 -> 0
        for s in (0..=80usize).step_by(4) {
            trace_starts.push(s);
        }
        for s in (0..=80usize).rev().step_by(4) {
            trace_starts.push(s);
        }
        let keys: Vec<Key> = (0..TOTAL_COVERS)
            .map(|i| perf_key(&format!("/library/cover_{i:03}.jpg"), 512))
            .collect();

        for &(label, budget_mib, entries_cap, is_base) in &[
            ("96MiB_192", 96usize, 192usize, true),
            ("56MiB_192", 56, 192, false),
            ("40MiB_128", 40, 128, false),
            ("24MiB_128", 24, 128, false),
        ] {
            let budget = budget_mib * 1024 * 1024;
            let mut cache_entries: HashMap<Key, Entry> = HashMap::new();
            let mut cache_bytes = 0usize;
            let mut clock = 0u64;
            let mut seen_ever = vec![false; TOTAL_COVERS];
            let mut visible_requests = 0u64;
            let mut visible_hits = 0u64;
            let mut redecode_count = 0u64;
            let mut total_evictions = 0u64;
            let mut peak_retained_bytes = 0usize;
            let mut visible_flicker_evictions = 0u64;

            for (step_idx, &start) in trace_starts.iter().enumerate() {
                let cur_frame = (step_idx as u64) + 1;
                let vis_end = (start + VISIBLE_COUNT).min(TOTAL_COVERS);

                // 1. Visible covers
                for i in start..vis_end {
                    visible_requests += 1;
                    clock += 1;
                    let k = &keys[i];
                    if let Some(entry) = cache_entries.get_mut(k) {
                        visible_hits += 1;
                        entry.touched = clock;
                        entry.seen_frame = cur_frame;
                        entry.visible_frame = cur_frame;
                    } else {
                        if seen_ever[i] {
                            redecode_count += 1;
                        }
                        seen_ever[i] = true;
                        cache_entries.insert(
                            k.clone(),
                            perf_entry(COVER_BYTES, clock, cur_frame, cur_frame),
                        );
                        cache_bytes += COVER_BYTES;
                        let evicted = eviction_keys_with_limits(
                            &cache_entries,
                            cache_bytes,
                            budget,
                            entries_cap,
                            cur_frame,
                        );
                        for ek in evicted {
                            if let Some(removed) = cache_entries.remove(&ek) {
                                if removed.visible_frame == cur_frame {
                                    visible_flicker_evictions += 1;
                                }
                                cache_bytes = cache_bytes.saturating_sub(removed.bytes);
                                total_evictions += 1;
                            }
                        }
                    }
                    peak_retained_bytes = peak_retained_bytes.max(cache_bytes);
                }

                // 2. Prefetch margin (behind + ahead)
                let pre_lo = start.saturating_sub(PREFETCH_BEHIND);
                let pre_hi = (vis_end + PREFETCH_AHEAD).min(TOTAL_COVERS);
                for i in (pre_lo..start).chain(vis_end..pre_hi) {
                    clock += 1;
                    let k = &keys[i];
                    if let Some(entry) = cache_entries.get_mut(k) {
                        entry.touched = clock;
                        entry.seen_frame = cur_frame;
                    } else {
                        let working_set: usize = cache_entries
                            .values()
                            .filter(|e| e.seen_frame == cur_frame)
                            .map(|e| e.bytes)
                            .sum();
                        if cache_bytes >= budget && working_set >= budget {
                            continue;
                        }
                        if seen_ever[i] {
                            redecode_count += 1;
                        }
                        seen_ever[i] = true;
                        cache_entries
                            .insert(k.clone(), perf_entry(COVER_BYTES, clock, cur_frame, 0));
                        cache_bytes += COVER_BYTES;
                        let evicted = eviction_keys_with_limits(
                            &cache_entries,
                            cache_bytes,
                            budget,
                            entries_cap,
                            cur_frame,
                        );
                        for ek in evicted {
                            if let Some(removed) = cache_entries.remove(&ek) {
                                if removed.visible_frame == cur_frame {
                                    visible_flicker_evictions += 1;
                                }
                                cache_bytes = cache_bytes.saturating_sub(removed.bytes);
                                total_evictions += 1;
                            }
                        }
                    }
                    peak_retained_bytes = peak_retained_bytes.max(cache_bytes);
                }
            }

            assert_eq!(
                visible_flicker_evictions, 0,
                "active visible covers must never be evicted under {label}"
            );
            let hit_rate = visible_hits as f64 / visible_requests.max(1) as f64;
            let peak_retained_mib = peak_retained_bytes as f64 / 1_048_576.0;
            let redecode_ms = redecode_count as f64 * jpeg_512_ms;
            let params = serde_json::json!({
                "budget_mib": budget_mib,
                "entries_cap": entries_cap,
                "covers": TOTAL_COVERS,
                "frames": trace_starts.len(),
            });
            let extra = serde_json::json!({
                "hit_rate": hit_rate,
                "evictions": total_evictions,
                "peak_retained_mib": peak_retained_mib,
                "visible_flicker_evictions": visible_flicker_evictions,
                "redecode_count": redecode_count,
                "redecode_ms": redecode_ms,
                "jpeg_512_us": jpeg_512_us,
            });

            PerfRecord::from_samples(
                "artwork",
                format!("eviction_scrollback_redecodes__{label}"),
                "eviction_scrollback_redecodes",
                label,
                is_base,
                params.clone(),
                "count",
                vec![redecode_count as f64],
                extra.clone(),
            )
            .emit(&format!(
                "redecodes={redecode_count} hit_rate={hit_rate:.3} peak_mib={peak_retained_mib:.1}"
            ));

            PerfRecord::from_samples(
                "artwork",
                format!("eviction_scrollback_redecode_ms__{label}"),
                "eviction_scrollback_redecode_ms",
                label,
                is_base,
                params.clone(),
                "ms",
                vec![redecode_ms],
                extra.clone(),
            )
            .emit(&format!(
                "redecode_ms={redecode_ms:.1} redecodes={redecode_count}"
            ));

            PerfRecord::from_samples(
                "artwork",
                format!("eviction_scrollback_peak_ram__{label}"),
                "eviction_scrollback_peak_ram",
                label,
                is_base,
                params,
                "mib",
                vec![peak_retained_mib],
                extra,
            )
            .emit(&format!("peak_mib={peak_retained_mib:.1}"));
        }
    }

    #[test]
    #[ignore = "perf ablation: real ArtworkCache::fallback_image and supersede slot_index vs linear scan"]
    fn perf_artwork_slot_index() {
        let img = stub_image();
        for &n_originals in &[128usize, 1000] {
            let build_cache = |indexed: bool| -> (ArtworkCache, Vec<PathBuf>) {
                let mut cache = empty_cache();
                cache.frame = 10;
                let mut originals = Vec::with_capacity(n_originals);
                for i in 0..n_originals {
                    let original = PathBuf::from(format!("/covers/game_{i:04}.jpg"));
                    originals.push(original.clone());
                    for &(edge, resolved_suffix) in &[(512u32, "orig"), (768, "x2")] {
                        let key = Key {
                            original: original.clone(),
                            upscale_variant: true,
                            resolved: PathBuf::from(format!(
                                "/covers/game_{i:04}_{resolved_suffix}.jpg"
                            )),
                            edge,
                            blur: 0,
                            length: 100 + u64::from(edge),
                            modified_ns: 1,
                        };
                        cache.index_insert(&key);
                        cache.entries.insert(
                            key,
                            Entry {
                                image: Some(Arc::clone(&img)),
                                finished: true,
                                bytes: 64,
                                touched: i as u64,
                                seen_frame: 10,
                                visible_frame: 0,
                                waiters: HashSet::new(),
                            },
                        );
                    }
                }
                if !indexed {
                    // Force production linear-scan fallback branch inside fallback_image / supersede.
                    cache.slot_indexed_count = 0;
                } else {
                    assert_eq!(cache.slot_indexed_count, cache.entries.len());
                }
                (cache, originals)
            };

            let queries_count = 1000usize;
            let fb_group = format!("slot_index_fallback_n{n_originals}");
            let fb_reps = if n_originals >= 1000 {
                reps(9, 3)
            } else {
                reps(21, 5)
            };
            for &(variant, indexed, is_base) in
                &[("linear_scan", false, true), ("slot_index", true, false)]
            {
                let (mut cache, originals) = build_cache(indexed);
                let samples = measure_us(1, fb_reps, || {
                    let mut hits = 0usize;
                    for q in 0..queries_count {
                        let p = &originals[q % originals.len()];
                        if cache.fallback_image(black_box(p.as_path()), true, 640, 0).is_some() {
                            hits += 1;
                        }
                    }
                    hits
                });
                PerfRecord::from_samples(
                    "artwork",
                    format!("slot_index_fallback_n{n_originals}__{variant}"),
                    &fb_group,
                    variant,
                    is_base,
                    serde_json::json!({
                        "originals": n_originals,
                        "entries": cache.entries.len(),
                        "queries": queries_count,
                    }),
                    "us",
                    samples,
                    serde_json::json!({"entries": cache.entries.len()}),
                )
                .emit(&format!(
                    "originals={n_originals} entries={} variant={variant}",
                    cache.entries.len()
                ));
            }

            // Exercise real ArtworkCache::supersede() with setup excluded from timed region.
            let sup_group = format!("slot_index_supersede_n{n_originals}");
            let sup_queries = 100usize;
            let sup_reps = if n_originals >= 1000 {
                reps(9, 3)
            } else {
                reps(21, 5)
            };
            for &(variant, indexed, is_base) in
                &[("linear_scan", false, true), ("slot_index", true, false)]
            {
                let samples = measure_us_with_setup(
                    1,
                    sup_reps,
                    || {
                        let (cache, originals) = build_cache(indexed);
                        let replacements: Vec<Key> = (0..sup_queries)
                            .map(|q| {
                                let p = &originals[q % originals.len()];
                                Key {
                                    original: p.clone(),
                                    upscale_variant: true,
                                    resolved: PathBuf::from(format!("/covers/upgraded_{q}.png")),
                                    edge: 512,
                                    blur: 0,
                                    length: 9999,
                                    modified_ns: 9999,
                                }
                            })
                            .collect();
                        (cache, replacements)
                    },
                    |(mut cache, replacements)| {
                        let mut released = 0usize;
                        for k in &replacements {
                            released += cache.supersede(black_box(k)).len();
                        }
                        released
                    },
                );
                PerfRecord::from_samples(
                    "artwork",
                    format!("slot_index_supersede_n{n_originals}__{variant}"),
                    &sup_group,
                    variant,
                    is_base,
                    serde_json::json!({
                        "originals": n_originals,
                        "entries": n_originals * 2,
                        "queries": sup_queries,
                    }),
                    "us",
                    samples,
                    serde_json::json!({"entries": n_originals * 2}),
                )
                .emit(&format!(
                    "originals={n_originals} queries={sup_queries} variant={variant}"
                ));
            }
        }
    }

    #[test]
    #[ignore = "perf ablation: cached_fingerprint 2s TTL cache vs uncached fs::metadata"]
    fn perf_artwork_fingerprint_cache() {
        let dir = TempDir::new("fingerprint-cache");
        let files: Vec<PathBuf> = (0..100usize)
            .map(|i| {
                let p = dir.join(format!("f{i:03}.jpg"));
                std::fs::write(&p, vec![(i & 0xff) as u8; 1024 + i * 17]).unwrap();
                p
            })
            .collect();
        let n_reps = reps(21, 5);
        let group = "artwork_fingerprint_100_lookups";
        let params = serde_json::json!({"files": files.len()});

        let uncached_samples = measure_us(2, n_reps, || {
            let mut acc = 0u64;
            for p in &files {
                let (len, mtime) = fingerprint(black_box(p.as_path()));
                acc = acc.wrapping_add(len).wrapping_add(mtime as u64);
            }
            acc
        });
        PerfRecord::from_samples(
            "artwork",
            "fingerprint_100__uncached_stat",
            group,
            "uncached_stat",
            true,
            params.clone(),
            "us",
            uncached_samples,
            serde_json::json!({"files": files.len()}),
        )
        .emit("variant=uncached_stat files=100");

        let mut cache = empty_cache();
        for p in &files {
            black_box(cache.cached_fingerprint(p));
        }
        let cached_samples = measure_us(2, n_reps, || {
            let mut acc = 0u64;
            for p in &files {
                let (len, mtime) = cache.cached_fingerprint(black_box(p.as_path()));
                acc = acc.wrapping_add(len).wrapping_add(mtime as u64);
            }
            acc
        });
        PerfRecord::from_samples(
            "artwork",
            "fingerprint_100__ttl_cache",
            group,
            "ttl_cache",
            false,
            params,
            "us",
            cached_samples,
            serde_json::json!({"files": files.len(), "ttl_secs": 2}),
        )
        .emit("variant=ttl_cache files=100");
    }

    #[test]
    #[ignore = "perf ablation: two-tier visible-first prefetch queue vs single FIFO queue"]
    fn perf_artwork_prefetch_queue() {
        let n_reps = reps(21, 5);
        let view = EntityId::from(99);
        let stale_count = 16usize;
        let visible_count = 8usize;
        let up_prefetch_count = 4usize;

        // Baseline: single FIFO queue (no visible preemption, no stale-frame pruning).
        let mut fifo_wait_jobs = 0usize;
        let fifo_samples = measure_us_with_setup(
            2,
            n_reps,
            || {
                let mut q: VecDeque<Key> = VecDeque::new();
                for i in 0..stale_count {
                    q.push_back(perf_key(&format!("/stale/s{i}.jpg"), 512));
                }
                for i in 0..MAX_PREFETCH_QUEUED {
                    q.push_back(perf_key(&format!("/prefetch/p{i}.jpg"), 512));
                }
                for i in 0..visible_count {
                    q.push_back(perf_key(&format!("/visible/v{i}.jpg"), 512));
                }
                for i in 0..up_prefetch_count {
                    q.push_back(perf_key(&format!("/up_prefetch/u{i}.jpg"), 512));
                }
                q
            },
            |mut q| {
                let mut drained = Vec::with_capacity(q.len());
                while let Some(k) = q.pop_front() {
                    drained.push(k);
                }
                fifo_wait_jobs = drained
                    .iter()
                    .position(|k| k.original.starts_with(Path::new("/visible")))
                    .unwrap_or(drained.len());
                drained.len()
            },
        );

        // Optimized: production two-tier ArtworkCache (visible preemption + front upward push + stale pruning).
        let mut prod_wait_jobs = 0usize;
        let mut prod_stale_pruned = 0usize;
        let mut prod_up_before_down = false;
        let prod_samples = measure_us_with_setup(
            2,
            n_reps,
            || {
                let mut cache = empty_cache();
                // Frame 2: enqueue stale jobs that scroll out of view by frame 5.
                cache.frame = 2;
                for i in 0..stale_count {
                    let key = perf_key(&format!("/stale/s{i}.jpg"), 512);
                    assert!(cache.enqueue_with_priority(key, Some(view), true));
                }
                // Frame 5: current viewport + downward prefetch + upward front prefetch.
                cache.frame = 5;
                for i in 0..(MAX_PREFETCH_QUEUED - up_prefetch_count) {
                    let key = perf_key(&format!("/prefetch/p{i}.jpg"), 512);
                    assert!(cache.enqueue_prefetch(key, false));
                }
                for i in 0..up_prefetch_count {
                    let key = perf_key(&format!("/up_prefetch/u{i}.jpg"), 512);
                    assert!(cache.enqueue_prefetch(key, true));
                }
                for i in 0..visible_count {
                    let key = perf_key(&format!("/visible/v{i}.jpg"), 512);
                    assert!(cache.enqueue_with_priority(key, Some(view), true));
                }
                cache
            },
            |mut cache| {
                let mut drained = Vec::new();
                while let Some(key) = cache.next_job() {
                    drained.push(key);
                }
                prod_wait_jobs = drained
                    .iter()
                    .position(|k| k.original.starts_with(Path::new("/visible")))
                    .unwrap_or(drained.len());
                let first_up = drained
                    .iter()
                    .position(|k| k.original.starts_with(Path::new("/up_prefetch")));
                let first_down = drained
                    .iter()
                    .position(|k| k.original.starts_with(Path::new("/prefetch")));
                prod_up_before_down =
                    matches!((first_up, first_down), (Some(u), Some(d)) if u < d);
                prod_stale_pruned = stale_count
                    - drained
                        .iter()
                        .filter(|k| k.original.starts_with(Path::new("/stale")))
                        .count();
                drained.len()
            },
        );
        assert_eq!(prod_wait_jobs, 0, "visible jobs must drain immediately first");
        assert_eq!(prod_stale_pruned, stale_count, "all stale jobs must be pruned");
        assert!(prod_up_before_down, "upward front-pushed prefetches must precede older ones");

        let params = serde_json::json!({
            "stale": stale_count,
            "prefetch": MAX_PREFETCH_QUEUED,
            "visible": visible_count,
        });
        PerfRecord::from_samples(
            "artwork",
            "prefetch_queue_drain__single_fifo",
            "artwork_prefetch_queue_drain",
            "single_fifo",
            true,
            params.clone(),
            "us",
            fifo_samples,
            serde_json::json!({
                "visible_wait_jobs": fifo_wait_jobs,
                "stale_pruned": 0,
            }),
        )
        .emit(&format!("visible_wait_jobs={fifo_wait_jobs} stale_pruned=0"));

        PerfRecord::from_samples(
            "artwork",
            "prefetch_queue_drain__two_tier_priority",
            "artwork_prefetch_queue_drain",
            "two_tier_priority",
            false,
            params.clone(),
            "us",
            prod_samples,
            serde_json::json!({
                "visible_wait_jobs": prod_wait_jobs,
                "stale_pruned": prod_stale_pruned,
                "up_before_down": prod_up_before_down,
            }),
        )
        .emit(&format!(
            "visible_wait_jobs={prod_wait_jobs} stale_pruned={prod_stale_pruned}"
        ));

        // Direct head-of-line blocking metric (jobs ahead of first visible cover).
        PerfRecord::from_samples(
            "artwork",
            "prefetch_visible_wait__single_fifo",
            "artwork_prefetch_visible_wait",
            "single_fifo",
            true,
            params.clone(),
            "count",
            vec![fifo_wait_jobs as f64],
            serde_json::json!({"stale_pruned": 0}),
        )
        .emit(&format!("visible_wait_jobs={fifo_wait_jobs}"));

        PerfRecord::from_samples(
            "artwork",
            "prefetch_visible_wait__two_tier_priority",
            "artwork_prefetch_visible_wait",
            "two_tier_priority",
            false,
            params,
            "count",
            vec![prod_wait_jobs as f64],
            serde_json::json!({"stale_pruned": prod_stale_pruned}),
        )
        .emit(&format!("visible_wait_jobs={prod_wait_jobs}"));
    }

    #[test]
    #[ignore = "perf ablation: parallel decode throughput across 1..8 workers for JPEG and PNG"]
    fn perf_artwork_decode_parallelism() {
        let dir = TempDir::new("decode-parallel");
        const COVERS: usize = 36;
        let jpeg_files: Vec<PathBuf> = (0..COVERS)
            .map(|i| {
                let p = dir.join(format!("cov_{i:02}.jpg"));
                write_jpeg(&p, 1024, 768, 500 + i as u64, 88);
                p
            })
            .collect();
        let png_files: Vec<PathBuf> = (0..COVERS)
            .map(|i| {
                let p = dir.join(format!("cov_{i:02}.png"));
                write_png(&p, 1024, 768, 700 + i as u64, true);
                p
            })
            .collect();

        let trials = reps(5, 3);
        let prod_conc = production_decode_concurrency();

        for (fmt, files) in [("jpeg", &jpeg_files), ("png", &png_files)] {
            let group = format!("decode_parallel_{fmt}_36x1024x768");
            for &workers in &[1usize, 2, 3, 4, 6, 8] {
                let run_once = || {
                    let next = Arc::new(AtomicUsize::new(0));
                    let t0 = Instant::now();
                    std::thread::scope(|scope| {
                        for _ in 0..workers {
                            let next = Arc::clone(&next);
                            let files = files.as_slice();
                            scope.spawn(move || loop {
                                let i = next.fetch_add(1, Ordering::SeqCst);
                                if i >= files.len() {
                                    break;
                                }
                                black_box(decode(black_box(&files[i]), 512, 0));
                            });
                        }
                    });
                    t0.elapsed().as_secs_f64() * 1_000_000.0
                };
                // Warmup 1 pass before recording every trial sample (no `.max()` distortion).
                black_box(run_once());
                let mut samples = Vec::with_capacity(trials);
                for _ in 0..trials {
                    samples.push(run_once());
                }
                let med_us = crate::perf_harness::SummaryStats::compute(&samples).median;
                let covers_per_sec = COVERS as f64 / (med_us / 1_000_000.0).max(1e-9);
                PerfRecord::from_samples(
                    "artwork",
                    format!("decode_parallel_{fmt}__workers_{workers}"),
                    &group,
                    format!("workers_{workers}"),
                    workers == 2,
                    serde_json::json!({
                        "format": fmt,
                        "workers": workers,
                        "covers": COVERS,
                        "edge": 512,
                    }),
                    "us",
                    samples,
                    serde_json::json!({
                        "covers_per_sec": covers_per_sec,
                        "prod_concurrency": prod_conc,
                    }),
                )
                .emit(&format!(
                    "fmt={fmt} workers={workers} covers_per_sec={covers_per_sec:.1} prod_concurrency={prod_conc}"
                ));
            }
        }
    }

    #[test]
    #[ignore = "perf ablation: coalesced pending_notify batching vs per-completion notify"]
    fn perf_artwork_notify_coalesce() {
        let n_reps = reps(21, 5);
        let view_a = EntityId::from(101);
        let view_b = EntityId::from(102);

        for &burst in &[16usize, 64] {
            let completions: Vec<EntityId> = (0..burst)
                .map(|i| if i % 8 == 0 { view_b } else { view_a })
                .collect();
            let params = serde_json::json!({"burst": burst, "views": 2});

            // Count ablation: per-completion notifies vs coalesced batch notifies.
            let mut per_count = 0usize;
            let per_samples = measure_us(2, n_reps, || {
                let mut notified = Vec::with_capacity(burst);
                for &v in black_box(&completions) {
                    // Immediate per-completion notify dispatch.
                    notified.push(v);
                }
                per_count = notified.len();
                notified
            });

            let mut coalesced_count = 0usize;
            let coalesced_samples = measure_us(2, n_reps, || {
                let mut cache = empty_cache();
                for &v in black_box(&completions) {
                    cache.pending_notify.insert(v);
                    if !cache.notify_scheduled {
                        cache.notify_scheduled = true;
                    }
                }
                cache.notify_scheduled = false;
                let notified: Vec<EntityId> = cache.pending_notify.drain().collect();
                coalesced_count = notified.len();
                notified
            });
            assert_eq!(per_count, burst);
            assert_eq!(coalesced_count, 2);

            let count_group = format!("notify_coalesce_count_burst{burst}");
            PerfRecord::from_samples(
                "artwork",
                format!("notify_coalesce_count_burst{burst}__per_completion"),
                &count_group,
                "per_completion",
                true,
                params.clone(),
                "count",
                vec![per_count as f64],
                serde_json::json!({"burst": burst, "unique_views": 2}),
            )
            .emit(&format!("notifies={per_count} burst={burst}"));

            PerfRecord::from_samples(
                "artwork",
                format!("notify_coalesce_count_burst{burst}__coalesced"),
                &count_group,
                "coalesced",
                false,
                params.clone(),
                "count",
                vec![coalesced_count as f64],
                serde_json::json!({"burst": burst, "unique_views": 2}),
            )
            .emit(&format!("notifies={coalesced_count} burst={burst}"));

            let cost_group = format!("notify_coalesce_cost_burst{burst}");
            PerfRecord::from_samples(
                "artwork",
                format!("notify_coalesce_cost_burst{burst}__per_completion"),
                &cost_group,
                "per_completion",
                true,
                params.clone(),
                "us",
                per_samples,
                serde_json::json!({"notifies": per_count}),
            )
            .emit(&format!("notifies={per_count}"));

            PerfRecord::from_samples(
                "artwork",
                format!("notify_coalesce_cost_burst{burst}__coalesced"),
                &cost_group,
                "coalesced",
                false,
                params,
                "us",
                coalesced_samples,
                serde_json::json!({"notifies": coalesced_count}),
            )
            .emit(&format!("notifies={coalesced_count}"));
        }
    }
}