# Mania Replay Renderer

Renders osu!mania replays (`.osr`) to gameplay videos (`.mp4`) with any installed skin. No screen recording; osu! does not need to be running.

![Frame of a rendered video](pictures/video.png)

**Download:** [latest release](../../releases/latest)

## Requirements

| | Windows | Linux |
|---|---|---|
| System | 64-bit | 64-bit (x86_64), glibc 2.35 or newer (Ubuntu 22.04, Debian 12) |
| osu! | osu!stable | osu!stable through Wine |
| ffmpeg | Included | Installed separately |
| Browser | Any modern browser | Any modern browser |

The beatmap of the replay must be in the osu! Songs folder.

## Installation

### Windows

1. Download `Mania-Replay-Renderer-Windows.zip`.
2. Extract the whole folder.
3. Run `Mania Replay Renderer.exe`.

The program is not signed. If Windows SmartScreen blocks it: **More info** → **Run anyway**.

### Linux

1. Install ffmpeg:

   | Distribution | Command |
   |---|---|
   | Ubuntu, Debian, Mint | `sudo apt install ffmpeg` |
   | Arch, Manjaro | `sudo pacman -S ffmpeg` |
   | Fedora | `sudo dnf install ffmpeg-free` |

2. Download and extract `Mania-Replay-Renderer-Linux.tar.gz`.
3. Run `./mania-replay-renderer` in a terminal.

## Usage

The program opens a console window and a local page in the browser. The console window must stay open while the program is in use.

1. Select a map and a replay. **Add a replay file** loads an `.osr` from elsewhere.
2. Select a skin and a mode (**Original** or **Setup**).
3. Check the preview with **Look at a moment**.
4. Click **Make video**.

Videos are saved in the `videos` folder next to the program.

The osu! folder is detected automatically. If detection fails, the page asks for the folder that contains `osu!.exe`.

![Main page](pictures/page.png)

## Settings

### Modes

| Mode | Description |
|---|---|
| Original | Scroll speed of the replay and layout of the skin, as in osu!. |
| Setup | Centred lanes and the same layout for every skin. Adjustable with the settings below. |

### Setup mode

| Setting | Description |
|---|---|
| Note speed | Scroll speed, same scale as osu! (1 to 40). |
| Hit position | Height of the judgement line, same scale as `skin.ini` (240 to 480). |
| Note size | Column width, same scale as `skin.ini`. |
| Fix receptors | Aligns the skin's keys with the judgement line. |
| Lane cover | Shows the skin's `mania-stage-bottom` image. |
| Side pictures | Shows the skin's images left and right of the lanes. |
| Hit-error bar | Shows how early or late each hit was. |
| Score and accuracy, health bar, combo and hit results | Shown or hidden individually. |
| Live stats | Hit counts, pp and unstable rate (UR). |
| Key presses per second | Number of key presses in the last second (KPS). |
| Background brightness, background blur | Appearance of the beatmap background. |
| Lane darkness | Opacity of the lanes over the background. |
| Motion blur | Blur on moving notes. |

![Setup mode settings](pictures/settings.png)

### Output

| Setting | Options |
|---|---|
| Length | Whole play or a selected part |
| Result screen | On or off |
| Resolution | 1080p, 1440p, 4K |
| Frame rate | 60 or 120 fps |
| Volume | Song, hitsounds and miss sound, set separately |

## How it works

1. The beatmap list, replays and skins are read from the osu! folder.
2. The key presses stored in the replay are matched to the notes of the beatmap with the osu!stable hit windows (ScoreV1 or ScoreV2, depending on the replay). This gives the judgement of every note, and from those the score, accuracy, combo and pp. The final score and the result screen use the numbers saved in the replay.
3. Each frame is drawn from the skin's images at the selected resolution and frame rate.
4. ffmpeg encodes the frames as H.264 and adds the song and hitsounds.

## Supported mods

| Mod | Support |
|---|---|
| Double Time, Nightcore, Half Time | Speed of the video, song and hit windows |
| Hard Rock, Easy | Hit windows |
| Mirror | Mirrored columns |
| Random | Shuffled columns; the column order is determined from the key presses of the replay |
| ScoreV2 | Separate judgements for the start and end of long notes, ScoreV2 score and accuracy |
| No Fail, Sudden Death, Perfect | No effect on the video |

## Limitations

- osu!lazer replays are not supported.
- Hidden, Fade In and Flashlight are not drawn: the notes stay fully visible.
- Beatmaps with more than 10 keys are not supported.
- Converted osu!standard beatmaps are not supported.
- Random has been tested with simulated replays, not with a replay played with the mod.
- The Linux version has been tested on Ubuntu 22.04 with a test folder, not with a real osu! installation in Wine.

## Files and privacy

- The osu! folder is only read, never modified.
- Replays and videos are not uploaded. The page is served on `127.0.0.1` and is not reachable from other devices.
- Temporary files, added replays and the chosen osu! folder are stored in the `cache` folder next to the program.
- To uninstall, delete the program folder. This also deletes the `videos` folder.

## Building from source

Requirements: [Rust](https://rustup.rs) with its linker (Windows: Visual Studio Build Tools or MinGW-w64, Linux: `gcc`) and ffmpeg on `PATH`.

```
git clone https://github.com/Rakanovan9/mania-replay-renderer
cd mania-replay-renderer
cargo build --release
```

The program is `target/release/mania-replay-renderer` (`.exe` on Windows). It includes the web page and needs only ffmpeg.

| Command | Description |
|---|---|
| `cargo test` | Runs the tests. |
| `build_windows.bat` | Builds the Windows download into `dist`. Requires Python. ffmpeg is included only if it is in `packaging\ffmpeg\`. |
| `python3 tools/linux_check.py <program folder> <work folder>` | Runs the Linux version on a generated osu! folder. Requires Pillow. |

The Linux download is built by the [Build workflow](.github/workflows/build.yml).

### Program options

| Option | Description |
|---|---|
| `--port <number>` | Port of the page. Default: 8770, or the next free one. |
| `--no-browser` | Does not open the browser. |

### Source layout

| Path | Contents |
|---|---|
| `src/main.rs`, `src/web.rs`, `src/server/` | Start, local web server, list of replays, running jobs |
| `src/page.html`, `src/setup.html` | The page |
| `src/args.rs` | Command line of the renderer, used by the server for every picture and video |
| `src/osu.rs`, `src/replay_input.rs`, `src/skin.rs` | Finding osu!, reading replays, `osu!.db`, beatmaps and skins |
| `src/replay_sim.rs`, `src/hit_timing.rs` | ScoreV1 and ScoreV2 judgement, column order of Random |
| `src/gameplay.rs`, `src/plain.rs`, `src/hud.rs`, `src/ranking.rs` | Drawing of the playfield, the full frame, combo and judgements, the result screen |
| `src/canvas.rs`, `src/text.rs` | Image and text drawing |
| `src/hitsounds.rs`, `src/export.rs` | Hitsounds, encoding with ffmpeg |

## Contributing

Bug fixes and improvements are accepted as pull requests. `cargo test` must pass.

## Bug reports

Reports go in [Issues](../../issues), with the operating system, beatmap and skin.

## License

[GNU General Public License v3.0](LICENSE). Modified versions that are distributed must be published under the same license, with their source code.

| Component | License |
|---|---|
| [Barlow](https://github.com/jpt/barlow) font (`fonts/`) | [SIL Open Font License 1.1](fonts/OFL.txt) |
| Rust libraries | Listed in the `licences` folder of each download |
| [FFmpeg](https://ffmpeg.org) (Windows download only) | GPL v3, see the `ffmpeg licence` folder of the download |

Not affiliated with or endorsed by osu! or ppy Pty Ltd.
