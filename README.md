# Mania Replay Renderer

Mania Replay Renderer turns an osu!mania replay into a gameplay video, using any skin you have installed.
It draws the video itself from the replay file, so there is nothing to record and osu! doesn't have to be open.

![A frame of a finished video](pictures/video.png)

**[Download for Windows or Linux](../../releases/latest)**

## How it works

A replay file doesn't contain any video. It only stores which keys were pressed and when. The program turns that back into gameplay:

1. **It finds your osu! folder** and reads your list of maps, your replays and your skins.
2. **It replays the key presses on the map** and works out every hit (MAX, 300, 200, 100, 50 or miss) with osu!'s timing rules.
   The score, accuracy, combo and pp come from that.
3. **It draws every frame** with your skin: notes, keys, numbers, health bar and the result screen.
4. **It adds the song** and, if you want, the hitsounds, and saves everything as an `.mp4`.

Because the frames are drawn and not recorded, lag can't cause stutter in the video.

## What you need

- osu! (the normal version, called "stable"). osu!lazer doesn't work.
- The map of the replay, in your osu! songs.
- Windows, or a 64-bit Linux PC where osu! runs through Wine.

## Install and start

### Windows

1. Download `Mania-Replay-Renderer-Windows.zip` and unzip the whole folder.
2. Double-click **Mania Replay Renderer**.
   Windows may warn you because the program isn't signed. To run it, click **More info**, then **Run anyway**.

### Linux

1. Install ffmpeg:
   - Ubuntu, Debian, Mint: `sudo apt install ffmpeg`
   - Arch, Manjaro: `sudo pacman -S ffmpeg`
   - Fedora: `sudo dnf install ffmpeg-free`
2. Download `Mania-Replay-Renderer-Linux.tar.gz` and unpack it.
3. Open a terminal in the folder and run `./mania-replay-renderer`.

It is built for systems from 2022 or newer, such as Ubuntu 22.04 and Debian 12.

## Make a video

A text window opens, and then a page in your browser. The page is the program; keep the text window open while you use it.

1. **Choose a map**, then one of its replays. To use a replay from someone else, click **Add a replay file**.
2. **Choose the look:** a skin and one of the two modes below.
3. **Look at a moment** to see a picture of how the video will look.
4. Click **Make video**. The finished video is in the `videos` folder next to the program.

If the program can't find osu!, the page asks for its folder. That is the folder with `osu!.exe` in it.

![The program's page](pictures/page.png)

## Settings

| Setting | What it does |
|---|---|
| **Original** | Shows the play as the player sees it in osu!: their scroll speed and the skin's own layout. |
| **Setup** | Centres the lanes and gives every skin the same clean layout. The settings below work in this mode. |
| Note speed, hit position, note size | The same numbers as in osu! and `skin.ini`. |
| Fix receptors | Moves the keys to where the notes are hit, for skins where they don't line up. |
| Background and lanes | Brightness and blur of the map's picture, and how dark the lanes are. |
| Score, health bar, combo, hit-error bar | Each can be shown or hidden. |
| Motion blur | Smears moving notes slightly, so they look smoother. |
| Live stats | Shows the hit counts, pp and UR (how even your timing is; lower is better). |
| Key presses per second | Shows how fast the player is pressing. |

![The settings of Setup](pictures/settings.png)

In both modes you can also choose:

- the whole play or only a part of it
- the result screen at the end, on or off
- 1080p, 1440p or 4K, at 60 or 120 frames a second
- the volume of the song, the hitsounds and the miss sound

## Questions

**Does it change anything in my osu! folder?**
No, it only reads from it.

**Does it upload my replays?**
No. Everything happens on your computer. The page in your browser is only reachable from your own PC.

**Which replays don't work?**
Replays from osu!lazer, replays with ScoreV2 or Random, and normal osu! maps played in mania mode.

**How do I remove it?**
Delete its folder. Move the videos you want to keep out of the `videos` folder first.

**Something is wrong. Where can I tell you?**
Open an [issue](../../issues) and say which system, map and skin you used.

## Licences

Mania Replay Renderer is free to use. Its source code is not published.

The Windows download includes [FFmpeg](https://ffmpeg.org), a separate program under the GPL v3. Its licence and where to get its source are in the
`ffmpeg licence` folder. The licences of the other libraries are in each download.

This is a fan project. It is not made or endorsed by osu! or ppy.
