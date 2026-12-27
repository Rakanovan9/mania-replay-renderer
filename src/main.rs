//! Makes gameplay videos of osu!mania replays. The program is a page in the browser (server/, web.rs, page.html) and, started
//! with --replay or --skin-picture, the renderer (args.rs, plain.rs). Its window shows how far a video is.

mod args;
mod canvas;
mod export;
mod gameplay;
mod hit_timing;
mod hitsounds;
mod hud;
mod osu;
mod plain;
mod ranking;
mod replay_input;
mod replay_sim;
mod server;
mod skin;
mod text;
mod web;
mod winpath;
#[cfg(windows)]
mod win;
#[cfg(not(windows))]
#[path = "linux.rs"]
mod win;

use anyhow::{Context, Result};
use server::{JobRef, Paths, Watch};
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const PORT: u16 = 8770;
const NAME: &str = "Mania Replay Renderer";
const UNZIP: &str = "This folder can't be written to. Unzip the program into a normal folder first (for example your Desktop or \
                     Documents), then start it again.";

fn wait_for_enter() {
    println!("Press Enter to close this window.");
    let _ = std::io::stdin().read_line(&mut String::new());
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // the renderer: this program starts itself for every video
    if args.iter().any(|a| a == "--replay" || a.starts_with("--skin-picture=")) {
        return args::run();
    }
    if let Err(e) = serve(&args) {
        println!("{e}");
        wait_for_enter();
        std::process::exit(1);
    }
    Ok(())
}

/// Makes the folder and checks that a file can be written into it.
fn writable(folder: &Path) -> Result<()> {
    let test = folder.join("write_test");
    std::fs::create_dir_all(folder).and_then(|_| std::fs::write(&test, "")).and_then(|_| std::fs::remove_file(&test)).context(UNZIP)
}

fn serve(args: &[String]) -> Result<()> {
    win::title(NAME);
    let exe = std::env::current_exe()?;
    let root: PathBuf = exe.parent().context(UNZIP)?.to_path_buf();
    let (cache, videos) = (root.join("cache"), root.join("videos"));
    let tmp = cache.join("tmp");
    writable(&tmp)?;
    writable(&videos)?;
    // the renderer's sound file stays in here, and a half-made video in cache/gameplay: what a window closed mid-video
    // left is removed after a day
    for folder in [&tmp, &cache.join("gameplay")] {
        server::clear_old(folder);
    }
    std::env::set_var(if cfg!(windows) { "TMP" } else { "TMPDIR" }, &tmp);

    let found = osu::find(&cache);
    // the one beside the program comes first: Windows looks there before PATH
    let ffmpeg = std::process::Command::new("ffmpeg").arg("-version").output().is_ok();

    let first = args.windows(2).find(|a| a[0] == "--port").and_then(|a| a[1].parse().ok()).unwrap_or(PORT);
    let (listener, port) = (first..=first.saturating_add(99))
        .find_map(|p| TcpListener::bind(("127.0.0.1", p)).ok().map(|l| (l, p)))
        .context("No free port was found. Close other copies of this program and start it again.")?;
    server::set_paths(Paths { render: exe, root, port, adopt: win::end_with_this_program });
    web::set(cache, port);

    let url = format!("http://127.0.0.1:{port}");
    println!("{NAME}\nPage: {url}\nKeep this window open. Close it to quit.\n");
    if !found {
        println!("osu! wasn't found. Choose its folder on the page.\n");
    }
    if !ffmpeg {
        let get = if cfg!(windows) { "Put ffmpeg.exe next to this program" } else { "Install it (for example: sudo apt install ffmpeg)" };
        println!("ffmpeg is missing, so no video can be made. {get} and start it again.\n");
    }
    // only now: a problem while answering must not print the program's insides
    std::panic::set_hook(Box::new(|_| println!("Something went wrong inside the program.")));
    if !args.iter().any(|a| a == "--no-browser") {
        let _ = server::open_page(&url);
    }
    std::thread::spawn(follow_videos);
    for s in listener.incoming().flatten() {
        std::thread::spawn(move || {
            let _ = server::handle(s, web::route);
        });
    }
    Ok(())
}

fn clock(seconds: i64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn bar(progress: f64, left: Option<(i64, f64)>) -> String {
    let full = (progress.clamp(0.0, 1.0) * 20.0) as usize;
    let mut line = format!("[{}{}] {:>3}%", "#".repeat(full), "-".repeat(20 - full), (progress * 100.0) as u32);
    if let Some((eta, fps)) = left {
        line += &format!("   ETA {}   {fps:.0} fps", clock(eta));
    }
    line
}

/// The page's reason without this computer's folders in it.
fn without_folders(reason: &str) -> String {
    let mut text = reason.to_string();
    for (var, name) in [("MANIA_SONGS_DIR", "Songs"), ("MANIA_OSU_DIR", "osu!"), ("TMP", "temp"), ("TMPDIR", "temp"), ("USERPROFILE", "home"), ("HOME", "home")] {
        if let Ok(folder) = std::env::var(var) {
            text = text.replace(&folder, name).replace(&folder.replace('\\', "/"), name);
        }
    }
    text
}

/// What the window prints for a video's state.
fn report(w: &Watch) -> String {
    // a running bar is written over the same line, wide enough to wipe a longer one before it
    let line = |text: String| format!("\r{text:<60}");
    match w.state {
        "running" => line(bar(w.progress, w.eta.filter(|_| w.frames > 0).map(|eta| (eta, w.fps)))),
        "done" => {
            let saved = w.out.as_deref().unwrap_or_default();
            format!("{}\nDone in {}\nSaved: videos{}{saved}\n\n", line(bar(1.0, None)), clock(w.elapsed.round() as i64), std::path::MAIN_SEPARATOR)
        }
        "cancelled" => "\nStopped\n\n".into(),
        _ => format!("\nCould not make it: {}\n\n", without_folders(&w.error)),
    }
}

/// Prints every video that is made, with its progress.
fn follow_videos() {
    let mut followed: Option<(JobRef, bool)> = None;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        if let Some(job) = server::current_job() {
            let new = followed.as_ref().is_none_or(|(old, _)| !Arc::ptr_eq(old, &job));
            let w = job.lock().unwrap().watch();
            if new && w.kind == "gameplay" {
                println!("Making: {}", w.name);
                followed = Some((job, false));
            }
        }
        if let Some((job, over)) = followed.as_mut().filter(|f| !f.1) {
            let w = job.lock().unwrap().watch();
            *over = w.state != "running";
            print!("{}", report(&w));
            let _ = std::io::stdout().flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn how_a_video_ends() {
        let mut w = Watch { kind: "gameplay", name: "x".into(), state: "done", frames: 9, progress: 1.0, fps: 330.0,
                            eta: Some(0), elapsed: 45.8, out: Some("a - b.mp4".into()), error: String::new() };
        let done = report(&w);
        assert!(done.starts_with("\r[####################] 100% ") && done.ends_with(&format!("\nDone in 0:46\nSaved: videos{}a - b.mp4\n\n", std::path::MAIN_SEPARATOR)), "{done:?}");
        w.state = "cancelled";
        assert_eq!(report(&w), "\nStopped\n\n");
        (w.state, w.error) = ("failed", "ffmpeg failed".into());
        assert_eq!(report(&w), "\nCould not make it: ffmpeg failed\n\n");
    }

    #[test]
    fn the_bar_line() {
        assert_eq!(bar(0.5, Some((23, 330.4))), "[##########----------]  50%   ETA 0:23   330 fps");
        assert_eq!(bar(0.0, None), "[--------------------]   0%");
        assert_eq!(bar(1.0, None), "[####################] 100%");
    }
}
