/*
 * kbase_uapi.h - the subset of the ARM kbase kernel uAPI this driver uses.
 *
 * The ioctl numbers and struct layouts are a kernel ABI, defined by ARM's
 * mali_kbase_ioctl.h (GPL-2.0 WITH Linux-syscall-note).  Only what is needed
 * is declared here, with our own names for the parts we consume.
 */
#ifndef MALIDRV_KBASE_UAPI_H
#define MALIDRV_KBASE_UAPI_H

#include <linux/ioctl.h>
#include <linux/types.h>

#define KBASE_IOCTL_TYPE 0x80

/* ---- handshake ------------------------------------------------------- */

struct kbase_version_check {
    __u16 major;
    __u16 minor;
};
/* CSF flavour of the device (arch >= 10).  The JM flavour uses nr 0. */
#define KBASE_VERSION_CHECK_CSF \
    _IOWR(KBASE_IOCTL_TYPE, 52, struct kbase_version_check)

struct kbase_set_flags {
    __u32 create_flags;
};
#define KBASE_SET_FLAGS \
    _IOW(KBASE_IOCTL_TYPE, 1, struct kbase_set_flags)

/* ---- GPU properties -------------------------------------------------- */

struct kbase_get_gpuprops {
    __u64 buffer;
    __u32 size;
    __u32 flags;
};
/* Returns the blob length when buffer == 0 and fills it on the second call. */
#define KBASE_GET_GPUPROPS \
    _IOW(KBASE_IOCTL_TYPE, 3, struct kbase_get_gpuprops)

/* Blob entry: 4-byte header (key << 2 | size_code), then the value.
 * size_code: 0 = u8, 1 = u16, 2 = u32, 3 = u64. */
#define KBASE_GPUPROP_PRODUCT_ID        1
#define KBASE_GPUPROP_VERSION_STATUS    2
#define KBASE_GPUPROP_MINOR_REVISION    3
#define KBASE_GPUPROP_MAJOR_REVISION    4
#define KBASE_GPUPROP_GPU_FREQ_KHZ_MAX  6
#define KBASE_GPUPROP_RAW_COHERENCY_MODE 82

/* ---- memory ---------------------------------------------------------- */

union kbase_mem_alloc {
    struct {
        __u64 va_pages;
        __u64 commit_pages;
        __u64 extension;
        __u64 flags;
    } in;
    struct {
        __u64 flags;
        __u64 gpu_va;
    } out;
};
#define KBASE_MEM_ALLOC \
    _IOWR(KBASE_IOCTL_TYPE, 5, union kbase_mem_alloc)

struct kbase_mem_free {
    __u64 gpu_addr;
};
#define KBASE_MEM_FREE \
    _IOW(KBASE_IOCTL_TYPE, 7, struct kbase_mem_free)

#define BASE_MEM_PROT_CPU_RD ((__u64)1 << 0)
#define BASE_MEM_PROT_CPU_WR ((__u64)1 << 1)
#define BASE_MEM_PROT_GPU_RD ((__u64)1 << 2)
#define BASE_MEM_PROT_GPU_WR ((__u64)1 << 3)

#endif
