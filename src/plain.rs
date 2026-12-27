//! The video of one replay: the playfield in the middle and around it what osu!stable shows
//! while playing (score, accuracy, song progress, HP bar, hit error bar, mods), then the ranking screen. Drawn from the
//! player's skin; places, sizes and movements are measured on recordings.

use crate::canvas::{bayer, blit};
use crate::export::{audio_filters, save_mp4};
use crate::gameplay::{add_light, Gameplay, Look};
use crate::hitsounds;
use crate::ranking::{haze, map_picture, mod_names, osu_fonts, osu_ui, screen, skin_art, Numbers, Picture, Shown, MAP_LIGHT, U};
use crate::text::FontEngine;
use anyhow::{bail, Result};
use image::{imageops, Rgba, RgbaImage};
use crate::replay_input::{decode_frames, map_of, osu_folder, osu_maps, read_header};
use crate::replay_sim::{accuracy, hit_errors, hit_windows, judge_replay, note_speed, rate, Judged, Moment};
use crate::skin::skins_folder;
use crate::winpath::{on_disk, stays_inside};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

/// The video's size that every px here is measured on; a bigger video is the same picture drawn bigger (`scale`).
const W: u32 = 1920;
const H: u32 = 1080;
/// px per map ms for one step of osu!'s scroll speed: at speed 1 a note needs 13.72 s for the screen's height.
pub(crate) const SPEED_STEP: f64 = H as f64 / 13720.0;
/// For a replay that doesn't say the player's speed.
pub(crate) const USUAL_SPEED: f64 = 28.0;

/// Real ms from the last note to the playfield's fade, the fade, the ranking screen's fade-in and how long it stays.
const AFTER_MS: f64 = 1500.0;
const FADE_MS: f64 = 500.0;
const RANKING_IN_MS: f64 = 600.0;
const RANKING_MS: f64 = 6000.0;
/// The song's fade-out (seconds) at the end of the video, and where the video stops in the middle of the play.
const SONG_FADE_S: f64 = 2.0;
const SONG_CUT_S: f64 = 0.5;
/// The softest map picture's blur (px).
const MOST_BLUR: f64 = 40.0;

/// The hit error bar: px per map ms of error (osu!'s 0.5 at a meter size of 1.45), its middle's height, the
/// sizes of the bar and of one hit's line, and how long a line is seen (real ms).
const ERROR_PX: f64 = 0.5 * 1.45 * H as f64 / 480.0;
const ERROR_Y: f64 = 1060.0;
const ERROR_BAR: f64 = 9.0;
const ERROR_LINE: (f64, f64) = (4.0, 39.0);
const ERROR_MS: f64 = 10_000.0;
const ERROR_LIGHT: f64 = 0.4;
/// How much osu! darkens what lies behind the lines (notes, mostly).
const ERROR_DARK: f64 = 0.6;
/// Within the 300 window, the 100 window and the 50 window.
const ERROR_COLOURS: [[u8; 4]; 3] = [[50, 188, 231, 255], [87, 227, 19, 255], [218, 174, 70, 255]];

/// The look set on the page, the same for every skin.
pub struct Setup {
    /// osu!'s scroll speed, 1 to 40.
    pub note_speed: f64,
    /// One column's width and the hit line, as in skin.ini.
    pub note_size: f64,
    pub hit_position: f64,
    /// The skin's pictures over the lanes (mania-stage-bottom) and beside them.
    pub lane_cover: bool,
    pub side_pictures: bool,
    /// See `Look::line_up`.
    pub line_up: bool,
    /// How strong the notes' motion blur is and how dark the lanes are, 0 to 1.
    pub motion_blur: f64,
    pub lane_darkness: f64,
    /// How soft the map picture is, 0 to 1.
    pub background_blur: f64,
    /// Hit counts, pp and UR, and the key presses in the last second, left of the lanes (`Side`).
    pub stats: bool,
    pub keys: bool,
}

pub struct Options {
    pub replay: PathBuf,
    pub skin: String,
    /// None: as the player sees it, with the skin's own lanes and pictures and the speed they played with.
    pub setup: Option<Setup>,
    pub error_bar: bool,
    /// Score, accuracy and song progress in the top right corner.
    pub score: bool,
    pub health: bool,
    /// The combo and each hit's result, on the lanes.
    pub combo: bool,
    /// The ranking screen at the end.
    pub result: bool,
    /// 1080, 1440 or 2160; the width goes with it.
    pub height: u32,
    pub fps: f64,
    /// How loud, 0 to 1: the song (with the storyboard's sounds), the sound of every key press, and the skin's
    /// sound of a lost combo.
    pub song_volume: f64,
    pub hitsound_volume: f64,
    pub miss_volume: f64,
    /// How much of the map picture's brightness is left behind the playfield, 0 to 1.
    pub background: f64,
    pub out: PathBuf,
    /// Only this frame (map ms), as a picture.
    pub still: Option<f64>,
    /// From this map time, for this many seconds.
    pub start: Option<f64>,
    pub limit: Option<f64>,
    /// The play is shown up to this map time only.
    pub end: Option<f64>,
    pub workers: usize,
}

/// A value that closes a part of the gap to its target on every 60th of a second, like osu!'s rolling numbers.
/// `at`: the target at a map time. The values start at map time `from`, `step` map ms apart.
fn chase(from: f64, to: f64, step: f64, part: f64, at: impl Fn(f64) -> f64) -> Vec<f64> {
    let mut v = at(from);
    (0..=((to - from) / step).max(0.0) as usize)
        .map(|i| {
            v += (at(from + i as f64 * step) - v) * part;
            v
        })
        .collect()
}

/// The map's picture behind the playfield, see `Options::background` and `Setup::background_blur`.
fn backdrop(path: Option<&str>, w: u32, h: u32, light: f64, blur: f64) -> RgbaImage {
    if blur == 0.0 {
        return map_picture(path, w, h, light);
    }
    let mut img = imageops::fast_blur(&map_picture(path, w, h, 1.0), (blur * MOST_BLUR * h as f64 / H as f64) as f32);
    for (x, y, p) in img.enumerate_pixels_mut() {
        // dithered: a dark smooth picture shows steps otherwise
        let d = bayer(x as usize, y as usize);
        p.0 = [0, 1, 2, 3].map(|i| if i == 3 { 255 } else { (p.0[i] as f64 * light + d) as u8 });
    }
    img
}

/// How much bigger than 1080 high a picture is.
fn scale(img: &RgbaImage) -> f64 {
    img.height() as f64 / H as f64
}

/// The last state at map time `t`.
fn state(moments: &[Moment], t: f64) -> Moment {
    let n = moments.partition_point(|m| m.t as f64 <= t);
    n.checked_sub(1).map_or(Moment::START, |i| moments[i])
}

/// The HP bar's pictures, standing up as osu!mania shows them beside the playfield.
struct HpBar {
    bg: Option<RgbaImage>,
    fill: RgbaImage,
    /// Moves along with the fill's end.
    marker: Option<RgbaImage>,
    /// Skins with a "scorebar-marker": a bar that gets red when low, its marker in the middle and added to the picture.
    new_style: bool,
}

impl HpBar {
    /// osu!mania draws the bar at this part of its size.
    const SIZE: f64 = 0.7;

    /// `k`: see `scale`.
    fn new(folder: &Path, k: f64) -> Option<HpBar> {
        let art = |name: &str| skin_art(folder, name, Self::SIZE * k).or_else(|| skin_art(folder, &format!("{name}-0"), Self::SIZE * k));
        let marker = art("scorebar-marker");
        let new_style = marker.is_some();
        Some(HpBar {
            bg: art("scorebar-bg").map(|i| imageops::rotate270(&i)),
            fill: imageops::rotate270(&art("scorebar-colour")?),
            marker: marker.or_else(|| art("scorebar-ki")),
            new_style,
        })
    }

    /// `x`: the playfield's right edge, `hp`: 0 to 1.
    fn draw(&self, img: &mut RgbaImage, x: f64, hp: f64) {
        let (k, h) = (scale(img), img.height());
        let px = U * Self::SIZE * k;
        let x = x + U * k;
        if let Some(bg) = &self.bg {
            blit(img, bg, x.round() as i32, h as i32 - bg.height() as i32);
        }
        // where the fill lies on the lying bar
        let (along, across) = if self.new_style { (12.0, 12.48) } else { (4.8, 16.0) };
        let (left, bottom) = (x + across * px, h as f64 - along * px);
        let len = (self.fill.height() as f64 * hp).round() as u32;
        if len > 0 {
            let mut part = imageops::crop_imm(&self.fill, 0, self.fill.height() - len, self.fill.width(), len).to_image();
            if self.new_style && hp < 0.5 {
                // white to black from half on, then to red from a fifth on
                let k = if hp < 0.2 { [(0.2 - hp) / 0.2, 0.0, 0.0] } else { [1.0 - (0.5 - hp) / 0.5; 3] };
                for p in part.pixels_mut() {
                    p.0 = [0, 1, 2, 3].map(|i| if i == 3 { p.0[3] } else { (p.0[i] as f64 * k[i]) as u8 });
                }
            }
            blit(img, &part, left.round() as i32, bottom.round() as i32 - len as i32);
        }
        if let Some(m) = &self.marker {
            let mid = left + if self.new_style { self.fill.width() as f64 / 2.0 } else { 0.0 };
            let (mx, my) = (mid - m.width() as f64 / 2.0, bottom - len as f64 - m.height() as f64 / 2.0);
            blit(img, m, mx.round() as i32, my.round() as i32);
        }
    }
}

/// osu!'s progress circle at `done` (0 to 1). `k`: see `scale`.
fn progress_circle(done: f64, k: f32) -> RgbaImage {
    let side = ((56.0 * k).ceil() as u32).next_multiple_of(2);
    let mid = side as f32 / 2.0;
    let radius = (33.0 * U as f32 / 2.0 - 1.0) * k;
    let mut pm = Pixmap::new(side, side).unwrap();
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    let mut fill = |paint: &Paint, path: PathBuilder| {
        if let Some(path) = path.finish() {
            pm.fill_path(&path, paint, FillRule::Winding, Transform::identity(), None);
        }
    };
    let mut pie = PathBuilder::new();
    pie.move_to(mid, mid);
    let steps = (done.clamp(0.0, 1.0) * 180.0).ceil() as usize;
    for i in 0..=steps {
        let a = (done.clamp(0.0, 1.0) * std::f64::consts::TAU * i as f64 / steps.max(1) as f64) as f32;
        pie.line_to(mid + radius * a.sin(), mid - radius * a.cos());
    }
    pie.close();
    paint.set_color_rgba8(255, 255, 255, 153);
    if steps > 0 {
        fill(&paint, pie);
    }
    paint.set_color_rgba8(255, 255, 255, 255);
    let mut dot = PathBuilder::new();
    dot.push_circle(mid, mid, 2.8 * k);
    fill(&paint, dot);
    let mut ring = PathBuilder::new();
    ring.push_circle(mid, mid, radius);
    if let Some(ring) = ring.finish() {
        pm.stroke_path(&ring, &paint, &Stroke { width: 2.0 * k, ..Stroke::default() }, Transform::identity(), None);
    }
    crate::canvas::pixmap_to_rgba(&pm)
}

/// The hit error bar at the bottom.
struct ErrorBar {
    /// The bar itself, for the middle of the video, and the dark strip behind it, as high as a hit's line.
    bar: RgbaImage,
    strip: RgbaImage,
    /// Every hit's time and error (map ms) and its line, its colour already the light it adds.
    hits: Vec<(i64, i64, usize)>,
    lines: [RgbaImage; 3],
    arrow: RgbaImage,
    /// Where the arrow is over time, see `chase`.
    mean: Vec<f64>,
}

impl ErrorBar {
    /// The 300, 100 and 50 window: where the bar changes its colour.
    const WINDOWS: [usize; 3] = [1, 3, 4];

    /// `k`: see `scale`.
    fn new(errors: &[(i64, i64)], windows: &[f64; 6], span: (f64, f64), step: f64, k: f64) -> ErrorBar {
        let side = |v: f64| (v * k).round() as u32;
        let reach = Self::WINDOWS.map(|i| windows[i] * ERROR_PX * k);
        let half = reach[2].ceil() as u32 + 1;
        let mut bar = RgbaImage::new(half * 2, side(ERROR_BAR));
        for (x, _, p) in bar.enumerate_pixels_mut() {
            let off = (x as f64 + 0.5 - half as f64).abs();
            if let Some(i) = reach.iter().position(|r| off <= *r) {
                *p = Rgba(ERROR_COLOURS[i]);
            }
        }
        let strip = RgbaImage::from_fn(half * 2, side(ERROR_LINE.1), |x, _| Rgba([0, 0, 0, if bar.get_pixel(x, 0)[3] > 0 { (255.0 * ERROR_DARK) as u8 } else { 0 }]));
        let hits = errors.iter().map(|&(t, e)| (t, e, Self::WINDOWS.iter().position(|&i| e.abs() as f64 <= windows[i]).unwrap_or(2))).collect();
        // each hit pulls the mean a fifth of the way
        let mut mean = 0.0;
        let means: Vec<(i64, f64)> = errors
            .iter()
            .map(|&(t, e)| {
                mean += (e as f64 - mean) * 0.2;
                (t, mean)
            })
            .collect();
        let at = |t: f64| means.partition_point(|m| m.0 as f64 <= t).checked_sub(1).map_or(0.0, |i| means[i].1);
        let tall = side(9.0);
        let arrow = RgbaImage::from_fn(tall * 2, tall, |x, y| {
            let off = (x as f64 + 0.5 - tall as f64).abs();
            Rgba([255, 255, 255, ((tall as f64 - y as f64 - off).clamp(0.0, 1.0) * 255.0) as u8])
        });
        ErrorBar {
            bar,
            strip,
            hits,
            lines: ERROR_COLOURS.map(|c| RgbaImage::from_pixel(side(ERROR_LINE.0), side(ERROR_LINE.1), Rgba(c))),
            arrow,
            mean: chase(span.0, span.1, step, 0.1, at),
        }
    }

    fn draw(&self, img: &mut RgbaImage, t: f64, i: usize, rate: f64) {
        let (px, h) = (ERROR_PX * scale(img), img.height() as i32);
        let (mid, y) = (img.width() as i32 / 2, (ERROR_Y * scale(img)).round() as i32);
        let (line_w, line_h) = self.lines[0].dimensions();
        let top = y - line_h as i32 / 2;
        blit(img, &self.strip, mid - self.strip.width() as i32 / 2, top);
        blit(img, &self.bar, mid - self.bar.width() as i32 / 2, y - self.bar.height() as i32 / 2);
        let from = self.hits.partition_point(|h| (h.0 as f64) < t - ERROR_MS * rate);
        for &(at, error, colour) in self.hits[from..].iter().take_while(|h| h.0 as f64 <= t) {
            let strength = ERROR_LIGHT * (1.0 - (t - at as f64) / rate / ERROR_MS);
            let x = mid as f64 + error as f64 * px - line_w as f64 / 2.0;
            add_light(img, &self.lines[colour], x.round() as i32, top, strength, 0, h);
        }
        blit(img, &RgbaImage::from_pixel(line_w, line_h, Rgba([255; 4])), mid - line_w as i32 / 2, top);
        let x = mid as f64 + self.mean[i.min(self.mean.len() - 1)] * px - self.arrow.width() as f64 / 2.0;
        blit(img, &self.arrow, x.round() as i32, top);
    }
}

/// The plain numbers left of the lanes.
struct Side {
    fonts: FontEngine,
    stats: bool,
    /// When a key was pressed (map ms).
    presses: Option<Vec<i64>>,
    /// The right edge (px).
    right: f64,
}

/// The lowest number's baseline.
const SIDE_BOTTOM: f64 = 996.0;
/// The hit counts' names (MAX to miss) and colours.
const COUNTS: [(&str, [u8; 4]); 6] = [
    ("MAX", [255; 4]),
    ("300", [255, 204, 34, 255]),
    ("200", [71, 229, 71, 255]),
    ("100", [80, 180, 255, 255]),
    ("50", [160, 160, 160, 255]),
    ("miss", [255, 80, 80, 255]),
];

/// When a key was pressed: two at once are two presses.
fn presses(frames: &[(i64, u32)]) -> Vec<i64> {
    let mut before = 0;
    let mut out = Vec::new();
    for &(t, keys) in frames {
        out.extend((0..(keys & !before).count_ones()).map(|_| t));
        before = keys;
    }
    out
}

/// How many of `presses` were in the second before `t`.
fn per_second(presses: &[i64], t: f64, rate: f64) -> usize {
    let until = |t: f64| presses.partition_point(|p| *p as f64 <= t);
    until(t) - until(t - 1000.0 * rate)
}

impl Side {
    /// `lanes`: the playfield's left edge (px). Without room beside the lanes it lies over them.
    fn new(fonts: FontEngine, stats: bool, presses: Option<Vec<i64>>, lanes: f64, k: f64) -> Side {
        Side { fonts, stats, presses, right: (lanes - 28.0 * k).max(190.0 * k) }
    }

    fn draw(&self, img: &mut RgbaImage, t: f64, now: &Moment, rate: f64) {
        let k = scale(img);
        let size = |v: f64| (v * k).round() as u32;
        let edge = (2.0 * k).round() as i32;
        let (number, name) = (self.fonts.spec(size(34.0), true), self.fonts.spec(size(24.0), false));
        let mut y = SIDE_BOTTOM;
        let mut row = |value: String, what: &str, colour: [u8; 4], gap: f64| {
            self.fonts.draw_outlined(img, (self.right, y * k), what, &name, [200, 200, 200, 255], "rs", edge);
            self.fonts.draw_outlined(img, (self.right - 58.0 * k, y * k), &value, &number, colour, "rs", edge);
            y -= gap;
        };
        if let Some(presses) = &self.presses {
            row(per_second(presses, t, rate).to_string(), "KPS", [255; 4], 42.0);
        }
        if self.stats {
            row(format!("{:.2}", now.ur), "UR", [255; 4], 42.0);
            row(format!("{:.0}", now.pp), "pp", [255; 4], 62.0);
            for (count, (what, colour)) in now.counts.iter().zip(COUNTS).rev() {
                row(count.to_string(), what, colour, 42.0);
            }
        }
    }
}

/// Everything around the playfield.
struct Around<'a> {
    moments: Vec<Moment>,
    /// First and last note (map ms).
    notes: (f64, f64),
    rate: f64,
    /// Map time of the first value of `score`, `hp` and `errors.mean`, and between two of them.
    from: f64,
    step: f64,
    score: Vec<f64>,
    hp: Vec<f64>,
    /// The score's digits and the accuracy's.
    fonts: Option<(Numbers<'a>, Numbers<'a>)>,
    /// How high the score is, whatever its digits.
    score_h: f64,
    hp_bar: Option<HpBar>,
    right: f64,
    errors: Option<ErrorBar>,
    side: Option<Side>,
    /// The mods' pictures and their middles.
    mods: Vec<(RgbaImage, i32)>,
}

impl Around<'_> {
    fn draw(&self, img: &mut RgbaImage, t: f64) {
        let k = scale(img);
        // shortcut: these move 60 times a second in a 120 fps video too, go between two values when that shows
        let i = ((t - self.from) / self.step).max(0.0) as usize;
        let at = |v: &[f64]| v[i.min(v.len() - 1)];
        if let Some(bar) = &self.hp_bar {
            bar.draw(img, self.right, at(&self.hp) / 100.0);
        }
        if let Some(bar) = &self.errors {
            bar.draw(img, t, i, self.rate);
        }
        if let Some(side) = &self.side {
            side.draw(img, t, &state(&self.moments, t), self.rate);
        }
        for (pic, x) in &self.mods {
            blit(img, pic, x - pic.width() as i32 / 2, (211.0 * k).round() as i32 - pic.height() as i32 / 2);
        }

        let Some((score_font, percent_font)) = &self.fonts else { return };
        let edge = img.width() as f64 - 10.0 * U * k;
        let score = score_font.draw(&format!("{:08}", at(&self.score).round() as i64), None);
        // the last character's overlap sticks out too
        blit(img, &score, (edge + score_font.overlap_px()).round() as i32 - score.width() as i32, 0);
        let below = self.score_h + 3.0 * img.height() as f64 / 480.0;
        let mut percent = format!("{:.2}%", state(&self.moments, t).accuracy);
        if percent_font.has(',') {
            percent = percent.replace('.', ","); // as osu! writes it on a PC set to a language with decimal commas
        }
        let percent = percent_font.draw(&percent, None);
        blit(img, &percent, (edge + percent_font.overlap_px()).round() as i32 - percent.width() as i32, below.round() as i32);
        let circle = progress_circle((t - self.notes.0) / (self.notes.1 - self.notes.0).max(1.0), k as f32);
        // beside the digits: a comma can hang far below them
        let digits = percent_font.draw("0", None).height();
        let (x, y) = (edge - percent.width() as f64 - (18.0 + 33.0 / 2.0) * U * k, below + digits as f64 / 2.0);
        blit(img, &circle, x.round() as i32 - circle.width() as i32 / 2, y.round() as i32 - circle.height() as i32 / 2);
    }
}

/// The middles of `n` mod pictures from the right edge on, closer together when they would reach the playfield, which ends at
/// `right` and has the HP bar beside it.
fn mod_places(n: usize, right: f64) -> Vec<i32> {
    let first = W as f64 - 68.0;
    let step = ((first - right - 110.0) / n.saturating_sub(1).max(1) as f64).clamp(0.0, 225.0);
    (0..n).map(|i| (first - i as f64 * step).round() as i32).collect()
}

pub fn run(o: &Options) -> Result<()> {
    let header = read_header(&o.replay)?;
    let osu_file = map_of(&header, &osu_maps(&osu_folder())?)?;
    let Judged { map, mut moments, .. } = judge_replay(&header, &osu_file, o.setup.as_ref().is_some_and(|s| s.stats))?;
    let frames = decode_frames(&header.data)?;
    let rate = rate(header.mods);
    let times = || map.cols.iter().flatten().map(|n| (n.0, n.1.unwrap_or(n.0)));
    let (Some(first), Some(last)) = (times().map(|n| n.0).min(), times().map(|n| n.1).max()) else { bail!("the map has no notes") };
    let (first, last) = (first as f64, last as f64);

    let folder = skins_folder().join(&o.skin);
    let file = |name: &str| osu_file.parent().filter(|_| stays_inside(name)).map(|f| on_disk(f.join(name))).filter(|f| f.is_file());
    let picture = file(&map.background).map(|f| f.to_string_lossy().into_owned());
    let fonts = FontEngine::new();

    // whole video: from a moment of silence (or before the first note) to the end of the ranking screen
    let from = o.start.unwrap_or((-500.0 * rate).min(first - 2000.0 * rate));
    let whole = last + AFTER_MS * rate;
    let fade = o.end.map_or(whole, |end| end.min(whole));
    let cut = !o.result && fade < whole;
    let mut to = fade
        + rate
            * match (o.result, cut) {
                (true, _) => FADE_MS + RANKING_IN_MS + RANKING_MS,
                (_, true) => 0.0,
                (_, false) => FADE_MS,
            };
    if let Some(s) = o.limit {
        to = to.min(from + s * 1000.0 * rate);
    }
    if to <= from || fade <= from && o.end.is_some() {
        bail!("nothing to show from that moment on");
    }

    // like in osu!, DT also speeds up the scroll and HT slows it down
    let speed = rate
        * SPEED_STEP
        * match &o.setup {
            Some(s) => s.note_speed,
            None => note_speed(&header.data, &osu_file)?.unwrap_or(USUAL_SPEED),
        };
    let widest = (800.0 / map.cols.len() as f64).floor();
    if o.setup.as_ref().is_some_and(|s| s.note_size > widest) {
        bail!("this note size is too big for {}K: {widest} at most", map.cols.len());
    }
    let set = o.setup.as_ref();
    let look = Look {
        size: set.map(|s| (s.note_size * map.cols.len() as f64, s.hit_position)),
        speed,
        line_up: set.is_some_and(|s| s.line_up),
        blur: set.map_or(0.0, |s| s.motion_blur),
        lane: set.map_or(0, |s| (s.lane_darkness * 255.0).round() as u8),
    };
    let stage = o.setup.as_ref().map_or((true, true), |s| (s.lane_cover, s.side_pictures));
    let (w, h) = (o.height * W / H, o.height);
    let k = h as f64 / H as f64;
    let bg = backdrop(picture.as_deref(), w, h, o.background, set.map_or(0.0, |s| s.background_blur));
    let (mut play, right) = Gameplay::new(bg, &o.skin, &header, &map, &moments, look, stage, o.combo, o.fps)?;
    // ends on osu!'s own numbers, like the ranking screen, when they are for the whole map;
    // only now: `Gameplay` finds each hit's judgement from the difference between two moments
    if let Some(m) = moments.last_mut().filter(|_| header.counts.iter().sum::<i64>() == map.hits(header.mods) as i64) {
        m.score = header.score as f64;
        m.accuracy = accuracy(&header.counts, header.mods);
        m.counts = header.counts;
    }
    play.ending.fade_out(fade, FADE_MS * rate);

    // the rolling numbers start a little early, so a part of the video starts with settled ones
    let (roll_from, step) = (from - 1000.0 * rate, 1000.0 / 60.0 * rate);
    let roll = |part: f64, at: &dyn Fn(f64) -> f64| chase(roll_from, to, step, part, at);
    let mods: Vec<RgbaImage> = mod_names(header.mods).filter_map(|m| skin_art(&folder, &format!("selection-mod-{m}"), k)).collect();
    let xs = mod_places(mods.len(), right / k).into_iter().map(|x| (x as f64 * k).round() as i32);
    let score_fonts = o.score.then(|| (Numbers::new(&fonts, &folder, 0.96 * k), Numbers::new(&fonts, &folder, 0.96 * 0.6 * k)));
    // the lanes of a Setup video are in its middle
    let side = set.filter(|s| s.stats || s.keys).map(|s| {
        Side::new(FontEngine::new(), s.stats, s.keys.then(|| presses(&frames)), w as f64 - right, k)
    });
    let around = Around {
        side,
        notes: (first, last),
        rate,
        from: roll_from,
        step,
        score: roll(0.25, &|t| state(&moments, t).score),
        hp: roll(0.25, &|t| state(&moments, t).hp),
        score_h: score_fonts.as_ref().map_or(0.0, |f| f.0.draw("0123456789", None).height() as f64),
        fonts: score_fonts,
        hp_bar: if o.health { HpBar::new(&folder, k) } else { None },
        right,
        errors: o.error_bar.then(|| ErrorBar::new(&hit_errors(&map, &frames, header.mods), &hit_windows(&map, header.mods), (roll_from, to), step, k)),
        mods: mods.into_iter().zip(xs).collect(),
        moments,
    };

    let info = |k: &str| map.info.get(k).cloned().unwrap_or_default();
    let names = [("title", "Title"), ("artist", "Artist"), ("version", "Version"), ("mapper", "Creator")].map(|(k, v)| (k.to_string(), info(v)));
    let result = |_: &RgbaImage| {
        let shown = Shown {
            map: &HashMap::from(names),
            osu_file: &osu_file,
            ur: around.moments.last().map(|m| m.ur),
            header: &header,
        };
        let dll = osu_ui();
        let shot = |map_bg: &RgbaImage, lines| screen(&fonts, &osu_fonts(), &shown, &folder, &dll, map_bg.clone(), lines);
        let (map_bg, white) = (map_picture(picture.as_deref(), w, h, MAP_LIGHT), RgbaImage::from_pixel(w, h, Rgba([255; 4])));
        Picture { full: shot(&map_bg, true), bare: shot(&map_bg, false), white: shot(&white, false), haze: haze(&folder, &dll, h) }
    };
    if o.result {
        play.ending.then_show(rate, result);
    }

    let frame = |t: f64| play.frame_with(t, |img| around.draw(img, t));
    if let Some(t) = o.still {
        return Ok(frame(t).save(&o.out)?);
    }
    let total = ((to - from) / rate / 1000.0 * o.fps).round().max(1.0) as usize;
    let sound = match file(&info("AudioFilename")) {
        Some(song) => {
            let mut filters = audio_filters(from, rate);
            // Nightcore also raises the voice
            for f in filters.iter_mut().filter(|f| header.mods & 512 != 0 && f.starts_with("atempo")) {
                *f = format!("aresample=48000,asetrate={},aresample=48000", 48000.0 * rate);
            }
            if o.song_volume != 1.0 {
                filters.push(format!("volume={}", o.song_volume));
            }
            let seconds = total as f64 / o.fps;
            let faded = if cut { SONG_CUT_S } else { SONG_FADE_S };
            filters.push(format!("afade=t=out:st={:.3}:d={faded}", (seconds - faded).max(0.0)));
            Some((song.to_string_lossy().into_owned(), filters.join(",")))
        }
        None => None,
    };
    let sound = |input: usize| match &sound {
        Some((song, filters)) => (hitsounds::ONLY_SOUND_FILES.map(String::from).into_iter().chain(["-i".into(), song.clone()]).collect(), vec!["-map".into(), format!("{input}:a"), "-af".into(), filters.clone()]),
        None => (vec![], vec![]),
    };
    // no press is heard once the playfield is gone
    let until = fade + FADE_MS * rate;
    let volumes = (o.song_volume as f32, o.hitsound_volume as f32, o.miss_volume as f32);
    let hits = hitsounds::track_of(&osu_file, &header, &o.skin, from, total as f64 / o.fps, until, &around.moments, volumes)?;
    save_mp4(&o.out, (w, h), o.fps, total, sound, hits.as_ref(), o.workers, |i| frame(from + i as f64 * 1000.0 / o.fps * rate))?;
    println!("done -> {}", o.out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_roll_to_their_target() {
        let v = chase(0.0, 100.0, 10.0, 0.25, |t| if t < 20.0 { 0.0 } else { 100.0 });
        assert_eq!(v.len(), 11);
        assert_eq!(v[..4], [0.0, 0.0, 25.0, 43.75]);
        assert!(v[10] > 90.0 && v[10] < 100.0);
    }

    #[test]
    fn a_soft_background_keeps_its_brightness() {
        let file = std::env::temp_dir().join(format!("replay_test_backdrop_test_{}.png", std::process::id()));
        // black on the left, white on the right
        RgbaImage::from_fn(W, H, |x, _| Rgba(if x < W / 2 { [0, 0, 0, 255] } else { [255; 4] })).save(&file).unwrap();
        let at = |blur: f64, x: u32| backdrop(file.to_str(), W, H, 0.2, blur).get_pixel(x, 540).0[0];
        assert_eq!([at(0.0, 950), at(0.0, 970)], [0, 51]);
        assert!((15..=36).contains(&at(1.0, 960)) && at(1.0, 100) == 0 && at(1.0, 1800) == 51);
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn presses_of_the_last_second_are_counted() {
        let presses = presses(&[(0, 0), (10, 1), (20, 1), (30, 3), (40, 2), (50, 3), (60, 0), (1100, 7)]);
        assert_eq!(presses, [10, 30, 50, 1100, 1100, 1100]);
        assert_eq!([0.0, 50.0, 1009.0, 1010.0, 1100.0, 2100.0].map(|t| per_second(&presses, t, 1.0)), [0, 3, 3, 2, 3, 0]);
        // DoubleTime: a second is 1500 ms of the map
        assert_eq!(per_second(&presses, 1100.0, 1.5), 6);
    }

    #[test]
    fn mod_pictures_stay_beside_the_playfield() {
        assert_eq!(mod_places(2, 1275.0), [1852, 1627]);
        assert_eq!(mod_places(4, 1275.0), [1852, 1696, 1541, 1385]);
        assert_eq!(mod_places(3, 1900.0), [1852; 3]);
    }

    #[test]
    fn the_error_bar_puts_hits_where_osu_does() {
        // OD 8: 300 to 40 ms, 100 to 103, 50 to 127
        let windows = [16.0, 40.0, 73.0, 103.0, 127.0, 164.0];
        let bar = ErrorBar::new(&[(1000, -60), (1100, 10), (1200, 120)], &windows, (0.0, 2000.0), 16.0, 1.0);
        assert_eq!(bar.hits.iter().map(|h| h.2).collect::<Vec<_>>(), [1, 0, 2]);
        let mut img = RgbaImage::from_pixel(W, H, Rgba([0, 0, 0, 255]));
        bar.draw(&mut img, 1100.0, 0, 1.0);
        let lit = |x: i32| img.get_pixel(x as u32, 1075).0[1] > 0;
        // the line at -60 ms, the one at +10, and not yet the one at +120
        assert_eq!([960 - 98, 960 + 16, 960 + 196].map(lit), [true, true, false]);
        // a white note behind the bar is darkened, as wide as the bar
        let mut white = RgbaImage::from_pixel(W, H, Rgba([255; 4]));
        bar.draw(&mut white, 0.0, 0, 1.0);
        assert_eq!([960 - 210, 960 - 205, 960 + 205, 960 + 210].map(|x| white.get_pixel(x, 1045).0[0]), [255, 102, 102, 255]);
        // on a 4K video everything is twice as far and as big
        let big = ErrorBar::new(&[(1000, -60)], &windows, (0.0, 2000.0), 16.0, 2.0);
        let mut img4 = RgbaImage::from_pixel(W * 2, H * 2, Rgba([0, 0, 0, 255]));
        big.draw(&mut img4, 1100.0, 0, 1.0);
        assert!(img4.get_pixel((960 - 98) * 2, 1075 * 2).0[1] > 0);
        // the bar ends at the 50 window: 207 px, as on a recording
        let bar_at = |x: i32| img.get_pixel(x as u32, ERROR_Y as u32).0[0] > 0;
        assert_eq!([960 - 205, 960 - 210, 960 + 205, 960 + 210].map(bar_at), [true, false, true, false]);
    }
}
