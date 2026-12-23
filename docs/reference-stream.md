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

## Fragment SR payload (registers r0..r55) before RUN_FRAGMENT

Decoded from the same ring (`MALIDUMP_DELAY` high enough to catch a job).
Values are the last write to each register before `RUN_FRAGMENT`:

```
r0  = 0x5ffe170304      r24 = 0x5ffe1703c0
r4  = 0x5ffe170384      r32 = 0x0
r8  = 0xfe170f90        r33 = 0x540c
r9  = 0x5f000006        r34 = 0x1
r12 = 0xfe170fc0        r35 = 0x0
r13 = 0x5f00000a        r36 = 0x0
r16 = 0x5ffffe9c40      r37 = 0x0
r18 = 0x5ffffe9c80      r38 = 0xff000
r20 = 0x5ffffe9cc0      r40 = 0x5ffe170483   (FBD pointer)
r48 = 0x4              r42 = 0x0            (bbox min)
r50 = 0x5ffe170f81      r43 = 0x25f031f      (bbox max)
r52 = 0x5ffe171020      r44 = 0x0
r56 = 0x470008         r45 = 0x3f800000
r57 = 0x850003         r58 = 0xffffff
```

Notes:

- `r40` is the FBD pointer. Its low bits are the `Framebuffer pointer`
  descriptor encoding (type, render-target count, address >> 6), not a
  plain address.
- `r42`/`r43` are the bounding box, `r44`/`r45` the tile-enable-map pointer
  and row stride.
- The payload mixes pointers to descriptor memory (r0, r4, r8:r9, r12:r13,
  r16..r20, r24, r50, r52) with small scalar configuration values.
- The staging registers are written by plain moves and by
  `LOAD_MULTIPLE` windows from the subqueue context (r90:r91), then
  `RUN_FRAGMENT` is issued.

## The reference init stream (HEAP_SET)

Captured at startup (dump delay 2 s) from the init CS buffer of the
running driver. The heap hand-off is:

```
104 REQ_RESOURCE      tiler=1 idvs=1
160 MOVE48            r90 = 0x5ffffe6380   <- subqueue context
161 SET_SB_ENTRY      endpoint 3 other 0
162 MOVE48            r66 = 0x6000000000   <- tiler heap context
163 HEAP_SET          addr r66
```

This is the sequence Nula emits too - same heap context address
(0x6000000000), same subqueue-context register, same scoreboard entry.
The difference is that in the reference it retires. Two details differ
from Nula's stream and are worth testing next:

- the heap address lives in r66, not in the unpreserved pair;
- the resource request declares tiler *and* idvs.

The buffer also begins with non-instruction header words (an embedded
job descriptor), so the init stream is more than a raw instruction list.

## RUN_FULLSCREEN belongs to the vertex/tiler queue

`cmd_run_fullscreen()` in PanVK gets its CS builder with
`panvk_get_cs_builder(cmdbuf, PANVK_SUBQUEUE_VERTEX_TILER)` and calls
`panvk_instr_begin_work()` for *both* the vertex/tiler and the fragment
subqueues. The fullscreen draw is a VT-queue operation: the VT queue
generates the fullscreen polygon list, and the fragment queue then runs the
fragment job that consumes it.

Nula currently writes `RUN_FULLSCREEN` into the fragment ring (CSI 1) and
then waits for the fragment job to complete. With no VT work there is no
polygon list, so the tiler has nothing to feed the fragment queue and
`FINISH_FRAGMENT` never completes (`extract` stops at the final `SYNC_ADD`).

Next: split the submission - `RUN_FULLSCREEN` (with the IDVS tiler flags,
DCD and FBD pointers) on the VT queue, then the fragment job on the fragment
queue, with the heap-operation bracketing and cross-queue sync between them.

## IDVS descriptor tables

The captured sway fullscreen stream sets IDVS SR descriptor pointers before
RUN_FULLSCREEN:

```
r4:r5   = SRT_2   shader resource table
r8:r9   = FAU_0   embedded constants
r12:r13 = FAU_2
r20:r21 = SPD_2   shader program descriptor
r66     = DCD pointer (RUN_FULLSCREEN's DCD field is this register number)
r42:r43 = scissor box
r56     = tiler flags (view mask 1)
```

Nula has no SRT/SPD tables at all, and previously wrote the DCD into r8 (FAU_0).
Without a valid SPD the IDVS/tiler stage cannot run its shader, so the tiler
publishes no tile descriptor and the fragment job can never complete.  Next
milestone: build the SRT/FAU/SPD descriptors for the fragment program.

## Reference tiler context, decoded with our own genxml

`nula unpack "Tiler Context"` on the descriptor at IDVS TILER_CTX from the
sway dump gives:

```
Polygon List       = 0x20060000fca00
Hierarchy Mask     = 0xfe
First provoking vertex = 1
FB Width / Height  = 0x17 / 0x17   (24x24)
Heap               = 0x5ffff9b000
Geometry buffer size = 0x10   (64 KiB)
Geometry buffer    = 0x5ffff9c  (address >> 12)
Private state.Word0 = 1
```

Correction: the `Polygon List` value is not driver-written.  PanVK resets it
to 0 before the run (`cs_move64_to(b, cs_scratch_reg64(b, 0), 0)` in
`panvk_vX_cmd_draw.c`) and the tiler itself updates words 0:1 while it
processes, so the odd value is firmware state, not a layout error in our
genxml.  Heap, geometry buffer and private state decode to sane values and
match what Nula stores.

## The post-RUN tiler loop (decoded with `nula unpack`)

Around the fullscreen run the reference does:

```
ADD_IMM32  Source=r56  Destination=r68   ; r68 = r68 + r56  (save tiler flags)
MOVE32     r56 = 0x1000000
RUN_FULLSCREEN
ADD_IMM32  Source=r68  Destination=r56   ; r56 = r56 + r68
FINISH_TILING
LOAD_MULTIPLE base=r66 mask=0x7 address=r90   ; r66..r72 = ctx[0..6]
MOVE48     r70 = 0x1
WAIT       mask 0x1
ADD_IMM32  Source=r68  Destination=r69  imm=-3
BRANCH     condition=3 value=r69 offset=2
SYNC_ADD64 ...                          ; publish per-slot completion
BRANCH ...
```

`LOAD_MULTIPLE` reads seven 64-bit words from the subqueue context - the
sync objects, the register dump address, the descriptor-ring sync object and
pointer. The loop then polls those words and publishes sync values per slot.

This is why the loop cannot be copied blindly: it interprets the subqueue
context with PanVK's private layout (sync object array, descriptor ring
bookkeeping), which Nula does not model yet.  Reproducing the loop therefore
requires implementing that context layout first.

## Where the replayed loop stalls

With the loop replayed, VT extract stops at 656 (`extract=656/1032`), which
is 96 bytes into the copied loop - the BRANCH after
`ADD_IMM32 r69 = r69 + r68 - 5`.  Register `r69` is one of the seven words
loaded from the subqueue context, i.e. `render.desc_ringbuf.syncobj`, and
`r68` is `reg_dump_addr`.  The branch is waiting for the descriptor-ring sync
object to reach a value the tiler is supposed to publish.

So the stall is a *symptom*: the loop is doing exactly what it should while
the tiler produces no descriptors.  Supplying more scoreboard signals cannot
help; the tiler launch itself is the remaining problem.

## Reference subqueue context, read from the sway dump

The context r90 points at (0x5ffffe6380, inside the dumped mapping):

```
0x00 syncobjs             0x5ffff9a000
0x08 iter_sb+last_error   0x3            (iter_sb = 3, last_error = 0)
0x10 reg_dump_addr        0x5ffffe6300
0x18 desc_ringbuf.syncobj 0x5ffff9a0c0
0x20 desc_ringbuf.ptr     0x5fffe19000
0x28 desc_ringbuf.pos     0
0x30 tiler_heap           0x5ffff9b000
0x38 geom_buf             0x5ffff9c010   (address | 64 KiB >> 12)
0x40..0x68                0
0x70                      0x0100000000000001
0x78                      0
```

Nula now writes every field except the descriptor ring addresses (which are
its own BOs) and `iter_sb`, which was 0 and is now 3 to match.

## In-flight group comparison (Nula vs live PanVK)

Captured while a PanVK client (glmark2-wayland) is actively rendering:

```
PanVK (in flight): GroupID 0, CSG NR 4, prio 12, Run State 1,
                   C_EP 1/4, F_EP 0/4, T_EP 1/4, Idle N
                   insert 0x3de900, extract 0x3de748, Active 1, Doorbell 5
Nula  (in flight): GroupID 0, CSG NR 0, prio 10, Run State 1,
                   C_EP 0/4, F_EP 4/4, T_EP 1/4, Idle Y
                   insert = extract = 0x2d8, Active 1, Doorbell 1
```

Both have Run State 1 and a tiler endpoint allocated (T_EP 1/4), so the
CSG assignment and tiler endpoint grant are normal in Nula.  The differences
are transient: PanVK has work pending (insert > extract, Idle N) and holds a
compute endpoint, while Nula holds the four fragment endpoints and is idle by
the time of the dump.

Conclusion: the kernel-visible launch path is not the problem - the tiler is
assigned to Nula's group.  The failure is in how the tiler interprets the job
(tiler context / primitive state).

## Note on populating ctx+0x30 with the arena template

The descriptor-arena template at 0xa60..0xab8 (0x5fff9a0a00, 0x5fff9a0981,
0x5fff9a0944, 0x5ffffe9b00, 0x5fff9a0000, 0x5fff9a09b0) is what the reference
ring copies into the IDVS SR registers r4, r8, r12 and r20 - and that copy is
already replayed by Nula's stream.

It is not subqueue-context data: the reference context bytes at 0x40..0x68
are zero (read from the sway dump), and only 0x70 holds {1, 0x1000000}, which
Nula already writes.  Copying the template into ctx+0x40 would diverge from
the reference, so it is not done.

Forced capture of the descriptor ring at 0x5fffe19000 (the pointer seen in
the sway context) from a glmark client returns 512 KiB that gzip to 543
bytes - entirely zero.  The ring address is per-process, so the sway value
does not identify another process ring; each process context must be
read for its own desc_ringbuf.ptr before capturing.

Two-pass check: the glmark client context has exactly the same values as
sway (desc_ringbuf.ptr 0x5fffe19000, pos 0, tiler_heap 0x5ffff9b000, geom
0x5ffff9c010), so the address was right.  The 512 KiB at that address was
still all zero at capture time: the descriptor ring was drained when we
sampled it.  Catching TILER_CONTEXT entries needs a capture while the
fragment queue is behind the tiler (during heavy tiling), not at an idle
instant.

Repeated sampling: with MALIDUMP_REPEAT=40/MALIDUMP_INTERVAL=120 during a 10 s
glmark run, all 40 captures of the 512 KiB descriptor ring (at
0x5fffe19000) gzip to 543 bytes - every one is all zero.  The VT and FRAG
contexts both point at that same ring (COMPUTE has none), so the address is
right; either the firmware clears entries as it consumes them or the
pointer is an alias whose writes land elsewhere.  A faster sampling burst
around a heavy frame is needed to catch an entry.

High-frequency burst: 300 samples of 64 KiB at 5 ms intervals during a 10 s
glmark run are also all zero (every gzip <= 600 bytes).  So the descriptor
ring at 0x5fffe19000 never holds CPU-visible entries, even at millisecond
resolution - the entries are either cleared immediately by the firmware or
written through a path that does not land in this CPU mapping.

## The VT queue's completion sync never fires on its own

Re-running the IDVS stream with the fragment queue disabled (`NULA_NO_FRAG`)
shows `done=0` with `extract=840/640`: the firmware fetched the whole VT
stream but the final `SYNC_ADD32` did not execute.  Every earlier `done=1`
came from the fragment queue's own sync add, which masked this.  A minimal
VT entry (vertex SRT, REQ_RESOURCE, HEAP_SET, tiler context, DCD,
RUN_IDVS, sync - no reference waits or heap operations) does complete
(`done=1 extract=336/336`), so RUN_IDVS itself retires, but the vertex
shader still never executes: a global-address canary store (slot 0,
address from FAU, staging registers from FAU) never reaches its buffer,
with or without a 1 s delay.  Also fixed here: the tiler-context bind was
`MOVE48 r40 = addr` followed by `MOVE32 r41 = 0`, zeroing the upper half
of the 64-bit address.

## IDVS engages but never produces tiler output

Following the TSD lead: PanVK always binds a `Local Storage` descriptor
at `TSD_0` (IDVS SR24).  Without it our `RUN_IDVS` entry retires
immediately; with it the entry stalls right after RUN (`done=0`,
`extract=272/352`) in some runs, and completes in others (`352/352`),
with subqueue-context `last_error = 0` either way.  Adding the
`HEAP_OPERATION Vertex/Tiler Started`, the index buffer (Buffer
descriptor at SR54, `INDEX_BUFFER_SIZE` 6) and INDEX/INSTANCE counts
makes the entry complete again (`472/472`) - but the vertex shader still
leaves no trace: canary stores from the VS (global access, message slot
0 and 2, absolute FAU address and LEA_BUF address) never reach the
buffer, and the polygon list stays zero.

## PanVK's kbase ioctl set vs Nula's

Captured with `ioctldump` on a working `vulkaninfo` run (PanVK) and on
`nula rendertest`:

- Both do: version check (52), SET_FLAGS (1), MEM_EXEC_INIT (38),
  MEM_JIT_INIT (14), CS_GET_GLB_IFACE (51), CS_TILER_HEAP_INIT (48),
  CS_QUEUE_GROUP_CREATE (58), CS_QUEUE_REGISTER (36), CS_QUEUE_BIND (39),
  CS_QUEUE_KICK (37), CS_QUEUE_TERMINATE (41), CS_TILER_HEAP_TERM (49),
  CS_QUEUE_GROUP_TERMINATE (43).
- PanVK additionally uses MEM_ALLOC_EX (59) instead of MEM_ALLOC (5),
  and MEM_SYNC (15) for cache maintenance (we do CPU cache ops).
- The kernel negotiates the queue-group-create layout: PanVK's request
  was 112 bytes, ours 40; both are accepted (kbase compat layouts).

So the missing tiler launch is not a missing kbase ioctl - the device
setup is equivalent.

## Live PanVK context capture (working glmark run under malidump)

Ran glmark2-wayland in the chroot through zink/PanVK with the malidump
LD_PRELOAD (37 mappings captured, glmark score 301).  Scanning the dumps
with `tools/scan_dumps.py` finds the VT subqueue context at
`0x5ffffe6000 + 0x380`:

```
syncobjs  0x5ffff9a000   iter_sb 6   last_error 0
reg_dump  0x5ffffe6300
desc ring {syncobj 0x5ffff9a0c0, ptr 0x5fffe19000, pos 0}
tiler heap 0x5ffff9b000   geom 0x5ffff9c010
td_count 1, 0x70 flags 0x1000000
```

The layout is exactly what Nula stores (`iter_sb` is a rotating value
from `cs_next_iter_sb`, not a constant).  Locating tiler contexts by the
heap pointer (`0x5ffff9b000`) in the `0x5ffe170000` mapping at +0x400:

```
polygon list 0x000e00600d3d0500  hierarchy mask 0xfe
fb 800x600 (minus one)           heap 0x5ffff9b000  geom 0x5ffff9c010
completed top == bottom         private state word0 0x5c
```

So the driver-written fields of PanVK's tiler context match ours, and
the private state is firmware-written - Nula must leave it zero.  Two
fixes resulted: `build_tiler_context` no longer pre-sets private state
word 0 to 1 (that value came from a mid-processing capture), and the
subqueue `reg_dump_addr` now has its own page instead of aliasing the
SRT.  Neither fix makes Nula's tiler launch: a full IDVS run still shows
polygon list and completed top/bottom zero with last_error 0.

## The VT ring cannot be sampled from the CPU

Force-dumping the live VT ring (`0x5fffe19000`, 512 KiB) during a
working glmark run with `MALIDUMP_FORCE_ADDR`, a full-ring busy loop
(10000 samples, 0 ms interval) and a nonzero filter captured **zero**
entries.  A control run at the sync array (`0x5ffff9a000`) captured
files on every sample, so the mechanism works; the ring is simply never
nonzero when the CPU looks.  The firmware consumes and clears entries
between our reads.

## Live subqueue context, fully decoded

The 0x100-byte context at `0x5ffffe6000 + 0x380` of a working PanVK run
(pid 8731):

```
+0x00 syncobjs 0x5ffff9a000  iter_sb 7  last_error 0
+0x10 reg_dump 0x5ffffe6300
+0x18 desc ring {syncobj 0x5ffff9a0c0, ptr 0x5fffe19000, pos 0}
+0x30 tiler heap 0x5ffff9b000  geom 0x5ffff9c010
+0x40 oq chain, ts chains: all zero
+0x70 td_count 1, flags 0x1000000
+0x80.. all zero (no progress address, no cond-render flag)
```

Every field matches Nula's context except `iter_sb`, which is a
rotating runtime value (`cs_next_iter_sb`).  So the missing tiler-launch
state is not in the subqueue context, the tiler context, or the kbase
ioctl set - it has to be in the CS instruction sequencing itself.

## Live PanVK CS rings: entries CALL into a GPU-only code BO

The three CS rings can be captured at kick time by hooking
CS_QUEUE_KICK in the ioctldump preload and copying the ring before it
returns (the kick argument equals the CS_QUEUE_REGISTER address:
`0x5ffffd6000`, `0x5ffffc3000`, `0x5ffffb0000`, 64 KiB each in this run).
Note that `0x5fffe19000` is the *render descriptor ring* (TILER_CONTEXT
descriptors), not the CS ring - which is why it always reads zero.

A VT entry decodes as:

```
SET_SB_ENTRY(3,0)
REQ_RESOURCE tiler=1 idvs=1
MOVE48 r90 = subqueue ctx
MOVE48 r92 = heap ctx ; HEAP_SET r92
MOVE32 r94 = flush id ; FLUSH_CACHE2 ; WAIT 0x1
MOVE48 r92 = code BO ; MOVE32 r94 = length ; CALL
MOVE48 r92 = syncobj ; WAIT 0xff ; MOVE48 r94 = 1 ; SYNC_ADD64
ERROR_BARRIER
```

The draw code itself - RUN_IDVS/RUN_FULLSCREEN, the heap operations, the
SR register setup - lives in a separate code BO invoked by CALL
(`0x5ffea51000`, `0x5ffee68000`, ...).  Those mappings are GPU-only: CPU
captures return zero bytes, the same region that never yielded data.
There is no CPU-visible copy of PanVK's RUN code; obtaining one would
require rebuilding panvk with instrumentation.

Also notable: no HEAP_OPERATION instruction appears in the ring entries
(op 49 absent) - the kbase heap operations are emitted inside the
CALLed code, not in the ring wrapper.

## PanVK's VT draw code is CPU-readable after all

Correcting the earlier "GPU-only" conclusion: the draw code that the
ring `CALL`s into is an ordinary readable mapping.  The normal malidump
pass of a working run contains it at `0x5ffe160000`, `0x5ffe170000`,
`0x5ffea60000`, ... (64 KiB each).  Scanning those dumps with
`tools/scan_cs_code.py` finds RUN_IDVS/RUN_FRAGMENT/FINISH_TILING/
FINISH_FRAGMENT/SET_EXC_HANDLER/HEAP_OPERATION - the real draw streams.
The `0x5ffee00000` that always captured zero bytes was a different
mapping.

Decoding the first RUN_IDVS (`tools/extract_entry.py`, window -90..+30)
gives the complete PanVK IDVS sequence:

```
MOVE48 r24 = TSD_0      MOVE48 r40 = tiler ctx  MOVE48 r66 = 0
MOVE32 r68 = 0xfe      MOVE32 r69 = 0x257031f  MOVE32 r71 = 0
LOAD_MULTIPLE ... WAIT ... STORE_MULTIPLE x3 (tiler descriptor template)
MOVE32 r66 = 1 ; MOVE32 r67 = 0x1000000 ; STORE_MULTIPLE to ctx+0x70
wait loop on scoreboard endpoints 3..7 (SET_SB_ENTRY after each WAIT)
HEAP_OPERATION operation 0 slot 0            (Vertex/Tiler Started)
MOVE48 r50 = blend desc ; r8:r9 = FAU_0 ; r12:r13 = FAU_2
MOVE48 r0 = SRT_0 ; r16 = SPD_0 ; r18 = SPD_1 ; r4 = SRT_2 ; r20 = SPD_2
MOVE32 r56 = 0x470008  r48 = 4  r57 = 0x850003  r58 = 0xffffff  r38 = 0xff000
MOVE48 r52 = ZSD
MOVE32 r42/r43 = scissor ; r44/r45 = depth clamp
MOVE32 r32 = 0 (global attribute offset) ; r33..r37 = index/instance counts
RUN_IDVS
FINISH_TILING
wait loop + SYNC_ADD64 per endpoint (the internal sync increments)
```

This is essentially the sequence Nula emits, which explains why replaying
it verbatim changed nothing - the difference is not in these instructions.

Position SPD at `0x5ffffe9c40`: `80000138 00003800 00001700 00008000`
(Type Shader, Stage Vertex, warp limit 1, 32 regs/thread, preload
0x3800, binary `0x800000001700`).  TSD_0 at `0x5ffe1703c0` is
`00000000 0000001f ...` (TLS size 0, base 0, WLS instances 0x1f, address
mode Flat) - like Nula's, essentially empty.

## Tiler hierarchy mask and OOM for the 256x256 target

Mirroring `pan_select_tiler_hierarchy_mask()` (v10, G610: 7 levels,
16x16 tiles, 1 MiB heap chunk) gives mask `0xfe` for both 800x600 and
256x256, and the bin pointer arrays are only 704 bytes for 256x256
(5312 for 800x600) against a 1 MiB - 64 bin budget.  So the mask Nula
uses is correct for its target and a tiler OOM is not plausible at this
size - a real OOM handler is not the missing piece.

Matching two more fields against PanVK's live descriptors (position SPD
warp limit Half, TSD WLS instances 31 = no workgroup memory) also changes
nothing: with TSD bound and a full draw (index buffer, counts), the
minimal RUN_IDVS entry completes 472/472 but the VS stores still never
land and the polygon list stays zero.

The remaining structural difference is SRT_0 entry 0: PanVK points it at
a driver set of attribute/buffer descriptors (Resource with
contains_descriptors=1), while Nula points it directly at a raw buffer.
IDVS may always read the driver set before scheduling the vertex shader.

## Driver-set SRT structure is not the trigger either

Binding SRT_0 entry 0 as a Resource that points at a driver set
(contains_descriptors=1, Attribute + Buffer descriptors inside), with
TSB bound and a full draw, still gives: VT entry completes 472/472,
neither canary store lands (LEA_BUF or absolute FAU address), the driver
set page is untouched and the polygon list stays zero.  With the stream
instructions, context layout, ioctl set, hierarchy mask, SPD and TSD all
matching PanVK's live values, the remaining difference is not in any
CPU-visible state we can construct.

## Live PanVK tiler heap descriptor

Force-dumped at `0x5ffff9b000` during a working glmark run (512 bytes):

```
w0 0x00000029   Type Buffer, Buffer type Tiler heap
w1 0x00100000   Size 1 MiB
w2:3 0x600df02000   Base
w4:5 0x600df48b40   Bottom  (Base + 0x46b40)
w6:7 0x600dfedf00   Top     (Base + 0xebf00)
```

PanVK's source writes {Base, Base + 64, Base + Size} at init, exactly
what Nula writes; the live Bottom/Top have advanced because the tiler
consumed and allocated chunks.  So the heap descriptor initialization is
not a difference - and the live values prove the reference tiler ran.

## kbase debugfs is readable on this device

`/sys/kernel/debug/mali0/` is accessible as root (contrary to the earlier
"kernel logs blocked" conclusion, which applied to dmesg/kmsg).  Files
include `active_groups`, `csf_fault`, `regs_history`, `fw_traces`,
`scheduler_state`, `gpu_memory` and per-context `ctx/<pid>_<id>/`
directories.  `active_groups` prints, per bound queue, the CSG resources,
insert/extract offsets, CMD_PTR, REQ_RESOURCE bits, scoreboard mask,
blocked reason and the raw CS words at CMD_PTR - a kernel-side view of
both PanVK's and Nula's live queues.  For a working PanVK VT queue it
shows `REQ_RESOURCE [TILER]: 1 [IDVS]: 1`, `BLOCKED_REASON: UNBLOCKED`,
and CALL entries into the code BO.

## Kernel-side tiler heap statistics for Nula

With `NULA_HOLD=<seconds>` keeping the queues alive after submission, the
per-context debugfs files can be read from another shell
(`/sys/kernel/debug/mali0/ctx/<pid>_<id>/`).  For a held VT-only run:

```
tiler_heaps:
  HEAP(gpu_va = 0x6000000000):
    chunk_size = 1048576  chunk_count = 4  max_chunks = 32
    chunk gpu_va = 0x6000002000 0x6000102000 0x6000202000 0x6000302000
tiler_heaps_total:
  Total number of chunks of all heaps in the context: 4
  Total allocated memory: 4194304   Peak: 4194304
```

The kernel heap matches the descriptor Nula writes (first chunk
0x6000002000, 1 MiB chunks); the extra chunks are the initial_chunks=4
the heap was created with.  The `groups` file additionally prints the
bound queue (ring address, insert/extract, active) and the raw CS words at
CMD_PTR - a kernel-side copy of the submitted stream.  At hold time after
the run, insert == extract and the queue is inactive; the group shows
CSG NR -1, run state 4 (idle).

## Kernel view of Nula's VT queue during a held run

With `NULA_HOLD_EARLY=<s>` (hold right after the kick), `ctx/<pid>_<id>/groups`
for our context shows, 8 s into the hold:

```
GroupID 0, CSG NR -1, Run State 4, Priority 1
queue 0: ring 0x5ffff14000 size 0x10000 insert 0x1d8 extract 0x1d8
         active 0 doorbell -1
SAVED_CMD_PTR 0x5ffff141d8
raw words: ... MOVE48 r66 = heap ; HEAP_SET ; HEAP_OPERATION ;
           MOVE48 r66 = DCD ; RUN_IDVS 0x0600004200000000 ;
           MOVE48 r8 = done ; MOVE32 r10 = 1 ; SYNC_ADD32
```

The firmware consumed the whole stream (insert == extract) and the queue
is idle with no CSG assigned, while a working PanVK VT queue at a random
moment is continuously busy (`CSG NR 0, doorbell 1, Active 1`).  The raw
words confirm RUN_IDVS retires without launching tiler work: there is no
difference in the submitted instruction text, so the launch decision is
made inside the firmware from state we cannot see from either side.

## Firmware-side debug facilities: what they can't show

- `fw_traces` stays empty with `fw_trace_enable_mask = 0xffffffff`: the
  production firmware is not instrumented for tracing.
- `regs_history` (enabled during a held run) keeps only the last 512 of
  the 31018 register accesses, with hashed register addresses, and the
  always-running compositor dominates the window - it cannot isolate our
  context's accesses.
- `mali_trace` (kbase KTrace) captured around our run contains only
  scheduler/sync events, no TILER/IDVS/OOM/FAULT events for our CSG.

So the firmware's decision to retire RUN_IDVS without launching tiler
work is not observable from the kernel side either.

## 112-byte queue-group-create layout

Creating the group with the 112-byte layout PanVK negotiates (same input
prefix, zero reserved space) is accepted and behaves identically: the
VT entry completes (472/472), no canary store lands, and the polygon
list stays zero.  A debugfs snapshot one second after launch already
shows the group idle (`CSG NR -1, Run State 4, insert == extract`), so
the brief active window cannot be captured this way either.

## Held RUN_IDVS comparison: CSG assignment

`NULA_WAIT_AFTER_RUN=1` appends a SYNC_WAIT64 on a value nobody signals, so
the VT queue deterministically stays pending after RUN_IDVS
(`done=0 extract=456/520`).  Even then, `active_groups` does not list our
context and `ctx/<pid>_<id>/groups` shows `CSG NR -1, Run State 4`, while
a working PanVK VT queue appears with `CSG NR 0, Run State 2,
T_EP(Alloc/Req) 0/4, BLOCKED_REASON UNBLOCKED` and a live CMD_PTR window
of CALL entries.  Our group never holds a CSG assignment when observed,
whether idle or blocked; the CS instructions still execute, so the
assignment exists only transiently, if at all.

## PanVK compute code BO preserved

`refs/panvk_compute_code.bin` (65536 bytes, md5
7260928d09b076ab8a5dfa0288292824) is a live PanVK compute code BO pulled
from the device dumps (mapping `0x5ffe1a0000` of pid 16076).  It contains
`RUN_COMPUTE` words interleaved with descriptor data; `tools/extract_compute.py`
prints the window around the first RUN.  Establishing the instruction vs.
data layout and extending `decode_ring.py` is the next step.
