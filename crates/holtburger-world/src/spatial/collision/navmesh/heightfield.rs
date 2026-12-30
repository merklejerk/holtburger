//! Multi-span compact heightfield rasterizer and slope-aware walkable quad mesher.

use std::collections::HashMap;

use holtburger_common::Vector3;
use holtburger_content::{CollisionShape, PlacedCollider};

use crate::{RETAIL_GROUNDED_STEP_DOWN_M, RETAIL_GROUNDED_STEP_UP_M, RETAIL_WALKABLE_NORMAL_Z};

use super::super::widest_horizontal_span;

/// Horizontal tile extent (meters) for lazy outdoor navigation tiles (`4x4` tiles per `192m` block).
pub(super) const OUTDOOR_TILE_SIZE_M: f32 = 48.0;
/// Number of outdoor navmesh tiles along each landblock axis (`48m * 4 = 192m`).
pub(super) const OUTDOOR_TILES_PER_AXIS: usize = 4;
/// Horizontal voxel size (meters) for outdoor `48m x 48m` tiles (`80 x 80` columns).
pub(super) const OUTDOOR_VOXEL_CS: f32 = 0.60;
/// Finer horizontal voxel size (meters) for outdoor `48m x 48m` tiles overlapping at least one
/// `BuildingShell` (`160 x 160` columns), preserving narrow 1.6-2.0m exterior spiral staircases,
/// tower ramps, and balcony doorways without paying the cost on open wilderness terrain.
pub(super) const OUTDOOR_BUILDING_VOXEL_CS: f32 = 0.30;
/// Voxel size ceiling (meters) below which 1-voxel erosion (`~0.15-0.30m`) is narrower than
/// retail's `~0.44m` player collision sphere and engages the topology-safe second erosion ring
/// plus 2-voxel directed step-down bridging.
const FINE_EROSION_MAX_CS_M: f32 = 0.35;
/// Horizontal voxel size (meters) for indoor `EnvCell` tiles (`0.40m` 1-voxel interior wall/prop
/// erosion closely matches retail's `~0.44m` player collision sphere radius while keeping `1.60m`
/// staircases and doorways cleanly open).
pub(super) const INDOOR_VOXEL_CS: f32 = 0.40;
/// Vertical voxel quantum (meters) for solid/open span quantization.
const VOXEL_CH: f32 = 0.10;
/// Minimum vertical clearance (meters) required above a walkable surface.
/// Set slightly below retail's standing sphere top (`1.755m`) to admit authored low doorways such as
/// Gharu'ndim tents (`1.60-1.75m`) and stone fort archways (`1.79m`) without blocking walkable sills.
pub(super) const AGENT_HEADROOM_M: f32 = 1.60;
/// Maximum step elevation difference between adjacent sloped voxels merged into the same quad.
const MAX_NEIGHBOR_MERGE_DZ_M: f32 = 0.45;
/// Minimum `normal.z` classifying a span as a flat floor that must not merge with elevated
/// adjacent furniture (stools, benches, tabletops) into a fake ramp.
const FLAT_FLOOR_NORMAL_Z: f32 = 0.98;
/// Minimum `normal.z` required for neighbors merged into a flat floor quad (and threshold
/// separating flat floors from sloped ramps/staircases).
pub(super) const FLAT_FLOOR_NEIGHBOR_NORMAL_Z: f32 = 0.95;
/// Maximum step elevation difference between flat floor voxels merged into the same quad so
/// floors, stools, and tabletops stay distinct regardless of compass orientation.
const MAX_FLAT_MERGE_DZ_M: f32 = 0.15;
/// Maximum planar elevation deviation allowed from the bilinear quad plane when expanding a quad.
const MAX_PLANE_MERGE_ERROR_M: f32 = 0.20;
/// Maximum horizontal side length (meters) for merged outdoor nav quads so query-time dynamic
/// obstacles (doors, props, avoid zones) never shadow an entire 48m tile.
const MAX_OUTDOOR_QUAD_SPAN_M: f32 = 6.0;
/// Maximum horizontal side length (meters) for merged indoor nav quads so dynamic obstacles and
/// doorway approaches retain fine local resolution inside large rooms.
const MAX_INDOOR_QUAD_SPAN_M: f32 = 4.0;
/// Maximum vertical overshoot (in `VOXEL_CH` = 0.10m quanta) where a non-walkable riser, landing
/// lip, or ramp seam edge sharing a voxel column with a walkable floor preserves walkability
/// (analogous to Recast's `flagMergeThr`, safely below `RETAIL_GROUNDED_STEP_UP_M = 0.65m`).
const WALKABLE_MERGE_THR_VOXELS: i32 = 3;

/// Identifies the owning domain of a cached navigation tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum TileOwner {
    /// One `48m x 48m` outdoor tile `(tx, ty)` inside landblock `lb` (low word zeroed).
    Outdoor { lb: u32, tx: u8, ty: u8 },
    /// One indoor `EnvCell` identified by its full 32-bit cell ID (`(lb & 0xFFFF_0000) | sel`).
    Indoor { cell_id: u32 },
}

/// Directed intra-tile adjacency edge between two walkable quads sharing a geometric boundary.
#[derive(Debug, Clone, Copy)]
pub(super) struct LocalNavEdge {
    /// Target quad index within the same [`NavTile`].
    pub(super) target_quad: u16,
    /// Left endpoint of the shared portal segment (landblock-local coordinates).
    pub(super) portal_left: Vector3,
    /// Right endpoint of the shared portal segment (landblock-local coordinates).
    pub(super) portal_right: Vector3,
}

/// One axis-aligned walkable quad in landblock-local coordinates with bilinear corner heights.
#[derive(Debug, Clone)]
pub(super) struct NavQuad {
    pub(super) min_x: f32,
    pub(super) max_x: f32,
    pub(super) min_y: f32,
    pub(super) max_y: f32,
    /// Corner heights `(min_x, min_y)`, `(max_x, min_y)`, `(min_x, max_y)`, `(max_x, max_y)`.
    pub(super) z00: f32,
    pub(super) z10: f32,
    pub(super) z01: f32,
    pub(super) z11: f32,
    /// True when the quad lies on wadeable outdoor water (carries a small traversal penalty).
    pub(super) is_water: bool,
    /// Minimum upward normal Z among source spans (used to filter stricter caller slope limits).
    pub(super) min_normal_z: f32,
    /// Intra-tile walkable neighbors sharing a boundary edge.
    pub(super) neighbors: Vec<LocalNavEdge>,
}

impl NavQuad {
    /// Geometric center of this quad in landblock-local coordinates.
    pub(super) fn center(&self) -> Vector3 {
        let cx = 0.5 * (self.min_x + self.max_x);
        let cy = 0.5 * (self.min_y + self.max_y);
        Vector3::new(cx, cy, self.sample_z(cx, cy))
    }

    /// Bilinearly interpolates floor elevation at `(x, y)` clamped to the quad footprint.
    pub(super) fn sample_z(&self, x: f32, y: f32) -> f32 {
        let dx = (self.max_x - self.min_x).max(1e-4);
        let dy = (self.max_y - self.min_y).max(1e-4);
        let tx = ((x - self.min_x) / dx).clamp(0.0, 1.0);
        let ty = ((y - self.min_y) / dy).clamp(0.0, 1.0);
        let z0 = self.z00 + (self.z10 - self.z00) * tx;
        let z1 = self.z01 + (self.z11 - self.z01) * tx;
        z0 + (z1 - z0) * ty
    }

    /// Minimum horizontal distance from `(x, y)` to this quad's XY rectangle.
    pub(super) fn dist_xy(&self, x: f32, y: f32) -> f32 {
        let cx = x.clamp(self.min_x, self.max_x);
        let cy = y.clamp(self.min_y, self.max_y);
        (x - cx).hypot(y - cy)
    }

    /// Clamps `(x, y)` inside this quad's footprint and returns the 3D surface point.
    pub(super) fn closest_point(&self, x: f32, y: f32) -> Vector3 {
        let cx = x.clamp(self.min_x, self.max_x);
        let cy = y.clamp(self.min_y, self.max_y);
        Vector3::new(cx, cy, self.sample_z(cx, cy))
    }
}

/// Cached immutable walkable quad mesh for one outdoor `48m x 48m` tile or one indoor `EnvCell`.
#[derive(Debug, Clone)]
pub(super) struct NavTile {
    /// Walkable quads in landblock-local coordinates.
    pub(super) quads: Vec<NavQuad>,
}

#[derive(Debug, Clone, Copy)]
enum SolidSpanKind {
    Walkable {
        is_water: bool,
        normal_z: f32,
    },
    SolidWall,
    /// Non-walkable barrier sealing an outdoor building doorway plane against hollow
    /// `BuildingShell` terrain leaks without eroding exterior doorsteps or deleting balconies.
    PortalSeal,
}

#[derive(Debug, Clone, Copy)]
struct SolidSpan {
    z_min: i32,
    z_max: i32,
    kind: SolidSpanKind,
}

#[derive(Debug, Clone, Copy)]
struct OpenSpan {
    floor_z: f32,
    ceil_z: f32,
    is_water: bool,
    normal_z: f32,
    eroded: bool,
    quad_id: i32,
}

/// Temporary 2D grid of vertical solid-span lists rasterized from static collision geometry.
pub(super) struct MultiSpanHeightfield {
    origin_x: f32,
    origin_y: f32,
    cs: f32,
    width: usize,
    height: usize,
    solid: Vec<Vec<SolidSpan>>,
}

impl MultiSpanHeightfield {
    pub(super) fn new(origin_x: f32, origin_y: f32, width: usize, height: usize, cs: f32) -> Self {
        Self {
            origin_x,
            origin_y,
            cs,
            width,
            height,
            solid: vec![Vec::new(); width * height],
        }
    }

    #[inline]
    fn quantize_floor(z: f32) -> i32 {
        (z / VOXEL_CH).floor() as i32
    }

    #[inline]
    fn quantize_ceil(z: f32) -> i32 {
        (z / VOXEL_CH).ceil() as i32
    }

    fn add_span(&mut self, ix: usize, iy: usize, incoming: SolidSpan) {
        let z_max = incoming.z_max.max(incoming.z_min + 1);
        if matches!(incoming.kind, SolidSpanKind::PortalSeal) {
            self.add_portal_seal_span(ix, iy, incoming.z_min, z_max);
            return;
        }
        let col = &mut self.solid[iy * self.width + ix];
        let mut new_min = incoming.z_min;
        let mut new_max = z_max;
        let mut new_kind = incoming.kind;
        let mut i = 0;
        while i < col.len() {
            let s = col[i];
            if s.z_max < new_min {
                i += 1;
                continue;
            }
            if s.z_min > new_max {
                break;
            }
            if matches!(s.kind, SolidSpanKind::PortalSeal) {
                i += 1;
                continue;
            }
            new_kind = match (s.kind, new_kind) {
                (
                    SolidSpanKind::Walkable {
                        is_water: sw,
                        normal_z: snz,
                    },
                    SolidSpanKind::Walkable {
                        is_water: nw,
                        normal_z: nnz,
                    },
                ) => {
                    if s.z_max > new_max {
                        SolidSpanKind::Walkable {
                            is_water: sw,
                            normal_z: snz,
                        }
                    } else if new_max > s.z_max {
                        SolidSpanKind::Walkable {
                            is_water: nw,
                            normal_z: nnz,
                        }
                    } else {
                        SolidSpanKind::Walkable {
                            is_water: nw && sw,
                            normal_z: nnz.max(snz),
                        }
                    }
                }
                (SolidSpanKind::SolidWall, SolidSpanKind::Walkable { is_water, normal_z }) => {
                    if s.z_max > new_max && (s.z_max - new_max) > WALKABLE_MERGE_THR_VOXELS {
                        SolidSpanKind::SolidWall
                    } else {
                        SolidSpanKind::Walkable { is_water, normal_z }
                    }
                }
                (SolidSpanKind::Walkable { is_water, normal_z }, SolidSpanKind::SolidWall) => {
                    if new_max > s.z_max && (new_max - s.z_max) > WALKABLE_MERGE_THR_VOXELS {
                        SolidSpanKind::SolidWall
                    } else {
                        SolidSpanKind::Walkable { is_water, normal_z }
                    }
                }
                (SolidSpanKind::SolidWall, SolidSpanKind::SolidWall) => SolidSpanKind::SolidWall,
                _ => unreachable!("PortalSeal handled before merge"),
            };
            new_min = new_min.min(s.z_min);
            new_max = new_max.max(s.z_max);
            col.remove(i);
        }
        col.insert(
            i,
            SolidSpan {
                z_min: new_min,
                z_max: new_max,
                kind: new_kind,
            },
        );
    }

    /// Inserts a `PortalSeal` over `[p_lo, p_hi]` without overwriting real `SolidWall` spans
    /// (preserving doorframe jambs, window sills, and overhead lintels) and without deleting
    /// higher `Walkable` surfaces (e.g. a 2nd-floor balcony directly atop a 1st-floor doorway).
    fn add_portal_seal_span(&mut self, ix: usize, iy: usize, p_lo: i32, p_hi: i32) {
        let col = &mut self.solid[iy * self.width + ix];
        // Demote any walkable floor whose top sits at or inside the doorway opening `[p_lo, p_hi]`
        // (e.g. flat outdoor terrain at the doorway threshold) while preserving balconies above it.
        for s in col.iter_mut() {
            if matches!(s.kind, SolidSpanKind::Walkable { .. })
                && s.z_max >= p_lo
                && s.z_max <= p_hi
            {
                s.kind = SolidSpanKind::PortalSeal;
            }
        }
        // Carve `[p_lo, p_hi]` around all non-portal-seal spans so real walls and overhead
        // balconies stay intact, inserting `PortalSeal` only into uncovered sub-intervals.
        let mut uncovered: Vec<(i32, i32)> = Vec::new();
        let mut cursor = p_lo;
        for s in col.iter() {
            if matches!(s.kind, SolidSpanKind::PortalSeal) {
                continue;
            }
            if s.z_max <= cursor {
                continue;
            }
            if s.z_min >= p_hi {
                break;
            }
            if s.z_min > cursor {
                uncovered.push((cursor, s.z_min.min(p_hi)));
            }
            cursor = cursor.max(s.z_max);
            if cursor >= p_hi {
                break;
            }
        }
        if cursor < p_hi {
            uncovered.push((cursor, p_hi));
        }
        for (a, b) in uncovered {
            let pos = col.partition_point(|s| s.z_min < a);
            col.insert(
                pos,
                SolidSpan {
                    z_min: a,
                    z_max: b,
                    kind: SolidSpanKind::PortalSeal,
                },
            );
        }
        // Coalesce adjacent/overlapping `PortalSeal` spans only.
        let mut write = 0;
        for read in 0..col.len() {
            let cur = col[read];
            if write > 0
                && matches!(col[write - 1].kind, SolidSpanKind::PortalSeal)
                && matches!(cur.kind, SolidSpanKind::PortalSeal)
                && col[write - 1].z_max >= cur.z_min
            {
                col[write - 1].z_max = col[write - 1].z_max.max(cur.z_max);
            } else {
                col[write] = cur;
                write += 1;
            }
        }
        col.truncate(write);
    }

    /// Rasterizes one 3D triangle into the heightfield columns it overlaps.
    pub(super) fn rasterize_triangle(
        &mut self,
        a: Vector3,
        b: Vector3,
        c: Vector3,
        walkable: bool,
        is_water: bool,
        normal_z: f32,
    ) {
        let min_x = a.x.min(b.x).min(c.x);
        let max_x = a.x.max(b.x).max(c.x);
        let min_y = a.y.min(b.y).min(c.y);
        let max_y = a.y.max(b.y).max(c.y);

        let ix0 = (((min_x - self.origin_x) / self.cs).floor() as isize).max(0) as usize;
        let ix1 =
            (((max_x - self.origin_x) / self.cs).floor() as isize).min(self.width as isize - 1);
        let iy0 = (((min_y - self.origin_y) / self.cs).floor() as isize).max(0) as usize;
        let iy1 =
            (((max_y - self.origin_y) / self.cs).floor() as isize).min(self.height as isize - 1);
        if ix1 < ix0 as isize || iy1 < iy0 as isize {
            return;
        }
        let ix1 = ix1 as usize;
        let iy1 = iy1 as usize;

        let e0x = b.x - a.x;
        let e0y = b.y - a.y;
        let e1x = c.x - a.x;
        let e1y = c.y - a.y;
        let e2x = c.x - b.x;
        let e2y = c.y - b.y;
        let denom = e0x * e1y - e0y * e1x;
        let max_edge_xy = e0x.hypot(e0y).max(e1x.hypot(e1y)).max(e2x.hypot(e2y));

        // Dispatch vertical walls and sub-voxel-thin non-walkable slivers to the 1D horizontal
        // segment rasterizer. The scale-invariant XY altitude threshold (`|denom| / max_edge_xy`)
        // is tied to the 5-point wall probe spacing (`0.65 * cs` for steep walls where corners are
        // probed at `+-0.45 * cs`, `0.10 * cs` otherwise) so single-ULP vertical walls and thin
        // battered walls never slip between sample points while wide steep cliffs stay 2D.
        let sliver_k = if normal_z.abs() < 0.7 { 0.65 } else { 0.10 };
        let is_vertical_or_sliver = denom.abs() < 1e-5
            || (!walkable
                && max_edge_xy > 1e-4
                && denom.abs() < max_edge_xy * (sliver_k * self.cs));

        if is_vertical_or_sliver {
            // Vertical or near-vertical wall polygon: project onto its 1D horizontal segment and
            // evaluate the exact local `[z_lo, z_hi]` at each sample so sloped stair/ramp side
            // skirts never smear their upper vertex Z over the lower end of the ramp.
            self.rasterize_vertical_polygon(&[a, b, c], SolidSpanKind::SolidWall, false);
            return;
        }

        let inv_denom = 1.0 / denom;
        let tri_z_min = a.z.min(b.z).min(c.z);
        let tri_z_max = a.z.max(b.z).max(c.z);
        let dz0 = b.z - a.z;
        let dz1 = c.z - a.z;
        let dz_dx = dz0 * (e1y * inv_denom) + dz1 * (-e0y * inv_denom);
        let dz_dy = dz0 * (-e1x * inv_denom) + dz1 * (e0x * inv_denom);
        // Conservative vertical half-extent of this triangle across one voxel cell `[cx +- cs/2]`.
        // Walkable floors use exact center elevation (`0.05m`) for pinpoint floor heights, while
        // non-walkable steep walls (e.g. 75-88 deg ziggurat or tunnel-hood sides) span their full
        // vertical range across the voxel so they never float above terrain as a thin ceiling wafer.
        let half_dz = if walkable {
            0.05
        } else {
            (0.5 * self.cs * (dz_dx.abs() + dz_dy.abs())).max(0.05)
        };
        // Use a tiny barycentric tolerance (`1e-3`) so large horizontal room ceilings never bloat
        // outward in world space and seal open stairwell cutouts. Steep thin walls (`|nz| < 0.7`)
        // use the world-space 4-corner probe below (`+-0.45 * cs`) for constant-meter wall coverage.
        let eps = -1e-3_f32;
        let corner_off = 0.45 * self.cs;
        let probe_wall_corners = !walkable && normal_z.abs() < 0.7;

        for iy in iy0..=iy1 {
            let cy = self.origin_y + (iy as f32 + 0.5) * self.cs;
            for ix in ix0..=ix1 {
                let cx = self.origin_x + (ix as f32 + 0.5) * self.cs;
                let px = cx - a.x;
                let py = cy - a.y;
                let u = (px * e1y - py * e1x) * inv_denom;
                let v = (e0x * py - e0y * px) * inv_denom;
                if u >= eps && v >= eps && (u + v) <= 1.0 - eps {
                    let z = (a.z + u * dz0 + v * dz1).clamp(tri_z_min, tri_z_max);
                    let z_lo = (z - half_dz).max(tri_z_min - 0.05);
                    let z_hi = (z + half_dz).min(tri_z_max + 0.05);
                    self.add_span(
                        ix,
                        iy,
                        SolidSpan {
                            z_min: Self::quantize_floor(z_lo),
                            z_max: Self::quantize_ceil(z_hi),
                            kind: if walkable {
                                SolidSpanKind::Walkable { is_water, normal_z }
                            } else {
                                SolidSpanKind::SolidWall
                            },
                        },
                    );
                } else if probe_wall_corners {
                    // Steep thin walls narrower than one voxel can pass through a corner without
                    // covering the voxel center; check the 4 cell corners conservatively.
                    let mut hit_lo = f32::INFINITY;
                    let mut hit_hi = f32::NEG_INFINITY;
                    for (ox, oy) in [
                        (-corner_off, -corner_off),
                        (corner_off, -corner_off),
                        (-corner_off, corner_off),
                        (corner_off, corner_off),
                    ] {
                        let qx = cx + ox - a.x;
                        let qy = cy + oy - a.y;
                        let cu = (qx * e1y - qy * e1x) * inv_denom;
                        let cv = (e0x * qy - e0y * qx) * inv_denom;
                        if cu >= eps && cv >= eps && (cu + cv) <= 1.0 - eps {
                            let cz = (a.z + cu * dz0 + cv * dz1).clamp(tri_z_min, tri_z_max);
                            hit_lo = hit_lo.min((cz - 0.5 * half_dz).max(tri_z_min));
                            hit_hi = hit_hi.max((cz + 0.5 * half_dz).min(tri_z_max));
                        }
                    }
                    if hit_lo.is_finite() && hit_hi.is_finite() {
                        self.add_span(
                            ix,
                            iy,
                            SolidSpan {
                                z_min: Self::quantize_floor(hit_lo),
                                z_max: Self::quantize_ceil(hit_hi),
                                kind: SolidSpanKind::SolidWall,
                            },
                        );
                    }
                }
            }
        }
    }

    /// Rasterizes one placed static collider (BSP solid, upright cylinder, or ball) into the tile.
    pub(super) fn rasterize_collider(
        &mut self,
        collider: &PlacedCollider,
        tile_min: Vector3,
        tile_max: Vector3,
    ) {
        let b = collider.geometry.bounds;
        if b.maximum().x < tile_min.x
            || b.minimum().x > tile_max.x
            || b.maximum().y < tile_min.y
            || b.minimum().y > tile_max.y
            || b.maximum().z < tile_min.z
            || b.minimum().z > tile_max.z
        {
            return;
        }
        match &*collider.geometry.shape {
            CollisionShape::Bsp(solid) => {
                for poly in solid.polygons.values() {
                    if poly.vertices.len() < 3 {
                        continue;
                    }
                    let normal = collider.geometry.normal_to_landblock_space(poly.normal);
                    let walkable = normal.z >= RETAIL_WALKABLE_NORMAL_Z;
                    let v0 = collider.geometry.point_to_landblock_space(poly.vertices[0]);
                    for i in 1..(poly.vertices.len() - 1) {
                        let v1 = collider.geometry.point_to_landblock_space(poly.vertices[i]);
                        let v2 = collider
                            .geometry
                            .point_to_landblock_space(poly.vertices[i + 1]);
                        let tri_z_min = v0.z.min(v1.z).min(v2.z);
                        let tri_z_max = v0.z.max(v1.z).max(v2.z);
                        if tri_z_max < tile_min.z || tri_z_min > tile_max.z {
                            continue;
                        }
                        self.rasterize_triangle(v0, v1, v2, walkable, false, normal.z);
                    }
                }
            }
            CollisionShape::Cylinder(cyl) => {
                let Some(uniform) = collider.geometry.scale.as_uniform() else {
                    return;
                };
                let low = collider.geometry.point_to_landblock_space(cyl.low_point);
                let r = cyl.radius * uniform;
                let h = cyl.height * uniform;
                self.rasterize_disc_volume(low.x, low.y, r, low.z, low.z + h);
            }
            CollisionShape::Ball(ball) => {
                let Some(uniform) = collider.geometry.scale.as_uniform() else {
                    return;
                };
                let center = collider.geometry.point_to_landblock_space(ball.center);
                let r = ball.radius * uniform;
                self.rasterize_disc_volume(center.x, center.y, r, center.z - r, center.z + r);
            }
        }
    }

    fn rasterize_disc_volume(&mut self, cx: f32, cy: f32, r: f32, z_min: f32, z_max: f32) {
        let z_lo = Self::quantize_floor(z_min);
        let z_hi = Self::quantize_ceil(z_max);
        let ix0 = (((cx - r - self.origin_x) / self.cs).floor() as isize).max(0) as usize;
        let ix1 =
            (((cx + r - self.origin_x) / self.cs).floor() as isize).min(self.width as isize - 1);
        let iy0 = (((cy - r - self.origin_y) / self.cs).floor() as isize).max(0) as usize;
        let iy1 =
            (((cy + r - self.origin_y) / self.cs).floor() as isize).min(self.height as isize - 1);
        if ix1 < ix0 as isize || iy1 < iy0 as isize {
            return;
        }
        let r_sq = (r + self.cs * 0.35).powi(2);
        for iy in iy0..=(iy1 as usize) {
            let py = self.origin_y + (iy as f32 + 0.5) * self.cs;
            for ix in ix0..=(ix1 as usize) {
                let px = self.origin_x + (ix as f32 + 0.5) * self.cs;
                if (px - cx).powi(2) + (py - cy).powi(2) <= r_sq {
                    self.add_span(
                        ix,
                        iy,
                        SolidSpan {
                            z_min: z_lo,
                            z_max: z_hi,
                            kind: SolidSpanKind::SolidWall,
                        },
                    );
                }
            }
        }
    }

    /// Seals a vertical `Outdoor` building portal aperture polygon in the outdoor heightfield so
    /// outdoor-to-outdoor nav edges cannot leak through open `BuildingShell` doorway holes onto
    /// hollow terrain underneath buildings, while preserving exterior doorsteps and balconies.
    pub(super) fn rasterize_portal_seal(&mut self, vertices: &[Vector3]) {
        self.rasterize_vertical_polygon(vertices, SolidSpanKind::PortalSeal, true);
    }

    /// Projects a vertical or near-vertical polygon onto its widest 1D horizontal segment and
    /// rasterizes exact local `[z_lo, z_hi]` spans at `0.5 * cs` spacing.
    fn rasterize_vertical_polygon(
        &mut self,
        vertices: &[Vector3],
        kind: SolidSpanKind,
        clamp_tile_edge: bool,
    ) {
        if vertices.len() < 3 {
            return;
        }
        let Some((best_a, best_b, hlen)) = widest_horizontal_span(vertices) else {
            if !clamp_tile_edge {
                let a = vertices[0];
                let ix = ((a.x - self.origin_x) / self.cs).floor() as isize;
                let iy = ((a.y - self.origin_y) / self.cs).floor() as isize;
                if ix >= 0 && ix < self.width as isize && iy >= 0 && iy < self.height as isize {
                    let z_lo = vertices.iter().map(|v| v.z).fold(f32::INFINITY, f32::min);
                    let z_hi = vertices
                        .iter()
                        .map(|v| v.z)
                        .fold(f32::NEG_INFINITY, f32::max);
                    self.add_span(
                        ix as usize,
                        iy as usize,
                        SolidSpan {
                            z_min: Self::quantize_floor(z_lo),
                            z_max: Self::quantize_ceil(z_hi),
                            kind,
                        },
                    );
                }
            }
            return;
        };
        let ux = (best_b.x - best_a.x) / hlen;
        let uy = (best_b.y - best_a.y) / hlen;
        let proj = |v: Vector3| (v.x - best_a.x) * ux + (v.y - best_a.y) * uy;
        let us: Vec<f32> = vertices.iter().copied().map(proj).collect();
        let u_min = us.iter().copied().fold(f32::INFINITY, f32::min);
        let u_max = us.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let tile_max_x = self.origin_x + self.width as f32 * self.cs;
        let tile_max_y = self.origin_y + self.height as f32 * self.cs;
        let steps = (((u_max - u_min) / (self.cs * 0.5)).ceil() as usize).max(1);
        let n = vertices.len();
        for s in 0..=steps {
            let u = u_min + (u_max - u_min) * (s as f32 / steps as f32);
            let px = best_a.x + ux * u;
            let py = best_a.y + uy * u;
            let (ix, iy) = if clamp_tile_edge {
                if px < self.origin_x - 1e-3
                    || px > tile_max_x + 1e-3
                    || py < self.origin_y - 1e-3
                    || py > tile_max_y + 1e-3
                {
                    continue;
                }
                (
                    (((px - self.origin_x) / self.cs).floor() as isize)
                        .clamp(0, self.width as isize - 1) as usize,
                    (((py - self.origin_y) / self.cs).floor() as isize)
                        .clamp(0, self.height as isize - 1) as usize,
                )
            } else {
                let ix = ((px - self.origin_x) / self.cs).floor() as isize;
                let iy = ((py - self.origin_y) / self.cs).floor() as isize;
                if ix < 0 || ix >= self.width as isize || iy < 0 || iy >= self.height as isize {
                    continue;
                }
                (ix as usize, iy as usize)
            };
            let mut local_lo = f32::INFINITY;
            let mut local_hi = f32::NEG_INFINITY;
            for i in 0..n {
                let p0 = vertices[i];
                let p1 = vertices[(i + 1) % n];
                let u0 = us[i];
                let u1 = us[(i + 1) % n];
                let lo_u = u0.min(u1);
                let hi_u = u0.max(u1);
                if u < lo_u - 1e-4 || u > hi_u + 1e-4 {
                    continue;
                }
                let span_u = u1 - u0;
                if span_u.abs() < 1e-5 {
                    local_lo = local_lo.min(p0.z.min(p1.z));
                    local_hi = local_hi.max(p0.z.max(p1.z));
                } else {
                    let frac = ((u - u0) / span_u).clamp(0.0, 1.0);
                    let z = p0.z + (p1.z - p0.z) * frac;
                    local_lo = local_lo.min(z);
                    local_hi = local_hi.max(z);
                }
            }
            if local_lo.is_finite() && local_hi.is_finite() {
                self.add_span(
                    ix,
                    iy,
                    SolidSpan {
                        z_min: Self::quantize_floor(local_lo),
                        z_max: Self::quantize_ceil(local_hi),
                        kind,
                    },
                );
            }
        }
    }

    /// Compacts walkable solid spans into eroded open spans, merges contiguous slope-consistent
    /// regions into bilinear walkable quads, and computes intra-tile portal edges.
    pub(super) fn build_nav_tile(&self) -> NavTile {
        let mut open = self.compact_open_spans();
        self.erode_open_spans(&mut open);
        let mut quads = self.merge_open_spans_to_quads(&mut open);
        self.connect_intra_tile_edges(&open, &mut quads);
        NavTile { quads }
    }

    fn compact_open_spans(&self) -> Vec<Vec<OpenSpan>> {
        let mut open: Vec<Vec<OpenSpan>> = vec![Vec::new(); self.width * self.height];
        for (col, open_col) in self.solid.iter().zip(open.iter_mut()) {
            for (i, s) in col.iter().enumerate() {
                let SolidSpanKind::Walkable { is_water, normal_z } = s.kind else {
                    continue;
                };
                let floor_z = s.z_max as f32 * VOXEL_CH;
                let ceil_z = col
                    .get(i + 1)
                    .map(|next| next.z_min as f32 * VOXEL_CH)
                    .unwrap_or(floor_z + 100.0);
                if ceil_z - floor_z >= AGENT_HEADROOM_M {
                    open_col.push(OpenSpan {
                        floor_z,
                        ceil_z,
                        is_water,
                        normal_z,
                        eroded: false,
                        quad_id: -1,
                    });
                }
            }
        }
        open
    }

    /// Erodes 1 voxel from interior walls and steep drop-offs while preserving tile boundary
    /// columns so cross-tile and portal seams stitch cleanly.
    fn erode_open_spans(&self, open: &mut [Vec<OpenSpan>]) {
        const DIRS: [(isize, isize); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        let mut to_erode: Vec<(usize, usize)> = Vec::new();
        for iy in 0..self.height {
            for ix in 0..self.width {
                let idx = iy * self.width + ix;
                for (si, sp) in open[idx].iter().enumerate() {
                    let mut blocked = false;
                    for (dx, dy) in DIRS {
                        let nx = ix as isize + dx;
                        let ny = iy as isize + dy;
                        if nx < 0
                            || nx >= self.width as isize
                            || ny < 0
                            || ny >= self.height as isize
                        {
                            continue;
                        }
                        let nidx = ny as usize * self.width + nx as usize;
                        // Empty columns outside an indoor cell's portal footprint are open seams
                        // into the neighboring EnvCell, not walls or cliffs — do not erode them.
                        if self.solid[nidx].is_empty() {
                            continue;
                        }
                        // Erode flat ground spans hugging the elevated flank (`> 0.35m` above
                        // ground) of a rising sloped staircase/ramp so flat-ground paths never
                        // graze onto stair treads, and erode any lower span adjacent to an
                        // unclimbable step/railing/post (`!sp.connects_to(nsp)`). Real directed
                        // `upper -> lower` step-downs bridge the 1-voxel eroded base strip in
                        // `connect_intra_tile_edges`.
                        let is_elevated_stair_flank = |nsp: &OpenSpan| {
                            sp.normal_z >= FLAT_FLOOR_NORMAL_Z
                                && nsp.normal_z < FLAT_FLOOR_NEIGHBOR_NORMAL_Z
                                && nsp.floor_z - sp.floor_z > 0.35
                        };
                        if !open[nidx]
                            .iter()
                            .any(|nsp| !is_elevated_stair_flank(nsp) && sp.connects_to(nsp))
                        {
                            // Do not erode exterior doorsteps next to an open `Outdoor` portal
                            // seal unless a real wall (e.g. doorframe jamb or window sill) also
                            // occupies that column within standing body height.
                            let body_lo = Self::quantize_floor(sp.floor_z + 0.10);
                            let body_hi = Self::quantize_ceil(sp.floor_z + AGENT_HEADROOM_M);
                            let mut has_portal_seal = false;
                            let mut has_real_wall = false;
                            for s in &self.solid[nidx] {
                                if s.z_max > body_lo && s.z_min < body_hi {
                                    match s.kind {
                                        SolidSpanKind::PortalSeal => has_portal_seal = true,
                                        SolidSpanKind::SolidWall => has_real_wall = true,
                                        SolidSpanKind::Walkable { .. } => {}
                                    }
                                }
                            }
                            if has_portal_seal && !has_real_wall {
                                continue;
                            }
                            blocked = true;
                            break;
                        }
                    }
                    if blocked {
                        to_erode.push((idx, si));
                    }
                }
            }
        }
        for (idx, si) in to_erode {
            open[idx][si].eroded = true;
        }
        if self.cs < FINE_EROSION_MAX_CS_M {
            self.erode_fine_tile_second_ring(open);
        }
        // Preserve narrow corridors/sills where full 1-voxel erosion would leave zero walkable spans.
        let surviving = open
            .iter()
            .flat_map(|c| c.iter())
            .filter(|s| !s.eroded)
            .count();
        if surviving == 0 {
            for col in open {
                for s in col {
                    s.eroded = false;
                }
            }
        }
    }

    fn neighbor_col_index(&self, ix: usize, iy: usize, dx: isize, dy: isize) -> Option<usize> {
        let nx = ix as isize + dx;
        let ny = iy as isize + dy;
        if nx < 0 || nx >= self.width as isize || ny < 0 || ny >= self.height as isize {
            return None;
        }
        Some(ny as usize * self.width + nx as usize)
    }

    /// On fine `OUTDOOR_BUILDING_VOXEL_CS` (0.30m) tiles, 1 voxel of erosion only provides
    /// `~0.15-0.30m` of wall clearance (tighter than retail's `~0.44m` player collision sphere),
    /// causing SSFA corners to clip balcony newel posts and railings. Applies a topology-safe
    /// second erosion ring (`~0.45-0.60m` total clearance) ONLY to spans adjacent to deeper
    /// interior ground (`!eroded && !ring2`) so wide decks/stair tops stay body-radius clear of
    /// posts while narrow 1.2-1.6m spiral ramps keep their centerline intact.
    fn erode_fine_tile_second_ring(&self, open: &mut [Vec<OpenSpan>]) {
        const DIRS: [(isize, isize); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        let mut ring2_mask = vec![0u32; open.len()];
        for iy in 0..self.height {
            for ix in 0..self.width {
                let idx = iy * self.width + ix;
                for (si, sp) in open[idx].iter().enumerate() {
                    if sp.eroded || si >= 32 {
                        continue;
                    }
                    let touches_eroded = DIRS.iter().any(|&(dx, dy)| {
                        self.neighbor_col_index(ix, iy, dx, dy).is_some_and(|nidx| {
                            open[nidx]
                                .iter()
                                .any(|nsp| nsp.eroded && sp.connects_to(nsp) && nsp.connects_to(sp))
                        })
                    });
                    if touches_eroded {
                        ring2_mask[idx] |= 1u32 << si;
                    }
                }
            }
        }
        let mut ring2_erode: Vec<(usize, usize)> = Vec::new();
        for iy in 0..self.height {
            for ix in 0..self.width {
                let idx = iy * self.width + ix;
                let mask = ring2_mask[idx];
                if mask == 0 {
                    continue;
                }
                for (si, sp) in open[idx].iter().enumerate() {
                    if si >= 32 || (mask & (1u32 << si)) == 0 {
                        continue;
                    }
                    let has_deep_interior = DIRS.iter().any(|&(dx, dy)| {
                        self.neighbor_col_index(ix, iy, dx, dy).is_some_and(|nidx| {
                            let nmask = ring2_mask[nidx];
                            open[nidx].iter().enumerate().any(|(nsi, nsp)| {
                                !nsp.eroded
                                    && (nsi >= 32 || (nmask & (1u32 << nsi)) == 0)
                                    && sp.connects_to(nsp)
                            })
                        })
                    });
                    if has_deep_interior {
                        ring2_erode.push((idx, si));
                    }
                }
            }
        }
        for (idx, si) in ring2_erode {
            open[idx][si].eroded = true;
        }
    }

    /// Slope-aware greedy maximal-rectangle merging over non-eroded open spans, capped to bounded
    /// quad spans so query-time dynamic obstacle filters stay spatially localized.
    fn merge_open_spans_to_quads(&self, open: &mut [Vec<OpenSpan>]) -> Vec<NavQuad> {
        let mut quads: Vec<NavQuad> = Vec::new();
        let max_quads = u16::MAX as usize;
        let max_span_m = if self.cs >= 0.5 {
            MAX_OUTDOOR_QUAD_SPAN_M
        } else {
            MAX_INDOOR_QUAD_SPAN_M
        };
        let max_span_cells = ((max_span_m / self.cs).round() as usize).max(1);
        for iy in 0..self.height {
            for ix in 0..self.width {
                let idx = iy * self.width + ix;
                let span_count = open[idx].len();
                for si in 0..span_count {
                    if open[idx][si].eroded || open[idx][si].quad_id >= 0 {
                        continue;
                    }
                    if quads.len() >= max_quads {
                        break;
                    }
                    let seed = open[idx][si];
                    let qid = quads.len() as i32;

                    // Expand +X while step continuity, bounded span, & planar slope fit hold.
                    let mut max_x = ix;
                    let mut prev_z_x = seed.floor_z;
                    let mut slope_x: Option<f32> = None;
                    let mut row0_zs = vec![seed.floor_z];
                    while max_x + 1 < self.width && (max_x - ix + 1) < max_span_cells {
                        let nidx = iy * self.width + (max_x + 1);
                        let matched = open[nidx].iter().find(|s| {
                            !s.eroded
                                && s.quad_id < 0
                                && s.is_water == seed.is_water
                                && span_merge_step_ok(seed, prev_z_x, **s)
                                && slope_x.is_none_or(|sx| {
                                    let pred = seed.floor_z + sx * ((max_x + 1 - ix) as f32);
                                    (s.floor_z - pred).abs() <= MAX_PLANE_MERGE_ERROR_M
                                })
                        });
                        if let Some(m) = matched {
                            if slope_x.is_none() {
                                slope_x = Some(m.floor_z - seed.floor_z);
                            }
                            prev_z_x = m.floor_z;
                            row0_zs.push(m.floor_z);
                            max_x += 1;
                        } else {
                            break;
                        }
                    }

                    // Expand +Y while every column in [ix..=max_x] maintains step continuity,
                    // bounded span, and linear planar elevation consistency.
                    let mut max_y = iy;
                    let mut prev_row_zs = row0_zs;
                    let mut slope_y: Option<f32> = None;
                    let sx_est = slope_x.unwrap_or(0.0);
                    'expand_y: while max_y + 1 < self.height && (max_y - iy + 1) < max_span_cells {
                        let mut next_row_zs = Vec::with_capacity(max_x - ix + 1);
                        let dy_steps = (max_y + 1 - iy) as f32;
                        for (col_off, rx) in (ix..=max_x).enumerate() {
                            let nidx = (max_y + 1) * self.width + rx;
                            let prev_z = prev_row_zs[col_off];
                            let matched = open[nidx].iter().find(|s| {
                                !s.eroded
                                    && s.quad_id < 0
                                    && s.is_water == seed.is_water
                                    && span_merge_step_ok(seed, prev_z, **s)
                                    && slope_y.is_none_or(|sy| {
                                        let pred = seed.floor_z
                                            + sx_est * (col_off as f32)
                                            + sy * dy_steps;
                                        (s.floor_z - pred).abs() <= MAX_PLANE_MERGE_ERROR_M
                                    })
                            });
                            if let Some(m) = matched {
                                next_row_zs.push(m.floor_z);
                            } else {
                                break 'expand_y;
                            }
                        }
                        if slope_y.is_none() {
                            slope_y = Some(next_row_zs[0] - seed.floor_z);
                        }
                        prev_row_zs = next_row_zs;
                        max_y += 1;
                    }

                    // Claim rectangle spans and capture bilinear corner elevations.
                    let mut min_nz = 1.0_f32;
                    let mut z00 = seed.floor_z;
                    let mut z10 = seed.floor_z;
                    let mut z01 = seed.floor_z;
                    let mut z11 = seed.floor_z;
                    for ry in iy..=max_y {
                        for rx in ix..=max_x {
                            let nidx = ry * self.width + rx;
                            let expected = seed.floor_z
                                + sx_est * ((rx - ix) as f32)
                                + slope_y.unwrap_or(0.0) * ((ry - iy) as f32);
                            if let Some(pos) = open[nidx]
                                .iter()
                                .enumerate()
                                .filter(|(_, s)| !s.eroded && s.quad_id < 0)
                                .min_by(|(_, a), (_, b)| {
                                    (a.floor_z - expected)
                                        .abs()
                                        .total_cmp(&(b.floor_z - expected).abs())
                                })
                                .map(|(p, _)| p)
                            {
                                open[nidx][pos].quad_id = qid;
                                let fz = open[nidx][pos].floor_z;
                                min_nz = min_nz.min(open[nidx][pos].normal_z);
                                if rx == ix && ry == iy {
                                    z00 = fz;
                                }
                                if rx == max_x && ry == iy {
                                    z10 = fz;
                                }
                                if rx == ix && ry == max_y {
                                    z01 = fz;
                                }
                                if rx == max_x && ry == max_y {
                                    z11 = fz;
                                }
                            }
                        }
                    }

                    quads.push(NavQuad {
                        min_x: self.origin_x + ix as f32 * self.cs,
                        max_x: self.origin_x + (max_x + 1) as f32 * self.cs,
                        min_y: self.origin_y + iy as f32 * self.cs,
                        max_y: self.origin_y + (max_y + 1) as f32 * self.cs,
                        z00,
                        z10,
                        z01,
                        z11,
                        is_water: seed.is_water,
                        min_normal_z: min_nz,
                        neighbors: Vec::new(),
                    });
                }
            }
        }
        quads
    }

    /// Builds directed intra-tile quad adjacency along shared edges with walkable step & headroom
    /// checks. Step-up edges (`<= NAV_STEP_UP_MAX_M`) are symmetric; step-down ledges
    /// (`NAV_STEP_UP_MAX_M..=NAV_STEP_DOWN_MAX_M`) emit only the downward directed edge regardless
    /// of compass orientation. Portals are clipped strictly to the contiguous voxel sub-segment
    /// where `connects_to` holds so SSFA never pulls corners into unwalkable stair lips or drops.
    fn connect_intra_tile_edges(&self, open: &[Vec<OpenSpan>], quads: &mut [NavQuad]) {
        #[derive(Clone, Copy)]
        struct EdgeRun {
            vertical: bool,
            fixed: usize,
            min_run: usize,
            max_run: usize,
        }

        let mut edge_runs: HashMap<(u16, u16), EdgeRun> = HashMap::new();
        let record_run = |runs: &mut HashMap<(u16, u16), EdgeRun>,
                          src: u16,
                          dst: u16,
                          vertical: bool,
                          fixed: usize,
                          run_idx: usize| {
            runs.entry((src, dst))
                .and_modify(|entry| {
                    entry.min_run = entry.min_run.min(run_idx);
                    entry.max_run = entry.max_run.max(run_idx);
                })
                .or_insert(EdgeRun {
                    vertical,
                    fixed,
                    min_run: run_idx,
                    max_run: run_idx,
                });
        };

        for iy in 0..self.height {
            for ix in 0..self.width {
                let idx = iy * self.width + ix;
                for sp in &open[idx] {
                    if sp.quad_id < 0 {
                        continue;
                    }
                    let qa = sp.quad_id as u16;
                    for (dx, dy) in [(1isize, 0isize), (0, 1)] {
                        let nx = ix as isize + dx;
                        let ny = iy as isize + dy;
                        if nx >= self.width as isize || ny >= self.height as isize {
                            continue;
                        }
                        let nidx = ny as usize * self.width + nx as usize;
                        let vertical = dx == 1;
                        let fixed = if vertical { ix + 1 } else { iy + 1 };
                        let run_idx = if vertical { iy } else { ix };
                        for nsp in &open[nidx] {
                            if nsp.quad_id < 0 || nsp.quad_id == sp.quad_id {
                                continue;
                            }
                            let qb = nsp.quad_id as u16;
                            if sp.connects_to(nsp) {
                                record_run(&mut edge_runs, qa, qb, vertical, fixed, run_idx);
                            }
                            if nsp.connects_to(sp) {
                                record_run(&mut edge_runs, qb, qa, vertical, fixed, run_idx);
                            }
                        }
                    }

                    // Bridge genuine directed `upper -> lower` step-downs (`NAV_STEP_UP_MAX_M <
                    // drop <= NAV_STEP_DOWN_MAX_M`) across the 1-voxel (or 2-voxel on fine 0.30m
                    // building tiles) eroded clearance strip at the base of a vertical step face,
                    // keeping lower-floor lateral routes clear of walls/railings/posts while
                    // preserving compass-invariant drops.
                    let max_bridge: isize = if self.cs < FINE_EROSION_MAX_CS_M {
                        2
                    } else {
                        1
                    };
                    for (dx, dy) in [(1isize, 0isize), (-1, 0), (0, 1), (0, -1)] {
                        let Some(midx1) = self.neighbor_col_index(ix, iy, dx, dy) else {
                            continue;
                        };
                        if open[midx1]
                            .iter()
                            .any(|m| m.quad_id >= 0 && sp.connects_to(m))
                        {
                            continue;
                        }
                        let vertical = dx != 0;
                        let run_idx = if vertical { iy } else { ix };
                        for msp1 in &open[midx1] {
                            if !msp1.eroded
                                || sp.floor_z - msp1.floor_z <= NAV_STEP_UP_MAX_M
                                || !sp.connects_to(msp1)
                            {
                                continue;
                            }
                            let mut prev_span = *msp1;
                            for bridge_len in 1..=max_bridge {
                                let Some(tidx) = self.neighbor_col_index(
                                    ix,
                                    iy,
                                    (bridge_len + 1) * dx,
                                    (bridge_len + 1) * dy,
                                ) else {
                                    break;
                                };
                                let fixed = match (dx, dy) {
                                    (1, 0) => (ix as isize + bridge_len + 1) as usize,
                                    (-1, 0) => (ix as isize - bridge_len) as usize,
                                    (0, 1) => (iy as isize + bridge_len + 1) as usize,
                                    _ => (iy as isize - bridge_len) as usize,
                                };
                                let mut landed = false;
                                for tsp in &open[tidx] {
                                    if tsp.quad_id < 0
                                        || tsp.quad_id == sp.quad_id
                                        || sp.floor_z - tsp.floor_z <= NAV_STEP_UP_MAX_M
                                        || !sp.connects_to(tsp)
                                        || !prev_span.connects_to(tsp)
                                    {
                                        continue;
                                    }
                                    record_run(
                                        &mut edge_runs,
                                        qa,
                                        tsp.quad_id as u16,
                                        vertical,
                                        fixed,
                                        run_idx,
                                    );
                                    landed = true;
                                }
                                if landed || bridge_len == max_bridge {
                                    break;
                                }
                                // Chain across a contiguous ring-2 eroded landing span if present.
                                let Some(next_eroded) = open[tidx].iter().copied().find(|m| {
                                    m.eroded
                                        && sp.floor_z - m.floor_z > NAV_STEP_UP_MAX_M
                                        && sp.connects_to(m)
                                        && prev_span.connects_to(m)
                                }) else {
                                    break;
                                };
                                prev_span = next_eroded;
                            }
                        }
                    }
                }
            }
        }

        let mut sorted: Vec<((u16, u16), EdgeRun)> = edge_runs.into_iter().collect();
        sorted.sort_unstable_by_key(|&(k, _)| k);

        for (
            (qa, qb),
            EdgeRun {
                vertical,
                fixed,
                min_run,
                max_run,
            },
        ) in sorted
        {
            let edge_portal = {
                let a = &quads[qa as usize];
                let b = &quads[qb as usize];
                let run_width = (max_run - min_run + 1) as f32 * self.cs;
                if vertical {
                    let x = self.origin_x + fixed as f32 * self.cs;
                    let shared_lo = a.min_y.max(b.min_y);
                    let shared_hi = a.max_y.min(b.max_y);
                    let raw_lo = self.origin_y + min_run as f32 * self.cs;
                    let raw_hi = self.origin_y + (max_run + 1) as f32 * self.cs;
                    let clipped_lo = raw_lo > shared_lo + 0.05;
                    let clipped_hi = raw_hi < shared_hi - 0.05;
                    let y0 = if clipped_lo {
                        (raw_lo + 0.5 * self.cs).min(raw_hi)
                    } else {
                        shared_lo
                    };
                    let y1 = if clipped_hi {
                        (raw_hi - 0.5 * self.cs).max(y0)
                    } else {
                        shared_hi
                    };
                    let mid_y = 0.5 * (y0 + y1);
                    let step_up = b.sample_z(x, mid_y) - a.sample_z(x, mid_y) > 0.15;
                    // Reject narrow (< 0.75m) clipped step-up notches flanked by an unsteppable
                    // vertical landing lip: a ~0.88m-wide player cannot squeeze sideways over the
                    // corner of a stair landing lip and must exit through the full-width top tread.
                    if (clipped_lo || clipped_hi) && step_up && run_width < 0.75 {
                        None
                    } else {
                        let z0 = 0.5 * (a.sample_z(x, y0) + b.sample_z(x, y0));
                        let z1 = 0.5 * (a.sample_z(x, y1) + b.sample_z(x, y1));
                        Some((Vector3::new(x, y0, z0), Vector3::new(x, y1, z1)))
                    }
                } else {
                    let y = self.origin_y + fixed as f32 * self.cs;
                    let shared_lo = a.min_x.max(b.min_x);
                    let shared_hi = a.max_x.min(b.max_x);
                    let raw_lo = self.origin_x + min_run as f32 * self.cs;
                    let raw_hi = self.origin_x + (max_run + 1) as f32 * self.cs;
                    let clipped_lo = raw_lo > shared_lo + 0.05;
                    let clipped_hi = raw_hi < shared_hi - 0.05;
                    let x0 = if clipped_lo {
                        (raw_lo + 0.5 * self.cs).min(raw_hi)
                    } else {
                        shared_lo
                    };
                    let x1 = if clipped_hi {
                        (raw_hi - 0.5 * self.cs).max(x0)
                    } else {
                        shared_hi
                    };
                    let mid_x = 0.5 * (x0 + x1);
                    let step_up = b.sample_z(mid_x, y) - a.sample_z(mid_x, y) > 0.15;
                    if (clipped_lo || clipped_hi) && step_up && run_width < 0.75 {
                        None
                    } else {
                        let z0 = 0.5 * (a.sample_z(x0, y) + b.sample_z(x0, y));
                        let z1 = 0.5 * (a.sample_z(x1, y) + b.sample_z(x1, y));
                        Some((Vector3::new(x0, y, z0), Vector3::new(x1, y, z1)))
                    }
                }
            };
            if let Some((pl, pr)) = edge_portal {
                quads[qa as usize].neighbors.push(LocalNavEdge {
                    target_quad: qb,
                    portal_left: pl,
                    portal_right: pr,
                });
            }
        }
    }
}

/// Grounded step limits inset from retail's exact physical thresholds to absorb `VOXEL_CH`
/// (`0.10m`) quantization, bilinear quad interpolation, and ramp-edge slope across a player's
/// body radius so unflagged nav edges stay safely clear of unsteppable vertical stair lips
/// (`> 0.65m`), `obstruction.rs` `EDGE_DROP_THRESHOLD_M` (`1.20m`), and `EdgeProtection` (`1.50m`).
const NAV_STEP_UP_MAX_M: f32 = RETAIL_GROUNDED_STEP_UP_M - 0.10;
pub(super) const NAV_STEP_DOWN_MAX_M: f32 = RETAIL_GROUNDED_STEP_DOWN_M - 0.65;

impl OpenSpan {
    fn connects_to(&self, other: &Self) -> bool {
        let dz = other.floor_z - self.floor_z;
        (-NAV_STEP_DOWN_MAX_M..=NAV_STEP_UP_MAX_M).contains(&dz)
            && self.ceil_z.min(other.ceil_z) - self.floor_z.max(other.floor_z) >= AGENT_HEADROOM_M
    }
}

/// Symmetric merge continuity check between a quad's `seed` span, the adjacent span elevation
/// `prev_z`, and a `candidate` span. Keeps flat floors (`>= FLAT_FLOOR_NORMAL_Z`) strictly level
/// regardless of whether elevated beveled furniture sits on the West/South or East/North side.
fn span_merge_step_ok(seed: OpenSpan, prev_z: f32, candidate: OpenSpan) -> bool {
    if seed.normal_z >= FLAT_FLOOR_NORMAL_Z {
        candidate.normal_z >= FLAT_FLOOR_NEIGHBOR_NORMAL_Z
            && (candidate.floor_z - seed.floor_z).abs() <= MAX_FLAT_MERGE_DZ_M
    } else if candidate.normal_z >= FLAT_FLOOR_NORMAL_Z {
        (candidate.floor_z - prev_z).abs() <= MAX_FLAT_MERGE_DZ_M
    } else {
        (candidate.floor_z - prev_z).abs() <= MAX_NEIGHBOR_MERGE_DZ_M
    }
}

/// Computes the shared boundary segment between two adjacent axis-aligned quads shifted into a
/// common XY frame by `a_off` and `b_off` (zero `NavQuad` cloning).
pub(super) fn shared_quad_edge_offset(
    a: &NavQuad,
    a_off: (f32, f32),
    b: &NavQuad,
    b_off: (f32, f32),
) -> (Vector3, Vector3) {
    let (ax0, ax1) = (a.min_x + a_off.0, a.max_x + a_off.0);
    let (ay0, ay1) = (a.min_y + a_off.1, a.max_y + a_off.1);
    let (bx0, bx1) = (b.min_x + b_off.0, b.max_x + b_off.0);
    let (by0, by1) = (b.min_y + b_off.1, b.max_y + b_off.1);
    if (ax1 - bx0).abs() < 0.08 || (bx1 - ax0).abs() < 0.08 {
        let x = if (ax1 - bx0).abs() < 0.08 { ax1 } else { ax0 };
        let y0 = ay0.max(by0);
        let y1 = ay1.min(by1);
        let z0 =
            0.5 * (a.sample_z(x - a_off.0, y0 - a_off.1) + b.sample_z(x - b_off.0, y0 - b_off.1));
        let z1 =
            0.5 * (a.sample_z(x - a_off.0, y1 - a_off.1) + b.sample_z(x - b_off.0, y1 - b_off.1));
        (Vector3::new(x, y0, z0), Vector3::new(x, y1, z1))
    } else {
        let y = if (ay1 - by0).abs() < 0.08 { ay1 } else { ay0 };
        let x0 = ax0.max(bx0);
        let x1 = ax1.min(bx1);
        let z0 =
            0.5 * (a.sample_z(x0 - a_off.0, y - a_off.1) + b.sample_z(x0 - b_off.0, y - b_off.1));
        let z1 =
            0.5 * (a.sample_z(x1 - a_off.0, y - a_off.1) + b.sample_z(x1 - b_off.0, y - b_off.1));
        (Vector3::new(x0, y, z0), Vector3::new(x1, y, z1))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn tiled_ramp_with_vertical_riser_lip_and_sloped_side_skirts_stays_walkable() {
        // Synthetic reproduction of AC's tiled spiral staircase geometry: a 1.7m-wide ramp
        // (`x in [2.15, 3.85]`) rising along +Y to a flat landing at `y in [4.0, 6.0], z = 2.60`,
        // with vertical 0.15m riser/seam end-caps and sloped vertical side-skirt triangles.
        let width = (6.4_f32 / INDOOR_VOXEL_CS).ceil() as usize;
        let height = (7.2_f32 / INDOOR_VOXEL_CS).ceil() as usize;
        let mut hf = MultiSpanHeightfield::new(0.0, 0.0, width, height, INDOOR_VOXEL_CS);

        // Flat approach floor y in [1.0, 2.5], z = 1.60
        let f0 = Vector3::new(2.0, 1.0, 1.60);
        let f1 = Vector3::new(4.0, 1.0, 1.60);
        let f2 = Vector3::new(4.0, 2.5, 1.60);
        let f3 = Vector3::new(2.0, 2.5, 1.60);
        hf.rasterize_triangle(f0, f1, f2, true, false, 1.0);
        hf.rasterize_triangle(f0, f2, f3, true, false, 1.0);

        // Two tiled ramp slabs: y in [2.5, 3.25] (z 1.60->2.10) and [3.25, 4.0] (z 2.10->2.60)
        for (y0, y1, z0, z1) in [(2.5_f32, 3.25, 1.60, 2.10), (3.25, 4.0, 2.10, 2.60)] {
            let r0 = Vector3::new(2.15, y0, z0);
            let r1 = Vector3::new(3.85, y0, z0);
            let r2 = Vector3::new(3.85, y1, z1);
            let r3 = Vector3::new(2.15, y1, z1);
            hf.rasterize_triangle(r0, r1, r2, true, false, 0.83);
            hf.rasterize_triangle(r0, r2, r3, true, false, 0.83);

            // Vertical end-cap lip at y1 (z1 - 0.20 .. z1)
            let c0 = Vector3::new(2.15, y1, z1 - 0.20);
            let c1 = Vector3::new(3.85, y1, z1 - 0.20);
            let c2 = Vector3::new(3.85, y1, z1);
            let c3 = Vector3::new(2.15, y1, z1);
            hf.rasterize_triangle(c0, c1, c2, false, false, 0.0);
            hf.rasterize_triangle(c0, c2, c3, false, false, 0.0);

            // Sloped vertical side skirts along x = 2.15 and x = 3.85
            for x in [2.15_f32, 3.85] {
                let s0 = Vector3::new(x, y0, z0 - 0.20);
                let s1 = Vector3::new(x, y1, z1 - 0.20);
                let s2 = Vector3::new(x, y1, z1);
                let s3 = Vector3::new(x, y0, z0);
                hf.rasterize_triangle(s0, s1, s2, false, false, 0.0);
                hf.rasterize_triangle(s0, s2, s3, false, false, 0.0);
            }
        }

        // Flat upper landing y in [4.0, 6.0], z = 2.60
        let u0 = Vector3::new(2.0, 4.0, 2.60);
        let u1 = Vector3::new(4.0, 4.0, 2.60);
        let u2 = Vector3::new(4.0, 6.0, 2.60);
        let u3 = Vector3::new(2.0, 6.0, 2.60);
        hf.rasterize_triangle(u0, u1, u2, true, false, 1.0);
        hf.rasterize_triangle(u0, u2, u3, true, false, 1.0);

        let tile = hf.build_nav_tile();
        let start = tile
            .quads
            .iter()
            .position(|q| q.dist_xy(3.0, 1.8) < 0.5 && (q.sample_z(3.0, 1.8) - 1.60).abs() < 0.4)
            .expect("lower approach quad");
        let goal = tile
            .quads
            .iter()
            .position(|q| q.dist_xy(3.0, 5.0) < 0.5 && (q.sample_z(3.0, 5.0) - 2.60).abs() < 0.4)
            .expect("upper landing quad");

        // BFS over intra-tile neighbors must connect lower floor -> ramp -> upper landing.
        let mut visited = HashSet::from([start as u16]);
        let mut queue = std::collections::VecDeque::from([start as u16]);
        while let Some(cur) = queue.pop_front() {
            if cur as usize == goal {
                return;
            }
            for edge in &tile.quads[cur as usize].neighbors {
                if visited.insert(edge.target_quad) {
                    queue.push_back(edge.target_quad);
                }
            }
        }
        panic!("tiled ramp with vertical landing lips disconnected lower and upper landings");
    }

    #[test]
    fn steep_sloped_wall_blocks_headroom_below_it_without_floating_wafer() {
        // Reproduces a 77-degree sloped ziggurat/tunnel-hood wall (`normal.z = 0.228`, rising 4.0m
        // over 0.94m horizontally) sitting on flat outdoor terrain at z=0.0. Under `OUTDOOR_VOXEL_CS`
        // (0.60m), naive point-sampled rasterization turned the wall into a floating 10cm wafer at
        // z=2.0m leaving 1.9m of fake walkable headroom underneath it!
        let mut hf = MultiSpanHeightfield::new(0.0, 0.0, 20, 20, OUTDOOR_VOXEL_CS);

        // Flat terrain across x in [0, 12], y in [0, 12], z = 0.0
        let t0 = Vector3::new(0.0, 0.0, 0.0);
        let t1 = Vector3::new(12.0, 0.0, 0.0);
        let t2 = Vector3::new(12.0, 12.0, 0.0);
        let t3 = Vector3::new(0.0, 12.0, 0.0);
        hf.rasterize_triangle(t0, t1, t2, true, false, 1.0);
        hf.rasterize_triangle(t0, t2, t3, true, false, 1.0);

        // Full-span 77-deg sloped wall crossing the entire tile along x in [5.65, 6.59], y in [0, 12]
        let w0 = Vector3::new(5.65, 0.0, 0.0);
        let w1 = Vector3::new(5.65, 12.0, 0.0);
        let w2 = Vector3::new(6.59, 12.0, 4.0);
        let w3 = Vector3::new(6.59, 0.0, 4.0);
        hf.rasterize_triangle(w0, w1, w2, false, false, 0.228);
        hf.rasterize_triangle(w0, w2, w3, false, false, 0.228);

        let tile = hf.build_nav_tile();
        let west = tile
            .quads
            .iter()
            .position(|q| q.dist_xy(2.0, 6.0) < 0.5)
            .expect("west terrain quad");
        let east = tile
            .quads
            .iter()
            .position(|q| q.dist_xy(10.0, 6.0) < 0.5)
            .expect("east terrain quad");

        // BFS must NOT cross through the solid 77-degree wall.
        let mut visited = HashSet::from([west as u16]);
        let mut queue = std::collections::VecDeque::from([west as u16]);
        while let Some(cur) = queue.pop_front() {
            assert_ne!(
                cur as usize, east,
                "walkable navmesh leaked underneath a solid 77-degree sloped wall!"
            );
            for edge in &tile.quads[cur as usize].neighbors {
                if visited.insert(edge.target_quad) {
                    queue.push_back(edge.target_quad);
                }
            }
        }
    }

    #[test]
    fn intra_tile_step_down_is_directed_and_compass_invariant() {
        // A 0.80m drop (> 0.65m step-up, <= 0.85m nav step-down) must emit ONLY upper -> lower
        // edges regardless of whether the drop faces East (+X) or West (-X), across both standard
        // indoor tiles (1-voxel erosion) and fine 0.30m outdoor building tiles (ring-2 erosion).
        for cs in [INDOOR_VOXEL_CS, OUTDOOR_BUILDING_VOXEL_CS] {
            let width = (7.2_f32 / cs).ceil() as usize;
            let height = (3.6_f32 / cs).ceil() as usize;
            for drop_east in [true, false] {
                let mut hf = MultiSpanHeightfield::new(0.0, 0.0, width, height, cs);
                let (z_west, z_east) = if drop_east { (0.8, 0.0) } else { (0.0, 0.8) };
                let w0 = Vector3::new(0.0, 0.0, z_west);
                let w1 = Vector3::new(3.6, 0.0, z_west);
                let w2 = Vector3::new(3.6, 3.6, z_west);
                let w3 = Vector3::new(0.0, 3.6, z_west);
                hf.rasterize_triangle(w0, w1, w2, true, false, 1.0);
                hf.rasterize_triangle(w0, w2, w3, true, false, 1.0);

                let e0 = Vector3::new(3.6, 0.0, z_east);
                let e1 = Vector3::new(7.2, 0.0, z_east);
                let e2 = Vector3::new(7.2, 3.6, z_east);
                let e3 = Vector3::new(3.6, 3.6, z_east);
                hf.rasterize_triangle(e0, e1, e2, true, false, 1.0);
                hf.rasterize_triangle(e0, e2, e3, true, false, 1.0);

                let tile = hf.build_nav_tile();
                let west = tile
                    .quads
                    .iter()
                    .position(|q| {
                        q.dist_xy(1.8, 1.8) < 0.2 && (q.sample_z(1.8, 1.8) - z_west).abs() < 0.2
                    })
                    .expect("west quad") as u16;
                let east = tile
                    .quads
                    .iter()
                    .position(|q| {
                        q.dist_xy(5.4, 1.8) < 0.2 && (q.sample_z(5.4, 1.8) - z_east).abs() < 0.2
                    })
                    .expect("east quad") as u16;
                let (upper, lower) = if drop_east {
                    (west, east)
                } else {
                    (east, west)
                };
                assert!(
                    tile.quads[upper as usize]
                        .neighbors
                        .iter()
                        .any(|e| e.target_quad == lower),
                    "upper -> lower drop must connect (cs={cs}, drop_east={drop_east})"
                );
                assert!(
                    !tile.quads[lower as usize]
                        .neighbors
                        .iter()
                        .any(|e| e.target_quad == upper),
                    "lower -> upper 0.8m cliff must NOT connect (cs={cs}, drop_east={drop_east})"
                );
            }
        }
    }

    #[test]
    fn large_ceiling_triangle_does_not_bloat_into_adjacent_stairwell_opening() {
        // Reproduces a 10m-wide flat room ceiling (`normal_z = -1.0`) bordering a 1.60m stairwell
        // cutout (`x in [10.0, 11.6]`). Scale-dependent barycentric bloat (`eps = -0.15`) expanded
        // the ceiling ~1.5m outward in world space and completely sealed the stairwell headroom.
        let width = (12.0_f32 / INDOOR_VOXEL_CS).ceil() as usize;
        let height = (10.0_f32 / INDOOR_VOXEL_CS).ceil() as usize;
        let mut hf = MultiSpanHeightfield::new(0.0, 0.0, width, height, INDOOR_VOXEL_CS);

        // Large 10m x 10m ceiling slab at z = 2.8m covering x in [0, 10], leaving x in [10, 11.6] open.
        let c0 = Vector3::new(0.0, 0.0, 2.8);
        let c1 = Vector3::new(10.0, 0.0, 2.8);
        let c2 = Vector3::new(10.0, 10.0, 2.8);
        let c3 = Vector3::new(0.0, 10.0, 2.8);
        hf.rasterize_triangle(c0, c1, c2, false, false, -1.0);
        hf.rasterize_triangle(c0, c2, c3, false, false, -1.0);

        // Rising stair ramp inside the 1.60m cutout x in [10.0, 11.6], rising z = 1.0 -> 3.0.
        let r0 = Vector3::new(10.0, 2.0, 1.0);
        let r1 = Vector3::new(11.6, 2.0, 1.0);
        let r2 = Vector3::new(11.6, 6.0, 3.0);
        let r3 = Vector3::new(10.0, 6.0, 3.0);
        hf.rasterize_triangle(r0, r1, r2, true, false, 0.89);
        hf.rasterize_triangle(r0, r2, r3, true, false, 0.89);

        let tile = hf.build_nav_tile();
        assert!(
            tile.quads
                .iter()
                .any(|q| q.dist_xy(10.8, 4.0) < 0.5 && q.sample_z(10.8, 4.0) > 1.5),
            "1.60m stairwell cutout beside a 10m ceiling must retain walkable mid-stair quads: {:?}",
            tile.quads
        );
    }

    #[test]
    fn flat_floor_does_not_merge_with_adjacent_elevated_furniture() {
        // Flat room floor (`z = 0.0`) adjacent to a 1-voxel-wide 0.45m-tall beveled stool/chair
        // (`normal_z = 0.96`). Must stay compass-invariant whether the stool sits East (+X) or
        // West (-X) of the flat floor.
        let width = (4.8_f32 / INDOOR_VOXEL_CS).ceil() as usize;
        let height = (2.4_f32 / INDOOR_VOXEL_CS).ceil() as usize;
        for stool_on_west in [false, true] {
            let mut hf = MultiSpanHeightfield::new(0.0, 0.0, width, height, INDOOR_VOXEL_CS);
            let (fx0, fx1, sx0, sx1, probe_x) = if stool_on_west {
                (1.6_f32, 4.8_f32, 0.8_f32, 1.6_f32, 3.2_f32)
            } else {
                (0.0_f32, 3.2_f32, 3.2_f32, 4.0_f32, 1.2_f32)
            };

            let f0 = Vector3::new(fx0, 0.0, 0.0);
            let f1 = Vector3::new(fx1, 0.0, 0.0);
            let f2 = Vector3::new(fx1, 2.4, 0.0);
            let f3 = Vector3::new(fx0, 2.4, 0.0);
            hf.rasterize_triangle(f0, f1, f2, true, false, 1.0);
            hf.rasterize_triangle(f0, f2, f3, true, false, 1.0);

            let s0 = Vector3::new(sx0, 0.0, 0.45);
            let s1 = Vector3::new(sx1, 0.0, 0.45);
            let s2 = Vector3::new(sx1, 2.4, 0.45);
            let s3 = Vector3::new(sx0, 2.4, 0.45);
            hf.rasterize_triangle(s0, s1, s2, true, false, 0.96);
            hf.rasterize_triangle(s0, s2, s3, true, false, 0.96);

            let tile = hf.build_nav_tile();
            let floor_quad = tile
                .quads
                .iter()
                .find(|q| q.dist_xy(probe_x, 1.2) < 0.2)
                .expect("flat floor quad");
            assert!(
                floor_quad.z00 <= MAX_FLAT_MERGE_DZ_M
                    && floor_quad.z10 <= MAX_FLAT_MERGE_DZ_M
                    && floor_quad.z01 <= MAX_FLAT_MERGE_DZ_M
                    && floor_quad.z11 <= MAX_FLAT_MERGE_DZ_M,
                "flat floor quad must not absorb adjacent elevated furniture (stool_on_west={stool_on_west}): {floor_quad:?}"
            );
        }
    }

    #[test]
    fn rotated_vertical_and_battered_thin_walls_block_walkability() {
        // Reproduces both:
        // 1. A 10m-wide vertical lower window wall (`normal.z = 0.0`) with a single f32 ULP Y
        //    rounding delta (`|denom| = 3.81e-5 > 1e-5`).
        // 2. An 83-degree battered thin wall (`normal.z = 0.12`, horizontal thickness `~0.20 * cs`)
        //    that would fall in the blind spot between voxel center and corner probes.
        let width = (16.0_f32 / OUTDOOR_VOXEL_CS).ceil() as usize;
        let height = (14.0_f32 / OUTDOOR_VOXEL_CS).ceil() as usize;
        for (y_top_offset, nz) in [
            (
                f32::from_bits(126.542_f32.to_bits() + 1) - 126.542_f32,
                0.0_f32,
            ),
            (0.12_f32, 0.12_f32),
        ] {
            let mut hf = MultiSpanHeightfield::new(80.0, 120.0, width, height, OUTDOOR_VOXEL_CS);

            // Flat outdoor terrain `x in [80, 96], y in [120, 134], z = 66.0`.
            let t0 = Vector3::new(80.0, 120.0, 66.0);
            let t1 = Vector3::new(96.0, 120.0, 66.0);
            let t2 = Vector3::new(96.0, 134.0, 66.0);
            let t3 = Vector3::new(80.0, 134.0, 66.0);
            hf.rasterize_triangle(t0, t1, t2, true, false, 1.0);
            hf.rasterize_triangle(t0, t2, t3, true, false, 1.0);

            // Full-span lower wall across `x in [80, 96]` at `y = 126.542`, `z = 66..67m`.
            let y0 = 126.542_f32;
            let y1 = y0 + y_top_offset;
            let w0 = Vector3::new(91.59, y0, 67.0);
            let w1 = Vector3::new(86.59, y0, 67.0);
            let w2 = Vector3::new(84.09, y1, 66.0);
            let w3 = Vector3::new(94.09, y0, 66.0);
            hf.rasterize_triangle(w0, w1, w2, false, false, nz);
            hf.rasterize_triangle(w0, w2, w3, false, false, nz);

            for (x0, x1) in [(80.0_f32, 84.09_f32), (94.09_f32, 96.0_f32)] {
                let s0 = Vector3::new(x0, y0, 66.0);
                let s1 = Vector3::new(x1, y0, 66.0);
                let s2 = Vector3::new(x1, y0, 69.0);
                let s3 = Vector3::new(x0, y0, 69.0);
                hf.rasterize_triangle(s0, s1, s2, false, false, 0.0);
                hf.rasterize_triangle(s0, s2, s3, false, false, 0.0);
            }

            let tile = hf.build_nav_tile();
            let south = tile
                .quads
                .iter()
                .position(|q| q.dist_xy(88.8, 123.0) < 0.5)
                .expect("south terrain quad");
            let north = tile
                .quads
                .iter()
                .position(|q| q.dist_xy(88.8, 130.0) < 0.5)
                .expect("north terrain quad");

            let mut visited = HashSet::from([south as u16]);
            let mut queue = std::collections::VecDeque::from([south as u16]);
            while let Some(cur) = queue.pop_front() {
                assert_ne!(
                    cur as usize, north,
                    "walkable navmesh leaked through thin wall (y_top_offset={y_top_offset}, nz={nz})"
                );
                for edge in &tile.quads[cur as usize].neighbors {
                    if visited.insert(edge.target_quad) {
                        queue.push_back(edge.target_quad);
                    }
                }
            }
        }
    }

    #[test]
    fn clipped_stair_edge_restricts_portal_and_rejects_narrow_step_up_notch() {
        // Stair flight rising along -Y (`x in [2.0, 4.0], y in [2.0, 6.0], z: 0.0 -> 2.0`),
        // bordered by an elevated upper landing (`z = 2.2`) on BOTH the south top tread (`y < 2.0`)
        // and the east side (`x > 4.0`). Going up must not emit a narrow clipped step-up notch
        // sideways over the east landing lip; going down onto ground (`z = 0.0`) must clip its
        // portal strictly to columns within `NAV_STEP_DOWN_MAX_M` (staying clear of `1.20m`
        // `EDGE_DROP_THRESHOLD_M` and `1.50m` `EdgeProtection` drops).
        let width = (8.0_f32 / INDOOR_VOXEL_CS).ceil() as usize;
        let height = (8.0_f32 / INDOOR_VOXEL_CS).ceil() as usize;

        // Case 1: Ascending stair next to elevated east + south landing (z = 2.2).
        let mut up_hf = MultiSpanHeightfield::new(0.0, 0.0, width, height, INDOOR_VOXEL_CS);
        let stair = [
            Vector3::new(2.0, 6.0, 0.0),
            Vector3::new(4.0, 6.0, 0.0),
            Vector3::new(4.0, 2.0, 2.0),
            Vector3::new(2.0, 2.0, 2.0),
        ];
        up_hf.rasterize_triangle(stair[0], stair[1], stair[2], true, false, 0.89);
        up_hf.rasterize_triangle(stair[0], stair[2], stair[3], true, false, 0.89);
        // South landing y in [0.0, 2.0], x in [2.0, 6.0], z = 2.2
        let south_land = [
            Vector3::new(2.0, 0.0, 2.2),
            Vector3::new(6.0, 0.0, 2.2),
            Vector3::new(6.0, 2.0, 2.2),
            Vector3::new(2.0, 2.0, 2.2),
        ];
        up_hf.rasterize_triangle(
            south_land[0],
            south_land[1],
            south_land[2],
            true,
            false,
            1.0,
        );
        up_hf.rasterize_triangle(
            south_land[0],
            south_land[2],
            south_land[3],
            true,
            false,
            1.0,
        );
        // East landing y in [2.0, 6.0], x in [4.0, 6.0], z = 2.2
        let east_land = [
            Vector3::new(4.0, 2.0, 2.2),
            Vector3::new(6.0, 2.0, 2.2),
            Vector3::new(6.0, 6.0, 2.2),
            Vector3::new(4.0, 6.0, 2.2),
        ];
        up_hf.rasterize_triangle(east_land[0], east_land[1], east_land[2], true, false, 1.0);
        up_hf.rasterize_triangle(east_land[0], east_land[2], east_land[3], true, false, 1.0);

        let up_tile = up_hf.build_nav_tile();
        for (qi, q) in up_tile.quads.iter().enumerate() {
            if q.max_x <= 4.1 && q.min_y >= 1.9 {
                for edge in &q.neighbors {
                    let dst = &up_tile.quads[edge.target_quad as usize];
                    if dst.min_x >= 3.9 && dst.min_y >= 1.9 {
                        let portal_max_y = edge.portal_left.y.max(edge.portal_right.y);
                        let src_z = q.sample_z(4.0, portal_max_y);
                        let dst_z = dst.sample_z(4.0, portal_max_y);
                        assert!(
                            dst_z - src_z <= RETAIL_GROUNDED_STEP_UP_M,
                            "quad {qi} east edge must never expose an unsteppable landing lip (dz={}): {edge:?}",
                            dst_z - src_z
                        );
                    }
                }
            }
        }

        // Case 2: Descending stair next to flat ground floor (z = 0.0) on the east (`x in [4, 6]`).
        let mut down_hf = MultiSpanHeightfield::new(0.0, 0.0, width, height, INDOOR_VOXEL_CS);
        down_hf.rasterize_triangle(stair[0], stair[1], stair[2], true, false, 0.89);
        down_hf.rasterize_triangle(stair[0], stair[2], stair[3], true, false, 0.89);
        let ground = [
            Vector3::new(4.0, 2.0, 0.0),
            Vector3::new(6.0, 2.0, 0.0),
            Vector3::new(6.0, 6.0, 0.0),
            Vector3::new(4.0, 6.0, 0.0),
        ];
        down_hf.rasterize_triangle(ground[0], ground[1], ground[2], true, false, 1.0);
        down_hf.rasterize_triangle(ground[0], ground[2], ground[3], true, false, 1.0);

        let down_tile = down_hf.build_nav_tile();
        let mut checked_down_edge = false;
        for q in &down_tile.quads {
            if q.max_x <= 4.1 {
                for edge in &q.neighbors {
                    let dst = &down_tile.quads[edge.target_quad as usize];
                    if dst.min_x >= 3.9 {
                        checked_down_edge = true;
                        for pt in [edge.portal_left, edge.portal_right] {
                            let drop = q.sample_z(pt.x, pt.y) - dst.sample_z(pt.x, pt.y);
                            assert!(
                                drop <= NAV_STEP_DOWN_MAX_M + 0.15,
                                "clipped stair-to-ground portal endpoint must stay below NAV_STEP_DOWN_MAX_M / EdgeProtection drop (got {drop:.2}m): {edge:?}"
                            );
                        }
                    }
                }
            }
        }
        assert!(
            checked_down_edge,
            "expected at least one stair-to-ground edge"
        );
    }

    #[test]
    fn flat_ground_erodes_flank_beside_rising_staircase_while_preserving_bottom_entry() {
        // Flat outdoor courtyard (`z = 0.0`, `x in [0, 12], y in [0, 10]`) with an exterior wooden
        // staircase (`x in [4.0, 10.0], y in [4.2, 6.0], z: 0.0 -> 3.6`, slope 0.6m/m, normal_z ~ 0.857).
        // Ground spans hugging the elevated south flank (`x = 6.0`, stair `z = 1.2m` above ground)
        // must erode so ground routes stay clear of the stair side, while the bottom entry at
        // `x = 4.0` remains connected all the way to the upper stair.
        let cs = OUTDOOR_BUILDING_VOXEL_CS;
        let width = (12.0_f32 / cs).ceil() as usize;
        let height = (10.0_f32 / cs).ceil() as usize;
        let mut hf = MultiSpanHeightfield::new(0.0, 0.0, width, height, cs);

        let g0 = Vector3::new(0.0, 0.0, 0.0);
        let g1 = Vector3::new(12.0, 0.0, 0.0);
        let g2 = Vector3::new(12.0, 10.0, 0.0);
        let g3 = Vector3::new(0.0, 10.0, 0.0);
        hf.rasterize_triangle(g0, g1, g2, true, false, 1.0);
        hf.rasterize_triangle(g0, g2, g3, true, false, 1.0);

        let s0 = Vector3::new(4.0, 4.2, 0.0);
        let s1 = Vector3::new(10.0, 4.2, 3.6);
        let s2 = Vector3::new(10.0, 6.0, 3.6);
        let s3 = Vector3::new(4.0, 6.0, 0.0);
        hf.rasterize_triangle(s0, s1, s2, true, false, 0.857);
        hf.rasterize_triangle(s0, s2, s3, true, false, 0.857);

        let tile = hf.build_nav_tile();
        // Ground immediately touching the elevated stair flank at `(5.85, 4.05)` (where the stair
        // rises `~1.1m` above ground) must be eroded away.
        assert!(
            !tile.quads.iter().any(|q| {
                q.min_x <= 5.85
                    && q.max_x >= 5.85
                    && q.min_y <= 4.05
                    && q.max_y >= 4.05
                    && q.sample_z(5.85, 4.05) < 0.3
            }),
            "ground voxel hugging the elevated stair flank must be eroded"
        );

        // Bottom entry (`x = 2.0, y = 5.1, z = 0.0`) must still reach the upper stair (`x = 8.5, y = 5.1, z ~ 2.7`).
        let start = tile
            .quads
            .iter()
            .position(|q| q.dist_xy(2.0, 5.1) < 0.3 && q.sample_z(2.0, 5.1) < 0.3)
            .expect("ground approach quad") as u16;
        let goal = tile
            .quads
            .iter()
            .position(|q| q.dist_xy(8.5, 5.1) < 0.4 && q.sample_z(8.5, 5.1) > 2.2)
            .expect("upper stair quad") as u16;
        let mut visited = HashSet::from([start]);
        let mut queue = std::collections::VecDeque::from([start]);
        let mut reached = false;
        while let Some(cur) = queue.pop_front() {
            if cur == goal {
                reached = true;
                break;
            }
            for e in &tile.quads[cur as usize].neighbors {
                if visited.insert(e.target_quad) {
                    queue.push_back(e.target_quad);
                }
            }
        }
        assert!(
            reached,
            "eroding elevated stair flanks must not disconnect bottom-of-stair entry"
        );
    }

    #[test]
    fn portal_seal_preserves_doorstep_under_lintel_and_walkable_balcony_above() {
        // Flat outdoor terrain `x in [0, 8], y in [0, 8], z = 0.0`, with a `BuildingShell` wall
        // along `x = 4.0` having a doorway opening `y in [3.0, 5.0], z in [0.0, 3.0]`, capped by:
        // 1. A `BuildingShell` lintel wall `[3.0, 5.0]` directly atop the doorway at `x = 4.0`, and
        // 2. A walkable 2nd-floor balcony slab at `z = 3.0` spanning `x in [3.0, 5.0], y in [3.0, 5.0]`.
        let cs = OUTDOOR_BUILDING_VOXEL_CS;
        let width = (8.0_f32 / cs).ceil() as usize;
        let height = (8.0_f32 / cs).ceil() as usize;
        let mut hf = MultiSpanHeightfield::new(0.0, 0.0, width, height, cs);

        // Ground terrain z = 0.0
        hf.rasterize_triangle(
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(8.0, 0.0, 0.0),
            Vector3::new(8.0, 8.0, 0.0),
            true,
            false,
            1.0,
        );
        hf.rasterize_triangle(
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(8.0, 8.0, 0.0),
            Vector3::new(0.0, 8.0, 0.0),
            true,
            false,
            1.0,
        );
        // Side jamb walls y in [0, 3] and [5, 8], z in [0, 5] at x = 4.0
        for (y0, y1) in [(0.0_f32, 3.0_f32), (5.0_f32, 8.0_f32)] {
            hf.rasterize_triangle(
                Vector3::new(4.0, y0, 0.0),
                Vector3::new(4.0, y1, 0.0),
                Vector3::new(4.0, y1, 5.0),
                false,
                false,
                0.0,
            );
            hf.rasterize_triangle(
                Vector3::new(4.0, y0, 0.0),
                Vector3::new(4.0, y1, 5.0),
                Vector3::new(4.0, y0, 5.0),
                false,
                false,
                0.0,
            );
        }
        // Overhead BuildingShell lintel wall directly atop the doorway at x = 4.0, y in [3, 5], z in [3.0, 5.0]
        hf.rasterize_triangle(
            Vector3::new(4.0, 3.0, 3.0),
            Vector3::new(4.0, 5.0, 3.0),
            Vector3::new(4.0, 5.0, 5.0),
            false,
            false,
            0.0,
        );
        hf.rasterize_triangle(
            Vector3::new(4.0, 3.0, 3.0),
            Vector3::new(4.0, 5.0, 5.0),
            Vector3::new(4.0, 3.0, 5.0),
            false,
            false,
            0.0,
        );
        // Walkable 2nd-floor balcony at z = 3.0 directly above a second doorway at y in [6, 7] (wait:
        // place balcony on x in [3.0, 5.0], y in [3.0, 5.0] slightly higher at z = 3.1 above a 3.0m
        // portal seal — with lintel above at z = [5.0, 6.0] or test balcony directly touching z = 3.0).
        // Test the lintel case on the first tile, and the touching walkable balcony on a second tile.
        hf.rasterize_portal_seal(&[
            Vector3::new(4.0, 3.0, 0.0),
            Vector3::new(4.0, 5.0, 0.0),
            Vector3::new(4.0, 5.0, 3.0),
            Vector3::new(4.0, 3.0, 3.0),
        ]);
        let tile = hf.build_nav_tile();
        // Exterior doorstep immediately in front of the doorway (`x = 3.75, y = 4.0, z = 0.0`)
        // must survive even with a BuildingShell lintel wall sitting directly atop the portal seal.
        assert!(
            tile.quads.iter().any(|q| {
                q.min_x <= 3.75
                    && q.max_x >= 3.75
                    && q.min_y <= 4.0
                    && q.max_y >= 4.0
                    && q.sample_z(3.75, 4.0) < 0.3
            }),
            "exterior doorstep under BuildingShell lintel wall must not erode"
        );
        // Side wall exterior (`x = 3.75, y = 1.5`) must still erode against the solid jamb wall.
        assert!(
            !tile.quads.iter().any(|q| {
                q.min_x <= 3.75
                    && q.max_x >= 3.75
                    && q.min_y <= 1.5
                    && q.max_y >= 1.5
                    && q.sample_z(3.75, 1.5) < 0.3
            }),
            "exterior ground touching solid side jamb wall must still erode"
        );

        // Second check: a walkable 2nd-floor balcony at z = 3.0 directly atop a `[0.0, 3.0]`
        // doorway portal seal must remain walkable.
        let mut hf2 = MultiSpanHeightfield::new(0.0, 0.0, width, height, cs);
        hf2.rasterize_triangle(
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(8.0, 0.0, 0.0),
            Vector3::new(8.0, 8.0, 0.0),
            true,
            false,
            1.0,
        );
        hf2.rasterize_triangle(
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(8.0, 8.0, 0.0),
            Vector3::new(0.0, 8.0, 0.0),
            true,
            false,
            1.0,
        );
        hf2.rasterize_triangle(
            Vector3::new(2.0, 2.0, 3.0),
            Vector3::new(6.0, 2.0, 3.0),
            Vector3::new(6.0, 6.0, 3.0),
            true,
            false,
            1.0,
        );
        hf2.rasterize_triangle(
            Vector3::new(2.0, 2.0, 3.0),
            Vector3::new(6.0, 6.0, 3.0),
            Vector3::new(2.0, 6.0, 3.0),
            true,
            false,
            1.0,
        );
        hf2.rasterize_portal_seal(&[
            Vector3::new(4.0, 3.0, 0.0),
            Vector3::new(4.0, 5.0, 0.0),
            Vector3::new(4.0, 5.0, 3.0),
            Vector3::new(4.0, 3.0, 3.0),
        ]);
        let tile2 = hf2.build_nav_tile();
        assert!(
            tile2.quads.iter().any(|q| {
                q.min_x <= 4.05
                    && q.max_x >= 4.05
                    && q.min_y <= 4.0
                    && q.max_y >= 4.0
                    && q.sample_z(4.05, 4.0) >= 2.8
            }),
            "walkable 2nd-floor balcony touching the top of a doorway portal seal must stay walkable"
        );
    }

    #[test]
    fn waist_high_flat_topped_balcony_railing_and_post_erode_adjacent_floor() {
        // Reproduces Asheron's Castle 2F balcony (`0xD5990040`, `z = 10.0`): a 1.0m-tall wooden
        // railing + newel post (`z = 10.0..11.0`, flat `normal.z = 1.0` top cap)
        // guards the stairwell edge `y in [2.0, 2.25]` for `x <= 4.1`, leaving a 1.75m open stair
        // entry at `x in [4.25, 6.0]`. Adjacent balcony floor voxels (`z = 10.0`) must erode 1
        // voxel clear of the post instead of letting funnel corners scrape the post at 0m.
        let cs = OUTDOOR_BUILDING_VOXEL_CS;
        let mut hf = MultiSpanHeightfield::new(0.0, 0.0, 26, 20, cs);
        let raster_flat =
            |hf: &mut MultiSpanHeightfield, x0: f32, y0: f32, x1: f32, y1: f32, z: f32| {
                hf.rasterize_triangle(
                    Vector3::new(x0, y0, z),
                    Vector3::new(x1, y0, z),
                    Vector3::new(x1, y1, z),
                    true,
                    false,
                    1.0,
                );
                hf.rasterize_triangle(
                    Vector3::new(x0, y0, z),
                    Vector3::new(x1, y1, z),
                    Vector3::new(x0, y1, z),
                    true,
                    false,
                    1.0,
                );
            };
        // Balcony deck at z = 10.0 spanning [0.0, 7.5] x [0.0, 5.7].
        raster_flat(&mut hf, 0.0, 0.0, 7.5, 5.7, 10.0);
        // 1.0m-tall flat-topped railing + end newel post (`x in [0.0, 4.1], y in [2.0, 2.25], z = 11.0`).
        raster_flat(&mut hf, 0.0, 2.0, 4.1, 2.25, 11.0);
        hf.rasterize_triangle(
            Vector3::new(4.1, 2.0, 10.0),
            Vector3::new(4.1, 2.25, 10.0),
            Vector3::new(4.1, 2.25, 11.0),
            false,
            false,
            0.0,
        );
        hf.rasterize_triangle(
            Vector3::new(4.1, 2.0, 10.0),
            Vector3::new(4.1, 2.25, 11.0),
            Vector3::new(4.1, 2.0, 11.0),
            false,
            false,
            0.0,
        );

        let tile = hf.build_nav_tile();
        // Both ring-1 (`x = 4.35`) and ring-2 (`x = 4.60`) floor voxels next to the post must
        // erode on fine 0.30m building tiles so SSFA corners keep >= 0.45m clearance from the post.
        for probe_x in [4.35_f32, 4.60] {
            assert!(
                !tile.quads.iter().any(|q| {
                    q.min_x <= probe_x
                        && q.max_x >= probe_x
                        && q.min_y <= 2.25
                        && q.max_y >= 2.25
                        && (q.sample_z(probe_x, 2.25) - 10.0).abs() < 0.3
                }),
                "balcony floor at x={probe_x} next to a 1.0m-tall flat-topped newel post must erode"
            );
        }
        // Open stair entry centerline east of the post (`x = 5.10, y = 2.25, z = 10.0`) stays walkable.
        assert!(
            tile.quads.iter().any(|q| {
                q.min_x <= 5.10
                    && q.max_x >= 5.10
                    && q.min_y <= 2.25
                    && q.max_y >= 2.25
                    && (q.sample_z(5.10, 2.25) - 10.0).abs() < 0.3
            }),
            "open balcony stair entry centerline east of the newel post must stay walkable"
        );
    }
}
