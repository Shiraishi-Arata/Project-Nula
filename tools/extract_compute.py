import glob, struct

OPS = {0: 'NOP', 1: 'MOVE48', 2: 'MOVE32', 3: 'WAIT', 4: 'RUN_COMPUTE',
       5: 'RUN_TILING', 6: 'RUN_IDVS', 7: 'RUN_FRAGMENT', 8: 'RUN_FULLSCREEN',
       9: 'FINISH_TILING', 11: 'FINISH_FRAGMENT', 16: 'ADD_IMM32',
       17: 'ADD_IMM64', 20: 'LOAD_MULTIPLE', 21: 'STORE_MULTIPLE',
       22: 'BRANCH', 23: 'SET_SB_ENTRY', 32: 'CALL', 33: 'JUMP',
       34: 'REQ_RESOURCE', 36: 'FLUSH_CACHE2', 48: 'HEAP_SET',
       49: 'HEAP_OPERATION', 51: 'SYNC_ADD64', 53: 'SYNC_WAIT64'}

for f in sorted(glob.glob('/tmp/malidump_*.bin')):
    b = open(f, 'rb').read()
    words = struct.unpack('<%dQ' % (len(b) // 8), b)
    for i, w in enumerate(words):
        if (w >> 56) != 4:
            continue
        print('RUN_COMPUTE in', f.split('/')[-1], 'at word', i)
        for j in range(max(0, i - 75), min(len(words), i + 8)):
            if words[j]:
                print('%5d %-14s %016x' % (j, OPS.get(words[j] >> 56,
                                                      'OP_%d' % (words[j] >> 56)),
                                          words[j]))
        raise SystemExit
print('no RUN_COMPUTE found')
