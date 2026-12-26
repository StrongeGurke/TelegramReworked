"""Writes THIRD-PARTY.txt: the licences of everything compiled into the app.
Run it after changing a dependency: python installer/notices.py"""

import collections, json, pathlib, re, subprocess

MIT = (pathlib.Path(__file__).parent.parent / "LICENSE").read_text("utf-8").split("\n\n", 2)[2].strip()

root = pathlib.Path(__file__).parent.parent
meta = json.loads(subprocess.run(
    ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-msvc"],
    cwd=root, capture_output=True, check=True).stdout)
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

# Only what ends up in the program: no build scripts, no macros.
todo, seen = [meta["resolve"]["root"]], set()
while todo:
    this = todo.pop()
    if this in seen:
        continue
    seen.add(this)
    for dep in nodes[this]["deps"]:
        macro = any("proc-macro" in t["kind"] for t in packages[dep["pkg"]]["targets"])
        if any(k["kind"] is None for k in dep["dep_kinds"]) and not macro:
            todo.append(dep["pkg"])
seen.discard(meta["resolve"]["root"])

texts = collections.defaultdict(list)
for id in sorted(seen, key=lambda i: (packages[i]["name"], packages[i]["version"])):
    p = packages[id]
    folder = pathlib.Path(p["manifest_path"]).parent
    files = [f for f in sorted(folder.iterdir()) if f.is_file() and re.match(r"(?i)(licen[cs]e|copying|notice|unlicense)", f.name)]
    # Where there is a choice, MIT it is.
    mit = [f for f in files if "mit" in f.name.lower()]
    if "MIT" in (p["license"] or "") and " AND " not in p["license"] and mit:
        files = mit
    text = "\n\n".join(f.read_text("utf-8", "replace").strip() for f in files)
    if not text:
        # Published without a file: the standard text, with the authors it names.
        assert "MIT" in p["license"], p["name"]
        text = f"Copyright (c) {', '.join(p['authors']) or p['repository']}\n\n{MIT}"
    texts[text.replace("\r\n", "\n")].append(f"{p['name']} {p['version']} ({p['license']})")

out = ["Unofficial Telegram Reworked is built from the following open-source packages.",
       "It also contains the Rust standard library (MIT OR Apache-2.0, The Rust Project Developers).",
       "Each keeps its own licence. Where several are offered, the first text shown here applies.", ""]
for text, names in texts.items():
    out += ["=" * 80, *names, "-" * 80, text, ""]
(root / "THIRD-PARTY.txt").write_text("\n".join(out), "utf-8", newline="\n")
print(len(seen), "packages,", len(texts), "texts")
print(collections.Counter(packages[i]["license"] for i in seen))
