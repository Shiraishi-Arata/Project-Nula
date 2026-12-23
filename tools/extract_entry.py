import struct, sys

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
    if op == 48:
        return 'addr r%d' % ((w >> 40) & 0xff)
    if op == 49:
        return 'operation %d slot %d' % ((w >> 32) & 7, (w >> 48) & 0xf)
    if op == 23:
        return 'endpoint %d other %d' % (w & 0xf, (w >> 4) & 0xf)
    if op == 34:
        return 'compute %d fragment %d tiler %d idvs %d' % (
            w & 1, (w >> 1) & 1, (w >> 2) & 1, (w >> 3) & 1)
    if op == 9:
        return 'progress %d' % ((w >> 32) & 1)
    if op == 11:
        return 'incr %d wait 0x%x first r%d last r%d slot %d' % (
            w & 1, (w >> 16) & 0xffff, (w >> 40) & 0xff, (w >> 32) & 0xff,
            (w >> 48) & 0xf)
    if op == 8:
        return 'flags 0x%x progress %d dcd r%d' % (
            w & 0xffffffff, (w >> 32) & 1, (w >> 40) & 0xff)
    if op == 7:
        return 'tem %d tile_order %d progress %d' % (
            w & 1, (w >> 4) & 0xf, (w >> 32) & 1)
    return ''

path = sys.argv[1]
maxw = int(sys.argv[2]) if len(sys.argv) > 2 else 2
b = open(path, 'rb').read()
RING_BYTES = 0x10000
words = struct.unpack('<%dQ' % (RING_BYTES // 8), b[:RING_BYTES])
out = []
found = 0
for i, w in enumerate(words):
    if (w >> 56) not in (6, 8):
        continue
    found += 1
    if found > maxw:
        break
    out.append('=== RUN at word %d op %d' % (i, w >> 56))
    for j in range(max(0, i - 90), min(len(words), i + 30)):
        if words[j]:
            out.append('%5d %-15s 0x%016x %s' % (
                j, OPS.get(words[j] >> 56, 'OP_%d' % (words[j] >> 56)),
                words[j], detail(words[j])))
    out.append('')
open('/tmp/entry_decode.txt', 'w').write('\n'.join(out) + '\n')
print('runs found', found, 'written', len(out))
