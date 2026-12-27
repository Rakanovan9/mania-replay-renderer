"""Tries the Linux version of Mania Replay Renderer on a made-up osu! folder, as a person would use its page.

    python3 tools/linux_check.py <unpacked program folder> <work folder>        (Linux; needs ffmpeg and Pillow)

Names in the osu! folder differ in capitals from what the map and the skin say, as they do on many Windows computers.
"""
import json, lzma, os, random, signal, struct, subprocess, sys, time, urllib.error, urllib.request
from pathlib import Path
from PIL import Image, ImageDraw

program, work = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
home, osu, songs = work / "home", work / "wine" / "osu!", work / "My Maps"
MD5, PORT = "0123456789abcdef0123456789abcdef", 8798

def text(s):
    b, n, size = s.encode(), len(s.encode()), b""
    while True:
        size += bytes([n & 127 | (128 if n > 127 else 0)])
        n >>= 7
        if not n:
            return b"\x0b" + size + b

def picture(path, size, colour, shape="rectangle"):
    path.parent.mkdir(parents=True, exist_ok=True)
    im = Image.new("RGBA", size)
    getattr(ImageDraw.Draw(im), shape)([0, 0, size[0] - 1, size[1] - 1], fill=colour)
    im.save(path, "PNG")

def make_osu():
    folder = songs / "1 Someone - Test"
    folder.mkdir(parents=True)
    for d in ("Data/r", "Replays", "Songs", "Skins"):
        (osu / d).mkdir(parents=True)
    notes = [(random.Random(i).randrange(4), 1000 + i * 125, i % 9 == 4) for i in range(160)]
    objects = "".join(f"{64 + 128 * c},192,{t},{'128' if ln else '1'},0,{f'{t + 100}:' if ln else ''}0:0:0:0:\n" for c, t, ln in notes)
    (folder / "test [4K].osu").write_text(
        "osu file format v14\n\n[General]\nAudioFilename: Audio.MP3\nMode: 3\n\n[Metadata]\nTitle:Test\nTitleUnicode:テスト\nArtist:Someone\n"
        "ArtistUnicode:誰か\nCreator:Nobody\nVersion:4K\n\n[Difficulty]\nHPDrainRate:8\nCircleSize:4\nOverallDifficulty:8\nApproachRate:5\n"
        "SliderMultiplier:1.4\nSliderTickRate:1\n\n[Events]\n0,0,\"BackGround.png\",0,0\n\n[TimingPoints]\n0,500,4,2,0,100,1,0\n\n[HitObjects]\n" + objects,
        encoding="utf8", newline="\r\n")
    picture(folder / "background.PNG", (1280, 720), (60, 90, 160, 255))
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "sine=440:d=23", str(folder / "audio.mp3")], check=True)

    db = struct.pack("<ii?q", 20250815, 1, True, 0) + text("Tester") + struct.pack("<i", 1)
    for s in ("Someone", "誰か", "Test", "テスト", "Nobody", "4K", "Audio.MP3", MD5, "Test [4K].osu"):
        db += text(s)
    db += bytes(1 + 6 + 8 + 4) + struct.pack("<fffd", 4, 8, 8, 1.4) + struct.pack("<iiii", 0, 0, 0, 1) + b"\x08" + struct.pack("<i", 0) + b"\x0c" + struct.pack("<f", 3.2)
    db += bytes(12) + struct.pack("<i", 1) + bytes(17 + 12 + 4 + 2 + 4) + b"\x03" + text("") + text("") + bytes(2) + text("") + bytes(10)
    db += text("1 Someone - Test") + bytes(10)
    (osu / "osu!.db").write_bytes(db)
    (osu / "osu!.somebody else.cfg").write_text(f"Username = Tester\nBeatmapDirectory = Z:{songs}".replace("/", "\\") + "\nPassword = x\n")

    changes = sorted([(t + i % 5 * 9 - 18, c, True) for i, (c, t, _) in enumerate(notes) if i % 40 != 39]
                     + [(t + (100 if ln else 60), c, False) for i, (c, t, ln) in enumerate(notes) if i % 40 != 39])
    frames, now, down = "0|256|-500|0,", 0, 0
    for t, c, press in changes:
        down = down | 1 << c if press else down & ~(1 << c)
        frames += f"{t - now}|{down}|25|0,"
        now = t
    data = lzma.compress((frames + "500|0|25|0,").encode(), format=lzma.FORMAT_ALONE)
    osr = struct.pack("<Bi", 3, 20250815) + text(MD5) + text("Tester") + text("f" * 32)
    osr += struct.pack("<6HiHBi", 60, 0, 0, 90, 6, 4, 900000, 39, 0, 0) + text("0|1,20000|0.8,") + struct.pack("<qi", 638900000000000000, len(data))
    (osu / "Data/r" / f"{MD5}-1.osr").write_bytes(osr + data + bytes(8))

    skin = osu / "Skins" / "Test Skin"
    for name, colour in [("Notes/Red", (230, 80, 80, 255)), ("Notes/Blue", (80, 140, 240, 255)), ("Notes/Body", (120, 200, 120, 255))]:
        picture(skin / f"{name.lower()}.png", (128, 40), colour)
    picture(skin / "KEYS/Key.PNG", (128, 200), (70, 70, 80, 255))
    images = "".join(f"KeyImage{c}: keys\\key\nKeyImage{c}D: keys\\key\nNoteImage{c}: Notes\\{n}\nNoteImage{c}H: Notes\\{n}\nNoteImage{c}L: Notes\\Body\n"
                     for c, n in enumerate(["Red", "Blue", "Blue", "Red"]))
    (skin / "Skin.ini").write_text(f"[General]\nName: Test Skin\nVersion: 2.5\n\n[Mania]\nKeys: 4\nColumnWidth: 60,60,60,60\nHitPosition: 440\n{images}")

def ask(path, body=None):
    data = None if body is None else json.dumps(body).encode()
    try:
        with urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{PORT}{path}", data, {"Content-Type": "application/json"}), timeout=60) as r:
            b = r.read()
            return json.loads(b) if r.headers["Content-Type"].startswith("application/json") else b
    except urllib.error.HTTPError as e:
        raise SystemExit(f"FAILED {path}: {e.code} {e.read().decode()}")

def finished(within):
    for _ in range(within * 5):
        job = ask("/api/job")
        if job["state"] != "running":
            return job
        time.sleep(0.2)
    raise SystemExit(f"FAILED: still running after {within} s: {job}")

def running(name):
    return subprocess.run(["pgrep", "-x", name], capture_output=True, text=True).stdout.split()

def check(what, ok, detail=""):
    print("pass" if ok else "FAIL", what, detail, flush=True)
    if not ok:
        raise SystemExit(1)

make_osu()
# how osu-winello remembers where osu! is
(home / ".local/share/osuconfig").mkdir(parents=True)
(home / ".local/share/osuconfig/osupath").write_text(f"{osu}\n")
opened = work / "opened.txt"
(work / "bin").mkdir()
(work / "bin/xdg-open").write_text(f'#!/bin/sh\necho "$1" >> "{opened}"\n')
(work / "bin/xdg-open").chmod(0o755)
env = {k: v for k, v in os.environ.items() if k not in ("XDG_DATA_HOME", "WINEPREFIX")}
env |= {"HOME": str(home), "PATH": f"{work / 'bin'}:{env['PATH']}"}
before = {p: p.stat().st_mtime for p in osu.rglob("*")}
server = subprocess.Popen([program / "mania-replay-renderer", "--port", str(PORT)], env=env, stdin=subprocess.DEVNULL, stdout=open(work / "window.txt", "w"))
try:
    time.sleep(2)
    page = ask("/").decode()
    check("the page opens, osu! was found", 'id="noteSpeed"' in page)
    check("the browser was opened", opened.read_text().strip() == f"http://127.0.0.1:{PORT}")
    replays = ask("/api/replays")
    print(json.dumps(replays, ensure_ascii=False)[:600])
    replay = str(next(r["id"] for m in ([replays] if isinstance(replays, list) else replays.values()) if isinstance(m, list) for r in m))
    skins = ask("/api/skins?keys=4")["skins"]
    check("the skin is listed with its notes", any(s["name"] == "Test Skin" and s["notes"] for s in skins), skins)
    check("the skin's small picture", ask("/api/skin_picture?name=Test%20Skin&keys=4")[:4] == b"\x89PNG")
    print(str(ask("/api/gameplay/info", {"id": replay}))[:200])
    choices = {"id": replay, "skin": "Test Skin", "mode": "setup", "note_speed": 30, "hit_position": 460, "note_size": 70, "line_up": True,
               "lane_cover": False, "side_pictures": False, "error_bar": True, "score": True, "health": True, "combo": True, "stats": True,
               "key_presses": True, "background": 60, "background_blur": 0, "lane_darkness": 94, "motion_blur": 20, "height": 1080, "fps": 60,
               "song_volume": 100, "hitsound_volume": 0, "miss_volume": 100, "result": True, "part": None}
    ask("/api/gameplay/preview", {**choices, "at": 12})
    job = finished(30)
    check("the picture is made", job["state"] == "done", job)
    (work / "preview.png").write_bytes(ask("/previews/preview.png"))
    seen = Image.open(work / "preview.png").convert("RGB")
    r, g, b = seen.getpixel((30, seen.height // 2))
    check("the map's picture is behind the lanes", b > r and b > 60, (r, g, b))
    check("the skin's notes are drawn", any(p[0] > 200 and p[1] < 110 for p in seen.resize((480, 270)).getdata()))

    started = time.time()
    ask("/api/gameplay/make", choices)
    job = finished(100)
    check("a whole video", job["state"] == "done", job)
    print(f"{time.time() - started:.0f} s to make it")
    videos = sorted((program / "videos").glob("*.mp4"))
    check("it is in the videos folder", len(videos) == 1, videos)
    probe = json.loads(subprocess.check_output(["ffprobe", "-v", "error", "-show_streams", "-of", "json", videos[0]]))["streams"]
    shape = {s["codec_type"]: s for s in probe}
    check("1920x1080 with sound", (shape["video"]["width"], shape["video"]["height"]) == (1920, 1080) and "audio" in shape)
    check("its length", 20 < float(shape["video"]["duration"]) < 40, shape["video"]["duration"])
    videos[0].replace(work / "video.mp4")
    (program / "videos/video.mp4").write_bytes((work / "video.mp4").read_bytes())
    for button in ("play", "reveal"):
        ask(f"/api/{button}", {"file": "video.mp4"})
    time.sleep(0.5)
    check("Play and Open folder", opened.read_text().split("\n")[1:3] == [f"{program}/videos/video.mp4", f"{program}/videos"], opened.read_text())

    ask("/api/gameplay/make", {**choices, "height": 2160, "fps": 120})
    time.sleep(3)
    check("a second one runs", ask("/api/job")["state"] == "running" and running("ffmpeg"))
    ask("/api/cancel", {})
    check("Cancel", finished(10)["state"] == "cancelled")
    time.sleep(3)
    check("nothing goes on after Cancel", not running("ffmpeg"), running("ffmpeg"))
    left = [p.name for d in ("tmp", "gameplay") for p in (program / "cache" / d).iterdir()]
    check("no half-made files after Cancel", not left, left)
    check("no unfinished video", len(list((program / "videos").iterdir())) == 1)
    check("nothing in the osu! folder changed", before == {p: p.stat().st_mtime for p in osu.rglob("*")})
finally:
    server.send_signal(signal.SIGINT)
    server.wait(10)
    print((work / "window.txt").read_text())
