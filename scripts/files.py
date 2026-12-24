#!/usr/bin/env python3
"""Writes app/src/files.txt, what games run on that isn't in a published list, and app/src/sizes.txt, how large the published
files are: files.py WINE-POGUE POGUE POGUE-DATA, with a checkout of each. With --check it only says whether files.txt is as it
should be."""
import os, re, struct, sys, urllib.parse, urllib.request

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
