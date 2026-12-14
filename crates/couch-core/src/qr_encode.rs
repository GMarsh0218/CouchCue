//! Local-only QR code bitstring generation matching `scripts/tray_server.py`.

use qrcodegen::{QrCode, QrCodeEcc};

/// Encodes `text` at Medium error correction into a flat `'0'`/`'1'` row-major bitstring.
pub fn encode_qr_bits(text: &str) -> Result<String, String> {
    let qr = QrCode::encode_text(text, QrCodeEcc::Medium)
        .map_err(|e| format!("Could not generate QR code: {e}"))?;
    let size = qr.size();
    let mut bits = String::with_capacity((size * size) as usize);
    for y in 0..size {
        for x in 0..size {
            bits.push(if qr.get_module(x, y) { '1' } else { '0' });
        }
    }
    Ok(bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_square_bitstring() {
        let bits = encode_qr_bits("http://192.168.1.42:8765/").unwrap();
        let side = (bits.len() as f64).sqrt() as usize;
        assert_eq!(side * side, bits.len());
        assert!(side >= 21);
        assert!(bits.bytes().all(|b| b == b'0' || b == b'1'));
    }
}
