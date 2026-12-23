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
   /* Compute submission state: one queue group, ring and sync buffer. */
   uint64_t ring_gpu, sync_gpu, ctx_gpu;
   void *ring_host, *sync_host, *ctx_host, *user_io;
   uint64_t shader_gpu, canary_gpu, spd_gpu, fau_gpu, tsd_gpu;
   void *shader_host, *canary_host, *spd_host, *fau_host, *tsd_host;
   uint32_t group_handle;
   int submission_ready;
};
struct nula_fence {
   uint32_t magic;
   volatile uint32_t signaled;
};
struct nula_cmd_pool {
   uint32_t magic;
};
struct nula_cmd_buf {
   uint32_t magic;
   uint32_t x, y, z;
   int has_dispatch;
};
struct nula_shader {
   uint32_t magic;
};
struct nula_dsl {
   uint32_t magic;
};
struct nula_pl {
   uint32_t magic;
};
struct nula_pipeline {
   uint32_t magic;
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
#define FENCE_MAGIC 0x4e554c46u
#define POOL_MAGIC 0x4e554c50u
#define CMD_MAGIC 0x4e554c43u
#define SHADER_MAGIC 0x4e554c53u
#define DSL_MAGIC 0x4e554c54u
#define PL_MAGIC 0x4e554c55u
#define PIPE_MAGIC 0x4e554c56u

static void
cache_clean(void *ptr, size_t len)
{
#if defined(__aarch64__)
   uintptr_t a = (uintptr_t)ptr & ~(uintptr_t)63;
   uintptr_t e = ((uintptr_t)ptr + len + 63) & ~(uintptr_t)63;
   for (; a < e; a += 64)
      __asm__ volatile("dc cvac, %0" ::"r"(a) : "memory");
   __asm__ volatile("dsb sy" ::: "memory");
#else
   (void)ptr;
   (void)len;
#endif
}

static void
cache_invalidate(void *ptr, size_t len)
{
#if defined(__aarch64__)
   uintptr_t a = (uintptr_t)ptr & ~(uintptr_t)63;
   uintptr_t e = ((uintptr_t)ptr + len + 63) & ~(uintptr_t)63;
   for (; a < e; a += 64)
      __asm__ volatile("dc civac, %0" ::"r"(a) : "memory");
   __asm__ volatile("dsb sy" ::: "memory");
#else
   (void)ptr;
   (void)len;
#endif
}

/* Allocate SAME_VA memory through kbase.  Returns 0 on success. */
static int
kbase_alloc_buf_flags(int fd, size_t size, uint64_t flags, uint64_t *gpu,
                      void **host)
{
   size = (size + 4095) & ~(size_t)4095;
   struct kbase_mem_alloc req = {
      .va_pages = size / 4096,
      .commit_pages = size / 4096,
      .flags = flags,
   };
   if (ioctl(fd, _IOWR(KBASE_IOCTL_TYPE, 5, struct kbase_mem_alloc), &req))
      return -1;
   /* The ioctl cookie is only the mmap offset; with SAME_VA the CPU
    * mapping address is the GPU VA. */
   void *ptr = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd,
                   (off_t)req.commit_pages);
   if (ptr == MAP_FAILED)
      return -1;
   *host = ptr;
   *gpu = (uint64_t)(uintptr_t)ptr;
   return 0;
}

static int
kbase_alloc_buf(int fd, size_t size, uint64_t *gpu, void **host)
{
   return kbase_alloc_buf_flags(fd, size, 0xf, gpu, host);
}

/* Executable memory (mirrors alloc_exec in kbase.rs): flags CPU_RD/CPU_WR/
 * GPU_RD/GPU_EX, and the GPU VA is the ioctl cookie, not the CPU mapping. */
static int
kbase_alloc_exec(int fd, size_t size, uint64_t *gpu, void **host)
{
   size = (size + 4095) & ~(size_t)4095;
   struct kbase_mem_alloc req = {
      .va_pages = size / 4096,
      .commit_pages = size / 4096,
      .flags = 0x1 | 0x2 | 0x4 | 0x10,
   };
   if (ioctl(fd, _IOWR(KBASE_IOCTL_TYPE, 5, struct kbase_mem_alloc), &req))
      return -1;
   void *ptr = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd,
                   (off_t)req.commit_pages);
   if (ptr == MAP_FAILED)
      return -1;
   *host = ptr;
   *gpu = req.commit_pages;
   return 0;
}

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

static void
kbase_setup_submission(struct nula_device *dev)
{
   int fd = dev->mali_fd;
   if (fd < 0)
      return;
   if (kbase_alloc_buf(fd, 64 * 1024, &dev->ring_gpu, &dev->ring_host) ||
       kbase_alloc_buf(fd, 4096, &dev->sync_gpu, &dev->sync_host) ||
       kbase_alloc_buf(fd, 4096, &dev->ctx_gpu, &dev->ctx_host)) {
      fprintf(stderr, "nula-icd: setup failed: ring alloc\n");
      return;
   }
   memset(dev->sync_host, 0, 4096);
   memset(dev->ctx_host, 0, 4096);
   *(uint64_t *)((char *)dev->ctx_host + 0) = dev->sync_gpu;
   *(uint32_t *)((char *)dev->ctx_host + 8) = 3; /* iter_sb */
   *(uint32_t *)((char *)dev->ctx_host + 0x70) = 1;
   *(uint32_t *)((char *)dev->ctx_host + 0x74) = 0x1000000;
   cache_clean(dev->ctx_host, 0x80);

   struct {
      uint64_t tiler_mask, fragment_mask, compute_mask;
      uint8_t cs_min, priority, tiler_max, fragment_max, compute_max;
      uint8_t csi_handlers, padding[2];
      uint64_t reserved;
   } gc = {1, ~0ull, ~0ull, 3, 0, 1, 64, 64, 1, {0, 0}, 0};
   if (ioctl(fd, _IOWR(KBASE_IOCTL_TYPE, 58, __typeof__(gc)), &gc)) {
      fprintf(stderr, "nula-icd: setup failed: group create\n");
      return;
   }
   dev->group_handle = gc.tiler_mask & 0xff; /* output overlays word 0 */

   struct {
      uint64_t addr;
      uint32_t size;
      uint32_t priority;
   } reg = {dev->ring_gpu, 64 * 1024, 0};
   if (ioctl(fd, _IOW(KBASE_IOCTL_TYPE, 36, __typeof__(reg)), &reg)) {
      fprintf(stderr, "nula-icd: setup failed: queue register (addr 0x%llx: %s)\n",
              (unsigned long long)reg.addr, strerror(errno));
      return;
   }

   struct {
      uint64_t addr;
      uint8_t group, csi, padding[6];
   } bind = {dev->ring_gpu, (uint8_t)dev->group_handle, 2, {0}};
   if (ioctl(fd, _IOWR(KBASE_IOCTL_TYPE, 39, __typeof__(bind)), &bind)) {
      fprintf(stderr, "nula-icd: setup failed: queue bind\n");
      return;
   }
   dev->user_io = mmap(NULL, 3 * 4096, PROT_READ | PROT_WRITE, MAP_SHARED,
                      fd, (off_t)bind.addr);
   if (dev->user_io == MAP_FAILED) {
      fprintf(stderr, "nula-icd: setup failed: user io mmap\n");
      return;
   }

   /* Minimal compute shader writing a canary through the FAU address:
    *   mov r0, u0 ; mov r1, u1 ; mov r6, u2
    *   store.i32.slot0.end @r6, r0:r1, offset 0
    * Assembled with the Valhall ISA description (same words our
    * disassembler decodes). */
   static const uint64_t cs_code[] = {
      0x0091c00000000080, 0x0091c10000000082,
      0x0091c60000000084, 0x7861460218000040,
   };
   if (kbase_alloc_exec(fd, 4096, &dev->shader_gpu, &dev->shader_host)) {
      fprintf(stderr, "nula-icd: setup failed: shader alloc\n");
      return;
   }
   if (kbase_alloc_buf(fd, 4096, &dev->canary_gpu, &dev->canary_host) ||
       kbase_alloc_buf(fd, 256, &dev->spd_gpu, &dev->spd_host) ||
       kbase_alloc_buf(fd, 256, &dev->fau_gpu, &dev->fau_host) ||
       kbase_alloc_buf(fd, 256, &dev->tsd_gpu, &dev->tsd_host)) {
      fprintf(stderr, "nula-icd: setup failed: desc alloc\n");
      return;
   }
   memcpy(dev->shader_host, cs_code, sizeof(cs_code));
   cache_clean(dev->shader_host, sizeof(cs_code));
   memset(dev->canary_host, 0xaa, 4096);
   *(uint32_t *)dev->canary_host = 0xaaaaaaaa;
   cache_clean(dev->canary_host, 4096);
   uint64_t *spd = dev->spd_host;
   memset(spd, 0, 256);
   spd[0] = 8u | (1u << 4) | (2u << 30); /* Shader, stage Compute, 32/thread */
   spd[1] = 0;
   spd[2] = dev->shader_gpu & 0xffffffff;
   spd[3] = dev->shader_gpu >> 32;
   cache_clean(dev->spd_host, 256);
   uint32_t *fau = dev->fau_host;
   memset(fau, 0, 256);
   fau[0] = dev->canary_gpu & 0xffffffff; /* u0 low */
   fau[2] = dev->canary_gpu >> 32;        /* u1 low */
   fau[4] = 0xcafe1234;                   /* u2 marker */
   cache_clean(dev->fau_host, 256);
   /* Local storage descriptor (TSD_0): no TLS, no workgroup memory,
    * packed addressing - the shape PanVK and hw_runner use. */
   uint32_t *tsd = dev->tsd_host;
   memset(tsd, 0, 256);
   tsd[1] = 31;       /* WLS instances: no workgroup memory */
   tsd[3] = 1u << 28;  /* TLS address mode: packed */
   cache_clean(dev->tsd_host, 256);
   dev->submission_ready = 1;
   fprintf(stderr, "nula-icd: submission ready (shader 0x%llx canary 0x%llx)\n",
           (unsigned long long)dev->shader_gpu,
           (unsigned long long)dev->canary_gpu);
}

static int
nula_submit_compute(struct nula_device *dev, struct nula_cmd_buf *cb)
{
   if (!dev->submission_ready || !cb->has_dispatch)
      return 0;
   uint64_t *w = dev->ring_host;
   unsigned n = 0;
   w[n++] = (1ull << 56) | (90ull << 48) | dev->ctx_gpu;   /* MOVE48 r90 */
   w[n++] = (1ull << 56) | (8ull << 48) | dev->fau_gpu;    /* MOVE48 r8 FAU_0 */
   /* PanVK's live RUN_COMPUTE selects SPD_1 and TSD_1 (FAU_0), so bind the
    * shader program at r18 and the thread storage at r26. */
   w[n++] = (1ull << 56) | (26ull << 48) | dev->tsd_gpu;   /* MOVE48 r26 TSD_1 */
   w[n++] = (1ull << 56) | (18ull << 48) | dev->spd_gpu;   /* MOVE48 r18 SPD_1 */
   /* Compute workgroup registers: 1x1x1 workgroup with merging allowed,
    * zero job offset, one workgroup.  RUN_COMPUTE hangs without them. */
   w[n++] = (2ull << 56) | (33ull << 48) | 0x80000000ull;  /* WG_SIZE */
   w[n++] = (2ull << 56) | (34ull << 48) | 0ull;           /* JOB_OFFSET_X */
   w[n++] = (2ull << 56) | (35ull << 48) | 0ull;           /* JOB_OFFSET_Y */
   w[n++] = (2ull << 56) | (36ull << 48) | 0ull;           /* JOB_OFFSET_Z */
   w[n++] = (2ull << 56) | (37ull << 48) | 1ull;           /* JOB_SIZE_X */
   w[n++] = (2ull << 56) | (38ull << 48) | 1ull;           /* JOB_SIZE_Y */
   w[n++] = (2ull << 56) | (39ull << 48) | 1ull;           /* JOB_SIZE_Z */
   w[n++] = (34ull << 56) | 1ull;                          /* REQ_RESOURCE compute */
   w[n++] = (4ull << 56) | (1ull << 42) | (1ull << 44);    /* RUN_COMPUTE, SPD/TSD sel 1 */
   w[n++] = (1ull << 56) | (8ull << 48) | dev->sync_gpu;    /* MOVE48 r8 */
   w[n++] = (2ull << 56) | (10ull << 48) | 1ull;            /* MOVE32 r10 */
   w[n++] = (37ull << 56) | (10ull << 32) | (8ull << 40);   /* SYNC_ADD32 */
   cache_clean(dev->ring_host, n * 8);

   volatile uint64_t *insert =
      (volatile uint64_t *)((char *)dev->user_io + 4096);
   *insert = n * 8;
   cache_clean((void *)insert, 8);
   __sync_synchronize();

   uint64_t kick_addr = dev->ring_gpu;
   if (ioctl(dev->mali_fd, _IOW(KBASE_IOCTL_TYPE, 37, uint64_t), &kick_addr))
      return -1;

   volatile uint64_t *sync = (volatile uint64_t *)dev->sync_host;
   for (int i = 0; i < 500; i++) {
      cache_invalidate(dev->sync_host, 8);
      if (*sync >= 1) {
         cache_invalidate(dev->canary_host, 4);
         fprintf(stderr, "nula-icd: canary 0x%08x\n",
                 *(volatile uint32_t *)dev->canary_host);
         return 0;
      }
      usleep(10000);
   }
   return -1;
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
   kbase_setup_submission(dev);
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

static VKAPI_ATTR VkResult VKAPI_CALL
nula_CreateShaderModule(VkDevice device, const VkShaderModuleCreateInfo *info,
                        const VkAllocationCallbacks *alloc,
                        VkShaderModule *out)
{
   (void)device; (void)info; (void)alloc;
   struct nula_shader *o = calloc(1, sizeof(*o));
   if (!o) return VK_ERROR_OUT_OF_HOST_MEMORY;
   o->magic = SHADER_MAGIC;
   *out = (VkShaderModule)o;
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_DestroyShaderModule(VkDevice device, VkShaderModule m,
                         const VkAllocationCallbacks *alloc)
{
   (void)device; (void)alloc; free((void *)m);
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_CreateDescriptorSetLayout(VkDevice device,
                               const VkDescriptorSetLayoutCreateInfo *info,
                               const VkAllocationCallbacks *alloc,
                               VkDescriptorSetLayout *out)
{
   (void)device; (void)info; (void)alloc;
   struct nula_dsl *o = calloc(1, sizeof(*o));
   if (!o) return VK_ERROR_OUT_OF_HOST_MEMORY;
   o->magic = DSL_MAGIC;
   *out = (VkDescriptorSetLayout)o;
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_DestroyDescriptorSetLayout(VkDevice device, VkDescriptorSetLayout l,
                                const VkAllocationCallbacks *alloc)
{
   (void)device; (void)alloc; free((void *)l);
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_CreatePipelineLayout(VkDevice device,
                          const VkPipelineLayoutCreateInfo *info,
                          const VkAllocationCallbacks *alloc,
                          VkPipelineLayout *out)
{
   (void)device; (void)info; (void)alloc;
   struct nula_pl *o = calloc(1, sizeof(*o));
   if (!o) return VK_ERROR_OUT_OF_HOST_MEMORY;
   o->magic = PL_MAGIC;
   *out = (VkPipelineLayout)o;
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_DestroyPipelineLayout(VkDevice device, VkPipelineLayout l,
                           const VkAllocationCallbacks *alloc)
{
   (void)device; (void)alloc; free((void *)l);
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_CreateComputePipelines(VkDevice device, VkPipelineCache cache,
                            uint32_t count,
                            const VkComputePipelineCreateInfo *infos,
                            const VkAllocationCallbacks *alloc,
                            VkPipeline *out)
{
   (void)device; (void)cache; (void)infos; (void)alloc;
   for (uint32_t i = 0; i < count; i++) {
      struct nula_pipeline *o = calloc(1, sizeof(*o));
      if (!o) return VK_ERROR_OUT_OF_HOST_MEMORY;
      o->magic = PIPE_MAGIC;
      out[i] = (VkPipeline)o;
   }
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_DestroyPipeline(VkDevice device, VkPipeline p,
                     const VkAllocationCallbacks *alloc)
{
   (void)device; (void)alloc; free((void *)p);
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_CreateCommandPool(VkDevice device, const VkCommandPoolCreateInfo *info,
                       const VkAllocationCallbacks *alloc,
                       VkCommandPool *out)
{
   (void)device; (void)info; (void)alloc;
   struct nula_cmd_pool *o = calloc(1, sizeof(*o));
   if (!o) return VK_ERROR_OUT_OF_HOST_MEMORY;
   o->magic = POOL_MAGIC;
   *out = (VkCommandPool)o;
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_DestroyCommandPool(VkDevice device, VkCommandPool pool,
                        const VkAllocationCallbacks *alloc)
{
   (void)device; (void)alloc; free((void *)pool);
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_AllocateCommandBuffers(VkDevice device,
                            const VkCommandBufferAllocateInfo *info,
                            VkCommandBuffer *out)
{
   (void)device;
   for (uint32_t i = 0; i < info->commandBufferCount; i++) {
      struct nula_cmd_buf *o = calloc(1, sizeof(*o));
      if (!o) return VK_ERROR_OUT_OF_HOST_MEMORY;
      o->magic = CMD_MAGIC;
      out[i] = (VkCommandBuffer)o;
   }
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_FreeCommandBuffers(VkDevice device, VkCommandPool pool,
                        uint32_t count, const VkCommandBuffer *bufs)
{
   (void)device; (void)pool;
   for (uint32_t i = 0; i < count; i++) free((void *)bufs[i]);
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_BeginCommandBuffer(VkCommandBuffer cb, const VkCommandBufferBeginInfo *info)
{
   (void)info;
   struct nula_cmd_buf *c = (struct nula_cmd_buf *)cb;
   c->has_dispatch = 0;
   return VK_SUCCESS;
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_EndCommandBuffer(VkCommandBuffer cb)
{
   (void)cb;
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_CmdBindPipeline(VkCommandBuffer cb, VkPipelineBindPoint bp, VkPipeline p)
{
   (void)cb; (void)bp; (void)p;
}

static VKAPI_ATTR void VKAPI_CALL
nula_CmdDispatch(VkCommandBuffer cb, uint32_t x, uint32_t y, uint32_t z)
{
   struct nula_cmd_buf *c = (struct nula_cmd_buf *)cb;
   c->x = x; c->y = y; c->z = z;
   c->has_dispatch = 1;
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_CreateFence(VkDevice device, const VkFenceCreateInfo *info,
                 const VkAllocationCallbacks *alloc, VkFence *out)
{
   (void)device; (void)alloc;
   struct nula_fence *o = calloc(1, sizeof(*o));
   if (!o) return VK_ERROR_OUT_OF_HOST_MEMORY;
   o->magic = FENCE_MAGIC;
   o->signaled = (info->flags & VK_FENCE_CREATE_SIGNALED_BIT) ? 1 : 0;
   *out = (VkFence)o;
   return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL
nula_DestroyFence(VkDevice device, VkFence fence,
                  const VkAllocationCallbacks *alloc)
{
   (void)device; (void)alloc; free((void *)fence);
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_GetFenceStatus(VkDevice device, VkFence fence)
{
   (void)device;
   return ((struct nula_fence *)fence)->signaled ? VK_SUCCESS : VK_NOT_READY;
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_WaitForFences(VkDevice device, uint32_t count, const VkFence *fences,
                   VkBool32 wait_all, uint64_t timeout)
{
   (void)device; (void)wait_all; (void)timeout;
   for (int i = 0; i < 2000; i++) {
      uint32_t done = 0;
      for (uint32_t f = 0; f < count; f++)
         done += ((struct nula_fence *)fences[f])->signaled != 0;
      if (done == count)
         return VK_SUCCESS;
      usleep(1000);
   }
   return VK_TIMEOUT;
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_ResetFences(VkDevice device, uint32_t count, const VkFence *fences)
{
   (void)device;
   for (uint32_t i = 0; i < count; i++)
      ((struct nula_fence *)fences[i])->signaled = 0;
   return VK_SUCCESS;
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_QueueSubmit(VkQueue queue, uint32_t count, const VkSubmitInfo *submits,
                 VkFence fence)
{
   (void)queue;
   int failed = 0;
   for (uint32_t i = 0; i < count; i++) {
      for (uint32_t j = 0; j < submits[i].commandBufferCount; j++) {
         if (nula_submit_compute(&g_dev,
                                 (struct nula_cmd_buf *)submits[i]
                                    .pCommandBuffers[j]))
            failed = 1;
      }
   }
   if (fence)
      ((struct nula_fence *)fence)->signaled = failed ? 0 : 1;
   return failed ? VK_ERROR_DEVICE_LOST : VK_SUCCESS;
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_QueueWaitIdle(VkQueue queue)
{
   (void)queue;
   return VK_SUCCESS;
}

static VKAPI_ATTR VkResult VKAPI_CALL
nula_DeviceWaitIdle(VkDevice device)
{
   (void)device;
   return VK_SUCCESS;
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
   F(CreateShaderModule);
   F(DestroyShaderModule);
   F(CreateDescriptorSetLayout);
   F(DestroyDescriptorSetLayout);
   F(CreatePipelineLayout);
   F(DestroyPipelineLayout);
   F(CreateComputePipelines);
   F(DestroyPipeline);
   F(CreateCommandPool);
   F(DestroyCommandPool);
   F(AllocateCommandBuffers);
   F(FreeCommandBuffers);
   F(BeginCommandBuffer);
   F(EndCommandBuffer);
   F(CmdBindPipeline);
   F(CmdDispatch);
   F(CreateFence);
   F(DestroyFence);
   F(GetFenceStatus);
   F(WaitForFences);
   F(ResetFences);
   F(QueueSubmit);
   F(QueueWaitIdle);
   F(DeviceWaitIdle);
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
   if (!strcmp(name, "vkCreateShaderModule"))
      return (PFN_vkVoidFunction)nula_CreateShaderModule;
   if (!strcmp(name, "vkDestroyShaderModule"))
      return (PFN_vkVoidFunction)nula_DestroyShaderModule;
   if (!strcmp(name, "vkCreateDescriptorSetLayout"))
      return (PFN_vkVoidFunction)nula_CreateDescriptorSetLayout;
   if (!strcmp(name, "vkDestroyDescriptorSetLayout"))
      return (PFN_vkVoidFunction)nula_DestroyDescriptorSetLayout;
   if (!strcmp(name, "vkCreatePipelineLayout"))
      return (PFN_vkVoidFunction)nula_CreatePipelineLayout;
   if (!strcmp(name, "vkDestroyPipelineLayout"))
      return (PFN_vkVoidFunction)nula_DestroyPipelineLayout;
   if (!strcmp(name, "vkCreateComputePipelines"))
      return (PFN_vkVoidFunction)nula_CreateComputePipelines;
   if (!strcmp(name, "vkDestroyPipeline"))
      return (PFN_vkVoidFunction)nula_DestroyPipeline;
   if (!strcmp(name, "vkCreateCommandPool"))
      return (PFN_vkVoidFunction)nula_CreateCommandPool;
   if (!strcmp(name, "vkDestroyCommandPool"))
      return (PFN_vkVoidFunction)nula_DestroyCommandPool;
   if (!strcmp(name, "vkAllocateCommandBuffers"))
      return (PFN_vkVoidFunction)nula_AllocateCommandBuffers;
   if (!strcmp(name, "vkFreeCommandBuffers"))
      return (PFN_vkVoidFunction)nula_FreeCommandBuffers;
   if (!strcmp(name, "vkBeginCommandBuffer"))
      return (PFN_vkVoidFunction)nula_BeginCommandBuffer;
   if (!strcmp(name, "vkEndCommandBuffer"))
      return (PFN_vkVoidFunction)nula_EndCommandBuffer;
   if (!strcmp(name, "vkCmdBindPipeline"))
      return (PFN_vkVoidFunction)nula_CmdBindPipeline;
   if (!strcmp(name, "vkCmdDispatch"))
      return (PFN_vkVoidFunction)nula_CmdDispatch;
   if (!strcmp(name, "vkCreateFence"))
      return (PFN_vkVoidFunction)nula_CreateFence;
   if (!strcmp(name, "vkDestroyFence"))
      return (PFN_vkVoidFunction)nula_DestroyFence;
   if (!strcmp(name, "vkGetFenceStatus"))
      return (PFN_vkVoidFunction)nula_GetFenceStatus;
   if (!strcmp(name, "vkWaitForFences"))
      return (PFN_vkVoidFunction)nula_WaitForFences;
   if (!strcmp(name, "vkResetFences"))
      return (PFN_vkVoidFunction)nula_ResetFences;
   if (!strcmp(name, "vkQueueSubmit"))
      return (PFN_vkVoidFunction)nula_QueueSubmit;
   if (!strcmp(name, "vkQueueWaitIdle"))
      return (PFN_vkVoidFunction)nula_QueueWaitIdle;
   if (!strcmp(name, "vkDeviceWaitIdle"))
      return (PFN_vkVoidFunction)nula_DeviceWaitIdle;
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
