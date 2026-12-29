#!/usr/bin/env python3
"""Prints the licences of pogue-manager and of everything that is built into it."""
import html, json, os, re, subprocess, sys

MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""
STARTS = ("licen", "copying", "notice", "unlicense", "copyright")
repo = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
read = lambda p: open(p, encoding="utf-8", errors="replace").read().strip()


def crates():
    """Every crate that is linked in, for either kind of computer."""
    found = {}
    for arch in ("x86_64", "aarch64"):
        m = json.loads(subprocess.check_output(["cargo", "metadata", "--offline", "--locked", "--format-version", "1",
                                                "--filter-platform", arch + "-unknown-linux-gnu"], cwd=repo))
        packages = {p["id"]: p for p in m["packages"]}
        nodes = {n["id"]: n for n in m["resolve"]["nodes"]}
        todo, seen = [i for i, p in packages.items() if p["name"] == "pogue-manager"], set()
        while todo:
            i = todo.pop()
            if i in seen:
                continue
            seen.add(i)
            todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
        found.update((i, packages[i]) for i in seen)
    return sorted(found.values(), key=lambda p: (p["name"], p["version"]))


def texts(p):
    folder = os.path.dirname(p["manifest_path"])
    files = [f for f in sorted(os.listdir(folder)) if f.lower().startswith(STARTS) and os.path.isfile(os.path.join(folder, f))]
    fonts = os.path.join(folder, "fonts")
    if os.path.isdir(fonts):
        files += ["fonts/" + f for f in sorted(os.listdir(fonts)) if f.endswith(".txt")]
    return [read(os.path.join(folder, f)) for f in files]


print(read(repo + "/NOTICE"))
print("\n\npogue-manager is under the GNU General Public License:\n\n" + read(repo + "/LICENSE"))
print("\n\nIts protocol library is under the GNU Lesser General Public License:\n\n" + read(repo + "/protocol/LICENSE"))
print("\n\nThe typeface Onest:\n\n" + read(repo + "/app/fonts/OFL.txt"))
print("\n\nParts of the Noto fonts:\n\n" + read(repo + "/app/fonts/noto/OFL.txt"))
rust = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip() + "/share/doc/rust/COPYRIGHT-library.html"
page = html.unescape(re.sub(r"<[^>]+>", "", re.sub(r"<(style|head)\b.*?</\1>", "", read(rust), flags=re.S)))
print("\n\nRust's standard library:\n\n" + re.sub(r"\n\s*\n\s*\n+", "\n\n", page).strip())
print("\n\nBuilt in are also these libraries, each under its own licence:\n")
users, bare, apache = {}, [], None
all_crates = [p for p in crates() if p["source"] or "/vendor/" in p["manifest_path"]]
for p in all_crates:
    print(f"- {p['name']} {p['version']}: {p['license'] or 'its own licence'}, {p['repository'] or 'https://crates.io/crates/' + p['name']}")
    found = texts(p)
    for t in found:
        users.setdefault(t, []).append(f"{p['name']} {p['version']}")
        if t.startswith("Apache License") and "END OF TERMS" in t:
            apache = apache or t
    if not any(len(t) > 400 for t in found):
        bare.append(p)
for p in bare:
    who = f"{p['name']} {p['version']}"
    if "MIT" in (p["license"] or ""):
        users.setdefault(f"MIT License\n\nCopyright (c) {', '.join(p['authors']) or 'the authors of ' + p['name']}\n\n{MIT}", []).append(who)
    elif "Apache-2.0" in (p["license"] or "") and apache:
        users.setdefault(apache, []).append(who)
    elif p["license"] == "CC0-1.0":
        pass  # needs neither its text nor a notice
    else:
        sys.exit(f"no licence text for {who} ({p['license']})")
for t, who in users.items():
    print("\n" + "-" * 100 + "\n" + ", ".join(who) + "\n\n" + t)
