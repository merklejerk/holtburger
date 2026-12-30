//! Shared live dynamic obstacle representations (closed doors and solid non-door entities) and
//! segment intersection helpers used by [`super::navmesh`] and [`super::obstruction`].

use holtburger_common::position::{METERS_PER_LANDBLOCK, WorldPosition};
use holtburger_common::{Guid, Vector3};

use super::{anchor_to_landblock, landblock_key};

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

/// Live world-placed solid non-door obstacle (signpost, lifestone, chest, statue, NPC/vendor)
/// supplied from `WorldState`. Always blocks pathfinding without triggering `blocked_by_door`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathSolidObstacle {
    /// Entity world position.
    pub position: WorldPosition,
    /// Horizontal blocking cylinder radius (meters), used when `bounds` is absent.
    pub radius: f32,
    /// Vertical blocking cylinder height (meters) above `position.coords.z`, used when `bounds`
    /// is absent.
    pub height: f32,
    /// Optional posed landblock-local `(anchor, min, max)` AABB from
    /// [`crate::EntityCollisionSnapshot::target_bounds`], capturing oblong props accurately.
    /// Falls back to the `(radius, height)` cylinder centered at `position` when `None`.
    pub bounds: Option<(Guid, Vector3, Vector3)>,
}

/// Pre-reanchored 3D obstacle volume (posed AABB with cylinder fallback) in a solver's local
/// `anchor` coordinate frame.
#[derive(Debug, Clone, Copy)]
pub(super) struct AnchoredObstacleVolume {
    pub(super) pos: Vector3,
    pub(super) radius: f32,
    pub(super) height: f32,
    pub(super) bounds: Option<(Vector3, Vector3)>,
}

impl AnchoredObstacleVolume {
    /// Projects a world-space obstacle volume into `anchor`-local coordinates.
    pub(super) fn from_raw(
        position: WorldPosition,
        radius: f32,
        height: f32,
        bounds: Option<(Guid, Vector3, Vector3)>,
        anchor: Guid,
        same_landblock_only: bool,
    ) -> Option<Self> {
        if position.landblock_id.is_null() {
            return None;
        }
        let owner = landblock_key(position.landblock_id);
        if same_landblock_only && owner != anchor {
            return None;
        }
        let pos = anchor_to_landblock(position.coords, owner, anchor);
        let bounds = bounds.and_then(|(bounds_anchor, bmin, bmax)| {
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
            pos,
            radius,
            height,
            bounds,
        })
    }

    /// Projects a world-space obstacle volume into global XY / world Z coordinates.
    pub(super) fn from_global(
        position: WorldPosition,
        radius: f32,
        height: f32,
        bounds: Option<(Guid, Vector3, Vector3)>,
    ) -> Self {
        let bounds = bounds.map(|(anchor, bmin, bmax)| {
            let bx = ((anchor.0 >> 24) & 0xff) as f32 * METERS_PER_LANDBLOCK;
            let by = ((anchor.0 >> 16) & 0xff) as f32 * METERS_PER_LANDBLOCK;
            (
                Vector3::new(bmin.x + bx, bmin.y + by, bmin.z),
                Vector3::new(bmax.x + bx, bmax.y + by, bmax.z),
            )
        });
        Self {
            pos: position.global_coords(),
            radius,
            height,
            bounds,
        }
    }

    /// World Z span `(min_z, max_z)` of this obstacle's posed AABB or cylinder fallback.
    pub(super) fn z_range(&self) -> (f32, f32) {
        self.bounds
            .map(|(lo, hi)| (lo.z, hi.z))
            .unwrap_or((self.pos.z, self.pos.z + self.height))
    }

    /// Padded XY bounding box `(min_x, max_x, min_y, max_y)` in `anchor` space.
    pub(super) fn padded_xy_bounds(&self, pad: f32) -> (f32, f32, f32, f32) {
        if let Some((lo, hi)) = self.bounds {
            (lo.x - pad, hi.x + pad, lo.y - pad, hi.y + pad)
        } else {
            let r = self.radius + pad;
            (
                self.pos.x - r,
                self.pos.x + r,
                self.pos.y - r,
                self.pos.y + r,
            )
        }
    }

    /// Parametric `[t_enter, t_exit]` overlap of 2D segment `origin + t * dir` (`t in [0, 1]`)
    /// with this volume's padded XY footprint (AABB or circle).
    pub(super) fn segment_overlap_2d(
        &self,
        origin: Vector3,
        dir: Vector3,
        pad: f32,
    ) -> Option<(f32, f32)> {
        if let Some((bmin, bmax)) = self.bounds {
            segment_aabb_overlap_2d(
                (origin.x, origin.y),
                (dir.x, dir.y),
                (bmin.x - pad, bmin.y - pad),
                (bmax.x + pad, bmax.y + pad),
                false,
            )
        } else {
            segment_circle_overlap_2d(origin, dir, self.pos, self.radius + pad)
        }
    }

    /// Horizontal distance from `(x, y)` (in `anchor` space) to the closest point on this
    /// volume's posed AABB when available, or to its origin position otherwise.
    pub(super) fn horizontal_distance_2d(&self, x: f32, y: f32) -> f32 {
        if let Some((bmin, bmax)) = self.bounds {
            let cx = x.clamp(bmin.x, bmax.x);
            let cy = y.clamp(bmin.y, bmax.y);
            (x - cx).hypot(y - cy)
        } else {
            (x - self.pos.x).hypot(y - self.pos.y)
        }
    }

    /// Returns `true` when segment `a -> b` (with body headroom) enters or crosses this obstacle's
    /// padded volume.
    pub(super) fn blocks_segment(
        &self,
        a: Vector3,
        b: Vector3,
        aabb_pad: f32,
        cyl_pad: f32,
        headroom: f32,
        z_margin: f32,
    ) -> bool {
        let seg_min_z = a.z.min(b.z);
        let seg_max_z = a.z.max(b.z) + headroom;
        if let Some((bmin, bmax)) = self.bounds {
            if seg_max_z < bmin.z - z_margin || seg_min_z > bmax.z + z_margin {
                return false;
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
                    if dot_toward <= 0.0 && dist_b_sq > dist_a_sq + 1e-4 {
                        return false;
                    }
                }
            }
            return segment_intersects_aabb_2d(
                (a.x, a.y),
                (b.x, b.y),
                (ex_min_x, ex_min_y),
                (ex_max_x, ex_max_y),
            );
        }

        let obs_min_z = self.pos.z - z_margin;
        let obs_max_z = self.pos.z + self.height + z_margin;
        if seg_max_z < obs_min_z || seg_min_z > obs_max_z {
            return false;
        }
        segment_enters_circle_2d(
            a.x,
            a.y,
            b.x,
            b.y,
            self.pos.x,
            self.pos.y,
            self.radius + cyl_pad,
        )
    }
}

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

fn segment_point_distance_2d_sq(ax: f32, ay: f32, bx: f32, by: f32, px: f32, py: f32) -> f32 {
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

fn segment_circle_overlap_2d(
    origin: Vector3,
    dir: Vector3,
    center: Vector3,
    r: f32,
) -> Option<(f32, f32)> {
    let a = dir.x * dir.x + dir.y * dir.y;
    if a < 1e-8 {
        return None;
    }
    let fx = origin.x - center.x;
    let fy = origin.y - center.y;
    let b = 2.0 * (fx * dir.x + fy * dir.y);
    let c = fx * fx + fy * fy - r * r;
    let disc = b * b - 4.0 * a * c;
    if disc <= 0.0 {
        return None;
    }
    let sqrt_d = disc.sqrt();
    let t0 = ((-b - sqrt_d) / (2.0 * a)).clamp(0.0, 1.0);
    let t1 = ((-b + sqrt_d) / (2.0 * a)).clamp(0.0, 1.0);
    (t1 > t0).then_some((t0, t1))
}

fn segment_aabb_overlap_2d(
    origin: (f32, f32),
    dir: (f32, f32),
    min: (f32, f32),
    max: (f32, f32),
    allow_point_touch: bool,
) -> Option<(f32, f32)> {
    let mut t_min = 0.0_f32;
    let mut t_max = 1.0_f32;
    for (p0, d, bmin, bmax) in [
        (origin.0, dir.0, min.0, max.0),
        (origin.1, dir.1, min.1, max.1),
    ] {
        if d.abs() < 1e-8 {
            if p0 < bmin || p0 > bmax {
                return None;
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
            let empty = if allow_point_touch {
                t_min > t_max
            } else {
                t_min >= t_max
            };
            if empty {
                return None;
            }
        }
    }
    Some((t_min, t_max))
}

fn segment_intersects_aabb_2d(
    a: (f32, f32),
    b: (f32, f32),
    min: (f32, f32),
    max: (f32, f32),
) -> bool {
    segment_aabb_overlap_2d(a, (b.0 - a.0, b.1 - a.1), min, max, true).is_some()
}
