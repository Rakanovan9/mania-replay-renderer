//! The hitsounds: what the player heard in osu!mania stable. A key press plays the sound of the next note in its column
//! (also a press that hits nothing), and the map's storyboard "Sample" events play on their own (keysounded maps).

use anyhow::{Context, Result};
use crate::replay_input::{decode_frames, ReplayHeader};
use crate::replay_sim::{key_order, parse_map, played, rate, Moment};
use crate::skin::skins_folder;
use crate::winpath::{on_disk, stays_inside};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Samples per second of the mix.
pub const HZ: f64 = 48000.0;
/// The loudest the hitsounds may make the video's sound.
const CEILING: f32 = 0.98;
/// stable never plays a note's sound quieter than this (percent).
const MIN_VOLUME: f64 = 8.0;
/// Losing a combo above this plays the skin's "combobreak" (measured; osu!'s wiki says from 20 on).
const MISS_COMBO: i64 = 20;
const SETS: [&str; 3] = ["normal", "soft", "drum"];

/// Stereo sound, `HZ` a second.
pub type Stereo = Vec<[f32; 2]>;

/// What a hit object says about its sound.
#[derive(Default)]
struct NoteSound {
    time: i64,
    bits: u32,
    normal: usize,
    addition: usize,
    index: u32,
    volume: f64,
    file: String,
}

/// A timing point's part in the sound.
struct Point {
    t: f64,
    set: usize,
    index: u32,
    volume: f64,
}

/// The sound part of a .osu (or .osb) file.
#[derive(Default)]
struct MapSounds {
    /// [General] SampleSet: 1 normal, 2 soft, 3 drum.
    set: usize,
    points: Vec<Point>,
    /// By column, in the order `replay_sim::parse_map` gives the notes.
    cols: Vec<Vec<NoteSound>>,
    /// Storyboard samples: map ms, file, volume (percent).
    events: Vec<(f64, String, f64)>,
}

fn parse(text: &str) -> MapSounds {
    let mut map = MapSounds { set: 1, ..Default::default() };
    let keys = parse_map(text).cols.len();
    map.cols = (0..keys).map(|_| Vec::new()).collect();
    let mut section = "";
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line;
            continue;
        }
        let f: Vec<&str> = line.split(',').collect();
        let num = |i: usize| f.get(i).and_then(|s| s.split(':').next()).and_then(|s| s.trim().parse::<f64>().ok());
        match section {
            "[General]" => match line.split_once(':') {
                Some((k, v)) if k.trim() == "SampleSet" => {
                    map.set = SETS.iter().position(|s| v.trim().eq_ignore_ascii_case(s)).map_or(1, |i| i + 1);
                }
                _ => {}
            },
            "[Events]" if f.len() >= 4 && (f[0] == "Sample" || f[0] == "5") => {
                // layer 1 plays only while failing
                if let (Some(t), false) = (num(1), matches!(f[2].trim(), "1" | "Fail")) {
                    map.events.push((t, f[3].trim().trim_matches('"').to_string(), num(4).unwrap_or(100.0)));
                }
            }
            "[TimingPoints]" => {
                if let (Some(t), Some(_)) = (num(0), num(1)) {
                    let set = num(3).unwrap_or(0.0) as usize;
                    map.points.push(Point { t, set, index: num(4).unwrap_or(0.0) as u32, volume: num(5).unwrap_or(100.0) });
                }
            }
            "[HitObjects]" => {
                if let (Some(x), Some(time), Some(kind)) = (num(0), num(2), num(3)) {
                    // normalSet:additionSet:index:volume:filename, for a long note after its end time
                    let skip = usize::from(kind as u32 & 128 != 0);
                    let s: Vec<&str> = f.get(5).map_or(Vec::new(), |s| s.split(':').skip(skip).collect());
                    let n = |i: usize| s.get(i).and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(0.0);
                    let c = ((x * keys as f64 / 512.0) as i64).clamp(0, keys as i64 - 1);
                    map.cols[c as usize].push(NoteSound {
                        time: time as i64,
                        bits: num(4).unwrap_or(0.0) as u32,
                        normal: n(0) as usize,
                        addition: n(1) as usize,
                        index: n(2) as u32,
                        volume: n(3),
                        file: s.get(4).map_or(String::new(), |v| v.trim().trim_matches('"').to_string()),
                    });
                }
            }
            _ => {}
        }
    }
    map.points.sort_by(|a, b| a.t.total_cmp(&b.t));
    for col in &mut map.cols {
        col.sort_by_key(|n| n.time);
    }
    map
}

impl MapSounds {
    /// The bank sounds of a note ("soft-hitclap"), their custom index, and the volume (percent).
    fn bank(&self, note: &NoteSound) -> (Vec<String>, u32, f64) {
        // the timing point in force at the note (osu! gives it 5 ms of leeway)
        let at = self.points.partition_point(|p| p.t <= (note.time + 5) as f64);
        let point = self.points.get(at.saturating_sub(1));
        let set = |own: usize, other: usize| SETS[[own, other, self.set].into_iter().find(|s| (1..=3).contains(s)).unwrap_or(1) - 1];
        let normal = set(note.normal, point.map_or(0, |p| p.set));
        let addition = if (1..=3).contains(&note.addition) { SETS[note.addition - 1] } else { normal };
        let mut names = Vec::new();
        // mania adds no normal sound under the others (other modes' LayeredHitSounds)
        if note.bits & 15 == 0 || note.bits & 1 != 0 {
            names.push(format!("{normal}-hitnormal"));
        }
        for (bit, name) in [(2, "hitwhistle"), (4, "hitfinish"), (8, "hitclap")] {
            if note.bits & bit != 0 {
                names.push(format!("{addition}-{name}"));
            }
        }
        let index = if note.index > 0 { note.index } else { point.map_or(0, |p| p.index) };
        let volume = if note.volume > 0.0 { note.volume } else { point.map_or(100.0, |p| p.volume) };
        (names, index, volume.clamp(MIN_VOLUME, 100.0))
    }
}

/// Where a sound comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Source {
    File(PathBuf),
    /// One of osu!'s own, by name.
    Osu(String),
}

/// `name` in `dir`: the file itself, or the same name with another of osu!'s sound endings.
fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    if !stays_inside(name) {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let sound = [".wav", ".mp3", ".ogg"].iter().any(|e| lower.ends_with(e));
    let exact = on_disk(dir.join(name));
    if sound && exact.is_file() {
        return Some(exact);
    }
    let stem = if sound { &name[..name.len() - 4] } else { name };
    ["wav", "mp3", "ogg"].iter().map(|e| on_disk(dir.join(format!("{stem}.{e}")))).find(|p| p.is_file())
}

/// A bank sound: the map's (custom index 1 and up), else the skin's, else osu!'s.
fn bank_source(map: &Path, skin: &Path, name: &str, index: u32) -> Source {
    let own = (index > 0).then(|| if index == 1 { name.to_string() } else { format!("{name}{index}") });
    own.and_then(|n| find(map, &n)).or_else(|| find(skin, name)).map_or_else(|| Source::Osu(name.to_string()), Source::File)
}

/// A sound to be heard.
struct Cue {
    /// map ms
    at: f64,
    sound: Source,
    /// Playback speed: 1, but the storyboard's samples go with DoubleTime and HalfTime (pitch too).
    speed: f64,
    gain: f32,
}

/// When column `c`'s key went down.
fn presses(frames: &[(i64, u32)], c: usize) -> Vec<i64> {
    let mut was = false;
    frames.iter().filter(|f| !std::mem::replace(&mut was, f.1 >> c & 1 != 0) && f.1 >> c & 1 != 0).map(|f| f.0).collect()
}

/// Which note's sound each press of a column plays: the first one not judged before it, else the last.
/// `judged`: when each note was judged, in note order; `presses`: in time order.
fn press_notes(judged: &[Option<i64>], presses: &[i64]) -> Vec<usize> {
    let mut i = 0;
    let next = |&t: &i64| {
        while i + 1 < judged.len() && judged[i].is_some_and(|at| at < t) {
            i += 1;
        }
        i
    };
    presses.iter().map(next).collect()
}

/// Every press as loud as `level` says and the storyboard's samples as loud as `samples`, both 0 to 1; 0: without. Nothing sounds
/// from map time `until` on.
fn player_cues(osu: &Path, header: &ReplayHeader, skin: &str, level: f32, until: f64, samples: f32) -> Result<Vec<Cue>> {
    let mut cues = Vec::new();
    let text = String::from_utf8_lossy(&fs::read(osu)?).into_owned();
    let frames = decode_frames(&header.data)?;
    let sounds = parse(&text);
    let folder = osu.parent().unwrap_or(Path::new("."));
    let skin = skins_folder().join(skin);
    let map = parse_map(&text);
    let order = key_order(&map, &frames, header.mods);
    for (c, notes) in played(&map, &frames, header.mods).iter().enumerate().filter(|_| level > 0.0) {
        let column = &sounds.cols[order[c]];
        if column.is_empty() {
            continue;
        }
        let presses = presses(&frames, c);
        let judged: Vec<Option<i64>> = notes.iter().map(|p| p.judged.map(|j| j.0)).collect();
        for (&t, n) in presses.iter().zip(press_notes(&judged, &presses)) {
            if t as f64 >= until {
                break;
            }
            let note = &column[n];
            let (names, index, volume) = sounds.bank(note);
            let gain = level * (volume / 100.0) as f32;
            // the note's own file replaces the bank sounds; without it they play after all
            let own = find(folder, &note.file).or_else(|| find(&skin, &note.file));
            let sources = match own {
                Some(file) => vec![Source::File(file)],
                None => names.iter().map(|name| bank_source(folder, &skin, name, index)).collect(),
            };
            cues.extend(sources.into_iter().map(|sound| Cue { at: t as f64, sound, speed: 1.0, gain }));
        }
    }
    if samples > 0.0 {
        let osb = fs::read_dir(folder)?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("osb")));
        let shared = osb.and_then(|p| fs::read(p).ok()).map(|b| parse(&String::from_utf8_lossy(&b)).events);
        let mut missing = BTreeSet::new();
        for (at, name, volume) in sounds.events.into_iter().chain(shared.into_iter().flatten()) {
            let Some(file) = find(folder, &name).or_else(|| find(&skin, &name)) else {
                missing.insert(name);
                continue;
            };
            let gain = (volume.clamp(0.0, 100.0) / 100.0) as f32 * samples;
            cues.push(Cue { at, sound: Source::File(file), speed: rate(header.mods), gain });
        }
        if !missing.is_empty() {
            let names: Vec<String> = missing.into_iter().collect();
            println!("the map's storyboard names {} sound files it doesn't have, left silent: {}", names.len(), names[..names.len().min(8)].join(", "));
        }
    }
    Ok(cues)
}

/// A named byte array in a .NET file's resource table (osu!gameplay.dll keeps the default hitsounds that way).
fn resource<'a>(dll: &'a [u8], name: &str) -> Option<&'a [u8]> {
    let value = resource_at(dll, name)?;
    let len = i32::from_le_bytes(value.get(..4)?.try_into().ok()?);
    value[4..].get(..usize::try_from(len).ok()?)
}

/// The .NET file from a named resource's value on (its length isn't told for every type).
pub fn resource_at<'a>(dll: &'a [u8], name: &str) -> Option<&'a [u8]> {
    fn int(b: &[u8], at: &mut usize) -> Option<usize> {
        let v = b.get(*at..*at + 4)?;
        *at += 4;
        usize::try_from(i32::from_le_bytes(v.try_into().ok()?)).ok()
    }
    /// .NET's 7-bit number
    fn short(b: &[u8], at: &mut usize) -> Option<usize> {
        let mut n = 0;
        for shift in (0..32).step_by(7) {
            let c = *b.get(*at)?;
            *at += 1;
            n |= (c as usize & 127) << shift;
            if c < 128 {
                return Some(n);
            }
        }
        None
    }
    let wanted: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let table = |start: usize| -> Option<&'a [u8]> {
        let mut at = start + 4;
        int(dll, &mut at)?; // header version
        let header = int(dll, &mut at)?;
        at += header + 4; // and the reader's version
        let (count, types) = (int(dll, &mut at)?, int(dll, &mut at)?);
        if count > 100_000 || types > 100 {
            return None;
        }
        for _ in 0..types {
            let len = short(dll, &mut at)?;
            at += len;
        }
        at = start + (at - start).next_multiple_of(8) + 4 * count; // the name hashes
        let mut places = at;
        at += 4 * count;
        let data = start + int(dll, &mut at)?;
        let names = at;
        for _ in 0..count {
            let mut p = names + int(dll, &mut places)?;
            let len = short(dll, &mut p)?;
            if dll.get(p..p + len)? == wanted {
                p += len;
                let mut d = data + int(dll, &mut p)?;
                short(dll, &mut d)?; // the value's type
                return dll.get(d..);
            }
        }
        None
    };
    let magic = 0xBEEF_CACE_u32.to_le_bytes();
    dll.windows(4).enumerate().filter(|(_, w)| *w == magic).find_map(|(start, _)| table(start))
}

/// ffmpeg's WAV of float samples, as stereo (a mono sound plays as loud on both sides, as in osu!).
pub fn read_wav(b: &[u8]) -> Option<Stereo> {
    let (mut at, mut channels) = (12, 0);
    loop {
        let id = b.get(at..at + 4)?;
        let len = u32::from_le_bytes(b.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        at += 8;
        if id == b"fmt " {
            channels = u16::from_le_bytes(b.get(at + 2..at + 4)?.try_into().ok()?) as usize;
        } else if id == b"data" {
            break; // to the end: ffmpeg can't write its length into a pipe
        }
        at += len + len % 2;
    }
    if channels == 0 {
        return None;
    }
    let value = |v: &[u8]| {
        let x = f32::from_le_bytes(v.try_into().unwrap_or_default());
        if x.is_finite() { x } else { 0.0 }
    };
    let frames = b[at..].chunks_exact(4 * channels);
    Some(frames.map(|f| [value(&f[..4]), value(&f[if channels > 1 { 4..8 } else { 0..4 }])]).collect())
}

/// For ffmpeg, before a file of a map or a skin: that "sound" could be a playlist that makes ffmpeg read other files or go
/// online.
pub const ONLY_SOUND_FILES: [&str; 4] = ["-protocol_whitelist", "file,pipe", "-format_whitelist", "wav,mp3,ogg,flac,aac,mov,mp4"];

/// One sound file, `speed` times as fast (pitch along with it), up to `longest` seconds of it. `bytes`: its content, when
/// it isn't a file.
fn decode(file: Option<&Path>, bytes: &[u8], speed: f64, longest: f64) -> Option<Stereo> {
    let mut filter = format!("aresample={HZ}");
    if (speed - 1.0).abs() > 1e-6 {
        filter = format!("{filter},asetrate={:.0},aresample={HZ}", HZ * speed);
    }
    let mut child = Command::new("ffmpeg")
        .args(["-v", "quiet"])
        .args(ONLY_SOUND_FILES)
        .arg("-i")
        .arg(file.map_or(Path::new("pipe:0"), |p| p))
        .args(["-t", &format!("{longest:.3}"), "-vn", "-af", &filter, "-c:a", "pcm_f32le", "-f", "wav", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let out = std::thread::scope(|s| {
        s.spawn(move || stdin.write_all(bytes));
        child.wait_with_output()
    });
    let out = out.ok()?;
    read_wav(&out.stdout).filter(|_| out.status.success())
}

/// Adds `sound` to `out` from its frame `at` on (before 0: the sound began before the video).
fn add(out: &mut [[f32; 2]], at: i64, sound: &[[f32; 2]], gain: f32) {
    let skip = (-at).max(0) as usize;
    let Some(out) = out.get_mut(at.max(0) as usize..) else { return };
    for (o, s) in out.iter_mut().zip(sound.iter().skip(skip)) {
        *o = [o[0] + s[0] * gain, o[1] + s[1] * gain];
    }
}

/// When a combo worth a sound was lost (map ms).
fn lost_combos(moments: &[Moment]) -> impl Iterator<Item = f64> + '_ {
    moments.windows(2).filter(|m| m[0].combo > MISS_COMBO && m[1].combo < m[0].combo).map(|m| m[1].t as f64)
}

/// The skin's sound for every one of them before `until`.
fn miss_cues(moments: &[Moment], skin: &str, until: f64, gain: f32) -> Vec<Cue> {
    let sound = bank_source(Path::new(""), &skins_folder().join(skin), "combobreak", 0);
    lost_combos(moments).filter(|&t| t < until).map(|at| Cue { at, sound: sound.clone(), speed: 1.0, gain }).collect()
}

/// All of a replay's sounds but the song: `seconds` of it from map time `from` on, the storyboard's sounds as loud as the `song` they
/// are part of, and the sound of a lost combo as loud as `misses`; None: nothing to hear.
#[allow(clippy::too_many_arguments)]
pub fn track_of(osu: &Path, header: &ReplayHeader, skin: &str, from: f64, seconds: f64, until: f64, moments: &[Moment], (song, presses, misses): (f32, f32, f32)) -> Result<Option<Stereo>> {
    let mut cues = player_cues(osu, header, skin, presses, until, song)?;
    if misses > 0.0 {
        cues.extend(miss_cues(moments, skin, until, misses));
    }
    Ok((!cues.is_empty()).then(|| mix(cues, from, rate(header.mods), seconds)))
}

/// `seconds` of sound from map time `from` on.
fn mix(mut cues: Vec<Cue>, from: f64, rate: f64, seconds: f64) -> Stereo {
    let mut out: Stereo = vec![[0.0; 2]; (seconds * HZ).round() as usize];
    let frame = |map_ms: f64| ((map_ms - from) / rate / 1000.0 * HZ).round() as i64;
    cues.retain(|c| frame(c.at) < out.len() as i64);

    // a small file can hold hours: no sound is needed for longer than from the first cue to the video's end
    let first = cues.iter().map(|c| frame(c.at)).min().unwrap_or(0);
    let longest = (out.len() as i64 - first) as f64 / HZ;
    // each file once, on every core
    let key = |c: &Cue| (c.sound.clone(), c.speed.to_bits());
    let wanted: Vec<(Source, u64)> = cues.iter().map(key).collect::<HashSet<_>>().into_iter().collect();
    let dll = skins_folder().parent().and_then(|osu| fs::read(osu.join("osu!gameplay.dll")).ok()).unwrap_or_default();
    let next = AtomicUsize::new(0);
    let sounds: HashMap<(Source, u64), Stereo> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..std::thread::available_parallelism().map_or(4, |n| n.get()))
            .map(|_| {
                s.spawn(|| {
                    let mut done = Vec::new();
                    while let Some(k) = wanted.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let speed = f64::from_bits(k.1);
                        let sound = match &k.0 {
                            Source::File(p) => decode(Some(p), &[], speed, longest),
                            Source::Osu(name) => resource(&dll, name).and_then(|b| decode(None, b, speed, longest)),
                        };
                        done.extend(sound.map(|sound| (k.clone(), sound)));
                    }
                    done
                })
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap()).collect()
    });
    // an empty file is a map's or skin's way to say "silent"; anything else we couldn't get is worth a word
    let silent: Vec<String> = wanted
        .iter()
        .filter(|k| !sounds.contains_key(k))
        .filter_map(|k| match &k.0 {
            Source::File(p) if fs::metadata(p).is_ok_and(|m| m.len() > 44) => Some(p.display().to_string()),
            Source::File(_) => None,
            Source::Osu(name) => Some(format!("osu!'s own {name}")),
        })
        .collect();
    if !silent.is_empty() {
        println!("no sound for {} (can't be read), left silent: {}", silent.len(), silent[..silent.len().min(8)].join(", "));
    }

    // sound that began before the video is heard from its start
    for c in &cues {
        if let Some(sound) = sounds.get(&key(c)) {
            add(&mut out, frame(c.at), sound, c.gain);
        }
    }
    // 5 ms in and out, so that a sound cut by the video's edge doesn't click
    let edge = (0.005 * HZ) as usize;
    let len = out.len();
    for i in 0..edge.min(len) {
        let g = i as f32 / edge as f32;
        out[i] = out[i].map(|v| v * g);
        out[len - 1 - i] = out[len - 1 - i].map(|v| v * g);
    }
    println!("hitsounds: {} sounds from {} files", cues.len(), wanted.len());
    out
}

/// Adds `hits` onto `bed` (the video's sound without them). Where the sum would pass full scale, only the hits are
/// turned down, smoothly: the song stays exactly as it was.
pub fn add_under_full_scale(bed: &mut [[f32; 2]], hits: &[[f32; 2]]) {
    // how much of the hits fits at each moment
    let mut gain: Vec<f32> = bed
        .iter()
        .zip(hits)
        .map(|(b, h)| {
            (0..2).fold(1.0f32, |g, c| {
                let limit = CEILING.max(b[c].abs());
                if (b[c] + h[c]).abs() <= limit { g } else { g.min(((limit - b[c] * h[c].signum()) / h[c].abs()).max(0.0)) }
            })
        })
        .collect();
    // turned down over 1 ms before the peak and back up over 5 ms after it: loud songs are near full scale every few ms,
    // and a slow return (30 ms) kept the hitsounds 5 to 9 dB down on keysounded maps
    let (down, up) = (1.0 / (0.001 * HZ) as f32, 1.0 / (0.005 * HZ) as f32);
    for i in 1..gain.len() {
        gain[i] = gain[i].min(gain[i - 1] + up);
    }
    for i in (1..gain.len()).rev() {
        gain[i - 1] = gain[i - 1].min(gain[i] + down);
    }
    for ((b, h), g) in bed.iter_mut().zip(hits).zip(gain) {
        *b = [b[0] + h[0] * g, b[1] + h[1] * g];
    }
}

/// A float WAV file.
pub fn save_wav(path: &Path, sound: &[[f32; 2]]) -> Result<()> {
    let data = sound.len() as u32 * 8;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend(b"RIFF");
    out.extend((36 + data).to_le_bytes());
    out.extend(b"WAVEfmt ");
    // 16 bytes: float, 2 channels, rate, bytes a second, bytes a frame, bits
    out.extend([16, 0, 0, 0, 3, 0, 2, 0]);
    out.extend((HZ as u32).to_le_bytes());
    out.extend((HZ as u32 * 8).to_le_bytes());
    out.extend([8, 0, 32, 0]);
    out.extend(b"data");
    out.extend(data.to_le_bytes());
    out.extend(sound.iter().flatten().flat_map(|v| v.to_le_bytes()));
    fs::write(path, out).with_context(|| format!("can't write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_combo_above_20_is_heard_when_lost() {
        let moments: Vec<Moment> = [20, 0, 1, 21, 0, 0, 21, 22, 1].iter().enumerate().map(|(t, &combo)| Moment { t: t as i64, combo, ..Moment::START }).collect();
        assert_eq!(lost_combos(&moments).collect::<Vec<_>>(), [4.0, 8.0]);
    }

    #[test]
    fn a_press_plays_the_next_notes_sound_as_stable_picks_it() {
        assert_eq!(presses(&[(1, 0), (2, 1), (3, 3), (4, 0), (5, 1), (6, 1)], 0), [2, 5]);
        // presses: early, hitting the first note, between the notes, after the last one
        assert_eq!(press_notes(&[Some(1000), Some(2000)], &[100, 1000, 1500, 2500]), [0, 0, 1, 1]);

        let map = parse(
            "[General]\nSampleSet: Soft\n[Difficulty]\nCircleSize:4\n[Events]\n0,0,\"bg.jpg\"\nSample,500,0,\"a\\b.wav\",70\n\
             5,600,1,\"fail.wav\"\n[TimingPoints]\n0,500,4,0,0,40,1,0\n1000,-100,4,3,7,3,0,0\n[HitObjects]\n\
             64,192,0,1,0,0:0:0:0:\n64,192,998,1,10,0:1:0:0:\n448,192,2000,128,0,2500:0:0:2:60:kick.wav",
        );
        assert_eq!(map.events, [(500.0, "a\\b.wav".to_string(), 70.0)]);
        // the map's set and the first point's volume
        assert_eq!(map.bank(&map.cols[0][0]), (vec!["soft-hitnormal".to_string()], 0, 40.0));
        // whistle and clap without a normal sound; the point 2 ms later counts; the floor volume
        assert_eq!(map.bank(&map.cols[0][1]), (vec!["normal-hitwhistle".to_string(), "normal-hitclap".to_string()], 7, 8.0));
        // a long note's own file, index and volume
        let long = &map.cols[3][0];
        assert_eq!((long.file.as_str(), map.bank(long).1, map.bank(long).2), ("kick.wav", 2, 60.0));
    }

    #[test]
    fn hits_never_push_the_sound_past_full_scale_or_change_the_song() {
        let mut bed = vec![[0.5f32, -0.5]; 4800];
        bed[3000] = [1.3, 0.0]; // a song that is over full scale by itself
        let song = bed.clone();
        let mut hits = vec![[0.0f32; 2]; 4800];
        for h in &mut hits[2000..3500] {
            *h = [0.9, -0.2];
        }
        add_under_full_scale(&mut bed, &hits);
        assert_eq!(bed[..1900], song[..1900]);
        assert_eq!(bed[3000][0], 1.3);
        assert!(bed.iter().enumerate().all(|(i, f)| i == 3000 || f[0].abs() <= CEILING + 1e-6));
        assert!((bed[2500][0] - CEILING).abs() < 1e-3);
        // no jumps
        assert!(bed[2000..2990].windows(2).all(|w| (w[1][1] - w[0][1]).abs() < 0.01));
    }

    #[test]
    fn a_sound_is_found_in_a_dot_net_resource_table_and_as_wav() {
        let mut t = Vec::new();
        for v in [0xBEEF_CACE_u32, 1, 0, 2, 1, 0] {
            t.extend(v.to_le_bytes()); // magic, header version and length, reader version, 1 resource, 0 types
        }
        t.extend([0; 4 + 4]); // its name's hash and place
        let data = t.len() + 4 + 1 + 4 + 4;
        t.extend((data as u32).to_le_bytes());
        t.push(4);
        t.extend([b'h', 0, b'i', 0]);
        t.extend(0u32.to_le_bytes());
        t.push(32);
        t.extend(3u32.to_le_bytes());
        t.extend(*b"abc");
        assert_eq!(resource(&t, "hi"), Some(&b"abc"[..]));
        assert_eq!(resource(&t, "no"), None);

        let path = std::env::temp_dir().join(format!("replay-test-wav-test-{}.wav", std::process::id()));
        save_wav(&path, &[[0.25, -0.5]]).unwrap();
        assert_eq!(read_wav(&fs::read(&path).unwrap()), Some(vec![[0.25, -0.5]]));
        fs::remove_file(path).ok();
    }
}
