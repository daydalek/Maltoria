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

fn decode_software(path: &Path, edge: u32, blur: u8) -> Option<Arc<RenderImage>> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = image::ImageReader::new(std::io::BufReader::with_capacity(64 * 1024, file))
        .with_guessed_format()
        .ok()?;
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

fn decode(path: &Path, edge: u32, blur: u8) -> Option<Arc<RenderImage>> {
    #[cfg(target_os = "macos")]
    if let Some(image) = macos_decode::decode_imageio(path, edge, blur) {
        return Some(image);
    }
    decode_software(path, edge, blur)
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
        outer.child(
            canvas(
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
                    if blur > 0 {
                        edge = edge.min(BLUR_EDGE);
                    }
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
            .size_full(),
        )
    }
}


#[cfg(test)]
mod tests {
    use super::{
        ArtworkCache, BLUR_LEVELS, CACHE_BYTES, CACHE_ENTRIES, Entry, Key, MAX_QUEUED,
        MAX_SOURCE_BYTES, blur_level, decode, eviction_keys, render_image_bytes, size_allowed,
        target_edge, visible,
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
}

// ---------------------------------------------------------------------------
// Perf ablation suite (branch test/perf-ablation-suite).
//
// Every case prints `PERF|<case>|<median_micros>|<detail>` so
// apps/whisky-gpui/tools/perf-ablation.sh can tabulate runs. Cases are
// `#[ignore]`d: normal `cargo test` stays fast and deterministic, while
// `--ignored` runs full parameter matrices for budgets, edge buckets,
// decode concurrency and the ImageIO path. See docs/perf-ablation.md.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod perf_ablation {
    // Explicit imports only: `use super::*` would re-export gpui_kit's
    // globbed `test` macro and make every #[test] below self-recursive.
    use super::{
        decode, decode_software, eviction_keys_with_budget, production_decode_concurrency,
        render_image_bytes, ArtworkCache, Entry, Key, BLUR_EDGE, CACHE_BYTES, CACHE_ENTRIES,
        EDGES, MAX_DECODES, MAX_PREFETCH_QUEUED,
    };
    use gpui_kit::EntityId;
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn report(case: &str, micros: u128, detail: String) {
        println!("PERF|{case}|{micros}|{detail}");
    }

    fn median(samples: &mut [Duration]) -> Duration {
        samples.sort_unstable();
        samples[samples.len() / 2]
    }

    fn time_median(reps: usize, mut f: impl FnMut()) -> Duration {
        let mut samples = Vec::with_capacity(reps);
        for _ in 0..reps {
            let t0 = Instant::now();
            f();
            samples.push(t0.elapsed());
        }
        median(&mut samples)
    }

    fn temp_dir(name: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "whisky-perf-{}-{}-{name}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst),
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Gradient + LCG noise: cheap to describe, but not a solid fill, so PNG
    /// decode cost is closer to a real cover than a flat colour.
    fn synth_image(width: u32, height: u32, seed: u32) -> image::RgbaImage {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        let mut next = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        };
        image::RgbaImage::from_fn(width, height, |x, y| {
            let n = next();
            image::Rgba([
                ((x * 255) / width.max(1) + u32::from(n) / 3).min(255) as u8,
                ((y * 255) / height.max(1) + u32::from(n) / 5).min(255) as u8,
                (n.wrapping_add((x ^ y) as u8)) as u8,
                255,
            ])
        })
    }

    fn write_png(path: &Path, width: u32, height: u32, seed: u32) {
        let mut bytes = std::io::Cursor::new(Vec::new());
        synth_image(width, height, seed)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(path, bytes.into_inner()).unwrap();
    }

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
            pow2_bytes += {
                let e = pick(&pow2, needed) as u64;
                e * e
            };
            old_bytes += {
                let e = pick(&old, needed) as u64;
                e * e
            };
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
    #[ignore = "perf ablation: run via apps/whisky-gpui/tools/perf-ablation.sh"]
    fn perf_decode_matrix() {
        let dir = temp_dir("decode-matrix");
        let edges = [128u32, 256, 384, 512, 768, 1024, 1536, 2048];
        for (idx, &(w, h)) in [(512u32, 512u32), (1024, 768), (2048, 1536), (3000, 2000)]
            .iter()
            .enumerate()
        {
            let path = dir.join(format!("src{idx}.png"));
            write_png(&path, w, h, idx as u32 + 1);
            let reps = if w * h > 2_000_000 { 3 } else { 9 };
            for &edge in &edges {
                if edge > w.max(h) {
                    continue;
                }
                let mut bytes_seen = 0usize;
                let dur = time_median(reps, || {
                    let img = decode(&path, edge, 0).expect("synthetic decode");
                    bytes_seen = render_image_bytes(&img);
                    std::hint::black_box(img);
                });
                report(
                    &format!("decode_png_{w}x{h}_edge{edge}"),
                    dur.as_micros(),
                    format!("bytes={bytes_seen} reps={reps}"),
                );
            }
        }
        // Blur cost at the fixed blur edge (levels 1..=4 sigma ladder).
        let path = dir.join("blur.png");
        write_png(&path, 1024, 768, 77);
        for blur in [0u8, 1, 2, 3, 4] {
            let dur = time_median(7, || {
                std::hint::black_box(decode(&path, BLUR_EDGE, blur));
            });
            report(
                &format!("decode_blur{blur}_edge{BLUR_EDGE}"),
                dur.as_micros(),
                "reps=7".into(),
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "perf ablation: macOS ImageIO vs software decode"]
    fn perf_imageio_vs_software() {
        #[cfg(target_os = "macos")]
        {
            let dir = temp_dir("imageio-vs-software");
            for (idx, &(w, h)) in [(1024u32, 768u32), (2048, 1536), (3000, 2000)]
                .iter()
                .enumerate()
            {
                let path = dir.join(format!("src{idx}.png"));
                write_png(&path, w, h, 100 + idx as u32);
                for &edge in &[256u32, 512, 1024] {
                    if edge > w.max(h) {
                        continue;
                    }
                    let d_img = time_median(5, || {
                        std::hint::black_box(super::macos_decode::decode_imageio(&path, edge, 0));
                    });
                    let d_sw = time_median(5, || {
                        std::hint::black_box(decode_software(&path, edge, 0));
                    });
                    report(
                        &format!("decode_imageio_vs_software_{w}x{h}_edge{edge}"),
                        d_img.as_micros(),
                        format!(
                            "software_micros={} ratio={:.2}",
                            d_sw.as_micros(),
                            d_sw.as_secs_f64() / d_img.as_secs_f64().max(1e-9)
                        ),
                    );
                }
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
        #[cfg(not(target_os = "macos"))]
        report("decode_imageio_vs_software", 0, "skip_non_macos".into());
    }

    #[test]
    #[ignore = "perf ablation: eviction budget matrix"]
    fn perf_eviction_budget_matrix() {
        // 256 cached 1 MiB covers: a mixed recency/visibility population.
        // Ablates CACHE_BYTES candidates (96/56/40/24 MiB) against retained
        // bytes and per-call sort cost. CACHE_ENTRIES caps the count leg.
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
        for &(label, budget) in &[
            ("96MiB", 96 * 1024 * 1024usize),
            ("56MiB", 56 * 1024 * 1024),
            ("40MiB", 40 * 1024 * 1024),
            ("24MiB", 24 * 1024 * 1024),
        ] {
            let mut evicted = 0usize;
            let mut retained = 0usize;
            let dur = time_median(21, || {
                let keys = eviction_keys_with_budget(&entries, total, budget, frame);
                evicted = keys.len();
                retained = total
                    - keys
                        .iter()
                        .map(|k| entries.get(k).map_or(0, |e| e.bytes))
                        .sum::<usize>();
                std::hint::black_box(&keys);
            });
            report(
                &format!("eviction_budget_{label}"),
                dur.as_micros(),
                format!(
                    "evicted={evicted} retained_mib={:.1} entries_cap={CACHE_ENTRIES} prod_concurrency={}",
                    retained as f64 / 1048576.0,
                    production_decode_concurrency()
                ),
            );
        }
    }

    #[test]
    #[ignore = "perf ablation: slot index lookup vs linear scan (simulated fallback)"]
    fn perf_slot_index_vs_scan() {
        // Simulates fallback_image(): slot_index bucket hit vs scanning all
        // entries for the same original. 1000 originals x 2 variants.
        let mut entries: HashMap<Key, Entry> = HashMap::new();
        let mut slot_index: HashMap<PathBuf, Vec<Key>> = HashMap::new();
        let mut originals: Vec<PathBuf> = Vec::new();
        for i in 0..1000usize {
            let original = PathBuf::from(format!("/covers/game{i}.png"));
            originals.push(original.clone());
            for variant in 0..2u32 {
                let mut key = perf_key(original.to_str().unwrap(), 512);
                key.edge = 512 + variant * 256;
                slot_index.entry(original.clone()).or_default().push(key.clone());
                entries.insert(key, perf_entry(1, 0, 0, 0));
            }
        }
        let dur_index = time_median(21, || {
            for q in &originals {
                std::hint::black_box(slot_index.get(q));
            }
        });
        let dur_scan = time_median(3, || {
            for q in &originals {
                let mut found = 0usize;
                for k in entries.keys() {
                    if &k.original == q {
                        found += 1;
                    }
                }
                std::hint::black_box(found);
            }
        });
        report(
            "slot_index_lookup_1000q",
            dur_index.as_micros(),
            format!("entries={} simulated_scan_micros={}", entries.len(), dur_scan.as_micros()),
        );
    }

    #[test]
    #[ignore = "perf ablation: prefetch queue ordering and drain cost"]
    fn perf_prefetch_ordering() {
        fn build() -> ArtworkCache {
            let mut cache = empty_cache();
            cache.frame = 5;
            let view = EntityId::from(99);
            for i in 0..MAX_PREFETCH_QUEUED {
                let key = perf_key(&format!("/prefetch/p{i}.png"), 512);
                assert!(cache.enqueue_with_priority(key, None, false));
            }
            for i in 0..8 {
                let key = perf_key(&format!("/visible/v{i}.png"), 512);
                assert!(cache.enqueue_with_priority(key, Some(view), true));
            }
            cache
        }
        let mut first_visible = true;
        let dur = time_median(21, || {
            let mut cache = build();
            let mut drained = Vec::new();
            while let Some(key) = cache.next_job() {
                drained.push(key);
            }
            first_visible = drained
                .first()
                .is_some_and(|k| k.original.starts_with(Path::new("/visible")));
            assert_eq!(drained.len(), MAX_PREFETCH_QUEUED + 8);
            std::hint::black_box(drained);
        });
        assert!(first_visible, "visible jobs must drain before prefetches");
        report(
            "prefetch_drain_order",
            dur.as_micros(),
            format!(
                "visible_first={first_visible} queued={} prefetch_cap={MAX_PREFETCH_QUEUED}",
                MAX_PREFETCH_QUEUED + 8
            ),
        );
    }

    #[test]
    #[ignore = "perf ablation: parallel decode throughput vs worker count"]
    fn perf_decode_parallelism() {
        let dir = temp_dir("decode-parallel");
        let files: Vec<PathBuf> = (0..36u32)
            .map(|i| {
                let p = dir.join(format!("cov{i}.png"));
                write_png(&p, 1024, 768, 500 + i);
                p
            })
            .collect();
        for &workers in &[1usize, 2, 3, 4, 6, 8] {
            let next = Arc::new(AtomicUsize::new(0));
            let mut elapsed = Duration::ZERO;
            for _rep in 0..3 {
                next.store(0, Ordering::SeqCst);
                let t0 = Instant::now();
                std::thread::scope(|scope| {
                    for _ in 0..workers {
                        let next = Arc::clone(&next);
                        let files = &files;
                        scope.spawn(move || loop {
                            let i = next.fetch_add(1, Ordering::SeqCst);
                            if i >= files.len() {
                                break;
                            }
                            std::hint::black_box(decode(&files[i], 512, 0));
                        });
                    }
                });
                elapsed = elapsed.max(t0.elapsed());
            }
            report(
                &format!("decode_parallel_workers{workers}"),
                elapsed.as_micros(),
                format!("covers_per_sec={:.0}", files.len() as f64 / elapsed.as_secs_f64()),
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}