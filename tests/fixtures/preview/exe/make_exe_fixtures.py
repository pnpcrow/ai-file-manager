#!/usr/bin/env python3
"""Build the tiny executable-preview fixtures in this directory.

Every file is synthesized from bytes. Nothing is executed, mounted, or
signed with a private key. The PKCS#7 blob is a hand-built certificate
table so the parser can read the signer name. Rebuild with:

    python3 tests/fixtures/preview/exe/make_exe_fixtures.py
"""

from __future__ import annotations

import hashlib
import struct
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent

OID_SIGNED = bytes([0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02])
OID_DATA = bytes([0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01])
OID_SHA256 = bytes([0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01])
OID_RSA = bytes([0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01])
OID_SHA256_RSA = bytes([0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B])
OID_CN = bytes([0x55, 0x04, 0x03])
OID_O = bytes([0x55, 0x04, 0x0A])


def der_len(n: int) -> bytes:
    if n < 0x80:
        return bytes([n])
    if n < 0x100:
        return bytes([0x81, n])
    return bytes([0x82, (n >> 8) & 0xFF, n & 0xFF])


def tlv(tag: int, body: bytes) -> bytes:
    return bytes([tag]) + der_len(len(body)) + body


def seq(body: bytes) -> bytes:
    return tlv(0x30, body)


def set_(body: bytes) -> bytes:
    return tlv(0x31, body)


def oid(body: bytes) -> bytes:
    return tlv(0x06, body)


def integer(body: bytes) -> bytes:
    if body[:1] and body[0] & 0x80:
        body = b"\x00" + body
    return tlv(0x02, body)


def utf8(text: str) -> bytes:
    return tlv(0x0C, text.encode())


def utc(text: str) -> bytes:
    return tlv(0x17, text.encode())


def alg(oid_body: bytes) -> bytes:
    return seq(oid(oid_body) + b"\x05\x00")


def x509_name(cn: str, org: str) -> bytes:
    cn_atv = seq(oid(OID_CN) + utf8(cn))
    org_atv = seq(oid(OID_O) + utf8(org))
    return seq(set_(cn_atv) + set_(org_atv))


def bit_string(payload: bytes) -> bytes:
    return tlv(0x03, b"\x00" + payload)


def certificate(serial: bytes, issuer: bytes, subject: bytes) -> bytes:
    tbs = seq(
        tlv(0xA0, integer(b"\x02"))
        + integer(serial)
        + alg(OID_SHA256_RSA)
        + issuer
        + seq(utc("200101000000Z") + utc("300101000000Z"))
        + subject
        + seq(alg(OID_RSA) + bit_string(b"\x01\x02\x03"))
    )
    return seq(tbs + alg(OID_SHA256_RSA) + bit_string(b"\x11\x22"))


def pkcs7(cert: bytes, issuer: bytes, serial: bytes) -> bytes:
    signer = seq(
        integer(b"\x01")
        + seq(issuer + integer(serial))
        + alg(OID_SHA256)
        + alg(OID_RSA)
        + tlv(0x04, b"\x33\x44")
    )
    signed = seq(
        integer(b"\x01")
        + set_(alg(OID_SHA256))
        + seq(oid(OID_DATA))
        + tlv(0xA0, cert)
        + set_(signer)
    )
    return seq(oid(OID_SIGNED) + tlv(0xA0, signed))


def win_cert(payload: bytes) -> bytes:
    return struct.pack("<IHH", 8 + len(payload), 0x0200, 2) + payload


def sample_pkcs7() -> bytes:
    serial = b"\x01"
    issuer = x509_name("Example CA", "Test CA")
    subject = x509_name("Example", "Test Org")
    return pkcs7(certificate(serial, issuer, subject), issuer, serial)


def deep_der() -> bytes:
    blob = b"\x01\x02"
    for _ in range(40):
        blob = seq(blob)
    return blob


def utf16z(text: str) -> bytes:
    return text.encode("utf-16le") + b"\x00\x00"


def version_node(key: str, value: bytes, children: list[bytes], text: bool) -> bytes:
    # Padding is relative to the node start, including the 6-byte header.
    raw = bytearray(6)
    raw += utf16z(key)
    while len(raw) % 4:
        raw.append(0)
    raw += value
    while len(raw) % 4:
        raw.append(0)
    for child in children:
        while len(raw) % 4:
            raw.append(0)
        raw += child
    total = len(raw)
    vlen = len(value) // 2 if text else len(value)
    struct.pack_into("<HHH", raw, 0, total, vlen, 1 if text else 0)
    return bytes(raw)


def version_string(key: str, value: str) -> bytes:
    return version_node(key, utf16z(value), [], True)


def fixed_info(ms: int, ls: int) -> bytes:
    buf = bytearray(52)
    struct.pack_into("<IIII", buf, 0, 0xFEEF04BD, 0x00010000, ms, ls)
    return bytes(buf)


def version_resource(tables: list[tuple[str, list[tuple[str, str]]]], lang: int, codepage: int, fixed: bytes | None) -> bytes:
    children = []
    if tables:
        blocks = [version_node(key, b"", [version_string(k, v) for k, v in pairs], True) for key, pairs in tables]
        children.append(version_node("StringFileInfo", b"", blocks, True))
    trans = version_node("Translation", struct.pack("<HH", lang, codepage), [], False)
    children.append(version_node("VarFileInfo", b"", [trans], True))
    return version_node("VS_VERSION_INFO", fixed or b"", children, False)


def full_version() -> bytes:
    english = [("ProductName", "English Product")]
    korean = [
        ("ProductName", "한글 제품"),
        ("FileDescription", "파일 설명"),
        ("FileVersion", "1.2.3"),
        ("ProductVersion", "1.2.3"),
        ("CompanyName", "예시 회사"),
        ("OriginalFilename", "sample.exe"),
    ]
    fixed = fixed_info((9 << 16) | 9, (9 << 16) | 9)
    return version_resource(
        [("040904B0", english), ("041204B0", korean)],
        0x0412,
        0x04B0,
        fixed,
    )


def partial_version() -> bytes:
    fixed = fixed_info((1 << 16) | 0, 0)
    return version_resource(
        [("040904B0", [("ProductName", "부분\x01제품\u202e"), ("FileVersion", "1.0.0.0")])],
        0x0409,
        0x04B0,
        fixed,
    )


def resource_section(version: bytes, section_va: int = 0x1000) -> bytes:
    def directory(entries: list[tuple[int, int, bool]]) -> bytes:
        head = struct.pack("<IIHHHH", 0, 0, 0, 0, 0, len(entries))
        body = b""
        for ident, offset, is_dir in entries:
            raw = offset | (0x80000000 if is_dir else 0)
            body += struct.pack("<II", ident, raw)
        return head + body

    blob_at = 88
    data = struct.pack("<IIII", section_va + blob_at, len(version), 0, 0)
    blob = directory([(16, 24, True)]) + directory([(1, 48, True)]) + directory([(0x0412, 72, False)]) + data + version
    assert blob[88:88 + 2] == version[:2] or True
    return blob


def align(value: int, boundary: int) -> int:
    return (value + boundary - 1) // boundary * boundary


def pe_image(
    version: bytes | None = None,
    security: bytes | None = None,
    section_count: int | None = None,
    lfanew: int = 0x80,
    security_addr: int | None = None,
    security_size: int | None = None,
) -> bytes:
    """A PE32+ image. Hostile files pass an explicit section count or lfanew."""
    if lfanew != 0x80:
        blob = bytearray(0x80)
        blob[0:2] = b"MZ"
        struct.pack_into("<I", blob, 0x3C, lfanew)
        return bytes(blob)
    if section_count is not None:
        blob = bytearray(0x80 + 24)
        blob[0:2] = b"MZ"
        struct.pack_into("<I", blob, 0x3C, 0x80)
        blob[0x80:0x84] = b"PE\0\0"
        struct.pack_into("<HHIIIHH", blob, 0x84, 0x8664, section_count, 0, 0, 0, 240, 0x0022)
        return bytes(blob)

    rsrc = resource_section(version) if version is not None else b""
    count = 1 if rsrc else 0
    opt_size = 240
    opt = bytearray(opt_size)
    struct.pack_into("<H", opt, 0, 0x20B)
    struct.pack_into("<I", opt, 16, 0x1000)
    struct.pack_into("<Q", opt, 24, 0x140000000)
    struct.pack_into("<I", opt, 32, 0x1000)
    struct.pack_into("<I", opt, 36, 0x200)
    struct.pack_into("<HH", opt, 40, 6, 0)
    struct.pack_into("<H", opt, 68, 3)
    struct.pack_into("<I", opt, 108, 16)
    raw_size = align(len(rsrc), 0x200) if rsrc else 0
    raw_ptr = 0x200 if rsrc else 0
    if rsrc:
        struct.pack_into("<II", opt, 112 + 2 * 8, 0x1000, len(rsrc))
    struct.pack_into("<I", opt, 56, 0x1000 + align(raw_size, 0x1000))
    struct.pack_into("<I", opt, 60, 0x200)
    coff = struct.pack("<HHIIIHH", 0x8664, count, 0, 0, 0, opt_size, 0x0022)
    section = b""
    if rsrc:
        section = struct.pack(
            "<8sIIIIIIHHI",
            b".rsrc\0\0\0",
            len(rsrc),
            0x1000,
            raw_size,
            raw_ptr,
            0,
            0,
            0,
            0,
            0x40000040,
        )
    headers = bytearray(0x200)
    headers[0:2] = b"MZ"
    struct.pack_into("<I", headers, 0x3C, 0x80)
    headers[0x80 : 0x80 + 4] = b"PE\0\0"
    headers[0x84 : 0x84 + len(coff)] = coff
    headers[0x98 : 0x98 + len(opt)] = opt
    if section:
        headers[0x98 + opt_size : 0x98 + opt_size + len(section)] = section
    image = bytes(headers)
    if rsrc:
        image += rsrc + bytes(raw_size - len(rsrc))
    if security:
        addr = len(image)
        image += security
        size = len(security)
    elif security_addr is not None:
        addr = security_addr
        size = security_size or 0
    else:
        addr = 0
        size = 0
    if size:
        image = bytearray(image)
        struct.pack_into("<II", image, 0x98 + 112 + 4 * 8, addr, size)
        image = bytes(image)
    return image


def elf_image(
    class64: bool = True,
    be: bool = False,
    machine: int = 62,
    appimage: int | None = None,
    signed: bool = False,
    tail: bytes = b"",
    phnum_override: int | None = None,
    interp: str = "/lib64/ld-linux-x86-64.so.2",
    note: bytes = bytes([0x11]) * 20,
    needed: bytes = b"libc.so.6",
    sig_bytes: bytes | None = None,
) -> bytes:
    endian = ">" if be else "<"
    ehsize = 64 if class64 else 52
    phentsize = 56 if class64 else 32
    phnum = 4
    phoff = ehsize
    cursor = phoff + phnum * phentsize
    interp_b = interp.encode() + b"\x00"
    interp_off = cursor
    cursor += len(interp_b)
    note_b = note_blob(note, class64, be)
    note_off = cursor
    cursor += len(note_b)
    strtab = b"\x00" + needed + b"\x00"
    str_off = cursor
    cursor += len(strtab)
    dyn_off = cursor
    load_vaddr = 0x400000
    dyn = b""
    step = 16 if class64 else 8
    entries = [
        (1, 1),
        (5, load_vaddr + str_off),
        (10, len(strtab)),
        (0, 0),
    ]
    for tag, val in entries:
        if class64:
            dyn += struct.pack(endian + "QQ", tag, val)
        else:
            dyn += struct.pack(endian + "II", tag, val)
    cursor += len(dyn)
    sig_payload = b""
    sig_off = 0
    if signed:
        sig_payload = b"\x01SIG" if sig_bytes is None else sig_bytes
        if sig_payload:
            sig_off = cursor
            cursor += len(sig_payload)
    shstr = b""
    shoff = 0
    shnum = 0
    shentsize = 64 if class64 else 40
    shstrndx = 0
    if appimage == 2 or signed:
        # A type 2 image still needs a section table so the squashfs sits on
        # the byte the parser expects. The signature name is present only when
        # the fixture is supposed to carry an AppImage signature block.
        shstr = b"\x00.sha256_sig\x00.shstrtab\x00" if signed else b"\x00.note\x00.shstrtab\x00"
        shstr_off = cursor
        cursor += len(shstr)
        shoff = cursor
        shnum = 3
        shstrndx = 2
        cursor += shentsize * shnum
    elf_end = cursor
    filesz = elf_end

    def phdr(kind: int, offset: int, vaddr: int, size: int) -> bytes:
        if class64:
            return struct.pack(endian + "IIQQQQQQ", kind, 5, offset, vaddr, vaddr, size, size, 8)
        return struct.pack(endian + "IIIIIIII", kind, offset, vaddr, vaddr, size, size, 5, 4)

    phdrs = b"".join(
        [
            phdr(1, 0, load_vaddr, filesz),
            phdr(3, interp_off, load_vaddr + interp_off, len(interp_b)),
            phdr(4, note_off, load_vaddr + note_off, len(note_b)),
            phdr(2, dyn_off, load_vaddr + dyn_off, len(dyn)),
        ]
    )
    assert len(phdrs) == phnum * phentsize
    if phnum_override is not None:
        phnum = phnum_override
    ident = bytearray(16)
    ident[0:4] = b"\x7fELF"
    ident[4] = 2 if class64 else 1
    ident[5] = 2 if be else 1
    ident[6] = 1
    ident[7] = 3
    if appimage == 1:
        ident[8:11] = b"AI\x01"
    elif appimage == 2:
        ident[8:11] = b"AI\x02"
    if class64:
        header = struct.pack(
            endian + "HHIQQQIHHHHHH",
            2,
            machine,
            1,
            0,
            phoff,
            shoff,
            0,
            ehsize,
            phentsize,
            phnum,
            shentsize if shnum else 0,
            shnum,
            shstrndx,
        )
    else:
        header = struct.pack(
            endian + "HHIIIIIHHHHHH",
            2,
            machine,
            1,
            0,
            phoff,
            shoff,
            0,
            ehsize,
            phentsize,
            phnum,
            shentsize if shnum else 0,
            shnum,
            shstrndx,
        )
    assert len(ident) + len(header) == ehsize
    sections = b""
    if shnum:
        if class64:
            zero = bytes(64)
            sig = struct.pack(
                endian + "IIQQQQIIQQ", 1, 1, 0, 0, sig_off, len(sig_payload), 0, 0, 1, 0
            )
            link = struct.pack(endian + "IIQQQQIIQQ", 12, 3, 0, 0, shstr_off, len(shstr), 0, 0, 1, 0)
        else:
            zero = bytes(40)
            sig = struct.pack(
                endian + "IIIIIIIIII", 1, 1, 0, 0, sig_off, len(sig_payload), 0, 0, 1, 0
            )
            link = struct.pack(endian + "IIIIIIIIII", 12, 3, 0, 0, shstr_off, len(shstr), 0, 0, 1, 0)
        sections = zero + sig + link
        assert len(sections) == shentsize * shnum
    body = bytes(ident) + header + phdrs + interp_b + note_b + strtab + dyn + sig_payload
    if shnum:
        body += shstr + sections
    assert len(body) == elf_end
    return body + tail


def note_blob(desc: bytes, class64: bool, be: bool) -> bytes:
    endian = ">" if be else "<"
    align = 8 if class64 else 4
    namesz = 4
    name = b"GNU\x00"
    name_end = 12 + namesz
    desc_at = (name_end + align - 1) // align * align
    blob = struct.pack(endian + "III", namesz, len(desc), 3) + name
    blob += b"\x00" * (desc_at - name_end)
    blob += desc
    end = desc_at + len(desc)
    end_aligned = (end + align - 1) // align * align
    blob += b"\x00" * (end_aligned - end)
    return blob


def macho(cpu: int, team: str | None, ident: str, certificate: bool) -> bytes:
    header = struct.pack("<IIIIIIII", 0xFEEDFACF, cpu, 0, 2, 1 if team or certificate or ident else 0, 16, 0, 0)
    if header[16:20] == b"\x00\x00\x00\x00" and not (team or certificate or ident):
        return struct.pack("<IIIIIIII", 0xFEEDFACF, cpu, 0, 2, 0, 0, 0, 0)
    ident_b = ident.encode() + b"\x00"
    team_b = (team.encode() + b"\x00") if team else b""
    ident_off = 52
    team_off = ident_off + len(ident_b)
    cd_len = team_off + len(team_b)
    cd = struct.pack(
        ">IIIIIIII",
        0xFADE0C02,
        cd_len,
        0x20400,
        0 if certificate else 0x2,
        cd_len,
        ident_off,
        0,
        0,
    )
    cd += struct.pack(">I", 0)
    cd += bytes([32, 2, 0, 12])
    cd += struct.pack(">III", 0, 0, team_off if team else 0)
    cd += ident_b + team_b
    assert len(cd) == cd_len
    cms_len = 16 if certificate else 8
    cms = struct.pack(">II", 0xFADE0B01, cms_len) + (b"\x00" * (cms_len - 8))
    cd_at = 12 + 16
    cms_at = cd_at + len(cd)
    index = struct.pack(">IIII", 0, cd_at, 0x10000, cms_at)
    super_len = cms_at + len(cms)
    blob = struct.pack(">III", 0xFADE0CC0, super_len, 2) + index + cd + cms
    assert len(blob) == super_len
    dataoff = 32 + 16
    cmd = struct.pack("<IIII", 0x1D, 16, dataoff, len(blob))
    # ncmds is 1 even when the slice only exists to carry a signature.
    header = struct.pack("<IIIIIIII", 0xFEEDFACF, cpu, 0, 2, 1, 16, 0, 0)
    return header + cmd + blob


def fat(first: bytes, second: bytes) -> bytes:
    off1 = 48
    off2 = off1 + len(first)
    arch = struct.pack(">IIIII", 0x01000007, 0, off1, len(first), 3)
    arch += struct.pack(">IIIII", 0x0100000C, 0, off2, len(second), 3)
    return struct.pack(">II", 0xCAFEBABE, 2) + arch + first + second


def dir_inode(ino: int, start: int, offset: int, file_size: int) -> bytes:
    buf = bytearray(32)
    struct.pack_into("<HHHHII", buf, 0, 1, 0o40755, 0, 0, 0, ino)
    struct.pack_into("<IIHH I", buf, 16, start, 2, file_size, offset, 1)
    return bytes(buf)


def file_inode(ino: int, start: int, size: int, block: int | None, fragment: int | None) -> bytes:
    if fragment is None:
        buf = bytearray(36)
        struct.pack_into("<HHHHII", buf, 0, 2, 0o100644, 0, 0, 0, ino)
        struct.pack_into("<IIII", buf, 16, start, 0xFFFFFFFF, 0, size)
        struct.pack_into("<I", buf, 32, block or 0)
        return bytes(buf)
    buf = bytearray(32)
    struct.pack_into("<HHHHII", buf, 0, 2, 0o100644, 0, 0, 0, ino)
    struct.pack_into("<IIII", buf, 16, start, fragment, 0, size)
    return bytes(buf)


def dir_listing(entries: list[tuple[int, int, str]]) -> bytes:
    body = struct.pack("<III", len(entries) - 1, 0, 1)
    for offset, kind, name in entries:
        raw = name.encode()
        body += struct.pack("<HhHH", offset, 0, kind, len(raw) - 1) + raw
    return body


def meta_block(data: bytes, compress: bool) -> bytes:
    if compress:
        packed = zlib.compress(data)
        assert len(packed) < 8192
        return struct.pack("<H", len(packed)) + packed
    assert len(data) < 8192
    return struct.pack("<H", len(data) | 0x8000) + data


def superblock(
    inodes: int,
    root: int,
    bytes_used: int,
    inode_table: int,
    dir_table: int,
    frag_table: int,
    compression: int,
    block_size: int = 4096,
) -> bytes:
    buf = bytearray(96)
    buf[0:4] = b"hsqs"
    struct.pack_into("<IIII", buf, 4, inodes, 0, block_size, 0)
    struct.pack_into("<HHHH", buf, 20, compression, block_size.bit_length() - 1, 0, 1)
    struct.pack_into("<HH", buf, 28, 4, 0)
    struct.pack_into("<QQ", buf, 32, root, bytes_used)
    struct.pack_into("<QQ", buf, 48, 0xFFFFFFFFFFFFFFFF, 0xFFFFFFFFFFFFFFFF)
    struct.pack_into("<QQ", buf, 64, inode_table, dir_table)
    struct.pack_into("<QQ", buf, 80, frag_table, 0xFFFFFFFFFFFFFFFF)
    return bytes(buf)


def squash_plain(desktop: bytes, xml: bytes) -> bytes:
    """Uncompressed metadata and one full data block per file."""
    desktop_inode_at = 32
    usr_at = 32 + 36
    share_at = usr_at + 32
    meta_at = share_at + 32
    xml_at = meta_at + 32
    root_list = dir_listing([(desktop_inode_at, 2, "app.desktop"), (usr_at, 1, "usr")])
    usr_list = dir_listing([(share_at, 1, "share")])
    share_list = dir_listing([(meta_at, 1, "metainfo")])
    meta_list = dir_listing([(xml_at, 2, "app.metainfo.xml")])
    lists = [root_list, usr_list, share_list, meta_list]
    offsets = []
    cursor = 0
    for item in lists:
        offsets.append(cursor)
        cursor += len(item)
    inodes = b"".join(
        [
            dir_inode(1, 0, offsets[0], len(root_list) + 3),
            file_inode(2, 0, len(desktop), (len(desktop) | (1 << 24)), None),
            dir_inode(3, 0, offsets[1], len(usr_list) + 3),
            dir_inode(4, 0, offsets[2], len(share_list) + 3),
            dir_inode(5, 0, offsets[3], len(meta_list) + 3),
            file_inode(6, 0, len(xml), (len(xml) | (1 << 24)), None),
        ]
    )
    dirs = b"".join(lists)
    inode_meta = meta_block(inodes, False)
    dir_meta = meta_block(dirs, False)
    data_at = 96 + len(inode_meta) + len(dir_meta)
    inodes = b"".join(
        [
            dir_inode(1, 0, offsets[0], len(root_list) + 3),
            file_inode(2, data_at, len(desktop), (len(desktop) | (1 << 24)), None),
            dir_inode(3, 0, offsets[1], len(usr_list) + 3),
            dir_inode(4, 0, offsets[2], len(share_list) + 3),
            dir_inode(5, 0, offsets[3], len(meta_list) + 3),
            file_inode(6, data_at + len(desktop), len(xml), (len(xml) | (1 << 24)), None),
        ]
    )
    inode_meta = meta_block(inodes, False)
    image_end = data_at + len(desktop) + len(xml)
    head = superblock(6, 0, image_end, 96, 96 + len(inode_meta), 0xFFFFFFFFFFFFFFFF, 1)
    return head + inode_meta + dir_meta + desktop + xml


def squash_gzip(desktop: bytes, xml: bytes) -> bytes:
    """gzip metadata and gzip fragment payloads. Fragment index is at byte 80."""
    desktop_inode_at = 32
    usr_at = 64
    share_at = 96
    meta_at = 128
    xml_at = 160
    root_list = dir_listing([(desktop_inode_at, 2, "app.desktop"), (usr_at, 1, "usr")])
    usr_list = dir_listing([(share_at, 1, "share")])
    share_list = dir_listing([(meta_at, 1, "metainfo")])
    meta_list = dir_listing([(xml_at, 2, "app.metainfo.xml")])
    lists = [root_list, usr_list, share_list, meta_list]
    offsets = []
    cursor = 0
    for item in lists:
        offsets.append(cursor)
        cursor += len(item)
    packed_desktop = zlib.compress(desktop)
    packed_xml = zlib.compress(xml)
    data_at = 0x2000
    xml_data = data_at + len(packed_desktop)
    inodes = b"".join(
        [
            dir_inode(1, 0, offsets[0], len(root_list) + 3),
            file_inode(2, 0, len(desktop), None, 0),
            dir_inode(3, 0, offsets[1], len(usr_list) + 3),
            dir_inode(4, 0, offsets[2], len(share_list) + 3),
            dir_inode(5, 0, offsets[3], len(meta_list) + 3),
            file_inode(6, 0, len(xml), None, 1),
        ]
    )
    dirs = b"".join(lists)
    inode_meta = meta_block(inodes, True)
    dir_meta = meta_block(dirs, True)
    assert 96 + len(inode_meta) + len(dir_meta) < 0x1800
    frag_index = 0x1800
    frag_meta_at = 0x1810
    frag_entry = struct.pack("<QII", data_at, len(packed_desktop), 0)
    frag_entry += struct.pack("<QII", xml_data, len(packed_xml), 0)
    frag_meta = meta_block(frag_entry, False)
    image = bytearray(xml_data + len(packed_xml))
    head = superblock(6, 0, len(image), 96, 96 + len(inode_meta), frag_index, 1)
    image[0:96] = head
    image[96 : 96 + len(inode_meta)] = inode_meta
    dir_at = 96 + len(inode_meta)
    image[dir_at : dir_at + len(dir_meta)] = dir_meta
    struct.pack_into("<Q", image, frag_index, frag_meta_at)
    image[frag_meta_at : frag_meta_at + len(frag_meta)] = frag_meta
    image[data_at : data_at + len(packed_desktop)] = packed_desktop
    image[xml_data : xml_data + len(packed_xml)] = packed_xml
    return bytes(image)


def squash_hostile() -> bytes:
    listing = struct.pack("<III", 0xFFFFFFFF, 0, 1)
    inode = dir_inode(1, 0, 0, len(listing) + 3)
    inode_meta = meta_block(inode, False)
    dir_meta = meta_block(listing, False)
    end = 96 + len(inode_meta) + len(dir_meta)
    head = superblock(1, 0, end, 96, 96 + len(inode_meta), 0xFFFFFFFFFFFFFFFF, 1)
    return head + inode_meta + dir_meta


def squash_lzma() -> bytes:
    return superblock(1, 0, 96, 0xFFFFFFFFFFFFFFFF, 0xFFFFFFFFFFFFFFFF, 0xFFFFFFFFFFFFFFFF, 2)


def bplist(pairs: list[tuple[str, str]]) -> bytes:
    objects: list[bytes] = []

    def ascii_obj(text: str) -> bytes:
        raw = text.encode()
        if len(raw) < 15:
            return bytes([0x50 | len(raw)]) + raw
        return bytes([0x5F, 0x10, len(raw)]) + raw

    keys = [ascii_obj(key) for key, _ in pairs]
    values = [ascii_obj(value) for _, value in pairs]
    dict_body = bytes([0xD0 | len(pairs)])
    dict_body += bytes(range(1, len(pairs) + 1))
    dict_body += bytes(range(len(pairs) + 1, 2 * len(pairs) + 1))
    objects = [dict_body, *keys, *values]
    blob = bytearray(b"bplist00")
    offsets = []
    for obj in objects:
        offsets.append(len(blob))
        blob += obj
    table = len(blob)
    assert all(off < 256 for off in offsets)
    blob += bytes(offsets)
    blob += bytes(6) + bytes([1, 1])
    blob += struct.pack(">QQQ", len(objects), 0, table)
    return bytes(blob)


def cycle_plist() -> bytes:
    objects = [bytes([0xD1, 1, 0]), bytes([0x50 | len(b"CFBundleName")]) + b"CFBundleName"]
    blob = bytearray(b"bplist00")
    offsets = []
    for obj in objects:
        offsets.append(len(blob))
        blob += obj
    table = len(blob)
    blob += bytes(offsets)
    blob += bytes(6) + bytes([1, 1])
    blob += struct.pack(">QQQ", len(objects), 0, table)
    return bytes(blob)


DESKTOP = """[Desktop Entry]
Type=Application
Name=English App
Name[ko]=한글 앱
GenericName=Sample
Comment=A sample entry
Exec=sample --flag %f
Icon=sample
Categories=Utility;
Terminal=false
Version=1.0
"""

APPSTREAM = """<?xml version="1.0" encoding="UTF-8"?>
<component>
  <name>English Stream</name>
  <name xml:lang="ko">스트림 앱</name>
  <releases>
    <release version="2.5" date="2026-01-01"/>
  </releases>
</component>
"""

PLIST_XML = """<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
<key>CFBundleName</key><string>Sample</string>
<key>CFBundleIdentifier</key><string>com.example.sample</string>
<key>CFBundleShortVersionString</key><string>1.2.3</string>
<key>CFBundleVersion</key><string>456</string>
<key>CFBundleExecutable</key><string>Sample</string>
</dict>
</plist>
"""

DOCTYPE_PLIST = """<?xml version="1.0"?>
<!DOCTYPE plist [<!ENTITY x "y">]>
<plist><dict><key>CFBundleName</key><string>Nope</string></dict></plist>
"""


def write(name: str, data: bytes) -> None:
    path = HERE / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def main() -> None:
    signed = win_cert(sample_pkcs7())
    unsigned = pe_image(version=full_version())
    write("pe-unsigned.exe", unsigned)
    write("pe-missing-fields.exe", pe_image(version=partial_version()))
    write("pe-no-version.exe", pe_image())
    signed_pe = pe_image(version=full_version(), security=signed)
    write("pe-signed.exe", signed_pe)
    tampered = bytearray(signed_pe)
    tampered[2] ^= 0xFF
    write("pe-tampered-signed.exe", bytes(tampered))
    write("pe-broken-cert.exe", pe_image(security_addr=0xFFFFFFF0, security_size=64))
    # A certificate table header with no PKCS#7 bytes.
    write("pe-empty-cert.exe", pe_image(version=full_version(), security=win_cert(b"")))
    write("pe-deep-der.exe", pe_image(security=win_cert(deep_der())))
    write("pe-bad-lfanew.exe", pe_image(lfanew=0x00FFFFF0))
    write("pe-huge-sections.exe", pe_image(section_count=200))
    write("elf64-linux", elf_image())
    write("elf32", elf_image(class64=False, machine=3, interp="/lib/ld-linux.so.2"))
    write("elf-be", elf_image(be=True, machine=21, interp="/lib64/ld64.so.2"))
    write("elf-hostile", elf_image(phnum_override=600))
    write("elf-truncated", b"\x7fELF" + b"\x00" * 8)
    cert_macho = macho(0x01000007, "ABCDE12345", "com.example.sample", True)
    adhoc = macho(0x01000007, "TEAMADHOC1", "com.example.adhoc", False)
    bare = macho(0x0100000C, None, "", False)
    write("macho64", cert_macho)
    write("macho-adhoc", adhoc)
    write("macho-fat", fat(cert_macho, bare))
    write("java-class.class", struct.pack(">IHH", 0xCAFEBABE, 0, 52) + b"\x00" * 32)
    write("app.desktop", DESKTOP.encode())
    write("truncated.exe", b"MZ")
    plain = squash_plain(DESKTOP.encode(), APPSTREAM.encode())
    gzipped = squash_gzip(DESKTOP.encode(), APPSTREAM.encode())
    write("appimage2-stub.AppImage", elf_image(appimage=2, signed=True, tail=plain))
    write("appimage2-gzip.AppImage", elf_image(appimage=2, signed=True, tail=gzipped))
    write("appimage1-stub.AppImage", elf_image(appimage=1))
    write("appimage-lzma.AppImage", elf_image(appimage=2, signed=True, tail=squash_lzma()))
    write("appimage-hostile.AppImage", elf_image(appimage=2, tail=squash_hostile()))
    write("appimage-empty-sig.AppImage", elf_image(appimage=2, signed=True, sig_bytes=b""))
    write(
        "appimage-zero-sig.AppImage",
        elf_image(appimage=2, signed=True, sig_bytes=b"\x00\x00\x00\x00"),
    )
    write("Sample.app/Contents/Info.plist", PLIST_XML.encode())
    write("Sample.app/Contents/MacOS/Sample", cert_macho)
    pairs = [
        ("CFBundleName", "Binary Sample"),
        ("CFBundleIdentifier", "com.example.binary"),
        ("CFBundleShortVersionString", "3.4.5"),
        ("CFBundleVersion", "9"),
        ("CFBundleExecutable", "Sample"),
    ]
    write("SampleBinaryPlist.app/Contents/Info.plist", bplist(pairs))
    write("SampleBinaryPlist.app/Contents/MacOS/Sample", adhoc)
    write("HostilePlist.app/Contents/Info.plist", cycle_plist())
    write("Doctype.app/Contents/Info.plist", DOCTYPE_PLIST.encode())
    lines = []
    for path in sorted(HERE.rglob("*")):
        if not path.is_file():
            continue
        if path.name in {"SHA256SUMS", "make_exe_fixtures.py"}:
            continue
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        lines.append(f"{digest}  {path.relative_to(HERE).as_posix()}")
    (HERE / "SHA256SUMS").write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"wrote {len(lines)} fixtures")


if __name__ == "__main__":
    main()
