//! Shared closed dynamic door obstacle representation and segment-intersection helpers used by
//! both [`super::indoor_path`] and [`super::outdoor_path`].

use holtburger_common::position::WorldPosition;
use holtburger_common::{Guid, Vector3};

use super::{anchor_to_landblock, landblock_key};

/// Small tie-breaker cost (meters) per door crossing during Pass 2 (used only after door-strict
/// Pass 1 confirms no open detour exists and at least one closed door was encountered).
pub(super) const PASS2_DOOR_TIEBREAK_M: f32 = 2.0;
/// Distance (meters) before a blocking closed door where prefix waypoints stop for interaction.
pub(super) const DOOR_APPROACH_STOP_DISTANCE_M: f32 = 1.5;

/// Closed dynamic door obstacle supplied from live `WorldState` (PVS-visible/retained doors).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathDoorObstacle {
    /// Door entity GUID reported back via `blocked_by_door`.
    pub guid: Guid,
    /// Door world position.
    pub position: WorldPosition,
    /// Horizontal blocking cylinder radius (meters), used when `bounds` is absent.
    pub radius: f32,
    /// Vertical blocking cylinder height (meters) above `position.coords.z`, used when `bounds`
    /// is absent.
    pub height: f32,
    /// Optional posed landblock-local `(anchor, min, max)` AABB from
    /// [`crate::EntityCollisionSnapshot::target_bounds`], capturing wide archway door leaves and
    /// thin door panels accurately. Falls back to the `(radius, height)` cylinder centered at
    /// `position` when `None`.
    pub bounds: Option<(Guid, Vector3, Vector3)>,
}

/// Pre-reanchored door obstacle in a solver's local `anchor` coordinate frame.
#[derive(Debug, Clone, Copy)]
pub(super) struct AnchoredDoorObstacle {
    pub(super) guid: Guid,
    pub(super) pos: Vector3,
    pub(super) radius: f32,
    pub(super) height: f32,
    pub(super) bounds: Option<(Vector3, Vector3)>,
}

impl AnchoredDoorObstacle {
    /// Projects `door` into `anchor`-local coordinates.
    ///
    /// When `same_landblock_only` is `true` (indoor dungeon queries), doors outside `anchor`'s
    /// landblock are ignored. Outdoor queries reanchor neighboring resident landblock doors into
    /// `anchor` space.
    pub(super) fn from_door(
        door: &PathDoorObstacle,
        anchor: Guid,
        same_landblock_only: bool,
    ) -> Option<Self> {
        if door.position.landblock_id.is_null() {
            return None;
        }
        let door_owner = landblock_key(door.position.landblock_id);
        if same_landblock_only && door_owner != anchor {
            return None;
        }
        let pos = anchor_to_landblock(door.position.coords, door_owner, anchor);
        let bounds = door.bounds.and_then(|(bounds_anchor, bmin, bmax)| {
            let bounds_owner = landblock_key(bounds_anchor);
            if same_landblock_only && bounds_owner != anchor {
                return None;
            }
            Some((
                anchor_to_landblock(bmin, bounds_owner, anchor),
                anchor_to_landblock(bmax, bounds_owner, anchor),
            ))
        });
        Some(Self {
            guid: door.guid,
            pos,
            radius: door.radius,
            height: door.height,
            bounds,
        })
    }

    /// Horizontal distance from `(x, y)` (in `anchor` space) to the closest point on the door's
    /// posed AABB when available, or to its origin position otherwise.
    pub(super) fn horizontal_distance_2d(&self, x: f32, y: f32) -> f32 {
        if let Some((bmin, bmax)) = self.bounds {
            let cx = x.clamp(bmin.x, bmax.x);
            let cy = y.clamp(bmin.y, bmax.y);
            (x - cx).hypot(y - cy)
        } else {
            (x - self.pos.x).hypot(y - self.pos.y)
        }
    }
}

/// Result of checking a solved path for closed-door crossings and computing a safe stop prefix.
pub(super) enum DoorApproachPrefix {
    /// No step crossed a closed door.
    Clear,
    /// The path crosses `door` and the caller is already within interaction distance of it.
    BlockedAlreadyClose(Guid),
    /// The path crosses `door`; `steps[..=prefix_end]` is the walkable approach prefix stopping
    /// roughly [`DOOR_APPROACH_STOP_DISTANCE_M`] in front of the door.
    BlockedPrefix { door: Guid, prefix_end: usize },
}

/// Scans `steps` for the first closed-door crossing and computes the approach prefix stopping
/// roughly [`DOOR_APPROACH_STOP_DISTANCE_M`] in front of that door.
pub(super) fn door_approach_prefix<S>(
    steps: &[S],
    doors: &[AnchoredDoorObstacle],
    from_xy: (f32, f32),
    crossed_door: impl Fn(&S) -> Option<Guid>,
    step_xy: impl Fn(&S) -> (f32, f32),
) -> DoorApproachPrefix {
    let Some((hit_idx, door_guid)) = steps
        .iter()
        .enumerate()
        .find_map(|(i, s)| crossed_door(s).map(|g| (i, g)))
    else {
        return DoorApproachPrefix::Clear;
    };

    let door = doors.iter().find(|d| d.guid == door_guid);
    let mut prefix_end = hit_idx.saturating_sub(1);
    if let Some(door) = door {
        while prefix_end > 0 {
            let (x, y) = step_xy(&steps[prefix_end]);
            if door.horizontal_distance_2d(x, y) >= DOOR_APPROACH_STOP_DISTANCE_M {
                break;
            }
            prefix_end -= 1;
        }
    }
    let already_close = door.is_some_and(|door| {
        door.horizontal_distance_2d(from_xy.0, from_xy.1) <= DOOR_APPROACH_STOP_DISTANCE_M
    });
    if already_close && prefix_end == 0 {
        DoorApproachPrefix::BlockedAlreadyClose(door_guid)
    } else {
        DoorApproachPrefix::BlockedPrefix {
            door: door_guid,
            prefix_end,
        }
    }
}

/// Returns `true` when segment `a -> b` enters or crosses the 2D circle `(cx, cy, radius)`.
///
/// When `a` already starts inside the circle and `a -> b` moves strictly outward away from the
/// center, returns `false` so callers standing flush against a door or inside an avoid zone can
/// always step cleanly away.
pub(super) fn segment_enters_circle_2d(
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    cx: f32,
    cy: f32,
    radius: f32,
) -> bool {
    let r_sq = radius * radius;
    let dx_a = ax - cx;
    let dy_a = ay - cy;
    let dist_a_sq = dx_a * dx_a + dy_a * dy_a;
    if dist_a_sq <= r_sq {
        let dx_b = bx - cx;
        let dy_b = by - cy;
        let dist_b_sq = dx_b * dx_b + dy_b * dy_b;
        let dot_toward = (cx - ax) * (bx - ax) + (cy - ay) * (by - ay);
        if dot_toward <= 0.0 && dist_b_sq > dist_a_sq + 1e-4 {
            return false;
        }
    }
    segment_point_distance_2d_sq(ax, ay, bx, by, cx, cy) <= r_sq
}

/// Returns the first closed door intersected by segment `a -> b` (in `anchor` space), if any.
///
/// Uses each door's posed AABB (`bounds`) when available so wide archway doors and double-leaf
/// gates cannot be bypassed off-center, falling back to the `(radius, height)` cylinder otherwise.
///
/// If `a` is already inside a door's padded margin (e.g. standing right next to a closed door)
/// and `a -> b` moves strictly away from that door, it is not blocked so the character can always
/// walk away down an open corridor or yard.
pub(super) fn blocking_door_on_segment(
    doors: &[AnchoredDoorObstacle],
    a: Vector3,
    b: Vector3,
    clearance_radius: f32,
    headroom: f32,
) -> Option<Guid> {
    let seg_min_z = a.z.min(b.z);
    let seg_max_z = a.z.max(b.z) + headroom;
    let cyl_pad = clearance_radius * 0.5;
    // Pad posed door AABBs by slightly more than retail's 0.30m player capsule radius while
    // staying strictly under `clearance_radius` (0.45m+ default) so valid nodes hugging a side
    // wall never clip a flush closed door in that wall.
    let aabb_pad = (clearance_radius * 0.75).max(0.25);

    for door in doors {
        if let Some((bmin, bmax)) = door.bounds {
            if seg_max_z < bmin.z - 0.5 || seg_min_z > bmax.z + 0.5 {
                continue;
            }
            let ex_min_x = bmin.x - aabb_pad;
            let ex_max_x = bmax.x + aabb_pad;
            let ex_min_y = bmin.y - aabb_pad;
            let ex_max_y = bmax.y + aabb_pad;
            if a.x >= ex_min_x && a.x <= ex_max_x && a.y >= ex_min_y && a.y <= ex_max_y {
                let cx_a = a.x.clamp(bmin.x, bmax.x);
                let cy_a = a.y.clamp(bmin.y, bmax.y);
                let dist_a_sq = (a.x - cx_a).powi(2) + (a.y - cy_a).powi(2);
                if dist_a_sq > 1e-6 {
                    let cx_b = b.x.clamp(bmin.x, bmax.x);
                    let cy_b = b.y.clamp(bmin.y, bmax.y);
                    let dist_b_sq = (b.x - cx_b).powi(2) + (b.y - cy_b).powi(2);
                    let dot_toward = (cx_a - a.x) * (b.x - a.x) + (cy_a - a.y) * (b.y - a.y);
                    // Because `[bmin, bmax]` is convex and `a` lies strictly outside it,
                    // `dot_toward <= 0` guarantees `a -> b` stays in the exterior half-space and
                    // can never pass through the door leaf.
                    if dot_toward <= 0.0 && dist_b_sq > dist_a_sq + 1e-4 {
                        continue;
                    }
                }
            }
            if segment_intersects_aabb_2d(
                (a.x, a.y),
                (b.x, b.y),
                (ex_min_x, ex_min_y),
                (ex_max_x, ex_max_y),
            ) {
                return Some(door.guid);
            }
            continue;
        }

        let door_min_z = door.pos.z - 0.5;
        let door_max_z = door.pos.z + door.height + 0.5;
        if seg_max_z < door_min_z || seg_min_z > door_max_z {
            continue;
        }
        if segment_enters_circle_2d(
            a.x,
            a.y,
            b.x,
            b.y,
            door.pos.x,
            door.pos.y,
            door.radius + cyl_pad,
        ) {
            return Some(door.guid);
        }
    }
    None
}

pub(super) fn segment_point_distance_2d_sq(
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    px: f32,
    py: f32,
) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let len_sq = abx * abx + aby * aby;
    if len_sq <= 1e-10 {
        let dx = px - ax;
        let dy = py - ay;
        return dx * dx + dy * dy;
    }
    let t = (((px - ax) * abx + (py - ay) * aby) / len_sq).clamp(0.0, 1.0);
    let cx = ax + abx * t;
    let cy = ay + aby * t;
    let dx = px - cx;
    let dy = py - cy;
    dx * dx + dy * dy
}

fn segment_intersects_aabb_2d(
    a: (f32, f32),
    b: (f32, f32),
    min: (f32, f32),
    max: (f32, f32),
) -> bool {
    let mut t_min = 0.0_f32;
    let mut t_max = 1.0_f32;
    for (p0, d, bmin, bmax) in [
        (a.0, b.0 - a.0, min.0, max.0),
        (a.1, b.1 - a.1, min.1, max.1),
    ] {
        if d.abs() < 1e-8 {
            if p0 < bmin || p0 > bmax {
                return false;
            }
        } else {
            let inv = 1.0 / d;
            let mut t0 = (bmin - p0) * inv;
            let mut t1 = (bmax - p0) * inv;
            if t0 > t1 {
                std::mem::swap(&mut t0, &mut t1);
            }
            t_min = t_min.max(t0);
            t_max = t_max.min(t1);
            if t_min > t_max {
                return false;
            }
        }
    }
    true
}
