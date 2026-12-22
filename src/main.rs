//! nula - an independent user-space driver for the ARM Mali-G610 (CSF/kbase).
//!
//! Milestone 1 (probe): open /dev/mali0, complete the CSF handshake, read the
//! GPU property blob, allocate and map a GPU buffer.
//! Milestone 2a (queue): create a queue group, register/bind a command queue
//! and map its USER_IO pages.

mod kbase;

use kbase::*;
use std::env;
use std::io;
use std::slice;

fn handshake() -> io::Result<Device> {
    let dev = Device::open()?;
    let ver = dev.version_check()?;
    println!("kbase CSF uAPI: {}.{}", ver.major, ver.minor);
    dev.set_flags()?;
    println!("context created");
    Ok(dev)
}

fn probe() -> io::Result<()> {
    println!("page size: {}", page_size());
    let dev = handshake()?;

    let blob = dev.gpu_props()?;
    for (key, val) in parse_props(&blob) {
        match key {
            GPUPROP_PRODUCT_ID => println!("props: product_id      = 0x{val:x}"),
            GPUPROP_MAJOR_REVISION => println!("props: major_revision  = {val}"),
            GPUPROP_MINOR_REVISION => println!("props: minor_revision  = {val}"),
            GPUPROP_GPU_FREQ_KHZ_MAX => println!("props: gpu_freq_max    = {val} kHz"),
            GPUPROP_RAW_COHERENCY_MODE => println!("props: coherency_mode  = {val}"),
            _ => {}
        }
    }
    println!("props: {} bytes parsed", blob.len());

    let size = page_size();
    let (ptr, gpu_va) = dev.alloc_map(size)?;
    println!("BO: gpu_va = 0x{gpu_va:x}, size = {size}");
    println!("BO mapped at {ptr:p}");

    let buf = unsafe { slice::from_raw_parts_mut(ptr, size) };
    buf.fill(0xab);
    let ok = buf[0] == 0xab && buf[size - 1] == 0xab;
    println!(
        "CPU read-back: first=0x{:02x} last=0x{:02x} -> {}",
        buf[0],
        buf[size - 1],
        if ok { "OK" } else { "MISMATCH" }
    );

    unsafe { libc::munmap(ptr as *mut libc::c_void, size) };
    if !ok {
        return Err(io::Error::new(io::ErrorKind::Other, "read-back mismatch"));
    }
    println!("probe done");
    Ok(())
}

fn queue() -> io::Result<()> {
    let dev = handshake()?;
    let ps = page_size();

    let ring_size = 64 * 1024;
    let (ring_ptr, ring_va) = dev.alloc_map(ring_size)?;
    unsafe { std::ptr::write_bytes(ring_ptr, 0, ring_size) };
    println!("ring buffer: {ring_size} bytes at va 0x{ring_va:x}");

    let mut group = CsGroupCreate {
        tiler_mask: 1,
        fragment_mask: !0u64,
        compute_mask: !0u64,
        cs_min: 1,
        priority: 0,
        tiler_max: 1,
        fragment_max: 64,
        compute_max: 64,
        csi_handlers: 0,
        ..Default::default()
    };
    dev.ioctl(CS_GROUP_CREATE, &mut group)?;
    let group_handle = (group.tiler_mask & 0xff) as u8;
    let group_uid = (group.tiler_mask >> 32) as u32;
    println!("queue group created: handle={group_handle} uid={group_uid}");

    let mut reg = CsQueueRegister {
        buffer_gpu_addr: ring_va,
        buffer_size: ring_size as u32,
        priority: 0,
        padding: [0; 3],
    };
    dev.ioctl(CS_QUEUE_REGISTER, &mut reg)?;
    println!("queue registered");

    let mut bind = CsQueueBind {
        buffer_gpu_addr: ring_va,
        group_handle,
        csi_index: 0,
        padding: [0; 6],
    };
    dev.ioctl(CS_QUEUE_BIND, &mut bind)?;
    let user_io_handle = bind.buffer_gpu_addr;
    println!("queue bound: user_io mmap handle = 0x{user_io_handle:x}");

    let user_io_size = CS_USER_IO_PAGES * ps;
    let user_io = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            user_io_size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            dev.fd(),
            user_io_handle as libc::off_t,
        )
    };
    if user_io == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    let base = user_io as *mut u8;
    let input = unsafe { base.add(ps) };
    let output = unsafe { base.add(2 * ps) };

    let insert = unsafe { (input.add(CS_INPUT_INSERT) as *const u64).read() };
    let extract_init = unsafe { (input.add(CS_INPUT_EXTRACT_INIT) as *const u64).read() };
    let extract = unsafe { (output.add(CS_OUTPUT_EXTRACT) as *const u64).read() };
    let active = unsafe { (output.add(CS_OUTPUT_ACTIVE) as *const u32).read() };
    println!(
        "queue state: insert={insert} extract_init={extract_init} extract={extract} active={active}"
    );

    unsafe { libc::munmap(user_io, user_io_size) };
    let mut term = CsQueueTerminate {
        buffer_gpu_addr: ring_va,
    };
    dev.ioctl(CS_QUEUE_TERMINATE, &mut term)?;
    let mut group_term = CsGroupTerminate {
        group_handle,
        padding: [0; 7],
    };
    dev.ioctl(CS_GROUP_TERMINATE, &mut group_term)?;
    unsafe { libc::munmap(ring_ptr as *mut libc::c_void, ring_size) };

    println!("queue test done");
    Ok(())
}

fn main() {
    let cmd = env::args().nth(1).unwrap_or_else(|| "probe".to_string());
    let result = match cmd.as_str() {
        "queue" => queue(),
        "probe" => probe(),
        other => {
            eprintln!("unknown command {other:?} (use probe or queue)");
            std::process::exit(2);
        }
    };
    if let Err(err) = result {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}
