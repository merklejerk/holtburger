//! Unified indoor/outdoor/cross-domain pathfinding over lazily cached [`NavTile`]s, authored
//! `CellPortal` links, query-time dynamic obstacle filters, and Stupid Simple Funnel smoothing.

use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use holtburger_common::position::{METERS_PER_LANDBLOCK, WorldPosition};
use holtburger_common::{Guid, Quaternion, Vector3};
use holtburger_content::{CellCollisionPortalTarget, StaticTerrainSource};
use serde::{Deserialize, Serialize};

use crate::{RETAIL_GROUNDED_STEP_DOWN_M, RETAIL_GROUNDED_STEP_UP_M, RETAIL_WALKABLE_NORMAL_Z};

use super::super::door_obstacle::{
    AnchoredObstacleVolume, PathDoorObstacle, PathSolidObstacle, segment_enters_circle_2d,
};
use super::super::{
    CollisionQueryPolicy, CollisionScene, PhysicalCollisionFilter, StaticSurfaceRayRequest,
    landblock_key,
};
use super::heightfield::{
    AGENT_HEADROOM_M, NavQuad, NavTile, OUTDOOR_TILE_SIZE_M, OUTDOOR_TILES_PER_AXIS, TileOwner,
    shared_quad_edge_offset,
};
use super::macro_terrain::{MAX_MACRO_RANGE_M, MacroCorridorOutcome, MacroTerrainGraph};
use super::{OpenEntry, downsample_waypoints};

const MAX_FINE_EXPANSIONS: usize = 24_000;
const WATER_PENALTY_MULT: f32 = 1.20;
const DROP_PENALTY_M: f32 = 4.0;
const DOOR_PASS_PENALTY_M: f32 = 25.0;
const SOLID_OBSTACLE_CLEARANCE_M: f32 = 0.35;
const DOOR_BLOCK_PAD_M: f32 = 0.30;
/// Distance (meters) to stand back from a closed blocking door along the approach corridor so
/// Pass-2 `BlockedByDoor` routes stop within interaction reach on the approach side.
const DOOR_APPROACH_PULLBACK_M: f32 = 1.2;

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
        let macro_start_global = if req.from.is_outdoor_frame() {
            req.from.global_coords()
        } else {
            let probe_solver = LazyNavSolver::new(self, req);
            if !probe_solver.has_authored_portal_connectivity(req.from, req.to) {
                return empty_failure(PathFailureReason::GoalUnreachable, None);
            }
            probe_solver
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
        let carrot_global = corridor[cidx];
        let carrot_pos = global_to_outdoor_position(carrot_global);
        let mut remaining_dist = 0.0_f32;
        for seg in corridor[cidx..].windows(2) {
            remaining_dist += (seg[1].x - seg[0].x).hypot(seg[1].y - seg[0].y);
        }

        let mut solver = LazyNavSolver::new(self, req);
        solver.solve_resident(req.from, carrot_pos, false, Some(remaining_dist))
    }
}

struct LazyNavSolver<'a> {
    scene: &'a CollisionScene,
    max_drop_height: f32,
    arrival_radius: f32,
    min_slope_normal_z: f32,
    doors: Vec<GlobalDoor>,
    solids: Vec<GlobalSolid>,
    avoids: Vec<GlobalAvoid>,
    avoid_cells: HashSet<Guid>,
    corridor_cells: Option<HashSet<Guid>>,
    /// Per-query cache of lazily fetched `Arc<NavTile>` handles to avoid repeated lock acquisitions.
    tiles: HashMap<TileOwner, Arc<NavTile>>,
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
            min_slope_normal_z: req.min_slope_normal_z,
            doors,
            solids,
            avoids,
            avoid_cells,
            corridor_cells,
            tiles: HashMap::new(),
        }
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
        self.tiles.insert(owner, Arc::clone(&fetched));
        Some(fetched)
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

        // Build undirected intra-landblock portal adjacency so one-way authored lists stay conservative.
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
    /// within `arrival_radius` of `to`) to verify that an outdoor path can actually enter the
    /// destination's walkable indoor component before forward A* floods resident outdoor tiles.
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

        if self.arrival_radius > 0.0
            && let Some(tile) = self.get_tile(goal_node.owner)
        {
            let (gx, gy) = owner_global_offset(goal_node.owner);
            let qx = to_global.x - gx;
            let qy = to_global.y - gy;
            for (qi, q) in tile.quads.iter().enumerate() {
                if q.dist_xy(qx, qy) <= self.arrival_radius
                    && (q.closest_point(qx, qy).z - to_global.z).abs() <= 4.0
                {
                    let nid = NodeId {
                        owner: goal_node.owner,
                        quad: qi as u16,
                    };
                    if visited.insert(nid) {
                        queue.push_back(nid);
                    }
                }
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

        let mut adj: HashMap<u16, Vec<u16>> = HashMap::new();
        for vol in res.asset.static_geometry.cell_volumes() {
            let u = vol.cell_selector;
            for p in &vol.portals {
                if let CellCollisionPortalTarget::EnvCell(v) = p.target {
                    adj.entry(u).or_default().push(v);
                    adj.entry(v).or_default().push(u);
                }
            }
        }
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

        let mut best: Option<(f32, Vector3)> = None;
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
                if best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, center));
                }
            }
        }
        best.map(|(_, pt)| pt)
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
        let mut portal_specs: Vec<(CellCollisionPortalTarget, PortalAperture)> = self
            .scene
            .landblocks
            .get(&Guid(lb | 0xffff))
            .and_then(|res| res.asset.static_geometry.cell_volume(sel))
            .map(|vol| {
                vol.portals
                    .iter()
                    .filter(|p| p.aperture_vertices.len() >= 3)
                    .map(|p| (p.target, portal_global_aperture(vol, p, gx, gy)))
                    .collect()
            })
            .unwrap_or_default();

        if reverse_drops && let Some(res) = self.scene.landblocks.get(&Guid(lb | 0xffff)) {
            let existing_cells: HashSet<u16> = portal_specs
                .iter()
                .filter_map(|(t, _)| match t {
                    CellCollisionPortalTarget::EnvCell(s) => Some(*s),
                    CellCollisionPortalTarget::Outdoor => None,
                })
                .collect();
            for vol in res.asset.static_geometry.cell_volumes() {
                if vol.cell_selector == sel || existing_cells.contains(&vol.cell_selector) {
                    continue;
                }
                for p in &vol.portals {
                    if p.target == CellCollisionPortalTarget::EnvCell(sel)
                        && p.aperture_vertices.len() >= 3
                    {
                        portal_specs.push((
                            CellCollisionPortalTarget::EnvCell(vol.cell_selector),
                            portal_global_aperture(vol, p, gx, gy),
                        ));
                    }
                }
            }
        }

        let q_rect = Rect2::from_quad(quad, gx, gy);

        for (target, ap) in portal_specs {
            let ap_rect = Rect2::from_aperture(&ap);
            if q_rect.dist_xy(ap_rect) > 2.2 {
                continue;
            }
            let (px, py) = q_rect.closest_contact_xy(ap_rect);
            let q_edge_z = quad.sample_z(px - gx, py - gy);
            let portal_z_reachable = if ap.height < 0.15 {
                (ap.min.z - q_edge_z).abs() <= 6.0
            } else {
                // Accept floors near the portal sill as well as elevated ledges inside a tall
                // vertical portal that still leave walkable headroom below the lintel.
                (ap.min.z - q_edge_z).abs() <= 2.5
                    || (q_edge_z >= ap.min.z && ap.max.z - q_edge_z >= AGENT_HEADROOM_M)
            };
            if !portal_z_reachable {
                continue;
            }
            match target {
                CellCollisionPortalTarget::Outdoor => {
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
                        if d_rect.dist_xy(ap_rect) > 2.2 {
                            continue;
                        }
                        let pair_dxy = q_rect.dist_xy(d_rect);
                        if pair_dxy > 2.4 {
                            continue;
                        }
                        let (cx, cy) = q_rect.closest_contact_xy(d_rect);
                        let src_z = quad.sample_z(cx - gx, cy - gy);
                        let dst_z = dst_q.sample_z(cx - ogx, cy - ogy);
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
                        let drop_height = if signed_drop.abs() <= RETAIL_GROUNDED_STEP_UP_M + 0.25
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
                        if let Some(drop_height) = drop_height
                            && !visitor(
                                self,
                                IndoorPortalVisit::Indoor {
                                    dst_id,
                                    src_pt,
                                    dst_pt,
                                    drop_height,
                                },
                            )
                        {
                            return;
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

        for edge in &quad.neighbors {
            out.push(NodeId {
                owner: node.owner,
                quad: edge.target_quad,
            });
        }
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
            IndoorPortalVisit::Outdoor { ap, q_edge_z, .. } => {
                if (ap.min.z - q_edge_z).abs() <= RETAIL_GROUNDED_STEP_UP_M + 1.0
                    || (ap.min.z - q_edge_z > 0.0
                        && ap.min.z - q_edge_z <= solver.max_drop_height + 1.0)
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

    fn solve_resident(
        &mut self,
        from: WorldPosition,
        to: WorldPosition,
        reaches_true_goal: bool,
        macro_remaining_distance: Option<f32>,
    ) -> PathResult {
        if !self.has_authored_portal_connectivity(from, to) {
            return empty_failure(PathFailureReason::GoalUnreachable, None);
        }
        let goal_snap_r = self.arrival_radius.max(3.0);
        let Some((goal_node, goal_pt)) = self.snap_position(to, goal_snap_r) else {
            return empty_failure(PathFailureReason::GoalOffMesh, None);
        };
        if from.is_outdoor_frame()
            && !to.is_outdoor_frame()
            && !self.indoor_goal_reaches_outdoor(goal_node, to)
        {
            return empty_failure(PathFailureReason::GoalUnreachable, None);
        }
        let Some((start_node, start_pt)) = self.snap_position(from, 3.0) else {
            return empty_failure(PathFailureReason::StartOffMesh, None);
        };
        let to_global = to.global_coords();

        // Pass 1: strictly avoid all currently solid closed doors so alternate open doorways win.
        let pass1 = self.run_astar(start_node, start_pt, goal_node, goal_pt, to_global, false);
        match pass1 {
            AstarOutcome::Reached {
                nodes,
                transitions,
                touched_door,
            } => self.build_result(PathBuildInput {
                from,
                start_pt,
                goal_pt,
                nodes: &nodes,
                transitions: &transitions,
                reached_goal: reaches_true_goal,
                macro_remaining_distance,
                blocked_by_door: touched_door,
            }),
            AstarOutcome::Failed {
                reason,
                saw_blocked_door,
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
                    } = self.run_astar(start_node, start_pt, goal_node, goal_pt, to_global, true)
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
                            cross_pt,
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
                        });
                        return PathResult {
                            reachable: false,
                            reached_goal: false,
                            waypoints: approach.waypoints,
                            drop_waypoints: approach.drop_waypoints,
                            total_distance: approach.total_distance,
                            macro_remaining_distance: None,
                            blocked_by_door: Some(door_guid),
                            failure_reason: Some(PathFailureReason::BlockedByDoor),
                        };
                    }
                    // Same-quad direct path blocked by a closed door: pull back in front of it.
                    let approach_pt =
                        self.door_approach_point(start_node, start_pt, door_guid, goal_pt);
                    let approach = self.build_result(PathBuildInput {
                        from,
                        start_pt,
                        goal_pt: approach_pt,
                        nodes: &[start_node],
                        transitions: &[],
                        reached_goal: false,
                        macro_remaining_distance: None,
                        blocked_by_door: Some(door_guid),
                    });
                    return PathResult {
                        reachable: false,
                        reached_goal: false,
                        waypoints: approach.waypoints,
                        drop_waypoints: approach.drop_waypoints,
                        total_distance: approach.total_distance,
                        macro_remaining_distance: None,
                        blocked_by_door: Some(door_guid),
                        failure_reason: Some(PathFailureReason::BlockedByDoor),
                    };
                }
                empty_failure(reason, None)
            }
        }
    }

    /// Computes a walkable approach point `DOOR_APPROACH_PULLBACK_M` back from `door_guid` (or
    /// `fallback_sill`) along the approach ray from `anchor_pt`, clamped to `approach_node`'s quad.
    fn door_approach_point(
        &mut self,
        approach_node: NodeId,
        anchor_pt: Vector3,
        door_guid: Guid,
        fallback_sill: Vector3,
    ) -> Vector3 {
        let door_pt = self
            .doors
            .iter()
            .find(|d| d.guid == door_guid)
            .map(|d| d.volume.pos)
            .unwrap_or(fallback_sill);
        let dx = anchor_pt.x - door_pt.x;
        let dy = anchor_pt.y - door_pt.y;
        let dist = dx.hypot(dy);
        let desired = if dist <= DOOR_APPROACH_PULLBACK_M || dist < 1e-4 {
            anchor_pt
        } else {
            let scale = DOOR_APPROACH_PULLBACK_M / dist;
            Vector3::new(door_pt.x + dx * scale, door_pt.y + dy * scale, anchor_pt.z)
        };
        let Some(tile) = self.get_tile(approach_node.owner) else {
            return desired;
        };
        let Some(q) = tile.quads.get(usize::from(approach_node.quad)) else {
            return desired;
        };
        let (gx, gy) = owner_global_offset(approach_node.owner);
        let cx = (desired.x - gx).clamp(q.min_x, q.max_x);
        let cy = (desired.y - gy).clamp(q.min_y, q.max_y);
        Vector3::new(cx + gx, cy + gy, q.sample_z(cx, cy))
    }

    fn run_astar(
        &mut self,
        start_node: NodeId,
        start_pt: Vector3,
        goal_node: NodeId,
        goal_pt: Vector3,
        raw_goal: Vector3,
        allow_closed_doors: bool,
    ) -> AstarOutcome {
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
                };
            }
            if self.hits_solid_obstacle(seg, goal_node.owner, raw_goal)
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
                };
            }
            return AstarOutcome::Reached {
                nodes: vec![start_node],
                transitions: Vec::new(),
                touched_door: step_door,
            };
        }

        let mut g_score: HashMap<NodeId, f32> = HashMap::new();
        let mut parent: HashMap<NodeId, (NodeId, StepTransition)> = HashMap::new();
        let mut closed: HashSet<NodeId> = HashSet::new();
        let mut heap: BinaryHeap<OpenEntry<NodeId>> = BinaryHeap::new();

        g_score.insert(start_node, 0.0);
        heap.push(OpenEntry {
            f_cost: start_pt.distance(&goal_pt),
            g_cost: 0.0,
            key: start_node,
        });

        let mut expansions = 0usize;
        let mut saw_blocked_door = false;
        let mut neighbors_buf: Vec<StepTransition> = Vec::with_capacity(16);

        while let Some(OpenEntry {
            g_cost: g,
            key: node,
            ..
        }) = heap.pop()
        {
            if !closed.insert(node) {
                continue;
            }
            expansions += 1;
            if expansions > MAX_FINE_EXPANSIONS {
                return AstarOutcome::Failed {
                    reason: PathFailureReason::NodeBudgetExceeded,
                    saw_blocked_door,
                };
            }

            let cur_pt = if node == start_node {
                start_pt
            } else if let Some(pt) = self.quad_global_center(node) {
                pt
            } else {
                continue;
            };

            let at_goal = node == goal_node
                || (self.arrival_radius > 0.0
                    && same_domain_compatible(node.owner, goal_node.owner)
                    && (cur_pt.x - raw_goal.x).hypot(cur_pt.y - raw_goal.y) <= self.arrival_radius
                    && (cur_pt.z - raw_goal.z).abs() <= 2.0);
            if at_goal {
                let mut rev_nodes = vec![node];
                let mut rev_trans = Vec::new();
                let mut cur = node;
                while let Some(&(prev, tr)) = parent.get(&cur) {
                    rev_trans.push(tr);
                    rev_nodes.push(prev);
                    cur = prev;
                }
                rev_nodes.reverse();
                rev_trans.reverse();
                // Pick the FIRST closed door along forward travel order so multi-door routes
                // stop in front of door #1 rather than walking through it toward door #2.
                let touched_door = rev_trans.iter().find_map(|tr| tr.blocked_door);
                return AstarOutcome::Reached {
                    nodes: rev_nodes,
                    transitions: rev_trans,
                    touched_door,
                };
            }

            neighbors_buf.clear();
            self.collect_neighbors(node, &mut neighbors_buf);

            for tr in &neighbors_buf {
                if closed.contains(&tr.to) {
                    continue;
                }
                if let TileOwner::Indoor { cell_id } = tr.to.owner {
                    let cid = Guid(cell_id);
                    if self.avoid_cells.contains(&cid) {
                        continue;
                    }
                    if let Some(corridor) = &self.corridor_cells
                        && !corridor.contains(&cid)
                    {
                        continue;
                    }
                }
                let Some((next_pt, next_water, next_nz)) = self.quad_summary(tr.to) else {
                    continue;
                };
                if next_nz < self.min_slope_normal_z && tr.to != goal_node {
                    continue;
                }
                let via = (tr.portal_left + tr.portal_right) * 0.5;

                // Query-time dynamic PVS door filter (0 tile rebuild!).
                let seg = StepSegment {
                    cur: cur_pt,
                    via,
                    next: if tr.to == goal_node { goal_pt } else { next_pt },
                };
                let mut step_door = tr.blocked_door;
                if step_door.is_none() {
                    step_door = self.find_blocking_door(seg);
                }
                if step_door.is_some() {
                    saw_blocked_door = true;
                    if !allow_closed_doors {
                        continue;
                    }
                }

                // Query-time solid prop/NPC & hazard avoid-zone filters (goal-overlapping
                // obstacles are exempted individually inside each filter; never skip all
                // obstacles across an entire goal quad).
                if self.hits_solid_obstacle(seg, goal_node.owner, raw_goal)
                    || self.hits_avoid_zone(node.owner, tr.to.owner, seg, goal_node.owner, raw_goal)
                {
                    continue;
                }

                let mut step_cost = cur_pt.distance(&via) + via.distance(&next_pt);
                if next_water {
                    step_cost *= WATER_PENALTY_MULT;
                }
                if tr.drop_height > 0.0 {
                    step_cost += DROP_PENALTY_M;
                }
                if step_door.is_some() {
                    step_cost += DOOR_PASS_PENALTY_M;
                }
                let ng = g + step_cost;
                if g_score.get(&tr.to).is_some_and(|&best| ng >= best - 1e-3) {
                    continue;
                }
                g_score.insert(tr.to, ng);
                let mut recorded = *tr;
                recorded.blocked_door = step_door;
                parent.insert(tr.to, (node, recorded));
                heap.push(OpenEntry {
                    f_cost: ng + next_pt.distance(&goal_pt),
                    g_cost: ng,
                    key: tr.to,
                });
            }
        }

        AstarOutcome::Failed {
            reason: PathFailureReason::GoalUnreachable,
            saw_blocked_door,
        }
    }

    fn quad_summary(&mut self, id: NodeId) -> Option<(Vector3, bool, f32)> {
        let tile = self.get_tile(id.owner)?;
        let q = tile.quads.get(usize::from(id.quad))?;
        let c = q.center();
        let (gx, gy) = owner_global_offset(id.owner);
        Some((
            Vector3::new(c.x + gx, c.y + gy, c.z),
            q.is_water,
            q.min_normal_z,
        ))
    }

    fn collect_neighbors(&mut self, id: NodeId, out: &mut Vec<StepTransition>) {
        let Some(tile) = self.get_tile(id.owner) else {
            return;
        };
        let Some(quad) = tile.quads.get(usize::from(id.quad)) else {
            return;
        };
        let (gx, gy) = owner_global_offset(id.owner);

        // 1. Intra-tile shared-edge neighbors.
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
                            let dz = nq_edge_z - q_edge_z;
                            if (-RETAIL_GROUNDED_STEP_DOWN_M..=RETAIL_GROUNDED_STEP_UP_M + 0.25)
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
                let mut candidate_entrances: Vec<(u32, Vector3, f32)> = Vec::new();
                for dby in -1i32..=1 {
                    for dbx in -1i32..=1 {
                        let nbx = bx + dbx;
                        let nby = by + dby;
                        if !(0..=255).contains(&nbx) || !(0..=255).contains(&nby) {
                            continue;
                        }
                        let nlb = ((nbx as u32) << 24) | ((nby as u32) << 16);
                        let Some(res) = self.scene.landblocks.get(&Guid(nlb | 0xffff)) else {
                            continue;
                        };
                        let (ngx, ngy) = lb_global_offset(nlb);
                        for vol in res.asset.static_geometry.cell_volumes() {
                            for p in &vol.portals {
                                if !matches!(p.target, CellCollisionPortalTarget::Outdoor)
                                    || p.aperture_vertices.len() < 3
                                {
                                    continue;
                                }
                                let ap = portal_global_aperture(vol, p, ngx, ngy);
                                let ap_rect = Rect2::from_aperture(&ap);
                                if q_rect.dist_xy(ap_rect) <= 2.5 {
                                    let ap_cx = 0.5 * (ap.min.x + ap.max.x);
                                    let ap_cy = 0.5 * (ap.min.y + ap.max.y);
                                    let qx = ap_cx.clamp(q_rect.min_x, q_rect.max_x);
                                    let qy = ap_cy.clamp(q_rect.min_y, q_rect.max_y);
                                    let ax = qx.clamp(ap.min.x, ap.max.x);
                                    let ay = qy.clamp(ap.min.y, ap.max.y);
                                    let src_z = quad.sample_z(qx - gx, qy - gy);
                                    if (ap.min.z - src_z).abs() <= RETAIL_GROUNDED_STEP_UP_M + 1.0 {
                                        let out_pt = Vector3::new(qx, qy, src_z);
                                        let ap_pt = Vector3::new(ax, ay, ap.min.z);
                                        if self.outdoor_portal_approach_clear(
                                            lb, out_pt, ap_pt, ap.height,
                                        ) {
                                            candidate_entrances.push((
                                                nlb | u32::from(vol.cell_selector),
                                                ap_pt,
                                                src_z,
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                for (cell_id, p_contact, src_z) in candidate_entrances {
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
                    false,
                    |solver, visit| {
                        match visit {
                            IndoorPortalVisit::Outdoor {
                                ap,
                                px,
                                py,
                                q_edge_z,
                            } => {
                                let ap_rect = Rect2::from_aperture(&ap);
                                let ap_cx = 0.5 * (ap.min.x + ap.max.x);
                                let ap_cy = 0.5 * (ap.min.y + ap.max.y);
                                // Connect symmetrically to EVERY unoccluded outdoor quad touching
                                // this portal aperture (mirrors Outdoor -> Indoor), so an isolated
                                // terrain quad trapped under a hollow BuildingShell never shadows
                                // the real exterior approach quad outside the doorway.
                                for out_owner in nearby_outdoor_tiles(px, py) {
                                    let TileOwner::Outdoor { lb: out_lb, .. } = out_owner else {
                                        continue;
                                    };
                                    let Some(out_tile) = solver.get_tile(out_owner) else {
                                        continue;
                                    };
                                    let (ogx, ogy) = owner_global_offset(out_owner);
                                    for (qi, oq) in out_tile.quads.iter().enumerate() {
                                        let o_rect = Rect2::from_quad(oq, ogx, ogy);
                                        if o_rect.dist_xy(ap_rect) > 2.5 {
                                            continue;
                                        }
                                        let qx = ap_cx.clamp(o_rect.min_x, o_rect.max_x);
                                        let qy = ap_cy.clamp(o_rect.min_y, o_rect.max_y);
                                        let o_z = oq.sample_z(qx - ogx, qy - ogy);
                                        if (q_edge_z - o_z).abs() > RETAIL_GROUNDED_STEP_UP_M + 0.5
                                        {
                                            continue;
                                        }
                                        let ax = qx.clamp(ap.min.x, ap.max.x);
                                        let ay = qy.clamp(ap.min.y, ap.max.y);
                                        let out_pt = Vector3::new(qx, qy, o_z);
                                        let ap_pt = Vector3::new(ax, ay, ap.min.z);
                                        if !solver.outdoor_portal_approach_clear(
                                            out_lb, out_pt, ap_pt, ap.height,
                                        ) {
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

    /// Verifies that an outdoor-to-portal approach segment is unobstructed by static building or
    /// tunnel-hood side walls (ignoring walkable terrain/sill ramps). Prevents outdoor quads on the
    /// outside of a tunnel hood or recessed doorway wall from stitching laterally through solid walls.
    fn outdoor_portal_approach_clear(
        &self,
        out_lb: u32,
        out_global: Vector3,
        portal_global: Vector3,
        portal_height: f32,
    ) -> bool {
        let dx = portal_global.x - out_global.x;
        let dy = portal_global.y - out_global.y;
        let horiz_len = dx.hypot(dy);
        if horiz_len <= 0.15 {
            return true;
        }
        let (ogx, ogy) = lb_global_offset(out_lb);
        let probe_lift = 0.85_f32.min((portal_height * 0.5).max(0.45));
        let start = Vector3::new(
            out_global.x - ogx,
            out_global.y - ogy,
            out_global.z + probe_lift,
        );
        let end = Vector3::new(
            portal_global.x - ogx,
            portal_global.y - ogy,
            portal_global.z + probe_lift,
        );
        let delta = end - start;
        let seg_len = delta.length();
        if !seg_len.is_finite() || seg_len <= 0.15 {
            return true;
        }
        let req = StaticSurfaceRayRequest {
            anchor: Guid(out_lb | 0xffff),
            start,
            direction: delta * (1.0 / seg_len),
            maximum_distance: seg_len,
            previous_cell: None,
            filter: PhysicalCollisionFilter::ALL,
        };
        let hit = self
            .scene
            .cast_static_surface_ray_with_policy(req, CollisionQueryPolicy::AllowUncoveredQuery)
            .ok()
            .and_then(|q| q.value);
        !hit.is_some_and(|h| h.normal.z < RETAIL_WALKABLE_NORMAL_Z && h.distance < seg_len - 0.08)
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

    fn hits_solid_obstacle(
        &self,
        seg: StepSegment,
        goal_owner: TileOwner,
        raw_goal: Vector3,
    ) -> bool {
        const SOLID_Z_MARGIN_M: f32 = 0.25;
        for solid in &self.solids {
            // Do not block the goal entity itself (e.g., walking up to an NPC or chest), but keep
            // domain + vertical checks so props on another floor/domain are never falsely exempted.
            let same_goal_domain = match solid.indoor_cell {
                Some(cell) => goal_owner == TileOwner::Indoor { cell_id: cell.0 },
                None => matches!(goal_owner, TileOwner::Outdoor { .. }),
            };
            let (z_min, z_max) = solid
                .volume
                .bounds
                .map(|(lo, hi)| (lo.z, hi.z))
                .unwrap_or((solid.volume.pos.z, solid.volume.pos.z + solid.volume.height));
            let z_near_goal = raw_goal.z >= z_min - 1.5 && raw_goal.z <= z_max + 1.5;
            let exempt_dist = if solid.volume.bounds.is_some() {
                self.arrival_radius + 0.5
            } else {
                solid.volume.radius + self.arrival_radius + 0.5
            };
            if same_goal_domain
                && z_near_goal
                && solid.volume.horizontal_distance_2d(raw_goal.x, raw_goal.y) <= exempt_dist
            {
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
                && (avoid.pos.z - raw_goal.z).abs() <= 4.0
                && (avoid.pos.x - raw_goal.x).hypot(avoid.pos.y - raw_goal.y) <= avoid.radius
            {
                continue;
            }
            let z_overlaps = seg.cur.z.min(seg.via.z).min(seg.next.z) <= avoid.pos.z + 4.0
                && seg.cur.z.max(seg.via.z).max(seg.next.z) >= avoid.pos.z - 4.0;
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

struct PathBuildInput<'a> {
    from: WorldPosition,
    start_pt: Vector3,
    goal_pt: Vector3,
    nodes: &'a [NodeId],
    transitions: &'a [StepTransition],
    reached_goal: bool,
    macro_remaining_distance: Option<f32>,
    blocked_by_door: Option<Guid>,
}

enum AstarOutcome {
    Reached {
        nodes: Vec<NodeId>,
        transitions: Vec<StepTransition>,
        touched_door: Option<Guid>,
    },
    Failed {
        reason: PathFailureReason,
        saw_blocked_door: bool,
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
    for &raw_v in &portal.aperture_vertices {
        let v = vol.placement.origin + vol.placement.orientation.rotate_vector(raw_v);
        min_x = min_x.min(v.x);
        min_y = min_y.min(v.y);
        min_z = min_z.min(v.z);
        max_x = max_x.max(v.x);
        max_y = max_y.max(v.y);
        max_z = max_z.max(v.z);
    }
    PortalAperture {
        min: Vector3::new(min_x + gx, min_y + gy, min_z),
        max: Vector3::new(max_x + gx, max_y + gy, max_z),
        height: (max_z - min_z).max(0.0),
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
                landblock_id: lb,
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
                landblock_id: lb,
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
                landblock_id: lb,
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
                landblock_id: lb,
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
                macro_terrain: None,
            })
            .unwrap();
        assert!(!res.reachable);
        assert_eq!(res.failure_reason, Some(PathFailureReason::BlockedByDoor));
        assert_eq!(res.blocked_by_door, Some(door_guid));
        let stop = res.waypoints.last().expect("approach waypoint");
        assert!(stop.coords.x < 1.5, "should stop before door: {stop:?}");
    }
}
