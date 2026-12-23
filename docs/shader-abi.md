# Fragment shader ABI - observations (Valhall v10)

Collected by dumping the GPU-executable BOs of a live GLES2 client from
inside the process (`tools/shaderdump.c`, an LD_PRELOAD helper: the EXEC_VA
mappings are PFNMAP, so `/proc/<pid>/mem` cannot read them from outside), then
disassembling with Mesa's Valhall disassembler as a reference decoder.

## Minimal solid-colour fragment shader

A tiny EGL pbuffer client drawing one triangle with
`gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0)` produces this fragment program
(second shader in the EXEC BO):

```
MOV.i32 r0, 0x3F800000
MOV.i32 r1, 0x0
MOV.i32 r2, 0x0
MOV.i32.wait r3, 0x3F800000
BLEND.slot2.v4.f32 @r0:r1:r2:r3, u7, r60, target:0x2
IADD_IMM.i32 r48, program_counter.w0, #0x8
BRANCHZI.eq.absolute 0x0, u7.w1
```

What it tells us:

- `r60` is the **tile buffer descriptor**: the BLEND message references it as
  its descriptor base. It is set up by the fragment job context, not the shader.
- `BLEND` writes the colour: the source is a vec4 register tuple
  (`@r0:r1:r2:r3`), the second operand `u7` is the **blend descriptor** from the
  FAU (embedded constants), and `target:0x2` selects the render target.
- The trailing `BRANCHZI ... u7.w1` is the blend-shader fallback: if the blend
  descriptor requests a custom blend shader, branch to it; `r48` is loaded with
  a return address.
- A shader without a blend shader terminates with flow=end on the last
  instruction; other shaders in the same blob end with
  `ATEST.end @r60, r60^, 0x3F800000, atest_datum.w0`.

## What a first RUN_FRAGMENT needs

1. A shader in EXEC_VA memory (done: `nula exectest`).
2. `r60` (tile buffer descriptor) prepared by the fragment context.
3. The FAU constant page with the blend descriptor.
4. A fragment backend descriptor (FBD) describing the render target.
5. A tiler heap and a polygon list for the fragment job.

## Tools

- `tools/shaderdump.c` - LD_PRELOAD dumper for EXEC_VA mappings.
- `tools/minimal_gl.c` - smallest GLES2 client that compiles a solid-colour
  fragment shader.

## The SPD pool in the reference dumps

Scanning the captured `/dev/mali0` mappings for 32-byte aligned Shader
Program descriptors (Type = Shader) finds a pool of them in the
`0x5ffffe6000` mapping, one per stage.  Decoded with
`nula unpack "Shader Program"`:

```
0x3980  Stage = Vertex (3)    reg alloc = 32/thread   Preload R48-R63 = 0x3800 (R59..R61)
        Binary = 0x800000001280
0x3a00  Stage = Fragment (2)  reg alloc = 32/thread   Preload R48-R63 = 0x3000 (R60,R61)
        Binary = 0x800000001380
0x3b00  Stage = Fragment (2)  reg alloc = 32/thread   Preload R48-R63 = 0x7800 (R59..R62)
        Binary = 0x800000001700      <- the SPD_2 used by RUN_FULLSCREEN
0x3c80  Stage = Fragment (2)  reg alloc = 32/thread   Requires helper threads
        Preload R48-R63 = 0x3000 (R60,R61)   Binary = 0x800000001a00
```

Observations:

- Every shader uses 32 registers per thread; the preload set is the
  system-value window (r48-r63), with the vertex stage preloading r59-r61.
- The binaries live in the EXEC zone (0x8000000xxxx).
- The tiler stage therefore has its own vertex SPD (0x3980), separate from
  the fragment SPD_2 (0x3b00) that the DCD also points at.

## Reference vertex shader (decoded with `nula disasm`)

The vertex-stage SPD at 0x3980 points at `0x800000001280`.  Its 20
instructions end with `STORE/i128 ... flow=end`.  Shape of the program:

```
LD_ATTR_IMM          load attribute(s) into staging registers
LD_PKA/i128          load from the preloaded system-value window (r59-r61)
FMA/f32 x N          position / varying math
...
LEA_BUF_IMM          compute a buffer address from encoded buffer table index 13
MOV r6..r9           move the computed values into staging registers
STORE/i128           staging_register_index=6, sr_count=4, message_slot_index=2,
                     flow=end
```

So the position output path is:

1. a buffer-table entry (index 13) describing the position buffer,
2. `LEA_BUF_IMM` to materialise its address,
3. moving four 32-bit position components into staging registers 6..9,
4. `STORE/i128` with `sr_count=4` and message slot 2.

The shader preloads r59-r61 (the system-value window) and reads position
inputs through `LD_PKA`, which is why the SPD's preload mask is 0x3800.

A Nula vertex shader therefore needs a position buffer descriptor in the
buffer table, the `LEA_BUF_IMM`/`STORE` pair, and a real position
computation - not just a `NOP.end`.

## Buffer table derivation - what the dumps can and cannot show

The reference VS does `LEA_BUF_IMM` with `encoded_buffer_table_index = 13`
(staging register r4), then the final store has `src0 = r64`. Two readings
are open:

1. `LEA_BUF_IMM` materialises the position buffer address in r4:r5 and the
   store's address comes from that pair; `src0 = r64` is a different operand.
2. The store's address really is r64 (a value the firmware preloads), and
   `LEA_BUF_IMM` is for an unrelated descriptor.

The SRT_2 table at `0x5fff9a0944` (16 bytes per entry) starts with
`0x000000200100005f`, which is not a GPU virtual address under our current
`Resource` descriptor model, and the FAU constant block it points at
(`0x5ffec00000`) is outside every captured mapping, so its contents cannot be
inspected from the dumps.

Resolving this needs more ISA field semantics than `isa-v9-v14.xml` carries
(it names fields but does not describe them), or a capture that includes the
constant block.

## The FAU constant block at 0x5ffec00000

Captured on the device with `MALIDUMP_FORCE_ADDR=0x5ffec00000
MALIDUMP_FORCE_SIZE=0x4000` (16 KiB, 252 non-zero 32-bit words).

Layout: a repeating 12-byte pattern every 0x200 bytes at offsets
0x100, 0x300, 0x500 ... :

```
0000efff  efff0201  02010000
```

with unique data at 0x0f40 (`0040f0ef aecbfa01 5f052b94 00000323`) and
0x1140 (`45bfeff5 29320100 42910a64 00f21182`).  The word `5f052b94` at
0x0f48 is the only value that looks like part of a GPU pointer.

This is the block FAU_2 references; the per-slot pattern suggests a
descriptor array (one entry per 0x200 bytes) rather than plain constants.

## SRT_2 decoded: entry 13 is empty

Reading the 16-entry table at `SRT_2 = 0x5fff9a0944` (16 bytes per entry)
from the sway dump:

```
[ 0] 0100005f 00000020 00000000 00000000
[ 1] 0 ...
[ 3] ... 00000a00
[ 4] f0122122 00000019 000ed000 00000000
[ 8] 000ed000 fec00000 0000005f 00000060   <- contains 0x5ffec00000
[ 9] 00000900 ... 3b808081
[11] ... 00000007
[12] ... e4c00000
[13] 00000000 00000000 00000000 00000000   <- LEA_BUF index 13
[15] ... 0091002a                          <- first DCD word follows
```

Three facts come out of this:

- entry 13 is **all zero**, so `LEA_BUF_IMM`'s `encoded_buffer_table_index = 13`
  does not index this table;
- the table interleaves FAU descriptor data (entry 8 holds the FAU constant
  pointer `0x5ffec00000` we captured) with the DCD that starts right after it
  (`0x0091002a` is DCD word 0);
- this region is one descriptor arena, not a homogeneous SRT.

So the position buffer descriptor lives in another table (likely the FAU
block itself, whose entries repeat every 0x200 bytes), and `r4 = SRT_2` is
a pointer into the arena rather than the buffer table base.

The FAU entries do not decode as `Buffer` or `Attribute` descriptors either
(Type 0xf, absurd sizes), so the FAU block is constant data, not the buffer
table.  The buffer table LEA_BUF indexes is still unidentified.

Scanning the arena dump for GPU pointers finds 39 values, including the
IDVS descriptor template at 0xa60..0xab8 (0x5fff9a0a00, 0x5fff9a0981,
0x5fff9a0944, 0x5ffffe9b00, 0x5fff9a0000, 0x5fff9a09b0 - exactly the
pointers the ring stores into r4/r8/r12/r20) and repeated references to
0x5ffee00000.  A forced capture of 0x5ffee00000 returns 0 bytes: that
memory is GPU-only and cannot be read from the CPU, so the buffer table it
may hold is not inspectable from inside the process.

## Real buffer descriptors found

Scanning every captured mapping at 32-byte alignment for `Buffer`
descriptors (`Type = Buffer`, address in the GPU VA range) finds four:

```
0x5fff9a09c0  size 0xed000   addr 0x5ffec00000  word4 0x60
0x5fff9b0000  size 0x30      addr 0x5fffb00000
0x5fff9b0080  size 0x10      addr 0x5fffb00040
0x5fff9b02c0  size 0x100000  addr 0x5fff000000
```

The first one describes exactly the FAU constant block captured earlier
(size 0xed000 at 0x5ffec00000), which validates both the descriptor format
and the capture.  The three at 0x5fff9b0000 are small buffers - 48 bytes,
16 bytes - and a 1 MiB one; the 48/16-byte ones are the shape of position or
attribute buffers for a tiny draw.

So buffer descriptors are 32 bytes with `Type` in word 0, `Size` in word 1
and a 64-bit `Address` in words 2:3, and they live in ordinary SAME_VA BOs
that we can read.

Correction: the STORE "src0" field is not a plain register number - the ISA
types it as `SourceEncoding64`, an encoded source operand.  So "src0 = 64"
does not mean the address register is r64, and the r4:r5 vs r64 question was
mis-posed.  The address must be decoded from the source encoding, which the
XML does not describe semantically.

## SourceEncoding64 resolved: 6-bit register + 2-bit flags

The ISA XML names the type but doesn't define it.  The reference values do:
every observed `src0` splits as `reg = src0 & 0x3f`, `flags = src0 >> 6`:

```
 64 -> r0  flags 1     124 -> r60 flags 1    192 -> r0  flags 3
131 -> r3  flags 2     134 -> r6  flags 2    208 -> r16 flags 3
```

So "r64..r73" in the raw decodes are really r0..r9 accessed with flag 1
(a 64-bit/staging access), and "r131..r135" are r3..r7 with flag 2.

That resolves the position-store address source: the reference's final
sequence `MOV r0 = r68; MOV r1 = r69; STORE src0 = 64` is
`MOV r0 = r4; MOV r1 = r5; STORE address = r0:r1` - and `r4:r5` is exactly
what `LEA_BUF_IMM` produced.  Reading 1 was correct: the store address comes
from `LEA_BUF_IMM` via `r4:r5` (copied to `r0:r1`), not from a preloaded
`r64`.

## Mapping LEA_BUF's index: what is left

With the address path resolved, the only open question is where
`encoded_buffer_table_index = 13` points.  Checked so far:

- `SRT_2` (`r4` at capture time): 16 entries, index 13 is all zero;
- the FAU constant block (`0x5ffec00000`): constant data, not descriptors;
- the readable Buffer descriptors: `0x5fff9b0000` +0x0 (48 B), +0x80
  (16 B), +0x2c0 (1 MiB) - a 0x20-byte stride would put index 13 at 0x1a0,
  which is empty;
- the repeated `0x5ffee00000` reference in the descriptor arena: GPU-only
  memory, 0-byte CPU capture.

So no CPU-visible table contains index 13.  The buffer table is most
likely in GPU-only memory (like 0x5ffee00000), which cannot be inspected
from the process.

## encoded_buffer_table_index = 13 resolved: hardware table 13 is NIR table 61

`va_res_fold_table_idx()` in the compiler maps NIR resource table
numbers to the 4-bit hardware field: tables 0..11 stay, 60..63 become
12..15.  So the reference VS's `LEA_BUF_IMM ... encoded_buffer_table_index
= 13` addresses **hardware table 13 = NIR table 61**.  Table 61 is the
IDVS output buffer table: `pan_nir_lower_vs_outputs.c` builds the position
store from `pan_res_handle(61, 0)` (varying buffer index 1 on v12+).
That table is set up by the firmware from the IDVS context, not by the
driver, which is why no CPU-visible SRT/FAU/Buffer descriptor ever
contained index 13 - the earlier "GPU-only memory" reading was right
about visibility but wrong about the owner.

The SRT itself is an array of `Resource` descriptors (16 bytes:
56-bit address, size, contains-descriptors bit).  `panvk` puts the
driver set (attributes, buffers) at entry 0 and one entry per descriptor
set after it; `LEA_BUF` with table 0 index N returns entry N's address
plus the structure index.
