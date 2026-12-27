//! What the page chose, checked and turned into the renderer's arguments (args.rs), and the finished videos.

use super::jobs::*;
use super::replays::*;
use super::*;
use crate::replay_input::{map_of, mods_name, read_header, ReplayHeader};
use crate::replay_sim::{rate, read_map};
use crate::skin::skin_path;

/// The preview picture's file.
pub const STILL: &str = "preview.png";

fn videos_dir() -> PathBuf {
    p().root.join("videos")
}

/// The chosen replay with what its map says.
struct Chosen {
    path: PathBuf,
    h: ReplayHeader,
    keys: i64,
    /// "player - title"
    label: String,
    title: String,
    version: String,
    /// first and last note (map ms)
    first: f64,
    last: f64,
    /// when each note starts (map ms)
    notes: Vec<f64>,
}

fn chosen(body: &Value) -> Result<Chosen> {
    let path = resolve_id(&folders(), text(body, "id"))?;
    let h = read_header(&path)?;
    let map = read_map(&map_of(&h, &*maps()?)?)?;
    let times = || map.cols.iter().flatten().flat_map(|n| [n.0, n.1.unwrap_or(n.0)]);
    let (Some(first), Some(last)) = (times().min(), times().max()) else { bail!("the map has no notes") };
    let info = |k: &str| map.info.get(k).cloned().unwrap_or_default();
    Ok(Chosen {
        keys: map.cols.len() as i64,
        label: format!("{} - {}", h.player, info("Title")),
        title: info("Title"),
        version: info("Version"),
        first: first as f64,
        last: last as f64,
        notes: map.cols.iter().flatten().map(|n| n.0 as f64).collect(),
        path,
        h,
    })
}

pub fn info(body: &Value) -> Result<Value> {
    let c = chosen(body)?;
    Ok(json!({"keys": c.keys, "skin": default_skin(c.keys), "first": c.first, "last": c.last, "rate": rate(c.h.mods),
              "bins": note_bins(&c.notes, c.first, c.last)}))
}

/// How busy the play is, for the cut bar: notes in each of 300 equal slices from first to last, the busiest one 1.
fn note_bins(notes: &[f64], first: f64, last: f64) -> Vec<f64> {
    let mut bins = vec![0.0f64; 300];
    for t in notes {
        bins[(((t - first) / (last - first).max(1.0) * 300.0) as usize).min(299)] += 1.0;
    }
    let peak = bins.iter().fold(1.0f64, |a, &b| a.max(b));
    bins.iter().map(|v| (v / peak * 1000.0).round() / 1000.0).collect()
}

/// The renderer's arguments for the look the page chose.
fn look_args(body: &Value, keys: i64) -> Result<Vec<String>> {
    let within = |k: &str, what: &str, lo: f64, hi: f64| {
        body.get(k)
            .and_then(number)
            .filter(|v| (lo..=hi).contains(v))
            .ok_or_else(|| anyhow!("the {what} must be a number from {lo} to {hi}"))
    };
    match text(body, "mode") {
        "original" => Ok(vec!["--original".into()]),
        "setup" => {
            let speed = within("note_speed", "note speed", 1.0, 40.0)?;
            let light = within("background", "background brightness", 0.0, 100.0)?;
            let note = within("note_size", &format!("note size for {keys}K"), 10.0, (800 / keys.max(4)) as f64)?;
            let hit = within("hit_position", "hit position", 240.0, 480.0)?;
            let blur = within("motion_blur", "motion blur", 0.0, 100.0)?;
            let lanes = within("lane_darkness", "lane darkness", 0.0, 100.0)?;
            let soft = within("background_blur", "background blur", 0.0, 100.0)?;
            let mut args = Vec::new();
            for (name, v) in [("--note-speed", speed), ("--hit-position", hit), ("--note-size", note), ("--background", light),
                              ("--motion-blur", blur), ("--lane-darkness", lanes), ("--background-blur", soft)] {
                args.extend([name.to_string(), v.to_string()]);
            }
            let on = |k: &str| body.get(k).and_then(Value::as_bool).ok_or_else(|| anyhow!("choose if {k} is on"));
            for (name, wanted) in [("--lane-cover", on("lane_cover")?), ("--side-pictures", on("side_pictures")?),
                                   ("--fix-receptors", on("line_up")?), ("--stats", on("stats")?), ("--key-presses", on("key_presses")?),
                                   ("--no-error-bar", !on("error_bar")?), ("--no-score", !on("score")?),
                                   ("--no-health", !on("health")?), ("--no-combo", !on("combo")?)] {
                if wanted {
                    args.push(name.into());
                }
            }
            Ok(args)
        }
        _ => bail!("choose Original or Setup"),
    }
}

/// The renderer arguments both the still and the video start with.
fn render_args(body: &Value, c: &Chosen) -> Result<Vec<String>> {
    let skin = text(body, "skin");
    skin_path(skin)?;
    if !drawable(skin, c.keys) {
        bail!("this skin has no {}K notes that can be drawn: choose another skin", c.keys);
    }
    let mut args = vec!["--replay".into(), winpath::display(&c.path), format!("--skin={skin}")];
    args.extend(look_args(body, c.keys)?);
    Ok(args)
}

/// The renderer's arguments that only the video has (size, smoothness, sound, result screen, part), and the part's
/// seconds into the play. A usual value adds nothing.
fn video_args(body: &Value, first: f64, last: f64, rate: f64) -> Result<(Vec<String>, Option<(f64, f64)>)> {
    let number = |v: Option<&Value>| v.and_then(number);
    let mut args = Vec::new();
    for (key, flag, sizes, what) in [("height", "--height", &[1080.0, 1440.0, 2160.0][..], "video size"),
                                     ("fps", "--fps", &[60.0, 120.0][..], "smoothness")] {
        let v = number(body.get(key)).filter(|v| sizes.contains(v)).ok_or_else(|| anyhow!("choose a {what} from the list"))?;
        if v != sizes[0] {
            args.extend([flag.to_string(), v.to_string()]);
        }
    }
    for (key, flag, usual, what) in [("song_volume", "--song-volume", 100.0, "song volume"),
                                     ("hitsound_volume", "--hitsound-volume", 0.0, "hitsound volume"),
                                     ("miss_volume", "--miss-volume", 100.0, "miss sound volume")] {
        let v = number(body.get(key))
            .filter(|v| (0.0..=100.0).contains(v))
            .ok_or_else(|| anyhow!("the {what} must be a number from 0 to 100"))?;
        if v != usual {
            args.extend([flag.to_string(), v.to_string()]);
        }
    }
    if !body.get("result").and_then(Value::as_bool).ok_or_else(|| anyhow!("choose if the result screen is on"))? {
        args.push("--no-result".into());
    }
    let part = match body.get("part") {
        None | Some(Value::Null) => None,
        Some(part) => {
            let long = (last - first) / rate / 1000.0;
            let (from, to) = number(part.get("from")).zip(number(part.get("to")))
                .filter(|&(from, to)| from >= 0.0 && to - from >= 1.0 && to <= long + 0.001)
                .ok_or_else(|| anyhow!("the part must be inside the play, at least 1 second long, with the start before the end"))?;
            // from the very start or up to the very end: with the usual moments before the first and after the last note
            for (flag, s, _) in [("--start", from, from > 0.0), ("--end", to, to < long - 0.001)].into_iter().filter(|a| a.2) {
                args.extend([flag.to_string(), format!("{:.0}", (first + s * 1000.0 * rate).min(last))]);
            }
            Some((from, to))
        }
    };
    Ok((args, part))
}

pub fn preview(body: &Value) -> Result<Value> {
    let c = chosen(body)?;
    let mut args = render_args(body, &c)?;
    let at = body.get("at").and_then(number).ok_or_else(|| anyhow!("choose a moment"))?;
    let folder = cache("previews");
    std::fs::create_dir_all(&folder)?;
    let out = folder.join(STILL);
    args.extend(["--still".into(), format!("{:.0}", at.clamp(c.first, c.last)), "--out".into(), winpath::display(&out)]);
    start_job("preview", &c.label, args, None, Some(format!("/previews/{STILL}")))
}

/// "player - title [version] +mods" (empty parts left out), safe as a Windows file name (without the ".mp4").
fn video_name(player: &str, title: &str, version: &str, mods: &str) -> String {
    let safe = |s: String| {
        let mut s: String = s.chars().filter(|c| !c.is_control()).map(|c| if r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).collect();
        // Play and Open folder refuse a name with ".." in it
        while s.contains("..") {
            s = s.replace("..", ".");
        }
        s
    };
    // short enough for Windows' 260-character paths (counted as Windows counts) and Linux's 255-byte names
    let (mut units, mut bytes) = (0, 0);
    let who = if player.is_empty() { String::new() } else { format!("{player} - ") };
    let version = if version.is_empty() { String::new() } else { format!(" [{version}]") };
    let mut name: String = safe(format!("{who}{title}{version}")).chars().take_while(|c| {
        (units, bytes) = (units + c.len_utf16(), bytes + c.len_utf8());
        units <= 140 && bytes <= 200
    }).collect();
    if !mods.is_empty() {
        name = format!("{} +{}", name.trim_end(), safe(mods.into()));
    }
    name.trim().trim_end_matches(['.', ' ']).to_string()
}

/// Added to a part's file name, so it is never taken for the whole play's.
fn part_name(from: f64, to: f64) -> String {
    let at = |s: f64| format!("{}m{:02}s", s.round() as i64 / 60, s.round() as i64 % 60);
    format!(", part {}-{}", at(from), at(to))
}

pub fn make(body: &Value) -> Result<Value> {
    let c = chosen(body)?;
    let mut args = render_args(body, &c)?;
    let (more, part) = video_args(body, c.first, c.last, rate(c.h.mods))?;
    args.extend(more);
    let mut name = video_name(&c.h.player, &c.title, &c.version, &mods_name(c.h.mods));
    if let Some((from, to)) = part {
        name += &part_name(from, to);
    }
    let save = Save::new(&cache("gameplay"), videos_dir(), name)?;
    args.extend(["--out".into(), winpath::display(&save.part)]);
    start_job("gameplay", &c.label, args, Some(save), None)
}

/// The file the page named: one of the finished videos and nothing else.
fn named_file(body: &Value) -> Result<PathBuf> {
    let name = winpath::name(text(body, "file"));
    let folder = videos_dir();
    let file = folder.join(&name);
    let (real, real_folder) = (file.canonicalize(), folder.canonicalize());
    match (real, real_folder) {
        (Ok(f), Ok(d)) if f.parent() == Some(&d) && f.is_file() && name.to_lowercase().ends_with(".mp4") => Ok(file),
        _ => bail!("file not found"),
    }
}

/// Opens a finished video in the computer's video player.
pub fn play(body: &Value) -> Result<Value> {
    open(&winpath::display(&named_file(body)?))?;
    Ok(json!({"ok": true}))
}

/// Shows a finished video in its folder.
pub fn reveal(body: &Value) -> Result<Value> {
    let file = named_file(body)?;
    #[cfg(windows)]
    std::os::windows::process::CommandExt::raw_arg(&mut Command::new("explorer"), format!("/select, \"{}\"", winpath::display(&file))).spawn()?;
    #[cfg(not(windows))]
    open(&winpath::display(file.parent().unwrap_or(&file)))?;
    Ok(json!({"ok": true}))
}

/// A video is drawn to a file of its own first and only moved into its folder when complete, so a stopped or failed one
/// never looks finished.
pub(super) struct Save {
    pub part: PathBuf,
    folder: PathBuf,
    pub name: String,
}

impl Save {
    fn new(parts: &Path, folder: PathBuf, name: String) -> Result<Save> {
        std::fs::create_dir_all(parts)?;
        std::fs::create_dir_all(&folder)?;
        // a new name each time: the render just cancelled may still be tidying up its own
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(Save { part: parts.join(format!("part_{}_{n}.mp4", std::process::id())), folder, name })
    }

    /// Move the finished file in, never over an older one: " (2)", " (3)"… Returns the file name.
    pub fn keep(&self) -> Result<String> {
        let mut name = format!("{}.mp4", self.name);
        let mut n = 2;
        while self.folder.join(&name).exists() {
            name = format!("{} ({n}).mp4", self.name);
            n += 1;
        }
        let to = self.folder.join(&name);
        // a virus scanner can hold a new file for a moment
        let mut tries = 0;
        while let Err(e) = std::fs::rename(&self.part, &to) {
            tries += 1;
            if tries == 50 {
                bail!("the video couldn't be saved as {}: {e}", winpath::display(&to));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Ok(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_names_are_safe_for_windows() {
        assert_eq!(video_name("player", "A Song", "Hard 1.3x", ""), "player - A Song [Hard 1.3x]");
        assert_eq!(video_name("a/b", "Re:Zero?.. \"x\"\n", "<4K>|*\\", "DTMR"), "a_b - Re_Zero_. _x_ [_4K____] +DTMR");
        assert_eq!(video_name("p", "t", "v. ", ""), "p - t [v. ]");
        assert_eq!(video_name("", "t", "", ""), "t");
        let long = video_name(&"é".repeat(100), &"😀".repeat(100), "v", "HD");
        assert!(long.encode_utf16().count() <= 145 && long.ends_with(" +HD"), "{long}");
    }

    #[test]
    fn a_new_video_never_replaces_an_older_one() {
        let root = std::env::temp_dir().join(format!("replay_test_video_save_test_{}", std::process::id()));
        let (parts, folder) = (root.join("parts"), root.join("videos"));
        for want in ["x.mp4", "x (2).mp4", "x (3).mp4"] {
            let save = Save::new(&parts, folder.clone(), "x".into()).unwrap();
            std::fs::write(&save.part, want).unwrap();
            assert_eq!(save.keep().unwrap(), want);
            assert!(!save.part.exists());
        }
        assert_eq!(std::fs::read_to_string(folder.join("x.mp4")).unwrap(), "x.mp4");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_look_is_checked() {
        let setup = json!({"mode": "setup", "note_speed": 30, "hit_position": "460", "note_size": 70, "background": 20,
                           "motion_blur": 20, "lane_darkness": "94", "background_blur": 0,
                           "lane_cover": false, "side_pictures": false, "line_up": false, "error_bar": true, "score": true, "health": true,
                           "combo": true, "stats": false, "key_presses": false});
        let with = |changes: Value, keys: i64| {
            let mut v = setup.clone();
            v.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
            look_args(&v, keys)
        };
        let numbers = ["--note-speed", "30", "--hit-position", "460", "--note-size", "70", "--background", "20", "--motion-blur", "20",
                       "--lane-darkness", "94", "--background-blur", "0"];
        assert_eq!(with(json!({}), 4).unwrap(), numbers);
        let switched = with(json!({"lane_cover": true, "side_pictures": true, "line_up": true, "error_bar": false, "score": false,
                                   "health": false, "combo": false, "stats": true, "key_presses": true}), 4).unwrap();
        assert_eq!(switched[14..], ["--lane-cover", "--side-pictures", "--fix-receptors", "--stats", "--key-presses", "--no-error-bar", "--no-score", "--no-health", "--no-combo"]);
        assert_eq!(look_args(&json!({"mode": "original", "note_size": "junk"}), 4).unwrap(), ["--original"]);
        for wrong in [json!({"note_size": 9}), json!({"note_size": 201}), json!({"note_size": null}), json!({"hit_position": 481}),
                      json!({"hit_position": 239}), json!({"hit_position": "inf"}), json!({"note_speed": 0}), json!({"note_speed": 41}),
                      json!({"note_speed": "nan"}), json!({"background": -1}), json!({"background": 101}), json!({"background": ""}),
                      json!({"motion_blur": 101}), json!({"lane_darkness": -1}), json!({"background_blur": null}),
                      json!({"score": "yes"}), json!({"line_up": null}), json!({"combo": null}), json!({"stats": null}), json!({"key_presses": 1}), json!({"mode": "x"})] {
            assert!(with(wrong.clone(), 4).is_err(), "{wrong}");
        }
        // more lanes, less room for each
        assert!(with(json!({"note_size": 130}), 7).is_err());
    }

    #[test]
    fn the_video_options_are_checked() {
        let usual = json!({"height": "1080", "fps": 60, "song_volume": "100", "hitsound_volume": 0, "miss_volume": "100",
                           "result": true, "part": null});
        // DoubleTime: 150 s of map from 1000 ms on is 100 s of play
        let with = |changes: Value| {
            let mut v = usual.clone();
            v.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
            video_args(&v, 1000.0, 151000.0, 1.5)
        };
        assert_eq!(with(json!({})).unwrap(), (vec![], None));
        let (args, part) = with(json!({"height": 2160, "fps": "120", "song_volume": 0, "hitsound_volume": "35", "miss_volume": 50, "result": false,
                                       "part": {"from": 45, "to": 75}})).unwrap();
        assert_eq!(args, ["--height", "2160", "--fps", "120", "--song-volume", "0", "--hitsound-volume", "35", "--miss-volume", "50", "--no-result",
                          "--start", "68500", "--end", "113500"]);
        assert_eq!(part, Some((45.0, 75.0)));
        assert_eq!(with(json!({"part": {"from": 0, "to": 100}})).unwrap().0, Vec::<String>::new());
        assert_eq!(with(json!({"part": {"from": 0, "to": 30}})).unwrap().0, ["--end", "46000"]);
        for wrong in [json!({"height": 720}), json!({"height": null}), json!({"fps": 30}), json!({"song_volume": 101}),
                      json!({"song_volume": "nan"}), json!({"hitsound_volume": -1}), json!({"hitsound_volume": "inf"}), json!({"miss_volume": 101}),
                      json!({"result": "no"}), json!({"part": {}}), json!({"part": "all"}), json!({"part": {"from": -1, "to": 9}}),
                      json!({"part": {"from": 9, "to": 9.5}}), json!({"part": {"from": 20, "to": 10}}),
                      json!({"part": {"from": 90, "to": 101}}), json!({"part": {"from": "nan", "to": 9}})] {
            assert!(with(wrong.clone()).is_err(), "{wrong}");
        }
        assert_eq!(part_name(45.0, 75.4), ", part 0m45s-1m15s");
    }

    #[test]
    fn the_note_graph_counts_notes() {
        let bins = note_bins(&[1000.0, 1000.0, 2500.0, 4000.0], 1000.0, 4000.0);
        assert_eq!((bins.len(), bins[0], bins[150], bins[299], bins[1]), (300, 1.0, 0.5, 0.5, 0.0));
    }
}
