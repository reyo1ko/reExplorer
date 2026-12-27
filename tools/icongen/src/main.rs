//! reExplorer のアプリアイコンを生成する（外部クレートなし）。
//!
//! モチーフ: エクスプローラのフォルダ。
//! 右下に「re」シリーズ共通のバッジ（assets/brand/re-badge.svg）を重ねる。
//! 図形は符号付き距離関数で定義し、4x4 のスーパーサンプリングでラスタライズする。
//! 出力: assets/app.ico（16〜256px の PNG を格納）と assets/app-256.png
//!
//! 使い方: `cargo run -p icongen`（リポジトリのルートで実行）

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

/// バッジの一辺（アイコンの一辺に対する割合）。
/// 64px 以上は reBrand の仕様書 10 章の 40%。小さいアイコンでは「re」が潰れないよう大きくする。
fn badge_scale(size: u32) -> f32 {
    match size {
        0..=16 => 0.75,
        17..=24 => 0.70,
        25..=32 => 0.625,
        33..=48 => 0.5,
        _ => 0.4,
    }
}

/// 「re」のバッジ。角丸の下地 2 枚と、印の輪郭（折れ線）からなる。座標は 0..256。
struct Badge {
    contours: Vec<Vec<[f32; 2]>>,
}

impl Badge {
    /// `re-badge.svg` の `<path>` を読む。使われている命令は M C H V Z（絶対座標）だけ。
    fn parse(svg: &str) -> Badge {
        let mut contours = Vec::new();
        for part in svg.split(" d=\"").skip(1) {
            let d = part.split('"').next().unwrap_or_default();
            contours.extend(flatten(d));
        }
        // SVG 側の transform="translate(128 128) scale(0.86) translate(-128 -128)"
        assert!(svg.contains("translate(128 128) scale(0.86) translate(-128 -128)"), "バッジの配置が変わっています");
        for p in contours.iter_mut().flatten() {
            *p = p.map(|v| (v - 128.) * 0.86 + 128.);
        }
        Badge { contours }
    }

    fn shade(&self, x: f32, y: f32) -> Option<Rgba> {
        if sd_round_rect(x, y, 0., 0., 256., 256., 68.) >= 0. {
            return None;
        }
        let dark = sd_round_rect(x, y, 10., 10., 246., 246., 58.) < 0.;
        Some(if dark && !self.in_mark(x, y) { hex(0x222222) } else { hex(0xFFFFFF) })
    }

    /// 偶奇規則の内外判定。3 つのパーツは重ならないので、まとめて数えてよい。
    fn in_mark(&self, x: f32, y: f32) -> bool {
        let mut inside = false;
        for c in &self.contours {
            for (i, a) in c.iter().enumerate() {
                let b = c[(i + 1) % c.len()];
                if (a[1] > y) != (b[1] > y) && x < (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]) + a[0] {
                    inside = !inside;
                }
            }
        }
        inside
    }
}

/// SVG のパスデータを、輪郭ごとの折れ線にする。
fn flatten(d: &str) -> Vec<Vec<[f32; 2]>> {
    const STEPS: usize = 12;
    let mut out: Vec<Vec<[f32; 2]>> = Vec::new();
    let mut at = [0f32; 2];
    let commands: Vec<usize> = d.char_indices().filter(|(_, c)| c.is_ascii_alphabetic()).map(|(i, _)| i).collect();
    for (n, &start) in commands.iter().enumerate() {
        let end = commands.get(n + 1).copied().unwrap_or(d.len());
        let args: Vec<f32> = d[start + 1..end]
            .split([' ', ','])
            .filter(|s| !s.is_empty())
            .map(|s| s.parse().expect("パスの数値を読めません"))
            .collect();
        match &d[start..=start] {
            "M" => {
                at = [args[0], args[1]];
                out.push(vec![at]);
            }
            "H" | "V" => {
                at[usize::from(&d[start..=start] == "V")] = args[0];
                out.last_mut().expect("M がありません").push(at);
            }
            "C" => {
                for c in args.as_chunks::<6>().0 {
                    let from = at;
                    for k in 1..=STEPS {
                        let t = k as f32 / STEPS as f32;
                        let u = 1. - t;
                        at = [0, 1].map(|i| {
                            u * u * u * from[i] + 3. * u * u * t * c[i] + 3. * u * t * t * c[i + 2] + t * t * t * c[i + 4]
                        });
                        out.last_mut().expect("M がありません").push(at);
                    }
                }
            }
            "Z" => {}
            other => panic!("対応していないパス命令です: {other}"),
        }
    }
    out
}

/// 図形を重ねて 1 ピクセルの色を返す。
fn shade(x: f32, y: f32, badge: &Badge, scale: f32) -> Rgba {
    let origin = 1. - scale;
    if x > origin
        && y > origin
        && let Some(c) = badge.shade((x - origin) / scale * 256., (y - origin) / scale * 256.)
    {
        return c;
    }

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
    px
}

fn render(size: u32, badge: &Badge) -> Vec<u8> {
    let scale = badge_scale(size);
    const SS: u32 = 4;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for pxl in 0..size {
            let mut acc = [0f32; 4];
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = (pxl as f32 + (sx as f32 + 0.5) / SS as f32) / size as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / SS as f32) / size as f32;
                    let c = shade(x, y, badge, scale);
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
    let badge = Badge::parse(&std::fs::read_to_string(assets.join("brand/re-badge.svg"))?);
    let sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256];
    let images: Vec<(u32, Vec<u8>)> = sizes.iter().map(|&s| (s, encode_png(s, &render(s, &badge)))).collect();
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
    fn badge_shape() {
        let badge = Badge::parse(include_str!("../../../assets/brand/re-badge.svg"));
        assert_eq!(badge.contours.len(), 4); // 頭、r、e の外側と穴
        assert!(badge.shade(1., 1.).is_none()); // 角丸の外は透明
        assert_eq!(badge.shade(128., 4.), Some(hex(0xFFFFFF))); // 白縁
        assert_eq!(badge.shade(128., 20.), Some(hex(0x222222))); // 下地
        let at = |x: f32, y: f32| badge.shade((x - 128.) * 0.86 + 128., (y - 128.) * 0.86 + 128.);
        assert_eq!(at(55., 200.), Some(hex(0xFFFFFF))); // r の脚
        assert_eq!(at(155., 152.), Some(hex(0x222222))); // e の穴
    }

    #[test]
    fn png_signature() {
        let png = encode_png(2, &[0u8; 16]);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
}
