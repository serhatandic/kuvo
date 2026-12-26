"""Check the actual Windows setup and launcher after linking, on either processor."""
from pathlib import Path
from struct import unpack_from
import sys


def check(path):
    data = path.read_bytes()
    pe, = unpack_from("<I", data, 60)
    count, = unpack_from("<H", data, pe + 6)
    size, = unpack_from("<H", data, pe + 20)
    header = pe + 24
    if data[pe:pe+4] != b"PE\0\0" or data[header:header+2] != b"\x0b\x02":
        sys.exit(f"{path}: expected PE32+")

    def directory(index):
        rva, = unpack_from("<I", data, header + 112 + 8 * index)
        return offset(rva)

    def offset(rva):
        for section in range(count):
            start, length, raw = unpack_from("<III", data, header + size + 40 * section + 12)
            if start <= rva < start + length:
                return raw + rva - start
        sys.exit(f"{path}: unmapped RVA {rva:#x}")

    # IMAGE_LOAD_CONFIG_DIRECTORY64.DependentLoadFlags, then the import names.
    flags, = unpack_from("<H", data, directory(10) + 78)
    if flags != 0x800:
        sys.exit(f"{path}: expected System32 for dependencies, got {flags:#x}")
    imports = directory(1)
    restricted = False
    while True:
        name, = unpack_from("<I", data, imports + 12)
        if not name:
            break
        dll = data[offset(name):offset(name) + 64].split(b"\0", 1)[0].lower()
        if dll.startswith((b"vcruntime", b"msvcp")):
            sys.exit(f"{path}: expected the static runtime, got {dll!r}")
        lookup, = unpack_from("<I", data, imports)
        slot = offset(lookup)
        while True:
            symbol, = unpack_from("<Q", data, slot)
            if not symbol:
                break
            if symbol < 1 << 63 and data.startswith(b"SetDefaultDllDirectories\0", offset(symbol) + 2):
                restricted = True
            slot += 8
        imports += 20
    if not restricted:
        sys.exit(f"{path}: missing SetDefaultDllDirectories")


for filename in sys.argv[1:]:
    check(Path(filename))
