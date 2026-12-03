#!/usr/bin/env python3
"""
Work around an Xcode 27.2 `ld` Mach-O bug where an odd `LC_DYSYMTAB.nindirectsyms`
in a 64-bit iOS dynamic library causes `LC_SYMTAB.stroff` to land on a 4-byte boundary
(not 8-byte aligned), which Xcode 27.2's own `ld` then rejects with:
  `ld: mis-aligned LINKEDIT string pool`

Safely inserts 4 zero-padding bytes before the string pool on unsigned Mach-O 64-bit
binaries when `stroff % 8 != 0` and nothing follows `stroff + strsize`, updating
`LC_SYMTAB.stroff` and `__LINKEDIT.filesize` (+ `vmsize` rounded to 16KB if needed).
"""

import struct
import sys
from pathlib import Path

MH_MAGIC_64 = 0xFEEDFACF
LC_SEGMENT_64 = 0x19
LC_SYMTAB = 0x02
LC_CODE_SIGNATURE = 0x1D
PAGE_SIZE_ARM64 = 16384


def align_macho_stroff(path: Path) -> None:
    data = bytearray(path.read_bytes())
    magic, _cpu, _sub, _ft, ncmds, _sizeofcmds, _flags, _res = struct.unpack_from("<IIIIIIII", data, 0)
    if magic != MH_MAGIC_64:
        raise RuntimeError(f"{path}: not a thin 64-bit Mach-O (magic={hex(magic)})")

    off = 32
    linkedit_cmd_off = None
    symtab_cmd_off = None
    has_codesig = False

    for _ in range(ncmds):
        cmd, cmdsize = struct.unpack_from("<II", data, off)
        if cmd == LC_SEGMENT_64:
            segname = data[off + 8 : off + 24].split(b"\x00", 1)[0]
            if segname == b"__LINKEDIT":
                linkedit_cmd_off = off
        elif cmd == LC_SYMTAB:
            symtab_cmd_off = off
        elif cmd == LC_CODE_SIGNATURE:
            has_codesig = True
        off += cmdsize

    if linkedit_cmd_off is None or symtab_cmd_off is None:
        raise RuntimeError(f"{path}: missing __LINKEDIT or LC_SYMTAB")

    symoff, nsyms, stroff, strsize = struct.unpack_from("<IIII", data, symtab_cmd_off + 8)
    pad = (8 - (stroff % 8)) % 8
    if pad == 0:
        print(f"[align-macho] {path.name}: stroff={stroff} already 8-byte aligned")
        return

    if has_codesig:
        raise RuntimeError(f"{path}: binary is already code-signed; align before signing")
    if stroff + strsize != len(data):
        raise RuntimeError(f"{path}: unexpected data after string table ({stroff + strsize} != {len(data)})")

    vmaddr, vmsize, fileoff, filesize = struct.unpack_from("<QQQQ", data, linkedit_cmd_off + 24)
    new_stroff = stroff + pad
    new_filesize = filesize + pad
    new_vmsize = vmsize
    if new_filesize > new_vmsize:
        new_vmsize = ((new_filesize + PAGE_SIZE_ARM64 - 1) // PAGE_SIZE_ARM64) * PAGE_SIZE_ARM64

    # Insert zero padding right before the string table
    data[stroff:stroff] = b"\x00" * pad

    # Update LC_SYMTAB.stroff and __LINKEDIT.vmsize / filesize
    struct.pack_into("<I", data, symtab_cmd_off + 16, new_stroff)
    struct.pack_into("<QQ", data, linkedit_cmd_off + 32, new_vmsize, fileoff)
    struct.pack_into("<Q", data, linkedit_cmd_off + 48, new_filesize)

    path.write_bytes(data)
    print(f"[align-macho] {path.name}: padded +{pad}B before stroff ({stroff} -> {new_stroff}, mod8={new_stroff % 8})")


if __name__ == "__main__":
    align_macho_stroff(Path(sys.argv[1]))
