//! Cell-keyed 3D indoor geometric pathfinding over a resident [`CollisionScene`].
//!
//! Solves multi-cell indoor routing (T-staircases, curved spiral stairwells, central pillars,
//! stacked bridges over pits, and thin doorway vestibules) directly against the authoritative
//! BSP collision geometry, returning drop-preserving, capsule-cleared, string-pulled waypoints.

use std::collections::{BinaryHeap, HashMap, HashSet};

use holtburger_common::{Guid, Vector3, position::WorldPosition};
use holtburger_content::{CellCollisionPortalTarget, CellVolume};

use super::door_obstacle::{
    AnchoredDoorObstacle, AnchoredObstacleVolume, DoorApproachPrefix, PASS2_DOOR_TIEBREAK_M,
    PathDoorObstacle, PathSolidObstacle, blocking_door_on_segment,
    blocking_door_on_segment_ignoring_point_doors, door_approach_prefix, point_hits_door,
    point_hits_solid_obstacle, segment_enters_circle_2d, segment_point_distance_2d_sq,
    solid_obstacle_blocks_segment,
};
use super::path_common::{
    AstarState, MAX_PATH_WAYPOINTS, OpenEntry, chebyshev_ring, downsample_waypoints,
    expand_8_connected, polyline_distance_from, string_pull_indices,
};
use super::{
    CollisionQueryPolicy, CollisionScene, PhysicalCollisionFilter, PortalTraversalPolicy,
    SpatialMembership, StaticSurfaceRayRequest, anchor_to_landblock, landblock_key,
    portal_centroid, portal_target_direction, volume_reaches,
};
use crate::{RETAIL_GROUNDED_STEP_DOWN_M, RETAIL_GROUNDED_STEP_UP_M, RETAIL_WALKABLE_NORMAL_Z};

/// Maximum distinct stacked floor layers peeled inside a single `(cell_id, gx, gy)` column.
const MAX_FLOOR_LAYERS_PER_CELL: usize = 4;
/// Minimum vertical clearance (meters) required for standing headroom inside a `CellVolume`.
const STANDING_HEADROOM_M: f32 = 1.55;
/// Small vertical lift (meters) above a floor hit to place foot-containment probes cleanly inside
/// the standing cell volume rather than on its lower boundary plane.
const FOOT_PROBE_LIFT_M: f32 = 0.05;
/// Chest-height probe offset (meters) above grounded feet for low-arch and balustrade checks.
const CHEST_CLEARANCE_LIFT_M: f32 = 1.25;
/// Maximum A* node expansions to bound worst-case query latency.
const MAX_ASTAR_EXPANSIONS: usize = 20_000;
/// Maximum raw A* steps scanned per string-pull anchor (~48m at 0.75m spacing) so long 200m+
/// dungeon routes stay O(N) instead of O(N^2) during string-pulling.
const MAX_STRING_PULL_LOOKAHEAD_STEPS: usize = 64;
/// Extra horizontal buffer (meters) beyond `clearance_radius` tested at chest height to identify
/// `near_wall` nodes for centerline-hugging A* routing (capped at 0.80m so 45-deg stairs never
/// self-intersect at `CHEST_CLEARANCE_LIFT_M = 1.25m`).
const SOFT_WALL_CLEARANCE_EXTRA_M: f32 = 0.35;
const MAX_SOFT_WALL_CLEARANCE_RADIUS_M: f32 = 0.80;
/// Mild A* cost penalty (meters) for stepping onto a `near_wall` node so paths naturally ride
/// corridor and spiral-stair centerlines without blocking genuinely narrow catwalks or flights.
const NEAR_WALL_STEP_PENALTY_M: f32 = 0.35;
/// Cardinal probe offset (meters) used to detect unguarded indoor drop-offs (open ramp sides,
/// balconies, and catwalk edges) around a walkable floor node.
const DROP_EDGE_PROBE_OFFSET_M: f32 = 0.75;
/// Downward drop height (meters) treated as an unguarded physical edge-drop hazard. Grounded
/// edge protection trips around `>= 1.2m` (and sloped ramp lips lose margin before 1.5m), while
/// even the steepest retail walkable ramp (`normal.z = 0.664`) only drops `~0.85m` across
/// `DROP_EDGE_PROBE_OFFSET_M`.
const DROP_EDGE_THRESHOLD_M: f32 = 1.15;
/// Soft A* step penalty (meters) for walking alongside an unguarded drop lip (`near_drop_edge`).
/// Exceeds `NEAR_WALL_STEP_PENALTY_M` so unguarded ramps/walkways hug their safe centerline (or
/// walled side) rather than riding the cliff lip, while narrow catwalks remain traversable.
const NEAR_DROP_EDGE_STEP_PENALTY_M: f32 = 3.0;
/// Soft A* step penalty (meters) for borderline walkable step-downs in `(DROP_EDGE_THRESHOLD_M,
/// RETAIL_GROUNDED_STEP_DOWN_M]` so paths finish descending a ramp rather than stepping sideways
/// off a 1.5m ramp lip where physical edge protection can snag.
const BORDERLINE_STEP_DOWN_PENALTY_M: f32 = 4.0;
/// Sphere radius (meters) used to test whether a static wall or balustrade guards a cardinal
/// drop-edge probe direction at waist height.
const DROP_EDGE_GUARD_SWEEP_RADIUS_M: f32 = 0.25;
/// Soft A* edge penalty (meters) for taking a > 1.5m drop edge so nearby walkable ramps/stairs
/// always win over balcony jump-drops when `maxDropHeight > 1.5`, while genuine one-way pits still
/// route cleanly.
const DROP_EDGE_PENALTY_M: f32 = 20.0;
/// Preferred and maximum horizontal offset (meters) from a drop lip for the post-drop landing
/// waypoint (`wp[dropIdx + 1]`). Advancing the landing waypoint past the immediate drop threshold
/// (`0.5–0.75m`) keeps `jump-to` targets clear of 3m doorway lintels and lip walls while staying
/// within effortless step-off / low-power jump reach.
const DROP_LANDING_TARGET_DIST_M: f32 = 3.0;
const DROP_LANDING_MAX_DIST_M: f32 = 3.75;
/// Adaptive fallback spacing and clearance (meters) tried once when a primary query returns
/// unreachable (not door-blocked) due to a narrow cave arch or tight doorway pinch.
const NARROW_FALLBACK_SPACING_M: f32 = 0.5;
const NARROW_FALLBACK_CLEARANCE_RADIUS_M: f32 = 0.35;
/// Maximum horizontal chord length (meters) and vertical rise/drop (meters) merged during
/// string-pulling on sloped/stair segments, preserving smooth centerline arcs around spirals.
const MAX_SLOPE_STRING_PULL_CHORD_M: f32 = 2.5;
const MAX_SLOPE_STRING_PULL_DZ_M: f32 = 1.5;
/// Step increment (meters) when validating string-pulled shortcuts along grounded floors.
const STRING_PULL_STEP_M: f32 = 0.5;
/// Heavy Pass 2 cost penalty (meters) for crossing an `avoid_positions` hazard (such as a
/// non-target portal trigger) when no hazard-free corridor exists.
const AVOID_ZONE_STEP_PENALTY_M: f32 = 50.0;
/// Soft horizontal proximity halo (meters) beyond `radius + clearance_radius` around each
/// `avoid_positions` hazard (such as a non-target portal). Wide halls naturally route outside
/// this halo down the centerline, while genuinely cramped corridors can still pass through the
/// halo without triggering Pass 2.
const SOFT_AVOID_CLEARANCE_EXTRA_M: f32 = 1.5;
/// Soft A* edge penalty (meters) for traversing inside a portal hazard's soft proximity halo.
const NEAR_AVOID_STEP_PENALTY_M: f32 = 4.0;
/// Sub-step count used to verify floor continuity on sloped uphill steps exceeding
/// `RETAIL_GROUNDED_STEP_UP_M`, rejecting sheer furniture bases with beveled tops while
/// preserving continuous ramps and staircases.
const UPHILL_CONTINUITY_SUBSTEPS: usize = 4;
/// Maximum vertical slope ratio admitted per horizontal step on sloped stairs/ramps.
const MAX_SLOPE_RISE_PER_METER: f32 = 1.15;

/// Parameters for [`CollisionScene::find_indoor_path`].
#[derive(Debug, Clone)]
pub struct IndoorPathRequest<'a> {
    /// Start indoor position (must belong to a resident indoor cell).
    pub from: WorldPosition,
    /// Target indoor position (must belong to the same dungeon landblock as `from`).
    pub to: WorldPosition,
    /// Optional cell corridor constraining the search (auto-expanded by 1 portal hop so
    /// multi-cell staircase wings are never clipped). `None` searches lazily across the landblock.
    pub corridor_cell_ids: Option<&'a [Guid]>,
    /// Optional cell IDs excluded from routing.
    pub avoid_cell_ids: &'a [Guid],
    /// Optional `(position, radius)` horizontal hazard circles to avoid (for example, non-target
    /// world portal trigger hitboxes). Hazards whose radius covers `to` are automatically
    /// exempted so routing to an intended portal alcove succeeds, and starting inside a hazard
    /// permits stepping strictly outward.
    pub avoid_positions: &'a [(WorldPosition, f32)],
    /// Maximum downward step/drop height (meters) admitted per transition.
    pub max_drop_height: f32,
    /// Horizontal grid spacing (meters).
    pub spacing: f32,
    /// Horizontal capsule clearance radius (meters) from walls, pillars, and balustrades.
    pub clearance_radius: f32,
    /// Optional planar arrival tolerance (meters) around `to` (default `0.0`, range `[0.0, 16.0]`).
    /// When `> 0.0`, succeeds upon reaching any walkable, non-avoid floor node on the same level
    /// within `arrival_radius` of `to` without a closed door between that node and `to` — useful
    /// for targeting solid indoor props, chests, pedestals, or NPCs.
    pub arrival_radius: f32,
    /// Currently visible/retained solid closed doors to treat as obstacles.
    pub blocking_doors: &'a [PathDoorObstacle],
    /// Currently visible/retained solid non-door indoor entities (chests, statues, pedestals,
    /// levers, NPCs/vendors) to treat as impassable obstacles.
    pub solid_obstacles: &'a [PathSolidObstacle],
}

impl IndoorPathRequest<'_> {
    /// Default grid sample spacing (meters) for indoor geometric pathfinding.
    pub const DEFAULT_SPACING_M: f32 = 0.75;
    /// Minimum admitted indoor path grid spacing (meters).
    pub const MIN_SPACING_M: f32 = 0.4;
    /// Maximum admitted indoor path grid spacing (meters).
    pub const MAX_SPACING_M: f32 = 1.5;
    /// Default horizontal body clearance radius (meters) from walls, pillars, and balustrades.
    pub const DEFAULT_CLEARANCE_RADIUS_M: f32 = 0.45;
    /// Minimum admitted horizontal clearance radius (meters).
    pub const MIN_CLEARANCE_RADIUS_M: f32 = 0.25;
    /// Maximum admitted horizontal clearance radius (meters).
    pub const MAX_CLEARANCE_RADIUS_M: f32 = 1.0;
    /// Default goal arrival radius (meters) when exact destination snapping is desired.
    pub const DEFAULT_ARRIVAL_RADIUS_M: f32 = 0.0;
    /// Maximum admitted planar goal arrival radius (meters).
    pub const MAX_ARRIVAL_RADIUS_M: f32 = 16.0;
    /// Minimum admitted `max_drop_height` (meters).
    pub const MIN_DROP_HEIGHT_M: f32 = 0.5;
    /// Maximum admitted `max_drop_height` (meters). Matches `cell_topology`'s vertical drop-shaft
    /// probe limit so deep multi-cell dungeon chutes (e.g. 36m shafts) are routable.
    pub const MAX_DROP_HEIGHT_M: f32 = 48.0;
}

/// Maximum vertical portal hops walked through stacked floorless drop-shaft cells (e.g. a
/// 6-cell 36m vertical chute).
const MAX_DROP_SHAFT_CELL_HOPS: u8 = 8;

/// Structured diagnostic reason returned when [`IndoorPathResult::reachable`] is `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum IndoorPathFailureReason {
    /// Start position could not be grounded onto a walkable floor in its cell.
    StartOffMesh,
    /// Goal position could not be grounded onto a walkable floor in its cell (e.g. an empty
    /// upper-air ceiling cell or a point inside solid geometry).
    GoalOffMesh,
    /// All valid routes are blocked by a currently visible/retained solid closed door
    /// (`blocked_by_door`).
    BlockedByDoor,
    /// A* exhausted its expansion budget before reaching the goal.
    NodeBudgetExceeded,
    /// Search exhausted reachable cells without finding a valid route under the active
    /// `max_drop_height`, `corridor_cell_ids`, and `avoid_cell_ids` constraints.
    GoalUnreachable,
}

/// Result returned by [`CollisionScene::find_indoor_path`].
#[derive(Debug, Clone, PartialEq)]
pub struct IndoorPathResult {
    /// True when a complete collision-free route from `from` to `to` exists without hitting a
    /// closed blocking door.
    pub reachable: bool,
    /// Ordered, string-pulled `WorldPosition` waypoints (empty if unreachable or already at door).
    pub waypoints: Vec<WorldPosition>,
    /// Distinct indoor cell GUIDs traversed by `waypoints` in travel order.
    pub visited_cell_ids: Vec<Guid>,
    /// Total 3D polyline length of `waypoints` in meters.
    pub total_distance: f32,
    /// Present when all candidate routes are blocked by a currently known closed door; `waypoints`
    /// then contains the walkable prefix stopping ~1.5m in front of this door.
    pub blocked_by_door: Option<Guid>,
    /// 0-based indices in `waypoints` of pre-drop lip waypoints whose immediate successor is the
    /// post-drop landing (`drop > 1.5m`).
    pub drop_waypoint_indices: Vec<usize>,
    /// Structured reason when `reachable` is `false`; `None` when `reachable` is `true`.
    pub failure_reason: Option<IndoorPathFailureReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct NodeKey {
    cell_id: Guid,
    gx: i32,
    gy: i32,
    layer: u8,
}

#[derive(Debug, Clone, Copy)]
struct FloorNode {
    key: NodeKey,
    x: f32,
    y: f32,
    z: f32,
    normal_z: f32,
    /// True when static walls/pillars lie within soft wall-clearance margin at chest height.
    near_wall: bool,
}

impl FloorNode {
    fn pos(self) -> Vector3 {
        Vector3::new(self.x, self.y, self.z)
    }

    fn world_position(self) -> WorldPosition {
        WorldPosition {
            landblock_id: self.key.cell_id,
            coords: self.pos(),
            rotation: holtburger_common::Quaternion::identity(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PathStep {
    node: FloorNode,
    /// True when arriving at `node` required a drop greater than `RETAIL_GROUNDED_STEP_DOWN_M`.
    entered_via_drop: bool,
    /// Blocking door crossed to reach `node` (only set during Pass 2).
    crossed_door: Option<Guid>,
}

type IndoorAstarState = AstarState<NodeKey, FloorNode, (bool, Option<Guid>)>;

/// Weighted A* heuristic factor applied to indoor search priorities.
const INDOOR_HEURISTIC_WEIGHT: f32 = 1.2;

/// Small inward offset (meters) applied along a portal plane's inward normal when a downward
/// floor ray at a lattice coordinate falls into a sub-millimeter floating-point crack between
/// adjacent rotated EnvCell shells.
const PORTAL_SEAM_MICRO_PROBE_OFFSET_M: f32 = 0.02;
/// Maximum planar distance (meters) from a portal plane/aperture within which a missed floor ray
/// triggers the inward seam micro-probe.
const PORTAL_SEAM_PROXIMITY_M: f32 = 0.06;

#[derive(Debug, Clone, Copy)]
struct PortalSeamPlane {
    /// Unit horizontal XY vector pointing inward from the portal plane into the owning cell.
    inward_xy: (f32, f32),
    /// Reference point on the portal plane in landblock-local XY.
    point_xy: (f32, f32),
    /// Padded planar AABB of the portal aperture in landblock-local XY.
    min_xy: (f32, f32),
    max_xy: (f32, f32),
}

struct CellMeta<'a> {
    volume: &'a CellVolume,
    min_b: Vector3,
    max_b: Vector3,
    portal_neighbors: Vec<Guid>,
    /// Portal neighbors underneath `volume` across downward-facing portals (`outward_normal.z <
    /// -1e-3`). Covers both horizontal floor portals (elevated decks whose collision belongs to
    /// the lower cell's shell) and slanted trapezoidal hallway portals that lean over the adjacent
    /// cell's floor near the seam.
    below_portal_neighbors: Vec<Guid>,
    /// Portal neighbors above `volume` across upward-facing portals (`outward_normal.z > 1e-3`),
    /// used by backward bidirectional A* to walk up multi-cell drop shafts from landing cells.
    above_portal_neighbors: Vec<Guid>,
    /// Vertical / sloped portal boundary planes for seam-crack micro-probing when a lattice row
    /// lands dead on an exact portal boundary.
    seam_planes: Vec<PortalSeamPlane>,
}

struct Solver<'a> {
    scene: &'a CollisionScene,
    owner: Guid,
    prefix: u32,
    spacing: f32,
    clearance_radius: f32,
    max_drop_height: f32,
    allowed_cells: Option<HashSet<Guid>>,
    avoid_cells: HashSet<Guid>,
    /// Reanchored `(center, radius)` hazard circles (e.g. non-target portals) in `owner` space.
    avoid_zones: Vec<(Vector3, f32)>,
    doors: Vec<AnchoredDoorObstacle>,
    solid_obstacles: Vec<AnchoredObstacleVolume>,
    cell_meta: HashMap<Guid, Option<CellMeta<'a>>>,
    floor_cache: HashMap<(Guid, i32, i32), Vec<FloorNode>>,
    drop_edge_cache: HashMap<NodeKey, bool>,
}

impl<'a> Solver<'a> {
    fn new(scene: &'a CollisionScene, req: &'a IndoorPathRequest<'a>) -> Option<Self> {
        if !req.from.is_indoors()
            || !req.to.is_indoors()
            || !req.spacing.is_finite()
            || req.spacing <= 0.0
            || !req.clearance_radius.is_finite()
            || !req.max_drop_height.is_finite()
        {
            return None;
        }
        let owner = landblock_key(req.from.landblock_id);
        if landblock_key(req.to.landblock_id) != owner {
            return None;
        }
        let _asset = scene.landblock_asset(owner)?;
        let prefix = owner.0 & 0xffff_0000;
        let spacing = req.spacing.clamp(
            IndoorPathRequest::MIN_SPACING_M,
            IndoorPathRequest::MAX_SPACING_M,
        );
        let clearance_radius = req.clearance_radius.clamp(
            IndoorPathRequest::MIN_CLEARANCE_RADIUS_M,
            IndoorPathRequest::MAX_CLEARANCE_RADIUS_M,
        );
        let max_drop_height = req.max_drop_height.clamp(
            IndoorPathRequest::MIN_DROP_HEIGHT_M,
            IndoorPathRequest::MAX_DROP_HEIGHT_M,
        );
        let avoid_cells: HashSet<Guid> = req
            .avoid_cell_ids
            .iter()
            .copied()
            .filter(|&id| (id.0 & 0xffff_0000) == prefix && WorldPosition::is_indoor_cell_id(id))
            .collect();

        let avoid_zones: Vec<(Vector3, f32)> = req
            .avoid_positions
            .iter()
            .filter_map(|&(pos, radius)| {
                if !radius.is_finite()
                    || radius <= 0.0
                    || pos.landblock_id.is_null()
                    || landblock_key(pos.landblock_id) != owner
                {
                    return None;
                }
                let center = pos.coords;
                let dist_to_goal_xy =
                    (center.x - req.to.coords.x).hypot(center.y - req.to.coords.y);
                let dist_to_goal_z = (center.z - req.to.coords.z).abs();
                // Exempt hazards covering the intended target (e.g. target portal or its alcove).
                if dist_to_goal_xy <= radius + clearance_radius + 0.5 && dist_to_goal_z <= 2.5 {
                    return None;
                }
                Some((center, radius))
            })
            .collect();

        let doors = req
            .blocking_doors
            .iter()
            .filter_map(|door| AnchoredDoorObstacle::from_door(door, owner, true))
            .collect();

        let solid_obstacles = req
            .solid_obstacles
            .iter()
            .filter_map(|obs| AnchoredObstacleVolume::from_solid(obs, owner, true))
            .collect();

        let mut solver = Self {
            scene,
            owner,
            prefix,
            spacing,
            clearance_radius,
            max_drop_height,
            allowed_cells: None,
            avoid_cells,
            avoid_zones,
            doors,
            solid_obstacles,
            cell_meta: HashMap::new(),
            floor_cache: HashMap::new(),
            drop_edge_cache: HashMap::new(),
        };

        if let Some(corridor) = req.corridor_cell_ids {
            let mut expanded: HashSet<Guid> = HashSet::with_capacity(corridor.len() * 3);
            let mut seeds: Vec<Guid> = Vec::with_capacity(corridor.len() + 2);
            seeds.push(req.from.landblock_id);
            seeds.push(req.to.landblock_id);
            for &cell in corridor {
                if (cell.0 & 0xffff_0000) == prefix && WorldPosition::is_indoor_cell_id(cell) {
                    seeds.push(cell);
                }
            }
            for cell in seeds {
                expanded.insert(cell);
                let neighbors = solver.portal_neighbors(cell);
                for n in neighbors {
                    expanded.insert(n);
                }
            }
            solver.allowed_cells = Some(expanded);
        }

        Some(solver)
    }

    fn cell_allowed(&self, cell_id: Guid) -> bool {
        if (cell_id.0 & 0xffff_0000) != self.prefix || !WorldPosition::is_indoor_cell_id(cell_id) {
            return false;
        }
        if self.avoid_cells.contains(&cell_id) {
            return false;
        }
        self.allowed_cells
            .as_ref()
            .is_none_or(|allowed| allowed.contains(&cell_id))
    }

    fn cell_meta(&mut self, cell_id: Guid) -> Option<&CellMeta<'a>> {
        if !self.cell_meta.contains_key(&cell_id) {
            let meta = self.build_cell_meta(cell_id);
            self.cell_meta.insert(cell_id, meta);
        }
        self.cell_meta.get(&cell_id).and_then(Option::as_ref)
    }

    fn build_cell_meta(&self, cell_id: Guid) -> Option<CellMeta<'a>> {
        if (cell_id.0 & 0xffff_0000) != self.prefix || !WorldPosition::is_indoor_cell_id(cell_id) {
            return None;
        }
        let asset = self.scene.landblock_asset(self.owner)?;
        let volume = asset
            .static_geometry
            .cell_volume((cell_id.0 & 0xffff) as u16)?;

        let mut min_b = Vector3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
        let mut max_b = Vector3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
        let mut expand = |p: Vector3| {
            min_b.x = min_b.x.min(p.x);
            min_b.y = min_b.y.min(p.y);
            min_b.z = min_b.z.min(p.z);
            max_b.x = max_b.x.max(p.x);
            max_b.y = max_b.y.max(p.y);
            max_b.z = max_b.z.max(p.z);
        };
        if let Some(refs) = self.scene.static_index.interior_colliders.get(&cell_id) {
            for &reference in refs {
                if let Some(collider) = self.scene.landblocks.get(&reference.owner).and_then(|lb| {
                    lb.asset
                        .static_geometry
                        .colliders
                        .get(reference.collider_index)
                }) {
                    expand(anchor_to_landblock(
                        collider.bounds.minimum(),
                        reference.owner,
                        self.owner,
                    ));
                    expand(anchor_to_landblock(
                        collider.bounds.maximum(),
                        reference.owner,
                        self.owner,
                    ));
                }
            }
        }
        let mut portal_neighbors = Vec::new();
        let mut below_portal_neighbors = Vec::new();
        let mut above_portal_neighbors = Vec::new();
        let mut seam_planes = Vec::new();
        for portal in &volume.portals {
            let mut p_min_x = f32::INFINITY;
            let mut p_min_y = f32::INFINITY;
            let mut p_max_x = f32::NEG_INFINITY;
            let mut p_max_y = f32::NEG_INFINITY;
            let mut sum_x = 0.0_f32;
            let mut sum_y = 0.0_f32;
            for &v in &portal.aperture_vertices {
                let w = volume.placement.origin + volume.placement.orientation.rotate_vector(v);
                expand(w);
                p_min_x = p_min_x.min(w.x);
                p_min_y = p_min_y.min(w.y);
                p_max_x = p_max_x.max(w.x);
                p_max_y = p_max_y.max(w.y);
                sum_x += w.x;
                sum_y += w.y;
            }
            if let CellCollisionPortalTarget::EnvCell(selector) = portal.target {
                let neighbor = Guid(self.prefix | u32::from(selector));
                if !portal_neighbors.contains(&neighbor) {
                    portal_neighbors.push(neighbor);
                }
                let dir = portal_target_direction(volume, portal);
                if dir.z < -1e-3 && !below_portal_neighbors.contains(&neighbor) {
                    below_portal_neighbors.push(neighbor);
                } else if dir.z > 1e-3 && !above_portal_neighbors.contains(&neighbor) {
                    above_portal_neighbors.push(neighbor);
                }
                let xy_len = dir.x.hypot(dir.y);
                if xy_len > 0.1 && !portal.aperture_vertices.is_empty() {
                    let count = portal.aperture_vertices.len() as f32;
                    seam_planes.push(PortalSeamPlane {
                        inward_xy: (-dir.x / xy_len, -dir.y / xy_len),
                        point_xy: (sum_x / count, sum_y / count),
                        min_xy: (
                            p_min_x - PORTAL_SEAM_PROXIMITY_M,
                            p_min_y - PORTAL_SEAM_PROXIMITY_M,
                        ),
                        max_xy: (
                            p_max_x + PORTAL_SEAM_PROXIMITY_M,
                            p_max_y + PORTAL_SEAM_PROXIMITY_M,
                        ),
                    });
                }
            }
        }
        expand(volume.placement.origin);
        if !min_b.x.is_finite() || !max_b.x.is_finite() {
            return None;
        }
        Some(CellMeta {
            volume,
            min_b,
            max_b,
            portal_neighbors,
            below_portal_neighbors,
            above_portal_neighbors,
            seam_planes,
        })
    }

    fn portal_neighbors(&mut self, cell_id: Guid) -> Vec<Guid> {
        self.cell_meta(cell_id)
            .map(|m| m.portal_neighbors.clone())
            .unwrap_or_default()
    }

    fn cell_aabb_overlaps_xy(&mut self, cell_id: Guid, x: f32, y: f32, pad: f32) -> bool {
        self.cell_meta(cell_id).is_some_and(|m| {
            x >= m.min_b.x - pad
                && x <= m.max_b.x + pad
                && y >= m.min_b.y - pad
                && y <= m.max_b.y + pad
        })
    }

    /// Computes a slope- and curb-aware waist sphere lift above grounded feet so the horizontal
    /// clearance sphere clears both the walkable ramp underneath and any adjacent walkable step
    /// riser up to `RETAIL_GROUNDED_STEP_UP_M`, while still catching walls and waist-high
    /// balustrades (`> 0.50m`).
    fn waist_lift(&self, normal_z: f32) -> f32 {
        let clamped_nz = normal_z.clamp(RETAIL_WALKABLE_NORMAL_Z, 1.0);
        let ramp_clearance = self.clearance_radius / clamped_nz + 0.18;
        let curb_clearance = self.clearance_radius + RETAIL_GROUNDED_STEP_UP_M + 0.02;
        ramp_clearance.max(curb_clearance).min(1.10)
    }

    /// Peels walkable floor layers inside `cell_id` at `(gx, gy)`, caching the result lazily.
    fn sample_cell_column(&mut self, cell_id: Guid, gx: i32, gy: i32) -> &[FloorNode] {
        let col_key = (cell_id, gx, gy);
        if !self.floor_cache.contains_key(&col_key) {
            let x = (gx as f32) * self.spacing;
            let y = (gy as f32) * self.spacing;
            let nodes = self.sample_cell_point(cell_id, gx, gy, x, y);
            self.floor_cache.insert(col_key, nodes);
        }
        self.floor_cache
            .get(&col_key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn sample_cell_point(
        &mut self,
        cell_id: Guid,
        gx: i32,
        gy: i32,
        x: f32,
        y: f32,
    ) -> Vec<FloorNode> {
        let out = self.sample_cell_floors_at(cell_id, gx, gy, x, y);
        if !out.is_empty() {
            return out;
        }
        // When a lattice line lands dead on a rotated EnvCell portal plane (e.g. `y = -15.0` at
        // `spacing = 0.75`), 32-bit float cell rotations can leave a ~50-micron crack between the
        // two cell shells that a zero-width downward ray slips through. Retry 2cm strictly inward
        // along any portal plane within `PORTAL_SEAM_PROXIMITY_M` of `(x, y)`.
        let seam_probes: Vec<(f32, f32)> = {
            let Some(meta) = self.cell_meta(cell_id) else {
                return Vec::new();
            };
            meta.seam_planes
                .iter()
                .filter_map(|seam| {
                    if x < seam.min_xy.0
                        || x > seam.max_xy.0
                        || y < seam.min_xy.1
                        || y > seam.max_xy.1
                    {
                        return None;
                    }
                    let signed_inward = (x - seam.point_xy.0) * seam.inward_xy.0
                        + (y - seam.point_xy.1) * seam.inward_xy.1;
                    if signed_inward.abs() > PORTAL_SEAM_PROXIMITY_M {
                        return None;
                    }
                    let shift = (PORTAL_SEAM_MICRO_PROBE_OFFSET_M - signed_inward).max(0.0);
                    (shift > 1e-4)
                        .then_some((x + seam.inward_xy.0 * shift, y + seam.inward_xy.1 * shift))
                })
                .collect()
        };
        for (px, py) in seam_probes {
            let recovered = self.sample_cell_floors_at(cell_id, gx, gy, px, py);
            if !recovered.is_empty() {
                return recovered;
            }
        }
        Vec::new()
    }

    fn sample_cell_floors_at(
        &mut self,
        cell_id: Guid,
        gx: i32,
        gy: i32,
        x: f32,
        y: f32,
    ) -> Vec<FloorNode> {
        let (volume, min_b, max_b, ray_cells) = {
            let Some(meta) = self.cell_meta(cell_id) else {
                return Vec::new();
            };
            let mut ray_cells = Vec::with_capacity(1 + meta.below_portal_neighbors.len());
            ray_cells.push(cell_id);
            ray_cells.extend_from_slice(&meta.below_portal_neighbors);
            (meta.volume, meta.min_b, meta.max_b, ray_cells)
        };
        if x < min_b.x - 0.25 || x > max_b.x + 0.25 || y < min_b.y - 0.25 || y > max_b.y + 0.25 {
            return Vec::new();
        }

        let min_z = min_b.z - 0.5;
        let mut cur_z = max_b.z + 0.5;
        let placement = SpatialMembership {
            committed_cell: Some(cell_id),
            reaches_outdoors: false,
            reached_env_cells: ray_cells,
        };
        let chest_radius = self.clearance_radius.min(0.35);
        let soft_radius = (self.clearance_radius + SOFT_WALL_CLEARANCE_EXTRA_M)
            .min(MAX_SOFT_WALL_CLEARANCE_RADIUS_M);
        let mut out = Vec::new();

        for _ in 0..MAX_FLOOR_LAYERS_PER_CELL {
            let max_dist = cur_z - min_z;
            if max_dist <= 0.1 {
                break;
            }
            let req = StaticSurfaceRayRequest {
                anchor: self.owner,
                start: Vector3::new(x, y, cur_z),
                direction: Vector3::new(0.0, 0.0, -1.0),
                maximum_distance: max_dist,
                previous_cell: Some(cell_id),
                filter: PhysicalCollisionFilter::ALL,
            };
            let Some(hit) = self.scene.cast_static_ray_in_domain(
                req,
                &placement,
                PortalTraversalPolicy::Physical,
            ) else {
                break;
            };
            let hit_z = cur_z - hit.distance;
            cur_z = hit_z - STANDING_HEADROOM_M;
            if hit.normal.z < RETAIL_WALKABLE_NORMAL_Z {
                continue;
            }
            let foot_point = Vector3::new(x, y, hit_z + FOOT_PROBE_LIFT_M);
            if !volume_reaches(volume, foot_point, 0.0) {
                continue;
            }
            let waist_lift = self.waist_lift(hit.normal.z);
            let waist_point = Vector3::new(x, y, hit_z + waist_lift);
            let chest_point = Vector3::new(x, y, hit_z + CHEST_CLEARANCE_LIFT_M);
            let head_point = Vector3::new(x, y, hit_z + STANDING_HEADROOM_M);
            // Multi-story staircases (e.g. T-staircases) and thin rooftop stairwell hatches cross
            // horizontal ceiling/outdoor portals so the runner's feet stay in the lower cell while
            // waist, chest, or head enter an upper indoor cell or open outdoor sky.
            let Some(waist_membership) = self.scene.resolve_indoor_body_probe_membership(
                self.owner,
                cell_id,
                foot_point,
                waist_point,
            ) else {
                continue;
            };
            let Some(chest_membership) = self.scene.resolve_indoor_body_probe_membership(
                self.owner,
                cell_id,
                foot_point,
                chest_point,
            ) else {
                continue;
            };
            if self
                .scene
                .resolve_indoor_body_probe_membership(self.owner, cell_id, foot_point, head_point)
                .is_none()
            {
                continue;
            }
            let node_base = Vector3::new(x, y, hit_z);
            let clear = !self.point_hits_solid_obstacle(node_base, self.clearance_radius)
                && !self.scene.has_static_collider_contact(
                    self.owner,
                    &waist_membership,
                    waist_point,
                    self.clearance_radius,
                )
                && !self.scene.has_static_collider_contact(
                    self.owner,
                    &chest_membership,
                    chest_point,
                    chest_radius,
                );
            if !clear {
                continue;
            }
            let near_wall = (soft_radius > chest_radius
                && self.scene.has_static_collider_contact(
                    self.owner,
                    &chest_membership,
                    chest_point,
                    soft_radius,
                ))
                || self.point_hits_solid_obstacle(node_base, soft_radius);
            let layer = out.len() as u8;
            out.push(FloorNode {
                key: NodeKey {
                    cell_id,
                    gx,
                    gy,
                    layer,
                },
                x,
                y,
                z: hit_z,
                normal_z: hit.normal.z,
                near_wall,
            });
        }
        out
    }

    fn quantize(&self, v: f32) -> i32 {
        (v / self.spacing).round() as i32
    }

    /// Snaps an indoor world position to the nearest cleared walkable grid node inside its cell
    /// (or immediate portal neighbors if standing right on a doorway seam).
    fn snap_endpoint(&mut self, pos: WorldPosition) -> Option<FloorNode> {
        let base_gx = self.quantize(pos.coords.x);
        let base_gy = self.quantize(pos.coords.y);
        let mut candidate_cells = vec![pos.landblock_id];
        for n in self.portal_neighbors(pos.landblock_id) {
            if !candidate_cells.contains(&n) {
                candidate_cells.push(n);
            }
        }

        let mut best_clear: Option<(f32, FloorNode)> = None;
        let mut best_fallback: Option<(f32, FloorNode)> = None;
        for ring in 0..=2_i32 {
            for (dx, dy) in chebyshev_ring(ring) {
                let gx = base_gx + dx;
                let gy = base_gy + dy;
                for &cell_id in &candidate_cells {
                    if !self.cell_allowed(cell_id) {
                        continue;
                    }
                    let nodes = self.sample_cell_column(cell_id, gx, gy).to_vec();
                    for node in nodes {
                        let dz = (node.z - pos.coords.z).abs();
                        if dz > 2.2 {
                            continue;
                        }
                        let dxy = (node.x - pos.coords.x).hypot(node.y - pos.coords.y);
                        let cell_bias = if cell_id == pos.landblock_id {
                            0.0
                        } else {
                            0.15
                        };
                        let score = dxy + dz * 1.5 + cell_bias;
                        let target_slot = if self
                            .blocking_door_on_segment(pos.coords, node.pos())
                            .is_none()
                            && !self.solid_obstacle_blocks_segment(pos.coords, node.pos())
                            && !self.segment_enters_avoid_zone(pos.coords, node.pos())
                        {
                            &mut best_clear
                        } else {
                            &mut best_fallback
                        };
                        if target_slot.is_none_or(|(best_score, _)| score < best_score) {
                            *target_slot = Some((score, node));
                        }
                    }
                }
            }
            if best_clear.is_some() {
                break;
            }
        }
        best_clear.or(best_fallback).map(|(_, node)| node)
    }

    /// Collects candidate destination cells reachable from `from_cell` across a single grid step:
    /// `from_cell` itself, its 1-hop portal neighbors, and any 2-hop neighbor whose intermediate
    /// cell is a thin doorway vestibule overlapping the step midpoint.
    fn transition_candidate_cells(
        &mut self,
        from_cell: Guid,
        from_xy: (f32, f32),
        to_xy: (f32, f32),
        reverse: bool,
    ) -> Vec<Guid> {
        let pad = self.spacing * 0.75;
        let mid_x = 0.5 * (from_xy.0 + to_xy.0);
        let mid_y = 0.5 * (from_xy.1 + to_xy.1);
        let mut cells = Vec::with_capacity(6);
        if self.cell_allowed(from_cell)
            && self.cell_aabb_overlaps_xy(from_cell, to_xy.0, to_xy.1, 0.3)
        {
            cells.push(from_cell);
        }
        let first_hop = self.portal_neighbors(from_cell);
        for &n1 in &first_hop {
            if !self.cell_allowed(n1) {
                continue;
            }
            if self.cell_aabb_overlaps_xy(n1, to_xy.0, to_xy.1, 0.3) && !cells.contains(&n1) {
                cells.push(n1);
            }
            // If `n1` overlaps the step midpoint (e.g. a 0.4m doorway vestibule narrower than
            // `spacing`), also allow landing directly in `n1`'s far neighbor.
            if self.cell_aabb_overlaps_xy(n1, mid_x, mid_y, pad) {
                let second_hop = self.portal_neighbors(n1);
                for n2 in second_hop {
                    if n2 != from_cell
                        && self.cell_allowed(n2)
                        && self.cell_aabb_overlaps_xy(n2, to_xy.0, to_xy.1, 0.3)
                        && !cells.contains(&n2)
                    {
                        cells.push(n2);
                    }
                }
            }
            // Forward drop-shaft walk: when drops > 1.5m are permitted and `n1` sits over a
            // stacked vertical drop shaft, follow downward `below_portal_neighbors` chains so a
            // horizontal doorway step into the shaft can land on the floor cell below.
            if !reverse
                && self.max_drop_height > RETAIL_GROUNDED_STEP_DOWN_M
                && self.cell_aabb_overlaps_xy(n1, to_xy.0, to_xy.1, 0.3)
            {
                let mut stack = vec![(n1, 0u8)];
                while let Some((cur_shaft, depth)) = stack.pop() {
                    if depth >= MAX_DROP_SHAFT_CELL_HOPS {
                        continue;
                    }
                    let below = self
                        .cell_meta(cur_shaft)
                        .map(|m| m.below_portal_neighbors.clone())
                        .unwrap_or_default();
                    for lower in below {
                        if lower == from_cell || !self.cell_allowed(lower) {
                            continue;
                        }
                        if self.cell_aabb_overlaps_xy(lower, to_xy.0, to_xy.1, 0.3)
                            && !cells.contains(&lower)
                        {
                            cells.push(lower);
                            stack.push((lower, depth + 1));
                        }
                    }
                }
            }
        }
        // Reverse drop-shaft walk (exact inverse for backward bidirectional A*): rise up stacked
        // `above_portal_neighbors` from `from_cell`, then include any horizontal doorway neighbor
        // overlapping `to_xy`.
        if reverse && self.max_drop_height > RETAIL_GROUNDED_STEP_DOWN_M {
            let mut visited_shaft = vec![from_cell];
            let mut stack = vec![(from_cell, 0u8)];
            while let Some((cur_shaft, depth)) = stack.pop() {
                if depth >= MAX_DROP_SHAFT_CELL_HOPS {
                    continue;
                }
                let above = self
                    .cell_meta(cur_shaft)
                    .map(|m| m.above_portal_neighbors.clone())
                    .unwrap_or_default();
                for upper in above {
                    if !self.cell_allowed(upper) || visited_shaft.contains(&upper) {
                        continue;
                    }
                    visited_shaft.push(upper);
                    if self.cell_aabb_overlaps_xy(upper, to_xy.0, to_xy.1, 0.3)
                        && !cells.contains(&upper)
                    {
                        cells.push(upper);
                    }
                    let upper_neighbors = self.portal_neighbors(upper);
                    for doorway in upper_neighbors {
                        if doorway != from_cell
                            && self.cell_allowed(doorway)
                            && self.cell_aabb_overlaps_xy(doorway, to_xy.0, to_xy.1, 0.3)
                            && !cells.contains(&doorway)
                        {
                            cells.push(doorway);
                        }
                    }
                    stack.push((upper, depth + 1));
                }
            }
        }
        cells
    }

    /// Checks whether moving from `a` to `b` satisfies step-up/step-down limits and clears static
    /// collision geometry at waist and chest height. Returns `Some(is_drop)` if traversable.
    ///
    /// Same-cell non-drop steps use fast midpoint static contact checks (~10x faster than full
    /// portal-traversing swept spheres while still guaranteeing continuous clearance across
    /// `<= 0.75m` steps); cross-cell portal steps and drops run full swept sphere checks.
    fn check_step_traversable(&mut self, a: FloorNode, b: FloorNode) -> Option<bool> {
        let horiz = (b.x - a.x).hypot(b.y - a.y);
        let dz = b.z - a.z;
        let is_drop = if dz > 0.0 {
            if dz > max_indoor_step_up(a.normal_z, b.normal_z, horiz) {
                return None;
            }
            if dz > RETAIL_GROUNDED_STEP_UP_M
                && horiz > 0.30
                && !self.uphill_ramp_is_continuous(a, b)
            {
                return None;
            }
            false
        } else {
            let drop = -dz;
            if drop > self.max_drop_height {
                return None;
            }
            drop > RETAIL_GROUNDED_STEP_DOWN_M
        };

        let sweep_radius = self.clearance_radius.min(0.60);
        let chest_radius = self.clearance_radius.min(0.32);
        let lift_a = self.waist_lift(a.normal_z);
        let lift_b = self.waist_lift(b.normal_z);

        if is_drop {
            return self.drop_chute_clear(a, b, false).then_some(true);
        }

        if a.key.cell_id == b.key.cell_id && horiz <= 2.0 * chest_radius.min(self.clearance_radius)
        {
            let mid_x = 0.5 * (a.x + b.x);
            let mid_y = 0.5 * (a.y + b.y);
            let mid_z = 0.5 * (a.z + b.z);
            let mid_lift = 0.5 * (lift_a + lift_b);
            let mid_foot = Vector3::new(mid_x, mid_y, mid_z + FOOT_PROBE_LIFT_M);
            let waist_mid = Vector3::new(mid_x, mid_y, mid_z + mid_lift);
            let chest_mid = Vector3::new(mid_x, mid_y, mid_z + CHEST_CLEARANCE_LIFT_M);
            let waist_membership = self.scene.resolve_indoor_body_probe_membership(
                self.owner,
                a.key.cell_id,
                mid_foot,
                waist_mid,
            )?;
            let chest_membership = self.scene.resolve_indoor_body_probe_membership(
                self.owner,
                a.key.cell_id,
                mid_foot,
                chest_mid,
            )?;
            let clear = !self.scene.has_static_collider_contact(
                self.owner,
                &waist_membership,
                waist_mid,
                self.clearance_radius,
            ) && !self.scene.has_static_collider_contact(
                self.owner,
                &chest_membership,
                chest_mid,
                chest_radius,
            );
            return clear.then_some(false);
        }

        let waist_start = Vector3::new(a.x, a.y, a.z + lift_a);
        let waist_end = Vector3::new(b.x, b.y, b.z + lift_b);
        let waist_cell = self.sweep_start_cell(a.key.cell_id, a.z, waist_start);
        if !self.sweep_clear(waist_cell, waist_start, waist_end, sweep_radius) {
            return None;
        }
        let chest_start = Vector3::new(a.x, a.y, a.z + CHEST_CLEARANCE_LIFT_M);
        let chest_end = Vector3::new(b.x, b.y, b.z + CHEST_CLEARANCE_LIFT_M);
        let chest_cell = self.sweep_start_cell(a.key.cell_id, a.z, chest_start);
        if !self.sweep_clear(chest_cell, chest_start, chest_end, chest_radius) {
            return None;
        }
        Some(false)
    }

    /// Verifies that an uphill step exceeding `RETAIL_GROUNDED_STEP_UP_M` climbs a genuinely
    /// continuous ramp or staircase rather than stepping over a sheer vertical ledge (such as a
    /// decorative bench or pedestal with a beveled top edge).
    fn uphill_ramp_is_continuous(&mut self, a: FloorNode, b: FloorNode) -> bool {
        let mut prev_cell = a.key.cell_id;
        let mut prev_x = a.x;
        let mut prev_y = a.y;
        let mut prev_z = a.z;
        for step in 1..UPHILL_CONTINUITY_SUBSTEPS {
            let t = (step as f32) / (UPHILL_CONTINUITY_SUBSTEPS as f32);
            let sx = a.x + (b.x - a.x) * t;
            let sy = a.y + (b.y - a.y) * t;
            let expected_z = a.z + (b.z - a.z) * t;
            let cand_cells =
                self.transition_candidate_cells(prev_cell, (prev_x, prev_y), (sx, sy), false);
            let mut best: Option<(f32, FloorNode)> = None;
            for cell_id in cand_cells {
                let samples = self.sample_cell_point(cell_id, 0, 0, sx, sy);
                for s in samples {
                    let sub_dz = s.z - prev_z;
                    if sub_dz > RETAIL_GROUNDED_STEP_UP_M || -sub_dz > RETAIL_GROUNDED_STEP_DOWN_M {
                        continue;
                    }
                    let score =
                        (s.z - expected_z).abs() + if cell_id == prev_cell { 0.0 } else { 0.05 };
                    if best.is_none_or(|(best_score, _)| score < best_score) {
                        best = Some((score, s));
                    }
                }
            }
            let Some((_, next)) = best else {
                return false;
            };
            prev_cell = next.key.cell_id;
            prev_x = sx;
            prev_y = sy;
            prev_z = next.z;
        }
        (b.z - prev_z) <= RETAIL_GROUNDED_STEP_UP_M
    }

    fn sweep_start_cell(&self, base_cell: Guid, floor_z: f32, probe: Vector3) -> Option<Guid> {
        let foot = Vector3::new(probe.x, probe.y, floor_z + FOOT_PROBE_LIFT_M);
        self.scene
            .resolve_indoor_body_probe_membership(self.owner, base_cell, foot, probe)
            .map_or(Some(base_cell), |m| m.committed_cell())
    }

    fn sweep_clear(
        &self,
        start_cell: Option<Guid>,
        start: Vector3,
        end: Vector3,
        radius: f32,
    ) -> bool {
        self.scene
            .is_static_sphere_sweep_clear(self.owner, start_cell, start, end, radius)
    }

    /// Returns `true` when any unguarded cardinal direction (`DROP_EDGE_PROBE_OFFSET_M`) from
    /// `node` drops off by `>= DROP_EDGE_THRESHOLD_M` (or into void / steep drop slope) without a
    /// solid wall or balustrade guarding that edge. Cached per lattice `NodeKey`.
    fn is_near_drop_edge(&mut self, node: FloorNode) -> bool {
        if let Some(&cached) = self.drop_edge_cache.get(&node.key) {
            return cached;
        }
        let near =
            self.point_near_drop_edge(node, Some((node.key.cell_id, node.key.gx, node.key.gy)));
        self.drop_edge_cache.insert(node.key, near);
        near
    }

    fn point_near_drop_edge(&self, node: FloorNode, grid_key: Option<(Guid, i32, i32)>) -> bool {
        const CARDINALS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        let waist_z = node.z + self.waist_lift(node.normal_z);
        let waist_start = Vector3::new(node.x, node.y, waist_z);
        let waist_cell = self.sweep_start_cell(node.key.cell_id, node.z, waist_start);
        let cache_origin = grid_key.filter(|_| self.spacing <= DROP_EDGE_PROBE_OFFSET_M + 0.1);

        for (dx, dy) in CARDINALS {
            if let Some((cell_id, gx, gy)) = cache_origin
                && let Some(cached) = self.floor_cache.get(&(cell_id, gx + dx, gy + dy))
                && cached.iter().any(|s| {
                    node.z - s.z < DROP_EDGE_THRESHOLD_M
                        && s.z - node.z
                            <= max_indoor_step_up(node.normal_z, s.normal_z, self.spacing)
                })
            {
                continue;
            }
            let px = node.x + (dx as f32) * DROP_EDGE_PROBE_OFFSET_M;
            let py = node.y + (dy as f32) * DROP_EDGE_PROBE_OFFSET_M;
            let waist_end = Vector3::new(px, py, waist_z);
            // A solid wall, railing, or balustrade along this direction guards the edge.
            if !self.sweep_clear(
                waist_cell,
                waist_start,
                waist_end,
                DROP_EDGE_GUARD_SWEEP_RADIUS_M,
            ) {
                continue;
            }
            let ray = StaticSurfaceRayRequest {
                anchor: self.owner,
                start: Vector3::new(px, py, node.z + 1.0),
                direction: Vector3::new(0.0, 0.0, -1.0),
                maximum_distance: 1.0 + DROP_EDGE_THRESHOLD_M + 0.25,
                previous_cell: Some(node.key.cell_id),
                filter: PhysicalCollisionFilter::ALL,
            };
            let Ok(query) = self.scene.cast_static_surface_ray_with_policy(
                ray,
                CollisionQueryPolicy::AllowUncoveredQuery,
            ) else {
                continue;
            };
            match query.value {
                None if query.unavailable_owner.is_none() => return true,
                Some(hit) => {
                    let drop = node.z - hit.point.z;
                    if drop >= DROP_EDGE_THRESHOLD_M
                        || (hit.normal.z < RETAIL_WALKABLE_NORMAL_Z && drop > 0.25)
                    {
                        return true;
                    }
                }
                None => {}
            }
        }
        false
    }

    fn blocking_door_on_segment(&self, a: Vector3, b: Vector3) -> Option<Guid> {
        blocking_door_on_segment(
            &self.doors,
            a,
            b,
            self.clearance_radius,
            STANDING_HEADROOM_M,
        )
    }

    fn blocking_door_on_segment_ignoring_point_doors(
        &self,
        a: Vector3,
        b: Vector3,
        ignored_point: Option<Vector3>,
    ) -> Option<Guid> {
        blocking_door_on_segment_ignoring_point_doors(
            &self.doors,
            a,
            b,
            self.clearance_radius,
            STANDING_HEADROOM_M,
            ignored_point,
        )
    }

    fn point_hits_door(&self, p: Vector3) -> bool {
        point_hits_door(&self.doors, p, self.clearance_radius, STANDING_HEADROOM_M)
    }

    fn point_hits_solid_obstacle(&self, p: Vector3, radius: f32) -> bool {
        point_hits_solid_obstacle(&self.solid_obstacles, p, radius, STANDING_HEADROOM_M)
    }

    fn solid_obstacle_blocks_segment(&self, a: Vector3, b: Vector3) -> bool {
        solid_obstacle_blocks_segment(
            &self.solid_obstacles,
            a,
            b,
            self.clearance_radius,
            STANDING_HEADROOM_M,
        )
    }

    fn effective_avoid_radius(&self, radius: f32) -> f32 {
        radius + self.clearance_radius
    }

    fn soft_avoid_radius(&self, radius: f32) -> f32 {
        radius + self.clearance_radius + SOFT_AVOID_CLEARANCE_EXTRA_M
    }

    fn avoid_zone_z_overlaps(center_z: f32, z_lo: f32, z_hi: f32) -> bool {
        center_z >= z_lo - 2.0 && center_z <= z_hi + STANDING_HEADROOM_M + 1.0
    }

    fn point_inside_avoid_zone(&self, p: Vector3) -> bool {
        self.avoid_zones.iter().any(|&(center, radius)| {
            let r = self.effective_avoid_radius(radius);
            Self::avoid_zone_z_overlaps(center.z, p.z, p.z)
                && (p.x - center.x).powi(2) + (p.y - center.y).powi(2) <= r * r
        })
    }

    fn is_valid_arrival_node(
        &self,
        node: FloorNode,
        to: WorldPosition,
        arrival_radius: f32,
    ) -> bool {
        if (node.x - to.coords.x).hypot(node.y - to.coords.y) > arrival_radius
            || (node.z - to.coords.z).abs() > 2.2
            || self.point_inside_avoid_zone(node.pos())
        {
            return false;
        }
        // When `to` sits inside a closed door's footprint (e.g. targeting a locked door entity to
        // walk up and unlock it), ignore that door on the final sightline while still requiring
        // `node` itself to stand clear of all closed doors and any other intervening doors.
        if self.point_hits_door(to.coords) {
            !self.point_hits_door(node.pos())
                && self
                    .blocking_door_on_segment_ignoring_point_doors(
                        node.pos(),
                        to.coords,
                        Some(to.coords),
                    )
                    .is_none()
        } else {
            self.blocking_door_on_segment(node.pos(), to.coords)
                .is_none()
        }
    }

    /// Collects all walkable, non-avoid, door-clear floor nodes within `arrival_radius` of `to`
    /// on the same level (`|z - to.z| <= 2.2m`) across `to`'s cell and open-portal-connected
    /// neighbor cells overlapping the arrival disk.
    fn collect_arrival_ring_goals(
        &mut self,
        to: WorldPosition,
        arrival_radius: f32,
    ) -> (Vec<FloorNode>, HashSet<Guid>) {
        let mut ring_cells = HashSet::new();
        if !self.cell_allowed(to.landblock_id) {
            return (Vec::new(), ring_cells);
        }
        let goal_in_door = self.point_hits_door(to.coords);
        let mut queue = std::collections::VecDeque::new();
        ring_cells.insert(to.landblock_id);
        queue.push_back(to.landblock_id);
        let aabb_pad = arrival_radius + self.spacing;
        let max_portal_dist = arrival_radius + 2.0;
        while let Some(cell_id) = queue.pop_front() {
            let ignored_door_point =
                (goal_in_door && cell_id == to.landblock_id).then_some(to.coords);
            let neighbors: Vec<Guid> = {
                let Some(asset) = self.scene.landblock_asset(self.owner) else {
                    break;
                };
                let Some(volume) = asset
                    .static_geometry
                    .cell_volume((cell_id.0 & 0xffff) as u16)
                else {
                    continue;
                };
                volume
                    .portals
                    .iter()
                    .filter_map(|portal| {
                        let CellCollisionPortalTarget::EnvCell(selector) = portal.target else {
                            return None;
                        };
                        let neighbor = Guid(self.prefix | u32::from(selector));
                        if !self.cell_allowed(neighbor)
                            || ring_cells.contains(&neighbor)
                            || self.portal_is_sealed_by_closed_door_ignoring(
                                volume,
                                portal,
                                ignored_door_point,
                            )
                            || portal_centroid(volume, portal).distance(&to.coords)
                                > max_portal_dist
                        {
                            return None;
                        }
                        Some(neighbor)
                    })
                    .collect()
            };
            for neighbor in neighbors {
                if self.cell_aabb_overlaps_xy(neighbor, to.coords.x, to.coords.y, aabb_pad)
                    && ring_cells.insert(neighbor)
                {
                    queue.push_back(neighbor);
                }
            }
        }

        let min_gx = ((to.coords.x - arrival_radius) / self.spacing).floor() as i32;
        let max_gx = ((to.coords.x + arrival_radius) / self.spacing).ceil() as i32;
        let min_gy = ((to.coords.y - arrival_radius) / self.spacing).floor() as i32;
        let max_gy = ((to.coords.y + arrival_radius) / self.spacing).ceil() as i32;
        let r_sq = arrival_radius * arrival_radius;
        let mut candidate_cells: Vec<Guid> = ring_cells.iter().copied().collect();
        candidate_cells.sort_unstable();

        let mut goals = Vec::new();
        for &cell_id in &candidate_cells {
            for gx in min_gx..=max_gx {
                let x = (gx as f32) * self.spacing;
                let dx = x - to.coords.x;
                if dx * dx > r_sq {
                    continue;
                }
                for gy in min_gy..=max_gy {
                    let y = (gy as f32) * self.spacing;
                    let dy = y - to.coords.y;
                    if dx * dx + dy * dy > r_sq {
                        continue;
                    }
                    let nodes = self.sample_cell_column(cell_id, gx, gy).to_vec();
                    for node in nodes {
                        if self.is_valid_arrival_node(node, to, arrival_radius) {
                            goals.push(node);
                        }
                    }
                }
            }
        }

        // If `arrival_radius` is smaller than grid spacing so no lattice vertex landed inside the
        // disk, fall back to a snapped goal node when it sits within `arrival_radius`.
        if goals.is_empty()
            && let Some(snapped) = self.snap_endpoint(to)
            && self.is_valid_arrival_node(snapped, to, arrival_radius)
        {
            goals.push(snapped);
        }

        (goals, ring_cells)
    }

    fn segment_enters_avoid_zone(&self, a: Vector3, b: Vector3) -> bool {
        let (z_lo, z_hi) = (a.z.min(b.z), a.z.max(b.z));
        self.avoid_zones.iter().any(|&(center, radius)| {
            Self::avoid_zone_z_overlaps(center.z, z_lo, z_hi)
                && segment_enters_circle_2d(
                    a.x,
                    a.y,
                    b.x,
                    b.y,
                    center.x,
                    center.y,
                    self.effective_avoid_radius(radius),
                )
        })
    }

    fn segment_touches_soft_avoid_zone(&self, a: Vector3, b: Vector3) -> bool {
        let (z_lo, z_hi) = (a.z.min(b.z), a.z.max(b.z));
        self.avoid_zones.iter().any(|&(center, radius)| {
            let r = self.soft_avoid_radius(radius);
            Self::avoid_zone_z_overlaps(center.z, z_lo, z_hi)
                && segment_point_distance_2d_sq(a.x, a.y, b.x, b.y, center.x, center.y) <= r * r
        })
    }

    /// Returns `true` when sub-segment `seg_a -> seg_b` enters the soft proximity halo of an avoid
    /// zone from outside, or bows closer to the hazard than the nearer of `chord_a` and `chord_b`
    /// already sits.
    fn chord_step_violates_soft_avoid(
        &self,
        chord_a: Vector3,
        chord_b: Vector3,
        seg_a: Vector3,
        seg_b: Vector3,
    ) -> bool {
        let (z_lo, z_hi) = (seg_a.z.min(seg_b.z), seg_a.z.max(seg_b.z));
        self.avoid_zones.iter().any(|&(center, radius)| {
            if !Self::avoid_zone_z_overlaps(center.z, z_lo, z_hi) {
                return false;
            }
            let r = self.soft_avoid_radius(radius);
            let dist_a = (chord_a.x - center.x).hypot(chord_a.y - center.y);
            let dist_b = (chord_b.x - center.x).hypot(chord_b.y - center.y);
            let guarded_r = r.min(dist_a.min(dist_b) - 1e-3);
            guarded_r > 0.0
                && segment_point_distance_2d_sq(
                    seg_a.x, seg_a.y, seg_b.x, seg_b.y, center.x, center.y,
                ) <= guarded_r * guarded_r
        })
    }

    /// Returns `true` when closed doors in `self.doors` completely span `portal`'s walkable width
    /// (left-quarter, center, and right-quarter crossing segments all hit a closed door).
    fn portal_is_sealed_by_closed_door(
        &self,
        volume: &CellVolume,
        portal: &holtburger_content::CellCollisionPortal,
    ) -> bool {
        self.portal_is_sealed_by_closed_door_ignoring(volume, portal, None)
    }

    fn portal_is_sealed_by_closed_door_ignoring(
        &self,
        volume: &CellVolume,
        portal: &holtburger_content::CellCollisionPortal,
        ignored_door_point: Option<Vector3>,
    ) -> bool {
        if self.doors.is_empty() || portal.aperture_vertices.len() < 3 {
            return false;
        }
        let dir = portal_target_direction(volume, portal);
        let dir_xy = dir.x.hypot(dir.y);
        if dir_xy <= 0.1 {
            return false;
        }
        let nx = dir.x / dir_xy;
        let ny = dir.y / dir_xy;
        // Tangent across the doorway width.
        let tx = -ny;
        let ty = nx;

        let mut min_t = f32::INFINITY;
        let mut max_t = f32::NEG_INFINITY;
        let mut min_z = f32::INFINITY;
        let mut center = Vector3::zero();
        for &v in &portal.aperture_vertices {
            let w = volume.placement.origin + volume.placement.orientation.rotate_vector(v);
            center = center + w;
            let proj = w.x * tx + w.y * ty;
            min_t = min_t.min(proj);
            max_t = max_t.max(proj);
            min_z = min_z.min(w.z);
        }
        center = center * (1.0 / portal.aperture_vertices.len() as f32);
        let span = max_t - min_t;
        let center_t = center.x * tx + center.y * ty;
        let probe_z = min_z + 0.5;

        // Require all 3 lateral probes across the doorway width to hit a closed door so a small
        // door inside a wide archway never falsely marks the whole portal sealed.
        for frac in [-0.25_f32, 0.0, 0.25] {
            let dt = (min_t + span * (0.5 + frac)) - center_t;
            let px = center.x + tx * dt;
            let py = center.y + ty * dt;
            let a = Vector3::new(px - nx * 0.45, py - ny * 0.45, probe_z);
            let b = Vector3::new(px + nx * 0.45, py + ny * 0.45, probe_z);
            if self
                .blocking_door_on_segment_ignoring_point_doors(a, b, ignored_door_point)
                .is_none()
            {
                return false;
            }
        }
        true
    }

    /// Runs a fast Dijkstra pass over the dungeon's cell-portal graph (< 0.1ms) from one or more
    /// `anchors` to produce an admissible corridor-distance lower bound `cell_id -> meters`.
    /// When `skip_door_blocked` is `true`, omits portals sealed by known closed doors.
    fn compute_cell_heuristic_multi(
        &self,
        anchors: &[FloorNode],
        skip_door_blocked: bool,
    ) -> HashMap<Guid, f32> {
        let mut dist: HashMap<Guid, f32> = HashMap::new();
        let Some(asset) = self.scene.landblock_asset(self.owner) else {
            return dist;
        };
        let mut entry_pts: HashMap<Guid, Vector3> = HashMap::new();
        let mut heap: BinaryHeap<OpenEntry<Guid>> = BinaryHeap::new();
        for anchor in anchors {
            if dist.contains_key(&anchor.key.cell_id) {
                continue;
            }
            dist.insert(anchor.key.cell_id, 0.0);
            entry_pts.insert(anchor.key.cell_id, anchor.pos());
            heap.push(OpenEntry {
                f_cost: 0.0,
                g_cost: 0.0,
                key: anchor.key.cell_id,
            });
        }

        while let Some(cur) = heap.pop() {
            if dist
                .get(&cur.key)
                .is_some_and(|&best| cur.f_cost > best + 1e-4)
            {
                continue;
            }
            let Some(volume) = asset
                .static_geometry
                .cell_volume((cur.key.0 & 0xffff) as u16)
            else {
                continue;
            };
            let cur_pt = entry_pts[&cur.key];
            for portal in &volume.portals {
                let CellCollisionPortalTarget::EnvCell(selector) = portal.target else {
                    continue;
                };
                let neighbor = Guid(self.prefix | u32::from(selector));
                if !self.cell_allowed(neighbor) {
                    continue;
                }
                if skip_door_blocked && self.portal_is_sealed_by_closed_door(volume, portal) {
                    continue;
                }
                let portal_center = portal_centroid(volume, portal);
                // Subtract a conservative 2m doorway half-width cushion so wide portals never
                // overestimate true path length.
                let step_lb = (portal_center.distance(&cur_pt) - 2.0).max(0.0);
                let next_cost = cur.f_cost + step_lb;
                if dist
                    .get(&neighbor)
                    .is_none_or(|&best| next_cost < best - 1e-4)
                {
                    dist.insert(neighbor, next_cost);
                    entry_pts.insert(neighbor, portal_center);
                    heap.push(OpenEntry {
                        f_cost: next_cost,
                        g_cost: next_cost,
                        key: neighbor,
                    });
                }
            }
        }
        dist
    }

    /// Runs door-strict Pass 1 first (unless a `< 0.1ms` cell-portal pre-check proves every route
    /// crosses a sealed closed door, in which case Pass 2 runs immediately). Both Pass 1 and
    /// Pass 2 use bidirectional weighted A* (advancing the smaller open frontier) so dead-end
    /// rooms prove unreachable in O(dead_end_size) and multi-door/avoid-zone Pass 2 routes stay
    /// fast without masking `BudgetExceeded` as `GoalUnreachable`.
    fn run_astar(&mut self, start: FloorNode, goal: IndoorGoalTarget<'_>) -> IndoorAstarOutcome {
        if goal.nodes.iter().any(|g| g.key == start.key) {
            return IndoorAstarOutcome::Found(vec![PathStep {
                node: start,
                entered_via_drop: false,
                crossed_door: None,
            }]);
        }

        let cell_heuristic_to_goal = self.compute_cell_heuristic_multi(goal.nodes, false);
        if !cell_heuristic_to_goal.contains_key(&start.key.cell_id) {
            return IndoorAstarOutcome::Exhausted;
        }

        // Fast cell-graph door-cut pre-check: when closed doors seal every topological corridor
        // between `start` and `goal`, skip Pass 1 completely and jump straight to Pass 2.
        let door_free_to_goal = if self.doors.is_empty() {
            None
        } else {
            let map = self.compute_cell_heuristic_multi(goal.nodes, true);
            if !map.contains_key(&start.key.cell_id) {
                let cell_heuristic_to_start = self.compute_cell_heuristic_multi(&[start], false);
                let (pass2, _) = self.run_bidirectional_astar(
                    start,
                    goal,
                    &cell_heuristic_to_goal,
                    &cell_heuristic_to_start,
                    true,
                );
                return pass2;
            }
            Some(map)
        };

        let fwd_heuristic_map = door_free_to_goal
            .as_ref()
            .unwrap_or(&cell_heuristic_to_goal);
        let bwd_heuristic_map = self.compute_cell_heuristic_multi(&[start], !self.doors.is_empty());

        let (pass1, touched_door) =
            self.run_bidirectional_astar(start, goal, fwd_heuristic_map, &bwd_heuristic_map, false);
        match pass1 {
            IndoorAstarOutcome::Found(_) => pass1,
            other if !touched_door => other,
            _ => {
                let cell_heuristic_to_start = if self.doors.is_empty() {
                    bwd_heuristic_map
                } else {
                    self.compute_cell_heuristic_multi(&[start], false)
                };
                let (pass2, _) = self.run_bidirectional_astar(
                    start,
                    goal,
                    &cell_heuristic_to_goal,
                    &cell_heuristic_to_start,
                    true,
                );
                pass2
            }
        }
    }

    fn run_bidirectional_astar(
        &mut self,
        start: FloorNode,
        goal: IndoorGoalTarget<'_>,
        to_goal_cells: &HashMap<Guid, f32>,
        to_start_cells: &HashMap<Guid, f32>,
        allow_doors: bool,
    ) -> (IndoorAstarOutcome, bool) {
        let fwd_h = |n: FloorNode| {
            indoor_heuristic_to_target(n, goal.center, goal.arrival_radius, to_goal_cells)
        };
        let bwd_h = |n: FloorNode| indoor_heuristic_to_target(n, start.pos(), 0.0, to_start_cells);

        let mut fwd =
            IndoorAstarState::new(start.key, start, fwd_h(start) * INDOOR_HEURISTIC_WEIGHT);
        let mut bwd = IndoorAstarState::new_multi(
            goal.nodes
                .iter()
                .map(|&g| (g.key, g, bwd_h(g) * INDOOR_HEURISTIC_WEIGHT)),
        );
        let mut expansions = 0usize;
        // In Pass 1, a zero-drop meeting stops immediately (standard weighted bidirectional A*
        // for fast corridor searches). Drop-penalized meetings and Pass 2 (`allow_doors = true`,
        // which carries door/avoid-zone penalties) keep refining until `min_f >= best.cost`.
        struct BestMeeting {
            cost: f32,
            needs_refinement: bool,
            key: NodeKey,
        }
        let mut best_meeting: Option<BestMeeting> = None;

        while let (Some(min_f_fwd), Some(min_f_bwd)) =
            (fwd.peek_next_unclosed_f(), bwd.peek_next_unclosed_f())
        {
            if let Some(best) = &best_meeting
                && (!best.needs_refinement
                    || min_f_fwd >= best.cost - 1e-4
                    || min_f_bwd >= best.cost - 1e-4)
            {
                break;
            }

            let expand_fwd = fwd.open.len() <= bwd.open.len();
            let popped = if expand_fwd {
                fwd.pop_next_unclosed()
            } else {
                bwd.pop_next_unclosed()
            };
            let Some(current_entry) = popped else {
                continue;
            };

            let other_g = if expand_fwd {
                bwd.g_scores.get(&current_entry.key).copied()
            } else {
                fwd.g_scores.get(&current_entry.key).copied()
            };
            if let Some(other_g) = other_g {
                let total_cost = current_entry.g_cost + other_g;
                if best_meeting
                    .as_ref()
                    .is_none_or(|best| total_cost < best.cost)
                {
                    let needs_refinement =
                        allow_doors || bidirectional_path_has_drop(&fwd, &bwd, current_entry.key);
                    best_meeting = Some(BestMeeting {
                        cost: total_cost,
                        needs_refinement,
                        key: current_entry.key,
                    });
                    if !needs_refinement {
                        break;
                    }
                }
            }

            expansions += 1;
            if expansions > MAX_ASTAR_EXPANSIONS {
                if let Some(best) = best_meeting {
                    return (
                        IndoorAstarOutcome::Found(reconstruct_bidirectional_path(
                            &fwd, &bwd, best.key,
                        )),
                        fwd.touched_door || bwd.touched_door,
                    );
                }
                return (
                    IndoorAstarOutcome::BudgetExceeded,
                    fwd.touched_door || bwd.touched_door,
                );
            }

            if expand_fwd {
                let cur_node = fwd.nodes_by_key[&current_entry.key];
                expand_8_connected(|delta| {
                    self.expand_neighbor(
                        ExpandStep {
                            cur: cur_node,
                            cur_g: current_entry.g_cost,
                            delta,
                            allow_doors,
                            reverse: false,
                        },
                        &fwd_h,
                        &mut fwd,
                    )
                });
            } else {
                let cur_node = bwd.nodes_by_key[&current_entry.key];
                expand_8_connected(|delta| {
                    self.expand_neighbor(
                        ExpandStep {
                            cur: cur_node,
                            cur_g: current_entry.g_cost,
                            delta,
                            allow_doors,
                            reverse: true,
                        },
                        &bwd_h,
                        &mut bwd,
                    )
                });
            }
        }

        if let Some(best) = best_meeting {
            return (
                IndoorAstarOutcome::Found(reconstruct_bidirectional_path(&fwd, &bwd, best.key)),
                fwd.touched_door || bwd.touched_door,
            );
        }

        (
            IndoorAstarOutcome::Exhausted,
            fwd.touched_door || bwd.touched_door,
        )
    }

    fn expand_neighbor<H>(
        &mut self,
        step: ExpandStep,
        heuristic: &H,
        state: &mut IndoorAstarState,
    ) -> bool
    where
        H: Fn(FloorNode) -> f32,
    {
        let ExpandStep {
            cur,
            cur_g,
            delta: (dx, dy),
            allow_doors,
            reverse,
        } = step;
        let ngx = cur.key.gx + dx;
        let ngy = cur.key.gy + dy;
        let nx = (ngx as f32) * self.spacing;
        let ny = (ngy as f32) * self.spacing;
        let cand_cells =
            self.transition_candidate_cells(cur.key.cell_id, (cur.x, cur.y), (nx, ny), reverse);
        let mut any_valid = false;

        let is_diagonal = dx != 0 && dy != 0;
        for cell_id in cand_cells {
            let candidates: Vec<FloorNode> = self.sample_cell_column(cell_id, ngx, ngy).to_vec();
            for next in candidates {
                let (step_from, step_to) = if reverse { (next, cur) } else { (cur, next) };
                if self.solid_obstacle_blocks_segment(step_from.pos(), step_to.pos()) {
                    continue;
                }
                let door_hit = self.blocking_door_on_segment(step_from.pos(), step_to.pos());
                let enters_avoid = self.segment_enters_avoid_zone(step_from.pos(), step_to.pos());
                if door_hit.is_some() || enters_avoid {
                    state.touched_door = true;
                    if !allow_doors {
                        continue;
                    }
                }
                let step_len = (step_to.pos() - step_from.pos()).length();
                let door_cost = if door_hit.is_some() {
                    PASS2_DOOR_TIEBREAK_M
                } else {
                    0.0
                } + if enters_avoid {
                    AVOID_ZONE_STEP_PENALTY_M
                } else {
                    0.0
                };
                let wall_cost = if step_to.near_wall {
                    NEAR_WALL_STEP_PENALTY_M
                } else {
                    0.0
                } + if !enters_avoid
                    && self.segment_touches_soft_avoid_zone(step_from.pos(), step_to.pos())
                {
                    NEAR_AVOID_STEP_PENALTY_M
                } else {
                    0.0
                };
                let already_closed = state.closed.contains(&next.key);
                let worse_than_best = state
                    .g_scores
                    .get(&next.key)
                    .is_some_and(|&best| cur_g + step_len + door_cost + wall_cost >= best - 1e-4);
                // Diagonals never feed `cardinal_ok`, so skip clearance checks whenever
                // the destination is already closed or cannot improve `g_scores`.
                if (is_diagonal || any_valid) && (already_closed || worse_than_best) {
                    continue;
                }
                let Some(is_drop) = self.check_step_traversable(step_from, step_to) else {
                    continue;
                };
                any_valid = true;
                if already_closed {
                    continue;
                }
                // Soft penalty against > 1.5m drops so nearby walkable ramps/stairs always win
                // over balcony jump-drops even when `max_drop_height > 1.5`, plus soft penalties
                // keeping unguarded ramp/walkway routes centered away from open drop lips and
                // avoiding borderline 1.15m..1.5m side step-downs.
                let drop_cost = if is_drop {
                    DROP_EDGE_PENALTY_M
                } else if (step_from.z - step_to.z) > DROP_EDGE_THRESHOLD_M {
                    BORDERLINE_STEP_DOWN_PENALTY_M
                } else {
                    0.0
                };
                let edge_cost = if self.is_near_drop_edge(next) {
                    NEAR_DROP_EDGE_STEP_PENALTY_M
                } else {
                    0.0
                };
                let tentative_g = cur_g + step_len + door_cost + wall_cost + drop_cost + edge_cost;
                if state
                    .g_scores
                    .get(&next.key)
                    .is_some_and(|&best| tentative_g >= best - 1e-4)
                {
                    continue;
                }
                state.g_scores.insert(next.key, tentative_g);
                state
                    .came_from
                    .insert(next.key, (cur.key, (is_drop, door_hit)));
                state.nodes_by_key.insert(next.key, next);
                state.open.push(OpenEntry {
                    f_cost: tentative_g + heuristic(next) * INDOOR_HEURISTIC_WEIGHT,
                    g_cost: tentative_g,
                    key: next.key,
                });
            }
        }
        any_valid
    }

    /// Validates whether a straight horizontal shortcut from `a` to `b` stays continuously grounded
    /// (no drops > 1.5m, no cutting across balustrades/chasm pits), clears static colliders and
    /// closed doors, preserves curved centerline arcs on stairs/ramps, and avoids pulling open
    /// centerline runs onto wall-skimming chords.
    fn is_direct_walkable_segment(&mut self, a: FloorNode, b: FloorNode) -> bool {
        let total_xy = (b.x - a.x).hypot(b.y - a.y);
        let total_dz = (b.z - a.z).abs();
        if total_xy <= 1e-3 {
            return total_dz <= RETAIL_GROUNDED_STEP_UP_M;
        }
        let sloped_segment = total_dz > 0.25 || a.normal_z < 0.985 || b.normal_z < 0.985;
        if sloped_segment
            && (total_xy > MAX_SLOPE_STRING_PULL_CHORD_M || total_dz > MAX_SLOPE_STRING_PULL_DZ_M)
        {
            return false;
        }
        let preserve_centerline = !a.near_wall && !b.near_wall && total_xy > 1.5;
        let preserve_drop_margin = !self.is_near_drop_edge(a) && !self.is_near_drop_edge(b);
        let steps = ((total_xy / STRING_PULL_STEP_M).ceil() as usize).max(1);
        let mut prev = a;
        for i in 1..=steps {
            let t = (i as f32) / (steps as f32);
            let next = if i == steps {
                b
            } else {
                let sx = a.x + (b.x - a.x) * t;
                let sy = a.y + (b.y - a.y) * t;
                let Some(sampled) = self.sample_continuous_floor_step(prev, sx, sy) else {
                    return false;
                };
                if preserve_centerline && sampled.near_wall {
                    return false;
                }
                if preserve_drop_margin && self.point_near_drop_edge(sampled, None) {
                    return false;
                }
                sampled
            };
            let Some(is_drop) = self.check_step_traversable(prev, next) else {
                return false;
            };
            if is_drop || (prev.z - next.z) > DROP_EDGE_THRESHOLD_M {
                return false;
            }
            if self
                .blocking_door_on_segment(prev.pos(), next.pos())
                .is_some()
                || self.solid_obstacle_blocks_segment(prev.pos(), next.pos())
                || self.segment_enters_avoid_zone(prev.pos(), next.pos())
                || self.chord_step_violates_soft_avoid(a.pos(), b.pos(), prev.pos(), next.pos())
            {
                return false;
            }
            prev = next;
        }
        true
    }

    fn sample_continuous_floor_step(
        &mut self,
        prev: FloorNode,
        sx: f32,
        sy: f32,
    ) -> Option<FloorNode> {
        let horiz = (sx - prev.x).hypot(sy - prev.y);
        let cand_cells =
            self.transition_candidate_cells(prev.key.cell_id, (prev.x, prev.y), (sx, sy), false);
        let mut best: Option<(f32, FloorNode)> = None;
        for cell_id in cand_cells {
            let samples = self.sample_cell_point(cell_id, 0, 0, sx, sy);
            for s in samples {
                let dz = s.z - prev.z;
                if dz > max_indoor_step_up(prev.normal_z, s.normal_z, horiz)
                    || -dz > RETAIL_GROUNDED_STEP_DOWN_M
                {
                    continue;
                }
                let score = dz.abs()
                    + if cell_id == prev.key.cell_id {
                        0.0
                    } else {
                        0.05
                    };
                if best.is_none_or(|(best_score, _)| score < best_score) {
                    best = Some((score, s));
                }
            }
        }
        best.map(|(_, node)| node)
    }

    /// String-pulls each contiguous walkable run without ever pulling across a drop edge,
    /// returning `(nodes, drop_lip_indices)`.
    fn string_pull_steps(&mut self, steps: &[PathStep]) -> (Vec<FloorNode>, Vec<usize>) {
        if steps.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let mut nodes: Vec<FloorNode> = Vec::new();
        let mut drop_indices: Vec<usize> = Vec::new();

        let mut run_start = 0usize;
        while run_start < steps.len() {
            let mut run_end = run_start;
            while run_end + 1 < steps.len() && !steps[run_end + 1].entered_via_drop {
                run_end += 1;
            }
            let effective_run = if run_start > 0 && steps[run_start].entered_via_drop {
                let lip = steps[run_start - 1].node;
                let offset = self.select_drop_landing_start_index(lip, &steps[run_start..=run_end]);
                &steps[run_start + offset..=run_end]
            } else {
                &steps[run_start..=run_end]
            };
            let pulled = self.string_pull_contiguous_run(effective_run);
            for node in pulled {
                if nodes
                    .last()
                    .is_some_and(|prev| prev.pos().distance(&node.pos()) <= 0.05)
                {
                    continue;
                }
                nodes.push(node);
            }
            if run_end + 1 < steps.len()
                && steps[run_end + 1].entered_via_drop
                && let Some(lip_idx) = nodes.len().checked_sub(1)
            {
                drop_indices.push(lip_idx);
            }
            run_start = run_end + 1;
        }
        (nodes, drop_indices)
    }

    /// Selects the index inside a post-drop contiguous run whose floor node gives the cleanest
    /// `jump-to` landing target (`~2.0–3.5m` past the drop lip, clear of 3m doorway lintels and
    /// drop walls). Falls back to `0` when the landing alcove has no deeper unobstructed floor.
    fn select_drop_landing_start_index(&mut self, lip: FloorNode, post_run: &[PathStep]) -> usize {
        if post_run.len() <= 1 {
            return 0;
        }
        let initial = post_run[0].node;
        let initial_horiz = (initial.x - lip.x).hypot(initial.y - lip.y);
        let mut best_idx = 0usize;
        let mut best_dist_err = (initial_horiz - DROP_LANDING_TARGET_DIST_M).abs();
        let mut best_horiz = initial_horiz;

        for (idx, step) in post_run.iter().enumerate().skip(1) {
            if step.crossed_door.is_some() {
                break;
            }
            let cand = step.node;
            if (cand.z - initial.z).abs() > RETAIL_GROUNDED_STEP_DOWN_M {
                break;
            }
            let horiz = (cand.x - lip.x).hypot(cand.y - lip.y);
            if horiz > DROP_LANDING_MAX_DIST_M {
                break;
            }
            if horiz <= best_horiz + 0.05 {
                continue;
            }
            if !self.is_drop_landing_clear(lip, cand) {
                continue;
            }
            let err = (horiz - DROP_LANDING_TARGET_DIST_M).abs();
            if err < best_dist_err {
                best_idx = idx;
                best_dist_err = err;
                best_horiz = horiz;
            }
        }
        best_idx
    }

    /// Verifies that stepping off `lip` horizontally at waist height clears railings/walls, the
    /// vertical drop chute down to `landing` clears overhanging slabs, and (when `check_lintel` is
    /// set for extended post-drop jump targets) chest height clears doorway lintels.
    fn drop_chute_clear(&mut self, lip: FloorNode, landing: FloorNode, check_lintel: bool) -> bool {
        let sweep_radius = self.clearance_radius.min(0.60);
        let drop_sweep_radius = self.clearance_radius.min(0.30);
        let lift_a = self.waist_lift(lip.normal_z);
        let lift_b = self.waist_lift(landing.normal_z);

        let lip_start = Vector3::new(lip.x, lip.y, lip.z + lift_a);
        let lip_end = Vector3::new(landing.x, landing.y, lip.z + lift_a);
        let lip_cell = self.sweep_start_cell(lip.key.cell_id, lip.z, lip_start);
        if !self.sweep_clear(lip_cell, lip_start, lip_end, sweep_radius) {
            return false;
        }
        let drop_start_cell = self
            .scene
            .indoor_cell_containing_point(self.owner, lip.key.cell_id, lip_end)
            .or_else(|| {
                self.scene
                    .indoor_cell_containing_point(self.owner, landing.key.cell_id, lip_end)
            })
            .unwrap_or(landing.key.cell_id);
        let drop_end = Vector3::new(landing.x, landing.y, landing.z + lift_b);
        if !self.sweep_clear(Some(drop_start_cell), lip_end, drop_end, drop_sweep_radius) {
            return false;
        }
        if !check_lintel {
            return true;
        }
        let chest_radius = self.clearance_radius.min(0.32);
        let chest_start = Vector3::new(lip.x, lip.y, lip.z + CHEST_CLEARANCE_LIFT_M);
        let chest_end = Vector3::new(landing.x, landing.y, lip.z + CHEST_CLEARANCE_LIFT_M);
        let chest_cell = self.sweep_start_cell(lip.key.cell_id, lip.z, chest_start);
        self.sweep_clear(chest_cell, chest_start, chest_end, chest_radius)
    }

    /// Verifies that jumping/stepping off `lip` toward deeper post-drop floor node `landing`
    /// clears obstacles, doorway lintels, and the drop chute.
    fn is_drop_landing_clear(&mut self, lip: FloorNode, landing: FloorNode) -> bool {
        if self
            .blocking_door_on_segment(lip.pos(), landing.pos())
            .is_some()
            || self.solid_obstacle_blocks_segment(lip.pos(), landing.pos())
            || self.segment_enters_avoid_zone(lip.pos(), landing.pos())
        {
            return false;
        }
        self.drop_chute_clear(lip, landing, true)
    }

    fn string_pull_contiguous_run(&mut self, run: &[PathStep]) -> Vec<FloorNode> {
        string_pull_indices(run.len(), MAX_STRING_PULL_LOOKAHEAD_STEPS, |a, b| {
            self.is_direct_walkable_segment(run[a].node, run[b].node)
        })
        .into_iter()
        .map(|idx| run[idx].node)
        .collect()
    }

    fn finalize_result(
        &mut self,
        from: WorldPosition,
        exact_goal: Option<WorldPosition>,
        steps: &[PathStep],
        reachable: bool,
        blocked_by_door: Option<Guid>,
    ) -> IndoorPathResult {
        let (mut pulled_nodes, mut drop_indices) = self.string_pull_steps(steps);

        // Snap the final waypoint to exact `to` only after sampling its actual floor/clearance and
        // verifying the incoming segment (`prev -> goal_node` when replacing, or `last -> goal_node`
        // when appending around a corner or post-drop landing).
        if let Some(goal_pos) = exact_goal
            && let Some(last_step) = steps.last()
            && let Some(goal_node) = self.sample_continuous_floor_step(
                last_step.node,
                goal_pos.coords.x,
                goal_pos.coords.y,
            )
            && (goal_node.z - goal_pos.coords.z).abs() <= RETAIL_GROUNDED_STEP_DOWN_M
            && last_step.node.pos().distance(&goal_node.pos()) <= self.spacing * 1.5
            && self.is_direct_walkable_segment(last_step.node, goal_node)
        {
            let last_is_drop_landing = drop_indices
                .last()
                .is_some_and(|&lip| lip + 1 == pulled_nodes.len().saturating_sub(1));
            let can_replace_last = pulled_nodes.len() < 2
                || (!last_is_drop_landing
                    && self.is_direct_walkable_segment(
                        pulled_nodes[pulled_nodes.len() - 2],
                        goal_node,
                    ));
            if can_replace_last {
                if let Some(last_mut) = pulled_nodes.last_mut() {
                    *last_mut = goal_node;
                }
            } else if last_step.node.pos().distance(&goal_node.pos()) > 0.05 {
                pulled_nodes.push(goal_node);
            }
        }

        let mut waypoints: Vec<WorldPosition> = pulled_nodes
            .into_iter()
            .map(FloorNode::world_position)
            .collect();

        // Drop the redundant starting foot waypoint when another waypoint follows and index 0 is
        // not a drop lip, so `follow-path` starts moving immediately toward the first corner.
        if waypoints.len() > 1
            && waypoints[0].distance_to(&from) <= 0.35
            && !drop_indices.contains(&0)
        {
            waypoints.remove(0);
            for idx in &mut drop_indices {
                *idx -= 1;
            }
        }

        // Enforce `MAX_PATH_WAYPOINTS` by subsampling only non-drop interior points if a
        // huge winding dungeon ever exceeds 128 string-pulled corners.
        if waypoints.len() > MAX_PATH_WAYPOINTS {
            let (trimmed, trimmed_drops) = downsample_waypoints(&waypoints, &drop_indices);
            waypoints = trimmed;
            drop_indices = trimmed_drops;
        }

        let mut visited_cell_ids = Vec::new();
        for wp in &waypoints {
            if !visited_cell_ids.contains(&wp.landblock_id) {
                visited_cell_ids.push(wp.landblock_id);
            }
        }
        let total_distance = polyline_distance_from(from, &waypoints);

        let failure_reason = if reachable {
            None
        } else if blocked_by_door.is_some() {
            Some(IndoorPathFailureReason::BlockedByDoor)
        } else {
            Some(IndoorPathFailureReason::GoalUnreachable)
        };

        IndoorPathResult {
            reachable,
            waypoints,
            visited_cell_ids,
            total_distance,
            blocked_by_door,
            drop_waypoint_indices: drop_indices,
            failure_reason,
        }
    }
}

enum IndoorAstarOutcome {
    Found(Vec<PathStep>),
    BudgetExceeded,
    Exhausted,
}

#[derive(Debug, Clone, Copy)]
struct IndoorGoalTarget<'a> {
    nodes: &'a [FloorNode],
    center: Vector3,
    arrival_radius: f32,
}

#[derive(Debug, Clone, Copy)]
struct ExpandStep {
    cur: FloorNode,
    cur_g: f32,
    delta: (i32, i32),
    allow_doors: bool,
    reverse: bool,
}

/// Maximum walkable upward elevation gain over horizontal distance `horiz` between two floor
/// samples. Flat-to-flat transitions honor `RETAIL_GROUNDED_STEP_UP_M` (0.5m); transitions
/// touching a sloped staircase/ramp combine the retail curb step-up allowance with the actual
/// ramp slope rise over `horiz` (so e.g. a 0.47m bridge-to-staircase threshold plus 0.30m of
/// stair slope over a 0.75m lattice step is admitted without waiting for a 0.50m fallback pass).
fn max_indoor_step_up(a_normal_z: f32, b_normal_z: f32, horiz: f32) -> f32 {
    let min_nz = a_normal_z.min(b_normal_z);
    if min_nz >= 0.99 {
        return RETAIL_GROUNDED_STEP_UP_M;
    }
    let clamped_nz = min_nz.clamp(RETAIL_WALKABLE_NORMAL_Z, 1.0);
    let slope = ((1.0 / (clamped_nz * clamped_nz)) - 1.0)
        .max(0.0)
        .sqrt()
        .min(MAX_SLOPE_RISE_PER_METER);
    RETAIL_GROUNDED_STEP_UP_M + horiz * slope
}

fn indoor_heuristic_to_target(
    node: FloorNode,
    target: Vector3,
    arrival_radius: f32,
    cell_lb: &HashMap<Guid, f32>,
) -> f32 {
    let dx = target.x - node.x;
    let dy = target.y - node.y;
    let dz = target.z - node.z;
    let euclid = ((dx * dx + dy * dy + dz * dz).sqrt() - arrival_radius).max(0.0);
    let lb = cell_lb.get(&node.key.cell_id).copied().unwrap_or(0.0);
    euclid.max(lb)
}

fn bidirectional_path_has_drop(
    fwd: &IndoorAstarState,
    bwd: &IndoorAstarState,
    meet_key: NodeKey,
) -> bool {
    let mut cur = meet_key;
    while let Some(&(prev, (entered_via_drop, _))) = fwd.came_from.get(&cur) {
        if entered_via_drop {
            return true;
        }
        cur = prev;
    }
    cur = meet_key;
    while let Some(&(next, (entered_via_drop, _))) = bwd.came_from.get(&cur) {
        if entered_via_drop {
            return true;
        }
        cur = next;
    }
    false
}

fn reconstruct_bidirectional_path(
    fwd: &IndoorAstarState,
    bwd: &IndoorAstarState,
    meet_key: NodeKey,
) -> Vec<PathStep> {
    let mut path = fwd.reconstruct_path(meet_key, |node, edge| {
        let (entered_via_drop, crossed_door) = edge.unwrap_or((false, None));
        PathStep {
            node,
            entered_via_drop,
            crossed_door,
        }
    });
    let mut cur = meet_key;
    while let Some(&(next_key, (entered_via_drop, crossed_door))) = bwd.came_from.get(&cur) {
        path.push(PathStep {
            node: bwd.nodes_by_key[&next_key],
            entered_via_drop,
            crossed_door,
        });
        cur = next_key;
    }
    path
}

fn failed_indoor_result(
    reason: IndoorPathFailureReason,
    blocked_by_door: Option<Guid>,
) -> IndoorPathResult {
    IndoorPathResult {
        reachable: false,
        waypoints: Vec::new(),
        visited_cell_ids: Vec::new(),
        total_distance: 0.0,
        blocked_by_door,
        drop_waypoint_indices: Vec::new(),
        failure_reason: Some(reason),
    }
}

impl CollisionScene {
    /// Computes a collision-free, drop-preserving, string-pulled indoor path between two indoor
    /// positions in the same resident dungeon landblock.
    ///
    /// If the primary pass returns unreachable (not door-blocked) under wider spacing or clearance,
    /// retries once at tighter narrow-passage dimensions (`0.50m` spacing, `0.35m` clearance) so
    /// tight cave arches and narrow doorways still succeed without degrading spiral-stair clearance.
    ///
    /// Returns `None` only when the dungeon landblock is not resident in this `CollisionScene` or
    /// when `from` and `to` belong to different landblocks.
    pub fn find_indoor_path(&self, request: &IndoorPathRequest<'_>) -> Option<IndoorPathResult> {
        let primary = self.find_indoor_path_once(request)?;
        if primary.reachable
            || primary.blocked_by_door.is_some()
            || primary.failure_reason == Some(IndoorPathFailureReason::NodeBudgetExceeded)
        {
            return Some(primary);
        }
        if request.spacing > NARROW_FALLBACK_SPACING_M
            || request.clearance_radius > NARROW_FALLBACK_CLEARANCE_RADIUS_M
        {
            let mut narrowed = request.clone();
            narrowed.spacing = request.spacing.min(NARROW_FALLBACK_SPACING_M);
            narrowed.clearance_radius = request
                .clearance_radius
                .min(NARROW_FALLBACK_CLEARANCE_RADIUS_M);
            if let Some(retry) = self.find_indoor_path_once(&narrowed)
                && (retry.reachable || retry.blocked_by_door.is_some())
            {
                return Some(retry);
            }
        }
        Some(primary)
    }

    fn find_indoor_path_once(&self, request: &IndoorPathRequest<'_>) -> Option<IndoorPathResult> {
        let mut solver = Solver::new(self, request)?;
        let arrival_radius = if request.arrival_radius.is_finite() {
            request
                .arrival_radius
                .clamp(0.0, IndoorPathRequest::MAX_ARRIVAL_RADIUS_M)
        } else {
            0.0
        };
        let Some(start) = solver.snap_endpoint(request.from) else {
            return Some(failed_indoor_result(
                IndoorPathFailureReason::StartOffMesh,
                None,
            ));
        };

        let (goals, goal_center, exact_goal) = if arrival_radius > 0.0 {
            let (ring_goals, ring_cells) =
                solver.collect_arrival_ring_goals(request.to, arrival_radius);
            if ring_cells.contains(&start.key.cell_id)
                && solver.is_valid_arrival_node(start, request.to, arrival_radius)
            {
                return Some(IndoorPathResult {
                    reachable: true,
                    waypoints: vec![start.world_position()],
                    visited_cell_ids: vec![start.key.cell_id],
                    total_distance: 0.0,
                    blocked_by_door: None,
                    drop_waypoint_indices: Vec::new(),
                    failure_reason: None,
                });
            }
            if ring_goals.is_empty() {
                return Some(failed_indoor_result(
                    IndoorPathFailureReason::GoalOffMesh,
                    None,
                ));
            }
            (ring_goals, request.to.coords, None)
        } else {
            let Some(goal) = solver.snap_endpoint(request.to) else {
                return Some(failed_indoor_result(
                    IndoorPathFailureReason::GoalOffMesh,
                    None,
                ));
            };
            (vec![goal], goal.pos(), Some(request.to))
        };

        let steps = match solver.run_astar(
            start,
            IndoorGoalTarget {
                nodes: &goals,
                center: goal_center,
                arrival_radius,
            },
        ) {
            IndoorAstarOutcome::Found(steps) => steps,
            IndoorAstarOutcome::BudgetExceeded => {
                return Some(failed_indoor_result(
                    IndoorPathFailureReason::NodeBudgetExceeded,
                    None,
                ));
            }
            IndoorAstarOutcome::Exhausted => {
                return Some(failed_indoor_result(
                    IndoorPathFailureReason::GoalUnreachable,
                    None,
                ));
            }
        };

        match door_approach_prefix(
            &steps,
            &solver.doors,
            (request.from.coords.x, request.from.coords.y),
            |s| s.crossed_door,
            |s| (s.node.x, s.node.y),
        ) {
            DoorApproachPrefix::Clear => {
                Some(solver.finalize_result(request.from, exact_goal, &steps, true, None))
            }
            DoorApproachPrefix::BlockedAlreadyClose(door_guid) => Some(failed_indoor_result(
                IndoorPathFailureReason::BlockedByDoor,
                Some(door_guid),
            )),
            DoorApproachPrefix::BlockedPrefix { door, prefix_end } => Some(solver.finalize_result(
                request.from,
                None,
                &steps[..=prefix_end],
                false,
                Some(door),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use holtburger_common::{Guid, Plane, Quaternion, Vector3, position::WorldPosition};
    use holtburger_content::{
        CellCollisionPortal, CellCollisionPortalTarget, CellVisibility, CellVolume, ColliderScale,
        CollisionCylinder, CollisionShape, LandblockColliders, LandblockCollisionAsset,
        LandblockPlacement, PlacedCollider, StaticColliderPlacement, TerrainCollisionSurface,
    };

    use super::*;

    fn box_volume(
        selector: u16,
        x_range: (f32, f32),
        y_range: (f32, f32),
        z_range: (f32, f32),
        portals: Vec<CellCollisionPortal>,
    ) -> CellVolume {
        let (x_min, x_max) = x_range;
        let (y_min, y_max) = y_range;
        let (z_min, z_max) = z_range;
        CellVolume {
            visibility: CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: false,
            },
            cell_selector: selector,
            placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            planes: vec![
                Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -x_min,
                },
                Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: x_max,
                },
                Plane {
                    normal: Vector3::new(0.0, 1.0, 0.0),
                    d: -y_min,
                },
                Plane {
                    normal: Vector3::new(0.0, -1.0, 0.0),
                    d: y_max,
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, 1.0),
                    d: -(z_min - 0.5),
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, -1.0),
                    d: z_max,
                },
            ],
            portals,
        }
    }

    fn floor_disk(cell_id: Guid, cx: f32, cy: f32, z: f32, radius: f32) -> PlacedCollider {
        PlacedCollider::new(
            Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                low_point: Vector3::new(cx, cy, z - 1.0),
                radius,
                height: 1.0,
            })),
            LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::EnvCellShell { cell_id: cell_id.0 },
        )
        .unwrap()
    }

    fn poly_collider(cell_id: Guid, verts: Vec<Vector3>, normal: Vector3) -> PlacedCollider {
        let mut center = Vector3::zero();
        for v in &verts {
            center = center + *v;
        }
        center = center * (1.0 / verts.len() as f32);
        let radius = verts
            .iter()
            .map(|v| (*v - center).length())
            .fold(0.5_f32, f32::max);
        let sphere = holtburger_common::Sphere { center, radius };
        PlacedCollider::new(
            Arc::new(CollisionShape::Bsp(holtburger_content::BspSolid {
                bsp: holtburger_dat::physics::BspNode::Leaf(holtburger_dat::physics::BspLeaf {
                    index: 0,
                    solid: 0,
                    sphere: Some(sphere),
                    poly_ids: vec![1],
                }),
                bounds: sphere,
                box_bounds: holtburger_content::CollisionBox::from_points(verts.iter().copied())
                    .unwrap(),
                polygons: HashMap::from([(
                    1,
                    holtburger_content::CollisionPolygon {
                        d: -normal.dot(&verts[0]),
                        vertices: verts,
                        normal,
                    },
                )]),
            })),
            LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::EnvCellShell { cell_id: cell_id.0 },
        )
        .unwrap()
    }

    fn pillar(cell_id: Guid, cx: f32, cy: f32, radius: f32, height: f32) -> PlacedCollider {
        PlacedCollider::new(
            Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                low_point: Vector3::new(cx, cy, 0.0),
                radius,
                height,
            })),
            LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::EnvCellShell { cell_id: cell_id.0 },
        )
        .unwrap()
    }

    fn indoor_pos(cell_id: Guid, x: f32, y: f32, z: f32) -> WorldPosition {
        WorldPosition {
            landblock_id: cell_id,
            coords: Vector3::new(x, y, z),
            rotation: Quaternion::identity(),
        }
    }

    #[test]
    fn indoor_path_routes_around_central_pillar_and_ignores_stacked_upper_story() {
        let owner = Guid(0x0116_ffff);
        let lower = Guid(0x0116_0100);
        let upper = Guid(0x0116_0200);

        let pillar = PlacedCollider::new(
            Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                low_point: Vector3::new(5.0, 5.0, 0.0),
                radius: 1.0,
                height: 3.0,
            })),
            LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::IndoorStatic {
                source_cell_id: lower.0,
                source_index: 0,
            },
        )
        .unwrap();

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    floor_disk(lower, 5.0, 5.0, 0.0, 8.0),
                    pillar,
                    floor_disk(upper, 5.0, 5.0, 10.0, 8.0),
                ],
                vec![
                    box_volume(0x0100, (0.0, 10.0), (0.0, 10.0), (0.0, 4.0), Vec::new()),
                    box_volume(0x0200, (0.0, 10.0), (0.0, 10.0), (10.0, 14.0), Vec::new()),
                ],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let res = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(lower, 1.5, 5.0, 0.0),
                to: indoor_pos(lower, 8.5, 5.0, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .expect("resident dungeon landblock");

        assert!(
            res.reachable,
            "path around central pillar should succeed: {res:?}"
        );
        assert!(res.blocked_by_door.is_none());
        assert!(res.drop_waypoint_indices.is_empty());
        assert_eq!(res.visited_cell_ids, vec![lower]);
        assert!(
            res.waypoints.len() >= 2 && res.waypoints.len() <= 6,
            "string-pulled detour around pillar should be compact, got {:?}",
            res.waypoints
        );
        for wp in &res.waypoints {
            let d = (wp.coords.x - 5.0).hypot(wp.coords.y - 5.0);
            assert!(
                d >= 1.25 && wp.coords.z.abs() < 0.2,
                "every waypoint must clear the pillar on the lower floor: {wp:?}"
            );
        }
    }

    #[test]
    fn indoor_path_reports_blocked_by_door_with_approach_prefix() {
        let owner = Guid(0x0116_ffff);
        let hall = Guid(0x0116_0100);
        let door_guid = Guid(0x8000_0042);

        // Narrow 2.4m-wide hallway along X = [0, 12], Y = [3.8, 6.2] blocked at (6, 5) by a closed door.
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![floor_disk(hall, 6.0, 5.0, 0.0, 10.0)],
                vec![box_volume(
                    0x0100,
                    (0.0, 12.0),
                    (3.8, 6.2),
                    (0.0, 4.0),
                    Vec::new(),
                )],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let door = PathDoorObstacle {
            guid: door_guid,
            position: indoor_pos(hall, 6.0, 5.0, 0.0),
            radius: 1.35,
            height: 3.6,
            bounds: None,
        };

        let res = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(hall, 1.5, 5.0, 0.0),
                to: indoor_pos(hall, 10.5, 5.0, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[door],
                solid_obstacles: &[],
            })
            .unwrap();

        assert!(!res.reachable);
        assert_eq!(res.blocked_by_door, Some(door_guid));
        assert!(
            !res.waypoints.is_empty(),
            "blocked path from 4.5m away should return approach prefix waypoints"
        );
        let last = res.waypoints.last().unwrap();
        let dist_to_door = (last.coords.x - 6.0).hypot(last.coords.y - 5.0);
        assert!(
            dist_to_door >= 1.45 && last.coords.x < 6.0,
            "prefix should stop ~1.5m in front of the closed door, got {last:?} (dist={dist_to_door})"
        );

        // When already standing within 1.5m of the door, prefix is empty.
        let already_close = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(hall, 4.8, 5.0, 0.0),
                to: indoor_pos(hall, 10.5, 5.0, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[door],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(!already_close.reachable);
        assert_eq!(already_close.blocked_by_door, Some(door_guid));
        assert!(already_close.waypoints.is_empty());
    }

    #[test]
    fn indoor_path_preserves_drop_lip_and_landing_without_string_pulling_across_air() {
        let owner = Guid(0x0116_ffff);
        let ledge = Guid(0x0116_0100);
        let pit = Guid(0x0116_0101);

        let portal_verts = vec![
            Vector3::new(5.0, 2.0, 0.0),
            Vector3::new(5.0, 8.0, 0.0),
            Vector3::new(5.0, 8.0, 10.0),
            Vector3::new(5.0, 2.0, 10.0),
        ];
        let ledge_to_pit = CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(1.0, 0.0, 0.0),
                d: -5.0,
            },
            aperture_vertices: portal_verts.clone(),
            reciprocal_visibility_vertices: None,
            positive_side: true,
            target: CellCollisionPortalTarget::EnvCell(0x0101),
            outdoor_building: None,
        };
        let pit_to_ledge = CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(-1.0, 0.0, 0.0),
                d: 5.0,
            },
            aperture_vertices: portal_verts,
            reciprocal_visibility_vertices: None,
            positive_side: true,
            target: CellCollisionPortalTarget::EnvCell(0x0100),
            outdoor_building: None,
        };

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    floor_disk(ledge, 2.5, 5.0, 6.0, 2.5),
                    floor_disk(pit, 7.5, 5.0, 0.0, 2.5),
                ],
                vec![
                    box_volume(
                        0x0100,
                        (0.0, 5.0),
                        (2.5, 7.5),
                        (6.0, 10.0),
                        vec![ledge_to_pit],
                    ),
                    box_volume(
                        0x0101,
                        (5.0, 10.0),
                        (2.5, 7.5),
                        (0.0, 10.0),
                        vec![pit_to_ledge],
                    ),
                ],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        // Default maxDropHeight (1.5m) refuses the 6m drop.
        let grounded_only = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(ledge, 1.5, 5.0, 6.0),
                to: indoor_pos(pit, 8.5, 5.0, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(!grounded_only.reachable);

        // Allowing 8m drops succeeds and preserves explicit lip -> landing waypoints.
        let with_drop = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(ledge, 1.5, 5.0, 6.0),
                to: indoor_pos(pit, 8.5, 5.0, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: 8.0,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            with_drop.reachable,
            "6m drop should succeed when max_drop_height=8m: {with_drop:?}"
        );
        assert_eq!(with_drop.drop_waypoint_indices.len(), 1);
        let lip_idx = with_drop.drop_waypoint_indices[0];
        let lip = with_drop.waypoints[lip_idx];
        let landing = with_drop.waypoints[lip_idx + 1];
        assert!(
            (lip.coords.z - 6.0).abs() < 0.2 && (landing.coords.z - 0.0).abs() < 0.2,
            "drop must preserve lip (z=6) -> landing (z=0) pair, got {lip:?} -> {landing:?}"
        );
        assert!(
            lip.coords.x <= 5.05 && landing.coords.x >= 4.95,
            "lip and landing should straddle the drop edge at x=5, got {lip:?} -> {landing:?}"
        );
        let horiz_span = (landing.coords.x - lip.coords.x).hypot(landing.coords.y - lip.coords.y);
        assert!(
            (2.0..=DROP_LANDING_MAX_DIST_M + 0.05).contains(&horiz_span),
            "post-drop landing should advance ~2.0..=3.75m past the lip for jump-to doorway clearance, got {horiz_span:.2}m ({lip:?} -> {landing:?})"
        );
    }

    #[test]
    fn indoor_path_drop_through_low_3m_doorway_places_landing_well_past_portal() {
        // Mirrors Crater Caves 0x019A0239 -> 0x019A0237: 6m drop through a 3.0m-tall doorway
        // (floor z = -30.0, ceiling z = -27.0) into a lower hall (floor z = -36.0).
        let owner = Guid(0x019A_FFFF);
        let upper = Guid(0x019A_0239);
        let lower = Guid(0x019A_0237);

        let doorway_verts = vec![
            Vector3::new(28.0, -54.5, -30.0),
            Vector3::new(32.0, -54.5, -30.0),
            Vector3::new(32.0, -54.5, -27.0),
            Vector3::new(28.0, -54.5, -27.0),
        ];
        let upper_to_lower = CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 1.0, 0.0),
                d: 54.5,
            },
            aperture_vertices: doorway_verts.clone(),
            reciprocal_visibility_vertices: None,
            positive_side: true,
            target: CellCollisionPortalTarget::EnvCell(0x0237),
            outdoor_building: None,
        };
        let lower_to_upper = CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, -1.0, 0.0),
                d: -54.5,
            },
            aperture_vertices: doorway_verts,
            reciprocal_visibility_vertices: None,
            positive_side: true,
            target: CellCollisionPortalTarget::EnvCell(0x0239),
            outdoor_building: None,
        };

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    floor_disk(upper, 30.0, -57.0, -30.0, 4.0),
                    floor_disk(lower, 30.0, -50.0, -36.0, 6.0),
                ],
                vec![
                    box_volume(
                        0x0239,
                        (28.0, 32.0),
                        (-60.0, -54.5),
                        (-30.0, -27.0),
                        vec![upper_to_lower],
                    ),
                    box_volume(
                        0x0237,
                        (27.0, 33.0),
                        (-54.5, -45.0),
                        (-36.0, -27.0),
                        vec![lower_to_upper],
                    ),
                ],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let res = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(upper, 30.0, -56.5, -30.0),
                to: indoor_pos(lower, 30.0, -49.5, -36.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: 8.0,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();

        assert!(
            res.reachable,
            "Crater Caves 6m doorway drop should route: {res:?}"
        );
        assert_eq!(res.drop_waypoint_indices.len(), 1);
        let lip_idx = res.drop_waypoint_indices[0];
        let lip = res.waypoints[lip_idx];
        let landing = res.waypoints[lip_idx + 1];
        assert!(
            lip.coords.y <= -54.5 && landing.coords.y >= -52.5,
            "landing waypoint must clear the 3m doorway lintel (>= 2.0m past y=-54.5), got lip={lip:?} -> landing={landing:?}"
        );
    }

    #[test]
    fn indoor_path_walks_elevated_platform_deck_owned_by_lower_portal_cell() {
        // Mirrors Tenkarrdun Foundry elevated dome platform cells (18219580..18219588): the upper
        // cell has no floor collider of its own; the walkable platform deck at z = 6.0 belongs to
        // the lower cell's EnvCellShell across a downward horizontal portal at z = 6.0.
        let owner = Guid(0x0116_ffff);
        let lower_forge = Guid(0x0116_0100);
        let upper_dome = Guid(0x0116_0200);

        let seam_verts = vec![
            Vector3::new(0.0, 0.0, 6.0),
            Vector3::new(10.0, 0.0, 6.0),
            Vector3::new(10.0, 10.0, 6.0),
            Vector3::new(0.0, 10.0, 6.0),
        ];
        let upper_to_lower = CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 0.0, -1.0),
                d: 6.0,
            },
            aperture_vertices: seam_verts.clone(),
            reciprocal_visibility_vertices: None,
            positive_side: true,
            target: CellCollisionPortalTarget::EnvCell(0x0100),
            outdoor_building: None,
        };
        let lower_to_upper = CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: -6.0,
            },
            aperture_vertices: seam_verts,
            reciprocal_visibility_vertices: None,
            positive_side: true,
            target: CellCollisionPortalTarget::EnvCell(0x0200),
            outdoor_building: None,
        };

        // Only lower_forge owns colliders: its floor at z = 0 and the elevated platform ceiling
        // slab at z = 6.0 (upper_dome owns zero colliders).
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    floor_disk(lower_forge, 5.0, 5.0, 0.0, 8.0),
                    floor_disk(lower_forge, 5.0, 5.0, 6.0, 8.0),
                ],
                vec![
                    box_volume(
                        0x0100,
                        (0.0, 10.0),
                        (0.0, 10.0),
                        (0.0, 6.0),
                        vec![lower_to_upper],
                    ),
                    box_volume(
                        0x0200,
                        (0.0, 10.0),
                        (0.0, 10.0),
                        (6.0, 10.0),
                        vec![upper_to_lower],
                    ),
                ],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let res = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(upper_dome, 1.5, 5.0, 6.0),
                to: indoor_pos(upper_dome, 8.5, 5.0, 6.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();

        assert!(
            res.reachable,
            "upper dome cell over lower-cell platform deck should be walkable: {res:?}"
        );
        assert_eq!(res.visited_cell_ids, vec![upper_dome]);
        assert!(
            res.waypoints
                .iter()
                .all(|wp| (wp.coords.z - 6.0).abs() < 0.2)
        );
    }

    #[test]
    fn indoor_path_allows_walking_away_from_adjacent_closed_door() {
        let owner = Guid(0x0116_ffff);
        let hall = Guid(0x0116_0100);
        let door_guid = Guid(0x8000_0099);

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![floor_disk(hall, 10.0, 5.0, 0.0, 12.0)],
                vec![box_volume(
                    0x0100,
                    (0.0, 20.0),
                    (3.8, 6.2),
                    (0.0, 4.0),
                    Vec::new(),
                )],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let door = PathDoorObstacle {
            guid: door_guid,
            position: indoor_pos(hall, 5.0, 5.0, 0.0),
            radius: 1.35,
            height: 3.6,
            bounds: None,
        };

        // Player stands 1.25m east of the closed door (inside eff_r = 1.575m) and walks further
        // east away from the door -> must succeed without being swallowed by the door volume.
        let away = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(hall, 6.25, 5.0, 0.0),
                to: indoor_pos(hall, 15.0, 5.0, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[door],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            away.reachable && away.blocked_by_door.is_none(),
            "walking away from an adjacent closed door should succeed: {away:?}"
        );

        // From the exact same start spot, trying to walk WEST through the closed door still blocks.
        let through = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(hall, 6.25, 5.0, 0.0),
                to: indoor_pos(hall, 1.5, 5.0, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[door],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(!through.reachable);
        assert_eq!(through.blocked_by_door, Some(door_guid));
    }

    #[test]
    fn indoor_path_blocks_wide_archway_door_using_posed_bounds_and_allows_escape() {
        // Mirrors wide archway door 1880187269 centered at (10.0, -134.3, -24.0) spanning 4.4m
        // across X = [7.8, 12.2]: routing off-center at x = 8.3 (1.7m west of origin, beyond the
        // 1.35m cylinder fallback) must still be blocked by the door's posed AABB.
        let owner = Guid(0x0116_ffff);
        let hall = Guid(0x0116_0100);
        let door_guid = Guid(0x8000_1269);

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![floor_disk(hall, 10.0, -134.0, -24.0, 10.0)],
                vec![box_volume(
                    0x0100,
                    (7.6, 12.4),
                    (-140.0, -128.0),
                    (-24.0, -20.0),
                    Vec::new(),
                )],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let door = PathDoorObstacle {
            guid: door_guid,
            position: indoor_pos(hall, 10.0, -134.3, -24.0),
            radius: 1.35,
            height: 3.6,
            bounds: Some((
                owner,
                Vector3::new(7.8, -134.5, -24.0),
                Vector3::new(12.2, -134.1, -20.4),
            )),
        };

        // Attempting to slip past 1.7m west of the door's origin must block and return an approach
        // prefix stopping ~1.5m south of the door leaf face (y = -134.5).
        let blocked = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(hall, 8.3, -138.0, -24.0),
                to: indoor_pos(hall, 8.3, -130.0, -24.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[door],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            !blocked.reachable && blocked.blocked_by_door == Some(door_guid),
            "wide archway door AABB must block off-center route at x=8.3: {blocked:?}"
        );
        let last = blocked
            .waypoints
            .last()
            .expect("approach from 3.5m away should return approach prefix");
        assert!(
            last.coords.y <= -135.95,
            "approach prefix should stop >= 1.5m south of wide door leaf face (-134.5), got {last:?}"
        );

        // Standing 0.2m south of the door leaf (inside padded AABB) and walking south away succeeds.
        let escape = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(hall, 8.3, -134.7, -24.0),
                to: indoor_pos(hall, 8.3, -138.0, -24.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[door],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            escape.reachable && escape.blocked_by_door.is_none(),
            "walking away from wide door face must succeed: {escape:?}"
        );

        // From that same flush spot, trying to walk north through the door still blocks immediately.
        let flush_blocked = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(hall, 8.3, -134.7, -24.0),
                to: indoor_pos(hall, 8.3, -130.0, -24.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[door],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(!flush_blocked.reachable);
        assert_eq!(flush_blocked.blocked_by_door, Some(door_guid));
        assert!(flush_blocked.waypoints.is_empty());
    }

    #[test]
    fn indoor_path_prefers_nearby_walkable_ramp_over_high_drop_when_drops_allowed() {
        // Upper balcony at z = 3.0 overlooks a lower floor at z = 0.0 across a 3.0m drop at
        // y = 3.75 -> 4.5, while a walkable stepped descent just to the east (~11m total vs 6.6m
        // drop) reaches the lower floor without jumping. With `DROP_EDGE_PENALTY_M = 20.0`,
        // `max_drop_height = 4.0` must prefer the walkable descent over the 3.0m drop.
        let owner = Guid(0x0116_ffff);
        let room = Guid(0x0116_0100);

        let up = Vector3::new(0.0, 0.0, 1.0);
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    // Upper balcony at z = 3.0 along x in [3.0, 11.0], y in [0.5, 2.25].
                    poly_collider(
                        room,
                        vec![
                            Vector3::new(3.0, 0.5, 3.0),
                            Vector3::new(11.0, 0.5, 3.0),
                            Vector3::new(11.0, 2.25, 3.0),
                            Vector3::new(3.0, 2.25, 3.0),
                        ],
                        up,
                    ),
                    // Continuous walkable ramp along x in [8.0, 11.0], y in [2.25, 6.75].
                    poly_collider(
                        room,
                        vec![
                            Vector3::new(8.0, 2.25, 3.0),
                            Vector3::new(11.0, 2.25, 3.0),
                            Vector3::new(11.0, 6.75, 0.0),
                            Vector3::new(8.0, 6.75, 0.0),
                        ],
                        Vector3::new(0.0, 3.0, 4.5).normalize(),
                    ),
                    // Lower floor at z = 0.0 across north landing x in [3.0, 11.0], y in [6.75, 9.5].
                    poly_collider(
                        room,
                        vec![
                            Vector3::new(3.0, 6.75, 0.0),
                            Vector3::new(11.0, 6.75, 0.0),
                            Vector3::new(11.0, 9.5, 0.0),
                            Vector3::new(3.0, 9.5, 0.0),
                        ],
                        up,
                    ),
                    // Lower floor right under the west balcony edge (x in [3.0, 7.5], y in [2.25, 6.75])
                    // so jumping straight north off the 3m balcony at x = 5.0 is also valid!
                    poly_collider(
                        room,
                        vec![
                            Vector3::new(3.0, 2.25, 0.0),
                            Vector3::new(7.5, 2.25, 0.0),
                            Vector3::new(7.5, 6.75, 0.0),
                            Vector3::new(3.0, 6.75, 0.0),
                        ],
                        up,
                    ),
                ],
                vec![box_volume(
                    0x0100,
                    (2.0, 12.0),
                    (0.0, 10.5),
                    (0.0, 7.0),
                    Vec::new(),
                )],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        // Sanity check: the east ramp is genuinely walkable with zero drops.
        let grounded_only = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(room, 5.0, 1.5, 3.0),
                to: indoor_pos(room, 5.0, 7.5, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            grounded_only.reachable,
            "east ramp must be walkable grounded-only: {grounded_only:?}"
        );

        // With `max_drop_height = 4.0`, the soft 20m drop penalty must still choose the ramp.
        let res = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(room, 5.0, 1.5, 3.0),
                to: indoor_pos(room, 5.0, 7.5, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: 4.0,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            res.reachable,
            "path via walkable ramp should succeed: {res:?}"
        );
        assert!(
            res.drop_waypoint_indices.is_empty(),
            "soft drop penalty must prefer nearby walkable descent over 3m balcony drop: {res:?}"
        );
    }

    #[test]
    fn indoor_path_retries_narrow_passage_with_tighter_fallback_spacing_and_clearance() {
        // Two rooms joined by a narrow 0.86m-wide arch centered at y = 5.0 (columns at y = 4.0
        // and y = 6.0 with radius 0.57m leave clear gap y in [4.57, 5.43] = 0.86m wide!).
        // At default `clearance_radius = 0.45m` (diameter 0.90m > 0.86m), the primary pass cannot
        // squeeze through; Option A adaptive fallback retries at `(0.50m, 0.35m)` (diameter 0.70m
        // < 0.86m) and succeeds automatically!
        let owner = Guid(0x0116_ffff);
        let hall = Guid(0x0116_0100);

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    floor_disk(hall, 6.0, 5.0, 0.0, 8.0),
                    // Narrow arch jambs at x = 6.0 leaving only 0.86m clear at y = 5.0.
                    pillar(hall, 6.0, 4.0, 0.57, 4.0),
                    pillar(hall, 6.0, 6.0, 0.57, 4.0),
                    // Flanking solid walls blocking going around outside the arch.
                    pillar(hall, 6.0, 3.0, 0.7, 4.0),
                    pillar(hall, 6.0, 7.0, 0.7, 4.0),
                ],
                vec![box_volume(
                    0x0100,
                    (1.0, 11.0),
                    (2.5, 7.5),
                    (0.0, 4.0),
                    Vec::new(),
                )],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let res = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(hall, 2.5, 5.0, 0.0),
                to: indoor_pos(hall, 9.5, 5.0, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            res.reachable,
            "narrow 0.86m arch pinched at 0.45m clearance must succeed via Option A fallback: {res:?}"
        );
    }

    #[test]
    fn indoor_path_walks_ramp_across_thin_horizontal_wafer_cell_both_ways() {
        // Mirrors Tenkarrdun Foundry Entrance Cave (0xb4ee0103 -> 0xb4ee0102 -> 0xb4ee0101):
        // a 0.12m-tall horizontal transition wafer cell separates the upper hall from a smooth
        // descending ramp in the lower cell, placing waist/chest/head two portal hops above feet
        // along the top 1.55m of the ramp.
        let owner = Guid(0x0117_ffff);
        let upper = Guid(0x0117_0103);
        let lower = Guid(0x0117_0101);

        let exact_box = |selector: u16,
                         x_range: (f32, f32),
                         y_range: (f32, f32),
                         z_range: (f32, f32),
                         portals: Vec<CellCollisionPortal>| CellVolume {
            visibility: CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: false,
            },
            cell_selector: selector,
            placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            planes: vec![
                Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -x_range.0,
                },
                Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: x_range.1,
                },
                Plane {
                    normal: Vector3::new(0.0, 1.0, 0.0),
                    d: -y_range.0,
                },
                Plane {
                    normal: Vector3::new(0.0, -1.0, 0.0),
                    d: y_range.1,
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, 1.0),
                    d: -z_range.0,
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, -1.0),
                    d: z_range.1,
                },
            ],
            portals,
        };

        let horiz_portal = |z: f32, target: u16, positive_side: bool| CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: -z,
            },
            aperture_vertices: vec![
                Vector3::new(0.5, 2.0, z),
                Vector3::new(5.5, 2.0, z),
                Vector3::new(5.5, 6.0, z),
                Vector3::new(0.5, 6.0, z),
            ],
            reciprocal_visibility_vertices: None,
            positive_side,
            target: CellCollisionPortalTarget::EnvCell(target),
            outdoor_building: None,
        };

        let up = Vector3::new(0.0, 0.0, 1.0);
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    // Upper hall floor at z = 3.12 (y in [0.0, 2.5]).
                    poly_collider(
                        upper,
                        vec![
                            Vector3::new(0.5, 0.0, 3.12),
                            Vector3::new(5.5, 0.0, 3.12),
                            Vector3::new(5.5, 2.5, 3.12),
                            Vector3::new(0.5, 2.5, 3.12),
                        ],
                        up,
                    ),
                    // Continuous walkable ramp in `lower` from (y=2.5, z=3.00) down to (y=7.5, z=0.0).
                    poly_collider(
                        lower,
                        vec![
                            Vector3::new(0.5, 2.5, 3.00),
                            Vector3::new(5.5, 2.5, 3.00),
                            Vector3::new(5.5, 7.5, 0.0),
                            Vector3::new(0.5, 7.5, 0.0),
                        ],
                        Vector3::new(0.0, 3.0, 5.0).normalize(),
                    ),
                    // Lower hall floor at z = 0.0 (y in [7.5, 10.0]).
                    poly_collider(
                        lower,
                        vec![
                            Vector3::new(0.5, 7.5, 0.0),
                            Vector3::new(5.5, 7.5, 0.0),
                            Vector3::new(5.5, 10.0, 0.0),
                            Vector3::new(0.5, 10.0, 0.0),
                        ],
                        up,
                    ),
                ],
                vec![
                    // Upper cell: z in [3.12, 7.0], bottom portal into wafer 0x0102.
                    exact_box(
                        0x0103,
                        (0.5, 5.5),
                        (0.0, 6.0),
                        (3.12, 7.0),
                        vec![horiz_portal(3.12, 0x0102, false)],
                    ),
                    // Thin 0.12m transition wafer: z in [3.00, 3.12].
                    exact_box(
                        0x0102,
                        (0.5, 5.5),
                        (2.0, 6.0),
                        (3.00, 3.12),
                        vec![
                            horiz_portal(3.12, 0x0103, true),
                            horiz_portal(3.00, 0x0101, false),
                        ],
                    ),
                    // Lower ramp cell: z in [-0.5, 3.00], top portal into wafer 0x0102.
                    exact_box(
                        0x0101,
                        (0.5, 5.5),
                        (2.0, 10.0),
                        (-0.5, 3.00),
                        vec![horiz_portal(3.00, 0x0102, true)],
                    ),
                ],
            ),
        };

        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let top = indoor_pos(upper, 3.0, 1.0, 3.12);
        let bot = indoor_pos(lower, 3.0, 9.0, 0.0);

        for (label, from, to) in [("down", top, bot), ("up", bot, top)] {
            let res = scene
                .find_indoor_path(&IndoorPathRequest {
                    from,
                    to,
                    corridor_cell_ids: None,
                    avoid_cell_ids: &[],
                    avoid_positions: &[],
                    max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                    spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                    clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                    arrival_radius: 0.0,
                    blocking_doors: &[],
                    solid_obstacles: &[],
                })
                .unwrap();
            assert!(
                res.reachable && res.drop_waypoint_indices.is_empty(),
                "wafer-cell ramp traversal ({label}) must succeed smoothly without drops at defaults: {res:?}"
            );
            assert_eq!(res.failure_reason, None);
        }
    }

    #[test]
    fn indoor_path_reports_structured_failure_reasons_for_off_mesh_blocked_and_unreachable() {
        let owner = Guid(0x0118_ffff);
        let room_a = Guid(0x0118_0100);
        let room_b = Guid(0x0118_0101);
        let empty_ceiling = Guid(0x0118_0102);

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    floor_disk(room_a, 4.0, 5.0, 0.0, 4.0),
                    floor_disk(room_b, 20.0, 5.0, 0.0, 4.0),
                ],
                vec![
                    box_volume(0x0100, (0.0, 8.0), (1.0, 9.0), (0.0, 4.0), Vec::new()),
                    box_volume(0x0101, (16.0, 24.0), (1.0, 9.0), (0.0, 4.0), Vec::new()),
                    box_volume(0x0102, (0.0, 8.0), (1.0, 9.0), (6.0, 9.0), Vec::new()),
                ],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        // 1. Start in empty ceiling cell -> StartOffMesh.
        let start_off = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(empty_ceiling, 4.0, 5.0, 6.0),
                to: indoor_pos(room_a, 4.0, 5.0, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(!start_off.reachable);
        assert_eq!(
            start_off.failure_reason,
            Some(IndoorPathFailureReason::StartOffMesh)
        );

        // 2. Goal in empty ceiling cell -> GoalOffMesh.
        let goal_off = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(room_a, 4.0, 5.0, 0.0),
                to: indoor_pos(empty_ceiling, 4.0, 5.0, 6.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(!goal_off.reachable);
        assert_eq!(
            goal_off.failure_reason,
            Some(IndoorPathFailureReason::GoalOffMesh)
        );

        // 3. Disconnected room -> GoalUnreachable.
        let unreachable = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(room_a, 4.0, 5.0, 0.0),
                to: indoor_pos(room_b, 20.0, 5.0, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(!unreachable.reachable);
        assert_eq!(
            unreachable.failure_reason,
            Some(IndoorPathFailureReason::GoalUnreachable)
        );
    }

    #[test]
    fn indoor_path_walks_across_slanted_trapezoidal_portal_aligned_to_grid_seam() {
        // Models trapezoidal-section corridor tiles whose shared portal plane tilts by ~11.3 deg
        // (`outward_normal.z ≈ ±0.1961`, `y = -33.0 + 0.2 * z`), placing the floor seam on an
        // exact multiple of both default (0.75m) and fallback (0.50m) grid spacings while the
        // overhanging cell owns `foot_point` (`z + 0.05`) over the neighbor's floor polygon.
        let owner = Guid(0x0119_ffff);
        let north = Guid(0x0119_02a4);
        let south = Guid(0x0119_02a5);

        // Slanted portal plane: y = -33.0 + 0.2 * z.
        // Normal pointing south into `south`: (0, -0.9805807, +0.19611613).
        let slant_south = Vector3::new(0.0, -5.0, 1.0).normalize();
        let slant_north = slant_south * -1.0;
        let seam_pt = Vector3::new(90.0, -33.0, 0.0);
        let aperture = vec![
            Vector3::new(87.0, -33.0, 0.0),
            Vector3::new(93.0, -33.0, 0.0),
            Vector3::new(92.0, -32.0, 5.0),
            Vector3::new(88.0, -32.0, 5.0),
        ];

        let make_volume =
            |selector: u16, planes: Vec<Plane>, target: u16, positive_side: bool| CellVolume {
                visibility: CellVisibility {
                    visible_cell_selectors: Vec::new(),
                    seen_outside: false,
                },
                cell_selector: selector,
                placement: LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                planes,
                portals: vec![CellCollisionPortal {
                    plane: Plane {
                        normal: slant_south,
                        d: -slant_south.dot(&seam_pt),
                    },
                    aperture_vertices: aperture.clone(),
                    reciprocal_visibility_vertices: None,
                    positive_side,
                    target: CellCollisionPortalTarget::EnvCell(target),
                    outdoor_building: None,
                }],
            };

        let north_vol = make_volume(
            0x02a4,
            vec![
                Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -87.0,
                },
                Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: 93.0,
                },
                Plane {
                    normal: slant_north,
                    d: -slant_north.dot(&seam_pt),
                },
                Plane {
                    normal: Vector3::new(0.0, -1.0, 0.0),
                    d: -27.0,
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, 1.0),
                    d: 0.0,
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, -1.0),
                    d: 5.0,
                },
            ],
            0x02a5,
            true,
        );
        let south_vol = make_volume(
            0x02a5,
            vec![
                Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -87.0,
                },
                Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: 93.0,
                },
                Plane {
                    normal: Vector3::new(0.0, 1.0, 0.0),
                    d: 35.0,
                },
                Plane {
                    normal: slant_south,
                    d: -slant_south.dot(&seam_pt),
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, 1.0),
                    d: 0.0,
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, -1.0),
                    d: 5.0,
                },
            ],
            0x02a4,
            false,
        );

        let up = Vector3::new(0.0, 0.0, 1.0);
        // Mirror the slight non-unit authored quaternion shift (-33.000004) so the exact
        // `y = -33.0` grid row falls on `north`'s floor polygon beneath `south`'s overhang.
        let seam_y = -33.000_004_f32;
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    poly_collider(
                        north,
                        vec![
                            Vector3::new(87.0, seam_y, 0.0),
                            Vector3::new(93.0, seam_y, 0.0),
                            Vector3::new(93.0, -27.0, 0.0),
                            Vector3::new(87.0, -27.0, 0.0),
                        ],
                        up,
                    ),
                    poly_collider(
                        south,
                        vec![
                            Vector3::new(87.0, -35.0, 0.0),
                            Vector3::new(93.0, -35.0, 0.0),
                            Vector3::new(93.0, seam_y, 0.0),
                            Vector3::new(87.0, seam_y, 0.0),
                        ],
                        up,
                    ),
                ],
                vec![north_vol, south_vol],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let p_north = indoor_pos(north, 90.0, -30.0, 0.0);
        let p_south = indoor_pos(south, 90.0, -34.0, 0.0);
        for (label, from, to) in [
            ("north->south", p_north, p_south),
            ("south->north", p_south, p_north),
        ] {
            let res = scene
                .find_indoor_path(&IndoorPathRequest {
                    from,
                    to,
                    corridor_cell_ids: None,
                    avoid_cell_ids: &[],
                    avoid_positions: &[],
                    max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                    spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                    clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                    arrival_radius: 0.0,
                    blocking_doors: &[],
                    solid_obstacles: &[],
                })
                .unwrap();
            assert!(
                res.reachable,
                "slanted trapezoidal portal seam ({label}) must be traversable at default spacing: {res:?}"
            );
            assert_eq!(res.failure_reason, None);
        }
    }

    #[test]
    fn indoor_path_bridges_submillimeter_portal_seam_crack_aligned_to_grid_row() {
        // Two adjacent indoor cells meeting at `y = -15.0` (an exact multiple of both `0.75m` and
        // `0.50m` grid spacing) whose rotated floor shells leave a 60-micron floating-point crack
        // (`-15.00003` vs `-14.99997`), mirroring rotated cave-elbow EnvCells. Both crossing the
        // portal and targeting the seam `floorCenter` directly must succeed.
        let owner = Guid(0x015D_FFFF);
        let south = Guid(0x015D_0223);
        let north = Guid(0x015D_0222);

        let portal_plane = Plane {
            normal: Vector3::new(0.0, 1.0, 0.0),
            d: 15.0,
        };
        let aperture = vec![
            Vector3::new(167.5, -15.0, 6.0),
            Vector3::new(172.5, -15.0, 6.0),
            Vector3::new(172.5, -15.0, 9.75),
            Vector3::new(167.5, -15.0, 9.75),
        ];

        let mk_vol = |sel: u16, y_min: f32, y_max: f32, target: u16, pos_side: bool| CellVolume {
            visibility: CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: false,
            },
            cell_selector: sel,
            placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            planes: vec![
                Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -167.0,
                },
                Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: 173.0,
                },
                Plane {
                    normal: Vector3::new(0.0, 1.0, 0.0),
                    d: -y_min,
                },
                Plane {
                    normal: Vector3::new(0.0, -1.0, 0.0),
                    d: y_max,
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, 1.0),
                    d: -6.0,
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, -1.0),
                    d: 9.75,
                },
            ],
            portals: vec![CellCollisionPortal {
                plane: portal_plane,
                aperture_vertices: aperture.clone(),
                reciprocal_visibility_vertices: None,
                positive_side: pos_side,
                target: CellCollisionPortalTarget::EnvCell(target),
                outdoor_building: None,
            }],
        };

        let up = Vector3::new(0.0, 0.0, 1.0);
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    poly_collider(
                        south,
                        vec![
                            Vector3::new(167.0, -21.0, 6.0),
                            Vector3::new(173.0, -21.0, 6.0),
                            Vector3::new(173.0, -15.000_03, 6.0),
                            Vector3::new(167.0, -15.000_03, 6.0),
                        ],
                        up,
                    ),
                    poly_collider(
                        north,
                        vec![
                            Vector3::new(167.0, -14.999_97, 6.0),
                            Vector3::new(173.0, -14.999_97, 6.0),
                            Vector3::new(173.0, -9.0, 6.0),
                            Vector3::new(167.0, -9.0, 6.0),
                        ],
                        up,
                    ),
                ],
                vec![
                    mk_vol(0x0223, -21.0, -15.0, 0x0222, true),
                    mk_vol(0x0222, -15.0, -9.0, 0x0223, false),
                ],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        for spacing in [IndoorPathRequest::DEFAULT_SPACING_M, 0.50_f32] {
            for (label, to) in [
                ("across seam", indoor_pos(north, 170.0, -12.0, 6.0)),
                ("portal floorCenter", indoor_pos(north, 170.0, -15.0, 6.15)),
            ] {
                let res = scene
                    .find_indoor_path(&IndoorPathRequest {
                        from: indoor_pos(south, 170.0, -18.0, 6.0),
                        to,
                        corridor_cell_ids: None,
                        avoid_cell_ids: &[],
                        avoid_positions: &[],
                        max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                        spacing,
                        clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                        arrival_radius: 0.0,
                        blocking_doors: &[],
                        solid_obstacles: &[],
                    })
                    .unwrap();
                assert!(
                    res.reachable && res.failure_reason.is_none(),
                    "portal seam crack ({label}, spacing={spacing}) must be traversable: {res:?}"
                );
            }
        }
    }

    #[test]
    fn indoor_path_cell_door_cut_blocks_sealed_portal_and_routes_around_partial_door() {
        // 3-cell dungeon: side wing (0x0101) <-> vestibule (0x0102) <-> locked vault (0x0103).
        // A solid closed door spanning the sole portal between 0x0102 and 0x0103 must be caught
        // immediately via the cell-graph door-cut pre-check and return `BlockedByDoor` + approach
        // prefix without expanding the unblocked side wing; a narrow closed door leaving half of a
        // wide archway open must still allow routing around it.
        let owner = Guid(0x015d_ffff);
        let wing = Guid(0x015d_0101);
        let vestibule = Guid(0x015d_0102);
        let vault = Guid(0x015d_0103);
        let door_guid = Guid(0x7015_d00d);

        let mk_portal = |y: f32, target: u16, pos_side: bool| CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 1.0, 0.0),
                d: -y,
            },
            aperture_vertices: vec![
                Vector3::new(0.0, y, 0.0),
                Vector3::new(6.0, y, 0.0),
                Vector3::new(6.0, y, 4.0),
                Vector3::new(0.0, y, 4.0),
            ],
            reciprocal_visibility_vertices: None,
            positive_side: pos_side,
            target: CellCollisionPortalTarget::EnvCell(target),
            outdoor_building: None,
        };

        let up = Vector3::new(0.0, 0.0, 1.0);
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    poly_collider(
                        wing,
                        vec![
                            Vector3::new(0.0, -12.0, 0.0),
                            Vector3::new(6.0, -12.0, 0.0),
                            Vector3::new(6.0, 0.0, 0.0),
                            Vector3::new(0.0, 0.0, 0.0),
                        ],
                        up,
                    ),
                    poly_collider(
                        vestibule,
                        vec![
                            Vector3::new(0.0, 0.0, 0.0),
                            Vector3::new(6.0, 0.0, 0.0),
                            Vector3::new(6.0, 8.0, 0.0),
                            Vector3::new(0.0, 8.0, 0.0),
                        ],
                        up,
                    ),
                    poly_collider(
                        vault,
                        vec![
                            Vector3::new(0.0, 8.0, 0.0),
                            Vector3::new(6.0, 8.0, 0.0),
                            Vector3::new(6.0, 16.0, 0.0),
                            Vector3::new(0.0, 16.0, 0.0),
                        ],
                        up,
                    ),
                ],
                vec![
                    box_volume(
                        0x0101,
                        (0.0, 6.0),
                        (-12.0, 0.0),
                        (0.0, 4.0),
                        vec![mk_portal(0.0, 0x0102, true)],
                    ),
                    box_volume(
                        0x0102,
                        (0.0, 6.0),
                        (0.0, 8.0),
                        (0.0, 4.0),
                        vec![mk_portal(0.0, 0x0101, false), mk_portal(8.0, 0x0103, true)],
                    ),
                    box_volume(
                        0x0103,
                        (0.0, 6.0),
                        (8.0, 16.0),
                        (0.0, 4.0),
                        vec![mk_portal(8.0, 0x0102, false)],
                    ),
                ],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        // 1. Full-width closed door sealing the y=8.0 portal: fast door-cut skips straight to
        //    Pass 2 and returns `BlockedByDoor` + an approach prefix stopping ~1.5m before y=8.0.
        let sealing_door = PathDoorObstacle {
            guid: door_guid,
            position: indoor_pos(vestibule, 3.0, 8.0, 0.0),
            radius: 1.35,
            height: 3.6,
            bounds: Some((
                owner,
                Vector3::new(0.0, 7.8, 0.0),
                Vector3::new(6.0, 8.2, 3.6),
            )),
        };
        let blocked = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(vestibule, 3.0, 2.0, 0.0),
                to: indoor_pos(vault, 3.0, 12.0, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[sealing_door],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(!blocked.reachable);
        assert_eq!(
            blocked.failure_reason,
            Some(IndoorPathFailureReason::BlockedByDoor)
        );
        assert_eq!(blocked.blocked_by_door, Some(door_guid));
        assert!(
            !blocked.waypoints.is_empty(),
            "approach prefix before sealed door should be non-empty"
        );
        assert!(
            blocked.waypoints.last().unwrap().coords.y <= 6.6,
            "approach prefix should stop ~1.5m south of door at y=8.0, got {:?}",
            blocked.waypoints.last()
        );

        // 2. Partial door occupying only the west half of the 6m archway: portal is NOT sealed,
        //    so Pass 1 routes cleanly through the open east half.
        let partial_door = PathDoorObstacle {
            guid: door_guid,
            position: indoor_pos(vestibule, 1.0, 8.0, 0.0),
            radius: 0.9,
            height: 3.6,
            bounds: Some((
                owner,
                Vector3::new(0.0, 7.8, 0.0),
                Vector3::new(2.0, 8.2, 3.6),
            )),
        };
        let detour = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(vestibule, 3.0, 2.0, 0.0),
                to: indoor_pos(vault, 3.0, 12.0, 0.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[partial_door],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            detour.reachable && detour.blocked_by_door.is_none(),
            "partial archway obstruction must still find open detour: {detour:?}"
        );
    }

    #[test]
    fn indoor_path_traverses_multi_cell_floorless_drop_shaft() {
        // Mirrors Mountain Cavern (0x015D) doorway (z=12) -> stacked floorless air shaft cells
        // (shaft_top z=12..16 -> shaft_mid z=6..12 -> pit_floor z=0..6). With `max_drop_height=15`,
        // `indoor-path` must walk to the doorway lip and drop directly onto the floor 12m below.
        let owner = Guid(0x015d_ffff);
        let doorway = Guid(0x015d_025f);
        let shaft_top = Guid(0x015d_0261);
        let shaft_mid = Guid(0x015d_0249);
        let pit_floor = Guid(0x015d_0248);

        let mk_vert = |y: f32, z0: f32, z1: f32, target: u16, pos_side: bool| CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 1.0, 0.0),
                d: -y,
            },
            aperture_vertices: vec![
                Vector3::new(0.0, y, z0),
                Vector3::new(6.0, y, z0),
                Vector3::new(6.0, y, z1),
                Vector3::new(0.0, y, z1),
            ],
            reciprocal_visibility_vertices: None,
            positive_side: pos_side,
            target: CellCollisionPortalTarget::EnvCell(target),
            outdoor_building: None,
        };
        let mk_horiz = |z: f32, target: u16, pos_side: bool| CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: -z,
            },
            aperture_vertices: vec![
                Vector3::new(0.0, 6.0, z),
                Vector3::new(6.0, 6.0, z),
                Vector3::new(6.0, 12.0, z),
                Vector3::new(0.0, 12.0, z),
            ],
            reciprocal_visibility_vertices: None,
            positive_side: pos_side,
            target: CellCollisionPortalTarget::EnvCell(target),
            outdoor_building: None,
        };

        let up = Vector3::new(0.0, 0.0, 1.0);
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    poly_collider(
                        doorway,
                        vec![
                            Vector3::new(0.0, 0.0, 12.0),
                            Vector3::new(6.0, 0.0, 12.0),
                            Vector3::new(6.0, 6.0, 12.0),
                            Vector3::new(0.0, 6.0, 12.0),
                        ],
                        up,
                    ),
                    poly_collider(
                        pit_floor,
                        vec![
                            Vector3::new(0.0, 6.0, 0.0),
                            Vector3::new(6.0, 6.0, 0.0),
                            Vector3::new(6.0, 12.0, 0.0),
                            Vector3::new(0.0, 12.0, 0.0),
                        ],
                        up,
                    ),
                ],
                vec![
                    box_volume(
                        0x025f,
                        (0.0, 6.0),
                        (0.0, 6.0),
                        (12.0, 16.0),
                        vec![mk_vert(6.0, 12.0, 16.0, 0x0261, true)],
                    ),
                    box_volume(
                        0x0261,
                        (0.0, 6.0),
                        (6.0, 12.0),
                        (12.0, 16.0),
                        vec![
                            mk_vert(6.0, 12.0, 16.0, 0x025f, false),
                            mk_horiz(12.0, 0x0249, false),
                        ],
                    ),
                    box_volume(
                        0x0249,
                        (0.0, 6.0),
                        (6.0, 12.0),
                        (6.0, 12.0),
                        vec![mk_horiz(12.0, 0x0261, true), mk_horiz(6.0, 0x0248, false)],
                    ),
                    box_volume(
                        0x0248,
                        (0.0, 6.0),
                        (6.0, 12.0),
                        (0.0, 6.0),
                        vec![mk_horiz(6.0, 0x0249, true)],
                    ),
                ],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let res = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(doorway, 3.0, 2.0, 12.0),
                to: indoor_pos(pit_floor, 3.0, 9.0, 0.0),
                corridor_cell_ids: Some(&[doorway, shaft_top, shaft_mid, pit_floor]),
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: 15.0,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            res.reachable && !res.drop_waypoint_indices.is_empty(),
            "multi-cell stacked drop shaft should be traversable when max_drop_height allows: {res:?}"
        );
    }

    #[test]
    fn indoor_path_climbs_walkable_curb_into_staircase_on_primary_grid() {
        // Reproduces the Frore (0x0138) bridge-to-staircase threshold: a flat floor meets a
        // vertical 0.47m step riser at y = 4.75 followed by a 0.40-slope staircase. At the
        // default 0.75m grid, the lattice sample at y = 4.50 sits 0.25m (< 0.45m clearance)
        // before the riser, and the step to y = 5.25 combines the 0.47m curb with 0.20m of
        // staircase slope (+0.67m total). Both must succeed on the primary 0.75m pass without
        // falling back to the 0.50m retry.
        let owner = Guid(0x0138_ffff);
        let bridge = Guid(0x0138_031c);
        let stairs = Guid(0x0138_0462);
        let riser_y = 4.75_f32;
        let curb_z = 0.47_f32;
        let ramp_slope = 0.40_f32;
        let top_y = 9.75_f32;
        let top_z = curb_z + (top_y - riser_y) * ramp_slope;
        let ramp_normal = Vector3::new(0.0, -ramp_slope, 1.0).normalize();
        let up = Vector3::new(0.0, 0.0, 1.0);
        let south = Vector3::new(0.0, -1.0, 0.0);

        let portal = |target: u16, pos_side: bool| CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 1.0, 0.0),
                d: -riser_y,
            },
            aperture_vertices: vec![
                Vector3::new(0.0, riser_y, 0.0),
                Vector3::new(6.0, riser_y, 0.0),
                Vector3::new(6.0, riser_y, 6.0),
                Vector3::new(0.0, riser_y, 6.0),
            ],
            reciprocal_visibility_vertices: None,
            positive_side: pos_side,
            target: CellCollisionPortalTarget::EnvCell(target),
            outdoor_building: None,
        };

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    poly_collider(
                        bridge,
                        vec![
                            Vector3::new(0.0, 0.0, 0.0),
                            Vector3::new(6.0, 0.0, 0.0),
                            Vector3::new(6.0, riser_y, 0.0),
                            Vector3::new(0.0, riser_y, 0.0),
                        ],
                        up,
                    ),
                    // Vertical 0.47m stair riser right at the cell seam.
                    poly_collider(
                        stairs,
                        vec![
                            Vector3::new(0.0, riser_y, 0.0),
                            Vector3::new(6.0, riser_y, 0.0),
                            Vector3::new(6.0, riser_y, curb_z),
                            Vector3::new(0.0, riser_y, curb_z),
                        ],
                        south,
                    ),
                    // Ascending staircase ramp starting at (riser_y, curb_z).
                    poly_collider(
                        stairs,
                        vec![
                            Vector3::new(0.0, riser_y, curb_z),
                            Vector3::new(6.0, riser_y, curb_z),
                            Vector3::new(6.0, top_y, top_z),
                            Vector3::new(0.0, top_y, top_z),
                        ],
                        ramp_normal,
                    ),
                ],
                vec![
                    box_volume(
                        0x031c,
                        (0.0, 6.0),
                        (0.0, riser_y),
                        (-0.5, 6.0),
                        vec![portal(0x0462, true)],
                    ),
                    box_volume(
                        0x0462,
                        (0.0, 6.0),
                        (riser_y, top_y),
                        (-0.5, 6.0),
                        vec![portal(0x031c, false)],
                    ),
                ],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let req = IndoorPathRequest {
            from: indoor_pos(bridge, 3.0, 1.5, 0.0),
            to: indoor_pos(stairs, 3.0, 8.25, curb_z + (8.25 - riser_y) * ramp_slope),
            corridor_cell_ids: Some(&[bridge, stairs]),
            avoid_cell_ids: &[],
            avoid_positions: &[],
            max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
            spacing: IndoorPathRequest::DEFAULT_SPACING_M,
            clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
            arrival_radius: 0.0,
            blocking_doors: &[],
            solid_obstacles: &[],
        };
        // Call `find_indoor_path_once` directly to guarantee the primary 0.75m pass succeeds
        // without relying on the 0.50m fallback.
        let res = scene.find_indoor_path_once(&req).unwrap();
        assert!(
            res.reachable,
            "0.47m curb into staircase must be traversable on the primary 0.75m grid: {res:?}"
        );
    }

    #[test]
    fn indoor_path_routes_around_non_target_portal_hazard_and_enters_target_portal() {
        // Mirrors Town Network wing: a 24m x 12m hall with a non-target portal along the north
        // wall at (12, 10) and the intended target portal at (4, 10). Routing from (20, 10) to
        // the target portal at (4, 10) must swing south around the non-target portal's 2.4m
        // hazard circle (including during string-pulling!) while still entering the target portal.
        let owner = Guid(0x0007_ffff);
        let hall = Guid(0x0007_010d);
        let up = Vector3::new(0.0, 0.0, 1.0);
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![poly_collider(
                    hall,
                    vec![
                        Vector3::new(0.0, 0.0, 0.0),
                        Vector3::new(24.0, 0.0, 0.0),
                        Vector3::new(24.0, 12.0, 0.0),
                        Vector3::new(0.0, 12.0, 0.0),
                    ],
                    up,
                )],
                vec![box_volume(
                    0x010d,
                    (0.0, 24.0),
                    (0.0, 12.0),
                    (-0.5, 6.0),
                    vec![],
                )],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let non_target_portal = indoor_pos(hall, 12.0, 10.0, 0.0);
        let target_portal = indoor_pos(hall, 4.0, 10.0, 0.0);
        let hazards = [(non_target_portal, 2.4_f32), (target_portal, 2.4_f32)];
        let res = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(hall, 20.0, 10.0, 0.0),
                to: target_portal,
                corridor_cell_ids: Some(&[hall]),
                avoid_cell_ids: &[],
                avoid_positions: &hazards,
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            res.reachable,
            "route around non-target portal must succeed: {res:?}"
        );
        assert!(res.blocked_by_door.is_none());
        assert!(
            res.waypoints.len() >= 3,
            "string-pulling must not collapse route straight through non-target portal: {:?}",
            res.waypoints
        );
        // Verify every waypoint-to-waypoint chord stays outside the non-target portal's 2.4m circle.
        let mut pts = vec![Vector3::new(20.0, 10.0, 0.0)];
        pts.extend(res.waypoints.iter().map(|w| w.coords));
        for pair in pts.windows(2) {
            assert!(
                !segment_enters_circle_2d(
                    pair[0].x,
                    pair[0].y,
                    pair[1].x,
                    pair[1].y,
                    non_target_portal.coords.x,
                    non_target_portal.coords.y,
                    2.35,
                ),
                "segment {:?} -> {:?} clipped non-target portal at {:?}",
                pair[0],
                pair[1],
                non_target_portal.coords
            );
        }
    }

    #[test]
    fn indoor_path_routes_around_solid_prop_and_supports_arrival_radius() {
        let owner = Guid(0x00a5_ffff);
        let hall = Guid(0x00a5_010d);
        let up = Vector3::new(0.0, 0.0, 1.0);
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![poly_collider(
                    hall,
                    vec![
                        Vector3::new(0.0, 0.0, 0.0),
                        Vector3::new(24.0, 0.0, 0.0),
                        Vector3::new(24.0, 12.0, 0.0),
                        Vector3::new(0.0, 12.0, 0.0),
                    ],
                    up,
                )],
                vec![box_volume(
                    0x010d,
                    (0.0, 24.0),
                    (0.0, 12.0),
                    (-0.5, 6.0),
                    vec![],
                )],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let statue_pos = indoor_pos(hall, 12.0, 6.0, 0.0);
        let statue = PathSolidObstacle {
            position: statue_pos,
            radius: 0.7,
            height: 2.2,
            bounds: Some((
                owner,
                Vector3::new(11.3, 5.3, 0.0),
                Vector3::new(12.7, 6.7, 2.2),
            )),
        };
        // An overhead solid obstacle at z=6.0 must not block the z=0.0 hallway below it.
        let upper_floor_prop = PathSolidObstacle {
            position: indoor_pos(hall, 6.0, 6.0, 6.0),
            radius: 1.5,
            height: 2.0,
            bounds: Some((
                owner,
                Vector3::new(4.5, 4.5, 6.0),
                Vector3::new(7.5, 7.5, 8.0),
            )),
        };

        let res = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(hall, 3.0, 6.0, 0.0),
                to: indoor_pos(hall, 21.0, 6.0, 0.0),
                corridor_cell_ids: Some(&[hall]),
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[statue, upper_floor_prop],
            })
            .unwrap();
        assert!(
            res.reachable,
            "route should detour around solid statue: {res:?}"
        );
        assert!(res.blocked_by_door.is_none());
        assert!(
            res.waypoints.len() >= 2,
            "string-pulling must not collapse across solid statue: {:?}",
            res.waypoints
        );

        let anchored = AnchoredObstacleVolume::from_solid(&statue, owner, true).unwrap();
        let mut pts = vec![Vector3::new(3.0, 6.0, 0.0)];
        pts.extend(res.waypoints.iter().map(|w| w.coords));
        for pair in pts.windows(2) {
            assert!(
                !solid_obstacle_blocks_segment(
                    &[anchored],
                    pair[0],
                    pair[1],
                    IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                    STANDING_HEADROOM_M,
                ),
                "indoor segment {:?} -> {:?} clipped solid statue AABB",
                pair[0],
                pair[1]
            );
        }

        // Targeting the center of the solid statue with `arrival_radius = 2.5` should land on the
        // approach side (x < 12.0) outside the statue's clearance without reporting `GoalOffMesh`.
        let approach = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(hall, 3.0, 6.0, 0.0),
                to: statue_pos,
                corridor_cell_ids: Some(&[hall]),
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 2.5,
                blocking_doors: &[],
                solid_obstacles: &[statue],
            })
            .unwrap();
        assert!(
            approach.reachable,
            "indoor arrival_radius should reach solid statue cleanly: {approach:?}"
        );
        let final_wp = approach.waypoints.last().unwrap().coords;
        let dist = (final_wp.x - statue_pos.coords.x).hypot(final_wp.y - statue_pos.coords.y);
        assert!(
            dist <= 2.55,
            "final indoor waypoint {final_wp:?} should lie within arrival_radius=2.5 (dist={dist:.2})"
        );
        assert!(
            final_wp.x < statue_pos.coords.x,
            "arrival_radius should stop on the approach side (x < 12.0), got {final_wp:?}"
        );
        assert!(
            !point_hits_solid_obstacle(
                &[anchored],
                final_wp,
                IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                STANDING_HEADROOM_M,
            ),
            "final indoor approach waypoint {final_wp:?} must not overlap statue clearance"
        );

        // When a closed door separates `start` from `statue_pos` within `arrival_radius`,
        // `indoor-path` must NOT falsely succeed on the near side of the door — it must report
        // `BlockedByDoor` with the blocking door GUID.
        let door_guid = Guid(0x7000_0099);
        let door = PathDoorObstacle {
            guid: door_guid,
            position: indoor_pos(hall, 10.5, 6.0, 0.0),
            radius: 1.35,
            height: 3.6,
            bounds: Some((
                owner,
                Vector3::new(10.3, 0.0, 0.0),
                Vector3::new(10.7, 12.0, 3.6),
            )),
        };
        let blocked = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(hall, 3.0, 6.0, 0.0),
                to: statue_pos,
                corridor_cell_ids: Some(&[hall]),
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 2.5,
                blocking_doors: &[door],
                solid_obstacles: &[statue],
            })
            .unwrap();
        assert!(
            !blocked.reachable
                && blocked.blocked_by_door == Some(door_guid)
                && blocked.failure_reason == Some(IndoorPathFailureReason::BlockedByDoor),
            "closed door inside indoor arrival_radius must report BlockedByDoor: {blocked:?}"
        );
    }

    #[test]
    fn indoor_path_portal_soft_halo_keeps_wide_hall_centered_and_allows_narrow_corridor() {
        let owner = Guid(0x0007_ffff);
        let hall = Guid(0x0007_0113);
        let up = Vector3::new(0.0, 0.0, 1.0);
        let rect_scene = |w: f32, h: f32| {
            let mut scene = CollisionScene::new();
            scene
                .insert(LandblockCollisionAsset {
                    landblock_id: owner.0,
                    terrain: TerrainCollisionSurface::empty(),
                    static_geometry: LandblockColliders::new(
                        vec![poly_collider(
                            hall,
                            vec![
                                Vector3::new(0.0, 0.0, 0.0),
                                Vector3::new(w, 0.0, 0.0),
                                Vector3::new(w, h, 0.0),
                                Vector3::new(0.0, h, 0.0),
                            ],
                            up,
                        )],
                        vec![box_volume(0x0113, (0.0, w), (0.0, h), (-0.5, 6.0), vec![])],
                    ),
                })
                .unwrap();
            scene
        };

        // 1. Wide Town Network hall (24m x 20m): non-target portal at (12, 18) with radius=3.36m
        //    (hard = 3.81m, soft halo = 5.31m) and target portal at (4, 18). With arrival_radius=2.5,
        //    both A* and string-pulling must stay outside the soft halo (> 5.0m clearance).
        let wide_scene = rect_scene(24.0, 20.0);

        let non_target = indoor_pos(hall, 12.0, 18.0, 0.0);
        let target = indoor_pos(hall, 4.0, 18.0, 0.0);
        let hazards = [(non_target, 3.36_f32), (target, 3.36_f32)];
        let from = indoor_pos(hall, 20.0, 12.0, 0.0);
        let wide_res = wide_scene
            .find_indoor_path(&IndoorPathRequest {
                from,
                to: target,
                corridor_cell_ids: Some(&[hall]),
                avoid_cell_ids: &[],
                avoid_positions: &hazards,
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 2.5,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            wide_res.reachable,
            "wide hall route must succeed: {wide_res:?}"
        );
        let mut pts = vec![from.coords];
        pts.extend(wide_res.waypoints.iter().map(|w| w.coords));
        let expected_soft_r =
            3.36 + IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M + SOFT_AVOID_CLEARANCE_EXTRA_M
                - 0.05;
        for pair in pts.windows(2) {
            assert!(
                !segment_enters_circle_2d(
                    pair[0].x,
                    pair[0].y,
                    pair[1].x,
                    pair[1].y,
                    non_target.coords.x,
                    non_target.coords.y,
                    expected_soft_r,
                ),
                "wide hall segment {:?} -> {:?} intruded into soft portal halo (r={expected_soft_r:.2}): {:?}",
                pair[0],
                pair[1],
                wide_res.waypoints
            );
        }

        // 2. Narrow 24m x 6m corridor: non-target portal at (12, 5.5) with radius=3.0m (hard=3.45m,
        //    soft=4.95m). The passable lane at y=1.0..2.0 sits inside the soft halo (3.5..4.5m from
        //    portal) — routing must still succeed cleanly while respecting the 3.45m hard radius.
        let narrow_scene = rect_scene(24.0, 6.0);
        let narrow_portal = indoor_pos(hall, 12.0, 5.5, 0.0);
        let narrow_from = indoor_pos(hall, 20.0, 1.5, 0.0);
        let narrow_to = indoor_pos(hall, 4.0, 1.5, 0.0);
        let narrow_res = narrow_scene
            .find_indoor_path(&IndoorPathRequest {
                from: narrow_from,
                to: narrow_to,
                corridor_cell_ids: Some(&[hall]),
                avoid_cell_ids: &[],
                avoid_positions: &[(narrow_portal, 3.0_f32)],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            narrow_res.reachable,
            "narrow corridor inside soft halo must remain reachable: {narrow_res:?}"
        );
        let mut npts = vec![narrow_from.coords];
        npts.extend(narrow_res.waypoints.iter().map(|w| w.coords));
        let expected_hard_r = 3.0 + IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M - 0.05;
        for pair in npts.windows(2) {
            assert!(
                !segment_enters_circle_2d(
                    pair[0].x,
                    pair[0].y,
                    pair[1].x,
                    pair[1].y,
                    narrow_portal.coords.x,
                    narrow_portal.coords.y,
                    expected_hard_r,
                ),
                "narrow corridor segment {:?} -> {:?} violated hard portal radius {expected_hard_r:.2}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn indoor_path_rejects_sheer_bench_with_beveled_top_and_routes_around() {
        // Mirrors Town Network 0x0007011D decorative bench: 0.65m sheer vertical base topped by
        // a short beveled cushion (z = 0.65 -> 0.81). Grounded pathfinding must route around it
        // on the z = 0 floor rather than stepping +0.76m onto the beveled cushion.
        let owner = Guid(0x0007_ffff);
        let room = Guid(0x0007_011d);
        let up = Vector3::new(0.0, 0.0, 1.0);
        let diag = std::f32::consts::FRAC_1_SQRT_2;
        let bevel_east_n = Vector3::new(diag, 0.0, diag);
        let bevel_west_n = Vector3::new(-diag, 0.0, diag);
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    poly_collider(
                        room,
                        vec![
                            Vector3::new(0.0, 0.0, 0.0),
                            Vector3::new(12.0, 0.0, 0.0),
                            Vector3::new(12.0, 10.0, 0.0),
                            Vector3::new(0.0, 10.0, 0.0),
                        ],
                        up,
                    ),
                    // Bench flat top at z = 0.81 spanning x = [5.4..6.6], y = [4.2..5.8].
                    poly_collider(
                        room,
                        vec![
                            Vector3::new(5.4, 4.2, 0.81),
                            Vector3::new(6.6, 4.2, 0.81),
                            Vector3::new(6.6, 5.8, 0.81),
                            Vector3::new(5.4, 5.8, 0.81),
                        ],
                        up,
                    ),
                    // East beveled edge rising 0.65 -> 0.81 across x = [6.6..6.76] above a 0.65m sheer base.
                    poly_collider(
                        room,
                        vec![
                            Vector3::new(6.6, 4.2, 0.81),
                            Vector3::new(6.76, 4.2, 0.65),
                            Vector3::new(6.76, 5.8, 0.65),
                            Vector3::new(6.6, 5.8, 0.81),
                        ],
                        bevel_east_n,
                    ),
                    // West beveled edge rising 0.65 -> 0.81 across x = [5.24..5.4].
                    poly_collider(
                        room,
                        vec![
                            Vector3::new(5.24, 4.2, 0.65),
                            Vector3::new(5.4, 4.2, 0.81),
                            Vector3::new(5.4, 5.8, 0.81),
                            Vector3::new(5.24, 5.8, 0.65),
                        ],
                        bevel_west_n,
                    ),
                ],
                vec![box_volume(
                    0x011d,
                    (0.0, 12.0),
                    (0.0, 10.0),
                    (-0.5, 6.0),
                    vec![],
                )],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let res = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(room, 9.0, 5.0, 0.0),
                to: indoor_pos(room, 3.0, 5.0, 0.0),
                corridor_cell_ids: Some(&[room]),
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(res.reachable, "path around bench must succeed: {res:?}");
        for wp in &res.waypoints {
            assert!(
                wp.coords.z < 0.2,
                "path must route around 0.81m sheer-base bench instead of climbing onto it: {:?}",
                res.waypoints
            );
        }
    }

    #[test]
    fn indoor_path_targeting_closed_door_with_arrival_radius_reaches_approach_side() {
        let owner = Guid(0x015e_ffff);
        let cell_a = Guid(0x015e_0100);
        let cell_b = Guid(0x015e_0101);
        let door_guid = Guid(0x7015_e06d);
        let up = Vector3::new(0.0, 0.0, 1.0);
        let portal_verts = vec![
            Vector3::new(6.0, 3.0, 0.0),
            Vector3::new(6.0, 7.0, 0.0),
            Vector3::new(6.0, 7.0, 4.0),
            Vector3::new(6.0, 3.0, 4.0),
        ];
        let a_to_b = CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(1.0, 0.0, 0.0),
                d: -6.0,
            },
            aperture_vertices: portal_verts.clone(),
            reciprocal_visibility_vertices: None,
            positive_side: true,
            target: CellCollisionPortalTarget::EnvCell(0x0101),
            outdoor_building: None,
        };
        let b_to_a = CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(-1.0, 0.0, 0.0),
                d: 6.0,
            },
            aperture_vertices: portal_verts,
            reciprocal_visibility_vertices: None,
            positive_side: true,
            target: CellCollisionPortalTarget::EnvCell(0x0100),
            outdoor_building: None,
        };
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    poly_collider(
                        cell_a,
                        vec![
                            Vector3::new(0.0, 3.0, 0.0),
                            Vector3::new(6.0, 3.0, 0.0),
                            Vector3::new(6.0, 7.0, 0.0),
                            Vector3::new(0.0, 7.0, 0.0),
                        ],
                        up,
                    ),
                    poly_collider(
                        cell_b,
                        vec![
                            Vector3::new(6.0, 3.0, 0.0),
                            Vector3::new(12.0, 3.0, 0.0),
                            Vector3::new(12.0, 7.0, 0.0),
                            Vector3::new(6.0, 7.0, 0.0),
                        ],
                        up,
                    ),
                ],
                vec![
                    box_volume(0x0100, (0.0, 6.0), (3.0, 7.0), (-0.5, 5.0), vec![a_to_b]),
                    box_volume(0x0101, (6.0, 12.0), (3.0, 7.0), (-0.5, 5.0), vec![b_to_a]),
                ],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        // Door sits right on the sealed doorway inside cell_b, spanning the full portal aperture.
        let door = PathDoorObstacle {
            guid: door_guid,
            position: indoor_pos(cell_b, 6.05, 5.0, 0.0),
            radius: 1.35,
            height: 3.6,
            bounds: Some((
                owner,
                Vector3::new(5.8, 2.8, 0.0),
                Vector3::new(6.3, 7.2, 3.8),
            )),
        };

        let path = |from, to| {
            scene
                .find_indoor_path(&IndoorPathRequest {
                    from,
                    to,
                    corridor_cell_ids: None,
                    avoid_cell_ids: &[],
                    avoid_positions: &[],
                    max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                    spacing: IndoorPathRequest::DEFAULT_SPACING_M,
                    clearance_radius: IndoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                    arrival_radius: 2.5,
                    blocking_doors: &[door],
                    solid_obstacles: &[],
                })
                .unwrap()
        };

        // 1. Targeting the closed door entity itself with arrival_radius > 0 walks up to the
        //    reachable approach side instead of failing with GoalOffMesh.
        let approach = path(indoor_pos(cell_a, 1.5, 5.0, 0.0), door.position);
        assert!(
            approach.reachable,
            "targeting a closed door with arrival_radius > 0 must succeed: {approach:?}"
        );
        assert_eq!(approach.blocked_by_door, None);
        let last = approach.waypoints.last().unwrap();
        assert_eq!(last.landblock_id, cell_a);
        assert!(
            last.coords.x < 5.5,
            "arrival node must stand clear on the approach side of the door, got {last:?}"
        );
        assert!(
            (last.coords.x - door.position.coords.x).hypot(last.coords.y - door.position.coords.y)
                <= 2.5 + 1e-3,
            "arrival node must be within arrival_radius of the door, got {last:?}"
        );

        // 2. Starting already within arrival_radius on the approach side succeeds at 0 distance.
        let already_there = path(indoor_pos(cell_a, 4.5, 5.0, 0.0), door.position);
        assert!(already_there.reachable);
        assert_eq!(already_there.total_distance, 0.0);

        // 3. Targeting a point behind the closed door still reports BlockedByDoor.
        let behind = path(
            indoor_pos(cell_a, 1.5, 5.0, 0.0),
            indoor_pos(cell_b, 10.0, 5.0, 0.0),
        );
        assert!(!behind.reachable);
        assert_eq!(behind.blocked_by_door, Some(door_guid));
    }

    #[test]
    fn indoor_path_climbs_ramp_into_thin_outdoor_rooftop_hatch_and_rejects_capped_roof() {
        // Mirrors a tower stairwell (`cell_lower`, z in [0, 3.0]) climbing continuously into a
        // 0.4m-thick horizontal rooftop hatch (`cell_hatch`, z in [3.0, 3.4]) whose top portal
        // opens to `Outdoor`: head/chest/waist rise cleanly through the outdoor hatch.
        use holtburger_content::{TerrainCellDiagonals, TerrainCollisionGrid};

        let owner = Guid(0x5B9C_FFFF);
        let cell_lower = Guid(0x5B9C_0104);
        let cell_hatch = Guid(0x5B9C_0107);
        let up = Vector3::new(0.0, 0.0, 1.0);
        let down = Vector3::new(0.0, 0.0, -1.0);
        // Ramp rises 3.2m across 6.4m in X (slope 0.5 -> normal.z = 2 / sqrt(5) ≈ 0.894).
        let ramp_normal = Vector3::new(-1.0, 0.0, 2.0).normalize();

        let heights = vec![0.0_f32; 81];
        let samples = vec![0_u16; 81];
        let diagonals = TerrainCellDiagonals::for_landblock(owner.0);
        let flat_terrain = TerrainCollisionSurface::from_grid(TerrainCollisionGrid {
            grid_size: 9,
            tile_size: 24.0,
            heights: &heights,
            terrain_samples: &samples,
            cell_diagonals: &diagonals,
        })
        .unwrap();

        let lower_floor = poly_collider(
            cell_lower,
            vec![
                Vector3::new(0.0, 2.0, 0.0),
                Vector3::new(2.0, 2.0, 0.0),
                Vector3::new(2.0, 6.0, 0.0),
                Vector3::new(0.0, 6.0, 0.0),
            ],
            up,
        );
        let lower_ramp = poly_collider(
            cell_lower,
            vec![
                Vector3::new(2.0, 2.0, 0.0),
                Vector3::new(8.0, 2.0, 3.0),
                Vector3::new(8.0, 6.0, 3.0),
                Vector3::new(2.0, 6.0, 0.0),
            ],
            ramp_normal,
        );
        let hatch_ramp = poly_collider(
            cell_hatch,
            vec![
                Vector3::new(8.0, 2.0, 3.0),
                Vector3::new(8.4, 2.0, 3.2),
                Vector3::new(8.4, 6.0, 3.2),
                Vector3::new(8.0, 6.0, 3.0),
            ],
            ramp_normal,
        );
        let hatch_landing = poly_collider(
            cell_hatch,
            vec![
                Vector3::new(8.4, 2.0, 3.2),
                Vector3::new(10.0, 2.0, 3.2),
                Vector3::new(10.0, 6.0, 3.2),
                Vector3::new(8.4, 6.0, 3.2),
            ],
            up,
        );

        let seam_verts = vec![
            Vector3::new(4.0, 2.0, 3.0),
            Vector3::new(10.0, 2.0, 3.0),
            Vector3::new(10.0, 6.0, 3.0),
            Vector3::new(4.0, 6.0, 3.0),
        ];
        let lower_to_hatch = CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 0.0, -1.0),
                d: 3.0,
            },
            aperture_vertices: seam_verts.clone(),
            reciprocal_visibility_vertices: None,
            positive_side: false,
            target: CellCollisionPortalTarget::EnvCell(0x0107),
            outdoor_building: None,
        };
        let hatch_to_lower = CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: -3.0,
            },
            aperture_vertices: seam_verts,
            reciprocal_visibility_vertices: None,
            positive_side: false,
            target: CellCollisionPortalTarget::EnvCell(0x0104),
            outdoor_building: None,
        };
        let hatch_to_outdoor = CellCollisionPortal {
            plane: Plane {
                normal: Vector3::new(0.0, 0.0, -1.0),
                d: 3.4,
            },
            aperture_vertices: vec![
                Vector3::new(4.0, 2.0, 3.4),
                Vector3::new(10.0, 2.0, 3.4),
                Vector3::new(10.0, 6.0, 3.4),
                Vector3::new(4.0, 6.0, 3.4),
            ],
            reciprocal_visibility_vertices: None,
            positive_side: false,
            target: CellCollisionPortalTarget::Outdoor,
            outdoor_building: Some(holtburger_content::OutdoorBuildingTransit {
                building_index: 0,
                building_origin: Vector3::new(7.0, 4.0, 0.0),
            }),
        };

        let mut open_scene = CollisionScene::new();
        open_scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain.clone(),
                static_geometry: LandblockColliders::new(
                    vec![
                        lower_floor.clone(),
                        lower_ramp.clone(),
                        hatch_ramp.clone(),
                        hatch_landing.clone(),
                    ],
                    vec![
                        box_volume(
                            0x0104,
                            (0.0, 10.0),
                            (2.0, 6.0),
                            (0.0, 3.0),
                            vec![lower_to_hatch.clone()],
                        ),
                        box_volume(
                            0x0107,
                            (4.0, 10.0),
                            (2.0, 6.0),
                            (3.5, 3.4),
                            vec![hatch_to_lower.clone(), hatch_to_outdoor],
                        ),
                    ],
                ),
            })
            .unwrap();

        let climbed = open_scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(cell_lower, 1.0, 4.0, 0.0),
                to: indoor_pos(cell_hatch, 9.0, 4.0, 3.2),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: 0.5,
                clearance_radius: 0.25,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            climbed.reachable,
            "indoor-path must climb cleanly into a thin outdoor rooftop hatch: {climbed:?}"
        );
        let last = climbed.waypoints.last().unwrap();
        assert_eq!(last.landblock_id, cell_hatch);
        assert!((last.coords.z - 3.2).abs() < 0.1);

        // Same geometry capped by a solid ceiling at z=3.4 (no outdoor portal) -> GoalOffMesh.
        let roof_cap = poly_collider(
            cell_hatch,
            vec![
                Vector3::new(6.0, 2.0, 3.4),
                Vector3::new(6.0, 6.0, 3.4),
                Vector3::new(10.0, 6.0, 3.4),
                Vector3::new(10.0, 2.0, 3.4),
            ],
            down,
        );
        let mut closed_scene = CollisionScene::new();
        closed_scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain,
                static_geometry: LandblockColliders::new(
                    vec![lower_floor, lower_ramp, hatch_ramp, hatch_landing, roof_cap],
                    vec![
                        box_volume(
                            0x0104,
                            (0.0, 10.0),
                            (2.0, 6.0),
                            (0.0, 3.0),
                            vec![lower_to_hatch],
                        ),
                        box_volume(
                            0x0107,
                            (6.0, 10.0),
                            (2.0, 6.0),
                            (3.5, 3.4),
                            vec![hatch_to_lower],
                        ),
                    ],
                ),
            })
            .unwrap();
        let blocked = closed_scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(cell_lower, 1.0, 4.0, 0.0),
                to: indoor_pos(cell_hatch, 9.0, 4.0, 3.2),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: RETAIL_GROUNDED_STEP_DOWN_M,
                spacing: 0.5,
                clearance_radius: 0.25,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();
        assert!(
            !blocked.reachable
                && blocked.failure_reason == Some(IndoorPathFailureReason::GoalOffMesh),
            "solid 0.4m capped roof without an outdoor portal must reject standing headroom: {blocked:?}"
        );
    }

    #[test]
    fn indoor_path_centers_unguarded_ramp_away_from_open_drop_lip() {
        // Mirrors Hunter's Leap (`0x01C60104`): a 4.0m-wide unguarded ramp (`y in [-42, -38]`)
        // descending from an upper landing (`x in [15, 20], z = 0`) down to a lower floor
        // (`z = -6.0` across `y in [-52, -32]`), with the goal South of the ramp at `(8, -48)`.
        // Even with `max_drop_height = 6.0`, the route must descend smoothly along the ramp's
        // safe centerline away from the `-Y` open drop lip instead of hugging the sheer edge or
        // stepping sideways off a > 1.15m drop.
        let owner = Guid(0x01C6_FFFF);
        let cell = Guid(0x01C6_0104);
        let up = Vector3::new(0.0, 0.0, 1.0);
        // Slope -6m over 8m in X -> normal = (-0.6, 0.0, 0.8), matching Hunter's Leap.
        let ramp_normal = Vector3::new(-0.6, 0.0, 0.8);

        let lower_floor = poly_collider(
            cell,
            vec![
                Vector3::new(0.0, -52.0, -6.0),
                Vector3::new(20.0, -52.0, -6.0),
                Vector3::new(20.0, -32.0, -6.0),
                Vector3::new(0.0, -32.0, -6.0),
            ],
            up,
        );
        let upper_landing = poly_collider(
            cell,
            vec![
                Vector3::new(15.0, -42.0, 0.0),
                Vector3::new(20.0, -42.0, 0.0),
                Vector3::new(20.0, -38.0, 0.0),
                Vector3::new(15.0, -38.0, 0.0),
            ],
            up,
        );
        let ramp = poly_collider(
            cell,
            vec![
                Vector3::new(7.0, -42.0, -6.0),
                Vector3::new(15.0, -42.0, 0.0),
                Vector3::new(15.0, -38.0, 0.0),
                Vector3::new(7.0, -38.0, -6.0),
            ],
            ramp_normal,
        );

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: TerrainCollisionSurface::empty(),
                static_geometry: LandblockColliders::new(
                    vec![lower_floor, upper_landing, ramp],
                    vec![box_volume(
                        0x0104,
                        (0.0, 20.0),
                        (-52.0, -32.0),
                        (-6.0, 4.0),
                        vec![],
                    )],
                ),
            })
            .unwrap();

        let res = scene
            .find_indoor_path(&IndoorPathRequest {
                from: indoor_pos(cell, 17.0, -40.0, 0.0),
                to: indoor_pos(cell, 8.0, -48.0, -6.0),
                corridor_cell_ids: None,
                avoid_cell_ids: &[],
                avoid_positions: &[],
                max_drop_height: 6.0,
                spacing: 0.75,
                clearance_radius: 0.25,
                arrival_radius: 0.0,
                blocking_doors: &[],
                solid_obstacles: &[],
            })
            .unwrap();

        assert!(
            res.reachable,
            "unguarded ramp route must be reachable: {res:?}"
        );
        assert!(
            res.drop_waypoint_indices.is_empty(),
            "route must descend the walkable ramp rather than jumping off the ledge: {res:?}"
        );

        let elevated_wps: Vec<Vector3> = res
            .waypoints
            .iter()
            .map(|wp| wp.coords)
            .filter(|p| p.z > -5.0)
            .collect();
        assert!(
            !elevated_wps.is_empty(),
            "expected ramp waypoints while descending from z=0 to z=-6: {res:?}"
        );
        for p in &elevated_wps {
            assert!(
                p.y >= -41.25 && p.y <= -38.75,
                "elevated ramp waypoint {p:?} hugged unguarded drop lip (ramp y in [-42, -38]): {:?}",
                res.waypoints
            );
        }
        for pair in res.waypoints.windows(2) {
            let dz = pair[0].coords.z - pair[1].coords.z;
            let exited_ramp_south = pair[0].coords.y >= -42.0 && pair[1].coords.y < -42.0;
            assert!(
                !(exited_ramp_south && dz > DROP_EDGE_THRESHOLD_M),
                "path stepped sideways off the ramp over a {dz:.2}m drop ({:?} -> {:?})",
                pair[0].coords,
                pair[1].coords
            );
        }
    }
}
