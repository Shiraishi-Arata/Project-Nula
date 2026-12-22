/*
 * probe.c - milestone 1: talk to /dev/mali0 from scratch.
 *
 * Opens the Mali device, completes the CSF version-check handshake, reads the
 * GPU property blob, allocates one page of GPU-visible memory, maps it into the
 * CPU and verifies the mapping.  No Mesa code is involved.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

#include "kbase_uapi.h"

static int mali_fd = -1;
static long page_size;

static int
do_ioctl(unsigned long req, void *arg, const char *what)
{
   errno = 0;
   int ret = ioctl(mali_fd, req, arg);
   if (ret < 0) {
      fprintf(stderr, "ioctl(%s) failed: %s\n", what, strerror(errno));
      return -1;
   }
   return ret;
}

static void
dump_props(const uint8_t *blob, size_t size)
{
   size_t off = 0;
   while (off + 4 <= size) {
      uint32_t hdr;
      memcpy(&hdr, blob + off, sizeof(hdr));
      off += 4;
      unsigned key = hdr >> 2, size_code = hdr & 3, val_size = 1u << size_code;
      if (off + val_size > size) {
         fprintf(stderr, "props: truncated entry key=%u\n", key);
         break;
      }
      uint64_t val = 0;
      memcpy(&val, blob + off, val_size);
      off += val_size;
      switch (key) {
      case KBASE_GPUPROP_PRODUCT_ID:
         printf("props: product_id      = 0x%llx\n", (unsigned long long)val);
         break;
      case KBASE_GPUPROP_MAJOR_REVISION:
         printf("props: major_revision  = %llu\n", (unsigned long long)val);
         break;
      case KBASE_GPUPROP_MINOR_REVISION:
         printf("props: minor_revision  = %llu\n", (unsigned long long)val);
         break;
      case KBASE_GPUPROP_GPU_FREQ_KHZ_MAX:
         printf("props: gpu_freq_max    = %llu kHz\n", (unsigned long long)val);
         break;
      case KBASE_GPUPROP_RAW_COHERENCY_MODE:
         printf("props: coherency_mode  = %llu\n", (unsigned long long)val);
         break;
      default:
         break;
      }
   }
   printf("props: %zu bytes parsed (%zu consumed)\n", size, off);
}

int
main(void)
{
   page_size = sysconf(_SC_PAGESIZE);
   printf("page size: %ld\n", page_size);

   mali_fd = open("/dev/mali0", O_RDWR | O_CLOEXEC);
   if (mali_fd < 0) {
      fprintf(stderr, "open /dev/mali0: %s\n", strerror(errno));
      return 1;
   }

   struct kbase_version_check ver = {0};
   if (do_ioctl(KBASE_VERSION_CHECK_CSF, &ver, "version_check") < 0)
      return 1;
   printf("kbase CSF uAPI: %u.%u\n", ver.major, ver.minor);

   struct kbase_set_flags flags = {0};
   if (do_ioctl(KBASE_SET_FLAGS, &flags, "set_flags") < 0)
      return 1;
   printf("context created\n");

   struct kbase_get_gpuprops props = {0};
   int blob_size = do_ioctl(KBASE_GET_GPUPROPS, &props, "gpuprops probe");
   if (blob_size <= 0) {
      fprintf(stderr, "gpuprops: unusable size %d\n", blob_size);
      return 1;
   }
   uint8_t *blob = calloc(1, blob_size);
   if (!blob)
      return 1;
   props.buffer = (uintptr_t)blob;
   props.size = (uint32_t)blob_size;
   if (do_ioctl(KBASE_GET_GPUPROPS, &props, "gpuprops fill") < 0) {
      free(blob);
      return 1;
   }
   dump_props(blob, blob_size);
   free(blob);

   union kbase_mem_alloc alloc = {
      .in = {
         .va_pages = 1,
         .commit_pages = 1,
         .extension = 0,
         .flags = BASE_MEM_PROT_CPU_RD | BASE_MEM_PROT_CPU_WR |
                  BASE_MEM_PROT_GPU_RD | BASE_MEM_PROT_GPU_WR,
      },
   };
   if (do_ioctl(KBASE_MEM_ALLOC, &alloc, "mem_alloc") < 0)
      return 1;
   printf("BO: mmap cookie/gpu_va = 0x%llx, flags = 0x%llx\n",
          (unsigned long long)alloc.out.gpu_va,
          (unsigned long long)alloc.out.flags);

   void *cpu = mmap(NULL, page_size, PROT_READ | PROT_WRITE, MAP_SHARED,
                    mali_fd, alloc.out.gpu_va);
   if (cpu == MAP_FAILED) {
      fprintf(stderr, "mmap: %s\n", strerror(errno));
      return 1;
   }
   printf("BO mapped at %p\n", cpu);

   memset(cpu, 0xab, page_size);
   unsigned char *bytes = cpu;
   int ok = bytes[0] == 0xab && bytes[page_size - 1] == 0xab;
   printf("CPU read-back: first=0x%02x last=0x%02x -> %s\n",
          bytes[0], bytes[page_size - 1], ok ? "OK" : "MISMATCH");

   /* SAME_VA regions are freed by munmap (free-on-close). */
   munmap(cpu, page_size);
   close(mali_fd);
   printf("probe done\n");
   return ok ? 0 : 1;
}
