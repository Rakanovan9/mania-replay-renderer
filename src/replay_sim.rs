//! Judges a replay against its map with osu!stable's osu!mania rules (ScoreV1 or ScoreV2), giving every number over time.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use rosu_pp::any::ScoreState;

use crate::hit_timing::{judge_long, judge_of, max_window_v2, windows};
use crate::replay_input::{ReplayHeader, MOD_MIRROR};

pub const MOD_NF: i32 = 1;
pub const MOD_EZ: i32 = 1 << 1;
pub const MOD_HR: i32 = 1 << 4;
pub const MOD_DT: i32 = 1 << 6;
pub const MOD_HT: i32 = 1 << 8;
pub const MOD_RANDOM: i32 = 1 << 21;
pub const MOD_V2: i32 = 1 << 29;

/// A held long note ticks the combo once per this much time.
const TICK_MS: i64 = 100;
/// Best result for a long note that was let go and pressed again (the 200).
const REHELD_CAP: u8 = 2;
/// Each time the combo reaches a multiple of this, the next note scores with a full bonus, even if it is a miss.
const BONUS_RESET_COMBO: i64 = 384;

pub fn rate(mods: i32) -> f64 {
    if mods & MOD_DT != 0 {
        1.5
    } else if mods & MOD_HT != 0 {
        0.75
    } else {
        1.0
    }
}

/// A note's start time and, for a long note, its end time (map ms).
pub type Note = (i64, Option<i64>);

#[derive(Debug, Default)]
pub struct Map {
    /// `key: value` lines of [General], [Metadata] and [Difficulty].
    pub info: HashMap<String, String>,
    pub background: String,
    pub cols: Vec<Vec<Note>>,
    pub scroll: Scroll,
}

/// How far the playfield has scrolled by a map time, counted in ms at the map's main speed: green lines and BPM changes
/// make notes fall faster or slower. From each time on: distance = ms * speed + offset.
#[derive(Debug, Default, Clone)]
pub struct Scroll(Vec<(f64, f64, f64)>);

impl Scroll {
    pub fn at(&self, ms: f64) -> f64 {
        // the first speed also counts before its line
        let i = self.0.partition_point(|s| s.0 <= ms).saturating_sub(1);
        self.0.get(i).map_or(ms, |&(_, speed, offset)| ms * speed + offset)
    }

    /// `lines`: the timing points as (time, beat length, is red), `end`: the last note's end. The rules are
    /// osu!mania's with its BPM speed scaling off, as written down in osu!lazer's source.
    fn new(mut lines: Vec<(f64, f64, bool)>, end: f64) -> Scroll {
        // stable sort: lines at one time stay in file order
        lines.sort_by(|a, b| a.0.total_cmp(&b.0));
        let beat_of = |v: f64| v.clamp(6.0, 60000.0);
        let mut reds: Vec<(f64, f64)> = lines.iter().filter(|l| l.2 && !l.1.is_nan()).map(|l| (l.0, beat_of(l.1))).collect();
        reds.dedup_by_key(|r| r.0); // the first one at a time counts, as below
        let Some(&(_, first)) = reds.first() else { return Scroll::default() };

        // the main speed is the beat length that lasts longest up to the last note, the first line counted from 0
        let mut lengths: Vec<(f64, f64)> = Vec::new();
        for (i, &(from, beat)) in reds.iter().enumerate() {
            let to = reds.get(i + 1).map_or(end, |r| r.0);
            let lasts = if from > end { 0.0 } else { to - if i == 0 { 0.0 } else { from } };
            let rounded = (beat * 1000.0).round() / 1000.0;
            match lengths.iter_mut().find(|l| l.0 == rounded) {
                Some(l) => l.1 += lasts,
                None => lengths.push((rounded, lasts)),
            }
        }
        // the first of equally long ones
        let base = lengths.iter().rev().max_by(|a, b| a.1.total_cmp(&b.1)).map_or(first, |l| l.0);
        let (min, max) = reds.iter().fold((first, first), |(a, b), r| (a.min(r.1), b.max(r.1)));
        let base = base.clamp(min, max);

        let mut out: Vec<(f64, f64, f64)> = Vec::new();
        let mut beat = first;
        for same in lines.chunk_by(|a, b| a.0 == b.0).take_while(|same| same[0].0 <= end) {
            if let Some(red) = same.iter().find(|l| l.2 && !l.1.is_nan()) {
                beat = beat_of(red.1);
            }
            // the last green line at this time sets the factor (-100 / factor); a red line alone sets it back to 1
            let line = same.iter().rev().find(|l| !l.2).unwrap_or(&same[0]);
            let factor = if line.1 < 0.0 { (100.0 / -line.1).clamp(0.01, 10.0) } else { 1.0 };
            // under half a pixel on the whole playfield: the same speed (a map's BPM often differs in the 4th digit)
            let speed = factor * base / beat;
            let speed = if (speed - 1.0).abs() < 5e-4 { 1.0 } else { speed };
            let (before, offset) = out.last().map_or((speed, 0.0), |s| (s.1, s.2));
            out.push((same[0].0, speed, offset + same[0].0 * (before - speed)));
        }
        Scroll(out)
    }
}

impl Map {
    pub fn num(&self, key: &str, default: f64) -> f64 {
        self.info.get(key).and_then(|v| v.parse().ok()).unwrap_or(default)
    }

    pub fn od(&self) -> f64 {
        self.num("OverallDifficulty", 5.0)
    }

    pub fn hp(&self) -> f64 {
        self.num("HPDrainRate", 5.0)
    }

    /// How many hits a play of the whole map has: ScoreV2 counts a long note's start and end on their own.
    pub fn hits(&self, mods: i32) -> usize {
        self.cols.iter().flatten().map(|n| if mods & MOD_V2 != 0 && n.1.is_some() { 2 } else { 1 }).sum()
    }
}

/// A line of `[HitObjects]`: x, start and a long note's end. None for one a day or more away: a broken map.
pub fn parse_note(line: &str) -> Option<(f64, i64, Option<i64>)> {
    let f: Vec<&str> = line.split(',').collect();
    let num = |i: usize| f.get(i).and_then(|s| s.split(':').next()).and_then(|s| s.trim().parse::<f64>().ok());
    let (x, t, kind) = (num(0)?, num(2)?, num(3)?);
    let end = if kind as u32 & 128 != 0 { num(5) } else { None };
    let near = |t: f64| t.abs() < 86_400_000.0;
    (near(t) && end.map_or(true, near)).then_some((x, t as i64, end.map(|e| e as i64)))
}

pub fn parse_map(text: &str) -> Map {
    let mut map = Map::default();
    let mut section = "";
    let mut objects = Vec::new();
    let mut timing = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line;
            continue;
        }
        match section {
            "[General]" | "[Metadata]" | "[Difficulty]" => {
                if let Some((k, v)) = line.split_once(':') {
                    map.info.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
            "[Events]" if map.background.is_empty() && line.starts_with("0,0,") => {
                let name = line.split('"').nth(1).or_else(|| line.split(',').nth(2));
                map.background = name.unwrap_or("").to_string();
            }
            "[TimingPoints]" => {
                let f: Vec<&str> = line.split(',').map(str::trim).collect();
                let num = |i: usize| f.get(i).and_then(|s| s.parse::<f64>().ok());
                if let (Some(t), Some(beat)) = (num(0), num(1)) {
                    timing.push((t, beat, f.get(6).map_or(true, |v| v.starts_with('1'))));
                }
            }
            "[HitObjects]" => {
                objects.extend(parse_note(line));
            }
            _ => {}
        }
    }
    let last = objects.iter().map(|o| o.2.map_or(o.1, |e| e.max(o.1))).max().unwrap_or(0);
    map.scroll = Scroll::new(timing, last as f64);
    let keys = (map.num("CircleSize", 4.0) as usize).clamp(1, 18);
    map.cols = vec![Vec::new(); keys];
    for (x, t, end) in objects {
        let c = ((x * keys as f64 / 512.0) as i64).clamp(0, keys as i64 - 1);
        map.cols[c as usize].push((t, end));
    }
    for col in &mut map.cols {
        col.sort_by_key(|n| n.0);
    }
    map
}

pub fn read_map(path: &Path) -> Result<Map> {
    let bytes = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    Ok(parse_map(&String::from_utf8_lossy(&bytes)))
}

/// The map's main BPM, without speed mods.
pub fn main_bpm(path: &Path) -> Result<f64> {
    Ok(rosu_pp::Beatmap::from_path(path).with_context(|| format!("failed to read {}", path.display()))?.bpm())
}

/// The scroll speed the player had set in osu! (1 to 40); None: a replay that doesn't say.
pub fn note_speed(replay: &[u8], osu: &Path) -> Result<Option<f64>> {
    Ok(match crate::replay_input::scroll_speed(replay) {
        Some(v) => Some(v * main_bpm(osu)? / 100.0),
        None => None,
    })
}

/// Every number after one event. Several can share a time; the last one of a time is the state at that time.
#[derive(Debug, Clone, Copy)]
pub struct Moment {
    pub t: i64,
    pub score: f64,
    pub accuracy: f64,
    pub combo: i64,
    pub max_combo: i64,
    /// MAX, 300, 200, 100, 50, miss.
    pub counts: [i64; 6],
    /// 0..100
    pub hp: f64,
    pub pp: f64,
    pub ur: f64,
}

impl Moment {
    pub const START: Moment = Moment {
        t: 0,
        score: 0.0,
        accuracy: 100.0,
        combo: 0,
        max_combo: 0,
        counts: [0; 6],
        hp: 100.0,
        pp: 0.0,
        ur: 0.0,
    };
}

pub fn accuracy(c: &[i64; 6], mods: i32) -> f64 {
    let n: i64 = c.iter().sum();
    if n == 0 {
        return 100.0;
    }
    let max = if mods & MOD_V2 != 0 { 305 } else { 300 };
    100.0 * (max * c[0] + 300 * c[1] + 200 * c[2] + 100 * c[3] + 50 * c[4]) as f64 / (max * n) as f64
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Judge(u8),
    /// ScoreV2: a long note's start, judged on its own.
    Head(u8),
    /// A held long note's combo tick.
    Tick,
    /// A long note let go too early, or its start missed.
    Break,
    /// Hit error (ms, negative = early) that counts for UR.
    Error(i64),
}

#[derive(Debug, Clone, Copy)]
struct Event {
    t: i64,
    note: i64,
    col: usize,
    kind: Kind,
}

/// One column: `presses` are its (time, key down) changes, `first_mask` the keys in the first frame of each time.
fn judge_column(
    c: usize,
    notes: &[Note],
    presses: &[(i64, bool)],
    first_mask: &HashMap<i64, u32>,
    w: &[f64; 6],
    v2: bool,
    events: &mut Vec<Event>,
) {
    let [hit50, hit_miss, head_late] = [w[4] as i64, w[5] as i64, w[3] as i64];
    // ScoreV2 judges the end like a note, in wider windows
    let end_w = if v2 { w.map(|x| (x * 1.5).floor()) } else { *w };
    let [end_50, end_late] = [end_w[4] as i64, end_w[3] as i64];
    let mut i = 0;
    let mut lock = i64::MIN; // ScoreV1 ignores presses before the last judged note's own time
    let mut head: Option<i64> = None; // the press error that counts for the long note
    let mut held_from = 0;
    let (mut head_missed, mut held, mut broken) = (false, false, false);
    let long_result = |head: i64, tail: i64, head_missed: bool, broken: bool| {
        if v2 {
            judge_of(tail as f64, &end_w).max(if head_missed || broken { 4 } else { 0 })
        } else if head_missed {
            4
        } else {
            judge_long(head as f64, tail as f64, w).max(if broken { REHELD_CAP } else { 0 })
        }
    };
    let ticks = |events: &mut Vec<Event>, from: i64, to: i64, note: i64| {
        // a tick at the very ms the hold ends only counts if a frame of that ms still has the key down
        let down_at_end = first_mask.get(&to).is_none_or(|m| m >> c & 1 != 0);
        let mut t = if v2 { i64::MAX } else { from + TICK_MS };
        while t < to || (t == to && down_at_end) {
            events.push(Event { t, note, col: c, kind: Kind::Tick });
            t += TICK_MS;
        }
    };
    let end_of_input = (i64::MAX / 4, None);
    for (t, down) in presses.iter().map(|&(t, d)| (t, Some(d))).chain([end_of_input]) {
        // notes whose time ran out
        while i < notes.len() {
            let (n, end) = notes[i];
            let (at, result) = match end {
                None if t - n >= head_late => (n + head_late, 5),
                None => break,
                Some(end) => {
                    if !head_missed && head.is_none() && t - n >= head_late {
                        head_missed = true;
                        events.push(Event { t: n + head_late, note: n, col: c, kind: if v2 { Kind::Head(5) } else { Kind::Break } });
                    }
                    let limit = if held {
                        end + end_late
                    } else if broken {
                        end
                    } else {
                        end.max(n + hit50)
                    };
                    if t < limit {
                        break;
                    }
                    let mut result = 5;
                    if held {
                        ticks(events, held_from, end, n);
                        result = if v2 { 5 } else { long_result(head.unwrap_or(0), end_late, head_missed, broken) };
                    }
                    (limit, result)
                }
            };
            events.push(Event { t: at, note: n, col: c, kind: Kind::Judge(result) });
            i += 1;
            lock = if v2 { lock } else { n };
            (head, head_missed, held, broken) = (None, false, false, false);
        }
        let Some(&(n, end)) = notes.get(i) else { break };
        let down = down == Some(true);
        let err = t - n;
        let mut result = None;
        match end {
            None => {
                if down && t >= lock && err >= -hit_miss {
                    events.push(Event { t, note: n, col: c, kind: Kind::Error(err) });
                    result = Some(judge_of(err as f64, w));
                }
            }
            Some(_) if down => {
                if t < lock {
                    continue;
                }
                if head.is_none() && !head_missed {
                    if err < -hit_miss {
                        continue;
                    }
                    if err < -hit50 && v2 {
                        events.push(Event { t, note: n, col: c, kind: Kind::Head(5) });
                        head_missed = true;
                    } else if err < -hit50 {
                        result = Some(5);
                    } else {
                        (head, held, held_from) = (Some(err), true, t);
                        events.push(Event { t, note: n, col: c, kind: Kind::Error(err) });
                        if v2 {
                            events.push(Event { t, note: n, col: c, kind: Kind::Head(judge_of(err as f64, w)) });
                        }
                    }
                } else {
                    // pressed again: this press now counts as the head
                    (held, broken, held_from) = (true, true, t);
                    if !head_missed {
                        head = Some(err);
                    }
                }
            }
            Some(end) if held => {
                let tail = t - end;
                ticks(events, held_from, t.min(end), n);
                if tail < -hit50 {
                    events.push(Event { t, note: n, col: c, kind: Kind::Break });
                }
                if tail < -end_50 {
                    (held, broken) = (false, true);
                } else if tail < -hit50 {
                    result = Some(4);
                } else {
                    events.push(Event { t, note: n, col: c, kind: Kind::Error(tail) });
                    result = Some(long_result(head.unwrap_or(0), tail, head_missed, broken));
                }
            }
            Some(_) => {}
        }
        if let Some(result) = result {
            events.push(Event { t, note: n, col: c, kind: Kind::Judge(result) });
            i += 1;
            lock = if v2 { lock } else { n };
            (head, head_missed, held, broken) = (None, false, false, false);
        }
    }
}

/// ScoreV1 points of each result.
const HIT: [f64; 6] = [320.0, 300.0, 200.0, 100.0, 50.0, 0.0];

/// What a hit adds to ScoreV2's combo part. `combo`: with this hit in it.
fn combo_part(result: usize, combo: i64) -> f64 {
    let value = if result == 0 { 300.0 } else { HIT[result] };
    value * (combo as f64).max(1.0).log(4.0).clamp(0.5, 400f64.log(4.0))
}

/// ScoreV1 (osu! wiki): the bonus moves first, then the note scores with it. `base` = 500,000 / notes,
/// `refill` = the combo has reached a multiple of `BONUS_RESET_COMBO` since the last note.
fn score_step(base: f64, bonus: &mut f64, refill: bool, result: usize) -> f64 {
    const BONUS: [f64; 6] = [32.0, 32.0, 16.0, 8.0, 4.0, 0.0];
    const CHANGE: [f64; 6] = [2.0, 1.0, -8.0, -24.0, -44.0, -100.0];
    *bonus = if refill { 100.0 } else { (*bonus + CHANGE[result]).clamp(0.0, 100.0) };
    base * HIT[result] / 320.0 + base * BONUS[result] * bonus.sqrt() / 320.0
}

/// HP (0..1) each judgement gives. osu! scales the three good ones per map so the map stays passable
/// (`LegacyDrainingHealthProcessor`): it retries a passive drain until a perfect play would survive it.
fn hp_gains(map: &Map) -> [f64; 6] {
    let d = map.hp();
    let range = |a: f64, b: f64, c: f64| {
        if d > 5.0 {
            b + (c - b) * (d - 5.0) / 5.0
        } else if d < 5.0 {
            b - (b - a) * (5.0 - d) / 5.0
        } else {
            b
        }
    };
    let (lowest, lowest_end, recovery) = (range(0.975, 0.8, 0.3), range(0.99, 0.9, 0.4), range(0.04, 0.02, 0.0));
    let mut ends: Vec<i64> = map.cols.iter().flatten().map(|&(n, end)| end.unwrap_or(n)).collect();
    ends.sort_unstable();
    let first = map.cols.iter().flatten().map(|n| n.0).min().unwrap_or(0);
    let gain = 0.0055 - d * 0.0005;
    let (mut m, mut drain) = (1.0, 0.00025);
    for _ in 0..3000 {
        let (mut hp, mut uncapped, mut last, mut passed) = (1.0_f64, 1.0_f64, first, true);
        for &t in &ends {
            hp -= drain * (t - last) as f64;
            uncapped -= drain * (t - last) as f64;
            last = t;
            hp = hp.max(0.0);
            if hp <= lowest {
                passed = false;
                drain *= 0.96;
                break;
            }
            hp = (hp + gain * m).min(1.0);
            uncapped += gain * m;
        }
        if !passed {
            continue;
        }
        if hp < lowest_end {
            drain *= 0.94;
        } else if (uncapped - 1.0) / (ends.len() as f64) < recovery {
            drain *= 0.96;
        } else {
            break;
        }
        m *= 1.01;
    }
    [
        gain * m,
        (0.005 - d * 0.0005) * m,
        (0.004 - d * 0.0004) * m,
        0.0,
        -(d + 1.0) * 0.0016,
        -(d + 1.0) * 0.0075,
    ]
}

/// The map column that each key plays.
pub fn key_order(map: &Map, frames: &[(i64, u32)], mods: i32) -> Vec<usize> {
    let keys = map.cols.len();
    if mods & MOD_RANDOM == 0 {
        return (0..keys).map(|c| if mods & MOD_MIRROR != 0 { keys - 1 - c } else { c }).collect();
    }
    // Random swaps whole columns. The key presses tell how: the order in which they hit the notes best (Mirror included).
    let (w, first_mask) = (hit_windows(map, mods), first_masks(frames));
    let lost: Vec<Vec<i64>> = (0..keys)
        .map(|c| {
            let presses = presses(frames, c);
            let lost_on = |notes: &Vec<Note>| {
                let mut events = Vec::new();
                judge_column(c, notes, &presses, &first_mask, &w, mods & MOD_V2 != 0, &mut events);
                let of = |e: &Event| if let Kind::Judge(j) | Kind::Head(j) = e.kind { HIT[0] - HIT[j as usize] } else { 0.0 };
                events.iter().map(of).sum::<f64>() as i64
            };
            map.cols.iter().map(lost_on).collect()
        })
        .collect();
    // the best way to give the first keys each set of columns: (points lost, the last key's column)
    let mut best = vec![(i64::MAX, 0); 1 << keys];
    best[0].0 = 0;
    for set in 1..best.len() {
        let key = set.count_ones() as usize - 1;
        best[set] = (0..keys).filter(|m| set >> m & 1 != 0).map(|m| (best[set & !(1 << m)].0 + lost[key][m], m)).min().unwrap();
    }
    let mut set = best.len() - 1;
    let mut order = vec![0; keys];
    for key in (0..keys).rev() {
        order[key] = best[set].1;
        set &= !(1 << order[key]);
    }
    order
}

/// The keys in the first frame of each time.
fn first_masks(frames: &[(i64, u32)]) -> HashMap<i64, u32> {
    let mut first = HashMap::new();
    for &(t, mask) in frames {
        first.entry(t).or_insert(mask);
    }
    first
}

/// One key's (time, down) changes.
fn presses(frames: &[(i64, u32)], c: usize) -> Vec<(i64, bool)> {
    let mut prev = 0;
    let mut out = Vec::new();
    for &(t, mask) in frames {
        if (mask ^ prev) >> c & 1 != 0 {
            out.push((t, mask >> c & 1 != 0));
        }
        prev = mask;
    }
    out
}

/// The hit windows of a play in map ms, MAX to miss.
pub fn hit_windows(map: &Map, mods: i32) -> [f64; 6] {
    let mut w = windows(map.od());
    let miss = w[5];
    if mods & MOD_V2 != 0 {
        w[0] = max_window_v2(map.od());
    }
    if mods & MOD_HR != 0 {
        w = w.map(|v| v / 1.4);
    }
    if mods & MOD_EZ != 0 {
        w = w.map(|v| v * 1.4);
    }
    // measured on real ScoreV2 replays: Hard Rock leaves the miss window as it is
    if mods & MOD_V2 != 0 && mods & MOD_HR != 0 {
        w[5] = miss;
    }
    // the small extra: 24.9 - 1.1 x 9 is 15, not 14.999...
    w.map(|v| (v * rate(mods) + 1e-9).floor())
}

/// Everything that happens in a replay, in the order it counts.
fn events(map: &Map, frames: &[(i64, u32)], mods: i32) -> Vec<Event> {
    let (w, first_mask) = (hit_windows(map, mods), first_masks(frames));
    let mut events = Vec::new();
    for (c, m) in key_order(map, frames, mods).into_iter().enumerate() {
        judge_column(c, &map.cols[m], &presses(frames, c), &first_mask, &w, mods & MOD_V2 != 0, &mut events);
    }
    // events at the same ms count in (note time, column) order
    events.sort_by_key(|e| (e.t, e.note, e.col));
    events
}

/// Every hit error that counts for UR: when, and how far off (map ms, negative = early).
pub fn hit_errors(map: &Map, frames: &[(i64, u32)], mods: i32) -> Vec<(i64, i64)> {
    let errors = events(map, frames, mods).into_iter().filter_map(|e| match e.kind {
        Kind::Error(err) => Some((e.t, err)),
        _ => None,
    });
    errors.collect()
}

/// What the player did with one note, for drawing it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Played {
    pub note: Note,
    /// When its key went down for it.
    pub pressed: Option<i64>,
    /// When a long note was dropped or its start missed.
    pub broken: Option<i64>,
    /// When it was judged, and as what (0 = MAX .. 5 = miss).
    pub judged: Option<(i64, u8)>,
}

/// Every note by key column, in time order.
pub fn played(map: &Map, frames: &[(i64, u32)], mods: i32) -> Vec<Vec<Played>> {
    let mut out: Vec<Vec<Played>> = key_order(map, frames, mods)
        .into_iter()
        .map(|m| map.cols[m].iter().map(|&note| Played { note, pressed: None, broken: None, judged: None }).collect())
        .collect();
    for e in events(map, frames, mods) {
        // the first unjudged one: a map can have two notes at the same time in one column
        let Some(p) = out[e.col].iter_mut().find(|p| p.note.0 == e.note && p.judged.is_none()) else { continue };
        match e.kind {
            Kind::Judge(j) => p.judged = Some((e.t, j)),
            Kind::Break | Kind::Head(5) => p.broken = p.broken.or(Some(e.t)),
            // a missed start is never a press: its error is the end's
            Kind::Error(_) if p.broken.is_none() => p.pressed = p.pressed.or(Some(e.t)),
            Kind::Error(_) | Kind::Tick | Kind::Head(_) => {}
        }
    }
    out
}

/// Judges a whole replay. `frames` = (time, key bitmask) from `decode_frames`, `mods` = the replay's mod bits.
/// PP is left 0 without `pp_map`.
pub fn judge(map: &Map, frames: &[(i64, u32)], mods: i32, pp_map: Option<&rosu_pp::Beatmap>) -> Vec<Moment> {
    let rate = rate(mods);
    let events = events(map, frames, mods);
    let half = if mods & (MOD_NF | MOD_EZ | MOD_HT) != 0 { 0.5 } else { 1.0 };
    let hits = map.hits(mods).max(1);
    let base = 1_000_000.0 * half * 0.5 / hits as f64;
    let v2 = mods & MOD_V2 != 0;
    let v2_full = if mods & (MOD_EZ | MOD_HT) != 0 { 0.5 } else { 1.0 };
    let full_combo: f64 = (1..=hits as i64).map(|c| combo_part(0, c)).sum();
    let gains = hp_gains(map);
    let mut gradual = pp_map.map(|b| rosu_pp::Difficulty::new().mods(mods as u32).lazer(false).gradual_performance(b));

    let mut m = Moment::START;
    let (mut bonus, mut refill, mut hp) = (100.0, false, 1.0_f64);
    let (mut errors, mut sum, mut squares) = (0.0, 0.0, 0.0);
    let mut combo_points = 0.0;
    let mut out = Vec::with_capacity(events.len());
    for e in events {
        m.t = e.t;
        let combo_before = m.combo;
        match e.kind {
            Kind::Judge(j) | Kind::Head(j) => {
                let j = j as usize;
                m.counts[j] += 1;
                m.combo = if j == 5 { 0 } else { m.combo + 1 };
                m.accuracy = accuracy(&m.counts, mods);
                if v2 {
                    combo_points += combo_part(j, m.combo);
                    let (acc, done) = (m.accuracy / 100.0, m.counts.iter().sum::<i64>() as f64 / hits as f64);
                    m.score = v2_full * (200_000.0 * combo_points / full_combo + 800_000.0 * acc.powf(2.0 + 2.0 * acc) * done);
                } else {
                    m.score += score_step(base, &mut bonus, refill, j);
                }
                refill = false;
                hp = (hp + gains[j]).clamp(0.0, 1.0);
                m.hp = hp * 100.0;
            }
            Kind::Tick => m.combo += 1,
            Kind::Break => m.combo = 0,
            Kind::Error(err) => {
                errors += 1.0;
                sum += err as f64;
                squares += (err * err) as f64;
                let mean = sum / errors;
                m.ur = 10.0 * (squares / errors - mean * mean).max(0.0).sqrt() / rate;
            }
        }
        refill |= m.combo != combo_before && m.combo > 0 && m.combo % BONUS_RESET_COMBO == 0;
        m.max_combo = m.max_combo.max(m.combo);
        if let (Kind::Judge(_), Some(g)) = (e.kind, gradual.as_mut()) {
            let [n_geki, n300, n_katu, n100, n50, misses] = m.counts.map(|v| v as u32);
            let mut state = ScoreState::new();
            (state.n_geki, state.n300, state.n_katu, state.n100, state.n50, state.misses) =
                (n_geki, n300, n_katu, n100, n50, misses);
            state.max_combo = m.max_combo as u32;
            if let Some(a) = g.next(state) {
                m.pp = a.pp();
            }
        }
        out.push(m);
    }
    out
}

/// A replay judged on its map.
pub struct Judged {
    pub map: Map,
    pub moments: Vec<Moment>,
}

/// `map_path`: from `map_of`; `with_pp`: also the running PP.
pub fn judge_replay(h: &ReplayHeader, map_path: &Path, with_pp: bool) -> Result<Judged> {
    let map = read_map(map_path)?;
    let pp_map = match with_pp {
        true => Some(rosu_pp::Beatmap::from_path(map_path).with_context(|| format!("failed to read {}", map_path.display()))?),
        false => None,
    };
    let frames = crate::replay_input::decode_frames(&h.data)?;
    let moments = judge(&map, &frames, h.mods, pp_map.as_ref());
    Ok(Judged { map, moments })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scorev2_judges_a_long_notes_start_and_end() {
        let ln = [(1000, Some(2000))];
        let v2 = |presses| counts(&ln, presses, MOD_V2);
        assert_eq!(v2(&[(1000, 2000)]), [2, 0, 0, 0, 0, 0]);
        // OD 8: MAX 16.1 -> 16 for the start, 24 for the end
        assert_eq!(v2(&[(1017, 2024)]), [1, 1, 0, 0, 0, 0]);
        assert_eq!(v2(&[(1000, 1850)]), [1, 0, 0, 0, 1, 0]); // let go before the 50 window: 50 for the end
        assert_eq!(v2(&[(1000, 1500), (1600, 2000)]), [1, 0, 0, 0, 1, 0]); // dropped and held again: at best 50
        assert_eq!(v2(&[(1000, 1500)]), [1, 0, 0, 0, 0, 1]);
        assert_eq!(v2(&[(1000, 2200)]), [1, 0, 0, 0, 0, 1]); // held on too long
        assert_eq!(v2(&[(1500, 2000)]), [0, 0, 0, 0, 1, 1]); // start missed
        assert_eq!(v2(&[]), [0, 0, 0, 0, 0, 2]);
        let all = play(&ln, &[(1000, 2000)], MOD_V2);
        assert_eq!((all.last().unwrap().max_combo, all.last().unwrap().score.round()), (2, 1_000_000.0)); // no ticks
    }

    #[test]
    fn scorev2_windows_and_accuracy() {
        let at = |od: f64, mods: i32| {
            let mut m = map(&[&[]]);
            m.info.insert("OverallDifficulty".into(), od.to_string());
            hit_windows(&m, mods)
        };
        assert_eq!([at(5.0, MOD_V2)[0], at(9.0, MOD_V2)[0], at(9.0, 0)[0]], [19.0, 15.0, 16.0]);
        assert_eq!((at(8.0, MOD_V2 | MOD_HR)[4], at(8.0, MOD_V2 | MOD_HR)[5]), (90.0, 164.0));
        assert_eq!(accuracy(&[1, 1, 0, 0, 0, 0], 0), 100.0);
        assert!((accuracy(&[1, 1, 0, 0, 0, 0], MOD_V2) - 100.0 * 605.0 / 610.0).abs() < 1e-9);
    }

    #[test]
    fn scorev2_counts_a_press_before_the_last_notes_time() {
        let two = [(1000, None), (1100, None)];
        let presses = [(900, 910), (990, 995), (1100, 1120)];
        assert_eq!(counts(&two, &presses, 0), [1, 0, 0, 1, 0, 0]);
        assert_eq!(counts(&two, &presses, MOD_V2), [0, 0, 0, 1, 1, 0]);
    }

    #[test]
    fn random_columns_are_found_from_the_keys() {
        // three columns, every one with a rhythm of its own
        let cols: Vec<Vec<Note>> = [170, 230, 310].iter().map(|step| (1..20).map(|i| (1000 + i * step, None)).collect()).collect();
        let m = map(&[&cols[0], &cols[1], &cols[2]]);
        // key 0 plays column 2, key 1 column 0, key 2 column 1
        let order = [2, 0, 1];
        let taps: Vec<Vec<(i64, i64)>> = order.iter().map(|&c| cols[c].iter().map(|n| (n.0 + 9, n.0 + 40)).collect()).collect();
        let frames = keys(&[&taps[0], &taps[1], &taps[2]]);
        assert_eq!(key_order(&m, &frames, MOD_RANDOM), order);
        assert_eq!(judge(&m, &frames, MOD_RANDOM, None).last().unwrap().counts, [57, 0, 0, 0, 0, 0]);
        assert_eq!(played(&m, &frames, MOD_RANDOM)[0][0].note, cols[2][0]);
        assert_eq!((key_order(&m, &frames, 0), key_order(&m, &frames, MOD_MIRROR)), (vec![0, 1, 2], vec![2, 1, 0]));
    }

    const OD: f64 = 8.0; // windows 16, 40, 73, 103, 127, 164

    fn map(cols: &[&[Note]]) -> Map {
        let mut m = Map { cols: cols.iter().map(|c| c.to_vec()).collect(), ..Map::default() };
        m.info.insert("OverallDifficulty".into(), OD.to_string());
        m.info.insert("HPDrainRate".into(), "8".into());
        m
    }

    /// Frames from per-column (press, release) pairs.
    fn keys(cols: &[&[(i64, i64)]]) -> Vec<(i64, u32)> {
        let mut changes: Vec<(i64, usize, bool)> = cols
            .iter()
            .enumerate()
            .flat_map(|(c, p)| p.iter().flat_map(move |&(a, b)| [(a, c, true), (b, c, false)]))
            .collect();
        changes.sort_by_key(|x| x.0);
        let mut mask = 0;
        changes
            .into_iter()
            .map(|(t, c, down)| {
                mask = if down { mask | 1 << c } else { mask & !(1 << c) };
                (t, mask)
            })
            .collect()
    }

    fn play(notes: &[Note], presses: &[(i64, i64)], mods: i32) -> Vec<Moment> {
        judge(&map(&[notes]), &keys(&[presses]), mods, None)
    }

    fn counts(notes: &[Note], presses: &[(i64, i64)], mods: i32) -> [i64; 6] {
        play(notes, presses, mods).last().map_or([0; 6], |m| m.counts)
    }

    fn only(j: usize) -> [i64; 6] {
        std::array::from_fn(|i| (i == j) as i64)
    }

    #[test]
    fn window_edges_round_down_after_rate() {
        let one = [(1000, None)];
        assert_eq!(counts(&one, &[(1016, 1050)], 0), only(0));
        assert_eq!(counts(&one, &[(1017, 1050)], 0), only(1));
        // DT: 73 x 1.5 = 109.5 -> 109
        assert_eq!(counts(&one, &[(1109, 1150)], MOD_DT), only(2));
        assert_eq!(counts(&one, &[(1110, 1150)], MOD_DT), only(3));
    }

    #[test]
    fn a_note_is_missed_at_the_100_window() {
        let one = [(1000, None)];
        assert_eq!(counts(&one, &[(1102, 1150)], 0), only(3));
        let late = play(&one, &[(1103, 1150)], 0);
        assert_eq!((late.len(), late[0].t, late[0].counts), (1, 1103, only(5)));
    }

    #[test]
    fn early_press_is_a_miss_only_inside_the_miss_window() {
        let one = [(1000, None)];
        assert_eq!(counts(&one, &[(836, 850)], 0), only(5));
        assert_eq!(counts(&one, &[(835, 850), (1000, 1050)], 0), only(0));
    }

    #[test]
    fn column_is_locked_until_the_judged_notes_time() {
        let two = [(1000, None), (1050, None)];
        // the press at 990 is ignored, the one at 1000 takes the second note (50 ms early)
        let got = counts(&two, &[(950, 960), (990, 995), (1000, 1020)], 0);
        assert_eq!(got, [0, 0, 2, 0, 0, 0]);
    }

    #[test]
    fn long_note_results_need_head_and_total_to_fit() {
        let ln = [(1000, Some(2000))];
        assert_eq!(counts(&ln, &[(1019, 2019)], 0), only(0)); // 19 <= 19.2, 38 <= 38.4
        assert_eq!(counts(&ln, &[(1019, 2020)], 0), only(1)); // 39 > 38.4
        assert_eq!(counts(&ln, &[(1020, 2000)], 0), only(1)); // head alone too far for MAX
        assert_eq!(counts(&ln, &[(1100, 2100)], 0), only(3)); // 100 and 200 <= 206
        assert_eq!(counts(&ln, &[(1120, 2000)], 0), only(4));
    }

    #[test]
    fn released_and_pressed_again_is_at_best_200() {
        let ln = [(1000, Some(2000))];
        assert_eq!(counts(&ln, &[(1000, 1500), (1510, 2000)], 0), only(4)); // new head 510 ms late
        assert_eq!(counts(&ln, &[(930, 940), (1000, 2000)], 0), only(2));
    }

    #[test]
    fn head_missed_but_held_is_50() {
        assert_eq!(counts(&[(1000, Some(2000))], &[(1500, 2000)], 0), only(4));
    }

    #[test]
    fn held_past_the_end_is_judged_at_the_100_window() {
        let out = play(&[(1000, Some(2000))], &[(1000, 3000)], 0);
        let last = out.last().unwrap();
        assert_eq!((last.t, last.counts), (2103, only(2))); // head 0 + the window as tail: 103 <= 146
    }

    #[test]
    fn never_held_is_missed_at_the_end() {
        let out = play(&[(1000, Some(2000))], &[(3000, 3050)], 0);
        assert_eq!((out.last().unwrap().t, out.last().unwrap().counts), (2000, only(5)));
    }

    #[test]
    fn a_short_long_note_can_be_hit_until_its_50_window_closes() {
        let short = [(1000, Some(1020))];
        assert_eq!(counts(&short, &[(1120, 1130)], 0), only(4));
        let missed = *play(&short, &[(1127, 1140)], 0).last().unwrap();
        assert_eq!((missed.t, missed.counts), (1127, only(5)));
    }

    #[test]
    fn a_missed_long_note_start_breaks_the_combo() {
        let notes = [(500, None), (1000, Some(2000))];
        let out = play(&notes, &[(500, 520), (1500, 2000)], 0);
        assert!(out.iter().any(|m| (m.t, m.combo) == (1103, 0)));
        assert_eq!(out.last().unwrap().counts, [1, 0, 0, 0, 1, 0]);
    }

    #[test]
    fn a_tick_on_the_release_ms_needs_a_frame_with_the_key_still_down() {
        let m = map(&[&[(1000, Some(1110))]]);
        let combo = |frames: &[(i64, u32)]| judge(&m, frames, 0, None).last().unwrap().combo;
        assert_eq!(combo(&[(1000, 1), (1100, 0)]), 1);
        assert_eq!(combo(&[(1000, 1), (1100, 1), (1100, 0)]), 2);
        // let go after the end: the note's end is at the tick
        assert_eq!(combo(&[(1010, 1), (1130, 0)]), 2);
    }

    #[test]
    fn combo_ticks_while_held_and_resets_on_a_miss() {
        let notes = [(1000, Some(1350)), (2000, None)];
        let out = play(&notes, &[(1000, 1350)], 0);
        // ticks at 1100, 1200, 1300, then the note itself
        let held = out.iter().filter(|m| m.t <= 1350).last().unwrap();
        assert_eq!((held.combo, held.max_combo), (4, 4));
        let end = out.last().unwrap();
        assert_eq!((end.combo, end.max_combo), (0, 4));
    }

    #[test]
    fn score_bonus_recovers_slowly_after_a_miss() {
        let notes = [(1000, None), (2000, None)];
        let out = play(&notes, &[(2000, 2050)], 0);
        // 2 notes: base 250,000; after the miss the bonus is 0, a MAX brings it to 2
        let want = 250_000.0 + 250_000.0 * 32.0 * 2.0_f64.sqrt() / 320.0;
        assert!((out.last().unwrap().score - want).abs() < 1e-6);
    }

    #[test]
    fn score_bonus_is_full_again_after_combo_384() {
        // a miss, 381 hits that leave the bonus low, then three 200s; the combo reaches 384 on the last of them
        let notes: Vec<Note> = (0..386).map(|i| (1000 + i * 500, None)).collect();
        let presses: Vec<(i64, i64)> = (1..386)
            .map(|i| {
                let t = 1000 + i * 500 + if (379..385).contains(&i) { 60 } else { 0 };
                (t, t + 20)
            })
            .collect();
        let out = play(&notes, &presses, 0);
        let gain = |combo: i64| {
            let i = out.iter().position(|m| m.combo == combo).unwrap();
            out[i].score - out[i - 1].score
        };
        let base = 500_000.0 / 386.0;
        let max_hit = |bonus: f64| base + base * 32.0 * bonus.sqrt() / 320.0;
        let good = |bonus: f64| base * 200.0 / 320.0 + base * 16.0 * bonus.sqrt() / 320.0;
        // the bonus is 100 after the MAXes, then each of the six 200s (combo 379..384) takes 8 off
        assert!((gain(384) - good(52.0)).abs() < 1e-6); // the 384th note itself scores with the low bonus
        assert!((gain(385) - max_hit(100.0)).abs() < 1e-6); // the next one with the full bonus
    }

    #[test]
    fn a_miss_right_after_combo_384_keeps_the_bonus() {
        let notes: Vec<Note> = (0..386).map(|i| (1000 + i * 500, None)).collect();
        let presses: Vec<(i64, i64)> = (0..386).filter(|&i| i != 384).map(|i| (1000 + i * 500, 1020 + i * 500)).collect();
        let out = play(&notes, &presses, 0);
        let (miss, last) = (out.iter().find(|m| m.counts[5] == 1).unwrap(), out.last().unwrap());
        let gain = last.score - miss.score;
        assert_eq!((miss.combo, last.combo), (0, 1));
        assert!((gain - 1_000_000.0 / 386.0).abs() < 1e-6); // the note after the miss: a MAX with a full bonus
    }

    #[test]
    fn hp_drops_on_a_miss() {
        let notes = [(1000, None), (2000, None)];
        let out = play(&notes, &[(2000, 2050)], 0);
        assert!((out[0].hp - (100.0 - 9.0 * 0.75)).abs() < 1e-9); // (D + 1) x 0.0075 with D = 8
    }

    #[test]
    fn hit_errors_give_ur() {
        let two = [(1000, None), (2000, None)];
        let last = *play(&two, &[(980, 990), (2020, 2030)], 0).last().unwrap();
        assert_eq!(last.ur, 200.0);
    }

    #[test]
    fn played_notes_know_when_they_were_pressed_dropped_and_judged() {
        let m = map(&[&[(1000, None), (2000, Some(3000))], &[]]);
        let got = played(&m, &[(1010, 1), (1050, 0), (2005, 1), (2400, 0)], 0);
        assert_eq!((got[0][0].pressed, got[0][0].judged), (Some(1010), Some((1010, 0))));
        assert_eq!((got[0][1].pressed, got[0][1].broken, got[0][1].judged), (Some(2005), Some(2400), Some((3000, 5))));
        assert_eq!(played(&m, &[], MOD_MIRROR)[1].len(), 2);
        // start missed, end hit: never pressed
        let late = &played(&map(&[&[(1000, Some(2000))]]), &[(1500, 1), (2000, 0)], MOD_V2)[0][0];
        assert_eq!((late.pressed, late.broken), (None, Some(1103)));
    }

    #[test]
    fn notes_days_away_are_left_out() {
        let m = parse_map("[Difficulty]\nCircleSize:4\n[HitObjects]\n64,192,1000,1,0\n64,192,9e18,1,0\n64,192,2000,128,0,9e18:0\n64,192,3000,128,0,4000:0");
        assert_eq!(m.cols[0], [(1000, None), (3000, Some(4000))]);
    }

    #[test]
    fn mirror_reverses_the_columns() {
        let m = map(&[&[(1000, None)], &[]]);
        let out = judge(&m, &keys(&[&[], &[(1000, 1010)]]), MOD_MIRROR, None);
        assert_eq!(out.last().unwrap().counts, only(0));
    }

    #[test]
    fn map_text_is_read_like_osu_does() {
        let m = parse_map(
            "osu file format v14\n[General]\nAudioFilename: a.mp3\n[Difficulty]\nCircleSize:4\nOverallDifficulty:8\n\
             [Events]\n//Background\n0,0,\"bg, one.jpg\",0,0\n[HitObjects]\n448,192,900,128,0,800:0:0:0:0:\n64,192,1000.7,1,0,0:0:0:0:\n",
        );
        assert_eq!(m.background, "bg, one.jpg");
        assert_eq!(m.cols, vec![vec![(1000, None)], vec![], vec![], vec![(900, Some(800))]]);
        assert_eq!((m.hits(0), m.hits(MOD_V2), m.od()), (2, 3, 8.0));
    }

    #[test]
    fn green_lines_and_bpm_changes_scroll_like_in_osu() {
        // 500 ms a beat is the main speed; half speed; double BPM (ends the green line); both lines at one time;
        // double BPM evened out by a green line
        let m = parse_map(
            "[TimingPoints]\n0,500,4,2,0,50,1,0\n1000,-200,4,2,0,50,0,0\n2000,250,4,2,0,50,1,0\n\
             2500,-50,4,2,0,50,0,0\n2500,500,4,2,0,50,1,0\n3000,250,4,2,0,50,1,0\n3000,-200,4,2,0,50,0,0\n\
             [HitObjects]\n64,192,4000,1,0\n",
        );
        let at = [500.0, 1000.0, 2000.0, 2500.0, 3000.0, 4000.0].map(|t| m.scroll.at(t));
        assert_eq!(at, [500.0, 1000.0, 1500.0, 2500.0, 3500.0, 4500.0]);
        // one speed: the time itself, to the last bit
        let plain = parse_map("[TimingPoints]\n123.456,333.333,4,2,0,50,1,0\n2000,-100,4,2,0,50,0,0\n[HitObjects]\n64,192,9000,1,0\n");
        assert_eq!(plain.scroll.at(4321.987), 4321.987);
    }
}
