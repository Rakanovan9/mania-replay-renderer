//! Paths as text, Windows ones too: osu!'s own files hold those on every system.

use std::path::{Path, PathBuf};

/// Between the folders of a path written by `join`: this system's own.
const SEP: char = std::path::MAIN_SEPARATOR;

/// The file or folder `path` means. Windows doesn't care about capitals, and skins and maps are made there; Linux does,
/// so there the first name that differs only in them is taken. Unchanged when there is none.
pub fn on_disk(path: PathBuf) -> PathBuf {
    if cfg!(windows) || path.exists() {
        return path;
    }
    let path = PathBuf::from(path.to_string_lossy().replace('\\', "/"));
    let mut found = PathBuf::new();
    for part in path.iter() {
        let next = found.join(part);
        found = if next.exists() {
            next
        } else {
            let wanted = part.to_string_lossy().to_lowercase();
            let same = |e: &std::fs::DirEntry| e.file_name().to_string_lossy().to_lowercase() == wanted;
            match std::fs::read_dir(&found).into_iter().flatten().flatten().find(same) {
                Some(e) => e.path(),
                None => return path,
            }
        };
    }
    found
}

/// `name`, from a skin or a map, stays in its folder: no other drive, no network path, no way up. Files from strangers
/// must not make Windows look anywhere else.
pub fn stays_inside(name: &str) -> bool {
    !name.is_empty() && !name.starts_with(['/', '\\']) && !name.contains(':') && !name.split(['/', '\\']).any(|part| part.trim() == "..")
}

struct Parts {
    drive: String, // "C:" or "\\server\share"
    root: bool,
    parts: Vec<String>,
}

fn split(s: &str) -> Parts {
    let s = s.replace('/', "\\");
    let (drive, rest) = if s.starts_with("\\\\") && cfg!(windows) {
        // UNC: \\server\share
        let body = &s[2..];
        let mut it = body.splitn(3, '\\');
        let server = it.next().unwrap_or("");
        let share = it.next().unwrap_or("");
        let rest = it.next().map(|r| format!("\\{r}")).unwrap_or_default();
        (format!("\\\\{server}\\{share}"), rest)
    } else if s.len() >= 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic() {
        (s[..2].to_string(), s[2..].to_string())
    } else {
        (String::new(), s.clone())
    };
    let root = rest.starts_with('\\') || drive.starts_with("\\\\");
    let parts = rest.split('\\').filter(|p| !p.is_empty() && *p != ".").map(String::from).collect();
    Parts { drive, root, parts }
}

fn join(p: &Parts) -> String {
    let mut out = p.drive.clone();
    if p.root {
        out.push(SEP);
    }
    out.push_str(&p.parts.join(SEP.encode_utf8(&mut [0; 4])));
    if out.is_empty() {
        ".".into()
    } else {
        out
    }
}

/// The same path without doubled or trailing separators, in this system's way of writing.
pub fn normalize(s: &str) -> String {
    join(&split(s))
}

/// The last part.
pub fn name(s: &str) -> String {
    split(s).parts.last().cloned().unwrap_or_default()
}

/// The last part without its ending.
pub fn stem(s: &str) -> String {
    let n = name(s);
    match n.rfind('.') {
        Some(i) if i > 0 && i + 1 < n.len() => n[..i].to_string(),
        _ => n,
    }
}

/// A path for people and other programs: without the `\\?\` that `canonicalize` adds.
pub fn display(p: &Path) -> String {
    let s = p.to_string_lossy();
    let s = s.strip_prefix(r"\\?\UNC\").map(|r| format!(r"\\{r}")).unwrap_or_else(|| s.trim_start_matches(r"\\?\").to_string());
    normalize(&s)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_that_leave_their_folder() {
        for good in ["note", "Notes\\Red.png", "a..b.png", "sub/note@2x"] {
            assert!(stays_inside(good), "{good}");
        }
        for bad in ["", "\\\\server\\share\\x", "//server/share/x", "/etc/x", "C:\\x", "C:x", "..\\x", "a/../../x", "a\\.. \\x"] {
            assert!(!stays_inside(bad), "{bad}");
        }
    }

    #[test]
    #[cfg(not(windows))]
    fn capitals_and_backslashes_dont_hide_a_file() {
        let root = std::env::temp_dir().join(format!("replay_test_on_disk_test_{}", std::process::id()));
        std::fs::create_dir_all(root.join("Notes")).unwrap();
        std::fs::write(root.join("Notes/Red.PNG"), "").unwrap();
        assert_eq!(on_disk(root.join(r"notes\red.png")), root.join("Notes/Red.PNG"));
        assert_eq!(on_disk(root.join("notes/blue.png")), root.join("notes/blue.png"));
        assert_eq!(normalize(r"/a\b//c/"), "/a/b/c");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn paths() {
        assert_eq!(normalize("C:/Users//me/./x/"), r"C:\Users\me\x");
        assert_eq!(normalize("C:\\"), "C:\\");
        assert_eq!(name(r"C:\a\b c.mp4"), "b c.mp4");
        assert_eq!(stem(r"a\x.y.osr"), "x.y");
    }
}
