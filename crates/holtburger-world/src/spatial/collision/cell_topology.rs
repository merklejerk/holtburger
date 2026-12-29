//! Indoor cell portal traversal classification over a resident [`CollisionScene`].
//!
//! Combines authored portal aperture geometry with downward floor-continuity probing to classify
//! each indoor doorway or floor/ceiling opening as walkable, a drop-off, a pit-to-ledge landing,
//! or non-traversable.

use std::collections::HashMap;

use holtburger_common::{Guid, Vector3};
use serde::{Deserialize, Serialize};

use super::{
    CellPortalTopology, CellTopology, CollisionQueryPolicy, CollisionScene,
    PhysicalCollisionFilter, SpatialMembership, StaticSurfaceRayRequest, landblock_key,
    volume_reaches,
};
use crate::{RETAIL_GROUNDED_STEP_DOWN_M, RETAIL_GROUNDED_STEP_UP_M, RETAIL_WALKABLE_NORMAL_Z};

/// Minimum portal aperture height (meters) to classify as a vertical doorway.
/// Set half a heightfield voxel (`0.05m`) below `navmesh`'s `AGENT_HEADROOM_M` (`1.60m`) to admit
/// authored low doorways such as Gharu'ndim tents (`1.60-1.75m`) and stone fort archways (`1.79m`)
/// without rejecting borderline apertures due to vertex rounding.
const WALKABLE_PORTAL_MIN_HEIGHT: f32 = 1.55;
/// Maximum portal aperture height (meters) to classify as a horizontal floor/ceiling opening.
const HORIZONTAL_PORTAL_MAX_HEIGHT: f32 = 0.05;
/// Maximum Z offset (meters) above the owning cell origin for a horizontal floor opening.
const HORIZONTAL_FLOOR_MAX_OFFSET: f32 = 0.5;
/// Minimum horizontal aperture span (meters) to classify as a traversable doorway or drop opening.
const WALKABLE_PORTAL_MIN_WIDTH: f32 = 0.8;
/// Horizontal offset (meters) on either side of a vertical portal for floor-continuity probing.
const PORTAL_FLOOR_PROBE_OFFSET: f32 = 0.4;
/// Shorter probe offsets (meters) used when `PORTAL_FLOOR_PROBE_OFFSET` misses or overshoots a
/// thin doorway vestibule (for example, a 0.4m-deep archway cell).
const THIN_PORTAL_FLOOR_PROBE_OFFSETS: [f32; 2] = [0.15, 0.05];
/// Maximum downward floor probe distance (meters) when classifying vertical/horizontal portals
/// (shared with `PathRequest::MAX_DROP_HEIGHT_M` so topology and pathfinding stay aligned).
const MAX_PORTAL_DROP_PROBE_DISTANCE: f32 = super::navmesh::PathRequest::MAX_DROP_HEIGHT_M;
/// Minimum upward normal Z component required for a probed surface to count as a floor/ramp.
const MIN_FLOOR_PROBE_NORMAL_Z: f32 = 0.1;
/// Minimum upward normal Z component for a walkable retail ramp/staircase surface (~53 deg).
const MIN_WALKABLE_RAMP_NORMAL_Z: f32 = 0.6;
/// Upper bound on normal Z to distinguish an angled ramp/staircase from a flat horizontal floor.
const MAX_SLOPED_RAMP_NORMAL_Z: f32 = 0.985;
/// Maximum uphill Z rise across the `2 * PORTAL_FLOOR_PROBE_OFFSET` span on a continuous walkable
/// staircase/ramp (e.g. a 45 deg staircase rises ~0.8m across 0.8m plus tread step margin).
const MAX_STAIR_PORTAL_RISE: f32 = 1.35;
/// Maximum depth below a horizontal or angled stairwell portal's `min_z` where a continuous
/// walkable staircase surface still bridges the two cells.
const STAIR_PORTAL_HEADROOM_DEPTH: f32 = 2.5;
/// Horizontal inset (meters) from a horizontal portal's perimeter edges when probing for
/// wall-hugging staircases/ramps around open pit apertures.
const HORIZONTAL_PORTAL_EDGE_PROBE_INSET: f32 = 0.85;
/// Vertical lift above portal `min_z` for doorway `floor_center` waypoints.
const PORTAL_FLOOR_CENTER_LIFT: f32 = 0.15;
/// Horizontal width threshold (meters) above which vertical portals probe a 5-point strip across
/// their aperture to locate narrow bridges or off-center ramps.
const WIDE_PORTAL_STRIP_THRESHOLD: f32 = 3.0;
/// Vertical height threshold (meters) above which vertical portals also probe from near `max_z`
/// to locate elevated bridge decks spanning deeper pits.
const TALL_PORTAL_SPLIT_THRESHOLD: f32 = 3.0;
/// Sphere radius (meters) used to verify horizontal static clearance across vertical portals
/// (matches retail body width closely enough to clear narrow 0.8m doorways and 53 deg ramps while
/// detecting floor-to-ceiling static grates, portcullises, bars, and physics-capped windows).
const PORTAL_PASSAGE_CLEARANCE_RADIUS: f32 = 0.28;
/// Lower waist-height lift (meters) above the floor for horizontal portal passage sweeps.
const PORTAL_PASSAGE_WAIST_LIFT: f32 = 0.65;
/// Upper chest-height lift (meters) above the floor for horizontal portal passage sweeps.
const PORTAL_PASSAGE_CHEST_LIFT: f32 = 1.25;
/// Margin below portal `max_z` so upper passage sweeps do not graze low 1.8m doorway lintels.
const PORTAL_PASSAGE_HEAD_MARGIN: f32 = 0.35;

/// How a grounded actor can traverse an indoor cell portal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum PortalTraversalKind {
    /// Continuous floor within step-up/step-down tolerance; `steer (move-to)` can walk across.
    Walk,
    /// Open aperture with a vertical drop deeper than step-down height; retail edge protection
    /// blocks walking off it, so callers must use `jump-to` or choose an alternate `walk` route.
    Drop,
    /// Full doorway-sized open aperture leading from a pit/chasm onto a higher walkable far ledge
    /// (cannot be walked up from the pit floor, but identifies jumpable indoor chasm landings when
    /// paired with a `"drop"` edge on the opposite side).
    Ledge,
    /// Non-traversable opening (window, narrow transom sliver, ceiling shaft, or high ledge).
    None,
}

/// One indoor cell portal annotated with derived aperture dimensions and traversal classification.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifiedCellPortal {
    /// Target indoor EnvCell GUID in the same landblock, or `None` when `is_outdoor` is `true`.
    pub other_cell_id: Option<Guid>,
    /// True when this doorway exits to the outdoor landblock surface.
    pub is_outdoor: bool,
    /// Geometric centroid of the portal aperture polygon in landblock-local coordinates.
    pub center: Vector3,
    /// Walkable threshold point projected onto the doorway sill or resolved bridge/ramp surface.
    pub floor_center: Vector3,
    /// Minimum Z elevation among the portal aperture vertices (sill elevation).
    pub min_z: f32,
    /// Vertical height span (`max_z - min_z`) of the portal aperture in meters.
    pub height: f32,
    /// Maximum horizontal width span of the portal aperture in meters.
    pub width: f32,
    /// True strictly when `traversal == PortalTraversalKind::Walk`.
    pub walkable: bool,
    /// Derived traversal classification combining aperture dimensions with floor probing.
    pub traversal: PortalTraversalKind,
    /// Downward vertical drop distance in meters when `traversal == PortalTraversalKind::Drop`.
    pub drop_height: Option<f32>,
    /// Unit horizontal XY vector pointing from the outdoor threshold into this indoor cell when
    /// `is_outdoor` is `true` and the portal is not purely vertical.
    pub inward_normal: Option<Vector3>,
    /// Ordered doorway polygon corners in landblock-local coordinates.
    pub vertices: Vec<Vector3>,
}

/// One indoor EnvCell's origin, visibility links, and classified doorway portals.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifiedCellTopology {
    /// Full indoor EnvCell GUID.
    pub cell_id: Guid,
    /// Cell placement origin in landblock-local coordinates.
    pub origin: Vector3,
    /// Verified walkable interior floor point inside this cell (`None` for floorless air/shaft
    /// cells or when no collision scene is attached). Guaranteed to sit on a walkable floor inside
    /// `cell_id` with body clearance (unlike `origin`, which can lie in solid rock on curved cave
    /// elbows, mid-air over pits, or outside thin doorway archways).
    pub floor_point: Option<Vector3>,
    /// Whether this indoor cell is flagged as visible from outdoors.
    pub seen_outside: bool,
    /// Directed potentially visible indoor cells in the same landblock.
    pub visible_cells: Vec<Guid>,
    /// Doorway portals annotated with traversal classification and threshold centers.
    pub portals: Vec<ClassifiedCellPortal>,
}

/// Sampled floor elevation, surface slope, and resident cell returned by a static downward probe.
#[derive(Debug, Clone, Copy)]
struct FloorProbeSample {
    z: f32,
    normal_z: f32,
    cell_id: Option<Guid>,
}

fn is_walkable_sloped_ramp(sample: FloorProbeSample) -> bool {
    sample.normal_z >= MIN_WALKABLE_RAMP_NORMAL_Z && sample.normal_z < MAX_SLOPED_RAMP_NORMAL_Z
}

/// Computes the 2D unit outward normal and endpoints of a vertical portal's widest horizontal span,
/// oriented by the portal's authoritative `outward_normal` when horizontal, falling back to
/// `other_origin - from_origin` (or `center - from_origin` when cells share an origin).
fn portal_span_and_normal_2d(
    vertices: &[Vector3],
    outward_normal: Vector3,
    from_origin: Vector3,
    other_origin: Option<Vector3>,
    center: Vector3,
) -> Option<(f32, f32, Vector3, Vector3, f32)> {
    let mut best_a = Vector3::default();
    let mut best_b = Vector3::default();
    let mut best_dx = 0.0_f32;
    let mut best_dy = 0.0_f32;
    let mut best_len_sq = 0.0_f32;
    for (i, a) in vertices.iter().enumerate() {
        for b in &vertices[i + 1..] {
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let len_sq = dx * dx + dy * dy;
            if len_sq > best_len_sq {
                best_len_sq = len_sq;
                best_a = *a;
                best_b = *b;
                best_dx = dx;
                best_dy = dy;
            }
        }
    }
    let len = best_len_sq.sqrt();
    if len <= 1e-4 {
        return None;
    }
    let mut nx = -best_dy / len;
    let mut ny = best_dx / len;
    let ref_vec = if outward_normal.x.hypot(outward_normal.y) > 1e-4 {
        (outward_normal.x, outward_normal.y)
    } else {
        match other_origin {
            Some(other) => {
                let ox = other.x - from_origin.x;
                let oy = other.y - from_origin.y;
                if ox * ox + oy * oy > 1e-4 {
                    (ox, oy)
                } else {
                    (center.x - from_origin.x, center.y - from_origin.y)
                }
            }
            None => (center.x - from_origin.x, center.y - from_origin.y),
        }
    };
    if ref_vec.0 * nx + ref_vec.1 * ny < 0.0 {
        nx = -nx;
        ny = -ny;
    }
    Some((nx, ny, best_a, best_b, len))
}

fn probe_scene_floor_z(
    scene: &CollisionScene,
    cell_id: Guid,
    x: f32,
    y: f32,
    start_z: f32,
) -> Option<FloorProbeSample> {
    let anchor = landblock_key(cell_id);
    let previous_cell =
        ((cell_id.0 & 0xffff) >= 0x0100 && (cell_id.0 & 0xffff) != 0xffff).then_some(cell_id);
    let req = StaticSurfaceRayRequest {
        anchor,
        start: Vector3::new(x, y, start_z),
        direction: Vector3::new(0.0, 0.0, -1.0),
        maximum_distance: MAX_PORTAL_DROP_PROBE_DISTANCE,
        previous_cell,
        filter: PhysicalCollisionFilter::ALL,
    };
    let hit = scene
        .cast_static_surface_ray_with_policy(req, CollisionQueryPolicy::AllowUncoveredQuery)
        .ok()?
        .value?;
    if hit.normal.z < MIN_FLOOR_PROBE_NORMAL_Z {
        return None;
    }
    Some(FloorProbeSample {
        z: hit.point.z,
        normal_z: hit.normal.z,
        cell_id: hit.placement.committed_cell(),
    })
}

impl CollisionScene {
    /// Projects resident indoor cell connectivity for one landblock with derived doorway
    /// walkability, drop-off classification, and floor-projected threshold centers.
    pub fn classified_cell_topology(&self, landblock: Guid) -> Option<Vec<ClassifiedCellTopology>> {
        let cells = self.resident_cell_topology(landblock)?;
        Some(classify_cell_topology(cells, Some(self)))
    }
}

/// Classifies raw resident cell topology into doorway walkability, drop-off classification, and
/// floor-projected threshold centers using optional downward floor probes and horizontal static
/// passage sweeps against `scene`.
pub fn classify_cell_topology(
    cells: Vec<CellTopology>,
    scene: Option<&CollisionScene>,
) -> Vec<ClassifiedCellTopology> {
    let mut classified = classify_cell_topology_with_probes(
        cells,
        |cell_id, x, y, start_z| scene.and_then(|s| probe_scene_floor_z(s, cell_id, x, y, start_z)),
        |cell_id, x, y, z, sample_cell_id| match scene {
            None => sample_cell_id == Some(cell_id),
            Some(s) => {
                let anchor = landblock_key(cell_id);
                let inside_volume = sample_cell_id == Some(cell_id)
                    || s.landblock_asset(anchor)
                        .and_then(|asset| {
                            asset
                                .static_geometry
                                .cell_volume((cell_id.0 & 0xffff) as u16)
                        })
                        .is_some_and(|vol| volume_reaches(vol, Vector3::new(x, y, z + 0.05), 0.0));
                if !inside_volume {
                    return false;
                }
                let membership = SpatialMembership::interior(cell_id);
                !s.has_static_collider_contact(
                    anchor,
                    &membership,
                    Vector3::new(x, y, z + 0.65),
                    0.35,
                )
            }
        },
        |from_cell_id, start, end| match scene {
            None => true,
            Some(s) => {
                let anchor = landblock_key(from_cell_id);
                let membership = SpatialMembership::interior(from_cell_id);
                !s.has_static_collider_contact(
                    anchor,
                    &membership,
                    start,
                    PORTAL_PASSAGE_CLEARANCE_RADIUS,
                ) && s.is_static_sphere_sweep_clear(
                    anchor,
                    Some(from_cell_id),
                    start,
                    end,
                    PORTAL_PASSAGE_CLEARANCE_RADIUS,
                )
            }
        },
    );
    // Final fallback for shaft/vault cells whose walkable ledge sits along the cell perimeter
    // (away from `origin` and horizontal portal inward probes): scan upward BSP polygons directly.
    if let Some(scene) = scene {
        for cell in &mut classified {
            if cell.floor_point.is_none() {
                cell.floor_point = scene.best_cell_ledge_floor_point(cell.cell_id, cell.origin);
            }
        }
    }
    classified
}

#[cfg(test)]
fn classify_cell_topology_with_probe<F>(
    cells: Vec<CellTopology>,
    probe_floor: F,
) -> Vec<ClassifiedCellTopology>
where
    F: FnMut(Guid, f32, f32, f32) -> Option<FloorProbeSample>,
{
    classify_cell_topology_with_probes(
        cells,
        probe_floor,
        |cell_id, _x, _y, _z, sample_cell_id| sample_cell_id == Some(cell_id),
        |_from_cell_id, _start, _end| true,
    )
}

/// Vertical headroom threshold (meters) below which a vertical portal queries stacked coplanar
/// and ceiling-portal neighbors in the same landblock to recover full physical opening height.
pub(super) const STACKED_PORTAL_HEADROOM_TRIGGER_M: f32 = 1.65;
/// Horizontal XY tolerance (meters) when matching vertically stacked portal seams.
pub(super) const STACKED_PORTAL_XY_EPS: f32 = 0.08;
/// Vertical Z tolerance (meters) when matching touching stacked portal edges or ceiling portals.
pub(super) const STACKED_PORTAL_Z_TOUCH_EPS: f32 = 0.08;
/// Minimum upward Z advance (meters) required to accept a stacked portal step in the fixpoint loop.
const STACKED_PORTAL_Z_ADVANCE_EPS: f32 = 0.02;

/// Lightweight landblock-local portal summary used to resolve effective vertical headroom across
/// vertically split BSP doorway stacks (shared by `cell_topology` and `navmesh`).
#[derive(Debug, Clone, Copy)]
pub(super) struct StackedPortalSummary {
    pub from_cell: u16,
    /// Target indoor cell selector, or `None` for an outdoor-facing portal.
    pub target_cell: Option<u16>,
    pub min_z: f32,
    pub max_z: f32,
    /// XY bounding box of vertices along the bottom edge (`z <= min_z + Z_TOUCH_EPS`).
    pub bottom_min_xy: (f32, f32),
    pub bottom_max_xy: (f32, f32),
    /// XY bounding box of vertices along the top edge (`z >= max_z - Z_TOUCH_EPS`).
    pub top_min_xy: (f32, f32),
    pub top_max_xy: (f32, f32),
}

impl StackedPortalSummary {
    pub(super) fn from_vertices(
        from_cell: u16,
        target_cell: Option<u16>,
        vertices: &[Vector3],
    ) -> Option<Self> {
        Self::from_points(from_cell, target_cell, vertices.iter().copied())
    }

    /// Zero-allocation constructor over any cloneable stream of landblock-local portal vertices.
    pub(super) fn from_points<I>(
        from_cell: u16,
        target_cell: Option<u16>,
        points: I,
    ) -> Option<Self>
    where
        I: Iterator<Item = Vector3> + Clone,
    {
        let mut count = 0usize;
        let mut min_z = f32::INFINITY;
        let mut max_z = f32::NEG_INFINITY;
        let mut all_min_x = f32::INFINITY;
        let mut all_min_y = f32::INFINITY;
        let mut all_max_x = f32::NEG_INFINITY;
        let mut all_max_y = f32::NEG_INFINITY;
        for v in points.clone() {
            count += 1;
            min_z = min_z.min(v.z);
            max_z = max_z.max(v.z);
            all_min_x = all_min_x.min(v.x);
            all_min_y = all_min_y.min(v.y);
            all_max_x = all_max_x.max(v.x);
            all_max_y = all_max_y.max(v.y);
        }
        if count < 3 || !min_z.is_finite() || !max_z.is_finite() {
            return None;
        }
        let mut b_min_x = f32::INFINITY;
        let mut b_min_y = f32::INFINITY;
        let mut b_max_x = f32::NEG_INFINITY;
        let mut b_max_y = f32::NEG_INFINITY;
        let mut t_min_x = f32::INFINITY;
        let mut t_min_y = f32::INFINITY;
        let mut t_max_x = f32::NEG_INFINITY;
        let mut t_max_y = f32::NEG_INFINITY;
        for v in points {
            if v.z <= min_z + STACKED_PORTAL_Z_TOUCH_EPS {
                b_min_x = b_min_x.min(v.x);
                b_min_y = b_min_y.min(v.y);
                b_max_x = b_max_x.max(v.x);
                b_max_y = b_max_y.max(v.y);
            }
            if v.z >= max_z - STACKED_PORTAL_Z_TOUCH_EPS {
                t_min_x = t_min_x.min(v.x);
                t_min_y = t_min_y.min(v.y);
                t_max_x = t_max_x.max(v.x);
                t_max_y = t_max_y.max(v.y);
            }
        }
        let (bottom_min_xy, bottom_max_xy) = if b_min_x.is_finite() {
            ((b_min_x, b_min_y), (b_max_x, b_max_y))
        } else {
            ((all_min_x, all_min_y), (all_max_x, all_max_y))
        };
        let (top_min_xy, top_max_xy) = if t_min_x.is_finite() {
            ((t_min_x, t_min_y), (t_max_x, t_max_y))
        } else {
            ((all_min_x, all_min_y), (all_max_x, all_max_y))
        };
        Some(Self {
            from_cell,
            target_cell,
            min_z,
            max_z,
            bottom_min_xy,
            bottom_max_xy,
            top_min_xy,
            top_max_xy,
        })
    }

    pub(super) fn is_horizontal(&self) -> bool {
        (self.max_z - self.min_z) <= HORIZONTAL_PORTAL_MAX_HEIGHT
    }

    pub(super) fn height(&self) -> f32 {
        (self.max_z - self.min_z).max(0.0)
    }

    pub(super) fn merge_with(&mut self, other: Self) {
        if other.min_z < self.min_z - STACKED_PORTAL_Z_TOUCH_EPS {
            self.min_z = other.min_z;
            self.bottom_min_xy = other.bottom_min_xy;
            self.bottom_max_xy = other.bottom_max_xy;
        } else if (other.min_z - self.min_z).abs() <= STACKED_PORTAL_Z_TOUCH_EPS {
            self.min_z = self.min_z.min(other.min_z);
            self.bottom_min_xy = (
                self.bottom_min_xy.0.min(other.bottom_min_xy.0),
                self.bottom_min_xy.1.min(other.bottom_min_xy.1),
            );
            self.bottom_max_xy = (
                self.bottom_max_xy.0.max(other.bottom_max_xy.0),
                self.bottom_max_xy.1.max(other.bottom_max_xy.1),
            );
        }
        if other.max_z > self.max_z + STACKED_PORTAL_Z_TOUCH_EPS {
            self.max_z = other.max_z;
            self.top_min_xy = other.top_min_xy;
            self.top_max_xy = other.top_max_xy;
        } else if (other.max_z - self.max_z).abs() <= STACKED_PORTAL_Z_TOUCH_EPS {
            self.max_z = self.max_z.max(other.max_z);
            self.top_min_xy = (
                self.top_min_xy.0.min(other.top_min_xy.0),
                self.top_min_xy.1.min(other.top_min_xy.1),
            );
            self.top_max_xy = (
                self.top_max_xy.0.max(other.top_max_xy.0),
                self.top_max_xy.1.max(other.top_max_xy.1),
            );
        }
    }
}

fn xy_seam_matches(
    a_min: (f32, f32),
    a_max: (f32, f32),
    b_min: (f32, f32),
    b_max: (f32, f32),
) -> bool {
    let a_in_b = a_min.0 >= b_min.0 - STACKED_PORTAL_XY_EPS
        && a_max.0 <= b_max.0 + STACKED_PORTAL_XY_EPS
        && a_min.1 >= b_min.1 - STACKED_PORTAL_XY_EPS
        && a_max.1 <= b_max.1 + STACKED_PORTAL_XY_EPS;
    let b_in_a = b_min.0 >= a_min.0 - STACKED_PORTAL_XY_EPS
        && b_max.0 <= a_max.0 + STACKED_PORTAL_XY_EPS
        && b_min.1 >= a_min.1 - STACKED_PORTAL_XY_EPS
        && b_max.1 <= a_max.1 + STACKED_PORTAL_XY_EPS;
    if !a_in_b && !b_in_a {
        return false;
    }
    let ox = (a_max.0.min(b_max.0) - a_min.0.max(b_min.0)).max(0.0);
    let oy = (a_max.1.min(b_max.1) - a_min.1.max(b_min.1)).max(0.0);
    ox.hypot(oy) >= WALKABLE_PORTAL_MIN_WIDTH - STACKED_PORTAL_XY_EPS
}

fn xy_boxes_overlap(
    a_min: (f32, f32),
    a_max: (f32, f32),
    b_min: (f32, f32),
    b_max: (f32, f32),
) -> bool {
    a_min.0 <= b_max.0 + STACKED_PORTAL_XY_EPS
        && b_min.0 <= a_max.0 + STACKED_PORTAL_XY_EPS
        && a_min.1 <= b_max.1 + STACKED_PORTAL_XY_EPS
        && b_min.1 <= a_max.1 + STACKED_PORTAL_XY_EPS
}

/// Resolves the effective top Z (`>= portal.max_z`) of a short vertical portal by climbing
/// vertically contiguous coplanar doorway slices across stacked cells in the same landblock:
///
/// - Outdoor-facing portals extend only through other outdoor-facing vertical portals whose
///   bottom edge meets the current top edge (`xy_seam_matches`).
/// - Indoor portals extend through coplanar indoor vertical portals (even targeting a different
///   stacked neighbor cell) AND through horizontal ceiling portals on either endpoint cell at
///   `cur_max_z` whose XY footprint overlaps the doorway top edge.
pub(super) fn resolve_stacked_vertical_portal_max_z(
    portal: &StackedPortalSummary,
    all_portals: &[StackedPortalSummary],
) -> f32 {
    if portal.is_horizontal() || portal.height() >= STACKED_PORTAL_HEADROOM_TRIGGER_M {
        return portal.max_z;
    }

    let mut cur_max_z = portal.max_z;
    let mut cur_top_min = portal.top_min_xy;
    let mut cur_top_max = portal.top_max_xy;
    let is_outdoor = portal.target_cell.is_none();

    // Track cells whose open vertical airspace we have climbed into via horizontal ceiling portals.
    let mut ceiling_cells: Vec<u16> = Vec::new();
    let mut active_cells: Vec<u16> = vec![portal.from_cell];
    if let Some(target) = portal.target_cell
        && target != portal.from_cell
    {
        active_cells.push(target);
    }

    // Bounded fixpoint loop (stacked archways are 2-6 layers tall).
    for _ in 0..8 {
        let mut advanced = false;

        // 1. Climb directly stacked coplanar vertical portal slices whose bottom edge touches `cur_max_z`.
        for cand in all_portals {
            if cand.is_horizontal()
                || cand.target_cell.is_none() != is_outdoor
                || (cand.min_z - cur_max_z).abs() > STACKED_PORTAL_Z_TOUCH_EPS
                || cand.max_z <= cur_max_z + STACKED_PORTAL_Z_ADVANCE_EPS
            {
                continue;
            }
            if !is_outdoor {
                let shares_endpoint = active_cells.contains(&cand.from_cell)
                    || cand.target_cell.is_some_and(|t| active_cells.contains(&t));
                if !shares_endpoint {
                    continue;
                }
            }
            if xy_seam_matches(
                cur_top_min,
                cur_top_max,
                cand.bottom_min_xy,
                cand.bottom_max_xy,
            ) {
                cur_max_z = cand.max_z;
                cur_top_min = cand.top_min_xy;
                cur_top_max = cand.top_max_xy;
                if !active_cells.contains(&cand.from_cell) {
                    active_cells.push(cand.from_cell);
                }
                if let Some(t) = cand.target_cell
                    && !active_cells.contains(&t)
                {
                    active_cells.push(t);
                }
                advanced = true;
            }
        }

        // 2. For indoor doorway slices whose upper airspace lives in a ceiling-stacked cell
        //    (e.g. a 1.0m threshold cell capped by a horizontal ceiling portal), climb through
        //    the horizontal ceiling portal into the upper cell's vertical span above this opening.
        if !is_outdoor {
            for cand in all_portals {
                if !cand.is_horizontal()
                    || !active_cells.contains(&cand.from_cell)
                    || (cand.max_z - cur_max_z).abs() > STACKED_PORTAL_Z_TOUCH_EPS
                {
                    continue;
                }
                let Some(upper_cell) = cand.target_cell else {
                    continue;
                };
                if ceiling_cells.contains(&upper_cell) {
                    continue;
                }
                if !xy_seam_matches(
                    cur_top_min,
                    cur_top_max,
                    cand.bottom_min_xy,
                    cand.bottom_max_xy,
                ) {
                    continue;
                }
                ceiling_cells.push(upper_cell);
                if !active_cells.contains(&upper_cell) {
                    active_cells.push(upper_cell);
                }
                // Advance `cur_max_z` to the highest portal in `upper_cell` overlapping this
                // ceiling opening's XY footprint so further ceiling portals chain upward without
                // picking up distant openings on the opposite side of a large room.
                let mut upper_top_z = cur_max_z;
                for upper_p in all_portals {
                    if upper_p.from_cell == upper_cell
                        && upper_p.max_z > upper_top_z
                        && xy_boxes_overlap(
                            cand.bottom_min_xy,
                            cand.bottom_max_xy,
                            upper_p.bottom_min_xy,
                            upper_p.bottom_max_xy,
                        )
                    {
                        upper_top_z = upper_p.max_z;
                    }
                }
                if upper_top_z > cur_max_z + STACKED_PORTAL_Z_ADVANCE_EPS {
                    cur_max_z = upper_top_z;
                    advanced = true;
                }
            }
        }

        if !advanced {
            break;
        }
    }

    cur_max_z
}

fn classify_cell_topology_with_probes<F, C, P>(
    cells: Vec<CellTopology>,
    mut probe_floor: F,
    mut valid_floor_point: C,
    mut passage_clear: P,
) -> Vec<ClassifiedCellTopology>
where
    F: FnMut(Guid, f32, f32, f32) -> Option<FloorProbeSample>,
    C: FnMut(Guid, f32, f32, f32, Option<Guid>) -> bool,
    P: FnMut(Guid, Vector3, Vector3) -> bool,
{
    struct CellSummary {
        origin: Vector3,
        /// Conservative lower Z bound (min of origin Z and all portal vertex Zs) used to detect
        /// floor probes that fell out of a floorless upper-air ceiling cell into a lower cell.
        min_z: f32,
        indoor_neighbors: Vec<Guid>,
    }

    let summaries: HashMap<Guid, CellSummary> = cells
        .iter()
        .map(|c| {
            let mut min_z = c.origin.z;
            let mut indoor_neighbors = Vec::with_capacity(c.portals.len());
            for p in &c.portals {
                if let Some(other) = p.other_cell_id {
                    indoor_neighbors.push(other);
                }
                for v in &p.vertices {
                    min_z = min_z.min(v.z);
                }
            }
            (
                c.cell_id,
                CellSummary {
                    origin: c.origin,
                    min_z,
                    indoor_neighbors,
                },
            )
        })
        .collect();
    let all_portal_summaries: Vec<StackedPortalSummary> = cells
        .iter()
        .flat_map(|cell| {
            let from_sel = (cell.cell_id.0 & 0xffff) as u16;
            cell.portals.iter().filter_map(move |p| {
                let target_sel = if p.is_outdoor {
                    None
                } else {
                    p.other_cell_id.map(|id| (id.0 & 0xffff) as u16)
                };
                StackedPortalSummary::from_vertices(from_sel, target_sel, &p.vertices)
            })
        })
        .collect();
    cells
        .into_iter()
        .map(|cell| {
            let from_cell_id = cell.cell_id;
            let from_origin = cell.origin;
            let from_summary = summaries.get(&from_cell_id);
            let from_cell_min_z = from_summary.map_or(from_origin.z, |s| s.min_z);
            let from_neighbors = from_summary.map_or(&[][..], |s| s.indoor_neighbors.as_slice());
            let mut cell_max_z = from_origin.z + 2.5;
            let merged_portals = merge_stacked_cell_portals(cell.portals);
            let mut raw_inward_xy: Vec<Option<(f32, f32)>> =
                Vec::with_capacity(merged_portals.len());
            for p in &merged_portals {
                for v in &p.vertices {
                    cell_max_z = cell_max_z.max(v.z);
                }
                let nx = -p.outward_normal.x;
                let ny = -p.outward_normal.y;
                let len = nx.hypot(ny);
                raw_inward_xy.push((len > 0.1).then_some((nx / len, ny / len)));
            }
            let portals: Vec<ClassifiedCellPortal> = merged_portals
                .into_iter()
                .map(|portal| {
                    let other_summary = portal.other_cell_id.and_then(|id| summaries.get(&id));
                    let other_origin = other_summary.map(|s| s.origin);
                    let other_cell_min_z = other_summary.map(|s| s.min_z);
                    let other_neighbors =
                        other_summary.map_or(&[][..], |s| s.indoor_neighbors.as_slice());
                    classify_cell_portal(
                        portal,
                        PortalEndpointContext {
                            from_cell_id,
                            from_origin,
                            from_cell_min_z,
                            other_origin,
                            other_cell_min_z,
                            from_neighbors,
                            other_neighbors,
                            all_portal_summaries: &all_portal_summaries,
                        },
                        &mut probe_floor,
                        &mut passage_clear,
                    )
                })
                .collect();
            let floor_point = resolve_cell_floor_point(
                from_cell_id,
                from_origin,
                cell_max_z,
                &portals,
                &raw_inward_xy,
                &mut probe_floor,
                &mut valid_floor_point,
            );
            ClassifiedCellTopology {
                cell_id: cell.cell_id,
                origin: cell.origin,
                floor_point,
                seen_outside: cell.seen_outside,
                visible_cells: cell.visible_cells,
                portals,
            }
        })
        .collect()
}

/// Merges vertically stacked coplanar doorway portal polygons sharing the same target cell and XY
/// footprint (e.g. a 2.8m doorway split horizontally into a 0.8m lower polygon and a 2.0m upper
/// polygon) so aperture height and sill classification see the full physical opening.
fn merge_stacked_cell_portals(mut portals: Vec<CellPortalTopology>) -> Vec<CellPortalTopology> {
    fn portal_bounds(p: &CellPortalTopology) -> Option<(Vector3, Vector3)> {
        if p.vertices.len() < 3 {
            return None;
        }
        let mut min = Vector3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
        let mut max = Vector3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        for &v in &p.vertices {
            min.x = min.x.min(v.x);
            min.y = min.y.min(v.y);
            min.z = min.z.min(v.z);
            max.x = max.x.max(v.x);
            max.y = max.y.max(v.y);
            max.z = max.z.max(v.z);
        }
        Some((min, max))
    }

    fn widest_xy_pair(vertices: &[Vector3]) -> (Vector3, Vector3) {
        let mut best_sq = -1.0_f32;
        let mut best = (vertices[0], vertices[0]);
        for (i, &a) in vertices.iter().enumerate() {
            for &b in &vertices[(i + 1)..] {
                let d_sq = (a.x - b.x).powi(2) + (a.y - b.y).powi(2);
                if d_sq > best_sq {
                    best_sq = d_sq;
                    best = (a, b);
                }
            }
        }
        best
    }

    let mut merged_any = true;
    while merged_any {
        merged_any = false;
        let mut i = 0;
        while i < portals.len() {
            let mut j = i + 1;
            while j < portals.len() {
                let can_merge = if portals[i].other_cell_id == portals[j].other_cell_id
                    && portals[i].is_outdoor == portals[j].is_outdoor
                    && portals[i].outward_normal.dot(&portals[j].outward_normal) >= 0.95
                    && let (Some((amin, amax)), Some((bmin, bmax))) =
                        (portal_bounds(&portals[i]), portal_bounds(&portals[j]))
                {
                    (amax.z - amin.z) > HORIZONTAL_PORTAL_MAX_HEIGHT
                        && (bmax.z - bmin.z) > HORIZONTAL_PORTAL_MAX_HEIGHT
                        && (amin.x - bmin.x).abs() <= STACKED_PORTAL_XY_EPS
                        && (amax.x - bmax.x).abs() <= STACKED_PORTAL_XY_EPS
                        && (amin.y - bmin.y).abs() <= STACKED_PORTAL_XY_EPS
                        && (amax.y - bmax.y).abs() <= STACKED_PORTAL_XY_EPS
                        && amax.z >= bmin.z - STACKED_PORTAL_Z_TOUCH_EPS
                        && bmax.z >= amin.z - STACKED_PORTAL_Z_TOUCH_EPS
                } else {
                    false
                };
                if can_merge {
                    let (amin, amax) = portal_bounds(&portals[i]).unwrap();
                    let (bmin, bmax) = portal_bounds(&portals[j]).unwrap();
                    let min_z = amin.z.min(bmin.z);
                    let max_z = amax.z.max(bmax.z);
                    let (p0, p1) = widest_xy_pair(&portals[i].vertices);
                    portals[i].vertices = vec![
                        Vector3::new(p0.x, p0.y, min_z),
                        Vector3::new(p1.x, p1.y, min_z),
                        Vector3::new(p1.x, p1.y, max_z),
                        Vector3::new(p0.x, p0.y, max_z),
                    ];
                    portals[i].center = Vector3::new(
                        0.5 * (p0.x + p1.x),
                        0.5 * (p0.y + p1.y),
                        0.5 * (min_z + max_z),
                    );
                    portals.remove(j);
                    merged_any = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
    }
    portals
}

fn resolve_cell_floor_point<F, C>(
    cell_id: Guid,
    origin: Vector3,
    cell_max_z: f32,
    portals: &[ClassifiedCellPortal],
    inward_xy: &[Option<(f32, f32)>],
    probe_floor: &mut F,
    valid_floor_point: &mut C,
) -> Option<Vector3>
where
    F: FnMut(Guid, f32, f32, f32) -> Option<FloorProbeSample>,
    C: FnMut(Guid, f32, f32, f32, Option<Guid>) -> bool,
{
    // Pre-compute walkable portal centroid and elevation ceiling so a decorative center dais or
    // pedestal (e.g. a 1.0m deposit pedestal dead-center on `origin` in a z=0 room) does not trap
    // `floor_point` on an unwalkable elevated island above all of the cell's doorways.
    let mut sum_x = 0.0_f32;
    let mut sum_y = 0.0_f32;
    let mut sum_z = 0.0_f32;
    let mut walk_count = 0usize;
    let mut walkable_portal_max_z = f32::NEG_INFINITY;
    for p in portals {
        if p.walkable {
            sum_x += p.floor_center.x;
            sum_y += p.floor_center.y;
            sum_z += p.floor_center.z;
            walk_count += 1;
            walkable_portal_max_z =
                walkable_portal_max_z.max(p.floor_center.z - PORTAL_FLOOR_CENTER_LIFT);
        }
    }
    let portal_floor_ceiling_z =
        (walk_count > 0).then_some(walkable_portal_max_z + RETAIL_GROUNDED_STEP_UP_M);
    let mut fallback_elevated: Option<Vector3> = None;

    let mut try_candidate = |x: f32, y: f32, ref_z: f32| -> Option<Vector3> {
        let primary_start_z = (ref_z + 2.0).min(cell_max_z - 0.1).max(ref_z + 0.5);
        let under_ceiling_z = (ref_z + 0.75).min(primary_start_z);
        let starts = [primary_start_z, under_ceiling_z];
        let count = if primary_start_z - under_ceiling_z > 0.25 {
            2
        } else {
            1
        };
        for &start_z in &starts[..count] {
            let Some(sample) = probe_floor(cell_id, x, y, start_z) else {
                continue;
            };
            if sample.normal_z < RETAIL_WALKABLE_NORMAL_Z {
                continue;
            }
            if !valid_floor_point(cell_id, x, y, sample.z, sample.cell_id) {
                continue;
            }
            let pt = Vector3::new(x, y, sample.z);
            if portal_floor_ceiling_z.is_some_and(|ceil| sample.z > ceil) {
                fallback_elevated.get_or_insert(pt);
                continue;
            }
            return Some(pt);
        }
        None
    };

    // 1. Fast path: `origin` is already on a clear walkable floor inside `cell_id` (~75% of cells).
    if let Some(pt) = try_candidate(origin.x, origin.y, origin.z) {
        return Some(pt);
    }

    // 2. Average of walkable portal floor centers (lands dead-center inside curved cave elbows).
    if walk_count >= 2 {
        let denom = walk_count as f32;
        if let Some(pt) = try_candidate(sum_x / denom, sum_y / denom, sum_z / denom) {
            return Some(pt);
        }
    }

    // 3. Step inward from walkable (then drop/ledge) portals to handle dead-end alcoves, pit rims,
    //    rooms with center pedestals/daises, and thin doorway archways.
    for walkable_only in [true, false] {
        for (p, inward) in portals.iter().zip(inward_xy.iter()) {
            let eligible = if walkable_only {
                p.walkable
            } else {
                !p.walkable && p.traversal != PortalTraversalKind::None
            };
            if !eligible {
                continue;
            }
            let Some((ix, iy)) = *inward else {
                continue;
            };
            for dist in [1.0_f32, 0.35, 0.15] {
                let cx = p.floor_center.x + ix * dist;
                let cy = p.floor_center.y + iy * dist;
                if let Some(pt) = try_candidate(cx, cy, p.floor_center.z) {
                    return Some(pt);
                }
            }
        }
    }

    fallback_elevated
}

fn outdoor_inward_xy_normal(portal: &CellPortalTopology) -> Option<Vector3> {
    if !portal.is_outdoor {
        return None;
    }
    let inward = portal.outward_normal * -1.0;
    let xy_len = inward.x.hypot(inward.y);
    if !xy_len.is_finite() || xy_len <= 1e-4 {
        return None;
    }
    Some(Vector3::new(inward.x / xy_len, inward.y / xy_len, 0.0))
}

struct PortalEndpointContext<'a> {
    from_cell_id: Guid,
    from_origin: Vector3,
    from_cell_min_z: f32,
    other_origin: Option<Vector3>,
    other_cell_min_z: Option<f32>,
    from_neighbors: &'a [Guid],
    other_neighbors: &'a [Guid],
    all_portal_summaries: &'a [StackedPortalSummary],
}

fn classify_cell_portal<F, P>(
    portal: CellPortalTopology,
    endpoints: PortalEndpointContext<'_>,
    probe_floor: &mut F,
    passage_clear: &mut P,
) -> ClassifiedCellPortal
where
    F: FnMut(Guid, f32, f32, f32) -> Option<FloorProbeSample>,
    P: FnMut(Guid, Vector3, Vector3) -> bool,
{
    let PortalEndpointContext {
        from_cell_id,
        from_origin,
        from_cell_min_z,
        other_origin,
        other_cell_min_z,
        from_neighbors,
        other_neighbors,
        all_portal_summaries,
    } = endpoints;
    let inward_normal = outdoor_inward_xy_normal(&portal);
    if portal.vertices.is_empty() {
        return ClassifiedCellPortal {
            other_cell_id: portal.other_cell_id,
            is_outdoor: portal.is_outdoor,
            center: portal.center,
            floor_center: portal.center,
            min_z: portal.center.z,
            height: 0.0,
            width: 0.0,
            walkable: false,
            traversal: PortalTraversalKind::None,
            drop_height: None,
            inward_normal,
            vertices: portal.vertices,
        };
    }

    let mut min_z = f32::INFINITY;
    let mut max_z = f32::NEG_INFINITY;
    for v in &portal.vertices {
        min_z = min_z.min(v.z);
        max_z = max_z.max(v.z);
    }
    let height = (max_z - min_z).max(0.0);

    let mut width = 0.0_f32;
    for (i, a) in portal.vertices.iter().enumerate() {
        for b in &portal.vertices[i + 1..] {
            width = width.max((a.x - b.x).hypot(a.y - b.y));
        }
    }

    let from_origin_z = from_origin.z;
    let other_origin_z = other_origin.map(|o| o.z);
    let ref_floor_z = other_origin_z.map_or(from_origin_z, |z| from_origin_z.max(z));
    let wide_enough = width >= WALKABLE_PORTAL_MIN_WIDTH;
    // Short vertical portals (e.g. 1.0m bottom slice of a stacked BSP doorway) may have open
    // stacked portal slices or a horizontal ceiling portal directly above them; resolve the
    // full physical doorway top Z before applying headroom checks and chest-height sweeps.
    let effective_max_z = if wide_enough
        && height > HORIZONTAL_PORTAL_MAX_HEIGHT
        && height < STACKED_PORTAL_HEADROOM_TRIGGER_M
    {
        let target_sel = if portal.is_outdoor {
            None
        } else {
            portal.other_cell_id.map(|id| (id.0 & 0xffff) as u16)
        };
        StackedPortalSummary::from_vertices(
            (from_cell_id.0 & 0xffff) as u16,
            target_sel,
            &portal.vertices,
        )
        .map_or(max_z, |summary| {
            resolve_stacked_vertical_portal_max_z(&summary, all_portal_summaries)
        })
    } else {
        max_z
    };
    let effective_height = (effective_max_z - min_z).max(height);
    let vertical_tall = effective_height >= WALKABLE_PORTAL_MIN_HEIGHT && wide_enough;
    let vertical_aperture = vertical_tall && min_z <= ref_floor_z + RETAIL_GROUNDED_STEP_UP_M;
    let horizontal_floor_opening = height <= HORIZONTAL_PORTAL_MAX_HEIGHT
        && wide_enough
        && min_z <= from_origin_z + HORIZONTAL_FLOOR_MAX_OFFSET
        && other_origin_z.is_some_and(|oz| oz < from_origin_z);

    let mut floor_center = Vector3::new(
        portal.center.x,
        portal.center.y,
        min_z + PORTAL_FLOOR_CENTER_LIFT,
    );
    let (traversal, drop_height) = if vertical_tall {
        let (kind, drop, resolved_floor) = classify_vertical_portal_traversal(
            &VerticalPortalContext {
                portal: &portal,
                from_cell_id,
                from_origin,
                from_cell_min_z,
                other_origin,
                other_cell_min_z,
                min_z,
                max_z: effective_max_z,
                passes_origin_sill: vertical_aperture,
            },
            probe_floor,
            passage_clear,
        );
        if let Some(point) = resolved_floor {
            floor_center = point;
        }
        (kind, drop)
    } else if !portal.is_outdoor && wide_enough {
        // Horizontal or angled indoor stairwell/cave-mouth portals (including shared-origin
        // bunkers, mid-staircase diagonal cuts, thin transition slices between stacked cave cells,
        // ramp-plus-hole openings, and pit ceilings with wall-hugging staircases) are walkable in
        // both directions whenever a continuous walkable indoor ramp/stair surface belonging to
        // one of the two portal cells (or an immediate indoor portal neighbor beneath a thin
        // transition slice) passes through the aperture. Exterior hits (`cell_id: None`, e.g.
        // building roofs) and outdoor portals shorter than `WALKABLE_PORTAL_MIN_HEIGHT` are never
        // admitted here.
        let ramp_in_aperture = |sample: FloorProbeSample| {
            let belongs_to_connected_indoor_cell = sample.cell_id.is_some_and(|hit_cell| {
                hit_cell == from_cell_id
                    || portal.other_cell_id == Some(hit_cell)
                    || from_neighbors.contains(&hit_cell)
                    || other_neighbors.contains(&hit_cell)
            });
            belongs_to_connected_indoor_cell
                && is_walkable_sloped_ramp(sample)
                && sample.z >= min_z - STAIR_PORTAL_HEADROOM_DEPTH
                && sample.z <= max_z + RETAIL_GROUNDED_STEP_UP_M
        };
        let probe_ramp_at = |probe_floor: &mut F, x: f32, y: f32| -> Option<FloorProbeSample> {
            let start_z = max_z + 1.5;
            let primary = probe_floor(from_cell_id, x, y, start_z).filter(|&s| ramp_in_aperture(s));
            let secondary = portal
                .other_cell_id
                .and_then(|cell| probe_floor(cell, x, y, start_z))
                .filter(|&s| ramp_in_aperture(s));
            match (primary, secondary) {
                (Some(a), Some(b)) => Some(if a.z >= b.z { a } else { b }),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }
        };

        let center_ramp = probe_ramp_at(probe_floor, portal.center.x, portal.center.y)
            .map(|sample| (portal.center.x, portal.center.y, sample.z));
        // If the centroid sits over an open pit or deep down the slope below the upper lip,
        // also scan the perimeter so `floor_center` lands on the actual ramp/stair lip.
        let edge_ramp =
            if center_ramp.is_none_or(|(_, _, rz)| min_z - rz > RETAIL_GROUNDED_STEP_UP_M) {
                find_horizontal_portal_edge_ramp(
                    &portal.vertices,
                    portal.center,
                    probe_floor,
                    &probe_ramp_at,
                )
            } else {
                None
            };
        let best_ramp = match (center_ramp, edge_ramp) {
            (Some(c), Some(e)) => Some(if e.2 > c.2 { e } else { c }),
            (Some(c), None) => Some(c),
            (None, Some(e)) => Some(e),
            (None, None) => None,
        };

        if let Some((rx, ry, rz)) = best_ramp {
            floor_center = Vector3::new(rx, ry, rz + PORTAL_FLOOR_CENTER_LIFT);
            (PortalTraversalKind::Walk, None)
        } else if horizontal_floor_opening {
            // A flat floor or wooden bridge deck covering the horizontal aperture at `min_z`
            // seals the opening — players cannot walk or drop through solid floorboards into the
            // pit cell underneath. Only classify as `Drop` (or short sunken `Walk`) when the
            // downward probe passes cleanly below `min_z - HORIZONTAL_OPENING_CLEARANCE` into
            // the lower cell.
            const HORIZONTAL_OPENING_CLEARANCE: f32 = 0.35;
            let target_cell = portal.other_cell_id.unwrap_or(from_cell_id);
            let cover_probe =
                probe_floor(from_cell_id, portal.center.x, portal.center.y, min_z + 0.5);
            let sealed_by_deck =
                cover_probe.is_some_and(|sample| sample.z >= min_z - HORIZONTAL_OPENING_CLEARANCE);
            if sealed_by_deck {
                (PortalTraversalKind::None, None)
            } else {
                let far_probe = probe_floor(
                    target_cell,
                    portal.center.x,
                    portal.center.y,
                    min_z - HORIZONTAL_OPENING_CLEARANCE,
                );
                let far_z = far_probe
                    .map(|sample| sample.z)
                    .or_else(|| {
                        cover_probe
                            .filter(|sample| sample.z < min_z - HORIZONTAL_OPENING_CLEARANCE)
                            .map(|sample| sample.z)
                    })
                    .or(other_origin_z)
                    .unwrap_or(min_z);
                let drop = (min_z - far_z).max(0.0);
                if drop > RETAIL_GROUNDED_STEP_DOWN_M {
                    (PortalTraversalKind::Drop, Some(drop))
                } else if drop > HORIZONTAL_OPENING_CLEARANCE {
                    (PortalTraversalKind::Walk, None)
                } else {
                    (PortalTraversalKind::None, None)
                }
            }
        } else {
            (PortalTraversalKind::None, None)
        }
    } else {
        (PortalTraversalKind::None, None)
    };

    let walkable = traversal == PortalTraversalKind::Walk;

    ClassifiedCellPortal {
        other_cell_id: portal.other_cell_id,
        is_outdoor: portal.is_outdoor,
        center: portal.center,
        floor_center,
        min_z,
        height: effective_height,
        width,
        walkable,
        traversal,
        drop_height,
        inward_normal,
        vertices: portal.vertices,
    }
}

struct VerticalPortalContext<'a> {
    portal: &'a CellPortalTopology,
    from_cell_id: Guid,
    from_origin: Vector3,
    from_cell_min_z: f32,
    other_origin: Option<Vector3>,
    other_cell_min_z: Option<f32>,
    min_z: f32,
    max_z: f32,
    passes_origin_sill: bool,
}

/// Checks waist- and chest-height static sphere sweeps across a vertical portal crossing.
fn vertical_passage_is_clear<P>(
    passage_clear: &mut P,
    from_cell_id: Guid,
    near_xy: (f32, f32),
    far_xy: (f32, f32),
    near_z: f32,
    far_z: f32,
    portal_max_z: f32,
) -> bool
where
    P: FnMut(Guid, Vector3, Vector3) -> bool,
{
    let max_sphere_z = portal_max_z - PORTAL_PASSAGE_HEAD_MARGIN;
    let waist_start_z = (near_z + PORTAL_PASSAGE_WAIST_LIFT).min(max_sphere_z);
    let waist_end_z = (far_z + PORTAL_PASSAGE_WAIST_LIFT).min(max_sphere_z);
    if !passage_clear(
        from_cell_id,
        Vector3::new(near_xy.0, near_xy.1, waist_start_z),
        Vector3::new(far_xy.0, far_xy.1, waist_end_z),
    ) {
        return false;
    }
    let chest_start_z = (near_z + PORTAL_PASSAGE_CHEST_LIFT)
        .min(max_sphere_z)
        .max(waist_start_z);
    let chest_end_z = (far_z + PORTAL_PASSAGE_CHEST_LIFT)
        .min(max_sphere_z)
        .max(waist_end_z);
    if (chest_start_z - waist_start_z).abs() > 0.1 || (chest_end_z - waist_end_z).abs() > 0.1 {
        return passage_clear(
            from_cell_id,
            Vector3::new(near_xy.0, near_xy.1, chest_start_z),
            Vector3::new(far_xy.0, far_xy.1, chest_end_z),
        );
    }
    true
}

fn probe_either_cell<F>(
    probe_floor: &mut F,
    primary_cell: Guid,
    fallback_cell: Option<Guid>,
    x: f32,
    y: f32,
    start_z: f32,
) -> Option<FloorProbeSample>
where
    F: FnMut(Guid, f32, f32, f32) -> Option<FloorProbeSample>,
{
    probe_floor(primary_cell, x, y, start_z)
        .or_else(|| fallback_cell.and_then(|cell| probe_floor(cell, x, y, start_z)))
}

/// Probes the floor on one side of a vertical portal, falling back to shorter offsets when the
/// standard offset overshoots a thin doorway vestibule (including exiting to outdoor terrain where
/// `cell_id` is `None`) or hits an adjacent wall seam. Returns `(sample, used_offset)`.
///
/// `expected_hit_cell` is `Some(cell_id)` when probing an indoor cell and `None` when probing the
/// outdoor side of a building doorway (`probe_cell` carries the landblock key in that case).
fn probe_vertical_portal_side<F>(
    probe_floor: &mut F,
    probe_cell: Guid,
    expected_hit_cell: Option<Guid>,
    portal_xy: (f32, f32),
    dir_xy: (f32, f32),
    start_z: f32,
) -> (Option<FloorProbeSample>, f32)
where
    F: FnMut(Guid, f32, f32, f32) -> Option<FloorProbeSample>,
{
    let primary = probe_floor(
        probe_cell,
        portal_xy.0 + dir_xy.0 * PORTAL_FLOOR_PROBE_OFFSET,
        portal_xy.1 + dir_xy.1 * PORTAL_FLOOR_PROBE_OFFSET,
        start_z,
    );
    if primary.is_some_and(|sample| sample.cell_id == expected_hit_cell) {
        return (primary, PORTAL_FLOOR_PROBE_OFFSET);
    }
    for offset in THIN_PORTAL_FLOOR_PROBE_OFFSETS {
        let sample = probe_floor(
            probe_cell,
            portal_xy.0 + dir_xy.0 * offset,
            portal_xy.1 + dir_xy.1 * offset,
            start_z,
        );
        if sample.is_some_and(|s| s.cell_id == expected_hit_cell) {
            return (sample, offset);
        }
    }
    (primary, PORTAL_FLOOR_PROBE_OFFSET)
}

/// Probes inset perimeter points along each edge of a horizontal portal aperture to detect
/// wall-hugging staircases/ramps around open pits, returning the highest valid ramp `(x, y, z)`.
fn find_horizontal_portal_edge_ramp<F, P>(
    vertices: &[Vector3],
    center: Vector3,
    probe_floor: &mut F,
    probe_ramp_at: &P,
) -> Option<(f32, f32, f32)>
where
    F: FnMut(Guid, f32, f32, f32) -> Option<FloorProbeSample>,
    P: Fn(&mut F, f32, f32) -> Option<FloorProbeSample>,
{
    if vertices.len() < 3 {
        return None;
    }
    const MAX_PERIMETER_PROBES: usize = 24;
    let mut best: Option<(f32, f32, f32)> = None;
    let mut probed = 0usize;
    let n = vertices.len();
    for i in 0..n {
        let a = vertices[i];
        let b = vertices[(i + 1) % n];
        let edge_dx = b.x - a.x;
        let edge_dy = b.y - a.y;
        let edge_len = edge_dx.hypot(edge_dy);
        if edge_len < WALKABLE_PORTAL_MIN_WIDTH * 0.5 {
            continue;
        }
        // Unit inward normal perpendicular to this edge, oriented toward `center`.
        let mid_x = 0.5 * (a.x + b.x);
        let mid_y = 0.5 * (a.y + b.y);
        let mut in_x = -edge_dy / edge_len;
        let mut in_y = edge_dx / edge_len;
        let to_center_dot = (center.x - mid_x) * in_x + (center.y - mid_y) * in_y;
        if to_center_dot < 0.0 {
            in_x = -in_x;
            in_y = -in_y;
        }
        let inward_depth = to_center_dot.abs();
        if inward_depth <= 1e-3 {
            continue;
        }
        let inset = HORIZONTAL_PORTAL_EDGE_PROBE_INSET.min(inward_depth * 0.35);
        for t in [0.1_f32, 0.3, 0.5, 0.7, 0.9] {
            if probed >= MAX_PERIMETER_PROBES {
                return best;
            }
            let ex = a.x + edge_dx * t;
            let ey = a.y + edge_dy * t;
            let px = ex + in_x * inset;
            let py = ey + in_y * inset;
            probed += 1;
            if let Some(sample) = probe_ramp_at(probe_floor, px, py)
                && best.is_none_or(|(_, _, best_z)| sample.z > best_z)
            {
                best = Some((px, py, sample.z));
            }
        }
    }
    best
}

fn classify_vertical_portal_traversal<F, P>(
    ctx: &VerticalPortalContext<'_>,
    probe_floor: &mut F,
    passage_clear: &mut P,
) -> (PortalTraversalKind, Option<f32>, Option<Vector3>)
where
    F: FnMut(Guid, f32, f32, f32) -> Option<FloorProbeSample>,
    P: FnMut(Guid, Vector3, Vector3) -> bool,
{
    let sill_fallback = || {
        if ctx.passes_origin_sill {
            (PortalTraversalKind::Walk, None, None)
        } else {
            (PortalTraversalKind::None, None, None)
        }
    };
    let far_probe_cell = ctx
        .portal
        .other_cell_id
        .unwrap_or_else(|| landblock_key(ctx.from_cell_id));
    let expected_far_hit = ctx.portal.other_cell_id;
    let Some((nx, ny, span_a, span_b, span_len)) = portal_span_and_normal_2d(
        &ctx.portal.vertices,
        ctx.portal.outward_normal,
        ctx.from_origin,
        ctx.other_origin,
        ctx.portal.center,
    ) else {
        return sill_fallback();
    };

    let low_start_z = (ctx.min_z + 1.0).min(ctx.max_z - 0.1).max(ctx.min_z + 0.25);
    let mut probe_heights = Vec::with_capacity(3);
    let mut push_unique_height = |z: f32| {
        if probe_heights
            .iter()
            .all(|&existing: &f32| (existing - z).abs() > 0.25)
        {
            probe_heights.push(z);
        }
    };
    if ctx.max_z - ctx.min_z > TALL_PORTAL_SPLIT_THRESHOLD {
        // Tall split-level portals can be either an elevated bridge deck spanning a deeper pit
        // (where at least one cell's origin sits above `min_z`) or a tall room shell containing a
        // static false-ceiling slab (where both cell origins sit near `min_z` and the upper cavity
        // is an unreachable sealed attic). Probe the origin-anchored floor level first, and only
        // fall back to `high_start` when no sill-level crossing exists.
        let ref_floor_z = ctx
            .other_origin
            .map_or(ctx.from_origin.z, |o| ctx.from_origin.z.max(o.z));
        let high_start = (ctx.max_z - 0.15).max(low_start_z);
        if ref_floor_z > ctx.min_z + 1.0 {
            let ref_start = (ref_floor_z + 1.0).min(ctx.max_z + 1.5);
            push_unique_height(ref_start);
            push_unique_height(low_start_z);
            push_unique_height(high_start);
        } else {
            push_unique_height(low_start_z);
            push_unique_height(high_start);
        }
    } else {
        push_unique_height(low_start_z);
    }

    // Center-first symmetric strip along the portal's horizontal span so ties naturally favor
    // the centerline of a bridge or doorway while still discovering narrow off-center decks.
    let strip_points: Vec<(f32, f32)> = if span_len > WIDE_PORTAL_STRIP_THRESHOLD {
        [0.5_f32, 0.325, 0.675, 0.15, 0.85]
            .into_iter()
            .map(|t| {
                (
                    span_a.x + (span_b.x - span_a.x) * t,
                    span_a.y + (span_b.y - span_a.y) * t,
                )
            })
            .collect()
    } else {
        vec![(ctx.portal.center.x, ctx.portal.center.y)]
    };

    let mut fallback_drop: Option<(f32, Vector3)> = None;
    let mut fallback_ledge: Option<Vector3> = None;
    let mut saw_any_probe = false;

    // A downward floor probe that falls out the open bottom of a floorless upper-air ceiling cell
    // into a third lower cell below its volume is not a walkable floor of that upper-air cell.
    let filter_fallthrough = |sample: Option<FloorProbeSample>,
                              expected_cell: Option<Guid>,
                              opposite_cell: Option<Guid>,
                              cell_min_z: Option<f32>|
     -> Option<FloorProbeSample> {
        let s = sample?;
        if let Some(hit_cell) = s.cell_id
            && Some(hit_cell) != expected_cell
            && Some(hit_cell) != opposite_cell
            && cell_min_z.is_some_and(|min_z| s.z < min_z - 0.5)
        {
            return None;
        }
        Some(s)
    };

    for &probe_start_z in &probe_heights {
        for &(px, py) in &strip_points {
            let (mut near, mut near_offset) = probe_vertical_portal_side(
                probe_floor,
                ctx.from_cell_id,
                Some(ctx.from_cell_id),
                (px, py),
                (-nx, -ny),
                probe_start_z,
            );
            let (mut far, mut far_offset) = probe_vertical_portal_side(
                probe_floor,
                far_probe_cell,
                expected_far_hit,
                (px, py),
                (nx, ny),
                probe_start_z,
            );
            if near.is_some() || far.is_some() {
                saw_any_probe = true;
            }

            // When subdivided cells share an origin, verify side orientation against reported cells.
            let (mut sweep_nx, mut sweep_ny) = (nx, ny);
            if near.is_some_and(|s| s.cell_id == expected_far_hit)
                && far.is_some_and(|s| s.cell_id == Some(ctx.from_cell_id))
            {
                std::mem::swap(&mut near, &mut far);
                std::mem::swap(&mut near_offset, &mut far_offset);
                sweep_nx = -sweep_nx;
                sweep_ny = -sweep_ny;
            }

            let near_xy = (px - sweep_nx * near_offset, py - sweep_ny * near_offset);
            let far_xy = (px + sweep_nx * far_offset, py + sweep_ny * far_offset);
            let mut clear_at = |near_z: f32, far_z: f32| {
                vertical_passage_is_clear(
                    passage_clear,
                    ctx.from_cell_id,
                    near_xy,
                    far_xy,
                    near_z,
                    far_z,
                    ctx.max_z,
                )
            };

            let far_raw = far;
            near = filter_fallthrough(
                near,
                Some(ctx.from_cell_id),
                expected_far_hit,
                Some(ctx.from_cell_min_z),
            );
            far = filter_fallthrough(
                far,
                expected_far_hit,
                Some(ctx.from_cell_id),
                ctx.other_cell_min_z,
            );

            match (near, far) {
                (Some(near_sample), None)
                    if ctx.min_z <= near_sample.z + RETAIL_GROUNDED_STEP_UP_M
                        && let Some(shaft_floor) = far_raw
                        && near_sample.z - shaft_floor.z > RETAIL_GROUNDED_STEP_DOWN_M =>
                {
                    if !clear_at(near_sample.z, near_sample.z) {
                        continue;
                    }
                    let drop = near_sample.z - shaft_floor.z;
                    if fallback_drop.is_none_or(|(d, _)| drop < d) {
                        fallback_drop = Some((
                            drop,
                            Vector3::new(px, py, near_sample.z + PORTAL_FLOOR_CENTER_LIFT),
                        ));
                    }
                }
                (Some(near_sample), Some(far_sample)) => {
                    // Reject elevated windows whose sill sits well above the floor on both sides.
                    if ctx.min_z > near_sample.z + RETAIL_GROUNDED_STEP_UP_M
                        && ctx.min_z > far_sample.z + RETAIL_GROUNDED_STEP_UP_M
                    {
                        continue;
                    }

                    let drop = near_sample.z - far_sample.z;
                    if drop > RETAIL_GROUNDED_STEP_DOWN_M {
                        if !clear_at(near_sample.z, near_sample.z) {
                            continue;
                        }
                        if fallback_drop.is_none_or(|(d, _)| drop < d) {
                            fallback_drop = Some((
                                drop,
                                Vector3::new(px, py, near_sample.z + PORTAL_FLOOR_CENTER_LIFT),
                            ));
                        }
                    } else if -drop > RETAIL_GROUNDED_STEP_UP_M {
                        let rise = -drop;
                        let sloped = is_walkable_sloped_ramp(near_sample)
                            || is_walkable_sloped_ramp(far_sample);
                        if sloped && rise <= MAX_STAIR_PORTAL_RISE {
                            let mid = probe_either_cell(
                                probe_floor,
                                ctx.from_cell_id,
                                Some(far_probe_cell),
                                px,
                                py,
                                probe_start_z,
                            );
                            let continuous_mid = mid.is_some_and(|m| {
                                m.z >= near_sample.z - 0.25 && m.z <= far_sample.z + 0.25
                            });
                            if continuous_mid && clear_at(near_sample.z, far_sample.z) {
                                let crossing_z =
                                    mid.map_or(0.5 * (near_sample.z + far_sample.z), |m| m.z);
                                return (
                                    PortalTraversalKind::Walk,
                                    None,
                                    Some(Vector3::new(
                                        px,
                                        py,
                                        crossing_z + PORTAL_FLOOR_CENTER_LIFT,
                                    )),
                                );
                            }
                        }
                        // Full-height opening from a deeper pit onto a walkable far ledge.
                        if ctx.min_z <= far_sample.z + RETAIL_GROUNDED_STEP_UP_M
                            && fallback_ledge.is_none()
                            && clear_at(far_sample.z, far_sample.z)
                        {
                            fallback_ledge = Some(Vector3::new(
                                px,
                                py,
                                far_sample.z + PORTAL_FLOOR_CENTER_LIFT,
                            ));
                        }
                    } else {
                        if !clear_at(near_sample.z, far_sample.z) {
                            continue;
                        }
                        let crossing_z = near_sample.z.max(far_sample.z);
                        let is_default_center = (px - ctx.portal.center.x).abs() <= 1e-3
                            && (py - ctx.portal.center.y).abs() <= 1e-3
                            && (crossing_z - ctx.min_z).abs() <= RETAIL_GROUNDED_STEP_UP_M;
                        let override_point = (!is_default_center).then_some(Vector3::new(
                            px,
                            py,
                            crossing_z + PORTAL_FLOOR_CENTER_LIFT,
                        ));
                        return (PortalTraversalKind::Walk, None, override_point);
                    }
                }
                (None, Some(far_sample))
                    if ctx.min_z <= far_sample.z + RETAIL_GROUNDED_STEP_UP_M
                        && fallback_ledge.is_none()
                        && clear_at(far_sample.z, far_sample.z) =>
                {
                    fallback_ledge = Some(Vector3::new(
                        px,
                        py,
                        far_sample.z + PORTAL_FLOOR_CENTER_LIFT,
                    ));
                }
                _ => {}
            }
        }
    }

    if let Some((drop, point)) = fallback_drop {
        let is_default_center = (point.x - ctx.portal.center.x).abs() <= 1e-3
            && (point.y - ctx.portal.center.y).abs() <= 1e-3
            && (point.z - PORTAL_FLOOR_CENTER_LIFT - ctx.min_z).abs() <= RETAIL_GROUNDED_STEP_UP_M;
        let override_point = (!is_default_center).then_some(point);
        return (PortalTraversalKind::Drop, Some(drop), override_point);
    }
    if let Some(ledge_point) = fallback_ledge {
        return (PortalTraversalKind::Ledge, None, Some(ledge_point));
    }
    if !saw_any_probe {
        return sill_fallback();
    }
    (PortalTraversalKind::None, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_cell_topology_distinguishes_walkable_doorways_from_windows_ceilings_and_transoms() {
        let room_a = Guid(0x02EF_0393);
        let room_b = Guid(0x02EF_0394);
        let window_room = Guid(0x02EF_0395);
        let ceiling_room = Guid(0x02EF_03C0);
        let transom_room = Guid(0x02EF_03A5);

        let quad = |x0: f32, x1: f32, z0: f32, z1: f32| {
            vec![
                Vector3::new(x0, 10.0, z0),
                Vector3::new(x1, 10.0, z0),
                Vector3::new(x1, 10.0, z1),
                Vector3::new(x0, 10.0, z1),
            ]
        };

        let raw = vec![
            CellTopology {
                cell_id: room_a,
                origin: Vector3::new(0.0, 0.0, 12.0),
                seen_outside: false,
                visible_cells: vec![room_b, window_room, ceiling_room, transom_room],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(room_b),
                        is_outdoor: false,
                        center: Vector3::new(1.2, 10.0, 13.5),
                        outward_normal: Vector3::new(0.0, 1.0, 0.0),
                        vertices: quad(0.0, 2.4, 12.0, 15.0),
                    },
                    CellPortalTopology {
                        other_cell_id: Some(window_room),
                        is_outdoor: false,
                        center: Vector3::new(5.0, 10.0, 14.0),
                        outward_normal: Vector3::new(0.0, 1.0, 0.0),
                        vertices: quad(4.1, 5.9, 13.0, 15.0),
                    },
                    CellPortalTopology {
                        other_cell_id: Some(ceiling_room),
                        is_outdoor: false,
                        center: Vector3::new(0.0, 0.0, 18.0),
                        outward_normal: Vector3::new(0.0, 0.0, 1.0),
                        vertices: vec![
                            Vector3::new(-2.0, -2.0, 18.0),
                            Vector3::new(2.0, -2.0, 18.0),
                            Vector3::new(2.0, 2.0, 18.0),
                            Vector3::new(-2.0, 2.0, 18.0),
                        ],
                    },
                    CellPortalTopology {
                        other_cell_id: Some(transom_room),
                        is_outdoor: false,
                        center: Vector3::new(1.2, 10.0, 17.8),
                        outward_normal: Vector3::new(0.0, 1.0, 0.0),
                        vertices: quad(0.0, 2.4, 17.6, 18.0),
                    },
                    CellPortalTopology {
                        other_cell_id: None,
                        is_outdoor: true,
                        center: Vector3::new(1.2, 0.0, 13.5),
                        outward_normal: Vector3::new(0.0, -0.98, 0.2),
                        vertices: quad(0.0, 2.4, 12.0, 15.0),
                    },
                ],
            },
            CellTopology {
                cell_id: room_b,
                origin: Vector3::new(0.0, 20.0, 12.0),
                seen_outside: false,
                visible_cells: vec![room_a],
                portals: vec![],
            },
            CellTopology {
                cell_id: window_room,
                origin: Vector3::new(5.0, 20.0, 12.0),
                seen_outside: false,
                visible_cells: vec![room_a],
                portals: vec![],
            },
        ];

        let projected = classify_cell_topology(raw, None);
        let portals = &projected[0].portals;
        assert!(portals[0].walkable);
        assert_eq!(portals[0].traversal, PortalTraversalKind::Walk);
        assert_eq!(portals[0].drop_height, None);
        assert!((portals[0].floor_center.z - (12.0 + PORTAL_FLOOR_CENTER_LIFT)).abs() < 1e-4);
        assert!((portals[0].height - 3.0).abs() < 1e-4);
        assert!((portals[0].width - 2.4).abs() < 1e-4);

        assert!(!portals[1].walkable);
        assert_eq!(portals[1].traversal, PortalTraversalKind::None);
        assert!(!portals[2].walkable);
        assert_eq!(portals[2].traversal, PortalTraversalKind::None);
        assert!(!portals[3].walkable);
        assert_eq!(portals[3].traversal, PortalTraversalKind::None);
        assert!(portals[4].walkable);
        assert_eq!(portals[4].traversal, PortalTraversalKind::Walk);
        assert!(portals[4].other_cell_id.is_none());

        assert!(projected[0].portals[0].inward_normal.is_none());
        let outdoor_inward = projected[0].portals[4]
            .inward_normal
            .expect("outdoor portal should expose unit XY inward_normal");
        assert!(
            (outdoor_inward.x - 0.0).abs() < 1e-4
                && (outdoor_inward.y - 1.0).abs() < 1e-4
                && outdoor_inward.z == 0.0,
            "expected unit +Y inward_normal, got {outdoor_inward:?}"
        );

        let floor_drop_room = Guid(0x02ef_0117);
        let projected_drop = classify_cell_topology(
            vec![
                CellTopology {
                    cell_id: room_a,
                    origin: Vector3::new(110.0, -80.0, -18.0),
                    seen_outside: false,
                    visible_cells: vec![floor_drop_room],
                    portals: vec![CellPortalTopology {
                        other_cell_id: Some(floor_drop_room),
                        is_outdoor: false,
                        center: Vector3::new(110.0, -80.0, -18.0),
                        outward_normal: Vector3::new(0.0, 0.0, -1.0),
                        vertices: vec![
                            Vector3::new(115.0, -85.0, -18.0),
                            Vector3::new(115.0, -75.0, -18.0),
                            Vector3::new(105.0, -75.0, -18.0),
                            Vector3::new(105.0, -85.0, -18.0),
                        ],
                    }],
                },
                CellTopology {
                    cell_id: floor_drop_room,
                    origin: Vector3::new(110.0, -80.0, -24.0),
                    seen_outside: false,
                    visible_cells: vec![room_a],
                    portals: vec![CellPortalTopology {
                        other_cell_id: Some(room_a),
                        is_outdoor: false,
                        center: Vector3::new(110.0, -80.0, -18.0),
                        outward_normal: Vector3::new(0.0, 0.0, 1.0),
                        vertices: vec![
                            Vector3::new(115.0, -85.0, -18.0),
                            Vector3::new(115.0, -75.0, -18.0),
                            Vector3::new(105.0, -75.0, -18.0),
                            Vector3::new(105.0, -85.0, -18.0),
                        ],
                    }],
                },
            ],
            None,
        );
        assert!(!projected_drop[0].portals[0].walkable);
        assert_eq!(
            projected_drop[0].portals[0].traversal,
            PortalTraversalKind::Drop
        );
        assert!((projected_drop[0].portals[0].drop_height.unwrap_or(0.0) - 6.0).abs() < 1e-4);
        assert!(!projected_drop[1].portals[0].walkable);
        assert_eq!(
            projected_drop[1].portals[0].traversal,
            PortalTraversalKind::None
        );
    }

    #[test]
    fn classify_cell_topology_classifies_vertical_pit_drops_and_ramps_using_floor_probes() {
        let south_ledge = Guid(0x02ef_0128);
        let air_pit = Guid(0x02ef_0127);
        let ramp_cell = Guid(0x02ef_0121);
        let lower_hall = Guid(0x02ef_0115);

        let pit_portal_verts = vec![
            Vector3::new(105.0, -85.0, -18.0),
            Vector3::new(115.0, -85.0, -18.0),
            Vector3::new(115.0, -85.0, -12.0),
            Vector3::new(105.0, -85.0, -12.0),
        ];
        let ramp_portal_verts = vec![
            Vector3::new(98.0, -95.0, -24.0),
            Vector3::new(102.0, -95.0, -24.0),
            Vector3::new(102.0, -95.0, -21.0),
            Vector3::new(98.0, -95.0, -21.0),
        ];

        let raw = vec![
            CellTopology {
                cell_id: south_ledge,
                origin: Vector3::new(110.0, -90.0, -18.0),
                seen_outside: false,
                visible_cells: vec![air_pit],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(air_pit),
                    is_outdoor: false,
                    center: Vector3::new(110.0, -85.0, -15.0),
                    outward_normal: Vector3::new(0.0, 1.0, 0.0),
                    vertices: pit_portal_verts.clone(),
                }],
            },
            CellTopology {
                cell_id: air_pit,
                origin: Vector3::new(110.0, -80.0, -18.0),
                seen_outside: false,
                visible_cells: vec![south_ledge],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(south_ledge),
                    is_outdoor: false,
                    center: Vector3::new(110.0, -85.0, -15.0),
                    outward_normal: Vector3::new(0.0, -1.0, 0.0),
                    vertices: pit_portal_verts,
                }],
            },
            CellTopology {
                cell_id: ramp_cell,
                origin: Vector3::new(100.0, -100.0, -18.0),
                seen_outside: false,
                visible_cells: vec![lower_hall],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(lower_hall),
                    is_outdoor: false,
                    center: Vector3::new(100.0, -95.0, -22.5),
                    outward_normal: Vector3::new(0.0, 1.0, 0.0),
                    vertices: ramp_portal_verts,
                }],
            },
            CellTopology {
                cell_id: lower_hall,
                origin: Vector3::new(100.0, -90.0, -24.0),
                seen_outside: false,
                visible_cells: vec![ramp_cell],
                portals: vec![],
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |cell_id, _x, y, _start_z| {
            let z = if cell_id == south_ledge || (y < -85.0 && y > -94.0) {
                -18.0
            } else if cell_id == air_pit {
                -24.0
            } else if cell_id == ramp_cell {
                -23.75
            } else {
                -24.0
            };
            Some(FloorProbeSample {
                z,
                normal_z: 1.0,
                cell_id: Some(cell_id),
            })
        });

        let ledge_to_pit = &projected[0].portals[0];
        assert!(!ledge_to_pit.walkable);
        assert_eq!(ledge_to_pit.traversal, PortalTraversalKind::Drop);
        assert!((ledge_to_pit.drop_height.unwrap_or(0.0) - 6.0).abs() < 1e-4);

        let pit_to_ledge = &projected[1].portals[0];
        assert!(!pit_to_ledge.walkable);
        assert_eq!(pit_to_ledge.traversal, PortalTraversalKind::Ledge);
        assert_eq!(pit_to_ledge.drop_height, None);

        let ramp_to_hall = &projected[2].portals[0];
        assert!(ramp_to_hall.walkable);
        assert_eq!(ramp_to_hall.traversal, PortalTraversalKind::Walk);
        assert_eq!(ramp_to_hall.drop_height, None);
    }

    #[test]
    fn classify_cell_topology_classifies_shared_origin_ascending_staircase_portals_as_walkable() {
        let bottom = Guid(0xc721_0100);
        let mid_low = Guid(0xc721_0102);
        let mid_high = Guid(0xc721_0101);
        let top = Guid(0xc721_0103);
        let shared_origin = Vector3::new(12.0, 36.0, 216.0);

        let vertical_stair_verts = vec![
            Vector3::new(8.9, 31.5, 210.8),
            Vector3::new(10.9, 31.5, 210.8),
            Vector3::new(10.9, 31.5, 215.2),
            Vector3::new(8.9, 31.5, 215.2),
        ];
        let angled_stair_verts = vec![
            Vector3::new(9.0, 35.0, 215.2),
            Vector3::new(14.5, 35.0, 215.2),
            Vector3::new(14.5, 35.0, 215.8),
            Vector3::new(9.0, 35.0, 215.8),
        ];
        let horizontal_stair_verts = vec![
            Vector3::new(9.0, 35.0, 216.0),
            Vector3::new(14.5, 35.0, 216.0),
            Vector3::new(14.5, 36.0, 216.0),
            Vector3::new(9.0, 36.0, 216.0),
        ];

        let raw = vec![
            CellTopology {
                cell_id: bottom,
                origin: shared_origin,
                seen_outside: false,
                visible_cells: vec![mid_low],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(mid_low),
                    is_outdoor: false,
                    center: Vector3::new(9.9, 31.5, 213.0),
                    outward_normal: Vector3::new(0.0, 1.0, 0.0),
                    vertices: vertical_stair_verts.clone(),
                }],
            },
            CellTopology {
                cell_id: mid_low,
                origin: shared_origin,
                seen_outside: false,
                visible_cells: vec![bottom, mid_high],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(bottom),
                        is_outdoor: false,
                        center: Vector3::new(9.9, 31.5, 213.0),
                        outward_normal: Vector3::new(0.0, -1.0, 0.0),
                        vertices: vertical_stair_verts,
                    },
                    CellPortalTopology {
                        other_cell_id: Some(mid_high),
                        is_outdoor: false,
                        center: Vector3::new(11.65, 35.06, 215.5),
                        outward_normal: Vector3::new(0.0, 1.0, 0.0),
                        vertices: angled_stair_verts.clone(),
                    },
                ],
            },
            CellTopology {
                cell_id: mid_high,
                origin: shared_origin,
                seen_outside: false,
                visible_cells: vec![mid_low, top],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(mid_low),
                        is_outdoor: false,
                        center: Vector3::new(11.65, 35.06, 215.5),
                        outward_normal: Vector3::new(0.0, -1.0, 0.0),
                        vertices: angled_stair_verts,
                    },
                    CellPortalTopology {
                        other_cell_id: Some(top),
                        is_outdoor: false,
                        center: Vector3::new(11.65, 35.5, 216.0),
                        outward_normal: Vector3::new(0.0, 0.0, 1.0),
                        vertices: horizontal_stair_verts.clone(),
                    },
                ],
            },
            CellTopology {
                cell_id: top,
                origin: shared_origin,
                seen_outside: false,
                visible_cells: vec![mid_high],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(mid_high),
                    is_outdoor: false,
                    center: Vector3::new(11.65, 35.5, 216.0),
                    outward_normal: Vector3::new(0.0, 0.0, -1.0),
                    vertices: horizontal_stair_verts,
                }],
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |cell_id, _x, y, _start_z| {
            let z = if y < 31.3 {
                210.43
            } else if y < 31.7 {
                210.92
            } else if y < 33.0 {
                211.40
            } else {
                214.15
            };
            Some(FloorProbeSample {
                z,
                normal_z: 0.781,
                cell_id: Some(cell_id),
            })
        });

        assert_eq!(projected[0].portals[0].traversal, PortalTraversalKind::Walk);
        assert!(projected[0].portals[0].walkable);
        assert_eq!(projected[1].portals[0].traversal, PortalTraversalKind::Walk);
        assert_eq!(projected[1].portals[1].traversal, PortalTraversalKind::Walk);
        assert!(
            (projected[1].portals[1].floor_center.z - (214.15 + PORTAL_FLOOR_CENTER_LIFT)).abs()
                < 1e-3
        );
        assert_eq!(projected[2].portals[0].traversal, PortalTraversalKind::Walk);
        assert_eq!(projected[2].portals[1].traversal, PortalTraversalKind::Walk);
        assert_eq!(projected[3].portals[0].traversal, PortalTraversalKind::Walk);
    }

    #[test]
    fn classify_cell_topology_detects_edge_hugging_staircase_on_horizontal_pit_portal() {
        let lower_pit = Guid(0x019a_0111);
        let upper_ring = Guid(0x019a_0129);
        let aperture = vec![
            Vector3::new(155.0, -95.0, -78.0),
            Vector3::new(165.0, -95.0, -78.0),
            Vector3::new(165.0, -85.0, -78.0),
            Vector3::new(155.0, -85.0, -78.0),
        ];
        let raw = vec![
            CellTopology {
                cell_id: lower_pit,
                origin: Vector3::new(160.0, -90.0, -84.0),
                seen_outside: false,
                visible_cells: vec![upper_ring],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(upper_ring),
                    is_outdoor: false,
                    center: Vector3::new(160.0, -90.0, -78.0),
                    outward_normal: Vector3::new(0.0, 0.0, 1.0),
                    vertices: aperture.clone(),
                }],
            },
            CellTopology {
                cell_id: upper_ring,
                origin: Vector3::new(160.0, -90.0, -78.0),
                seen_outside: false,
                visible_cells: vec![lower_pit],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(lower_pit),
                    is_outdoor: false,
                    center: Vector3::new(160.0, -90.0, -78.0),
                    outward_normal: Vector3::new(0.0, 0.0, -1.0),
                    vertices: aperture,
                }],
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |cell_id, x, y, _start_z| {
            if x >= 163.5 && (-94.5..=-87.5).contains(&y) {
                let t = ((-87.5 - y) / 7.0).clamp(0.0, 1.0);
                Some(FloorProbeSample {
                    z: -84.0 + 5.0 * t,
                    normal_z: 0.80,
                    cell_id: Some(cell_id),
                })
            } else {
                Some(FloorProbeSample {
                    z: -84.0,
                    normal_z: 1.0,
                    cell_id: Some(lower_pit),
                })
            }
        });

        let up_portal = &projected[0].portals[0];
        assert!(up_portal.walkable);
        assert_eq!(up_portal.traversal, PortalTraversalKind::Walk);
        assert!(up_portal.floor_center.x > 163.5);
        assert!(up_portal.floor_center.z > -80.5);

        let down_portal = &projected[1].portals[0];
        assert!(down_portal.walkable);
        assert_eq!(down_portal.traversal, PortalTraversalKind::Walk);
        assert!(down_portal.floor_center.x > 163.5);
    }

    #[test]
    fn classify_cell_topology_detects_bridge_over_pit_and_ramp_plus_hole_lip() {
        let hall = Guid(0x0116_02d1);
        let bridge_pit = Guid(0x0116_02dd);
        let bridge_portal = vec![
            Vector3::new(17.0, 0.0, -42.0),
            Vector3::new(23.0, 0.0, -42.0),
            Vector3::new(23.0, 0.0, -36.0),
            Vector3::new(17.0, 0.0, -36.0),
        ];
        let lower_ramp = Guid(0x0116_0326);
        let upper_floor = Guid(0x0116_0327);
        let hole_aperture = vec![
            Vector3::new(15.0, -112.0, -23.9),
            Vector3::new(21.0, -112.0, -23.9),
            Vector3::new(21.0, -106.0, -23.9),
            Vector3::new(15.0, -106.0, -23.9),
        ];

        let raw = vec![
            CellTopology {
                cell_id: hall,
                origin: Vector3::new(20.0, -5.0, -36.0),
                seen_outside: false,
                visible_cells: vec![bridge_pit],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(bridge_pit),
                    is_outdoor: false,
                    center: Vector3::new(20.0, 0.0, -39.0),
                    outward_normal: Vector3::new(0.0, 1.0, 0.0),
                    vertices: bridge_portal,
                }],
            },
            CellTopology {
                cell_id: bridge_pit,
                origin: Vector3::new(20.0, 5.0, -42.0),
                seen_outside: false,
                visible_cells: vec![hall],
                portals: Vec::new(),
            },
            CellTopology {
                cell_id: lower_ramp,
                origin: Vector3::new(18.0, -109.0, -28.0),
                seen_outside: false,
                visible_cells: vec![upper_floor],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(upper_floor),
                    is_outdoor: false,
                    center: Vector3::new(18.0, -109.0, -23.9),
                    outward_normal: Vector3::new(0.0, 0.0, 1.0),
                    vertices: hole_aperture,
                }],
            },
            CellTopology {
                cell_id: upper_floor,
                origin: Vector3::new(18.0, -109.0, -23.9),
                seen_outside: false,
                visible_cells: vec![lower_ramp],
                portals: Vec::new(),
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |cell_id, x, _y, start_z| {
            if cell_id == hall || cell_id == bridge_pit {
                let z = if cell_id == hall || (x >= 21.0 && start_z >= -36.0) {
                    -36.0
                } else {
                    -42.0
                };
                Some(FloorProbeSample {
                    z,
                    normal_z: 1.0,
                    cell_id: Some(cell_id),
                })
            } else {
                let z = if x <= 16.5 { -23.85 } else { -25.5 };
                Some(FloorProbeSample {
                    z,
                    normal_z: 0.78,
                    cell_id: Some(cell_id),
                })
            }
        });

        let to_bridge = &projected[0].portals[0];
        assert!(to_bridge.walkable);
        assert_eq!(to_bridge.traversal, PortalTraversalKind::Walk);
        assert!(
            to_bridge.floor_center.x >= 21.0 && (to_bridge.floor_center.z - (-35.85)).abs() < 0.05
        );

        let ramp_lip = &projected[2].portals[0];
        assert!(ramp_lip.walkable);
        assert_eq!(ramp_lip.traversal, PortalTraversalKind::Walk);
        assert!(
            ramp_lip.floor_center.x <= 16.5 && (ramp_lip.floor_center.z - (-23.7)).abs() < 0.05
        );
    }

    #[test]
    fn classify_cell_topology_rejects_horizontal_bridge_deck_covering_pit_below() {
        let bridge_cell = Guid(0x0116_0107);
        let pit_cell = Guid(0x0116_00a7);
        let open_ledge_cell = Guid(0x0116_0108);
        let horizontal_aperture = vec![
            Vector3::new(66.0, -14.0, -60.0),
            Vector3::new(74.0, -14.0, -60.0),
            Vector3::new(74.0, -6.0, -60.0),
            Vector3::new(66.0, -6.0, -60.0),
        ];

        let raw = vec![
            CellTopology {
                cell_id: bridge_cell,
                origin: Vector3::new(70.0, -10.0, -60.0),
                seen_outside: false,
                visible_cells: vec![pit_cell],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(pit_cell),
                    is_outdoor: false,
                    center: Vector3::new(70.0, -10.0, -60.0),
                    outward_normal: Vector3::new(0.0, 0.0, -1.0),
                    vertices: horizontal_aperture.clone(),
                }],
            },
            CellTopology {
                cell_id: open_ledge_cell,
                origin: Vector3::new(70.0, -10.0, -60.0),
                seen_outside: false,
                visible_cells: vec![pit_cell],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(pit_cell),
                    is_outdoor: false,
                    center: Vector3::new(70.0, -10.0, -60.0),
                    outward_normal: Vector3::new(0.0, 0.0, -1.0),
                    vertices: horizontal_aperture,
                }],
            },
            CellTopology {
                cell_id: pit_cell,
                origin: Vector3::new(70.0, -10.0, -66.0),
                seen_outside: false,
                visible_cells: vec![bridge_cell, open_ledge_cell],
                portals: Vec::new(),
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |cell_id, _x, _y, start_z| {
            if cell_id == bridge_cell && start_z >= -60.0 {
                Some(FloorProbeSample {
                    z: -60.0,
                    normal_z: 1.0,
                    cell_id: Some(bridge_cell),
                })
            } else {
                Some(FloorProbeSample {
                    z: -66.0,
                    normal_z: 1.0,
                    cell_id: Some(pit_cell),
                })
            }
        });

        let sealed_bridge = &projected[0].portals[0];
        assert!(!sealed_bridge.walkable);
        assert_eq!(sealed_bridge.traversal, PortalTraversalKind::None);

        let open_drop = &projected[1].portals[0];
        assert!(!open_drop.walkable);
        assert_eq!(open_drop.traversal, PortalTraversalKind::Drop);
        assert!(
            open_drop
                .drop_height
                .is_some_and(|drop| (drop - 6.0).abs() < 0.05)
        );
    }

    #[test]
    fn classify_cell_topology_classifies_thin_shared_origin_vestibule_as_bidirectional_walk() {
        let vestibule = Guid(0x0116_01E1);
        let north_room = Guid(0x0116_01E2);
        let south_room = Guid(0x0116_01E3);
        let shared_origin = Vector3::new(70.0, -50.0, -66.0);

        let arch_at_y = |y: f32| {
            vec![
                Vector3::new(67.8, y, -66.0),
                Vector3::new(68.0, y, -63.0),
                Vector3::new(70.0, y, -62.0),
                Vector3::new(72.0, y, -63.0),
                Vector3::new(72.2, y, -66.0),
            ]
        };
        let north_verts = arch_at_y(-49.8);
        let south_verts = arch_at_y(-50.2);

        let raw = vec![
            CellTopology {
                cell_id: vestibule,
                origin: shared_origin,
                seen_outside: false,
                visible_cells: vec![north_room, south_room],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(north_room),
                        is_outdoor: false,
                        center: Vector3::new(70.0, -49.8, -64.0),
                        outward_normal: Vector3::new(0.0, 1.0, 0.0),
                        vertices: north_verts.clone(),
                    },
                    CellPortalTopology {
                        other_cell_id: Some(south_room),
                        is_outdoor: false,
                        center: Vector3::new(70.0, -50.2, -64.0),
                        outward_normal: Vector3::new(0.0, -1.0, 0.0),
                        vertices: south_verts.clone(),
                    },
                ],
            },
            CellTopology {
                cell_id: north_room,
                origin: shared_origin,
                seen_outside: false,
                visible_cells: vec![vestibule],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(vestibule),
                    is_outdoor: false,
                    center: Vector3::new(70.0, -49.8, -64.0),
                    outward_normal: Vector3::new(0.0, -1.0, 0.0),
                    vertices: north_verts,
                }],
            },
            CellTopology {
                cell_id: south_room,
                origin: shared_origin,
                seen_outside: false,
                visible_cells: vec![vestibule],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(vestibule),
                    is_outdoor: false,
                    center: Vector3::new(70.0, -50.2, -64.0),
                    outward_normal: Vector3::new(0.0, 1.0, 0.0),
                    vertices: south_verts,
                }],
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |cell_id, _x, y, _start_z| {
            let in_cell = if cell_id == vestibule {
                y > -50.19 && y < -49.81
            } else if cell_id == north_room {
                y > -49.81
            } else {
                y < -50.19
            };
            in_cell.then_some(FloorProbeSample {
                z: -66.0,
                normal_z: 1.0,
                cell_id: Some(cell_id),
            })
        });

        for cell in &projected {
            for portal in &cell.portals {
                assert!(portal.walkable && portal.traversal == PortalTraversalKind::Walk);
            }
        }
    }

    #[test]
    fn classify_cell_topology_rejects_upper_air_ceiling_cell_fallthrough() {
        let stairs = Guid(0x01f5_0125);
        let upper_air = Guid(0x01f5_019a);
        let arch = Guid(0x01f5_0124);
        let throne = Guid(0x01f5_0101);

        let raw = vec![
            CellTopology {
                cell_id: stairs,
                origin: Vector3::new(180.0, -20.0, -36.0),
                seen_outside: false,
                visible_cells: vec![throne, upper_air],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(upper_air),
                    is_outdoor: false,
                    center: Vector3::new(180.0, -15.0, -36.0),
                    outward_normal: Vector3::new(0.0, 1.0, 0.0),
                    vertices: vec![
                        Vector3::new(175.0, -15.0, -42.0),
                        Vector3::new(185.0, -15.0, -42.0),
                        Vector3::new(185.0, -15.0, -30.0),
                        Vector3::new(175.0, -15.0, -30.0),
                    ],
                }],
            },
            CellTopology {
                cell_id: upper_air,
                origin: Vector3::new(180.0, -10.0, -30.0),
                seen_outside: false,
                visible_cells: vec![stairs, arch, throne],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(stairs),
                        is_outdoor: false,
                        center: Vector3::new(180.0, -15.0, -33.0),
                        outward_normal: Vector3::new(0.0, -1.0, 0.0),
                        vertices: vec![
                            Vector3::new(175.0, -15.0, -36.0),
                            Vector3::new(185.0, -15.0, -36.0),
                            Vector3::new(185.0, -15.0, -30.0),
                            Vector3::new(175.0, -15.0, -30.0),
                        ],
                    },
                    CellPortalTopology {
                        other_cell_id: Some(arch),
                        is_outdoor: false,
                        center: Vector3::new(181.2, -5.0, -34.5),
                        outward_normal: Vector3::new(0.0, 1.0, 0.0),
                        vertices: vec![
                            Vector3::new(178.0, -5.0, -36.0),
                            Vector3::new(184.0, -5.0, -36.0),
                            Vector3::new(184.0, -5.0, -33.0),
                            Vector3::new(178.0, -5.0, -33.0),
                        ],
                    },
                ],
            },
            CellTopology {
                cell_id: arch,
                origin: Vector3::new(180.0, 0.0, -36.0),
                seen_outside: false,
                visible_cells: vec![upper_air],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(upper_air),
                    is_outdoor: false,
                    center: Vector3::new(181.2, -5.0, -34.5),
                    outward_normal: Vector3::new(0.0, -1.0, 0.0),
                    vertices: vec![
                        Vector3::new(178.0, -5.0, -36.0),
                        Vector3::new(184.0, -5.0, -36.0),
                        Vector3::new(184.0, -5.0, -33.0),
                        Vector3::new(178.0, -5.0, -33.0),
                    ],
                }],
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |cell_id, _x, _y, _start_z| {
            if cell_id == stairs {
                Some(FloorProbeSample {
                    z: -41.7,
                    normal_z: 0.85,
                    cell_id: Some(stairs),
                })
            } else if cell_id == upper_air {
                Some(FloorProbeSample {
                    z: -42.0,
                    normal_z: 1.0,
                    cell_id: Some(throne),
                })
            } else if cell_id == arch {
                Some(FloorProbeSample {
                    z: -35.5,
                    normal_z: 0.9,
                    cell_id: Some(arch),
                })
            } else {
                None
            }
        });

        let stairs_to_air = &projected[0].portals[0];
        assert!(!stairs_to_air.walkable && stairs_to_air.traversal == PortalTraversalKind::None);
        let air_to_arch = &projected[1].portals[1];
        assert!(!air_to_arch.walkable);
        // Floorless upper-air cell must report floor_point = None.
        assert_eq!(projected[1].floor_point, None);
    }

    #[test]
    fn classify_cell_topology_resolves_floor_point_when_origin_is_in_solid_rock() {
        let elbow = Guid(0x015D_0223);
        let west = Guid(0x015D_021D);
        let north = Guid(0x015D_0222);
        let raw = vec![CellTopology {
            cell_id: elbow,
            // Curved elbow origin sits outside the walkable corridor at (170, -20).
            origin: Vector3::new(170.0, -20.0, 6.0),
            seen_outside: false,
            visible_cells: vec![west, north],
            portals: vec![
                CellPortalTopology {
                    other_cell_id: Some(west),
                    is_outdoor: false,
                    center: Vector3::new(165.0, -20.0, 7.875),
                    outward_normal: Vector3::new(-1.0, 0.0, 0.0),
                    vertices: vec![
                        Vector3::new(165.0, -22.0, 6.0),
                        Vector3::new(165.0, -18.0, 6.0),
                        Vector3::new(165.0, -18.0, 9.75),
                        Vector3::new(165.0, -22.0, 9.75),
                    ],
                },
                CellPortalTopology {
                    other_cell_id: Some(north),
                    is_outdoor: false,
                    center: Vector3::new(170.0, -15.0, 7.875),
                    outward_normal: Vector3::new(0.0, 1.0, 0.0),
                    vertices: vec![
                        Vector3::new(168.0, -15.0, 6.0),
                        Vector3::new(172.0, -15.0, 6.0),
                        Vector3::new(172.0, -15.0, 9.75),
                        Vector3::new(168.0, -15.0, 9.75),
                    ],
                },
            ],
        }];

        let projected = classify_cell_topology_with_probe(raw, |cell_id, x, y, _start_z| {
            // Origin (170, -20) is inside solid bevel rock (no floor hit); curved interior
            // diagonal around (167.5, -17.5) and portal sills have flat floor at z = 6.0.
            if (x - 170.0).abs() < 0.5 && (y + 20.0).abs() < 0.5 {
                return None;
            }
            Some(FloorProbeSample {
                z: 6.0,
                normal_z: 1.0,
                cell_id: Some(cell_id),
            })
        });

        let fp = projected[0]
            .floor_point
            .expect("curved elbow must resolve a walkable interior floor_point");
        assert!(
            (fp.x - 167.5).abs() < 0.1 && (fp.y + 17.5).abs() < 0.1 && (fp.z - 6.0).abs() < 0.01,
            "expected portal midpoint (167.5, -17.5, 6.0), got {fp:?}"
        );
    }

    #[test]
    fn classify_cell_topology_marks_doorway_into_floorless_drop_shaft_as_drop() {
        // Mirrors Frore (0x0138) doorway 20448229 (z=12) -> floorless shaft 20448226 -> floor
        // 20448044 (z=6): the doorway into the shaft must classify as `Drop(6.0)`, while an
        // elevated window or a portal between two floorless upper-air cells remains `None`.
        let doorway = Guid(0x0138_03E5);
        let shaft = Guid(0x0138_03E2);
        let pit_floor = Guid(0x0138_032C);
        let raw = vec![
            CellTopology {
                cell_id: doorway,
                origin: Vector3::new(100.0, -100.0, 12.0),
                seen_outside: false,
                visible_cells: vec![shaft],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(shaft),
                    is_outdoor: false,
                    center: Vector3::new(100.0, -95.0, 13.5),
                    outward_normal: Vector3::new(0.0, 1.0, 0.0),
                    vertices: vec![
                        Vector3::new(98.3, -95.0, 12.0),
                        Vector3::new(101.7, -95.0, 12.0),
                        Vector3::new(101.7, -95.0, 15.0),
                        Vector3::new(98.3, -95.0, 15.0),
                    ],
                }],
            },
            CellTopology {
                cell_id: shaft,
                origin: Vector3::new(100.0, -90.0, 12.0),
                seen_outside: false,
                visible_cells: vec![doorway, pit_floor],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(doorway),
                        is_outdoor: false,
                        center: Vector3::new(100.0, -95.0, 13.5),
                        outward_normal: Vector3::new(0.0, -1.0, 0.0),
                        vertices: vec![
                            Vector3::new(98.3, -95.0, 12.0),
                            Vector3::new(101.7, -95.0, 12.0),
                            Vector3::new(101.7, -95.0, 15.0),
                            Vector3::new(98.3, -95.0, 15.0),
                        ],
                    },
                    CellPortalTopology {
                        other_cell_id: Some(pit_floor),
                        is_outdoor: false,
                        center: Vector3::new(100.0, -90.0, 12.0),
                        outward_normal: Vector3::new(0.0, 0.0, -1.0),
                        vertices: vec![
                            Vector3::new(95.0, -95.0, 12.0),
                            Vector3::new(105.0, -95.0, 12.0),
                            Vector3::new(105.0, -85.0, 12.0),
                            Vector3::new(95.0, -85.0, 12.0),
                        ],
                    },
                ],
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |cell_id, _x, y, _start_z| {
            if cell_id == doorway && y < -95.0 {
                Some(FloorProbeSample {
                    z: 12.0,
                    normal_z: 1.0,
                    cell_id: Some(doorway),
                })
            } else {
                // Inside the floorless shaft, downward rays fall straight through onto `pit_floor` at z=6.
                Some(FloorProbeSample {
                    z: 6.0,
                    normal_z: 1.0,
                    cell_id: Some(pit_floor),
                })
            }
        });

        let door_to_shaft = &projected[0].portals[0];
        assert!(!door_to_shaft.walkable);
        assert_eq!(door_to_shaft.traversal, PortalTraversalKind::Drop);
        assert!(
            door_to_shaft
                .drop_height
                .is_some_and(|d| (d - 6.0).abs() < 0.01),
            "doorway into 6m drop shaft should report drop_height=6.0: {door_to_shaft:?}"
        );
        assert_eq!(projected[1].floor_point, None);
    }

    #[test]
    fn classify_cell_topology_skips_raised_center_dais_for_room_floor_point() {
        // Mirrors Apostate Nexus cell 0x7F020111: flat z=0 room with 4 symmetric walkable portals
        // and a 1.02m raised Deposit pedestal dead-center on `origin` (50, -20). `floor_point`
        // must skip the unreachable pedestal top and pick the surrounding z=0 room floor.
        let dais_room = Guid(0x7F02_0111);
        let north = Guid(0x7F02_0110);
        let south = Guid(0x7F02_0112);
        let raw = vec![
            CellTopology {
                cell_id: dais_room,
                origin: Vector3::new(50.0, -20.0, 0.0),
                seen_outside: false,
                visible_cells: vec![north, south],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(north),
                        is_outdoor: false,
                        center: Vector3::new(50.0, -15.0, 3.0),
                        outward_normal: Vector3::new(0.0, 1.0, 0.0),
                        vertices: vec![
                            Vector3::new(45.0, -15.0, 0.0),
                            Vector3::new(55.0, -15.0, 0.0),
                            Vector3::new(55.0, -15.0, 6.0),
                            Vector3::new(45.0, -15.0, 6.0),
                        ],
                    },
                    CellPortalTopology {
                        other_cell_id: Some(south),
                        is_outdoor: false,
                        center: Vector3::new(50.0, -25.0, 3.0),
                        outward_normal: Vector3::new(0.0, -1.0, 0.0),
                        vertices: vec![
                            Vector3::new(45.0, -25.0, 0.0),
                            Vector3::new(55.0, -25.0, 0.0),
                            Vector3::new(55.0, -25.0, 6.0),
                            Vector3::new(45.0, -25.0, 6.0),
                        ],
                    },
                ],
            },
            CellTopology {
                cell_id: north,
                origin: Vector3::new(50.0, -10.0, 0.0),
                seen_outside: false,
                visible_cells: vec![dais_room],
                portals: vec![],
            },
            CellTopology {
                cell_id: south,
                origin: Vector3::new(50.0, -30.0, 0.0),
                seen_outside: false,
                visible_cells: vec![dais_room],
                portals: vec![],
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |cell_id, x, y, _start_z| {
            let on_pedestal =
                cell_id == dais_room && (x - 50.0).abs() <= 0.75 && (y + 20.0).abs() <= 0.75;
            Some(FloorProbeSample {
                z: if on_pedestal { 1.02 } else { 0.0 },
                normal_z: 1.0,
                cell_id: Some(cell_id),
            })
        });

        let fp = projected[0]
            .floor_point
            .expect("dais room must still resolve a walkable floor_point");
        assert!(
            fp.z.abs() < 0.01 && (fp.y + 20.0).abs() > 1.0,
            "floor_point must land on surrounding z=0 floor instead of 1.02m center dais: {fp:?}"
        );
    }

    #[test]
    fn classify_cell_topology_ignores_false_ceiling_attic_in_tall_rooms() {
        // Mirrors Assassin's Roost 0x880202C0 <-> 0x880202B3: 6.0m-tall EnvCell shells anchored
        // at z=0.0 containing a solid 10m x 10m static false-ceiling slab at z=3.25 (sealed attic
        // from z=3.25..6.0) and an origin blocked by a pillar/corner. Both portal `floor_center`
        // and cell `floor_point` must resolve onto the z=0.0 walkable floor, never z=3.25.
        let cell_a = Guid(0x8802_02C0);
        let cell_b = Guid(0x8802_02B3);
        let tall_portal_a_to_b = vec![
            Vector3::new(235.0, -25.0, 0.0),
            Vector3::new(235.0, -15.0, 0.0),
            Vector3::new(235.0, -15.0, 6.0),
            Vector3::new(235.0, -25.0, 6.0),
        ];

        let raw = vec![
            CellTopology {
                cell_id: cell_a,
                origin: Vector3::new(240.0, -20.0, 0.0),
                seen_outside: false,
                visible_cells: vec![cell_b],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(cell_b),
                    is_outdoor: false,
                    center: Vector3::new(235.0, -20.0, 3.0),
                    outward_normal: Vector3::new(-1.0, 0.0, 0.0),
                    vertices: tall_portal_a_to_b.clone(),
                }],
            },
            CellTopology {
                cell_id: cell_b,
                origin: Vector3::new(230.0, -20.0, 0.0),
                seen_outside: false,
                visible_cells: vec![cell_a],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(cell_a),
                    is_outdoor: false,
                    center: Vector3::new(235.0, -20.0, 3.0),
                    outward_normal: Vector3::new(1.0, 0.0, 0.0),
                    vertices: tall_portal_a_to_b,
                }],
            },
        ];

        let projected = classify_cell_topology_with_probes(
            raw,
            |cell_id, _x, _y, start_z| {
                // Probes starting above the 3.25m false-ceiling slab land on the attic top face;
                // probes starting below it hit the real z=0.0 puzzle floor.
                Some(FloorProbeSample {
                    z: if start_z >= 3.25 { 3.25 } else { 0.0 },
                    normal_z: 1.0,
                    cell_id: Some(cell_id),
                })
            },
            |cell_id, x, y, _z, sample_cell_id| {
                // Cell origins sit inside a corner/pillar so `resolve_cell_floor_point` must use
                // the portal fallback rather than Step 1 (`origin`).
                let blocked_origin = (x - 240.0).abs() < 0.5 && (y + 20.0).abs() < 0.5
                    || (x - 230.0).abs() < 0.5 && (y + 20.0).abs() < 0.5;
                sample_cell_id == Some(cell_id) && !blocked_origin
            },
            |_from_cell, _start, _end| true,
        );

        for cell in &projected {
            let portal = &cell.portals[0];
            assert!(portal.walkable);
            assert!(
                (portal.floor_center.z - PORTAL_FLOOR_CENTER_LIFT).abs() < 0.01,
                "tall false-ceiling portal must resolve floor_center near z=0, got {:?}",
                portal.floor_center
            );
            let fp = cell
                .floor_point
                .expect("false-ceiling room must resolve walkable floor_point");
            assert!(
                fp.z.abs() < 0.01,
                "false-ceiling room floor_point must be z=0.0 (not 3.25 attic), got {fp:?}"
            );
        }
    }

    #[test]
    fn classify_cell_topology_rejects_static_grate_and_routes_around_center_pillar() {
        // Mirrors Impious Temple 0x015E02F8 <-> 0x015E02F7 (floor-to-ceiling static metal grate
        // across the entire 4.4m doorway -> `None`) vs a wide archway with only a center pillar
        // (side strip remains clear -> `Walk` with off-center `floor_center`).
        let corridor = Guid(0x015E_02F8);
        let grated_arch = Guid(0x015E_02F7);
        let pillared_hall = Guid(0x015E_02FD);
        let origin = Vector3::new(100.0, -90.0, 18.0);

        let raw = vec![
            CellTopology {
                cell_id: corridor,
                origin,
                seen_outside: false,
                visible_cells: vec![grated_arch, pillared_hall],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(grated_arch),
                        is_outdoor: false,
                        center: Vector3::new(100.2, -90.0, 20.0),
                        outward_normal: Vector3::new(-1.0, 0.0, 0.0),
                        vertices: vec![
                            Vector3::new(100.2, -92.2, 18.0),
                            Vector3::new(100.2, -87.8, 18.0),
                            Vector3::new(100.2, -87.8, 22.0),
                            Vector3::new(100.2, -92.2, 22.0),
                        ],
                    },
                    CellPortalTopology {
                        other_cell_id: Some(pillared_hall),
                        is_outdoor: false,
                        center: Vector3::new(102.6, -95.0, 20.0),
                        outward_normal: Vector3::new(0.0, -1.0, 0.0),
                        vertices: vec![
                            Vector3::new(100.2, -95.0, 18.0),
                            Vector3::new(105.0, -95.0, 18.0),
                            Vector3::new(105.0, -95.0, 22.0),
                            Vector3::new(100.2, -95.0, 22.0),
                        ],
                    },
                ],
            },
            CellTopology {
                cell_id: grated_arch,
                origin,
                seen_outside: false,
                visible_cells: vec![corridor],
                portals: vec![],
            },
            CellTopology {
                cell_id: pillared_hall,
                origin,
                seen_outside: false,
                visible_cells: vec![corridor],
                portals: vec![],
            },
        ];

        let projected = classify_cell_topology_with_probes(
            raw,
            |cell_id, _x, _y, _start_z| {
                Some(FloorProbeSample {
                    z: 18.0,
                    normal_z: 1.0,
                    cell_id: Some(cell_id),
                })
            },
            |cell_id, _x, _y, _z, sample_cell_id| sample_cell_id == Some(cell_id),
            |_from_cell_id, start, end| {
                // Static metal grate seals x = 100.19 across all y.
                let crosses_grate = (start.x >= 100.19 && end.x <= 100.19)
                    || (start.x <= 100.19 && end.x >= 100.19);
                if crosses_grate {
                    return false;
                }
                // Narrow central pillar at (102.6, -95.0) blocks only the centerline strip.
                let mid_x = 0.5 * (start.x + end.x);
                let mid_y = 0.5 * (start.y + end.y);
                !((mid_y + 95.0).abs() < 0.5 && (mid_x - 102.6).abs() < 0.4)
            },
        );

        let grate_portal = &projected[0].portals[0];
        assert!(!grate_portal.walkable);
        assert_eq!(grate_portal.traversal, PortalTraversalKind::None);

        let pillar_portal = &projected[0].portals[1];
        assert!(pillar_portal.walkable);
        assert_eq!(pillar_portal.traversal, PortalTraversalKind::Walk);
        assert!(
            (pillar_portal.floor_center.x - 102.6).abs() > 0.4,
            "wide portal with center pillar should pick an unobstructed side strip: {pillar_portal:?}"
        );
    }

    #[test]
    fn classify_cell_topology_thin_exterior_vestibule_retries_past_outdoor_overshoot() {
        // Mirrors a 0.40m exterior doorway vestibule (e.g. Holtburg shop 0xA9B40145) on raised
        // ground: probing 0.40m across the interior portal lands on the outdoor boundary
        // (`cell_id: None`) where terrain sits 3m lower; retrying at 0.15m stays inside the
        // vestibule (`cell_id: Some(vestibule)`) and classifies the doorway as `Walk`.
        let room = Guid(0xA9B4_0143);
        let vestibule = Guid(0xA9B4_0145);
        let origin = Vector3::new(130.5, 11.5, 94.0);

        let raw = vec![
            CellTopology {
                cell_id: room,
                origin,
                seen_outside: true,
                visible_cells: vec![vestibule],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(vestibule),
                    is_outdoor: false,
                    center: Vector3::new(136.7, 5.15, 95.25),
                    outward_normal: Vector3::new(-1.0, 0.0, 0.0),
                    vertices: vec![
                        Vector3::new(136.7, 4.2, 94.0),
                        Vector3::new(136.7, 6.1, 94.0),
                        Vector3::new(136.7, 6.1, 96.5),
                        Vector3::new(136.7, 4.2, 96.5),
                    ],
                }],
            },
            CellTopology {
                cell_id: vestibule,
                origin,
                seen_outside: true,
                visible_cells: vec![room],
                portals: vec![],
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |cell_id, x, _y, _start_z| {
            if x <= 136.31 {
                // Overshot the 0.40m vestibule onto lower outdoor terrain.
                Some(FloorProbeSample {
                    z: 91.0,
                    normal_z: 1.0,
                    cell_id: None,
                })
            } else {
                Some(FloorProbeSample {
                    z: 94.0,
                    normal_z: 1.0,
                    cell_id: Some(cell_id),
                })
            }
        });

        let to_vestibule = &projected[0].portals[0];
        assert!(to_vestibule.walkable);
        assert_eq!(to_vestibule.traversal, PortalTraversalKind::Walk);
    }

    #[test]
    fn classify_cell_topology_elevated_outdoor_doorways_probe_outdoor_floor_and_reject_windows() {
        // Multi-story buildings and towers share their ground-floor `origin.z` across upper-story
        // cells. Outdoor portal classification must probe actual 3D floors on both sides rather
        // than rejecting every elevated doorway against `origin.z`.
        let cell_id = Guid(0x4823_0101);
        let landblock = Guid(0x4823_FFFF);
        let origin = Vector3::new(156.0, 12.0, 64.0);

        let raw = vec![CellTopology {
            cell_id,
            origin,
            seen_outside: true,
            visible_cells: vec![],
            portals: vec![
                // 1. Elevated doorway opening onto an exterior static ramp landing at z=130.0.
                CellPortalTopology {
                    other_cell_id: None,
                    is_outdoor: true,
                    center: Vector3::new(156.0, 16.0, 131.25),
                    outward_normal: Vector3::new(0.0, 1.0, 0.0),
                    vertices: vec![
                        Vector3::new(155.075, 16.0, 130.0),
                        Vector3::new(156.925, 16.0, 130.0),
                        Vector3::new(156.925, 16.0, 132.5),
                        Vector3::new(155.075, 16.0, 132.5),
                    ],
                },
                // 2. Elevated window whose sill sits 1.2m above both indoor and outdoor floors.
                CellPortalTopology {
                    other_cell_id: None,
                    is_outdoor: true,
                    center: Vector3::new(160.0, 16.0, 132.1),
                    outward_normal: Vector3::new(0.0, 1.0, 0.0),
                    vertices: vec![
                        Vector3::new(159.0, 16.0, 131.2),
                        Vector3::new(161.0, 16.0, 131.2),
                        Vector3::new(161.0, 16.0, 133.0),
                        Vector3::new(159.0, 16.0, 133.0),
                    ],
                },
                // 3. Elevated doorway with no exterior balcony, dropping 3.6m to terrain below.
                CellPortalTopology {
                    other_cell_id: None,
                    is_outdoor: true,
                    center: Vector3::new(164.0, 16.0, 129.0),
                    outward_normal: Vector3::new(0.0, 1.0, 0.0),
                    vertices: vec![
                        Vector3::new(163.0, 16.0, 127.6),
                        Vector3::new(165.0, 16.0, 127.6),
                        Vector3::new(165.0, 16.0, 130.4),
                        Vector3::new(163.0, 16.0, 130.4),
                    ],
                },
            ],
        }];

        let projected = classify_cell_topology_with_probe(raw, |probe_cell, x, _y, _start_z| {
            let is_outdoor = probe_cell == landblock;
            let hit_cell = (!is_outdoor).then_some(probe_cell);
            if x < 162.0 {
                Some(FloorProbeSample {
                    z: 130.0,
                    normal_z: 1.0,
                    cell_id: hit_cell,
                })
            } else {
                Some(FloorProbeSample {
                    z: if is_outdoor { 124.0 } else { 127.6 },
                    normal_z: 1.0,
                    cell_id: hit_cell,
                })
            }
        });

        let portals = &projected[0].portals;
        assert!(
            portals[0].walkable && portals[0].traversal == PortalTraversalKind::Walk,
            "elevated doorway onto static outdoor landing must be walkable: {:?}",
            portals[0]
        );
        assert!(
            !portals[1].walkable && portals[1].traversal == PortalTraversalKind::None,
            "elevated window above floor on both sides must stay non-traversable: {:?}",
            portals[1]
        );
        assert!(
            !portals[2].walkable
                && portals[2].traversal == PortalTraversalKind::Drop
                && portals[2]
                    .drop_height
                    .is_some_and(|d| (d - 3.6).abs() < 1e-3),
            "elevated doorway with lower outdoor terrain must classify as Drop: {:?}",
            portals[2]
        );
    }

    #[test]
    fn classify_cell_topology_rejects_outdoor_roof_portals_short_windows_and_exterior_ramp_hits() {
        // Mirrors Mayoi shop roof/window geometry (`0xE6320118` horizontal skylight above floor
        // z=28.0 and `0xE6320116` 1.0m x 1.0m upper-floor window), where probing above the
        // aperture hits the building's sloped exterior roof (`cell_id: None`). Neither short
        // outdoor portals nor indoor horizontal portals backed only by exterior roof geometry
        // may classify as walkable stair ramps.
        let shop_floor = Guid(0xE632_0118);
        let upper_room = Guid(0xE632_0116);
        let attic_cell = Guid(0xE632_0119);
        let origin = Vector3::new(38.0, 35.0, 28.0);

        let raw = vec![
            CellTopology {
                cell_id: shop_floor,
                origin,
                seen_outside: true,
                visible_cells: vec![attic_cell],
                portals: vec![
                    // 1. Horizontal outdoor ceiling/skylight portal 5m above the floor (height=0).
                    CellPortalTopology {
                        other_cell_id: None,
                        is_outdoor: true,
                        center: Vector3::new(36.1, 31.7, 33.0),
                        outward_normal: Vector3::new(0.0, 0.0, 1.0),
                        vertices: vec![
                            Vector3::new(30.0, 25.0, 33.0),
                            Vector3::new(43.5, 25.0, 33.0),
                            Vector3::new(43.5, 38.0, 33.0),
                            Vector3::new(30.0, 38.0, 33.0),
                        ],
                    },
                    // 2. Indoor horizontal ceiling portal whose probe hits only an exterior roof.
                    CellPortalTopology {
                        other_cell_id: Some(attic_cell),
                        is_outdoor: false,
                        center: Vector3::new(36.1, 31.7, 33.0),
                        outward_normal: Vector3::new(0.0, 0.0, 1.0),
                        vertices: vec![
                            Vector3::new(34.0, 30.0, 33.0),
                            Vector3::new(38.0, 30.0, 33.0),
                            Vector3::new(38.0, 34.0, 33.0),
                            Vector3::new(34.0, 34.0, 33.0),
                        ],
                    },
                ],
            },
            CellTopology {
                cell_id: upper_room,
                origin: Vector3::new(38.0, 35.0, 33.5),
                seen_outside: true,
                visible_cells: vec![],
                portals: vec![
                    // 3. 1.0m x 1.0m outdoor window shorter than `WALKABLE_PORTAL_MIN_HEIGHT`.
                    CellPortalTopology {
                        other_cell_id: None,
                        is_outdoor: true,
                        center: Vector3::new(43.5, 35.0, 34.5),
                        outward_normal: Vector3::new(1.0, 0.0, 0.0),
                        vertices: vec![
                            Vector3::new(43.5, 34.5, 34.0),
                            Vector3::new(43.5, 35.5, 34.0),
                            Vector3::new(43.5, 35.5, 35.0),
                            Vector3::new(43.5, 34.5, 35.0),
                        ],
                    },
                ],
            },
            CellTopology {
                cell_id: attic_cell,
                origin: Vector3::new(38.0, 35.0, 33.0),
                seen_outside: false,
                visible_cells: vec![shop_floor],
                portals: vec![],
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |probe_cell, _x, _y, _start_z| {
            // Return an indoor slope hit for `upper_room` (proving `!portal.is_outdoor` rejects
            // short outdoor windows independently of `cell_id`) and an exterior roof hit
            // (`cell_id: None`) for `shop_floor`/`attic_cell` (proving indoor horizontal portals
            // ignore exterior roof geometry).
            Some(FloorProbeSample {
                z: 33.39,
                normal_z: 0.82,
                cell_id: (probe_cell == upper_room).then_some(upper_room),
            })
        });

        let roof_portal = &projected[0].portals[0];
        assert!(
            !roof_portal.walkable && roof_portal.traversal == PortalTraversalKind::None,
            "horizontal outdoor roof portal must not be walkable: {roof_portal:?}"
        );

        let indoor_ceiling = &projected[0].portals[1];
        assert!(
            !indoor_ceiling.walkable && indoor_ceiling.traversal == PortalTraversalKind::None,
            "indoor horizontal portal must ignore exterior roof hits (cell_id: None): {indoor_ceiling:?}"
        );

        let small_window = &projected[1].portals[0];
        assert!(
            !small_window.walkable && small_window.traversal == PortalTraversalKind::None,
            "1.0m x 1.0m outdoor window must not be walkable: {small_window:?}"
        );
    }

    #[test]
    fn classify_cell_topology_walks_horizontal_cave_mouth_over_thin_transition_slice() {
        // Mirrors Cave of Alabree (`0xA7B3`): `0xA7B30101` holds the sloped indoor cave ramp
        // (`normal.z ≈ 0.786`), `0xA7B30102` is a 0.12m-tall horizontal transition slice above it,
        // and `0xA7B30103` is the entrance vestibule at `z = 30.124`. Probing down through the
        // horizontal `0xA7B30102 <-> 0xA7B30103` aperture hits the ramp in `0xA7B30101`, which is
        // an immediate indoor neighbor of `0xA7B30102`, so both directions must classify as `Walk`.
        let ramp_cell = Guid(0xA7B3_0101);
        let slice_cell = Guid(0xA7B3_0102);
        let vestibule_cell = Guid(0xA7B3_0103);
        let origin = Vector3::new(102.2, 135.3, 30.0);
        let horiz_verts = vec![
            Vector3::new(100.6, 134.1, 30.124),
            Vector3::new(105.4, 132.8, 30.124),
            Vector3::new(105.6, 137.9, 30.124),
            Vector3::new(100.7, 136.7, 30.124),
        ];

        let raw = vec![
            CellTopology {
                cell_id: ramp_cell,
                origin,
                seen_outside: true,
                visible_cells: vec![slice_cell],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(slice_cell),
                    is_outdoor: false,
                    center: Vector3::new(103.1, 135.4, 30.06),
                    outward_normal: Vector3::new(0.0, 0.0, 1.0),
                    vertices: vec![
                        Vector3::new(100.6, 134.1, 30.0),
                        Vector3::new(105.4, 132.8, 30.0),
                        Vector3::new(105.6, 137.9, 30.12),
                        Vector3::new(100.7, 136.7, 30.12),
                    ],
                }],
            },
            CellTopology {
                cell_id: slice_cell,
                origin,
                seen_outside: true,
                visible_cells: vec![ramp_cell, vestibule_cell],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(ramp_cell),
                        is_outdoor: false,
                        center: Vector3::new(103.1, 135.4, 30.06),
                        outward_normal: Vector3::new(0.0, 0.0, -1.0),
                        vertices: vec![
                            Vector3::new(100.6, 134.1, 30.0),
                            Vector3::new(105.4, 132.8, 30.0),
                            Vector3::new(105.6, 137.9, 30.12),
                            Vector3::new(100.7, 136.7, 30.12),
                        ],
                    },
                    CellPortalTopology {
                        other_cell_id: Some(vestibule_cell),
                        is_outdoor: false,
                        center: Vector3::new(103.1, 135.4, 30.124),
                        outward_normal: Vector3::new(0.0, 0.0, 1.0),
                        vertices: horiz_verts.clone(),
                    },
                ],
            },
            CellTopology {
                cell_id: vestibule_cell,
                origin,
                seen_outside: true,
                visible_cells: vec![slice_cell],
                portals: vec![CellPortalTopology {
                    other_cell_id: Some(slice_cell),
                    is_outdoor: false,
                    center: Vector3::new(103.1, 135.4, 30.124),
                    outward_normal: Vector3::new(0.0, 0.0, -1.0),
                    vertices: horiz_verts,
                }],
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |_probe_cell, x, _y, _start_z| {
            // Sloped cave ramp owned by `ramp_cell`, highest near x=101.25 (z=29.65).
            let z = if x < 102.0 { 29.65 } else { 28.21 };
            Some(FloorProbeSample {
                z,
                normal_z: 0.786,
                cell_id: Some(ramp_cell),
            })
        });

        let slice_to_vestibule = &projected[1].portals[1];
        let vestibule_to_slice = &projected[2].portals[0];
        assert!(
            slice_to_vestibule.walkable
                && slice_to_vestibule.traversal == PortalTraversalKind::Walk,
            "slice -> vestibule horizontal cave-mouth aperture must be Walk: {slice_to_vestibule:?}"
        );
        assert!(
            vestibule_to_slice.walkable
                && vestibule_to_slice.traversal == PortalTraversalKind::Walk,
            "vestibule -> slice horizontal cave-mouth aperture must be Walk: {vestibule_to_slice:?}"
        );
    }

    #[test]
    fn vertically_split_coplanar_portals_merge_into_walkable_doorway() {
        let cell_a = Guid(0x8493_0113);
        let cell_b = Guid(0x8493_011B);
        let origin = Vector3::new(159.65, 131.12, 224.0);
        let lower = vec![
            Vector3::new(159.65, 136.38, 223.2),
            Vector3::new(159.65, 138.38, 223.2),
            Vector3::new(159.65, 138.38, 224.0),
            Vector3::new(159.65, 136.38, 224.0),
        ];
        let upper = vec![
            Vector3::new(159.65, 136.38, 224.0),
            Vector3::new(159.65, 138.38, 224.0),
            Vector3::new(159.65, 138.38, 226.0),
            Vector3::new(159.65, 136.38, 226.0),
        ];
        let raw = vec![
            CellTopology {
                cell_id: cell_a,
                origin,
                seen_outside: true,
                visible_cells: vec![cell_b],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(cell_b),
                        is_outdoor: false,
                        center: Vector3::new(159.65, 137.38, 225.0),
                        outward_normal: Vector3::new(1.0, 0.0, 0.0),
                        vertices: upper.clone(),
                    },
                    CellPortalTopology {
                        other_cell_id: Some(cell_b),
                        is_outdoor: false,
                        center: Vector3::new(159.65, 137.38, 223.6),
                        outward_normal: Vector3::new(1.0, 0.0, 0.0),
                        vertices: lower.clone(),
                    },
                ],
            },
            CellTopology {
                cell_id: cell_b,
                origin,
                seen_outside: true,
                visible_cells: vec![cell_a],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(cell_a),
                        is_outdoor: false,
                        center: Vector3::new(159.65, 137.38, 225.0),
                        outward_normal: Vector3::new(-1.0, 0.0, 0.0),
                        vertices: upper,
                    },
                    CellPortalTopology {
                        other_cell_id: Some(cell_a),
                        is_outdoor: false,
                        center: Vector3::new(159.65, 137.38, 223.6),
                        outward_normal: Vector3::new(-1.0, 0.0, 0.0),
                        vertices: lower,
                    },
                ],
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |probe_cell, _x, _y, _start_z| {
            Some(FloorProbeSample {
                z: 223.2,
                normal_z: 1.0,
                cell_id: Some(probe_cell),
            })
        });
        assert_eq!(projected[0].portals.len(), 1);
        let portal = &projected[0].portals[0];
        assert!(
            portal.walkable && portal.traversal == PortalTraversalKind::Walk,
            "merged split doorway must classify as Walk: {portal:?}"
        );
        assert!((portal.min_z - 223.2).abs() < 1e-3);
        assert!((portal.height - 2.8).abs() < 1e-3);
    }

    #[test]
    fn vertically_split_multi_cell_doorway_stack_resolves_full_headroom() {
        // Models Asheron's Castle courtyard entrance (0xD599014C -> {0x0143, 0x0142, 0x0141},
        // 0x0143 -> 0x0144 under horizontal ceiling portal 0x0143 -> 0x0142, and slanted outdoor
        // doorstep 0x0144 -> Outdoor touching 0x0142 -> Outdoor at z=375.0), plus an isolated
        // 1.0m low window on an adjacent wall that must remain `None`.
        let room = Guid(0xD599_014C);
        let low_inner = Guid(0xD599_0143);
        let mid_air = Guid(0xD599_0142);
        let top_air = Guid(0xD599_0141);
        let doorstep = Guid(0xD599_0144);
        let origin = Vector3::new(156.0, 180.0, 374.0);

        let rect_x = |x: f32, y0: f32, y1: f32, z0: f32, z1: f32| {
            vec![
                Vector3::new(x, y0, z0),
                Vector3::new(x, y1, z0),
                Vector3::new(x, y1, z1),
                Vector3::new(x, y0, z1),
            ]
        };
        let horiz = |x0: f32, x1: f32, y0: f32, y1: f32, z: f32| {
            vec![
                Vector3::new(x0, y0, z),
                Vector3::new(x1, y0, z),
                Vector3::new(x1, y1, z),
                Vector3::new(x0, y1, z),
            ]
        };
        // Slanted outdoor threshold: bottom at x=163.0, top at x=162.5 matching `mid_air -> Outdoor`.
        let slanted_outdoor = vec![
            Vector3::new(163.0, 173.0, 374.0),
            Vector3::new(163.0, 176.0, 374.0),
            Vector3::new(162.5, 176.0, 375.0),
            Vector3::new(162.5, 173.0, 375.0),
        ];

        let raw = vec![
            CellTopology {
                cell_id: room,
                origin,
                seen_outside: true,
                visible_cells: vec![low_inner, mid_air, top_air],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(low_inner),
                        is_outdoor: false,
                        center: Vector3::new(161.0, 174.5, 374.5),
                        outward_normal: Vector3::new(1.0, 0.0, 0.0),
                        vertices: rect_x(161.0, 173.0, 176.0, 374.0, 375.0),
                    },
                    CellPortalTopology {
                        other_cell_id: Some(mid_air),
                        is_outdoor: false,
                        center: Vector3::new(161.0, 174.5, 376.0),
                        outward_normal: Vector3::new(1.0, 0.0, 0.0),
                        vertices: rect_x(161.0, 173.0, 176.0, 375.0, 377.0),
                    },
                    CellPortalTopology {
                        other_cell_id: Some(top_air),
                        is_outdoor: false,
                        center: Vector3::new(161.0, 174.5, 379.0),
                        outward_normal: Vector3::new(1.0, 0.0, 0.0),
                        vertices: rect_x(161.0, 172.0, 177.0, 377.0, 381.0),
                    },
                    // Standalone 1.0m low window on a separate wall (no stacked portal above).
                    CellPortalTopology {
                        other_cell_id: None,
                        is_outdoor: true,
                        center: Vector3::new(150.0, 180.0, 374.5),
                        outward_normal: Vector3::new(-1.0, 0.0, 0.0),
                        vertices: rect_x(150.0, 178.5, 181.5, 374.0, 375.0),
                    },
                ],
            },
            CellTopology {
                cell_id: low_inner,
                origin,
                seen_outside: false,
                visible_cells: vec![room, mid_air, doorstep],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(room),
                        is_outdoor: false,
                        center: Vector3::new(161.0, 174.5, 374.5),
                        outward_normal: Vector3::new(-1.0, 0.0, 0.0),
                        vertices: rect_x(161.0, 173.0, 176.0, 374.0, 375.0),
                    },
                    CellPortalTopology {
                        other_cell_id: Some(doorstep),
                        is_outdoor: false,
                        center: Vector3::new(162.0, 174.5, 374.5),
                        outward_normal: Vector3::new(1.0, 0.0, 0.0),
                        vertices: rect_x(162.0, 173.0, 176.0, 374.0, 375.0),
                    },
                    CellPortalTopology {
                        other_cell_id: Some(mid_air),
                        is_outdoor: false,
                        center: Vector3::new(161.5, 174.5, 375.0),
                        outward_normal: Vector3::new(0.0, 0.0, 1.0),
                        vertices: horiz(161.0, 162.5, 173.0, 176.0, 375.0),
                    },
                ],
            },
            CellTopology {
                cell_id: mid_air,
                origin,
                seen_outside: true,
                visible_cells: vec![room, low_inner, top_air],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(room),
                        is_outdoor: false,
                        center: Vector3::new(161.0, 174.5, 376.0),
                        outward_normal: Vector3::new(-1.0, 0.0, 0.0),
                        vertices: rect_x(161.0, 173.0, 176.0, 375.0, 377.0),
                    },
                    CellPortalTopology {
                        other_cell_id: None,
                        is_outdoor: true,
                        center: Vector3::new(162.5, 174.5, 376.0),
                        outward_normal: Vector3::new(1.0, 0.0, 0.0),
                        vertices: rect_x(162.5, 173.0, 176.0, 375.0, 377.0),
                    },
                    CellPortalTopology {
                        other_cell_id: Some(top_air),
                        is_outdoor: false,
                        center: Vector3::new(161.75, 174.5, 377.0),
                        outward_normal: Vector3::new(0.0, 0.0, 1.0),
                        vertices: horiz(161.0, 162.5, 173.0, 176.0, 377.0),
                    },
                    CellPortalTopology {
                        other_cell_id: Some(low_inner),
                        is_outdoor: false,
                        center: Vector3::new(161.5, 174.5, 375.0),
                        outward_normal: Vector3::new(0.0, 0.0, -1.0),
                        vertices: horiz(161.0, 162.5, 173.0, 176.0, 375.0),
                    },
                ],
            },
            CellTopology {
                cell_id: top_air,
                origin,
                seen_outside: true,
                visible_cells: vec![room, mid_air],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(room),
                        is_outdoor: false,
                        center: Vector3::new(161.0, 174.5, 379.0),
                        outward_normal: Vector3::new(-1.0, 0.0, 0.0),
                        vertices: rect_x(161.0, 172.0, 177.0, 377.0, 381.0),
                    },
                    CellPortalTopology {
                        other_cell_id: None,
                        is_outdoor: true,
                        center: Vector3::new(162.5, 174.5, 379.0),
                        outward_normal: Vector3::new(1.0, 0.0, 0.0),
                        vertices: rect_x(162.5, 172.0, 177.0, 377.0, 381.0),
                    },
                ],
            },
            CellTopology {
                cell_id: doorstep,
                origin,
                seen_outside: true,
                visible_cells: vec![low_inner],
                portals: vec![
                    CellPortalTopology {
                        other_cell_id: Some(low_inner),
                        is_outdoor: false,
                        center: Vector3::new(162.0, 174.5, 374.5),
                        outward_normal: Vector3::new(-1.0, 0.0, 0.0),
                        vertices: rect_x(162.0, 173.0, 176.0, 374.0, 375.0),
                    },
                    CellPortalTopology {
                        other_cell_id: None,
                        is_outdoor: true,
                        center: Vector3::new(162.75, 174.5, 374.5),
                        outward_normal: Vector3::new(1.0, 0.0, 0.0),
                        vertices: slanted_outdoor,
                    },
                ],
            },
        ];

        let projected = classify_cell_topology_with_probe(raw, |probe_cell, _x, _y, _start_z| {
            let hit_cell = if (probe_cell.0 & 0xffff) == 0xffff {
                None
            } else {
                Some(probe_cell)
            };
            Some(FloorProbeSample {
                z: 374.0,
                normal_z: 1.0,
                cell_id: hit_cell,
            })
        });

        let by_id = |id: Guid| projected.iter().find(|c| c.cell_id == id).unwrap();
        let room_c = by_id(room);
        let to_low = room_c
            .portals
            .iter()
            .find(|p| p.other_cell_id == Some(low_inner))
            .unwrap();
        let to_mid = room_c
            .portals
            .iter()
            .find(|p| p.other_cell_id == Some(mid_air))
            .unwrap();
        let to_top = room_c
            .portals
            .iter()
            .find(|p| p.other_cell_id == Some(top_air))
            .unwrap();
        let low_window = room_c.portals.iter().find(|p| p.is_outdoor).unwrap();
        assert_eq!(to_low.traversal, PortalTraversalKind::Walk);
        assert!(
            (to_low.height - 7.0).abs() < 1e-3,
            "stacked bottom doorway slice should report resolved physical height, got {}",
            to_low.height
        );
        assert_eq!(to_mid.traversal, PortalTraversalKind::None);
        assert_eq!(to_top.traversal, PortalTraversalKind::None);
        assert_eq!(
            low_window.traversal,
            PortalTraversalKind::None,
            "isolated 1.0m low window without stacked portal above must remain None"
        );

        let low_c = by_id(low_inner);
        assert_eq!(
            low_c
                .portals
                .iter()
                .find(|p| p.other_cell_id == Some(room))
                .unwrap()
                .traversal,
            PortalTraversalKind::Walk
        );
        assert_eq!(
            low_c
                .portals
                .iter()
                .find(|p| p.other_cell_id == Some(doorstep))
                .unwrap()
                .traversal,
            PortalTraversalKind::Walk
        );

        let step_c = by_id(doorstep);
        assert_eq!(
            step_c
                .portals
                .iter()
                .find(|p| p.other_cell_id == Some(low_inner))
                .unwrap()
                .traversal,
            PortalTraversalKind::Walk
        );
        assert_eq!(
            step_c
                .portals
                .iter()
                .find(|p| p.is_outdoor)
                .unwrap()
                .traversal,
            PortalTraversalKind::Walk
        );
    }
}
