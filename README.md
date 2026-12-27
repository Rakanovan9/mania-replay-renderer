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
2. The key presses stored in the replay are matched to the notes of the beatmap with the osu!stable ScoreV1 hit windows. This gives the judgement of every note, and from those the score, accuracy, combo and pp.
3. Each frame is drawn from the skin's images at the selected resolution and frame rate.
4. ffmpeg encodes the frames as H.264 and adds the song and hitsounds.

## Limitations

- osu!lazer replays are not supported.
- ScoreV2 and Random replays are not supported.
- Converted osu!standard beatmaps are not supported.
- The Linux version has been tested on Ubuntu 22.04 with a test folder, not with a real osu! installation in Wine.

## Files and privacy

- The osu! folder is only read, never modified.
- Replays and videos are not uploaded. The page is served on `127.0.0.1` and is not reachable from other devices.
- Temporary files are stored in the `cache` folder next to the program.
- To uninstall, delete the program folder. This also deletes the `videos` folder.

## Bug reports

Reports go in [Issues](../../issues), with the operating system, beatmap and skin.

## License

Mania Replay Renderer is free to use. The source code is not published.

The Windows download includes [FFmpeg](https://ffmpeg.org) (GPL v3); its license and source information are in the `ffmpeg licence` folder. Licenses of the other libraries are included in each download.

Not affiliated with or endorsed by osu! or ppy Pty Ltd.
