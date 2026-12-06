//! Ray tracing: `image_bvh_intersect_ray` and `image_bvh64_intersect_ray`, the console's one ray instruction, which
//! tests a ray against one node of a bounding volume hierarchy and leaves the traversal to the program's own loop.
//! The Core builds no acceleration structures yet, so a ray misses every node ([`intersect`]); a real BVH path,
//! taken with `gpu.raytracing` on, replaces it here.

use super::{Ctx, Result};
use crate::isa::Mimg;

/// The node pointer a box node gives for a child the ray misses, and the hardware's result for one it tests none of.
const INVALID_NODE: i64 = -1;

/// A ray that misses the node: each of the four result dwords is [`INVALID_NODE`] in every lane EXEC enables. A box
/// node's misses are its children's pointers left invalid, so the traversal pushes nothing and its loop ends; read as
/// a triangle's hit distance and denominator, the same bits are a NaN no range test takes. The program runs on with no
/// hit and keeps every other effect, its stores and atomics included.
pub(super) fn intersect(cx: &mut Ctx<'_, '_>, m: &Mimg) -> Result<()> {
    let miss = cx.i32(INVALID_NODE);
    for k in 0..4 {
        cx.vdst(m.vdata + k, miss);
    }
    Ok(())
}
