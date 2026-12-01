//! The dot letters the stats panel (`panel.rs`), Pro RTX HUD (`pro_hud.rs`),
//! and settings menu (`menu.rs`) are written with, and pixel encoders for all
//! supported swap chain formats.

use windows::Win32::Graphics::Dxgi::Common::*;

/// Seven rows of five dots, the leftmost the highest bit.
#[rustfmt::skip]
pub(super) const fn glyph(c: u8) -> [u8; 7] {
    match c {
        b'0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        b'1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        b'3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        b'4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        b'5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        b'6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        b'7' => [0b11111, 0b00001, 0b00010, 0b00010, 0b00100, 0b00100, 0b00100],
        b'8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        b'9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        b'A' => [0b00100, 0b01010, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001],
        b'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        b'C' => [0b01111, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b01111],
        b'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        b'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        b'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        b'G' => [0b01111, 0b10000, 0b10000, 0b10011, 0b10001, 0b10001, 0b01111],
        b'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        b'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        b'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        b'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        b'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        b'N' => [0b10001, 0b11001, 0b11001, 0b10101, 0b10011, 0b10011, 0b10001],
        b'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        b'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        b'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        b'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        b'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        b'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        b'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        b'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        b'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        b'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        // Lowercase letters for crisp RTSS-style labels (temp, power, clock).
        b'a' => [0, 0, 0b01110, 0b00001, 0b01111, 0b10001, 0b01111],
        b'b' => [0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b11110],
        b'c' => [0, 0, 0b01111, 0b10000, 0b10000, 0b10000, 0b01111],
        b'd' => [0b00001, 0b00001, 0b01111, 0b10001, 0b10001, 0b10001, 0b01111],
        b'e' => [0, 0, 0b01110, 0b10001, 0b11111, 0b10000, 0b01110],
        b'f' => [0b00110, 0b01000, 0b11100, 0b01000, 0b01000, 0b01000, 0b01000],
        b'g' => [0, 0, 0b01111, 0b10001, 0b01111, 0b00001, 0b01110],
        b'h' => [0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b10001],
        b'i' => [0b00100, 0, 0b01100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'k' => [0b10000, 0b10000, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010],
        b'l' => [0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'm' => [0, 0, 0b11010, 0b10101, 0b10101, 0b10101, 0b10001],
        b'n' => [0, 0, 0b11110, 0b10001, 0b10001, 0b10001, 0b10001],
        b'o' => [0, 0, 0b01110, 0b10001, 0b10001, 0b10001, 0b01110],
        b'p' => [0, 0, 0b11110, 0b10001, 0b11110, 0b10000, 0b10000],
        b'r' => [0, 0, 0b10110, 0b11001, 0b10000, 0b10000, 0b10000],
        b's' => [0, 0, 0b01111, 0b10000, 0b01110, 0b00001, 0b11110],
        b't' => [0b01000, 0b01000, 0b11110, 0b01000, 0b01000, 0b01001, 0b00110],
        b'u' => [0, 0, 0b10001, 0b10001, 0b10001, 0b10001, 0b01111],
        b'v' => [0, 0, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        b'w' => [0, 0, 0b10001, 0b10001, 0b10101, 0b10101, 0b01010],
        b'x' => [0, 0, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001],
        b'y' => [0, 0, 0b10001, 0b10001, 0b01111, 0b00001, 0b01110],
        b'z' => [0, 0, 0b11111, 0b00010, 0b00100, 0b01000, 0b11111],
        b'.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        b'/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        b'-' => [0, 0, 0, 0b11111, 0, 0, 0],
        b'%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        // Degree symbol mapped to `~` / `^` in ASCII strings (`66^C`)
        b'^' => [0b01100, 0b10010, 0b01100, 0, 0, 0, 0],
        b'[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        b']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        b'|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        // For the settings menu (menu.rs).
        b'>' => [0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000],
        b'<' => [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010],
        b'*' => [0, 0b00100, 0b10101, 0b01110, 0b10101, 0b00100, 0],
        b':' => [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0],
        b'_' => [0, 0, 0, 0, 0, 0, 0b11111],
        b'=' => [0, 0, 0b11111, 0, 0b11111, 0, 0],
        b'(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        b')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        b'+' => [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0],
        b',' => [0, 0, 0, 0, 0b01100, 0b00100, 0b01000],
        b'!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100],
        b'?' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0, 0b00100],
        b' ' => [0; 7],
        _ => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111],
    }
}

/// The bytes of a black and a white pixel of a swap chain's format.
pub(super) fn colours(format: DXGI_FORMAT) -> Option<[&'static [u8]; 2]> {
    Some(match format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM => [&[0, 0, 0, 0xFF], &[0xFF; 4]],
        // on a pq swap chain code 1023 is 10,000 nits, so the text is put at paper white instead.
        DXGI_FORMAT_R10G10B10A2_UNORM if crate::hdr::active() => {
            [&[0, 0, 0, 0xC0], crate::hdr::paper_white_pixel()]
        }
        DXGI_FORMAT_R10G10B10A2_UNORM => [&[0, 0, 0, 0xC0], &[0xFF; 4]],
        // Halves of 0 and 1.
        DXGI_FORMAT_R16G16B16A16_FLOAT => [
            &[0, 0, 0, 0, 0, 0, 0, 0x3C],
            &[0, 0x3C, 0, 0x3C, 0, 0x3C, 0, 0x3C],
        ],
        _ => return None,
    })
}

/// Pixel byte width for supported overlay swap-chain formats.
pub(super) fn pixel_bytes(format: DXGI_FORMAT) -> Option<usize> {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R10G10B10A2_UNORM => Some(4),
        DXGI_FORMAT_R16G16B16A16_FLOAT => Some(8),
        _ => None,
    }
}

/// Converts normalized `0.0..=1.0` float to IEEE-754 half-precision (`f16`) bits.
fn f32_to_f16(v: f32) -> u16 {
    let bits = v.clamp(0.0, 1.0).to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;
    if exp == 0 {
        return 0;
    }
    let half_exp = exp - 127 + 15;
    if half_exp <= 0 {
        return 0;
    }
    if half_exp >= 31 {
        return 0x3C00;
    }
    ((half_exp as u16) << 10) | ((mant >> 13) as u16)
}

/// Encodes an sRGB `(r, g, b)` color into `out` (4 or 8 bytes) for `format`.
pub(super) fn encode_rgb(format: DXGI_FORMAT, r: u8, g: u8, b: u8, out: &mut [u8]) {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM => {
            out[0] = r;
            out[1] = g;
            out[2] = b;
            out[3] = 0xFF;
        }
        DXGI_FORMAT_B8G8R8A8_UNORM => {
            out[0] = b;
            out[1] = g;
            out[2] = r;
            out[3] = 0xFF;
        }
        DXGI_FORMAT_R10G10B10A2_UNORM => {
            let scale = if crate::hdr::active() {
                // Keep UI readable at ~200 nits in HDR10 PQ (~58% PQ code).
                590u32
            } else {
                1023u32
            };
            let r10 = (u32::from(r) * scale + 127) / 255;
            let g10 = (u32::from(g) * scale + 127) / 255;
            let b10 = (u32::from(b) * scale + 127) / 255;
            let packed = (r10 & 0x3FF) | ((g10 & 0x3FF) << 10) | ((b10 & 0x3FF) << 20) | (3 << 30);
            out[..4].copy_from_slice(&packed.to_le_bytes());
        }
        DXGI_FORMAT_R16G16B16A16_FLOAT => {
            let rf = f32_to_f16(f32::from(r) / 255.0).to_le_bytes();
            let gf = f32_to_f16(f32::from(g) / 255.0).to_le_bytes();
            let bf = f32_to_f16(f32::from(b) / 255.0).to_le_bytes();
            out[0..2].copy_from_slice(&rf);
            out[2..4].copy_from_slice(&gf);
            out[4..6].copy_from_slice(&bf);
            out[6..8].copy_from_slice(&0x3C00u16.to_le_bytes());
        }
        _ => {}
    }
}
