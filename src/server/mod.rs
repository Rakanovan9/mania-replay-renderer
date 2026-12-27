//! What the page asks for: the list of replays, the skins, a preview picture, the video. On this computer only.

use crate::winpath;
use anyhow::{anyhow, bail, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Instant, SystemTime};

mod gameplay;
mod http;
mod jobs;
mod replays;

pub use gameplay::{info, make, play, preview, reveal, STILL};
pub use http::{answer, check_post, handle, json_reply, Reply, Request};
pub use jobs::{cancel, current_job, job_info, JobRef, Watch, EVENT};
pub use replays::{add_replay, list_replays, skin_list, skin_picture_reply};

pub struct Paths {
    /// The program's folder, with cache/ and videos/ in it.
    pub root: PathBuf,
    /// The program itself, started again for every video.
    pub render: PathBuf,
    pub port: u16,
    /// Called with every renderer that is started.
    pub adopt: fn(&std::process::Child),
}

static P: OnceLock<Paths> = OnceLock::new();

pub fn set_paths(paths: Paths) {
    let _ = P.set(paths);
}

fn p() -> &'static Paths {
    P.get().expect("paths not set")
}

fn cache(folder: &str) -> PathBuf {
    p().root.join("cache").join(folder)
}

/// A program run without flashing a window.
fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// Opens the program's page in the browser.
pub fn open_page(url: &str) -> Result<()> {
    if !cfg!(windows) {
        return open(url);
    }
    command("cmd").args(["/C", "start", "", url]).status()?;
    Ok(())
}

/// Removes a file that a program just stopped can still hold for a moment.
fn remove_soon(file: &Path) {
    for _ in 0..30 {
        match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(std::time::Duration::from_millis(100)),
            _ => break,
        }
    }
}

/// Removes what a window closed while making a video left in `folder`. Newer files can be another copy's video being made.
pub fn clear_old(folder: &Path) {
    const DAY: std::time::Duration = std::time::Duration::from_secs(24 * 3600);
    for f in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if mtime(&f.path()).and_then(|t| t.elapsed().ok()).is_some_and(|age| age > DAY) {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

/// Opens a file or folder with the program this computer uses for it.
pub fn open(what: &str) -> Result<()> {
    #[cfg(windows)]
    let mut c = Command::new("explorer");
    #[cfg(not(windows))]
    let mut c = Command::new("xdg-open");
    #[cfg(not(windows))]
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let mut child = c.arg(what).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

/// The request's text `k`; empty without one.
fn text<'a>(body: &'a Value, k: &str) -> &'a str {
    body.get(k).and_then(Value::as_str).unwrap_or("")
}

/// A number, also one written as text.
fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()).filter(|v| v.is_finite())
}
