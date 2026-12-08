#!/usr/bin/env python3
"""Rebuild the tiny preview fixtures in this directory.

The files are the formats Quick Look could open at 3174d7c (png, jpeg, gif,
webp, bmp, ico, wav, mp3 header, zip, txt, pdf) plus the formats later
previews added (apng, animated webp, svg, mp4, webm, ogg, flac, 7z). Each
file stays a few kilobytes. Symlinks and junctions are not created: make
those on the Windows PC inside the test root.

`folder-empty` is a directory with no files. Git does not store an empty
directory, so this script creates it. `folder-few` holds two text files.

Requires: Python 3. ffmpeg and 7z are used for the media and the 7z archive.
"""

from __future__ import annotations

import hashlib
import shutil
import struct
import subprocess
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent


def chunk(kind: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(kind + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", crc)


def png(width: int, height: int, pixel: bytes, color_type: int) -> bytes:
    raw = bytearray()
    row = bytes(pixel) * width
    for _ in range(height):
        raw.append(0)
        raw.extend(row)
    ihdr = struct.pack(">IIBBBBB", width, height, 8, color_type, 0, 0, 0)
    body = chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw))) + chunk(b"IEND", b"")
    return b"\x89PNG\r\n\x1a\n" + body


def png_rgb(width: int, height: int, rgb: bytes) -> bytes:
    return png(width, height, rgb, 2)


def png_rgba(width: int, height: int, rgba: bytes) -> bytes:
    # An ICO that embeds a PNG must be 32-bit RGBA. The image crate rejects RGB.
    return png(width, height, rgba, 6)


def apng_two_frames() -> bytes:
    """1x1, two frames. Same layout as the picture_frames tests."""
    width, height, count = 1, 1, 2
    raw = bytes([0, 255, 0, 0])
    compressed = zlib.compress(raw)
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    actl = struct.pack(">II", count, 0)

    def fctl(seq: int) -> bytes:
        return struct.pack(">IIIIIHHBB", seq, width, height, 0, 0, 10, 100, 1, 0)

    parts = [b"\x89PNG\r\n\x1a\n", chunk(b"IHDR", ihdr), chunk(b"acTL", actl)]
    parts.append(chunk(b"fcTL", fctl(0)))
    parts.append(chunk(b"IDAT", compressed))
    fdat = struct.pack(">I", 1) + compressed
    parts.append(chunk(b"fcTL", fctl(1)))
    parts.append(chunk(b"fdAT", fdat))
    parts.append(chunk(b"IEND", b""))
    return b"".join(parts)


def bmp_1x1() -> bytes:
    pixel = b"\x00\x00\xff\x00"  # B, G, R, pad
    info = struct.pack("<IiiHHIIiiII", 40, 1, 1, 1, 24, 0, len(pixel), 0, 0, 0, 0)
    off = 14 + len(info)
    header = struct.pack("<2sIHHI", b"BM", off + len(pixel), 0, 0, off)
    return header + info + pixel


def ico_with(png: bytes) -> bytes:
    entry = struct.pack("<BBBBHHII", 1, 1, 0, 0, 1, 32, len(png), 6 + 16)
    return struct.pack("<HHH", 0, 1, 1) + entry + png


def wav_pcm() -> bytes:
    rate, channels, bits = 8000, 1, 16
    samples = [0, 2000, -2000, 0] * 8
    data = b"".join(struct.pack("<h", sample) for sample in samples)
    block = channels * bits // 8
    fmt = struct.pack("<HHIIHH", 1, channels, rate, rate * block, block, bits)
    return b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVEfmt " + struct.pack("<I", 16) + fmt + b"data" + struct.pack("<I", len(data)) + data


def pdf_hi() -> bytes:
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
        b"<< /Length 43 >>\nstream\nBT /F1 12 Tf 20 100 Td (Hi) Tj ET\nendstream",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ]
    out = bytearray(b"%PDF-1.4\n")
    offsets = [0]
    for index, body in enumerate(objects, start=1):
        offsets.append(len(out))
        out += f"{index} 0 obj\n".encode() + body + b"\nendobj\n"
    xref = len(out)
    out += f"xref\n0 {len(offsets)}\n".encode()
    out += b"0000000000 65535 f \n"
    for offset in offsets[1:]:
        out += f"{offset:010d} 00000 n \n".encode()
    out += f"trailer\n<< /Size {len(offsets)} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
    return bytes(out)


def run(cmd: list[str]) -> None:
    subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)


def ffmpeg(*args: str) -> None:
    tool = shutil.which("ffmpeg")
    if tool is None:
        raise SystemExit("ffmpeg is not on PATH")
    run([tool, "-y", "-hide_banner", "-loglevel", "error", *args])


def write(name: str, data: bytes) -> None:
    (HERE / name).write_bytes(data)


def main() -> None:
    write("still.png", png_rgb(1, 1, b"\xff\x00\x00"))
    write("still.bmp", bmp_1x1())
    write("still.ico", ico_with(png_rgba(1, 1, b"\x00\x00\xff\xff")))
    # The app classifies APNG by the .png extension, the same as at 3174d7c.
    write("anim.png", apng_two_frames())
    stale = HERE / "anim.apng"
    if stale.exists():
        stale.unlink()
    write("mark.svg", b'<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="red"/></svg>\n')
    write("tone.wav", wav_pcm())
    write("note.txt", b"preview\n")
    write("note.pdf", pdf_hi())
    import zipfile

    with zipfile.ZipFile(HERE / "pack.zip", "w", compression=zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("hello.txt", "hi\n")

    few = HERE / "folder-few"
    few.mkdir(exist_ok=True)
    (few / "a.txt").write_text("a\n", encoding="utf-8")
    (few / "b.txt").write_text("b\n", encoding="utf-8")
    empty = HERE / "folder-empty"
    empty.mkdir(exist_ok=True)
    for child in empty.iterdir():
        raise SystemExit(f"{child} is inside folder-empty")

    ffmpeg("-f", "lavfi", "-i", "color=c=red:s=8x8", "-frames:v", "1", str(HERE / "still.jpg"))
    ffmpeg("-f", "lavfi", "-i", "color=c=red:s=8x8:d=0.2", "-f", "lavfi", "-i", "color=c=blue:s=8x8:d=0.2", "-filter_complex", "[0][1]concat=n=2:v=1", "-loop", "0", str(HERE / "anim.gif"))
    ffmpeg("-f", "lavfi", "-i", "color=c=green:s=8x8", "-frames:v", "1", "-c:v", "libwebp", str(HERE / "still.webp"))
    ffmpeg("-f", "lavfi", "-i", "color=c=red:s=8x8:r=5:d=0.4", "-c:v", "libwebp", "-loop", "0", "-an", str(HERE / "anim.webp"))
    ffmpeg("-f", "lavfi", "-i", "color=c=black:s=16x16:d=0.2", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-an", str(HERE / "clip.mp4"))
    ffmpeg("-f", "lavfi", "-i", "color=c=navy:s=16x16:d=0.2", "-c:v", "libvpx", "-b:v", "20k", "-an", str(HERE / "clip.webm"))
    ffmpeg("-f", "lavfi", "-i", "sine=frequency=440:duration=0.1:sample_rate=8000", "-c:a", "libmp3lame", "-b:a", "32k", str(HERE / "tone.mp3"))
    ffmpeg("-f", "lavfi", "-i", "sine=frequency=440:duration=0.1:sample_rate=8000", "-c:a", "flac", str(HERE / "tone.flac"))
    ffmpeg("-f", "lavfi", "-i", "sine=frequency=440:duration=0.1:sample_rate=8000", "-c:a", "libvorbis", "-q:a", "1", str(HERE / "tone.ogg"))

    seven = shutil.which("7z") or shutil.which("7zz")
    if seven is None:
        raise SystemExit("7z is not on PATH")
    staging = HERE / "_7z_src"
    if staging.exists():
        shutil.rmtree(staging)
    staging.mkdir()
    (staging / "hello.txt").write_text("hi\n", encoding="utf-8")
    archive = HERE / "pack.7z"
    if archive.exists():
        archive.unlink()
    run([seven, "a", "-mx=9", str(archive), str(staging / "hello.txt")])
    shutil.rmtree(staging)

    lines = []
    total = 0
    for path in sorted(HERE.rglob("*")):
        if not path.is_file() or path.name in {"make_fixtures.py", "SHA256SUMS"}:
            continue
        if path.name.startswith("_"):
            continue
        data = path.read_bytes()
        total += len(data)
        digest = hashlib.sha256(data).hexdigest()
        rel = path.relative_to(HERE).as_posix()
        lines.append(f"{digest}  {rel}")
    (HERE / "SHA256SUMS").write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"{len(lines)} files, {total} bytes")
    if total > 1_000_000:
        raise SystemExit(f"fixtures are {total} bytes, over the 1MB budget")


if __name__ == "__main__":
    main()
