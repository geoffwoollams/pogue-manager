#!/usr/bin/env python3
"""Writes app/src/files.txt, what games run on that isn't in a published list, app/src/sizes.txt, how large the published
files are, and app/src/published.txt, the published lists and releases themselves: files.py WINE-POGUE POGUE POGUE-DATA, with a checkout of each. With --check it only says whether files.txt is as it
should be."""
import hashlib, json, os, re, struct, sys, urllib.parse, urllib.request

args = [a for a in sys.argv[1:] if a != "--check"]
if len(args) != 3:
    sys.exit(__doc__)
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(args[0], "scripts"))
import uwptool

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "app", "src")
published = uwptool.parse_downloads(open(os.path.join(args[2], "downloads.txt")).read())
here = {e["sha256"] for e in published}
out = []   # (name, version, sha256, url, member)
for name, archs in uwptool.FRAMEWORK_DOWNLOADS.items():
    for arch, (version, url, member, sha256) in archs.items():
        out.append(("framework/%s/%s" % (name, arch), version, sha256, url, member))
for key, (version, url, sha256) in uwptool.CLR_DOWNLOADS.items():
    out.append(("clr/" + key, version, sha256, url, None))
for name, (version, url, sha256) in uwptool.runtime_table().items():
    out.append((name, version, sha256, url, None))
fonts = open(os.path.join(args[1], "src", "ui", "fonts.rs")).read()
urls = re.findall(r'https://[^"]+', re.search(r"const CJK_URLS.*", fonts)[0])
out.append(("font/cjk", "1", re.search(r'CJK_SHA256: &str = "([0-9a-f]{64})"', fonts)[1], urls[0], None))
out = [o for o in out if o[2] not in here]


def size(url, member):
    if not member:
        with urllib.request.urlopen(urllib.request.Request(url, method="HEAD", headers={"User-Agent": "wine-pogue"}), timeout=60) as f:
            return int(f.headers.get("Content-Length") or 0)
    _, total = uwptool.http_range(url, 0, 0)
    tail, _ = uwptool.http_range(url, max(0, total - 65557), total - 1)
    length, at = struct.unpack("<II", tail[tail.rfind(b"PK\x05\x06") + 12:][:8])
    cd, _ = uwptool.http_range(url, at, at + length - 1)
    p = 0
    while cd[p:p + 4] == b"PK\x01\x02":
        n, e, c = struct.unpack("<HHH", cd[p + 28:p + 34])
        if cd[p + 46:p + 46 + n].decode("utf-8", "replace") == member:
            return struct.unpack("<I", cd[p + 24:p + 28])[0]
        p += 46 + n + e + c
    return 0


def first_size(sources):
    for url, member in sources:
        try:
            s = size(url, member)
            if s:
                return s
        except Exception as e:
            print("%s: %s" % (url, e), file=sys.stderr)
    return 0


def lines(sizes):
    return ["%s %s %s %s %s%s\n" % (n, v, s, sizes.get(s, "0"), u, "#" + urllib.parse.quote(m) if m else "") for n, v, s, u, m in out]


files, sizes = os.path.join(SRC, "files.txt"), os.path.join(SRC, "sizes.txt")
known = {}
for f, at in ((files, 2), (sizes, 0)):
    if os.path.exists(f):
        known.update((t[at], t[at + 1]) for t in map(str.split, open(f)) if t and t[0] != "#")
if "--check" in sys.argv:
    want = [l.split() for l in lines({})]
    have = [l.split() for l in open(files) if not l.startswith("#")]
    drop = lambda l: l[:3] + l[4:]
    sys.exit(0 if [drop(l) for l in want] == [drop(l) for l in have] else "files.txt isn't as it should be: run this without --check")
for n, v, s, u, m in out:
    if known.get(s, "0") == "0":
        known[s] = str(first_size([(u, m)]))
more = [e for e in published if not e["name"].startswith(("codec/", "electron/", "dosbox-x"))]
for e in more:
    if known.get(e["sha256"], "0") == "0":
        known[e["sha256"]] = str(first_size(e["sources"]))
with open(files, "w") as f:
    f.write("# What games run on, from its makers' own addresses: name, version, SHA-256, size, address (#member of a ZIP there).\n# Written by scripts/files.py.\n" + "".join(lines(known)))
with open(sizes, "w") as f:
    f.write("# SHA-256 and size of files in the published lists. Written by scripts/files.py.\n" + "".join(sorted({"%s %s\n" % (e["sha256"], known[e["sha256"]]) for e in more})))

# what is out now, for a desk that is never on the internet: the lists by their own checksums, and what each names. Lines of
# before stay, as a station may have those.
rust = open(os.path.join(SRC, "updates.rs")).read()
rust = rust[rust.index("SOURCES: &"):rust.index("];", rust.index("SOURCES: &"))]
places = {}
for repo, name in re.findall(r'From::(?:List|File) \{ repo: "([^"]+)", file: "([^"]+)"', rust):
    places[name] = "https://raw.githubusercontent.com/geoffwoollams/%s/main/%s" % (repo, name)


def fetched(url):
    with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "wine-pogue"}), timeout=60) as f:
        return f.read()


at = os.path.join(SRC, "published.txt")
lines_before = [l for l in open(at)] if os.path.exists(at) else []
all_lines = dict.fromkeys(l for l in lines_before if not l.startswith("#"))
for name, url in places.items():
    try:
        b = fetched(url)
    except Exception as e:
        print("%s: %s" % (url, e), file=sys.stderr)
        continue
    s = hashlib.sha256(b).hexdigest()
    all_lines["%s %s %s\n" % ("knownapps" if name == "knownapps.json" else "list/" + name, s[:12], s)] = None
for part, repo, files_there in re.findall(r'\("([^"]+)", From::Release \{ repo: "([^"]+)", files: &\[([^\]]+)\]', rust):
    try:
        r = json.loads(fetched("https://api.github.com/repos/geoffwoollams/%s/releases/latest" % repo))
        have = [a["name"] for a in r["assets"]]
        name = next(n for n in re.findall(r'"([^"]+)"', files_there) if n in have)
        s = fetched("https://github.com/geoffwoollams/%s/releases/download/%s/%s.sha256" % (repo, r["tag_name"], name)).split()[0].decode()
        if re.fullmatch("[0-9a-f]{64}", s):
            all_lines["%s %s %s\n" % (part, r["tag_name"].removeprefix("v"), s)] = None
    except Exception as e:
        print("%s: %s" % (repo, e), file=sys.stderr)
with open(at, "w") as f:
    f.write("# The published lists and releases: name, version, SHA-256. Written by scripts/files.py.\n" + "".join(all_lines))
