//! `gpu.probe` (diagnostics, off by default): one dword of title memory read back after every draw, dispatch, copy,
//! UAV clear, query resolve and immediate write the lists record, on every queue, so a run shows which call changes it
//! and to what. Each read is a global barrier and a 4-byte copy into a readback ring of the list's allocator, read when
//! the title resets the allocator (when its fence says the GPU is done). `gpu.activity`'s thread logs every 10 seconds
//! how many calls were watched, how often the dword went up and down, and the first changes with the call after which
//! each was seen. The setting is the dword's title GPU address, or 1 to follow the arguments of the indirect dispatch
//! that took the most GPU time under `gpu.time_calls`. Each list also reads it as it opens, so a change seen there came
//! from outside the list: the CPU, or another queue. Reads of lists that never ran are left out. It needs enhanced
//! barriers. Plain Rust but for the host's copies.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use xsemu_telemetry::Owner;
use xsemu_telemetry::alloc::owner_scope;

use super::call_times::Call;

/// The changes a window's line names; the rest are counted.
const SHOWN: usize = 24;

static SETTING: AtomicU64 = AtomicU64::new(0);
static TARGET: AtomicU64 = AtomicU64::new(0);
static WATCH: Mutex<Option<Watch>> = Mutex::new(None);

/// Takes `gpu.probe`: 0 off, 1 following the costliest indirect dispatch's arguments, else the address watched.
pub fn set(setting: u64) {
    SETTING.store(setting, Ordering::Relaxed);
    TARGET.store(if setting > 1 { setting & !3 } else { 0 }, Ordering::Relaxed);
}

/// The dword watched, if any.
pub fn target() -> Option<u64> {
    let t = TARGET.load(Ordering::Relaxed);
    (t != 0).then_some(t)
}

/// Under `gpu.probe = 1`, watches the arguments at `args` of the indirect dispatch that took the most GPU time.
pub fn follow(args: u64) {
    if SETTING.load(Ordering::Relaxed) == 1 && args != 0 {
        TARGET.store(args & !3, Ordering::Relaxed);
    }
}

/// What a read follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// Before a list's first watched call.
    Start,
    Call(Call),
    Op(&'static str),
}

impl std::fmt::Display for What {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            What::Start => f.write_str("before the list"),
            What::Call(c) => write!(f, "after {}", super::call_times::call_text(c)),
            What::Op(op) => write!(f, "after {op}"),
        }
    }
}

#[derive(Debug, Default)]
struct Watch {
    address: u64,
    /// Each queue's last read: lists are harvested in no GPU order, so a change is told against the same queue's.
    last: Vec<(String, u32)>,
    /// What the CPU read in title memory at the last harvest.
    cpu: Option<u32>,
    /// Harvests where the CPU's read differed from the GPU's last read in that list, and the last such pair.
    apart: u64,
    apart_last: Option<(u32, u32)>,
    calls: u64,
    ups: u64,
    downs: u64,
    shown: Vec<String>,
    unshown: u64,
}

/// The values one list's reads of `address` gave, in record order, each with what it follows, on queue `queue`, and
/// what the CPU read there once the GPU was done with the list.
pub fn seen(address: u64, queue: &str, values: impl IntoIterator<Item = (What, u32)>, cpu: Option<u32>) {
    let _scope = owner_scope(Owner::GpuObjects);
    let mut w = WATCH.lock().unwrap_or_else(|e| e.into_inner());
    let w = w.get_or_insert_with(Watch::default);
    if w.address != address {
        *w = Watch { address, ..Watch::default() };
    }
    let mut k = w.last.iter().position(|(q, _)| q == queue);
    let mut gpu = None;
    for (what, v) in values {
        w.calls += u64::from(what != What::Start);
        gpu = Some(v);
        let Some(i) = k else {
            w.last.push((queue.to_string(), v));
            k = Some(w.last.len() - 1);
            continue;
        };
        let last = std::mem::replace(&mut w.last[i].1, v);
        if last == v {
            continue;
        }
        if v > last {
            w.ups += 1;
        } else {
            w.downs += 1;
        }
        if w.shown.len() < SHOWN {
            w.shown.push(format!("{last:#x} -> {v:#x} {what} on {queue}"));
        } else {
            w.unshown += 1;
        }
    }
    if let Some(c) = cpu {
        w.cpu = Some(c);
        if let Some(g) = gpu.filter(|&g| g != c) {
            w.apart += 1;
            w.apart_last = Some((c, g));
        }
    }
}

/// The window's line, and a fresh window; `None` when nothing was watched.
pub fn take_line() -> Option<String> {
    let _scope = owner_scope(Owner::GpuObjects);
    let mut w = WATCH.lock().unwrap_or_else(|e| e.into_inner());
    let w = w.as_mut()?;
    if w.calls == 0 && w.shown.is_empty() {
        return None;
    }
    let now = if w.last.is_empty() {
        "unread".to_string()
    } else {
        w.last.iter().map(|(q, v)| format!("{v:#x} on {q}")).collect::<Vec<_>>().join(", ")
    };
    let cpu = match (w.cpu, w.apart_last) {
        (None, _) => String::new(),
        (Some(c), None) => format!(", the CPU reads {c:#x}"),
        (Some(c), Some((ac, ag))) => {
            format!(", the CPU reads {c:#x}, apart from the GPU's last read {} times (last: CPU {ac:#x}, GPU {ag:#x})", w.apart)
        }
    };
    let more = if w.unshown > 0 { format!("; {} more", w.unshown) } else { String::new() };
    let line = format!(
        "{:#x}: {} calls watched, {} up and {} down, now {now}{cpu}; {}{more}",
        w.address,
        w.calls,
        w.ups,
        w.downs,
        w.shown.join("; ")
    );
    *w = Watch { address: w.address, last: std::mem::take(&mut w.last), cpu: w.cpu, ..Watch::default() };
    Some(line)
}

#[cfg(windows)]
pub use host::Probes;

#[cfg(windows)]
mod host {
    use windows::Win32::Graphics::Direct3D12::*;
    use xsemu_telemetry::{Charge, Domain, Owner, charge};

    use super::What;
    use crate::d3d;

    /// Reads a ring buffer holds: two dwords each, the value and a mark the GPU writes after it.
    const PER_RING: u32 = 4096;

    struct Ring {
        buffer: ID3D12Resource,
        mapped: *mut u32,
        _charge: Charge,
    }

    /// An allocator's reads of the watched dword since its last reset.
    #[derive(Default)]
    pub struct Probes {
        rings: Vec<Ring>,
        /// Each read's address and what it follows, by slot.
        reads: Vec<(u64, What)>,
        /// The host buffers read, kept until the allocator's reset, when the GPU is done with them.
        held: Vec<ID3D12Resource>,
        /// An upload buffer holding 1, copied as each read's mark.
        mark: Option<(ID3D12Resource, Charge)>,
        /// The address whose host buffer this allocator told already.
        told: Option<u64>,
        refused: bool,
    }

    // SAFETY: the mapped pointers are only used under the allocator's lock: written before a read is recorded, read
    // after the GPU is done.
    unsafe impl Send for Probes {}

    impl Probes {
        /// Records a read of the watched dword on `list` after `what`, or with [`What::Start`] as a list opens.
        pub fn read(&mut self, device: &ID3D12Device, list: &ID3D12GraphicsCommandList, what: What) {
            let Some(address) = super::target() else { return };
            if self.refused {
                return;
            }
            let Some(l7) = crate::xs::commands::enhanced(list) else {
                eprintln!("xsemu-core: gpu.probe: the host has no enhanced barriers, which its reads need; off");
                self.refused = true;
                return;
            };
            let Some((target, host, _)) = crate::xs::resource::target_at(address, true) else { return };
            if self.told != Some(address) {
                self.told = Some(address);
                tell_target(address, &host, target.offset + (address - target.viewed.address));
            }
            let n = self.reads.len() as u32;
            let (ring, k) = ((n / PER_RING) as usize, n % PER_RING);
            if ring == self.rings.len() {
                match Self::ring(device) {
                    Ok(r) => self.rings.push(r),
                    Err(e) => return self.refuse(&e),
                }
            }
            if self.mark.is_none() {
                match Self::mark(device) {
                    Ok(m) => self.mark = Some(m),
                    Err(e) => return self.refuse(&e),
                }
            }
            let (Some((mark, _)), r) = (&self.mark, &self.rings[ring]) else { return };
            // SAFETY: the read's mark in the ring's mapped memory, which no recorded command writes before this read's.
            unsafe { r.mapped.add(2 * k as usize + 1).write_volatile(0) };
            let at = target.offset + (address - target.viewed.address);
            let global = D3D12_GLOBAL_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_ALL,
                SyncAfter: D3D12_BARRIER_SYNC_ALL,
                AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
                AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
            };
            let group = D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_GLOBAL,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &global },
            };
            let slot = u64::from(k) * 8;
            // SAFETY: a recording host list; the ring, the mark and the buffer read are held until the allocator's reset.
            unsafe {
                l7.Barrier(&[group]);
                list.CopyBufferRegion(&r.buffer, slot, &host, at, 4);
                list.CopyBufferRegion(&r.buffer, slot + 4, mark, 0, 4);
            }
            if self.held.last() != Some(&host) {
                self.held.push(host);
            }
            self.reads.push((address, what));
        }

        fn refuse(&mut self, e: &windows::core::Error) {
            eprintln!("xsemu-core: gpu.probe: no readback memory for an allocator: {e}");
            self.refused = true;
        }

        fn ring(device: &ID3D12Device) -> windows::core::Result<Ring> {
            let bytes = u64::from(PER_RING) * 8;
            let buffer = d3d::buffer(device, D3D12_HEAP_TYPE_READBACK, bytes, D3D12_RESOURCE_STATE_COPY_DEST)?;
            let mut mapped = std::ptr::null_mut();
            // SAFETY: a readback buffer, mapped for its life.
            unsafe { buffer.Map(0, None, Some(&mut mapped))? };
            Ok(Ring { buffer, mapped: mapped.cast(), _charge: charge(Owner::GpuObjects, Domain::Ram, bytes) })
        }

        fn mark(device: &ID3D12Device) -> windows::core::Result<(ID3D12Resource, Charge)> {
            let buffer = d3d::buffer(device, D3D12_HEAP_TYPE_UPLOAD, 256, D3D12_RESOURCE_STATE_GENERIC_READ)?;
            let mut mapped = std::ptr::null_mut();
            // SAFETY: an upload buffer of 256 bytes, written once and unmapped.
            unsafe {
                buffer.Map(0, None, Some(&mut mapped))?;
                mapped.cast::<u32>().write(1);
                buffer.Unmap(0, None);
            }
            Ok((buffer, charge(Owner::GpuObjects, Domain::Ram, 256)))
        }

        /// Gives what the reads since the last reset saw to the log, on queue `queue`: the reads the GPU ran (a list
        /// dropped before it was submitted leaves its marks 0), in runs of one address.
        pub fn harvest(&mut self, queue: &str) {
            let reads = std::mem::take(&mut self.reads);
            self.held.clear();
            let rings = &self.rings;
            let ran: Vec<(u64, What, u32)> = reads
                .into_iter()
                .enumerate()
                .filter_map(|(n, (address, what))| {
                    let (ring, k) = (n / PER_RING as usize, n % PER_RING as usize);
                    // SAFETY: the ring's mapped readback memory, which the GPU is done writing.
                    let (value, mark) =
                        unsafe { (rings[ring].mapped.add(2 * k).read_volatile(), rings[ring].mapped.add(2 * k + 1).read_volatile()) };
                    (mark != 0).then_some((address, what, value))
                })
                .collect();
            let runs: Vec<_> = ran.chunk_by(|a, b| a.0 == b.0).collect();
            for (n, run) in runs.iter().enumerate() {
                let cpu = (n + 1 == runs.len()).then(|| cpu_word(run[0].0)).flatten();
                super::seen(run[0].0, queue, run.iter().map(|&(_, what, v)| (what, v)), cpu);
            }
        }
    }

    /// Says once per allocator and address where the GPU reads the dword: its host buffer's heap, as the CPU sees it.
    fn tell_target(address: u64, host: &ID3D12Resource, at: u64) {
        let mut props = D3D12_HEAP_PROPERTIES::default();
        let mut flags = D3D12_HEAP_FLAGS::default();
        // SAFETY: a plain query on a live resource.
        let heap = unsafe { host.GetHeapProperties(Some(&mut props), Some(&mut flags)) };
        // SAFETY: a plain query on a live resource.
        let width = unsafe { host.GetDesc() }.Width;
        static TOLD: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
        let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
        if told.contains(&address) {
            return;
        }
        told.push(address);
        match heap {
            Ok(()) => eprintln!(
                "xsemu-core: gpu.probe: {address:#x} is byte {at:#x} of a host buffer of {width:#x} bytes on a heap of type {}, CPU pages {}, memory pool {}, flags {:#x}",
                props.Type.0, props.CPUPageProperty.0, props.MemoryPoolPreference.0, flags.0
            ),
            Err(e) => eprintln!(
                "xsemu-core: gpu.probe: {address:#x} is byte {at:#x} of a host buffer of {width:#x} bytes on a reserved resource ({e})"
            ),
        }
    }

    /// The dword at `address` as the CPU reads title memory, `None` where it can't be read.
    fn cpu_word(address: u64) -> Option<u32> {
        let mut out = 0u32;
        // SAFETY: copies 4 bytes of this process into `out`; the call fails instead of faulting where the page can't be read.
        unsafe {
            windows::Win32::System::Diagnostics::Debug::ReadProcessMemory(
                windows::Win32::System::Threading::GetCurrentProcess(),
                address as *const std::ffi::c_void,
                (&raw mut out).cast(),
                4,
                None,
            )
        }
        .is_ok()
        .then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_names_each_change_and_what_it_followed() {
        let _l = TEST_LOCK.lock();
        *WATCH.lock().unwrap() = None;
        let a = What::Op("CopyBufferRegion");
        seen(0x40, "Direct", [(What::Start, 5), (a, 5), (a, 6), (What::Op("ClearUnorderedAccessViewUint"), 0)], None);
        seen(0x40, "Compute", [(What::Start, 3), (a, 3)], None);
        assert_eq!(
            take_line().unwrap(),
            "0x40: 4 calls watched, 1 up and 1 down, now 0x0 on Direct, 0x3 on Compute; 0x5 -> 0x6 after CopyBufferRegion on Direct; \
             0x6 -> 0x0 after ClearUnorderedAccessViewUint on Direct"
        );
        assert_eq!(take_line(), None, "a window with nothing watched has no line");
        seen(0x80, "Direct", [(What::Start, 1), (a, 2)], None);
        assert_eq!(
            take_line().unwrap(),
            "0x80: 1 calls watched, 1 up and 0 down, now 0x2 on Direct; 0x1 -> 0x2 after CopyBufferRegion on Direct",
            "a new address starts afresh"
        );
    }

    #[test]
    fn a_change_is_told_against_the_same_queue_and_the_cpu_read_beside_it() {
        let _l = TEST_LOCK.lock();
        *WATCH.lock().unwrap() = None;
        let a = What::Op("CopyBufferRegion");
        seen(0x40, "Compute", [(What::Start, 0), (a, 7)], Some(7));
        seen(0x40, "Direct", [(What::Start, 9), (a, 9)], Some(0));
        seen(0x40, "Compute", [(What::Start, 9), (a, 9)], Some(0));
        assert_eq!(
            take_line().unwrap(),
            "0x40: 3 calls watched, 2 up and 0 down, now 0x9 on Compute, 0x9 on Direct, the CPU reads 0x0, apart from the GPU's \
             last read 2 times (last: CPU 0x0, GPU 0x9); 0x0 -> 0x7 after CopyBufferRegion on Compute; 0x7 -> 0x9 before the list on Compute",
            "Direct's first read is no change, and the CPU's reads apart from the GPU's are counted"
        );
    }

    #[test]
    fn the_setting_names_an_address_or_follows_the_costliest_indirect_dispatch() {
        let _l = TEST_LOCK.lock();
        set(0x1_2345_6787);
        assert_eq!(target(), Some(0x1_2345_6784));
        follow(0x900);
        assert_eq!(target(), Some(0x1_2345_6784), "an address set stays");
        set(1);
        assert_eq!(target(), None);
        follow(0x900);
        assert_eq!(target(), Some(0x900));
        set(0);
        follow(0x900);
        assert_eq!(target(), None);
    }

    static TEST_LOCK: Mutex<()> = Mutex::new(());
}
