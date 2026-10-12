"""Fail if a PE has base relocations on thread-local offsets.

Some GNU ld versions emit HIGHLOW base relocs for TLS (SECREL) offsets. The DLL
then works only at its preferred base; once Windows rebases it, every
thread_local access points into unmapped memory and Noita crashes.
"""

import struct
import sys

path = sys.argv[1]
d = open(path, "rb").read()
pe = struct.unpack_from("<I", d, 0x3C)[0]
nsec, = struct.unpack_from("<H", d, pe + 6)
opt_size, = struct.unpack_from("<H", d, pe + 20)
opt = pe + 24
print(f"{path}: linker version {d[opt + 2]}.{d[opt + 3]}")  # GNU ld: 2.x, lld: 14.0
secs = [struct.unpack_from("<8sIIII", d, opt + opt_size + i * 40) for i in range(nsec)]


def off(rva):
    for _, vsize, va, rsize, raw in secs:
        if va <= rva < va + max(vsize, rsize):
            return raw + rva - va
    raise ValueError(hex(rva))


tls_rva, = struct.unpack_from("<I", d, opt + 96 + 9 * 8)
if not tls_rva:
    print(f"{path}: no TLS directory")
    sys.exit(0)
start, end = struct.unpack_from("<II", d, off(tls_rva))
tls_size = end - start

reloc_rva, reloc_size = struct.unpack_from("<II", d, opt + 96 + 5 * 8)
o, stop, bad = off(reloc_rva), off(reloc_rva) + reloc_size, []
while o < stop:
    page, block = struct.unpack_from("<II", d, o)
    if block == 0:
        break
    for i in range((block - 8) // 2):
        entry, = struct.unpack_from("<H", d, o + 8 + 2 * i)
        if entry >> 12 == 3:  # IMAGE_REL_BASED_HIGHLOW
            target = page + (entry & 0xFFF)
            if struct.unpack_from("<I", d, off(target))[0] < tls_size:
                bad.append(target)
    o += block

if bad:
    print(f"{path}: {len(bad)} base relocs on TLS offsets (first at rva {bad[0]:#x}); broken linker")
    sys.exit(1)
print(f"{path}: TLS relocs ok")
