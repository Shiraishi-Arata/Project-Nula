# Capturing the reference command stream

The CS ring and init streams are ordinary `/dev/mali0` mappings of the
owning process. `/proc/<pid>/mem` cannot read them from outside (Yama
ptrace scope), so `tools/malidump.c` dumps them from inside the process
via `LD_PRELOAD`, and `tools/decode_ring.py` decodes the 64-bit CS words.

Usage in the chroot:

```sh
gcc -shared -fPIC -o /tmp/libmalidump.so /tmp/malidump.c -lpthread
MALIDUMP_DELAY=5 LD_PRELOAD=/tmp/libmalidump.so glmark2-wayland -b :duration=10
python3 decode_ring.py /tmp/malidump_<pid>_<off>_<addr>.bin 3000
```

## Observed sequence around RUN_FRAGMENT (glmark2, PanVK on kbase v10)

```
MOVE32            r68 = 0x800
SET_EXC_HANDLER
LOAD_MULTIPLE
ADD_IMM64
WAIT              mask 0x2
WAIT              mask 0x1
SYNC_WAIT64
MOVE48            r66 = 0x0
MOVE32            r68 = 0x0
SET_EXC_HANDLER
RUN_FRAGMENT      tem 0 tile_order 0
MOVE48            r70 = 0x1
MOVE32            r60 = 0x1        <- tile buffer descriptor is a small value
LOAD_MULTIPLE
WAIT              mask 0x1
ADD_IMM64
LOAD_MULTIPLE
WAIT              mask 0x1
...
WAIT              mask 0x8
SET_SB_ENTRY      endpoint 3 other 0
LOAD_MULTIPLE
WAIT              mask 0x1
FINISH_FRAGMENT   incr 0 wait 0x80 first r76 last r78 slot 3
```

Key observations:

- `RUN_FRAGMENT` is issued *before* `r60` is written; the tile buffer
  descriptor is programmed afterwards for the next job.
- `FINISH_FRAGMENT` loads the chunk range into r76/r78 with
  `LOAD_MULTIPLE` from a register-indirect address and waits on mask 0x80.
- The stream uses the scoreboard iterator slots 3..7 (`SET_SB_ENTRY`),
  branch loops and `LOAD_MULTIPLE`/`STORE_MULTIPLE` register windows
  extensively - the full init protocol is much larger than a few moves.
- `HEAP_OPERATION` precedes the tiler work in the vertex/tiler stream.
