//! Unified indoor/outdoor/cross-domain pathfinding over lazily cached [`NavTile`]s, authored
//! `CellPortal` links, query-time dynamic obstacle filters, and Stupid Simple Funnel smoothing.

use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use holtburger_common::position::{METERS_PER_LANDBLOCK, WorldPosition};
use holtburger_common::{Guid, Quaternion, Vector3};
use holtburger_content::{CellCollisionPortalTarget, StaticTerrainSource};
use serde::{Deserialize, Serialize};

use crate::{RETAIL_GROUNDED_STEP_UP_M, RETAIL_WALKABLE_NORMAL_Z};

use super::super::cell_topology::{
    STACKED_PORTAL_HEADROOM_TRIGGER_M, STACKED_PORTAL_XY_EPS, STACKED_PORTAL_Z_TOUCH_EPS,
    StackedPortalSummary, resolve_stacked_vertical_portal_max_z,
};
use super::super::door_obstacle::{
    AnchoredObstacleVolume, PathDoorObstacle, PathSolidObstacle, segment_enters_circle_2d,
};
use super::super::{
    CollisionQueryError, CollisionQueryPolicy, CollisionScene, PhysicalCollisionFilter,
    StaticSphereSweepRequest, StaticSurfaceRayHit, StaticSurfaceRayRequest, landblock_key,
    portal_target_direction, widest_horizontal_span,
};
use super::heightfield::{
    AGENT_HEADROOM_M, FLAT_FLOOR_NEIGHBOR_NORMAL_Z, LocalNavEdge, NAV_STEP_DOWN_MAX_M, NavQuad,
    NavTile, OUTDOOR_TILE_SIZE_M, OUTDOOR_TILES_PER_AXIS, TileOwner, shared_quad_edge_offset,
};
use super::macro_terrain::{MAX_MACRO_RANGE_M, MacroCorridorOutcome, MacroTerrainGraph};
use super::{OpenEntry, downsample_waypoints, is_horizontal_portal};

const MAX_FINE_EXPANSIONS: usize = 24_000;
/// Bounded-suboptimality tolerance (8%) for bidirectional A* termination (`max(fwd_f, bwd_f) *
/// BIDIR_MEET_TOLERANCE >= best_meet`) so paths stop promptly once near-optimal.
const BIDIR_MEET_TOLERANCE: f32 = 1.08;
const WATER_PENALTY_MULT: f32 = 1.20;
/// Mild cost multiplier for sloped ramps/staircases (`normal.z < FLAT_FLOOR_NEIGHBOR_NORMAL_Z`)
/// so flat-ground routes stay on level ground instead of stepping onto the foot of an exterior
/// staircase to shave centimeters off a corner.
const SLOPE_RAMP_PENALTY_MULT: f32 = 1.35;
const DROP_PENALTY_M: f32 = 4.0;
const DOOR_PASS_PENALTY_M: f32 = 25.0;
const SOLID_OBSTACLE_CLEARANCE_M: f32 = 0.35;
const SOLID_Z_MARGIN_M: f32 = 0.25;
const AVOID_ZONE_Z_HALF_EXTENT_M: f32 = 4.0;
const DOOR_BLOCK_PAD_M: f32 = 0.30;
/// Distance (meters) to stand back from a closed blocking door along the approach corridor so
/// Pass-2 `BlockedByDoor` routes stop within interaction reach on the approach side.
const DOOR_APPROACH_PULLBACK_M: f32 = 1.2;
/// Maximum vertical separation (meters) accepted by `arrival_radius` checks (covers interaction
/// with slightly elevated/recessed NPCs or props without matching another floor).
const ARRIVAL_RADIUS_MAX_DZ_M: f32 = 2.0;
/// Maximum total walkable surface area (m²) expanded by the forward frontier before proving the
/// start is not a trapped elevated prop top (table, barrel, crate). Using physical area rather
/// than raw quad count keeps trapped-island detection invariant under obstacle subdivision.
const MAX_TRAPPED_START_ISLAND_AREA_M2: f32 = 25.0;
/// Maximum horizontal reach (meters) when searching for an adjacent lower floor quad beside a
/// trapped elevated prop-top start.
const START_STEP_OFF_MAX_XY_M: f32 = 2.5;
/// Minimum vertical drop (meters) distinguishing an elevated prop top from same-level floor quads.
const START_STEP_OFF_MIN_DROP_M: f32 = 0.25;
/// Maximum vertical drop (meters) safely walkable off a trapped start prop top (kept strictly
/// below `obstruction.rs` `EDGE_DROP_THRESHOLD_M = 1.20m` so `follow-path` never triggers an
/// edge-drop stop while stepping off).
const START_STEP_OFF_MAX_M: f32 = 1.15;
/// Maximum vertical drop (meters) inspected when classifying a higher stranded prop/ledge start
/// above a walkable floor as `PathFailureReason::StartOffMesh`.
const ELEVATED_START_DETECT_MAX_DROP_M: f32 = 6.0;
/// Tolerance (meters) around an unpadded solid obstacle volume used to exempt a dynamic prop
/// (such as a Life Stone after recall) that already embeds `raw_from`.
const START_EMBEDDED_EXEMPT_PAD_M: f32 = 0.05;
/// Minimum static ray/sweep segment length (meters) below which a probe is treated as degenerate
/// and skipped.
const MIN_STATIC_PROBE_LEN_M: f32 = 0.15;

/// One circular hazard or avoidance zone applied at query time (without rebuilding navmesh tiles).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathAvoidZone {
    /// World position of the avoid zone center (indoor or outdoor).
    pub position: WorldPosition,
    /// Horizontal exclusion radius in meters.
    pub radius: f32,
}

impl PathAvoidZone {
    pub const DEFAULT_RADIUS_M: f32 = 3.0;
    pub const MIN_RADIUS_M: f32 = 0.5;
    pub const MAX_RADIUS_M: f32 = 25.0;
}

/// Structured diagnostic reason returned when [`PathResult::reachable`] is `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum PathFailureReason {
    /// Start position could not be projected onto any resident walkable navmesh surface.
    StartOffMesh,
    /// Target position could not be projected onto any walkable navmesh surface.
    GoalOffMesh,
    /// All candidate routes are blocked by one or more currently solid closed doors.
    BlockedByDoor,
    /// Search exhausted the expansion budget before reaching the goal.
    NodeBudgetExceeded,
    /// No walkable path exists connecting start and goal within the active constraints.
    GoalUnreachable,
}

/// Request parameters for unified indoor/outdoor/cross-domain [`CollisionScene::find_path`].
pub struct PathRequest<'a> {
    /// Starting world position (indoor `EnvCell` or outdoor frame).
    pub from: WorldPosition,
    /// Destination world position (indoor `EnvCell` or outdoor frame).
    pub to: WorldPosition,
    /// Maximum vertical drop (meters) allowed across authored indoor drop portals (`0.0` = walk only).
    pub max_drop_height: f32,
    /// Horizontal arrival tolerance (meters) around `to` (useful for behind-counter vendors or props).
    pub arrival_radius: f32,
    /// When `true` and `arrival_radius > 0`, an outdoor caller targeting an indoor entity may
    /// arrive at an exterior walkable point within `arrival_radius` when the target cell (or a
    /// 1–2 hop portal neighbor) exposes an exterior service window with clear chest-height static
    /// LOS and no closed door blocking the line.
    pub allow_window_reach: bool,
    /// Minimum walkable slope normal Z (defaults to [`RETAIL_WALKABLE_NORMAL_Z`]).
    pub min_slope_normal_z: f32,
    /// Currently visible/retained solid closed doors evaluated at query time with zero tile rebuild.
    pub blocking_doors: &'a [PathDoorObstacle],
    /// Currently visible/retained solid non-door entities (props, NPCs, vendors) evaluated at query time.
    pub solid_obstacles: &'a [PathSolidObstacle],
    /// Circular avoidance zones (e.g. non-target outdoor portals or caller-supplied hazard discs).
    pub avoid_zones: &'a [PathAvoidZone],
    /// Optional indoor `EnvCell` GUIDs to exclude from traversal.
    pub avoid_cells: &'a [Guid],
    /// Optional explicit set of indoor `EnvCell` GUIDs restricting indoor traversal.
    pub corridor_cells: Option<&'a [Guid]>,
    /// Optional static terrain source for far-field outdoor macro routing beyond resident landblocks.
    pub macro_terrain: Option<&'a dyn StaticTerrainSource>,
}

impl PathRequest<'_> {
    pub const MIN_DROP_HEIGHT_M: f32 = 0.0;
    pub const MAX_DROP_HEIGHT_M: f32 = 12.0;
    pub const DEFAULT_ARRIVAL_RADIUS_M: f32 = 1.0;
    pub const MAX_ARRIVAL_RADIUS_M: f32 = 8.0;
    pub const MAX_AVOID_ZONES: usize = 64;
    pub const MAX_MACRO_RANGE_M: f32 = MAX_MACRO_RANGE_M;
    /// Radial clearance (meters) used when exempting a target portal from portal-avoid zones.
    pub const PORTAL_EXEMPTION_CLEARANCE_M: f32 = 0.55;
}

/// Result of unified [`CollisionScene::find_path`].
#[derive(Debug, Clone, PartialEq)]
pub struct PathResult {
    /// True when a traversable route (or resident macro approach prefix) was found.
    pub reachable: bool,
    /// True when the returned waypoints reach `to` (within `arrival_radius`); `false` when
    /// returning a resident frontier approach toward a far-field non-resident outdoor target.
    pub reached_goal: bool,
    /// Smooth, string-pulled 3D waypoints; each carries its exact owning `landblock_id`
    /// (indoor `EnvCell` ID indoors, normalized outdoor cell ID outdoors).
    pub waypoints: Vec<WorldPosition>,
    /// Indices into `waypoints` where the path steps across a directed vertical drop portal.
    pub drop_waypoints: Vec<usize>,
    /// Total 3D polyline length of `waypoints` in meters.
    pub total_distance: f32,
    /// Remaining estimated macro distance (meters) from final waypoint to `to` when `reached_goal == false`.
    pub macro_remaining_distance: Option<f32>,
    /// Closed solid door blocking the shortest route when Pass 1 (door-avoiding) fails.
    pub blocked_by_door: Option<Guid>,
    /// Structured diagnostic reason when `reachable == false`.
    pub failure_reason: Option<PathFailureReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct NodeId {
    owner: TileOwner,
    quad: u16,
}

#[derive(Debug, Clone, Copy)]
struct StepTransition {
    to: NodeId,
    portal_left: Vector3,  // global XY, world Z
    portal_right: Vector3, // global XY, world Z
    is_authored_portal: bool,
    drop_height: f32,
    blocked_door: Option<Guid>,
}

#[derive(Debug, Clone, Copy)]
struct GlobalDoor {
    guid: Guid,
    volume: AnchoredObstacleVolume,
}

#[derive(Debug, Clone, Copy)]
struct GlobalSolid {
    volume: AnchoredObstacleVolume,
    indoor_cell: Option<Guid>,
}

#[derive(Debug, Clone, Copy)]
struct StepSegment {
    cur: Vector3,
    via: Vector3,
    next: Vector3,
}

#[derive(Debug, Clone, Copy)]
struct GlobalAvoid {
    pos: Vector3,
    radius: f32,
    indoor_cell: Option<Guid>,
}

impl CollisionScene {
    /// Finds a unified 3D path between any indoor or outdoor `from` and `to` positions over lazily
    /// cached, portal-stitched navigation tiles (falling back to 24m macro terrain routing for
    /// non-resident far-field outdoor targets).
    pub fn find_path(&self, req: &PathRequest<'_>) -> Option<PathResult> {
        let from_owner = landblock_key(req.from.landblock_id);
        if !self.contains_landblock(from_owner) {
            return None;
        }

        let to_outdoor = req.to.is_outdoor_frame();
        let to_owner = landblock_key(req.to.landblock_id);
        let to_resident = self.contains_landblock(to_owner);

        // Far-field outdoor routing when `to` lies outside resident landblocks (works whether
        // `from` starts outdoors or inside a resident building).
        if to_outdoor && !to_resident {
            return Some(self.find_far_field_outdoor_path(req));
        }

        let mut solver = LazyNavSolver::new(self, req);
        Some(solver.solve_resident(req.from, req.to, true, None))
    }

    fn find_far_field_outdoor_path(&self, req: &PathRequest<'_>) -> PathResult {
        let to_global = req.to.global_coords();
        let mut solver = LazyNavSolver::new(self, req);
        let macro_start_global = if req.from.is_outdoor_frame() {
            req.from.global_coords()
        } else {
            if !solver.has_authored_portal_connectivity(req.from, req.to) {
                return empty_failure(PathFailureReason::GoalUnreachable, None);
            }
            solver
                .nearest_reachable_outdoor_exit(req.from, to_global)
                .unwrap_or_else(|| req.from.global_coords())
        };
        let planar = (to_global.x - macro_start_global.x).hypot(to_global.y - macro_start_global.y);
        if planar > MAX_MACRO_RANGE_M {
            return empty_failure(PathFailureReason::GoalUnreachable, None);
        }

        let Some(terrain_source) = req.macro_terrain else {
            return empty_failure(PathFailureReason::GoalOffMesh, None);
        };
        let mut macro_graph = MacroTerrainGraph::new(self, terrain_source, req.min_slope_normal_z);
        let corridor = match macro_graph.solve_corridor(macro_start_global, to_global) {
            MacroCorridorOutcome::Found(pts) => pts,
            MacroCorridorOutcome::StartUnwalkable => {
                return empty_failure(PathFailureReason::StartOffMesh, None);
            }
            MacroCorridorOutcome::GoalUnwalkable => {
                return empty_failure(PathFailureReason::GoalOffMesh, None);
            }
            MacroCorridorOutcome::GoalUnreachable => {
                return empty_failure(PathFailureReason::GoalUnreachable, None);
            }
            MacroCorridorOutcome::NodeBudgetExceeded => {
                return empty_failure(PathFailureReason::NodeBudgetExceeded, None);
            }
        };

        // Walk forward from the start so we pick the farthest CONTIGUOUS resident corridor point
        // before leaving resident space (ignoring non-contiguous re-entries into another block).
        let mut carrot_idx = None;
        for (i, pt) in corridor.iter().enumerate() {
            let bx = (pt.x / METERS_PER_LANDBLOCK).floor() as i32;
            let by = (pt.y / METERS_PER_LANDBLOCK).floor() as i32;
            let is_resident = (0..=255).contains(&bx)
                && (0..=255).contains(&by)
                && self
                    .contains_landblock(Guid(((bx as u32) << 24) | ((by as u32) << 16) | 0xffff));
            if is_resident {
                carrot_idx = Some(i);
            } else if carrot_idx.is_some() {
                break;
            }
        }
        let Some(cidx) = carrot_idx else {
            return empty_failure(PathFailureReason::GoalUnreachable, None);
        };

        // Macro terrain ignores BuildingShells and fine town cliffs, so the single farthest
        // resident corridor vertex can occasionally land on an obstructed or budget-exhausting
        // terrace. Try `cidx` first; step back gently on fast off-mesh/unreachable failures, or
        // halve immediately on `NodeBudgetExceeded` to avoid repeating multi-second floods.
        let min_cand = usize::from(req.from.is_outdoor_frame());
        let mut cand_idx = cidx;
        let mut fast_step_backs = 0u8;
        let mut first_failure: Option<PathResult> = None;

        loop {
            let carrot_pos = global_to_outdoor_position(corridor[cand_idx]);
            let mut remaining_dist = 0.0_f32;
            for seg in corridor[cand_idx..].windows(2) {
                remaining_dist += (seg[1].x - seg[0].x).hypot(seg[1].y - seg[0].y);
            }
            let res = solver.solve_resident(req.from, carrot_pos, false, Some(remaining_dist));
            if res.reachable
                || matches!(
                    res.failure_reason,
                    Some(PathFailureReason::BlockedByDoor | PathFailureReason::StartOffMesh)
                )
            {
                return res;
            }
            let budget_exceeded = res.failure_reason == Some(PathFailureReason::NodeBudgetExceeded);
            if first_failure.is_none() {
                first_failure = Some(res);
            }
            if cand_idx <= min_cand {
                break;
            }
            cand_idx = if budget_exceeded || fast_step_backs >= 2 {
                (cand_idx / 2).max(min_cand)
            } else {
                fast_step_backs += 1;
                cand_idx - 1
            };
        }
        first_failure.unwrap_or_else(|| empty_failure(PathFailureReason::GoalUnreachable, None))
    }
}

struct LazyNavSolver<'a> {
    scene: &'a CollisionScene,
    max_drop_height: f32,
    arrival_radius: f32,
    allow_window_reach: bool,
    min_slope_normal_z: f32,
    doors: Vec<GlobalDoor>,
    solids: Vec<GlobalSolid>,
    avoids: Vec<GlobalAvoid>,
    avoid_cells: HashSet<Guid>,
    corridor_cells: Option<HashSet<Guid>>,
    /// False for indoor-to-indoor queries whose goal has no walkable route to any outdoor exit,
    /// preventing A* from walking out a front door and flooding outdoor tiles into budget exhaustion.
    allow_outdoor_spillover: bool,
    /// Indoor `EnvCell` IDs within 2 authored portal hops of an indoor goal (same landblock) that
    /// may satisfy `arrival_radius` across open doorways or shop counters when chest-height LOS
    /// is unobstructed.
    goal_arrival_cells: Vec<u32>,
    /// True when `allow_outdoor_window_arrival` is enabled and the indoor goal (or one of its
    /// `goal_arrival_cells`) exposes an authored `Outdoor` portal (e.g. exterior service window).
    goal_has_outdoor_window: bool,
    /// Per-query cache of lazily fetched `Arc<NavTile>` handles to avoid repeated lock acquisitions.
    tiles: HashMap<TileOwner, Arc<NavTile>>,
    /// Per-query lazy cache of landblock-local portal summaries for cross-cell stacked doorway
    /// headroom resolution (populated only for landblocks containing short vertical portals).
    portal_summaries: HashMap<u32, Vec<StackedPortalSummary>>,
    /// Per-query lazy cache of merged `Outdoor`-target portal apertures per landblock
    /// `(cell_id, aperture)` so outdoor entrance discovery, flush modular seam matching, and
    /// island reachability share one pass over each landblock's cell volumes.
    landblock_outdoor_portals: HashMap<u32, Arc<[(u32, PortalAperture)]>>,
}

impl<'a> LazyNavSolver<'a> {
    fn new(scene: &'a CollisionScene, req: &PathRequest<'a>) -> Self {
        let doors = req
            .blocking_doors
            .iter()
            .map(|d| GlobalDoor {
                guid: d.guid,
                volume: AnchoredObstacleVolume::from_global(
                    d.position, d.radius, d.height, d.bounds,
                ),
            })
            .collect();
        let solids = req
            .solid_obstacles
            .iter()
            .map(|s| GlobalSolid {
                volume: AnchoredObstacleVolume::from_global(
                    s.position, s.radius, s.height, s.bounds,
                ),
                indoor_cell: (!s.position.is_outdoor_frame()).then_some(s.position.landblock_id),
            })
            .collect();
        let avoids = req
            .avoid_zones
            .iter()
            .map(|a| GlobalAvoid {
                pos: a.position.global_coords(),
                radius: a.radius,
                indoor_cell: (!a.position.is_outdoor_frame()).then_some(a.position.landblock_id),
            })
            .collect();
        let avoid_cells = req.avoid_cells.iter().copied().collect();
        let corridor_cells = req
            .corridor_cells
            .map(|slice| slice.iter().copied().collect());
        Self {
            scene,
            max_drop_height: req.max_drop_height.clamp(
                PathRequest::MIN_DROP_HEIGHT_M,
                PathRequest::MAX_DROP_HEIGHT_M,
            ),
            arrival_radius: req
                .arrival_radius
                .clamp(0.0, PathRequest::MAX_ARRIVAL_RADIUS_M),
            allow_window_reach: req.allow_window_reach,
            min_slope_normal_z: req.min_slope_normal_z,
            doors,
            solids,
            avoids,
            avoid_cells,
            corridor_cells,
            allow_outdoor_spillover: true,
            goal_arrival_cells: Vec::new(),
            goal_has_outdoor_window: false,
            tiles: HashMap::new(),
            portal_summaries: HashMap::new(),
            landblock_outdoor_portals: HashMap::new(),
        }
    }

    fn get_landblock_outdoor_portals(&mut self, lb: u32) -> Arc<[(u32, PortalAperture)]> {
        if let Some(cached) = self.landblock_outdoor_portals.get(&lb) {
            return Arc::clone(cached);
        }
        let mut portals = Vec::new();
        if let Some(res) = self.scene.landblocks.get(&Guid(lb | 0xffff)) {
            let (gx, gy) = lb_global_offset(lb);
            for vol in res.asset.static_geometry.cell_volumes() {
                if !vol
                    .portals
                    .iter()
                    .any(|p| matches!(p.target, CellCollisionPortalTarget::Outdoor))
                {
                    continue;
                }
                let cell_id = lb | u32::from(vol.cell_selector);
                for CollectedPortal { ap, .. } in collect_merged_cell_portals(
                    vol,
                    lb,
                    true,
                    gx,
                    gy,
                    self.scene,
                    &mut self.portal_summaries,
                ) {
                    portals.push((cell_id, ap));
                }
            }
        }
        let arc: Arc<[(u32, PortalAperture)]> = portals.into();
        self.landblock_outdoor_portals.insert(lb, Arc::clone(&arc));
        arc
    }

    fn get_tile(&mut self, owner: TileOwner) -> Option<Arc<NavTile>> {
        if let Some(tile) = self.tiles.get(&owner) {
            return Some(Arc::clone(tile));
        }
        let fetched = match owner {
            TileOwner::Outdoor { lb, tx, ty } => {
                let resident = self.scene.landblocks.get(&Guid(lb | 0xffff))?;
                Some(
                    resident
                        .nav_tiles
                        .get_or_build_outdoor_tile(&resident.asset, tx, ty),
                )
            }
            TileOwner::Indoor { cell_id } => {
                let lb_owner = Guid((cell_id & 0xffff_0000) | 0xffff);
                let sel = (cell_id & 0xffff) as u16;
                let resident = self.scene.landblocks.get(&lb_owner)?;
                resident
                    .nav_tiles
                    .get_or_build_indoor_tile(&resident.asset, sel)
            }
        }?;
        let tile = if self.solids.is_empty() && self.avoids.is_empty() {
            fetched
        } else {
            let (gx, gy) = owner_global_offset(owner);
            let boxes = self.tile_obstacle_boxes(owner, gx, gy);
            let config = match owner {
                TileOwner::Indoor { .. } => SubdivConfig::INDOOR,
                TileOwner::Outdoor { .. } => SubdivConfig::OUTDOOR,
            };
            match subdivide_tile_around_obstacles(&fetched, &boxes, config) {
                Some(refined) => Arc::new(refined),
                None => fetched,
            }
        };
        self.tiles.insert(owner, Arc::clone(&tile));
        Some(tile)
    }

    /// Collects tile-local XY / world-Z bounding boxes of dynamic solids and avoid zones relevant
    /// to `owner` so wide merged quads overlapped by a mid-room prop can be subdivided per query.
    fn tile_obstacle_boxes(&self, owner: TileOwner, gx: f32, gy: f32) -> Vec<LocalObstacleBox> {
        const EXTRA_PAD_M: f32 = 0.50;
        let (owner_is_indoor, outdoor_xy_bounds) = match owner {
            TileOwner::Indoor { .. } => (true, None),
            TileOwner::Outdoor { tx, ty, .. } => {
                let ox = f32::from(tx) * OUTDOOR_TILE_SIZE_M;
                let oy = f32::from(ty) * OUTDOOR_TILE_SIZE_M;
                (
                    false,
                    Some((ox, ox + OUTDOOR_TILE_SIZE_M, oy, oy + OUTDOOR_TILE_SIZE_M)),
                )
            }
        };
        let push_if_in_tile = |boxes: &mut Vec<LocalObstacleBox>, b: LocalObstacleBox| {
            if let Some((tx0, tx1, ty0, ty1)) = outdoor_xy_bounds
                && (b.max_x < tx0 || b.min_x > tx1 || b.max_y < ty0 || b.min_y > ty1)
            {
                return;
            }
            boxes.push(b);
        };

        let mut boxes = Vec::new();
        let pad = SOLID_OBSTACLE_CLEARANCE_M + EXTRA_PAD_M;
        for solid in &self.solids {
            if solid.indoor_cell.is_some() != owner_is_indoor {
                continue;
            }
            let (bmin_x, bmax_x, bmin_y, bmax_y) = solid.volume.padded_xy_bounds(pad);
            let (z_min, z_max) = solid.volume.z_range();
            // A floor quad at `q_z` has standing body extent `[q_z, q_z + AGENT_HEADROOM_M]`,
            // which overlaps `[z_min - margin, z_max + margin]` iff
            // `q_z in [z_min - margin - AGENT_HEADROOM_M, z_max + margin]`.
            push_if_in_tile(
                &mut boxes,
                LocalObstacleBox {
                    min_x: bmin_x - gx,
                    max_x: bmax_x - gx,
                    min_y: bmin_y - gy,
                    max_y: bmax_y - gy,
                    min_z: z_min - SOLID_Z_MARGIN_M - AGENT_HEADROOM_M,
                    max_z: z_max + SOLID_Z_MARGIN_M,
                },
            );
        }
        for avoid in &self.avoids {
            let matches_domain = match avoid.indoor_cell {
                Some(cell) => owner == TileOwner::Indoor { cell_id: cell.0 },
                None => !owner_is_indoor,
            };
            if !matches_domain {
                continue;
            }
            let r = avoid.radius + EXTRA_PAD_M;
            push_if_in_tile(
                &mut boxes,
                LocalObstacleBox {
                    min_x: avoid.pos.x - gx - r,
                    max_x: avoid.pos.x - gx + r,
                    min_y: avoid.pos.y - gy - r,
                    max_y: avoid.pos.y - gy + r,
                    min_z: avoid.pos.z - AVOID_ZONE_Z_HALF_EXTENT_M,
                    max_z: avoid.pos.z + AVOID_ZONE_Z_HALF_EXTENT_M,
                },
            );
        }
        boxes
    }

    fn quad_global_center(&mut self, id: NodeId) -> Option<Vector3> {
        let tile = self.get_tile(id.owner)?;
        let q = tile.quads.get(usize::from(id.quad))?;
        let c = q.center();
        let (gx, gy) = owner_global_offset(id.owner);
        Some(Vector3::new(c.x + gx, c.y + gy, c.z))
    }

    fn snap_position(
        &mut self,
        pos: WorldPosition,
        search_radius: f32,
    ) -> Option<(NodeId, Vector3)> {
        let global = pos.global_coords();
        if pos.is_outdoor_frame() {
            let mut best: Option<(f32, NodeId, Vector3)> = None;
            for owner in nearby_outdoor_tiles(global.x, global.y) {
                let Some(tile) = self.get_tile(owner) else {
                    continue;
                };
                let (gx, gy) = owner_global_offset(owner);
                let qx = global.x - gx;
                let qy = global.y - gy;
                for (qi, q) in tile.quads.iter().enumerate() {
                    let dxy = q.dist_xy(qx, qy);
                    if dxy > search_radius {
                        continue;
                    }
                    let pt = q.closest_point(qx, qy);
                    let dz = (pt.z - global.z).abs();
                    if dz > 4.0 && dxy > 0.5 {
                        continue;
                    }
                    let score = dxy + dz * 0.35;
                    if best.is_none_or(|(b, _, _)| score < b) {
                        best = Some((
                            score,
                            NodeId {
                                owner,
                                quad: qi as u16,
                            },
                            Vector3::new(pt.x + gx, pt.y + gy, pt.z),
                        ));
                    }
                }
            }
            best.map(|(_, id, pt)| (id, pt))
        } else {
            let cell_id = pos.landblock_id.0;
            let owner = TileOwner::Indoor { cell_id };
            let (gx, gy) = owner_global_offset(owner);
            let qx = global.x - gx;
            let qy = global.y - gy;
            if let Some(tile) = self.get_tile(owner) {
                let own_xy_radius = search_radius.max(6.0);
                let mut best: Option<(f32, NodeId, Vector3)> = None;
                for (qi, q) in tile.quads.iter().enumerate() {
                    let dxy = q.dist_xy(qx, qy);
                    let pt = q.closest_point(qx, qy);
                    let dz = (pt.z - global.z).abs();
                    if dxy <= own_xy_radius && dz <= 6.0 {
                        let score = dxy + dz * 0.5;
                        if best.is_none_or(|(b, _, _)| score < b) {
                            best = Some((
                                score,
                                NodeId {
                                    owner,
                                    quad: qi as u16,
                                },
                                Vector3::new(pt.x + gx, pt.y + gy, pt.z),
                            ));
                        }
                    }
                }
                if let Some((_, id, pt)) = best {
                    return Some((id, pt));
                }
            }
            // Fallback for thin/portal-edge indoor poses: inspect 1-hop portal neighbor cells.
            let lb_owner = Guid((cell_id & 0xffff_0000) | 0xffff);
            let sel = (cell_id & 0xffff) as u16;
            let neighbors: Vec<u16> = self
                .scene
                .landblocks
                .get(&lb_owner)
                .and_then(|r| r.asset.static_geometry.cell_volume(sel))
                .map(|vol| {
                    vol.portals
                        .iter()
                        .filter_map(|p| match p.target {
                            CellCollisionPortalTarget::EnvCell(other) => Some(other),
                            CellCollisionPortalTarget::Outdoor => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut best: Option<(f32, NodeId, Vector3)> = None;
            for other_sel in neighbors {
                let other_owner = TileOwner::Indoor {
                    cell_id: (cell_id & 0xffff_0000) | u32::from(other_sel),
                };
                let Some(tile) = self.get_tile(other_owner) else {
                    continue;
                };
                for (qi, q) in tile.quads.iter().enumerate() {
                    let dxy = q.dist_xy(qx, qy);
                    let pt = q.closest_point(qx, qy);
                    let dz = (pt.z - global.z).abs();
                    if dxy <= search_radius && dz <= 3.5 {
                        let score = dxy + dz * 0.5;
                        if best.is_none_or(|(b, _, _)| score < b) {
                            best = Some((
                                score,
                                NodeId {
                                    owner: other_owner,
                                    quad: qi as u16,
                                },
                                Vector3::new(pt.x + gx, pt.y + gy, pt.z),
                            ));
                        }
                    }
                }
            }
            best.map(|(_, id, pt)| (id, pt))
        }
    }

    /// Conservative O(cells) BFS over authored `EnvCell` portals in one landblock.
    /// Returns `(reaches_target_cell, reaches_outdoor_portal)` for the undirected connected
    /// component containing `start_sel`, or `None` if `start_sel` has no authored `CellVolume`.
    fn probe_indoor_portal_component(
        &self,
        lb_owner: Guid,
        start_sel: u16,
        target_sel: Option<u16>,
    ) -> Option<(bool, bool)> {
        let resident = self.scene.landblocks.get(&lb_owner)?;
        let volumes = resident.asset.static_geometry.cell_volumes();
        resident.asset.static_geometry.cell_volume(start_sel)?;

        let (adj, has_outdoor) = build_indoor_portal_adjacency(volumes);

        let mut visited: HashSet<u16> = HashSet::new();
        let mut queue: VecDeque<u16> = VecDeque::new();
        visited.insert(start_sel);
        queue.push_back(start_sel);
        let mut reaches_target = target_sel == Some(start_sel);
        let mut reaches_outdoor = false;

        while let Some(u) = queue.pop_front() {
            if has_outdoor.contains(&u) {
                reaches_outdoor = true;
            }
            if target_sel == Some(u) {
                reaches_target = true;
            }
            if reaches_outdoor && (target_sel.is_none() || reaches_target) {
                break;
            }
            if let Some(neighbors) = adj.get(&u) {
                for &v in neighbors {
                    if visited.insert(v) {
                        queue.push_back(v);
                    }
                }
            }
        }
        Some((reaches_target, reaches_outdoor))
    }

    /// Fast pre-check rejecting provably disconnected indoor/outdoor pairs (e.g. outdoor ->
    /// sealed underground basement with zero outdoor portals) before A* expands outdoor tiles.
    /// Returns `true` whenever a path *might* exist (including missing cell volumes so
    /// `snap_position` reports `StartOffMesh`/`GoalOffMesh`).
    fn has_authored_portal_connectivity(&self, from: WorldPosition, to: WorldPosition) -> bool {
        match (from.is_outdoor_frame(), to.is_outdoor_frame()) {
            (true, true) => true,
            (true, false) => {
                let to_lb = landblock_key(to.landblock_id);
                let to_sel = (to.landblock_id.0 & 0xffff) as u16;
                self.probe_indoor_portal_component(to_lb, to_sel, None)
                    .is_none_or(|(_, reaches_outdoor)| reaches_outdoor)
            }
            (false, true) => {
                let from_lb = landblock_key(from.landblock_id);
                let from_sel = (from.landblock_id.0 & 0xffff) as u16;
                self.probe_indoor_portal_component(from_lb, from_sel, None)
                    .is_none_or(|(_, reaches_outdoor)| reaches_outdoor)
            }
            (false, false) => {
                let from_lb = landblock_key(from.landblock_id);
                let to_lb = landblock_key(to.landblock_id);
                let from_sel = (from.landblock_id.0 & 0xffff) as u16;
                let to_sel = (to.landblock_id.0 & 0xffff) as u16;
                if from_lb == to_lb {
                    let Some((same_comp, from_out)) =
                        self.probe_indoor_portal_component(from_lb, from_sel, Some(to_sel))
                    else {
                        return true;
                    };
                    if same_comp {
                        return true;
                    }
                    if !from_out {
                        return false;
                    }
                    self.probe_indoor_portal_component(to_lb, to_sel, None)
                        .is_none_or(|(_, to_out)| to_out)
                } else {
                    let from_ok = self
                        .probe_indoor_portal_component(from_lb, from_sel, None)
                        .is_none_or(|(_, out)| out);
                    if !from_ok {
                        return false;
                    }
                    self.probe_indoor_portal_component(to_lb, to_sel, None)
                        .is_none_or(|(_, out)| out)
                }
            }
        }
    }

    /// Runs a tiny indoor-only reverse BFS from `goal_node` (plus any quads in `goal_node.owner`
    /// and `goal_arrival_cells` within `arrival_radius` of `to`) to verify that an outdoor path can
    /// actually enter the destination's walkable indoor component before forward A* floods resident
    /// outdoor tiles (also determines `allow_outdoor_spillover` for indoor-to-indoor queries).
    ///
    /// Doors are treated as passable here so closed-door buildings still fall through to forward
    /// A* Pass 2 and report `PathFailureReason::BlockedByDoor` cleanly.
    fn indoor_goal_reaches_outdoor(&mut self, goal_node: NodeId, to: WorldPosition) -> bool {
        let TileOwner::Indoor { .. } = goal_node.owner else {
            return true;
        };
        let to_global = to.global_coords();
        let mut visited: HashSet<NodeId> = HashSet::new();
        let mut queue: VecDeque<NodeId> = VecDeque::new();
        visited.insert(goal_node);
        queue.push_back(goal_node);

        if self.arrival_radius > 0.0 {
            let arrival_cells = self.goal_arrival_cells.clone();
            let mut seed_cell = |owner: TileOwner, require_los: bool| {
                let Some(tile) = self.get_tile(owner) else {
                    return;
                };
                let (gx, gy) = owner_global_offset(owner);
                for (qi, q) in tile.quads.iter().enumerate() {
                    let Some(pt_global) =
                        quad_arrival_point(q, gx, gy, to_global, self.arrival_radius)
                    else {
                        continue;
                    };
                    if require_los
                        && let TileOwner::Indoor { cell_id } = owner
                        && !self.has_clear_counter_los(
                            cell_id & 0xffff_0000,
                            Some(Guid(cell_id)),
                            pt_global,
                            to_global,
                        )
                    {
                        continue;
                    }
                    let nid = NodeId {
                        owner,
                        quad: qi as u16,
                    };
                    if visited.insert(nid) {
                        queue.push_back(nid);
                    }
                }
            };
            seed_cell(goal_node.owner, false);
            for cell_id in arrival_cells {
                seed_cell(TileOwner::Indoor { cell_id }, true);
            }
        }

        // Allow climbing up `max_drop_height` in reverse so drop-in entrances remain admissible.
        let mut neighbors_buf = Vec::with_capacity(16);
        let mut expanded = 0usize;
        const MAX_REVERSE_INDOOR_EXPANSIONS: usize = 2_048;

        while let Some(node) = queue.pop_front() {
            expanded += 1;
            if expanded > MAX_REVERSE_INDOOR_EXPANSIONS {
                // Conservative fallback for giant interconnected megastructures.
                return true;
            }
            neighbors_buf.clear();
            self.collect_neighbors_for_reverse_indoor(node, &mut neighbors_buf);
            for next in neighbors_buf.drain(..) {
                if matches!(next.owner, TileOwner::Outdoor { .. }) {
                    return true;
                }
                if visited.insert(next) {
                    queue.push_back(next);
                }
            }
        }
        false
    }

    /// Finds the outdoor portal exit reachable from an indoor start position closest to
    /// `target_global`, so far-field macro terrain routing seeds outside the building footprint.
    fn nearest_reachable_outdoor_exit(
        &self,
        from: WorldPosition,
        target_global: Vector3,
    ) -> Option<Vector3> {
        let lb_owner = landblock_key(from.landblock_id);
        let start_sel = (from.landblock_id.0 & 0xffff) as u16;
        let res = self.scene.landblocks.get(&lb_owner)?;
        let (gx, gy) = lb_global_offset(lb_owner.0 & 0xffff_0000);

        let (adj, _) = build_indoor_portal_adjacency(res.asset.static_geometry.cell_volumes());
        let mut visited: HashSet<u16> = HashSet::new();
        let mut queue: VecDeque<u16> = VecDeque::new();
        visited.insert(start_sel);
        queue.push_back(start_sel);
        while let Some(u) = queue.pop_front() {
            if let Some(neighbors) = adj.get(&u) {
                for &v in neighbors {
                    if visited.insert(v) {
                        queue.push_back(v);
                    }
                }
            }
        }

        let mut best_walkable: Option<(f32, Vector3)> = None;
        let mut best_any: Option<(f32, Vector3)> = None;
        for sel in visited {
            let Some(vol) = res.asset.static_geometry.cell_volume(sel) else {
                continue;
            };
            for p in &vol.portals {
                if !matches!(p.target, CellCollisionPortalTarget::Outdoor)
                    || p.aperture_vertices.len() < 3
                {
                    continue;
                }
                let ap = portal_global_aperture(vol, p, gx, gy);
                let center = Vector3::new(
                    0.5 * (ap.min.x + ap.max.x),
                    0.5 * (ap.min.y + ap.max.y),
                    ap.min.z,
                );
                let d = (center.x - target_global.x).hypot(center.y - target_global.y);
                if !ap.is_horizontal()
                    && ap.height >= AGENT_HEADROOM_M - PORTAL_HEADROOM_QUANT_SLACK_M
                    && best_walkable.is_none_or(|(bd, _)| d < bd)
                {
                    best_walkable = Some((d, center));
                }
                if best_any.is_none_or(|(bd, _)| d < bd) {
                    best_any = Some((d, center));
                }
            }
        }
        best_walkable.or(best_any).map(|(_, pt)| pt)
    }

    /// Enumerates indoor `EnvCell` portal neighbors of `quad` in `cell_id`. When `reverse_drops`
    /// is `false`, `drop_height = src_z - dst_z` (stepping down up to `max_drop_height`); when
    /// `true`, `drop_height = dst_z - src_z` (climbing back up from a drop-in goal toward an
    /// outdoor entrance, including incoming one-way portals from neighbor cells). Stops early if
    /// `visitor` returns `false`.
    fn visit_indoor_cell_portals(
        &mut self,
        cell_id: u32,
        quad: &NavQuad,
        gx: f32,
        gy: f32,
        reverse_drops: bool,
        mut visitor: impl FnMut(&mut Self, IndoorPortalVisit) -> bool,
    ) {
        let lb = cell_id & 0xffff_0000;
        let sel = (cell_id & 0xffff) as u16;
        let mut portal_specs: Vec<CollectedPortal> = self
            .scene
            .landblocks
            .get(&Guid(lb | 0xffff))
            .and_then(|res| {
                let vol = res.asset.static_geometry.cell_volume(sel)?;
                Some(collect_merged_cell_portals(
                    vol,
                    lb,
                    false,
                    gx,
                    gy,
                    self.scene,
                    &mut self.portal_summaries,
                ))
            })
            .unwrap_or_default();

        if reverse_drops && let Some(res) = self.scene.landblocks.get(&Guid(lb | 0xffff)) {
            let existing_cells: HashSet<u16> = portal_specs
                .iter()
                .filter_map(|p| match p.target {
                    CellCollisionPortalTarget::EnvCell(s) => Some(s),
                    CellCollisionPortalTarget::Outdoor => None,
                })
                .collect();
            for vol in res.asset.static_geometry.cell_volumes() {
                if vol.cell_selector == sel || existing_cells.contains(&vol.cell_selector) {
                    continue;
                }
                if !vol
                    .portals
                    .iter()
                    .any(|p| p.target == CellCollisionPortalTarget::EnvCell(sel))
                {
                    continue;
                }
                for mut p in collect_merged_cell_portals(
                    vol,
                    lb,
                    false,
                    gx,
                    gy,
                    self.scene,
                    &mut self.portal_summaries,
                ) {
                    if p.target == CellCollisionPortalTarget::EnvCell(sel) {
                        p.target = CellCollisionPortalTarget::EnvCell(vol.cell_selector);
                        portal_specs.push(p);
                    }
                }
            }
            merge_stacked_vertical_portals(&mut portal_specs);
        }

        let q_rect = Rect2::from_quad(quad, gx, gy);

        for CollectedPortal { target, ap, .. } in portal_specs {
            let ap_rect = Rect2::from_aperture(&ap);
            let max_ap_dist = if ap.is_horizontal() { 2.2 } else { 1.2 };
            if q_rect.dist_xy(ap_rect) > max_ap_dist {
                continue;
            }
            let (px, py) = q_rect.closest_contact_xy(ap_rect);
            let q_edge_z = quad.sample_z(px - gx, py - gy);
            // Reverse drop-in search starts on the lower landing floor, which may sit up to
            // `max_drop_height` below the portal sill.
            let portal_z_reachable = if ap.is_horizontal() {
                (ap.min.z - q_edge_z).abs() <= 6.0
            } else {
                floor_clears_portal_frame(
                    &ap,
                    q_edge_z,
                    if reverse_drops {
                        self.max_drop_height
                    } else {
                        0.0
                    },
                )
            };
            if !portal_z_reachable {
                continue;
            }
            match target {
                CellCollisionPortalTarget::Outdoor => {
                    // Reject off-axis indoor quads whose approach into a ground-level exterior
                    // doorway is blocked by a flanking wall corner or prop (skip overhead
                    // skylights and portals outside step-up Z range so we never run wasted sweeps).
                    if !ap.is_horizontal()
                        && (ap.min.z - q_edge_z).abs() <= RETAIL_GROUNDED_STEP_UP_M + 1.0
                    {
                        let (ax, ay) = clamp_inside_portal_aperture(&ap, px, py);
                        let src_anchor = quad.closest_point(ax - gx, ay - gy);
                        let src_global =
                            Vector3::new(src_anchor.x + gx, src_anchor.y + gy, src_anchor.z);
                        let ap_global = Vector3::new(ax, ay, q_edge_z.max(ap.min.z));
                        if !self.indoor_portal_leg_clear(cell_id, src_global, ap_global) {
                            continue;
                        }
                    }
                    if !visitor(
                        self,
                        IndoorPortalVisit::Outdoor {
                            ap,
                            px,
                            py,
                            q_edge_z,
                        },
                    ) {
                        return;
                    }
                }
                CellCollisionPortalTarget::EnvCell(other_sel) => {
                    let other_owner = TileOwner::Indoor {
                        cell_id: lb | u32::from(other_sel),
                    };
                    let Some(other_tile) = self.get_tile(other_owner) else {
                        continue;
                    };
                    let (ogx, ogy) = owner_global_offset(other_owner);
                    for (dqi, dst_q) in other_tile.quads.iter().enumerate() {
                        let d_rect = Rect2::from_quad(dst_q, ogx, ogy);
                        if d_rect.dist_xy(ap_rect) > max_ap_dist {
                            continue;
                        }
                        let pair_dxy = q_rect.dist_xy(d_rect);
                        if pair_dxy > 2.4 {
                            continue;
                        }
                        // For vertical doorways/windows, clamp the crossing point strictly inside
                        // `ap_rect` inset from the side jambs so quads beside a wall never stitch
                        // diagonally through jambs, walls, or stacked props.
                        let (cx, cy) = if ap.is_horizontal() {
                            q_rect.closest_contact_xy(d_rect)
                        } else {
                            let (sx, sy) = q_rect.closest_contact_xy(ap_rect);
                            let (dx, dy) = d_rect.closest_contact_xy(ap_rect);
                            clamp_inside_portal_aperture(&ap, 0.5 * (sx + dx), 0.5 * (sy + dy))
                        };
                        let src_z = quad.sample_z(cx - gx, cy - gy);
                        let dst_z = dst_q.sample_z(cx - ogx, cy - ogy);
                        let enter_z = if reverse_drops { dst_z } else { src_z };
                        if !floor_clears_portal_frame(&ap, enter_z, 0.0) {
                            continue;
                        }
                        let signed_drop = if reverse_drops {
                            dst_z - src_z
                        } else {
                            src_z - dst_z
                        };
                        let dst_id = NodeId {
                            owner: other_owner,
                            quad: dqi as u16,
                        };
                        let src_pt = Vector3::new(cx, cy, src_z);
                        let dst_pt = Vector3::new(cx, cy, dst_z);
                        // Indoor upward steps strictly obey retail's grounded step-up limit (0.65m)
                        // so paths never vault sideways over ~0.8m stair banisters or railings.
                        let drop_height = if (-RETAIL_GROUNDED_STEP_UP_M
                            ..=RETAIL_GROUNDED_STEP_UP_M + 0.25)
                            .contains(&signed_drop)
                            && pair_dxy <= 1.8
                        {
                            Some(0.0)
                        } else if signed_drop > RETAIL_GROUNDED_STEP_UP_M
                            && signed_drop <= self.max_drop_height
                        {
                            Some(signed_drop)
                        } else {
                            None
                        };
                        if let Some(drop_height) = drop_height {
                            let src_anchor = quad.closest_point(cx - gx, cy - gy);
                            let dst_anchor = dst_q.closest_point(cx - ogx, cy - ogy);
                            let src_global =
                                Vector3::new(src_anchor.x + gx, src_anchor.y + gy, src_anchor.z);
                            let dst_global =
                                Vector3::new(dst_anchor.x + ogx, dst_anchor.y + ogy, dst_anchor.z);
                            let portal_z = if ap.is_horizontal() {
                                src_z.max(dst_z)
                            } else {
                                enter_z.max(ap.min.z)
                            };
                            let other_cell_id = lb | u32::from(other_sel);
                            // Always sweep in the forward travel direction so reverse drop-in
                            // checks probe the upper takeoff approach rather than upward from the
                            // lower landing into the pit wall.
                            let src_center_local = quad.center();
                            let dst_center_local = dst_q.center();
                            let src_center_global = Vector3::new(
                                src_center_local.x + gx,
                                src_center_local.y + gy,
                                src_center_local.z,
                            );
                            let dst_center_global = Vector3::new(
                                dst_center_local.x + ogx,
                                dst_center_local.y + ogy,
                                dst_center_local.z,
                            );
                            let (
                                from_cell,
                                to_cell,
                                from_global,
                                to_global,
                                from_center,
                                to_center,
                                lower_q,
                                lower_offset,
                            ) = if reverse_drops {
                                (
                                    other_cell_id,
                                    cell_id,
                                    dst_global,
                                    src_global,
                                    dst_center_global,
                                    src_center_global,
                                    quad,
                                    (gx, gy),
                                )
                            } else {
                                (
                                    cell_id,
                                    other_cell_id,
                                    src_global,
                                    dst_global,
                                    src_center_global,
                                    dst_center_global,
                                    dst_q,
                                    (ogx, ogy),
                                )
                            };
                            let portal_global = Vector3::new(cx, cy, portal_z);
                            if !self.indoor_portal_leg_clear(from_cell, from_global, portal_global)
                                || (drop_height <= 0.0
                                    && (!self.indoor_portal_leg_clear(
                                        to_cell,
                                        portal_global,
                                        to_global,
                                    ) || !self.indoor_flat_portal_floor_supported(
                                        FlatPortalCrossing {
                                            from_cell,
                                            to_cell,
                                            from_global,
                                            portal_global,
                                            to_global,
                                            from_center,
                                            to_center,
                                        },
                                    )))
                            {
                                continue;
                            }
                            let (emit_src_pt, emit_dst_pt) = if drop_height > 0.0 {
                                let Some(landing_pt) = self.resolve_drop_landing_point(
                                    from_cell,
                                    to_cell,
                                    from_global,
                                    lower_q,
                                    lower_offset,
                                    to_global,
                                ) else {
                                    continue;
                                };
                                (from_global, landing_pt)
                            } else {
                                (src_pt, dst_pt)
                            };
                            if !visitor(
                                self,
                                IndoorPortalVisit::Indoor {
                                    dst_id,
                                    src_pt: emit_src_pt,
                                    dst_pt: emit_dst_pt,
                                    drop_height,
                                },
                            ) {
                                return;
                            }
                        }
                    }
                }
            }
        }
    }

    /// Lightweight neighbor collector for `indoor_goal_reaches_outdoor` (indoor quads only,
    /// returning immediately on any `Outdoor` portal neighbor whose elevation matches within
    /// step/drop bounds without touching unrelated outdoor tiles). Includes reverse intra-tile
    /// edges so one-way intra-cell step-downs remain traversable in reverse.
    fn collect_neighbors_for_reverse_indoor(&mut self, node: NodeId, out: &mut Vec<NodeId>) {
        let TileOwner::Indoor { cell_id } = node.owner else {
            return;
        };
        let Some(tile) = self.get_tile(node.owner) else {
            return;
        };
        let Some(quad) = tile.quads.get(usize::from(node.quad)).cloned() else {
            return;
        };
        let (gx, gy) = owner_global_offset(node.owner);
        let lb = cell_id & 0xffff_0000;

        // Reverse intra-tile edges only (`src_q -> node` in the forward graph). Bidirectional flat
        // and step-up edges appear in both directions; omitting `node`'s own outgoing edges avoids
        // reversing a one-way step-down (e.g. an isolated tabletop -> floor) into a fake climb.
        for (src_qi, src_q) in tile.quads.iter().enumerate() {
            if src_qi == usize::from(node.quad) {
                continue;
            }
            if src_q.neighbors.iter().any(|e| e.target_quad == node.quad) {
                out.push(NodeId {
                    owner: node.owner,
                    quad: src_qi as u16,
                });
            }
        }

        self.visit_indoor_cell_portals(cell_id, &quad, gx, gy, true, |solver, visit| match visit {
            IndoorPortalVisit::Outdoor {
                ap,
                px,
                py,
                q_edge_z,
            } => {
                // If this `Outdoor` portal meets an opposing flush `Outdoor` portal of an
                // adjacent building module, traverse directly into that indoor cell rather than
                // treating the interior seam as an exterior entrance.
                if let Some(opposing) =
                    solver.resolve_opposing_flush_outdoor_transitions(cell_id, &ap, q_edge_z)
                {
                    for (dst_id, _) in opposing {
                        out.push(dst_id);
                    }
                    return true;
                }
                // Only count an outdoor portal as a reachable entrance if an unoccluded outdoor
                // walkable quad meets its sill at a traversable step height (rejects elevated
                // 2nd-floor windows and walled-off exterior apertures).
                if (ap.min.z - q_edge_z).abs() <= RETAIL_GROUNDED_STEP_UP_M + 1.0
                    && solver.has_walkable_outdoor_portal_approach(&ap, px, py, q_edge_z)
                {
                    out.push(NodeId {
                        owner: TileOwner::Outdoor { lb, tx: 0, ty: 0 },
                        quad: 0,
                    });
                    return false;
                }
                true
            }
            IndoorPortalVisit::Indoor { dst_id, .. } => {
                out.push(dst_id);
                true
            }
        });
    }

    /// Evaluates whether outdoor nav quad `oq` (in landblock `out_lb`) has an unobstructed,
    /// sill-clearing contact on the exterior side of outdoor portal aperture `ap`. Returns
    /// `(portal_contact_pt, out_z)` when admissible; shared by `Outdoor -> Indoor`,
    /// `Indoor -> Outdoor`, and reverse reachability.
    fn outdoor_quad_portal_contact(
        &self,
        out_lb: u32,
        oq: &NavQuad,
        ogx: f32,
        ogy: f32,
        ap: &PortalAperture,
    ) -> Option<(Vector3, f32)> {
        let ap_rect = Rect2::from_aperture(ap);
        let o_rect = Rect2::from_quad(oq, ogx, ogy);
        if o_rect.dist_xy(ap_rect) > 2.5 {
            return None;
        }
        let seg_mx = 0.5 * (ap.seg_a.0 + ap.seg_b.0);
        let seg_my = 0.5 * (ap.seg_a.1 + ap.seg_b.1);
        let (ap_cx, ap_cy) = if ap.is_horizontal() {
            (0.5 * (ap.min.x + ap.max.x), 0.5 * (ap.min.y + ap.max.y))
        } else {
            (seg_mx, seg_my)
        };
        let qx = ap_cx.clamp(o_rect.min_x, o_rect.max_x);
        let qy = ap_cy.clamp(o_rect.min_y, o_rect.max_y);
        // For vertical Outdoor portals, reject outdoor quads lying on the interior/back side of
        // the portal plane (phantom terrain quads trapped underneath hollow BuildingShells).
        if !ap.quad_on_exterior_side(o_rect, qx, qy) {
            return None;
        }
        let out_z = oq.sample_z(qx - ogx, qy - ogy);
        if !floor_clears_portal_frame(ap, out_z, 0.15)
            || (ap.min.z - out_z).abs() > RETAIL_GROUNDED_STEP_UP_M + 1.0
        {
            return None;
        }
        let (ax, ay) = clamp_inside_portal_aperture(ap, qx, qy);
        let out_pt = Vector3::new(qx, qy, out_z);
        let ap_pt = Vector3::new(ax, ay, ap.min.z);
        if !self.outdoor_portal_approach_clear(out_lb, out_pt, ap_pt, ap.height) {
            return None;
        }
        Some((ap_pt, out_z))
    }

    /// Returns `true` when at least one nearby outdoor nav quad has an unobstructed approach to
    /// `ap`'s sill matching `q_edge_z`, mirroring `Outdoor -> Indoor` entrance admission.
    fn has_walkable_outdoor_portal_approach(
        &mut self,
        ap: &PortalAperture,
        px: f32,
        py: f32,
        q_edge_z: f32,
    ) -> bool {
        for out_owner in nearby_outdoor_tiles(px, py) {
            let TileOwner::Outdoor { lb: out_lb, .. } = out_owner else {
                continue;
            };
            let Some(out_tile) = self.get_tile(out_owner) else {
                continue;
            };
            let (ogx, ogy) = owner_global_offset(out_owner);
            for oq in &out_tile.quads {
                if let Some((_, o_z)) = self.outdoor_quad_portal_contact(out_lb, oq, ogx, ogy, ap)
                    && (q_edge_z - o_z).abs() <= RETAIL_GROUNDED_STEP_UP_M + 0.5
                {
                    return true;
                }
            }
        }
        false
    }

    fn solve_resident(
        &mut self,
        from: WorldPosition,
        to: WorldPosition,
        reaches_true_goal: bool,
        macro_remaining_distance: Option<f32>,
    ) -> PathResult {
        self.allow_outdoor_spillover = true;
        self.goal_arrival_cells.clear();
        self.goal_has_outdoor_window = false;
        if !self.has_authored_portal_connectivity(from, to) {
            return empty_failure(PathFailureReason::GoalUnreachable, None);
        }
        let goal_snap_r = self.arrival_radius.max(3.0);
        let Some((goal_node, goal_pt)) = self.snap_position(to, goal_snap_r) else {
            return empty_failure(PathFailureReason::GoalOffMesh, None);
        };
        let to_global = to.global_coords();
        if !to.is_outdoor_frame() {
            if self.arrival_radius > 0.0
                && let TileOwner::Indoor { cell_id } = goal_node.owner
            {
                self.goal_arrival_cells = self.collect_indoor_arrival_cells(cell_id);
                if from.is_outdoor_frame() && self.allow_window_reach {
                    self.goal_has_outdoor_window =
                        self.indoor_goal_has_reachable_outdoor_window(cell_id, to_global);
                }
            }
            let goal_reaches_outdoor = self.indoor_goal_reaches_outdoor(goal_node, to);
            if from.is_outdoor_frame() && !goal_reaches_outdoor && !self.goal_has_outdoor_window {
                return empty_failure(PathFailureReason::GoalUnreachable, None);
            }
            if !from.is_outdoor_frame() && !goal_reaches_outdoor {
                self.allow_outdoor_spillover = false;
            }
        }
        let Some((start_node, start_pt)) = self.snap_position(from, 3.0) else {
            return empty_failure(PathFailureReason::StartOffMesh, None);
        };

        // Pass 1: strictly avoid all currently solid closed doors so alternate open doorways win.
        let endpoints = AstarEndpoints {
            start_node,
            raw_from: from.global_coords(),
            start_pt,
            goal_node,
            goal_pt,
            raw_goal: to_global,
        };
        match self.solve_endpoints(
            from,
            endpoints,
            reaches_true_goal,
            macro_remaining_distance,
            false,
        ) {
            EndpointSolveOutcome::Done(result) => result,
            EndpointSolveOutcome::TrappedStart(visited) => {
                match self.find_elevated_start_step_off(endpoints, &visited) {
                    ElevatedStartEscape::StepOff(escape_node, escape_pt) => {
                        let escaped = AstarEndpoints {
                            start_node: escape_node,
                            raw_from: escape_pt,
                            start_pt: escape_pt,
                            goal_node,
                            goal_pt,
                            raw_goal: to_global,
                        };
                        match self.solve_endpoints(
                            from,
                            escaped,
                            reaches_true_goal,
                            macro_remaining_distance,
                            true,
                        ) {
                            EndpointSolveOutcome::Done(result) => result,
                            EndpointSolveOutcome::TrappedStart(_) => {
                                empty_failure(PathFailureReason::GoalUnreachable, None)
                            }
                        }
                    }
                    ElevatedStartEscape::TooHigh => {
                        empty_failure(PathFailureReason::StartOffMesh, None)
                    }
                    ElevatedStartEscape::None => {
                        empty_failure(PathFailureReason::GoalUnreachable, None)
                    }
                }
            }
        }
    }

    /// Runs Pass 1 (closed-door avoiding) and, when blocked by a closed door, Pass 2 (approach
    /// prefix up to the first blocking door) for a resolved `(start, goal)` endpoint pair.
    fn solve_endpoints(
        &mut self,
        from: WorldPosition,
        endpoints: AstarEndpoints,
        reaches_true_goal: bool,
        macro_remaining_distance: Option<f32>,
        prepend_start_pt: bool,
    ) -> EndpointSolveOutcome {
        let AstarEndpoints {
            start_node,
            start_pt,
            ..
        } = endpoints;
        let pass1 = self.run_astar(endpoints, false);
        match pass1 {
            AstarOutcome::Reached {
                nodes,
                transitions,
                touched_door,
                terminal_pt,
            } => EndpointSolveOutcome::Done(self.build_result(PathBuildInput {
                from,
                start_pt,
                goal_pt: terminal_pt,
                nodes: &nodes,
                transitions: &transitions,
                reached_goal: reaches_true_goal,
                macro_remaining_distance,
                blocked_by_door: touched_door,
                prepend_start_pt,
            })),
            AstarOutcome::Failed {
                reason,
                saw_blocked_door,
                trapped_start,
            } => {
                // Pass 2: if closed doors blocked Pass 1, check whether opening a door makes the
                // goal reachable and return the smoothed approach prefix up to that door so
                // consumers can walk right up to it and open/unlock it cleanly!
                if saw_blocked_door
                    && !self.doors.is_empty()
                    && let AstarOutcome::Reached {
                        nodes,
                        transitions,
                        touched_door: Some(door_guid),
                        ..
                    } = self.run_astar(endpoints, true)
                {
                    if let Some(door_idx) = transitions
                        .iter()
                        .position(|t| t.blocked_door == Some(door_guid))
                    {
                        let prefix_nodes = &nodes[..=door_idx];
                        let prefix_transitions = &transitions[..door_idx];
                        let anchor_pt = if door_idx == 0 {
                            start_pt
                        } else {
                            self.quad_global_center(nodes[door_idx]).unwrap_or(start_pt)
                        };
                        let cross_pt = (transitions[door_idx].portal_left
                            + transitions[door_idx].portal_right)
                            * 0.5;
                        let approach_pt = self.door_approach_point(
                            nodes[door_idx],
                            anchor_pt,
                            door_guid,
                            Some(cross_pt),
                        );
                        let approach = self.build_result(PathBuildInput {
                            from,
                            start_pt,
                            goal_pt: approach_pt,
                            nodes: prefix_nodes,
                            transitions: prefix_transitions,
                            reached_goal: false,
                            macro_remaining_distance: None,
                            blocked_by_door: Some(door_guid),
                            prepend_start_pt,
                        });
                        return EndpointSolveOutcome::Done(PathResult {
                            reachable: false,
                            reached_goal: false,
                            waypoints: approach.waypoints,
                            drop_waypoints: approach.drop_waypoints,
                            total_distance: approach.total_distance,
                            macro_remaining_distance: None,
                            blocked_by_door: Some(door_guid),
                            failure_reason: Some(PathFailureReason::BlockedByDoor),
                        });
                    }
                    // Direct or terminal-arrival path blocked by a closed door (either same-quad
                    // or across an `arrival_radius` portal boundary): pull back in front of it.
                    let approach_node = *nodes.last().unwrap_or(&start_node);
                    let anchor_pt = if nodes.len() <= 1 {
                        start_pt
                    } else {
                        self.quad_global_center(approach_node).unwrap_or(start_pt)
                    };
                    let approach_pt =
                        self.door_approach_point(approach_node, anchor_pt, door_guid, None);
                    let approach = self.build_result(PathBuildInput {
                        from,
                        start_pt,
                        goal_pt: approach_pt,
                        nodes: &nodes,
                        transitions: &transitions,
                        reached_goal: false,
                        macro_remaining_distance: None,
                        blocked_by_door: Some(door_guid),
                        prepend_start_pt,
                    });
                    return EndpointSolveOutcome::Done(PathResult {
                        reachable: false,
                        reached_goal: false,
                        waypoints: approach.waypoints,
                        drop_waypoints: approach.drop_waypoints,
                        total_distance: approach.total_distance,
                        macro_remaining_distance: None,
                        blocked_by_door: Some(door_guid),
                        failure_reason: Some(PathFailureReason::BlockedByDoor),
                    });
                }
                if let Some(visited) = trapped_start {
                    return EndpointSolveOutcome::TrappedStart(visited);
                }
                EndpointSolveOutcome::Done(empty_failure(reason, None))
            }
        }
    }

    /// Inspects unvisited lower walkable floor quads adjacent to a trapped start island (such as
    /// standing on top of an indoor table, barrel, or crate whose drop exceeds
    /// `NAV_STEP_DOWN_MAX_M`). Returns `StepOff` when a physically walkable lower floor quad
    /// (`< START_STEP_OFF_MAX_M`) is directly reachable with clear static/dynamic geometry and an
    /// unobstructed vertical drop, `TooHigh` when only a higher open drop exists below the trapped
    /// island (`StartOffMesh`), or `None` for normal disconnected rooms or multi-story floors
    /// separated by a solid slab.
    fn find_elevated_start_step_off(
        &mut self,
        endpoints: AstarEndpoints,
        visited: &HashSet<NodeId>,
    ) -> ElevatedStartEscape {
        let start_node = endpoints.start_node;
        let start_pt = endpoints.start_pt;
        let owners: Vec<TileOwner> = match start_node.owner {
            TileOwner::Indoor { .. } => vec![start_node.owner],
            TileOwner::Outdoor { .. } => nearby_outdoor_tiles(start_pt.x, start_pt.y).collect(),
        };
        let mut best_step_off: Option<(f32, NodeId, Vector3)> = None;
        let mut saw_lower_floor_too_high = false;

        for owner in owners {
            let Some(tile) = self.get_tile(owner) else {
                continue;
            };
            let (gx, gy) = owner_global_offset(owner);
            let qx = start_pt.x - gx;
            let qy = start_pt.y - gy;
            for (qi, q) in tile.quads.iter().enumerate() {
                let cand_id = NodeId {
                    owner,
                    quad: qi as u16,
                };
                if visited.contains(&cand_id) || q.min_normal_z < self.min_slope_normal_z {
                    continue;
                }
                let local_pt = q.closest_point(qx, qy);
                let cand_pt = Vector3::new(local_pt.x + gx, local_pt.y + gy, local_pt.z);
                let dxy = (cand_pt.x - start_pt.x).hypot(cand_pt.y - start_pt.y);
                let drop = start_pt.z - cand_pt.z;
                if dxy > START_STEP_OFF_MAX_XY_M
                    || !(START_STEP_OFF_MIN_DROP_M..=ELEVATED_START_DETECT_MAX_DROP_M)
                        .contains(&drop)
                {
                    continue;
                }
                let horizontal_end = Vector3::new(cand_pt.x, cand_pt.y, start_pt.z);
                let (lb, prev_cell, horizontal_clear) = match owner {
                    TileOwner::Indoor { cell_id } => (
                        cell_id & 0xffff_0000,
                        Some(Guid(cell_id)),
                        self.indoor_portal_leg_clear(cell_id, start_pt, horizontal_end),
                    ),
                    TileOwner::Outdoor { lb, .. } => (
                        lb,
                        None,
                        self.outdoor_portal_approach_clear(
                            lb,
                            start_pt,
                            horizontal_end,
                            AGENT_HEADROOM_M,
                        ),
                    ),
                };
                if !horizontal_clear {
                    continue;
                }
                // Verify an unobstructed vertical drop over `cand_pt` so a disconnected upper
                // floor separated from a lower floor by a solid slab is not misclassified.
                let (lb_gx, lb_gy) = lb_global_offset(lb);
                let drop_top =
                    Vector3::new(cand_pt.x - lb_gx, cand_pt.y - lb_gy, start_pt.z + 0.25);
                let drop_bot = Vector3::new(cand_pt.x - lb_gx, cand_pt.y - lb_gy, cand_pt.z + 0.25);
                let vertical_clear =
                    match self.cast_static_ray_segment(lb, prev_cell, drop_top, drop_bot) {
                        Ok(None) => true,
                        Ok(Some((hit, seg_len))) => hit.distance >= seg_len - 0.10,
                        Err(()) => false,
                    };
                if !vertical_clear {
                    continue;
                }
                let seg = StepSegment {
                    cur: start_pt,
                    via: (start_pt + cand_pt) * 0.5,
                    next: cand_pt,
                };
                if self.find_blocking_door(seg).is_some()
                    || self.hits_solid_obstacle(seg, endpoints)
                    || self.hits_avoid_zone(
                        start_node.owner,
                        owner,
                        seg,
                        endpoints.goal_node.owner,
                        endpoints.raw_goal,
                    )
                {
                    continue;
                }
                if drop < START_STEP_OFF_MAX_M {
                    if best_step_off.is_none_or(|(best_d, _, _)| dxy < best_d) {
                        best_step_off = Some((dxy, cand_id, cand_pt));
                    }
                } else {
                    saw_lower_floor_too_high = true;
                }
            }
        }

        if let Some((_, id, pt)) = best_step_off {
            ElevatedStartEscape::StepOff(id, pt)
        } else if saw_lower_floor_too_high {
            ElevatedStartEscape::TooHigh
        } else {
            ElevatedStartEscape::None
        }
    }

    /// Computes a walkable approach point `DOOR_APPROACH_PULLBACK_M` back from `door_guid` inside
    /// `approach_node`'s quad. When `portal_sill` is present (a doorway transition), aligns the
    /// pullback squarely with the doorway axis instead of aiming diagonally toward an off-axis
    /// room quad center; for same-quad direct blocks (`portal_sill == None`), pulls back toward
    /// `anchor_pt` (`start_pt`).
    fn door_approach_point(
        &mut self,
        approach_node: NodeId,
        anchor_pt: Vector3,
        door_guid: Guid,
        portal_sill: Option<Vector3>,
    ) -> Vector3 {
        let door_pt = self
            .doors
            .iter()
            .find(|d| d.guid == door_guid)
            .map(|d| d.volume.pos)
            .or(portal_sill)
            .unwrap_or(anchor_pt);
        let Some(tile) = self.get_tile(approach_node.owner) else {
            return anchor_pt;
        };
        let Some(q) = tile.quads.get(usize::from(approach_node.quad)) else {
            return anchor_pt;
        };
        let (gx, gy) = owner_global_offset(approach_node.owner);
        let anchor_dx = anchor_pt.x - door_pt.x;
        let anchor_dy = anchor_pt.y - door_pt.y;
        let anchor_dist = anchor_dx.hypot(anchor_dy);

        let (desired_x, desired_y) = if let Some(sill) = portal_sill {
            // Project the doorway sill onto `q` so the pullback stays on the doorway centerline
            // whenever `q` lies on the approach side of `door_pt`.
            let local_face = q.closest_point(sill.x - gx, sill.y - gy);
            let face_dx = (local_face.x + gx) - door_pt.x;
            let face_dy = (local_face.y + gy) - door_pt.y;
            let face_dist = face_dx.hypot(face_dy);
            if face_dist > 0.20 && (face_dx * anchor_dx + face_dy * anchor_dy) > 0.0 {
                let scale = DOOR_APPROACH_PULLBACK_M / face_dist;
                (door_pt.x + face_dx * scale, door_pt.y + face_dy * scale)
            } else {
                // `q` touches `door_pt` directly: pull back perpendicular to whichever edge of `q`
                // the sill sits closest to (independent of `q`'s aspect ratio).
                let local_sill_x = sill.x - gx;
                let local_sill_y = sill.y - gy;
                let dist_min_x = (local_sill_x - q.min_x).abs();
                let dist_max_x = (q.max_x - local_sill_x).abs();
                let dist_min_y = (local_sill_y - q.min_y).abs();
                let dist_max_y = (q.max_y - local_sill_y).abs();
                if dist_min_x.min(dist_max_x) <= dist_min_y.min(dist_max_y) {
                    let sign = if dist_min_x <= dist_max_x { 1.0 } else { -1.0 };
                    (door_pt.x + sign * DOOR_APPROACH_PULLBACK_M, sill.y)
                } else {
                    let sign = if dist_min_y <= dist_max_y { 1.0 } else { -1.0 };
                    (sill.x, door_pt.y + sign * DOOR_APPROACH_PULLBACK_M)
                }
            }
        } else if anchor_dist <= DOOR_APPROACH_PULLBACK_M {
            (anchor_pt.x, anchor_pt.y)
        } else {
            let scale = DOOR_APPROACH_PULLBACK_M / anchor_dist;
            (door_pt.x + anchor_dx * scale, door_pt.y + anchor_dy * scale)
        };
        let clamped = q.closest_point(desired_x - gx, desired_y - gy);
        Vector3::new(clamped.x + gx, clamped.y + gy, clamped.z)
    }

    fn indoor_cell_allowed(&self, owner: TileOwner) -> bool {
        let TileOwner::Indoor { cell_id } = owner else {
            return true;
        };
        let cid = Guid(cell_id);
        if self.avoid_cells.contains(&cid) {
            return false;
        }
        self.corridor_cells
            .as_ref()
            .is_none_or(|corridor| corridor.contains(&cid))
    }

    fn run_astar(&mut self, ep: AstarEndpoints, allow_closed_doors: bool) -> AstarOutcome {
        let AstarEndpoints {
            start_node,
            start_pt,
            goal_node,
            goal_pt,
            raw_goal,
            ..
        } = ep;
        if start_node == goal_node {
            let seg = StepSegment {
                cur: start_pt,
                via: (start_pt + goal_pt) * 0.5,
                next: goal_pt,
            };
            let step_door = self.find_blocking_door(seg);
            if step_door.is_some() && !allow_closed_doors {
                return AstarOutcome::Failed {
                    reason: PathFailureReason::GoalUnreachable,
                    saw_blocked_door: true,
                    trapped_start: None,
                };
            }
            if self.hits_solid_obstacle(seg, ep)
                || self.hits_avoid_zone(
                    start_node.owner,
                    goal_node.owner,
                    seg,
                    goal_node.owner,
                    raw_goal,
                )
            {
                return AstarOutcome::Failed {
                    reason: PathFailureReason::GoalUnreachable,
                    saw_blocked_door: step_door.is_some(),
                    trapped_start: None,
                };
            }
            return AstarOutcome::Reached {
                nodes: vec![start_node],
                transitions: Vec::new(),
                touched_door: step_door,
                terminal_pt: goal_pt,
            };
        }

        let start_has_local_step = matches!(start_node.owner, TileOwner::Indoor { .. })
            && self.get_tile(start_node.owner).is_some_and(|tile| {
                tile.quads
                    .get(usize::from(start_node.quad))
                    .is_some_and(|q| !q.neighbors.is_empty())
            });

        let init_h = start_pt.distance(&goal_pt);
        let mut bwd_terminals: HashMap<NodeId, (Vector3, Option<Guid>)> = HashMap::new();
        let bwd = if self.indoor_cell_allowed(goal_node.owner) {
            bwd_terminals.insert(goal_node, (goal_pt, None));
            AstarFrontier::new(goal_node, init_h)
        } else {
            AstarFrontier::empty()
        };
        let mut state = BiAstarState {
            fwd: AstarFrontier::empty(),
            bwd,
            bwd_terminals,
            best_meet: None,
            saw_blocked_door: false,
            fwd_saw_blocked_door: false,
            expansions: 0,
            fwd_closed_area: 0.0,
            fwd_h_slack: 0.0,
            start_has_local_step,
            neighbors_buf: Vec::with_capacity(16),
        };
        if self.arrival_radius > 0.0
            && let Some(immediate) =
                self.seed_backward_arrival_nodes(ep, allow_closed_doors, &mut state)
        {
            return immediate;
        }
        // Keep `h_fwd` strictly admissible across all seeded `bwd_terminals` by subtracting the
        // farthest terminal's distance from `goal_pt` (triangle inequality).
        state.fwd_h_slack = state
            .bwd_terminals
            .values()
            .map(|&(pt, _)| pt.distance(&goal_pt))
            .fold(0.0_f32, f32::max);
        state.fwd = AstarFrontier::new(start_node, (init_h - state.fwd_h_slack).max(0.0));

        while state.expansions < MAX_FINE_EXPANSIONS {
            let fwd_f = state.fwd.peek_min_f();
            let bwd_f = state.bwd.peek_min_f();

            if let Some((best_total, meet)) = state.best_meet {
                // For consistent admissible heuristics, any path shorter than `best_total` must
                // lie at or above both `fwd_f` and `bwd_f`, so `max(fwd_f, bwd_f)` is valid.
                let lower_bound = match (fwd_f, bwd_f) {
                    (Some(a), Some(b)) => a.max(b),
                    (Some(a), None) => a,
                    (None, Some(b)) => b,
                    (None, None) => f32::INFINITY,
                };
                if lower_bound * BIDIR_MEET_TOLERANCE >= best_total {
                    return stitch_bidirectional_path(&state, goal_pt, meet);
                }
            }

            let expand_fwd = match (fwd_f, bwd_f) {
                (None, _) => break,
                (Some(_), None) => {
                    if state.best_meet.is_some() {
                        break;
                    }
                    // When the goal's reverse component (including all `arrival_radius` seeds) is
                    // exhausted, stop once `fwd` proves start is not a tiny trapped island.
                    if state.fwd_closed_area > MAX_TRAPPED_START_ISLAND_AREA_M2 {
                        break;
                    }
                    true
                }
                (Some(_), Some(_)) => state.fwd.heap.len() <= state.bwd.heap.len(),
            };

            self.expand_astar_frontier(expand_fwd, ep, allow_closed_doors, &mut state);
        }

        if let Some((_, meet)) = state.best_meet {
            return stitch_bidirectional_path(&state, goal_pt, meet);
        }
        if state.expansions >= MAX_FINE_EXPANSIONS {
            return AstarOutcome::Failed {
                reason: PathFailureReason::NodeBudgetExceeded,
                saw_blocked_door: state.saw_blocked_door,
                trapped_start: None,
            };
        }
        let trapped_start = (!state.fwd_saw_blocked_door
            && state.fwd_closed_area <= MAX_TRAPPED_START_ISLAND_AREA_M2)
            .then_some(state.fwd.closed);
        AstarOutcome::Failed {
            reason: PathFailureReason::GoalUnreachable,
            saw_blocked_door: state.saw_blocked_door,
            trapped_start,
        }
    }

    fn expand_astar_frontier(
        &mut self,
        forward: bool,
        ep: AstarEndpoints,
        allow_closed_doors: bool,
        state: &mut BiAstarState,
    ) {
        let Some((node, g)) = (if forward {
            state.fwd.pop_next_unclosed()
        } else {
            state.bwd.pop_next_unclosed()
        }) else {
            return;
        };
        state.expansions += 1;

        let Some((quad_center, cur_water, cur_nz, cur_area)) = self.quad_summary(node) else {
            return;
        };
        if forward {
            state.fwd_closed_area += cur_area;
        }
        let cur_pt = if node == ep.start_node {
            ep.start_pt
        } else if let Some(&(pt, _)) = state.bwd_terminals.get(&node) {
            pt
        } else {
            quad_center
        };

        let other_g = if forward {
            state.bwd.g_score.get(&node).copied()
        } else {
            state.fwd.g_score.get(&node).copied()
        };
        if let Some(og) = other_g {
            let total = g + og;
            if state.best_meet.is_none_or(|(best, _)| total < best) {
                state.best_meet = Some((total, node));
            }
        }

        state.neighbors_buf.clear();
        self.collect_neighbors_directed(node, !forward, &mut state.neighbors_buf);

        let neighbor_count = state.neighbors_buf.len();
        for idx in 0..neighbor_count {
            let tr = state.neighbors_buf[idx];
            let already_closed = if forward {
                state.fwd.closed.contains(&tr.to)
            } else {
                state.bwd.closed.contains(&tr.to)
            };
            if already_closed {
                continue;
            }
            if (forward || tr.to != ep.start_node) && !self.indoor_cell_allowed(tr.to.owner) {
                continue;
            }
            let Some((nb_center, nb_water, nb_nz, _)) = self.quad_summary(tr.to) else {
                continue;
            };
            let endpoint_exempt = if forward {
                tr.to == ep.goal_node
            } else {
                tr.to == ep.start_node
            };
            if nb_nz < self.min_slope_normal_z && !endpoint_exempt {
                continue;
            }
            let (from_node, to_node, from_pt, to_pt, step_water, step_nz) = if forward {
                let next_pt = state
                    .bwd_terminals
                    .get(&tr.to)
                    .map(|&(pt, _)| pt)
                    .unwrap_or(nb_center);
                (node, tr.to, cur_pt, next_pt, nb_water, nb_nz)
            } else {
                let prev_pt = if tr.to == ep.start_node {
                    ep.start_pt
                } else {
                    nb_center
                };
                (tr.to, node, prev_pt, cur_pt, cur_water, cur_nz)
            };
            let Some((portal_left, portal_right)) = self.clip_portal_around_solids(
                from_node.owner,
                tr.portal_left,
                tr.portal_right,
                tr.is_authored_portal,
                from_node == ep.start_node,
                ep,
            ) else {
                continue;
            };
            let via = (portal_left + portal_right) * 0.5;

            // When starting inside an indoor alcove or behind a doorframe pilaster, reject a
            // direct `raw_from -> portal` jump that clips the wall corner (on both forward and
            // backward expansions) so A* steps into an adjacent clear hall quad first.
            if state.start_has_local_step
                && from_node == ep.start_node
                && tr.is_authored_portal
                && tr.drop_height <= 0.0
                && let TileOwner::Indoor { cell_id } = from_node.owner
                && !self.indoor_portal_leg_clear(cell_id, ep.raw_from, via)
            {
                continue;
            }

            // Query-time dynamic PVS door filter (0 tile rebuild!).
            let seg = StepSegment {
                cur: from_pt,
                via,
                next: to_pt,
            };
            let mut step_door = tr.blocked_door;
            if step_door.is_none() {
                step_door = self.find_blocking_door(seg);
            }
            if step_door.is_some() {
                state.saw_blocked_door = true;
                if forward {
                    state.fwd_saw_blocked_door = true;
                }
                if !allow_closed_doors {
                    continue;
                }
            }

            // Query-time solid prop/NPC & hazard avoid-zone filters (goal-overlapping and
            // start-embedding obstacles are exempted individually inside each filter; never
            // skip all obstacles across an entire goal quad).
            if self.hits_solid_obstacle(seg, ep)
                || self.hits_avoid_zone(
                    from_node.owner,
                    to_node.owner,
                    seg,
                    ep.goal_node.owner,
                    ep.raw_goal,
                )
            {
                continue;
            }

            let mut step_cost = from_pt.distance(&via) + via.distance(&to_pt);
            if step_water {
                step_cost *= WATER_PENALTY_MULT;
            }
            if step_nz < FLAT_FLOOR_NEIGHBOR_NORMAL_Z {
                step_cost *= SLOPE_RAMP_PENALTY_MULT;
            }
            if tr.drop_height > 0.0 {
                step_cost += DROP_PENALTY_M;
            }
            if let Some(door_guid) = step_door {
                // Thin doorway vestibule cells (e.g. 0.20m thick) can overlap the same closed
                // door on both entry and exit transitions; charge the penalty once per door.
                let active_parent = if forward {
                    &state.fwd.parent
                } else {
                    &state.bwd.parent
                };
                let already_paid = active_parent
                    .get(&node)
                    .is_some_and(|(_, prev_tr)| prev_tr.blocked_door == Some(door_guid));
                if !already_paid {
                    step_cost += DOOR_PASS_PENALTY_M;
                }
            }
            let ng = g + step_cost;
            let fwd_h_slack = state.fwd_h_slack;
            let (active, other, heuristic_target) = if forward {
                (&mut state.fwd, &state.bwd, ep.goal_pt)
            } else {
                (&mut state.bwd, &state.fwd, ep.start_pt)
            };
            if active
                .g_score
                .get(&tr.to)
                .is_some_and(|&best| ng >= best - 1e-3)
            {
                continue;
            }
            active.g_score.insert(tr.to, ng);
            let mut recorded = tr;
            // Always record transitions in forward travel order (`from_node -> to_node`).
            recorded.to = to_node;
            recorded.portal_left = portal_left;
            recorded.portal_right = portal_right;
            recorded.blocked_door = step_door;
            active.parent.insert(tr.to, (node, recorded));
            let h = if forward {
                (to_pt.distance(&heuristic_target) - fwd_h_slack).max(0.0)
            } else {
                from_pt.distance(&heuristic_target)
            };
            active.heap.push(OpenEntry {
                f_cost: ng + h,
                g_cost: ng,
                key: tr.to,
            });
            if let Some(&og) = other.g_score.get(&tr.to) {
                let total = ng + og;
                if state.best_meet.is_none_or(|(best, _)| total < best) {
                    state.best_meet = Some((total, tr.to));
                }
            }
        }
    }

    /// Seeds `state.bwd` with every resident walkable quad that satisfies `check_node_arrival`
    /// within `self.arrival_radius` of `ep.raw_goal`. This ensures isolated elevated or
    /// behind-counter goals (e.g. rooftop NPCs or shopkeepers) still expand backward from their
    /// walkable approach floor rather than stranding the reverse frontier on `goal_node`.
    fn seed_backward_arrival_nodes(
        &mut self,
        ep: AstarEndpoints,
        allow_closed_doors: bool,
        state: &mut BiAstarState,
    ) -> Option<AstarOutcome> {
        let mut candidate_owners: Vec<TileOwner> = Vec::new();
        match ep.goal_node.owner {
            TileOwner::Outdoor { .. } => {
                candidate_owners.extend(nearby_outdoor_tiles(ep.raw_goal.x, ep.raw_goal.y));
            }
            TileOwner::Indoor { .. } => {
                candidate_owners.push(ep.goal_node.owner);
                for &cell_id in &self.goal_arrival_cells {
                    candidate_owners.push(TileOwner::Indoor { cell_id });
                }
                if self.goal_has_outdoor_window {
                    candidate_owners.extend(nearby_outdoor_tiles(ep.raw_goal.x, ep.raw_goal.y));
                }
            }
        }
        let mut seen_owners: HashSet<TileOwner> = HashSet::new();
        for owner in candidate_owners {
            if !seen_owners.insert(owner) || !self.indoor_cell_allowed(owner) {
                continue;
            }
            let Some(tile) = self.get_tile(owner) else {
                continue;
            };
            let quad_count = tile.quads.len();
            for qi in 0..quad_count {
                let cand = NodeId {
                    owner,
                    quad: qi as u16,
                };
                if cand == ep.goal_node {
                    continue;
                }
                if tile.quads[qi].min_normal_z < self.min_slope_normal_z && cand != ep.start_node {
                    continue;
                }
                match self.check_node_arrival(cand, ep.goal_node, ep.raw_goal, allow_closed_doors) {
                    ArrivalCheck::Arrived {
                        point,
                        blocked_door,
                    } => {
                        if cand == ep.start_node {
                            return Some(AstarOutcome::Reached {
                                nodes: vec![ep.start_node],
                                transitions: Vec::new(),
                                touched_door: blocked_door,
                                terminal_pt: point,
                            });
                        }
                        let seed_g = if blocked_door.is_some() {
                            DOOR_PASS_PENALTY_M
                        } else {
                            0.0
                        };
                        state.bwd_terminals.insert(cand, (point, blocked_door));
                        state.bwd.g_score.insert(cand, seed_g);
                        state.bwd.heap.push(OpenEntry {
                            f_cost: seed_g + point.distance(&ep.start_pt),
                            g_cost: seed_g,
                            key: cand,
                        });
                    }
                    ArrivalCheck::BlockedByDoor => {
                        state.saw_blocked_door = true;
                        if cand == ep.start_node {
                            state.fwd_saw_blocked_door = true;
                        }
                    }
                    ArrivalCheck::NotArrived => {}
                }
            }
        }
        None
    }

    fn quad_summary(&mut self, id: NodeId) -> Option<(Vector3, bool, f32, f32)> {
        let tile = self.get_tile(id.owner)?;
        let q = tile.quads.get(usize::from(id.quad))?;
        let c = q.center();
        let (gx, gy) = owner_global_offset(id.owner);
        let area = (q.max_x - q.min_x).max(0.0) * (q.max_y - q.min_y).max(0.0);
        Some((
            Vector3::new(c.x + gx, c.y + gy, c.z),
            q.is_water,
            q.min_normal_z,
            area,
        ))
    }

    fn collect_neighbors_directed(
        &mut self,
        id: NodeId,
        reverse: bool,
        out: &mut Vec<StepTransition>,
    ) {
        let Some(tile) = self.get_tile(id.owner) else {
            return;
        };
        let Some(quad) = tile.quads.get(usize::from(id.quad)) else {
            return;
        };
        let (gx, gy) = owner_global_offset(id.owner);

        // 1. Intra-tile shared-edge neighbors.
        if !reverse {
            for e in &quad.neighbors {
                out.push(StepTransition {
                    to: NodeId {
                        owner: id.owner,
                        quad: e.target_quad,
                    },
                    portal_left: Vector3::new(
                        e.portal_left.x + gx,
                        e.portal_left.y + gy,
                        e.portal_left.z,
                    ),
                    portal_right: Vector3::new(
                        e.portal_right.x + gx,
                        e.portal_right.y + gy,
                        e.portal_right.z,
                    ),
                    is_authored_portal: false,
                    drop_height: 0.0,
                    blocked_door: None,
                });
            }
        } else {
            for (src_qi, src_q) in tile.quads.iter().enumerate() {
                if src_qi == usize::from(id.quad) {
                    continue;
                }
                for e in &src_q.neighbors {
                    if e.target_quad == id.quad {
                        out.push(StepTransition {
                            to: NodeId {
                                owner: id.owner,
                                quad: src_qi as u16,
                            },
                            portal_left: Vector3::new(
                                e.portal_left.x + gx,
                                e.portal_left.y + gy,
                                e.portal_left.z,
                            ),
                            portal_right: Vector3::new(
                                e.portal_right.x + gx,
                                e.portal_right.y + gy,
                                e.portal_right.z,
                            ),
                            is_authored_portal: false,
                            drop_height: 0.0,
                            blocked_door: None,
                        });
                    }
                }
            }
        }

        match id.owner {
            TileOwner::Outdoor { lb, tx, ty } => {
                let q_min_x = quad.min_x;
                let q_max_x = quad.max_x;
                let q_min_y = quad.min_y;
                let q_max_y = quad.max_y;
                let ox = f32::from(tx) * OUTDOOR_TILE_SIZE_M;
                let oy = f32::from(ty) * OUTDOOR_TILE_SIZE_M;
                let bx = ((lb >> 24) & 0xff) as i32;
                let by = ((lb >> 16) & 0xff) as i32;
                let tiles_per_axis = OUTDOOR_TILES_PER_AXIS as i32;
                let gtx = bx * tiles_per_axis + i32::from(tx);
                let gty = by * tiles_per_axis + i32::from(ty);

                // 2. Adjacent outdoor tile borders (intra-landblock and cross-landblock).
                let mut border_dirs = [(0i32, 0i32); 4];
                let mut border_len = 0usize;
                if (q_min_x - ox).abs() < 0.08 {
                    border_dirs[border_len] = (-1, 0);
                    border_len += 1;
                }
                if (q_max_x - (ox + OUTDOOR_TILE_SIZE_M)).abs() < 0.08 {
                    border_dirs[border_len] = (1, 0);
                    border_len += 1;
                }
                if (q_min_y - oy).abs() < 0.08 {
                    border_dirs[border_len] = (0, -1);
                    border_len += 1;
                }
                if (q_max_y - (oy + OUTDOOR_TILE_SIZE_M)).abs() < 0.08 {
                    border_dirs[border_len] = (0, 1);
                    border_len += 1;
                }
                let q_rect = Rect2::from_quad(quad, gx, gy);
                let max_global_tile = 256 * tiles_per_axis;
                for &(dx, dy) in &border_dirs[..border_len] {
                    let nx = gtx + dx;
                    let ny = gty + dy;
                    if nx < 0 || ny < 0 || nx >= max_global_tile || ny >= max_global_tile {
                        continue;
                    }
                    let nb_owner = TileOwner::Outdoor {
                        lb: (((nx / tiles_per_axis) as u32) << 24)
                            | (((ny / tiles_per_axis) as u32) << 16),
                        tx: (nx % tiles_per_axis) as u8,
                        ty: (ny % tiles_per_axis) as u8,
                    };
                    let Some(nb_tile) = self.get_tile(nb_owner) else {
                        continue;
                    };
                    let (ngx, ngy) = owner_global_offset(nb_owner);
                    for (nqi, nq) in nb_tile.quads.iter().enumerate() {
                        let b_rect = Rect2::from_quad(nq, ngx, ngy);
                        let touch_x = ((q_rect.max_x - b_rect.min_x).abs() < 0.12
                            || (b_rect.max_x - q_rect.min_x).abs() < 0.12)
                            && q_rect.min_y < b_rect.max_y - 0.05
                            && b_rect.min_y < q_rect.max_y - 0.05;
                        let touch_y = ((q_rect.max_y - b_rect.min_y).abs() < 0.12
                            || (b_rect.max_y - q_rect.min_y).abs() < 0.12)
                            && q_rect.min_x < b_rect.max_x - 0.05
                            && b_rect.min_x < q_rect.max_x - 0.05;
                        if touch_x || touch_y {
                            let (pl, pr) = shared_quad_edge_offset(quad, (gx, gy), nq, (ngx, ngy));
                            let mx = 0.5 * (pl.x + pr.x);
                            let my = 0.5 * (pl.y + pr.y);
                            let q_edge_z = quad.sample_z(mx - gx, my - gy);
                            let nq_edge_z = nq.sample_z(mx - ngx, my - ngy);
                            let dz = if reverse {
                                q_edge_z - nq_edge_z
                            } else {
                                nq_edge_z - q_edge_z
                            };
                            if (-NAV_STEP_DOWN_MAX_M..=RETAIL_GROUNDED_STEP_UP_M + 0.25)
                                .contains(&dz)
                            {
                                out.push(StepTransition {
                                    to: NodeId {
                                        owner: nb_owner,
                                        quad: nqi as u16,
                                    },
                                    portal_left: pl,
                                    portal_right: pr,
                                    is_authored_portal: false,
                                    drop_height: 0.0,
                                    blocked_door: None,
                                });
                            }
                        }
                    }
                }

                // 3. Outdoor -> Indoor building entrances (authored CellPortals in this or adjacent
                //    landblocks whose portal aperture falls near this outdoor quad).
                let quad_copy = quad.clone();
                let mut candidate_entrances: Vec<(u32, PortalAperture, Vector3, f32)> = Vec::new();
                for dby in -1i32..=1 {
                    for dbx in -1i32..=1 {
                        let nbx = bx + dbx;
                        let nby = by + dby;
                        if !(0..=255).contains(&nbx) || !(0..=255).contains(&nby) {
                            continue;
                        }
                        let nlb = ((nbx as u32) << 24) | ((nby as u32) << 16);
                        let portals = self.get_landblock_outdoor_portals(nlb);
                        for &(cell_id, ap) in portals.iter() {
                            if let Some((ap_pt, src_z)) =
                                self.outdoor_quad_portal_contact(lb, &quad_copy, gx, gy, &ap)
                            {
                                candidate_entrances.push((cell_id, ap, ap_pt, src_z));
                            }
                        }
                    }
                }
                for (cell_id, ap, p_contact, src_z) in candidate_entrances {
                    // Reject flush interior seams between two adjacent building modules so outdoor
                    // quads trapped under one module never enter another through an interior seam.
                    if !self
                        .find_opposing_flush_outdoor_portals(cell_id, &ap, src_z)
                        .is_empty()
                    {
                        continue;
                    }
                    let in_owner = TileOwner::Indoor { cell_id };
                    if let Some(in_q) =
                        self.find_nearest_quad_in_tile(in_owner, p_contact, 3.0, 2.5)
                    {
                        let Some(in_tile) = self.get_tile(in_owner) else {
                            continue;
                        };
                        let Some(dst_q) = in_tile.quads.get(usize::from(in_q.quad)) else {
                            continue;
                        };
                        let (igx, igy) = owner_global_offset(in_owner);
                        let dst_z = dst_q.sample_z(p_contact.x - igx, p_contact.y - igy);
                        if (dst_z - src_z).abs() <= RETAIL_GROUNDED_STEP_UP_M + 0.5 {
                            out.push(StepTransition {
                                to: in_q,
                                portal_left: p_contact,
                                portal_right: p_contact,
                                is_authored_portal: true,
                                drop_height: 0.0,
                                blocked_door: None,
                            });
                        }
                    }
                }
            }
            TileOwner::Indoor { cell_id } => {
                // 2. Authored CellPortals (Indoor -> Indoor and Indoor -> Outdoor).
                let quad_copy = quad.clone();
                self.visit_indoor_cell_portals(
                    cell_id,
                    &quad_copy,
                    gx,
                    gy,
                    reverse,
                    |solver, visit| {
                        match visit {
                            IndoorPortalVisit::Outdoor {
                                ap,
                                px,
                                py,
                                q_edge_z,
                            } => {
                                if (ap.min.z - q_edge_z).abs() > RETAIL_GROUNDED_STEP_UP_M + 1.0 {
                                    return true;
                                }
                                // Modular building sections snapped flush edge-to-edge (same or
                                // adjacent landblock) author their meeting archway as paired
                                // opposing `Outdoor` portals. Hand off directly indoor-to-indoor
                                // without spilling onto trapped terrain under the neighbor shell.
                                if let Some(opposing) = solver
                                    .resolve_opposing_flush_outdoor_transitions(
                                        cell_id, &ap, q_edge_z,
                                    )
                                {
                                    for (dst_id, cross_pt) in opposing {
                                        out.push(StepTransition {
                                            to: dst_id,
                                            portal_left: cross_pt,
                                            portal_right: cross_pt,
                                            is_authored_portal: true,
                                            drop_height: 0.0,
                                            blocked_door: None,
                                        });
                                    }
                                    return true;
                                }
                                if !solver.allow_outdoor_spillover {
                                    return true;
                                }
                                // Connect symmetrically to EVERY unoccluded exterior-side outdoor
                                // quad touching this portal aperture (mirrors Outdoor -> Indoor).
                                for out_owner in nearby_outdoor_tiles(px, py) {
                                    let TileOwner::Outdoor { lb: out_lb, .. } = out_owner else {
                                        continue;
                                    };
                                    let Some(out_tile) = solver.get_tile(out_owner) else {
                                        continue;
                                    };
                                    let (ogx, ogy) = owner_global_offset(out_owner);
                                    for (qi, oq) in out_tile.quads.iter().enumerate() {
                                        let Some((ap_pt, o_z)) = solver
                                            .outdoor_quad_portal_contact(out_lb, oq, ogx, ogy, &ap)
                                        else {
                                            continue;
                                        };
                                        if (q_edge_z - o_z).abs() > RETAIL_GROUNDED_STEP_UP_M + 0.5
                                        {
                                            continue;
                                        }
                                        out.push(StepTransition {
                                            to: NodeId {
                                                owner: out_owner,
                                                quad: qi as u16,
                                            },
                                            portal_left: ap_pt,
                                            portal_right: ap_pt,
                                            is_authored_portal: true,
                                            drop_height: 0.0,
                                            blocked_door: None,
                                        });
                                    }
                                }
                            }
                            IndoorPortalVisit::Indoor {
                                dst_id,
                                src_pt,
                                dst_pt,
                                drop_height,
                            } => {
                                out.push(StepTransition {
                                    to: dst_id,
                                    portal_left: src_pt,
                                    portal_right: dst_pt,
                                    is_authored_portal: true,
                                    drop_height,
                                    blocked_door: None,
                                });
                            }
                        }
                        true
                    },
                );
            }
        }
    }

    /// Sweeps a static-geometry sphere of `radius` from `start` to `end` (in `lb`-local
    /// coordinates), returning `true` when the segment is degenerate (`<= MIN_STATIC_PROBE_LEN_M`)
    /// or clear of blocking geometry up to `0.08m` short of `end`. Fails closed on query error.
    fn static_sphere_sweep_clear(
        &self,
        lb: u32,
        previous_cell: Option<Guid>,
        start: Vector3,
        end: Vector3,
        radius: f32,
        ignore_walkable: bool,
    ) -> bool {
        let displacement = end - start;
        let seg_len = displacement.length();
        if !seg_len.is_finite() || seg_len <= MIN_STATIC_PROBE_LEN_M {
            return true;
        }
        let req = StaticSphereSweepRequest {
            anchor: Guid(lb | 0xffff),
            start,
            displacement,
            previous_cell,
            radius,
            filter: PhysicalCollisionFilter::ALL,
        };
        let hit = match self
            .scene
            .sweep_static_sphere_with_policy(req, CollisionQueryPolicy::AllowUncoveredQuery)
        {
            Ok(q) => q.value,
            Err(err) => {
                debug_assert!(false, "static sphere sweep failed: {err:?}");
                return false;
            }
        };
        !hit.is_some_and(|h| {
            (!ignore_walkable || h.normal.z < RETAIL_WALKABLE_NORMAL_Z)
                && h.time_of_impact * seg_len < seg_len - 0.08
        })
    }

    /// Verifies that a single indoor portal approach leg inside `cell_id` is clear of solid wall
    /// corners, stair banisters, and props using a dual-sphere static sweep (`radius = 0.42m`).
    fn indoor_portal_leg_clear(&self, cell_id: u32, a: Vector3, b: Vector3) -> bool {
        const PROBE_RADIUS_M: f32 = 0.42;
        let lb = cell_id & 0xffff_0000;
        let (gx, gy) = lb_global_offset(lb);
        for (lift, ignore_walkable) in [(0.48_f32, true), (1.18_f32, false)] {
            let start = Vector3::new(a.x - gx, a.y - gy, a.z + lift);
            let end = Vector3::new(b.x - gx, b.y - gy, b.z + lift);
            if !self.static_sphere_sweep_clear(
                lb,
                Some(Guid(cell_id)),
                start,
                end,
                PROBE_RADIUS_M,
                ignore_walkable,
            ) {
                return false;
            }
        }
        true
    }

    /// Returns `true` when static geometry provides a walkable floor within grounded step-down
    /// tolerance below `pt` (started from `cell_id`). Used to stop flat indoor portal links from
    /// bridging across open pits or shaft air gaps.
    fn indoor_floor_supported(&self, cell_id: u32, pt: Vector3, min_floor_z: f32) -> bool {
        const FLOOR_PROBE_ABOVE_M: f32 = 0.55;
        const FLOOR_PROBE_BELOW_M: f32 = 1.05;
        let lb = cell_id & 0xffff_0000;
        let (gx, gy) = lb_global_offset(lb);
        let start = Vector3::new(
            pt.x - gx,
            pt.y - gy,
            pt.z.max(min_floor_z) + FLOOR_PROBE_ABOVE_M,
        );
        let end = Vector3::new(pt.x - gx, pt.y - gy, min_floor_z - FLOOR_PROBE_BELOW_M);
        matches!(
            self.cast_static_ray_segment(lb, Some(Guid(cell_id)), start, end),
            Ok(Some((hit, _)))
                if hit.normal.z >= RETAIL_WALKABLE_NORMAL_Z
                    && hit.point.z >= min_floor_z - FLOOR_PROBE_BELOW_M
        )
    }

    /// Verifies that a flat (`drop_height <= 0.0`) indoor portal crossing `from_global ->
    /// portal_global -> to_global` has solid walkable floor underneath it rather than floating
    /// over a pit between two catwalks. Forgives hairline `<= 0.15m` doorway mesh seams right on
    /// the portal plane when both sides `0.10m` inward toward each quad's interior are supported.
    fn indoor_flat_portal_floor_supported(&self, crossing: FlatPortalCrossing) -> bool {
        const SEAM_NUDGE_M: f32 = 0.10;
        let FlatPortalCrossing {
            from_cell,
            to_cell,
            from_global,
            portal_global,
            to_global,
            from_center,
            to_center,
        } = crossing;
        let min_z = from_global.z.min(portal_global.z).min(to_global.z);
        let portal_ok = self.indoor_floor_supported(from_cell, portal_global, min_z)
            || self.indoor_floor_supported(to_cell, portal_global, min_z)
            || {
                let nudge = |interior: Vector3, cell_id: u32| {
                    let d = interior - portal_global;
                    let len = d.x.hypot(d.y);
                    if len <= 1e-3 {
                        return false;
                    }
                    let step = SEAM_NUDGE_M.min(len) / len;
                    let sample = Vector3::new(
                        portal_global.x + d.x * step,
                        portal_global.y + d.y * step,
                        portal_global.z,
                    );
                    self.indoor_floor_supported(cell_id, sample, min_z)
                };
                nudge(from_center, from_cell) && nudge(to_center, to_cell)
            };
        if !portal_ok {
            return false;
        }
        let check_leg = |cell_id: u32, a: Vector3, b: Vector3| {
            let dxy = (b.x - a.x).hypot(b.y - a.y);
            if dxy <= 0.50 {
                return true;
            }
            let mid = (a + b) * 0.5;
            self.indoor_floor_supported(cell_id, mid, a.z.min(b.z))
        };
        check_leg(from_cell, from_global, portal_global)
            && check_leg(to_cell, portal_global, to_global)
    }

    /// Selects a drop-landing point on `lower_q` offset horizontally past the overhanging upper
    /// rim so `jump-to` from `lip_pt` clears the lip and drops straight down an unobstructed shaft
    /// column onto solid floor.
    fn resolve_drop_landing_point(
        &self,
        upper_cell: u32,
        lower_cell: u32,
        lip_pt: Vector3,
        lower_q: &NavQuad,
        (lower_gx, lower_gy): (f32, f32),
        lower_rim: Vector3,
    ) -> Option<Vector3> {
        const DROP_SWEEP_RADIUS_M: f32 = 0.35;
        const DROP_SWEEP_Z_CLEARANCE_M: f32 = 0.55;
        const LOWER_QUAD_INSET_M: f32 = 0.45;
        const MAX_CENTER_STEP_M: f32 = 3.0;

        let lb = upper_cell & 0xffff_0000;
        let (lbgx, lbgy) = lb_global_offset(lb);
        let center_lx = 0.5 * (lower_q.min_x + lower_q.max_x);
        let center_ly = 0.5 * (lower_q.min_y + lower_q.max_y);
        let center_gx = center_lx + lower_gx;
        let center_gy = center_ly + lower_gy;

        let clamp_inset = |gx: f32, gy: f32| -> (f32, f32) {
            let lx = gx - lower_gx;
            let ly = gy - lower_gy;
            let cx = if lower_q.max_x - lower_q.min_x > 2.0 * LOWER_QUAD_INSET_M {
                lx.clamp(
                    lower_q.min_x + LOWER_QUAD_INSET_M,
                    lower_q.max_x - LOWER_QUAD_INSET_M,
                )
            } else {
                center_lx
            };
            let cy = if lower_q.max_y - lower_q.min_y > 2.0 * LOWER_QUAD_INSET_M {
                ly.clamp(
                    lower_q.min_y + LOWER_QUAD_INSET_M,
                    lower_q.max_y - LOWER_QUAD_INSET_M,
                )
            } else {
                center_ly
            };
            (cx + lower_gx, cy + lower_gy)
        };

        let mut dx = center_gx - lip_pt.x;
        let mut dy = center_gy - lip_pt.y;
        let mut dlen = dx.hypot(dy);
        if dlen < 0.05 {
            dx = center_gx - lower_rim.x;
            dy = center_gy - lower_rim.y;
            dlen = dx.hypot(dy);
        }

        let mut candidates: Vec<(f32, f32)> = Vec::with_capacity(5);
        let mut push_unique = |pt: (f32, f32)| {
            if !candidates
                .iter()
                .any(|&(ex, ey)| (ex - pt.0).hypot(ey - pt.1) < 0.05)
            {
                candidates.push(pt);
            }
        };
        if dlen >= 0.05 {
            let ux = dx / dlen;
            let uy = dy / dlen;
            for offset in [1.8_f32, 1.1, 2.8] {
                push_unique(clamp_inset(lip_pt.x + ux * offset, lip_pt.y + uy * offset));
            }
            if dlen <= MAX_CENTER_STEP_M {
                push_unique((center_gx, center_gy));
            }
        } else {
            push_unique((center_gx, center_gy));
        }
        push_unique(clamp_inset(lower_rim.x, lower_rim.y));

        let lip_air = Vector3::new(
            lip_pt.x - lbgx,
            lip_pt.y - lbgy,
            lip_pt.z + DROP_SWEEP_Z_CLEARANCE_M,
        );
        for (cx, cy) in candidates {
            let lz = lower_q.sample_z(cx - lower_gx, cy - lower_gy);
            let cand = Vector3::new(cx, cy, lz);
            let top_air = Vector3::new(cx - lbgx, cy - lbgy, lip_pt.z + DROP_SWEEP_Z_CLEARANCE_M);
            let bot_air = Vector3::new(cx - lbgx, cy - lbgy, lz + DROP_SWEEP_Z_CLEARANCE_M);
            if !self.static_sphere_sweep_clear(
                lb,
                Some(Guid(upper_cell)),
                lip_air,
                top_air,
                DROP_SWEEP_RADIUS_M,
                true,
            ) {
                continue;
            }
            if !self.static_sphere_sweep_clear(
                lb,
                Some(Guid(upper_cell)),
                top_air,
                bot_air,
                DROP_SWEEP_RADIUS_M,
                false,
            ) {
                continue;
            }
            if !self.indoor_floor_supported(lower_cell, cand, lz) {
                continue;
            }
            return Some(cand);
        }
        None
    }

    /// Casts a static-geometry ray from `start` to `end` (in `lb`-local coordinates), returning
    /// `Ok(None)` for degenerate segments (`<= MIN_STATIC_PROBE_LEN_M`) or unobstructed rays,
    /// `Ok(Some((hit, seg_len)))` on contact, and `Err(())` if the static query fails (callers
    /// fail closed).
    fn cast_static_ray_segment(
        &self,
        lb: u32,
        previous_cell: Option<Guid>,
        start: Vector3,
        end: Vector3,
    ) -> Result<Option<(StaticSurfaceRayHit, f32)>, ()> {
        let delta = end - start;
        let seg_len = delta.length();
        if !seg_len.is_finite() || seg_len <= MIN_STATIC_PROBE_LEN_M {
            return Ok(None);
        }
        let req = StaticSurfaceRayRequest {
            anchor: Guid(lb | 0xffff),
            start,
            direction: delta * (1.0 / seg_len),
            maximum_distance: seg_len,
            previous_cell,
            filter: PhysicalCollisionFilter::ALL,
        };
        match self
            .scene
            .cast_static_surface_ray_with_policy(req, CollisionQueryPolicy::AllowUncoveredQuery)
        {
            Ok(q) => Ok(q.value.map(|hit| (hit, seg_len))),
            Err(CollisionQueryError::MotionTransitionLimitExceeded) => Err(()),
            Err(err) => {
                debug_assert!(false, "static surface ray failed: {err:?}");
                Err(())
            }
        }
    }

    /// Collects indoor `EnvCell` IDs in the same landblock reachable within 2 undirected authored
    /// portal hops of `goal_cell_id` (excluding `goal_cell_id` itself). Covers 1-hop open doorways
    /// and 2-hop counter/vestibule pairs (e.g. customer room -> counter window -> behind-counter
    /// shopkeeper) without matching unrelated non-euclidean dungeon rooms.
    fn collect_indoor_arrival_cells(&self, goal_cell_id: u32) -> Vec<u32> {
        let lb = goal_cell_id & 0xffff_0000;
        let goal_sel = (goal_cell_id & 0xffff) as u16;
        let Some(res) = self.scene.landblocks.get(&Guid(lb | 0xffff)) else {
            return Vec::new();
        };
        let (adj, _) = build_indoor_portal_adjacency(res.asset.static_geometry.cell_volumes());
        let mut seen: HashSet<u16> = HashSet::from([goal_sel]);
        let mut out: Vec<u32> = Vec::new();
        let mut frontier = vec![goal_sel];
        for _ in 0..2 {
            let mut next = Vec::new();
            for u in frontier {
                if let Some(nbs) = adj.get(&u) {
                    for &v in nbs {
                        if seen.insert(v) {
                            out.push(lb | u32::from(v));
                            next.push(v);
                        }
                    }
                }
            }
            frontier = next;
        }
        out
    }

    /// Returns `true` when `goal_cell_id` or a 1–2 hop neighbor exposes a vertical `Outdoor`
    /// window aperture near `to_global` AND at least one exterior-side outdoor nav quad satisfies
    /// `quad_arrival_point(to_global, arrival_radius)` with clear counter-height LOS, preserving
    /// fast-fail on closed glass windows, phantom terrain quads trapped inside hollow
    /// `BuildingShell`s, and unreachable upper floors.
    fn indoor_goal_has_reachable_outdoor_window(
        &mut self,
        goal_cell_id: u32,
        to_global: Vector3,
    ) -> bool {
        let lb = goal_cell_id & 0xffff_0000;
        let (gx, gy) = lb_global_offset(lb);
        let mut window_portals: Vec<PortalAperture> = Vec::new();
        if let Some(res) = self.scene.landblocks.get(&Guid(lb | 0xffff)) {
            for cid in std::iter::once(goal_cell_id).chain(self.goal_arrival_cells.iter().copied())
            {
                let sel = (cid & 0xffff) as u16;
                let Some(vol) = res.asset.static_geometry.cell_volume(sel) else {
                    continue;
                };
                for p in &vol.portals {
                    if !matches!(p.target, CellCollisionPortalTarget::Outdoor)
                        || p.aperture_vertices.len() < 3
                    {
                        continue;
                    }
                    let ap = portal_global_aperture(vol, p, gx, gy);
                    if ap.is_horizontal() {
                        continue;
                    }
                    let ap_cx = 0.5 * (ap.min.x + ap.max.x);
                    let ap_cy = 0.5 * (ap.min.y + ap.max.y);
                    if (ap_cx - to_global.x).hypot(ap_cy - to_global.y) <= self.arrival_radius + 1.0
                        && ap.min.z <= to_global.z + ARRIVAL_RADIUS_MAX_DZ_M
                        && ap.max.z >= to_global.z
                    {
                        window_portals.push(ap);
                    }
                }
            }
        }
        if window_portals.is_empty() {
            return false;
        }
        for owner in nearby_outdoor_tiles(to_global.x, to_global.y) {
            let TileOwner::Outdoor { lb: out_lb, .. } = owner else {
                continue;
            };
            let Some(tile) = self.get_tile(owner) else {
                continue;
            };
            let (ogx, ogy) = owner_global_offset(owner);
            for q in &tile.quads {
                let Some(pt_global) =
                    quad_arrival_point(q, ogx, ogy, to_global, self.arrival_radius)
                else {
                    continue;
                };
                // Reject phantom outdoor terrain quads trapped on the interior side of a hollow
                // BuildingShell while still allowing legitimate exterior quads flush with the
                // window plane.
                let o_rect = Rect2::from_quad(q, ogx, ogy);
                let on_exterior_side = window_portals
                    .iter()
                    .any(|ap| ap.quad_on_exterior_side(o_rect, pt_global.x, pt_global.y));
                if on_exterior_side
                    && self.has_clear_counter_los(out_lb, None, pt_global, to_global)
                {
                    return true;
                }
            }
        }
        false
    }

    /// Checks unobstructed chest/counter-height static line-of-sight (`+1.25m` above the lower
    /// floor, at least `+0.45m` above the higher surface) so `arrival_radius` stops cleanly in
    /// front of a `1.0m` shop counter or exterior service window, never through a solid wall.
    fn has_clear_counter_los(
        &self,
        lb: u32,
        from_cell: Option<Guid>,
        from_global: Vector3,
        to_global: Vector3,
    ) -> bool {
        let (gx, gy) = lb_global_offset(lb);
        let probe_z =
            (from_global.z.min(to_global.z) + 1.25).max(from_global.z.max(to_global.z) + 0.45);
        let start = Vector3::new(from_global.x - gx, from_global.y - gy, probe_z);
        let end = Vector3::new(to_global.x - gx, to_global.y - gy, probe_z);
        match self.cast_static_ray_segment(lb, from_cell, start, end) {
            Ok(Some((hit, seg_len))) => hit.distance >= seg_len - 0.10,
            Ok(None) => true,
            Err(()) => false,
        }
    }

    /// Checks whether `node` satisfies `arrival_radius` for `raw_goal` (same domain/cell, adjacent
    /// portal-connected indoor cell with clear counter-height LOS, or an outdoor quad outside an
    /// exterior service window when `allow_outdoor_window_arrival` is enabled).
    fn check_node_arrival(
        &mut self,
        node: NodeId,
        goal_node: NodeId,
        raw_goal: Vector3,
        allow_closed_doors: bool,
    ) -> ArrivalCheck {
        let same_domain = same_domain_compatible(node.owner, goal_node.owner);
        let los_probe: Option<(u32, Option<Guid>)> = if same_domain {
            None
        } else if let TileOwner::Indoor { cell_id } = node.owner
            && self.goal_arrival_cells.contains(&cell_id)
        {
            Some((cell_id & 0xffff_0000, Some(Guid(cell_id))))
        } else if self.goal_has_outdoor_window
            && let TileOwner::Outdoor { lb, .. } = node.owner
            && matches!(goal_node.owner, TileOwner::Indoor { .. })
        {
            Some((lb, None))
        } else {
            return ArrivalCheck::NotArrived;
        };
        let Some(tile) = self.get_tile(node.owner) else {
            return ArrivalCheck::NotArrived;
        };
        let Some(q) = tile.quads.get(usize::from(node.quad)) else {
            return ArrivalCheck::NotArrived;
        };
        let (gx, gy) = owner_global_offset(node.owner);
        let Some(pt) = quad_arrival_point(q, gx, gy, raw_goal, self.arrival_radius) else {
            return ArrivalCheck::NotArrived;
        };
        let mut blocked_door = None;
        if let Some((los_lb, from_cell)) = los_probe {
            if !self.has_clear_counter_los(los_lb, from_cell, pt, raw_goal) {
                return ArrivalCheck::NotArrived;
            }
            let seg = StepSegment {
                cur: pt,
                via: (pt + raw_goal) * 0.5,
                next: raw_goal,
            };
            blocked_door = self.find_blocking_door(seg);
            if blocked_door.is_some() && !allow_closed_doors {
                return ArrivalCheck::BlockedByDoor;
            }
        }
        ArrivalCheck::Arrived {
            point: pt,
            blocked_door,
        }
    }

    /// Finds opposing flush `Outdoor` portals (in the same landblock or across a shared landblock
    /// border) that meet `ap` face-to-face (`dot(outward_a, outward_b) <= -0.5`, forward signed
    /// plane separation in `[-0.20, 0.80]m` from both sides, tangent-axis span overlap `>= 0.5m`,
    /// and matching Z), returning `(other_cell_id, crossing_point)` pairs. Rejects back-to-back
    /// exterior doorways facing away across a thin interior wall as well as laterally offset doors.
    fn find_opposing_flush_outdoor_portals(
        &mut self,
        cell_id: u32,
        ap: &PortalAperture,
        q_edge_z: f32,
    ) -> Vec<(u32, Vector3)> {
        const MIN_FORWARD_SEP_M: f32 = -0.20;
        const MAX_FORWARD_SEP_M: f32 = 0.80;
        const MIN_TANGENT_OVERLAP_M: f32 = 0.50;

        if ap.is_horizontal() {
            return Vec::new();
        }
        let Some((nx, ny)) = ap.outward_xy else {
            return Vec::new();
        };
        let (tx, ty) = (-ny, nx);
        let lb = cell_id & 0xffff_0000;
        let bx = ((lb >> 24) & 0xff) as i32;
        let by = ((lb >> 16) & 0xff) as i32;
        let (gx, gy) = lb_global_offset(lb);
        let seg_mx = 0.5 * (ap.seg_a.0 + ap.seg_b.0);
        let seg_my = 0.5 * (ap.seg_a.1 + ap.seg_b.1);
        let a0 = (ap.seg_a.0 - seg_mx) * tx + (ap.seg_a.1 - seg_my) * ty;
        let a1 = (ap.seg_b.0 - seg_mx) * tx + (ap.seg_b.1 - seg_my) * ty;
        let (a_lo, a_hi) = (a0.min(a1), a0.max(a1));
        let lx = seg_mx - gx;
        let ly = seg_my - gy;

        // Always inspect the owning landblock (adjacent modular BuildingShells frequently snap
        // flush inside one landblock) plus any adjacent landblock the portal borders.
        let mut lb_offsets: [(i32, i32); 3] = [(0, 0); 3];
        let mut lb_len = 1usize;
        if lx <= 1.5 && nx < -0.25 {
            lb_offsets[lb_len] = (-1, 0);
            lb_len += 1;
        } else if lx >= METERS_PER_LANDBLOCK - 1.5 && nx > 0.25 {
            lb_offsets[lb_len] = (1, 0);
            lb_len += 1;
        }
        if ly <= 1.5 && ny < -0.25 {
            lb_offsets[lb_len] = (0, -1);
            lb_len += 1;
        } else if ly >= METERS_PER_LANDBLOCK - 1.5 && ny > 0.25 {
            lb_offsets[lb_len] = (0, 1);
            lb_len += 1;
        }

        let mut matches = Vec::new();
        for &(dbx, dby) in &lb_offsets[..lb_len] {
            let nbx = bx + dbx;
            let nby = by + dby;
            if !(0..=255).contains(&nbx) || !(0..=255).contains(&nby) {
                continue;
            }
            let nlb = ((nbx as u32) << 24) | ((nby as u32) << 16);
            let portals = self.get_landblock_outdoor_portals(nlb);
            for &(other_cell_id, other_ap) in portals.iter() {
                if other_cell_id == cell_id || other_ap.is_horizontal() {
                    continue;
                }
                let Some((onx, ony)) = other_ap.outward_xy else {
                    continue;
                };
                if nx * onx + ny * ony > -0.5 {
                    continue;
                }
                let other_mx = 0.5 * (other_ap.seg_a.0 + other_ap.seg_b.0);
                let other_my = 0.5 * (other_ap.seg_a.1 + other_ap.seg_b.1);
                let forward_a = (other_mx - seg_mx) * nx + (other_my - seg_my) * ny;
                let forward_b = (seg_mx - other_mx) * onx + (seg_my - other_my) * ony;
                if !(MIN_FORWARD_SEP_M..=MAX_FORWARD_SEP_M).contains(&forward_a)
                    || !(MIN_FORWARD_SEP_M..=MAX_FORWARD_SEP_M).contains(&forward_b)
                {
                    continue;
                }
                let b0 = (other_ap.seg_a.0 - seg_mx) * tx + (other_ap.seg_a.1 - seg_my) * ty;
                let b1 = (other_ap.seg_b.0 - seg_mx) * tx + (other_ap.seg_b.1 - seg_my) * ty;
                let ov_lo = a_lo.max(b0.min(b1));
                let ov_hi = a_hi.min(b0.max(b1));
                if ov_hi - ov_lo < MIN_TANGENT_OVERLAP_M {
                    continue;
                }
                if !floor_clears_portal_frame(&other_ap, q_edge_z, 0.15)
                    || (other_ap.min.z - q_edge_z).abs() > RETAIL_GROUNDED_STEP_UP_M + 0.5
                {
                    continue;
                }
                let ov_mid = 0.5 * (ov_lo + ov_hi);
                let (cx, cy) =
                    clamp_inside_portal_aperture(ap, seg_mx + tx * ov_mid, seg_my + ty * ov_mid);
                matches.push((
                    other_cell_id,
                    Vector3::new(cx, cy, q_edge_z.max(ap.min.z).max(other_ap.min.z)),
                ));
            }
        }
        matches
    }

    /// Resolves opposing flush `Outdoor` portals into validated indoor destination quads whose
    /// floor elevation at the crossing point matches `q_edge_z` within grounded step bounds.
    /// Returns `None` when `ap` has no opposing flush portal (callers treat `ap` as a normal
    /// exterior doorway), or `Some(transitions)` when `ap` is an interior seam between adjacent
    /// building modules so callers never fall through to trapped outdoor terrain.
    fn resolve_opposing_flush_outdoor_transitions(
        &mut self,
        cell_id: u32,
        ap: &PortalAperture,
        q_edge_z: f32,
    ) -> Option<Vec<(NodeId, Vector3)>> {
        let opposing = self.find_opposing_flush_outdoor_portals(cell_id, ap, q_edge_z);
        if opposing.is_empty() {
            return None;
        }
        let mut transitions = Vec::with_capacity(opposing.len());
        for (other_cell_id, cross_pt) in opposing {
            let other_owner = TileOwner::Indoor {
                cell_id: other_cell_id,
            };
            if let Some(dst_id) = self.find_nearest_quad_in_tile(other_owner, cross_pt, 3.0, 2.5)
                && let Some(tile) = self.get_tile(other_owner)
                && let Some(dst_q) = tile.quads.get(usize::from(dst_id.quad))
            {
                let (igx, igy) = owner_global_offset(other_owner);
                let dst_z = dst_q.sample_z(cross_pt.x - igx, cross_pt.y - igy);
                if (dst_z - q_edge_z).abs() <= RETAIL_GROUNDED_STEP_UP_M + 0.5 {
                    transitions.push((dst_id, cross_pt));
                }
            }
        }
        Some(transitions)
    }

    /// Verifies that an outdoor-to-portal approach segment has body-width static clearance from
    /// building walls, corner pillars, and tunnel-hood side walls (ignoring walkable terrain/sill
    /// ramps on the lower lift).
    fn outdoor_portal_approach_clear(
        &self,
        out_lb: u32,
        out_global: Vector3,
        portal_global: Vector3,
        portal_height: f32,
    ) -> bool {
        const PROBE_RADIUS_M: f32 = 0.35;
        const HIGH_LIFT_M: f32 = 1.15;
        let horiz_len = (portal_global.x - out_global.x).hypot(portal_global.y - out_global.y);
        if horiz_len <= MIN_STATIC_PROBE_LEN_M {
            return true;
        }
        let (ogx, ogy) = lb_global_offset(out_lb);
        let base_z = out_global.z.max(portal_global.z);
        let available_headroom = (portal_global.z + portal_height) - base_z;
        let low_lift = 0.50_f32.min((available_headroom * 0.45).max(0.40));
        let lifts: &[(f32, bool)] = if available_headroom >= HIGH_LIFT_M + PROBE_RADIUS_M + 0.05 {
            &[(low_lift, true), (HIGH_LIFT_M, false)]
        } else {
            &[(low_lift, true)]
        };
        for &(lift, ignore_walkable) in lifts {
            let start = Vector3::new(out_global.x - ogx, out_global.y - ogy, base_z + lift);
            let end = Vector3::new(portal_global.x - ogx, portal_global.y - ogy, base_z + lift);
            if !self.static_sphere_sweep_clear(
                out_lb,
                None,
                start,
                end,
                PROBE_RADIUS_M,
                ignore_walkable,
            ) {
                return false;
            }
        }
        true
    }

    fn find_nearest_quad_in_tile(
        &mut self,
        owner: TileOwner,
        global_pt: Vector3,
        max_xy: f32,
        max_z: f32,
    ) -> Option<NodeId> {
        let tile = self.get_tile(owner)?;
        let (gx, gy) = owner_global_offset(owner);
        let qx = global_pt.x - gx;
        let qy = global_pt.y - gy;
        let mut best: Option<(f32, u16)> = None;
        for (qi, q) in tile.quads.iter().enumerate() {
            let dxy = q.dist_xy(qx, qy);
            let dz = (q.sample_z(qx, qy) - global_pt.z).abs();
            if dxy <= max_xy && dz <= max_z {
                let score = dxy + dz * 0.5;
                if best.is_none_or(|(b, _)| score < b) {
                    best = Some((score, qi as u16));
                }
            }
        }
        best.map(|(_, quad)| NodeId { owner, quad })
    }

    fn find_blocking_door(&self, seg: StepSegment) -> Option<Guid> {
        const DOOR_Z_MARGIN_M: f32 = 0.30;
        for door in &self.doors {
            if door.volume.blocks_segment(
                seg.cur,
                seg.via,
                DOOR_BLOCK_PAD_M,
                DOOR_BLOCK_PAD_M,
                AGENT_HEADROOM_M,
                DOOR_Z_MARGIN_M,
            ) || door.volume.blocks_segment(
                seg.via,
                seg.next,
                DOOR_BLOCK_PAD_M,
                DOOR_BLOCK_PAD_M,
                AGENT_HEADROOM_M,
                DOOR_Z_MARGIN_M,
            ) {
                return Some(door.guid);
            }
        }
        None
    }

    /// Returns `true` when `point` lies in the same indoor/outdoor domain as `solid`, within
    /// horizontal `pad`, and within vertical envelope `[z_min - below_z, z_max + above_z]`.
    fn solid_overlaps_point(
        solid: &GlobalSolid,
        owner: TileOwner,
        point: Vector3,
        pad: f32,
        below_z: f32,
        above_z: f32,
    ) -> bool {
        let same_domain = match solid.indoor_cell {
            Some(cell) => owner == TileOwner::Indoor { cell_id: cell.0 },
            None => matches!(owner, TileOwner::Outdoor { .. }),
        };
        if !same_domain {
            return false;
        }
        let (z_min, z_max) = solid.volume.z_range();
        if point.z < z_min - below_z || point.z > z_max + above_z {
            return false;
        }
        let max_dist = if solid.volume.bounds.is_some() {
            pad
        } else {
            solid.volume.radius + pad
        };
        solid.volume.horizontal_distance_2d(point.x, point.y) <= max_dist
    }

    /// Returns `true` when `solid` coincides with the query's goal entity/position or strictly
    /// embeds `ep.raw_from` (e.g. recalling inside a Life Stone collider) and should be exempted
    /// from blocking approach/escape segments and portal clipping.
    fn is_solid_exempt(&self, solid: &GlobalSolid, ep: AstarEndpoints) -> bool {
        Self::solid_overlaps_point(
            solid,
            ep.start_node.owner,
            ep.raw_from,
            START_EMBEDDED_EXEMPT_PAD_M,
            AGENT_HEADROOM_M + SOLID_Z_MARGIN_M,
            SOLID_Z_MARGIN_M,
        ) || Self::solid_overlaps_point(
            solid,
            ep.goal_node.owner,
            ep.raw_goal,
            self.arrival_radius + 0.5,
            1.5,
            1.5,
        )
    }

    /// Trims a non-authored portal segment `[pl, pr]` (intra-tile or cross-tile outdoor seam) so
    /// SSFA funnel corners never clip inside a same-domain non-exempt solid prop's
    /// `SOLID_OBSTACLE_CLEARANCE_M` envelope. Returns `None` if a solid blocks the entire width.
    fn clip_portal_around_solids(
        &self,
        owner: TileOwner,
        pl: Vector3,
        pr: Vector3,
        is_authored_portal: bool,
        is_start_node: bool,
        ep: AstarEndpoints,
    ) -> Option<(Vector3, Vector3)> {
        if self.solids.is_empty() || is_authored_portal {
            return Some((pl, pr));
        }
        let d = pr - pl;
        let len_xy = d.x.hypot(d.y);
        if len_xy < 0.05 {
            return Some((pl, pr));
        }
        let owner_is_indoor = matches!(owner, TileOwner::Indoor { .. });
        let seg_min_z = pl.z.min(pr.z);
        let seg_max_z = pl.z.max(pr.z);
        let mut lo_t = 0.0_f32;
        let mut hi_t = 1.0_f32;

        for solid in &self.solids {
            if solid.indoor_cell.is_some() != owner_is_indoor || self.is_solid_exempt(solid, ep) {
                continue;
            }
            let (z_min, z_max) = solid.volume.z_range();
            if seg_max_z + AGENT_HEADROOM_M < z_min - SOLID_Z_MARGIN_M
                || seg_min_z > z_max + SOLID_Z_MARGIN_M
            {
                continue;
            }
            let Some((t_enter, t_exit)) =
                solid
                    .volume
                    .segment_overlap_2d(pl, d, SOLID_OBSTACLE_CLEARANCE_M)
            else {
                continue;
            };
            if t_exit <= lo_t || t_enter >= hi_t {
                continue;
            }
            let (next_lo, next_hi) = if t_enter <= lo_t {
                (t_exit, hi_t)
            } else if t_exit >= hi_t || (t_enter - lo_t) >= (hi_t - t_exit) {
                (lo_t, t_enter)
            } else {
                (t_exit, hi_t)
            };
            if (next_hi - next_lo) * len_xy < 0.05 {
                // When starting inside a solid's outer clearance pad (outside its unpadded body),
                // let `blocks_segment` apply its directional outward-escape check instead of
                // collapsing all outgoing portals from `start_node`.
                if is_start_node
                    && Self::solid_overlaps_point(
                        solid,
                        ep.start_node.owner,
                        ep.start_pt,
                        SOLID_OBSTACLE_CLEARANCE_M,
                        AGENT_HEADROOM_M + SOLID_Z_MARGIN_M,
                        SOLID_Z_MARGIN_M,
                    )
                {
                    continue;
                }
                return None;
            }
            lo_t = next_lo;
            hi_t = next_hi;
        }
        Some((pl + d * lo_t, pl + d * hi_t))
    }

    fn hits_solid_obstacle(&self, seg: StepSegment, ep: AstarEndpoints) -> bool {
        for solid in &self.solids {
            // Do not block the goal entity itself (e.g., walking up to an NPC or chest) or a
            // solid strictly embedding `ep.raw_from`, while preserving domain + vertical isolation.
            if self.is_solid_exempt(solid, ep) {
                continue;
            }
            if solid.volume.blocks_segment(
                seg.cur,
                seg.via,
                SOLID_OBSTACLE_CLEARANCE_M,
                SOLID_OBSTACLE_CLEARANCE_M,
                AGENT_HEADROOM_M,
                SOLID_Z_MARGIN_M,
            ) || solid.volume.blocks_segment(
                seg.via,
                seg.next,
                SOLID_OBSTACLE_CLEARANCE_M,
                SOLID_OBSTACLE_CLEARANCE_M,
                AGENT_HEADROOM_M,
                SOLID_Z_MARGIN_M,
            ) {
                return true;
            }
        }
        false
    }

    fn hits_avoid_zone(
        &self,
        from_owner: TileOwner,
        to_owner: TileOwner,
        seg: StepSegment,
        goal_owner: TileOwner,
        raw_goal: Vector3,
    ) -> bool {
        for avoid in &self.avoids {
            let matches_step_domain = match avoid.indoor_cell {
                Some(cell) => {
                    let target = TileOwner::Indoor { cell_id: cell.0 };
                    from_owner == target || to_owner == target
                }
                None => {
                    matches!(from_owner, TileOwner::Outdoor { .. })
                        || matches!(to_owner, TileOwner::Outdoor { .. })
                }
            };
            if !matches_step_domain {
                continue;
            }
            let same_goal_domain = match avoid.indoor_cell {
                Some(cell) => goal_owner == TileOwner::Indoor { cell_id: cell.0 },
                None => matches!(goal_owner, TileOwner::Outdoor { .. }),
            };
            if same_goal_domain
                && (avoid.pos.z - raw_goal.z).abs() <= AVOID_ZONE_Z_HALF_EXTENT_M
                && (avoid.pos.x - raw_goal.x).hypot(avoid.pos.y - raw_goal.y) <= avoid.radius
            {
                continue;
            }
            let z_overlaps = seg.cur.z.min(seg.via.z).min(seg.next.z)
                <= avoid.pos.z + AVOID_ZONE_Z_HALF_EXTENT_M
                && seg.cur.z.max(seg.via.z).max(seg.next.z)
                    >= avoid.pos.z - AVOID_ZONE_Z_HALF_EXTENT_M;
            if !z_overlaps {
                continue;
            }
            if segment_enters_circle_2d(
                seg.cur.x,
                seg.cur.y,
                seg.via.x,
                seg.via.y,
                avoid.pos.x,
                avoid.pos.y,
                avoid.radius,
            ) || segment_enters_circle_2d(
                seg.via.x,
                seg.via.y,
                seg.next.x,
                seg.next.y,
                avoid.pos.x,
                avoid.pos.y,
                avoid.radius,
            ) {
                return true;
            }
        }
        false
    }

    fn build_result(&mut self, input: PathBuildInput<'_>) -> PathResult {
        let PathBuildInput {
            from,
            start_pt,
            goal_pt,
            nodes,
            transitions,
            reached_goal,
            macro_remaining_distance,
            blocked_by_door,
            prepend_start_pt,
        } = input;
        // Partition the quad corridor at authored portal and drop boundaries, running the Stupid
        // Simple Funnel Algorithm (SSFA) independently on each continuous intra-domain portal run
        // so corners pull taut cleanly while doorway sills and drops stay centered!
        let mut raw_wps: Vec<(TileOwner, Vector3, bool)> = Vec::new();
        let mut run_start = start_pt;
        let mut run_owner = nodes[0].owner;
        let mut portals: Vec<(Vector3, Vector3)> = Vec::new();

        for (i, tr) in transitions.iter().enumerate() {
            if tr.drop_height > 0.0 {
                // Directed drop contract: `waypoints[drop_idx]` is the upper takeoff lip owned by
                // the upper cell at `src_z`, and `waypoints[drop_idx + 1]` is the lower landing
                // point owned by the lower cell at `dst_z`.
                let lip_pt = tr.portal_left;
                let landing_pt = tr.portal_right;
                let pulled = funnel_pull(run_start, lip_pt, &portals);
                let last_idx = pulled.len().saturating_sub(1);
                for (pi, pt) in pulled.into_iter().enumerate() {
                    raw_wps.push((run_owner, pt, pi == last_idx));
                }
                raw_wps.push((tr.to.owner, landing_pt, false));
                run_start = landing_pt;
                run_owner = tr.to.owner;
                portals.clear();
            } else if tr.is_authored_portal {
                let via = (tr.portal_left + tr.portal_right) * 0.5;
                let pulled = funnel_pull(run_start, via, &portals);
                for pt in pulled {
                    raw_wps.push((run_owner, pt, false));
                }
                // Record the portal crossing point tagged with the destination owner.
                raw_wps.push((tr.to.owner, via, false));
                run_start = via;
                run_owner = tr.to.owner;
                portals.clear();
            } else {
                // Orient each shared-edge portal relative to the entering quad's center (NOT
                // `run_start`), so U-turns and building wrap-arounds preserve exact left/right
                // winding for SSFA instead of flipping portals and cutting through walls.
                let from_center = self.quad_global_center(nodes[i]).unwrap_or(run_start);
                let (pl, pr) = orient_portal(from_center, tr.portal_left, tr.portal_right);
                portals.push((pl, pr));
                // Track latest owner (same domain, e.g., adjacent outdoor tiles).
                run_owner = nodes[i + 1].owner;
            }
        }
        let tail = funnel_pull(run_start, goal_pt, &portals);
        for pt in tail {
            raw_wps.push((run_owner, pt, false));
        }

        // When stepping off a trapped elevated prop top onto an adjacent floor quad, keep the
        // floor landing point explicit as the first waypoint and skip the same-level alcove
        // pullout sweep (which would sweep diagonally from the elevated prop into its side wall).
        let from_global = from.global_coords();
        if prepend_start_pt {
            if raw_wps
                .first()
                .is_none_or(|(_, first_wp, _)| start_pt.distance(first_wp) >= 0.15)
            {
                raw_wps.insert(0, (nodes[0].owner, start_pt, false));
            }
        } else if let Some(&(_, first_wp, _)) = raw_wps.first()
            && let TileOwner::Indoor { cell_id } = nodes[0].owner
            && !self.indoor_portal_leg_clear(cell_id, from_global, first_wp)
        {
            let mut pullout = None;
            for cand in [
                Some(start_pt),
                self.quad_global_center(nodes[0]),
                nodes.get(1).and_then(|&n| self.quad_global_center(n)),
            ]
            .into_iter()
            .flatten()
            {
                if from_global.distance(&cand) >= 0.20
                    && self.indoor_portal_leg_clear(cell_id, from_global, cand)
                    && self.indoor_portal_leg_clear(cell_id, cand, first_wp)
                {
                    pullout = Some(cand);
                    break;
                }
            }
            if let Some(pt) = pullout {
                raw_wps.insert(0, (nodes[0].owner, pt, false));
            }
        }

        // Convert to canonical WorldPositions, deduplicating consecutive near-identical points,
        // then downsample if needed while preserving mandatory drop takeoff+landing pairs.
        let mut waypoints: Vec<WorldPosition> = Vec::with_capacity(raw_wps.len());
        let mut drop_waypoints: Vec<usize> = Vec::new();
        let mut total_distance = 0.0_f32;
        let mut prev_global = from.global_coords();
        let mut preserve_next_landing = false;

        for (owner, global_pt, is_drop) in raw_wps {
            let dist = prev_global.distance(&global_pt);
            if dist < 0.15 && !is_drop && !preserve_next_landing && !waypoints.is_empty() {
                continue;
            }
            let wp = owner_global_to_world_pos(owner, global_pt);
            if is_drop {
                drop_waypoints.push(waypoints.len());
                preserve_next_landing = true;
            } else {
                preserve_next_landing = false;
            }
            total_distance += dist;
            prev_global = global_pt;
            waypoints.push(wp);
        }
        let (waypoints, drop_waypoints) = downsample_waypoints(&waypoints, &drop_waypoints);

        PathResult {
            reachable: true,
            reached_goal,
            waypoints,
            drop_waypoints,
            total_distance,
            macro_remaining_distance,
            blocked_by_door,
            failure_reason: None,
        }
    }
}

enum IndoorPortalVisit {
    Outdoor {
        ap: PortalAperture,
        px: f32,
        py: f32,
        q_edge_z: f32,
    },
    Indoor {
        dst_id: NodeId,
        src_pt: Vector3,
        dst_pt: Vector3,
        drop_height: f32,
    },
}

#[derive(Debug, Clone, Copy)]
struct FlatPortalCrossing {
    from_cell: u32,
    to_cell: u32,
    from_global: Vector3,
    portal_global: Vector3,
    to_global: Vector3,
    from_center: Vector3,
    to_center: Vector3,
}

#[derive(Debug, Clone, Copy)]
struct AstarEndpoints {
    start_node: NodeId,
    raw_from: Vector3,
    start_pt: Vector3,
    goal_node: NodeId,
    goal_pt: Vector3,
    raw_goal: Vector3,
}

/// One search frontier (forward or backward) for bidirectional fine A*.
struct AstarFrontier {
    g_score: HashMap<NodeId, f32>,
    parent: HashMap<NodeId, (NodeId, StepTransition)>,
    closed: HashSet<NodeId>,
    heap: BinaryHeap<OpenEntry<NodeId>>,
}

impl AstarFrontier {
    fn empty() -> Self {
        Self {
            g_score: HashMap::new(),
            parent: HashMap::new(),
            closed: HashSet::new(),
            heap: BinaryHeap::new(),
        }
    }

    fn new(seed: NodeId, initial_h: f32) -> Self {
        let mut g_score = HashMap::new();
        let mut heap = BinaryHeap::new();
        g_score.insert(seed, 0.0);
        heap.push(OpenEntry {
            f_cost: initial_h,
            g_cost: 0.0,
            key: seed,
        });
        Self {
            g_score,
            parent: HashMap::new(),
            closed: HashSet::new(),
            heap,
        }
    }

    fn peek_min_f(&mut self) -> Option<f32> {
        while let Some(top) = self.heap.peek() {
            if self.closed.contains(&top.key) {
                self.heap.pop();
            } else {
                return Some(top.f_cost);
            }
        }
        None
    }

    fn pop_next_unclosed(&mut self) -> Option<(NodeId, f32)> {
        while let Some(entry) = self.heap.pop() {
            if self.closed.insert(entry.key) {
                return Some((entry.key, entry.g_cost));
            }
        }
        None
    }
}

struct BiAstarState {
    fwd: AstarFrontier,
    bwd: AstarFrontier,
    bwd_terminals: HashMap<NodeId, (Vector3, Option<Guid>)>,
    best_meet: Option<(f32, NodeId)>,
    saw_blocked_door: bool,
    fwd_saw_blocked_door: bool,
    expansions: usize,
    fwd_closed_area: f32,
    fwd_h_slack: f32,
    start_has_local_step: bool,
    neighbors_buf: Vec<StepTransition>,
}

fn stitch_bidirectional_path(state: &BiAstarState, goal_pt: Vector3, meet: NodeId) -> AstarOutcome {
    let mut nodes = vec![meet];
    let mut transitions = Vec::new();
    let mut cur = meet;
    while let Some(&(prev, tr)) = state.fwd.parent.get(&cur) {
        transitions.push(tr);
        nodes.push(prev);
        cur = prev;
    }
    nodes.reverse();
    transitions.reverse();

    cur = meet;
    while let Some(&(next, tr)) = state.bwd.parent.get(&cur) {
        transitions.push(tr);
        nodes.push(next);
        cur = next;
    }
    let (terminal_pt, arrival_door) = state
        .bwd_terminals
        .get(&cur)
        .copied()
        .unwrap_or((goal_pt, None));
    let touched_door = transitions
        .iter()
        .find_map(|tr| tr.blocked_door)
        .or(arrival_door);
    AstarOutcome::Reached {
        nodes,
        transitions,
        touched_door,
        terminal_pt,
    }
}

struct PathBuildInput<'a> {
    from: WorldPosition,
    start_pt: Vector3,
    goal_pt: Vector3,
    nodes: &'a [NodeId],
    transitions: &'a [StepTransition],
    reached_goal: bool,
    macro_remaining_distance: Option<f32>,
    blocked_by_door: Option<Guid>,
    prepend_start_pt: bool,
}

enum EndpointSolveOutcome {
    Done(PathResult),
    TrappedStart(HashSet<NodeId>),
}

enum ElevatedStartEscape {
    StepOff(NodeId, Vector3),
    TooHigh,
    None,
}

enum ArrivalCheck {
    NotArrived,
    BlockedByDoor,
    Arrived {
        point: Vector3,
        blocked_door: Option<Guid>,
    },
}

/// Builds an undirected intra-landblock `EnvCell` portal adjacency map plus the set of cell
/// selectors that have an authored `Outdoor` portal.
fn build_indoor_portal_adjacency(
    volumes: &[holtburger_content::CellVolume],
) -> (HashMap<u16, Vec<u16>>, HashSet<u16>) {
    let mut adj: HashMap<u16, Vec<u16>> = HashMap::new();
    let mut has_outdoor: HashSet<u16> = HashSet::new();
    for vol in volumes {
        let u = vol.cell_selector;
        for p in &vol.portals {
            match p.target {
                CellCollisionPortalTarget::Outdoor => {
                    has_outdoor.insert(u);
                }
                CellCollisionPortalTarget::EnvCell(v) => {
                    adj.entry(u).or_default().push(v);
                    adj.entry(v).or_default().push(u);
                }
            }
        }
    }
    (adj, has_outdoor)
}

/// Tile-local XY / world-Z obstacle box used to decide which merged quads to subdivide per query.
#[derive(Clone, Copy)]
struct LocalObstacleBox {
    min_x: f32,
    max_x: f32,
    min_y: f32,
    max_y: f32,
    min_z: f32,
    max_z: f32,
}

/// Per-domain subdivision parameters for refining quads overlapped by dynamic obstacles.
/// Indoor rooms use tighter sub-quads so stationary NPCs beside tavern tables/counters do not
/// seal physically passable `~1.0m` aisles, while outdoor tiles keep coarser splits so open
/// plazas stay compact.
#[derive(Clone, Copy)]
struct SubdivConfig {
    min_span: f32,
    target_span: f32,
    max_splits: usize,
}

impl SubdivConfig {
    const INDOOR: Self = Self {
        min_span: 0.60,
        target_span: 0.45,
        max_splits: 16,
    };
    const OUTDOOR: Self = Self {
        min_span: 1.1,
        target_span: 1.0,
        max_splits: 8,
    };
}

/// Subdivides only wide quads in `tile` overlapped by dynamic solid/avoid obstacle boxes so
/// mid-room props (fountains, pillars, NPCs, chests) cannot sever a wide merged hall or courtyard
/// quad along its centerline. Returns `None` when no quad requires splitting.
fn subdivide_tile_around_obstacles(
    tile: &NavTile,
    boxes: &[LocalObstacleBox],
    config: SubdivConfig,
) -> Option<NavTile> {
    if boxes.is_empty() || tile.quads.is_empty() {
        return None;
    }

    let SubdivConfig {
        min_span,
        target_span,
        max_splits,
    } = config;

    #[derive(Clone, Copy)]
    struct QuadGrid {
        base: u16,
        nx: usize,
        ny: usize,
    }

    let mut grids: Vec<QuadGrid> = Vec::with_capacity(tile.quads.len());
    let mut total_quads = 0usize;
    let mut any_split = false;

    for q in &tile.quads {
        let width = q.max_x - q.min_x;
        let height = q.max_y - q.min_y;
        let q_min_z = q.z00.min(q.z10).min(q.z01).min(q.z11);
        let q_max_z = q.z00.max(q.z10).max(q.z01).max(q.z11);
        let overlaps = (width > min_span || height > min_span)
            && boxes.iter().any(|b| {
                q.min_x <= b.max_x
                    && q.max_x >= b.min_x
                    && q.min_y <= b.max_y
                    && q.max_y >= b.min_y
                    && q_min_z <= b.max_z
                    && q_max_z >= b.min_z
            });
        let (nx, ny) = if overlaps {
            let sx = if width > min_span {
                ((width / target_span).ceil() as usize).clamp(2, max_splits)
            } else {
                1
            };
            let sy = if height > min_span {
                ((height / target_span).ceil() as usize).clamp(2, max_splits)
            } else {
                1
            };
            any_split = true;
            (sx, sy)
        } else {
            (1, 1)
        };
        let base = u16::try_from(total_quads).ok()?;
        total_quads = total_quads.checked_add(nx * ny)?;
        if total_quads > usize::from(u16::MAX) {
            return None;
        }
        grids.push(QuadGrid { base, nx, ny });
    }

    if !any_split {
        return None;
    }

    let mut new_quads: Vec<NavQuad> = Vec::with_capacity(total_quads);
    for (q, &grid) in tile.quads.iter().zip(&grids) {
        let dx = (q.max_x - q.min_x) / (grid.nx as f32);
        let dy = (q.max_y - q.min_y) / (grid.ny as f32);
        for iy in 0..grid.ny {
            let y0 = if iy == 0 {
                q.min_y
            } else {
                q.min_y + iy as f32 * dy
            };
            let y1 = if iy + 1 == grid.ny {
                q.max_y
            } else {
                q.min_y + (iy + 1) as f32 * dy
            };
            for ix in 0..grid.nx {
                let x0 = if ix == 0 {
                    q.min_x
                } else {
                    q.min_x + ix as f32 * dx
                };
                let x1 = if ix + 1 == grid.nx {
                    q.max_x
                } else {
                    q.min_x + (ix + 1) as f32 * dx
                };
                new_quads.push(NavQuad {
                    min_x: x0,
                    max_x: x1,
                    min_y: y0,
                    max_y: y1,
                    z00: q.sample_z(x0, y0),
                    z10: q.sample_z(x1, y0),
                    z01: q.sample_z(x0, y1),
                    z11: q.sample_z(x1, y1),
                    is_water: q.is_water,
                    min_normal_z: q.min_normal_z,
                    neighbors: Vec::new(),
                });
            }
        }
        // Internal bidirectional adjacency inside each subdivided planar quad.
        for iy in 0..grid.ny {
            for ix in 0..grid.nx {
                let idx = usize::from(grid.base) + iy * grid.nx + ix;
                if ix + 1 < grid.nx {
                    let nb = idx + 1;
                    let x = new_quads[idx].max_x;
                    let y0 = new_quads[idx].min_y;
                    let y1 = new_quads[idx].max_y;
                    let pl = Vector3::new(x, y0, q.sample_z(x, y0));
                    let pr = Vector3::new(x, y1, q.sample_z(x, y1));
                    new_quads[idx].neighbors.push(LocalNavEdge {
                        target_quad: nb as u16,
                        portal_left: pl,
                        portal_right: pr,
                    });
                    new_quads[nb].neighbors.push(LocalNavEdge {
                        target_quad: idx as u16,
                        portal_left: pl,
                        portal_right: pr,
                    });
                }
                if iy + 1 < grid.ny {
                    let nb = idx + grid.nx;
                    let y = new_quads[idx].max_y;
                    let x0 = new_quads[idx].min_x;
                    let x1 = new_quads[idx].max_x;
                    let pl = Vector3::new(x0, y, q.sample_z(x0, y));
                    let pr = Vector3::new(x1, y, q.sample_z(x1, y));
                    new_quads[idx].neighbors.push(LocalNavEdge {
                        target_quad: nb as u16,
                        portal_left: pl,
                        portal_right: pr,
                    });
                    new_quads[nb].neighbors.push(LocalNavEdge {
                        target_quad: idx as u16,
                        portal_left: pl,
                        portal_right: pr,
                    });
                }
            }
        }
    }

    // O(1) slice index lookup over a uniform 1D partition of `[lo, hi]`.
    let nearest_slice = |lo: f32, hi: f32, count: usize, coord: f32| -> usize {
        if count <= 1 || hi <= lo + 1e-6 {
            return 0;
        }
        (((coord - lo) / (hi - lo)) * (count as f32))
            .floor()
            .clamp(0.0, (count - 1) as f32) as usize
    };

    let interp_edge_z = |p0: Vector3, p1: Vector3, vertical: bool, coord: f32| -> f32 {
        let (c0, c1) = if vertical { (p0.y, p1.y) } else { (p0.x, p1.x) };
        let span = c1 - c0;
        if span.abs() < 1e-4 {
            0.5 * (p0.z + p1.z)
        } else {
            let t = ((coord - c0) / span).clamp(0.0, 1.0);
            p0.z + (p1.z - p0.z) * t
        }
    };

    for (qa_idx, qa) in tile.quads.iter().enumerate() {
        let ga = grids[qa_idx];
        for e in &qa.neighbors {
            let qb_idx = usize::from(e.target_quad);
            let Some(qb) = tile.quads.get(qb_idx) else {
                continue;
            };
            let gb = grids[qb_idx];
            // Un-subdivided pairs preserve their exact original edge (including 0-width clipped
            // point portals).
            if ga.nx == 1 && ga.ny == 1 && gb.nx == 1 && gb.ny == 1 {
                new_quads[usize::from(ga.base)]
                    .neighbors
                    .push(LocalNavEdge {
                        target_quad: gb.base,
                        portal_left: e.portal_left,
                        portal_right: e.portal_right,
                    });
                continue;
            }
            let vertical = (e.portal_left.x - e.portal_right.x).abs()
                <= (e.portal_left.y - e.portal_right.y).abs();
            let (fixed_coord, run_lo, run_hi, fixed_a, fixed_b, run_na, run_nb) = if vertical {
                let x = 0.5 * (e.portal_left.x + e.portal_right.x);
                (
                    x,
                    e.portal_left.y.min(e.portal_right.y),
                    e.portal_left.y.max(e.portal_right.y),
                    nearest_slice(qa.min_x, qa.max_x, ga.nx, x),
                    nearest_slice(qb.min_x, qb.max_x, gb.nx, x),
                    ga.ny,
                    gb.ny,
                )
            } else {
                let y = 0.5 * (e.portal_left.y + e.portal_right.y);
                (
                    y,
                    e.portal_left.x.min(e.portal_right.x),
                    e.portal_left.x.max(e.portal_right.x),
                    nearest_slice(qa.min_y, qa.max_y, ga.ny, y),
                    nearest_slice(qb.min_y, qb.max_y, gb.ny, y),
                    ga.nx,
                    gb.nx,
                )
            };
            let sub_index = |grid: QuadGrid, fixed_i: usize, run_i: usize| -> usize {
                if vertical {
                    usize::from(grid.base) + run_i * grid.nx + fixed_i
                } else {
                    usize::from(grid.base) + fixed_i * grid.nx + run_i
                }
            };
            // Preserve narrow/point clipped portals (span <= 0.05m) onto their containing slices.
            if run_hi - run_lo <= 0.05 {
                let run_mid = 0.5 * (run_lo + run_hi);
                let (ra, rb) = if vertical {
                    (
                        nearest_slice(qa.min_y, qa.max_y, ga.ny, run_mid),
                        nearest_slice(qb.min_y, qb.max_y, gb.ny, run_mid),
                    )
                } else {
                    (
                        nearest_slice(qa.min_x, qa.max_x, ga.nx, run_mid),
                        nearest_slice(qb.min_x, qb.max_x, gb.nx, run_mid),
                    )
                };
                let sa_idx = sub_index(ga, fixed_a, ra);
                let sb_idx = sub_index(gb, fixed_b, rb);
                new_quads[sa_idx].neighbors.push(LocalNavEdge {
                    target_quad: sb_idx as u16,
                    portal_left: e.portal_left,
                    portal_right: e.portal_right,
                });
                continue;
            }
            for ra in 0..run_na {
                let sa_idx = sub_index(ga, fixed_a, ra);
                let (sa_lo, sa_hi) = if vertical {
                    (new_quads[sa_idx].min_y, new_quads[sa_idx].max_y)
                } else {
                    (new_quads[sa_idx].min_x, new_quads[sa_idx].max_x)
                };
                for rb in 0..run_nb {
                    let sb_idx = sub_index(gb, fixed_b, rb);
                    let (sb_lo, sb_hi) = if vertical {
                        (new_quads[sb_idx].min_y, new_quads[sb_idx].max_y)
                    } else {
                        (new_quads[sb_idx].min_x, new_quads[sb_idx].max_x)
                    };
                    let o0 = sa_lo.max(sb_lo).max(run_lo);
                    let o1 = sa_hi.min(sb_hi).min(run_hi);
                    if o1 - o0 > 0.05 {
                        let z0 = interp_edge_z(e.portal_left, e.portal_right, vertical, o0);
                        let z1 = interp_edge_z(e.portal_left, e.portal_right, vertical, o1);
                        let (pl, pr) = if vertical {
                            (
                                Vector3::new(fixed_coord, o0, z0),
                                Vector3::new(fixed_coord, o1, z1),
                            )
                        } else {
                            (
                                Vector3::new(o0, fixed_coord, z0),
                                Vector3::new(o1, fixed_coord, z1),
                            )
                        };
                        new_quads[sa_idx].neighbors.push(LocalNavEdge {
                            target_quad: sb_idx as u16,
                            portal_left: pl,
                            portal_right: pr,
                        });
                    }
                }
            }
        }
    }

    Some(NavTile { quads: new_quads })
}

/// Returns the closest global point on `q` to `target` when it falls within `arrival_radius`
/// horizontally and `ARRIVAL_RADIUS_MAX_DZ_M` vertically.
fn quad_arrival_point(
    q: &NavQuad,
    gx: f32,
    gy: f32,
    target: Vector3,
    arrival_radius: f32,
) -> Option<Vector3> {
    let local_pt = q.closest_point(target.x - gx, target.y - gy);
    let pt = Vector3::new(local_pt.x + gx, local_pt.y + gy, local_pt.z);
    if (pt.x - target.x).hypot(pt.y - target.y) <= arrival_radius
        && (pt.z - target.z).abs() <= ARRIVAL_RADIUS_MAX_DZ_M
    {
        Some(pt)
    } else {
        None
    }
}

enum AstarOutcome {
    Reached {
        nodes: Vec<NodeId>,
        transitions: Vec<StepTransition>,
        touched_door: Option<Guid>,
        terminal_pt: Vector3,
    },
    Failed {
        reason: PathFailureReason,
        saw_blocked_door: bool,
        trapped_start: Option<HashSet<NodeId>>,
    },
}

fn empty_failure(reason: PathFailureReason, blocked_by_door: Option<Guid>) -> PathResult {
    PathResult {
        reachable: false,
        reached_goal: false,
        waypoints: Vec::new(),
        drop_waypoints: Vec::new(),
        total_distance: 0.0,
        macro_remaining_distance: None,
        blocked_by_door,
        failure_reason: Some(reason),
    }
}

fn same_domain_compatible(a: TileOwner, b: TileOwner) -> bool {
    match (a, b) {
        (TileOwner::Outdoor { .. }, TileOwner::Outdoor { .. }) => true,
        (TileOwner::Indoor { cell_id: ca }, TileOwner::Indoor { cell_id: cb }) => ca == cb,
        _ => false,
    }
}

fn lb_global_offset(lb: u32) -> (f32, f32) {
    let bx = ((lb >> 24) & 0xff) as f32;
    let by = ((lb >> 16) & 0xff) as f32;
    (bx * METERS_PER_LANDBLOCK, by * METERS_PER_LANDBLOCK)
}

fn owner_global_offset(owner: TileOwner) -> (f32, f32) {
    match owner {
        TileOwner::Outdoor { lb, .. } => lb_global_offset(lb),
        TileOwner::Indoor { cell_id } => lb_global_offset(cell_id & 0xffff_0000),
    }
}

/// Yields the 3x3 grid of outdoor navmesh tiles surrounding global XY coordinates `(gx, gy)`.
fn nearby_outdoor_tiles(global_x: f32, global_y: f32) -> impl Iterator<Item = TileOwner> {
    let bx = (global_x / METERS_PER_LANDBLOCK).floor() as i32;
    let by = (global_y / METERS_PER_LANDBLOCK).floor() as i32;
    let valid = (0..=255).contains(&bx) && (0..=255).contains(&by);
    let tiles_per_axis = OUTDOOR_TILES_PER_AXIS as i32;
    let max_global_tile = 256 * tiles_per_axis;
    let (base_gtx, base_gty) = if valid {
        let lx = global_x - bx as f32 * METERS_PER_LANDBLOCK;
        let ly = global_y - by as f32 * METERS_PER_LANDBLOCK;
        let tx = ((lx / OUTDOOR_TILE_SIZE_M).floor() as i32).clamp(0, tiles_per_axis - 1);
        let ty = ((ly / OUTDOOR_TILE_SIZE_M).floor() as i32).clamp(0, tiles_per_axis - 1);
        (bx * tiles_per_axis + tx, by * tiles_per_axis + ty)
    } else {
        (-10, -10)
    };
    (-1i32..=1).flat_map(move |dty| {
        (-1i32..=1).filter_map(move |dtx| {
            if !valid {
                return None;
            }
            let gtx = base_gtx + dtx;
            let gty = base_gty + dty;
            if gtx < 0 || gty < 0 || gtx >= max_global_tile || gty >= max_global_tile {
                return None;
            }
            Some(TileOwner::Outdoor {
                lb: (((gtx / tiles_per_axis) as u32) << 24)
                    | (((gty / tiles_per_axis) as u32) << 16),
                tx: (gtx % tiles_per_axis) as u8,
                ty: (gty % tiles_per_axis) as u8,
            })
        })
    })
}

#[derive(Debug, Clone, Copy)]
struct Rect2 {
    min_x: f32,
    max_x: f32,
    min_y: f32,
    max_y: f32,
}

impl Rect2 {
    fn from_quad(q: &NavQuad, gx: f32, gy: f32) -> Self {
        Self {
            min_x: q.min_x + gx,
            max_x: q.max_x + gx,
            min_y: q.min_y + gy,
            max_y: q.max_y + gy,
        }
    }

    fn from_aperture(ap: &PortalAperture) -> Self {
        Self {
            min_x: ap.min.x,
            max_x: ap.max.x,
            min_y: ap.min.y,
            max_y: ap.max.y,
        }
    }

    fn dist_xy(self, other: Self) -> f32 {
        let dx = if self.max_x < other.min_x {
            other.min_x - self.max_x
        } else if other.max_x < self.min_x {
            self.min_x - other.max_x
        } else {
            0.0
        };
        let dy = if self.max_y < other.min_y {
            other.min_y - self.max_y
        } else if other.max_y < self.min_y {
            self.min_y - other.max_y
        } else {
            0.0
        };
        dx.hypot(dy)
    }

    fn closest_contact_xy(self, other: Self) -> (f32, f32) {
        let cx = if self.max_x < other.min_x {
            0.5 * (self.max_x + other.min_x)
        } else if other.max_x < self.min_x {
            0.5 * (other.max_x + self.min_x)
        } else {
            0.5 * (self.min_x.max(other.min_x) + self.max_x.min(other.max_x))
        };
        let cy = if self.max_y < other.min_y {
            0.5 * (self.max_y + other.min_y)
        } else if other.max_y < self.min_y {
            0.5 * (other.max_y + self.min_y)
        } else {
            0.5 * (self.min_y.max(other.min_y) + self.max_y.min(other.max_y))
        };
        (cx, cy)
    }
}

#[derive(Debug, Clone, Copy)]
struct PortalAperture {
    min: Vector3,
    max: Vector3,
    height: f32,
    /// Precomputed classification for horizontal or gently sloped floor/ceiling openings
    /// (stairwell cutouts, bunker ramp cuts, drop shafts, skylights) vs. vertical doorways.
    horizontal: bool,
    /// Widest 2D horizontal span endpoints in global XY for vertical portals so diagonal doorways
    /// project crossing points onto the actual portal plane inset from both jambs.
    seg_a: (f32, f32),
    seg_b: (f32, f32),
    /// Unit horizontal XY outward normal pointing from the owning cell toward the target domain
    /// (outdoors for `Outdoor` portals), `None` for purely horizontal portals.
    outward_xy: Option<(f32, f32)>,
}

impl PortalAperture {
    /// Returns `true` for horizontal or gently sloped floor/ceiling apertures (stairwell cutouts,
    /// bunker ramp cuts, drop shafts).
    fn is_horizontal(self) -> bool {
        self.horizontal
    }

    /// Returns `true` when outdoor quad `rect` extends onto the exterior side of this vertical
    /// portal (`max_signed > 0.05`) and its contact point `(cx, cy)` is not deep inside the shell
    /// (`contact_signed >= -0.25`), rejecting phantom terrain quads trapped inside hollow
    /// `BuildingShell`s without false-rejecting exterior quads flush with the wall plane.
    fn quad_on_exterior_side(self, rect: Rect2, cx: f32, cy: f32) -> bool {
        if self.is_horizontal() {
            return true;
        }
        let Some((nx, ny)) = self.outward_xy else {
            return true;
        };
        let seg_mx = 0.5 * (self.seg_a.0 + self.seg_b.0);
        let seg_my = 0.5 * (self.seg_a.1 + self.seg_b.1);
        let ext_x = if nx >= 0.0 { rect.max_x } else { rect.min_x };
        let ext_y = if ny >= 0.0 { rect.max_y } else { rect.min_y };
        let max_signed = (ext_x - seg_mx) * nx + (ext_y - seg_my) * ny;
        let contact_signed = (cx - seg_mx) * nx + (cy - seg_my) * ny;
        max_signed > 0.05 && contact_signed >= -0.25
    }
}

/// Minimum lateral clearance (meters) kept from vertical portal side jambs so retail's `~0.44m`
/// player collision sphere never clips doorframe walls or adjacent props when crossing a doorway.
const PORTAL_JAMB_INSET_M: f32 = 0.55;

/// Clamps `(x, y)` onto a vertical portal's true 2D horizontal segment inset by
/// `PORTAL_JAMB_INSET_M` from both side jambs (works identically at any compass angle, including
/// 45-degree diagonal doorways), falling back to AABB clamping for horizontal/degenerate portals.
fn clamp_inside_portal_aperture(ap: &PortalAperture, x: f32, y: f32) -> (f32, f32) {
    if !ap.is_horizontal() {
        let (ax, ay) = ap.seg_a;
        let dx = ap.seg_b.0 - ax;
        let dy = ap.seg_b.1 - ay;
        let len = dx.hypot(dy);
        if len > 1e-4 {
            let t = ((x - ax) * dx + (y - ay) * dy) / (len * len);
            let t_clamped = if len > 2.0 * PORTAL_JAMB_INSET_M {
                let margin = PORTAL_JAMB_INSET_M / len;
                t.clamp(margin, 1.0 - margin)
            } else {
                0.5
            };
            return (ax + dx * t_clamped, ay + dy * t_clamped);
        }
    }
    let clamp_axis = |v: f32, lo: f32, hi: f32| {
        if hi - lo > 2.0 * PORTAL_JAMB_INSET_M {
            v.clamp(lo + PORTAL_JAMB_INSET_M, hi - PORTAL_JAMB_INSET_M)
        } else {
            0.5 * (lo + hi)
        }
    };
    (
        clamp_axis(x, ap.min.x, ap.max.x),
        clamp_axis(y, ap.min.y, ap.max.y),
    )
}

/// Vertical quantization slack subtracted from `AGENT_HEADROOM_M` when checking portal lintel
/// clearance against quantized heightfield floor elevations (`VOXEL_CH = 0.10m`).
const PORTAL_HEADROOM_QUANT_SLACK_M: f32 = 0.15;

/// Returns `true` when an actor standing on `floor_z` can step over `ap`'s sill and fit under its
/// lintel. Horizontal portals (`ap.is_horizontal()`, e.g., stairwells/shafts) always pass because
/// crossing occurs vertically rather than through a doorway frame.
fn floor_clears_portal_frame(ap: &PortalAperture, floor_z: f32, extra_sill_slack: f32) -> bool {
    if ap.is_horizontal() {
        return true;
    }
    ap.min.z <= floor_z + RETAIL_GROUNDED_STEP_UP_M + extra_sill_slack
        && ap.max.z - floor_z.max(ap.min.z) >= AGENT_HEADROOM_M - PORTAL_HEADROOM_QUANT_SLACK_M
}

fn portal_global_aperture(
    vol: &holtburger_content::CellVolume,
    portal: &holtburger_content::CellCollisionPortal,
    gx: f32,
    gy: f32,
) -> PortalAperture {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut min_z = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut max_z = f32::NEG_INFINITY;
    let mut global_verts: Vec<Vector3> = Vec::with_capacity(portal.aperture_vertices.len());
    for &raw_v in &portal.aperture_vertices {
        let v = vol.placement.origin + vol.placement.orientation.rotate_vector(raw_v);
        min_x = min_x.min(v.x);
        min_y = min_y.min(v.y);
        min_z = min_z.min(v.z);
        max_x = max_x.max(v.x);
        max_y = max_y.max(v.y);
        max_z = max_z.max(v.z);
        global_verts.push(Vector3::new(v.x + gx, v.y + gy, v.z));
    }
    let center_xy = (0.5 * (min_x + max_x) + gx, 0.5 * (min_y + max_y) + gy);
    let (seg_a, seg_b) = widest_horizontal_span(&global_verts)
        .map(|(a, b, _)| ((a.x, a.y), (b.x, b.y)))
        .unwrap_or((center_xy, center_xy));
    let outward = portal_target_direction(vol, portal);
    let horiz = outward.x.hypot(outward.y);
    let outward_xy = (horiz > 1e-4).then_some((outward.x / horiz, outward.y / horiz));
    let height = (max_z - min_z).max(0.0);
    let horizontal = is_horizontal_portal(vol, portal, height);
    PortalAperture {
        min: Vector3::new(min_x + gx, min_y + gy, min_z),
        max: Vector3::new(max_x + gx, max_y + gy, max_z),
        height,
        horizontal,
        seg_a,
        seg_b,
        outward_xy,
    }
}

/// One collected cell portal pairing its global aperture with its landblock-local seam summary
/// so slanted top/bottom edges survive same-cell merging without re-scanning cell geometry.
#[derive(Debug, Clone, Copy)]
struct CollectedPortal {
    target: CellCollisionPortalTarget,
    ap: PortalAperture,
    summary: StackedPortalSummary,
}

fn ensure_landblock_portal_summaries<'a>(
    scene: &CollisionScene,
    cache: &'a mut HashMap<u32, Vec<StackedPortalSummary>>,
    lb: u32,
) -> &'a [StackedPortalSummary] {
    cache.entry(lb).or_insert_with(|| {
        let Some(res) = scene.landblocks.get(&Guid(lb | 0xffff)) else {
            return Vec::new();
        };
        res.asset
            .static_geometry
            .cell_volumes()
            .iter()
            .flat_map(|cell_vol| {
                let from_sel = cell_vol.cell_selector;
                let origin = cell_vol.placement.origin;
                let orientation = cell_vol.placement.orientation;
                cell_vol.portals.iter().filter_map(move |p| {
                    let target_sel = match p.target {
                        CellCollisionPortalTarget::EnvCell(other) => Some(other),
                        CellCollisionPortalTarget::Outdoor => None,
                    };
                    StackedPortalSummary::from_points(
                        from_sel,
                        target_sel,
                        p.aperture_vertices
                            .iter()
                            .map(move |&raw_v| origin + orientation.rotate_vector(raw_v)),
                    )
                })
            })
            .collect()
    })
}

/// Collects a cell's authored portals as global [`PortalAperture`]s, merges vertically stacked
/// coplanar splits targeting the same neighbor, and extends any remaining short vertical slices
/// (`< STACKED_PORTAL_HEADROOM_TRIGGER_M`) using the landblock's lazily cached portal summaries
/// so multi-cell vertically split doorways expose their full physical headroom.
fn collect_merged_cell_portals(
    vol: &holtburger_content::CellVolume,
    lb: u32,
    outdoor_only: bool,
    gx: f32,
    gy: f32,
    scene: &CollisionScene,
    summary_cache: &mut HashMap<u32, Vec<StackedPortalSummary>>,
) -> Vec<CollectedPortal> {
    let origin = vol.placement.origin;
    let orientation = vol.placement.orientation;
    let mut specs: Vec<CollectedPortal> = vol
        .portals
        .iter()
        .filter(|p| {
            p.aperture_vertices.len() >= 3
                && (!outdoor_only || matches!(p.target, CellCollisionPortalTarget::Outdoor))
        })
        .filter_map(|p| {
            let target_sel = match p.target {
                CellCollisionPortalTarget::EnvCell(other) => Some(other),
                CellCollisionPortalTarget::Outdoor => None,
            };
            let summary = StackedPortalSummary::from_points(
                vol.cell_selector,
                target_sel,
                p.aperture_vertices
                    .iter()
                    .map(|&raw_v| origin + orientation.rotate_vector(raw_v)),
            )?;
            Some(CollectedPortal {
                target: p.target,
                ap: portal_global_aperture(vol, p, gx, gy),
                summary,
            })
        })
        .collect();
    merge_stacked_vertical_portals(&mut specs);

    let needs_cross_cell_headroom = specs
        .iter()
        .any(|p| !p.ap.is_horizontal() && p.ap.height < STACKED_PORTAL_HEADROOM_TRIGGER_M);
    if !needs_cross_cell_headroom {
        return specs;
    }

    let summaries = ensure_landblock_portal_summaries(scene, summary_cache, lb);
    for p in &mut specs {
        if p.ap.is_horizontal() || p.ap.height >= STACKED_PORTAL_HEADROOM_TRIGGER_M {
            continue;
        }
        let extended_max_z = resolve_stacked_vertical_portal_max_z(&p.summary, summaries);
        if extended_max_z > p.ap.max.z {
            p.ap.max.z = extended_max_z;
            p.ap.height = (p.ap.max.z - p.ap.min.z).max(0.0);
        }
    }

    specs
}

fn merge_stacked_vertical_portals(specs: &mut Vec<CollectedPortal>) {
    let mut merged_any = true;
    while merged_any {
        merged_any = false;
        let mut i = 0;
        while i < specs.len() {
            let mut j = i + 1;
            while j < specs.len() {
                let a = specs[i];
                let b = specs[j];
                let can_merge = a.target == b.target
                    && !a.ap.is_horizontal()
                    && !b.ap.is_horizontal()
                    && (a.ap.min.x - b.ap.min.x).abs() <= STACKED_PORTAL_XY_EPS
                    && (a.ap.max.x - b.ap.max.x).abs() <= STACKED_PORTAL_XY_EPS
                    && (a.ap.min.y - b.ap.min.y).abs() <= STACKED_PORTAL_XY_EPS
                    && (a.ap.max.y - b.ap.max.y).abs() <= STACKED_PORTAL_XY_EPS
                    && a.ap.max.z >= b.ap.min.z - STACKED_PORTAL_Z_TOUCH_EPS
                    && b.ap.max.z >= a.ap.min.z - STACKED_PORTAL_Z_TOUCH_EPS;
                if can_merge {
                    let min = Vector3::new(
                        a.ap.min.x.min(b.ap.min.x),
                        a.ap.min.y.min(b.ap.min.y),
                        a.ap.min.z.min(b.ap.min.z),
                    );
                    let max = Vector3::new(
                        a.ap.max.x.max(b.ap.max.x),
                        a.ap.max.y.max(b.ap.max.y),
                        a.ap.max.z.max(b.ap.max.z),
                    );
                    let lower = if a.ap.min.z <= b.ap.min.z { a.ap } else { b.ap };
                    specs[i].ap = PortalAperture {
                        min,
                        max,
                        height: (max.z - min.z).max(0.0),
                        horizontal: false,
                        seg_a: lower.seg_a,
                        seg_b: lower.seg_b,
                        outward_xy: lower.outward_xy.or(a.ap.outward_xy).or(b.ap.outward_xy),
                    };
                    specs[i].summary.merge_with(b.summary);
                    specs.swap_remove(j);
                    merged_any = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
    }
}

fn tri_area_2d(a: Vector3, b: Vector3, c: Vector3) -> f32 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn orient_portal(from: Vector3, p0: Vector3, p1: Vector3) -> (Vector3, Vector3) {
    // Ensure `left` is CCW (positive cross product) relative to `from -> right`.
    if tri_area_2d(from, p1, p0) >= 0.0 {
        (p0, p1)
    } else {
        (p1, p0)
    }
}

/// Stupid Simple Funnel Algorithm (SSFA) pulling a string taut across a sequence of oriented
/// `(left, right)` portal edges from `start` to `end`, returning waypoints excluding `start`.
fn funnel_pull(start: Vector3, end: Vector3, portals: &[(Vector3, Vector3)]) -> Vec<Vector3> {
    if portals.is_empty() {
        return vec![end];
    }
    let mut list: Vec<(Vector3, Vector3)> = Vec::with_capacity(portals.len() + 2);
    list.push((start, start));
    list.extend_from_slice(portals);
    list.push((end, end));

    let mut out = Vec::new();
    let mut apex = start;
    let mut left = start;
    let mut right = start;
    let mut left_idx = 0usize;
    let mut right_idx = 0usize;

    let mut i = 1usize;
    while i < list.len() {
        let (p_left, p_right) = list[i];

        // Tighten right side.
        if tri_area_2d(apex, right, p_right) >= 0.0 {
            if apex.distance(&right) < 1e-4 || tri_area_2d(apex, left, p_right) < 0.0 {
                right = p_right;
                right_idx = i;
            } else {
                out.push(left);
                apex = left;
                let apex_idx = left_idx;
                left = apex;
                right = apex;
                left_idx = apex_idx;
                right_idx = apex_idx;
                i = apex_idx + 1;
                continue;
            }
        }

        // Tighten left side.
        if tri_area_2d(apex, left, p_left) <= 0.0 {
            if apex.distance(&left) < 1e-4 || tri_area_2d(apex, right, p_left) > 0.0 {
                left = p_left;
                left_idx = i;
            } else {
                out.push(right);
                apex = right;
                let apex_idx = right_idx;
                left = apex;
                right = apex;
                left_idx = apex_idx;
                right_idx = apex_idx;
                i = apex_idx + 1;
                continue;
            }
        }

        i += 1;
    }

    if out.last().is_none_or(|p| p.distance(&end) > 0.1) {
        out.push(end);
    }
    out
}

fn global_to_outdoor_position(global: Vector3) -> WorldPosition {
    let bx = (global.x / METERS_PER_LANDBLOCK).floor().clamp(0.0, 255.0) as u32;
    let by = (global.y / METERS_PER_LANDBLOCK).floor().clamp(0.0, 255.0) as u32;
    let lx = global.x - bx as f32 * METERS_PER_LANDBLOCK;
    let ly = global.y - by as f32 * METERS_PER_LANDBLOCK;
    let pos = WorldPosition {
        landblock_id: Guid((bx << 24) | (by << 16) | 1),
        coords: Vector3::new(lx, ly, global.z),
        rotation: Quaternion::identity(),
    };
    pos.normalize_outdoor_landblock_frame().unwrap_or(pos)
}

fn owner_global_to_world_pos(owner: TileOwner, global: Vector3) -> WorldPosition {
    match owner {
        TileOwner::Outdoor { .. } => global_to_outdoor_position(global),
        TileOwner::Indoor { cell_id } => {
            let (gx, gy) = lb_global_offset(cell_id & 0xffff_0000);
            WorldPosition {
                landblock_id: Guid(cell_id),
                coords: Vector3::new(global.x - gx, global.y - gy, global.z),
                rotation: Quaternion::identity(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RETAIL_WALKABLE_NORMAL_Z;
    use crate::spatial::differential_fixtures::{
        flat_terrain_at_z as fixture_flat_terrain_at_z, make_quad_collider,
    };
    use holtburger_common::Plane;
    use holtburger_content::{
        CellCollisionPortal, CellVisibility, CellVolume, LandblockColliders,
        LandblockCollisionAsset, LandblockPlacement, PlacedCollider, StaticColliderPlacement,
        TerrainCollisionSurface,
    };

    fn flat_terrain(owner: Guid, z: f32) -> TerrainCollisionSurface {
        fixture_flat_terrain_at_z(owner.0, z)
    }

    fn make_quad(
        verts: Vec<Vector3>,
        normal: Vector3,
        placement: StaticColliderPlacement,
    ) -> PlacedCollider {
        make_quad_collider(verts, normal, placement)
    }

    fn floor_quad(
        min_x: f32,
        min_y: f32,
        max_x: f32,
        max_y: f32,
        z: f32,
        cell_id: u32,
    ) -> PlacedCollider {
        make_quad(
            vec![
                Vector3::new(min_x, min_y, z),
                Vector3::new(max_x, min_y, z),
                Vector3::new(max_x, max_y, z),
                Vector3::new(min_x, max_y, z),
            ],
            Vector3::new(0.0, 0.0, 1.0),
            StaticColliderPlacement::EnvCellShell { cell_id },
        )
    }

    fn wall_x(
        x: f32,
        y0: f32,
        y1: f32,
        z0: f32,
        z1: f32,
        nx: f32,
        placement: StaticColliderPlacement,
    ) -> PlacedCollider {
        make_quad(
            vec![
                Vector3::new(x, y0, z0),
                Vector3::new(x, y1, z0),
                Vector3::new(x, y1, z1),
                Vector3::new(x, y0, z1),
            ],
            Vector3::new(nx, 0.0, 0.0),
            placement,
        )
    }

    fn wall_y(
        x0: f32,
        x1: f32,
        y: f32,
        z0: f32,
        z1: f32,
        ny: f32,
        placement: StaticColliderPlacement,
    ) -> PlacedCollider {
        make_quad(
            vec![
                Vector3::new(x0, y, z0),
                Vector3::new(x1, y, z0),
                Vector3::new(x1, y, z1),
                Vector3::new(x0, y, z1),
            ],
            Vector3::new(0.0, ny, 0.0),
            placement,
        )
    }

    fn make_portal(
        target: CellCollisionPortalTarget,
        normal: Vector3,
        d: f32,
        aperture_vertices: Vec<Vector3>,
    ) -> CellCollisionPortal {
        CellCollisionPortal {
            target,
            plane: Plane { normal, d },
            aperture_vertices,
            reciprocal_visibility_vertices: None,
            positive_side: false,
            outdoor_building: None,
        }
    }

    fn test_pos(landblock_id: u32, x: f32, y: f32, z: f32) -> WorldPosition {
        WorldPosition {
            landblock_id: Guid(landblock_id),
            coords: Vector3::new(x, y, z),
            rotation: Quaternion::identity(),
        }
    }

    fn default_request<'a>(from: WorldPosition, to: WorldPosition) -> PathRequest<'a> {
        PathRequest {
            from,
            to,
            max_drop_height: 0.0,
            arrival_radius: 1.0,
            allow_window_reach: false,
            min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
            blocking_doors: &[],
            solid_obstacles: &[],
            avoid_zones: &[],
            avoid_cells: &[],
            corridor_cells: None,
            macro_terrain: None,
        }
    }

    fn insert_flat_scene(
        lb: u32,
        colliders: Vec<PlacedCollider>,
        volumes: Vec<CellVolume>,
    ) -> CollisionScene {
        let owner = Guid(lb | 0xffff);
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain(owner, 0.0),
                static_geometry: LandblockColliders::new(colliders, volumes),
            })
            .unwrap();
        scene
    }

    fn cell_box_volume(
        selector: u16,
        min: Vector3,
        max: Vector3,
        portals: Vec<CellCollisionPortal>,
    ) -> CellVolume {
        let (min_x, max_x, min_y, max_y, min_z, max_z) = (min.x, max.x, min.y, max.y, min.z, max.z);
        CellVolume {
            visibility: CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: portals
                    .iter()
                    .any(|p| matches!(p.target, CellCollisionPortalTarget::Outdoor)),
            },
            cell_selector: selector,
            placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            planes: vec![
                Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -min_x,
                },
                Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: max_x,
                },
                Plane {
                    normal: Vector3::new(0.0, 1.0, 0.0),
                    d: -min_y,
                },
                Plane {
                    normal: Vector3::new(0.0, -1.0, 0.0),
                    d: max_y,
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, 1.0),
                    d: -min_z,
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, -1.0),
                    d: max_z,
                },
            ],
            portals,
        }
    }

    #[test]
    fn unified_path_routes_seamlessly_from_outdoor_through_tent_doorway_into_indoor_cell() {
        let owner = Guid(0x0101_ffff);
        let cell_id = 0x0101_0101_u32;
        let up = Vector3::new(0.0, 0.0, 1.0);
        // Tent floor at x in [20, 26], y in [20, 26], z = 0.0, with low 1.70m outdoor doorway at x = 20.
        let floor = make_quad(
            vec![
                Vector3::new(20.0, 20.0, 0.0),
                Vector3::new(26.0, 20.0, 0.0),
                Vector3::new(26.0, 26.0, 0.0),
                Vector3::new(20.0, 26.0, 0.0),
            ],
            up,
            StaticColliderPlacement::EnvCellShell { cell_id },
        );
        let doorway = CellCollisionPortal {
            target: CellCollisionPortalTarget::Outdoor,
            plane: Plane {
                normal: Vector3::new(-1.0, 0.0, 0.0),
                d: 20.0,
            },
            aperture_vertices: vec![
                Vector3::new(20.0, 22.0, 0.0),
                Vector3::new(20.0, 24.0, 0.0),
                Vector3::new(20.0, 24.0, 1.70),
                Vector3::new(20.0, 22.0, 1.70),
            ],
            reciprocal_visibility_vertices: None,
            positive_side: false,
            outdoor_building: None,
        };
        let vol = cell_box_volume(
            0x0101,
            Vector3::new(20.0, 20.0, 0.0),
            Vector3::new(26.0, 26.0, 2.5),
            vec![doorway],
        );

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain(owner, 0.0),
                static_geometry: LandblockColliders::new(vec![floor], vec![vol]),
            })
            .unwrap();

        let from = WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(12.0, 23.0, 0.0),
            rotation: Quaternion::identity(),
        };
        let to = WorldPosition {
            landblock_id: Guid(cell_id),
            coords: Vector3::new(24.0, 23.0, 0.0),
            rotation: Quaternion::identity(),
        };
        let res = scene
            .find_path(&PathRequest {
                from,
                to,
                max_drop_height: 0.0,
                arrival_radius: 1.0,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                blocking_doors: &[],
                solid_obstacles: &[],
                avoid_zones: &[],
                avoid_cells: &[],
                corridor_cells: None,
                allow_window_reach: false,
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "expected seamless outdoor->indoor route: {res:?}"
        );
        assert!(
            res.waypoints
                .iter()
                .any(|w| w.landblock_id == Guid(cell_id)),
            "final leg must transition into indoor EnvCell 0x{:08X}: {:?}",
            cell_id,
            res.waypoints
        );

        // Query-time PVS closed door across the doorway blocks the route with 0 tile rebuild!
        let closed_door = PathDoorObstacle {
            guid: Guid(0x8000_0042),
            position: WorldPosition {
                landblock_id: Guid(0x0101_0001),
                coords: Vector3::new(20.0, 23.0, 0.0),
                rotation: Quaternion::identity(),
            },
            radius: 1.2,
            height: 2.5,
            bounds: None,
        };
        let blocked = scene
            .find_path(&PathRequest {
                from,
                to,
                max_drop_height: 0.0,
                arrival_radius: 1.0,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                blocking_doors: &[closed_door],
                solid_obstacles: &[],
                avoid_zones: &[],
                avoid_cells: &[],
                corridor_cells: None,
                allow_window_reach: false,
                macro_terrain: None,
            })
            .unwrap();
        assert!(!blocked.reachable);
        assert_eq!(
            blocked.failure_reason,
            Some(PathFailureReason::BlockedByDoor)
        );
        assert_eq!(blocked.blocked_by_door, Some(Guid(0x8000_0042)));
        assert!(
            !blocked.waypoints.is_empty(),
            "BlockedByDoor must return smoothed approach waypoints leading up to the door"
        );
    }

    #[test]
    fn non_euclidean_underground_tunnel_stays_isolated_from_outdoor_terrain_above() {
        let owner = Guid(0x0101_ffff);
        let cell_id = 0x0101_0101_u32;
        let up = Vector3::new(0.0, 0.0, 1.0);
        // Underground chamber 24m directly underneath flat outdoor terrain at z = 80.0 (NO outdoor portal).
        let tunnel_floor = make_quad(
            vec![
                Vector3::new(20.0, 20.0, 56.0),
                Vector3::new(30.0, 20.0, 56.0),
                Vector3::new(30.0, 30.0, 56.0),
                Vector3::new(20.0, 30.0, 56.0),
            ],
            up,
            StaticColliderPlacement::EnvCellShell { cell_id },
        );
        let vol = cell_box_volume(
            0x0101,
            Vector3::new(20.0, 20.0, 56.0),
            Vector3::new(30.0, 30.0, 60.0),
            Vec::new(),
        );

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain(owner, 80.0),
                static_geometry: LandblockColliders::new(vec![tunnel_floor], vec![vol]),
            })
            .unwrap();

        // Walking outdoors right across the tunnel roof stays at z = 80.0.
        let outdoor_res = scene
            .find_path(&PathRequest {
                from: WorldPosition {
                    landblock_id: Guid(0x0101_0001),
                    coords: Vector3::new(15.0, 25.0, 80.0),
                    rotation: Quaternion::identity(),
                },
                to: WorldPosition {
                    landblock_id: Guid(0x0101_0001),
                    coords: Vector3::new(35.0, 25.0, 80.0),
                    rotation: Quaternion::identity(),
                },
                max_drop_height: 0.0,
                arrival_radius: 1.0,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                blocking_doors: &[],
                solid_obstacles: &[],
                avoid_zones: &[],
                avoid_cells: &[],
                corridor_cells: None,
                allow_window_reach: false,
                macro_terrain: None,
            })
            .unwrap();
        assert!(outdoor_res.reachable);
        assert!(
            outdoor_res
                .waypoints
                .iter()
                .all(|w| (w.coords.z - 80.0).abs() < 0.5)
        );

        // Attempting to reach the underground chamber from outdoors without an authored portal MUST fail.
        let leak_res = scene
            .find_path(&PathRequest {
                from: WorldPosition {
                    landblock_id: Guid(0x0101_0001),
                    coords: Vector3::new(25.0, 25.0, 80.0),
                    rotation: Quaternion::identity(),
                },
                to: WorldPosition {
                    landblock_id: Guid(cell_id),
                    coords: Vector3::new(25.0, 25.0, 56.0),
                    rotation: Quaternion::identity(),
                },
                max_drop_height: 12.0,
                arrival_radius: 1.0,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                blocking_doors: &[],
                solid_obstacles: &[],
                avoid_zones: &[],
                avoid_cells: &[],
                corridor_cells: None,
                allow_window_reach: false,
                macro_terrain: None,
            })
            .unwrap();
        assert!(!leak_res.reachable);
        assert_eq!(
            leak_res.failure_reason,
            Some(PathFailureReason::GoalUnreachable)
        );
    }

    #[test]
    fn indoor_upper_air_cell_inherits_floor_from_portal_neighbor_and_supports_directed_drops() {
        let owner = Guid(0x0101_ffff);
        let lower_id = 0x0101_0101_u32;
        let upper_id = 0x0101_0102_u32;
        let pit_id = 0x0101_0103_u32;
        let up = Vector3::new(0.0, 0.0, 1.0);

        // Floor polygon authored in `lower_id` at z = 6.0; `upper_id` is a floorless upper-air cell
        // directly above with a horizontal portal to `lower_id` and a vertical drop portal to `pit_id` at z = 0.0.
        let ledge_floor = make_quad(
            vec![
                Vector3::new(10.0, 10.0, 6.0),
                Vector3::new(20.0, 10.0, 6.0),
                Vector3::new(20.0, 20.0, 6.0),
                Vector3::new(10.0, 20.0, 6.0),
            ],
            up,
            StaticColliderPlacement::EnvCellShell { cell_id: lower_id },
        );
        let pit_floor = make_quad(
            vec![
                Vector3::new(20.0, 10.0, 0.0),
                Vector3::new(30.0, 10.0, 0.0),
                Vector3::new(30.0, 20.0, 0.0),
                Vector3::new(20.0, 20.0, 0.0),
            ],
            up,
            StaticColliderPlacement::EnvCellShell { cell_id: pit_id },
        );
        let horiz_portal_up = CellCollisionPortal {
            target: CellCollisionPortalTarget::EnvCell(0x0102),
            plane: Plane {
                normal: up,
                d: -6.0,
            },
            aperture_vertices: vec![
                Vector3::new(10.0, 10.0, 6.0),
                Vector3::new(20.0, 10.0, 6.0),
                Vector3::new(20.0, 20.0, 6.0),
                Vector3::new(10.0, 20.0, 6.0),
            ],
            reciprocal_visibility_vertices: None,
            positive_side: false,
            outdoor_building: None,
        };
        let horiz_portal_down = CellCollisionPortal {
            target: CellCollisionPortalTarget::EnvCell(0x0101),
            ..horiz_portal_up.clone()
        };
        let drop_portal = CellCollisionPortal {
            target: CellCollisionPortalTarget::EnvCell(0x0103),
            plane: Plane {
                normal: Vector3::new(1.0, 0.0, 0.0),
                d: -20.0,
            },
            aperture_vertices: vec![
                Vector3::new(20.0, 13.0, 6.0),
                Vector3::new(20.0, 17.0, 6.0),
                Vector3::new(20.0, 17.0, 9.0),
                Vector3::new(20.0, 13.0, 9.0),
            ],
            reciprocal_visibility_vertices: None,
            positive_side: false,
            outdoor_building: None,
        };

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: TerrainCollisionSurface::empty(),
                static_geometry: LandblockColliders::new(
                    vec![ledge_floor, pit_floor],
                    vec![
                        cell_box_volume(
                            0x0101,
                            Vector3::new(10.0, 10.0, 0.0),
                            Vector3::new(20.0, 20.0, 6.0),
                            vec![horiz_portal_up],
                        ),
                        cell_box_volume(
                            0x0102,
                            Vector3::new(10.0, 10.0, 6.0),
                            Vector3::new(20.0, 20.0, 10.0),
                            vec![horiz_portal_down, drop_portal],
                        ),
                        cell_box_volume(
                            0x0103,
                            Vector3::new(20.0, 10.0, 0.0),
                            Vector3::new(30.0, 20.0, 10.0),
                            Vec::new(),
                        ),
                    ],
                ),
            })
            .unwrap();

        let from_upper = WorldPosition {
            landblock_id: Guid(upper_id),
            coords: Vector3::new(15.0, 15.0, 6.0),
            rotation: Quaternion::identity(),
        };
        let to_pit = WorldPosition {
            landblock_id: Guid(pit_id),
            coords: Vector3::new(25.0, 15.0, 0.0),
            rotation: Quaternion::identity(),
        };

        // Walk-only (max_drop_height = 0.0) refuses the 6m drop.
        let no_drop = scene
            .find_path(&PathRequest {
                from: from_upper,
                to: to_pit,
                max_drop_height: 0.0,
                arrival_radius: 1.0,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                blocking_doors: &[],
                solid_obstacles: &[],
                avoid_zones: &[],
                avoid_cells: &[],
                corridor_cells: None,
                allow_window_reach: false,
                macro_terrain: None,
            })
            .unwrap();
        assert!(!no_drop.reachable);

        // Enabling max_drop_height = 8.0 routes from upper air cell down into the pit and tags drop_waypoints!
        let with_drop = scene
            .find_path(&PathRequest {
                from: from_upper,
                to: to_pit,
                max_drop_height: 8.0,
                arrival_radius: 1.0,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                blocking_doors: &[],
                solid_obstacles: &[],
                avoid_zones: &[],
                avoid_cells: &[],
                corridor_cells: None,
                allow_window_reach: false,
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            with_drop.reachable,
            "expected drop route from upper air cell: {with_drop:?}"
        );
        assert!(
            !with_drop.drop_waypoints.is_empty(),
            "drop waypoint index must be reported"
        );
    }

    #[test]
    fn outdoor_portal_stitching_never_cuts_through_tunnel_hood_side_wall() {
        // Synthetic reproduction of an underground tunnel entrance hood (like 0xCE940106):
        // flat outdoor terrain at z=0 with a 3-sided outdoor building hood around x in [12, 18],
        // y in [14, 20] (solid west wall at x=12, east wall at x=18, north wall at y=20, open
        // south doorway at y=14, x in [13.5, 16.5]). An actor starting directly west of the hood
        // at (10.5, 16.5) is within 2.5m laterally of the portal, so without wall-occlusion checks
        // A* would stitch straight through the west wall instead of wrapping around y < 14.
        let lb = 0x5555_0000_u32;
        let owner = Guid(lb | 0xffff);
        let cell_id = lb | 0x0101;

        let indoor_floor = make_quad(
            vec![
                Vector3::new(12.2, 14.0, 0.0),
                Vector3::new(17.8, 14.0, 0.0),
                Vector3::new(17.8, 20.0, 0.0),
                Vector3::new(12.2, 20.0, 0.0),
            ],
            Vector3::new(0.0, 0.0, 1.0),
            StaticColliderPlacement::EnvCellShell { cell_id },
        );
        let west_wall = make_quad(
            vec![
                Vector3::new(12.0, 13.8, 0.0),
                Vector3::new(12.0, 20.0, 0.0),
                Vector3::new(12.0, 20.0, 3.2),
                Vector3::new(12.0, 13.8, 3.2),
            ],
            Vector3::new(-1.0, 0.0, 0.0),
            StaticColliderPlacement::BuildingShell { source_index: 0 },
        );
        let east_wall = make_quad(
            vec![
                Vector3::new(18.0, 13.8, 0.0),
                Vector3::new(18.0, 20.0, 0.0),
                Vector3::new(18.0, 20.0, 3.2),
                Vector3::new(18.0, 13.8, 3.2),
            ],
            Vector3::new(1.0, 0.0, 0.0),
            StaticColliderPlacement::BuildingShell { source_index: 0 },
        );
        let north_wall = make_quad(
            vec![
                Vector3::new(12.0, 20.0, 0.0),
                Vector3::new(18.0, 20.0, 0.0),
                Vector3::new(18.0, 20.0, 3.2),
                Vector3::new(12.0, 20.0, 3.2),
            ],
            Vector3::new(0.0, 1.0, 0.0),
            StaticColliderPlacement::BuildingShell { source_index: 0 },
        );
        let south_portal = CellCollisionPortal {
            target: CellCollisionPortalTarget::Outdoor,
            plane: Plane {
                normal: Vector3::new(0.0, 1.0, 0.0),
                d: -14.0,
            },
            aperture_vertices: vec![
                Vector3::new(13.5, 14.0, 0.0),
                Vector3::new(16.5, 14.0, 0.0),
                Vector3::new(16.5, 14.0, 3.0),
                Vector3::new(13.5, 14.0, 3.0),
            ],
            reciprocal_visibility_vertices: None,
            positive_side: true,
            outdoor_building: None,
        };

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain(owner, 0.0),
                static_geometry: LandblockColliders::new(
                    vec![indoor_floor, west_wall, east_wall, north_wall],
                    vec![cell_box_volume(
                        0x0101,
                        Vector3::new(12.2, 14.0, 0.0),
                        Vector3::new(17.8, 20.0, 3.2),
                        vec![south_portal],
                    )],
                ),
            })
            .unwrap();

        let from_west = WorldPosition {
            landblock_id: Guid(lb | 0x0001),
            coords: Vector3::new(10.5, 16.5, 0.0),
            rotation: Quaternion::identity(),
        };
        let to_inside = WorldPosition {
            landblock_id: Guid(cell_id),
            coords: Vector3::new(15.0, 17.5, 0.0),
            rotation: Quaternion::identity(),
        };
        let res = scene
            .find_path(&PathRequest {
                from: from_west,
                to: to_inside,
                max_drop_height: 1.5,
                arrival_radius: 1.0,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                blocking_doors: &[],
                solid_obstacles: &[],
                avoid_zones: &[],
                avoid_cells: &[],
                corridor_cells: None,
                allow_window_reach: false,
                macro_terrain: None,
            })
            .unwrap();

        assert!(
            res.reachable,
            "expected wrap-around route into south doorway: {res:?}"
        );
        let wrapped_south = res
            .waypoints
            .iter()
            .any(|w| !w.is_indoors() && w.coords.y < 13.9);
        assert!(
            wrapped_south,
            "path must wrap south around the west wall instead of cutting through it: {:?}",
            res.waypoints
        );
    }

    #[test]
    fn avoid_zone_allows_outward_escape_when_starting_inside_hazard() {
        let lb = 0x5556_0000_u32;
        let owner = Guid(lb | 0xffff);
        let cell_id = lb | 0x0101;
        // Large indoor hall x in [0, 20], y in [0, 20], with a portal hazard at (16, 10), r = 4.0.
        // Actor starts at (14.5, 10.0) — 1.5m inside the hazard disc — and paths to (4.0, 10.0).
        let floor = make_quad(
            vec![
                Vector3::new(0.0, 0.0, 0.0),
                Vector3::new(20.0, 0.0, 0.0),
                Vector3::new(20.0, 20.0, 0.0),
                Vector3::new(0.0, 20.0, 0.0),
            ],
            Vector3::new(0.0, 0.0, 1.0),
            StaticColliderPlacement::EnvCellShell { cell_id },
        );
        // Add a small interior pillar at (11, 13) so the hall splits into multiple adjacent quads
        // around the hazard boundary, exercising A* transitions inside the avoid disc.
        let pillar = make_quad(
            vec![
                Vector3::new(10.5, 12.5, 0.0),
                Vector3::new(11.5, 12.5, 0.0),
                Vector3::new(11.5, 12.5, 3.0),
                Vector3::new(10.5, 12.5, 3.0),
            ],
            Vector3::new(0.0, -1.0, 0.0),
            StaticColliderPlacement::EnvCellShell { cell_id },
        );
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain(owner, 0.0),
                static_geometry: LandblockColliders::new(
                    vec![floor, pillar],
                    vec![cell_box_volume(
                        0x0101,
                        Vector3::new(0.0, 0.0, 0.0),
                        Vector3::new(20.0, 20.0, 4.0),
                        Vec::new(),
                    )],
                ),
            })
            .unwrap();

        let avoid_portal = PathAvoidZone {
            position: WorldPosition {
                landblock_id: Guid(cell_id),
                coords: Vector3::new(16.0, 10.0, 0.0),
                rotation: Quaternion::identity(),
            },
            radius: 4.0,
        };
        let res = scene
            .find_path(&PathRequest {
                from: WorldPosition {
                    landblock_id: Guid(cell_id),
                    coords: Vector3::new(14.5, 10.0, 0.0),
                    rotation: Quaternion::identity(),
                },
                to: WorldPosition {
                    landblock_id: Guid(cell_id),
                    coords: Vector3::new(4.0, 10.0, 0.0),
                    rotation: Quaternion::identity(),
                },
                max_drop_height: 1.5,
                arrival_radius: 1.0,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                blocking_doors: &[],
                solid_obstacles: &[],
                avoid_zones: &[avoid_portal],
                avoid_cells: &[],
                corridor_cells: None,
                allow_window_reach: false,
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            res.reachable,
            "starting inside a portal avoid zone must allow escaping outward: {res:?}"
        );
    }

    #[test]
    fn directed_drop_emits_upper_takeoff_and_lower_landing_pair() {
        let lb = 0x5557_0000_u32;
        let owner = Guid(lb | 0xffff);
        let upper_cell = lb | 0x0101;
        let lower_cell = lb | 0x0102;
        let upper_floor = make_quad(
            vec![
                Vector3::new(0.0, 0.0, 4.0),
                Vector3::new(6.0, 0.0, 4.0),
                Vector3::new(6.0, 6.0, 4.0),
                Vector3::new(0.0, 6.0, 4.0),
            ],
            Vector3::new(0.0, 0.0, 1.0),
            StaticColliderPlacement::EnvCellShell {
                cell_id: upper_cell,
            },
        );
        let lower_floor = make_quad(
            vec![
                Vector3::new(6.0, 0.0, 0.0),
                Vector3::new(12.0, 0.0, 0.0),
                Vector3::new(12.0, 6.0, 0.0),
                Vector3::new(6.0, 6.0, 0.0),
            ],
            Vector3::new(0.0, 0.0, 1.0),
            StaticColliderPlacement::EnvCellShell {
                cell_id: lower_cell,
            },
        );
        let drop_portal = CellCollisionPortal {
            target: CellCollisionPortalTarget::EnvCell(0x0102),
            plane: Plane {
                normal: Vector3::new(1.0, 0.0, 0.0),
                d: -6.0,
            },
            aperture_vertices: vec![
                Vector3::new(6.0, 1.0, 0.0),
                Vector3::new(6.0, 5.0, 0.0),
                Vector3::new(6.0, 5.0, 6.0),
                Vector3::new(6.0, 1.0, 6.0),
            ],
            reciprocal_visibility_vertices: None,
            positive_side: false,
            outdoor_building: None,
        };
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain(owner, 0.0),
                static_geometry: LandblockColliders::new(
                    vec![upper_floor, lower_floor],
                    vec![
                        cell_box_volume(
                            0x0101,
                            Vector3::new(0.0, 0.0, 4.0),
                            Vector3::new(6.0, 6.0, 8.0),
                            vec![drop_portal],
                        ),
                        cell_box_volume(
                            0x0102,
                            Vector3::new(6.0, 0.0, 0.0),
                            Vector3::new(12.0, 6.0, 6.0),
                            Vec::new(),
                        ),
                    ],
                ),
            })
            .unwrap();

        let res = scene
            .find_path(&PathRequest {
                from: WorldPosition {
                    landblock_id: Guid(upper_cell),
                    coords: Vector3::new(2.0, 3.0, 4.0),
                    rotation: Quaternion::identity(),
                },
                to: WorldPosition {
                    landblock_id: Guid(lower_cell),
                    coords: Vector3::new(10.0, 3.0, 0.0),
                    rotation: Quaternion::identity(),
                },
                max_drop_height: 6.0,
                arrival_radius: 1.0,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                blocking_doors: &[],
                solid_obstacles: &[],
                avoid_zones: &[],
                avoid_cells: &[],
                corridor_cells: None,
                allow_window_reach: false,
                macro_terrain: None,
            })
            .unwrap();
        assert!(res.reachable, "expected reachable drop path: {res:?}");
        assert_eq!(res.drop_waypoints.len(), 1);
        let d_idx = res.drop_waypoints[0];
        let takeoff = res.waypoints[d_idx];
        let landing = res.waypoints[d_idx + 1];
        assert_eq!(takeoff.landblock_id, Guid(upper_cell));
        assert!((takeoff.coords.z - 4.0).abs() < 0.3, "takeoff={takeoff:?}");
        assert_eq!(landing.landblock_id, Guid(lower_cell));
        assert!((landing.coords.z - 0.0).abs() < 0.3, "landing={landing:?}");
    }

    #[test]
    fn same_quad_closed_door_reports_blocked_by_door_with_pullback() {
        let lb = 0x5558_0000_u32;
        let owner = Guid(lb | 0xffff);
        let cell_id = lb | 0x0101;
        let floor = make_quad(
            vec![
                Vector3::new(0.0, 0.0, 0.0),
                Vector3::new(4.0, 0.0, 0.0),
                Vector3::new(4.0, 4.0, 0.0),
                Vector3::new(0.0, 4.0, 0.0),
            ],
            Vector3::new(0.0, 0.0, 1.0),
            StaticColliderPlacement::EnvCellShell { cell_id },
        );
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain(owner, 0.0),
                static_geometry: LandblockColliders::new(
                    vec![floor],
                    vec![cell_box_volume(
                        0x0101,
                        Vector3::new(0.0, 0.0, 0.0),
                        Vector3::new(4.0, 4.0, 4.0),
                        Vec::new(),
                    )],
                ),
            })
            .unwrap();

        let door_guid = Guid(0x8000_1234);
        let door = PathDoorObstacle {
            guid: door_guid,
            position: WorldPosition {
                landblock_id: Guid(cell_id),
                coords: Vector3::new(2.0, 2.0, 0.0),
                rotation: Quaternion::identity(),
            },
            radius: 0.6,
            height: 2.5,
            bounds: None,
        };
        let res = scene
            .find_path(&PathRequest {
                from: WorldPosition {
                    landblock_id: Guid(cell_id),
                    coords: Vector3::new(0.6, 2.0, 0.0),
                    rotation: Quaternion::identity(),
                },
                to: WorldPosition {
                    landblock_id: Guid(cell_id),
                    coords: Vector3::new(3.4, 2.0, 0.0),
                    rotation: Quaternion::identity(),
                },
                max_drop_height: 0.0,
                arrival_radius: 0.5,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                blocking_doors: &[door],
                solid_obstacles: &[],
                avoid_zones: &[],
                avoid_cells: &[],
                corridor_cells: None,
                allow_window_reach: false,
                macro_terrain: None,
            })
            .unwrap();
        assert!(!res.reachable);
        assert_eq!(res.failure_reason, Some(PathFailureReason::BlockedByDoor));
        assert_eq!(res.blocked_by_door, Some(door_guid));
        let stop = res.waypoints.last().expect("approach waypoint");
        assert!(stop.coords.x < 1.5, "should stop before door: {stop:?}");
    }

    #[test]
    fn elevated_bar_counter_window_portal_routes_around_hallway_instead_of_through_wall() {
        let lb = 0x5559_0000_u32;
        let owner = Guid(lb | 0xffff);
        let west_cell = lb | 0x0101;
        let counter_cell = lb | 0x0102;
        let east_cell = lb | 0x0103;
        let hall_cell = lb | 0x0104;

        // 1.0m-tall solid bar counter walls separating west_cell and east_cell from counter_cell.
        let west_counter_wall = make_quad(
            vec![
                Vector3::new(5.0, 0.0, 0.0),
                Vector3::new(5.0, 8.0, 0.0),
                Vector3::new(5.0, 8.0, 1.0),
                Vector3::new(5.0, 0.0, 1.0),
            ],
            Vector3::new(-1.0, 0.0, 0.0),
            StaticColliderPlacement::EnvCellShell { cell_id: west_cell },
        );
        let east_counter_wall = make_quad(
            vec![
                Vector3::new(5.5, 0.0, 0.0),
                Vector3::new(5.5, 8.0, 0.0),
                Vector3::new(5.5, 8.0, 1.0),
                Vector3::new(5.5, 0.0, 1.0),
            ],
            Vector3::new(1.0, 0.0, 0.0),
            StaticColliderPlacement::EnvCellShell { cell_id: east_cell },
        );

        let west_window_verts = vec![
            Vector3::new(5.0, 1.0, 1.0),
            Vector3::new(5.0, 7.0, 1.0),
            Vector3::new(5.0, 7.0, 2.8),
            Vector3::new(5.0, 1.0, 2.8),
        ];
        let east_window_verts = vec![
            Vector3::new(5.5, 1.0, 1.0),
            Vector3::new(5.5, 7.0, 1.0),
            Vector3::new(5.5, 7.0, 2.8),
            Vector3::new(5.5, 1.0, 2.8),
        ];
        let west_hall_verts = vec![
            Vector3::new(1.0, 8.0, 0.0),
            Vector3::new(4.0, 8.0, 0.0),
            Vector3::new(4.0, 8.0, 3.0),
            Vector3::new(1.0, 8.0, 3.0),
        ];
        let east_hall_verts = vec![
            Vector3::new(6.5, 8.0, 0.0),
            Vector3::new(9.5, 8.0, 0.0),
            Vector3::new(9.5, 8.0, 3.0),
            Vector3::new(6.5, 8.0, 3.0),
        ];

        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(0.0, 0.0, 5.0, 8.0, 0.0, west_cell),
                west_counter_wall,
                floor_quad(5.0, 1.0, 5.5, 7.0, 1.0, counter_cell),
                floor_quad(5.5, 0.0, 10.5, 8.0, 0.0, east_cell),
                east_counter_wall,
                floor_quad(0.0, 8.0, 10.5, 11.0, 0.0, hall_cell),
            ],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(0.0, 0.0, 0.0),
                    Vector3::new(5.0, 8.0, 4.0),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0102),
                            Vector3::new(1.0, 0.0, 0.0),
                            -5.0,
                            west_window_verts.clone(),
                        ),
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0104),
                            Vector3::new(0.0, 1.0, 0.0),
                            -8.0,
                            west_hall_verts.clone(),
                        ),
                    ],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(5.0, 1.0, 1.0),
                    Vector3::new(5.5, 7.0, 2.8),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0101),
                            Vector3::new(-1.0, 0.0, 0.0),
                            5.0,
                            west_window_verts,
                        ),
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0103),
                            Vector3::new(1.0, 0.0, 0.0),
                            -5.5,
                            east_window_verts.clone(),
                        ),
                    ],
                ),
                cell_box_volume(
                    0x0103,
                    Vector3::new(5.5, 0.0, 0.0),
                    Vector3::new(10.5, 8.0, 4.0),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0102),
                            Vector3::new(-1.0, 0.0, 0.0),
                            5.5,
                            east_window_verts,
                        ),
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0104),
                            Vector3::new(0.0, 1.0, 0.0),
                            -8.0,
                            east_hall_verts.clone(),
                        ),
                    ],
                ),
                cell_box_volume(
                    0x0104,
                    Vector3::new(0.0, 8.0, 0.0),
                    Vector3::new(10.5, 11.0, 4.0),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0101),
                            Vector3::new(0.0, -1.0, 0.0),
                            8.0,
                            west_hall_verts,
                        ),
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0103),
                            Vector3::new(0.0, -1.0, 0.0),
                            8.0,
                            east_hall_verts,
                        ),
                    ],
                ),
            ],
        );

        let res = scene
            .find_path(&PathRequest {
                max_drop_height: 1.5,
                ..default_request(
                    test_pos(west_cell, 2.5, 4.0, 0.0),
                    test_pos(east_cell, 8.0, 4.0, 0.0),
                )
            })
            .unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "expected hallway detour: {res:?}"
        );
        assert!(
            res.waypoints
                .iter()
                .all(|w| w.landblock_id != Guid(counter_cell)),
            "path must not cross the 1.0m bar counter window cell: {:?}",
            res.waypoints
        );
        assert!(
            res.waypoints
                .iter()
                .any(|w| w.landblock_id == Guid(hall_cell)),
            "path should detour through the open north hallway: {:?}",
            res.waypoints
        );

        // Verify the elevated counter window cell did not inherit z ≈ 0.0 neighbor floor quads.
        let resident = scene.landblocks.get(&owner).unwrap();
        let counter_tile = resident
            .nav_tiles
            .get_or_build_indoor_tile(&resident.asset, 0x0102)
            .unwrap();
        assert!(
            counter_tile.quads.iter().all(|q| q.z00 >= 0.9),
            "elevated window cell leaked lower-room floor quads: {:?}",
            counter_tile.quads
        );
    }

    #[test]
    fn outdoor_entrance_ignores_elevated_exterior_window_and_uses_doorway() {
        let lb = 0x555A_0000_u32;
        let cell_id = lb | 0x0101;

        // Indoor room at x in [20, 26], y in [20, 26], z = 0.0.
        // Closer west wall has a 1.0m-high window (min_z = 1.0); south wall has the real doorway (min_z = 0.0).
        let west_window_wall = || {
            make_quad(
                vec![
                    Vector3::new(20.0, 20.0, 0.0),
                    Vector3::new(20.0, 26.0, 0.0),
                    Vector3::new(20.0, 26.0, 1.0),
                    Vector3::new(20.0, 20.0, 1.0),
                ],
                Vector3::new(-1.0, 0.0, 0.0),
                StaticColliderPlacement::BuildingShell { source_index: 0 },
            )
        };
        let window_portal = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(-1.0, 0.0, 0.0),
            20.0,
            vec![
                Vector3::new(20.0, 22.0, 1.0),
                Vector3::new(20.0, 24.0, 1.0),
                Vector3::new(20.0, 24.0, 2.8),
                Vector3::new(20.0, 22.0, 2.8),
            ],
        );
        let south_door_portal = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(0.0, -1.0, 0.0),
            20.0,
            vec![
                Vector3::new(22.0, 20.0, 0.0),
                Vector3::new(24.0, 20.0, 0.0),
                Vector3::new(24.0, 20.0, 2.5),
                Vector3::new(22.0, 20.0, 2.5),
            ],
        );

        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(20.0, 20.0, 26.0, 26.0, 0.0, cell_id),
                west_window_wall(),
            ],
            vec![cell_box_volume(
                0x0101,
                Vector3::new(20.0, 20.0, 0.0),
                Vector3::new(26.0, 26.0, 3.0),
                vec![window_portal.clone(), south_door_portal],
            )],
        );

        let req = default_request(
            test_pos(lb | 0x0001, 16.0, 23.0, 0.0),
            test_pos(cell_id, 23.0, 23.0, 0.0),
        );
        let res = scene.find_path(&req).unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "expected doorway entry: {res:?}"
        );
        // Entry crossing must swing south to the south doorway (y <= 20.5, x >= 21.5), not cut
        // straight through the closer west window at x = 20, y = 23.
        assert!(
            res.waypoints
                .iter()
                .any(|w| w.coords.y <= 20.5 && w.coords.x >= 21.5),
            "expected path to enter via south doorway: {:?}",
            res.waypoints
        );

        // Removing the south doorway leaves only the 1.0m-high exterior window -> unreachable.
        let window_only_scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(20.0, 20.0, 26.0, 26.0, 0.0, cell_id),
                west_window_wall(),
            ],
            vec![cell_box_volume(
                0x0101,
                Vector3::new(20.0, 20.0, 0.0),
                Vector3::new(26.0, 26.0, 3.0),
                vec![window_portal],
            )],
        );
        let blocked = window_only_scene.find_path(&req).unwrap();
        assert!(
            !blocked.reachable,
            "1.0m-high exterior window alone must not be walkable: {blocked:?}"
        );
        assert_eq!(
            blocked.failure_reason,
            Some(PathFailureReason::GoalUnreachable)
        );
    }

    #[test]
    fn diagonal_narrow_staircase_between_floors_survives_indoor_erosion() {
        let lb = 0x555B_0000_u32;
        let floor1_id = lb | 0x0101;
        let floor2_id = lb | 0x0103;
        let up = Vector3::new(0.0, 0.0, 1.0);

        // Mirrors a Holtburg shop 1.60m-wide 45-degree diagonal staircase climbing from z = 0.0
        // to z = 3.0 between an exterior wall and a 2nd-floor ceiling cutout at z = 2.8.
        let ramp_n = Vector3::new(-0.5, 0.5, std::f32::consts::FRAC_1_SQRT_2);
        let stair_ramp = make_quad(
            vec![
                Vector3::new(4.0, 9.0, 0.0),
                Vector3::new(5.13, 10.13, 0.0),
                Vector3::new(8.13, 7.13, 3.0),
                Vector3::new(7.0, 6.0, 3.0),
            ],
            ramp_n,
            StaticColliderPlacement::EnvCellShell { cell_id: floor1_id },
        );
        let outer_wall = make_quad(
            vec![
                Vector3::new(5.13, 10.13, 0.0),
                Vector3::new(8.13, 7.13, 0.0),
                Vector3::new(8.13, 7.13, 6.0),
                Vector3::new(5.13, 10.13, 6.0),
            ],
            Vector3::new(
                -std::f32::consts::FRAC_1_SQRT_2,
                -std::f32::consts::FRAC_1_SQRT_2,
                0.0,
            ),
            StaticColliderPlacement::EnvCellShell { cell_id: floor1_id },
        );
        let inner_ceiling = make_quad(
            vec![
                Vector3::new(2.0, 7.0, 2.8),
                Vector3::new(4.0, 9.0, 2.8),
                Vector3::new(7.0, 6.0, 2.8),
                Vector3::new(5.0, 4.0, 2.8),
            ],
            Vector3::new(0.0, 0.0, -1.0),
            StaticColliderPlacement::EnvCellShell { cell_id: floor1_id },
        );
        let horiz_verts_lo = vec![
            Vector3::new(4.0, 9.0, 2.8),
            Vector3::new(5.13, 10.13, 2.8),
            Vector3::new(8.13, 7.13, 2.8),
            Vector3::new(7.0, 6.0, 2.8),
        ];
        let horiz_verts_hi = vec![
            Vector3::new(4.0, 9.0, 3.0),
            Vector3::new(5.13, 10.13, 3.0),
            Vector3::new(8.13, 7.13, 3.0),
            Vector3::new(7.0, 6.0, 3.0),
        ];

        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(0.0, 0.0, 12.0, 12.0, 0.0, floor1_id),
                stair_ramp,
                outer_wall,
                inner_ceiling,
                floor_quad(0.0, 0.0, 10.0, 7.2, 3.0, floor2_id),
            ],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(0.0, 0.0, 0.0),
                    Vector3::new(12.0, 12.0, 2.8),
                    vec![make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0102),
                        up,
                        -2.8,
                        horiz_verts_lo.clone(),
                    )],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(4.0, 6.0, 2.8),
                    Vector3::new(8.2, 10.2, 3.0),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0101),
                            up,
                            -2.8,
                            horiz_verts_lo,
                        ),
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0103),
                            up,
                            -3.0,
                            horiz_verts_hi.clone(),
                        ),
                    ],
                ),
                cell_box_volume(
                    0x0103,
                    Vector3::new(0.0, 0.0, 3.0),
                    Vector3::new(10.0, 10.2, 6.0),
                    vec![make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0102),
                        up,
                        -3.0,
                        horiz_verts_hi,
                    )],
                ),
            ],
        );

        let res = scene
            .find_path(&default_request(
                test_pos(floor1_id, 2.0, 8.0, 0.0),
                test_pos(floor2_id, 4.0, 3.0, 3.0),
            ))
            .unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "1.60m diagonal shop staircase must remain connected from 1F to 2F: {res:?}"
        );
        assert!(
            res.waypoints
                .iter()
                .any(|w| w.landblock_id == Guid(floor2_id)),
            "path must arrive on 2F: {:?}",
            res.waypoints
        );
    }

    #[test]
    fn unreachable_second_floor_with_window_fails_fast_without_outdoor_flood() {
        let lb = 0x555C_0000_u32;
        let floor1_id = lb | 0x0101;
        let floor2_id = lb | 0x0102;
        let up = Vector3::new(0.0, 0.0, 1.0);

        // 2-story building with a ground-floor doorway to outdoor terrain (z = 0.0) and an
        // isolated 2nd floor (z = 3.0) with a 2nd-floor exterior window (min_z = 4.0) and a
        // non-walkable vertical link back to 1F.
        let ground_door = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(-1.0, 0.0, 0.0),
            20.0,
            vec![
                Vector3::new(20.0, 22.0, 0.0),
                Vector3::new(20.0, 24.0, 0.0),
                Vector3::new(20.0, 24.0, 2.5),
                Vector3::new(20.0, 22.0, 2.5),
            ],
        );
        let second_floor_window = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(-1.0, 0.0, 0.0),
            20.0,
            vec![
                Vector3::new(20.0, 22.0, 4.0),
                Vector3::new(20.0, 24.0, 4.0),
                Vector3::new(20.0, 24.0, 5.5),
                Vector3::new(20.0, 22.0, 5.5),
            ],
        );
        let link_verts = vec![
            Vector3::new(22.0, 22.0, 3.0),
            Vector3::new(24.0, 22.0, 3.0),
            Vector3::new(24.0, 24.0, 3.0),
            Vector3::new(22.0, 24.0, 3.0),
        ];

        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(20.0, 20.0, 26.0, 26.0, 0.0, floor1_id),
                floor_quad(20.0, 20.0, 26.0, 26.0, 3.0, floor2_id),
            ],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(20.0, 20.0, 0.0),
                    Vector3::new(26.0, 26.0, 2.8),
                    vec![
                        ground_door,
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0102),
                            up,
                            -3.0,
                            link_verts.clone(),
                        ),
                    ],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(20.0, 20.0, 3.0),
                    Vector3::new(26.0, 26.0, 6.0),
                    vec![
                        second_floor_window,
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0101),
                            up,
                            -3.0,
                            link_verts,
                        ),
                    ],
                ),
            ],
        );

        let to_2f = test_pos(floor2_id, 23.0, 23.0, 3.0);
        for (from, allow_window_reach, arrival_radius) in [
            (test_pos(lb | 0x0001, 15.0, 23.0, 0.0), false, 1.0),
            (test_pos(lb | 0x0001, 15.0, 23.0, 0.0), true, 5.5),
            (test_pos(floor1_id, 23.0, 23.0, 0.0), false, 1.0),
        ] {
            let res = scene
                .find_path(&PathRequest {
                    max_drop_height: 1.5,
                    arrival_radius,
                    allow_window_reach,
                    ..default_request(from, to_2f)
                })
                .unwrap();
            assert!(!res.reachable);
            assert_eq!(
                res.failure_reason,
                Some(PathFailureReason::GoalUnreachable),
                "unreachable 2F with exterior window must fail fast as GoalUnreachable (allow_window_reach={allow_window_reach}): {res:?}"
            );
        }
    }

    #[test]
    fn behind_counter_vendor_stops_on_customer_floor_within_arrival_radius() {
        let lb = 0x555D_0000_u32;
        let customer_id = lb | 0x0101;
        let counter_id = lb | 0x0102;
        let vendor_id = lb | 0x0103;
        let sealed_id = lb | 0x0104;

        let counter_front = make_quad(
            vec![
                Vector3::new(26.0, 20.0, 0.0),
                Vector3::new(26.0, 26.0, 0.0),
                Vector3::new(26.0, 26.0, 1.0),
                Vector3::new(26.0, 20.0, 1.0),
            ],
            Vector3::new(-1.0, 0.0, 0.0),
            StaticColliderPlacement::EnvCellShell {
                cell_id: customer_id,
            },
        );
        let sealed_wall = make_quad(
            vec![
                Vector3::new(20.0, 26.0, 0.0),
                Vector3::new(26.0, 26.0, 0.0),
                Vector3::new(26.0, 26.0, 2.8),
                Vector3::new(20.0, 26.0, 2.8),
            ],
            Vector3::new(0.0, -1.0, 0.0),
            StaticColliderPlacement::EnvCellShell {
                cell_id: customer_id,
            },
        );

        let outdoor_door = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(1.0, 0.0, 0.0),
            -20.0,
            vec![
                Vector3::new(20.0, 22.0, 0.0),
                Vector3::new(20.0, 24.0, 0.0),
                Vector3::new(20.0, 24.0, 2.5),
                Vector3::new(20.0, 22.0, 2.5),
            ],
        );
        let west_counter_ap = vec![
            Vector3::new(26.0, 22.0, 1.0),
            Vector3::new(26.0, 24.0, 1.0),
            Vector3::new(26.0, 24.0, 2.8),
            Vector3::new(26.0, 22.0, 2.8),
        ];
        let east_counter_ap = vec![
            Vector3::new(26.4, 22.0, 1.0),
            Vector3::new(26.4, 24.0, 1.0),
            Vector3::new(26.4, 24.0, 2.8),
            Vector3::new(26.4, 22.0, 2.8),
        ];
        let north_transom_ap = vec![
            Vector3::new(22.0, 26.0, 1.8),
            Vector3::new(24.0, 26.0, 1.8),
            Vector3::new(24.0, 26.0, 2.6),
            Vector3::new(22.0, 26.0, 2.6),
        ];

        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(20.0, 20.0, 26.0, 26.0, 0.0, customer_id),
                floor_quad(26.0, 22.0, 26.4, 24.0, 1.0, counter_id),
                counter_front,
                floor_quad(26.4, 20.0, 30.0, 26.0, 0.0, vendor_id),
                sealed_wall,
                floor_quad(20.0, 26.0, 26.0, 30.0, 0.0, sealed_id),
            ],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(20.0, 20.0, 0.0),
                    Vector3::new(26.0, 26.0, 2.8),
                    vec![
                        outdoor_door,
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0102),
                            Vector3::new(-1.0, 0.0, 0.0),
                            26.0,
                            west_counter_ap.clone(),
                        ),
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0104),
                            Vector3::new(0.0, -1.0, 0.0),
                            26.0,
                            north_transom_ap.clone(),
                        ),
                    ],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(26.0, 22.0, 1.0),
                    Vector3::new(26.4, 24.0, 2.8),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0101),
                            Vector3::new(1.0, 0.0, 0.0),
                            -26.0,
                            west_counter_ap,
                        ),
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0103),
                            Vector3::new(-1.0, 0.0, 0.0),
                            26.4,
                            east_counter_ap.clone(),
                        ),
                    ],
                ),
                cell_box_volume(
                    0x0103,
                    Vector3::new(26.4, 20.0, 0.0),
                    Vector3::new(30.0, 26.0, 2.8),
                    vec![make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0102),
                        Vector3::new(1.0, 0.0, 0.0),
                        -26.4,
                        east_counter_ap,
                    )],
                ),
                cell_box_volume(
                    0x0104,
                    Vector3::new(20.0, 26.0, 0.0),
                    Vector3::new(26.0, 30.0, 2.8),
                    vec![make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0101),
                        Vector3::new(0.0, 1.0, 0.0),
                        -26.0,
                        north_transom_ap,
                    )],
                ),
            ],
        );

        // Both indoor and outdoor starts targeting the vendor behind the counter (2 portal hops)
        // must arrive cleanly on the customer floor without climbing onto the 1.0m counter.
        let vendor_pos = test_pos(vendor_id, 27.5, 23.0, 0.0);
        for from in [
            test_pos(customer_id, 22.0, 23.0, 0.0),
            test_pos(lb | 0x0001, 15.0, 23.0, 0.0),
        ] {
            let res = scene
                .find_path(&PathRequest {
                    arrival_radius: 2.5,
                    ..default_request(from, vendor_pos)
                })
                .unwrap();
            assert!(
                res.reachable && res.reached_goal,
                "vendor behind open counter must be reachable within arrival_radius: {res:?}"
            );
            let last = res.waypoints.last().expect("final waypoint");
            assert_eq!(
                last.landblock_id,
                Guid(customer_id),
                "must stop on customer side of counter, not behind it: {:?}",
                res.waypoints
            );
            assert!(
                last.coords.z <= 0.25,
                "must remain on customer floor instead of climbing counter: {last:?}"
            );
        }

        // Targeting a room behind a full-height solid wall must NOT falsely arrive through the wall.
        let behind_wall = scene
            .find_path(&PathRequest {
                arrival_radius: 2.5,
                ..default_request(
                    test_pos(customer_id, 23.0, 24.5, 0.0),
                    test_pos(sealed_id, 23.0, 27.0, 0.0),
                )
            })
            .unwrap();
        assert!(
            !behind_wall.reachable,
            "arrival_radius must never claim arrival through a solid wall: {behind_wall:?}"
        );

        // Placing a closed door in the counter opening must report `BlockedByDoor` (not silently
        // degrade to `GoalUnreachable`), pulling back in front of the door on the customer side.
        let shutter_guid = Guid(0x8888_0102);
        let shutter = PathDoorObstacle {
            guid: shutter_guid,
            position: test_pos(customer_id, 26.2, 23.0, 0.0),
            radius: 0.8,
            height: 2.8,
            bounds: None,
        };
        let blocked = scene
            .find_path(&PathRequest {
                arrival_radius: 2.5,
                blocking_doors: &[shutter],
                ..default_request(test_pos(customer_id, 22.0, 23.0, 0.0), vendor_pos)
            })
            .unwrap();
        assert!(!blocked.reachable);
        assert_eq!(
            blocked.failure_reason,
            Some(PathFailureReason::BlockedByDoor),
            "closed door across goal_arrival_cells must report BlockedByDoor: {blocked:?}"
        );
        assert_eq!(blocked.blocked_by_door, Some(shutter_guid));
        let stop = blocked.waypoints.last().expect("door approach waypoint");
        assert_eq!(stop.landblock_id, Guid(customer_id));
        assert!(
            stop.coords.x < 25.5,
            "should pull back in front of closed counter shutter: {stop:?}"
        );
    }

    #[test]
    fn vertical_doorway_crossing_insets_cleanly_from_side_jambs() {
        let lb = 0x555E_0000_u32;
        let west_id = lb | 0x0101;
        let east_id = lb | 0x0102;
        let door_verts = vec![
            Vector3::new(5.0, 4.0, 0.0),
            Vector3::new(5.0, 6.0, 0.0),
            Vector3::new(5.0, 6.0, 2.5),
            Vector3::new(5.0, 4.0, 2.5),
        ];

        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(0.0, 0.0, 5.0, 10.0, 0.0, west_id),
                floor_quad(5.0, 0.0, 10.0, 10.0, 0.0, east_id),
            ],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(0.0, 0.0, 0.0),
                    Vector3::new(5.0, 10.0, 2.8),
                    vec![make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0102),
                        Vector3::new(1.0, 0.0, 0.0),
                        -5.0,
                        door_verts.clone(),
                    )],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(5.0, 0.0, 0.0),
                    Vector3::new(10.0, 10.0, 2.8),
                    vec![make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0101),
                        Vector3::new(-1.0, 0.0, 0.0),
                        5.0,
                        door_verts,
                    )],
                ),
            ],
        );

        let res = scene
            .find_path(&PathRequest {
                arrival_radius: 0.5,
                ..default_request(
                    test_pos(west_id, 2.0, 8.5, 0.0),
                    test_pos(east_id, 8.0, 8.5, 0.0),
                )
            })
            .unwrap();
        assert!(res.reachable && res.reached_goal, "{res:?}");
        let portal_wp = res
            .waypoints
            .iter()
            .find(|w| (w.coords.x - 5.0).abs() < 0.05)
            .expect("doorway crossing waypoint");
        assert!(
            portal_wp.coords.y >= 4.0 + PORTAL_JAMB_INSET_M - 1e-3
                && portal_wp.coords.y <= 6.0 - PORTAL_JAMB_INSET_M + 1e-3,
            "doorway crossing must stay inset by PORTAL_JAMB_INSET_M from side jambs: {portal_wp:?}"
        );
    }

    #[test]
    fn indoor_to_outdoor_ignores_overhead_horizontal_skylight_and_uses_doorway() {
        let lb = 0x555F_0000_u32;
        let room_id = lb | 0x0101;
        let roof_skylight = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(0.0, 0.0, -1.0),
            5.0,
            vec![
                Vector3::new(25.0, 22.0, 5.0),
                Vector3::new(28.0, 22.0, 5.0),
                Vector3::new(28.0, 26.0, 5.0),
                Vector3::new(25.0, 26.0, 5.0),
            ],
        );
        let west_door = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(1.0, 0.0, 0.0),
            -20.0,
            vec![
                Vector3::new(20.0, 23.0, 0.0),
                Vector3::new(20.0, 25.0, 0.0),
                Vector3::new(20.0, 25.0, 2.5),
                Vector3::new(20.0, 23.0, 2.5),
            ],
        );

        let scene = insert_flat_scene(
            lb,
            vec![floor_quad(20.0, 20.0, 28.0, 28.0, 0.0, room_id)],
            vec![cell_box_volume(
                0x0101,
                Vector3::new(20.0, 20.0, 0.0),
                Vector3::new(28.0, 28.0, 5.0),
                vec![roof_skylight, west_door],
            )],
        );

        let res = scene
            .find_path(&default_request(
                test_pos(room_id, 26.0, 24.0, 0.0),
                test_pos(lb | 0x0001, 34.0, 24.0, 0.0),
            ))
            .unwrap();
        assert!(res.reachable && res.reached_goal, "{res:?}");
        assert!(
            res.waypoints.iter().all(|w| w.coords.z < 1.0),
            "path must exit via ground-level west doorway, never via 5m overhead skylight: {:?}",
            res.waypoints
        );
        assert!(
            res.waypoints.iter().any(|w| w.coords.x <= 20.5),
            "path must pass through west doorway at x = 20: {:?}",
            res.waypoints
        );
    }

    #[test]
    fn isolated_elevated_prop_with_one_way_step_down_fails_fast_from_outdoors() {
        let lb = 0x5560_0000_u32;
        let room_id = lb | 0x0101;
        let west_door = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(1.0, 0.0, 0.0),
            -20.0,
            vec![
                Vector3::new(20.0, 22.0, 0.0),
                Vector3::new(20.0, 24.0, 0.0),
                Vector3::new(20.0, 24.0, 2.5),
                Vector3::new(20.0, 22.0, 2.5),
            ],
        );

        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(20.0, 20.0, 26.0, 26.0, 0.0, room_id),
                floor_quad(23.2, 22.0, 25.6, 24.4, 0.8, room_id),
            ],
            vec![cell_box_volume(
                0x0101,
                Vector3::new(20.0, 20.0, 0.0),
                Vector3::new(26.0, 26.0, 3.5),
                vec![west_door],
            )],
        );

        // Confirm the tabletop actually emits a directed downward step-down edge to the floor so
        // this test genuinely exercises reverse-BFS directionality rather than passing vacuously.
        let down = scene
            .find_path(&PathRequest {
                arrival_radius: 0.0,
                ..default_request(
                    test_pos(room_id, 24.4, 23.2, 0.8),
                    test_pos(lb | 0x0001, 15.0, 23.0, 0.0),
                )
            })
            .unwrap();
        assert!(
            down.reachable && down.reached_goal,
            "tabletop must have a valid one-way step-down route to outdoors: {down:?}"
        );

        let res = scene
            .find_path(&PathRequest {
                arrival_radius: 0.0,
                ..default_request(
                    test_pos(lb | 0x0001, 15.0, 23.0, 0.0),
                    test_pos(room_id, 24.4, 23.2, 0.8),
                )
            })
            .unwrap();
        assert!(!res.reachable);
        assert_eq!(
            res.failure_reason,
            Some(PathFailureReason::GoalUnreachable),
            "unclimbable elevated tabletop must fail fast as GoalUnreachable (not NodeBudgetExceeded): {res:?}"
        );
    }

    #[test]
    fn outdoor_to_indoor_vertical_drop_in_past_solid_pit_wall_succeeds() {
        let lb = 0x5561_0000_u32;
        let upper_id = lb | 0x0101;
        let pit_id = lb | 0x0102;

        // Upper vestibule (`z = 0.0`, outdoor doorway on west `x = 20`) drops 3.0m through an
        // east vertical portal (`x = 26, z in [0.0, 2.5]`) into a sunken pit (`z = -3.0`) whose
        // west pit ledge wall (`x = 26, z in [-3.0, 0.0]`) is solid. Reverse reachability must
        // sweep from the upper takeoff instead of upward from the pit floor into the ledge wall.
        let pit_ledge_wall = make_quad(
            vec![
                Vector3::new(26.0, 20.0, -3.0),
                Vector3::new(26.0, 26.0, -3.0),
                Vector3::new(26.0, 26.0, 0.0),
                Vector3::new(26.0, 20.0, 0.0),
            ],
            Vector3::new(1.0, 0.0, 0.0),
            StaticColliderPlacement::EnvCellShell { cell_id: pit_id },
        );
        let west_door = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(1.0, 0.0, 0.0),
            -20.0,
            vec![
                Vector3::new(20.0, 22.0, 0.0),
                Vector3::new(20.0, 24.0, 0.0),
                Vector3::new(20.0, 24.0, 2.5),
                Vector3::new(20.0, 22.0, 2.5),
            ],
        );
        let drop_portal_verts = vec![
            Vector3::new(26.0, 22.0, 0.0),
            Vector3::new(26.0, 24.0, 0.0),
            Vector3::new(26.0, 24.0, 2.5),
            Vector3::new(26.0, 22.0, 2.5),
        ];

        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(20.0, 20.0, 26.0, 26.0, 0.0, upper_id),
                floor_quad(26.0, 20.0, 32.0, 26.0, -3.0, pit_id),
                pit_ledge_wall,
            ],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(20.0, 20.0, 0.0),
                    Vector3::new(26.0, 26.0, 3.0),
                    vec![
                        west_door,
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0102),
                            Vector3::new(-1.0, 0.0, 0.0),
                            26.0,
                            drop_portal_verts.clone(),
                        ),
                    ],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(26.0, 20.0, -3.0),
                    Vector3::new(32.0, 26.0, 3.0),
                    vec![make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0101),
                        Vector3::new(1.0, 0.0, 0.0),
                        -26.0,
                        drop_portal_verts,
                    )],
                ),
            ],
        );

        let res = scene
            .find_path(&PathRequest {
                max_drop_height: 4.0,
                ..default_request(
                    test_pos(lb | 0x0001, 15.0, 23.0, 0.0),
                    test_pos(pit_id, 29.0, 23.0, -3.0),
                )
            })
            .unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "outdoor -> upper room -> vertical drop past pit wall must succeed: {res:?}"
        );
        assert!(
            !res.drop_waypoints.is_empty(),
            "expected drop waypoint at pit lip: {res:?}"
        );
    }

    #[test]
    fn walled_off_exterior_portal_fails_fast_without_outdoor_flood() {
        let lb = 0x5562_0000_u32;
        let room_id = lb | 0x0101;
        // Solid exterior building shell sealing the building footprint (`[19.4, 26.0] x [20.0, 26.0]`)
        // including a west wall 0.6m outside the doorway (`x = 19.4`) and a low interior foundation
        // cap (`z = 1.0`) suppressing outdoor terrain spans underneath the building. Every outdoor
        // quad outside the shell has its ray into the portal blocked by the shell walls.
        let shell_wall = |verts: Vec<Vector3>, normal: Vector3| {
            make_quad(
                verts,
                normal,
                StaticColliderPlacement::BuildingShell { source_index: 0 },
            )
        };
        let blocking_west = shell_wall(
            vec![
                Vector3::new(19.4, 20.0, 0.0),
                Vector3::new(19.4, 26.0, 0.0),
                Vector3::new(19.4, 26.0, 3.0),
                Vector3::new(19.4, 20.0, 3.0),
            ],
            Vector3::new(-1.0, 0.0, 0.0),
        );
        let blocking_south = shell_wall(
            vec![
                Vector3::new(19.4, 20.0, 0.0),
                Vector3::new(26.0, 20.0, 0.0),
                Vector3::new(26.0, 20.0, 3.0),
                Vector3::new(19.4, 20.0, 3.0),
            ],
            Vector3::new(0.0, -1.0, 0.0),
        );
        let blocking_north = shell_wall(
            vec![
                Vector3::new(19.4, 26.0, 0.0),
                Vector3::new(26.0, 26.0, 0.0),
                Vector3::new(26.0, 26.0, 3.0),
                Vector3::new(19.4, 26.0, 3.0),
            ],
            Vector3::new(0.0, 1.0, 0.0),
        );
        let blocking_east = shell_wall(
            vec![
                Vector3::new(26.0, 20.0, 0.0),
                Vector3::new(26.0, 26.0, 0.0),
                Vector3::new(26.0, 26.0, 3.0),
                Vector3::new(26.0, 20.0, 3.0),
            ],
            Vector3::new(1.0, 0.0, 0.0),
        );
        let foundation_cap = shell_wall(
            vec![
                Vector3::new(19.4, 20.0, 1.0),
                Vector3::new(26.0, 20.0, 1.0),
                Vector3::new(26.0, 26.0, 1.0),
                Vector3::new(19.4, 26.0, 1.0),
            ],
            Vector3::new(0.0, 0.0, -1.0),
        );
        let west_door = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(1.0, 0.0, 0.0),
            -20.0,
            vec![
                Vector3::new(20.0, 22.0, 0.0),
                Vector3::new(20.0, 24.0, 0.0),
                Vector3::new(20.0, 24.0, 2.5),
                Vector3::new(20.0, 22.0, 2.5),
            ],
        );

        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(20.0, 20.0, 26.0, 26.0, 0.0, room_id),
                blocking_west,
                blocking_south,
                blocking_north,
                blocking_east,
                foundation_cap,
            ],
            vec![cell_box_volume(
                0x0101,
                Vector3::new(20.0, 20.0, 0.0),
                Vector3::new(26.0, 26.0, 3.0),
                vec![west_door],
            )],
        );

        let res = scene
            .find_path(&default_request(
                test_pos(lb | 0x0001, 15.0, 23.0, 0.0),
                test_pos(room_id, 23.0, 23.0, 0.0),
            ))
            .unwrap();
        assert!(!res.reachable);
        assert_eq!(
            res.failure_reason,
            Some(PathFailureReason::GoalUnreachable),
            "walled-off exterior doorway must fail fast as GoalUnreachable (not NodeBudgetExceeded): {res:?}"
        );
    }

    #[test]
    fn thin_vestibule_door_is_not_double_penalized_in_pass_two() {
        // Two exterior doorways into a room: a nearby east doorway through a 0.20m-thick vestibule
        // (`0x0102`) blocked by `near_door`, and a farther south doorway (`0x0103`) 8m away blocked
        // by `far_door`. Both transitions into/out of `0x0102` overlap `near_door`'s padded volume,
        // so Pass 2 must charge `DOOR_PASS_PENALTY_M` once per door GUID and pick `near_door`.
        let lb = 0x5563_0000_u32;
        let room_id = lb | 0x0101;
        let east_vestibule_id = lb | 0x0102;
        let south_vestibule_id = lb | 0x0103;

        let east_in = vec![
            Vector3::new(26.0, 22.0, 0.0),
            Vector3::new(26.0, 24.0, 0.0),
            Vector3::new(26.0, 24.0, 2.5),
            Vector3::new(26.0, 22.0, 2.5),
        ];
        let east_out = vec![
            Vector3::new(26.2, 22.0, 0.0),
            Vector3::new(26.2, 24.0, 0.0),
            Vector3::new(26.2, 24.0, 2.5),
            Vector3::new(26.2, 22.0, 2.5),
        ];
        let south_in = vec![
            Vector3::new(22.0, 20.0, 0.0),
            Vector3::new(24.0, 20.0, 0.0),
            Vector3::new(24.0, 20.0, 2.5),
            Vector3::new(22.0, 20.0, 2.5),
        ];
        let south_out = vec![
            Vector3::new(22.0, 19.0, 0.0),
            Vector3::new(24.0, 19.0, 0.0),
            Vector3::new(24.0, 19.0, 2.5),
            Vector3::new(22.0, 19.0, 2.5),
        ];

        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(20.0, 20.0, 26.0, 26.0, 0.0, room_id),
                floor_quad(26.0, 22.0, 26.2, 24.0, 0.0, east_vestibule_id),
                floor_quad(22.0, 19.0, 24.0, 20.0, 0.0, south_vestibule_id),
            ],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(20.0, 20.0, 0.0),
                    Vector3::new(26.0, 26.0, 3.0),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0102),
                            Vector3::new(-1.0, 0.0, 0.0),
                            26.0,
                            east_in.clone(),
                        ),
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0103),
                            Vector3::new(0.0, 1.0, 0.0),
                            -20.0,
                            south_in.clone(),
                        ),
                    ],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(26.0, 22.0, 0.0),
                    Vector3::new(26.2, 24.0, 2.5),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0101),
                            Vector3::new(1.0, 0.0, 0.0),
                            -26.0,
                            east_in,
                        ),
                        make_portal(
                            CellCollisionPortalTarget::Outdoor,
                            Vector3::new(-1.0, 0.0, 0.0),
                            26.2,
                            east_out,
                        ),
                    ],
                ),
                cell_box_volume(
                    0x0103,
                    Vector3::new(22.0, 19.0, 0.0),
                    Vector3::new(24.0, 20.0, 2.5),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0101),
                            Vector3::new(0.0, -1.0, 0.0),
                            20.0,
                            south_in,
                        ),
                        make_portal(
                            CellCollisionPortalTarget::Outdoor,
                            Vector3::new(0.0, 1.0, 0.0),
                            -19.0,
                            south_out,
                        ),
                    ],
                ),
            ],
        );

        let near_door = PathDoorObstacle {
            guid: Guid(0x7000_0001),
            position: test_pos(lb | 0x0001, 26.2, 23.0, 0.0),
            radius: 0.9,
            height: 2.5,
            bounds: None,
        };
        let far_door = PathDoorObstacle {
            guid: Guid(0x7000_0002),
            position: test_pos(lb | 0x0001, 23.0, 19.0, 0.0),
            radius: 0.9,
            height: 2.5,
            bounds: None,
        };

        let res = scene
            .find_path(&PathRequest {
                blocking_doors: &[near_door, far_door],
                ..default_request(
                    test_pos(lb | 0x0001, 27.5, 23.0, 0.0),
                    test_pos(room_id, 23.0, 23.0, 0.0),
                )
            })
            .unwrap();
        assert_eq!(res.failure_reason, Some(PathFailureReason::BlockedByDoor));
        assert_eq!(
            res.blocked_by_door,
            Some(near_door.guid),
            "thin vestibule door 1.3m away must beat far door 8m away: {res:?}"
        );
    }

    #[test]
    fn door_approach_point_aligns_squarely_with_off_axis_room_quad() {
        // Large indoor room `x in [20, 28], y in [20, 28]` whose doorway sits off-axis along the
        // west wall at `y in [25, 27]` (center `y = 26.0`, while room quad center is `y = 24.0`).
        // The Pass-2 approach waypoint must pull back along `y ≈ 26.0` instead of drifting south
        // toward `y = 24.0` against the south doorjamb wall.
        let lb = 0x5564_0000_u32;
        let room_id = lb | 0x0101;
        let door_portal = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(1.0, 0.0, 0.0),
            -20.0,
            vec![
                Vector3::new(20.0, 25.0, 0.0),
                Vector3::new(20.0, 27.0, 0.0),
                Vector3::new(20.0, 27.0, 2.5),
                Vector3::new(20.0, 25.0, 2.5),
            ],
        );
        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(20.0, 20.0, 28.0, 28.0, 0.0, room_id),
                // West interior wall flanking the doorway (`y in [20, 25]` and `[27, 28]`) so
                // south-side quads cannot stitch laterally through the solid wall into the door.
                make_quad(
                    vec![
                        Vector3::new(20.0, 20.0, 0.0),
                        Vector3::new(20.0, 25.0, 0.0),
                        Vector3::new(20.0, 25.0, 3.0),
                        Vector3::new(20.0, 20.0, 3.0),
                    ],
                    Vector3::new(1.0, 0.0, 0.0),
                    StaticColliderPlacement::EnvCellShell { cell_id: room_id },
                ),
            ],
            vec![cell_box_volume(
                0x0101,
                Vector3::new(20.0, 20.0, 0.0),
                Vector3::new(28.0, 28.0, 3.0),
                vec![door_portal],
            )],
        );
        let west_door = PathDoorObstacle {
            guid: Guid(0x7000_0003),
            position: test_pos(lb | 0x0001, 20.0, 26.0, 0.0),
            radius: 0.9,
            height: 2.5,
            bounds: None,
        };
        let res = scene
            .find_path(&PathRequest {
                blocking_doors: &[west_door],
                ..default_request(
                    test_pos(room_id, 26.0, 22.0, 0.0),
                    test_pos(lb | 0x0001, 15.0, 26.0, 0.0),
                )
            })
            .unwrap();
        assert_eq!(res.failure_reason, Some(PathFailureReason::BlockedByDoor));
        assert_eq!(res.blocked_by_door, Some(west_door.guid));
        let approach = res.waypoints.last().expect("approach waypoint");
        assert!(
            (approach.coords.y - 26.0).abs() <= 0.35 && approach.coords.x >= 20.8,
            "approach waypoint must pull back along doorway center (x>=20.8, y≈26.0), got {approach:?}"
        );

        // Shallow-along-X, wide-along-Y single quad touching the doorway (`q.min_x == 20.0`, no
        // west wall erosion) so `face_dist <= 0.20` and `|anchor_dy| > |anchor_dx|` (0.8 < 1.0):
        // pullback must still step perpendicular (+X) into the room instead of sliding along the
        // west wall.
        let lb2 = 0x5567_0000_u32;
        let shallow_room = lb2 | 0x0101;
        let shallow_scene = insert_flat_scene(
            lb2,
            vec![floor_quad(20.0, 22.0, 21.6, 26.0, 0.0, shallow_room)],
            vec![cell_box_volume(
                0x0101,
                Vector3::new(20.0, 22.0, 0.0),
                Vector3::new(21.6, 26.0, 3.0),
                vec![make_portal(
                    CellCollisionPortalTarget::Outdoor,
                    Vector3::new(1.0, 0.0, 0.0),
                    -20.0,
                    vec![
                        Vector3::new(20.0, 24.0, 0.0),
                        Vector3::new(20.0, 26.0, 0.0),
                        Vector3::new(20.0, 26.0, 2.5),
                        Vector3::new(20.0, 24.0, 2.5),
                    ],
                )],
            )],
        );
        let shallow_door = PathDoorObstacle {
            guid: Guid(0x7000_0004),
            position: test_pos(lb2 | 0x0001, 20.0, 25.0, 0.0),
            radius: 0.9,
            height: 2.5,
            bounds: None,
        };
        let shallow_res = shallow_scene
            .find_path(&PathRequest {
                blocking_doors: &[shallow_door],
                ..default_request(
                    test_pos(shallow_room, 20.8, 22.6, 0.0),
                    test_pos(lb2 | 0x0001, 15.0, 25.0, 0.0),
                )
            })
            .unwrap();
        assert_eq!(
            shallow_res.failure_reason,
            Some(PathFailureReason::BlockedByDoor)
        );
        let shallow_approach = shallow_res.waypoints.last().expect("shallow approach");
        assert!(
            (shallow_approach.coords.y - 25.0).abs() <= 0.35 && shallow_approach.coords.x >= 20.8,
            "touching shallow quad must pull back +X into room rather than sliding along wall: {shallow_approach:?}"
        );
    }

    #[test]
    fn allow_window_reach_stops_outside_open_service_window() {
        // Outdoor caller at `(23, 15)` targeting an indoor vendor at `(23, 23)` inside a shop
        // whose south wall (`y = 20`) has a 1.0m-tall lower apron (`z = [0, 1.0]`), an open
        // service window (`z = [1.0, 2.5]`), and an upper wall (`z = [2.5, 3.5]`), while the real
        // doorway sits on the far west wall (`x = 18`).
        let lb = 0x5565_0000_u32;
        let room_id = lb | 0x0101;
        let shell_x = |x: f32, y0: f32, y1: f32, z0: f32, z1: f32, nx: f32| {
            make_quad(
                vec![
                    Vector3::new(x, y0, z0),
                    Vector3::new(x, y1, z0),
                    Vector3::new(x, y1, z1),
                    Vector3::new(x, y0, z1),
                ],
                Vector3::new(nx, 0.0, 0.0),
                StaticColliderPlacement::BuildingShell { source_index: 0 },
            )
        };
        let shell_y = |y: f32, x0: f32, x1: f32, z0: f32, z1: f32, ny: f32| {
            make_quad(
                vec![
                    Vector3::new(x0, y, z0),
                    Vector3::new(x1, y, z0),
                    Vector3::new(x1, y, z1),
                    Vector3::new(x0, y, z1),
                ],
                Vector3::new(0.0, ny, 0.0),
                StaticColliderPlacement::BuildingShell { source_index: 0 },
            )
        };
        // Foundation ceiling cap suppressing hollow outdoor terrain inside the building footprint
        // while keeping the exterior doorways/windows outside `x = 18` and `y = 20` open.
        let interior_cap = make_quad(
            vec![
                Vector3::new(18.6, 20.6, 1.0),
                Vector3::new(27.4, 20.6, 1.0),
                Vector3::new(27.4, 25.4, 1.0),
                Vector3::new(18.6, 25.4, 1.0),
            ],
            Vector3::new(0.0, 0.0, -1.0),
            StaticColliderPlacement::BuildingShell { source_index: 0 },
        );
        let south_window_portal = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(0.0, 1.0, 0.0),
            -20.0,
            vec![
                Vector3::new(21.0, 20.0, 1.0),
                Vector3::new(25.0, 20.0, 1.0),
                Vector3::new(25.0, 20.0, 2.5),
                Vector3::new(21.0, 20.0, 2.5),
            ],
        );
        let west_door_portal = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(1.0, 0.0, 0.0),
            -18.0,
            vec![
                Vector3::new(18.0, 22.0, 0.0),
                Vector3::new(18.0, 24.0, 0.0),
                Vector3::new(18.0, 24.0, 2.5),
                Vector3::new(18.0, 22.0, 2.5),
            ],
        );

        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(18.0, 20.0, 28.0, 26.0, 0.0, room_id),
                shell_y(20.0, 18.0, 28.0, 0.0, 1.0, -1.0),
                shell_y(20.0, 18.0, 28.0, 2.5, 3.5, -1.0),
                shell_y(26.0, 18.0, 28.0, 0.0, 3.5, 1.0),
                shell_x(28.0, 20.0, 26.0, 0.0, 3.5, 1.0),
                shell_x(18.0, 20.0, 22.0, 0.0, 3.5, -1.0),
                shell_x(18.0, 24.0, 26.0, 0.0, 3.5, -1.0),
                interior_cap,
            ],
            vec![cell_box_volume(
                0x0101,
                Vector3::new(18.0, 20.0, 0.0),
                Vector3::new(28.0, 26.0, 3.5),
                vec![south_window_portal, west_door_portal],
            )],
        );

        let from = test_pos(lb | 0x0001, 23.0, 15.0, 0.0);
        let to = test_pos(room_id, 23.0, 23.0, 0.0);

        // With `allow_window_reach: false`, path must enter through the west doorway.
        let enter_res = scene
            .find_path(&PathRequest {
                arrival_radius: 5.0,
                allow_window_reach: false,
                ..default_request(from, to)
            })
            .unwrap();
        assert!(enter_res.reachable && enter_res.reached_goal);
        assert_eq!(
            enter_res.waypoints.last().unwrap().landblock_id,
            Guid(room_id),
            "default pathing without window reach must enter the indoor room: {enter_res:?}"
        );

        // With `allow_window_reach: true`, path stops outside the south service window.
        let window_res = scene
            .find_path(&PathRequest {
                arrival_radius: 5.0,
                allow_window_reach: true,
                ..default_request(from, to)
            })
            .unwrap();
        assert!(window_res.reachable && window_res.reached_goal);
        let end = window_res.waypoints.last().unwrap();
        assert!(
            end.is_outdoor_frame() && end.coords.y < 20.0,
            "window-reach path must stop outdoors south of the service window: {window_res:?}"
        );
        assert!(
            window_res.total_distance < enter_res.total_distance,
            "window-reach path should be shorter than wrapping around to the west door"
        );

        // From the solid north side (`y = 29`), chest-height LOS is blocked by the north wall, so
        // `allow_window_reach: true` must NOT falsely arrive behind the solid wall.
        let north_from = test_pos(lb | 0x0001, 23.0, 29.0, 0.0);
        let north_res = scene
            .find_path(&PathRequest {
                arrival_radius: 5.0,
                allow_window_reach: true,
                ..default_request(north_from, to)
            })
            .unwrap();
        assert!(north_res.reachable && north_res.reached_goal);
        let north_end = north_res.waypoints.last().unwrap();
        assert!(
            !north_end.is_outdoor_frame() || north_end.coords.y < 20.0,
            "solid north wall must block window arrival: {north_res:?}"
        );
    }

    #[test]
    fn building_shell_outdoor_tile_preserves_narrow_diagonal_ramp() {
        // A 2.0m-wide diagonal exterior staircase attached to a `BuildingShell` must stay walkable
        // end-to-end under the adaptive `OUTDOOR_BUILDING_VOXEL_CS` (`0.30m`) tile resolution.
        let lb = 0x5566_0000_u32;
        let ramp_len = 8.0_f32;
        let half_w = 1.0_f32;
        let d = std::f32::consts::FRAC_1_SQRT_2;
        // Axis along (+d, +d), perpendicular (-d, +d), rising from z = 0.0 to z = 4.0.
        let ox = 20.0_f32;
        let oy = 20.0_f32;
        let v0 = Vector3::new(ox - half_w * d, oy + half_w * d, 0.0);
        let v1 = Vector3::new(ox + half_w * d, oy - half_w * d, 0.0);
        let v2 = Vector3::new(
            ox + ramp_len * d + half_w * d,
            oy + ramp_len * d - half_w * d,
            4.0,
        );
        let v3 = Vector3::new(
            ox + ramp_len * d - half_w * d,
            oy + ramp_len * d + half_w * d,
            4.0,
        );
        let ramp_normal = Vector3::new(-0.5 * d, -0.5 * d, 1.0).normalize();
        let ramp = make_quad(
            vec![v0, v1, v2, v3],
            ramp_normal,
            StaticColliderPlacement::BuildingShell { source_index: 0 },
        );
        let top_x = ox + ramp_len * d;
        let top_y = oy + ramp_len * d;
        // Landing starts right beyond the top lip of the ramp so it never overhangs the climb
        // and blocks `AGENT_HEADROOM_M`.
        let landing = make_quad(
            vec![
                Vector3::new(top_x - half_w * d, top_y + half_w * d, 4.0),
                Vector3::new(top_x + half_w * d, top_y - half_w * d, 4.0),
                Vector3::new(
                    top_x + 3.0 * d + half_w * d,
                    top_y + 3.0 * d - half_w * d,
                    4.0,
                ),
                Vector3::new(
                    top_x + 3.0 * d - half_w * d,
                    top_y + 3.0 * d + half_w * d,
                    4.0,
                ),
            ],
            Vector3::new(0.0, 0.0, 1.0),
            StaticColliderPlacement::BuildingShell { source_index: 0 },
        );
        let scene = insert_flat_scene(lb, vec![ramp, landing], Vec::new());

        let res = scene
            .find_path(&default_request(
                test_pos(lb | 0x0001, 18.0, 18.0, 0.0),
                test_pos(lb | 0x0001, top_x + 1.5 * d, top_y + 1.5 * d, 4.0),
            ))
            .unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "2.0m diagonal exterior BuildingShell staircase must remain walkable: {res:?}"
        );
    }

    #[test]
    fn disconnected_outdoor_rooftop_fails_fast_as_goal_unreachable() {
        // A flat walkable building rooftop hovering 24m above flat outdoor terrain with no ramp
        // or balcony portal must fail fast as `GoalUnreachable` (never `NodeBudgetExceeded`) even
        // with large `arrival_radius`.
        let lb = 0x5568_0000_u32;
        let roof = make_quad(
            vec![
                Vector3::new(80.0, 128.0, 24.0),
                Vector3::new(90.0, 128.0, 24.0),
                Vector3::new(90.0, 138.0, 24.0),
                Vector3::new(80.0, 138.0, 24.0),
            ],
            Vector3::new(0.0, 0.0, 1.0),
            StaticColliderPlacement::BuildingShell { source_index: 0 },
        );
        let scene = insert_flat_scene(lb, vec![roof], Vec::new());

        for arrival_radius in [2.0_f32, 8.0_f32] {
            let res = scene
                .find_path(&PathRequest {
                    arrival_radius,
                    ..default_request(
                        test_pos(lb | 0x0001, 20.0, 20.0, 0.0),
                        test_pos(lb | 0x0001, 85.0, 133.0, 24.0),
                    )
                })
                .unwrap();
            assert_eq!(
                res.failure_reason,
                Some(PathFailureReason::GoalUnreachable),
                "disconnected rooftop must fail fast as GoalUnreachable (r={arrival_radius}): {res:?}"
            );
        }
    }

    #[test]
    fn indoor_alcove_start_steps_clear_of_wall_pilaster_before_portal() {
        // Two hallway cells (`0x0101` and `0x0102`) where the west wall steps inward by 0.60m
        // (`x = 20.0 -> 20.6`) at the `y = 24.0` portal, creating a south-facing pilaster lip.
        // Starting inside the alcove at `(20.52, 23.50)` must route clear of the pilaster corner
        // instead of aiming diagonally through `(20.6, 24.0)`.
        let lb = 0x5569_0000_u32;
        let cell_south = lb | 0x0101;
        let cell_north = lb | 0x0102;
        let wall_x = |cell: u32, x: f32, y0: f32, y1: f32, nx: f32| {
            make_quad(
                vec![
                    Vector3::new(x, y0, 0.0),
                    Vector3::new(x, y1, 0.0),
                    Vector3::new(x, y1, 3.5),
                    Vector3::new(x, y0, 3.5),
                ],
                Vector3::new(nx, 0.0, 0.0),
                StaticColliderPlacement::EnvCellShell { cell_id: cell },
            )
        };
        let pilaster = make_quad(
            vec![
                Vector3::new(20.0, 24.0, 0.0),
                Vector3::new(20.6, 24.0, 0.0),
                Vector3::new(20.6, 24.0, 3.5),
                Vector3::new(20.0, 24.0, 3.5),
            ],
            Vector3::new(0.0, -1.0, 0.0),
            StaticColliderPlacement::EnvCellShell {
                cell_id: cell_south,
            },
        );
        let portal_verts = vec![
            Vector3::new(20.6, 24.0, 0.0),
            Vector3::new(26.0, 24.0, 0.0),
            Vector3::new(26.0, 24.0, 3.5),
            Vector3::new(20.6, 24.0, 3.5),
        ];
        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(20.0, 20.0, 26.0, 24.0, 0.0, cell_south),
                floor_quad(20.6, 24.0, 26.0, 28.0, 0.0, cell_north),
                wall_x(cell_south, 20.0, 20.0, 24.0, 1.0),
                wall_x(cell_south, 26.0, 20.0, 24.0, -1.0),
                pilaster,
                wall_x(cell_north, 20.6, 24.0, 28.0, 1.0),
                wall_x(cell_north, 26.0, 24.0, 28.0, -1.0),
            ],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(20.0, 20.0, 0.0),
                    Vector3::new(26.0, 24.0, 3.5),
                    vec![make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0102),
                        Vector3::new(0.0, -1.0, 0.0),
                        24.0,
                        portal_verts.clone(),
                    )],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(20.6, 24.0, 0.0),
                    Vector3::new(26.0, 28.0, 3.5),
                    vec![make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0101),
                        Vector3::new(0.0, 1.0, 0.0),
                        -24.0,
                        portal_verts,
                    )],
                ),
            ],
        );

        let start = test_pos(cell_south, 20.52, 23.50, 0.0);
        let res = scene
            .find_path(&default_request(
                start,
                test_pos(cell_north, 23.0, 27.0, 0.0),
            ))
            .unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "path must succeed: {res:?}"
        );
        let first = res.waypoints[0];
        let clear = scene.is_static_sphere_sweep_clear(
            Guid(lb | 0xffff),
            Some(Guid(cell_south)),
            Vector3::new(start.coords.x, start.coords.y, start.coords.z + 0.48),
            Vector3::new(first.coords.x, first.coords.y, first.coords.z + 0.48),
            0.42,
        );
        assert!(
            clear,
            "first leg from alcove must clear west wall pilaster at r=0.42m: start={start:?} first={first:?} wps={:?}",
            res.waypoints
        );
    }

    #[test]
    fn vertically_split_coplanar_doorway_portals_merge_for_routing() {
        // Reproduces Gharu'ndim blacksmith doorways whose 2.8m-tall opening (`z = [0.0, 2.8]`) is
        // authored as two vertically stacked coplanar portal polygons (`[0.0, 0.8]` + `[0.8, 2.8]`).
        // Neither half passes headroom + step-up on its own, but together they form a normal doorway.
        let lb = 0x556A_0000_u32;
        let room_a = lb | 0x0101;
        let room_b = lb | 0x0102;
        let lower_verts = vec![
            Vector3::new(24.0, 21.0, 0.0),
            Vector3::new(24.0, 23.0, 0.0),
            Vector3::new(24.0, 23.0, 0.8),
            Vector3::new(24.0, 21.0, 0.8),
        ];
        let upper_verts = vec![
            Vector3::new(24.0, 21.0, 0.8),
            Vector3::new(24.0, 23.0, 0.8),
            Vector3::new(24.0, 23.0, 2.8),
            Vector3::new(24.0, 21.0, 2.8),
        ];
        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(20.0, 20.0, 24.0, 24.0, 0.0, room_a),
                floor_quad(24.0, 20.0, 28.0, 24.0, 0.0, room_b),
            ],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(20.0, 20.0, 0.0),
                    Vector3::new(24.0, 24.0, 3.5),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0102),
                            Vector3::new(-1.0, 0.0, 0.0),
                            24.0,
                            lower_verts.clone(),
                        ),
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0102),
                            Vector3::new(-1.0, 0.0, 0.0),
                            24.0,
                            upper_verts.clone(),
                        ),
                        make_portal(
                            CellCollisionPortalTarget::Outdoor,
                            Vector3::new(1.0, 0.0, 0.0),
                            -20.0,
                            vec![
                                Vector3::new(20.0, 21.0, 0.0),
                                Vector3::new(20.0, 23.0, 0.0),
                                Vector3::new(20.0, 23.0, 2.8),
                                Vector3::new(20.0, 21.0, 2.8),
                            ],
                        ),
                    ],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(24.0, 20.0, 0.0),
                    Vector3::new(28.0, 24.0, 3.5),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0101),
                            Vector3::new(1.0, 0.0, 0.0),
                            -24.0,
                            lower_verts,
                        ),
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0101),
                            Vector3::new(1.0, 0.0, 0.0),
                            -24.0,
                            upper_verts,
                        ),
                    ],
                ),
            ],
        );

        let res = scene
            .find_path(&default_request(
                test_pos(lb | 0x0001, 16.0, 22.0, 0.0),
                test_pos(room_b, 26.5, 22.0, 0.0),
            ))
            .unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "outdoor -> indoor path through vertically split doorway must succeed: {res:?}"
        );
    }

    #[test]
    fn vertically_split_multi_cell_doorway_stack_routes_in_both_directions() {
        // Models Asheron's Castle stacked doorway cells: full-height room (0x0101) connects to a
        // 1.0m lower vestibule (0x0102) topped by a 2.0m upper air cell (0x0103), both opening
        // outdoors across vertically touching portals (`z = [0, 1]` + `z = [1, 3]`).
        let lb = 0x556B_0000_u32;
        let room = lb | 0x0101;
        let low_vestibule = lb | 0x0102;
        let inner_low = vec![
            Vector3::new(24.0, 21.0, 0.0),
            Vector3::new(24.0, 23.0, 0.0),
            Vector3::new(24.0, 23.0, 1.0),
            Vector3::new(24.0, 21.0, 1.0),
        ];
        let inner_high = vec![
            Vector3::new(24.0, 21.0, 1.0),
            Vector3::new(24.0, 23.0, 1.0),
            Vector3::new(24.0, 23.0, 3.0),
            Vector3::new(24.0, 21.0, 3.0),
        ];
        let outer_low = vec![
            Vector3::new(26.0, 21.0, 0.0),
            Vector3::new(26.0, 23.0, 0.0),
            Vector3::new(26.0, 23.0, 1.0),
            Vector3::new(26.0, 21.0, 1.0),
        ];
        let outer_high = vec![
            Vector3::new(26.0, 21.0, 1.0),
            Vector3::new(26.0, 23.0, 1.0),
            Vector3::new(26.0, 23.0, 3.0),
            Vector3::new(26.0, 21.0, 3.0),
        ];
        let ceiling_horiz = vec![
            Vector3::new(24.0, 21.0, 1.0),
            Vector3::new(26.0, 21.0, 1.0),
            Vector3::new(26.0, 23.0, 1.0),
            Vector3::new(24.0, 23.0, 1.0),
        ];
        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(20.0, 20.0, 24.0, 24.0, 0.0, room),
                floor_quad(24.0, 20.0, 26.0, 24.0, 0.0, low_vestibule),
            ],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(20.0, 20.0, 0.0),
                    Vector3::new(24.0, 24.0, 3.5),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0102),
                            Vector3::new(-1.0, 0.0, 0.0),
                            24.0,
                            inner_low.clone(),
                        ),
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0103),
                            Vector3::new(-1.0, 0.0, 0.0),
                            24.0,
                            inner_high.clone(),
                        ),
                    ],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(24.0, 20.0, 0.0),
                    Vector3::new(26.0, 24.0, 1.0),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0101),
                            Vector3::new(1.0, 0.0, 0.0),
                            -24.0,
                            inner_low,
                        ),
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0103),
                            Vector3::new(0.0, 0.0, -1.0),
                            1.0,
                            ceiling_horiz.clone(),
                        ),
                        make_portal(
                            CellCollisionPortalTarget::Outdoor,
                            Vector3::new(-1.0, 0.0, 0.0),
                            26.0,
                            outer_low,
                        ),
                    ],
                ),
                cell_box_volume(
                    0x0103,
                    Vector3::new(24.0, 20.0, 1.0),
                    Vector3::new(26.0, 24.0, 3.0),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0101),
                            Vector3::new(1.0, 0.0, 0.0),
                            -24.0,
                            inner_high,
                        ),
                        make_portal(
                            CellCollisionPortalTarget::EnvCell(0x0102),
                            Vector3::new(0.0, 0.0, 1.0),
                            -1.0,
                            ceiling_horiz,
                        ),
                        make_portal(
                            CellCollisionPortalTarget::Outdoor,
                            Vector3::new(-1.0, 0.0, 0.0),
                            26.0,
                            outer_high,
                        ),
                    ],
                ),
            ],
        );

        let indoor_pt = test_pos(room, 22.0, 22.0, 0.0);
        let outdoor_pt = test_pos(lb | 0x0001, 29.0, 22.0, 0.0);
        let out_res = scene
            .find_path(&default_request(indoor_pt, outdoor_pt))
            .unwrap();
        assert!(
            out_res.reachable && out_res.reached_goal,
            "indoor -> outdoor through multi-cell stacked doorway must succeed: {out_res:?}"
        );
        let in_res = scene
            .find_path(&default_request(outdoor_pt, indoor_pt))
            .unwrap();
        assert!(
            in_res.reachable && in_res.reached_goal,
            "outdoor -> indoor through multi-cell stacked doorway must succeed: {in_res:?}"
        );
    }

    #[test]
    fn outdoor_portal_seal_prevents_hollow_building_shell_leak_and_reports_blocked_by_door() {
        // Reproduces Asheron's Castle's courtyard wall topology:
        // - Outdoor terrain spans the entire 192m block (`z = 0.0`), including under buildings.
        // - A `BuildingShell` wall along `x = 24.0` encloses an east courtyard (`x in [24, 40],
        //   y in [12, 36]`) from the west yard (`x < 24`).
        // - At `y in [28, 31]`, the `BuildingShell` has an open doorway hole into a corner room
        //   (`0x0101`, `x in [18, 24], y in [26, 33]`) whose back wall (`x = 18`) is authored
        //   ONLY on `EnvCellShell` (not `BuildingShell`).
        // - At `y in [16, 19]`, a real gatehouse passage (`0x0102`, `x in [20, 24]`) connects the
        //   east courtyard to the west yard, guarded by a closed `PathDoorObstacle`.
        let lb = 0x5571_0000_u32;
        let corner_room = lb | 0x0101;
        let gatehouse = lb | 0x0102;
        let shell = StaticColliderPlacement::BuildingShell { source_index: 0 };
        let corner_shell = StaticColliderPlacement::EnvCellShell {
            cell_id: corner_room,
        };
        let gate_shell = StaticColliderPlacement::EnvCellShell { cell_id: gatehouse };

        let mut colliders = vec![
            // Enclose the east courtyard on south (y=12), north (y=36), east (x=40), and west
            // (x=24) with doorway gaps at y=[16, 19] (gatehouse) and y=[28, 31] (corner room).
            wall_y(24.0, 40.0, 12.0, 0.0, 4.0, 1.0, shell),
            wall_y(24.0, 40.0, 36.0, 0.0, 4.0, -1.0, shell),
            wall_x(40.0, 12.0, 36.0, 0.0, 4.0, -1.0, shell),
            wall_x(24.0, 12.0, 16.0, 0.0, 4.0, 1.0, shell),
            wall_x(24.0, 19.0, 28.0, 0.0, 4.0, 1.0, shell),
            wall_x(24.0, 31.0, 36.0, 0.0, 4.0, 1.0, shell),
            // Corner room (`0x0101`) indoor shell: solid west/north/south EnvCell walls, open east
            // doorway at x=24. Deliberately NO BuildingShell west wall at x=18.
            floor_quad(18.0, 26.0, 24.0, 33.0, 0.0, corner_room),
            wall_x(18.0, 26.0, 33.0, 0.0, 4.0, 1.0, corner_shell),
            wall_y(18.0, 24.0, 26.0, 0.0, 4.0, 1.0, corner_shell),
            wall_y(18.0, 24.0, 33.0, 0.0, 4.0, -1.0, corner_shell),
            // Gatehouse (`0x0102`) connecting east courtyard (x=24) to west yard (x=20).
            floor_quad(20.0, 16.0, 24.0, 19.0, 0.0, gatehouse),
            wall_y(20.0, 24.0, 16.0, 0.0, 4.0, 1.0, gate_shell),
            wall_y(20.0, 24.0, 19.0, 0.0, 4.0, -1.0, gate_shell),
        ];
        // Add BuildingShell north/south walls flanking the gatehouse so outdoor terrain can only
        // cross via the gatehouse portals.
        colliders.push(wall_y(20.0, 24.0, 16.0, 0.0, 4.0, -1.0, shell));
        colliders.push(wall_y(20.0, 24.0, 19.0, 0.0, 4.0, 1.0, shell));

        let corner_door_verts = vec![
            Vector3::new(24.0, 28.0, 0.0),
            Vector3::new(24.0, 31.0, 0.0),
            Vector3::new(24.0, 31.0, 3.0),
            Vector3::new(24.0, 28.0, 3.0),
        ];
        let gate_east_verts = vec![
            Vector3::new(24.0, 16.0, 0.0),
            Vector3::new(24.0, 19.0, 0.0),
            Vector3::new(24.0, 19.0, 3.0),
            Vector3::new(24.0, 16.0, 3.0),
        ];
        let gate_west_verts = vec![
            Vector3::new(20.0, 16.0, 0.0),
            Vector3::new(20.0, 19.0, 0.0),
            Vector3::new(20.0, 19.0, 3.0),
            Vector3::new(20.0, 16.0, 3.0),
        ];

        let scene = insert_flat_scene(
            lb,
            colliders,
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(18.0, 26.0, 0.0),
                    Vector3::new(24.0, 33.0, 4.0),
                    vec![make_portal(
                        CellCollisionPortalTarget::Outdoor,
                        Vector3::new(-1.0, 0.0, 0.0),
                        24.0,
                        corner_door_verts,
                    )],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(20.0, 16.0, 0.0),
                    Vector3::new(24.0, 19.0, 4.0),
                    vec![
                        make_portal(
                            CellCollisionPortalTarget::Outdoor,
                            Vector3::new(-1.0, 0.0, 0.0),
                            24.0,
                            gate_east_verts,
                        ),
                        make_portal(
                            CellCollisionPortalTarget::Outdoor,
                            Vector3::new(1.0, 0.0, 0.0),
                            -20.0,
                            gate_west_verts,
                        ),
                    ],
                ),
            ],
        );

        let gate_door = PathDoorObstacle {
            guid: Guid(0x7557_1001),
            position: test_pos(lb | 0x0001, 24.0, 17.5, 0.0),
            radius: 1.0,
            height: 3.0,
            bounds: None,
        };
        let courtyard_pt = test_pos(lb | 0x0001, 30.0, 24.0, 0.0);
        let west_yard_pt = test_pos(lb | 0x0001, 14.0, 24.0, 0.0);

        // 1. Outdoor courtyard -> west yard with gate closed MUST report `BlockedByDoor` rather
        //    than leaking through the open corner room doorway (`0x0101`).
        let mut req = default_request(courtyard_pt, west_yard_pt);
        req.blocking_doors = std::slice::from_ref(&gate_door);
        let closed_res = scene.find_path(&req).unwrap();
        assert!(!closed_res.reachable);
        assert_eq!(
            closed_res.failure_reason,
            Some(PathFailureReason::BlockedByDoor)
        );
        assert_eq!(closed_res.blocked_by_door, Some(gate_door.guid));
        assert!(
            !closed_res
                .waypoints
                .iter()
                .any(|w| w.landblock_id == Guid(corner_room)),
            "courtyard route must never be pulled into corner room 0x0101: {closed_res:?}"
        );

        // 2. Starting indoors in `0x0101` -> west yard with gate closed MUST exit east into the
        //    courtyard (never snapping onto phantom trapped terrain west of `x = 24`) and report
        //    `BlockedByDoor` at the gatehouse door.
        let mut in_req = default_request(test_pos(corner_room, 21.0, 29.5, 0.0), west_yard_pt);
        in_req.blocking_doors = std::slice::from_ref(&gate_door);
        let in_closed = scene.find_path(&in_req).unwrap();
        assert!(!in_closed.reachable);
        assert_eq!(
            in_closed.failure_reason,
            Some(PathFailureReason::BlockedByDoor)
        );
        assert_eq!(in_closed.blocked_by_door, Some(gate_door.guid));
        assert!(
            in_closed
                .waypoints
                .iter()
                .any(|w| w.is_outdoor_frame() && w.coords.x >= 24.0),
            "corner room exit must step onto exterior courtyard (x >= 24): {in_closed:?}"
        );
    }

    #[test]
    fn diagonal_outdoor_doorway_clamps_onto_portal_segment_and_rejects_interior_quads() {
        // 45-degree diagonal outdoor doorway running from SW jamb `(20.0, 20.0)` to NE jamb
        // `(23.0, 23.0)` (`width = 4.24m`, outward normal `(+sqrt(0.5), -sqrt(0.5))` facing SE).
        let lb = 0x5572_0000_u32;
        let room = lb | 0x0101;
        let inv_s2 = std::f32::consts::FRAC_1_SQRT_2;
        let diag_verts = vec![
            Vector3::new(20.0, 20.0, 0.0),
            Vector3::new(23.0, 23.0, 0.0),
            Vector3::new(23.0, 23.0, 3.0),
            Vector3::new(20.0, 20.0, 3.0),
        ];
        // `make_portal` sets `positive_side = false`, so plane normal points inward (`NW`) and
        // `portal_target_direction` points outward (`SE`: `(+inv_s2, -inv_s2, 0)`).
        let diag_portal = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(-inv_s2, inv_s2, 0.0),
            0.0,
            diag_verts,
        );
        let scene = insert_flat_scene(
            lb,
            vec![floor_quad(16.0, 20.0, 24.0, 28.0, 0.0, room)],
            vec![cell_box_volume(
                0x0101,
                Vector3::new(16.0, 20.0, 0.0),
                Vector3::new(24.0, 28.0, 3.5),
                vec![diag_portal],
            )],
        );

        // Exiting toward an exterior SE point must cross squarely on the diagonal line `x == y`
        // inset at least `PORTAL_JAMB_INSET_M` from both `(20, 20)` and `(23, 23)`, and the very
        // first outdoor waypoint after crossing must sit on the exterior SE side (`x > y`).
        let res = scene
            .find_path(&default_request(
                test_pos(room, 18.0, 24.0, 0.0),
                test_pos(lb | 0x0001, 25.0, 17.0, 0.0),
            ))
            .unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "exit must succeed: {res:?}"
        );
        let portal_wp = res.waypoints[0];
        let off_plane = (portal_wp.coords.x - portal_wp.coords.y).abs() * inv_s2;
        assert!(
            off_plane <= 0.05,
            "45-deg doorway crossing must lie on the diagonal portal plane (off_plane={off_plane:.3}m): {res:?}"
        );
        let dist_sw = (portal_wp.coords.x - 20.0).hypot(portal_wp.coords.y - 20.0);
        let dist_ne = (portal_wp.coords.x - 23.0).hypot(portal_wp.coords.y - 23.0);
        assert!(
            dist_sw >= PORTAL_JAMB_INSET_M - 0.05 && dist_ne >= PORTAL_JAMB_INSET_M - 0.05,
            "45-deg doorway crossing must maintain jamb inset (sw={dist_sw:.2}, ne={dist_ne:.2}): {res:?}"
        );
        let first_outdoor = res
            .waypoints
            .iter()
            .find(|w| w.is_outdoor_frame())
            .expect("exterior outdoor waypoint");
        assert!(
            first_outdoor.coords.x > first_outdoor.coords.y,
            "first outdoor waypoint must lie on the exterior SE side of `x == y`: {res:?}"
        );
    }

    #[test]
    fn opposing_flush_outdoor_portals_hand_off_directly_without_exterior_leak() {
        // Two separate modular building cells (`0x0101` south, `0x0102` north) snapped flush along
        // `y = 24.0` via paired opposing `Outdoor` portals, enclosed by `BuildingShell` side walls.
        // Routing `0x0101 -> 0x0102` must hand off directly indoor-to-indoor, while routing from
        // `0x0101` to an outdoor point outside the sealed side wall must fail cleanly instead of
        // spilling onto trapped outdoor terrain beneath `0x0102`.
        let lb = 0x5573_0000_u32;
        let south_cell = lb | 0x0101;
        let north_cell = lb | 0x0102;
        let shell = StaticColliderPlacement::BuildingShell { source_index: 0 };
        let seam_verts = vec![
            Vector3::new(20.0, 24.0, 0.0),
            Vector3::new(24.0, 24.0, 0.0),
            Vector3::new(24.0, 24.0, 3.5),
            Vector3::new(20.0, 24.0, 3.5),
        ];
        let scene = insert_flat_scene(
            lb,
            vec![
                // Outer BuildingShell wrapping both modules continuously on west/east/south/north.
                wall_x(20.0, 18.0, 30.0, 0.0, 4.0, -1.0, shell),
                wall_x(24.0, 18.0, 30.0, 0.0, 4.0, 1.0, shell),
                wall_y(20.0, 24.0, 18.0, 0.0, 4.0, -1.0, shell),
                wall_y(20.0, 24.0, 30.0, 0.0, 4.0, 1.0, shell),
                // Indoor floors for both modules.
                floor_quad(20.0, 18.0, 24.0, 24.0, 0.0, south_cell),
                floor_quad(20.0, 24.0, 24.0, 30.0, 0.0, north_cell),
            ],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(20.0, 18.0, 0.0),
                    Vector3::new(24.0, 24.0, 4.0),
                    vec![make_portal(
                        CellCollisionPortalTarget::Outdoor,
                        Vector3::new(0.0, -1.0, 0.0),
                        24.0,
                        seam_verts.clone(),
                    )],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(20.0, 24.0, 0.0),
                    Vector3::new(24.0, 30.0, 4.0),
                    vec![make_portal(
                        CellCollisionPortalTarget::Outdoor,
                        Vector3::new(0.0, 1.0, 0.0),
                        -24.0,
                        seam_verts,
                    )],
                ),
            ],
        );

        let indoor_res = scene
            .find_path(&default_request(
                test_pos(south_cell, 22.0, 20.0, 0.0),
                test_pos(north_cell, 22.0, 28.0, 0.0),
            ))
            .unwrap();
        assert!(
            indoor_res.reachable && indoor_res.reached_goal,
            "flush opposing Outdoor portals must hand off directly indoor-to-indoor: {indoor_res:?}"
        );
        assert!(
            indoor_res.waypoints.iter().all(|w| !w.is_outdoor_frame()),
            "flush indoor-to-indoor seam must not emit outdoor waypoints: {indoor_res:?}"
        );

        let leak_res = scene
            .find_path(&default_request(
                test_pos(south_cell, 22.0, 20.0, 0.0),
                test_pos(lb | 0x0001, 16.0, 26.0, 0.0),
            ))
            .unwrap();
        assert!(
            !leak_res.reachable,
            "sealed flush modular seam must not leak out onto exterior terrain: {leak_res:?}"
        );

        // An outdoor goal trapped on phantom terrain inside the sealed two-module building must
        // fail fast as `GoalUnreachable` rather than exhausting `NodeBudgetExceeded` via step 3.
        let trapped_res = scene
            .find_path(&default_request(
                test_pos(lb | 0x0001, 14.0, 22.0, 0.0),
                test_pos(lb | 0x0001, 22.0, 22.0, 0.0),
            ))
            .unwrap();
        assert!(!trapped_res.reachable);
        assert_eq!(
            trapped_res.failure_reason,
            Some(PathFailureReason::GoalUnreachable),
            "trapped outdoor goal touching only a flush interior seam must fail fast: {trapped_res:?}"
        );
    }

    #[test]
    fn back_to_back_exterior_doorways_stay_open_to_outdoors() {
        // Two exterior doorways separated by only 0.5m facing AWAY from each other (west room's
        // door faces west at x=20.0; east room's door faces east at x=20.5) must NOT be paired as
        // a flush interior seam.
        let lb = 0x5574_0000_u32;
        let west_cell = lb | 0x0101;
        let east_cell = lb | 0x0102;
        let west_door = vec![
            Vector3::new(20.0, 20.0, 0.0),
            Vector3::new(20.0, 23.0, 0.0),
            Vector3::new(20.0, 23.0, 3.0),
            Vector3::new(20.0, 20.0, 3.0),
        ];
        let east_door = vec![
            Vector3::new(20.5, 20.0, 0.0),
            Vector3::new(20.5, 23.0, 0.0),
            Vector3::new(20.5, 23.0, 3.0),
            Vector3::new(20.5, 20.0, 3.0),
        ];
        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(16.0, 18.0, 20.0, 25.0, 0.0, west_cell),
                floor_quad(20.5, 18.0, 24.5, 25.0, 0.0, east_cell),
            ],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(16.0, 18.0, 0.0),
                    Vector3::new(20.0, 25.0, 3.5),
                    vec![make_portal(
                        CellCollisionPortalTarget::Outdoor,
                        // Inward normal +X => outward normal -X (west).
                        Vector3::new(1.0, 0.0, 0.0),
                        -20.0,
                        west_door,
                    )],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(20.5, 18.0, 0.0),
                    Vector3::new(24.5, 25.0, 3.5),
                    vec![make_portal(
                        CellCollisionPortalTarget::Outdoor,
                        // Inward normal -X => outward normal +X (east).
                        Vector3::new(-1.0, 0.0, 0.0),
                        20.5,
                        east_door,
                    )],
                ),
            ],
        );

        let west_out = scene
            .find_path(&default_request(
                test_pos(west_cell, 18.0, 21.5, 0.0),
                test_pos(lb | 0x0001, 14.0, 21.5, 0.0),
            ))
            .unwrap();
        assert!(
            west_out.reachable && west_out.reached_goal,
            "west-facing exterior doorway must remain open to west outdoors: {west_out:?}"
        );
        let east_out = scene
            .find_path(&default_request(
                test_pos(east_cell, 22.5, 21.5, 0.0),
                test_pos(lb | 0x0001, 27.0, 21.5, 0.0),
            ))
            .unwrap();
        assert!(
            east_out.reachable && east_out.reached_goal,
            "east-facing exterior doorway must remain open to east outdoors: {east_out:?}"
        );
    }

    #[test]
    fn low_doorway_with_raised_exterior_ground_does_not_clip_lintel_sweep() {
        // Low 1.68m doorway (`z in [0.0, 1.68]`) with a solid BuildingShell lintel wall above it
        // (`z in [1.68, 4.0]`) and exterior terrain at `z = 0.10` (quantizes with `half_dz = 0.05`
        // to `out_z = 0.20`, leaving `1.48m` headroom >= `AGENT_HEADROOM_M -
        // PORTAL_HEADROOM_QUANT_SLACK_M = 1.45m`). The upper 1.15m approach sphere sweep
        // (`base_z + 1.15 + 0.35 = 1.70 > 1.68`) must be gated on available headroom above `base_z`
        // rather than raw `portal_height` so it does not clip the lintel.
        let lb = 0x5575_0000_u32;
        let room = lb | 0x0101;
        let shell = StaticColliderPlacement::BuildingShell { source_index: 0 };
        let low_door = vec![
            Vector3::new(24.0, 20.0, 0.0),
            Vector3::new(24.0, 23.0, 0.0),
            Vector3::new(24.0, 23.0, 1.68),
            Vector3::new(24.0, 20.0, 1.68),
        ];
        let owner = Guid(lb | 0xffff);
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain(owner, 0.10),
                static_geometry: LandblockColliders::new(
                    vec![
                        // Lintel wall above the 1.68m doorway opening + flanking walls.
                        wall_x(24.0, 20.0, 23.0, 1.68, 4.0, 1.0, shell),
                        wall_x(24.0, 18.0, 20.0, 0.0, 4.0, 1.0, shell),
                        wall_x(24.0, 23.0, 25.0, 0.0, 4.0, 1.0, shell),
                        floor_quad(18.0, 18.0, 24.0, 25.0, 0.0, room),
                    ],
                    vec![cell_box_volume(
                        0x0101,
                        Vector3::new(18.0, 18.0, 0.0),
                        Vector3::new(24.0, 25.0, 3.0),
                        vec![make_portal(
                            CellCollisionPortalTarget::Outdoor,
                            Vector3::new(-1.0, 0.0, 0.0),
                            24.0,
                            low_door,
                        )],
                    )],
                ),
            })
            .unwrap();

        let res = scene
            .find_path(&default_request(
                test_pos(lb | 0x0001, 28.0, 21.5, 0.10),
                test_pos(room, 21.0, 21.5, 0.0),
            ))
            .unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "low 1.68m doorway with z=0.10 exterior terrain must remain traversable: {res:?}"
        );
    }

    #[test]
    fn gently_sloped_bunker_stairwell_portal_routes_continuously_between_ramp_cells() {
        // Reproduces The Pit's exterior bunker ramp (`0x62CF0101 <-> 0x62CF0102`): a 5.1m x 2.0m
        // nearly-horizontal stairwell cut tilted ~6.7 deg (`|normal.z| = 0.993`, vertical span
        // `0.60m > HORIZONTAL_PORTAL_MAX_HEIGHT_M = 0.15m`). Must be classified as a horizontal
        // stairwell aperture rather than rejected as a 0.60m-tall vertical window.
        let lb = 0x5576_0000_u32;
        let upper_cell = lb | 0x0101;
        let lower_cell = lb | 0x0102;
        let upper_ramp = make_quad(
            vec![
                Vector3::new(34.0, 152.0, 10.0),
                Vector3::new(38.0, 152.0, 10.0),
                Vector3::new(38.0, 157.0, 9.2),
                Vector3::new(34.0, 157.0, 9.2),
            ],
            Vector3::new(0.0, 0.158, 0.987),
            StaticColliderPlacement::EnvCellShell {
                cell_id: upper_cell,
            },
        );
        let lower_ramp = make_quad(
            vec![
                Vector3::new(34.0, 156.0, 9.35),
                Vector3::new(38.0, 156.0, 9.35),
                Vector3::new(38.0, 162.0, 8.2),
                Vector3::new(34.0, 162.0, 8.2),
            ],
            Vector3::new(0.0, 0.188, 0.982),
            StaticColliderPlacement::EnvCellShell {
                cell_id: lower_cell,
            },
        );
        let sloped_cut = vec![
            Vector3::new(37.0, 159.5, 9.8),
            Vector3::new(37.0, 154.4, 9.2),
            Vector3::new(35.0, 154.4, 9.2),
            Vector3::new(35.0, 159.5, 9.8),
        ];
        // Normal tilted ~6.7 deg from vertical (`|nz| ~ 0.993`).
        let cut_normal_up = Vector3::new(0.0, -0.1166, 0.9932);
        let cut_normal_down = Vector3::new(0.0, 0.1166, -0.9932);
        let scene = insert_flat_scene(
            lb,
            vec![upper_ramp, lower_ramp],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(34.0, 152.0, 8.8),
                    Vector3::new(38.0, 159.5, 13.0),
                    vec![make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0102),
                        cut_normal_up,
                        -cut_normal_up.dot(&sloped_cut[0]),
                        sloped_cut.clone(),
                    )],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(34.0, 154.4, 7.8),
                    Vector3::new(38.0, 162.0, 12.0),
                    vec![make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0101),
                        cut_normal_down,
                        -cut_normal_down.dot(&sloped_cut[0]),
                        sloped_cut,
                    )],
                ),
            ],
        );

        let down_res = scene
            .find_path(&default_request(
                test_pos(upper_cell, 36.0, 153.5, 9.75),
                test_pos(lower_cell, 36.0, 160.5, 8.5),
            ))
            .unwrap();
        assert!(
            down_res.reachable && down_res.reached_goal,
            "descending through gently sloped 0.60m stairwell cut must succeed: {down_res:?}"
        );
        let up_res = scene
            .find_path(&default_request(
                test_pos(lower_cell, 36.0, 160.5, 8.5),
                test_pos(upper_cell, 36.0, 153.5, 9.75),
            ))
            .unwrap();
        assert!(
            up_res.reachable && up_res.reached_goal,
            "ascending through gently sloped 0.60m stairwell cut must succeed: {up_res:?}"
        );
    }

    #[test]
    fn solid_prop_centered_in_wide_hall_routes_cleanly_around_obstacle() {
        // Reproduces South Yanshi Outpost (`0xB96B0104`): a 12m x 6m merged indoor hall with a
        // solid Fountain (`r = 0.9m`) sitting dead-center along the hall's midline. Local query
        // subdivision must create clear side lanes around the prop instead of severing the hall.
        let lb = 0x5577_0000_u32;
        let hall = lb | 0x0101;
        let scene = insert_flat_scene(
            lb,
            vec![floor_quad(10.0, 10.0, 22.0, 16.0, 0.0, hall)],
            vec![cell_box_volume(
                0x0101,
                Vector3::new(10.0, 10.0, 0.0),
                Vector3::new(22.0, 16.0, 4.0),
                Vec::new(),
            )],
        );
        let fountain = PathSolidObstacle {
            position: test_pos(hall, 16.0, 13.0, 0.0),
            radius: 0.9,
            height: 1.5,
            bounds: None,
        };
        let mut req = default_request(
            test_pos(hall, 20.5, 13.0, 0.0),
            test_pos(hall, 11.5, 13.0, 0.0),
        );
        req.solid_obstacles = std::slice::from_ref(&fountain);

        let res = scene.find_path(&req).unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "wide hall with central solid prop must route around obstacle: {res:?}"
        );
        assert!(
            res.waypoints.iter().any(|wp| (wp.coords.y - 13.0).abs()
                >= fountain.radius + SOLID_OBSTACLE_CLEARANCE_M - 0.05),
            "route must detour clear of the fountain's padded clearance radius: {:?}",
            res.waypoints
        );
    }

    #[test]
    fn tile_subdivision_respects_z_headroom_preserves_point_portals_and_isolates_domains() {
        // 1. Overhanging solid at z in [0.9, 1.5] must subdivide a z = 0.0 floor quad (within
        //    standing headroom) and must NOT subdivide a z = 2.5 balcony quad above it.
        let floor_quad_nav = NavQuad {
            min_x: 0.0,
            max_x: 6.0,
            min_y: 0.0,
            max_y: 6.0,
            z00: 0.0,
            z10: 0.0,
            z01: 0.0,
            z11: 0.0,
            is_water: false,
            min_normal_z: 1.0,
            neighbors: Vec::new(),
        };
        let balcony_quad_nav = NavQuad {
            z00: 2.5,
            z10: 2.5,
            z01: 2.5,
            z11: 2.5,
            ..floor_quad_nav.clone()
        };
        let overhang_box = LocalObstacleBox {
            min_x: 2.0,
            max_x: 4.0,
            min_y: 2.0,
            max_y: 4.0,
            min_z: 0.9 - SOLID_Z_MARGIN_M - AGENT_HEADROOM_M,
            max_z: 1.5 + SOLID_Z_MARGIN_M,
        };
        assert!(
            subdivide_tile_around_obstacles(
                &NavTile {
                    quads: vec![floor_quad_nav]
                },
                &[overhang_box],
                SubdivConfig::INDOOR,
            )
            .is_some(),
            "overhanging solid within AGENT_HEADROOM_M must subdivide floor below"
        );
        assert!(
            subdivide_tile_around_obstacles(
                &NavTile {
                    quads: vec![balcony_quad_nav]
                },
                &[overhang_box],
                SubdivConfig::INDOOR,
            )
            .is_none(),
            "lower-floor solid must not subdivide upper balcony above it"
        );

        // 2. Subdividing one quad must preserve 0-width clipped point portals between sibling quads.
        let q0 = NavQuad {
            min_x: 0.0,
            max_x: 6.0,
            min_y: 0.0,
            max_y: 6.0,
            z00: 0.0,
            z10: 0.0,
            z01: 0.0,
            z11: 0.0,
            is_water: false,
            min_normal_z: 1.0,
            neighbors: Vec::new(),
        };
        let q1 = NavQuad {
            min_x: 10.0,
            max_x: 11.0,
            min_y: 0.0,
            max_y: 1.0,
            neighbors: vec![LocalNavEdge {
                target_quad: 2,
                portal_left: Vector3::new(11.0, 0.5, 0.0),
                portal_right: Vector3::new(11.0, 0.5, 0.0),
            }],
            ..q0.clone()
        };
        let q2 = NavQuad {
            min_x: 11.0,
            max_x: 12.0,
            min_y: 0.0,
            max_y: 1.0,
            neighbors: Vec::new(),
            ..q0.clone()
        };
        let refined = subdivide_tile_around_obstacles(
            &NavTile {
                quads: vec![q0, q1, q2],
            },
            &[overhang_box],
            SubdivConfig::INDOOR,
        )
        .expect("q0 must split");
        let preserved = refined.quads.iter().any(|q| {
            (q.min_x - 10.0).abs() < 1e-3
                && q.neighbors
                    .iter()
                    .any(|e| (e.portal_left.x - 11.0).abs() < 1e-3)
        });
        assert!(
            preserved,
            "0-width point portal between un-subdivided sibling quads must survive subdivision"
        );

        // 3. An indoor solid sharing global XY/Z with an outdoor path must not clip outdoor portals.
        let lb = 0x557B_0000_u32;
        let scene = insert_flat_scene(lb, Vec::new(), Vec::new());
        let indoor_prop = PathSolidObstacle {
            position: test_pos(lb | 0x0101, 20.0, 20.0, 0.0),
            radius: 1.5,
            height: 2.0,
            bounds: None,
        };
        let mut req = default_request(
            test_pos(lb | 0x0001, 12.0, 20.0, 0.0),
            test_pos(lb | 0x0001, 28.0, 20.0, 0.0),
        );
        req.solid_obstacles = std::slice::from_ref(&indoor_prop);
        let solver = LazyNavSolver::new(&scene, &req);
        let out_owner = TileOwner::Outdoor { lb, tx: 0, ty: 0 };
        let ep = AstarEndpoints {
            start_node: NodeId {
                owner: out_owner,
                quad: 0,
            },
            raw_from: Vector3::new(12.0, 20.0, 0.0),
            start_pt: Vector3::new(12.0, 20.0, 0.0),
            goal_node: NodeId {
                owner: out_owner,
                quad: 0,
            },
            goal_pt: Vector3::new(28.0, 20.0, 0.0),
            raw_goal: Vector3::new(28.0, 20.0, 0.0),
        };
        let clipped = solver.clip_portal_around_solids(
            out_owner,
            Vector3::new(20.0, 19.0, 0.0),
            Vector3::new(20.0, 21.0, 0.0),
            false,
            false,
            ep,
        );
        assert_eq!(
            clipped,
            Some((Vector3::new(20.0, 19.0, 0.0), Vector3::new(20.0, 21.0, 0.0))),
            "indoor solid must not clip outdoor portal segments"
        );
    }

    #[test]
    fn closed_glass_window_over_hollow_shell_fails_fast_with_allow_window_reach() {
        // Reproduces Holtburg Shopkeeper Renald (`0xA9B40141`): a sealed behind-counter room
        // inside a hollow BuildingShell (with flat outdoor terrain underneath) whose exterior
        // window is blocked by a solid glass plane. With `allow_window_reach: true`, the guard
        // must reject phantom interior terrain quads and fail fast as `GoalUnreachable` rather
        // than flooding outdoor quads into `NodeBudgetExceeded`.
        let lb = 0x5578_0000_u32;
        let room = lb | 0x0101;
        let shell = StaticColliderPlacement::BuildingShell { source_index: 0 };
        let wall_x = |x: f32, y0: f32, y1: f32, nx: f32| {
            make_quad(
                vec![
                    Vector3::new(x, y0, 0.0),
                    Vector3::new(x, y1, 0.0),
                    Vector3::new(x, y1, 4.0),
                    Vector3::new(x, y0, 4.0),
                ],
                Vector3::new(nx, 0.0, 0.0),
                shell,
            )
        };
        let wall_y = |y: f32, x0: f32, x1: f32, ny: f32| {
            make_quad(
                vec![
                    Vector3::new(x0, y, 0.0),
                    Vector3::new(x1, y, 0.0),
                    Vector3::new(x1, y, 4.0),
                    Vector3::new(x0, y, 4.0),
                ],
                Vector3::new(0.0, ny, 0.0),
                shell,
            )
        };
        let window_portal = make_portal(
            CellCollisionPortalTarget::Outdoor,
            Vector3::new(0.0, -1.0, 0.0),
            24.0,
            vec![
                Vector3::new(20.0, 24.0, 1.0),
                Vector3::new(24.0, 24.0, 1.0),
                Vector3::new(24.0, 24.0, 2.5),
                Vector3::new(20.0, 24.0, 2.5),
            ],
        );
        // Solid glass backing at y = 23.8 + full perimeter walls enclosing hollow outdoor terrain.
        let scene = insert_flat_scene(
            lb,
            vec![
                wall_x(19.0, 19.0, 24.0, -1.0),
                wall_x(25.0, 19.0, 24.0, 1.0),
                wall_y(19.0, 19.0, 25.0, -1.0),
                wall_y(23.8, 19.0, 25.0, 1.0),
                floor_quad(19.0, 19.0, 25.0, 24.0, 0.0, room),
            ],
            vec![cell_box_volume(
                0x0101,
                Vector3::new(19.0, 19.0, 0.0),
                Vector3::new(25.0, 24.0, 4.0),
                vec![window_portal],
            )],
        );

        let mut req = default_request(
            test_pos(lb | 0x0001, 22.0, 30.0, 0.0),
            test_pos(room, 22.0, 22.8, 0.0),
        );
        req.arrival_radius = 3.0;
        req.allow_window_reach = true;

        let res = scene.find_path(&req).unwrap();
        assert!(
            !res.reachable && res.failure_reason == Some(PathFailureReason::GoalUnreachable),
            "closed glass window over hollow shell must fail fast as GoalUnreachable (not NodeBudgetExceeded): {res:?}"
        );
    }

    #[test]
    fn far_field_corridor_steps_back_when_frontier_carrot_is_obstructed() {
        // Reproduces Samsur Archmage (`0x977B012C -> 1.0S, 18.6E`): macro terrain places the
        // farthest resident corridor vertex inside a sealed BuildingShell box at the resident
        // north border, so fine A* must step back along the corridor and return a reachable
        // intermediate carrot instead of failing.
        struct FlatMacroTerrain;
        impl StaticTerrainSource for FlatMacroTerrain {
            fn load_terrain_surface(
                &self,
                owner: u32,
            ) -> anyhow::Result<Option<TerrainCollisionSurface>> {
                Ok(Some(flat_terrain(Guid(owner), 0.0)))
            }
        }

        let lb_s = 0x5579_0000_u32;
        let lb_n = 0x557A_0000_u32;
        let lb_far = 0x557C_0000_u32;
        let shell = StaticColliderPlacement::BuildingShell { source_index: 0 };
        let wall_x = |x: f32, y0: f32, y1: f32, nx: f32| {
            make_quad(
                vec![
                    Vector3::new(x, y0, 0.0),
                    Vector3::new(x, y1, 0.0),
                    Vector3::new(x, y1, 5.0),
                    Vector3::new(x, y0, 5.0),
                ],
                Vector3::new(nx, 0.0, 0.0),
                shell,
            )
        };
        let wall_y = |y: f32, x0: f32, x1: f32, ny: f32| {
            make_quad(
                vec![
                    Vector3::new(x0, y, 0.0),
                    Vector3::new(x1, y, 0.0),
                    Vector3::new(x1, y, 5.0),
                    Vector3::new(x0, y, 5.0),
                ],
                Vector3::new(0.0, ny, 0.0),
                shell,
            )
        };
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: lb_s | 0xffff,
                terrain: flat_terrain(Guid(lb_s | 0xffff), 0.0),
                static_geometry: LandblockColliders::new(Vec::new(), Vec::new()),
            })
            .unwrap();
        // Seal the entire north frontier strip (`y in [164, 192]`) of `lb_n` so `corridor[cidx]`
        // lands inside an unreachable walled enclosure while earlier corridor points stay open.
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: lb_n | 0xffff,
                terrain: flat_terrain(Guid(lb_n | 0xffff), 0.0),
                static_geometry: LandblockColliders::new(
                    vec![
                        wall_y(164.0, 0.0, 192.0, -1.0),
                        wall_y(192.0, 0.0, 192.0, 1.0),
                        wall_x(0.0, 164.0, 192.0, -1.0),
                        wall_x(192.0, 164.0, 192.0, 1.0),
                    ],
                    Vec::new(),
                ),
            })
            .unwrap();

        let macro_src = FlatMacroTerrain;
        let mut req = default_request(
            test_pos(lb_s | 0x0001, 96.0, 96.0, 0.0),
            test_pos(lb_far | 0x0001, 96.0, 96.0, 0.0),
        );
        req.macro_terrain = Some(&macro_src);

        let res = scene.find_path(&req).unwrap();
        assert!(
            res.reachable && !res.reached_goal && !res.waypoints.is_empty(),
            "far-field query must step back from obstructed frontier carrot and return a reachable prefix: {res:?}"
        );
    }

    #[test]
    fn start_embedded_or_padded_inside_solid_obstacle_escapes_cleanly() {
        let lb = 0x557D_0000_u32;
        let lb_owner = Guid(lb | 0xffff);
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: lb_owner.0,
                terrain: flat_terrain(lb_owner, 94.0),
                static_geometry: LandblockColliders::new(Vec::new(), Vec::new()),
            })
            .unwrap();

        // Posed AABB modeled after Holtburg Life Stone (`~2.4m` footprint) + a second mid-route
        // solid that must still be avoided.
        let lifestone = PathSolidObstacle {
            position: test_pos(lb | 0x0019, 81.33, 11.80, 94.0),
            radius: 1.2,
            height: 3.0,
            bounds: Some((
                lb_owner,
                Vector3::new(80.1, 10.6, 94.0),
                Vector3::new(82.5, 13.0, 97.0),
            )),
        };
        let mid_statue = PathSolidObstacle {
            position: test_pos(lb | 0x0019, 95.0, 11.80, 94.0),
            radius: 1.0,
            height: 3.0,
            bounds: Some((
                lb_owner,
                Vector3::new(94.0, 10.8, 94.0),
                Vector3::new(96.0, 12.8, 97.0),
            )),
        };
        let solids = [lifestone, mid_statue];
        let goal = test_pos(lb | 0x0022, 110.0, 11.80, 94.0);

        // 1. Dead-center inside the unpadded AABB (exact Lifestone Recall landing).
        let mut embedded = default_request(test_pos(lb | 0x0019, 81.33, 11.80, 94.01), goal);
        embedded.solid_obstacles = &solids;
        let res_embedded = scene.find_path(&embedded).unwrap();
        assert!(
            res_embedded.reachable && res_embedded.reached_goal,
            "start embedded inside Life Stone must escape cleanly: {res_embedded:?}"
        );

        // 2. Standing inside the `0.35m` outer clearance pad (`x = 82.75`, `0.25m` outside max_x).
        let mut padded = default_request(test_pos(lb | 0x0019, 82.75, 11.80, 94.01), goal);
        padded.solid_obstacles = &solids;
        let res_padded = scene.find_path(&padded).unwrap();
        assert!(
            res_padded.reachable && res_padded.reached_goal,
            "start inside Life Stone clearance pad must escape outward: {res_padded:?}"
        );

        // 3. Verify the non-start mid-route statue was still routed around.
        assert!(
            res_embedded
                .waypoints
                .iter()
                .any(|wp| (wp.coords.y - 11.80).abs() > 0.8),
            "non-start mid-route solid must still deflect the route: {:?}",
            res_embedded.waypoints
        );
    }

    #[test]
    fn elevated_prop_top_start_steps_off_low_table_and_reports_start_off_mesh_on_high_ledge() {
        let lb = 0x557E_0000_u32;
        let cell_id = lb | 0x0101;
        let placement = StaticColliderPlacement::EnvCellShell { cell_id };
        let make_room_with_prop = |prop_z: f32| {
            // 16m x 16m indoor floor at z=0.0 with a solid box prop (table/ledge) in the center
            // (`x in [6, 9], y in [6, 9]`, top at `prop_z`).
            let floor = make_quad(
                vec![
                    Vector3::new(0.0, 0.0, 0.0),
                    Vector3::new(16.0, 0.0, 0.0),
                    Vector3::new(16.0, 16.0, 0.0),
                    Vector3::new(0.0, 16.0, 0.0),
                ],
                Vector3::new(0.0, 0.0, 1.0),
                placement,
            );
            let prop_top = make_quad(
                vec![
                    Vector3::new(6.0, 6.0, prop_z),
                    Vector3::new(9.0, 6.0, prop_z),
                    Vector3::new(9.0, 9.0, prop_z),
                    Vector3::new(6.0, 9.0, prop_z),
                ],
                Vector3::new(0.0, 0.0, 1.0),
                placement,
            );
            let side = |a: Vector3, b: Vector3, n: Vector3| {
                make_quad(
                    vec![
                        Vector3::new(a.x, a.y, 0.0),
                        Vector3::new(b.x, b.y, 0.0),
                        Vector3::new(b.x, b.y, prop_z),
                        Vector3::new(a.x, a.y, prop_z),
                    ],
                    n,
                    placement,
                )
            };
            let colliders = vec![
                floor,
                prop_top,
                side(
                    Vector3::new(6.0, 6.0, 0.0),
                    Vector3::new(9.0, 6.0, 0.0),
                    Vector3::new(0.0, -1.0, 0.0),
                ),
                side(
                    Vector3::new(9.0, 6.0, 0.0),
                    Vector3::new(9.0, 9.0, 0.0),
                    Vector3::new(1.0, 0.0, 0.0),
                ),
                side(
                    Vector3::new(9.0, 9.0, 0.0),
                    Vector3::new(6.0, 9.0, 0.0),
                    Vector3::new(0.0, 1.0, 0.0),
                ),
                side(
                    Vector3::new(6.0, 9.0, 0.0),
                    Vector3::new(6.0, 6.0, 0.0),
                    Vector3::new(-1.0, 0.0, 0.0),
                ),
            ];
            let vol = cell_box_volume(
                0x0101,
                Vector3::new(0.0, 0.0, 0.0),
                Vector3::new(16.0, 16.0, 6.0),
                Vec::new(),
            );
            let mut scene = CollisionScene::new();
            scene
                .insert(LandblockCollisionAsset {
                    landblock_id: lb | 0xffff,
                    terrain: flat_terrain(Guid(lb | 0xffff), 0.0),
                    static_geometry: LandblockColliders::new(colliders, vec![vol]),
                })
                .unwrap();
            scene
        };

        // 1. Tavern tabletop (`z = 0.9315`, above `NAV_STEP_DOWN_MAX_M = 0.85m` but below
        //    `START_STEP_OFF_MAX_M = 1.15m`): must step straight off onto the floor and reach goal.
        let low_scene = make_room_with_prop(0.9315);
        let low_req = default_request(
            test_pos(cell_id, 7.5, 7.5, 0.9315),
            test_pos(cell_id, 13.5, 13.5, 0.0),
        );
        let low_res = low_scene.find_path(&low_req).unwrap();
        assert!(
            low_res.reachable && low_res.reached_goal && !low_res.waypoints.is_empty(),
            "start on 0.93m tabletop must step off onto walkable floor and reach goal: {low_res:?}"
        );
        assert!(
            low_res.waypoints[0].coords.z.abs() < 0.2,
            "first waypoint must land on room floor beside table: {:?}",
            low_res.waypoints
        );

        // 2. High 2.0m ledge above walkable floor (`>= START_STEP_OFF_MAX_M`, `max_drop_height = 0`):
        //    must report `StartOffMesh` instead of `GoalUnreachable`.
        let high_scene = make_room_with_prop(2.0);
        let high_req = default_request(
            test_pos(cell_id, 7.5, 7.5, 2.0),
            test_pos(cell_id, 13.5, 13.5, 0.0),
        );
        let high_res = high_scene.find_path(&high_req).unwrap();
        assert_eq!(
            high_res.failure_reason,
            Some(PathFailureReason::StartOffMesh),
            "start stranded on 2.0m prop top above floor must report StartOffMesh: {high_res:?}"
        );

        // 3. Blocking dynamic solid on the nearest side of the 0.93m table must deflect step-off
        //    to an unobstructed side rather than stepping into the obstacle.
        let blocker = PathSolidObstacle {
            position: test_pos(cell_id, 9.6, 7.5, 0.0),
            radius: 0.9,
            height: 2.0,
            bounds: Some((
                Guid(lb | 0xffff),
                Vector3::new(9.0, 6.0, 0.0),
                Vector3::new(10.6, 9.0, 2.0),
            )),
        };
        let mut blocked_req = default_request(
            test_pos(cell_id, 8.2, 7.5, 0.9315),
            test_pos(cell_id, 13.5, 13.5, 0.0),
        );
        blocked_req.solid_obstacles = std::slice::from_ref(&blocker);
        let blocked_res = low_scene.find_path(&blocked_req).unwrap();
        assert!(
            blocked_res.reachable && !blocked_res.waypoints.is_empty(),
            "tabletop start with one blocked side must step off a clear side: {blocked_res:?}"
        );
        let wp0 = blocked_res.waypoints[0].coords;
        assert!(
            wp0.x < 9.0 || wp0.y < 6.0 || wp0.y > 9.0,
            "step-off waypoint must not land inside the blocking solid: {wp0:?}"
        );

        // 4. Disconnected upper floor (`z = 2.5m`) directly above a walkable lower floor
        //    (`z = 0.0m`) separated by a solid slab must report `GoalUnreachable`, not
        //    `StartOffMesh`.
        let slab_room = {
            let floor_low = make_quad(
                vec![
                    Vector3::new(0.0, 0.0, 0.0),
                    Vector3::new(16.0, 0.0, 0.0),
                    Vector3::new(16.0, 16.0, 0.0),
                    Vector3::new(0.0, 16.0, 0.0),
                ],
                Vector3::new(0.0, 0.0, 1.0),
                placement,
            );
            let upper_slab = make_quad(
                vec![
                    Vector3::new(0.0, 0.0, 2.5),
                    Vector3::new(16.0, 0.0, 2.5),
                    Vector3::new(16.0, 16.0, 2.5),
                    Vector3::new(0.0, 16.0, 2.5),
                ],
                Vector3::new(0.0, 0.0, 1.0),
                placement,
            );
            let vol = cell_box_volume(
                0x0101,
                Vector3::new(0.0, 0.0, 0.0),
                Vector3::new(16.0, 16.0, 6.0),
                Vec::new(),
            );
            let mut scene = CollisionScene::new();
            scene
                .insert(LandblockCollisionAsset {
                    landblock_id: lb | 0xffff,
                    terrain: flat_terrain(Guid(lb | 0xffff), 0.0),
                    static_geometry: LandblockColliders::new(
                        vec![floor_low, upper_slab],
                        vec![vol],
                    ),
                })
                .unwrap();
            scene
        };
        let slab_req = default_request(
            test_pos(cell_id, 8.0, 8.0, 2.5),
            test_pos(cell_id, 8.0, 8.0, 0.0),
        );
        let slab_res = slab_room.find_path(&slab_req).unwrap();
        assert_eq!(
            slab_res.failure_reason,
            Some(PathFailureReason::GoalUnreachable),
            "disconnected upper floor separated by solid slab must stay GoalUnreachable: {slab_res:?}"
        );
    }

    #[test]
    fn catwalk_air_gap_routes_around_solid_walkway_instead_of_bridging_pit() {
        // Mirrors Lost Distillery (`0x0164018F` <-> `0x01640197` with north bridge `0x0164018E`
        // <-> `0x01640196`): two elevated catwalks (`z = 0.0`) on `x in [8, 12]` and `x in [18, 22]`
        // over a 6m open pit (`z = -6.0`), sharing an open vertical air portal at `x = 15.0` and
        // connected along the north side (`y in [10, 14]`) by solid walkway cells.
        let lb = 0x5571_0000_u32;
        let west_catwalk = lb | 0x0101;
        let east_catwalk = lb | 0x0102;
        let nw_bridge = lb | 0x0103;
        let ne_bridge = lb | 0x0104;

        let colliders = vec![
            floor_quad(8.0, 0.0, 12.0, 10.0, 0.0, west_catwalk),
            floor_quad(18.0, 0.0, 22.0, 10.0, 0.0, east_catwalk),
            floor_quad(8.0, 10.0, 15.0, 14.0, 0.0, nw_bridge),
            floor_quad(15.0, 10.0, 22.0, 14.0, 0.0, ne_bridge),
        ];

        // Vertical open-air portal between west and east catwalk cells at `x = 15.0`.
        let air_portal_verts = vec![
            Vector3::new(15.0, 0.0, 0.0),
            Vector3::new(15.0, 10.0, 0.0),
            Vector3::new(15.0, 10.0, 4.0),
            Vector3::new(15.0, 0.0, 4.0),
        ];
        // Solid portals connecting catwalks to north bridge cells (`y = 10.0`) and across `x = 15.0`.
        let w_to_nw_verts = vec![
            Vector3::new(8.0, 10.0, 0.0),
            Vector3::new(15.0, 10.0, 0.0),
            Vector3::new(15.0, 10.0, 4.0),
            Vector3::new(8.0, 10.0, 4.0),
        ];
        let e_to_ne_verts = vec![
            Vector3::new(15.0, 10.0, 0.0),
            Vector3::new(22.0, 10.0, 0.0),
            Vector3::new(22.0, 10.0, 4.0),
            Vector3::new(15.0, 10.0, 4.0),
        ];
        let bridge_mid_verts = vec![
            Vector3::new(15.0, 10.0, 0.0),
            Vector3::new(15.0, 14.0, 0.0),
            Vector3::new(15.0, 14.0, 4.0),
            Vector3::new(15.0, 10.0, 4.0),
        ];

        let volumes = vec![
            cell_box_volume(
                0x0101,
                Vector3::new(8.0, 0.0, 0.0),
                Vector3::new(15.0, 10.0, 4.0),
                vec![
                    make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0102),
                        Vector3::new(1.0, 0.0, 0.0),
                        -15.0,
                        air_portal_verts.clone(),
                    ),
                    make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0103),
                        Vector3::new(0.0, 1.0, 0.0),
                        -10.0,
                        w_to_nw_verts.clone(),
                    ),
                ],
            ),
            cell_box_volume(
                0x0102,
                Vector3::new(15.0, 0.0, 0.0),
                Vector3::new(22.0, 10.0, 4.0),
                vec![
                    make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0101),
                        Vector3::new(-1.0, 0.0, 0.0),
                        15.0,
                        air_portal_verts,
                    ),
                    make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0104),
                        Vector3::new(0.0, 1.0, 0.0),
                        -10.0,
                        e_to_ne_verts.clone(),
                    ),
                ],
            ),
            cell_box_volume(
                0x0103,
                Vector3::new(8.0, 10.0, 0.0),
                Vector3::new(15.0, 14.0, 4.0),
                vec![
                    make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0101),
                        Vector3::new(0.0, -1.0, 0.0),
                        10.0,
                        w_to_nw_verts,
                    ),
                    make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0104),
                        Vector3::new(1.0, 0.0, 0.0),
                        -15.0,
                        bridge_mid_verts.clone(),
                    ),
                ],
            ),
            cell_box_volume(
                0x0104,
                Vector3::new(15.0, 10.0, 0.0),
                Vector3::new(22.0, 14.0, 4.0),
                vec![
                    make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0102),
                        Vector3::new(0.0, -1.0, 0.0),
                        10.0,
                        e_to_ne_verts,
                    ),
                    make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0103),
                        Vector3::new(-1.0, 0.0, 0.0),
                        15.0,
                        bridge_mid_verts,
                    ),
                ],
            ),
        ];

        let scene = insert_flat_scene(lb, colliders, volumes);
        let res = scene
            .find_path(&default_request(
                test_pos(west_catwalk, 10.0, 5.0, 0.0),
                test_pos(east_catwalk, 20.0, 5.0, 0.0),
            ))
            .unwrap();
        assert!(
            res.reachable,
            "expected solid north bridge route between catwalks: {res:?}"
        );
        for wp in &res.waypoints {
            assert!(
                !(wp.coords.x > 12.2 && wp.coords.x < 17.8 && wp.coords.y < 9.9),
                "path must not bridge across open pit air gap: wp={wp:?}, all={:?}",
                res.waypoints
            );
        }
    }

    #[test]
    fn drop_landing_waypoint_steps_clear_of_upper_overhang_lip() {
        // Mirrors Virindi Complex / Lost Distillery shafts: an upper rim ledge (`y in [0, 3], z = 6`)
        // overhangs a wider lower shaft floor (`x in [0, 10], y in [0, 10], z = 0`) connected by a
        // horizontal portal at `z = 6`. The emitted landing waypoint must sit past `y = 3` so
        // `jump-to` from takeoff -> landing clears the overhanging upper rim.
        let lb = 0x5572_0000_u32;
        let upper_cell = lb | 0x0101;
        let lower_cell = lb | 0x0102;

        let colliders = vec![
            floor_quad(0.0, 0.0, 10.0, 3.0, 6.0, upper_cell),
            floor_quad(0.0, 0.0, 10.0, 10.0, 0.0, lower_cell),
        ];
        let shaft_portal = vec![
            Vector3::new(0.0, 0.0, 6.0),
            Vector3::new(10.0, 0.0, 6.0),
            Vector3::new(10.0, 10.0, 6.0),
            Vector3::new(0.0, 10.0, 6.0),
        ];
        let volumes = vec![
            cell_box_volume(
                0x0101,
                Vector3::new(0.0, 0.0, 6.0),
                Vector3::new(10.0, 10.0, 10.0),
                vec![make_portal(
                    CellCollisionPortalTarget::EnvCell(0x0102),
                    Vector3::new(0.0, 0.0, -1.0),
                    6.0,
                    shaft_portal.clone(),
                )],
            ),
            cell_box_volume(
                0x0102,
                Vector3::new(0.0, 0.0, 0.0),
                Vector3::new(10.0, 10.0, 6.0),
                vec![make_portal(
                    CellCollisionPortalTarget::EnvCell(0x0101),
                    Vector3::new(0.0, 0.0, 1.0),
                    -6.0,
                    shaft_portal,
                )],
            ),
        ];
        let scene = insert_flat_scene(lb, colliders, volumes);
        let mut req = default_request(
            test_pos(upper_cell, 5.0, 1.5, 6.0),
            test_pos(lower_cell, 5.0, 8.5, 0.0),
        );
        req.max_drop_height = 8.0;
        let res = scene.find_path(&req).unwrap();
        assert!(res.reachable, "expected drop route into shaft: {res:?}");
        assert_eq!(res.drop_waypoints.len(), 1);
        let d_idx = res.drop_waypoints[0];
        let takeoff = res.waypoints[d_idx];
        let landing = res.waypoints[d_idx + 1];
        assert_eq!(takeoff.landblock_id, Guid(upper_cell));
        assert_eq!(landing.landblock_id, Guid(lower_cell));
        let horiz_sep =
            (landing.coords.x - takeoff.coords.x).hypot(landing.coords.y - takeoff.coords.y);
        assert!(
            landing.coords.y > 3.4 && horiz_sep > 0.6,
            "drop landing must step clear of y<=3.0 overhang lip: takeoff={takeoff:?}, landing={landing:?}"
        );
    }

    #[test]
    fn bidirectional_astar_reaches_elevated_outdoor_balcony_via_indoor_stairs() {
        // Mirrors Yaraq Contract Broker: ground outdoor plaza at `z = 0`, elevated outdoor
        // rooftop balcony at `z = 3.0` (`x in [20, 26], y in [20, 26]`), only reachable by entering
        // a ground-floor doorway on the south wall (`y = 20`), climbing an indoor stair cell north
        // (`y in [20, 28]`), and stepping out an upper Outdoor portal onto the balcony at `z = 3.0`.
        let lb = 0x5573_0000_u32;
        let owner = Guid(lb | 0xffff);
        let room_cell = lb | 0x0101;

        let stair_ramp = make_quad(
            vec![
                Vector3::new(26.0, 20.0, 0.0),
                Vector3::new(30.0, 20.0, 0.0),
                Vector3::new(30.0, 26.0, 3.0),
                Vector3::new(26.0, 26.0, 3.0),
            ],
            Vector3::new(0.0, -0.4472136, 0.8944272),
            StaticColliderPlacement::EnvCellShell { cell_id: room_cell },
        );
        let balcony_deck = make_quad(
            vec![
                Vector3::new(20.0, 20.0, 3.0),
                Vector3::new(26.0, 20.0, 3.0),
                Vector3::new(26.0, 27.5, 3.0),
                Vector3::new(20.0, 27.5, 3.0),
            ],
            Vector3::new(0.0, 0.0, 1.0),
            StaticColliderPlacement::BuildingShell { source_index: 0 },
        );
        let ground_door = vec![
            Vector3::new(26.5, 20.0, 0.0),
            Vector3::new(29.5, 20.0, 0.0),
            Vector3::new(29.5, 20.0, 2.8),
            Vector3::new(26.5, 20.0, 2.8),
        ];
        let upper_balcony_door = vec![
            Vector3::new(26.0, 24.5, 3.0),
            Vector3::new(26.0, 27.0, 3.0),
            Vector3::new(26.0, 27.0, 5.8),
            Vector3::new(26.0, 24.5, 5.8),
        ];

        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(26.0, 20.0, 30.0, 21.0, 0.0, room_cell),
                stair_ramp,
                floor_quad(26.0, 25.5, 30.0, 27.5, 3.0, room_cell),
                balcony_deck,
            ],
            vec![cell_box_volume(
                0x0101,
                Vector3::new(26.0, 20.0, 0.0),
                Vector3::new(30.0, 27.5, 6.0),
                vec![
                    make_portal(
                        CellCollisionPortalTarget::Outdoor,
                        // Inward +Y => outward -Y (south onto ground plaza).
                        Vector3::new(0.0, 1.0, 0.0),
                        -20.0,
                        ground_door,
                    ),
                    make_portal(
                        CellCollisionPortalTarget::Outdoor,
                        // Inward +X => outward -X (west onto elevated balcony).
                        Vector3::new(1.0, 0.0, 0.0),
                        -26.0,
                        upper_balcony_door,
                    ),
                ],
            )],
        );
        let mut req = default_request(
            WorldPosition::from_outdoor_frame(
                owner,
                Vector3::new(22.0, 17.0, 0.0),
                Quaternion::identity(),
            ),
            WorldPosition::from_outdoor_frame(
                owner,
                Vector3::new(22.0, 22.0, 3.0),
                Quaternion::identity(),
            ),
        );
        req.arrival_radius = 0.0;
        let res = scene.find_path(&req).unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "expected outdoor -> indoor stairs -> elevated balcony route: {res:?}"
        );
        assert!(
            res.waypoints
                .iter()
                .any(|wp| wp.landblock_id == Guid(room_cell)),
            "route must climb through indoor stair cell {room_cell:#x}: {:?}",
            res.waypoints
        );
    }

    #[test]
    fn narrow_indoor_aisle_routes_past_side_npc_without_sealing_hall() {
        // Reproduces Yaraq's Cerulean Cove tavern (`0x7D64013E`): a ~1.5m-wide indoor aisle where
        // an NPC stands on the west side with ~0.9m of clear walking floor along the east edge.
        // Without fine indoor obstacle subdivision, the unsplit quad's centerline passes inside the
        // NPC's clearance envelope and severs the entire hall.
        let lb = 0x7D64_0000_u32;
        let cell_id = lb | 0x013E;
        let scene = insert_flat_scene(
            lb,
            vec![floor_quad(10.0, 10.0, 11.4, 16.0, 0.0, cell_id)],
            vec![cell_box_volume(
                0x013E,
                Vector3::new(10.0, 10.0, 0.0),
                Vector3::new(11.4, 16.0, 4.0),
                Vec::new(),
            )],
        );
        let npc = PathSolidObstacle {
            position: WorldPosition {
                landblock_id: Guid(cell_id),
                coords: Vector3::new(10.1, 13.0, 0.0),
                rotation: Quaternion::identity(),
            },
            radius: 0.35,
            height: 1.8,
            bounds: None,
        };
        let solids = [npc];
        let mut req = default_request(
            WorldPosition {
                landblock_id: Guid(cell_id),
                coords: Vector3::new(10.7, 10.5, 0.0),
                rotation: Quaternion::identity(),
            },
            WorldPosition {
                landblock_id: Guid(cell_id),
                coords: Vector3::new(10.7, 15.5, 0.0),
                rotation: Quaternion::identity(),
            },
        );
        req.arrival_radius = 0.0;
        req.solid_obstacles = &solids;
        let res = scene.find_path(&req).unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "expected narrow indoor aisle to route around side NPC: {res:?}"
        );
    }

    #[test]
    fn bidirectional_seeding_respects_avoid_cells_corridor_cells_and_goal_side_doors_on_tabletop() {
        let lb = 0x7D65_0000_u32;
        let start_cell = lb | 0x0101;
        let goal_cell = lb | 0x0102;
        let door_verts = vec![
            Vector3::new(10.0, 4.0, 0.0),
            Vector3::new(10.0, 8.0, 0.0),
            Vector3::new(10.0, 8.0, 3.0),
            Vector3::new(10.0, 4.0, 3.0),
        ];
        let scene = insert_flat_scene(
            lb,
            vec![
                floor_quad(0.0, 0.0, 10.0, 12.0, 0.0, start_cell),
                // Elevated 0.93m tabletop inside start_cell (isolated from z=0 floor).
                floor_quad(2.0, 4.0, 5.0, 8.0, 0.93, start_cell),
                floor_quad(10.0, 0.0, 20.0, 12.0, 0.0, goal_cell),
            ],
            vec![
                cell_box_volume(
                    0x0101,
                    Vector3::new(0.0, 0.0, 0.0),
                    Vector3::new(10.0, 12.0, 4.0),
                    vec![make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0102),
                        Vector3::new(-1.0, 0.0, 0.0),
                        10.0,
                        door_verts.clone(),
                    )],
                ),
                cell_box_volume(
                    0x0102,
                    Vector3::new(10.0, 0.0, 0.0),
                    Vector3::new(20.0, 12.0, 4.0),
                    vec![make_portal(
                        CellCollisionPortalTarget::EnvCell(0x0101),
                        Vector3::new(1.0, 0.0, 0.0),
                        -10.0,
                        door_verts,
                    )],
                ),
            ],
        );

        // 1. Forbidden goal_cell via avoid_cells or corridor_cells must fail GoalUnreachable
        //    even with arrival_radius = 0 and bidirectional backward seeding.
        let mut avoid_req = default_request(
            test_pos(start_cell, 6.0, 6.0, 0.0),
            test_pos(goal_cell, 15.0, 6.0, 0.0),
        );
        avoid_req.arrival_radius = 0.0;
        let avoided = [Guid(goal_cell)];
        avoid_req.avoid_cells = &avoided;
        let avoid_res = scene.find_path(&avoid_req).unwrap();
        assert_eq!(
            avoid_res.failure_reason,
            Some(PathFailureReason::GoalUnreachable),
            "avoid_cells containing goal_cell must stay unreachable: {avoid_res:?}"
        );

        let mut corridor_req = default_request(
            test_pos(start_cell, 6.0, 6.0, 0.0),
            test_pos(goal_cell, 15.0, 6.0, 0.0),
        );
        corridor_req.arrival_radius = 0.0;
        let corridor = [Guid(start_cell)];
        corridor_req.corridor_cells = Some(&corridor);
        let corridor_res = scene.find_path(&corridor_req).unwrap();
        assert_eq!(
            corridor_res.failure_reason,
            Some(PathFailureReason::GoalUnreachable),
            "corridor_cells excluding goal_cell must stay unreachable: {corridor_res:?}"
        );

        // 2. Trapped tabletop start in start_cell + closed door in goal_cell (only seen by `bwd`)
        //    must still trigger tabletop step-off and report BlockedByDoor at the doorway instead
        //    of suppressing step-off as GoalUnreachable.
        let door = PathDoorObstacle {
            guid: Guid(0x77D6_5001),
            position: test_pos(goal_cell, 10.0, 6.0, 0.0),
            radius: 1.5,
            height: 3.0,
            bounds: Some((
                Guid(lb | 0xffff),
                Vector3::new(9.7, 3.8, 0.0),
                Vector3::new(10.3, 8.2, 3.0),
            )),
        };
        let mut tabletop_door_req = default_request(
            test_pos(start_cell, 3.5, 6.0, 0.93),
            test_pos(goal_cell, 15.0, 6.0, 0.0),
        );
        tabletop_door_req.blocking_doors = std::slice::from_ref(&door);
        let tabletop_res = scene.find_path(&tabletop_door_req).unwrap();
        assert_eq!(
            tabletop_res.failure_reason,
            Some(PathFailureReason::BlockedByDoor),
            "trapped tabletop start with a goal-side closed door must step off and approach the door: {tabletop_res:?}"
        );
        assert_eq!(tabletop_res.blocked_by_door, Some(door.guid));
    }
}
