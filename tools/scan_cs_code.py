import glob, struct, collections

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

# CS opcodes that only appear in real command streams (not shader code).
INTEREST = {4, 5, 6, 7, 8, 9, 11, 20, 21, 23, 24, 25, 32, 33, 34, 36,
            37, 38, 39, 40, 41, 42, 43, 44, 47, 48, 49, 50, 51, 52, 53}

for f in sorted(glob.glob('/tmp/malidump_*.bin')):
    b = open(f, 'rb').read()
    words = struct.unpack('<%dQ' % (len(b) // 8), b)
    hits = collections.Counter(w >> 56 for w in words if (w >> 56) in INTEREST)
    if hits:
        print(f.split('/')[-1], len(b),
              ' '.join('%s:%d' % (OPS.get(k), v) for k, v in sorted(hits.items())))
