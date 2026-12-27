//! Reading osu!'s files: replays (.osr), the list of maps (osu!.db) and where osu! is.

use anyhow::{anyhow, bail, Context, Result};
use byteorder::{LittleEndian, ReadBytesExt};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use crate::winpath::on_disk;

pub const MOD_MIRROR: i32 = 1 << 30;

#[derive(Debug, Clone)]
pub struct ReplayHeader {
    pub mode: u8,
    /// osu! version that saved the replay (30000000 and up is lazer).
    pub version: i32,
    pub md5: String,
    pub player: String,
    pub score: i32,
    pub max_combo: u16,
    /// Judgement counts of the original play, MAX, 300, 200, 100, 50, miss.
    pub counts: [i64; 6],
    /// osu!'s own full combo mark: the ranking screen's "Perfect".
    pub perfect: bool,
    pub mods: i32,
    /// When the score was set: .NET ticks, UTC.
    pub timestamp: i64,
    /// "time|hp,..." (map ms, 0 to 1): the ranking screen's graph. Empty in replays osu! saved without one.
    pub life_bar: String,
    pub data: Vec<u8>,
}

fn read_uleb(b: &[u8], mut p: usize) -> Result<(usize, usize)> {
    let mut value: usize = 0;
    let mut shift: usize = 0;
    loop {
        let c = *b.get(p).ok_or_else(|| anyhow!("unexpected EOF in ULEB128"))?;
        p += 1;
        value |= ((c & 0x7f) as usize) << shift;
        shift += 7;
        if (c & 0x80) == 0 {
            return Ok((value, p));
        }
        if shift >= 35 {
            bail!("ULEB128 overflow");
        }
    }
}

fn read_osu_string(b: &[u8], p: usize) -> Result<(String, usize)> {
    let tag = *b.get(p).ok_or_else(|| anyhow!("unexpected EOF in osu! string"))?;
    if tag == 0 {
        return Ok((String::new(), p + 1));
    }
    let (n, start) = read_uleb(b, p + 1)?;
    let end = start + n;
    let slice = b
        .get(start..end)
        .ok_or_else(|| anyhow!("unexpected EOF reading string payload"))?;
    Ok((String::from_utf8_lossy(slice).into_owned(), end))
}

pub fn read_header(path: &Path) -> Result<ReplayHeader> {
    let b = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    parse_header(&b, path)
}

/// `read_header` on a file's bytes; `path` is only named in errors.
pub fn parse_header(b: &[u8], path: &Path) -> Result<ReplayHeader> {
    if b.len() < 5 {
        bail!("not a replay file: {}", path.display());
    }
    let mode = b[0];
    let version = i32::from_le_bytes([b[1], b[2], b[3], b[4]]);
    let mut p = 5;
    let (md5, next_p) = read_osu_string(b, p)?;
    p = next_p;
    let (player, next_p) = read_osu_string(b, p)?;
    p = next_p;
    let (_, next_p) = read_osu_string(b, p)?; // replay md5
    p = next_p;
    if b.len() < p + 12 {
        bail!("not a replay file: {}", path.display());
    }
    // stored as 300, 100, 50, geki (MAX), katu (200), miss
    let c: Vec<i64> = (0..6).map(|i| u16::from_le_bytes([b[p + 2 * i], b[p + 2 * i + 1]]) as i64).collect();
    let counts = [c[3], c[0], c[4], c[1], c[2], c[5]];
    p += 12;

    if b.len() < p + 7 {
        bail!("not a replay file: {}", path.display());
    }
    let mut cur = Cursor::new(&b[p..]);
    let score = cur.read_i32::<LittleEndian>()?;
    let max_combo = cur.read_u16::<LittleEndian>()?;
    let perfect = cur.read_u8()? != 0;
    p += 7; // score(4) + combo(2) + perfect(1)

    if b.len() < p + 4 {
        bail!("not a replay file: {}", path.display());
    }
    let mods = Cursor::new(&b[p..]).read_i32::<LittleEndian>()?;
    p += 4;

    let (life_bar, next_p) = read_osu_string(b, p)?;
    let timestamp = b
        .get(next_p..next_p + 8)
        .map(|s| i64::from_le_bytes(s.try_into().unwrap()))
        .ok_or_else(|| anyhow!("not a replay file: {}", path.display()))?;
    p = next_p + 8;

    if b.len() < p + 4 {
        bail!("not a replay file: {}", path.display());
    }
    let size = Cursor::new(&b[p..]).read_i32::<LittleEndian>()?;
    p += 4;

    let end = p + size.max(0) as usize;
    let data = b
        .get(p..end)
        .ok_or_else(|| anyhow!("truncated replay stream in {}", path.display()))?
        .to_vec();

    Ok(ReplayHeader {
        mode,
        version,
        md5,
        player,
        score,
        max_combo,
        counts,
        perfect,
        mods,
        timestamp,
        life_bar,
        data,
    })
}

fn read_uleb_stream<R: Read>(r: &mut R) -> Result<usize> {
    let mut value: usize = 0;
    let mut shift: usize = 0;
    let mut buf = [0u8; 1];
    loop {
        r.read_exact(&mut buf)?;
        let c = buf[0];
        value |= ((c & 0x7f) as usize) << shift;
        if (c & 0x80) == 0 {
            return Ok(value);
        }
        shift += 7;
        if shift >= usize::BITS as usize {
            bail!("ULEB128 overflow");
        }
    }
}

fn read_osu_string_stream<R: Read>(r: &mut R) -> Result<String> {
    let mut tag = [0u8; 1];
    r.read_exact(&mut tag)?;
    if tag[0] == 0 {
        return Ok(String::new());
    }
    let n = read_uleb_stream(r)?;
    let mut buf = Vec::new();
    if r.take(n as u64).read_to_end(&mut buf)? < n {
        bail!("the file ends in the middle of a text");
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn skip_osu_string_stream<R: Read + Seek>(r: &mut R) -> Result<()> {
    let mut tag = [0u8; 1];
    r.read_exact(&mut tag)?;
    if tag[0] == 0 {
        return Ok(());
    }
    let n = read_uleb_stream(r)?;
    r.seek(SeekFrom::Current(n as i64))?;
    Ok(())
}

/// Only the start of a replay file, without its key data. None: it has no key data, or not all of it.
pub fn read_header_meta(path: &Path) -> Result<Option<ReplayHeader>> {
    let file = File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let file_len = file.metadata()?.len();
    if file_len < 5 {
        bail!("not a replay file: {}", path.display());
    }
    let mut r = BufReader::with_capacity(4096, file);
    let mode = r.read_u8()?;
    let version = r.read_i32::<LittleEndian>()?;
    let md5 = read_osu_string_stream(&mut r)?;
    let player = read_osu_string_stream(&mut r)?;
    skip_osu_string_stream(&mut r)?; // replay md5

    let mut cb = [0u8; 12];
    r.read_exact(&mut cb)?;
    let c: [i64; 6] = std::array::from_fn(|i| u16::from_le_bytes([cb[2 * i], cb[2 * i + 1]]) as i64);
    let counts = [c[3], c[0], c[4], c[1], c[2], c[5]];

    let score = r.read_i32::<LittleEndian>()?;
    let max_combo = r.read_u16::<LittleEndian>()?;
    let perfect = r.read_u8()? != 0;
    let mods = r.read_i32::<LittleEndian>()?;

    skip_osu_string_stream(&mut r)?; // life bar
    let timestamp = r.read_i64::<LittleEndian>()?;

    let size = r.read_i32::<LittleEndian>()?;
    if size <= 0 {
        return Ok(None);
    }
    let cur_pos = r.stream_position()?;
    if cur_pos.saturating_add(size as u64) > file_len {
        return Ok(None);
    }

    Ok(Some(ReplayHeader {
        mode,
        version,
        md5,
        player,
        score,
        max_combo,
        counts,
        perfect,
        mods,
        timestamp,
        life_bar: String::new(),
        data: Vec::new(),
    }))
}

/// Far more than any replay has (a few MB): a file made to fill the memory stops here.
const MAX_UNPACKED: usize = 64 << 20;

/// A replay's LZMA key stream as text.
fn unpack(data: &[u8]) -> Result<String> {
    struct Limited(Vec<u8>);
    impl std::io::Write for Limited {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            if self.0.len() + b.len() > MAX_UNPACKED {
                return Err(std::io::Error::other("too big"));
            }
            self.0.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut out = Limited(Vec::new());
    let options = lzma_rs::decompress::Options { memlimit: Some(MAX_UNPACKED), ..Default::default() };
    lzma_rs::lzma_decompress_with_options(&mut Cursor::new(data), &mut out, &options).context("LZMA decompress failed")?;
    Ok(String::from_utf8_lossy(&out.0).into_owned())
}

/// A replay's LZMA key stream as `(time_ms, key bitmask)` frames.
pub fn decode_frames(data: &[u8]) -> Result<Vec<(i64, u32)>> {
    let mut out = Vec::new();
    let mut t: i64 = 0;
    for frame in unpack(data)?.split(',') {
        let q: Vec<&str> = frame.split('|').collect();
        if q.len() != 4 || q[0] == "-12345" {
            continue;
        }
        t += q[0].parse::<i64>().unwrap_or(0);
        out.push((t, q[1].parse::<f64>().unwrap_or(0.0) as u32));
    }
    Ok(out)
}

/// The scroll speed the player had: a mania replay keeps it with every key frame, as osu!stable's setting (1 to 40) x 100 /
/// the map's BPM. None: a replay without it.
pub fn scroll_speed(data: &[u8]) -> Option<f64> {
    // shortcut: the speed at the map's middle for the whole video, follow it when players change it while playing
    let text = unpack(data).ok()?;
    let frames: Vec<&str> = text.split(',').collect();
    let speed = frames[frames.len() / 2].split('|').nth(2)?.parse::<f64>().ok()?;
    (0.1..=1000.0).contains(&speed).then_some(speed)
}

/// One map of osu!.db.
#[derive(Debug, Clone)]
pub struct MapInfo {
    /// 3 = osu!mania
    pub mode: u8,
    /// its .osu file
    pub path: PathBuf,
    pub artist: String,
    pub title: String,
    pub version: String,
}

pub type Maps = HashMap<String, MapInfo>;

/// osu!'s settings file, named after the computer's user. In Wine that name can be another one: the newest is taken.
pub fn osu_settings(osu: &Path) -> Option<Vec<u8>> {
    if cfg!(windows) {
        return fs::read(osu.join(format!("osu!.{}.cfg", env::var("USERNAME").ok()?))).ok();
    }
    let ours = |p: &PathBuf| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("osu!.") && n.to_string_lossy().ends_with(".cfg"));
    let files = fs::read_dir(osu).ok()?.flatten().map(|e| e.path()).filter(ours);
    fs::read(files.filter(|p| !p.ends_with("osu!.cfg")).max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())?).ok()
}

/// The map file of a replay that can be judged (stable, not a converted map).
pub fn map_of(h: &ReplayHeader, maps: &Maps) -> Result<PathBuf> {
    if h.mode != 3 {
        bail!("not an osu!mania replay");
    }
    if h.version >= 30_000_000 {
        bail!("a lazer replay: its rules differ");
    }
    match maps.get(&h.md5) {
        Some(m) if m.mode == 3 && !m.path.is_file() && on_disk(m.path.clone()).is_file() => Ok(on_disk(m.path.clone())),
        // shortcut: trusts osu!.db's md5 for the file, hash the file if stale entries ever show up
        Some(m) if m.mode == 3 && m.path.is_file() => Ok(m.path.clone()),
        Some(m) if m.mode == 3 => bail!("the map file is gone: {}", m.path.display()),
        Some(_) => bail!("a converted osu!standard map"),
        None => bail!("the map isn't in this osu! folder"),
    }
}

/// Every map in osu!.db, by md5.
pub fn osu_maps(osu: &Path) -> Result<Maps> {
    fn skip(r: &mut Cursor<&[u8]>, n: i64) -> Result<()> {
        r.seek(SeekFrom::Current(n))?;
        Ok(())
    }
    let db = osu.join("osu!.db");
    let b = fs::read(&db).with_context(|| format!("failed to read {}", db.display()))?;
    let mut r = Cursor::new(b.as_slice());
    let version = r.read_i32::<LittleEndian>()?;
    skip(&mut r, 4 + 1 + 8)?; // folder count, unlocked, unlock date
    read_osu_string_stream(&mut r)?; // player
    let n = r.read_i32::<LittleEndian>()?;
    let mut maps = HashMap::new();
    // osu! can keep its maps elsewhere (BeatmapDirectory)
    let songs = env::var_os("MANIA_SONGS_DIR").map_or_else(|| osu.join("Songs"), PathBuf::from);
    for _ in 0..n {
        if version < 20191106 {
            skip(&mut r, 4)?;
        }
        let artist = read_osu_string_stream(&mut r)?;
        read_osu_string_stream(&mut r)?; // artist, original script
        let title = read_osu_string_stream(&mut r)?;
        for _ in 0..2 {
            read_osu_string_stream(&mut r)?; // title in original script, mapper
        }
        let diff = read_osu_string_stream(&mut r)?;
        read_osu_string_stream(&mut r)?; // audio file
        let md5 = read_osu_string_stream(&mut r)?;
        let file = read_osu_string_stream(&mut r)?;
        skip(&mut r, 1 + 6 + 8 + 4)?; // status, object counts, last change, AR
        skip(&mut r, 4 + 4 + 4 + 8)?; // key count, HP, OD, slider velocity
        for _ in 0..3 {
            let k = r.read_i32::<LittleEndian>()? as i64;
            skip(&mut r, k * if version >= 20250107 { 10 } else { 14 })?; // std, taiko, catch star ratings
        }
        // the mania star ratings: 0x08 mods, 0x0c float (0x0d double before 2025-01-07)
        let ratings = r.read_i32::<LittleEndian>()? as i64;
        skip(&mut r, ratings * if version >= 20250107 { 10 } else { 14 })?;
        skip(&mut r, 12)?;
        let timing_points = r.read_i32::<LittleEndian>()? as i64;
        skip(&mut r, 17 * timing_points + 12 + 4 + 2 + 4)?;
        let mode = r.read_u8()?;
        read_osu_string_stream(&mut r)?; // source
        read_osu_string_stream(&mut r)?; // tags
        skip(&mut r, 2)?;
        read_osu_string_stream(&mut r)?; // title font
        skip(&mut r, 1 + 8 + 1)?;
        let folder = read_osu_string_stream(&mut r)?;
        skip(&mut r, if version >= 20260000 { 18 } else { 10 })?;
        let path = songs.join(folder).join(file);
        maps.insert(md5, MapInfo { mode, path, artist, title, version: diff });
    }
    Ok(maps)
}

/// Where osu! is: what `osu::find` found, else its usual place.
pub fn osu_folder() -> PathBuf {
    env::var_os("MANIA_OSU_DIR").map_or_else(|| PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default()).join("osu!"), PathBuf::from)
}

/// When a score was set, from .NET ticks (100 ns since year 1, UTC).
pub fn score_set_at(ticks: i64) -> Option<DateTime<Utc>> {
    const UNIX_EPOCH_TICKS: i64 = 621_355_968_000_000_000;
    DateTime::from_timestamp_millis(ticks.checked_sub(UNIX_EPOCH_TICKS)? / 10_000)
}

/// The mods' short names ("", "MR", "DTMR", "NC").
pub fn mods_name(mods: i32) -> String {
    const NAMES: [&str; 31] = [
        "NF", "EZ", "TD", "HD", "HR", "SD", "DT", "RX", "HT", "NC", "FL", "AT", "SO", "AP", "PF", "4K", "5K", "6K", "7K",
        "8K", "FI", "RD", "CN", "TG", "9K", "CO", "1K", "3K", "2K", "V2", "MR",
    ];
    // NC comes with the DT bit and PF with the SD bit
    let hidden = (if mods & (1 << 9) != 0 { 1 << 6 } else { 0 }) | (if mods & (1 << 14) != 0 { 1 << 5 } else { 0 });
    (0..31).filter(|i| (mods & !hidden) >> i & 1 != 0).map(|i| NAMES[i]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_osu_str(buf: &mut Vec<u8>, s: &str) {
        if s.is_empty() {
            buf.push(0);
            return;
        }
        buf.push(0x0b);
        let mut n = s.len();
        loop {
            let mut b = (n & 0x7f) as u8;
            n >>= 7;
            if n != 0 {
                b |= 0x80;
            }
            buf.push(b);
            if n == 0 {
                break;
            }
        }
        buf.extend_from_slice(s.as_bytes());
    }

    fn make_synthetic_osr(md5: &str, player: &str, score: i32, payload_len: usize, declared_size: i32) -> Vec<u8> {
        let mut b = Vec::new();
        b.push(3u8); // mania
        b.extend_from_slice(&20240101i32.to_le_bytes());
        push_osu_str(&mut b, md5);
        push_osu_str(&mut b, player);
        push_osu_str(&mut b, "repmd5");
        // counts: 300, 100, 50, MAX(geki), 200(katu), miss
        for v in [100u16, 2, 1, 900, 5, 3] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&score.to_le_bytes());
        b.extend_from_slice(&500u16.to_le_bytes());
        b.push(1u8);
        b.extend_from_slice(&64i32.to_le_bytes());
        push_osu_str(&mut b, "0|1,5|0.4,");
        b.extend_from_slice(&0u64.to_le_bytes());
        b.extend_from_slice(&declared_size.to_le_bytes());
        b.resize(b.len() + payload_len, 0xaa);
        b
    }

    #[test]
    fn a_header_is_read_without_the_key_data() {
        let dir = std::env::temp_dir().join(format!("replay_test_osr_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let p_whole = dir.join("whole.osr");
        let p_trunc = dir.join("trunc.osr");

        fs::write(&p_whole, make_synthetic_osr("abc", "Player", 987_654, 16, 16)).unwrap();
        fs::write(&p_trunc, make_synthetic_osr("abc", "Player", 987_654, 4, 64)).unwrap();

        assert!(read_header_meta(&p_trunc).unwrap().is_none());

        let hdr = read_header_meta(&p_whole).unwrap().unwrap();
        assert_eq!(hdr.mode, 3);
        assert_eq!(hdr.player, "Player");
        assert_eq!(hdr.score, 987_654);
        assert_eq!(hdr.mods, 64);
        assert_eq!(hdr.counts, [900, 100, 5, 2, 1, 3]);
        assert!(hdr.data.is_empty());
        let full = read_header(&p_whole).unwrap();
        assert_eq!((hdr.perfect, full.perfect, full.life_bar.as_str()), (true, true, "0|1,5|0.4,"));

        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn mods_and_dates() {
        assert_eq!([0, MOD_MIRROR | 64, 64 | 512, 32 | 16384].map(mods_name), ["", "DTMR", "NC", "PF"]);
        assert_eq!(score_set_at(639_000_000_000_000_000).unwrap().to_rfc3339(), "2025-11-29T08:00:00+00:00");
        assert_eq!(score_set_at(i64::MIN), None);
    }
}
