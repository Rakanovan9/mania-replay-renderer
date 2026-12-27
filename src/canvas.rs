use image::{imageops, RgbaImage};
/// Red, green, blue, alpha.
pub type Color = [u8; 4];
use tiny_skia::{
    FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform,
};

#[inline(always)]
pub(crate) fn blend_px(dst: &mut [u8], sr: u8, sg: u8, sb: u8, sa: u32) {
    if sa == 0 {
        return;
    }
    if sa >= 255 {
        dst[0] = sr;
        dst[1] = sg;
        dst[2] = sb;
        dst[3] = 255;
        return;
    }
    let da = dst[3] as u32;
    let inv_sa = 255 - sa;
    let out_a = sa + (da * inv_sa + 127) / 255;
    if out_a == 0 {
        dst[..4].fill(0);
        return;
    }
    let src = [sr as u32, sg as u32, sb as u32];
    let denom = out_a * 255;
    let half = out_a * 127;
    for ch_i in 0..3 {
        let num = src[ch_i] * sa * 255 + (dst[ch_i] as u32) * da * inv_sa;
        dst[ch_i] = ((num + half) / denom).min(255) as u8;
    }
    dst[3] = out_a.min(255) as u8;
}

/// Straight-alpha Porter-Duff `source-over` compositing with clipping.
pub fn blit(canvas: &mut RgbaImage, sprite: &RgbaImage, x: i32, y: i32) {
    let (cw, ch) = (canvas.width() as i32, canvas.height() as i32);
    let (sw, sh) = (sprite.width() as i32, sprite.height() as i32);

    let sx0 = (-x).max(0);
    let sy0 = (-y).max(0);
    let sx1 = sw.min(cw - x);
    let sy1 = sh.min(ch - y);
    if sx1 <= sx0 || sy1 <= sy0 {
        return;
    }

    let c_raw = canvas.as_mut();
    let s_raw = sprite.as_raw();
    let c_stride = (cw as usize) * 4;
    let s_stride = (sw as usize) * 4;

    for row in 0..(sy1 - sy0) {
        let dy = (y + sy0 + row) as usize;
        let sy = (sy0 + row) as usize;
        let c_row = &mut c_raw[dy * c_stride..(dy + 1) * c_stride];
        let s_row = &s_raw[sy * s_stride..(sy + 1) * s_stride];

        // Same result as blend_px per pixel, faster: groups of 4 fully transparent source pixels are skipped, and a
        // source pixel that is opaque or lands on a transparent destination pixel is copied (no divisions).
        let d = &mut c_row[((x + sx0) as usize) * 4..((x + sx1) as usize) * 4];
        let s = &s_row[(sx0 as usize) * 4..(sx1 as usize) * 4];
        let mut d16 = d.chunks_exact_mut(16);
        let mut s16 = s.chunks_exact(16);
        for (dg, sg) in (&mut d16).zip(&mut s16) {
            if u128::from_ne_bytes(sg.try_into().unwrap()) == 0 {
                continue;
            }
            for (dp, sp) in dg.chunks_exact_mut(4).zip(sg.chunks_exact(4)) {
                blend_fast(dp, sp);
            }
        }
        for (dp, sp) in d16.into_remainder().chunks_exact_mut(4).zip(s16.remainder().chunks_exact(4)) {
            blend_fast(dp, sp);
        }
    }
}

#[inline(always)]
fn blend_fast(dp: &mut [u8], sp: &[u8]) {
    let sa = sp[3] as u32;
    if sa == 0 {
        return;
    }
    if sa == 255 || dp[3] == 0 {
        dp.copy_from_slice(sp);
    } else {
        blend_px(dp, sp[0], sp[1], sp[2], sa);
    }
}

/// Premultiplied Lanczos3 resize so transparent edges never develop dark fringes.
pub fn downsample(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let w = w.max(1);
    let h = h.max(1);
    let mut premul = img.clone();
    for px in premul.pixels_mut() {
        let a = px[3] as u32;
        px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
        px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
        px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
    }

    let resized = imageops::resize(&premul, w, h, imageops::FilterType::Lanczos3);
    let mut out = resized;
    for px in out.pixels_mut() {
        let a = px[3] as u32;
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            px[0] = ((px[0] as u32 * 255 + a / 2) / a).min(255) as u8;
            px[1] = ((px[1] as u32 * 255 + a / 2) / a).min(255) as u8;
            px[2] = ((px[2] as u32 * 255 + a / 2) / a).min(255) as u8;
        }
    }
    out
}

/// Scale + centre-crop an image to fill `w x h`.
pub fn cover(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let s = (w as f64 / img.width() as f64).max(h as f64 / img.height() as f64);
    let nw = w.max((img.width() as f64 * s) as u32 + 1);
    let nh = h.max((img.height() as f64 * s) as u32 + 1);
    let scaled = imageops::resize(img, nw, nh, imageops::FilterType::Lanczos3);
    let x = (nw - w) / 2;
    let y = (nh - h) / 2;
    imageops::crop_imm(&scaled, x, y, w, h).to_image()
}

/// Convert a premultiplied `tiny_skia::Pixmap` to a straight-alpha `RgbaImage`.
pub fn pixmap_to_rgba(pm: &Pixmap) -> RgbaImage {
    let mut out = RgbaImage::new(pm.width(), pm.height());
    let src = pm.data();
    let dst = out.as_mut();
    for i in (0..src.len()).step_by(4) {
        let a = src[i + 3] as u32;
        if a == 0 {
            dst[i..i + 4].fill(0);
        } else if a == 255 {
            dst[i..i + 4].copy_from_slice(&src[i..i + 4]);
        } else {
            dst[i] = ((src[i] as u32 * 255 + a / 2) / a).min(255) as u8;
            dst[i + 1] = ((src[i + 1] as u32 * 255 + a / 2) / a).min(255) as u8;
            dst[i + 2] = ((src[i + 2] as u32 * 255 + a / 2) / a).min(255) as u8;
            dst[i + 3] = a as u8;
        }
    }
    out
}

pub fn rounded_sprite(w: u32, h: u32, radius: f32, color: Color) -> RgbaImage {
    let w = w.max(1);
    let h = h.max(1);
    let mut pm = Pixmap::new(w, h).unwrap();
    let r = radius.min(w as f32 / 2.0).min(h as f32 / 2.0).max(0.0);

    let mut pb = PathBuilder::new();
    let (wf, hf) = (w as f32, h as f32);
    if r <= 0.0 {
        pb.move_to(0.0, 0.0);
        pb.line_to(wf, 0.0);
        pb.line_to(wf, hf);
        pb.line_to(0.0, hf);
        pb.close();
    } else {
        let k = 0.552_284_8 * r;
        pb.move_to(r, 0.0);
        pb.line_to(wf - r, 0.0);
        pb.cubic_to(wf - r + k, 0.0, wf, r - k, wf, r);
        pb.line_to(wf, hf - r);
        pb.cubic_to(wf, hf - r + k, wf - r + k, hf, wf - r, hf);
        pb.line_to(r, hf);
        pb.cubic_to(r - k, hf, 0.0, hf - r + k, 0.0, hf - r);
        pb.line_to(0.0, r);
        pb.cubic_to(0.0, r - k, r - k, 0.0, r, 0.0);
        pb.close();
    }

    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
        paint.anti_alias = true;
        pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }

    pixmap_to_rgba(&pm)
}

pub fn rounded_outline(w: u32, h: u32, radius: f32, color: Color, width: f32) -> RgbaImage {
    let w = w.max(1);
    let h = h.max(1);
    let mut pm = Pixmap::new(w, h).unwrap();
    let inset = width / 2.0;
    let wf = (w as f32 - width).max(0.0);
    let hf = (h as f32 - width).max(0.0);
    let r = (radius - inset).max(0.0).min(wf / 2.0).min(hf / 2.0);
    let k = 0.552_284_8 * r;

    let mut pb = PathBuilder::new();
    pb.move_to(inset + r, inset);
    pb.line_to(inset + wf - r, inset);
    pb.cubic_to(inset + wf - r + k, inset, inset + wf, inset + r - k, inset + wf, inset + r);
    pb.line_to(inset + wf, inset + hf - r);
    pb.cubic_to(
        inset + wf,
        inset + hf - r + k,
        inset + wf - r + k,
        inset + hf,
        inset + wf - r,
        inset + hf,
    );
    pb.line_to(inset + r, inset + hf);
    pb.cubic_to(inset + r - k, inset + hf, inset, inset + hf - r + k, inset, inset + hf - r);
    pb.line_to(inset, inset + r);
    pb.cubic_to(inset, inset + r - k, inset + r - k, inset, inset + r, inset);
    pb.close();

    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
        paint.anti_alias = true;
        let stroke = Stroke {
            width,
            ..Stroke::default()
        };
        pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    pixmap_to_rgba(&pm)
}

/// Axis-aligned rectangle with fractional-edge anti-aliasing on `x`, blended in place with zero allocations.
pub fn rect(canvas: &mut RgbaImage, box_: [f64; 4], color: Color) {
    let [x0, y0, x1, y1] = box_;
    if x1 - x0 <= 0.0 || y1 - y0 <= 0.0 || color[3] == 0 {
        return;
    }
    let ix0 = x0.floor() as i32;
    let ix1 = x1.ceil() as i32;
    let iy0 = y0 as i32;
    let h = ((y1 - y0) as i32).max(1);
    let w = (ix1 - ix0).max(1);

    let (cw, ch) = (canvas.width() as i32, canvas.height() as i32);
    let sx0 = (-ix0).max(0);
    let sy0 = (-iy0).max(0);
    let sx1 = w.min(cw - ix0);
    let sy1 = h.min(ch - iy0);
    if sx1 <= sx0 || sy1 <= sy0 {
        return;
    }

    let ca = color[3] as f64;
    let (a_left, a_right) = if w == 1 {
        let a = (ca * (x1 - x0).clamp(0.0, 1.0)).round() as u8 as u32;
        (a, a)
    } else {
        let wl = 1.0_f64.min(1.0 - (x0 - ix0 as f64));
        let wr = 1.0_f64.min(1.0 - (ix1 as f64 - x1));
        ((ca * wl).round() as u8 as u32, (ca * wr).round() as u8 as u32)
    };
    let a_mid = color[3] as u32;

    let stride = (cw as usize) * 4;
    let c_raw = canvas.as_mut();
    for row in sy0..sy1 {
        let dy = (iy0 + row) as usize;
        let c_row = &mut c_raw[dy * stride..(dy + 1) * stride];
        for col in sx0..sx1 {
            let sa = if col == 0 {
                a_left
            } else if col == w - 1 {
                a_right
            } else {
                a_mid
            };
            let dx_off = ((ix0 + col) as usize) * 4;
            blend_px(&mut c_row[dx_off..dx_off + 4], color[0], color[1], color[2], sa);
        }
    }
}

/// Open an image by its contents, not its extension (skins and maps have JPEGs named `.png`;
/// `image::open` trusts the extension).
pub fn open_image<P: AsRef<std::path::Path>>(path: P) -> image::ImageResult<image::DynamicImage> {
    image::ImageReader::open(path)?.with_guessed_format()?.decode()
}

/// The ordered 8x8 dither threshold.
pub fn bayer(i: usize, j: usize) -> f64 {
    const B4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    const Q: [[u8; 2]; 2] = [[0, 2], [3, 1]];
    (4 * B4[j % 4][i % 4] + Q[(j % 8) / 4][(i % 8) / 4]) as f64 / 64.0 + 1.0 / 128.0
}
