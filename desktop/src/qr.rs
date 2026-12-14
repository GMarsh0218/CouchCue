//! Local QR bitstring rasterization and embedded Couch Cue icon loading.

use std::sync::LazyLock;

use image::ImageFormat;
use rune::{Pixels, TrayIcon};

const COUCH_CUE_ICO: &[u8] = include_bytes!("../../public/couch-cue.ico");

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

/// Decodes the embedded `couch-cue.ico` into a native `TrayIcon`.
pub fn load_tray_icon() -> TrayIcon {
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
}
