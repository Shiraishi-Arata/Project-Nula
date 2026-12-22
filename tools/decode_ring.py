import sys
import struct

OPS = {0: 'NOP', 1: 'MOVE48', 2: 'MOVE32', 3: 'WAIT', 4: 'RUN_COMPUTE',
       5: 'RUN_TILING', 6: 'RUN_IDVS', 7: 'RUN_FRAGMENT', 8: 'RUN_FULLSCREEN',
       9: 'FINISH_TILING', 11: 'FINISH_FRAGMENT', 16: 'ADD_IMM32',
       17: 'ADD_IMM64', 18: 'CSEL32', 20: 'LOAD_MULTIPLE',
       21: 'STORE_MULTIPLE', 22: 'BRANCH', 23: 'SET_SB_ENTRY',
       24: 'PROGRESS_WAIT', 25: 'SET_EXC_HANDLER', 32: 'CALL', 33: 'JUMP',
       34: 'REQ_RESOURCE', 36: 'FLUSH_CACHE2', 37: 'SYNC_ADD32',
       38: 'SYNC_SET32', 39: 'SYNC_WAIT32', 40: 'STORE_STATE',
       41: 'PROT_REGION', 42: 'PROGRESS_STORE', 43: 'PROGRESS_LOAD',
       44: 'RUN_COMPUTE_INDIRECT', 47: 'ERROR_BARRIER', 48: 'HEAP_SET',
       49: 'HEAP_OPERATION', 50: 'TRACE_POINT', 51: 'SYNC_ADD64',
       52: 'SYNC_SET64', 53: 'SYNC_WAIT64'}


def detail(w):
    op = w >> 56
    if op == 1:
        return 'r%d = 0x%x' % ((w >> 48) & 0xff, w & 0xffffffffffff)
    if op == 2:
        return 'r%d = 0x%x' % ((w >> 48) & 0xff, w & 0xffffffff)
    if op == 3:
        return 'mask 0x%x' % ((w >> 16) & 0xffff)
    if op in (37, 38, 39):
        return 'addr r%d val r%d scope %d slot %d wait 0x%x' % (
            (w >> 40) & 0xff, (w >> 32) & 0xff, (w >> 1) & 3, (w >> 48) & 0xf,
            (w >> 16) & 0xffff)
    if op in (48,):
        return 'addr r%d' % ((w >> 40) & 0xff)
    if op == 49:
        return 'operation %d slot %d' % ((w >> 32) & 7, (w >> 48) & 0xf)
    if op == 23:
        return 'endpoint %d other %d' % (w & 0xf, (w >> 4) & 0xf)
    if op == 34:
        return 'compute %d fragment %d tiler %d idvs %d' % (
            w & 1, (w >> 1) & 1, (w >> 2) & 1, (w >> 3) & 1)
    if op == 40:
        return 'offset %d wait 0x%x state %d addr %d' % (
            w & 0xffff, (w >> 16) & 0xffff, (w >> 32) & 0xff, (w >> 40) & 0xff)
    if op == 36:
        return 'l2 %d lsc %d other %d flush_id r%d slot %d' % (
            w & 0xf, (w >> 4) & 0xf, (w >> 8) & 0xf, (w >> 40) & 0xff,
            (w >> 48) & 0xf)
    if op == 7:
        return 'tem %d tile_order %d progress %d' % (
            w & 1, (w >> 4) & 0xf, (w >> 32) & 1)
    if op == 9:
        return 'progress %d' % ((w >> 32) & 1)
    if op == 11:
        return 'incr %d wait 0x%x first r%d last r%d slot %d' % (
            w & 1, (w >> 16) & 0xffff, (w >> 40) & 0xff, (w >> 32) & 0xff,
            (w >> 48) & 0xf)
    return ''


data = open(sys.argv[1], 'rb').read()
limit = int(sys.argv[2]) if len(sys.argv) > 2 else 200
words = struct.unpack_from('<%dQ' % (len(data) // 8), data)
for i, w in enumerate(words[:limit]):
    if w == 0:
        continue
    op = w >> 56
    print('%3d %-16s 0x%016x  %s' % (i, OPS.get(op, 'OP_%d' % op), w, detail(w)))
