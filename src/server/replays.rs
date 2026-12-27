//! The replays in osu!'s folders (read only) and the ones added on the page, and the skins with a picture of each.

use super::http::query;
use super::*;
use crate::replay_input::{decode_frames, map_of, mods_name, osu_folder, osu_maps, osu_settings, parse_header, read_header_meta, score_set_at, Maps, ReplayHeader};
use crate::replay_sim::accuracy;
use crate::skin::{default_key_images, find_image, list_skins, skin_path, skins_folder, SkinIni};
use std::collections::{HashMap, HashSet};
use std::sync::Condvar;

/// One replay as the page shows it.
#[derive(Debug, Serialize)]
pub(super) struct Replay {
    id: String,
    /// The same for the same play, wherever its file is.
    play: String,
    player: String,
    score: i32,
    accuracy: f64,
    set_at: String,
    mods: String,
    /// The map file's md5.
    map: String,
    artist: String,
    title: String,
    version: String,
    /// why it can't be judged, in plain words
    problem: Option<String>,
}

fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

fn play_name(h: &ReplayHeader) -> String {
    let play = format!("{}|{}|{}|{}|{}", h.md5, h.player, h.timestamp, h.score, h.mods);
    format!("{:016x}", fnv(play.as_bytes()))
}

fn entry(id: String, h: &ReplayHeader, maps: &Maps) -> Replay {
    let map = maps.get(&h.md5);
    Replay {
        id,
        play: play_name(h),
        player: h.player.clone(),
        score: h.score,
        accuracy: accuracy(&h.counts, h.mods),
        set_at: score_set_at(h.timestamp).map(|t| t.to_rfc3339()).unwrap_or_default(),
        map: h.md5.clone(),
        mods: mods_name(h.mods),
        artist: map.map(|m| m.artist.clone()).unwrap_or_default(),
        title: map.map(|m| m.title.clone()).unwrap_or_default(),
        version: map.map(|m| m.version.clone()).unwrap_or_default(),
        problem: map_of(h, maps).err().map(|e| e.to_string()),
    }
}

/// The only places a replay is read from, under the names used in ids.
pub(super) fn folders() -> [(&'static str, PathBuf); 3] {
    let osu = osu_folder();
    [("data", osu.join("Data").join("r")), ("replays", osu.join("Replays")), ("added", cache("replays"))]
}

/// "folder/file.osr" -> the file, only when it really is an .osr directly inside that folder.
pub(super) fn resolve_id(folders: &[(&str, PathBuf)], id: &str) -> Result<PathBuf> {
    let found = || -> Option<PathBuf> {
        let (folder, name) = id.split_once('/')?;
        let (_, dir) = folders.iter().find(|f| f.0 == folder)?;
        if name != winpath::name(name) || name.contains(['\\', '/', ':']) || !name.to_lowercase().ends_with(".osr") {
            return None;
        }
        let file = dir.join(name);
        let (real, real_dir) = (file.canonicalize().ok()?, dir.canonicalize().ok()?);
        (real.parent() == Some(real_dir.as_path()) && real.is_file()).then_some(file)
    };
    found().ok_or_else(|| anyhow!("replay not found"))
}

/// osu!.db, read again only when it changes.
pub(super) fn maps() -> Result<Arc<Maps>> {
    static CACHE: Mutex<Option<(SystemTime, Arc<Maps>)>> = Mutex::new(None);
    let osu = osu_folder();
    let at = mtime(&osu.join("osu!.db")).ok_or_else(|| anyhow!("osu!.db wasn't found in {}", winpath::display(&osu)))?;
    let mut cache = CACHE.lock().unwrap();
    if let Some((t, m)) = cache.as_ref() {
        if *t == at {
            return Ok(m.clone());
        }
    }
    let m = Arc::new(osu_maps(&osu)?);
    *cache = Some((at, m.clone()));
    Ok(m)
}

type Headers = HashMap<PathBuf, (SystemTime, Option<Arc<ReplayHeader>>)>;

/// A replay's header (no key data), read again only when the file changes. None: not a replay with key data.
fn header(path: &Path) -> Option<Arc<ReplayHeader>> {
    static CACHE: LazyLock<Mutex<Headers>> = LazyLock::new(Default::default);
    let at = mtime(path)?;
    if let Some((t, h)) = CACHE.lock().unwrap().get(path) {
        if *t == at {
            return h.clone();
        }
    }
    let h = read_header_meta(path).ok().flatten().map(Arc::new);
    CACHE.lock().unwrap().insert(path.to_path_buf(), (at, h.clone()));
    h
}

/// Every mania replay in the three folders, newest first. The same play in two folders is listed once.
fn list_in(folders: &[(&str, PathBuf)], maps: &Maps) -> Vec<Replay> {
    let files: Vec<(String, PathBuf)> = folders
        .iter()
        .flat_map(|(folder, dir)| {
            std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(move |e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.to_lowercase().ends_with(".osr").then(|| (format!("{folder}/{name}"), e.path()))
            })
        })
        .collect();
    // thousands of small files: the first read is mostly waiting, so read them side by side
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let mut found: Vec<(Arc<ReplayHeader>, &str)> = std::thread::scope(|s| {
        let workers: Vec<_> = files
            .chunks(files.len().div_ceil(threads).max(1))
            .map(|part| s.spawn(|| part.iter().filter_map(|(id, f)| Some((header(f)?, id.as_str()))).collect::<Vec<_>>()))
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
    });
    found.sort_by(|a, b| b.0.timestamp.cmp(&a.0.timestamp));
    let mut seen = HashSet::new();
    found
        .into_iter()
        .filter(|(h, _)| h.mode == 3)
        .map(|(h, id)| entry(id.to_string(), &h, maps))
        .filter(|r| seen.insert(r.play.clone()))
        .collect()
}

pub fn list_replays() -> Result<Value> {
    Ok(serde_json::to_value(list_in(&folders(), &*maps()?))?)
}

pub fn add_replay(body: &Value) -> Result<Value> {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.decode(text(body, "data")).map_err(|_| anyhow!("that file didn't arrive whole"))?;
    if data.len() > 30_000_000 {
        bail!("that file is too big (30 MB max)");
    }
    let h = parse_header(&data, Path::new("that file")).map_err(|_| anyhow!("that file isn't an osu! replay (.osr)"))?;
    if h.mode != 3 {
        bail!("that replay isn't osu!mania");
    }
    if decode_frames(&h.data).map_or(true, |f| f.is_empty()) {
        bail!("that replay has no key presses in it");
    }
    let name: String = winpath::stem(text(body, "name")).chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).take(60).collect();
    let folder = cache("replays");
    std::fs::create_dir_all(&folder)?;
    std::fs::write(folder.join(format!("{name}_{:08x}.osr", fnv(&data) as u32)), &data)?;
    Ok(json!({"play": play_name(&h), "problem": map_of(&h, &*maps()?).err().map(|e| e.to_string())}))
}

/// Has note pictures for this key count that the renderer can draw.
pub(super) fn drawable(name: &str, keys: i64) -> bool {
    let folder = skins_folder().join(name);
    let Ok(ini) = SkinIni::open(&folder.join("skin.ini")) else { return false };
    let vals = ini.mania(keys).map(|s| ini.values(s)).unwrap_or_default();
    let get = |k: &str| vals.iter().find(|v| v.0.eq_ignore_ascii_case(k) && !v.1.is_empty()).map(|v| v.1.clone());
    if !(1..=10).contains(&keys) {
        return false;
    }
    let own = get("NoteImage0");
    let default = default_key_images(keys as usize)[0].replace("key", "note");
    own.into_iter().chain([default]).any(|n| !find_image(&folder, &n).is_empty() || !find_image(&folder, &format!("{n}-0")).is_empty())
}

/// The skin osu! is set to. Only that one line of osu!'s settings file is looked at (it also holds the login).
fn osu_skin() -> Option<String> {
    let text = osu_settings(&osu_folder())?;
    String::from_utf8_lossy(&text).lines().find_map(|l| l.strip_prefix("Skin = ").map(|s| s.trim().to_string()))
}

/// The skin osu! is set to, else the first that works.
pub(super) fn default_skin(keys: i64) -> String {
    osu_skin()
        .filter(|s| drawable(s, keys))
        .or_else(|| list_skins().into_iter().find(|s| drawable(s, keys)))
        .unwrap_or_default()
}

/// At most 4 skin pictures are drawn at a time.
struct Slot;
static DRAWING: Mutex<usize> = Mutex::new(0);
static FREE: Condvar = Condvar::new();

impl Slot {
    fn take() -> Slot {
        let mut n = FREE.wait_while(DRAWING.lock().unwrap(), |n| *n >= 4).unwrap();
        *n += 1;
        Slot
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        *DRAWING.lock().unwrap() -= 1;
        FREE.notify_one();
    }
}

/// The picture of a skin's notes, drawn by the renderer and kept until the skin's skin.ini changes.
fn skin_picture(name: &str, keys: &str) -> Result<Vec<u8>> {
    let keys: i64 = keys.parse().ok().filter(|k| (1..=10).contains(k)).ok_or_else(|| anyhow!("keys must be 1 to 10"))?;
    let folder = skin_path(name)?;
    let at = mtime(&winpath::on_disk(folder.join("skin.ini"))).and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis());
    let cache = cache("previews").join("skins");
    let out = cache.join(format!("{:016x}_{keys}k_{at}.png", fnv(name.as_bytes())));
    if !out.is_file() {
        std::fs::create_dir_all(&cache)?;
        let _slot = Slot::take();
        // drawn to a file of its own first: the same skin can be asked for twice at once
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let part = cache.join(format!("part_{}_{n}.png", std::process::id()));
        let run = command(&p().render)
            .arg(format!("--skin-picture={name}"))
            .arg(format!("--keys={keys}"))
            .arg("--out")
            .arg(&part)
            .current_dir(&p().root)
            .output()?;
        if !run.status.success() {
            let text = String::from_utf8_lossy(&run.stderr);
            bail!("this skin can't be drawn: {}", text.trim().lines().next().unwrap_or("no reason given"));
        }
        std::fs::rename(&part, &out)?;
    }
    Ok(std::fs::read(&out)?)
}

pub fn skin_picture_reply(address: &str) -> Reply {
    match skin_picture(&query(address, "name"), &query(address, "keys")) {
        Ok(body) => Reply { code: 200, ctype: "image/png", body },
        Err(e) => answer(Err(e)),
    }
}

/// Every skin, and whether it has notes for `?keys=` that can be drawn.
pub fn skin_list(address: &str) -> Result<Value> {
    let keys = query(address, "keys").parse().unwrap_or(0);
    let skins: Vec<Value> = list_skins().into_iter().map(|name| json!({"notes": drawable(&name, keys), "name": name})).collect();
    Ok(json!({"skins": skins}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(player: &str, mods: i32) -> ReplayHeader {
        ReplayHeader {
            mode: 3,
            version: 20250101,
            md5: "0123abc".into(),
            player: player.into(),
            score: 990_000,
            max_combo: 1,
            counts: [1, 0, 0, 0, 0, 0],
            mods,
            timestamp: 639_000_000_000_000_000,
            data: Vec::new(),
            perfect: false,
            life_bar: String::new(),
        }
    }

    #[test]
    fn a_play_is_the_same_play_in_every_folder() {
        let one = |id: &str, mods| entry(id.into(), &header("tester", mods), &Maps::new());
        assert_eq!(one("data/x.osr", 64).play, one("added/y.osr", 64).play);
        assert_ne!(one("data/x.osr", 64).play, one("data/x.osr", 0).play);
        assert!(one("data/x.osr", 0).problem.unwrap().contains("map isn't"));
    }

    #[test]
    fn ids_outside_the_replay_folders_are_refused() {
        let root = std::env::temp_dir().join(format!("replay_test_ids_{}", std::process::id()));
        let inside = root.join("in");
        std::fs::create_dir_all(inside.join("sub")).unwrap();
        for f in [inside.join("a.osr"), inside.join("sub").join("b.osr"), inside.join("c.txt"), root.join("out.osr")] {
            std::fs::write(f, "x").unwrap();
        }
        let folders = [("data", inside.clone())];
        assert!(resolve_id(&folders, "data/a.osr").is_ok());
        let abs = format!("data/{}", root.join("out.osr").display());
        for id in ["data/../out.osr", "data/..\\out.osr", "data/sub/b.osr", "data/sub\\b.osr", "data/c.txt", "data/", "added/a.osr", "a.osr", "data/C:out.osr", &abs] {
            assert!(resolve_id(&folders, id).is_err(), "{id} was accepted");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

}
