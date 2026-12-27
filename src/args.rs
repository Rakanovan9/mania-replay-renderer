//! The renderer's arguments. The program passes them to itself for every picture and video (server/gameplay.rs).

use crate::{gameplay, plain};
use anyhow::{bail, Result};
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "Mania Replay Renderer", allow_negative_numbers = true)]
struct Args {
    /// A picture of one skin's notes, saved to --out
    #[arg(long, value_name = "NAME", allow_hyphen_values = true)]
    skin_picture: Option<String>,

    /// Key count for --skin-picture
    #[arg(long, default_value_t = 4)]
    keys: usize,

    /// The replay (.osr)
    #[arg(long, value_name = "FILE", requires = "skin")]
    replay: Option<PathBuf>,

    /// The skin's folder name
    #[arg(long, value_name = "NAME", allow_hyphen_values = true)]
    skin: Option<String>,

    /// The video (.mp4), or the picture (.png) of --still and --skin-picture
    #[arg(long)]
    out: PathBuf,

    /// The skin's own lanes and pictures and the player's scroll speed, instead of the eleven settings below
    #[arg(long)]
    original: bool,

    /// The size of the notes and receptors, as ColumnWidth in skin.ini
    #[arg(long, default_value_t = 70.0)]
    note_size: f64,

    /// Where the receptors are, as HitPosition in skin.ini
    #[arg(long, default_value_t = 460.0)]
    hit_position: f64,

    /// osu!'s scroll speed
    #[arg(long, default_value_t = 30.0)]
    note_speed: f64,

    /// Show the skin's lane cover (mania-stage-bottom)
    #[arg(long)]
    lane_cover: bool,

    /// Show the skin's pictures beside the lanes
    #[arg(long)]
    side_pictures: bool,

    /// Receptors that aren't where the skin's notes are hit, or are stretched, are put right
    #[arg(long)]
    fix_receptors: bool,

    /// How far falling notes are smeared, in percent of what they move in one frame
    #[arg(long, default_value_t = 20.0)]
    motion_blur: f64,

    /// How dark the lanes are, in percent
    #[arg(long, default_value_t = 94.0)]
    lane_darkness: f64,

    /// How soft the map picture is, in percent
    #[arg(long, default_value_t = 0.0)]
    background_blur: f64,

    /// The hit counts, pp and UR left of the lanes
    #[arg(long)]
    stats: bool,

    /// The key presses in the last second, left of the lanes
    #[arg(long)]
    key_presses: bool,

    /// The map picture's brightness behind the lanes, in percent
    #[arg(long, default_value_t = 20.0)]
    background: f64,

    /// Leave out the hit-error bar
    #[arg(long)]
    no_error_bar: bool,

    /// Leave out the score, accuracy and song progress in the corner
    #[arg(long)]
    no_score: bool,

    /// Leave out the health bar
    #[arg(long)]
    no_health: bool,

    /// Leave out the combo and the hit results
    #[arg(long)]
    no_combo: bool,

    /// No result screen at the end
    #[arg(long)]
    no_result: bool,

    /// The video's height: 1080, 1440 or 2160 (4K)
    #[arg(long, default_value_t = 1080)]
    height: u32,

    /// Frames a second, 60 or 120
    #[arg(long, default_value_t = 60)]
    fps: u32,

    /// How loud the song is, in percent
    #[arg(long, default_value_t = 100.0)]
    song_volume: f64,

    /// How loud every key press is, in percent
    #[arg(long, default_value_t = 0.0)]
    hitsound_volume: f64,

    /// How loud the skin's sound is when a combo above 20 is lost, in percent
    #[arg(long, default_value_t = 100.0)]
    miss_volume: f64,

    /// Only the picture at this moment
    #[arg(long, value_name = "MAP_MS")]
    still: Option<f64>,

    /// Begin at this moment
    #[arg(long, value_name = "MAP_MS")]
    start: Option<f64>,

    /// Show the play up to this moment only
    #[arg(long, value_name = "MAP_MS")]
    end: Option<f64>,

    /// Stop after this long
    #[arg(long, value_name = "SECONDS")]
    limit: Option<f64>,

    /// How many pictures are drawn at once: one for every core without this
    #[arg(long, value_name = "N")]
    workers: Option<usize>,
}

pub fn run() -> Result<()> {
    let args = Args::parse();
    if let Some(skin) = &args.skin_picture {
        gameplay::skin_picture(skin, args.keys)?.save(&args.out)?;
        return Ok(());
    }
    let (Some(replay), Some(skin)) = (args.replay, args.skin) else { bail!("choose a replay and a skin") };
    if !(10.0..=200.0).contains(&args.note_size) || !(240.0..=480.0).contains(&args.hit_position) {
        bail!("the note size must be 10 to 200 and the hit position 240 to 480");
    }
    if !(1.0..=40.0).contains(&args.note_speed) {
        bail!("the note speed must be 1 to 40");
    }
    if ![1080, 1440, 2160].contains(&args.height) || ![60, 120].contains(&args.fps) {
        bail!("the height must be 1080, 1440 or 2160 and the frames a second 60 or 120");
    }
    let percent = [args.motion_blur, args.lane_darkness, args.background_blur, args.background, args.song_volume, args.hitsound_volume, args.miss_volume];
    if percent.iter().any(|v| !(0.0..=100.0).contains(v)) {
        bail!("the motion blur, lane darkness, background, background blur and volumes must be 0 to 100");
    }
    plain::run(&plain::Options {
        replay,
        skin,
        setup: (!args.original).then_some(plain::Setup {
            note_speed: args.note_speed,
            note_size: args.note_size,
            hit_position: args.hit_position,
            lane_cover: args.lane_cover,
            side_pictures: args.side_pictures,
            line_up: args.fix_receptors,
            motion_blur: args.motion_blur / 100.0,
            lane_darkness: args.lane_darkness / 100.0,
            background_blur: args.background_blur / 100.0,
            stats: args.stats,
            keys: args.key_presses,
        }),
        error_bar: !args.no_error_bar,
        score: !args.no_score,
        health: !args.no_health,
        combo: !args.no_combo,
        result: !args.no_result,
        height: args.height,
        fps: args.fps as f64,
        song_volume: args.song_volume / 100.0,
        hitsound_volume: args.hitsound_volume / 100.0,
        miss_volume: args.miss_volume / 100.0,
        background: args.background / 100.0,
        out: args.out,
        still: args.still,
        start: args.start,
        limit: args.limit,
        end: args.end,
        workers: args.workers.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get())),
    })
}
