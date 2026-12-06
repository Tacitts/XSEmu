//! What the title's presented planes are made from, found backwards a frame at a time: a texture the title presents as
//! a plane feeds the present, and so does each texture a draw or dispatch that writes one reads. Such a draw or dispatch
//! waits for its pipeline rather than being skipped while it compiles (up to `gpu.wait_limit_ms`, its jobs first), so
//! the passes that make what's shown run as soon as they can. A draw writes its render targets; a dispatch, whose
//! writes the bind can't tell from its reads, counts as writing each texture it binds. Each texture is marked with how
//! many passes back from the present it is, up to [`DEEPEST`]; at most [`PLANES`] planes and [`MOST`] other textures are marked; each newly marked
//! texture and each program that first waits for this reason is logged once. Plain Rust ([`super::list`] and
//! [`super::draw`] give it the addresses).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};

use xsemu_telemetry::Owner;
use xsemu_telemetry::alloc::owner_scope;

use super::call_times::Program;

/// The most passes back from the present a texture is marked at.
pub const DEEPEST: u8 = 8;
/// The most textures marked further back than the planes.
pub const MOST: usize = 256;
/// The most presented planes marked, apart from [`MOST`]: a newer one takes the oldest one's place.
pub const PLANES: usize = 64;

static ON: AtomicBool = AtomicBool::new(true);
/// Whether any texture is marked: the per-call checks read nothing before the first present.
static ANY: AtomicBool = AtomicBool::new(false);
/// Each marked texture's title address, with how many passes back from the present it is (0 a presented plane).
static MARKED: RwLock<Option<HashMap<u64, u8>>> = RwLock::new(None);
/// The presented planes marked, oldest first.
static PLANES_MARKED: Mutex<VecDeque<u64>> = Mutex::new(VecDeque::new());
/// The first program of each pipeline logged as writing what feeds the present.
static LOGGED: Mutex<Option<HashSet<u64>>> = Mutex::new(None);

/// Marks what feeds the present back from the presented planes from now on (`gpu.wait_feeding_passes`), or the planes
/// alone, so only draws into them wait.
pub fn set(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// Whether any texture is marked, so a call's textures are worth reading.
pub fn any() -> bool {
    ANY.load(Ordering::Relaxed)
}

/// Whether what feeds the present is followed back from the planes (`gpu.wait_feeding_passes`): else only draws into a
/// presented plane wait, and nothing a dispatch binds makes it wait.
pub fn backwards() -> bool {
    ON.load(Ordering::Relaxed)
}

/// The texture at `address` is presented as a plane; past [`PLANES`], the oldest plane marked is let go for it.
pub fn presented(address: u64) {
    if address == 0 || depth_of(address) == Some(0) {
        return;
    }
    let _scope = owner_scope(Owner::GpuObjects);
    let mut planes = PLANES_MARKED.lock().unwrap_or_else(|e| e.into_inner());
    let mut marked = MARKED.write().unwrap_or_else(|e| e.into_inner());
    let marked = marked.get_or_insert_with(HashMap::new);
    if planes.len() >= PLANES
        && let Some(old) = planes.pop_front()
    {
        marked.remove(&old);
    }
    planes.push_back(address);
    marked.insert(address, 0);
    ANY.store(true, Ordering::Relaxed);
    eprintln!("xsemu-core: gpu: texture {address:#x} is presented: the passes that make it wait for their pipelines");
}

/// How many passes back from the present `address` is, if marked.
fn depth_of(address: u64) -> Option<u8> {
    MARKED.read().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(&address).copied()
}

/// How many passes back from the present the nearest of `addresses` is, if any is marked: a call writing it waits.
pub fn nearest(addresses: impl IntoIterator<Item = u64>) -> Option<u8> {
    if !any() {
        return None;
    }
    let marked = MARKED.read().unwrap_or_else(|e| e.into_inner());
    let marked = marked.as_ref()?;
    addresses.into_iter().filter_map(|a| marked.get(&a).copied()).min()
}

/// A call of `programs` writing what feeds the present `depth` passes back, reading `reads`: marks each of them one pass
/// further back, and logs the programs the first time.
pub fn wrote(depth: u8, reads: &[u64], programs: &[Program]) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let _scope = owner_scope(Owner::GpuObjects);
    if let Some(first) = programs.first() {
        let mut logged = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
        if logged.get_or_insert_with(HashSet::new).insert(first.id) {
            eprintln!(
                "xsemu-core: gpu: {} writes what feeds the present ({depth} passes back): it waits for its pipeline",
                names(programs)
            );
        }
    }
    mark(reads, depth.saturating_add(1), programs);
}

/// Marks each of `addresses` `depth` passes back from the present, unless it is marked already or too far back, or
/// [`MOST`] are marked besides the planes.
fn mark(addresses: &[u64], depth: u8, programs: &[Program]) {
    if depth > DEEPEST {
        return;
    }
    let new = {
        let marked = MARKED.read().unwrap_or_else(|e| e.into_inner());
        let Some(marked) = marked.as_ref() else { return };
        !full(marked) && addresses.iter().any(|a| *a != 0 && !marked.contains_key(a))
    };
    if !new {
        return;
    }
    let _scope = owner_scope(Owner::GpuObjects);
    let mut marked = MARKED.write().unwrap_or_else(|e| e.into_inner());
    let marked = marked.get_or_insert_with(HashMap::new);
    for &a in addresses {
        if a == 0 || marked.contains_key(&a) || full(marked) {
            continue;
        }
        marked.insert(a, depth);
        eprintln!("xsemu-core: gpu: texture {a:#x} feeds the present ({depth} passes back), read by {}", names(programs));
    }
}

/// Whether `marked` holds [`MOST`] textures besides the planes.
fn full(marked: &HashMap<u64, u8>) -> bool {
    marked.values().filter(|&&d| d != 0).count() >= MOST
}

fn names(programs: &[Program]) -> String {
    programs.iter().map(|p| format!("{:016x}/{}", p.id, p.dwords)).collect::<Vec<_>>().join("+")
}

#[cfg(test)]
pub(super) fn reset() {
    *MARKED.write().unwrap() = None;
    PLANES_MARKED.lock().unwrap().clear();
    *LOGGED.lock().unwrap() = None;
    ANY.store(false, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests share the marks.
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn marks_go_back_a_pass_at_a_time_from_the_presented_plane_and_stop_at_the_deepest() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        assert_eq!(nearest([0x1000]), None, "nothing marked before a present");
        presented(0x1000);
        assert_eq!(nearest([0x2000, 0x1000]), Some(0));
        wrote(0, &[0x2000, 0x3000], &[Program { id: 1, dwords: 4 }]);
        assert_eq!(nearest([0x2000]), Some(1));
        assert_eq!(nearest([0x3000, 0x1000]), Some(0), "the nearest of them");
        wrote(1, &[0x1000], &[]);
        assert_eq!(nearest([0x1000]), Some(0), "a mark stays as near as it was first");
        wrote(DEEPEST, &[0x4000], &[]);
        assert_eq!(nearest([0x4000]), None, "no further back than the deepest");
        wrote(DEEPEST - 1, &[0x4000], &[]);
        assert_eq!(nearest([0x4000]), Some(DEEPEST));
        reset();
    }

    #[test]
    fn the_marks_stop_at_the_most() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        presented(0x10);
        let many: Vec<u64> = (1..=MOST as u64 + 10).map(|k| 0x10 + k * 0x100).collect();
        wrote(0, &many, &[]);
        assert_eq!(MARKED.read().unwrap().as_ref().unwrap().len(), MOST + 1, "the plane and the most others");
        assert_eq!(nearest([*many.last().unwrap()]), None);
        presented(0x7);
        assert_eq!(nearest([0x7]), Some(0), "a presented plane is marked however full the others are");
        (0..PLANES as u64).for_each(|k| presented(0x9 + 4 * k));
        assert_eq!(
            MARKED.read().unwrap().as_ref().unwrap().values().filter(|&&d| d == 0).count(),
            PLANES,
            "and the planes have their own most"
        );
        assert_eq!(nearest([0x10]), None, "the oldest plane let go for a newer one");
        assert_eq!(nearest([0x9 + 4 * (PLANES as u64 - 1)]), Some(0), "the newest kept");
        reset();
    }
}
