//! Spool's icon, drawn in code so one design yields every size and format: the
//! tray icons at run time, the Windows `.exe` icon at build time (`build.rs`
//! includes this file), and the macOS `.icns` / PNGs via `spool icon <dir>`.
//!
//! The design is the idea itself: a focused column (amber) in a strip whose
//! neighbours slide off both edges, with position dots underneath.
//!
//! Self-contained on purpose (no crate imports), so `build.rs` can include it.

/// A square straight-alpha RGBA image.
pub struct Image {
    pub size: u32,
    pub rgba: Vec<u8>,
}

/// A shape's signed distance, in pixels, from a point (negative inside).
type Shape<'a> = &'a dyn Fn(f32, f32) -> f32;

/// Premultiplied float pixels, composited with "over".
struct Canvas {
    size: u32,
    scale: f32,
    pixels: Vec<[f32; 4]>,
}

impl Canvas {
    fn new(size: u32) -> Canvas {
        let len = usize::try_from(size).unwrap_or(0).pow(2);
        Canvas {
            size,
            scale: f32::from(u16::try_from(size).unwrap_or(u16::MAX)),
            pixels: vec![[0.0; 4]; len],
        }
    }

    /// Paints `color(x, y)` (straight RGBA, unit coordinates) inside `shape`,
    /// limited to `clip`; edges are anti-aliased over one pixel.
    fn fill(
        &mut self,
        shape: Shape<'_>,
        clip: Option<Shape<'_>>,
        color: &dyn Fn(f32, f32) -> [f32; 4],
    ) {
        let row = usize::try_from(self.size).unwrap_or(0);
        for (i, px) in self.pixels.iter_mut().enumerate() {
            let (x, y) = (unit(i % row, self.scale), unit(i / row, self.scale));
            let coverage = |s: Shape<'_>| (0.5 - s(x, y) * self.scale).clamp(0.0, 1.0);
            let cover = coverage(shape) * clip.map_or(1.0, coverage);
            if cover <= 0.0 {
                continue;
            }
            let [r, g, b, a] = color(x, y);
            let a = a * cover;
            for (dst, src) in px.iter_mut().zip([r * a, g * a, b * a, a]) {
                *dst = src + *dst * (1.0 - a);
            }
        }
    }

    fn image(self) -> Image {
        let rgba = self
            .pixels
            .iter()
            .flat_map(|&[r, g, b, a]| {
                let straight = |c: f32| if a > 0.0 { c / a } else { 0.0 };
                [
                    byte(straight(r)),
                    byte(straight(g)),
                    byte(straight(b)),
                    byte(a),
                ]
            })
            .collect();
        Image {
            size: self.size,
            rgba,
        }
    }
}

/// The centre of pixel `i`, in unit coordinates.
fn unit(i: usize, scale: f32) -> f32 {
    (f32::from(u16::try_from(i).unwrap_or(u16::MAX)) + 0.5) / scale
}

/// 0.0–1.0 to 0–255.
fn byte(v: f32) -> u8 {
    // Clamped and rounded to 0.0..=255.0 first, so the cast is exact.
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// A rounded rectangle from (x0, y0) to (x1, y1) with corner radius r.
fn rounded(x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> impl Fn(f32, f32) -> f32 {
    let (cx, cy, hx, hy) = (
        (x0 + x1) / 2.0,
        (y0 + y1) / 2.0,
        (x1 - x0) / 2.0,
        (y1 - y0) / 2.0,
    );
    move |x, y| {
        let qx = (x - cx).abs() - hx + r;
        let qy = (y - cy).abs() - hy + r;
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
    }
}

fn circle(cx: f32, cy: f32, r: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| (x - cx).hypot(y - cy) - r
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 4] {
    let c = |i: usize| a[i] + (b[i] - a[i]) * t.clamp(0.0, 1.0);
    [c(0), c(1), c(2), 1.0]
}

/// The full-colour app icon.
pub fn app_icon(size: u32) -> Image {
    let mut canvas = Canvas::new(size);
    let tile = rounded(0.06, 0.06, 0.94, 0.94, 0.2);
    let tile_shape: Shape<'_> = &tile;
    canvas.fill(&tile, None, &|_, y| {
        mix([0.36, 0.33, 0.93], [0.17, 0.15, 0.45], (y - 0.06) / 0.88)
    });
    let side = |_: f32, _: f32| [1.0, 1.0, 1.0, 0.32];
    canvas.fill(
        &rounded(-0.12, 0.25, 0.27, 0.71, 0.05),
        Some(tile_shape),
        &side,
    );
    canvas.fill(
        &rounded(0.73, 0.25, 1.12, 0.71, 0.05),
        Some(tile_shape),
        &side,
    );
    canvas.fill(&rounded(0.33, 0.19, 0.67, 0.75, 0.06), None, &|_, y| {
        mix([1.0, 0.82, 0.36], [0.96, 0.6, 0.05], (y - 0.19) / 0.56)
    });
    for (x, alpha) in [(0.42, 0.42), (0.5, 1.0), (0.58, 0.42)] {
        canvas.fill(&circle(x, 0.845, 0.024), None, &|_, _| {
            [1.0, 1.0, 1.0, alpha]
        });
    }
    canvas.image()
}

/// The menu bar glyph: black with alpha only, as macOS template images are, so
/// the system tints it for light and dark menu bars.
#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "the macOS menu bar only")
)]
pub fn template(size: u32) -> Image {
    let mut canvas = Canvas::new(size);
    let side = |_: f32, _: f32| [0.0, 0.0, 0.0, 0.45];
    canvas.fill(&rounded(-0.06, 0.2, 0.22, 0.8, 0.08), None, &side);
    canvas.fill(&rounded(0.78, 0.2, 1.06, 0.8, 0.08), None, &side);
    canvas.fill(&rounded(0.3, 0.1, 0.7, 0.9, 0.1), None, &|_, _| {
        [0.0, 0.0, 0.0, 1.0]
    });
    canvas.image()
}

/// Encodes a PNG (zlib "stored" blocks: no compression, no dependencies; the
/// icons are small enough that it doesn't matter).
pub fn png(image: &Image) -> Vec<u8> {
    let row = usize::try_from(image.size).unwrap_or(0) * 4;
    let raw: Vec<u8> = image
        .rgba
        .chunks(row.max(1))
        .flat_map(|line| std::iter::once(0).chain(line.iter().copied()))
        .collect();
    let mut zlib = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(0xFFFF).collect();
    for (i, block) in blocks.iter().enumerate() {
        let len = u16::try_from(block.len()).unwrap_or(u16::MAX);
        zlib.push(u8::from(i + 1 == blocks.len()));
        zlib.extend(len.to_le_bytes());
        zlib.extend((!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend(adler32(&raw).to_be_bytes());

    let mut header = Vec::with_capacity(13);
    header.extend(image.size.to_be_bytes());
    header.extend(image.size.to_be_bytes());
    header.extend([8, 6, 0, 0, 0]); // 8-bit RGBA, no interlace
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    for (kind, data) in [(b"IHDR", header), (b"IDAT", zlib), (b"IEND", Vec::new())] {
        out.extend(u32::try_from(data.len()).unwrap_or(0).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(&data);
        out.extend(crc32(&out[start..]).to_be_bytes());
    }
    out
}

/// A Windows `.ico` holding each image as PNG (supported since Vista).
pub fn ico(images: &[Image]) -> Vec<u8> {
    let pngs: Vec<Vec<u8>> = images.iter().map(png).collect();
    let count = u16::try_from(images.len()).unwrap_or(0);
    let mut out = Vec::new();
    out.extend(0u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(count.to_le_bytes());
    let mut offset = 6 + 16 * u32::from(count);
    for (image, data) in images.iter().zip(&pngs) {
        let side = u8::try_from(image.size).unwrap_or(0); // 0 means 256
        let len = u32::try_from(data.len()).unwrap_or(0);
        out.extend([side, side, 0, 0]);
        out.extend(1u16.to_le_bytes());
        out.extend(32u16.to_le_bytes());
        out.extend(len.to_le_bytes());
        out.extend(offset.to_le_bytes());
        offset += len;
    }
    pngs.iter().for_each(|data| out.extend_from_slice(data));
    out
}

fn adler32(data: &[u8]) -> u32 {
    let (a, b) = data.iter().fold((1u32, 0u32), |(a, b), &byte| {
        let a = (a + u32::from(byte)) % 65521;
        (a, (b + a) % 65521)
    });
    (b << 16) | a
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32; // const context: `From` isn't const; n < 256
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
};

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &byte| {
        CRC_TABLE[usize::from((c ^ u32::from(byte)).to_le_bytes()[0])] ^ (c >> 8)
    })
}
