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
