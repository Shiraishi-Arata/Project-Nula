# mali-drv

An independent user-space driver for the ARM Mali-G610 (CSF/Valhall, kbase) on Android,
written in Rust from the kbase uAPI up instead of building on PanVK.

## Why

PanVK carries a large legacy surface (Gallium, Vulkan WSI, Rust helpers, years of
Panfrost/CSF assumptions) and it shares the GPU with the closed Mali blob in the
Android-side compositor. This project starts from a clean, device-specific core so
every submission, mapping and fence is code we own and can reason about.

## Architecture (planned)

```
client (zink / GL / Vulkan app)
        |
  [ vk_icd ]  minimal Vulkan ICD, only what the compositor and zink need
        |
  [ csf ]     command stream builder, CSG/queue management, sync objects
        |
  [ mm ]      BO allocator, VM mappings, cache maintenance for a non-IO-coherent GPU
        |
  [ kbase ]   thin ioctl layer (our own uAPI definitions)
        |
     /dev/mali0
```

## Milestones

1. **probe** - open `/dev/mali0`, do the CSF version-check handshake, read GPU
   properties, allocate a page-table-backed BO, mmap it, verify CPU access. (this repo
   starts here)
2. **submit** - create a kernel command queue group + queue, submit a NOP command
   stream, wait on the queue's sync object.
3. **render** - tile setup, a trivial fragment shader, write a solid colour into an
   AHardwareBuffer and present it through `ASurfaceTransaction`.
4. **icd** - wrap 3 in a Vulkan ICD good enough for `wlr_vk_renderer`.
5. **replace** - run the Android-side compositor on it, with PanVK only for the chroot.

## Status

- `src/main.rs` + `src/kbase.rs` - milestones 1 and 2a in Rust.
  - `nula probe` - handshake, GPU properties, BO allocate/map/verify.
  - `nula queue` - queue group create, queue register/bind, USER_IO mapping.
- Build: `cargo build --release --target aarch64-unknown-linux-gnu`
  (linker configured in `.cargo/config.toml`), then run the binary on the
  device inside the chroot.

## Notes

- The GPU is not IO-coherent: every CPU/GPU shared buffer needs explicit cache
  maintenance.
- kbase assigns GPU VAs itself (SAME_VA = CPU mapping address for 64-bit clients),
  so the VM layer is bookkeeping plus mapping attributes, not a free VA allocator.
