#!/usr/bin/env python3
"""Fetches licence files from the upstream repository of each linked crate whose
crates.io package ships none, and caches them in scripts/license-texts/upstream/
so gen-rust-licenses.py stays offline and reproducible.

Usage (from the repository root, needs network): python3 scripts/fetch-upstream-licenses.py

For each crate it tries the version tag first (<name>-<ver>, <name>-v<ver>, v<ver>,
<ver>, frameworks-<ver>), then the default branch, and in each the crate's folder (crates/<name>,
framework-crates/<name>, <name>) before the repository root. Only GitHub repositories
are supported; everything is read over public HTTPS from raw.githubusercontent.com.
"""
import importlib.util
import json
import re
import sys
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("gen", HERE / "gen-rust-licenses.py")
gen = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gen)

NAMES = ["LICENSE-MIT", "LICENSE-APACHE", "LICENSE-ZLIB", "LICENSE-MIT.txt", "LICENSE-APACHE.txt",
         "LICENSE-ZLIB.txt", "LICENSE-MIT.md", "LICENSE-APACHE.md", "LICENSE-ZLIB.md", "LICENSE",
         "LICENSE.txt", "LICENSE.md", "LICENCE", "COPYING", "NOTICE"]


def get(url):
    try:
        with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "gen-rust-licenses"}), timeout=20) as r:
            return r.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as e:
        if e.code == 404:
            return None
        raise


def default_branch(owner, repo):
    data = get(f"https://api.github.com/repos/{owner}/{repo}")
    return json.loads(data)["default_branch"] if data else None


def fetch(pkg):
    m = re.match(r"https?://github\.com/([^/]+)/([^/#?]+?)(?:\.git)?(?:/|$)", pkg.get("repository") or "")
    if not m:
        return None, []
    owner, repo = m.groups()
    name, ver = pkg["name"], pkg["version"]
    # objc2 tags its framework crates together as frameworks-<ver>.
    refs = [f"{name}-{ver}", f"{name}-v{ver}", f"v{ver}", ver, f"frameworks-{ver}"]
    branch = default_branch(owner, repo)
    if branch:
        refs.append(branch)
    for ref in refs:
        for folder in [f"crates/{name}/", f"framework-crates/{name}/", f"{name}/", ""]:
            found = []
            for n in NAMES:
                url = f"https://raw.githubusercontent.com/{owner}/{repo}/{ref}/{folder}{n}"
                text = get(url)
                if text is not None and len(text) > 200:
                    found.append((n, url, text))
            if found:
                return f"https://github.com/{owner}/{repo} at {ref}{(' in ' + folder.rstrip('/')) if folder else ''}", found
    return None, []


def main():
    crates = {}
    for t in gen.TARGETS:
        for p in gen.linked(gen.metadata(t)):
            crates[(p["name"], p["version"])] = p
    got = missing = 0
    for (name, ver), p in sorted(crates.items()):
        d, files = gen.license_files(p)
        if any(f.parent == d or f.parent.name.lower() in ("license", "licenses") for f in files):
            continue
        out = HERE / "license-texts" / "upstream" / f"{name}-{ver}"
        where, found = fetch(p)
        if not found:
            missing += 1
            print(f"{name} {ver}: nothing upstream", file=sys.stderr)
            continue
        out.mkdir(parents=True, exist_ok=True)
        for old in out.iterdir():
            old.unlink()
        for n, url, text in found:
            (out / n).write_text(text.replace("\r\n", "\n"), encoding="utf-8", newline="\n")
        (out / "SOURCE").write_text(
            where + "\n" + "".join(f"{n}: {url}\n" for n, url, _ in found), encoding="utf-8", newline="\n")
        got += 1
        print(f"{name} {ver}: {where}: {', '.join(n for n, _, _ in found)}", file=sys.stderr)
    print(f"{got} crates fetched, {missing} without upstream licence files", file=sys.stderr)


if __name__ == "__main__":
    main()
