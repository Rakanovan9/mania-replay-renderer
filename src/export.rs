use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Condvar, Mutex};
use std::time::Instant;

use crate::hitsounds::{self, Stereo};
use image::RgbaImage;

/// ffmpeg's filters for the song from map time `s` (ms) on, at the play's `rate`.
pub fn audio_filters(s: f64, rate: f64) -> Vec<String> {
    let mut f = Vec::new();
    if s > 0.0 {
        f.push(format!("atrim=start={:.3}", s / 1000.0));
        f.push("asetpts=PTS-STARTPTS".to_string());
    }
    if (rate - 1.0).abs() > 1e-6 {
        f.push(format!("atempo={rate}"));
    }
    if s < 0.0 {
        f.push(format!("adelay={}:all=1", (-s / rate) as i64));
    }
    f
}

/// The video's sound with `hits` added, as one file for ffmpeg: its own mix of the song (the same as without hitsounds,
/// its arguments for input number 0), then the hitsounds on top.
fn mix_hits((ain, aout): (Vec<String>, Vec<String>), seconds: f64, hits: &Stereo) -> Result<PathBuf> {
    let mut bed = Vec::new();
    if !ain.is_empty() {
        let out = Command::new("ffmpeg")
            .args(["-v", "error"])
            .args(ain)
            .args(aout)
            .args(["-t", &format!("{seconds:.3}")])
            .args(["-ar", &format!("{}", hitsounds::HZ), "-c:a", "pcm_f32le", "-f", "wav", "-"])
            .stderr(Stdio::inherit())
            .output()
            .context("failed to run ffmpeg for the song")?;
        bed = hitsounds::read_wav(&out.stdout).filter(|_| out.status.success()).context("ffmpeg couldn't read the song")?;
    }
    bed.resize(hits.len(), [0.0; 2]);
    hitsounds::add_under_full_scale(&mut bed, hits);
    let path = std::env::temp_dir().join(format!("replay-sound-{}.wav", std::process::id()));
    hitsounds::save_wav(&path, &bed)?;
    Ok(path)
}

/// `total` opaque frames of an even size as an .mp4; `sound`: its ffmpeg (input, output) arguments for that input number,
/// `hits`: the hitsounds, added to it.
#[allow(clippy::too_many_arguments)]
pub fn save_mp4(
    out_path: &Path,
    (w, h): (u32, u32),
    fps: f64,
    total: usize,
    sound: impl Fn(usize) -> (Vec<String>, Vec<String>),
    hits: Option<&Stereo>,
    workers: usize,
    frame: impl Fn(usize) -> RgbaImage + Sync,
) -> Result<()> {
    // B-frames and cq 15 make the fast p2 preset at least as clean as p5 at cq 17; the test run uses them all,
    // so a graphics card without them falls back to libx264
    const NVENC: &str = "-c:v h264_nvenc -preset p2 -rc vbr -cq 15 -b:v 0 -bf 3 -b_ref_mode middle";
    let nvenc = Command::new("ffmpeg")
        .args(format!("-v quiet -f lavfi -i color=s=256x256 -frames:v 1 {NVENC} -f null -").split(' '))
        .status()
        .is_ok_and(|s| s.success());
    let mixed = hits.map(|hits| mix_hits(sound(0), total as f64 / fps, hits)).transpose()?;
    let (ain, aout) = match &mixed {
        Some(p) => (vec!["-i".into(), p.to_string_lossy().into_owned()], vec!["-map".into(), "1:a".into()]),
        None => sound(1),
    };
    let mut args: Vec<String> = "-y -hide_banner -loglevel error -f rawvideo -pix_fmt nv12".split(' ').map(String::from).collect();
    args.extend(["-s".into(), format!("{w}x{h}"), "-r".into(), fps.to_string(), "-i".into(), "-".into()]);
    args.extend(ain);
    args.extend(["-map".into(), "0:v".into()]);
    args.extend(aout);
    // tagged on the frames (setparams): ffmpeg drops primaries and transfer given only as output options
    args.extend("-vf setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv -pix_fmt yuv420p".split(' ').map(String::from));
    let codec = if nvenc { NVENC } else { "-c:v libx264 -preset fast -crf 15" };
    args.extend(codec.split(' ').chain("-c:a aac -b:a 256k -movflags +faststart -t".split(' ')).map(String::from));
    args.extend([format!("{:.3}", total as f64 / fps), out_path.to_string_lossy().into_owned()]);
    let done = write_frames(&args, total, workers, |i| to_nv12(&frame(i)));
    if let Some(p) = mixed {
        fs::remove_file(p).ok();
    }
    done
}

/// An opaque picture (even width and height) as NV12: BT.709, TV range, one colour sample per 2x2 pixels.
fn to_nv12(img: &RgbaImage) -> Vec<u8> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mut out = vec![0; w * h * 3 / 2];
    let (luma, chroma) = out.split_at_mut(w * h);
    let rows = img.as_raw().chunks_exact(w * 8);
    for ((src, y), uv) in rows.zip(luma.chunks_exact_mut(w * 2)).zip(chroma.chunks_exact_mut(w)) {
        // BT.709 weights times 219/255 (brightness) and 224/255 (colour), in 1/65536
        for (y, p) in y.iter_mut().zip(src.chunks_exact(4)) {
            let v = 11966 * p[0] as i32 + 40254 * p[1] as i32 + 4064 * p[2] as i32;
            *y = ((v + (16 << 16) + (1 << 15)) >> 16) as u8;
        }
        let (top, bottom) = src.split_at(w * 4);
        for ((uv, a), b) in uv.chunks_exact_mut(2).zip(top.chunks_exact(8)).zip(bottom.chunks_exact(8)) {
            let sum = |c: usize| a[c] as i32 + a[c + 4] as i32 + b[c] as i32 + b[c + 4] as i32;
            let (r, g, b) = (sum(0), sum(1), sum(2));
            uv[0] = ((-6596 * r - 22189 * g + 28785 * b + (128 << 18) + (1 << 17)) >> 18) as u8;
            uv[1] = ((28784 * r - 26145 * g - 2639 * b + (128 << 18) + (1 << 17)) >> 18) as u8;
        }
    }
    out
}

/// Runs ffmpeg with `args` and feeds it `total` frames, drawn by `workers` threads.
fn write_frames(args: &[String], total: usize, workers: usize, frame: impl Fn(usize) -> Vec<u8> + Sync) -> Result<()> {
    let mut child = Command::new("ffmpeg")
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
        .context("failed to spawn ffmpeg (is ffmpeg in PATH?)")?;

    let stdin = child.stdin.take().context("failed to open ffmpeg stdin")?;
    let mut writer = stdin;

    let n_workers = workers.max(1);
    let max_in_flight = (n_workers * 2).max(8);

    let t0 = Instant::now();
    let mut last_log = Instant::now();

    println!(
        "  rendering with {} worker{}...",
        workers,
        if workers != 1 { "s" } else { "" }
    );
    let _ = std::io::stdout().flush();

    let next_idx = AtomicUsize::new(0);
    let cancelled = AtomicBool::new(false);
    let panicked = AtomicBool::new(false);
    let window = (Mutex::new(0usize), Condvar::new());
    let (tx, rx) = mpsc::channel::<(usize, Vec<u8>)>();

    let mut done = 0usize;
    let mut write_err: Option<anyhow::Error> = None;

    std::thread::scope(|scope| {
        for _ in 0..n_workers {
            let tx = tx.clone();
            let next_idx = &next_idx;
            let cancelled = &cancelled;
            let panicked = &panicked;
            let window = &window;
            let frame = &frame;
            scope.spawn(move || loop {
                if cancelled.load(Ordering::Relaxed) {
                    break;
                }
                let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                if idx >= total {
                    break;
                }
                {
                    let mut guard = window.0.lock().unwrap();
                    while !cancelled.load(Ordering::Relaxed) && idx >= *guard + max_in_flight {
                        guard = window.1.wait(guard).unwrap();
                    }
                    if cancelled.load(Ordering::Relaxed) {
                        break;
                    }
                }
                // a crash in drawing must stop the export: a missing frame would make the others wait for it forever
                let Ok(raw) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| frame(idx))) else {
                    panicked.store(true, Ordering::Relaxed);
                    let _guard = window.0.lock().unwrap();
                    cancelled.store(true, Ordering::Relaxed);
                    window.1.notify_all();
                    break;
                };
                if tx.send((idx, raw)).is_err() {
                    break;
                }
            });
        }
        drop(tx);

        let mut pending: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
        let mut next_write = 0usize;

        for (idx, raw) in rx {
            pending.insert(idx, raw);
            while let Some(raw_frame) = pending.remove(&next_write) {
                if let Err(e) = writer.write_all(&raw_frame) {
                    write_err = Some(e.into());
                    let _guard = window.0.lock().unwrap();
                    cancelled.store(true, Ordering::Relaxed);
                    window.1.notify_all();
                    break;
                }
                next_write += 1;
                done += 1;
                {
                    let mut guard = window.0.lock().unwrap();
                    *guard = next_write;
                    window.1.notify_all();
                }
                if last_log.elapsed().as_secs_f64() >= 2.0 || done == total {
                    last_log = Instant::now();
                    let el = t0.elapsed().as_secs_f64();
                    let speed = if el > 0.0 { (done as f64) / el } else { 0.0 };
                    let eta = if speed > 0.0 {
                        ((total - done) as f64) / speed
                    } else {
                        0.0
                    };
                    println!(
                        "{}{}",
                        crate::server::EVENT,
                        serde_json::json!({"frame": done, "frames": total, "fps": (speed * 10.0).round() / 10.0, "eta": eta.round() as i64})
                    );
                    let _ = std::io::stdout().flush();
                }
            }
            if write_err.is_some() {
                break;
            }
        }
    });

    drop(writer);
    let status = child.wait().context("failed waiting for ffmpeg")?;
    println!();

    if panicked.load(Ordering::Relaxed) {
        bail!("drawing a frame crashed (see the message above); the export was stopped");
    }
    if let Some(e) = write_err {
        return Err(e).context("broken pipe while writing frames to ffmpeg");
    }
    if !status.success() {
        bail!("ffmpeg failed (exit {:?})", status.code());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_while_drawing_stops_the_export() {
        let args: Vec<String> = ["-v", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", "2x2", "-i", "-", "-f", "null", "-"]
            .map(String::from)
            .into();
        let frame = |i: usize| if i == 30 { panic!("test crash") } else { vec![0u8; 16] };
        assert!(write_frames(&args, 200, 4, frame).is_err());
        assert!(write_frames(&args, 200, 4, |_| vec![0u8; 16]).is_ok());
    }

    #[test]
    fn nv12_matches_bt709_tv_values() {
        for (rgb, yuv) in [
            ([0, 0, 0], [16, 128, 128]),
            ([255, 255, 255], [235, 128, 128]),
            ([255, 0, 0], [63, 102, 240]),
            ([0, 255, 0], [173, 42, 26]),
            ([0, 0, 255], [32, 240, 118]),
            ([128, 128, 128], [126, 128, 128]),
        ] {
            let out = to_nv12(&RgbaImage::from_pixel(4, 2, image::Rgba([rgb[0], rgb[1], rgb[2], 255])));
            assert_eq!(out.len(), 12);
            for (i, v) in out.iter().enumerate() {
                let want: u8 = if i < 8 { yuv[0] } else { yuv[1 + i % 2] };
                assert!(v.abs_diff(want) <= 1, "{rgb:?} byte {i}: {v}, want {want}");
            }
        }
    }
}
