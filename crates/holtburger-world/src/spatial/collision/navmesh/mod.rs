//! Unified portal-stitched 3D navigation mesh over resident [`super::CollisionScene`] geometry.
//!
//! Lazily builds multi-span compact heightfields and walkable quad meshes per `48m x 48m` outdoor
//! tile and per indoor `EnvCell` inside each immutable `ResidentLandblock`, stitching domains ONLY
//! along tile seams and authored `CellPortal` apertures (preserving non-Euclidean underground
//! tunnels and multi-landblock buildings). Dynamic doors, solid props, and hazard zones are
//! applied at query time with zero tile rebuild.

use std::cmp::Ordering;
use std::collections::HashSet;

use holtburger_common::position::WorldPosition;

mod heightfield;
mod macro_terrain;
mod query;
mod tile_cache;

pub use query::{PathAvoidZone, PathFailureReason, PathRequest, PathResult};
pub(super) use tile_cache::LandblockNavTiles;

/// Maximum waypoint count returned by geometric pathfinders and accepted by `FollowPath`.
pub const MAX_PATH_WAYPOINTS: usize = 128;
/// Maximum vertical aperture height (meters) classifying a `CellPortal` as a horizontal
/// floor/ceiling opening (stairwell, atrium, shaft, or skylight) rather than a vertical doorway.
const HORIZONTAL_PORTAL_MAX_HEIGHT_M: f32 = 0.15;
/// Minimum absolute world-space Z normal classifying a `CellPortal` as a horizontal or gently
/// sloped floor/ceiling opening (`0.70` ~ 45 deg from vertical), catching sloped bunker/stairwell
/// ramp portals whose vertical span exceeds `HORIZONTAL_PORTAL_MAX_HEIGHT_M` across wide apertures
/// while excluding vertical and battered doorways (`|normal.z| <= ~0.35`).
const HORIZONTAL_PORTAL_MIN_NORMAL_Z: f32 = 0.70;

/// Returns `true` when `portal` (with vertical extent `height`) is a horizontal or gently sloped
/// floor/ceiling aperture rather than a vertical doorway.
pub(super) fn is_horizontal_portal(
    vol: &holtburger_content::CellVolume,
    portal: &holtburger_content::CellCollisionPortal,
    height: f32,
) -> bool {
    if height < HORIZONTAL_PORTAL_MAX_HEIGHT_M {
        return true;
    }
    let world_normal = vol.placement.orientation.rotate_vector(portal.plane.normal);
    let len = world_normal.length();
    len > 1e-4 && (world_normal.z / len).abs() >= HORIZONTAL_PORTAL_MIN_NORMAL_Z
}

/// Min-heap priority queue entry ordered by `(f_cost, g_cost, key)` for deterministic tie-breaking.
#[derive(Debug, Clone, Copy)]
pub(super) struct OpenEntry<K> {
    pub(super) f_cost: f32,
    pub(super) g_cost: f32,
    pub(super) key: K,
}

impl<K: Eq> PartialEq for OpenEntry<K> {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.f_cost.to_bits() == other.f_cost.to_bits()
            && self.g_cost.to_bits() == other.g_cost.to_bits()
    }
}

impl<K: Eq> Eq for OpenEntry<K> {}

impl<K: Ord> Ord for OpenEntry<K> {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f_cost
            .total_cmp(&self.f_cost)
            .then_with(|| other.g_cost.total_cmp(&self.g_cost))
            .then_with(|| self.key.cmp(&other.key))
    }
}

impl<K: Ord> PartialOrd for OpenEntry<K> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Subsamples `waypoints` down to at most [`MAX_PATH_WAYPOINTS`] while preserving the first and
/// last waypoints, every index in `mandatory_pair_starts`, and its immediate successor (e.g.
/// pre-drop lip and post-drop landing pairs). Returns `(waypoints, remapped_mandatory_starts)`.
pub(super) fn downsample_waypoints(
    waypoints: &[WorldPosition],
    mandatory_pair_starts: &[usize],
) -> (Vec<WorldPosition>, Vec<usize>) {
    if waypoints.len() <= MAX_PATH_WAYPOINTS {
        return (waypoints.to_vec(), mandatory_pair_starts.to_vec());
    }
    let mandatory_set: HashSet<usize> = mandatory_pair_starts.iter().copied().collect();
    let is_mandatory = |idx: usize, last: usize| {
        idx == 0
            || idx == last
            || mandatory_set.contains(&idx)
            || (idx > 0 && mandatory_set.contains(&(idx - 1)))
    };

    let last = waypoints.len() - 1;
    let stride = (waypoints.len() as f32) / (MAX_PATH_WAYPOINTS as f32);
    let mut keep_indices: Vec<usize> = Vec::with_capacity(MAX_PATH_WAYPOINTS);
    for i in 0..waypoints.len() {
        if is_mandatory(i, last) || ((i as f32) % stride) < 1.0 {
            keep_indices.push(i);
        }
    }
    while keep_indices.len() > MAX_PATH_WAYPOINTS {
        // Remove the removable interior waypoint with the smallest combined adjacent segment
        // length so thinning spreads evenly across the route rather than collapsing the start.
        let best_drop = (1..keep_indices.len() - 1)
            .filter(|&k| !is_mandatory(keep_indices[k], last))
            .min_by(|&a, &b| {
                let span = |k: usize| {
                    waypoints[keep_indices[k - 1]].distance_to(&waypoints[keep_indices[k]])
                        + waypoints[keep_indices[k]].distance_to(&waypoints[keep_indices[k + 1]])
                };
                span(a).total_cmp(&span(b)).then_with(|| a.cmp(&b))
            });
        if let Some(pos) = best_drop {
            keep_indices.remove(pos);
        } else {
            break;
        }
    }

    let mut new_waypoints = Vec::with_capacity(keep_indices.len());
    let mut remapped_starts = Vec::new();
    for (new_idx, &old_idx) in keep_indices.iter().enumerate() {
        new_waypoints.push(waypoints[old_idx]);
        if mandatory_set.contains(&old_idx) {
            remapped_starts.push(new_idx);
        }
    }
    (new_waypoints, remapped_starts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_common::{Guid, Quaternion, Vector3};

    #[test]
    fn open_entry_eq_matches_ord_for_distinct_g_cost() {
        let a = OpenEntry {
            f_cost: 10.0,
            g_cost: 4.0,
            key: (1i32, 2i32),
        };
        let b = OpenEntry {
            f_cost: 10.0,
            g_cost: 6.0,
            key: (1i32, 2i32),
        };
        assert_ne!(a, b);
        assert_ne!(a.cmp(&b), Ordering::Equal);
    }

    #[test]
    fn downsample_waypoints_overflow_trims_shortest_interior_span() {
        let mut waypoints = Vec::with_capacity(MAX_PATH_WAYPOINTS + 2);
        for i in 0..(MAX_PATH_WAYPOINTS + 2) {
            let x = if i < 6 {
                i as f32 * 0.1
            } else {
                i as f32 * 5.0
            };
            waypoints.push(WorldPosition {
                landblock_id: Guid(0x5050_0100),
                coords: Vector3::new(x, 0.0, 0.0),
                rotation: Quaternion::identity(),
            });
        }
        let mandatory = vec![10];
        let (downsampled, remapped) = downsample_waypoints(&waypoints, &mandatory);
        assert_eq!(downsampled.len(), MAX_PATH_WAYPOINTS);
        assert_eq!(downsampled.first(), waypoints.first());
        assert_eq!(downsampled.last(), waypoints.last());
        assert_eq!(remapped.len(), 1);
        assert_eq!(downsampled[remapped[0]], waypoints[10]);
        assert_eq!(downsampled[remapped[0] + 1], waypoints[11]);
    }
}
