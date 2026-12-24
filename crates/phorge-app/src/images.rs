//! Images: decoding (PNG, JPEG, GIF, WebP, BMP, ICO, TIFF, SVG) in the
//! background, a small texture cache shared by the image viewer and the
//! Markdown preview, and the copies sent to an AI chat.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use egui::{ColorImage, Context, TextureHandle, TextureOptions, Vec2, vec2};
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use resvg::{tiny_skia, usvg};

/// Files that open in the viewer. SVG is text: it opens in the editor.
const EXTENSIONS: [&str; 12] = [
    "png", "apng", "jpg", "jpeg", "jfif", "gif", "webp", "bmp", "dib", "ico", "tif", "tiff",
];
/// Memory one image may take once decoded.
const MAX_BYTES: u64 = 512 << 20;
/// Animations stop growing there; the frames so far still play.
const MAX_ANIMATION: usize = 160 << 20;
/// Pictures not shown for this long leave the cache.
const KEEP: f64 = 30.0;
/// How often a shown file is checked for changes, in seconds.
const RECHECK: f64 = 1.0;

fn has_extension(path: &Path, list: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| list.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

pub fn is_raster(path: &Path) -> bool {
    has_extension(path, &EXTENSIONS)
}

pub fn is_svg(path: &Path) -> bool {
    has_extension(path, &["svg"])
}

pub fn extensions() -> Vec<&'static str> {
    EXTENSIONS.iter().copied().chain(["svg"]).collect()
}

/// An image decoded to pixels.
struct Decoded {
    /// With the time each one shows, in seconds.
    frames: Vec<(RgbaImage, f32)>,
    /// The image's own size; the pixels may be fewer or, for SVG, more.
    size: [u32; 2],
    format: &'static str,
    bytes: u64,
    /// More frames than were kept.
    cut: bool,
}

impl Decoded {
    fn still(img: RgbaImage, format: &'static str, bytes: u64) -> Self {
        Self {
            size: [img.width(), img.height()],
            frames: vec![(img, 0.0)],
            format,
            bytes,
            cut: false,
        }
    }
}

fn decode(data: &[u8], name: &str, max_side: u32) -> Result<Decoded, String> {
    if is_svg(Path::new(name)) {
        return decode_svg(data, max_side);
    }
    let reader = || {
        let mut r = ImageReader::new(Cursor::new(data));
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(MAX_BYTES);
        r.limits(limits);
        r.with_guessed_format().map_err(|e| e.to_string())
    };
    let r = reader()?;
    let format = r
        .format()
        .ok_or("This is not an image Phorge can read (its content is not a known format).")?;
    let label = match format {
        ImageFormat::Png => "PNG",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::Gif => "GIF",
        ImageFormat::WebP => "WebP",
        ImageFormat::Bmp => "BMP",
        ImageFormat::Ico => "ICO",
        ImageFormat::Tiff => "TIFF",
        _ => "Image",
    };
    let bytes = data.len() as u64;
    if let Some(d) = animation(data, format, label) {
        return Ok(d);
    }
    let mut decoder = r.into_decoder().map_err(|e| e.to_string())?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) * 4 > MAX_BYTES {
        return Err(format!("This image is too large to show ({w} × {h})."));
    }
    let turn = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    // Photos are often stored sideways with a note to turn them.
    img.apply_orientation(turn);
    Ok(Decoded::still(img.into_rgba8(), label, bytes))
}

/// The frames of an animated GIF or WebP; `None` for anything else.
fn animation(data: &[u8], format: ImageFormat, label: &'static str) -> Option<Decoded> {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_BYTES);
    let frames = match format {
        ImageFormat::Gif => {
            let mut d = image::codecs::gif::GifDecoder::new(Cursor::new(data)).ok()?;
            d.set_limits(limits).ok()?;
            d.into_frames()
        }
        ImageFormat::WebP => {
            let mut d = image::codecs::webp::WebPDecoder::new(Cursor::new(data)).ok()?;
            if !d.has_animation() {
                return None;
            }
            d.set_limits(limits).ok()?;
            d.into_frames()
        }
        _ => return None,
    };
    let mut out: Vec<(RgbaImage, f32)> = Vec::new();
    let mut total = 0;
    let mut cut = false;
    for f in frames {
        // A damaged frame ends the animation, as in browsers.
        let Ok(f) = f else { break };
        let (num, den) = f.delay().numer_denom_ms();
        let secs = num as f32 / den.max(1) as f32 / 1000.0;
        // Browsers show very short delays as a tenth of a second.
        let secs = if secs < 0.015 { 0.1 } else { secs };
        let img = f.into_buffer();
        total += img.as_raw().len();
        if !out.is_empty() && total > MAX_ANIMATION {
            cut = true;
            break;
        }
        out.push((img, secs));
    }
    let first = &out.first()?.0;
    Some(Decoded {
        size: [first.width(), first.height()],
        frames: out,
        format: label,
        bytes: data.len() as u64,
        cut,
    })
}

fn decode_svg(data: &[u8], max_side: u32) -> Result<Decoded, String> {
    static FONTS: LazyLock<usvg::FontdbResolver> = LazyLock::new(usvg::FontdbResolver::system);
    let resolvers = usvg::Resolvers {
        font: &*FONTS,
        image_href: usvg::ImageHrefResolver {
            // Like a browser showing it as a picture: an SVG loads no files.
            resolve_string: Box::new(|_, _, _| None),
            ..usvg::ImageHrefResolver::default()
        },
    };
    let tree = usvg::Tree::from_data(data, &usvg::Options::default(), &resolvers)
        .map_err(|e| e.to_string())?;
    let (w, h) = (tree.size().width(), tree.size().height());
    // More pixels than its size, so that it stays sharp when zoomed.
    let side = max_side.min(4096) as f32;
    let scale = (w.max(h) * 2.0).clamp(1024.0_f32.min(side), side) / w.max(h);
    let px = |v: f32| ((v * scale).round() as u32).max(1);
    let mut map = tiny_skia::Pixmap::new(px(w), px(h)).ok_or("This SVG has no size.")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut map.as_mut(),
    );
    let rgba: Vec<u8> = map
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    let img = RgbaImage::from_raw(map.width(), map.height(), rgba).ok_or("no pixels")?;
    let mut d = Decoded::still(img, "SVG", data.len() as u64);
    d.size = [(w.round() as u32).max(1), (h.round() as u32).max(1)];
    Ok(d)
}

/// Smaller so that neither side is over `max`.
fn fit(img: RgbaImage, max: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w.max(h) <= max {
        return img;
    }
    DynamicImage::ImageRgba8(img)
        .thumbnail(max, max)
        .into_rgba8()
}

fn color_image(img: &RgbaImage) -> ColorImage {
    ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw())
}

// ----- cache -------------------------------------------------------------------

/// An image ready to draw.
pub struct Picture {
    frames: Vec<(TextureHandle, f32)>,
    pub size: [u32; 2],
    pub format: &'static str,
    pub bytes: u64,
    pub cut: bool,
}

impl Picture {
    fn upload(ctx: &Context, name: &str, d: Decoded) -> Self {
        let max = ctx.input(|i| i.max_texture_side) as u32;
        // Small images are looked at pixel by pixel.
        let sharp = d.format != "SVG" && d.size[0].max(d.size[1]) <= 256;
        let options = TextureOptions {
            magnification: if sharp {
                egui::TextureFilter::Nearest
            } else {
                egui::TextureFilter::Linear
            },
            mipmap_mode: Some(egui::TextureFilter::Linear),
            ..TextureOptions::LINEAR
        };
        Self {
            frames: d
                .frames
                .into_iter()
                .map(|(img, secs)| {
                    let img = color_image(&fit(img, max));
                    (ctx.load_texture(name, img, options), secs)
                })
                .collect(),
            size: d.size,
            format: d.format,
            bytes: d.bytes,
            cut: d.cut,
        }
    }

    pub fn frames(&self) -> usize {
        self.frames.len()
    }

    /// The image's size in points when one of its pixels is one point.
    pub fn points(&self) -> Vec2 {
        vec2(self.size[0] as f32, self.size[1] as f32)
    }

    /// The frame to show now; the next one is scheduled.
    pub fn texture(&self, ctx: &Context) -> &TextureHandle {
        let total: f32 = self.frames.iter().map(|f| f.1).sum();
        if self.frames.len() > 1 && total > 0.0 {
            let mut t = (ctx.input(|i| i.time) % f64::from(total)) as f32;
            for (tex, secs) in &self.frames {
                if t < *secs {
                    ctx.request_repaint_after(Duration::from_secs_f32(secs - t));
                    return tex;
                }
                t -= secs;
            }
        }
        &self.frames[0].0
    }
}

/// What there is to show of an image.
#[derive(Clone, Default)]
pub struct Shown {
    /// Kept while a newer version loads, or fails to.
    pub picture: Option<Arc<Picture>>,
    pub error: Option<String>,
}

#[derive(Default)]
struct Slot {
    shown: Shown,
    /// The version loaded or loading.
    stamp: Option<u64>,
    loading: bool,
    checked: f64,
    used: f64,
}

type Cache = Arc<Mutex<HashMap<String, Slot>>>;

fn cache(ctx: &Context) -> Cache {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Cache>(egui::Id::new("images"))
            .clone()
    })
}

/// Loads `key` in the background unless this version is there already.
fn request(
    ctx: &Context,
    slot: &mut Slot,
    all: &Cache,
    key: &str,
    stamp: u64,
    load: impl FnOnce(u32) -> Result<Decoded, String> + Send + 'static,
) {
    if slot.loading || slot.stamp == Some(stamp) {
        return;
    }
    slot.stamp = Some(stamp);
    slot.loading = true;
    let (ctx, all, key) = (ctx.clone(), all.clone(), key.to_owned());
    std::thread::spawn(move || {
        let max = ctx.input(|i| i.max_texture_side) as u32;
        // A decoder that panics must not leave the slot loading for ever.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            load(max).map(|d| Picture::upload(&ctx, &key, d))
        }))
        .unwrap_or_else(|_| Err("This image could not be read.".into()));
        let mut map = all.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = map.get_mut(&key) {
            slot.loading = false;
            match result {
                Ok(p) => {
                    slot.shown = Shown {
                        picture: Some(Arc::new(p)),
                        error: None,
                    }
                }
                Err(e) => slot.shown.error = Some(e),
            }
        }
        drop(map);
        ctx.request_repaint();
    });
}

fn with_slot(ctx: &Context, key: &str, f: impl FnOnce(&mut Slot, &Cache, f64)) -> Shown {
    let now = ctx.input(|i| i.time);
    let all = cache(ctx);
    let mut map = all.lock().unwrap_or_else(PoisonError::into_inner);
    map.retain(|k, s| k == key || s.loading || now - s.used < KEEP);
    let slot = map.entry(key.to_owned()).or_default();
    slot.used = now;
    f(slot, &all, now);
    slot.shown.clone()
}

fn stamp_of(path: &Path) -> std::io::Result<u64> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let m = std::fs::metadata(path)?;
    let mut h = DefaultHasher::new();
    (m.len(), m.modified().ok()).hash(&mut h);
    Ok(h.finish())
}

/// An image file, reloaded when it changes on disk.
pub fn file(ctx: &Context, path: &Path) -> Shown {
    let key = path.display().to_string();
    with_slot(ctx, &key, |slot, all, now| {
        ctx.request_repaint_after(Duration::from_secs_f64(RECHECK));
        if slot.stamp.is_some() && now - slot.checked < RECHECK {
            return;
        }
        slot.checked = now;
        match stamp_of(path) {
            Ok(stamp) => {
                let path = path.to_path_buf();
                request(ctx, slot, all, &key, stamp, move |max| {
                    read(&path).and_then(|d| decode(&d, &path.to_string_lossy(), max))
                });
            }
            Err(e) => {
                slot.stamp = None;
                slot.shown.error = Some(e.to_string());
            }
        }
    })
}

/// The SVG in an editor, drawn again as it is edited.
pub fn svg_text(ctx: &Context, id: phorge_core::DocumentId, version: u64, text: &str) -> Shown {
    let key = format!("svg-text:{id:?}");
    with_slot(ctx, &key, |slot, all, _| {
        if slot.loading || slot.stamp == Some(version) {
            return;
        }
        let text = text.to_owned();
        request(ctx, slot, all, &key, version, move |max| {
            decode_svg(text.as_bytes(), max)
        });
    })
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > MAX_BYTES {
        return Err("This file is too large to show.".into());
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

/// The file a document in `base` names as `url`. Web addresses and network
/// shares are not opened: looking at a document contacts no one.
pub fn local_file(base: &Path, url: &str) -> Option<PathBuf> {
    let url = url.split(['?', '#']).next().unwrap_or(url);
    if url.is_empty() || url.contains(':') || url.starts_with("//") || url.contains('\\') {
        return None;
    }
    let path = base.join(unescape(url));
    let share = |p: &Path| match p.components().next() {
        Some(Component::Prefix(p)) => {
            !matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        _ => false,
    };
    (!share(&path) || share(base)).then_some(path)
}

/// `%20` and the like.
fn unescape(url: &str) -> String {
    let b = url.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |k: usize| b.get(k).and_then(|c| char::from(*c).to_digit(16));
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (hex(i + 1), hex(i + 2))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| url.to_owned())
}

// ----- for the AI chat ------------------------------------------------------------

/// The longest side sent: models see no more detail in larger images.
const CHAT_SIDE: u32 = 2000;
/// Under the size the providers accept, once in base64.
const CHAT_BYTES: usize = 3_500_000;

/// An image to send along with a chat message.
#[derive(Clone)]
pub struct Attachment {
    pub name: String,
    pub image: phorge_ai::Image,
    pub thumb: TextureHandle,
}

fn attach(ctx: &Context, name: String, img: RgbaImage) -> Result<Attachment, String> {
    let img = fit(img, CHAT_SIDE);
    // Encoded again, so where a photo was taken does not leave with it.
    let image = encode(&img)?;
    let thumb = color_image(&fit(img, 256));
    let thumb = ctx.load_texture(format!("attachment:{name}"), thumb, TextureOptions::LINEAR);
    Ok(Attachment { name, image, thumb })
}

fn encode(img: &RgbaImage) -> Result<phorge_ai::Image, String> {
    let mut data = Vec::new();
    img.write_to(&mut Cursor::new(&mut data), ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    if data.len() <= CHAT_BYTES {
        return Ok(phorge_ai::Image {
            media_type: "image/png".into(),
            data: data.into(),
        });
    }
    // JPEG has no transparency: what shows through is white.
    let mut rgb = image::RgbImage::new(img.width(), img.height());
    for (to, from) in rgb.pixels_mut().zip(img.pixels()) {
        let a = u32::from(from[3]);
        for i in 0..3 {
            to[i] = ((u32::from(from[i]) * a + 255 * (255 - a)) / 255) as u8;
        }
    }
    data.clear();
    let jpeg = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut data, 85);
    rgb.write_with_encoder(jpeg).map_err(|e| e.to_string())?;
    if data.len() > CHAT_BYTES {
        return Err("the image is too large to send".into());
    }
    Ok(phorge_ai::Image {
        media_type: "image/jpeg".into(),
        data: data.into(),
    })
}

/// Prepares a file for a chat (blocking).
pub fn attach_file(ctx: &Context, path: &Path) -> Result<Attachment, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let d = read(path).and_then(|d| decode(&d, &name, CHAT_SIDE))?;
    let first = d.frames.into_iter().next().ok_or("no image")?;
    attach(ctx, name, first.0)
}

/// Prepares the picture in the clipboard for a chat (blocking).
pub fn attach_clipboard(ctx: &Context) -> Result<Attachment, String> {
    let img = arboard::Clipboard::new()
        .and_then(|mut c| c.get_image())
        .map_err(|e| match e {
            arboard::Error::ContentNotAvailable => "There is no image in the clipboard".to_owned(),
            e => e.to_string(),
        })?;
    let (w, h) = (img.width as u32, img.height as u32);
    let img = RgbaImage::from_raw(w, h, img.bytes.into_owned()).ok_or("no pixels")?;
    attach(ctx, "Pasted image".into(), img)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        RgbaImage::from_pixel(w, h, image::Rgba([200, 30, 30, 255]))
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn every_format_is_read() {
        let img = RgbaImage::from_pixel(40, 30, image::Rgba([10, 200, 30, 255]));
        for (f, label) in [
            (ImageFormat::Png, "PNG"),
            (ImageFormat::Jpeg, "JPEG"),
            (ImageFormat::Gif, "GIF"),
            (ImageFormat::WebP, "WebP"),
            (ImageFormat::Bmp, "BMP"),
            (ImageFormat::Ico, "ICO"),
            (ImageFormat::Tiff, "TIFF"),
        ] {
            let mut data = Vec::new();
            let img = DynamicImage::ImageRgba8(img.clone());
            let img = if f == ImageFormat::Jpeg {
                img.to_rgb8().into()
            } else {
                img
            };
            img.write_to(&mut Cursor::new(&mut data), f).unwrap();
            // The content counts, not the name.
            let d = decode(&data, "x.png", 4096).unwrap();
            assert_eq!((d.format, d.size, d.frames.len()), (label, [40, 30], 1));
            let p = d.frames[0].0.get_pixel(20, 15);
            assert!(p[1] > 180 && p[0] < 40, "{label}: {p:?}");
        }
        assert!(decode(b"not an image", "x.png", 4096).is_err());
        let whole = png(40, 30);
        assert!(decode(&whole[..60], "x.png", 4096).is_err());
    }

    #[test]
    fn animations_keep_their_frames_and_times() {
        let mut data = Vec::new();
        {
            let mut e = image::codecs::gif::GifEncoder::new(&mut data);
            for (c, ms) in [(0, 200), (255, 0)] {
                let img = RgbaImage::from_pixel(8, 8, image::Rgba([c, c, c, 255]));
                let delay = image::Delay::from_numer_denom_ms(ms, 1);
                e.encode_frame(image::Frame::from_parts(img, 0, 0, delay))
                    .unwrap();
            }
        }
        let d = decode(&data, "a.gif", 4096).unwrap();
        let times: Vec<f32> = d.frames.iter().map(|f| f.1).collect();
        assert_eq!(times, [0.2, 0.1]);
        assert!(!d.cut);
    }

    #[test]
    fn svg_is_drawn_and_loads_no_files() {
        let dir = std::env::temp_dir().join(format!("phorge-svg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let red = dir.join("red.png");
        std::fs::write(&red, png(10, 10)).unwrap();
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="10" height="10" fill="#00f"/><image href="{}" x="10" width="10" height="10"/></svg>"##,
            red.display()
        );
        let d = decode(svg.as_bytes(), "a.svg", 4096).unwrap();
        assert_eq!(d.size, [20, 10]);
        let img = &d.frames[0].0;
        assert_eq!((img.width(), img.height()), (1024, 512));
        assert_eq!(img.get_pixel(200, 200).0, [0, 0, 255, 255]);
        assert_eq!(img.get_pixel(800, 200).0[3], 0);
        assert!(decode_svg(b"<svg", 4096).is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn only_local_files_are_opened() {
        let base = Path::new("/docs");
        let ok = |u: &str| local_file(base, u);
        assert_eq!(ok("a%20b.png?raw=1"), Some(base.join("a b.png")));
        assert_eq!(ok("../logo.svg#x"), Some(base.join("../logo.svg")));
        for bad in [
            "https://x.test/a.png",
            "//host/share/a.png",
            "\\\\host\\share\\a.png",
            "%5C%5Chost%5Cshare%5Ca.png",
            "%2F%2Fhost/share/a.png",
            "data:image/png;base64,AA",
            "",
        ] {
            let p = ok(bad);
            assert!(
                p.as_ref()
                    .is_none_or(|p| cfg!(not(windows)) && p.is_absolute()),
                "{bad}: {p:?}"
            );
        }
    }

    #[test]
    fn chat_images_are_small_enough() {
        // Noise, the worst case for PNG.
        let mut x = 1u32;
        let mut img = RgbaImage::new(3000, 1500);
        for p in img.pixels_mut() {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            p.0 = [(x >> 24) as u8, (x >> 16) as u8, (x >> 8) as u8, 255];
        }
        let small = fit(img, CHAT_SIDE);
        assert_eq!(small.dimensions(), (2000, 1000));
        let sent = encode(&small).unwrap();
        assert_eq!(sent.media_type, "image/jpeg");
        assert!(sent.data.len() <= CHAT_BYTES);
        let sent = encode(&RgbaImage::new(30, 30)).unwrap();
        assert_eq!(sent.media_type, "image/png");
    }
}
