/*
 * nula_icd.c - minimal Vulkan ICD scaffold for Nula.
 *
 * Exposes an instance/device entrypoint table to the Vulkan loader.  The
 * physical device is reported only when /dev/mali0 answers the kbase
 * version check; its properties come from the GPU properties blob (the
 * same uAPI the Rust driver uses).  No rendering is implemented yet.
 */
#include <vulkan/vulkan.h>
#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <errno.h>

#define KBASE_IOCTL_TYPE 0x80

struct kbase_version_check {
   uint16_t major, minor;
};
struct kbase_gpu_props_req {
   uint64_t buffer;
   uint32_t size;
   uint32_t flags;
};

static int
kbase_probe(uint32_t *product_id)
{
   int fd = open("/dev/mali0", O_RDWR);
   if (fd < 0)
      return 0;

   struct kbase_version_check ver = {0, 0};
   int ret = ioctl(fd, _IOWR(KBASE_IOCTL_TYPE, 52, struct kbase_version_check),
                   &ver);
   if (ret) {
      close(fd);
      return 0;
   }

   *product_id = 0;
   unsigned size = ioctl(fd, _IOW(KBASE_IOCTL_TYPE, 3,
                                 struct kbase_gpu_props_req), &(struct
       kbase_gpu_props_req){0, 0, 0});
   if (size > 0 && size < 65536) {
      uint8_t blob[65536];
      struct kbase_gpu_props_req req = {(uint64_t)(uintptr_t)blob, size, 0};
      /* The ioctl returns the blob size again, not zero. */
      if (ioctl(fd, _IOW(KBASE_IOCTL_TYPE, 3, struct kbase_gpu_props_req),
                &req) >= 0) {
         unsigned off = 0;
         while (off + 4 <= size) {
            uint32_t hdr = blob[off] | (blob[off + 1] << 8) |
                           (blob[off + 2] << 16) | (blob[off + 3] << 24);
            off += 4;
            uint32_t key = hdr >> 2, vsize = 1u << (hdr & 3);
            if (off + vsize > size)
               break;
            uint64_t val = 0;
            for (unsigned i = 0; i < vsize && i < 8; i++)
               val |= (uint64_t)blob[off + i] << (8 * i);
            off += vsize;
            if (key == 1)
               *product_id = (uint32_t)val;
         }
      }
   }
   close(fd);
   return 1;
}

struct nula_instance {
   uint32_t magic;
};
struct nula_queue {
   uint32_t magic;
   uint32_t family;
   uint32_t index;
};
struct nula_device {
   uint32_t magic;
   int mali_fd;
   struct nula_queue queue;
};
struct nula_alloc {
   uint32_t magic;
   uint64_t gpu_va;
   void *host;
   size_t size;
};

struct kbase_mem_alloc {
   uint64_t va_pages;
   uint64_t commit_pages;
   uint64_t extension;
   uint64_t flags;
};

#define INSTANCE_MAGIC 0x4e554c41u
#define DEVICE_MAGIC 0x4e554c44u
#define QUEUE_MAGIC 0x4e554c51u
#define ALLOC_MAGIC 0x4e554c4du

/* The loader owns the memory behind dispatchable handles (it writes its
 * dispatch pointers there), so the ICD cannot keep state in the handle it
 * returns.  Handles are opaque constants and the state is static; the
 * scaffold supports one device and one queue. */
static struct nula_device g_dev = {
   .magic = DEVICE_MAGIC,
   .mali_fd = -1,
   .queue = {QUEUE_MAGIC, 0, 0},
};
/* Writable opaque storage for the handles: the loader installs its own
 * dispatch pointers there, so it must be valid memory that the ICD never
 * reads. */
static uint64_t g_device_handle[8];
static uint64_t g_queue_handle[8];
#define DEVICE_HANDLE ((VkDevice)(uintptr_t)g_device_handle)
#define QUEUE_HANDLE ((VkQueue)(uintptr_t)g_queue_handle)

static VKAPI_ATTR VkResult VKAPI_CALL
nula_CreateInstance(const VkInstanceCreateInfo *info,
                    const VkAllocationCallbacks *alloc, VkInstance *out)
{
   (void)info;
   (void)alloc;
   struct nula_instance *inst = calloc(1, sizeof(*inst));
   if (!inst)
      return VK_ERROR_OUT_OF_HOST_MEMORY;
   inst->magic = INSTANCE_MAGIC;
   *out = (VkInstance)inst;
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_DestroyInstance(VkInstance instance, const VkAllocationCallbacks *alloc)
{
   (void)alloc;
   free((void *)instance);
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_EnumerateInstanceExtensionProperties(const char *layer,
                                         uint32_t *count, void *props)
{
   (void)layer;
   (void)props;
   *count = 0;
   return VK_SUCCESS;
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_EnumerateInstanceLayerProperties(uint32_t *count, void *props)
{
   (void)props;
   *count = 0;
   return VK_SUCCESS;
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_EnumeratePhysicalDevices(VkInstance instance, uint32_t *count,
                             VkPhysicalDevice *devices)
{
   (void)instance;
   uint32_t product;
   uint32_t n = kbase_probe(&product) ? 1 : 0;
   if (devices && n) {
      devices[0] = (VkPhysicalDevice)(uintptr_t)0x4e554c50; /* "NULP" */
   }
   *count = n;
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_GetPhysicalDeviceProperties(VkPhysicalDevice pd,
                                 VkPhysicalDeviceProperties *props)
{
   (void)pd;
   uint32_t product = 0;
   memset(props, 0, sizeof(*props));
   props->apiVersion = VK_API_VERSION_1_0;
   props->driverVersion = 1;
   props->vendorID = 0x13B5; /* ARM */
   props->deviceType = VK_PHYSICAL_DEVICE_TYPE_OTHER;
   props->limits.maxImageDimension2D = 16384;
   props->limits.maxComputeWorkGroupCount[0] = 65535;
   props->limits.maxComputeWorkGroupCount[1] = 65535;
   props->limits.maxComputeWorkGroupCount[2] = 65535;
   props->limits.maxComputeWorkGroupSize[0] = 256;
   props->limits.maxComputeWorkGroupSize[1] = 256;
   props->limits.maxComputeWorkGroupSize[2] = 256;
   props->limits.maxComputeWorkGroupInvocations = 256;
   props->limits.bufferImageGranularity = 64;
   props->limits.nonCoherentAtomSize = 64;
   if (kbase_probe(&product)) {
      props->deviceID = product;
      /* Product ids as reported by kbase: 0xa867 is the G610 this project
       * targets, 0xa862 the G710 (same Valhall v10 core). */
      if (product == 0xa867)
         snprintf(props->deviceName, VK_MAX_PHYSICAL_DEVICE_NAME_SIZE,
                  "Mali-G610 (Nula)");
      else if (product == 0xa862)
         snprintf(props->deviceName, VK_MAX_PHYSICAL_DEVICE_NAME_SIZE,
                  "Mali-G710 (Nula)");
      else
         snprintf(props->deviceName, VK_MAX_PHYSICAL_DEVICE_NAME_SIZE,
                  "Mali CSF device (Nula)");
   } else {
      snprintf(props->deviceName, VK_MAX_PHYSICAL_DEVICE_NAME_SIZE,
               "Nula (no kbase device)");
   }
}

static VKAPI_ATTR void VKAPI_CALL
nula_GetPhysicalDeviceFeatures(VkPhysicalDevice pd,
                               VkPhysicalDeviceFeatures *features)
{
   (void)pd;
   memset(features, 0, sizeof(*features));
}

static VKAPI_ATTR void VKAPI_CALL
nula_GetPhysicalDeviceQueueFamilyProperties(VkPhysicalDevice pd,
                                            uint32_t *count, void *props)
{
   (void)pd;
   if (props) {
      VkQueueFamilyProperties *p = props;
      memset(p, 0, sizeof(*p));
      p->queueFlags = VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT |
                      VK_QUEUE_TRANSFER_BIT;
      p->queueCount = 1;
      p->timestampValidBits = 0;
   }
   *count = 1;
}

static VKAPI_ATTR void VKAPI_CALL
nula_GetPhysicalDeviceMemoryProperties(VkPhysicalDevice pd,
                                       VkPhysicalDeviceMemoryProperties *mp)
{
   (void)pd;
   memset(mp, 0, sizeof(*mp));
   mp->memoryTypeCount = 1;
   mp->memoryTypes[0].heapIndex = 0;
   mp->memoryTypes[0].propertyFlags =
      VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
   mp->memoryHeapCount = 1;
   mp->memoryHeaps[0].size = 256ull << 20;
   mp->memoryHeaps[0].flags = VK_MEMORY_HEAP_DEVICE_LOCAL_BIT;
}

static VKAPI_ATTR void VKAPI_CALL
nula_GetPhysicalDeviceFormatProperties(VkPhysicalDevice pd,
                                       VkFormat format,
                                       VkFormatProperties *props)
{
   (void)pd;
   (void)format;
   memset(props, 0, sizeof(*props));
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_GetPhysicalDeviceImageFormatProperties(VkPhysicalDevice pd, VkFormat format,
                                            VkImageType type,
                                            VkImageTiling tiling,
                                            VkImageUsageFlags usage,
                                            VkImageCreateFlags flags,
                                            VkImageFormatProperties *props)
{
   (void)pd;
   (void)format;
   (void)type;
   (void)tiling;
   (void)usage;
   (void)flags;
   memset(props, 0, sizeof(*props));
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_GetPhysicalDeviceSparseImageFormatProperties(
   VkPhysicalDevice pd, VkFormat format, VkImageType type,
   VkSampleCountFlagBits samples, VkImageUsageFlags usage,
   VkImageTiling tiling, uint32_t *count, VkSparseImageFormatProperties *props)
{
   (void)pd; (void)format; (void)type; (void)samples; (void)usage;
   (void)tiling; (void)props;
   *count = 0;
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_EnumerateDeviceExtensionProperties(VkPhysicalDevice pd,
                                       const char *layer, uint32_t *count,
                                       void *props)
{
   (void)pd;
   (void)layer;
   (void)props;
   *count = 0;
   return VK_SUCCESS;
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_CreateDevice(VkPhysicalDevice pd, const VkDeviceCreateInfo *info,
                  const VkAllocationCallbacks *alloc, VkDevice *out)
{
   (void)pd;
   (void)info;
   (void)alloc;
   struct nula_device *dev = &g_dev;
   dev->magic = DEVICE_MAGIC;
   /* Absent on the host build; memory allocation then reports OOM. */
   dev->mali_fd = open("/dev/mali0", O_RDWR);
   if (dev->mali_fd >= 0) {
      /* The file context must negotiate the uAPI before anything else. */
      struct kbase_version_check ver = {0, 0};
      ioctl(dev->mali_fd,
            _IOWR(KBASE_IOCTL_TYPE, 52, struct kbase_version_check), &ver);
      uint32_t set_flags = 0;
      ioctl(dev->mali_fd, _IOW(KBASE_IOCTL_TYPE, 1, uint32_t), &set_flags);
      /* Zone setup must precede any allocation on this file context. */
      uint64_t exec_pages = (4ull << 30) / 4096;
      ioctl(dev->mali_fd, _IOW(KBASE_IOCTL_TYPE, 38, uint64_t), &exec_pages);
      struct {
         uint64_t va_pages;
         uint8_t max_allocations, trim_level, group_id, padding[5];
         uint64_t phys_pages;
      } jit = {
         .va_pages = (128ull << 30) / 4096,
         .max_allocations = 255,
         .phys_pages = (128ull << 30) / 4096,
      };
      ioctl(dev->mali_fd, _IOW(KBASE_IOCTL_TYPE, 14, __typeof__(jit)), &jit);
   }
   dev->queue.magic = QUEUE_MAGIC;
   dev->queue.family = 0;
   dev->queue.index = 0;
   *out = DEVICE_HANDLE;
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_DestroyDevice(VkDevice device, const VkAllocationCallbacks *alloc)
{
   (void)alloc;
   (void)device;
   if (g_dev.mali_fd >= 0)
      close(g_dev.mali_fd);
   g_dev.mali_fd = -1;
}

static VKAPI_ATTR void VKAPI_CALL
nula_GetDeviceQueue(VkDevice device, uint32_t family, uint32_t index,
                    VkQueue *queue)
{
   (void)device;
   if (family == g_dev.queue.family && index == g_dev.queue.index)
      *queue = QUEUE_HANDLE;
   else
      *queue = NULL;
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_AllocateMemory(VkDevice device, const VkMemoryAllocateInfo *info,
                    const VkAllocationCallbacks *alloc, VkDeviceMemory *out)
{
   (void)alloc;
   (void)device;
   struct nula_device *dev = &g_dev;
   if (dev->mali_fd < 0)
      return VK_ERROR_OUT_OF_DEVICE_MEMORY;
   size_t size = (info->allocationSize + 4095) & ~(size_t)4095;
   if (!size)
      size = 4096;
   struct kbase_mem_alloc req = {
      .va_pages = size / 4096,
      .commit_pages = size / 4096,
      .extension = 0,
      .flags = 0xf, /* CPU+GPU read/write */
   };
   if (ioctl(dev->mali_fd, _IOWR(KBASE_IOCTL_TYPE, 5, struct kbase_mem_alloc),
             &req)) {
      fprintf(stderr, "nula-icd: MEM_ALLOC failed (fd %d): %s\n",
              dev->mali_fd, strerror(errno));
      return VK_ERROR_OUT_OF_DEVICE_MEMORY;
   }
   uint64_t gpu_va = req.commit_pages; /* output overlays this field */
   void *host = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED,
                     dev->mali_fd, (off_t)gpu_va);
   if (host == MAP_FAILED) {
      fprintf(stderr, "nula-icd: mmap 0x%llx failed: %s\n",
              (unsigned long long)gpu_va, strerror(errno));
      return VK_ERROR_OUT_OF_DEVICE_MEMORY;
   }
   struct nula_alloc *a = calloc(1, sizeof(*a));
   if (!a) {
      munmap(host, size);
      return VK_ERROR_OUT_OF_HOST_MEMORY;
   }
   a->magic = ALLOC_MAGIC;
   a->gpu_va = gpu_va;
   a->host = host;
   a->size = size;
   *out = (VkDeviceMemory)a;
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_FreeMemory(VkDevice device, VkDeviceMemory memory,
                const VkAllocationCallbacks *alloc)
{
   (void)alloc;
   (void)device;
   struct nula_device *dev = &g_dev;
   struct nula_alloc *a = (struct nula_alloc *)memory;
   if (a->host)
      munmap(a->host, a->size);
   if (dev->mali_fd >= 0) {
      uint64_t gpu_addr = a->gpu_va;
      ioctl(dev->mali_fd, _IOW(KBASE_IOCTL_TYPE, 7, uint64_t), &gpu_addr);
   }
   free(a);
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_MapMemory(VkDevice device, VkDeviceMemory memory, VkDeviceSize offset,
               VkDeviceSize size, VkMemoryMapFlags flags, void **data)
{
   (void)device;
   (void)offset;
   (void)size;
   (void)flags;
   struct nula_alloc *a = (struct nula_alloc *)memory;
   *data = a->host;
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_UnmapMemory(VkDevice device, VkDeviceMemory memory)
{
   (void)device;
   (void)memory;
}

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL
nula_GetDeviceProcAddr(VkDevice device, const char *name);

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL
nula_GetInstanceProcAddr(VkInstance instance, const char *name)
{
   (void)instance;
   if (!strcmp(name, "vkGetInstanceProcAddr"))
      return (PFN_vkVoidFunction)nula_GetInstanceProcAddr;
   /* The loader passes vk-prefixed names; the table uses bare ones. */
   if (!strncmp(name, "vk", 2))
      name += 2;
#define F(n) if (!strcmp(name, #n)) return (PFN_vkVoidFunction)nula_##n
   F(CreateInstance);
   F(DestroyInstance);
   F(EnumerateInstanceExtensionProperties);
   F(EnumerateInstanceLayerProperties);
   F(EnumeratePhysicalDevices);
   F(GetPhysicalDeviceProperties);
   F(GetPhysicalDeviceFeatures);
   F(GetPhysicalDeviceQueueFamilyProperties);
   F(GetPhysicalDeviceMemoryProperties);
   F(GetPhysicalDeviceFormatProperties);
   F(GetPhysicalDeviceImageFormatProperties);
   F(GetPhysicalDeviceSparseImageFormatProperties);
   F(EnumerateDeviceExtensionProperties);
   F(CreateDevice);
   F(DestroyDevice);
   F(GetDeviceQueue);
   F(GetDeviceProcAddr);
   F(AllocateMemory);
   F(FreeMemory);
   F(MapMemory);
   F(UnmapMemory);
#undef F
   return NULL;
}

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL
nula_GetDeviceProcAddr(VkDevice device, const char *name)
{
   (void)device;
   if (!strcmp(name, "vkDestroyDevice"))
      return (PFN_vkVoidFunction)nula_DestroyDevice;
   if (!strcmp(name, "vkGetDeviceQueue"))
      return (PFN_vkVoidFunction)nula_GetDeviceQueue;
   if (!strcmp(name, "vkAllocateMemory"))
      return (PFN_vkVoidFunction)nula_AllocateMemory;
   if (!strcmp(name, "vkFreeMemory"))
      return (PFN_vkVoidFunction)nula_FreeMemory;
   if (!strcmp(name, "vkMapMemory"))
      return (PFN_vkVoidFunction)nula_MapMemory;
   if (!strcmp(name, "vkUnmapMemory"))
      return (PFN_vkVoidFunction)nula_UnmapMemory;
   return NULL;
}

VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL
vk_icdGetInstanceProcAddr(VkInstance instance, const char *name)
{
   return nula_GetInstanceProcAddr(instance, name);
}

VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL
vk_icdGetPhysicalDeviceProcAddr(VkInstance instance, const char *name)
{
   return nula_GetInstanceProcAddr(instance, name);
}

VKAPI_ATTR VkResult VKAPI_CALL
vk_icdNegotiateLoaderICDInterfaceVersion(uint32_t *version)
{
   if (*version > 5)
      *version = 5;
   return VK_SUCCESS;
}
