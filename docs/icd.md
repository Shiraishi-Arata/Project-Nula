# Nula Vulkan ICD

`tools/nula_icd.c` is the first Nula Vulkan ICD: it exports the loader
interface (`vk_icdGetInstanceProcAddr`,
`vk_icdGetPhysicalDeviceProcAddr`,
`vk_icdNegotiateLoaderICDInterfaceVersion` = 5) and implements the
instance/device enumeration entrypoints.  Physical device enumeration is
backed by a real kbase probe of `/dev/mali0` (version check + GPU
properties blob, the same uAPI the Rust driver uses); the device name is
derived from the reported product id (`0xa867` -> Mali-G610).

It does not implement rendering, queues or memory - it is the ICD
scaffold the driver will grow into.

## Build

```
gcc -shared -fPIC -O2 -I<mesa>/include -o libnula_icd.so tools/nula_icd.c      # host
aarch64-linux-gnu-gcc -shared -fPIC -O2 -I<mesa>/include \
    -o libnula_icd.so tools/nula_icd.c                                         # device
```

## Manifest

```json
{
  "file_format_version": "1.0.0",
  "ICD": { "library_path": "/tmp/libnula_icd.so", "api_version": "1.0.0" }
}
```

## Verified

Host smoke test (dlopen + instance create): `negotiate=0 version=5
create=0 devices=0` (no `/dev/mali0` on the host).

On the device, through the real Vulkan loader:

```
$ VK_DRIVER_FILES=/tmp/nula_icd.json vulkaninfo --summary
	apiVersion         = 1.0.0
	driverVersion      = 1
	deviceType         = PHYSICAL_DEVICE_TYPE_OTHER
	deviceName         = Mali-G610 (Nula)
```

The loader requires `vkGetPhysicalDeviceImageFormatProperties`,
`vkGetPhysicalDeviceSparseImageFormatProperties` and
`vkGetDeviceProcAddr` to be present before it accepts an ICD.

## Device, queue and memory

`vkCreateDevice` opens `/dev/mali0`, performs the kbase handshake
(version check, `SET_FLAGS`) and initialises the executable/JIT zones.
`vkAllocateMemory` issues `MEM_ALLOC` and maps the returned GPU VA
(`mmap`, SAME_VA), so host-visible memory is real kbase memory;
`vkFreeMemory` unmaps and issues `MEM_FREE`.

Two lessons from bring-up:

- The loader owns the memory behind dispatchable handles: it installs
  its own dispatch pointers over whatever the ICD returns.  The ICD must
  return writable opaque storage and keep its own state in statics
  (one device, one queue) instead of dereferencing the handle.
- A fresh `/dev/mali0` file context rejects zone initialisation with
  EPERM until the version-check and `SET_FLAGS` ioctls have run.

Verified on the device through the loader (`tools/icd_device_test.c`):

```
create-instance 0
devices 1
device Mali-G610 (Nula) api 1.0
create-device 0
queue ok
allocate-memory 0
map-memory 0 ptr 0x5ffffff000
mapped-bytes 5a 5a
freed
```

`vulkaninfo --summary` still reports `Mali-G610 (Nula)`.

## Compute submission path

The ICD now sets up one compute queue group, a CS ring, a sync buffer and
a subqueue context in `vkCreateDevice`.  Command pools/buffers record a
dispatch, fences are real objects, and `vkQueueSubmit` writes a stream
(`MOVE48 r90`, `REQ_RESOURCE compute`, `RUN_COMPUTE`, `SYNC_ADD32`),
kicks the kbase ring and signals the fence once the sync completes.
Shader modules, descriptor set layouts, pipeline layouts and compute
pipelines are object stubs - no SPIR-V is compiled yet, so the
`RUN_COMPUTE` carries no shader program.

Verified on the device through the loader:

```
create-command-pool 0
allocate-command-buffer 0
queue-submit 0
fence-wait 0
```
