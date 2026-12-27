//! The osu!mania playfield: notes, long notes and keys, drawn from the replay, the map and the skin over the map picture.

use crate::canvas::{blit, downsample, open_image, rect};
use crate::hud::Hud;
use crate::ranking;
use anyhow::{bail, Context, Result};
use image::{imageops, Rgba, RgbaImage};
use crate::replay_input::{decode_frames, ReplayHeader};
use crate::replay_sim::{played, rate, Map, Moment, Played, Scroll};
use crate::skin::{default_key_images, find_image, numbers, skins_folder, SkinIni};
use std::collections::HashMap;
use std::hash::Hash;
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// How fast notes fall in `skin_picture` (px per real ms, 1080-high playfield).
const SPEED: f64 = 2.2;

/// How big a playfield is drawn and how fast its notes fall.
#[derive(Clone, Copy)]
pub struct Look {
    /// The playfield's width without its gaps and its hit line (skin.ini units). None: as the skin has them, also its place.
    pub size: Option<(f64, f64)>,
    /// px per real ms on a 1080-high video
    pub speed: f64,
    /// The skin's receptors are moved to where its notes are hit when they are off, and made as round as those (`receptor_fix`).
    pub line_up: bool,
    /// Motion blur: the part of one frame's movement that notes are smeared over. None in the skin's own size: as sharp as in osu!.
    pub blur: f64,
    /// How dark the lanes are, 0 to 255; in the skin's own size its lanes are used instead.
    pub lane: u8,
}

/// A dropped or missed long note keeps falling, this bright.
const DROPPED_LIGHT: f64 = 0.45;
/// osu! shows a key as pressed for this long after it is let go (real ms, measured on a recording).
const KEY_LIT_MS: f64 = 90.0;
/// A long note let go and pressed again within this long (real ms) stays drawn as held: going dark and back so quickly
/// looks like flicker. Nearly all such gaps in real plays are shorter.
const REGRIP_MS: f64 = 150.0;
/// The light on a held long note: pictures per second when the skin doesn't say, fade-in and fade-out (real ms),
/// measured on a recording.
const LIGHT_FPS: f64 = 24.0;
const LIGHT_IN_MS: f64 = 80.0;
const LIGHT_OUT_MS: f64 = 100.0;

/// The longest long note body (px) that is stretched whole; a longer one, on maps that speed up a lot, only where it
/// shows (without the blurred top edge).
const WHOLE_BODY: i32 = 16384;

/// Pictures made once and used on several frames.
pub type Cache<K> = Mutex<HashMap<K, Arc<RgbaImage>>>;

pub fn cached<K: Eq + Hash>(cache: &Cache<K>, key: K, make: impl FnOnce() -> RgbaImage) -> Arc<RgbaImage> {
    if let Some(found) = cache.lock().unwrap().get(&key) {
        return found.clone();
    }
    // made without the lock, so the other workers don't wait
    let made = Arc::new(make());
    let mut cache = cache.lock().unwrap();
    if cache.len() >= 32 {
        cache.clear();
    }
    cache.insert(key, made.clone());
    made
}

/// One column: its place, pictures and notes. Pictures of falling things are blurred (`smear`), `Field::pad` rows
/// taller above and below; the pairs are normal and dropped.
struct Column {
    x: f64,
    note: RgbaImage,
    /// A held long note's start stands still on the line: the only sharp one.
    head: RgbaImage,
    head_falling: [RgbaImage; 2],
    tail: Option<[RgbaImage; 2]>,
    /// The soft top edge, then `period` rows that repeat. NoteBodyStyle 0: the plain picture, see `stretched`.
    body: [Arc<RgbaImage>; 2],
    period: i32,
    /// NoteBodyStyle 0: falling bodies already stretched, by length and dropped.
    stretched: Cache<(i32, bool)>,
    key: Option<RgbaImage>,
    key_down: Option<RgbaImage>,
    notes: Vec<Played>,
    /// The held long note light's pictures, colours already multiplied by their alpha.
    light: Vec<RgbaImage>,
}

struct Field {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    /// Where notes land, from the field's top.
    hit_y: f64,
    /// Where the key pictures end: they are drawn for the skin's own hit line, so they move along with it.
    key_bottom: f64,
    /// px per map ms at the map's main speed
    speed: f64,
    /// The map's green lines and BPM changes.
    scroll: Scroll,
    /// The skin scrolls upwards: the field is drawn as a downscroll one and turned over.
    up: bool,
    /// `KEY_LIT_MS` in map ms
    key_lit: f64,
    /// How far things fall during half a frame (px), and the rows that adds to a picture on each side.
    blur: f64,
    pad: i32,
    rate: f64,
    light_fps: f64,
    /// The glow line on the hit line.
    hint: Option<RgbaImage>,
    keys_under: bool,
    /// NoteBodyStyle 0: one body picture stretched over the whole long note, not repeated.
    stretch_body: bool,
    /// The skin's picture in front of the playfield and its left top corner; only at the skin's own size.
    front: Option<(RgbaImage, i32, i32)>,
    /// The lanes and the lines between them: each one's box from the field's corner, and its colour; the rest stays see-through.
    lanes: Vec<([f64; 4], [u8; 4])>,
    cols: Vec<Column>,
    frames: Vec<(i64, u32)>,
    /// None: neither combo nor hit results.
    hud: Option<Hud>,
}

pub struct Gameplay {
    /// The map picture with the lanes.
    bg: RgbaImage,
    field: Field,
    pub ending: Ending,
}

/// How the playfield goes and the result screen comes.
pub struct Ending {
    /// The map picture alone.
    plain: RgbaImage,
    /// From this map time on, over this many map ms, the playfield fades out to `plain`.
    fade: Option<(f64, f64)>,
    /// After that fade this picture fades in and stays; and the map's rate.
    after: Option<(ranking::Picture, f64)>,
}

/// A skin picture and its size compared to a normal one (2 for "@2x").
pub fn skin_image(folder: &Path, names: &[String]) -> Result<Option<(RgbaImage, f64)>> {
    for name in names {
        for name in [format!("{name}-0"), name.clone()] { // osu! prefers the animated one
            let files = find_image(folder, &name);
            for (tier, size) in [("2x", 2.0), ("1x", 1.0)] {
                if let Some(rel) = files.get(tier) {
                    let p = folder.join(rel);
                    let img = open_image(&p).with_context(|| format!("can't read the skin picture {}", p.display()))?;
                    return Ok(Some((img.to_rgba8(), size)));
                }
            }
        }
    }
    Ok(None)
}

/// Calls `px` on every pixel pair where `rows` (whole rows of a picture `w` wide), placed at `x`, `y`, lies inside
/// `clip` (x0, y0, x1, y1, within `img`).
fn each_pixel(img: &mut RgbaImage, rows: &[u8], w: u32, x: i32, y: i32, clip: [i32; 4], px: impl Fn(&mut [u8], &[u8])) {
    let (iw, w) = (img.width() as usize, w as i32);
    let (x0, x1) = (x.max(clip[0]), (x + w).min(clip[2]));
    let (y0, y1) = (y.max(clip[1]), (y + rows.len() as i32 / (4 * w)).min(clip[3]));
    if x0 >= x1 {
        return;
    }
    let n = (x1 - x0) as usize * 4;
    let data: &mut [u8] = img;
    for row in y0..y1 {
        let from = ((row - y) * w + x0 - x) as usize * 4;
        let to = (row as usize * iw + x0 as usize) * 4;
        for (d, s) in data[to..to + n].chunks_exact_mut(4).zip(rows[from..from + n].chunks_exact(4)) {
            px(d, s);
        }
    }
}

/// Turns the rows of `clip` (x0, y0, x1, y1) upside down, in place.
fn turn_over(img: &mut RgbaImage, [x0, y0, x1, y1]: [i32; 4]) {
    if x0 >= x1 {
        return; // a skin's gaps can be negative
    }
    let stride = img.width() as usize * 4;
    let (from, to) = (x0 as usize * 4, x1 as usize * 4);
    let data: &mut [u8] = img;
    for (a, b) in (y0..y1).zip((y0..y1).rev()).take_while(|(a, b)| a < b) {
        let (top, bottom) = data.split_at_mut(b as usize * stride);
        top[a as usize * stride..][from..to].swap_with_slice(&mut bottom[from..to]);
    }
}

/// `canvas::blit` onto an opaque picture (the same result, much faster), inside `clip` only.
fn draw_in(img: &mut RgbaImage, rows: &[u8], w: u32, x: i32, y: i32, clip: [i32; 4]) {
    each_pixel(img, rows, w, x, y, clip, |d, s| {
        let a = s[3] as u32;
        if a > 0 {
            for i in 0..3 {
                d[i] = ((s[i] as u32 * a + d[i] as u32 * (255 - a) + 127) / 255) as u8;
            }
        }
    });
}

/// Adds `light` to the picture (osu! draws lights additively), only between the rows `y0` and `y1`.
pub(crate) fn add_light(img: &mut RgbaImage, light: &RgbaImage, x: i32, y: i32, strength: f64, y0: i32, y1: i32) {
    let add: [u8; 256] = std::array::from_fn(|v| (v as f64 * strength) as u8);
    let clip = [0, y0.max(0), img.width() as i32, y1.min(img.height() as i32)];
    each_pixel(img, light, light.width(), x, y, clip, |d, s| {
        for i in 0..3 {
            d[i] = d[i].saturating_add(add[s[i] as usize]);
        }
    });
}

fn blur_pad(len: f64) -> i32 {
    ((len - 1.0) / 2.0).ceil().max(0.0) as i32
}

/// A picture as the eye sees it falling `len` px while the shutter is open (a box blur that tall, centred). Gives the
/// rows `rows`; `src` says which row of `img` is at a height, None where there is nothing.
fn smear(img: &RgbaImage, len: f64, rows: Range<i32>, src: impl Fn(i32) -> Option<i32>) -> RgbaImage {
    let len = len.max(1.0); // under a pixel there is nothing to blur
    let r = blur_pad(len);
    // how much of each pixel the box covers
    let weights: Vec<f32> = (-r..=r).map(|d| ((d as f64 + 0.5).min(len / 2.0) - (d as f64 - 0.5).max(-len / 2.0)) as f32).collect();
    let mut out = RgbaImage::new(img.width(), rows.len() as u32);
    let mut sum = vec![[0f32; 4]; img.width() as usize];
    for (y, j) in rows.enumerate() {
        sum.fill([0.0; 4]);
        for (d, &weight) in (-r..).zip(&weights) {
            let Some(row) = src(j + d) else { continue };
            for (x, s) in sum.iter_mut().enumerate() {
                let p = img.get_pixel(x as u32, row as u32).0;
                // colours count by their alpha, so see-through pixels don't darken the edges
                let a = weight * p[3] as f32;
                *s = [s[0] + a * p[0] as f32, s[1] + a * p[1] as f32, s[2] + a * p[2] as f32, s[3] + a];
            }
        }
        for (x, s) in sum.iter().enumerate().filter(|(_, s)| s[3] > 0.0) {
            let c = |v: f32| (v / s[3]).round() as u8;
            out.put_pixel(x as u32, y as u32, Rgba([c(s[0]), c(s[1]), c(s[2]), (s[3] / len as f32).round() as u8]));
        }
    }
    out
}

/// A whole falling picture.
fn smeared(img: &RgbaImage, len: f64) -> RgbaImage {
    let (h, r) = (img.height() as i32, blur_pad(len));
    smear(img, len, -r..h + r, |i| (0..h).contains(&i).then_some(i))
}

/// A long note body stretched to `len` rows, its top edge soft.
fn stretched(body: &RgbaImage, blur: f64, len: i32, dropped: bool) -> RgbaImage {
    let mut flat = downsample(body, body.width(), len as u32);
    if dropped {
        flat = dimmed(&flat);
    }
    let r = blur_pad(blur);
    let edge = r.min(len);
    let mut raw = smear(&flat, blur, -r..edge, |i| (i >= 0).then_some(i.min(len - 1))).into_raw();
    raw.extend_from_slice(&flat.as_raw()[(edge as u32 * flat.width() * 4) as usize..]);
    RgbaImage::from_raw(flat.width(), (r + len) as u32, raw).unwrap()
}

/// The rows `rows` of a long note body stretched to `len`, for one too long to stretch whole.
fn stretched_part(body: &RgbaImage, len: i32, rows: Range<i32>, dropped: bool) -> RgbaImage {
    let h = body.height() as f32;
    let part = RgbaImage::from_fn(body.width(), rows.len() as u32, |x, y| {
        let from = ((rows.start as f32 + y as f32 + 0.5) * h / len as f32 - 0.5).clamp(0.0, h - 1.0);
        imageops::interpolate_bilinear(body, x as f32, from).unwrap()
    });
    if dropped { dimmed(&part) } else { part }
}

/// An animated light's pictures at `scale`, ready for `add_light`; none when the skin's are empty.
fn lights(folder: &Path, name: &str, scale: f64) -> Result<Vec<RgbaImage>> {
    let mut out = Vec::new();
    for i in 0.. {
        // a light is "name-0", "name-1", .. or just "name"
        let img = skin_image(folder, &[format!("{name}-{i}")])?;
        let img = if img.is_none() && i == 0 { skin_image(folder, &[name.to_string()])? } else { img };
        let Some((mut img, size)) = img else { break };
        for p in img.pixels_mut() {
            let a = p.0[3] as u32;
            p.0 = [p.0[0], p.0[1], p.0[2], 255].map(|v| (v as u32 * a / 255) as u8);
        }
        let side = |v: u32| (v as f64 / size * scale).round().max(1.0) as u32;
        out.push(imageops::resize(&img, side(img.width()), side(img.height()), imageops::FilterType::Triangle));
    }
    if out.iter().all(|i| i.pixels().all(|p| p.0[..3] == [0, 0, 0])) {
        out.clear();
    }
    Ok(out)
}

fn dimmed(img: &RgbaImage) -> RgbaImage {
    let mut out = img.clone();
    for p in out.pixels_mut() {
        for v in &mut p.0[..3] {
            *v = (*v as f64 * DROPPED_LIGHT) as u8;
        }
    }
    out
}

/// Where a skin's lanes have their `middle` on a screen with its centre at `centre` (skin.ini units). Many
/// skins centre them on a 640-wide 4:3 screen: those sit in the wide video as they do on a 4:3 screen.
fn own_middle(middle: f64, centre: f64) -> f64 {
    if (middle - 320.0).abs() < 30.0 { middle - 320.0 + centre } else { middle }
}

/// The colour of a lane or a line in skin.ini (red, green, blue and, if it says, how solid), `usual` without one.
/// osu! counts how solid twice: 205 of 255 shows as 165 (measured on a real recording).
fn lane_colour(text: Option<&str>, usual: &str) -> [u8; 4] {
    let v = numbers(Some(&format!("{},255", text.unwrap_or(usual))), 4, 0.0);
    [v[0] as u8, v[1] as u8, v[2] as u8, (v[3] * v[3] / 255.0).round() as u8]
}

/// How wide the lines beside the lanes are on a video `h` high, from skin.ini's `ColumnLineWidth`: one more than there are
/// lanes, 2 where it doesn't say. The 0.74 is osu!'s own.
fn line_widths(text: Option<&str>, keys: usize, h: f64) -> Vec<f64> {
    let all = format!("{}{}", text.unwrap_or(""), ",2".repeat(keys + 1));
    let px = |v: f64| if v > 0.0 { (v * 0.74 * h / 768.0).round().max(1.0) } else { 0.0 };
    numbers(Some(&all), keys + 1, 2.0).into_iter().map(px).collect()
}

/// The part of a picture that shows (not its soft glow): its top and bottom, measured up from the picture's bottom, and its width.
fn ink(img: &RgbaImage) -> Option<[f64; 3]> {
    let most = img.pixels().map(|p| p.0[3]).max().filter(|a| *a > 5)?;
    let (mut x, mut y) = ((u32::MAX, 0), (u32::MAX, 0));
    for (px, py, _) in img.enumerate_pixels().filter(|p| p.2.0[3] > most / 2) {
        x = (x.0.min(px), x.1.max(px + 1));
        y = (y.0.min(py), y.1.max(py + 1));
    }
    Some([(img.height() - y.0) as f64, (img.height() - y.1) as f64, (x.1 - x.0) as f64])
}

/// How many times taller a skin's receptors have to be, and then how much lower (px), to lie around a note at the moment it is hit.
/// None when they are fine, or aren't receptors but keys below the hit line. `columns`: each one's note and receptor (`ink`),
/// `below`: how far the receptors' pictures reach below the hit line, `unit`: one skin.ini unit (px).
fn receptor_fix(columns: &[([f64; 3], [f64; 3])], below: f64, unit: f64) -> Option<(f64, f64)> {
    // the same for all columns, so the receptors stay in line: the middle one of what each needs
    let middle = |need: &dyn Fn(&([f64; 3], [f64; 3])) -> f64| {
        let mut all: Vec<f64> = columns.iter().map(need).collect();
        all.sort_by(f64::total_cmp);
        all.get(all.len() / 2).copied()
    };
    let size = middle(&|(n, k)| (k[0] - k[1]) / (n[0] - n[1]))?;
    if !(0.5..2.2).contains(&size) || middle(&|(_, k)| k[0])? <= below {
        return None;
    }
    // as tall for its width as the note is
    let taller = middle(&|(n, k)| (n[0] - n[1]) / n[2] * k[2] / (k[0] - k[1]))?;
    let taller = if (taller - 1.0).abs() > 0.08 { taller } else { 1.0 };
    let lower = middle(&|(n, k)| (k[0] + k[1]) / 2.0 * taller - below - (n[0] + n[1]) / 2.0)?;
    (taller != 1.0 || lower.abs() > 1.5 * unit).then_some((taller, lower))
}

impl Field {
    /// The playfield itself, from the skin and what happens on it (one list of notes per column).
    #[allow(clippy::too_many_arguments)]
    fn build(skin: &str, notes: Vec<Vec<Played>>, moments: &[Moment], frames: Vec<(i64, u32)>, rate: f64, (cx, y, h): (f64, f64, f64), fps: f64, look: Look) -> Result<Field> {
        let keys = notes.len();
        let folder = skins_folder().join(skin);
        let ini = SkinIni::open(&folder.join("skin.ini"))?;
        let vals = ini.mania(keys as i64).map(|s| ini.values(s)).unwrap_or_default();
        let get = |k: &str| vals.iter().find(|(kk, _)| kk.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty());
        let up = get("UpsideDown") == Some("1");
        // the whole field is turned over for upscroll, so a picture that skin.ini says not to flip is turned here first.
        // `names`: its settings, the most specific first; unset means flip
        let keep = |img: &mut RgbaImage, names: [String; 3]| {
            if up && names.iter().find_map(|k| get(k)) == Some("0") {
                imageops::flip_vertical_in_place(img);
            }
        };
        let s = h / 480.0; // skin.ini counts a 480-high screen
        let num = |k: &str, d: f64| numbers(get(k), 1, d)[0];
        let widths = numbers(get("ColumnWidth"), keys, 30.0);
        let gaps = numbers(get("ColumnSpacing"), keys, 0.0);
        // how much bigger this skin is drawn
        let fit = look.size.map_or(1.0, |(width, _)| width / widths.iter().sum::<f64>());
        let widths: Vec<f64> = widths.iter().map(|v| v * s * fit).collect();
        let gaps: Vec<f64> = gaps.iter().map(|v| v * s * fit).collect();
        let px = h / 768.0 * fit; // a picture's pixel, where osu! doesn't fit it to the column
        let hit_y = look.size.map_or_else(|| num("HitPosition", 402.0), |(_, line)| line) * s;
        let w = widths.iter().sum::<f64>() + gaps[..keys - 1].iter().sum::<f64>();
        let cx = if look.size.is_none() { own_middle(num("ColumnStart", 136.0) + w / 2.0 / s, cx / s) * s } else { cx };
        let note_w = get("WidthForNoteHeightScale").map(|_| num("WidthForNoteHeightScale", 0.0) * s * fit).filter(|v| *v > 0.0);
        let stretch_body = get("NoteBodyStyle") == Some("0");
        // shortcut: the blur fits the map's main speed, faster parts look sharper and slower ones softer; make the blurred
        // pictures per speed when that shows
        let blur = if look.size.is_some() { look.speed * h / 1080.0 * 1000.0 / fps * look.blur } else { 0.0 };
        let pad = blur_pad(blur);
        let falling = |img: &RgbaImage| {
            let img = smeared(img, blur);
            let dropped = dimmed(&img);
            [img, dropped]
        };

        let mut hud = Hud::new(&folder, &ini, &vals, (cx, y), s, &notes, moments, rate)?;
        if up {
            hud.turn_over(2.0 * y + h);
        }
        let mut cols = Vec::new();
        let mut lanes = Vec::new();
        // lines stop at the hit line; before skin version 2.4 a lane has one on its left only, the last lane on both sides
        let line_w = line_widths(get("ColumnLineWidth"), keys, h);
        let line_colour = lane_colour(get("ColourColumnLine"), "255,255,255");
        let line_rows = if up { [h - hit_y, h] } else { [0.0, hit_y] };
        let general = ini.sections().into_iter().find(|s| s.0.eq_ignore_ascii_case("general")).map(|s| ini.values((s.1, s.2))).unwrap_or_default();
        let version = general.iter().find(|(k, _)| k.eq_ignore_ascii_case("version")).map_or("1", |(_, v)| v);
        let both_sides = version.parse().map_or(true, |v: f64| v >= 2.4); // "latest" is no number
        let mut inks = Vec::new(); // each column's note and receptor
        let mut x = 0.0;
        for (c, (notes, key_name)) in notes.into_iter().zip(default_key_images(keys)).enumerate() {
            let cw = widths[c].round().max(1.0) as u32;
            // skin.ini's picture for this part, else osu!'s default file name in the skin folder
            let names = |part: &str| {
                let own = get(&format!("NoteImage{c}{part}")).map(String::from);
                own.into_iter().chain([format!("{}{part}", key_name.replace("key", "note"))]).collect::<Vec<_>>()
            };
            let as_note = |(img, _): (RgbaImage, f64)| {
                let hh = note_w.unwrap_or(widths[c]) * img.height() as f64 / img.width() as f64;
                downsample(&img, cw, hh.round() as u32)
            };
            let note_flips = |part: &str| {
                [format!("NoteFlipWhenUpsideDown{c}{part}"), format!("NoteFlipWhenUpsideDown{c}"), "NoteFlipWhenUpsideDown".into()]
            };
            // shortcut: where the skin lacks a column's note (mostly 7K's middle one) osu! shows its own default skin's,
            // which we don't have: this skin's other colour stands in
            let picture = match skin_image(&folder, &names(""))? {
                Some(p) => Some(p),
                None => skin_image(&folder, &[get("NoteImage1").unwrap_or("mania-note2").to_string()])?,
            };
            let mut note = as_note(picture.with_context(|| format!("the skin {skin} has no {keys}K note picture for column {}", c + 1))?);
            let mut head = skin_image(&folder, &names("H"))?.map(as_note).unwrap_or_else(|| note.clone());
            // osu! draws the tail picture upside down
            let mut tail = skin_image(&folder, &names("T"))?.map(|i| imageops::flip_vertical(&as_note(i)));
            keep(&mut note, note_flips(""));
            keep(&mut head, note_flips("H"));
            if let Some(tail) = &mut tail {
                keep(tail, note_flips("T"));
            }
            let mut body = match skin_image(&folder, &names("L"))? {
                Some((img, size)) => {
                    // like the keys, a body is stretched to the column's width but not in height (measured on real frames);
                    // some skins use bodies tens of thousands of pixels tall: only the part that can show is scaled
                    let k = px / size;
                    let rows = img.height().min((h * 2.0 / k).ceil() as u32);
                    downsample(&imageops::crop_imm(&img, 0, 0, img.width(), rows).to_image(), cw, (rows as f64 * k).round() as u32)
                }
                // shortcut: a skin without long note bodies shows osu!'s default skin's, which we don't have: a plain bar
                None => RgbaImage::from_fn(cw, 1, |x, _| Rgba(if x >= cw / 10 && x < cw - cw / 10 { [200, 200, 200, 220] } else { [0; 4] })),
            };
            keep(&mut body, note_flips("L"));
            let note_ink = ink(&note);
            let key = |down: &str| -> Result<Option<RgbaImage>> {
                let own = get(&format!("KeyImage{c}{down}")).map(String::from);
                let names: Vec<String> = own.into_iter().chain([format!("{key_name}{down}")]).collect();
                Ok(skin_image(&folder, &names)?.map(|(img, size)| {
                    let mut img = downsample(&img, cw, (img.height() as f64 / size * px).round() as u32);
                    let flips = [format!("KeyFlipWhenUpsideDown{c}{down}"), format!("KeyFlipWhenUpsideDown{c}"), "KeyFlipWhenUpsideDown".into()];
                    keep(&mut img, flips);
                    img
                }))
            };
            let (key, key_down) = (key("")?, key("D")?);
            // some skins show their receptors only while the key is held
            let receptor = key.as_ref().and_then(ink).or_else(|| key_down.as_ref().and_then(ink));
            inks.extend(note_ink.zip(receptor));
            let light = lights(&folder, get("LightingL").unwrap_or("lightingL"), px * num("LightingLWidth", widths[c] / s / fit) / 30.0)?;
            // the repeating part is at least as tall as the blur; short bodies are stacked to fewer, taller pieces
            let period = body.height() as i32 * (pad.max(64) as u32).div_ceil(body.height()) as i32;
            let body = if stretch_body {
                [Arc::new(body), Arc::new(RgbaImage::new(1, 1))]
            } else {
                let h = body.height() as i32;
                let [a, b] = {
                    let tile = smear(&body, blur, -pad..2 * period, |i| (i >= 0).then(|| i % h));
                    let dropped = dimmed(&tile);
                    [tile, dropped]
                };
                [Arc::new(a), Arc::new(b)]
            };
            cols.push(Column {
                x,
                note: smeared(&note, blur),
                head_falling: falling(&head),
                head,
                tail: tail.map(|t| falling(&t)),
                body,
                period,
                stretched: Default::default(),
                key,
                key_down,
                notes,
                light,
            });
            if look.size.is_none() {
                let (left, right) = (x.round(), (x + widths[c]).round());
                lanes.push(([left, 0.0, right, h], lane_colour(get(&format!("Colour{}", c + 1)), "0,0,0")));
                lanes.push(([left, line_rows[0], left + line_w[c], line_rows[1]], line_colour));
                if both_sides || c + 1 == keys {
                    lanes.push(([right, line_rows[0], right + line_w[c + 1], line_rows[1]], line_colour));
                }
            }
            x += widths[c] + gaps[c];
        }
        if look.size.is_some() {
            lanes.push(([0.0, 0.0, w.ceil(), h], [0, 0, 0, look.lane]));
        }
        let mut key_bottom = hit_y + (480.0 - num("HitPosition", 402.0)) * s * fit;
        if let Some((taller, lower)) = Some(&inks).filter(|_| look.line_up).and_then(|i| receptor_fix(i, key_bottom - hit_y, s * fit)) {
            key_bottom += lower;
            for img in cols.iter_mut().flat_map(|c| [&mut c.key, &mut c.key_down]).flatten().filter(|_| taller != 1.0) {
                *img = downsample(img, img.width(), (img.height() as f64 * taller).round().max(1.0) as u32);
            }
        }
        let hint_name = [get("StageHint").unwrap_or("mania-stage-hint").to_string()];
        let hint = skin_image(&folder, &hint_name)?.map(|(img, size)| downsample(&img, w.round() as u32, (img.height() as f64 / size * px).round() as u32));
        Ok(Field {
            x: cx - w / 2.0,
            y,
            w,
            h,
            hit_y,
            key_bottom,
            speed: look.speed * h / 1080.0 / rate,
            scroll: Scroll::default(),
            up,
            key_lit: KEY_LIT_MS * rate,
            blur,
            pad,
            rate,
            light_fps: num("LightFramePerSecond", LIGHT_FPS).max(1.0),
            hint,
            keys_under: get("KeysUnderNotes") == Some("1"),
            stretch_body,
            front: None,
            lanes,
            cols,
            frames,
            hud: Some(hud),
        })
    }

    /// The keys held at any moment from map time `from` to `to`, as a bitmask.
    fn keys_between(&self, from: f64, to: f64) -> u32 {
        let at = |t: f64| self.frames.partition_point(|f| f.0 as f64 <= t);
        self.frames[at(from).saturating_sub(1)..at(to)].iter().fold(0, |keys, f| keys | f.1)
    }

    /// Whether column `c`'s key is down at `t`, or up for less than `REGRIP_MS`.
    fn holding(&self, c: usize, t: f64) -> bool {
        let (before, after) = self.frames.split_at(self.frames.partition_point(|f| f.0 as f64 <= t));
        let down = |f: &&(i64, u32)| f.1 >> c & 1 != 0;
        let Some(last) = before.iter().rposition(|f| down(&f)) else { return false };
        match (before.get(last + 1), after.iter().find(down)) {
            (None, _) => true,
            (Some(from), Some(to)) => (to.0 - from.0) as f64 <= REGRIP_MS * self.rate,
            _ => false,
        }
    }

    /// The playfield's left and top on the video, and the part of the picture it covers: notes are cut off there.
    fn area(&self, img: &RgbaImage) -> (i32, i32, [i32; 4]) {
        let (x0, y0) = (self.x.round() as i32, self.y.round() as i32);
        let (w, h) = (self.w.ceil() as i32, self.h.round() as i32);
        (x0, y0, [x0.max(0), y0.max(0), (x0 + w).min(img.width() as i32), (y0 + h).min(img.height() as i32)])
    }

    /// What never changes: the lanes and the glow line.
    fn draw_still(&self, bg: &mut RgbaImage) {
        let (x0, y0, clip) = self.area(bg);
        for &([left, top, right, bottom], colour) in &self.lanes {
            rect(bg, [x0 as f64 + left, self.y + top, x0 as f64 + right, self.y + bottom], colour);
        }
        if let Some(hint) = &self.hint {
            if self.up {
                turn_over(bg, clip);
            }
            draw_in(bg, hint, hint.width(), x0, y0 + (self.hit_y - hint.height() as f64 / 2.0).round() as i32, clip);
            if self.up {
                turn_over(bg, clip);
            }
        }
    }

    /// Draws onto a picture that already has `draw_still`.
    fn draw(&self, img: &mut RgbaImage, t: f64) {
        let (x0, y0, clip) = self.area(img);
        let lit = self.keys_between(t - self.key_lit, t);
        if self.up {
            turn_over(img, clip);
        }
        for (c, col) in self.cols.iter().enumerate() {
            let x = x0 + col.x.round() as i32;
            let down = self.holding(c, t);
            let key = |img: &mut RgbaImage| {
                if let Some(k) = if lit >> c & 1 != 0 { col.key_down.as_ref() } else { col.key.as_ref() } {
                    draw_in(img, k, k.width(), x, y0 + (self.key_bottom - k.height() as f64).round() as i32, clip);
                }
            };
            if self.keys_under {
                key(img);
            }
            // later notes lie on top, seen on overlapping notes in two real recordings
            for p in &col.notes {
                let end = p.note.1.unwrap_or(p.note.0);
                if self.y_of(p.note.0, t) < -self.pad as f64 || self.y_of(end, t) > 1.5 * self.h.round() {
                    continue;
                }
                let done = p.judged.is_some_and(|(at, result)| at as f64 <= t && result != 5);
                if !done {
                    self.draw_note(img, col, p, (x, y0), clip, t, down);
                }
            }
            if !self.keys_under {
                key(img);
            }
        }
        if self.up {
            turn_over(img, clip);
        }
        // osu! doesn't turn the lights over, so they are drawn after, at the mirrored hit line
        let light_y = self.y + if self.up { self.h - self.hit_y } else { self.hit_y };
        for col in self.cols.iter().filter(|c| !c.light.is_empty()) {
            for (age, strength) in col.notes.iter().filter_map(|p| self.light_at(p, t)) {
                let light = &col.light[(age * self.light_fps / 1000.0) as usize % col.light.len()];
                let (cx, cy) = (self.x + col.x + col.head.width() as f64 / 2.0, light_y);
                let (x, y) = (cx - light.width() as f64 / 2.0, cy - light.height() as f64 / 2.0);
                add_light(img, light, x.round() as i32, y.round() as i32, strength, y0, y0 + self.h.round() as i32);
            }
        }
        if let Some((pic, x, y)) = &self.front {
            blit(img, pic, *x, *y);
        }
        if let Some(hud) = &self.hud {
            hud.draw(img, t);
        }
    }

    /// The light of a held long note at `t`: how long it has been on (real ms) and how strong it is (0 to 1).
    fn light_at(&self, p: &Played, t: f64) -> Option<(f64, f64)> {
        let (from, to) = (p.note.1.and(p.pressed)?, p.broken.or(p.judged.map(|j| j.0))?);
        let (age, after) = ((t - from as f64) / self.rate, (t - to as f64) / self.rate);
        let strength = (age / LIGHT_IN_MS).min(1.0).min(1.0 - after / LIGHT_OUT_MS);
        (age >= 0.0 && strength > 0.0).then_some((age, strength))
    }

    /// Where something due at map time `ms` is at `t`.
    fn y_of(&self, ms: i64, t: f64) -> f64 {
        self.hit_y - (self.scroll.at(ms as f64) - self.scroll.at(t)) * self.speed
    }

    /// Where a long note's start is: held, it falls to the line and waits there until it is judged.
    fn head_y(&self, start: i64, t: f64, held: bool) -> f64 {
        let y = self.y_of(start, t);
        if held { y.min(self.hit_y) } else { y }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_note(&self, img: &mut RgbaImage, col: &Column, p: &Played, (x, y0): (i32, i32), clip: [i32; 4], t: f64, down: bool) {
        // `top`: where the sharp picture's top would be
        let put = |img: &mut RgbaImage, pic: &RgbaImage, top: f64, pad: i32| {
            draw_in(img, pic, pic.width(), x, y0 + top.round() as i32 - pad, clip);
        };
        // a blurred picture's height without the blur
        let sharp = |pic: &RgbaImage| (pic.height() as i32 - 2 * self.pad) as f64;
        let Some(end) = p.note.1 else {
            put(img, &col.note, self.y_of(p.note.0, t) - sharp(&col.note), self.pad);
            return;
        };
        let past = |at: Option<i64>| at.is_some_and(|v| v as f64 <= t);
        let held = down && (past(p.pressed) || past(p.broken)) && !past(p.judged.map(|j| j.0));
        let dropped = past(p.broken) && !held;
        let y = self.head_y(p.note.0, t, held);
        let (head_y, body_y) = (y - col.head.height() as f64, y - col.head.height() as f64 / 2.0);
        let top = self.y_of(end, t) - col.head.height() as f64 / 2.0;
        let len = (body_y - top).round().max(0.0) as i32;
        // the end's picture stands on the end time like a note, and like the body it stops at the middle of the start (measured)
        let tail = col.tail.as_ref().map(|pics| &pics[dropped as usize]).map(|pic| (pic, self.y_of(end, t) - sharp(pic)));
        let tail_clip = [clip[0], clip[1], clip[2], clip[3].min(y0 + body_y.round() as i32)];
        // where that picture covers the body's top, the body's soft edge must not show above it
        let body_top = tail.filter(|t| t.1 <= top + self.pad as f64).map_or(clip[1], |t| y0 + top.max(t.1 + self.pad as f64).round() as i32);
        let body_clip = [clip[0], clip[1].max(body_top), clip[2], clip[3]];
        if self.stretch_body && len > WHOLE_BODY {
            let first = (-top).clamp(0.0, len as f64) as i32;
            let rows = first..len.min(first + self.h.ceil() as i32 + 1);
            let part = stretched_part(&col.body[0], len, rows, dropped);
            draw_in(img, &part, part.width(), x, y0 + top.round() as i32 + first, body_clip);
        } else if len > 0 {
            let (body, period) = if self.stretch_body {
                let make = || stretched(&col.body[0], self.blur, len, dropped);
                // a falling note keeps its length, a held one changes on every frame
                (if held { Arc::new(make()) } else { cached(&col.stretched, (len, dropped), make) }, len)
            } else {
                (col.body[dropped as usize].clone(), col.period)
            };
            // `at`: rows below `top`; first the soft edge and one period, then that period again and again
            let (mut at, mut from, mut rows) = (-self.pad, 0, self.pad + period);
            while at < len && top + (at.max(0) as f64) < self.h {
                let stride = body.width() as usize * 4;
                let part = &body.as_raw()[from as usize * stride..(from + rows.min(len - at)) as usize * stride];
                draw_in(img, part, body.width(), x, y0 + top.round() as i32 + at, body_clip);
                at += rows;
                (from, rows) = (self.pad + period, period);
            }
        }
        if let Some((tail, tail_y)) = tail {
            draw_in(img, tail, tail.width(), x, y0 + tail_y.round() as i32 - self.pad, tail_clip);
        }
        if held && t >= p.note.0 as f64 {
            put(img, &col.head, head_y, 0);
        } else {
            put(img, &col.head_falling[dropped as usize], head_y, self.pad);
        }
    }
}

/// A square picture of a skin's notes, for choosing a skin: a few taps and a long note over the keys, drawn by the
/// same code as the video.
pub fn skin_picture(skin: &str, keys: usize) -> Result<RgbaImage> {
    const SIDE: u32 = 304;
    if !(1..=10).contains(&keys) {
        bail!("keys must be 1 to 10");
    }
    let field_w = if keys > 4 { 300.0 } else { 280.0 }; // skin.ini units: more columns get a bit more room
    let h = SIDE as f64 * 480.0 / field_w; // the playfield is exactly as wide as the picture
    // where the notes lie, as parts of the way from the hit line to the picture's top
    let speed = SPEED * h / 1080.0;
    let at = |up: f64| (up * (SIDE as f64 - 20.0) / speed) as i64;
    // where the taps lie in each column, one column after the other; the last column is a long note
    const TAPS: [[f64; 2]; 3] = [[0.0, 0.55], [0.08, 0.85], [0.3, 1.0]];
    let notes = (0..keys)
        .map(|c| {
            let spots = if c + 1 == keys && keys > 1 {
                vec![(at(0.0), Some(at(0.9)))]
            } else {
                TAPS[c % 3].map(|up| (at(up), None)).to_vec()
            };
            spots.into_iter().map(|note| Played { note, pressed: None, broken: None, judged: None }).collect()
        })
        .collect();
    // no blur (an endless frame rate): a still picture
    let look = Look { size: Some((field_w, 460.0)), speed: SPEED, line_up: true, blur: 0.0, lane: 240 };
    let f = Field::build(skin, notes, &[], vec![], 1.0, (SIDE as f64 / 2.0, 0.0, h), f64::INFINITY, look)?;
    let mut img = RgbaImage::from_pixel(SIDE, h.round() as u32, Rgba([0, 0, 0, 255]));
    f.draw_still(&mut img);
    f.draw(&mut img, 0.0);
    // the part with the hit line
    let top = if f.up { 0 } else { img.height() - SIDE };
    Ok(imageops::crop_imm(&img, 0, top, SIDE, SIDE).to_image())
}

impl Gameplay {
    /// The playfield in the middle of the picture `plain`, as high as it. Also gives
    /// the playfield's right edge. `hud`: with the combo and the hit results.
    #[allow(clippy::too_many_arguments)]
    pub fn new(plain: RgbaImage, skin: &str, h: &ReplayHeader, map: &Map, moments: &[Moment], look: Look, (cover, sides): (bool, bool), hud: bool, fps: f64) -> Result<(Gameplay, f64)> {
        let frames = decode_frames(&h.data)?;
        let rate = rate(h.mods);
        let place = (plain.width() as f64 / 2.0, 0.0, plain.height() as f64);
        let mut field = Field::build(skin, played(map, &frames, h.mods), moments, frames, rate, place, fps, look)?;
        field.scroll = map.scroll.clone();
        field.hud = field.hud.filter(|_| hud);
        let right = field.x + field.w;
        let mut bg = plain.clone();
        if cover || sides {
            let folder = skins_folder().join(skin);
            let ini = SkinIni::open(&folder.join("skin.ini"))?;
            let vals = ini.mania(map.cols.len() as i64).map(|s| ini.values(s)).unwrap_or_default();
            let art = |key: &str, name: &str| {
                let own = vals.iter().find(|(k, v)| k.eq_ignore_ascii_case(key) && !v.is_empty()).map(|v| v.1.clone());
                skin_image(&folder, &own.into_iter().chain([name.to_string()]).collect::<Vec<_>>())
            };
            let high = plain.height();
            let own = vals.iter().find(|(k, _)| k.eq_ignore_ascii_case("ColumnWidth")).map(|v| v.1.as_str());
            let fit = look.size.map_or(1.0, |(width, _)| width / numbers(own, map.cols.len(), 30.0).iter().sum::<f64>());
            let px = high as f64 / 768.0;
            // as high as the screen
            let side = |(img, size): (RgbaImage, f64)| downsample(&img, (img.width() as f64 / size * px).round() as u32, high);
            let art_if = |on: bool, key: &str, name: &str| if on { art(key, name) } else { Ok(None) };
            if let Some(img) = art_if(sides, "StageLeft", "mania-stage-left")?.map(side) {
                blit(&mut bg, &img, field.x.round() as i32 - img.width() as i32, 0);
            }
            if let Some(img) = art_if(sides, "StageRight", "mania-stage-right")?.map(side) {
                blit(&mut bg, &img, right.round() as i32, 0);
            }
            // this one counts a 480-high screen; as wide against the lanes as in the skin, but on set lanes not past them
            let (up, mid) = (field.up, field.x + field.w / 2.0);
            field.front = art_if(cover, "StageBottom", "mania-stage-bottom")?.map(|(img, size)| {
                let of = |v: u32, fit: f64| (v as f64 / size * high as f64 / 480.0 * fit).round().max(1.0) as u32;
                let mut img = downsample(&img, of(img.width(), fit), of(img.height(), 1.0));
                let mut x = mid.round() as i32 - img.width() as i32 / 2;
                let lanes = field.w.ceil() as u32;
                if look.size.is_some() && img.width() > lanes {
                    img = imageops::crop_imm(&img, (img.width() - lanes) / 2, 0, lanes, img.height()).to_image();
                    x = field.x.round() as i32;
                }
                // an upscroll skin has it at the top
                let y = if up { 0 } else { high as i32 - img.height() as i32 };
                (img, x, y)
            });
        }
        field.draw_still(&mut bg); // the lines beside the lanes lie over the skin's side pictures
        Ok((Gameplay { bg, field, ending: Ending { plain, fade: None, after: None } }, right))
    }

    /// The picture at map time `t` (ms), with what `over` draws on the playfield: it fades out together with it.
    pub fn frame_with(&self, t: f64, over: impl Fn(&mut RgbaImage)) -> RgbaImage {
        self.ending.frame(t, || {
            let mut img = self.bg.clone();
            self.field.draw(&mut img, t);
            over(&mut img);
            img
        })
    }
}

impl Ending {
    /// Fades the playfield out from map time `from` over `len` map ms, so the map is over without it.
    pub fn fade_out(&mut self, from: f64, len: f64) {
        self.fade = Some((from, len));
    }

    /// Once `fade_out` is over, fades in over 600 real ms what `make` draws on the plain map picture (see
    /// `ranking::picture`).
    pub fn then_show(&mut self, rate: f64, make: impl FnOnce(&RgbaImage) -> ranking::Picture) {
        self.after = Some((make(&self.plain), rate));
    }

    /// The picture at map time `t` (ms); `playing` draws the one with the playfield.
    fn frame(&self, t: f64, playing: impl FnOnce() -> RgbaImage) -> RgbaImage {
        let keep = self.fade.map_or(1.0, |(from, len)| 1.0 - ((t - from) / len).clamp(0.0, 1.0));
        if keep == 0.0 {
            let (Some((after, rate)), Some((from, faded))) = (&self.after, self.fade) else { return self.plain.clone() };
            let since = (t - from - faded) / rate;
            let shown = (since / 600.0).clamp(0.0, 1.0);
            let picture = after.at(since);
            if shown == 1.0 {
                return picture;
            }
            let mut img = self.plain.clone();
            if shown > 0.0 {
                mix(&mut img, &picture, 1.0 - shown);
            }
            return img;
        }
        let mut img = playing();
        if keep < 1.0 {
            mix(&mut img, &self.plain, keep);
        }
        img
    }
}

/// Blends `img` towards `other`: `keep` of it stays.
pub fn mix(img: &mut RgbaImage, other: &RgbaImage, keep: f64) {
    for (p, q) in img.pixels_mut().zip(other.pixels()) {
        p.0 = [0, 1, 2, 3].map(|i| (q[i] as f64 + (p[i] as f64 - q[i] as f64) * keep).round() as u8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lane_colours_as_in_skin_ini() {
        let got = [None, Some("10,20,30"), Some("0,0,0,205"), Some("1, 2, 3, 0")].map(|c| lane_colour(c, "0,0,0"));
        assert_eq!(got, [[0, 0, 0, 255], [10, 20, 30, 255], [0, 0, 0, 165], [1, 2, 3, 0]]);
    }

    #[test]
    fn receptors_are_moved_onto_the_notes() {
        let note = [68.0, 0.0, 68.0];
        let fix = |receptor| receptor_fix(&[(note, receptor); 4], 20.0, 1.0);
        assert_eq!(fix([89.0, 21.0, 68.0]), None); // 1 off: as the skin has it
        assert_eq!(fix([100.0, 32.0, 68.0]), Some((1.0, 12.0)));
        assert_eq!(fix([80.0, 12.0, 68.0]), Some((1.0, -8.0)));
        assert_eq!(fix([190.0, 54.0, 68.0]), Some((0.5, 7.0))); // twice as tall as it is wide
        assert_eq!(fix([20.0, 0.0, 68.0]), None); // a key below the hit line
        assert_eq!(fix([399.0, 20.0, 68.0]), None);
        assert_eq!(receptor_fix(&[], 20.0, 1.0), None);
    }

    #[test]
    fn lines_between_lanes_as_in_skin_ini() {
        assert_eq!(line_widths(Some("0,1,0,4"), 4, 1080.0), [0.0, 1.0, 0.0, 4.0, 2.0]);
        assert_eq!(line_widths(None, 2, 2160.0), [4.0, 4.0, 4.0]);
    }

    #[test]
    fn a_skins_own_lanes_sit_where_the_player_has_them() {
        let centre = 1920.0 / 1080.0 * 240.0;
        assert_eq!(own_middle(430.0, centre), 430.0); // made for a wide screen
        assert_eq!(own_middle(320.0, centre), centre); // for a 4:3 one
        assert_eq!(own_middle(314.0, centre), centre - 6.0);
        assert_eq!(own_middle(196.0, centre), 196.0); // osu!'s usual place, on the left
    }

    #[test]
    fn keys_and_lights_fade_like_in_osu() {
        let f = Field {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            hit_y: 0.0,
            speed: 1.0,
            scroll: Scroll::default(),
            up: false,
            key_lit: 90.0,
            blur: 0.0,
            pad: 0,
            key_bottom: 0.0,
            rate: 1.0,
            light_fps: 24.0,
            hint: None,
            keys_under: false,
            stretch_body: false,
            front: None,
            lanes: vec![],
            cols: vec![],
            frames: vec![(0, 0), (100, 1), (150, 2), (400, 0)],
            hud: None,
        };
        assert_eq!(f.keys_between(-5.0, -5.0), 0);
        assert_eq!(f.keys_between(120.0, 120.0), 1);
        assert_eq!(f.keys_between(200.0 - 90.0, 200.0), 3);
        assert_eq!(f.keys_between(260.0 - 90.0, 260.0), 2);
        assert_eq!(f.keys_between(500.0, 500.0), 0);

        // pressed early it still falls, then waits on the line, also when held past its end
        assert_eq!([(900.0, true), (1100.0, true), (1100.0, false)].map(|(t, held)| f.head_y(1000, t, held)), [-100.0, 0.0, 100.0]);

        // a key let go for a moment still holds its long note; for longer, or for good, it doesn't
        let f = Field { frames: vec![(0, 0), (100, 1), (200, 0), (350, 1), (400, 0), (551, 1), (600, 0)], ..f };
        assert_eq!([50.0, 100.0, 200.0, 349.0, 450.0, 551.0, 600.0].map(|t| f.holding(0, t)), [false, true, true, true, false, true, false]);

        let held = Played { note: (1000, Some(1400)), pressed: Some(1000), broken: None, judged: Some((1400, 0)) };
        assert_eq!(f.light_at(&held, 1040.0), Some((40.0, 0.5)));
        assert_eq!(f.light_at(&held, 1200.0), Some((200.0, 1.0)));
        assert_eq!(f.light_at(&held, 1450.0), Some((450.0, 0.5)));
        assert_eq!((f.light_at(&held, 990.0), f.light_at(&held, 1500.0)), (None, None));
    }

    #[test]
    fn upscroll_turns_only_its_own_rows() {
        let mut img = RgbaImage::from_fn(3, 4, |x, y| Rgba([x as u8, y as u8, 0, 255]));
        turn_over(&mut img, [1, 0, 2, 3]);
        let row = |x, y| img.get_pixel(x, y)[1];
        assert_eq!([row(1, 0), row(1, 1), row(1, 2), row(1, 3), row(0, 0), row(2, 2)], [2, 1, 0, 3, 0, 2]);
    }

    #[test]
    fn the_playfield_fades_to_the_plain_map_picture() {
        let one = |v| RgbaImage::from_pixel(1, 1, Rgba([v, 0, 0, 255]));
        let mut ending = Ending { plain: one(100), fade: None, after: None };
        ending.fade_out(1000.0, 500.0);
        let at = |t| ending.frame(t, || one(200)).get_pixel(0, 0).0;
        assert_eq!([at(900.0), at(1000.0), at(1250.0), at(1500.0), at(9000.0)].map(|p| p[0]), [200, 200, 150, 100, 100]);

        ending.then_show(1.0, |_| ranking::Picture { full: one(20), bare: one(20), white: one(20), haze: RgbaImage::new(1, 1) });
        let at = |t| ending.frame(t, || one(200)).get_pixel(0, 0).0;
        assert_eq!([at(1250.0), at(1500.0), at(1800.0), at(2100.0), at(9000.0)].map(|p| p[0]), [150, 100, 60, 20, 20]);
    }

    #[test]
    fn a_very_long_body_shows_the_same_as_one_stretched_whole() {
        let body = RgbaImage::from_fn(2, 8, |_, y| Rgba([(y * 30) as u8, 90, 200, 255]));
        let (whole, part) = (stretched(&body, 0.0, 4000, false), stretched_part(&body, 4000, 1000..1400, false));
        assert!(part.enumerate_pixels().all(|(x, y, p)| p.0.iter().zip(whole.get_pixel(x, y + 1000).0).all(|(a, b)| a.abs_diff(b) < 8)));
    }

    #[test]
    fn blur_keeps_alpha_and_colour_and_is_centred() {
        // one orange row in clear black: black must not creep into its colour
        let mut img = RgbaImage::new(1, 3);
        img.put_pixel(0, 1, Rgba([200, 100, 0, 240]));
        let out = smeared(&img, 4.5);
        let alpha: Vec<u8> = out.pixels().map(|p| p[3]).collect();
        assert_eq!(alpha, [0, 40, 53, 53, 53, 40, 0]); // 7 rows: 2 more on each side, the middle still the middle
        assert_eq!(alpha.iter().map(|&a| a as u32).sum::<u32>(), 239); // 240 but for rounding
        assert!(out.pixels().filter(|p| p[3] > 0).all(|p| p.0[..3] == [200, 100, 0]));
        assert_eq!(smeared(&img, 0.9).as_raw(), img.as_raw());
    }
}
