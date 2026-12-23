#!/usr/bin/env python3
"""Scan malidump mapping files for PanVK subqueue-context and tiler-context
descriptors, and print their decoded fields.

Usage: scan_dumps.py [dump-dir]   (default /tmp)
"""
import glob, struct, sys

def u32(b, o): return struct.unpack_from('<I', b, o)[0]
def u64(b, o): return struct.unpack_from('<Q', b, o)[0]
def is_gpu_va(v): return (v >> 32) == 0x5f and v != 0

def scan(paths):
    seen_ctx = set()
    seen_td = set()
    for path in paths:
        b = open(path, 'rb').read()
        # Subqueue context: 0x70 == 1, 0x74 == 0x1000000, pointers in GPU VA.
        for off in range(0, len(b) - 0x78 + 1, 8):
            if u32(b, off + 0x70) != 1 or u32(b, off + 0x74) != 0x1000000:
                continue
            syncobjs = u64(b, off)
            if not is_gpu_va(syncobjs):
                continue
            key = (syncobjs, u64(b, off + 0x30))
            if key in seen_ctx:
                continue
            seen_ctx.add(key)
            print(f'SUBQUEUE {path} off 0x{off:x}')
            print(f'  syncobjs  0x{syncobjs:x}  iter_sb {u32(b, off+8)}  last_error 0x{u32(b, off+12):x}')
            print(f'  reg_dump  0x{u64(b, off+16):x}')
            print(f'  desc ring {{syncobj 0x{u64(b, off+24):x}, ptr 0x{u64(b, off+32):x}, pos {u32(b, off+40)}}}')
            print(f'  tiler heap 0x{u64(b, off+48):x}  geom 0x{u64(b, off+56):x}')
            print(f'  oq_chain 0x{u64(b, off+64):x}:0x{u64(b, off+72):x}  td_count {u32(b, off+0x70-4)}')
        # Tiler context: 128 bytes, private state word0 == 1 at word 24.
        for off in range(0, len(b) - 128 + 1, 64):
            w = [u32(b, off + 4 * i) for i in range(32)]
            if w[24] != 1:
                continue
            heap = w[6] | (w[7] << 32)
            geom = w[8] | (w[9] << 32)
            if not is_gpu_va(heap):
                continue
            key = (heap, geom)
            if key in seen_td:
                continue
            seen_td.add(key)
            pl = w[0] | (w[1] << 32)
            comp_top = w[10] | (w[11] << 32)
            comp_bot = w[12] | (w[13] << 32)
            print(f'TILER   {path} off 0x{off:x}')
            print(f'  polygon list 0x{pl:x}  hierarchy 0x{w[2] & 0x1fff:x}  w2 0x{w[2]:08x}')
            print(f'  fb {w[3] & 0xffff} x {w[3] >> 16} (minus one)  layer w4 0x{w[4]:08x}')
            print(f'  heap 0x{heap:x}  geom 0x{geom:x} (size {(geom & 0xfff) << 12})')
            print(f'  completed top 0x{comp_top:x} bottom 0x{comp_bot:x}')
            print(f'  private state words 24..31: {[hex(x) for x in w[24:32]]}')

if __name__ == '__main__':
    d = sys.argv[1] if len(sys.argv) > 1 else '/tmp'
    files = sorted(glob.glob(d + '/malidump_*.bin'))
    print(f'{len(files)} dump files')
    scan(files)
