//! reExplorer のアプリアイコンを生成する（外部クレートなし）。
//!
//! モチーフ: エクスプローラのフォルダ + Rust 色の歯車。
//! 図形は符号付き距離関数で定義し、4x4 のスーパーサンプリングでラスタライズする。
//! 出力: assets/app.ico（16〜256px の PNG を格納）と assets/app-256.png
//!
//! 使い方: `cargo run -p icongen`（リポジトリのルートで実行）

use std::f32::consts::PI;
use std::path::Path;

type Rgba = [f32; 4];

fn hex(c: u32) -> Rgba {
    [((c >> 16) & 0xff) as f32 / 255., ((c >> 8) & 0xff) as f32 / 255., (c & 0xff) as f32 / 255., 1.0]
}

/// 角丸長方形の距離（内側が負）。座標は 0..1 の正規化座標。
fn sd_round_rect(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
    let cx = (x0 + x1) / 2.;
    let cy = (y0 + y1) / 2.;
    let hx = (x1 - x0) / 2. - r;
    let hy = (y1 - y0) / 2. - r;
    let dx = (x - cx).abs() - hx;
    let dy = (y - cy).abs() - hy;
    let outside = (dx.max(0.).powi(2) + dy.max(0.).powi(2)).sqrt();
    outside + dx.max(dy).min(0.) - r
}

fn sd_circle(x: f32, y: f32, cx: f32, cy: f32, r: f32) -> f32 {
    ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - r
}

/// 歯車の距離（近似）。歯は台形状に丸めた矩形波。
fn sd_gear(x: f32, y: f32, cx: f32, cy: f32, r_in: f32, r_out: f32, teeth: u32) -> f32 {
    let dx = x - cx;
    let dy = y - cy;
    let d = (dx * dx + dy * dy).sqrt();
    let a = dy.atan2(dx) + PI / teeth as f32 / 2.;
    let phase = (a * teeth as f32 / (2. * PI)).rem_euclid(1.0);
    // 0..1 の位相で、歯の部分は外半径、谷は内半径。境界はなめらかに補間する。
    let t = ((phase - 0.5).abs() * 4. - 0.55).clamp(-0.25, 0.25) * 2. + 0.5;
    let r = r_in + (r_out - r_in) * t.clamp(0., 1.);
    d - r
}

/// 図形を重ねて 1 ピクセルの色を返す。
fn shade(x: f32, y: f32) -> Rgba {
    let mut px: Rgba = [0., 0., 0., 0.];
    let mut over = |c: Rgba, inside: bool| {
        if inside {
            let a = c[3];
            for i in 0..3 {
                px[i] = c[i] * a + px[i] * (1. - a);
            }
            px[3] = a + px[3] * (1. - a);
        }
    };

    // フォルダ（後ろ側とタブ）
    over(hex(0xC08A2E), sd_round_rect(x, y, 0.06, 0.16, 0.46, 0.34, 0.05) < 0.);
    over(hex(0xC08A2E), sd_round_rect(x, y, 0.06, 0.24, 0.94, 0.86, 0.07) < 0.);
    // フォルダ（前面）
    over(hex(0xE9B64F), sd_round_rect(x, y, 0.06, 0.34, 0.94, 0.86, 0.07) < 0.);
    // 前面上端のハイライト
    over([1., 1., 1., 0.25], sd_round_rect(x, y, 0.06, 0.34, 0.94, 0.385, 0.03) < 0.);

    // 歯車（右下）。背景から浮かせるため濃い縁を付ける。
    let (gx, gy) = (0.70, 0.66);
    let gear = sd_gear(x, y, gx, gy, 0.205, 0.265, 10);
    over(hex(0x2B1A12), gear < 0.03);
    over(hex(0xCE422B), gear < 0.);
    // 内側のリングと軸穴
    over(hex(0xE8644A), sd_circle(x, y, gx, gy, 0.16) < 0.);
    over(hex(0xCE422B), sd_circle(x, y, gx, gy, 0.125) < 0.);
    over(hex(0x2B1A12), sd_circle(x, y, gx, gy, 0.065) < 0.);
    px
}

fn render(size: u32) -> Vec<u8> {
    const SS: u32 = 4;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for pxl in 0..size {
            let mut acc = [0f32; 4];
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = (pxl as f32 + (sx as f32 + 0.5) / SS as f32) / size as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / SS as f32) / size as f32;
                    let c = shade(x, y);
                    // 乗算済みアルファで平均する
                    for (a, v) in acc.iter_mut().zip(&c[..3]) {
                        *a += v * c[3];
                    }
                    acc[3] += c[3];
                }
            }
            let n = (SS * SS) as f32;
            let a = acc[3] / n;
            for channel in &acc[..3] {
                let v = if a > 0. { channel / n / a } else { 0. };
                out.push((v.clamp(0., 1.) * 255. + 0.5) as u8);
            }
            out.push((a.clamp(0., 1.) * 255. + 0.5) as u8);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// PNG（無圧縮 deflate）と ICO の書き出し

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (n, slot) in table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
        }
        *slot = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &d in data {
        a = (a + d as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(&body).to_be_bytes());
}

fn encode_png(size: u32, rgba: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(rgba.len() + size as usize);
    for row in rgba.chunks((size * 4) as usize) {
        raw.push(0); // フィルタなし
        raw.extend_from_slice(row);
    }
    // zlib: 無圧縮ブロックを並べる
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, block) in blocks.iter().enumerate() {
        z.push(if i + 1 == blocks.len() { 1 } else { 0 });
        let len = block.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(block);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&size.to_be_bytes());
    ihdr.extend_from_slice(&size.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8bit RGBA
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &z);
    chunk(&mut png, b"IEND", &[]);
    png
}

fn encode_ico(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, png) in images {
        let s = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[s, s, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bpp
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in images {
        out.extend_from_slice(png);
    }
    out
}

fn main() -> std::io::Result<()> {
    let assets = Path::new("assets");
    std::fs::create_dir_all(assets)?;
    let sizes = [16, 24, 32, 48, 64, 128, 256];
    let images: Vec<(u32, Vec<u8>)> = sizes.iter().map(|&s| (s, encode_png(s, &render(s)))).collect();
    std::fs::write(assets.join("app.ico"), encode_ico(&images))?;
    std::fs::write(assets.join("app-256.png"), &images.last().unwrap().1)?;
    println!("wrote assets/app.ico ({} sizes) and assets/app-256.png", sizes.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_known_value() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
    }

    #[test]
    fn png_signature() {
        let png = encode_png(2, &[0u8; 16]);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
}
