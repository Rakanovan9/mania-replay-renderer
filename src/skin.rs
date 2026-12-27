//! Reading osu! skins: skin.ini and finding the image files it names.

use crate::replay_input::osu_folder;
use crate::winpath;
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub fn skins_folder() -> PathBuf {
    osu_folder().join("Skins")
}

/// The installed skins' folder names.
pub fn list_skins() -> Vec<String> {
    let root = skins_folder();
    let folders = std::fs::read_dir(&root).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
    let mut names: Vec<String> = folders.filter(|n| winpath::on_disk(root.join(n).join("skin.ini")).is_file()).collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

/// The folder of the skin `name`: one directly in the skins folder and nothing else.
pub fn skin_path(name: &str) -> Result<PathBuf> {
    if name.contains(['/', '\\', ':']) {
        bail!("skin not found");
    }
    let root = skins_folder();
    let folder = root.join(name);
    let inside = matches!((folder.canonicalize(), root.canonicalize()), (Ok(f), Ok(r)) if f.parent() == Some(&r));
    if name.is_empty() || !inside || !winpath::on_disk(folder.join("skin.ini")).is_file() {
        bail!("skin not found");
    }
    Ok(folder)
}

pub struct SkinIni {
    pub lines: Vec<Vec<u8>>,
}

/// The lines of a file, whichever line ends it has.
fn splitlines(b: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let brk = match c {
            b'\r' => Some(if b.get(i + 1) == Some(&b'\n') { 2 } else { 1 }),
            b'\n' | 0x0b | 0x0c | 0x1c | 0x1d | 0x1e => Some(1),
            0xc2 if b.get(i + 1) == Some(&0x85) => Some(2),
            0xe2 if b.get(i + 1) == Some(&0x80) && matches!(b.get(i + 2), Some(0xa8) | Some(0xa9)) => Some(3),
            _ => None,
        };
        match brk {
            Some(n) => {
                cur.extend_from_slice(&b[i..i + n]);
                out.push(std::mem::take(&mut cur));
                i += n;
            }
            None => {
                cur.push(c);
                i += 1;
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn text(line: &[u8]) -> String {
    String::from_utf8_lossy(line).into_owned()
}

fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c))
}

impl SkinIni {
    pub fn open(path: &Path) -> Result<SkinIni> {
        let raw = std::fs::read(winpath::on_disk(path.into())).with_context(|| format!("can't read {}", path.display()))?;
        Ok(SkinIni { lines: splitlines(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw)) })
    }

    /// [(name, first_line, end_line)] with end exclusive.
    pub fn sections(&self) -> Vec<(String, usize, usize)> {
        static RE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"^\s*\[(.+?)\]").unwrap());
        let mut out = Vec::new();
        let mut cur: Option<(String, usize)> = None;
        for (i, l) in self.lines.iter().enumerate() {
            if let Some(m) = RE.captures(&text(l)) {
                if let Some((n, a)) = cur.take() {
                    out.push((n, a, i));
                }
                cur = Some((trim(&m[1]).to_string(), i));
            }
        }
        if let Some((n, a)) = cur {
            out.push((n, a, self.lines.len()));
        }
        out
    }

    pub fn kv(line: &[u8]) -> Option<(String, String)> {
        let t = text(line);
        let s = trim(t.split("//").next().unwrap_or(""));
        let (k, v) = s.split_once(':')?;
        Some((trim(k).to_string(), trim(v).to_string()))
    }

    pub fn mania(&self, keys: i64) -> Option<(usize, usize)> {
        for (name, a, b) in self.sections() {
            if name.to_lowercase() == "mania" {
                for i in a + 1..b {
                    if let Some((k, v)) = Self::kv(&self.lines[i]) {
                        if !k.is_empty() && k.to_lowercase() == "keys" && is_digits(&v) && v.parse::<i64>().ok() == Some(keys) {
                            return Some((a, b));
                        }
                    }
                }
            }
        }
        None
    }

    /// The section's key/values in file order (a later duplicate replaces the value, keeps the first position).
    pub fn values(&self, span: (usize, usize)) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for i in span.0 + 1..span.1 {
            if let Some((k, v)) = Self::kv(&self.lines[i]) {
                if k.is_empty() {
                    continue;
                }
                match out.iter_mut().find(|(ok, _)| *ok == k) {
                    Some(e) => e.1 = v,
                    None => out.push((k, v)),
                }
            }
        }
        out
    }

}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

/// `n` numbers from a list in skin.ini; the last one fills up a short list, `default` an empty one.
pub fn numbers(text: Option<&str>, n: usize, default: f64) -> Vec<f64> {
    let mut vals: Vec<f64> = text.unwrap_or("").split(',').filter_map(|p| trim(p).parse().ok()).filter(|v: &f64| v.is_finite()).map(|v| v.clamp(-640.0, 640.0)).collect(); // the screen is 640 wide
    if vals.is_empty() {
        vals.push(default);
    }
    while vals.len() < n {
        vals.push(*vals.last().unwrap());
    }
    vals.truncate(n);
    vals
}

/// osu!'s built-in receptor names when skin.ini doesn't set KeyImage.
pub fn default_key_images(keys: usize) -> Vec<String> {
    let order: Vec<&str> = if keys == 4 {
        vec!["1", "2", "2", "1"]
    } else {
        let half: Vec<&str> = (0..keys * 2).map(|i| if i % 2 == 0 { "1" } else { "2" }).collect();
        let o: Vec<&str> = half[..keys / 2].to_vec();
        let mut all = o.clone();
        if keys % 2 == 1 {
            all.push("S");
        }
        all.extend(o.iter().rev());
        all
    };
    order.iter().map(|o| format!("mania-key{o}")).collect()
}

/// The 1x and @2x files for a skin image name (no extension, may include sub-folders): tier -> path relative to
/// the skin folder, as text.
pub fn find_image(folder: &Path, name: &str) -> BTreeMap<String, String> {
    let mut base = trim(&name.replace('\\', "/")).to_string();
    if base.to_lowercase().ends_with(".png") {
        base.truncate(base.len() - 4);
    }
    let mut out = BTreeMap::new();
    if !winpath::stays_inside(&base) {
        return out;
    }
    for suffix in ["", "@2x"] {
        let rel = winpath::normalize(&format!("{base}{suffix}.png"));
        let p = winpath::on_disk(folder.join(&rel));
        if p.exists() {
            let rel = p.strip_prefix(folder).map_or(rel, |r| r.to_string_lossy().into_owned());
            // "@2x" in the file's own name means a high-resolution file
            let tier = if winpath::stem(&rel).to_lowercase().ends_with("@2x") { "2x" } else { "1x" };
            out.insert(tier.to_string(), rel);
        }
    }
    out
}
