//! nula - an independent user-space driver for the ARM Mali-G610 (CSF/kbase).
//!
//! Milestone 1 (probe): open /dev/mali0, complete the CSF handshake, read the
//! GPU property blob, allocate and map a GPU buffer.
//! Milestone 2a (queue): create a queue group, register/bind a command queue
//! and map its USER_IO pages.

mod asm;
mod isa;
mod frag;
mod genxml;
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


// ---- aarch64 cache maintenance ----------------------------------------

const CACHELINE: usize = 64;

#[cfg(target_arch = "aarch64")]
unsafe fn cache_clean(ptr: *const u8, len: usize) {
    use std::arch::asm;
    let mut p = (ptr as usize) & !(CACHELINE - 1);
    let end = (ptr as usize + len + CACHELINE - 1) & !(CACHELINE - 1);
    while p < end {
        asm!("dc cvac, {}", in(reg) p, options(nostack));
        p += CACHELINE;
    }
    asm!("dsb sy", options(nostack));
}

#[cfg(not(target_arch = "aarch64"))]
unsafe fn cache_clean(_ptr: *const u8, _len: usize) {}

#[cfg(target_arch = "aarch64")]
unsafe fn cache_invalidate(ptr: *const u8, len: usize) {
    use std::arch::asm;
    let mut p = (ptr as usize) & !(CACHELINE - 1);
    let end = (ptr as usize + len + CACHELINE - 1) & !(CACHELINE - 1);
    while p < end {
        asm!("dc civac, {}", in(reg) p, options(nostack));
        p += CACHELINE;
    }
    asm!("dsb sy", options(nostack));
}

#[cfg(not(target_arch = "aarch64"))]
unsafe fn cache_invalidate(_ptr: *const u8, _len: usize) {}

/// Drain CPU stores to the point of coherency shared with the GPU.
#[cfg(target_arch = "aarch64")]
unsafe fn gpu_wmb() {
    std::arch::asm!("dsb sy", options(nostack));
}

#[cfg(not(target_arch = "aarch64"))]
unsafe fn gpu_wmb() {
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
}


/// Submit one NOP instruction and observe the firmware consume it.
fn submit() -> io::Result<()> {
    let dev = handshake()?;
    let ps = page_size();

    let ring_size = 64 * 1024;
    let (ring_ptr, ring_va) = dev.alloc_map(ring_size)?;
    unsafe { std::ptr::write_bytes(ring_ptr, 0, ring_size) };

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

    let mut reg = CsQueueRegister {
        buffer_gpu_addr: ring_va,
        buffer_size: ring_size as u32,
        priority: 0,
        padding: [0; 3],
    };
    dev.ioctl(CS_QUEUE_REGISTER, &mut reg)?;

    let mut bind = CsQueueBind {
        buffer_gpu_addr: ring_va,
        group_handle,
        csi_index: 0,
        padding: [0; 6],
    };
    dev.ioctl(CS_QUEUE_BIND, &mut bind)?;
    let user_io_handle = bind.buffer_gpu_addr;

    let user_io_size = CS_USER_IO_PAGES * ps;
    let user_io = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            user_io_size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            dev.fd(),
            user_io_handle as libc::off_t,
        ) as *mut u8
    };
    if user_io == libc::MAP_FAILED as *mut u8 {
        return Err(io::Error::last_os_error());
    }
    let doorbell = user_io as *mut u32;
    let input = unsafe { user_io.add(ps) };
    let output = unsafe { user_io.add(2 * ps) };

    // One NOP instruction: 128 bits, opcode 0 in the second 32-bit word.
    let nop = [0u8; 16];
    unsafe {
        std::ptr::copy_nonoverlapping(nop.as_ptr(), ring_ptr, nop.len());
        cache_clean(ring_ptr, nop.len());
    }

    // Publish CS_INSERT and ring the doorbell.
    const CMD_LEN: u64 = 16;
    unsafe {
        (input.add(CS_INPUT_INSERT) as *mut u64).write_volatile(CMD_LEN);
        cache_clean(input.add(CS_INPUT_INSERT), 8);
        gpu_wmb();
    }
    let active = unsafe { (output.add(CS_OUTPUT_ACTIVE) as *const u32).read_volatile() };
    println!("active before kick: {active}");
    if active != 0 {
        unsafe {
            doorbell.write_volatile(1);
            gpu_wmb();
        }
    }
    let active_after_bell =
        unsafe { (output.add(CS_OUTPUT_ACTIVE) as *const u32).read_volatile() };
    if active == 0 || active_after_bell != 0 {
        let mut kick = CsQueueKick {
            buffer_gpu_addr: ring_va,
        };
        dev.ioctl(CS_QUEUE_KICK, &mut kick)?;
        println!("kick ioctl sent");
    } else {
        println!("doorbell consumed");
    }

    let mut extract = 0u64;
    for _ in 0..300 {
        unsafe { cache_invalidate(output.add(CS_OUTPUT_EXTRACT), 8) };
        extract = unsafe { (output.add(CS_OUTPUT_EXTRACT) as *const u64).read_volatile() };
        if extract >= CMD_LEN {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let active_end = unsafe { (output.add(CS_OUTPUT_ACTIVE) as *const u32).read_volatile() };
    println!("after NOP: insert={CMD_LEN} extract={extract} active={active_end}");
    let ok = extract >= CMD_LEN;

    unsafe { libc::munmap(user_io as *mut libc::c_void, user_io_size) };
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

    if ok {
        println!("submit test done");
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::TimedOut, "firmware did not consume the NOP"))
    }
}


// ---- CSF instruction encoding (v10) ------------------------------------

fn instr(word0: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&word0.to_le_bytes());
    b
}

/// MOVE48: 48-bit immediate into a register.
fn move48(dst: u8, imm: u64) -> [u8; 16] {
    assert!(imm < 1 << 48);
    instr(imm | ((dst as u64) << 48) | (1 << 56))
}

/// MOVE32: 32-bit immediate into a register.
fn move32(dst: u8, imm: u32) -> [u8; 16] {
    instr((imm as u64) | ((dst as u64) << 48) | (2 << 56))
}

/// SYNC_ADD32: atomically add the value register to the address register.
fn sync_add32(scope: u8, data_reg: u8, addr_reg: u8) -> [u8; 16] {
    instr(((scope as u64) << 1)
        | ((data_reg as u64) << 32)
        | ((addr_reg as u64) << 40)
        | (37 << 56))
}

/// Submit MOVE48/MOVE32/SYNC_ADD32 and watch the GPU write the target BO.
fn synctest() -> io::Result<()> {
    let dev = handshake()?;
    let ps = page_size();

    // Target buffer the GPU will increment.
    let (target_ptr, target_va) = dev.alloc_map(ps)?;
    unsafe { std::ptr::write_bytes(target_ptr, 0, ps) };
    let target = unsafe { slice::from_raw_parts_mut(target_ptr, ps) };
    println!("target BO at va 0x{target_va:x}");

    let ring_size = 64 * 1024;
    let (ring_ptr, ring_va) = dev.alloc_map(ring_size)?;
    unsafe { std::ptr::write_bytes(ring_ptr, 0, ring_size) };
    // Extra live BOs, to test whether the number of allocations matters.
    let mut _extra: Vec<(*mut u8, u64)> = Vec::new();
    if let Ok(n) = std::env::var("NULA_S2_NALLOC") {
        let n: usize = n.parse().unwrap_or(0);
        for _ in 0..n {
            let (p, v) = dev.alloc_map(ps)?;
            unsafe { std::ptr::write_bytes(p, 0, ps) };
            _extra.push((p, v));
        }
        println!("extra BOs: {}", _extra.len());
    }
    // Allocate the sync target *after* the ring, like rendertest does.
    let (target_ptr, target_va) = if std::env::var("NULA_S2_LATE_TARGET").is_ok() {
        let (p, v) = dev.alloc_map(ps)?;
        unsafe { std::ptr::write_bytes(p, 0, ps) };
        println!("late target BO 0x{v:x}");
        (p, v)
    } else {
        (target_ptr, target_va)
    };
    let target = unsafe { slice::from_raw_parts_mut(target_ptr, ps) };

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

    let mut reg = CsQueueRegister {
        buffer_gpu_addr: ring_va,
        buffer_size: ring_size as u32,
        priority: 0,
        padding: [0; 3],
    };
    dev.ioctl(CS_QUEUE_REGISTER, &mut reg)?;

    let mut bind = CsQueueBind {
        buffer_gpu_addr: ring_va,
        group_handle,
        csi_index: 0,
        padding: [0; 6],
    };
    dev.ioctl(CS_QUEUE_BIND, &mut bind)?;
    let user_io_handle = bind.buffer_gpu_addr;

    // Allocate the sync target AFTER the queue is bound (like rendertest).
    let (target_ptr, target_va) = if std::env::var("NULA_S2_POST_BIND_TARGET").is_ok() {
        let (p, v) = dev.alloc_map(ps)?;
        unsafe { std::ptr::write_bytes(p, 0, ps) };
        println!("post-bind target BO 0x{v:x}");
        (p, v)
    } else {
        (target_ptr, target_va)
    };
    let target = unsafe { slice::from_raw_parts_mut(target_ptr, ps) };

    let user_io_size = CS_USER_IO_PAGES * ps;
    let user_io = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            user_io_size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            dev.fd(),
            user_io_handle as libc::off_t,
        ) as *mut u8
    };
    if user_io == libc::MAP_FAILED as *mut u8 {
        return Err(io::Error::last_os_error());
    }
    let input = unsafe { user_io.add(ps) };
    let output = unsafe { user_io.add(2 * ps) };

    // MOVE48 r8, target_va ; MOVE32 r10, 1 ; SYNC_ADD32 scope=System
    let mut stream: Vec<[u8; 16]> = Vec::new();
    if std::env::var("NULA_S2_CTX").is_ok() {
        let (ctx_ptr, ctx_va) = dev.alloc_map(ps)?;
        unsafe {
            std::ptr::write_bytes(ctx_ptr, 0, ps);
            (ctx_ptr as *mut u64).write_unaligned(target_va);
            cache_clean(ctx_ptr, 0x80);
        }
        println!("ctx BO 0x{ctx_va:x}");
        stream.push(move48(90, ctx_va));
    }
    if std::env::var("NULA_S2_TDESC").is_ok() {
        let (p, v) = dev.alloc_map(512 * 1024)?;
        unsafe { std::ptr::write_bytes(p, 0, 512 * 1024) };
        println!("tdesc BO 0x{v:x}");
    }
    if std::env::var("NULA_S2_SPD").is_ok() {
        let g = genxml::GenXml::load();
        let spd = g
            .pack_with_zero_defaults(
                "Shader Program",
                &[
                    ("Type", genxml::Value::Name("Shader")),
                    ("Stage", genxml::Value::Name("Fragment")),
                    ("Register allocation", genxml::Value::Name("64 Per Thread")),
                    ("Binary", genxml::Value::Num(target_va)),
                ],
            )
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        let (sp, sv) = write_words(&dev, &spd)?;
        let _ = sp;
        println!("spd BO 0x{sv:x}");
        stream.push(move48(20, sv));
    }
    stream.push(move48(8, target_va));
    if std::env::var("NULA_S2_R9").is_ok() {
        stream.push(move32(9, 0));
    }
    stream.push(move32(10, 1));
    stream.push(sync_add32(0, 10, 8));
    let mut off = 0usize;
    for ins in &stream {
        unsafe { std::ptr::copy_nonoverlapping(ins.as_ptr(), ring_ptr.add(off), 16) };
        off += 16;
    }
    unsafe { cache_clean(ring_ptr, off) };

    let cmd_len = off as u64;
    unsafe {
        (input.add(CS_INPUT_INSERT) as *mut u64).write_volatile(cmd_len);
        cache_clean(input.add(CS_INPUT_INSERT), 8);
        gpu_wmb();
    }
    let mut kick = CsQueueKick {
        buffer_gpu_addr: ring_va,
    };
    dev.ioctl(CS_QUEUE_KICK, &mut kick)?;
    println!("submitted {cmd_len} bytes");

    let mut seen = 0u32;
    for _ in 0..300 {
        unsafe { cache_invalidate(target_ptr, 4) };
        seen = target[0] as u32;
        if seen != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let extract = unsafe {
        cache_invalidate(output.add(CS_OUTPUT_EXTRACT), 8);
        (output.add(CS_OUTPUT_EXTRACT) as *const u64).read_volatile()
    };
    println!("target value after sync: {seen} (extract={extract})");
    let mut ok = seen == 1;

    if ok && std::env::var("NULA_S2_TWOENTRY").is_ok() {
        // Second ring entry with the same sync: does a sync in a later ring
        // entry retire?
        let second: Vec<[u8; 16]> = vec![
            move48(8, target_va),
            move32(10, 1),
            sync_add32(0, 10, 8),
        ];
        let mut off2 = 0usize;
        for ins in &second {
            unsafe { std::ptr::copy_nonoverlapping(ins.as_ptr(), ring_ptr.add(cmd_len as usize + off2), 16) };
            off2 += 16;
        }
        unsafe { cache_clean(ring_ptr, cmd_len as usize + off2) };
        unsafe {
            (input.add(CS_INPUT_INSERT) as *mut u64)
                .write_volatile(cmd_len + off2 as u64);
            cache_clean(input.add(CS_INPUT_INSERT), 8);
            gpu_wmb();
        }
        dev.ioctl(CS_QUEUE_KICK, &mut kick)?;
        let mut seen2 = 0u32;
        for _ in 0..300 {
            unsafe { cache_invalidate(target_ptr, 4) };
            seen2 = target[0] as u32;
            if seen2 != 1 { break; }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let extract2 = unsafe {
            cache_invalidate(output.add(CS_OUTPUT_EXTRACT), 8);
            (output.add(CS_OUTPUT_EXTRACT) as *const u64).read_volatile()
        };
        println!("second entry: target={seen2} extract={extract2}/{}", cmd_len + off2 as u64);
        ok = seen2 == 2;
    }

    unsafe { libc::munmap(user_io as *mut libc::c_void, user_io_size) };
    let mut term = CsQueueTerminate {
        buffer_gpu_addr: ring_va,
    };
    dev.ioctl(CS_QUEUE_TERMINATE, &mut term)?;
    let mut group_term = CsGroupTerminate {
        group_handle,
        padding: [0; 7],
    };
    dev.ioctl(CS_GROUP_TERMINATE, &mut group_term)?;
    unsafe {
        libc::munmap(ring_ptr as *mut libc::c_void, ring_size);
        libc::munmap(target_ptr as *mut libc::c_void, ps);
    }

    if ok {
        println!("synctest done");
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::Other, "GPU sync write not observed"))
    }
}


/// SYNC_WAIT32: block the stream until the value at the address register
/// satisfies the condition against the data register.
fn sync_wait32(cond: u8, data_reg: u8, addr_reg: u8) -> [u8; 16] {
    instr(((cond as u64) << 28)
        | ((data_reg as u64) << 32)
        | ((addr_reg as u64) << 40)
        | (39 << 56))
}

const COND_GEQUAL: u8 = 5;

/// SYNC_WAIT64: block the stream until the value at the address register
/// satisfies the condition against the data register.
fn sync_wait64(cond: u8, data_reg: u8, addr_reg: u8) -> [u8; 16] {
    instr(((cond as u64) << 28)
        | ((data_reg as u64) << 32)
        | ((addr_reg as u64) << 40)
        | (53 << 56))
}

/// Submit a stream that waits on a CPU-written value, then writes a second one.
fn waittest() -> io::Result<()> {
    let dev = handshake()?;
    let ps = page_size();

    // GPU-uncached memory: the firmware poll must observe CPU writes.
    let (target_ptr, target_va) = dev.alloc_map_flags(ps, MEM_UNCACHED_GPU)?;
    let (done_ptr, done_va) = dev.alloc_map_flags(ps, MEM_UNCACHED_GPU)?;
    // The firmware compares sync values with "greater than"; the reference
    // driver initialises every sync object to 1 because the CSG's reference
    // seqno registers start at 0.
    unsafe { (done_ptr as *mut u64).write_unaligned(1) };
    unsafe {
        std::ptr::write_bytes(target_ptr, 0, ps);
        std::ptr::write_bytes(done_ptr, 0, ps);
    }
    let target = unsafe { slice::from_raw_parts_mut(target_ptr, ps) };
    let done = unsafe { slice::from_raw_parts_mut(done_ptr, ps) };
    println!("wait target va 0x{target_va:x}, done target va 0x{done_va:x}");

    let ring_size = 64 * 1024;
    let (ring_ptr, ring_va) = dev.alloc_map(ring_size)?;
    unsafe { std::ptr::write_bytes(ring_ptr, 0, ring_size) };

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

    let mut reg = CsQueueRegister {
        buffer_gpu_addr: ring_va,
        buffer_size: ring_size as u32,
        priority: 0,
        padding: [0; 3],
    };
    dev.ioctl(CS_QUEUE_REGISTER, &mut reg)?;

    let mut bind = CsQueueBind {
        buffer_gpu_addr: ring_va,
        group_handle,
        csi_index: 0,
        padding: [0; 6],
    };
    dev.ioctl(CS_QUEUE_BIND, &mut bind)?;
    let user_io_handle = bind.buffer_gpu_addr;

    let user_io_size = CS_USER_IO_PAGES * ps;
    let user_io = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            user_io_size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            dev.fd(),
            user_io_handle as libc::off_t,
        ) as *mut u8
    };
    if user_io == libc::MAP_FAILED as *mut u8 {
        return Err(io::Error::last_os_error());
    }
    let input = unsafe { user_io.add(ps) };
    let output = unsafe { user_io.add(2 * ps) };

    // wait until target >= 1, then done += 5
    let stream: Vec<[u8; 16]> = vec![
        move48(8, target_va),
        move32(10, 1),
        sync_wait32(COND_GEQUAL, 10, 8),
        move48(8, done_va),
        move32(10, 5),
        sync_add32(0, 10, 8),
    ];
    let mut off = 0usize;
    for ins in &stream {
        unsafe { std::ptr::copy_nonoverlapping(ins.as_ptr(), ring_ptr.add(off), 16) };
        off += 16;
    }
    unsafe { cache_clean(ring_ptr, off) };

    let cmd_len = off as u64;
    unsafe {
        (input.add(CS_INPUT_INSERT) as *mut u64).write_volatile(cmd_len);
        cache_clean(input.add(CS_INPUT_INSERT), 8);
        gpu_wmb();
    }
    let mut kick = CsQueueKick {
        buffer_gpu_addr: ring_va,
    };
    dev.ioctl(CS_QUEUE_KICK, &mut kick)?;

    // Release the wait from the CPU after 300 ms.
    let release_addr = target_ptr as usize;
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        unsafe {
            let p = release_addr as *mut u8;
            (p as *mut u32).write_volatile(1);
            cache_clean(p, 4);
        }
    });

    let read_extract = || unsafe {
        cache_invalidate(output.add(CS_OUTPUT_EXTRACT), 8);
        (output.add(CS_OUTPUT_EXTRACT) as *const u64).read_volatile()
    };
    std::thread::sleep(std::time::Duration::from_millis(150));
    let blocked_extract = read_extract();

    let mut seen = 0u32;
    for _ in 0..300 {
        unsafe { cache_invalidate(done_ptr, 4) };
        seen = done[0] as u32;
        if seen != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let _ = release.join();
    let final_extract = read_extract();
    println!("extract while waiting: {blocked_extract} (wait starts at 32)");
    println!("done value after release: {seen} (extract={final_extract})");
    let ok = seen == 5 && blocked_extract < cmd_len;

    unsafe { libc::munmap(user_io as *mut libc::c_void, user_io_size) };
    let mut term = CsQueueTerminate {
        buffer_gpu_addr: ring_va,
    };
    dev.ioctl(CS_QUEUE_TERMINATE, &mut term)?;
    let mut group_term = CsGroupTerminate {
        group_handle,
        padding: [0; 7],
    };
    dev.ioctl(CS_GROUP_TERMINATE, &mut group_term)?;
    unsafe {
        libc::munmap(ring_ptr as *mut libc::c_void, ring_size);
        libc::munmap(target_ptr as *mut libc::c_void, ps);
        libc::munmap(done_ptr as *mut libc::c_void, ps);
    }

    if ok {
        println!("waittest done");
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::Other, "sync wait did not behave"))
    }
}


/// Milestone 3a: executable shader memory (EXEC_VA / BASE_MEM_PROT_GPU_EX).
fn exectest() -> io::Result<()> {
    let dev = handshake()?;
    let ps = page_size();

    // 4 GiB executable zone is the kernel maximum; EPERM/EINVAL means the
    // zone already exists (CSF >= 1.9 creates it at context creation).
    match dev.mem_exec_init((4u64 << 30) / ps as u64) {
        Ok(()) => println!("exec region initialised"),
        Err(e) if e.raw_os_error() == Some(libc::EPERM)
            || e.raw_os_error() == Some(libc::EINVAL) =>
        {
            println!("exec region already present ({e})")
        }
        Err(e) => return Err(e),
    }

    // Executable allocation: GPU_EX, no GPU write (W^X), not SAME_VA.
    let mut alloc = MemAlloc {
        va_pages: 1,
        commit_pages: 1,
        extension: 0,
        flags: MEM_PROT_CPU_RD | MEM_PROT_CPU_WR | MEM_PROT_GPU_RD | MEM_PROT_GPU_EX,
    };
    dev.ioctl(MEM_ALLOC, &mut alloc)?;
    let gpu_va = alloc.out_gpu_va();
    let out_flags = alloc.out_flags();
    println!("exec BO: gpu_va 0x{gpu_va:x}, out flags 0x{out_flags:x}");

    let mut prot = libc::PROT_READ | libc::PROT_WRITE;
    let mut ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            ps,
            prot,
            libc::MAP_SHARED,
            dev.fd(),
            gpu_va as libc::off_t,
        )
    };
    if ptr == libc::MAP_FAILED {
        prot = libc::PROT_READ;
        ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                ps,
                prot,
                libc::MAP_SHARED,
                dev.fd(),
                gpu_va as libc::off_t,
            )
        };
    }
    if ptr == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    println!("exec BO mapped at {ptr:p} (prot 0x{prot:x})");

    // Prove the mapping: write (if writable) and read back the first bytes.
    let bytes = unsafe { slice::from_raw_parts_mut(ptr as *mut u8, ps) };
    let writable = prot & libc::PROT_WRITE != 0;
    if writable {
        bytes[..4].copy_from_slice(&[0x1f, 0x20, 0x03, 0xd5]); // aarch64 nop
    }
    println!(
        "exec BO read-back: {:02x?} (writable: {writable})",
        &bytes[..4]
    );

    unsafe { libc::munmap(ptr, ps) };
    println!("exectest done");
    Ok(())
}


/// Milestone 3b: create and destroy a kernel tiler heap.
fn heaptest() -> io::Result<()> {
    let dev = handshake()?;
    // Kernel-internal allocations (tiler heaps) come from the JIT zone.
    dev.mem_jit_init((128u64 << 30) / page_size() as u64)?;
    println!("jit allocator initialised");
    let (heap_va, chunk_va) = dev.tiler_heap_init(1024 * 1024, 4, 32)?;
    println!("tiler heap: ctx va 0x{heap_va:x}, first chunk va 0x{chunk_va:x}");

    // Same-process debugfs view of the heap.
    let pid = std::process::id();
    let ctx_root = std::path::Path::new("/sys/kernel/debug/mali0/ctx");
    if let Ok(entries) = std::fs::read_dir(ctx_root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with(&format!("{pid}_")) {
                continue;
            }
            let heaps = entry.path().join("tiler_heaps");
            if let Ok(text) = std::fs::read_to_string(&heaps) {
                for line in text.lines().take(8) {
                    println!("debugfs {name}: {line}");
                }
            }
        }
    }

    dev.tiler_heap_term(heap_va)?;
    println!("tiler heap terminated");
    println!("heaptest done");
    Ok(())
}


/// Milestone 3c: assemble Valhall instructions from the ISA description.
fn asmtest() -> io::Result<()> {
    let asm = asm::Assembler::new();
    let words: Vec<u64> = vec![
        asm.encode("NOP", None, &[("flow", asm::Value::Name("end"))])
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e.0))?,
        asm.encode(
            "IADD_IMM",
            Some("i32"),
            &[
                ("src0", asm::Value::Num(0)),
                ("dest_register_index", asm::Value::Num(1)),
                ("imm1w", asm::Value::Num(0x3f80_0000)),
                ("dest_width", asm::Value::Name("none")),
                ("flow", asm::Value::Name("none")),
                ("fau_page_index", asm::Value::Num(0)),
            ],
        )
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e.0))?,
    ];

    let mut bytes = Vec::new();
    for (i, w) in words.iter().enumerate() {
        println!("word {i}: 0x{w:016x}");
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    let path = "/tmp/nula-shader.bin";
    std::fs::write(path, &bytes)?;
    println!("wrote {} words to {path}", words.len());
    Ok(())
}


/// Milestone 3d: build a real FBD on the device and read it back.
fn fragtest() -> io::Result<()> {
    let dev = handshake()?;
    let g = genxml::GenXml::load();
    let (width, height) = (256u32, 256u32);

    let rt_size = (width * height * 4) as usize;
    let (rt_ptr, rt_va) = dev.alloc_map(rt_size)?;
    unsafe { std::ptr::write_bytes(rt_ptr, 0, rt_size) };
    println!("render target: va 0x{rt_va:x}, {width}x{height}, {rt_size} bytes");

    let rt = frag::RenderTarget {
        base: rt_va,
        row_stride: width * 4,
        surface_stride: width * height * 4,
    };
    let words = frag::build_fbd(&g, width, height, &rt, 0)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    let fbd_size = words.len() * 4;

    let (fbd_ptr, fbd_va) = dev.alloc_map(fbd_size)?;
    unsafe {
        let dst = slice::from_raw_parts_mut(fbd_ptr, fbd_size);
        for (i, w) in words.iter().enumerate() {
            dst[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        cache_clean(fbd_ptr, fbd_size);
    }
    println!("FBD: va 0x{fbd_va:x}, {fbd_size} bytes");

    // Read the descriptor back the way the GPU would see it.
    let back = unsafe { slice::from_raw_parts(fbd_ptr, fbd_size) };
    let word = |i: usize| u32::from_le_bytes(back[i * 4..i * 4 + 4].try_into().unwrap());
    let rt_off = frag::FBD_HEADER_WORDS;
    let rt_base = word(rt_off + 8) as u64 | ((word(rt_off + 9) as u64) << 32);
    println!(
        "read-back: width-1={} height-1={} rt_count-1={} rt_base=0x{:x} row_stride={}",
        word(8) & 0xffff,
        (word(8) >> 16) & 0xffff,
        (word(11) >> 19) & 0xf,
        rt_base,
        word(rt_off + 10),
    );
    let ok = word(8) & 0xffff == width - 1
        && (word(8) >> 16) & 0xffff == height - 1
        && rt_base == rt_va
        && word(rt_off + 10) == width * 4;

    unsafe {
        libc::munmap(fbd_ptr as *mut libc::c_void, fbd_size);
        libc::munmap(rt_ptr as *mut libc::c_void, rt_size);
    }
    if ok {
        println!("fragtest done");
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::Other, "FBD read-back mismatch"))
    }
}


fn write_words(dev: &Device, words: &[u32]) -> io::Result<(*mut u8, u64)> {
    let size = words.len() * 4;
    let (ptr, va) = dev.alloc_map(size)?;
    unsafe {
        let dst = slice::from_raw_parts_mut(ptr, size);
        for (i, w) in words.iter().enumerate() {
            dst[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        cache_clean(ptr, size);
    }
    Ok((ptr, va))
}

fn alloc_exec(dev: &Device, size: usize) -> io::Result<(*mut u8, u64)> {
    let ps = page_size();
    let pages = size.div_ceil(ps) as u64;
    let mut alloc = MemAlloc {
        va_pages: pages,
        commit_pages: pages,
        extension: 0,
        flags: MEM_PROT_CPU_RD | MEM_PROT_CPU_WR | MEM_PROT_GPU_RD | MEM_PROT_GPU_EX,
    };
    dev.ioctl(MEM_ALLOC, &mut alloc)?;
    let gpu_va = alloc.out_gpu_va();
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            (pages as usize) * ps,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            dev.fd(),
            gpu_va as libc::off_t,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    Ok((ptr as *mut u8, gpu_va))
}

/// Milestone 4: submit a fullscreen fragment job (NOP.end shader).
/// Keep the kbase queues/context alive for NULA_HOLD seconds so the kernel
/// debugfs state (active_groups) can be inspected from another shell.
fn maybe_hold() {
    if let Ok(v) = std::env::var("NULA_HOLD") {
        let secs: u64 = v.parse().unwrap_or(15);
        println!("holding queues for {secs}s for debugfs inspection");
        std::thread::sleep(std::time::Duration::from_secs(secs));
    }
}

fn rendertest() -> io::Result<()> {
    let dev = handshake()?;
    let g = genxml::GenXml::load();
    let ps = page_size();
    let err = |e: String| io::Error::new(io::ErrorKind::Other, e);

    // Zone setup must precede any allocation.
    if std::env::var("NULA_NO_ZONES").is_err() {
        let _ = dev.mem_exec_init((4u64 << 30) / ps as u64);
        dev.mem_jit_init((128u64 << 30) / ps as u64)?;
    }
    let (heap_ctx, first_chunk) = if std::env::var("NULA_NO_HEAP").is_ok() {
        (0u64, 0u64)
    } else {
        dev.tiler_heap_init(1024 * 1024, 4, 32)?
    };
    println!("tiler heap: ctx 0x{heap_ctx:x} first chunk 0x{first_chunk:x}");

    let (w, h) = (256u32, 256u32);
    let rt_size = (w * h * 4) as usize;
    let (rt_ptr, rt_va) = dev.alloc_map(rt_size)?;
    unsafe { std::ptr::write_bytes(rt_ptr, 0, rt_size) };
    println!("render target: va 0x{rt_va:x}");

    // Position output buffer for the IDVS vertex shader, plus the vertex
    // SRT (hardware table 0, bound at r0:r1) whose entry 0 points at it.
    // Filled with a sentinel so a GPU store is unmistakable.
    let (pos_ptr, pos_va) = dev.alloc_map(ps)?;
    unsafe {
        for i in 0..ps / 4 {
            (pos_ptr as *mut u32).add(i).write_unaligned(0xaaaaaaaa);
        }
        cache_clean(pos_ptr, ps);
    }
    // Driver set: the descriptor array SRT_0 entry 0 points at.  PanVK
    // packs attributes and buffers here (one 32-byte descriptor each), and
    // marks the SRT entry contains_descriptors=1.  The VS reads no
    // attributes, so the attribute format is a placeholder.
    let (ds_ptr, ds_va) = dev.alloc_map(ps)?;
    let attr_words =
        frag::build_attribute_descriptor(&g, 0, 0, 16, 0x1000).map_err(err)?;
    let buf_words =
        frag::build_buffer_descriptor(&g, pos_va, ps as u32).map_err(err)?;
    unsafe {
        std::ptr::write_bytes(ds_ptr, 0, ps);
        std::ptr::copy_nonoverlapping(attr_words.as_ptr() as *const u8, ds_ptr, 32);
        std::ptr::copy_nonoverlapping(buf_words.as_ptr() as *const u8, ds_ptr.add(32), 32);
        cache_clean(ds_ptr, 64);
    }
    let srt_entry = frag::build_resource_descriptor(&g, ds_va, 64, true)
        .map_err(err)?;
    let (srt_ptr, srt_va) = write_words(&dev, &srt_entry)?;
    println!("position buffer 0x{pos_va:x}, driver set 0x{ds_va:x}, vertex SRT 0x{srt_va:x} entry0 -> driver set");

    // Tiler context: polygon list, geometry buffer, heap.
    let pl_size = 512 * 1024;
    let (pl_ptr, pl_va) = dev.alloc_map(pl_size)?;
    unsafe { std::ptr::write_bytes(pl_ptr, 0, pl_size) };
    let (geom_ptr, geom_va) = dev.alloc_map(64 * 1024)?;
    unsafe { std::ptr::write_bytes(geom_ptr, 0, 64 * 1024) };
    // The tiler descriptor's Heap field holds the heap *descriptor*, not the
    // heap context used by HEAP_SET.
    let (hdesc_ptr, hdesc_va) = dev.alloc_map(ps)?;
    let tiler_words =
        frag::build_tiler_context(&g, pl_va, w, h, hdesc_va, geom_va).map_err(err)?;
    let (tiler_ptr, tiler_va) = write_words(&dev, &tiler_words)?;
    println!("tiler context: va 0x{tiler_va:x} polygon list 0x{pl_va:x}");

    let rt = frag::RenderTarget {
        base: rt_va,
        row_stride: w * 4,
        surface_stride: w * h * 4,
    };
    let fbd_words = frag::build_fbd(&g, w, h, &rt, tiler_va).map_err(err)?;
    let (fbd_ptr, fbd_va) = write_words(&dev, &fbd_words)?;
    println!("FBD: va 0x{fbd_va:x}");

    // Executable shader: minimal BLEND program writing red.
    let (sh_ptr, sh_va) = if std::env::var("NULA_NO_SHADER").is_ok() {
        let (p, v) = dev.alloc_map(ps)?;
        (p, v)
    } else {
        alloc_exec(&dev, ps)?
    };
    unsafe {
        std::ptr::write_bytes(sh_ptr, 0, ps);
        for (i, w) in frag::MINIMAL_BLEND_SHADER.iter().enumerate() {
            (sh_ptr as *mut u32).add(i).write_unaligned(*w);
        }
        cache_clean(sh_ptr, frag::MINIMAL_BLEND_SHADER.len() * 4);
    }
    println!("shader: va 0x{sh_va:x} BLEND.end target 0");

    // FAU page: blend descriptor at constant u9 (offset 9 * 8 bytes).
    // u0..u3 are the position components the IDVS test shader stores first,
    // u4 is a zero index for LEA_BUF, u5:u6 hold an absolute store address,
    // u12..u15 are distinct markers for the second store.
    let mut fau = vec![0u32; 32];
    fau[6] = 0x3f800000; // u3.w0 = 1.0 (position w)
    let fau_addr = pos_va + 0x100;
    fau[10] = fau_addr as u32;          // u5.w0
    fau[12] = (fau_addr >> 32) as u32;  // u6.w0
    fau[24] = 0x11111111; // u12
    fau[26] = 0x22222222; // u13
    fau[28] = 0x33333333; // u14
    fau[30] = 0x44444444; // u15
    let blend = frag::build_blend(&g).map_err(err)?;
    fau[18..18 + blend.len()].copy_from_slice(&blend);
    let (fau_ptr, fau_va) = write_words(&dev, &fau)?;
    println!("FAU: va 0x{fau_va:x} blend at u9");

    // Shader Program Descriptor for the fragment program: descriptor type
    // Shader, stage Fragment, 64 registers per thread, binary = shader VA.
    let spd_words = g
        .pack_with_zero_defaults(
            "Shader Program",
            &[
                ("Type", genxml::Value::Name("Shader")),
                ("Stage", genxml::Value::Name("Fragment")),
                // Reference SPD_2: coverage bitmask type 1, 32 registers
                // per thread.
                ("Fragment coverage bitmask type", genxml::Value::Num(1)),
                ("Register allocation", genxml::Value::Name("32 Per Thread")),
                ("Binary", genxml::Value::Num(sh_va)),
            ],
        )
        .map_err(err)?;
    let (_spd_ptr, spd_va) = write_words(&dev, &spd_words)?;
    println!("SPD: va 0x{spd_va:x} ({} words)", spd_words.len());

    // Placeholder descriptor page for the fields we cannot fill yet.
    let (idvs_desc_ptr, idvs_desc_va) = dev.alloc_map(ps)?;
    unsafe { std::ptr::write_bytes(idvs_desc_ptr, 0, ps) };

    // Draw descriptor: mirror the reference DCD's non-pointer fields, with
    // our own descriptor addresses.
    let blend_words = frag::build_blend(&g).map_err(err)?;
    let (_blend_ptr, blend_va) = write_words(&dev, &blend_words)?;
    let dcd_words = g
        .pack_with_zero_defaults(
            "Draw",
            &[
                ("Flags 0.Allow Forward Pixel To Be Killed", genxml::Value::Num(1)),
                ("Flags 0.Pixel Kill Operation", genxml::Value::Num(2)),
                ("Flags 0.ZS Update Operation", genxml::Value::Num(2)),
                ("Flags 0.Front Face CCW", genxml::Value::Num(1)),
                ("Flags 0.Shader Modifies Coverage", genxml::Value::Num(1)),
                ("Flags 0.Scissor To Bounding Box", genxml::Value::Num(1)),
                ("Flags 1.Sample Mask", genxml::Value::Num(0xffff)),
                ("Flags 1.Render Target Mask", genxml::Value::Num(1)),
                ("Flags 2.Write Mask", genxml::Value::Num(1)),
                ("Maximum Z", genxml::Value::Num(0x3f800000)),
                ("Blend count", genxml::Value::Num(1)),
                ("Blend", genxml::Value::Num(blend_va)),
                ("Shader.FAU count", genxml::Value::Num(7)),
                ("Shader.Resources", genxml::Value::Num(idvs_desc_va)),
                // Shader Environment.Shader is the Shader Program Descriptor,
                // not the shader binary (the reference DCD holds the same
                // pointer as IDVS SPD_2).
                ("Shader.Shader", genxml::Value::Num(spd_va)),
                ("Shader.Thread storage", genxml::Value::Num(idvs_desc_va)),
                ("Shader.FAU", genxml::Value::Num(fau_va)),
            ],
        )
        .map_err(err)?;
    let (dcd_ptr, dcd_va) = write_words(&dev, &dcd_words)?;
    println!("DCD: va 0x{dcd_va:x} ({} words)", dcd_words.len());

    // Command stream.
    let ring_size = 64 * 1024;
    let (ring_ptr, ring_va) = dev.alloc_map(ring_size)?;
    unsafe { std::ptr::write_bytes(ring_ptr, 0, ring_size) };
    let group_handle = if std::env::var("NULA_GROUP_112").is_ok() {
        // PanVK negotiates the 112-byte queue-group-create layout on this
        // kernel; the input prefix is identical.
        let mut group = CsGroupCreate112 {
            tiler_mask: 1,
            fragment_mask: !0u64,
            compute_mask: !0u64,
            cs_min: 3,
            priority: 0,
            tiler_max: 1,
            fragment_max: 64,
            compute_max: 64,
            csi_handlers: 1, /* BASE_CSF_TILER_OOM_EXCEPTION_FLAG */
            ..Default::default()
        };
        dev.ioctl(CS_GROUP_CREATE_112, &mut group)?;
        (group.tiler_mask & 0xff) as u8
    } else {
        let mut group = CsGroupCreate {
            tiler_mask: 1,
            fragment_mask: !0u64,
            compute_mask: !0u64,
            cs_min: 3,
            priority: 0,
            tiler_max: 1,
            fragment_max: 64,
            compute_max: 64,
            csi_handlers: 1, /* BASE_CSF_TILER_OOM_EXCEPTION_FLAG */
            ..Default::default()
        };
        dev.ioctl(CS_GROUP_CREATE, &mut group)?;
        (group.tiler_mask & 0xff) as u8
    };
    let mut reg = CsQueueRegister {
        buffer_gpu_addr: ring_va,
        buffer_size: ring_size as u32,
        priority: 0,
        padding: [0; 3],
    };
    dev.ioctl(CS_QUEUE_REGISTER, &mut reg)?;
    let mut bind = CsQueueBind {
        buffer_gpu_addr: ring_va,
        group_handle,
        csi_index: 0,
        padding: [0; 6],
    };
    dev.ioctl(CS_QUEUE_BIND, &mut bind)?;
    let user_io_handle = bind.buffer_gpu_addr;
    let user_io_size = CS_USER_IO_PAGES * ps;
    let user_io = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            user_io_size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            dev.fd(),
            user_io_handle as libc::off_t,
        ) as *mut u8
    };
    if user_io == libc::MAP_FAILED as *mut u8 {
        return Err(io::Error::last_os_error());
    }
    let input = unsafe { user_io.add(ps) };
    let output = unsafe { user_io.add(2 * ps) };

    // The reference group binds all three CS (VT, FRAG, COMPUTE); the heap is
    // group-scoped, so bind the other two queues too.
    let mut extra_queues: Vec<(*mut u8, u64, *mut u8)> = Vec::new();
    for csi in [1u8, 2u8] {
        let (r_ptr, r_va) = dev.alloc_map(ring_size)?;
        unsafe { std::ptr::write_bytes(r_ptr, 0, ring_size) };
        let mut reg = CsQueueRegister {
            buffer_gpu_addr: r_va,
            buffer_size: ring_size as u32,
            priority: 0,
            padding: [0; 3],
        };
        dev.ioctl(CS_QUEUE_REGISTER, &mut reg)?;
        let mut bind = CsQueueBind {
            buffer_gpu_addr: r_va,
            group_handle,
            csi_index: csi,
            padding: [0; 6],
        };
        dev.ioctl(CS_QUEUE_BIND, &mut bind)?;
        let ui = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                user_io_size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                dev.fd(),
                bind.buffer_gpu_addr as libc::off_t,
            ) as *mut u8
        };
        if ui == libc::MAP_FAILED as *mut u8 {
            return Err(io::Error::last_os_error());
        }
        println!("extra queue bound: csi {csi}, ring 0x{r_va:x}, user_io {ui:p}");
        extra_queues.push((r_ptr, r_va, ui));
    }

    // Cached BO: the CS sync does an atomic add, and an atomic on
    // system-uncached memory is exactly the access class the GPU has been
    // faulting on.
    let (done_ptr, done_va) = dev.alloc_map(ps)?;
    // Separate sync object array for the subqueue context: the firmware owns
    // these values, the completion sync above must not share them.
    let (sync_ptr, sync_va) = dev.alloc_map(ps)?;
    unsafe { std::ptr::write_bytes(sync_ptr, 0, ps) };

    let req = g
        .pack(
            "CS REQ_RESOURCE",
            &[
                ("Compute", genxml::Value::Num(0)),
                ("Fragment", genxml::Value::Num(0)),
                ("Tiler", genxml::Value::Num(1)),
                ("IDVS", genxml::Value::Num(1)),
            ],
        )
        .map_err(err)?;
    let run = if std::env::var("NULA_RUN_IDVS").is_ok() {
        // PanVK always sets these: IDVS allocates position/varying storage,
        // reads the varying SPD from SPD_1 and the fragment SRT from SRT_2.
        g.pack_with_zero_defaults(
            "CS RUN_IDVS",
            &[
                ("Malloc enable", genxml::Value::Num(1)),
                ("Varying SPD select", genxml::Value::Num(1)),
                ("Fragment SRT select", genxml::Value::Num(1)),
            ],
        )
        .map_err(err)?
    } else {
        g.pack(
            "CS RUN_FULLSCREEN",
            &[
                ("Flags Override", genxml::Value::Num(0)),
                ("DCD", genxml::Value::Num(66)),
            ],
        )
        .map_err(err)?
    };

    let mut stream: Vec<u8> = Vec::new();
    let mut push = |stream: &mut Vec<u8>, ins: [u8; 16]| stream.extend_from_slice(&ins);
    // Mirror of the captured init stream:
    //   MOVE48 r90 = subqueue context
    //   SET_SB_ENTRY(3,0)
    //   REQ_RESOURCE(tiler, idvs)
    //   MOVE48 r66 = tiler heap context
    //   HEAP_SET r66
    let (ctx_ptr, ctx_va) = dev.alloc_map(ps)?;
    // Dedicated fault register-dump page: the live PanVK context points at
    // its own region, and aliasing it with the SRT page would let a fault
    // dump overwrite the shader resource table.
    let (regdump_ptr, regdump_va) = dev.alloc_map(ps)?;
    unsafe { std::ptr::write_bytes(regdump_ptr, 0, ps) };
    // Tile descriptor ring buffer shared by the VT tiler and the fragment
    // queue (RENDER_DESC_RINGBUF_SIZE = 512 KiB in the reference driver).
    let (tdesc_ptr, tdesc_va) = dev.alloc_map(512 * 1024)?;
    // Reference descriptor (PanVK kbase): size is one chunk, bottom starts
    // 64 bytes into the base and top ends at base + chunk size.
    let heap_desc_words = g
        .pack(
            "Tiler Heap",
            &[
                ("Size", genxml::Value::Num(1024 * 1024)),
                ("Base", genxml::Value::Num(first_chunk)),
                ("Bottom", genxml::Value::Num(first_chunk + 64)),
                ("Top", genxml::Value::Num(first_chunk + 1024 * 1024)),
            ],
        )
        .map_err(err)?;
    unsafe {
        std::ptr::write_bytes(ctx_ptr, 0, ps);
        std::ptr::write_bytes(hdesc_ptr, 0, ps);
        for (i, w) in heap_desc_words.iter().enumerate() {
            (hdesc_ptr as *mut u32).add(i).write_unaligned(*w);
        }
        std::ptr::write_bytes(tdesc_ptr, 0, 512 * 1024);
        // subqueue context layout (PAN_ARCH 10):
        //   0  syncobjs               (pointer to the sync object array)
        //   24 render.desc_ringbuf    { syncobj, ptr, pos, pad }
        //   48 render.tiler_heap
        //   56 render.geom_buf       (address | size >> 12)
        (ctx_ptr as *mut u64).write_unaligned(sync_va);
        // reg_dump_addr: where a fault dump is written.  Use a valid BO.
        // iter_sb: the scoreboard iterator the firmware uses.  The reference
        // context has 3 (the first endpoint of the SET_SB_ENTRY sequence).
        (ctx_ptr.add(8) as *mut u32).write_unaligned(3);
        (ctx_ptr.add(16) as *mut u64).write_unaligned(regdump_va);
        (ctx_ptr.add(24) as *mut u64).write_unaligned(sync_va + 192);
        (ctx_ptr.add(32) as *mut u64).write_unaligned(tdesc_va);
        (ctx_ptr.add(40) as *mut u32).write_unaligned(0);
        (ctx_ptr.add(48) as *mut u64).write_unaligned(hdesc_va);
        (ctx_ptr.add(56) as *mut u64).write_unaligned(geom_va | ((64 * 1024) >> 12));
        // Reference stores {1, 0x1000000} at context offset 0x70.
        (ctx_ptr.add(0x70) as *mut u64).write_unaligned(1);
        (ctx_ptr.add(0x74) as *mut u64).write_unaligned(0x1000000);
        // The reference driver starts every sync object at 1.
        // The firmware waits on these sync values at group start; the
        // reference driver initialises every sync object to 1.
        for i in 0..32 {
            (sync_ptr as *mut u64).add(i).write_unaligned(1);
        }
        cache_clean(ctx_ptr, 64);
        cache_clean(hdesc_ptr, 64);
        cache_clean(sync_ptr.add(192), 8);
    }
    println!("subqueue ctx 0x{ctx_va:x}, heap desc 0x{hdesc_va:x}");

    // Init stream: the IDVS descriptor table registers are context state, set
    // once before any work (the reference driver does this at init, not in a
    // per-frame ring entry).  Submit it, drain it, then reuse the ring.
    // Minimal vertex/tiler shader (NOP with flow = end) and its SPD,
    // mirroring the reference vertex SPD shape: stage Vertex, 32 regs/thread,
    // preload of the r48-r63 system-value window (r59-r61).
    let asm = asm::Assembler::new();
    let vs_word = asm
        .encode("NOP", None, &[("flow", asm::Value::Name("end"))])
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e.0))?;
    // Bring-up test vector: the reference vertex shader decoded from the sway
    // EXEC dump.  Only used to check that the tiler stage runs a real shader;
    // never shipped.
    let ref_vs: [u64; 24] = [
        0x0066800412007d7c, 0x186a82f87800c4c0, 0x00b2c30000444301, 0x00b2c20000434200,
        0x206a86f8b800c486, 0x00b2c30000474601, 0x00b2c30000434500, 0x086a84821800c487,
        0x00b2c10000444941, 0x00b2c00000414840, 0x0091c10000000083, 0x00b2c10000418042,
        0x0091c20000000084, 0x00b2c20000428143, 0x0091c30000000085, 0x00b2c00000438240,
        0x005e840440000d7b, 0x0091c60000000041, 0x0091c70000000042, 0x0091c80000000040,
        0x1091c900000000d0, 0x0091c00000000044, 0x0091c10000000045, 0x78614608b9000040,
    ];
    // Position-emitting vertex shader for the IDVS bring-up, assembled by
    // Mesa's own Valhall assembler (same ISA description).  It performs two
    // stores so one run distinguishes "VS never ran" from "LEA_BUF failed":
    //   lea_buf @r4:r5, u4(zero), table 0 index 0 -> our vertex SRT entry
    //   store @r6:r9   (u0..u3 markers) to r0:r1 = u5:u6  (absolute FAU addr)
    //   store @r10:r13 (u12..u15 markers) to r2:r3 = r4:r5 (LEA_BUF address)
    const POS_VS: [u64; 16] = [
        0x0091d40000000088, 0x005e840440000014, 0x0091c20000000044,
        0x0091c30000000045, 0x0091c0000000008a, 0x0091c1000000008c,
        0x0091c60000000080, 0x0091c70000000082, 0x0091c80000000084,
        0x0091c90000000086, 0x0091ca0000000098, 0x0091cb000000009a,
        0x0091cc000000009c, 0x0091cd000000009e, 0x0061460838000040,
        0x78614a0838000042,
    ];
    // Same shape, but writing through the real IDVS position stream:
    // LEA_BUF table 13 index 0 (firmware IDVS output table) and
    // STORE.i128.istream, which is what the tiler consumes.
    const POS_STREAM_VS: [u64; 9] = [
        0x0091d40000000088, 0x005e840440000d14, 0x0091c00000000044,
        0x0091c10000000045, 0x0091c60000000080, 0x0091c70000000082,
        0x0091c80000000084, 0x0091c90000000086, 0x78614608b9000040,
    ];
    let use_ref_vs = std::env::var("NULA_REF_VS").is_ok();
    let use_pos_vs = std::env::var("NULA_IDVS_VS").is_ok();
    let use_pos_stream = std::env::var("NULA_IDVS_POSSTREAM").is_ok();
    let (vs_ptr, vs_va) = alloc_exec(&dev, ps)?;
    unsafe {
        std::ptr::write_bytes(vs_ptr, 0, ps);
        if use_ref_vs {
            for (i, w) in ref_vs.iter().enumerate() {
                (vs_ptr as *mut u64).add(i).write_unaligned(*w);
            }
            cache_clean(vs_ptr, ref_vs.len() * 8);
        } else if use_pos_stream {
            for (i, w) in POS_STREAM_VS.iter().enumerate() {
                (vs_ptr as *mut u64).add(i).write_unaligned(*w);
            }
            cache_clean(vs_ptr, POS_STREAM_VS.len() * 8);
        } else if use_pos_vs {
            for (i, w) in POS_VS.iter().enumerate() {
                (vs_ptr as *mut u64).add(i).write_unaligned(*w);
            }
            cache_clean(vs_ptr, POS_VS.len() * 8);
        } else {
            (vs_ptr as *mut u64).write_unaligned(vs_word);
            cache_clean(vs_ptr, 8);
        }
    }
    let vs_spd_words = g
        .pack_with_zero_defaults(
            "Shader Program",
            &[
                ("Type", genxml::Value::Name("Shader")),
                ("Stage", genxml::Value::Name("Vertex")),
                ("Register allocation", genxml::Value::Name("32 Per Thread")),
                // PanVK's live position SPD has warp limit Half (w0 0x80000138).
                ("Vertex warp limit", genxml::Value::Name("Half")),
                ("Preload.R48-R63", genxml::Value::Num(0x3800)),
                ("Binary", genxml::Value::Num(vs_va)),
            ],
        )
        .map_err(err)?;
    let (_vspd_ptr, vspd_va) = write_words(&dev, &vs_spd_words)?;
    println!("VS shader 0x{vs_va:x} {} SPD 0x{vspd_va:x}",
             if use_ref_vs { "reference vector".to_string() }
             else if use_pos_stream { "position stream vector".to_string() }
             else if use_pos_vs { "position vector".to_string() }
             else { format!("word 0x{vs_word:016x}") });

    // Tiler OOM exception handler: the firmware needs one registered (and
    // the group created with the flag) before it will hand tiler work off.
    let (handler_ptr, handler_va) = dev.alloc_map(ps)?;
    unsafe { std::ptr::write_bytes(handler_ptr, 0, ps) };
    let mut init_stream: Vec<u8> = Vec::new();
    let mut ipush = |stream: &mut Vec<u8>, ins: [u8; 16]| stream.extend_from_slice(&ins);
    ipush(&mut init_stream, move48(90, ctx_va));
    ipush(&mut init_stream, move48(0, 1));
    // Fill every IDVS descriptor slot with a valid pointer: SRT_2/3,
    // FAU_0..3 and SPD_0..3.  The reference only needs some of them, but a
    // NULL slot may stop IDVS before it launches the tiler.
    for reg in [4u8] {
        ipush(&mut init_stream, move48(reg, idvs_desc_va));
    }
    for reg in [8u8] {
        ipush(&mut init_stream, move48(reg, fau_va));
    }
    for reg in [16u8, 18] {
        ipush(&mut init_stream, move48(reg, vspd_va));
    }
    for reg in [20u8] {
        ipush(&mut init_stream, move48(reg, spd_va));
    }
    // Sync LAST: in the reference stream the completion sync is always the
    // final instruction of a ring entry.
    ipush(&mut init_stream, move48(8, done_va));
    ipush(&mut init_stream, move32(10, 1));
    ipush(&mut init_stream, sync_add32(0, 10, 8));
    ipush(&mut init_stream, move48(86, handler_va));
    ipush(&mut init_stream, move32(88, ps as u32));
    let exc = g
        .pack(
            "CS SET_EXCEPTION_HANDLER",
            &[
                ("Exception Type", genxml::Value::Name("Tiler OOM")),
                ("Length", genxml::Value::Num(88)),
                ("Address", genxml::Value::Num(86)),
            ],
        )
        .map_err(err)?;
    for word in &exc {
        init_stream.extend_from_slice(&word.to_le_bytes());
    }
    let init_len = init_stream.len() as u64;
    unsafe {
        std::ptr::copy_nonoverlapping(init_stream.as_ptr(), ring_ptr, init_stream.len());
        cache_clean(ring_ptr, init_stream.len());
        (input.add(CS_INPUT_INSERT) as *mut u64).write_volatile(init_len);
        cache_clean(input.add(CS_INPUT_INSERT), 8);
        gpu_wmb();
    }
    let mut init_kick = CsQueueKick { buffer_gpu_addr: ring_va };
    dev.ioctl(CS_QUEUE_KICK, &mut init_kick)?;
    let mut init_done = 0u32;
    for _ in 0..100 {
        unsafe { cache_invalidate(done_ptr, 4) };
        init_done = unsafe { (done_ptr as *const u32).read_volatile() };
        if init_done != 0 { break; }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    println!("init stream {init_len} bytes, sync={init_done}");
    if std::env::var("NULA_ONE_QUEUE_ONLY").is_ok() {
        return Ok(());
    }
    if std::env::var("NULA_VT_MIN").is_ok() {
        // Minimal VT entry: vertex SRT, resource request, heap, tiler
        // context, DCD, RUN_IDVS, sync.  No reference waits or heap ops, so
        // a stall here is attributable to RUN_IDVS itself.
        unsafe {
            (done_ptr as *mut u32).write_volatile(0);
            cache_clean(done_ptr, 4);
        }
        // Thread storage descriptor (TSD_0 at r24): PanVK always binds one.
        let tsd_words = g
            .pack_with_zero_defaults(
                "Local Storage",
                &[
                    // Semantic 0x80000000 is stored as log2 -> 31, the
                    // no-workgroup-memory encoding PanVK's live TSD has.
                    ("WLS Instances", genxml::Value::Num(0x8000_0000)),
                    ("TLS Address Mode", genxml::Value::Name("Packed")),
                ],
            )
            .map_err(err)?;
        let (_tsd_ptr, tsd_va) = write_words(&dev, &tsd_words)?;
        // Index buffer: three u16 indices 0,1,2, described by a Buffer
        // descriptor bound at IDVS SR54; INDEX_COUNT/INSTANCE_COUNT open the
        // draw.  Without these the minimal entry draws zero vertices and the
        // vertex shader is never invoked.
        let (idx_ptr, idx_va) = dev.alloc_map(ps)?;
        unsafe {
            std::ptr::write_bytes(idx_ptr, 0, ps);
            for (i, v) in [0u16, 1, 2].iter().enumerate() {
                (idx_ptr as *mut u16).add(i).write_unaligned(*v);
            }
            cache_clean(idx_ptr, 8);
        }
        let idx_desc =
            frag::build_buffer_descriptor(&g, idx_va, 6).map_err(err)?;
        let (_idx_desc_ptr, idx_desc_va) = write_words(&dev, &idx_desc)?;
        let mut s: Vec<u8> = Vec::new();
        for ins in [
            move48(0, srt_va),
            move48(24, tsd_va),
            move48(40, tiler_va),
            move48(54, idx_desc_va),
            move32(39, 6),
            move32(33, 3),
            move32(34, 1),
            move32(35, 0),
            move32(36, 0),
            move32(37, 0),
            move48(66, heap_ctx),
        ] {
            s.extend_from_slice(&ins);
        }
        for word in &req {
            s.extend_from_slice(&word.to_le_bytes());
        }
        let heap_set_min = g
            .pack("CS HEAP_SET", &[("Address", genxml::Value::Num(66))])
            .map_err(err)?;
        for word in &heap_set_min {
            s.extend_from_slice(&word.to_le_bytes());
        }
        // Open the tiler heap before RUN: IDVS mallocs position/varying
        // storage from it and waits forever if the heap was never started.
        let heap_vt = g
            .pack(
                "CS HEAP_OPERATION",
                &[
                    ("Wait Mask", genxml::Value::Num(0)),
                    ("Operation", genxml::Value::Name("Vertex/Tiler Started")),
                    ("Signal slot", genxml::Value::Num(0)),
                ],
            )
            .map_err(err)?;
        for word in &heap_vt {
            s.extend_from_slice(&word.to_le_bytes());
        }
        s.extend_from_slice(&move48(66, dcd_va));
        for word in &run {
            s.extend_from_slice(&word.to_le_bytes());
        }
        if std::env::var("NULA_WAIT_AFTER_RUN").is_ok() {
            // Keep the queue pending after RUN_IDVS deterministically: wait
            // on a sync value nobody will signal.
            s.extend_from_slice(&move48(8, sync_va + 0x40));
            s.extend_from_slice(&move32(10, 0xdead));
            s.extend_from_slice(&sync_wait64(COND_GEQUAL, 10, 8));
        }
        s.extend_from_slice(&move48(8, done_va));
        s.extend_from_slice(&move32(10, 1));
        s.extend_from_slice(&sync_add32(0, 10, 8));
        unsafe {
            std::ptr::copy_nonoverlapping(s.as_ptr(), ring_ptr.add(init_len as usize), s.len());
            cache_clean(ring_ptr.add(init_len as usize), s.len());
            (input.add(CS_INPUT_INSERT) as *mut u64).write_volatile(init_len + s.len() as u64);
            cache_clean(input.add(CS_INPUT_INSERT), 8);
            gpu_wmb();
        }
        let mut kick = CsQueueKick { buffer_gpu_addr: ring_va };
        dev.ioctl(CS_QUEUE_KICK, &mut kick)?;
        // Keep the entry pending so debugfs shows the live queue state.
        if let Ok(v) = std::env::var("NULA_HOLD_EARLY") {
            let secs: u64 = v.parse().unwrap_or(15);
            println!("holding after kick for {secs}s");
            std::thread::sleep(std::time::Duration::from_secs(secs));
        }
        let mut min_done = 0u32;
        for _ in 0..200 {
            unsafe { cache_invalidate(done_ptr, 4) };
            min_done = unsafe { (done_ptr as *const u32).read_volatile() };
            if min_done != 0 { break; }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let extract = unsafe {
            cache_invalidate(output.add(CS_OUTPUT_EXTRACT), 8);
            (output.add(CS_OUTPUT_EXTRACT) as *const u64).read_volatile()
        };
        println!("VT minimal: done={min_done} extract={extract}/{}", init_len + s.len() as u64);
        unsafe { cache_invalidate(pos_ptr, 0x200) };
        let pos = unsafe { slice::from_raw_parts(pos_ptr as *const u32, 4) };
        let pos_abs = unsafe {
            slice::from_raw_parts((pos_ptr as *const u32).add(0x100 / 4), 4)
        };
        println!("VT minimal position (LEA_BUF): {:08x?}", pos);
        println!("VT minimal position (FAU abs): {:08x?}", pos_abs);
        unsafe { cache_invalidate(ds_ptr, 64) };
        let ds = unsafe { slice::from_raw_parts(ds_ptr as *const u32, 8) };
        println!("VT minimal driver set: {:08x?}", ds);
        // The IDVS job may run asynchronously; re-check after a delay.
        std::thread::sleep(std::time::Duration::from_millis(1000));
        unsafe { cache_invalidate(pos_ptr, 0x200) };
        let pos2 = unsafe { slice::from_raw_parts(pos_ptr as *const u32, 4) };
        let pos_abs2 = unsafe {
            slice::from_raw_parts((pos_ptr as *const u32).add(0x100 / 4), 4)
        };
        println!("VT minimal +1s position (LEA_BUF): {:08x?}", pos2);
        println!("VT minimal +1s position (FAU abs): {:08x?}", pos_abs2);
        unsafe { cache_invalidate(ctx_ptr, 64) };
        let last_error = unsafe { (ctx_ptr.add(12) as *const u32).read_volatile() };
        println!("VT minimal ctx last_error: 0x{last_error:x}");
        let pl_min = unsafe { slice::from_raw_parts(pl_ptr, 8) };
        println!("VT minimal polygon list head: {:02x?}", pl_min);
        maybe_hold();
        return Ok(());
    }
    unsafe {
        (done_ptr as *mut u32).write_volatile(0);
        cache_clean(done_ptr, 4);
    }

    // Reference entry starts by pointing the tiler descriptor registers at
    // the descriptor BO (r24 = base, r40 = base + 0x40) before any resource
    // request.  We have a single descriptor, so both point at it.
    push(&mut stream, move48(24, tiler_va));
    push(&mut stream, move48(40, tiler_va));
    for word in &req {
        stream.extend_from_slice(&word.to_le_bytes());
    }
    // Reference init stream: REQ_RESOURCE, MOVE48 r0 = 1, MOVE48 r90 = subqueue
    // context, SET_SB_ENTRY, MOVE48 r66 = tiler heap context, HEAP_SET.
    push(&mut stream, move48(0, 1));
    push(&mut stream, move48(90, ctx_va));

    let sb = g
        .pack(
            "CS SET_SB_ENTRY",
            &[
                ("Endpoint entry", genxml::Value::Num(3)),
                ("Other Entry", genxml::Value::Num(0)),
            ],
        )
        .map_err(err)?;
    // Reference fullscreen stream: endpoint 7, not 3.
    let sb_vt = g
        .pack(
            "CS SET_SB_ENTRY",
            &[
                ("Endpoint entry", genxml::Value::Num(7)),
                ("Other Entry", genxml::Value::Num(0)),
            ],
        )
        .map_err(err)?;
    for word in &sb_vt {
        stream.extend_from_slice(&word.to_le_bytes());
    }
    push(&mut stream, move48(66, heap_ctx));
    let heap_set = g
        .pack("CS HEAP_SET", &[("Address", genxml::Value::Num(66))])
        .map_err(err)?;
    for word in &heap_set {
        stream.extend_from_slice(&word.to_le_bytes());
    }
    // Reference tiler pipeline sequencing: wait on each stage's scoreboard
    // mask and select the matching endpoint before starting the heap
    // operation.
    for (mask, ep) in [(0x8u64, 3u64), (0x10, 4), (0x20, 5), (0x40, 6), (0x80, 7)] {
        let wait = g
            .pack("CS WAIT", &[("Wait Mask", genxml::Value::Num(mask))])
            .map_err(err)?;
        for word in &wait {
            stream.extend_from_slice(&word.to_le_bytes());
        }
        let sbe = g
            .pack(
                "CS SET_SB_ENTRY",
                &[
                    ("Endpoint entry", genxml::Value::Num(ep)),
                    ("Other Entry", genxml::Value::Num(0)),
                ],
            )
            .map_err(err)?;
        for word in &sbe {
            stream.extend_from_slice(&word.to_le_bytes());
        }
    }
    // The tiler heap state machine expects the work to be bracketed with
    // HEAP_OPERATION commands; without them the fragment completion is never
    // accounted for.
    let heap_vt_start = g
        .pack(
            "CS HEAP_OPERATION",
            &[
                ("Wait Mask", genxml::Value::Num(0)),
                ("Operation", genxml::Value::Name("Vertex/Tiler Started")),
                ("Signal slot", genxml::Value::Num(0)),
            ],
        )
        .map_err(err)?;
    for word in &heap_vt_start {
        stream.extend_from_slice(&word.to_le_bytes());
    }
    // The reference wrapper always drains the heap operation with a cache
    // flush and a wait on the LS scoreboard.
    push(&mut stream, move32(94, 1));
    let flush = g
        .pack(
            "CS FLUSH_CACHE2",
            &[
                ("L2 Flush Mode", genxml::Value::Name("Clean and invalidate")),
                ("LSC Flush Mode", genxml::Value::Name("Clean and invalidate")),
                ("Other Flush Mode", genxml::Value::Name("Invalidate")),
                ("Wait Mask", genxml::Value::Num(0)),
                ("Latest Flush ID", genxml::Value::Num(94)),
                ("Signal slot", genxml::Value::Num(0)),
            ],
        )
        .map_err(err)?;
    for word in &flush {
        stream.extend_from_slice(&word.to_le_bytes());
    }
    let wait_ls = g
        .pack("CS WAIT", &[("Wait Mask", genxml::Value::Num(1))])
        .map_err(err)?;
    for word in &wait_ls {
        stream.extend_from_slice(&word.to_le_bytes());
    }
    // r40 is the Framebuffer pointer descriptor, not a raw address:
    // type bit 0, render target count bits 2..5, address >> 6 above.
    let fbd_desc = g
        .pack(
            "Framebuffer pointer",
            &[
                ("ZS CRC Extension present", genxml::Value::Num(0)),
                ("Render target count", genxml::Value::Num(1)),
                ("Pointer", genxml::Value::Num(fbd_va)),
            ],
        )
        .map_err(err)?;
    let fbd_ptr_val = (fbd_desc[0] as u64) | ((fbd_desc[1] as u64) << 32);
    println!("FBD pointer descriptor: 0x{fbd_ptr_val:x} (FBD va 0x{fbd_va:x})");
    if std::env::var("NULA_REF_TMPL").is_ok() {
    // Register-driven tiler descriptor template, as the reference does it:
    // load the heap/geometry/buffer template out of the subqueue context and
    // store it back into descriptor words 0..15, 16..23 and 24..31.
    push(&mut stream, move48(40, tiler_va));
    push(&mut stream, move32(66, 0));
    push(&mut stream, move32(67, 0));
    push(&mut stream, move32(68, tiler_words[2]));
    push(&mut stream, move32(69, tiler_words[3]));
    push(&mut stream, move32(71, 0));
    let load_tmpl = g
        .pack_with_zero_defaults(
            "CS LOAD_MULTIPLE",
            &[
                ("Offset", genxml::Value::Num(0x30)),
                ("Mask", genxml::Value::Num(0xf)),
                ("Address", genxml::Value::Num(90)),
                ("Base Register", genxml::Value::Num(72)),
            ],
        )
        .map_err(err)?;
    for word in &load_tmpl {
        stream.extend_from_slice(&word.to_le_bytes());
    }
    push(&mut stream, move48(76, 0));
    push(&mut stream, move48(78, 0));
    push(&mut stream, move48(80, 0));
    push(&mut stream, move32(70, 0));
    for word in &wait_ls {
        stream.extend_from_slice(&word.to_le_bytes());
    }
    for (mask, offset) in [(0xffffu32, 0u32), (0xfc03, 0x40), (0xfc03, 0x60)] {
        let store_tmpl = g
            .pack_with_zero_defaults(
                "CS STORE_MULTIPLE",
                &[
                    ("Offset", genxml::Value::Num(offset as u64)),
                    ("Mask", genxml::Value::Num(mask as u64)),
                    ("Address", genxml::Value::Num(40)),
                    ("Base Register", genxml::Value::Num(66)),
                ],
            )
            .map_err(err)?;
        for word in &store_tmpl {
            stream.extend_from_slice(&word.to_le_bytes());
        }
    }
    push(&mut stream, move32(66, 1));
    push(&mut stream, move32(67, 0x1000000));
    push(&mut stream, move32(68, 0));
    let store_ctx = g
        .pack_with_zero_defaults(
            "CS STORE_MULTIPLE",
            &[
                ("Offset", genxml::Value::Num(0x70)),
                ("Mask", genxml::Value::Num(0x3)),
                ("Address", genxml::Value::Num(90)),
                ("Base Register", genxml::Value::Num(66)),
            ],
        )
        .map_err(err)?;
    for word in &store_ctx {
        stream.extend_from_slice(&word.to_le_bytes());
    }
    for word in &wait_ls {
        stream.extend_from_slice(&word.to_le_bytes());
    }
    }

    // Reference fragment SR payload (scalar configuration registers).  The
    // pointer-valued ones (r50, r52, ...) cannot be copied; these are the
    // scalar/config values the reference driver programs before RUN.
    for (reg, val) in [
        (33u8, 0x540cu32),
        (34, 0x1),
        (38, 0xff000),
        (44, 0x0),
        (45, 0x3f800000),
        (48, 0x4),
        (56, 0x470008),
        (57, 0x850003),
        (58, 0xffffff),
    ] {
        push(&mut stream, move32(reg, val));
    }
    // RUN_FULLSCREEN uses the FULLSCREEN SR map: r40 = tiler context,
    // r42 = scissor box, r56 = tiler (primitive) flags.
    // r40:r41 is the 64-bit tiler context address.  A MOVE32 to r41 here
    // would zero the upper half (the same MOVE48/MOVE32 trap as the sync
    // path), so only the full MOVE48 is emitted.
    push(&mut stream, move48(40, tiler_va));
    let scissor = g
        .pack(
            "Scissor",
            &[
                ("Scissor Minimum X", genxml::Value::Num(0)),
                ("Scissor Minimum Y", genxml::Value::Num(0)),
                ("Scissor Maximum X", genxml::Value::Num(w as u64)),
                ("Scissor Maximum Y", genxml::Value::Num(h as u64)),
            ],
        )
        .map_err(err)?;
    push(&mut stream, move32(42, scissor[0]));
    push(&mut stream, move32(43, scissor[1]));
    let tiler_flags = g
        .pack(
            "Primitive Flags",
            &[
                ("Point size array format", genxml::Value::Num(0)),
                ("Primitive Index Enable", genxml::Value::Num(0)),
                ("Primitive Index Override", genxml::Value::Num(0)),
                ("Allow rotating primitives", genxml::Value::Num(0)),
                ("Low Depth Cull", genxml::Value::Num(0)),
                ("High Depth Cull", genxml::Value::Num(0)),
                ("Secondary Shader", genxml::Value::Num(0)),
                ("Primitive restart", genxml::Value::Num(0)),
                ("Layer index enable", genxml::Value::Num(0)),
                ("Scissor array enable", genxml::Value::Num(0)),
                ("Position FIFO format", genxml::Value::Num(0)),
                ("View mask", genxml::Value::Num(1)),
            ],
        )
        .map_err(err)?;
    if std::env::var("NULA_REF_LOOP").is_ok() {
        // Reference register state entering the loop.
        push(&mut stream, move32(68, 0x400fe));
        push(&mut stream, move32(69, 0x170017));
        push(&mut stream, instr(0x1044380000000000)); // r68 = r68 + r56
    }
    push(&mut stream, move32(56, tiler_flags[0]));
    // IDVS SR r8:r9 is FAU_0, not the DCD (the DCD goes through r66).  Point it
    // at our FAU page so IDVS has a valid descriptor pointer.
    push(&mut stream, move48(8, fau_va));
    // r60 is the tile buffer descriptor consumed by the BLEND in the
    // shader.  The reference writes it after RUN, but that only takes effect
    // for the *next* job - the first job needs it before RUN.
    push(&mut stream, move32(60, 1));
    // The reference passes the DCD pointer in r66 (RUN_FULLSCREEN's DCD
    // field is a register number, not an address).
    if std::env::var("NULA_RUN_IDVS").is_ok() {
        // Geometry draw: three vertices, one instance, triangle primitive.
        for (reg, val) in [(33u8, 3u32), (34, 1), (35, 0), (36, 0), (37, 0)] {
            push(&mut stream, move32(reg, val));
        }
        let pf = g
            .pack_with_zero_defaults(
                "Primitive Flags",
                &[
                    ("Draw mode", genxml::Value::Name("Triangles")),
                    ("Low Depth Cull", genxml::Value::Num(0)),
                    ("High Depth Cull", genxml::Value::Num(0)),
                    ("View mask", genxml::Value::Num(1)),
                ],
            )
            .map_err(err)?;
        push(&mut stream, move32(56, pf[0]));
    }
    if use_pos_vs {
        // Vertex SRT: hardware table 0 entry 0 is the position output buffer.
        push(&mut stream, move48(0, srt_va));
    }
    push(&mut stream, move48(66, dcd_va));
    for word in &run {
        stream.extend_from_slice(&word.to_le_bytes());
    }
    let finish_tiling = g.pack("CS FINISH_TILING", &[]).map_err(err)?;
    if std::env::var("NULA_REF_LOOP").is_ok() {
        // Verbatim replay of the reference post-RUN loop (words 67..127 of the
        // captured ring) on top of our subqueue-context layout.
        const REF_LOOP: [u64; 61] = [0x14425a0000070000, 0x0146000000000001, 0x0300000000010000, 0x10454400fffffffd, 0x1600450030000002, 0x3301424600080001, 0x160000006000000f, 0x10454400fffffffc, 0x1600450030000002, 0x3301424600100001, 0x160000006000000b, 0x10454400fffffffb, 0x1600450030000002, 0x3301424600200001, 0x1600000060000007, 0x10454400fffffffa, 0x1600450030000002, 0x3301424600400001, 0x1600000060000003, 0x10454400fffffff9, 0x1600450030000001, 0x3301424600800001, 0x14425a0000030050, 0x0300000000010000, 0x1600420030000001, 0x160043002000000a, 0x1444420000030008, 0x0300000000010000, 0x1600440030000001, 0x1600450020000001, 0x2800440000f80000, 0x1446420000030000, 0x0300000000010000, 0x1142460000000000, 0x160042003000fff7, 0x160043003000fff6, 0x0142000000000000, 0x15425a0000030050, 0x0300000000010000, 0x0242000000000000, 0x2400420000000011, 0x0300000000010000, 0x0300000000030000, 0x14425a0000030000, 0x0300000000010000, 0x1142420000000000, 0x0144000000000001, 0x3300424400000001, 0x1154540000000002, 0x1156560000000002, 0x0300000000ff0000, 0x14425a0000030000, 0x0300000000010000, 0x1444420000010008, 0x0300000000010000, 0x1600440020000002, 0x15445a000001000c, 0x0300000000010000, 0x0242000000000000, 0x2400420000000011, 0x0300000000010000];
        push(&mut stream, instr(0x1038440000000000)); // r56 = r56 + r68
        for word in &finish_tiling {
            stream.extend_from_slice(&word.to_le_bytes());
        }
        for w in REF_LOOP {
            stream.extend_from_slice(&w.to_le_bytes());
        }
    } else {
        push(&mut stream, move48(14, first_chunk));
        push(&mut stream, move48(16, first_chunk + 1024 * 1024));
        for word in &finish_tiling {
            stream.extend_from_slice(&word.to_le_bytes());
        }
    }

    if std::env::var("NULA_DUMP_STREAM").is_ok() {
        std::fs::write("/tmp/nula_vt_stream.bin", &stream)?;
        println!("dumped VT stream ({} bytes) to /tmp/nula_vt_stream.bin", stream.len());
    }
    unsafe {
        std::ptr::copy_nonoverlapping(stream.as_ptr(), ring_ptr.add(init_len as usize), stream.len());
        cache_clean(ring_ptr.add(init_len as usize), stream.len());
    }
    if std::env::var("NULA_REF_ENTRY").is_ok() {
        // Full verbatim replay of the captured reference VT entry, with a
        // patch table for the words that embed addresses.
        const REF_ENTRY: [u64; 128] = [
        0x0118005fff9a0000, 0x0128005fff9a0040, 0x0142000000000000, 0x02440000000400fe,
        0x0245000000170017, 0x0247000000000000, 0x14485a00000f0030, 0x0000000000000000,
        0x014c000000000000, 0x014e000000000000, 0x0150000000000000, 0x0246000000000000,
        0x0300000000010000, 0x15422800ffff0000, 0x15422800fc030040, 0x15422800fc030060,
        0x0242000000000001, 0x0243000001000000, 0x15425a0000030070, 0x0300000000010000,
        0x14425a0000010008, 0x0300000000010000, 0x1042420000000001, 0x10434200fffffff8,
        0x1600430040000001, 0x0242000000000003, 0x15425a0000010008, 0x0300000000010000,
        0x10434200fffffffd, 0x1600430030000003, 0x0300000000080000, 0x1700000000000003,
        0x1600000060000013, 0x10434200fffffffc, 0x1600430030000003, 0x0300000000100000,
        0x1700000000000004, 0x160000006000000e, 0x10434200fffffffb, 0x1600430030000003,
        0x0300000000200000, 0x1700000000000005, 0x1600000060000009, 0x10434200fffffffa,
        0x1600430030000003, 0x0300000000400000, 0x1700000000000006, 0x1600000060000004,
        0x10434200fffffff9, 0x1600430030000002, 0x0300000000800000, 0x1700000000000007,
        0x3100000000000000, 0x02080000ff9a0990, 0x020900000400005f, 0x020c0000ff9a09b0,
        0x020d00000700005f, 0x0104005fff9a0944, 0x0114005ffffe9b00, 0x022a000000000000,
        0x022b000000170017, 0x0142005fff9a0a40, 0x1044380000000000, 0x0238000001000000,
        0x0800420000000000, 0x1038440000000000, 0x0900000000000000, 0x14425a0000070000,
        0x0146000000000001, 0x0300000000010000, 0x10454400fffffffd, 0x1600450030000002,
        0x3301424600080001, 0x160000006000000f, 0x10454400fffffffc, 0x1600450030000002,
        0x3301424600100001, 0x160000006000000b, 0x10454400fffffffb, 0x1600450030000002,
        0x3301424600200001, 0x1600000060000007, 0x10454400fffffffa, 0x1600450030000002,
        0x3301424600400001, 0x1600000060000003, 0x10454400fffffff9, 0x1600450030000001,
        0x3301424600800001, 0x14425a0000030050, 0x0300000000010000, 0x1600420030000001,
        0x160043002000000a, 0x1444420000030008, 0x0300000000010000, 0x1600440030000001,
        0x1600450020000001, 0x2800440000f80000, 0x1446420000030000, 0x0300000000010000,
        0x1142460000000000, 0x160042003000fff7, 0x160043003000fff6, 0x0142000000000000,
        0x15425a0000030050, 0x0300000000010000, 0x0242000000000000, 0x2400420000000011,
        0x0300000000010000, 0x0300000000030000, 0x14425a0000030000, 0x0300000000010000,
        0x1142420000000000, 0x0144000000000001, 0x3300424400000001, 0x1154540000000002,
        0x1156560000000002, 0x0300000000ff0000, 0x14425a0000030000, 0x0300000000010000,
        0x1444420000010008, 0x0300000000010000, 0x1600440020000002, 0x15445a000001000c,
        0x0300000000010000, 0x0242000000000000, 0x2400420000000011, 0x0300000000010000
        ];
        stream.clear();
        for (i, w) in REF_ENTRY.iter().enumerate() {
            let word = match i {
                // MOVE48 r24 / r40 = tiler descriptor
                0 | 1 => (w & 0xffff_0000_0000_0000) | (tiler_va & 0xffff_ffff_ffff),
                // MOVE32 r8/r9 and r12/r13: FAU pointers, high word carries flags
                53 => (w & 0xffff_ff00_0000_0000) | (fau_va & 0xffff_ffff),
                54 => (w & 0xffff_ff00_0000_0000) | (((fau_va >> 32) & 0xff) | 0x0400_0000),
                55 => (w & 0xffff_ff00_0000_0000) | (fau_va & 0xffff_ffff),
                56 => (w & 0xffff_ff00_0000_0000) | (((fau_va >> 32) & 0xff) | 0x0700_0000),
                // MOVE48 r4 = SRT, r20 = SPD, r66 = DCD
                57 => (w & 0xffff_0000_0000_0000) | (idvs_desc_va & 0xffff_ffff_ffff),
                58 => (w & 0xffff_0000_0000_0000) | (spd_va & 0xffff_ffff_ffff),
                61 => (w & 0xffff_0000_0000_0000) | (dcd_va & 0xffff_ffff_ffff),
                _ => *w,
            };
            stream.extend_from_slice(&word.to_le_bytes());
        }
        println!("replaying the reference entry: {} bytes", stream.len());
    }

    let cmd_len = stream.len() as u64;
    println!("submitting {cmd_len} bytes: FBD SR40, bbox, DCD, REQ_RESOURCE tiler, RUN_FULLSCREEN on VT");
    unsafe {
        (input.add(CS_INPUT_INSERT) as *mut u64).write_volatile(init_len + cmd_len);
        cache_clean(input.add(CS_INPUT_INSERT), 8);
        gpu_wmb();
    }
    let mut kick = CsQueueKick {
        buffer_gpu_addr: ring_va,
    };
    dev.ioctl(CS_QUEUE_KICK, &mut kick)?;

    // On kbase, PanVK never emits a Fragment Completed heap op: the group
    // is terminated when frag_end > vt_end.  NULA_NO_FRAG isolates the VT
    // path (IDVS + tiling) from the fragment queue entirely.
    let mut frag_len = 0u64;
    let mut frag_extract = 0u64;
    if std::env::var("NULA_NO_FRAG").is_err() {
        // Fragment queue: consume the tiler output produced by the VT queue.
        let (frag_ring_ptr, frag_ring_va, frag_user_io) = extra_queues[0];
        let frag_input = unsafe { frag_user_io.add(ps) };
        let frag_output = unsafe { frag_user_io.add(2 * ps) };
        let mut frag_stream: Vec<u8> = Vec::new();
        let mut fpush = |stream: &mut Vec<u8>, ins: [u8; 16]| stream.extend_from_slice(&ins);
        // VT/FRAG handshake: wait until the VT loop has published at least one
        // sync increment in the shared sync array.
        fpush(&mut frag_stream, move48(8, sync_va));
        fpush(&mut frag_stream, move32(10, 1));
        fpush(&mut frag_stream, sync_wait64(COND_GEQUAL, 10, 8));
        let frag_req = g
            .pack(
                "CS REQ_RESOURCE",
                &[
                    ("Compute", genxml::Value::Num(0)),
                    ("Fragment", genxml::Value::Num(1)),
                    ("Tiler", genxml::Value::Num(0)),
                    ("IDVS", genxml::Value::Num(0)),
                ],
            )
            .map_err(err)?;
        for word in &frag_req {
            frag_stream.extend_from_slice(&word.to_le_bytes());
        }
        fpush(&mut frag_stream, move48(0, 1));
        fpush(&mut frag_stream, move48(90, ctx_va));
        for word in &sb {
            frag_stream.extend_from_slice(&word.to_le_bytes());
        }
        fpush(&mut frag_stream, move48(66, heap_ctx));
        for word in &heap_set {
            frag_stream.extend_from_slice(&word.to_le_bytes());
        }
        // FRAGMENT SR map: r40 = FBD pointer, r42/43 = bounding box.
        fpush(&mut frag_stream, move48(40, fbd_ptr_val & 0xffffffffffff));
        fpush(&mut frag_stream, move32(41, (fbd_ptr_val >> 48) as u32));
        fpush(&mut frag_stream, move32(42, 0));
        fpush(&mut frag_stream, move32(43, (w - 1) | ((h - 1) << 16)));
        fpush(&mut frag_stream, move48(14, first_chunk));
        fpush(&mut frag_stream, move48(16, first_chunk + 1024 * 1024));
        let finish = g
            .pack(
                "CS FINISH_FRAGMENT",
                &[
                    ("Increment Fragment Completed", genxml::Value::Num(1)),
                    ("Wait Mask", genxml::Value::Num(0)),
                    ("First Heap Chunk", genxml::Value::Num(14)),
                    ("Last Heap Chunk", genxml::Value::Num(16)),
                    ("Signal slot", genxml::Value::Num(0)),
                ],
            )
            .map_err(err)?;
        for word in &finish {
            frag_stream.extend_from_slice(&word.to_le_bytes());
        }
        let heap_frag_done = g
            .pack(
                "CS HEAP_OPERATION",
                &[
                    ("Wait Mask", genxml::Value::Num(0)),
                    ("Operation", genxml::Value::Name("Fragment Completed")),
                    ("Signal slot", genxml::Value::Num(0)),
                ],
            )
            .map_err(err)?;
        for word in &heap_frag_done {
            frag_stream.extend_from_slice(&word.to_le_bytes());
        }
        fpush(&mut frag_stream, move48(8, done_va));
        fpush(&mut frag_stream, move32(10, 1));
        fpush(&mut frag_stream, sync_add32(0, 10, 8));
        unsafe {
            std::ptr::copy_nonoverlapping(frag_stream.as_ptr(), frag_ring_ptr, frag_stream.len());
            cache_clean(frag_ring_ptr, frag_stream.len());
        }
        frag_len = frag_stream.len() as u64;
        println!("submitting {frag_len} bytes on the fragment queue");
        unsafe {
            (frag_input.add(CS_INPUT_INSERT) as *mut u64).write_volatile(frag_len);
            cache_clean(frag_input.add(CS_INPUT_INSERT), 8);
            gpu_wmb();
        }
        let mut frag_kick = CsQueueKick {
            buffer_gpu_addr: frag_ring_va,
        };
        dev.ioctl(CS_QUEUE_KICK, &mut frag_kick)?;
        frag_extract = unsafe {
            cache_invalidate(frag_output.add(CS_OUTPUT_EXTRACT), 8);
            (frag_output.add(CS_OUTPUT_EXTRACT) as *const u64).read_volatile()
        };
        if std::env::var("NULA_DUMP_HEAP").is_ok() {
            // Kernel-side view of our heap and queue state from the same process.
            let pid = std::process::id();
            let prefix = format!("{pid}_");
            if let Ok(entries) = std::fs::read_dir("/sys/kernel/debug/mali0/ctx") {
                for e in entries.flatten() {
                    let name = e.file_name().to_string_lossy().to_string();
                    if !name.starts_with(&prefix) {
                        continue;
                    }
                    for file in ["tiler_heaps", "tiler_heaps_total", "groups"] {
                        if let Ok(text) = std::fs::read_to_string(e.path().join(file)) {
                            println!("debugfs ctx {name} {file}:\n{text}");
                        }
                    }
                }
            }
        }


    }

    let done = unsafe { slice::from_raw_parts(done_ptr, ps) };
    let mut seen = 0u32;
    for _ in 0..300 {
        unsafe { cache_invalidate(done_ptr, 4) };
        seen = done[0] as u32;
        if seen != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let extract = unsafe {
        cache_invalidate(output.add(CS_OUTPUT_EXTRACT), 8);
        (output.add(CS_OUTPUT_EXTRACT) as *const u64).read_volatile()
    };
    println!("completion sync: done={seen} extract={extract}/{cmd_len} frag_extract={frag_extract}/{frag_len}");
    unsafe { cache_invalidate(tdesc_ptr, 64) };
    let tdesc = unsafe { slice::from_raw_parts(tdesc_ptr, 64) };
    println!("desc ring first 64 bytes: {:02x?}", tdesc);
    unsafe { cache_invalidate(sync_ptr, 64) };
    let sync_words = unsafe { slice::from_raw_parts(sync_ptr as *const u32, 8) };
    println!("sync array head: {:08x?}", sync_words);
    // The CS output page carries the firmware's own status words.
    let out_page = unsafe { slice::from_raw_parts(output, ps) };
    let mut status = Vec::new();
    for (i, chunk) in out_page.chunks(4).enumerate() {
        let v = u32::from_le_bytes(chunk.try_into().unwrap());
        if v != 0 {
            status.push(format!("0x{:03x}=0x{:x}", i * 4, v));
        }
    }
    println!("output status words: {}", status.join(" "));

    unsafe { cache_invalidate(pl_ptr, 64); cache_invalidate(tiler_ptr, 128) };
    let pl_head = unsafe { slice::from_raw_parts(pl_ptr, 16) };
    let tc_words = unsafe { slice::from_raw_parts(tiler_ptr as *const u32, 32) };
    println!("polygon list head: {:02x?}", pl_head);
    println!("tiler ctx words 0..8: {:08x?}", &tc_words[0..8]);
    println!("tiler ctx words 8..14: {:08x?}", &tc_words[8..14]);
    unsafe { cache_invalidate(ctx_ptr, 64) };
    let last_error = unsafe { (ctx_ptr.add(12) as *const u32).read_volatile() };
    println!("subqueue ctx last_error: 0x{last_error:x}");

    unsafe { cache_invalidate(rt_ptr, 64) };
    let rt_bytes = unsafe { slice::from_raw_parts(rt_ptr, 64) };
    println!("render target first pixels: {:02x?}", rt_bytes);
    let coloured = rt_bytes.iter().any(|b| *b != 0);

    // Did the IDVS vertex shader run?  First store: absolute address from
    // FAU.  Second store: address materialised by LEA_BUF from our SRT.
    unsafe { cache_invalidate(pos_ptr, 0x200) };
    let pos = unsafe { slice::from_raw_parts(pos_ptr as *const u32, 4) };
    let pos_abs =
        unsafe { slice::from_raw_parts((pos_ptr as *const u32).add(0x100 / 4), 4) };
    let pos_written = pos.iter().any(|w| *w != 0xaaaaaaaa);
    let abs_written = pos_abs.iter().any(|w| *w != 0xaaaaaaaa);
    println!("position buffer (LEA_BUF): {:08x?} written: {pos_written}", pos);
    println!("position buffer (FAU abs): {:08x?} written: {abs_written}", pos_abs);

    maybe_hold();
    unsafe { libc::munmap(user_io as *mut libc::c_void, user_io_size) };
    let mut term = CsQueueTerminate { buffer_gpu_addr: ring_va };
    dev.ioctl(CS_QUEUE_TERMINATE, &mut term)?;
    let mut group_term = CsGroupTerminate { group_handle, padding: [0; 7] };
    dev.ioctl(CS_GROUP_TERMINATE, &mut group_term)?;
    unsafe {
        libc::munmap(ring_ptr as *mut libc::c_void, ring_size);
        libc::munmap(fbd_ptr as *mut libc::c_void, fbd_words.len() * 4);
        libc::munmap(dcd_ptr as *mut libc::c_void, 32 * 4);
        libc::munmap(done_ptr as *mut libc::c_void, ps);
        libc::munmap(sh_ptr as *mut libc::c_void, ps);
        libc::munmap(rt_ptr as *mut libc::c_void, rt_size);
        libc::munmap(pl_ptr as *mut libc::c_void, pl_size);
        libc::munmap(geom_ptr as *mut libc::c_void, 64 * 1024);
        libc::munmap(tiler_ptr as *mut libc::c_void, tiler_words.len() * 4);
    }
    let _ = dev.tiler_heap_term(heap_ctx);
    if seen != 0 {
        println!("rendertest submitted, colour written: {coloured} position written: {pos_written} (lea) {abs_written} (fau)");
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::TimedOut, "fragment job did not complete"))
    }
}


/// Register-index boundary test: write r62, r63, r64 and r122, then a sync.
fn regtest() -> io::Result<()> {
    let dev = handshake()?;
    let ps = page_size();

    let ring_size = 64 * 1024;
    let (ring_ptr, ring_va) = dev.alloc_map(ring_size)?;
    unsafe { std::ptr::write_bytes(ring_ptr, 0, ring_size) };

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

    let mut reg = CsQueueRegister {
        buffer_gpu_addr: ring_va,
        buffer_size: ring_size as u32,
        priority: 0,
        padding: [0; 3],
    };
    dev.ioctl(CS_QUEUE_REGISTER, &mut reg)?;

    let mut bind = CsQueueBind {
        buffer_gpu_addr: ring_va,
        group_handle,
        csi_index: 0,
        padding: [0; 6],
    };
    dev.ioctl(CS_QUEUE_BIND, &mut bind)?;
    let user_io_handle = bind.buffer_gpu_addr;

    let user_io_size = CS_USER_IO_PAGES * ps;
    let user_io = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            user_io_size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            dev.fd(),
            user_io_handle as libc::off_t,
        ) as *mut u8
    };
    if user_io == libc::MAP_FAILED as *mut u8 {
        return Err(io::Error::last_os_error());
    }
    let input = unsafe { user_io.add(ps) };
    let output = unsafe { user_io.add(2 * ps) };

    let (done_ptr, done_va) = dev.alloc_map_flags(ps, MEM_UNCACHED_GPU)?;

    let regs = [62u8, 63, 64, 122];
    let mut stream: Vec<u8> = Vec::new();
    for r in regs {
        stream.extend_from_slice(&move32(r, 1));
    }
    stream.extend_from_slice(&move48(8, done_va));
    stream.extend_from_slice(&move32(10, 1));
    stream.extend_from_slice(&sync_add32(0, 10, 8));

    unsafe {
        std::ptr::copy_nonoverlapping(stream.as_ptr(), ring_ptr, stream.len());
        cache_clean(ring_ptr, stream.len());
        (input.add(CS_INPUT_INSERT) as *mut u64).write_volatile(stream.len() as u64);
        cache_clean(input.add(CS_INPUT_INSERT), 8);
        gpu_wmb();
    }
    let mut kick = CsQueueKick {
        buffer_gpu_addr: ring_va,
    };
    dev.ioctl(CS_QUEUE_KICK, &mut kick)?;

    let done = unsafe { slice::from_raw_parts(done_ptr, ps) };
    let mut seen = 0u32;
    for _ in 0..200 {
        unsafe { cache_invalidate(done_ptr, 4) };
        seen = done[0] as u32;
        if seen != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let extract = unsafe {
        cache_invalidate(output.add(CS_OUTPUT_EXTRACT), 8);
        (output.add(CS_OUTPUT_EXTRACT) as *const u64).read_volatile()
    };
    println!("regtest: wrote {regs:?} then sync; extract={extract} done={seen}");
    // Each pushed instruction is 16 bytes (the 64-bit CS instruction
    // followed by a zero NOP word), so the retired count is extract / 16.
    println!("  boundary: {}",
        match extract / 16 {
            0 => "r62 did not retire",
            1 => "r63 did not retire",
            2 => "r64 did not retire",
            3 => "r122 did not retire (kernel register region)",
            _ => "all register writes retired",
        });

    unsafe { libc::munmap(user_io as *mut libc::c_void, user_io_size) };
    let mut term = CsQueueTerminate { buffer_gpu_addr: ring_va };
    dev.ioctl(CS_QUEUE_TERMINATE, &mut term)?;
    let mut group_term = CsGroupTerminate { group_handle, padding: [0; 7] };
    dev.ioctl(CS_GROUP_TERMINATE, &mut group_term)?;
    unsafe {
        libc::munmap(ring_ptr as *mut libc::c_void, ring_size);
        libc::munmap(done_ptr as *mut libc::c_void, ps);
    }
    Ok(())
}


/// Milestone 0b: query the CS global interface (register file layout).
fn glbiface() -> io::Result<()> {
    let dev = handshake()?;
    let mut req = CsGetGlbIface::default();
    dev.ioctl(CS_GET_GLB_IFACE, &mut req)?;
    let out = req.out();
    let (glb_version, features, group_num, prfcnt_size, total_stream_num, instr_features) =
        (out[0], out[1], out[2], out[3], out[4], out[5]);
    println!("glb iface: version 0x{glb_version:x}, features 0x{features:x}, groups {group_num}, streams {total_stream_num}, prfcnt {prfcnt_size}, instr 0x{instr_features:x}");

    let mut groups = vec![CsGroupControl::default(); group_num as usize];
    let mut streams = vec![CsStreamControl::default(); total_stream_num as usize];
    let mut req = CsGetGlbIface {
        max_group_num: group_num,
        max_total_stream_num: total_stream_num,
        groups_ptr: groups.as_mut_ptr() as u64,
        streams_ptr: streams.as_mut_ptr() as u64,
    };
    dev.ioctl(CS_GET_GLB_IFACE, &mut req)?;
    let out = req.out();
    println!("glb iface: groups {} streams {} after fill", out[2], out[4]);

    let sf = streams.first().map(|s| s.features).unwrap_or(0);
    let work_regs = (sf & 0xff) + 1;
    let sb_slots = (sf >> 8) & 0xff;
    println!("stream 0 features 0x{sf:x}: cs_reg_count={work_regs}, scoreboard_slots={sb_slots}");
    if let Some(gr) = groups.first() {
        println!("group 0: stream_num={} suspend_size={}", gr.stream_num, gr.suspend_size);
    }
    Ok(())
}

/// Decode a packed descriptor from hex words: `nula unpack <struct> <w0,w1,...>`.
fn unpack_cmd(args: &[String]) -> io::Result<()> {
    let g = genxml::GenXml::load();
    if args.len() < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: nula unpack <struct> <hex words comma separated>",
        ));
    }
    let words: Vec<u32> = args[1]
        .split(',')
        .map(|w| u32::from_str_radix(w.trim().trim_start_matches("0x"), 16).unwrap_or(0))
        .collect();
    let fields = g
        .unpack(&args[0], &words)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    for (name, val) in fields {
        if val != 0 {
            println!("{name} = 0x{val:x} ({val})");
        }
    }
    Ok(())
}

/// Disassemble Valhall instruction words: `nula disasm <hex,hex,...>`.
fn disasm_cmd(args: &[String]) -> io::Result<()> {
    let a = asm::Assembler::new();
    for arg in args {
        for w in arg.split(',') {
            let word = u64::from_str_radix(w.trim().trim_start_matches("0x"), 16).unwrap_or(0);
            match a.disassemble(word) {
                Some((name, variant, fields)) => {
                    let v = variant.map(|v| format!("/{v}")).unwrap_or_default();
                    let interesting: Vec<String> = fields
                        .iter()
                        .filter(|(_, val)| *val != 0)
                        .map(|(n, val)| format!("{n}={val}"))
                        .collect();
                    println!("{word:016x}: {name}{v} {}", interesting.join(" "));
                }
                None => println!("{word:016x}: ???"),
            }
        }
    }
    Ok(())
}

fn main() {
    let cmd = env::args().nth(1).unwrap_or_else(|| "probe".to_string());
    let result = match cmd.as_str() {
        "queue" => queue(),
        "submit" => submit(),
        "synctest" => synctest(),
        "waittest" => waittest(),
        "exectest" => exectest(),
        "heaptest" => heaptest(),
        "fragtest" => fragtest(),
        "rendertest" => rendertest(),
        "regtest" => regtest(),
        "asmtest" => asmtest(),
        "probe" => probe(),
        "disasm" => {
            let args: Vec<String> = env::args().skip(2).collect();
            disasm_cmd(&args)
        }
        "unpack" => {
            let args: Vec<String> = env::args().skip(2).collect();
            unpack_cmd(&args)
        }
        "glbiface" => glbiface(),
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

#[cfg(test)]
mod cs_tests {
    use super::*;

    #[test]
    fn reference_deferred_sync_publish() {
        // Captured triplet from the reference ring: publish a sync value and
        // signal the deferred-sync slot.
        let g = genxml::GenXml::load();
        let move_addr = u64::from_le_bytes(move48(72, 0x5fffcdba40)[..8].try_into().unwrap());
        let move_val = u64::from_le_bytes(move32(74, 1)[..8].try_into().unwrap());
        let sync = g
            .pack(
                "CS SYNC_SET32",
                &[
                    ("Error Propagate", genxml::Value::Num(1)),
                    ("Scope", genxml::Value::Name("System")),
                    ("Wait Mask", genxml::Value::Num(4)),
                    ("Data", genxml::Value::Num(74)),
                    ("Address", genxml::Value::Num(72)),
                    ("Signal slot", genxml::Value::Num(1)),
                ],
            )
            .unwrap();
        let sync = (sync[0] as u64) | ((sync[1] as u64) << 32);
        assert_eq!(
            vec![move_addr, move_val, sync],
            vec![0x0148005fffcdba40u64, 0x024a000000000001, 0x2601484a00040001]
        );
    }
}
