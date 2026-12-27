"""The licences of the Rust libraries in "Mania Replay Renderer", for its download.

    python tools/licences.py <target, e.g. x86_64-unknown-linux-gnu> <out.txt>
"""
import json, subprocess, sys
from pathlib import Path

target, out = sys.argv[1:]
root = Path(__file__).resolve().parent.parent
meta = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target], cwd=root))
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
todo, used = [i for i, p in packages.items() if p["name"] == "mania-replay-renderer"], set()
while todo:
    i = todo.pop()
    if i not in used:
        used.add(i)
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
texts, parts = {}, []
# source None: our own
for p in sorted((packages[i] for i in used if packages[i]["source"]), key=lambda p: p["name"]):
    head = f"{p['name']} {p['version']}\nLicence: {p['license'] or 'see below'}\nSource: https://crates.io/crates/{p['name']}/{p['version']}\n"
    folder = Path(p["manifest_path"]).parent
    named = [f for f in sorted(folder.iterdir()) if f.name.lower().startswith(("licen", "copying", "notice", "unlicense"))]
    for f in [x for f in named for x in (sorted(f.iterdir()) if f.is_dir() else [f])]:
        if f.is_file():
            t = f.read_text("utf8", "replace").strip()
            # read-fonts only has the way to the text that its sister font-types has
            if t.startswith("../"):
                sister = next(q for q in packages.values() if q["name"] == "font-types")
                t = (Path(sister["manifest_path"]).parent / f.name).read_text("utf8", "replace").strip()
            # the same text is printed once
            head += f"\nSame text as under {texts[t]}\n" if t in texts else f"\n{t}\n"
            texts.setdefault(t, p["name"])
    parts.append(head)
rule = "\n" + "-" * 80 + "\n"
Path(out).write_text("This program uses these free libraries, and the Rust standard library (MIT or Apache-2.0, https://www.rust-lang.org).\n"
                     + rule + rule.join(parts), "utf8")
print(len(parts), "libraries")
