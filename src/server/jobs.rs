//! The one picture or video being made: this program started again as the renderer, and how far it is.

use super::gameplay::Save;
use super::*;

pub struct Job {
    /// "preview" or "gameplay"
    kind: &'static str,
    /// "player - title"
    label: String,
    /// a video's file name (without ".mp4"), else the label
    name: String,
    out: Option<String>,
    /// "running", "done", "failed" or "cancelled"
    state: &'static str,
    progress: f64,
    speed: f64,
    eta: Option<i64>,
    frames: i64,
    /// the last thing the renderer said: the reason when it failed
    said: String,
    error: String,
    pid: Option<u32>,
    started: Instant,
}

pub type JobRef = Arc<Mutex<Job>>;
static JOB: Mutex<Option<JobRef>> = Mutex::new(None);

/// What the console window shows of a job.
pub struct Watch {
    pub kind: &'static str,
    pub name: String,
    pub state: &'static str,
    /// 0 until the first frame is done
    pub frames: i64,
    pub progress: f64,
    pub fps: f64,
    pub eta: Option<i64>,
    pub elapsed: f64,
    /// the finished video's file name
    pub out: Option<String>,
    pub error: String,
}

impl Job {
    /// For the page.
    fn info(&self) -> Value {
        json!({"kind": self.kind, "label": self.label, "state": self.state, "progress": self.progress, "eta": self.eta,
               "error": self.error, "out": self.out, "frames": self.frames})
    }

    pub fn watch(&self) -> Watch {
        Watch {
            kind: self.kind,
            name: self.name.clone(),
            state: self.state,
            frames: self.frames,
            progress: self.progress,
            fps: self.speed,
            eta: self.eta,
            elapsed: self.started.elapsed().as_secs_f64(),
            out: self.out.clone(),
            error: self.error.clone(),
        }
    }

    fn fail(&mut self, why: String) {
        (self.state, self.error) = ("failed", why);
    }
}

/// The running job, or the last one.
pub fn current_job() -> Option<JobRef> {
    JOB.lock().unwrap().clone()
}

/// Before a line about the progress, as JSON.
pub const EVENT: &str = "@event ";

/// The frames done, all frames, frames a second and the seconds left.
fn progress(line: &str) -> Option<(i64, i64, f64, Option<i64>)> {
    let v: Value = serde_json::from_str(line.strip_prefix(EVENT)?).ok()?;
    Some((v["frame"].as_i64()?, v["frames"].as_i64()?, v["fps"].as_f64().unwrap_or(0.0), v["eta"].as_i64()))
}

const ERROR: &str = "Error: ";

/// Keeps the line of the renderer that says best why it stopped: its error, else the last thing it said.
fn hear(said: &mut String, line: String) {
    if !line.is_empty() && !line.starts_with("note: ") && !said.starts_with(ERROR) {
        *said = line;
    }
}

/// Runs the renderer with `args` to its end. `save`: where a video goes that is complete.
fn run(job: JobRef, args: Vec<String>, save: Option<Save>) {
    if let Some(parts) = save.as_ref().and_then(|s| s.part.parent()) {
        clear_old(parts);
    }
    let spawned = (|| -> std::io::Result<(std::process::Child, std::io::PipeReader)> {
        let (reader, writer) = std::io::pipe()?;
        // a video uses every core: below normal priority, or this program can't answer the page until it is done
        #[cfg(not(windows))]
        let mut cmd = command("nice");
        #[cfg(not(windows))]
        cmd.args(["-n", "10"]).arg(&p().render);
        #[cfg(windows)]
        let mut cmd = command(&p().render);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_4000); // no window, below normal
        cmd.args(&args).current_dir(&p().root).stdout(writer.try_clone()?).stderr(writer);
        let child = cmd.spawn()?;
        drop(cmd); // closes this side's copies of the pipe, so reading ends with the render
        Ok((child, reader))
    })();
    let (mut child, mut reader) = match spawned {
        Ok(x) => x,
        Err(e) => return job.lock().unwrap().fail(e.to_string()),
    };
    (p().adopt)(&child);
    {
        let mut j = job.lock().unwrap();
        j.pid = Some(child.id());
        if j.state == "cancelled" {
            let _ = child.kill(); // Stop was pressed while it was starting
        }
    }
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        let mut parts: Vec<Vec<u8>> = buf.split(|b| *b == b'\r' || *b == b'\n').map(|s| s.to_vec()).collect();
        buf = parts.pop().unwrap_or_default();
        let mut j = job.lock().unwrap();
        for part in parts {
            let line = String::from_utf8_lossy(&part).trim().to_string();
            if let Some((frame, frames, speed, eta)) = progress(&line) {
                (j.frames, j.progress, j.speed, j.eta) = (frames, frame as f64 / frames.max(1) as f64, speed, eta);
            } else {
                hear(&mut j.said, line);
            }
        }
    }
    let good = child.wait().is_ok_and(|s| s.success());
    let mut j = job.lock().unwrap();
    if !good || j.state == "cancelled" {
        if j.state != "cancelled" {
            let why = if j.said.is_empty() { "the renderer stopped without a reason".into() } else { j.said.trim_start_matches(ERROR).to_string() };
            j.fail(why);
        }
        drop(j); // removing can wait a while, and the page asks for the job meanwhile
        if let Some(s) = save {
            remove_soon(&s.part);
        }
        return;
    }
    match save.map(|s| s.keep()).transpose() {
        Ok(name) => {
            j.out = name.or(j.out.take());
            (j.state, j.progress) = ("done", 1.0);
        }
        Err(e) => j.fail(e.to_string()),
    }
}

/// Starts the renderer with `args`; for a video, `--out` in them is `Save::part`.
pub(super) fn start_job(kind: &'static str, label: &str, args: Vec<String>, save: Option<Save>, out: Option<String>) -> Result<Value> {
    let mut current = JOB.lock().unwrap();
    if let Some(j) = current.as_ref().map(|j| j.lock().unwrap()).filter(|j| j.state == "running") {
        bail!("wait for the current {} of '{}' to finish first", if j.kind == "gameplay" { "video" } else { "picture" }, j.label);
    }
    let job = Job {
        kind,
        label: label.into(),
        name: save.as_ref().map_or(label, |s| &s.name).into(),
        out,
        state: "running",
        progress: 0.0,
        speed: 0.0,
        eta: None,
        frames: 0,
        said: String::new(),
        error: String::new(),
        pid: None,
        started: Instant::now(),
    };
    let info = job.info();
    let job = Arc::new(Mutex::new(job));
    *current = Some(job.clone());
    std::thread::spawn(move || run(job, args, save));
    Ok(info)
}

pub fn job_info() -> Value {
    current_job().map_or(json!({}), |j| j.lock().unwrap().info())
}

pub fn cancel() -> Value {
    let Some(job) = current_job() else { return json!({}) };
    let (info, pid) = {
        let mut j = job.lock().unwrap();
        let running = j.state == "running";
        if running {
            j.state = "cancelled";
        }
        (j.info(), j.pid.filter(|_| running)) // no pid yet: `run` stops it as soon as it has started
    };
    if let Some(pid) = pid {
        // its ffmpeg first: alone it would go on with the pictures it already has
        #[cfg(not(windows))]
        for kill in [&["pkill", "-P"][..], &["kill"]] {
            let _ = command(kill[0]).args(&kill[1..]).arg(pid.to_string()).output();
        }
        #[cfg(windows)]
        let _ = command("taskkill").args(["/F", "/T", "/PID", &pid.to_string()]).output();
        // the renderer's sound file (export.rs mix_hits), which it can't remove itself any more
        let sound = std::env::temp_dir().join(format!("replay-sound-{pid}.wav"));
        remove_soon(&sound);
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reason_is_the_error_itself() {
        let reason = |lines: &[&str]| lines.iter().fold(String::new(), |mut said, l| {
            hear(&mut said, l.to_string());
            said
        });
        assert_eq!(reason(&["song: a.mp3", "Error: failed to read a", "", "Caused by:", "0: end of file"]), "Error: failed to read a");
        assert_eq!(reason(&["thread 'main' panicked at x:", "too wide", "note: run with `RUST_BACKTRACE=1`"]), "too wide");
    }

    #[test]
    fn reads_the_renderers_progress() {
        assert_eq!(progress(r#"@event {"frame":120,"frames":600,"fps":43.1,"eta":11}"#), Some((120, 600, 43.1, Some(11))));
        assert_eq!((progress("@event {}"), progress("done")), (None, None));
    }
}
