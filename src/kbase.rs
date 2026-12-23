//! Minimal kbase uAPI bindings.
//!
//! The ioctl numbers and struct layouts are the ARM kbase kernel ABI; the
//! definitions here are written from the uAPI contract, not copied from
//! another user-space driver.

use std::fs::{File, OpenOptions};
use std::io;
use std::mem::size_of;
use std::os::unix::io::AsRawFd;

pub const KBASE_IOCTL_TYPE: u32 = 0x80;

const IOC_NRBITS: u32 = 8;
const IOC_TYPEBITS: u32 = 8;
const IOC_SIZEBITS: u32 = 14;
const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = IOC_NRSHIFT + IOC_NRBITS;
const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + IOC_TYPEBITS;
const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + IOC_SIZEBITS;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

const fn ioc(dir: u32, ty: u32, nr: u32, size: usize) -> u64 {
    ((dir as u64) << IOC_DIRSHIFT)
        | ((ty as u64) << IOC_TYPESHIFT)
        | ((nr as u64) << IOC_NRSHIFT)
        | ((size as u64) << IOC_SIZESHIFT)
}

pub const fn iow<T>(ty: u32, nr: u32) -> u64 {
    ioc(IOC_WRITE, ty, nr, size_of::<T>())
}

pub const fn iowr<T>(ty: u32, nr: u32) -> u64 {
    ioc(IOC_WRITE | IOC_READ, ty, nr, size_of::<T>())
}

// ---- handshake ---------------------------------------------------------

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct VersionCheck {
    pub major: u16,
    pub minor: u16,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct SetFlags {
    pub create_flags: u32,
}

// ---- GPU properties ----------------------------------------------------

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct GpuProps {
    pub buffer: u64,
    pub size: u32,
    pub flags: u32,
}

pub const GPUPROP_PRODUCT_ID: u32 = 1;
pub const GPUPROP_VERSION_STATUS: u32 = 2;
pub const GPUPROP_MINOR_REVISION: u32 = 3;
pub const GPUPROP_MAJOR_REVISION: u32 = 4;
pub const GPUPROP_GPU_FREQ_KHZ_MAX: u32 = 6;
pub const GPUPROP_RAW_COHERENCY_MODE: u32 = 82;

// ---- memory ------------------------------------------------------------

pub const MEM_PROT_CPU_RD: u64 = 1 << 0;
pub const MEM_PROT_CPU_WR: u64 = 1 << 1;
pub const MEM_PROT_GPU_RD: u64 = 1 << 2;
pub const MEM_PROT_GPU_WR: u64 = 1 << 3;
pub const MEM_UNCACHED_GPU: u64 = 1 << 21;
pub const MEM_PROT_GPU_EX: u64 = 1 << 4;

/// Input is four u64s; output overlays `flags` at 0 and `gpu_va` at 8.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct MemAlloc {
    pub va_pages: u64,
    pub commit_pages: u64,
    pub extension: u64,
    pub flags: u64,
}

impl MemAlloc {
    pub fn out_flags(&self) -> u64 {
        self.va_pages
    }
    pub fn out_gpu_va(&self) -> u64 {
        self.commit_pages
    }
}

/// CS global interface query.  The first four u32s are the input fields,
/// the output overlays the same 24 bytes.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct CsGetGlbIface {
    pub max_group_num: u32,
    pub max_total_stream_num: u32,
    pub groups_ptr: u64,
    pub streams_ptr: u64,
}

impl CsGetGlbIface {
    pub fn out(&self) -> [u32; 6] {
        // The union overlays: six u32s over the same storage.
        let bytes = unsafe {
            std::slice::from_raw_parts(self as *const Self as *const u8, 24)
        };
        let mut out = [0u32; 6];
        for (i, v) in out.iter_mut().enumerate() {
            *v = u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
        }
        out
    }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct CsStreamControl {
    pub features: u32,
    pub padding: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct CsGroupControl {
    pub features: u32,
    pub stream_num: u32,
    pub suspend_size: u32,
    pub padding: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct MemExecInit {
    pub va_pages: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct MemJitInit {
    pub va_pages: u64,
    pub max_allocations: u8,
    pub trim_level: u8,
    pub group_id: u8,
    pub padding: [u8; 5],
    pub phys_pages: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct TilerHeapInit {
    pub chunk_size: u32,
    pub initial_chunks: u32,
    pub max_chunks: u32,
    pub target_in_flight: u16,
    pub group_id: u8,
    pub padding: u8,
    pub buf_desc_va: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct TilerHeapInitOut {
    pub gpu_heap_va: u64,
    pub first_chunk_va: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct TilerHeapTerm {
    pub gpu_heap_va: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct MemFree {
    pub gpu_addr: u64,
}

// ---- CSF command queues ------------------------------------------------

/// Queue-group create, uAPI 1.18 layout (40 bytes).
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct CsGroupCreate {
    pub tiler_mask: u64,
    pub fragment_mask: u64,
    pub compute_mask: u64,
    pub cs_min: u8,
    pub priority: u8,
    pub tiler_max: u8,
    pub fragment_max: u8,
    pub compute_max: u8,
    pub csi_handlers: u8,
    pub padding: [u8; 2],
    pub dvs_buf: u64,
}

/// Queue-group create, newer uAPI layout (112 bytes): the same input
/// prefix followed by reserved space.  PanVK negotiates this size on the
/// same kernel; extra bytes are zero.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct CsGroupCreate112 {
    pub tiler_mask: u64,
    pub fragment_mask: u64,
    pub compute_mask: u64,
    pub cs_min: u8,
    pub priority: u8,
    pub tiler_max: u8,
    pub fragment_max: u8,
    pub compute_max: u8,
    pub csi_handlers: u8,
    pub padding: [u8; 2],
    pub dvs_buf: u64,
    pub reserved: [u64; 9],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct CsGroupCreateOut {
    pub group_handle: u8,
    pub padding: [u8; 3],
    pub group_uid: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct CsQueueRegister {
    pub buffer_gpu_addr: u64,
    pub buffer_size: u32,
    pub priority: u8,
    pub padding: [u8; 3],
}

/// Input is the map request; output overlays `mmap_handle` at 0.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct CsQueueBind {
    pub buffer_gpu_addr: u64,
    pub group_handle: u8,
    pub csi_index: u8,
    pub padding: [u8; 6],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct CsQueueKick {
    pub buffer_gpu_addr: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct CsQueueTerminate {
    pub buffer_gpu_addr: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct CsGroupTerminate {
    pub group_handle: u8,
    pub padding: [u8; 7],
}

/// USER_IO pages returned by the bind cookie: doorbell, input, output.
pub const CS_USER_IO_PAGES: usize = 3;
pub const CS_INPUT_INSERT: usize = 0x0;
pub const CS_INPUT_EXTRACT_INIT: usize = 0x8;
pub const CS_OUTPUT_EXTRACT: usize = 0x0;
pub const CS_OUTPUT_ACTIVE: usize = 0x8;

// ---- device ------------------------------------------------------------

pub struct Device {
    file: File,
}

pub const VERSION_CHECK_CSF: u64 =
    iowr::<VersionCheck>(KBASE_IOCTL_TYPE, 52);
pub const SET_FLAGS: u64 = iow::<SetFlags>(KBASE_IOCTL_TYPE, 1);
pub const GET_GPUPROPS: u64 = iow::<GpuProps>(KBASE_IOCTL_TYPE, 3);
pub const MEM_ALLOC: u64 = iowr::<MemAlloc>(KBASE_IOCTL_TYPE, 5);
pub const MEM_FREE: u64 = iow::<MemFree>(KBASE_IOCTL_TYPE, 7);
pub const MEM_EXEC_INIT: u64 = iow::<MemExecInit>(KBASE_IOCTL_TYPE, 38);
pub const MEM_JIT_INIT: u64 = iow::<MemJitInit>(KBASE_IOCTL_TYPE, 14);
pub const CS_GET_GLB_IFACE: u64 = iowr::<CsGetGlbIface>(KBASE_IOCTL_TYPE, 51);
pub const TILER_HEAP_INIT: u64 = iowr::<TilerHeapInit>(KBASE_IOCTL_TYPE, 48);
pub const TILER_HEAP_TERM: u64 = iow::<TilerHeapTerm>(KBASE_IOCTL_TYPE, 49);
pub const CS_QUEUE_REGISTER: u64 = iow::<CsQueueRegister>(KBASE_IOCTL_TYPE, 36);
pub const CS_QUEUE_KICK: u64 = iow::<CsQueueKick>(KBASE_IOCTL_TYPE, 37);
pub const CS_QUEUE_BIND: u64 = iowr::<CsQueueBind>(KBASE_IOCTL_TYPE, 39);
pub const CS_QUEUE_TERMINATE: u64 = iow::<CsQueueTerminate>(KBASE_IOCTL_TYPE, 41);
pub const CS_GROUP_CREATE: u64 = iowr::<CsGroupCreate>(KBASE_IOCTL_TYPE, 58);
pub const CS_GROUP_CREATE_112: u64 =
    iowr::<CsGroupCreate112>(KBASE_IOCTL_TYPE, 58);
pub const CS_GROUP_TERMINATE: u64 = iow::<CsGroupTerminate>(KBASE_IOCTL_TYPE, 43);

impl Device {
    pub fn open() -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/mali0")?;
        Ok(Self { file })
    }

    pub fn fd(&self) -> i32 {
        self.file.as_raw_fd()
    }

    /// ioctl with a typed argument. Returns the ioctl's raw return value.
    pub fn ioctl<T>(&self, request: u64, arg: &mut T) -> io::Result<i32> {
        let ret = unsafe {
            libc::ioctl(self.fd(), request as libc::c_ulong, arg as *mut T)
        };
        if ret < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(ret)
        }
    }

    pub fn ioctl_ptr<T>(&self, request: u64, arg: *mut T) -> io::Result<i32> {
        let ret = unsafe {
            libc::ioctl(self.fd(), request as libc::c_ulong, arg)
        };
        if ret < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(ret)
        }
    }

    pub fn version_check(&self) -> io::Result<VersionCheck> {
        let mut v = VersionCheck::default();
        self.ioctl(VERSION_CHECK_CSF, &mut v)?;
        Ok(v)
    }

    pub fn set_flags(&self) -> io::Result<()> {
        let mut f = SetFlags::default();
        self.ioctl(SET_FLAGS, &mut f)?;
        Ok(())
    }

    pub fn gpu_props(&self) -> io::Result<Vec<u8>> {
        let mut req = GpuProps::default();
        let size = self.ioctl(GET_GPUPROPS, &mut req)? as usize;
        if size == 0 {
            return Err(io::Error::new(io::ErrorKind::Other, "empty props blob"));
        }
        let mut blob = vec![0u8; size];
        req.buffer = blob.as_mut_ptr() as u64;
        req.size = size as u32;
        self.ioctl(GET_GPUPROPS, &mut req)?;
        Ok(blob)
    }

    /// Allocate a GPU+CPU buffer and map it. Returns (mapping, gpu_va).
    pub fn alloc_map(&self, size: usize) -> io::Result<(*mut u8, u64)> {
        self.alloc_map_flags(size, 0)
    }

    /// Initialise the executable (EXEC_VA) region.
    pub fn mem_exec_init(&self, pages: u64) -> io::Result<()> {
        let mut req = MemExecInit { va_pages: pages };
        self.ioctl(MEM_EXEC_INIT, &mut req)?;
        Ok(())
    }

    /// Initialise the JIT allocator (carves the CUSTOM_VA zone used by
    /// kernel-internal allocations such as tiler heaps).
    pub fn mem_jit_init(&self, total_pages: u64) -> io::Result<()> {
        let mut req = MemJitInit {
            va_pages: total_pages,
            max_allocations: 255,
            trim_level: 0,
            group_id: 0,
            padding: [0; 5],
            phys_pages: total_pages,
        };
        self.ioctl(MEM_JIT_INIT, &mut req)?;
        Ok(())
    }

    /// Create a tiler heap (kernel-managed). Returns (heap ctx VA, first chunk VA).
    pub fn tiler_heap_init(&self, chunk_size: u32, initial: u32, max: u32)
        -> io::Result<(u64, u64)>
    {
        let mut req = TilerHeapInit {
            chunk_size,
            initial_chunks: initial,
            max_chunks: max,
            target_in_flight: u16::MAX,
            group_id: 0,
            padding: 0,
            buf_desc_va: 0,
        };
        self.ioctl(TILER_HEAP_INIT, &mut req)?;
        // The output overlays the input prefix.
        let out = unsafe { *(&req as *const TilerHeapInit as *const TilerHeapInitOut) };
        Ok((out.gpu_heap_va, out.first_chunk_va))
    }

    pub fn tiler_heap_term(&self, gpu_heap_va: u64) -> io::Result<()> {
        let mut req = TilerHeapTerm { gpu_heap_va };
        self.ioctl(TILER_HEAP_TERM, &mut req)?;
        Ok(())
    }

    /// Same, with extra kbase allocation flags (e.g. GPU-uncached memory).
    pub fn alloc_map_flags(&self, size: usize, extra: u64) -> io::Result<(*mut u8, u64)> {
        let page_size = page_size();
        let pages = size.div_ceil(page_size) as u64;
        let mut alloc = MemAlloc {
            va_pages: pages,
            commit_pages: pages,
            extension: 0,
            flags: MEM_PROT_CPU_RD | MEM_PROT_CPU_WR | MEM_PROT_GPU_RD | MEM_PROT_GPU_WR
                | extra,
        };
        self.ioctl(MEM_ALLOC, &mut alloc)?;
        if extra != 0 {
            println!("mem_alloc flags: requested 0x{extra:x}, out 0x{:x}", alloc.out_flags());
        }
        let cookie = alloc.out_gpu_va();
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                (pages as usize) * page_size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                self.fd(),
                cookie as libc::off_t,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        // SAME_VA: the CPU mapping address is the GPU VA too.
        Ok((ptr as *mut u8, ptr as u64))
    }
}

pub fn page_size() -> usize {
    let ps = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if ps <= 0 {
        4096
    } else {
        ps as usize
    }
}

/// Parse a GPU properties blob into (key, value) pairs.
pub fn parse_props(blob: &[u8]) -> Vec<(u32, u64)> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 4 <= blob.len() {
        let hdr = u32::from_le_bytes(blob[off..off + 4].try_into().unwrap());
        off += 4;
        let key = hdr >> 2;
        let val_size = 1usize << (hdr & 3);
        if off + val_size > blob.len() {
            break;
        }
        let mut val = 0u64;
        for (i, b) in blob[off..off + val_size].iter().enumerate() {
            val |= (*b as u64) << (8 * i);
        }
        off += val_size;
        out.push((key, val));
    }
    out
}
