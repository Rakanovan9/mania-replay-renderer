//! The result screen: osu!stable's ranking screen, drawn from the player's skin.

use crate::canvas::{blit, cover, downsample, open_image, rounded_outline, rounded_sprite};
use crate::hitsounds::resource_at;
use crate::text::{FontEngine, FontSpec};
use image::{Rgba, RgbaImage};
use crate::replay_input::{decode_frames, score_set_at, ReplayHeader, MOD_MIRROR};
use crate::replay_sim::{accuracy, hit_errors, rate, read_map};
use crate::skin::{find_image, skins_folder, SkinIni};
use std::collections::HashMap;
use std::path::Path;

/// The size every place here is measured on; the screen itself can be bigger and wider.
const CANVAS: (u32, u32) = (1440, 1080);
/// Canvas px per skin picture px (made for a 768-high screen) and per osu! unit (480-high).
pub(crate) const U: f64 = CANVAS.1 as f64 / 768.0;
const O: f64 = CANVAS.1 as f64 / 480.0;
const WHITE: [u8; 4] = [255; 4];
/// Our own grade letter, for a skin without the grade's picture.
const GOLD: [u8; 4] = [255, 214, 120, 255];
/// osu!'s health graph, measured on its screenshots (canvas px): the middle of the line at its first sample and at full
/// health, its length to the last sample, and how far down no health is.
const LINE_X: f64 = 371.5;
const LINE_Y: f64 = 866.0;
const LINE_W: f64 = 418.0;
const LINE_H: f64 = 194.0;
/// osu! draws the line in from the left over this long (real ms, measured on a recording).
const LINE_IN_MS: f64 = 4000.0;
/// The haze's middle on the canvas and how long one turn (clockwise) takes it, measured on a recording.
const HAZE: (f64, f64) = (736.0 * U, 320.0 * U);
const HAZE_TURN_MS: f64 = 20000.0;

/// The replay's mod bits and the skin picture osu! shows for each.
const MODS: [(i32, &str); 14] = [
    (1, "nofail"),
    (2, "easy"),
    (8, "hidden"),
    (16, "hardrock"),
    (32, "suddendeath"),
    (64, "doubletime"),
    (256, "halftime"),
    (512, "nightcore"),
    (1024, "flashlight"),
    (16384, "perfect"),
    (1 << 20, "fadein"),
    (1 << 21, "random"),
    (1 << 29, "scorev2"),
    (MOD_MIRROR, "mirror"),
];

/// The map's picture filling `w x h`, at `light` of its brightness; black without one.
pub(crate) fn map_picture(path: Option<&str>, w: u32, h: u32, light: f64) -> RgbaImage {
    let mut img = match path.and_then(|p| open_image(p).ok()) {
        Some(img) => cover(&img.to_rgba8(), w, h),
        None => RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 255])),
    };
    for p in img.pixels_mut() {
        p.0 = [0, 1, 2, 3].map(|i| if i == 3 { 255 } else { (p.0[i] as f64 * light).round() as u8 });
    }
    img
}

/// osu! dims the map picture to this on its ranking screen, measured on recordings.
pub(crate) const MAP_LIGHT: f64 = 0.6;

/// osu!'s own light and regular font.
pub(crate) fn osu_fonts() -> [Option<FontEngine>; 2] {
    ["Aller Light", "Aller"].map(|name| skins_folder().parent().and_then(|folder| FontEngine::osu(folder, name)))
}

/// What a ranking screen says.
pub(crate) struct Shown<'a> {
    /// "title", "artist", "version" and "mapper"
    pub map: &'a HashMap<String, String>,
    pub header: &'a ReplayHeader,
    pub osu_file: &'a Path,
    pub ur: Option<f64>,
}

/// The screen: finished, without the health line (which draws itself in), and with white for the map picture (where the haze
/// shows through, and how much).
pub struct Picture {
    pub full: RgbaImage,
    pub bare: RgbaImage,
    pub white: RgbaImage,
    /// the haze ("ranking-background-overlay"), as big as shown
    pub haze: RgbaImage,
}

impl Picture {
    /// `ms` (real) after it began to show: the health line as far as osu! has drawn it, the haze turning behind it all.
    pub fn at(&self, ms: f64) -> RgbaImage {
        let mut out = drawing_in(&self.full, &self.bare, ms);
        let (wide, high) = out.dimensions();
        let small = high as f64 / CANVAS.1 as f64;
        // from the right: a wide screen has the grade there too
        let (mx, my) = (wide as f64 - (CANVAS.0 as f64 - HAZE.0) * small, HAZE.1 * small);
        if self.haze.width() < 2 {
            return out;
        }
        let (w, h) = (self.haze.width() as f64, self.haze.height() as f64);
        let (sin, cos) = (ms / HAZE_TURN_MS * std::f64::consts::TAU).sin_cos();
        let reach = w.hypot(h) / 2.0;
        for y in (my - reach).max(0.0) as u32..((my + reach) as u32).min(high) {
            for x in (mx - reach).max(0.0) as u32..((mx + reach) as u32).min(wide) {
                // the haze picture's point that is here now
                let (dx, dy) = (x as f64 + 0.5 - mx, y as f64 + 0.5 - my);
                let (hx, hy) = (dx * cos + dy * sin + w / 2.0, dy * cos - dx * sin + h / 2.0);
                let Some(p) = image::imageops::sample_bilinear(&self.haze, (hx / w) as f32, (hy / h) as f32) else { continue };
                let white = self.white.get_pixel(x, y);
                let to = out.get_pixel_mut(x, y);
                for c in 0..3 {
                    // shortcut: exact for a white haze (osu!'s own), a coloured one is screened on
                    let k = p[3] as f64 / 255.0 * p[c] as f64 / 255.0;
                    to[c] = (to[c] as f64 + (white[c] as f64 - to[c] as f64).max(0.0) * k).round() as u8;
                }
            }
        }
        out
    }
}

/// `full`, with the health line only as far as osu! has drawn it after `ms` (everywhere else it is the same as `bare`).
fn drawing_in(full: &RgbaImage, bare: &RgbaImage, ms: f64) -> RgbaImage {
    let mut out = full.clone();
    if ms < LINE_IN_MS {
        // how far the line has got (its round ends included), in px of the screen as shown
        let pen = (LINE_X - 2.0 + (LINE_W + 4.0) * (ms / LINE_IN_MS).max(0.0)) * full.height() as f64 / CANVAS.1 as f64;
        for (x, y, p) in out.enumerate_pixels_mut() {
            if x as f64 >= pen {
                *p = *bare.get_pixel(x, y);
            }
        }
    }
    out
}

/// osu!ui.dll, with osu!'s default skin in it; empty when it can't be read.
pub(crate) fn osu_ui() -> Vec<u8> {
    skins_folder().parent().and_then(|osu| std::fs::read(osu.join("osu!ui.dll")).ok()).unwrap_or_default()
}

/// The haze that turns behind a screen shown `h` px high.
pub(crate) fn haze(folder: &Path, dll: &[u8], h: u32) -> RgbaImage {
    art(folder, dll, "ranking-background-overlay", h as f64 / CANVAS.1 as f64).unwrap_or_default()
}

/// The replay's life bar ("time|hp,...") as osu! draws it: a hard-edged 4 px line, a stretch red when it ends below half.
/// No life bar text, no line.
fn health_line(c: &mut RgbaImage, life_bar: &str, k: f64) {
    let points: Vec<(f64, f64)> = life_bar
        .split(',')
        .filter_map(|p| p.split_once('|'))
        .filter_map(|(t, hp)| Some((t.parse().ok()?, hp.parse().ok()?)))
        .collect();
    let (Some(&(first, _)), Some(&(last, _))) = (points.first(), points.last()) else { return };
    // bounded: whatever the file says, the line stays in its box
    let at = |(t, hp): (f64, f64)| {
        let along = ((t - first) / (last - first)).clamp(0.0, 1.0);
        ((LINE_X + LINE_W * along) * k, (LINE_Y + LINE_H * (1.0 - hp.clamp(0.0, 1.0))) * k)
    };
    for pair in points.windows(2) {
        let ((ax, ay), (bx, by)) = (at(pair[0]), at(pair[1]));
        let color = Rgba(if pair[1].1 < 0.5 { [255, 0, 0, 255] } else { [154, 205, 50, 255] });
        let (dx, dy) = (bx - ax, by - ay);
        for y in (ay.min(by) - 2.0 * k) as u32..(ay.max(by) + 2.0 * k + 1.0) as u32 {
            for x in (ax.min(bx) - 2.0 * k) as u32..(ax.max(bx) + 2.0 * k + 1.0) as u32 {
                // the pixel's distance from this stretch
                let (px, py) = (x as f64 + 0.5 - ax, y as f64 + 0.5 - ay);
                let t = ((px * dx + py * dy) / (dx * dx + dy * dy).max(1e-9)).clamp(0.0, 1.0);
                if (px - t * dx).hypot(py - t * dy) < 2.0 * k {
                    c.put_pixel(x, y, color);
                }
            }
        }
    }
}

/// A skin's still picture as big as on the screen, times `zoom`. None: the skin has none (or it can't be read). A blank
/// 1x1 one is a picture that draws nothing.
pub(crate) fn skin_art(folder: &Path, name: &str, zoom: f64) -> Option<RgbaImage> {
    let files = find_image(folder, name);
    [("2x", U / 2.0), ("1x", U)].iter().find_map(|&(tier, k)| {
        Some(sized(&open_image(folder.join(files.get(tier)?)).ok()?.to_rgba8(), k * zoom))
    })
}

fn sized(img: &RgbaImage, k: f64) -> RgbaImage {
    let side = |v: u32| (v as f64 * k).round() as u32;
    let (w, h) = (side(img.width()), side(img.height()));
    if w < 2 || h < 2 { RgbaImage::new(1, 1) } else { downsample(img, w, h) }
}

/// The skin's picture or, as in osu!, the default skin's when it has none: `dll` is osu!ui.dll, which holds them as PNGs.
fn art(folder: &Path, dll: &[u8], name: &str, zoom: f64) -> Option<RgbaImage> {
    skin_art(folder, name, zoom).or_else(|| {
        let value = resource_at(dll, &format!("{name}@2x"))?;
        let png = value.windows(4).take(1000).position(|w| w == b"\x89PNG")?;
        Some(sized(&image::load_from_memory(&value[png..]).ok()?.to_rgba8(), U / 2.0 * zoom))
    })
}

/// osu!mania's judgement pictures: the still one, the animation's first only without it (gameplay prefers that one).
fn judgement_art(folder: &Path, name: &str, k: f64) -> Option<RgbaImage> {
    skin_art(folder, name, 0.5 * k).or_else(|| skin_art(folder, &format!("{name}-0"), 0.5 * k))
}

/// Places `img` so that the point `(ax, ay)` of it (0 to 1) is at `x`, `y`.
fn lay(c: &mut RgbaImage, img: Option<&RgbaImage>, (x, y): (f64, f64), (ax, ay): (f64, f64)) {
    if let Some(img) = img {
        blit(c, img, (x - img.width() as f64 * ax).round() as i32, (y - img.height() as f64 * ay).round() as i32);
    }
}

/// Our own font, a little narrower.
fn font(fonts: &FontEngine, size: u32) -> FontSpec {
    FontSpec { wdth_tenths: 850, ..fonts.spec(size, false) }
}

/// `text` in our own font, cut to its ink.
fn lettering(fonts: &FontEngine, text: &str, size: u32, color: [u8; 4]) -> RgbaImage {
    let f = font(fonts, size);
    let b = fonts.ink_box(text, &f, "ls");
    let mut img = RgbaImage::new((b[2] - b[0]).max(1) as u32, (b[3] - b[1]).max(1) as u32);
    fonts.draw_text(&mut img, (-b[0] as f64, -b[1] as f64), text, &f, color, "ls");
    img
}

/// `text` as osu! writes it, `size` in its 768-high screen's px (an even number), starting at `x` on the baseline `y`.
/// `px`: 3 on a 1080-high picture, more on a bigger one. Drawn 16/3 times as big first, so that the size is exact.
fn osu_text(c: &mut RgbaImage, fonts: &FontEngine, text: &str, size: u32, (x, y): (i32, i32), px: u32) {
    let f = FontSpec { wdth_tenths: 850, ..fonts.spec(size * 15 / 2, false) };
    let (w, up) = (fonts.text_length(text, &f) as u32 / 16 + 3, size / 2);
    let mut img = RgbaImage::new(w * 16, (up + size / 4) * 16);
    fonts.draw_text(&mut img, (16.0, up as f64 * 16.0), text, &f, WHITE, "ls");
    blit(c, &downsample(&img, w * px, (up + size / 4) * px), x - px as i32, y - (up * px) as i32);
}

/// The skin's score numbers at one size; our own font when the skin lacks some.
pub(crate) struct Numbers<'a> {
    fonts: &'a FontEngine,
    /// None: the skin lacks some
    glyphs: Option<HashMap<char, RgbaImage>>,
    overlap: f64,
    k: f64,
}

impl<'a> Numbers<'a> {
    /// `k`: how much bigger than the skin's own size.
    pub fn new(fonts: &'a FontEngine, folder: &Path, k: f64) -> Numbers<'a> {
        let ini = SkinIni::open(&folder.join("skin.ini")).ok();
        let get = |k: &str| {
            let lines = ini.iter().flat_map(|i| &i.lines);
            lines.filter_map(|l| SkinIni::kv(l)).find(|(kk, v)| kk.eq_ignore_ascii_case(k) && !v.is_empty()).map(|(_, v)| v)
        };
        let prefix = get("ScorePrefix").unwrap_or_else(|| "score".into());
        // bounded: a silly number must not ask for a huge picture
        let overlap = get("ScoreOverlap").and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0).clamp(-200.0, 200.0);
        let glyphs: HashMap<char, RgbaImage> =
            "0123456789.,%x".chars().filter_map(|c| Some((c, skin_art(folder, &format!("{prefix}-{}", glyph(c)), k)?))).collect();
        let whole = "0123456789.".chars().all(|c| glyphs.contains_key(&c));
        Numbers { fonts, glyphs: whole.then_some(glyphs), overlap, k }
    }

    pub fn has(&self, c: char) -> bool {
        self.glyphs.as_ref().is_some_and(|g| g.contains_key(&c))
    }

    /// How far two neighbours reach into each other (px).
    pub fn overlap_px(&self) -> f64 {
        if self.glyphs.is_some() { self.overlap * U * self.k } else { 0.0 }
    }

    /// `gap`: px between the characters instead of the skin's overlap.
    pub fn draw(&self, text: &str, gap: Option<f64>) -> RgbaImage {
        let Some(glyphs) = &self.glyphs else {
            return lettering(self.fonts, text, (43.0 * self.k).round() as u32, WHITE);
        };
        let (mut x, mut w, mut h) = (0.0f64, 1, 1);
        let mut placed = Vec::new();
        for g in text.chars().filter_map(|c| glyphs.get(&c)) {
            let at = x.round().max(0.0) as u32;
            (w, h) = (w.max(at + g.width()), h.max(g.height()));
            x += g.width() as f64 + gap.unwrap_or(-self.overlap_px());
            placed.push((at, g));
        }
        let mut img = RgbaImage::new(w, h);
        for (at, g) in placed {
            blit(&mut img, g, at as i32, 0);
        }
        img
    }
}

/// The end of a score picture's file name.
fn glyph(c: char) -> String {
    match c {
        '.' => "dot".into(),
        ',' => "comma".into(),
        '%' => "percent".into(),
        c => c.to_string(),
    }
}

/// osu!mania's grade, `counts` MAX to miss.
fn grade(counts: &[i64; 6], mods: i32) -> &'static str {
    let silver = mods & (8 | 1024 | 1 << 20) != 0; // Hidden, Flashlight, Fade In
    match accuracy(counts, mods) {
        a if a >= 100.0 => if silver { "XH" } else { "X" },
        a if a > 95.0 => if silver { "SH" } else { "S" },
        a if a > 90.0 => "A",
        a if a > 80.0 => "B",
        a if a > 70.0 => "C",
        _ => "D",
    }
}

pub(crate) fn mod_names(mods: i32) -> impl Iterator<Item = &'static str> {
    // Nightcore comes with DoubleTime's bit, Perfect with Sudden Death's
    let hidden = if mods & 512 != 0 { 64 } else { 0 } | if mods & 16384 != 0 { 32 } else { 0 };
    MODS.iter().filter(move |(bit, _)| mods & !hidden & bit != 0).map(|m| m.1)
}

/// osu!'s "Error: -x / +y ms": the mean of the early hits' errors and of the late ones'.
fn mean_errors(errors: &[i64], rate: f64) -> Option<(f64, f64)> {
    if errors.is_empty() {
        return None;
    }
    let mean = |early: bool| {
        let side: Vec<i64> = errors.iter().copied().filter(|&e| (e < 0) == early).collect();
        side.iter().sum::<i64>() as f64 / side.len().max(1) as f64 / rate
    };
    Some((mean(true), mean(false)))
}

/// The ranking screen on the map picture `c`, 1080 high or 1440 or 2160, where all is bigger; with its health line
/// if `lines`. `dll`: `osu_ui`. `fonts`: our own; `osu`: osu!'s light and regular one.
pub(crate) fn screen(fonts: &FontEngine, osu: &[Option<FontEngine>; 2], play: &Shown, folder: &Path, dll: &[u8], mut c: RgbaImage, lines: bool) -> RgbaImage {
    let [light, regular] = osu.each_ref().map(|f| f.as_ref().unwrap_or(fonts));
    let k = c.height() as f64 / CANVAS.1 as f64;
    let (u, o, text_px) = (U * k, O * k, c.height() / 360);
    let px = |v: f64| (v * k).round() as i32;
    let art = |name: &str| art(folder, dll, name, k);
    let header = play.header;
    let (counts, mods) = (header.counts, header.mods);
    // the grade and the mods keep their distance from the right side on a wide screen
    let wider = c.width() as f64 - CANVAS.0 as f64 * k;
    let numbers = Numbers::new(fonts, folder, 1.12 * k);
    let number = |c: &mut RgbaImage, text: String, at: (f64, f64)| lay(c, Some(&numbers.draw(&text, None)), at, (0.0, 0.0));

    lay(&mut c, art("ranking-panel").as_ref(), (0.0, 102.0 * u), (0.0, 0.0));
    lay(&mut c, art("ranking-graph").as_ref(), (256.0 * u, 608.0 * u), (0.0, 0.0));
    if lines {
        health_line(&mut c, &header.life_bar, k);
    }
    // the picture, its place and its count
    for (name, x, y, i) in [("300", 40.0, 160.0, 1), ("300g", 240.0, 160.0, 0), ("200", 40.0, 220.0, 2), ("100", 240.0, 220.0, 3), ("50", 40.0, 280.0, 4), ("0", 240.0, 280.0, 5)] {
        lay(&mut c, judgement_art(folder, &format!("mania-hit{name}"), k).as_ref(), (x * o, y * o), (0.5, 0.5));
        number(&mut c, format!("{}x", counts[i]), ((x + 40.0) * o, (y - 15.0) * o - 3.0 * k));
    }
    let score = Numbers::new(fonts, folder, 1.3 * k).draw(&format!("{:07}", header.score), Some(3.6 * k));
    lay(&mut c, Some(&score), (220.0 * o, 94.0 * o + 2.0 * k), (0.5, 0.5));
    number(&mut c, format!("{}x", header.max_combo), (16.0 * o - 3.0 * k, 328.0 * o + 3.0 * k));
    // a decimal comma, as osu! writes it on a PC set to a language with them
    let acc = numbers.draw(&format!("{:.2}%", accuracy(&counts, mods)).replace('.', ","), None);
    lay(&mut c, Some(&acc), (194.6 * o - 2.0 * k, 328.0 * o + 2.0 * k), (0.0, 0.0));
    lay(&mut c, art("ranking-maxcombo").as_ref(), (8.0 * u, 480.0 * u), (0.0, 0.0));
    lay(&mut c, art("ranking-accuracy").as_ref(), (291.0 * u, 480.0 * u), (0.0, 0.0));

    let g = grade(&counts, mods);
    match art(&format!("ranking-{g}")) {
        Some(img) => lay(&mut c, Some(&img), (1170.0 * k + wider, 449.0 * k), (0.5, 0.5)),
        None => {
            let letter = match g {
                "X" | "XH" => "SS",
                "SH" => "S",
                g => g,
            };
            lay(&mut c, Some(&lettering(fonts, letter, px(420.0) as u32, GOLD)), (1170.0 * k + wider, 307.0 * k), (0.5, 0.5));
        }
    }
    let mut x = 599.7 * o + wider;
    for img in mod_names(mods).filter_map(|m| art(&format!("selection-mod-{m}"))) {
        lay(&mut c, Some(&img), (x, 259.0 * o), (0.5, 0.5));
        x -= img.width() as f64;
    }

    let perfect = header.perfect;
    if perfect {
        lay(&mut c, art("ranking-perfect").as_ref(), (416.0 * u, 688.0 * u), (0.5, 0.5));
    }

    // the darkened top strip
    let c_w = c.width();
    for p in c.pixels_mut().take((c_w * px(135.0) as u32) as usize) {
        p.0 = [p.0[0] / 5, p.0[1] / 5, p.0[2] / 5, p.0[3]];
    }
    lay(&mut c, art("ranking-title").as_ref(), (c_w as f64 - 32.0 * u, 0.0), (1.0, 0.0));
    let text = |c: &mut RgbaImage, xy: (i32, i32), s: &str, size: u32| osu_text(c, light, s, size, (px(xy.0 as f64), px(xy.1 as f64)), text_px);
    let of = |k: &str| play.map.get(k).map_or("", |s| s.as_str());
    let mut title = of("title").to_string();
    if !of("artist").is_empty() {
        title = format!("{} - {title}", of("artist"));
    }
    if !of("version").is_empty() {
        title = format!("{title} [{}]", of("version"));
    }
    text(&mut c, (8, 39), &title, 30);
    if !of("mapper").is_empty() {
        text(&mut c, (7, 73), &format!("Beatmap by {}", of("mapper")), 22);
    }
    let when = Some(header.timestamp).filter(|&t| t > 0).and_then(score_set_at).map(|t| t.with_timezone(&chrono::Local));
    let on = when.map(|d| d.format(" on %d/%m/%Y %H:%M:%S.").to_string()).unwrap_or_default();
    text(&mut c, (7, 104), &format!("Played by {}{on}", header.player), 22);

    // the box osu! shows over the graph; its sizes and colours are measured on recordings
    let errors = read_map(play.osu_file).and_then(|map| Ok(hit_errors(&map, &decode_frames(&header.data)?, mods))).ok().and_then(|errors| {
        let errors: Vec<i64> = errors.iter().map(|e| e.1).collect();
        mean_errors(&errors, rate(mods))
    });
    let lines: Vec<String> = [
        errors.map(|(early, late)| format!("Error: -{:.2}ms - {:.2}ms avg", early.abs(), late)),
        play.ur.map(|ur| format!("Unstable Rate: {ur:.2}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !lines.is_empty() {
        let height = px(22.0 + 20.0 * lines.len() as f64) as u32;
        let mut words = RgbaImage::new(px(600.0) as u32, height);
        for (i, line) in std::iter::once("Accuracy:").chain(lines.iter().map(|l| l.as_str())).enumerate() {
            // decimal commas, as osu! writes them on such a PC
            osu_text(&mut words, regular, &line.replace('.', ","), 12, (px(3.0), px(16.0 + i as f64 * 20.0)), text_px);
        }
        let width = words.enumerate_pixels().filter(|(_, _, p)| p[3] > 0).map(|(x, _, _)| x).max().unwrap_or(0) + px(2.0) as u32;
        // beside the accuracy when "Perfect" has its place
        let (x, y) = match perfect {
            true => {
                // by the ink beside the digits: some skins' % is blank and wide, or drawn off the screen
                let ink = || acc.enumerate_pixels().filter(|(x, _, p)| p[3] > 64 && *x < px(400.0) as u32);
                let (right, low) = (ink().map(|p| p.0).max().unwrap_or(0) as i32, ink().map(|p| p.1).max().unwrap_or(0) as i32);
                let top = ink().map(|p| p.1).min().unwrap_or(0) as i32;
                ((194.6 * o) as i32 + right + px(24.0), (328.0 * o) as i32 + px(2.0) + (top + low - height as i32) / 2)
            }
            false => (px(387.0), px(886.0)),
        };
        blit(&mut c, &rounded_sprite(width, height, 6.0 * k as f32, [9, 9, 9, 230]), x, y);
        blit(&mut c, &rounded_outline(width, height, 6.0 * k as f32, [68, 68, 68, 255], 1.4 * k as f32), x, y);
        blit(&mut c, &words, x, y);
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grades_and_mods_like_osu() {
        let with = |max: i64, miss: i64| [max, 0, 0, 0, 0, miss];
        let grades = [(100, 0), (96, 4), (95, 5), (90, 10), (80, 20), (70, 30)].map(|(a, b)| grade(&with(a, b), 0));
        assert_eq!(grades, ["X", "S", "A", "B", "C", "D"]);
        assert_eq!([grade(&with(1, 0), 8), grade(&with(96, 4), 1 << 20), grade(&with(1, 1), 8)], ["XH", "SH", "D"]);
        assert_eq!(mod_names(64 | 512 | 32 | 16384).collect::<Vec<_>>(), ["nightcore", "perfect"]);
        assert_eq!(mean_errors(&[-4, -2, 0, 6], 1.0), Some((-3.0, 3.0)));
    }

    #[test]
    fn health_line_like_osu() {
        let mut c = RgbaImage::new(CANVAS.0, CANVAS.1);
        health_line(&mut c, "", 1.0);
        assert!(c.pixels().all(|p| p[3] == 0));
        // full, down to a fifth, back up
        health_line(&mut c, "100|1,200|1,300|0.2,400|1,", 1.0);
        let at = |x: u32, y: u32| c.get_pixel(x, y).0;
        assert_eq!([at(400, 863)[3], at(400, 864)[3], at(400, 867)[3], at(400, 868)[3]], [0, 255, 255, 0]);
        // the stretch down to 0.2 is red, the one back up green
        let low = (LINE_Y + LINE_H * 0.4) as u32; // at 0.6 of full health
        assert_eq!((at(580, low), at(720, low)), ([255, 0, 0, 255], [154, 205, 50, 255]));
        let mut drawn = drawing_in(&c, &RgbaImage::new(CANVAS.0, CANVAS.1), LINE_IN_MS / 2.0);
        assert!(drawn.enumerate_pixels().all(|(x, _, p)| p[3] == 0 || x < 600));
        drawn = drawing_in(&c, &RgbaImage::new(CANVAS.0, CANVAS.1), LINE_IN_MS);
        assert_eq!(drawn, c);
    }

    #[test]
    fn the_haze_turns_behind_the_panels() {
        let one = |v: u8| RgbaImage::from_pixel(960, 720, Rgba([v, v, v, 255]));
        // the map shows through in the lower half only
        let mut white = one(0);
        blit(&mut white, &RgbaImage::from_pixel(960, 420, Rgba(WHITE)), 0, 300);
        // a haze that is only there to the right of its middle
        let haze = RgbaImage::from_fn(100, 100, |x, _| Rgba([255, 255, 255, if x > 50 { 102 } else { 0 }]));
        let p = Picture { full: one(0), bare: one(0), white, haze };
        let (x, y) = (690, 300); // its middle on a 720 high picture
        let lit = |ms: f64| [(20, 5), (0, 20), (-20, 5)].map(|(dx, dy)| p.at(ms).get_pixel((x + dx) as u32, (y + dy) as u32)[0]);
        assert_eq!((lit(0.0), lit(HAZE_TURN_MS / 4.0), lit(HAZE_TURN_MS / 2.0)), ([102, 0, 0], [102, 102, 102], [0, 0, 102]));
        assert!(p.at(0.0).enumerate_pixels().all(|(_, y, p)| y >= 300 || p[0] == 0));
    }

    #[test]
    fn a_blank_still_judgement_hides_the_animated_one() {
        let dir = std::env::temp_dir().join(format!("replay-test-ranking-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        RgbaImage::new(1, 1).save(dir.join("mania-hit300.png")).unwrap();
        RgbaImage::from_pixel(40, 40, Rgba(WHITE)).save(dir.join("mania-hit300-0.png")).unwrap();
        RgbaImage::from_pixel(40, 40, Rgba(WHITE)).save(dir.join("mania-hit200-0.png")).unwrap();
        let size = |name| judgement_art(&dir, name, 1.0).map(|i| i.dimensions());
        let got = [size("mania-hit300"), size("mania-hit200"), size("mania-hit100")];
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got, [Some((1, 1)), Some((28, 28)), None]);
    }
}
