use image::{Rgba, RgbaImage};
use crate::canvas::Color;
use rustybuzz::ttf_parser::Tag;
use rustybuzz::{Face as BuzzFace, Feature, UnicodeBuffer};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno::Format;
use swash::FontRef;

use crate::canvas::blit;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FontSpec {
    /// which of `FontEngine::font_bytes`
    pub font: &'static str,
    pub wght_tenths: u32,
    pub wdth_tenths: u32,
    pub size: u32,
}

impl FontSpec {
    fn wght(&self) -> f32 {
        self.wght_tenths as f32 / 10.0
    }

    fn wdth(&self) -> f32 {
        self.wdth_tenths as f32 / 10.0
    }
}

/// Backup fonts for characters the main font lacks, in the order they're tried: (regular, bold) file names in
/// C:\Windows\Fonts. Loaded the first time a missing character shows up (the CJK files are big).
#[cfg(windows)]
const BACKUP_FONTS: &[(&str, &str)] = &[
    ("segoeui.ttf", "segoeuib.ttf"), // other Latin, Greek, Cyrillic
    ("YuGothM.ttc", "YuGothB.ttc"),  // Japanese
    ("malgun.ttf", "malgunbd.ttf"),  // Korean
    ("msyh.ttc", "msyhbd.ttc"),      // Chinese
    ("LeelawUI.ttf", ""),            // Thai
    ("Nirmala.ttc", ""),             // Indian scripts
    ("seguisym.ttf", ""),            // symbols (✦ ♪ ★ ...)
    ("arial.ttf", "arialbd.ttf"),
];

/// The fonts used where Windows' own aren't there: they come with the program (fonts/OFL.txt).
#[cfg(not(windows))]
const OWN_FONTS: [&[u8]; 2] = [include_bytes!("../fonts/BarlowSemiCondensed-Medium.ttf"), include_bytes!("../fonts/BarlowSemiCondensed-Bold.ttf")];

/// What Linux itself would use for a language.
#[cfg(not(windows))]
fn system_fonts() -> Vec<(Vec<u8>, Option<Vec<u8>>)> {
    let file = |language: &&str| {
        let out = std::process::Command::new("fc-match").args(["-f", "%{file}", &format!("sans:lang={language}")]).output().ok()?;
        fs::read(String::from_utf8_lossy(&out.stdout).trim()).ok()
    };
    ["en", "ru", "ja", "ko", "zh-cn", "th", "hi"].iter().filter_map(file).map(|font| (font, None)).collect()
}

fn backup_fonts() -> &'static [(Vec<u8>, Option<Vec<u8>>)] {
    static FONTS: OnceLock<Vec<(Vec<u8>, Option<Vec<u8>>)>> = OnceLock::new();
    FONTS.get_or_init(|| {
        #[cfg(not(windows))]
        return system_fonts();
        #[cfg(windows)]
        {
        let dir = Path::new("C:/Windows/Fonts");
        BACKUP_FONTS
            .iter()
            .filter_map(|(regular, bold)| {
                let r = fs::read(dir.join(regular)).ok()?;
                let b = if bold.is_empty() { None } else { fs::read(dir.join(bold)).ok() };
                Some((r, b))
            })
            .collect()
        }
    })
}

const MAX_CACHE_ENTRIES: usize = 8192;

thread_local! {
    static SCALE_CTX: RefCell<ScaleContext> = RefCell::new(ScaleContext::new());
}

#[derive(Clone)]
struct CachedMask {
    mask: Vec<u8>,
    w: u32,
    h: u32,
    min_x: i32,
    min_y: i32,
    baseline_y: f32,
    advance: f32,
    ink_rel: [i32; 4],
    empty: bool,
}

fn anchor_offsets(cm: &CachedMask, anchor: &str) -> (i32, i32) {
    if cm.empty {
        return (0, 0);
    }
    let h_anc = anchor.chars().next().unwrap_or('l');
    let v_anc = anchor.chars().nth(1).unwrap_or('a');

    let left = match h_anc {
        'r' => cm.min_x - cm.advance.round() as i32,
        _ => cm.min_x,
    };
    let top = match v_anc {
        's' => cm.min_y - cm.baseline_y.round() as i32,
        _ => cm.min_y,
    };
    (left, top)
}

/// A font (as in `FontSpec`), its weight and its width (tenths).
type Style = (&'static str, u32, u32);

pub struct FontEngine {
    regular: Style,
    bold: Style,
    font_bytes: HashMap<&'static str, Vec<u8>>,
    /// Set the text like osu! does: small digits, no kerning, no joined letters.
    osu: bool,
    mask_cache: RwLock<HashMap<FontSpec, HashMap<String, Arc<CachedMask>>>>,
    cache_entries: AtomicUsize,
}

impl FontEngine {
    /// Our own two: Windows' Bahnschrift, elsewhere the ones that come with the program.
    pub fn new() -> Self {
        #[cfg(windows)]
        let (font_bytes, regular, bold) = {
            let files = ["C:/Windows/Fonts/bahnschrift.ttf", "C:/Windows/Fonts/segoeui.ttf", "C:/Windows/Fonts/arial.ttf"];
            let font = files.into_iter().find_map(|f| fs::read(f).ok());
            (font.map(|f| ("own", f)).into_iter().collect(), ("own", 3500, 875), ("own", 6000, 875))
        };
        #[cfg(not(windows))]
        let (font_bytes, regular, bold) = {
            let fonts = HashMap::from([("own", OWN_FONTS[0].to_vec()), ("own bold", OWN_FONTS[1].to_vec())]);
            (fonts, ("own", 4000, 1000), ("own bold", 7000, 1000))
        };
        Self::of(font_bytes, regular, bold, false)
    }

    fn of(font_bytes: HashMap<&'static str, Vec<u8>>, regular: Style, bold: Style, osu: bool) -> Self {
        Self { regular, bold, font_bytes, osu, mask_cache: RwLock::new(HashMap::new()), cache_entries: AtomicUsize::new(0) }
    }

    /// One of osu!'s own interface fonts ("Aller Light", "Aller"), read from the osu! installation. None: it isn't there.
    pub fn osu(folder: &Path, name: &str) -> Option<Self> {
        let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let dll = fs::read(folder.join("osu!ui.dll")).ok()?;
        let font = dll.windows(5).enumerate().filter(|(_, w)| *w == [0, 1, 0, 0, 0]).find_map(|(i, _)| {
            let font = &dll[i..dll.len().min(i + (1 << 20))]; // the font is about 130 KB
            let names = BuzzFace::from_slice(font, 0)?.names();
            names.into_iter().any(|n| n.name_id == 4 && n.name == name).then(|| font.to_vec())
        })?;
        let style = ("osu!", 4000, 1000);
        Some(Self::of(HashMap::from([("osu!", font)]), style, style, true))
    }

    pub fn spec(&self, size: u32, bold: bool) -> FontSpec {
        let (font, wght_tenths, wdth_tenths) = if bold { self.bold } else { self.regular };
        FontSpec { font, wght_tenths, wdth_tenths, size: size.max(1) }
    }

    fn primary_bytes(&self, spec: &FontSpec) -> Option<&[u8]> {
        self.font_bytes.get(spec.font).map(|v| v.as_slice())
    }

    /// Splits text into runs of (font bytes, text): characters the main font lacks (symbols, Japanese, Korean,
    /// Chinese, ...) are drawn in the first backup font that has them, everything else stays in the main font.
    fn font_runs<'a>(&'a self, primary: &'a [u8], spec: &FontSpec, text: &str) -> Vec<(&'a [u8], String)> {
        let primary_face = BuzzFace::from_slice(primary, 0);
        let has_primary = |ch: char| primary_face.as_ref().is_some_and(|f| f.glyph_index(ch).is_some());
        let bold = spec.wght_tenths >= 6000;
        let mut backups: Option<Vec<(&'static [u8], Option<BuzzFace<'static>>)>> = None;
        let mut runs: Vec<(&'a [u8], String)> = Vec::new();
        for ch in text.chars() {
            let font: &'a [u8] = if ch.is_whitespace() || ch.is_control() || has_primary(ch) {
                primary
            } else {
                let faces = backups.get_or_insert_with(|| {
                    backup_fonts()
                        .iter()
                        .map(|(regular, bold_face)| {
                            let bytes: &[u8] = if bold { bold_face.as_deref().unwrap_or(regular) } else { regular };
                            (bytes, BuzzFace::from_slice(bytes, 0))
                        })
                        .collect()
                });
                faces
                    .iter()
                    .find(|(_, f)| f.as_ref().is_some_and(|face| face.glyph_index(ch).is_some()))
                    .map(|(b, _)| *b)
                    .unwrap_or(primary)
            };
            match runs.last_mut() {
                Some((f, s)) if std::ptr::eq(*f, font) => s.push(ch),
                _ => runs.push((font, ch.to_string())),
            }
        }
        runs
    }

    fn insert_cache(&self, spec: &FontSpec, text: &str, val: Arc<CachedMask>) {
        let mut cache = self.mask_cache.write().unwrap();
        if self.cache_entries.load(Ordering::Relaxed) >= MAX_CACHE_ENTRIES {
            cache.clear();
            self.cache_entries.store(0, Ordering::Relaxed);
        }
        let inner = cache.entry(spec.clone()).or_default();
        if inner.insert(text.to_string(), val).is_none() {
            self.cache_entries.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn empty_mask(advance: f32) -> Arc<CachedMask> {
        Arc::new(CachedMask {
            mask: vec![0],
            w: 1,
            h: 1,
            min_x: 0,
            min_y: 0,
            baseline_y: 0.0,
            advance,
            ink_rel: [0, 0, 1, 1],
            empty: true,
        })
    }

    fn render_mask(&self, spec: &FontSpec, text: &str) -> Arc<CachedMask> {
        {
            let cache = self.mask_cache.read().unwrap();
            if let Some(cached) = cache.get(spec).and_then(|m| m.get(text)) {
                return Arc::clone(cached);
            }
        }

        let Some(bytes) = self.primary_bytes(spec) else {
            let empty = Self::empty_mask(0.0);
            self.insert_cache(spec, text, Arc::clone(&empty));
            return empty;
        };

        let Some(mut face) = BuzzFace::from_slice(bytes, 0) else {
            let empty = Self::empty_mask(0.0);
            self.insert_cache(spec, text, Arc::clone(&empty));
            return empty;
        };

        let wght = spec.wght();
        let wdth = spec.wdth();
        let _ = face.set_variation(Tag::from_bytes(b"wght"), wght);
        let _ = face.set_variation(Tag::from_bytes(b"wdth"), wdth);

        let font_size = spec.size as f32;
        // the main font sets the baseline; backup-font runs sit on the same one
        let baseline_y = (face.ascender() as f32) * font_size / face.units_per_em().max(1) as f32;

        struct GlyphBitmap {
            x: i32,
            y: i32,
            w: u32,
            h: u32,
            alpha: Vec<u8>,
        }

        let mut glyphs = Vec::new();
        let mut run_x = 0.0_f32; // where the current run starts, in pixels
        let runs = self.font_runs(bytes, spec, text);

        SCALE_CTX.with(|ctx_cell| {
            let mut scale_ctx = ctx_cell.borrow_mut();
            for (run_bytes, run_text) in runs {
                let Some(mut run_face) = BuzzFace::from_slice(run_bytes, 0) else { continue };
                let _ = run_face.set_variation(Tag::from_bytes(b"wght"), wght);
                let _ = run_face.set_variation(Tag::from_bytes(b"wdth"), wdth);
                let scale = font_size / run_face.units_per_em().max(1) as f32;

                let mut buf = UnicodeBuffer::new();
                buf.push_str(&run_text);
                let mut features = Vec::new();
                if self.osu {
                    features.extend([b"kern", b"liga"].map(|t| Feature::new(Tag::from_bytes(t), 0, ..)));
                    let digits = run_text.char_indices().filter(|(_, c)| c.is_ascii_digit());
                    // `..=i + 1`: rustybuzz leaves out the last place of a range
                    features.extend(digits.map(|(i, _)| Feature::new(Tag::from_bytes(b"smcp"), 1, i..=i + 1)));
                }
                let glyph_buf = rustybuzz::shape(&run_face, &features, buf);
                let mut pen_x = 0.0_f32;

                if let Some(font_ref) = FontRef::from_index(run_bytes, 0) {
                    let variations = [("wght", wght), ("wdth", wdth)];
                    let mut scaler = scale_ctx
                        .builder(font_ref)
                        .size(font_size)
                        .hint(true)
                        .variations(&variations)
                        .build();

                    for (info, pos) in glyph_buf.glyph_infos().iter().zip(glyph_buf.glyph_positions()) {
                        let gid = info.glyph_id as u16;
                        let gx_base = run_x + (pen_x + pos.x_offset as f32) * scale;
                        let gy_base = baseline_y - (pos.y_offset as f32) * scale;

                        if let Some(img) = Render::new(&[
                            Source::Outline,
                            Source::Bitmap(StrikeWith::BestFit),
                        ])
                        .format(Format::Alpha)
                        .render(&mut scaler, gid)
                        {
                            let gx = gx_base.round() as i32 + img.placement.left;
                            let gy = gy_base.round() as i32 - img.placement.top;
                            glyphs.push(GlyphBitmap {
                                x: gx,
                                y: gy,
                                w: img.placement.width,
                                h: img.placement.height,
                                alpha: img.data,
                            });
                        }

                        pen_x += pos.x_advance as f32;
                    }
                }
                run_x += pen_x * scale;
            }
        });

        let advance = run_x;

        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;

        for g in &glyphs {
            if g.w > 0 && g.h > 0 {
                min_x = min_x.min(g.x);
                min_y = min_y.min(g.y);
                max_x = max_x.max(g.x + g.w as i32);
                max_y = max_y.max(g.y + g.h as i32);
            }
        }

        if min_x >= max_x || min_y >= max_y {
            let empty = Self::empty_mask(advance);
            self.insert_cache(spec, text, Arc::clone(&empty));
            return empty;
        }

        let w = (max_x - min_x) as u32;
        let h = (max_y - min_y) as u32;
        let mut mask = vec![0u8; (w * h) as usize];

        for g in &glyphs {
            for row in 0..g.h {
                for col in 0..g.w {
                    let a = g.alpha[(row * g.w + col) as usize];
                    if a == 0 {
                        continue;
                    }
                    let dx = (g.x - min_x + col as i32) as u32;
                    let dy = (g.y - min_y + row as i32) as u32;
                    let idx = (dy * w + dx) as usize;
                    mask[idx] = mask[idx].max(a);
                }
            }
        }

        let mut ink_x0 = w as i32;
        let mut ink_y0 = h as i32;
        let mut ink_x1 = 0i32;
        let mut ink_y1 = 0i32;
        for y in 0..h {
            for x in 0..w {
                if mask[(y * w + x) as usize] > 40 {
                    ink_x0 = ink_x0.min(x as i32);
                    ink_y0 = ink_y0.min(y as i32);
                    ink_x1 = ink_x1.max(x as i32 + 1);
                    ink_y1 = ink_y1.max(y as i32 + 1);
                }
            }
        }
        if ink_x0 >= ink_x1 || ink_y0 >= ink_y1 {
            ink_x0 = 0;
            ink_y0 = 0;
            ink_x1 = 1;
            ink_y1 = 1;
        }

        let res = Arc::new(CachedMask {
            mask,
            w,
            h,
            min_x,
            min_y,
            baseline_y,
            advance,
            ink_rel: [ink_x0, ink_y0, ink_x1, ink_y1],
            empty: false,
        });
        self.insert_cache(spec, text, Arc::clone(&res));
        res
    }

    pub fn text_length(&self, text: &str, spec: &FontSpec) -> f64 {
        if text.is_empty() {
            return 0.0;
        }
        {
            let cache = self.mask_cache.read().unwrap();
            if let Some(cached) = cache.get(spec).and_then(|m| m.get(text)) {
                return cached.advance as f64;
            }
        }
        let Some(bytes) = self.primary_bytes(spec) else {
            return 0.0;
        };
        if BuzzFace::from_slice(bytes, 0).is_none() {
            return 0.0;
        }
        let wght = spec.wght();
        let wdth = spec.wdth();
        let font_size = spec.size as f32;
        let mut run_x = 0.0_f32;
        for (run_bytes, run_text) in self.font_runs(bytes, spec, text) {
            let Some(mut run_face) = BuzzFace::from_slice(run_bytes, 0) else { continue };
            let _ = run_face.set_variation(Tag::from_bytes(b"wght"), wght);
            let _ = run_face.set_variation(Tag::from_bytes(b"wdth"), wdth);
            let scale = font_size / run_face.units_per_em().max(1) as f32;
            let mut buf = UnicodeBuffer::new();
            buf.push_str(&run_text);
            let glyph_buf = rustybuzz::shape(&run_face, &[], buf);
            let mut pen_x = 0.0_f32;
            if FontRef::from_index(run_bytes, 0).is_some() {
                for pos in glyph_buf.glyph_positions() {
                    pen_x += pos.x_advance as f32;
                }
            }
            run_x += pen_x * scale;
        }
        run_x as f64
    }

    pub fn ink_box(&self, text: &str, spec: &FontSpec, anchor: &str) -> [i32; 4] {
        let cm = self.render_mask(spec, text);
        if cm.empty {
            return [0, 0, 1, 1];
        }
        let (left, top) = anchor_offsets(&cm, anchor);
        [
            left + cm.ink_rel[0],
            top + cm.ink_rel[1],
            left + cm.ink_rel[2],
            top + cm.ink_rel[3],
        ]
    }

    pub fn draw_text(
        &self,
        canvas: &mut RgbaImage,
        xy: (f64, f64),
        text: &str,
        spec: &FontSpec,
        color: Color,
        anchor: &str,
    ) {
        if text.is_empty() || color[3] == 0 {
            return;
        }
        let cm = self.render_mask(spec, text);
        let (left, top) = anchor_offsets(&cm, anchor);
        let x = (xy.0 + left as f64).round() as i32;
        let y = (xy.1 + top as f64).round() as i32;

        let (cw, ch) = (canvas.width() as i32, canvas.height() as i32);
        let (sw, sh) = (cm.w as i32, cm.h as i32);
        let sx0 = (-x).max(0);
        let sy0 = (-y).max(0);
        let sx1 = sw.min(cw - x);
        let sy1 = sh.min(ch - y);
        if sx1 <= sx0 || sy1 <= sy0 {
            return;
        }

        let c_raw = canvas.as_mut();
        let c_stride = (cw as usize) * 4;
        let s_stride = sw as usize;
        let a_scale = color[3] as u32;
        let solid = [color[0], color[1], color[2], 255];

        for row in 0..(sy1 - sy0) {
            let dy = (y + sy0 + row) as usize;
            let sy = (sy0 + row) as usize;
            let c_row = &mut c_raw[dy * c_stride..(dy + 1) * c_stride];
            let m_row = &cm.mask[sy * s_stride..(sy + 1) * s_stride];

            for col in 0..(sx1 - sx0) {
                let m = m_row[(sx0 + col) as usize] as u32;
                if m == 0 {
                    continue;
                }
                let sa = (m * a_scale + 127) / 255;
                if sa == 0 {
                    continue;
                }
                let dx_off = ((x + sx0 + col) as usize) * 4;
                if sa == 255 {
                    c_row[dx_off..dx_off + 4].copy_from_slice(&solid);
                    continue;
                }
                let da = c_row[dx_off + 3] as u32;
                let inv_sa = 255 - sa;
                let out_a = sa + (da * inv_sa + 127) / 255;
                if out_a == 0 {
                    c_row[dx_off..dx_off + 4].fill(0);
                    continue;
                }
                for ch_i in 0..3 {
                    let sc = color[ch_i] as u32;
                    let dc = c_row[dx_off + ch_i] as u32;
                    let num = sc * sa * 255 + dc * da * inv_sa;
                    c_row[dx_off + ch_i] = ((num + out_a * 127) / (out_a * 255)).min(255) as u8;
                }
                c_row[dx_off + 3] = out_a.min(255) as u8;
            }
        }
    }

    pub fn draw_outlined(
        &self,
        canvas: &mut RgbaImage,
        xy: (f64, f64),
        text: &str,
        spec: &FontSpec,
        color: Color,
        anchor: &str,
        stroke: i32,
    ) {
        if text.is_empty() {
            return;
        }
        let cm = self.render_mask(spec, text);
        let (left, top) = anchor_offsets(&cm, anchor);
        let r = stroke.max(1);
        let pad = r as u32;
        let w = cm.w + pad * 2 + r as u32;
        let h = cm.h + pad * 2 + r as u32;
        let mut fill = vec![0u8; (w * h) as usize];
        let mut edge = vec![0u8; (w * h) as usize];

        for y in 0..cm.h {
            for x in 0..cm.w {
                let a = cm.mask[(y * cm.w + x) as usize];
                if a == 0 {
                    continue;
                }
                let fx = x + pad;
                let fy = y + pad;
                fill[(fy * w + fx) as usize] = a;

                for dy in -r..=r {
                    for dx in -r..=r {
                        if dx * dx + dy * dy <= r * r {
                            let ex = (fx as i32 + dx) as u32;
                            let ey = (fy as i32 + dy) as u32;
                            let idx = (ey * w + ex) as usize;
                            edge[idx] = edge[idx].max(a);
                        }
                    }
                }
            }
        }

        let mut shadow = vec![0u8; (w * h) as usize];
        for y in 0..(h - r as u32) {
            for x in 0..(w - r as u32) {
                let src_a = edge[(y * w + x) as usize];
                let dst_idx = ((y + r as u32) * w + (x + r as u32)) as usize;
                shadow[dst_idx] = shadow[dst_idx].max(src_a);
            }
        }

        let mut black_layer = RgbaImage::new(w, h);
        let mut fill_layer = RgbaImage::new(w, h);
        let a_scale = color[3] as u32;

        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) as usize;
                let ba = edge[idx].max(shadow[idx]);
                *black_layer.get_pixel_mut(x, y) = Rgba([0, 0, 0, ba]);
                let fa = ((fill[idx] as u32 * a_scale + 127) / 255) as u8;
                *fill_layer.get_pixel_mut(x, y) = Rgba([color[0], color[1], color[2], fa]);
            }
        }

        let draw_x = (xy.0 + (left - r) as f64).round() as i32;
        let draw_y = (xy.1 + (top - r) as f64).round() as i32;
        blit(canvas, &black_layer, draw_x, draw_y);
        blit(canvas, &fill_layer, draw_x, draw_y);
    }
}
