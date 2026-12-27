//! Finding normal osu! (stable) and its Songs folder. Nothing is ever written there.

use anyhow::{bail, Result};
use crate::replay_input::osu_settings;
use crate::winpath::on_disk;
use std::path::{Path, PathBuf};

#[cfg(windows)]
/// Where Windows keeps the program that opens osu!'s files and links.
const KEYS: [&str; 4] = [
    r"HKCU\Software\Classes\osustable.File.osr\shell\open\command",
    r"HKCR\osustable.File.osr\shell\open\command",
    r"HKCR\osu!\shell\open\command",
    r"HKCR\osu\shell\open\command",
];

/// The folder typed on the page, kept in cache/.
const REMEMBERED: &str = "osu_folder.txt";

/// osu!lazer has no osu!.db, so it never counts.
fn is_osu(folder: &Path) -> bool {
    folder.join("osu!.db").is_file()
}

pub fn found() -> bool {
    std::env::var_os("MANIA_OSU_DIR").is_some_and(|d| is_osu(Path::new(&d)))
}

/// Looks for osu! and tells the rest of the program (and the renderer it starts) where it is.
pub fn find(cache: &Path) -> bool {
    // MANIA_OSU_DIR set from outside: a test copy, the only place looked at
    let folder = match std::env::var_os("MANIA_OSU_DIR") {
        Some(d) => Some(PathBuf::from(d)).filter(|d| is_osu(d)),
        None => std::fs::read_to_string(cache.join(REMEMBERED))
            .ok()
            .map(|s| PathBuf::from(s.trim()))
            .into_iter()
            .chain(usual_folders())
            .find(|d| is_osu(d)),
    };
    folder.inspect(|d| use_folder(d)).is_some()
}

#[cfg(windows)]
fn usual_folders() -> impl Iterator<Item = PathBuf> {
    KEYS.iter().filter_map(|k| registry(k)).chain(std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("osu!")))
}

/// osu-winello's folders, then the ones of Wine itself, Lutris and Bottles.
#[cfg(not(windows))]
fn usual_folders() -> impl Iterator<Item = PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let data = std::env::var_os("XDG_DATA_HOME").map_or_else(|| home.join(".local/share"), PathBuf::from);
    let winello = std::fs::read_to_string(data.join("osuconfig/osupath")).ok().map(|s| PathBuf::from(s.trim()));
    let bottles = [data.join("bottles/bottles"), home.join(".var/app/com.usebottles.bottles/data/bottles/bottles"), data.join("wineprefixes")];
    let prefixes = std::env::var_os("WINEPREFIX").map(PathBuf::from).into_iter()
        .chain([home.join(".wine"), home.join("Games/osu"), home.join("Games/osu!")])
        .chain(bottles.into_iter().flat_map(|b| inside(&b)));
    winello.into_iter()
        .chain([data.join("osu-wine/osu!"), data.join("osu-wine"), home.join("osu!"), home.join(".osu")])
        .chain(prefixes.flat_map(|p| {
            let users = inside(&p.join("drive_c/users")).into_iter().map(|u| u.join("AppData/Local/osu!"));
            users.chain([p.join("drive_c/osu!"), p.join("drive_c/Program Files/osu!"), p.join("drive_c/Program Files (x86)/osu!")]).collect::<Vec<_>>()
        }))
}

#[cfg(not(windows))]
fn inside(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).collect()
}

/// The folder the page's text box gave.
pub fn choose(cache: &Path, text: &str) -> Result<()> {
    let mut folder = PathBuf::from(text.trim().trim_matches('"').trim());
    // the path of osu!.exe will do too
    if folder.is_file() {
        folder.pop();
    }
    if !folder.is_absolute() || !is_osu(&folder) {
        bail!("There is no osu!.db file there. This needs normal osu!, not osu!lazer: give the folder that has osu!.exe in it.");
    }
    use_folder(&folder);
    std::fs::write(cache.join(REMEMBERED), folder.to_string_lossy().as_bytes())?;
    Ok(())
}

fn use_folder(osu: &Path) {
    std::env::set_var("MANIA_OSU_DIR", osu);
    std::env::set_var("MANIA_SONGS_DIR", songs_folder(osu));
}

fn songs_folder(osu: &Path) -> PathBuf {
    // this file also holds the player's login: only the one line is taken from it, and nothing else is kept
    osu_settings(osu)
        .and_then(|cfg| beatmap_directory(&cfg))
        .map(|dir| on_disk(osu.join(from_wine(&dir))))
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(|| osu.join("Songs"))
}

/// Wine's drive Z: is the whole computer.
// shortcut: maps on another drive letter aren't found (Songs is taken), read the prefix's dosdevices when someone has that
fn from_wine(dir: &str) -> String {
    match dir.strip_prefix("Z:").filter(|_| cfg!(not(windows))) {
        Some(rest) => rest.replace('\\', "/"),
        None => dir.to_string(),
    }
}

fn beatmap_directory(cfg: &[u8]) -> Option<String> {
    let line = cfg.split(|&b| b == b'\n').find(|l| l.starts_with(b"BeatmapDirectory"))?;
    let value = std::str::from_utf8(line).ok()?.split_once('=')?.1.trim();
    (!value.is_empty()).then(|| value.to_string())
}

// shortcut: reg.exe writes in the console's code page, so a path with letters outside it is not found here; the usual
// folder and the text box still work
#[cfg(windows)]
fn registry(key: &str) -> Option<PathBuf> {
    let out = std::process::Command::new("reg").args(["query", key, "/ve"]).output().ok().filter(|o| o.status.success())?;
    program_folder(&String::from_utf8_lossy(&out.stdout))
}

/// The folder of the program in `reg query`'s answer: `(Default)    REG_SZ    "C:\...\osu!.exe" "%1"`.
#[cfg(windows)]
fn program_folder(answer: &str) -> Option<PathBuf> {
    let value = answer.lines().find_map(|l| l.split_once("REG_SZ").or_else(|| l.split_once("REG_EXPAND_SZ")))?.1.trim();
    let program = match value.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => &value[..value.to_ascii_lowercase().find(".exe")? + 4],
    };
    Path::new(program).parent().map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn reads_the_registry_answer() {
        let answer = "\r\nHKEY_CURRENT_USER\\x\r\n    (Default)    REG_SZ    \"D:\\Games\\osu!\\osu!.exe\" \"%1\"\r\n";
        assert_eq!(program_folder(answer), Some(PathBuf::from(r"D:\Games\osu!")));
        assert_eq!(program_folder("    (Default)    REG_SZ    D:\\o su\\osu!.EXE %1"), Some(PathBuf::from(r"D:\o su")));
        assert_eq!(program_folder("ERROR: not found"), None);
    }

    #[test]
    #[cfg(not(windows))]
    fn wine_folders_are_linux_folders() {
        assert_eq!([r"Z:\mnt\My Maps", "Songs"].map(from_wine), ["/mnt/My Maps", "Songs"]);
    }

    #[test]
    fn reads_the_one_settings_line() {
        let cfg = b"Username = someone\r\nBeatmapDirectory = E:\\Maps\r\nSkin = x\r\n";
        assert_eq!(beatmap_directory(cfg).as_deref(), Some(r"E:\Maps"));
        assert_eq!(beatmap_directory(b"Skin = x\n"), None);
    }

    #[test]
    fn songs_come_from_the_settings_file_when_it_names_a_folder() {
        let root = std::env::temp_dir().join(format!("replay_test_songs_{}", std::process::id()));
        let (osu, elsewhere) = (root.join("osu"), root.join("maps elsewhere"));
        std::fs::create_dir_all(&osu).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        assert_eq!(songs_folder(&osu), osu.join("Songs"));
        let cfg = osu.join(format!("osu!.{}.cfg", std::env::var("USERNAME").unwrap_or("someone".into())));
        std::fs::write(&cfg, format!("BeatmapDirectory = {}\r\n", elsewhere.display())).unwrap();
        assert_eq!(songs_folder(&osu), elsewhere);
        let _ = std::fs::remove_dir_all(&root);
    }
}
