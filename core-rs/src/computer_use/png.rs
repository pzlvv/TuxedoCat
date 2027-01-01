//! 最小 PNG 编码（24-bit RGB），供窗口截图与单测假截图共用。
//!
//! 只写 IHDR / IDAT / IEND 三个块并附正确 CRC；输出通过 `tools::read` 的 PNG 结构校验
//! （`specs/072-computer-use/spec.md` FR-004）。

use std::io::Write;

const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

/// 按最长边等比缩放（不放大）；返回 `(width, height)`
pub fn scale_dimensions(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= max_edge || longest == 0 {
        return (width.max(1), height.max(1));
    }
    let scale = max_edge as f64 / longest as f64;
    (
        ((width as f64 * scale).round() as u32).max(1),
        ((height as f64 * scale).round() as u32).max(1),
    )
}

/// 把 RGB 像素编码为 PNG（`pixels` 长度必须是 `width * height * 3`）
pub fn encode_png_rgb(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let mut raw: Vec<u8> = Vec::with_capacity((width as usize * 3 + 1) * height as usize);
    for row in 0..height as usize {
        raw.push(0); // filter type 0 (None)
        let start = row * width as usize * 3;
        let end = start + width as usize * 3;
        if end <= pixels.len() {
            raw.extend_from_slice(&pixels[start..end]);
        } else {
            raw.extend(std::iter::repeat_n(0u8, width as usize * 3));
        }
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&raw).expect("zlib encode into memory");
    let compressed = encoder.finish().expect("finish zlib stream");

    let mut out = Vec::new();
    out.extend_from_slice(&PNG_SIGNATURE);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit, truecolor RGB, deflate, adaptive filter, no interlace
    write_chunk(&mut out, b"IHDR", &ihdr);
    write_chunk(&mut out, b"IDAT", &compressed);
    write_chunk(&mut out, b"IEND", &[]);
    out
}

/// 生成一张纯色（带简单渐变以免全黑）的 PNG，供假桌面截图使用
pub fn solid_png(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 3);
    for y in 0..height {
        for x in 0..width {
            pixels.push(((x * 255) / width.max(1)) as u8);
            pixels.push(((y * 255) / height.max(1)) as u8);
            pixels.push(180);
        }
    }
    encode_png_rgb(width, height, &pixels)
}
