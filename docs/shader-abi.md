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
