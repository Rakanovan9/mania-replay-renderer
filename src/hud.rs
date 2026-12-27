//! The skin's own judgement pictures and combo number on the playfield, moving like in osu! (all sizes and
//! times measured on a recording).

use crate::canvas::{blit, downsample};
use crate::gameplay::{cached, skin_image, Cache};
use anyhow::Result;
use image::{imageops, RgbaImage};
use crate::replay_sim::{Moment, Played};
use crate::skin::{numbers, SkinIni};
use std::path::Path;
use std::sync::Arc;

/// The combo number starts this tall on every step and settles in this time (real ms).
const POP: f64 = 1.4;
const POP_MS: f64 = 250.0;
/// Fading to the held long note colour and back (real ms).
const HOLD_FADE_MS: f64 = 300.0;
/// A lost combo grows to 4 times its size in the break colour and fades out from 0.8 in this time (real ms).
const BREAK_MS: f64 = 200.0;
/// Meanwhile the number itself counts down by one every 60th of a second, fades out at 0 and back in on the next hit.
const COUNT_DOWN_MS: f64 = 1000.0 / 60.0;
const ZERO_FADE_MS: f64 = 100.0;
const BACK_MS: f64 = 120.0;

#[derive(Default)]
pub struct Hud {
    x: f64,
    judge_y: f64,
    combo_y: f64,
    /// MAX, 300, 200, 100, 50, miss
    judge_images: Vec<Option<RgbaImage>>,
    /// The same, scaled: by which one, width and height.
    scaled: Cache<(usize, u32, u32)>,
    digits: Vec<RgbaImage>,
    overlap: i64,
    /// The lost combo's overlap: osu! takes the score's there.
    break_overlap: i64,
    hold_colour: Vec<f64>,
    break_colour: Vec<f64>,
    /// (map ms, which one)
    judged: Vec<(i64, usize)>,
    combos: Vec<(i64, i64)>,
    /// How much of the hold colour shows from a moment on (0 to 1), and whether it goes up or down from there.
    holds: Vec<(i64, f64, bool)>,
    rate: f64,
}

/// A skin picture, `size` times a normal one (see `skin_image`), at `px` px per normal pixel.
fn resized(img: &RgbaImage, size: f64, px: f64) -> RgbaImage {
    let side = |v: u32| (v as f64 / size * px).round() as u32;
    downsample(img, side(img.width()), side(img.height()))
}

/// The last entry at or before `t`.
fn last_at<T>(list: &[T], t: f64, time: impl Fn(&T) -> i64) -> Option<&T> {
    list[..list.partition_point(|e| time(e) as f64 <= t)].last()
}

/// How big (1 = the picture's size) and how visible a judgement picture is, `age` real ms after its hit.
fn judge_look(age: f64) -> Option<(f64, f64)> {
    Some(match age {
        a if a < 0.0 || a >= 220.0 => return None,
        a if a < 40.0 => (0.8 + 0.2 * a / 40.0, 1.0),
        a if a < 80.0 => (0.85 - 0.15 * (a - 40.0) / 40.0, 1.0),
        a if a < 180.0 => (0.7, 1.0),
        a => (0.7 - 0.3 * ((a - 180.0) / 40.0).powi(2), 1.0 - ((a - 180.0) / 40.0).powi(2)),
    })
}

/// When long notes start and stop being held, as `Hud::holds`.
fn hold_changes(notes: &[Vec<Played>], rate: f64) -> Vec<(i64, f64, bool)> {
    let mut changes: Vec<(i64, i64)> = notes
        .iter()
        .flatten()
        .filter(|p| p.note.1.is_some())
        .filter_map(|p| Some((p.pressed?, p.broken.or(p.judged.map(|j| j.0))?)))
        .flat_map(|(from, to)| [(from, 1), (to, -1)])
        .collect();
    changes.sort_unstable_by_key(|&(t, d)| (t, -d));
    let mut out: Vec<(i64, f64, bool)> = vec![];
    let mut held = 0;
    for (t, d) in changes {
        let before = held > 0;
        held += d;
        if (held > 0) != before {
            out.push((t, hold_level(out.last(), t as f64, rate), held > 0));
        }
    }
    out
}

fn hold_level(from: Option<&(i64, f64, bool)>, t: f64, rate: f64) -> f64 {
    from.map_or(0.0, |&(at, level, up)| {
        let moved = (t - at as f64) / rate / HOLD_FADE_MS;
        (level + if up { moved } else { -moved }).clamp(0.0, 1.0)
    })
}

/// The number to show `age` real ms after the combo `lost` broke, and how visible it is.
fn count_down(lost: i64, age: f64) -> (i64, f64) {
    let zero_for = age - lost as f64 * COUNT_DOWN_MS;
    ((lost - (age / COUNT_DOWN_MS).round() as i64).max(0), (1.0 - zero_for / ZERO_FADE_MS).clamp(0.0, 1.0))
}

fn fade(img: &mut RgbaImage, alpha: f64) {
    img.pixels_mut().for_each(|p| p.0[3] = (p.0[3] as f64 * alpha) as u8);
}

impl Hud {
    /// `vals`: the skin's `[Mania]` settings, `x`, `y`: the playfield's middle and top, `s`: px per
    /// skin.ini unit.
    pub fn new(folder: &Path, ini: &SkinIni, vals: &[(String, String)], (x, y): (f64, f64), s: f64, notes: &[Vec<Played>], moments: &[Moment], rate: f64) -> Result<Hud> {
        let find = |vals: &[(String, String)], k: &str| {
            vals.iter().find(|(kk, v)| kk.eq_ignore_ascii_case(k) && !v.is_empty()).map(|(_, v)| v.clone())
        };
        let px = s * 480.0 / 768.0;
        let num = |v: Option<String>, d: f64| numbers(v.as_deref(), 1, d)[0];
        let scaled = |(img, size): (RgbaImage, f64), px: f64| resized(&img, size, px);
        // shortcut: only an animated picture's first frame, and nothing where the skin leaves a picture to osu!'s default
        let picture = |names: &[String], px: f64| Ok::<_, anyhow::Error>(skin_image(folder, names)?.map(|i| scaled(i, px)));
        let mut judge_images = Vec::new();
        for name in ["300g", "300", "200", "100", "50", "0"] {
            // skin.ini's picture, else osu!'s default file name in the skin folder
            let names: Vec<String> = find(vals, &format!("Hit{name}")).into_iter().chain([format!("mania-hit{name}")]).collect();
            judge_images.push(picture(&names, px)?);
        }
        let fonts = ini.sections().into_iter().find(|s| s.0.eq_ignore_ascii_case("fonts")).map(|s| ini.values((s.1, s.2))).unwrap_or_default();
        let prefix = find(&fonts, "ComboPrefix").unwrap_or("score".into());
        let mut skin_digits = Vec::new();
        for d in 0..10 {
            skin_digits.extend(skin_image(folder, &[format!("{prefix}-{d}")])?);
        }
        if skin_digits.len() != 10 {
            skin_digits.clear();
        }

        let mut hud = Hud {
            x,
            judge_y: num(find(vals, "ScorePosition"), 300.0) * s + y,
            combo_y: num(find(vals, "ComboPosition"), 111.0) * s + y,
            judge_images,
            digits: skin_digits.iter().map(|(img, size)| resized(img, *size, px)).collect(),
            overlap: (num(find(&fonts, "ComboOverlap"), 0.0) * px).round() as i64,
            break_overlap: (num(find(&fonts, "ScoreOverlap"), 0.0) * px).round() as i64,
            break_colour: numbers(Some(&find(vals, "ColourBreak").unwrap_or("255,0,0".into())), 3, 0.0),
            hold_colour: numbers(Some(&find(vals, "ColourHold").unwrap_or("255,199,51".into())), 3, 0.0),
            holds: hold_changes(notes, rate),
            rate,
            ..Hud::default()
        };
        let mut before = Moment::START;
        for m in moments {
            if let Some(j) = (0..6).find(|&j| m.counts[j] != before.counts[j]) {
                hud.judged.push((m.t, j));
            }
            if m.combo != before.combo {
                hud.combos.push((m.t, m.combo));
            }
            before = *m;
        }
        Ok(hud)
    }

    /// Mirrors the combo and judgement places for an upscroll field, as osu! does. `ends`: the field's top plus bottom.
    pub fn turn_over(&mut self, ends: f64) {
        (self.judge_y, self.combo_y) = (ends - self.judge_y, ends - self.combo_y);
    }

    pub fn draw(&self, picture: &mut RgbaImage, t: f64) {
        let mut centred = |img: &RgbaImage, y: f64| {
            let (x, y) = ((self.x - img.width() as f64 / 2.0).round() as i32, (y - img.height() as f64 / 2.0).round() as i32);
            blit(picture, img, x, y)
        };
        if !self.digits.is_empty() {
            for (lost, age) in self.breaks(t) {
                let gone = age / BREAK_MS;
                let number = self.number(lost, self.break_overlap, &self.break_colour, 1.0);
                let side = |v: u32| (v as f64 * (1.0 + 3.0 * gone)).round() as u32;
                let mut number = downsample(&number, side(number.width()), side(number.height()));
                fade(&mut number, 0.8 * (1.0 - gone));
                centred(&number, self.combo_y);
            }
            if let Some((combo, alpha, age)) = self.combo_at(t).filter(|c| c.1 > 0.0) {
                let left = (1.0 - age / POP_MS).max(0.0);
                let number = self.number(combo, self.overlap, &self.hold_colour, hold_level(last_at(&self.holds, t, |h| h.0), t, self.rate));
                let tall = number.height() as f64 * (1.0 + (POP - 1.0) * left * left);
                let mut number = downsample(&number, number.width(), tall.round() as u32);
                if alpha < 1.0 {
                    fade(&mut number, alpha);
                }
                centred(&number, self.combo_y);
            }
        }
        if let Some(&(at, j)) = last_at(&self.judged, t, |j| j.0) {
            if let (Some(img), Some((size, alpha))) = (&self.judge_images[j], judge_look((t - at as f64) / self.rate)) {
                let side = |v: u32| (v as f64 * size).round() as u32;
                let (w, h) = (side(img.width()), side(img.height()));
                let mut img = cached(&self.scaled, (j, w, h), || downsample(img, w, h));
                if alpha < 1.0 {
                    fade(Arc::make_mut(&mut img), alpha);
                }
                centred(&img, self.judge_y);
            }
        }
    }

    /// The combos lost just before `t`, oldest first, and how long ago (real ms).
    fn breaks(&self, t: f64) -> impl Iterator<Item = (i64, f64)> + '_ {
        let from = self.combos.partition_point(|c| c.0 as f64 <= t - BREAK_MS * self.rate).max(1);
        let to = self.combos.partition_point(|c| c.0 as f64 <= t).max(from);
        (from..to)
            .filter(|&i| self.combos[i].1 < self.combos[i - 1].1)
            .map(move |i| (self.combos[i - 1].1, (t - self.combos[i].0 as f64) / self.rate))
    }

    /// The combo number at `t`, how visible it is, and how long ago (real ms) it last went up.
    fn combo_at(&self, t: f64) -> Option<(i64, f64, f64)> {
        let i = self.combos.partition_point(|c| c.0 as f64 <= t).checked_sub(1)?;
        let age = |i: usize, t: f64| (t - self.combos[i].0 as f64) / self.rate;
        let zero = |i: usize, t: f64| count_down(self.combos[i - 1].1, age(i, t));
        if self.combos[i].1 == 0 {
            let (combo, alpha) = zero(i, t);
            return Some((combo, alpha, f64::INFINITY));
        }
        let first = (0..=i).rev().take_while(|&i| self.combos[i].1 > 0).last()?;
        let before = if first == 0 { 0.0 } else { zero(first - 1, self.combos[first].0 as f64).1 };
        Some((self.combos[i].1, before + (1.0 - before) * (age(first, t) / BACK_MS).min(1.0), age(i, t)))
    }

    /// `tint`: how much of `colour` it takes, 0 to 1.
    fn number(&self, combo: i64, overlap: i64, colour: &[f64], tint: f64) -> RgbaImage {
        let digits: Vec<&RgbaImage> = combo.to_string().bytes().map(|b| &self.digits[(b - b'0') as usize]).collect();
        let w = digits.iter().map(|d| d.width() as i64 - overlap).sum::<i64>() + overlap;
        let mut out = RgbaImage::new(w.max(1) as u32, digits.iter().map(|d| d.height()).max().unwrap_or(1));
        let mut x = 0;
        for d in digits {
            imageops::overlay(&mut out, d, x, 0);
            x += d.width() as i64 - overlap;
        }
        for p in out.pixels_mut() {
            for i in 0..3 {
                p.0[i] = (p.0[i] as f64 * (1.0 - tint * (1.0 - colour[i] / 255.0))) as u8;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_and_judgement_move_like_in_osu() {
        let ln = |from, to| Played { note: (from, Some(to)), pressed: Some(from), broken: None, judged: Some((to, 0)) };
        // two overlapping long notes are one hold
        let holds = hold_changes(&[vec![ln(1000, 1600)], vec![ln(1500, 2000)]], 1.0);
        assert_eq!(holds, [(1000, 0.0, true), (2000, 1.0, false)]);
        let level = |t| hold_level(last_at(&holds, t, |h| h.0), t, 1.0);
        assert_eq!([900.0, 1150.0, 1800.0, 2150.0, 2400.0].map(level), [0.0, 0.5, 1.0, 0.5, 0.0]);

        // 3 is lost at 1000 ms, the next hit comes at 1075 ms: 25 ms into the fade of its 0
        let hud = Hud { rate: 1.0, combos: vec![(500, 1), (600, 3), (1000, 0), (1075, 1), (1150, 0)], ..Hud::default() };
        let combo = |t| hud.combo_at(t).map(|c| (c.0, (c.1 * 100.0).round()));
        assert_eq!([400.0, 560.0, 1000.0, 1020.0].map(combo), [None, Some((1, 50.0)), Some((3, 100.0)), Some((2, 100.0))]);
        assert_eq!([1074.0, 1075.0, 1135.0, 1300.0].map(combo), [Some((0, 76.0)), Some((1, 75.0)), Some((1, 88.0)), Some((0, 0.0))]);
        let breaks = |t| hud.breaks(t).collect::<Vec<_>>();
        assert_eq!((breaks(999.0), breaks(1160.0), breaks(1200.0)), (vec![], vec![(3, 160.0), (1, 10.0)], vec![(1, 50.0)]));

        assert_eq!((judge_look(-1.0), judge_look(220.0)), (None, None));
        assert_eq!(judge_look(100.0), Some((0.7, 1.0)));
    }

}
