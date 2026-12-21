//! Local QR bitstring rasterization and embedded Couch Cue icon loading.

use std::sync::LazyLock;

use image::ImageFormat;
use rune::{Pixels, TrayIcon};

const COUCH_CUE_ICO: &[u8] = include_bytes!("../../public/couch-cue.ico");
const PROWLARR_PNG: &[u8] = include_bytes!("../assets/prowlarr.png");
const TMDB_PNG: &[u8] = include_bytes!("../assets/tmdb.png");
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Extracts PNG-encoded entries `(width, height, png_bytes)` from a standard `.ico` container.
fn ico_png_frames(ico: &[u8]) -> Vec<(u32, u32, &[u8])> {
    if ico.len() < 6 {
        return Vec::new();
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let icon_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if reserved != 0 || icon_type != 1 || count == 0 {
        return Vec::new();
    }

    let mut frames = Vec::new();
    for i in 0..count {
        let entry_start = 6 + i * 16;
        let Some(entry) = ico.get(entry_start..entry_start + 16) else {
            break;
        };
        let width = if entry[0] == 0 {
            256
        } else {
            u32::from(entry[0])
        };
        let height = if entry[1] == 0 {
            256
        } else {
            u32::from(entry[1])
        };
        let size = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        let Some(end) = offset.checked_add(size) else {
            continue;
        };
        let Some(bytes) = ico.get(offset..end) else {
            continue;
        };
        if bytes.starts_with(PNG_SIGNATURE) {
            frames.push((width, height, bytes));
        }
    }
    frames.sort_by_key(|(w, h, _)| (*w, *h));
    frames
}

/// Returns PNG bytes for the highest-resolution Couch Cue icon in `public/couch-cue.ico`.
pub fn app_icon_png() -> Option<Vec<u8>> {
    if let Some((_, _, png)) = ico_png_frames(COUCH_CUE_ICO).last() {
        return Some((*png).to_vec());
    }
    let img = image::load_from_memory_with_format(COUCH_CUE_ICO, ImageFormat::Ico).ok()?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// Installs the Couch Cue app logo as the native window, taskbar, Alt+Tab, and Dock icon.
pub fn install_app_icon() {
    if let Some(png) = app_icon_png() {
        if let Err(err) = rune::set_app_icon(png) {
            eprintln!("Couch Cue: could not set app icon: {err}");
            #[cfg(target_os = "windows")]
            rune::set_app_icon_resource(1);
        }
    } else {
        #[cfg(target_os = "windows")]
        rune::set_app_icon_resource(1);
    }
}

static BRAND_PIXELS: LazyLock<Option<Pixels>> = LazyLock::new(|| {
    let img = image::load_from_memory_with_format(COUCH_CUE_ICO, ImageFormat::Ico).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    (w > 0 && h > 0).then(|| Pixels::from_rgba(w, h, rgba.into_raw()))
});

/// Returns the cached Couch Cue brand icon pixels ready on frame 1 (live & headless).
pub fn brand_logo_pixels() -> Option<&'static Pixels> {
    BRAND_PIXELS.as_ref()
}

fn decode_icon_png(bytes: &[u8]) -> Option<Pixels> {
    let img = image::load_from_memory_with_format(bytes, ImageFormat::Png).ok()?;
    let resized = img.thumbnail(64, 64);
    let rgba = resized.to_rgba8();
    let (w, h) = rgba.dimensions();
    (w > 0 && h > 0).then(|| Pixels::from_rgba(w, h, rgba.into_raw()))
}

static PROWLARR_PIXELS: LazyLock<Option<Pixels>> = LazyLock::new(|| decode_icon_png(PROWLARR_PNG));
static TMDB_PIXELS: LazyLock<Option<Pixels>> = LazyLock::new(|| decode_icon_png(TMDB_PNG));

pub fn prowlarr_icon_pixels() -> Option<&'static Pixels> {
    PROWLARR_PIXELS.as_ref()
}

pub fn tmdb_icon_pixels() -> Option<&'static Pixels> {
    TMDB_PIXELS.as_ref()
}

/// Decodes a downloaded poster image (JPEG, PNG, or WebP) into bounded RGBA `Pixels`.
pub fn decode_poster_pixels(bytes: &[u8]) -> Option<Pixels> {
    const MAX_POSTER_W: u32 = 256;
    const MAX_POSTER_H: u32 = 384;
    let img = image::load_from_memory(bytes).ok()?;
    let resized = if img.width() > MAX_POSTER_W || img.height() > MAX_POSTER_H {
        img.thumbnail(MAX_POSTER_W, MAX_POSTER_H)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    let (w, h) = rgba.dimensions();
    (w > 0 && h > 0).then(|| Pixels::from_rgba(w, h, rgba.into_raw()))
}

const QR_DARK_RGBA: [u8; 4] = [0x10, 0x29, 0x1e, 0xff];
const QR_LIGHT_RGBA: [u8; 4] = [0xff, 0xff, 0xff, 0xff];
const QUIET_ZONE: usize = 4;

/// Validates a QR bitstring (`size * size`, `size >= 21`, only `'0'`/`'1'`) and returns its side length.
pub fn validate_qr_bits(bits: &str) -> Option<usize> {
    let len = bits.len();
    if len == 0 {
        return None;
    }
    let size = (len as f64).sqrt().round() as usize;
    if size < 21 || size.checked_mul(size)? != len {
        return None;
    }
    if !bits.bytes().all(|b| b == b'0' || b == b'1') {
        return None;
    }
    Some(size)
}

/// Renders a QR bitstring to crisp RGBA pixels with a 4-module white quiet zone.
/// Pair with `El::image_filter(ImageFilter::Nearest)` for sharp edges at any display size.
pub fn render_qr_pixels(bits: &str) -> Option<Pixels> {
    let size = validate_qr_bits(bits)?;
    let total = size + QUIET_ZONE * 2;
    let mut rgba = vec![0xffu8; total * total * 4];
    for (idx, b) in bits.bytes().enumerate() {
        if b == b'1' {
            let x = idx % size + QUIET_ZONE;
            let y = idx / size + QUIET_ZONE;
            let offset = (y * total + x) * 4;
            rgba[offset..offset + 4].copy_from_slice(&QR_DARK_RGBA);
        } else {
            let x = idx % size + QUIET_ZONE;
            let y = idx / size + QUIET_ZONE;
            let offset = (y * total + x) * 4;
            rgba[offset..offset + 4].copy_from_slice(&QR_LIGHT_RGBA);
        }
    }
    Some(Pixels::from_rgba(total as u32, total as u32, rgba))
}

/// Decodes the embedded `couch-cue.ico` into a multi-resolution native `TrayIcon`.
pub fn load_tray_icon() -> TrayIcon {
    let mut tray_icon: Option<TrayIcon> = None;
    for (_, _, png) in ico_png_frames(COUCH_CUE_ICO) {
        if let Ok(rep) = TrayIcon::from_png(png) {
            tray_icon = Some(match tray_icon {
                None => rep,
                Some(existing) => existing.with_representation(rep),
            });
        }
    }
    if let Some(icon) = tray_icon {
        return icon;
    }
    if let Ok(img) = image::load_from_memory_with_format(COUCH_CUE_ICO, ImageFormat::Ico) {
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        if w > 0 && h > 0 {
            return TrayIcon::rgba(w, h, rgba.into_raw());
        }
    }
    fallback_tray_icon()
}

fn fallback_tray_icon() -> TrayIcon {
    const SIZE: u32 = 32;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let i = ((y * SIZE + x) * 4) as usize;
            rgba[i..i + 4].copy_from_slice(&[0x20, 0x3b, 0x2d, 0xff]);
        }
    }
    TrayIcon::rgba(SIZE, SIZE, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_qr_bits_strictly() {
        assert_eq!(validate_qr_bits(""), None);
        assert_eq!(validate_qr_bits(&"1".repeat(400)), None); // 20x20 < 21
        assert_eq!(validate_qr_bits(&"1".repeat(440)), None); // not square
        assert_eq!(validate_qr_bits(&format!("2{}", "1".repeat(440))), None); // invalid char
        assert_eq!(validate_qr_bits(&"1".repeat(441)), Some(21));
    }

    #[test]
    fn renders_qr_pixels_with_quiet_zone() {
        let bits = "1".repeat(441);
        assert!(render_qr_pixels(&bits).is_some());
    }

    #[test]
    fn extracts_app_icon_png_and_sets_rune_app_icon() {
        let frames = ico_png_frames(COUCH_CUE_ICO);
        assert!(
            frames.len() >= 2,
            "expected multi-size PNG entries in couch-cue.ico"
        );
        let (max_w, max_h, _) = *frames.last().unwrap();
        assert_eq!((max_w, max_h), (256, 256));

        let png = app_icon_png().expect("app_icon_png should extract 256x256 PNG");
        assert!(png.starts_with(PNG_SIGNATURE));
        rune::set_app_icon(png).expect("rune::set_app_icon should accept the Couch Cue PNG");
    }

    #[test]
    fn loads_brand_logo_and_tray_icon() {
        assert!(brand_logo_pixels().is_some());
        assert_ne!(load_tray_icon(), fallback_tray_icon());
    }
}
