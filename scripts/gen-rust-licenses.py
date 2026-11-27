#!/usr/bin/env python3
"""Writes THIRD_PARTY_LICENSES_RUST.txt: every Rust crate linked into the release
program, with its licence expression and the full licence and NOTICE texts from the
crate's own source package.

Usage (from the repository root, after `cargo fetch`):
    python3 scripts/gen-rust-licenses.py          # write the file
    python3 scripts/gen-rust-licenses.py --check  # exit 1 if the file is out of date

Which crates: the normal (non-dev, non-build) dependencies of ai-file-manager for each
release target, as `cargo metadata --filter-platform` resolves them. Proc-macro crates
are listed because the code they generate is compiled in; their own dependencies run
only at build time and are not followed. Needs only Python 3 and cargo.

A crate whose package ships no licence file gets, in this order: the licence files
from its upstream repository, cached in scripts/license-texts/upstream by
fetch-upstream-licenses.py; and, when those are missing or only say which licence
applies, the SPDX standard text from scripts/license-texts with a note saying so.
"""
import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "THIRD_PARTY_LICENSES_RUST.txt"
TARGETS = [
    "x86_64-pc-windows-msvc",
    "x86_64-pc-windows-gnu",
    "aarch64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
]
LICENSE_FILE = re.compile(r"^(LICEN[SC]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE|AUTHORS)([-_.].*)?$", re.I)
COPYLEFT = re.compile(r"\b(A?GPL|LGPL|MPL|EPL|CDDL|EUPL|OSL|CC-BY-SA)", re.I)
TEXTS = Path(__file__).resolve().parent / "license-texts"
UPSTREAM = TEXTS / "upstream"


def lock_digest():
    # Line endings normalised so a Windows checkout gives the same digest.
    data = (ROOT / "Cargo.lock").read_bytes().replace(b"\r\n", b"\n")
    return hashlib.sha256(data).hexdigest()


def metadata(target):
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target],
        cwd=ROOT, check=True, capture_output=True, text=True,
    ).stdout
    return json.loads(out)


def linked(meta):
    pkgs = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = meta["resolve"]["root"]
    seen, todo = set(), [root]
    while todo:
        pid = todo.pop()
        if pid in seen:
            continue
        seen.add(pid)
        p = pkgs[pid]
        if pid != root and any("proc-macro" in t["kind"] for t in p["targets"]):
            continue  # Runs in the compiler; its dependencies are not linked.
        for dep in nodes[pid]["deps"]:
            if any(k["kind"] is None for k in dep["dep_kinds"]):
                todo.append(dep["pkg"])
    seen.discard(root)
    return [pkgs[i] for i in seen]


def license_files(pkg):
    d = Path(pkg["manifest_path"]).parent
    files = [f for f in sorted(d.iterdir()) if f.is_file() and LICENSE_FILE.match(f.name)]
    for sub in sorted(x for x in d.iterdir() if x.is_dir()):
        for f in sorted(sub.iterdir()):
            if not f.is_file():
                continue
            # A licence folder (enum-map's LICENSES/), or font licences (epaint_default_fonts).
            if sub.name.lower() in ("license", "licenses") or (
                f.suffix == ".txt" and re.search(r"licen[sc]e|^OFL|^UFL|^Hack-", f.name, re.I)
            ):
                files.append(f)
    if pkg.get("license_file"):
        f = d / pkg["license_file"]
        if f.is_file() and f not in files:
            files.append(f)
    return d, files


# Marks a file that is an actual licence text, not just a note on which licence applies.
LICENCE_TEXT = re.compile(r"Permission is hereby granted|Apache License|Boost Software License|provided 'as-is'")
STANDARD_NOTE = ("Note: the package has no licence file, so the SPDX standard text is included; "
                 "copyright holders are taken from Cargo.toml authors.")


def upstream_texts(name, ver):
    """Licence files fetched from the crate's repository by fetch-upstream-licenses.py."""
    d = UPSTREAM / f"{name}-{ver}"
    if not d.is_dir():
        return []
    where = (d / "SOURCE").read_text(encoding="utf-8").splitlines()[0]
    return [(f"{f.name}: from the upstream repository, {where}",
             f.read_text(encoding="utf-8").replace("\r\n", "\n").rstrip())
            for f in sorted(d.iterdir()) if f.name != "SOURCE"]


def fallback_texts(pkg):
    """Standard texts (scripts/license-texts) for a crate that ships no licence file."""
    ids = re.findall(r"[A-Za-z0-9.\-]+", pkg.get("license") or "")
    holders = ", ".join(pkg.get("authors") or []) or f"the {pkg['name']} authors"
    return [(i, (TEXTS / f"{i}.txt").read_text(encoding="utf-8")
             .replace("{copyright}", holders).replace("{crate}", f"{pkg['name']} {pkg['version']}"))
            for i in ids if (TEXTS / f"{i}.txt").is_file()]


def render():
    crates = {}
    for t in TARGETS:
        for p in linked(metadata(t)):
            key = (p["name"], p["version"])
            entry = crates.setdefault(key, {"pkg": p, "targets": []})
            entry["targets"].append(t)
    lines = [
        "Rust libraries in AI File Manager",
        "=================================",
        "",
        "The program is built with the Rust crates below. Each one is used under its own",
        "licence; the full licence texts (and NOTICE files) follow, as shipped in each",
        "crate's source package. Where a crate offers a choice of licences (\"OR\"), every",
        "text it ships is included. For a crate whose package has no licence file, the",
        "files from its upstream repository are used; where the repository has no licence",
        "text either, the SPDX standard text is included and the section says so.",
        "",
        f"Generated by scripts/gen-rust-licenses.py from Cargo.lock sha256 {lock_digest()}",
        f"Targets: {', '.join(TARGETS)}",
        f"Crates: {len(crates)}",
        "",
    ]
    for (name, ver), e in sorted(crates.items()):
        p = e["pkg"]
        macro = " (proc-macro)" if any("proc-macro" in t["kind"] for t in p["targets"]) else ""
        lines.append(f"- {name} {ver}{macro}: {p.get('license') or 'see licence file'}")
    weak = [(n, v, e["pkg"]) for (n, v), e in sorted(crates.items())
            if COPYLEFT.search(e["pkg"].get("license") or "")]
    if weak:
        lines += ["", "Copyleft-licensed crates (used unmodified; their source code is available at",
                  "the addresses below and on crates.io):"]
        for n, v, p in weak:
            lines.append(f"- {n} {v} ({p.get('license')}): {p.get('repository') or ''} "
                         f"https://crates.io/crates/{n}/{v}".replace("  ", " "))
    # Collect every crate's texts first, so a text shipped word for word by several
    # crates (the Apache License 2.0, mostly) is printed once and referred to by name.
    problems, sections = [], []
    for (name, ver), e in sorted(crates.items()):
        p = e["pkg"]
        d, files = license_files(p)
        head = ["", "=" * 78, f"{name} {ver}", "=" * 78,
                f"License: {p.get('license') or '(licence file only)'}"]
        if p.get("repository"):
            head.append(f"Source: {p['repository']}")
        if p.get("authors"):
            head.append(f"Authors: {', '.join(p['authors'])}")
        if len(e["targets"]) < len(TARGETS):
            head.append(f"Only on: {', '.join(e['targets'])}")
        texts = [(f.relative_to(d).as_posix(),
                  f.read_text(encoding="utf-8", errors="replace").replace("\r\n", "\n").rstrip())
                 for f in files]
        if not any(f.parent == d or f.parent.name.lower() in ("license", "licenses") for f in files):
            upstream = upstream_texts(name, ver)
            real = any(LICENCE_TEXT.search(t) for _, t in upstream)
            if real:
                head.append("Note: the crate package has no licence file; the licence files below "
                            "come from its upstream repository (cached in scripts/license-texts/upstream).")
            elif upstream:
                head.append("Note: the crate package has no licence file; its upstream repository's "
                            "licence file (below) says which licence applies but carries no licence text.")
            fallback = []
            if not real:
                fallback = [(f"{spdx}: SPDX standard text", t.rstrip()) for spdx, t in fallback_texts(p)]
                head.append(STANDARD_NOTE if p.get("authors") else STANDARD_NOTE.replace(
                    "taken from Cargo.toml authors.",
                    f"taken from Cargo.toml authors (none listed, so 'the {name} authors')."))
            if not fallback and not upstream and not texts:
                problems.append(f"{name} {ver}: no licence file and no standard text for {p.get('license')!r}")
            texts = upstream + fallback + texts
        sections.append((head, texts))
    counts = {}
    for _, texts in sections:
        for _, t in texts:
            counts[t] = counts.get(t, 0) + 1
    shared = {}
    for _, texts in sections:
        for _, t in texts:
            if counts[t] > 1 and len(t) > 1500 and t not in shared:
                shared[t] = f"[S{len(shared) + 1}]"
    for head, texts in sections:
        lines += head
        for label, t in texts:
            if t in shared:
                lines += ["", f"--- {label}: the full text is shared text {shared[t]} at the end of this file ---"]
            else:
                lines += ["", f"--- {label} ---", "", t]
    lines += ["", "", "#" * 78, "Shared licence texts", "#" * 78,
              "Texts that several crates above ship word for word, printed once each."]
    for t, sid in shared.items():
        first = next((ln.strip() for ln in t.splitlines() if ln.strip()), "")
        lines += ["", "=" * 78, f"{sid} {first}", "=" * 78, "", t]
    return "\n".join(lines) + "\n", crates, problems


def main():
    text, crates, problems = render()
    for p in problems:
        print("warning:", p, file=sys.stderr)
    copyleft = sorted(f"{n} {v}: {e['pkg'].get('license')}" for (n, v), e in crates.items()
                      if COPYLEFT.search(e["pkg"].get("license") or ""))
    print(f"{len(crates)} crates; copyleft-tagged expressions: {len(copyleft)}", file=sys.stderr)
    for c in copyleft:
        print("  " + c, file=sys.stderr)
    if "--check" in sys.argv:
        same = OUT.is_file() and OUT.read_text(encoding="utf-8").replace("\r\n", "\n") == text
        print("in sync" if same else f"{OUT.name} is out of date: run scripts/gen-rust-licenses.py",
              file=sys.stderr)
        sys.exit(0 if same else 1)
    OUT.write_text(text, encoding="utf-8", newline="\n")
    print(f"wrote {OUT.name} ({len(text.encode())} bytes)", file=sys.stderr)


if __name__ == "__main__":
    main()
