//! Receding-horizon outdoor pathfinding combining far-field native-24m static terrain A* with
//! near-field 3D sphere-swept A* and string-pulling over the resident `CollisionScene`.
//!
//! - **Near field (resident `CollisionScene`)**: runs 8-connected A* on a configurable planar
//!   lattice (default `2.0m`) where every step and every string-pulled chord is verified with real
//!   3D static sphere sweeps (`sweep_static_sphere_with_policy`) at waist and chest heights plus
//!   continuous terrain/deck elevation checks. Small obstacles such as ~1m tree trunks, fences,
//!   boulders, and narrow gates can never slip between grid samples.
//! - **Far field (native 24m `StaticTerrainSource`)**: when `to` lies outside the resident
//!   collision window — or is locally unreachable due to a peninsula/ridge detour leaving the
//!   resident window — solves a native-24m A* macro corridor over `cell.dat` / navigation terrain
//!   with zero downsampling aliasing, selects a verified collision-free resident frontier carrot,
//!   and runs the near-field solver to that carrot (`reached_goal = false`).

use std::collections::HashMap;

use holtburger_common::position::WorldPosition;
use holtburger_common::{Guid, Quaternion, Vector3};
use holtburger_content::{
    StaticTerrainSource, TERRAIN_CELL_METERS, TERRAIN_GRID_CELLS, TerrainCollisionSurface,
};

use super::door_obstacle::{
    AnchoredDoorObstacle, AnchoredObstacleVolume, DoorApproachPrefix, PASS2_DOOR_TIEBREAK_M,
    PathDoorObstacle, PathSolidObstacle, blocking_door_on_segment, door_approach_prefix,
    point_hits_solid_obstacle, segment_enters_circle_2d, solid_obstacle_blocks_segment,
};
use super::path_common::{
    AstarState, MAX_PATH_WAYPOINTS, OpenEntry, chebyshev_ring, downsample_waypoints,
    expand_8_connected, polyline_distance_from, string_pull_indices,
};
use super::{
    CollisionQueryPolicy, CollisionScene, OutdoorTerrainSample, PhysicalCollisionFilter,
    SpatialMembership, StaticSurfaceRayRequest, landblock_key,
};
use crate::{RETAIL_GROUNDED_STEP_DOWN_M, RETAIL_GROUNDED_STEP_UP_M, RETAIL_WALKABLE_NORMAL_Z};

const CELLS_PER_LANDBLOCK: i32 = TERRAIN_GRID_CELLS as i32;
const MAX_MACRO_CELL_COORD: i32 = 256 * CELLS_PER_LANDBLOCK;
const MAX_MACRO_EXPANSIONS: usize = 240_000;
const MACRO_HEURISTIC_WEIGHT: f32 = 1.15;
const MAX_NEAR_EXPANSIONS: usize = 8_000;
const NEAR_HEURISTIC_WEIGHT: f32 = 1.25;
const WATER_STEP_COST_MULTIPLIER: f32 = 1.75;
const SOFT_OBSTACLE_CLEARANCE_EXTRA_M: f32 = 0.45;
const MAX_SOFT_OBSTACLE_CLEARANCE_RADIUS_M: f32 = 1.2;
const NEAR_OBSTACLE_STEP_PENALTY_M: f32 = 0.5;
/// Cardinal probe offset (meters) used to detect unwalkable terrain slopes or ocean edges near a
/// walkable ground point (`2.5m` cardinal guarantees `>= 1.77m` perpendicular clearance from 45°
/// cell diagonals).
const CLIFF_CLEARANCE_PROBE_M: f32 = 2.5;
/// Soft A* penalty (meters) per step onto a ground node within `CLIFF_CLEARANCE_PROBE_M` of an
/// unwalkable slope so open paths stay clear of cliff lips while narrow mountain ledges remain
/// traversable.
const NEAR_CLIFF_STEP_PENALTY_M: f32 = 1.5;
/// Maximum chord length (meters) allowed to remain inside `near_cliff` when exiting a cliffside
/// start into open ground so string-pulling emits an explicit escape corner instead of hugging a
/// cliff diagonal for tens of meters.
const MAX_CLIFF_EXIT_CHORD_M: f32 = 6.0;
const MAX_STRING_PULL_LOOKAHEAD_STEPS: usize = 32;
const STRING_PULL_GROUND_STEP_M: f32 = 1.0;
/// Lateral perpendicular shoulder (meters) checked along string-pulled outdoor chords against
/// retail's physical walkable slope threshold (`RETAIL_WALKABLE_NORMAL_Z`) so pulled chords do
/// not graze steep 24m triangle corners where running turn sway would push the body onto a cliff.
const PHYSICAL_CLIFF_SHOULDER_M: f32 = 1.0;
const STRING_PULL_CHORD_DEVIATION_M: f32 = 0.20;
const RESIDENT_INSET_MARGIN_M: f32 = 8.0;
const GROUNDED_STEP_UP_TOLERANCE_M: f32 = 0.55;
const STANDING_HEADROOM_M: f32 = 1.6;
/// Minimum height (meters) above outdoor terrain for an endpoint to be treated as targeting an
/// elevated static deck, rooftop, or ramp rather than terrain (leaves 2D `z = 0` queries on ground).
const ELEVATED_ENDPOINT_MIN_HEIGHT_M: f32 = 0.8;
/// Maximum vertical tolerance (meters) when matching an elevated endpoint to a snapped lattice node
/// or arrival-ring candidate so rooftop/tower targets never silently match ground meters below.
const ELEVATED_ENDPOINT_MAX_Z_DELTA_M: f32 = 1.5;
/// Minimum vertical separation (meters) required to emit a distinct `layer = 1` bridge/deck node
/// above an already-walkable `layer = 0` ground/low-deck node at the same `(gx, gy)`.
const BRIDGE_LAYER_DEDUP_Z_M: f32 = 0.6;
/// Upper chest-sphere horizontal radius cap (meters), matching `indoor_path` so town archways,
/// porches, and lintels at retail standing headroom (~1.6–1.8m) are not clipped by a wide waist
/// clearance radius lifted over 2m high.
const MAX_CHEST_CLEARANCE_RADIUS_M: f32 = 0.35;
/// Adaptive narrow-passage clearance and lattice spacing (meters) retried when a default outdoor
/// query is pinched against town archways, pillars, or narrow courtyard gates.
const NARROW_FALLBACK_CLEARANCE_RADIUS_M: f32 = 0.35;
const NARROW_FALLBACK_SPACING_M: f32 = 1.0;
/// Maximum near-field A* expansions that still indicate the start vertex itself is boxed into a
/// tiny pinched pocket around `from` rather than a genuinely unreachable distant goal.
const START_PINCH_MAX_EXPANSIONS: usize = 8;
/// Maximum primary near-field expansions admitted before attempting a finer `1.0m` spacing retry
/// (keeps open-world cliff failures fast while rescuing narrow town stalls and gates).
const NARROW_SPACING_RETRY_MAX_EXPANSIONS: usize = 128;

/// Circular outdoor hazard/avoidance zone (e.g. monster packs, lava, temporary stuck spots).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutdoorAvoidZone {
    /// Outdoor center position of the avoidance circle.
    pub position: WorldPosition,
    /// Horizontal exclusion radius in meters.
    pub radius: f32,
}

impl OutdoorAvoidZone {
    /// Default exclusion radius (meters) when omitted by API callers.
    pub const DEFAULT_RADIUS_M: f32 = 4.0;
    /// Minimum admitted exclusion radius (meters).
    pub const MIN_RADIUS_M: f32 = 0.5;
    /// Maximum admitted exclusion radius (meters).
    pub const MAX_RADIUS_M: f32 = 128.0;
}

/// Parameters for [`CollisionScene::find_outdoor_path`].
#[derive(Clone)]
pub struct OutdoorPathRequest<'a> {
    /// Start outdoor position (must belong to a resident outdoor landblock).
    pub from: WorldPosition,
    /// Target outdoor position anywhere on Dereth (up to [`Self::MAX_MACRO_RANGE_M`]).
    pub to: WorldPosition,
    /// Minimum upward terrain/deck normal Z considered walkable (default retail `0.66417414`).
    pub min_slope_normal_z: f32,
    /// Planar lattice spacing (meters) for the resident 3D sphere-swept A* solver.
    pub spacing: f32,
    /// Horizontal capsule clearance radius (meters) from tree trunks, rocks, fences, and walls.
    pub clearance_radius: f32,
    /// Optional planar arrival tolerance (meters) around `to` when `to` is inside the resident
    /// collision window (default `0.0`, range `[0.0, 16.0]`). When `> 0.0`, A* succeeds as soon
    /// as it reaches any walkable, non-avoid node within `arrival_radius` of `to` without a closed
    /// door blocking `node -> to`.
    pub arrival_radius: f32,
    /// Optional circular hazard/mob avoidance zones honored in the resident solver.
    pub avoid_zones: &'a [OutdoorAvoidZone],
    /// Currently visible/retained solid closed outdoor doors/gates to treat as obstacles.
    pub blocking_doors: &'a [PathDoorObstacle],
    /// Currently visible/retained solid non-door outdoor entities (signposts, lifestones,
    /// standing stones, chests, NPCs/vendors) to treat as impassable obstacles.
    pub solid_obstacles: &'a [PathSolidObstacle],
    /// Optional static outdoor terrain source (`cell.dat` / `navigation.hnav`) for native-24m
    /// far-field macro routing beyond the resident collision window.
    pub macro_terrain: Option<&'a dyn StaticTerrainSource>,
}

impl OutdoorPathRequest<'_> {
    /// Default planar lattice spacing (meters) for resident outdoor 3D sphere-swept A*.
    pub const DEFAULT_SPACING_M: f32 = 2.0;
    /// Minimum planar lattice spacing (meters) admitted by `find_outdoor_path`.
    pub const MIN_SPACING_M: f32 = 1.0;
    /// Maximum planar lattice spacing (meters) admitted by `find_outdoor_path`.
    pub const MAX_SPACING_M: f32 = 4.0;
    /// Default horizontal capsule clearance radius (meters) from tree trunks, rocks, and fences.
    pub const DEFAULT_CLEARANCE_RADIUS_M: f32 = 0.55;
    /// Minimum horizontal capsule clearance radius (meters) admitted by `find_outdoor_path`.
    pub const MIN_CLEARANCE_RADIUS_M: f32 = 0.25;
    /// Maximum horizontal capsule clearance radius (meters) admitted by `find_outdoor_path`.
    pub const MAX_CLEARANCE_RADIUS_M: f32 = 1.5;
    /// Default goal arrival radius (meters) when exact destination snapping is desired.
    pub const DEFAULT_ARRIVAL_RADIUS_M: f32 = 0.0;
    /// Maximum planar goal arrival radius (meters) admitted by `find_outdoor_path`.
    pub const MAX_ARRIVAL_RADIUS_M: f32 = 16.0;
    /// Maximum number of `avoid_zones` admitted in one request.
    pub const MAX_AVOID_ZONES: usize = 64;
    /// Maximum planar distance (meters) admitted for far-field native-24m macro routing.
    pub const MAX_MACRO_RANGE_M: f32 = 8192.0;
}

/// Structured diagnostic reason returned when [`OutdoorPathResult::reachable`] is `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum OutdoorPathFailureReason {
    /// Start position sits on unwalkable terrain, ocean water, or inside a solid static collider
    /// with no walkable lattice cell within the start-snap radius.
    StartUnwalkable,
    /// Target position sits on unwalkable terrain, ocean water, an avoidance zone, or inside a
    /// solid static collider with no walkable lattice cell within the goal-snap / `arrival_radius`
    /// window.
    GoalUnwalkable,
    /// All valid routes are blocked by a currently visible/retained solid closed outdoor door or
    /// fortress gate (`blocked_by_door`).
    BlockedByDoor,
    /// A* exhausted its expansion budget before reaching the goal or frontier carrot.
    NodeBudgetExceeded,
    /// Search exhausted reachable terrain without finding a valid route under the active
    /// `min_slope_normal_z`, `clearance_radius`, and `avoid_zones` constraints.
    GoalUnreachable,
}

/// Result of [`CollisionScene::find_outdoor_path`].
#[derive(Debug, Clone, PartialEq)]
pub struct OutdoorPathResult {
    /// `true` when a collision-free route (to `to`, or a receding-horizon leg toward `to`) exists
    /// without hitting a currently visible/retained solid closed door/gate.
    pub reachable: bool,
    /// `true` when `waypoints` reach `to` (or within `arrival_radius` of `to`); `false` when `to`
    /// lies outside the resident collision window (or requires an out-of-window detour), when
    /// blocked by a closed door, or when unreachable.
    pub reached_goal: bool,
    /// Ordered, string-pulled outdoor `WorldPosition` waypoints ready for `steer` (`follow-path`),
    /// capped at [`MAX_PATH_WAYPOINTS`]. When `blocked_by_door` is set, contains the walkable
    /// prefix stopping ~1.5m in front of that door (empty if already within ~1.5m). When
    /// `reachable` is `false` due to `GoalUnreachable` or `NodeBudgetExceeded` for a resident
    /// target, contains the string-pulled closest reachable frontier path if A* made progress
    /// toward `to` (empty otherwise).
    pub waypoints: Vec<WorldPosition>,
    /// Total 3D polyline length of `waypoints` from `from` in meters.
    pub total_distance: f32,
    /// Remaining estimated macro corridor distance (meters) from the final waypoint to `to` when
    /// `reached_goal` is `false` and macro routing ran; `None` otherwise.
    pub macro_remaining_distance: Option<f32>,
    /// Present when all routes to `to` (or to the resident frontier carrot) are blocked by a
    /// currently visible/retained solid closed door/gate.
    pub blocked_by_door: Option<Guid>,
    /// Structured reason when `reachable` is `false`; `None` when `reachable` is `true`.
    pub failure_reason: Option<OutdoorPathFailureReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct NodeKey {
    gx: i32,
    gy: i32,
    layer: u8,
}

#[derive(Debug, Clone, Copy)]
struct OutdoorNode {
    key: NodeKey,
    x: f32,
    y: f32,
    z: f32,
    on_deck: bool,
    is_water: bool,
    near_obstacle: bool,
    near_cliff: bool,
    /// True when within `CLIFF_CLEARANCE_PROBE_M` of a physically unwalkable slope
    /// (`normal.z < RETAIL_WALKABLE_NORMAL_Z`) or ocean water, independent of a stricter user
    /// `min_slope_normal_z`.
    near_physical_cliff: bool,
}

impl OutdoorNode {
    fn pos(self) -> Vector3 {
        Vector3::new(self.x, self.y, self.z)
    }
}

type NearAstarState = AstarState<NodeKey, OutdoorNode, Option<Guid>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct MacroTriKey {
    cx: i32,
    cy: i32,
    tri: u8,
}

fn triangle_centroid_offset(sw_ne: bool, tri: u8) -> (f32, f32) {
    match (sw_ne, tri) {
        (true, 0) => (16.0, 8.0),
        (true, _) => (8.0, 16.0),
        (false, 0) => (8.0, 8.0),
        (false, _) => (16.0, 16.0),
    }
}

/// Compact 8x8x2 triangle-level summary of one outdoor landblock's native 24m terrain cells.
///
/// Preserves per-triangle walkability so narrow mountain ledges formed by one walkable triangle
/// paired against a steep cliff triangle inside the same 24m cell are never sealed off.
struct MacroLandblockTriangles {
    /// Bit `(row * 8 + col) * 2 + tri` is set when that triangle is walkable (`!entirely_water`
    /// and `normal.z >= min_slope_normal_z`).
    walkable_mask: u128,
    /// Bit `(row * 8 + col) * 2 + tri` is set when the triangle centroid lies on wadeable water.
    water_mask: u128,
    /// Bit `row * 8 + col` is set when cell `(col, row)` uses the SW-NE diagonal split.
    sw_ne_cut_mask: u64,
    /// Grounded centroid elevation (meters) for each triangle (`(row * 8 + col) * 2 + tri`).
    centroid_z: [f32; 128],
}

impl MacroLandblockTriangles {
    fn from_surface(surface: &TerrainCollisionSurface, min_slope_normal_z: f32) -> Self {
        let mut walkable_mask = 0_u128;
        let mut water_mask = 0_u128;
        let mut sw_ne_cut_mask = 0_u64;
        let mut centroid_z = [0.0_f32; 128];
        if surface.entirely_water {
            return Self {
                walkable_mask: 0,
                water_mask: u128::MAX,
                sw_ne_cut_mask: 0,
                centroid_z,
            };
        }
        let indexed = surface.cells.len() == TERRAIN_GRID_CELLS * TERRAIN_GRID_CELLS;
        for row in 0..TERRAIN_GRID_CELLS {
            for col in 0..TERRAIN_GRID_CELLS {
                let cell_idx = row * TERRAIN_GRID_CELLS + col;
                let sw_ne = if indexed {
                    let v0 = surface.cells[cell_idx].immersed_triangles[0].vertices;
                    v0[2].x > v0[0].x + 1.0
                } else {
                    true
                };
                if sw_ne {
                    sw_ne_cut_mask |= 1_u64 << cell_idx;
                }
                for tri in 0..2u8 {
                    let tri_idx = cell_idx * 2 + usize::from(tri);
                    let (z, normal_z, is_water, entirely_water) = if indexed {
                        let cell = &surface.cells[cell_idx];
                        let immersed = &cell.immersed_triangles[usize::from(tri)];
                        let authored = &cell.authored_triangles[usize::from(tri)];
                        let z = (immersed.vertices[0].z
                            + immersed.vertices[1].z
                            + immersed.vertices[2].z)
                            / 3.0;
                        let authored_z = (authored.vertices[0].z
                            + authored.vertices[1].z
                            + authored.vertices[2].z)
                            / 3.0;
                        (z, immersed.normal.z, (authored_z - z) > 0.05, false)
                    } else {
                        let (ox, oy) = triangle_centroid_offset(sw_ne, tri);
                        let sx = (col as f32) * TERRAIN_CELL_METERS + ox;
                        let sy = (row as f32) * TERRAIN_CELL_METERS + oy;
                        let Some(sample) = surface.sample_local_point(sx, sy) else {
                            continue;
                        };
                        (
                            sample.z,
                            sample.normal.z,
                            sample.is_water,
                            sample.entirely_water_landblock,
                        )
                    };
                    centroid_z[tri_idx] = z;
                    if is_water {
                        water_mask |= 1_u128 << tri_idx;
                    }
                    if !entirely_water && normal_z >= min_slope_normal_z {
                        walkable_mask |= 1_u128 << tri_idx;
                    }
                }
            }
        }
        Self {
            walkable_mask,
            water_mask,
            sw_ne_cut_mask,
            centroid_z,
        }
    }

    fn is_sw_ne(&self, col: usize, row: usize) -> bool {
        let cell_idx = row * 8 + col;
        (self.sw_ne_cut_mask & (1_u64 << cell_idx)) != 0
    }

    fn is_walkable(&self, col: usize, row: usize, tri: u8) -> bool {
        let bit = (row * 8 + col) * 2 + usize::from(tri);
        (self.walkable_mask & (1_u128 << bit)) != 0
    }

    fn is_water(&self, col: usize, row: usize, tri: u8) -> bool {
        let bit = (row * 8 + col) * 2 + usize::from(tri);
        (self.water_mask & (1_u128 << bit)) != 0
    }

    fn z(&self, col: usize, row: usize, tri: u8) -> f32 {
        self.centroid_z[(row * 8 + col) * 2 + usize::from(tri)]
    }
}

#[derive(Debug, Clone, Copy)]
struct MacroTriInfo {
    walkable: bool,
    is_water: bool,
    sw_ne: bool,
    centroid: Vector3,
}

struct MacroTerrainGraph<'a> {
    scene: &'a CollisionScene,
    source: &'a dyn StaticTerrainSource,
    min_slope_normal_z: f32,
    cache: HashMap<u32, Option<MacroLandblockTriangles>>,
}

impl<'a> MacroTerrainGraph<'a> {
    fn new(
        scene: &'a CollisionScene,
        source: &'a dyn StaticTerrainSource,
        min_slope_normal_z: f32,
    ) -> Self {
        Self {
            scene,
            source,
            min_slope_normal_z,
            cache: HashMap::new(),
        }
    }

    fn landblock_summary(
        &mut self,
        cx: i32,
        cy: i32,
    ) -> Option<(&MacroLandblockTriangles, usize, usize)> {
        if !(0..MAX_MACRO_CELL_COORD).contains(&cx) || !(0..MAX_MACRO_CELL_COORD).contains(&cy) {
            return None;
        }
        let lb_x = (cx / CELLS_PER_LANDBLOCK) as u32;
        let lb_y = (cy / CELLS_PER_LANDBLOCK) as u32;
        let owner = (lb_x << 24) | (lb_y << 16) | 0xffff;
        let col = (cx % CELLS_PER_LANDBLOCK) as usize;
        let row = (cy % CELLS_PER_LANDBLOCK) as usize;
        let summary = self.cache.entry(owner).or_insert_with(|| {
            if let Some(asset) = self.scene.landblock_asset(Guid(owner)) {
                return Some(MacroLandblockTriangles::from_surface(
                    &asset.terrain,
                    self.min_slope_normal_z,
                ));
            }
            let surface = self.source.load_terrain_surface(owner).ok()??;
            Some(MacroLandblockTriangles::from_surface(
                &surface,
                self.min_slope_normal_z,
            ))
        });
        summary.as_ref().map(|lb| (lb, col, row))
    }

    fn tri_info(&mut self, key: MacroTriKey) -> Option<MacroTriInfo> {
        let (lb, col, row) = self.landblock_summary(key.cx, key.cy)?;
        let sw_ne = lb.is_sw_ne(col, row);
        let (ox, oy) = triangle_centroid_offset(sw_ne, key.tri);
        Some(MacroTriInfo {
            walkable: lb.is_walkable(col, row, key.tri),
            is_water: lb.is_water(col, row, key.tri),
            sw_ne,
            centroid: Vector3::new(
                (key.cx as f32) * TERRAIN_CELL_METERS + ox,
                (key.cy as f32) * TERRAIN_CELL_METERS + oy,
                lb.z(col, row, key.tri),
            ),
        })
    }

    fn cell_is_sw_ne(&mut self, cx: i32, cy: i32) -> Option<bool> {
        let (lb, col, row) = self.landblock_summary(cx, cy)?;
        Some(lb.is_sw_ne(col, row))
    }

    /// Returns the up to 3 edge-adjacent triangles sharing a full mesh edge with `key`
    /// (internal cell diagonal + the two cardinal edges owned by `key`).
    fn edge_neighbors(&mut self, key: MacroTriKey, sw_ne: bool) -> [Option<MacroTriKey>; 3] {
        let diag = Some(MacroTriKey {
            cx: key.cx,
            cy: key.cy,
            tri: 1 - key.tri,
        });
        // `tri 0` always owns South (`cy - 1`, enters `tri 1`); `tri 1` always owns North
        // (`cy + 1`, enters `tri 0`).
        let ns = if key.tri == 0 {
            Some(MacroTriKey {
                cx: key.cx,
                cy: key.cy - 1,
                tri: 1,
            })
        } else {
            Some(MacroTriKey {
                cx: key.cx,
                cy: key.cy + 1,
                tri: 0,
            })
        };
        // East edge is owned by `(sw_ne && tri == 0) || (!sw_ne && tri == 1)`; the other triangle
        // owns West. Entering a neighbor's West edge lands in `tri = u8::from(neighbor_sw_ne)`;
        // entering its East edge lands in `tri = u8::from(!neighbor_sw_ne)`.
        let owns_east = (sw_ne && key.tri == 0) || (!sw_ne && key.tri == 1);
        let ew = if owns_east {
            let ncx = key.cx + 1;
            self.cell_is_sw_ne(ncx, key.cy).map(|n_sw_ne| MacroTriKey {
                cx: ncx,
                cy: key.cy,
                tri: u8::from(n_sw_ne),
            })
        } else {
            let ncx = key.cx - 1;
            self.cell_is_sw_ne(ncx, key.cy).map(|n_sw_ne| MacroTriKey {
                cx: ncx,
                cy: key.cy,
                tri: u8::from(!n_sw_ne),
            })
        };
        [diag, ns, ew]
    }

    fn snap_walkable_triangle(&mut self, global: Vector3) -> Option<(MacroTriKey, Vector3)> {
        let base_x = (global.x / TERRAIN_CELL_METERS).floor() as i32;
        let base_y = (global.y / TERRAIN_CELL_METERS).floor() as i32;

        // First check the exact containing triangle so a point standing on a walkable ledge inside
        // a split cell never snaps into a neighboring cell.
        if let Some(sw_ne) = self.cell_is_sw_ne(base_x, base_y) {
            let frac_x = (global.x - (base_x as f32) * TERRAIN_CELL_METERS) / TERRAIN_CELL_METERS;
            let frac_y = (global.y - (base_y as f32) * TERRAIN_CELL_METERS) / TERRAIN_CELL_METERS;
            let in_first = if sw_ne {
                frac_x >= frac_y
            } else {
                frac_x + frac_y <= 1.0
            };
            let exact_key = MacroTriKey {
                cx: base_x,
                cy: base_y,
                tri: u8::from(!in_first),
            };
            if let Some(info) = self.tri_info(exact_key)
                && info.walkable
            {
                return Some((exact_key, info.centroid));
            }
        }

        let mut best: Option<(f32, MacroTriKey, Vector3)> = None;
        for ring in 0..=2_i32 {
            for (dx, dy) in chebyshev_ring(ring) {
                let cx = base_x + dx;
                let cy = base_y + dy;
                for tri in 0..2u8 {
                    let key = MacroTriKey { cx, cy, tri };
                    if let Some(info) = self.tri_info(key)
                        && info.walkable
                    {
                        let d = (info.centroid.x - global.x).hypot(info.centroid.y - global.y);
                        if best.is_none_or(|(best_d, _, _)| d < best_d) {
                            best = Some((d, key, info.centroid));
                        }
                    }
                }
            }
            if best.is_some() {
                break;
            }
        }
        best.map(|(_, key, centroid)| (key, centroid))
    }

    /// Runs bidirectional weighted A* over the native-24m terrain triangle dual graph, always
    /// advancing the smaller open frontier. Proves disconnected islands or isolated mountain peaks
    /// unreachable in O(island_size) expansions (~2 triangles) instead of exhausting the mainland
    /// expansion budget.
    fn solve_corridor(&mut self, from_global: Vector3, to_global: Vector3) -> MacroCorridorOutcome {
        let Some((start, start_pos)) = self.snap_walkable_triangle(from_global) else {
            return MacroCorridorOutcome::StartUnwalkable;
        };
        let Some((goal, goal_pos)) = self.snap_walkable_triangle(to_global) else {
            return MacroCorridorOutcome::GoalUnwalkable;
        };
        if start == goal {
            return MacroCorridorOutcome::Found(vec![from_global, to_global]);
        }

        let mut fwd = MacroFrontier::new(start, start_pos, goal_pos);
        let mut bwd = MacroFrontier::new(goal, goal_pos, start_pos);

        let mut expansions = 0usize;
        let mut meeting: Option<MacroTriKey> = None;
        let mut budget_exceeded = false;

        while fwd.state.peek_next_unclosed_f().is_some()
            && bwd.state.peek_next_unclosed_f().is_some()
        {
            // Always expand the smaller frontier (tie-breaking toward `bwd` so isolated peaks
            // empty in ~2 expansions without touching mainland landblocks).
            let expand_fwd = fwd.state.open.len() < bwd.state.open.len();
            let popped = if expand_fwd {
                self.expand_macro_frontier(&mut fwd, &bwd.state.g_scores, &mut expansions)
            } else {
                self.expand_macro_frontier(&mut bwd, &fwd.state.g_scores, &mut expansions)
            };
            match popped {
                MacroStepOutcome::Met(key) => {
                    meeting = Some(key);
                    break;
                }
                MacroStepOutcome::BudgetExceeded => {
                    budget_exceeded = true;
                    break;
                }
                MacroStepOutcome::Continue => {}
            }
        }

        let Some(meet) = meeting else {
            return if budget_exceeded {
                MacroCorridorOutcome::NodeBudgetExceeded
            } else {
                MacroCorridorOutcome::GoalUnreachable
            };
        };

        let mut tris = vec![meet];
        let mut cur = meet;
        while let Some(&(prev, ())) = fwd.state.came_from.get(&cur) {
            tris.push(prev);
            cur = prev;
        }
        tris.reverse();
        cur = meet;
        while let Some(&(next, ())) = bwd.state.came_from.get(&cur) {
            tris.push(next);
            cur = next;
        }

        let mut points = Vec::with_capacity(tris.len() + 1);
        for key in tris {
            if let Some(info) = self.tri_info(key) {
                points.push(info.centroid);
            }
        }
        points.push(to_global);
        MacroCorridorOutcome::Found(points)
    }

    fn expand_macro_frontier(
        &mut self,
        frontier: &mut MacroFrontier,
        other_g_scores: &HashMap<MacroTriKey, f32>,
        expansions: &mut usize,
    ) -> MacroStepOutcome {
        let Some(entry) = frontier.state.pop_next_unclosed() else {
            return MacroStepOutcome::Continue;
        };
        if other_g_scores.contains_key(&entry.key) {
            return MacroStepOutcome::Met(entry.key);
        }
        *expansions += 1;
        if *expansions > MAX_MACRO_EXPANSIONS {
            return MacroStepOutcome::BudgetExceeded;
        }
        let Some(cur_info) = self.tri_info(entry.key) else {
            return MacroStepOutcome::Continue;
        };
        for next in self
            .edge_neighbors(entry.key, cur_info.sw_ne)
            .into_iter()
            .flatten()
        {
            if frontier.state.closed.contains(&next) {
                continue;
            }
            let Some(next_info) = self.tri_info(next) else {
                continue;
            };
            if !next_info.walkable {
                continue;
            }
            let base_step = (next_info.centroid.x - cur_info.centroid.x)
                .hypot(next_info.centroid.y - cur_info.centroid.y);
            // Symmetric edge multiplier so forward and backward frontiers evaluate identical costs.
            let water_mult = if cur_info.is_water || next_info.is_water {
                WATER_STEP_COST_MULTIPLIER
            } else {
                1.0
            };
            let tentative_g = entry.g_cost + base_step * water_mult;
            if frontier
                .state
                .g_scores
                .get(&next)
                .is_some_and(|&best| tentative_g >= best - 1e-3)
            {
                continue;
            }
            frontier.state.g_scores.insert(next, tentative_g);
            frontier.state.came_from.insert(next, (entry.key, ()));
            let h = (frontier.target_pos.x - next_info.centroid.x)
                .hypot(frontier.target_pos.y - next_info.centroid.y)
                * MACRO_HEURISTIC_WEIGHT;
            frontier.state.open.push(OpenEntry {
                f_cost: tentative_g + h,
                g_cost: tentative_g,
                key: next,
            });
        }
        MacroStepOutcome::Continue
    }
}

struct MacroFrontier {
    target_pos: Vector3,
    state: AstarState<MacroTriKey, (), ()>,
}

impl MacroFrontier {
    fn new(seed: MacroTriKey, seed_pos: Vector3, target_pos: Vector3) -> Self {
        let h =
            (target_pos.x - seed_pos.x).hypot(target_pos.y - seed_pos.y) * MACRO_HEURISTIC_WEIGHT;
        Self {
            target_pos,
            state: AstarState::new(seed, (), h),
        }
    }
}

enum MacroStepOutcome {
    Continue,
    Met(MacroTriKey),
    BudgetExceeded,
}

enum MacroCorridorOutcome {
    Found(Vec<Vector3>),
    StartUnwalkable,
    GoalUnwalkable,
    NodeBudgetExceeded,
    GoalUnreachable,
}

#[derive(Debug, Clone, Copy)]
enum NearGoalTarget {
    /// Exact snapped lattice node (used for exact-goal mode and far-field frontier carrots).
    Node(OutdoorNode),
    /// Any walkable, non-avoid node within `radius` (planar XY) of `center` with no closed door
    /// blocking `node -> center` (and matching elevation when `elevated` is `true`).
    Ring {
        center: Vector3,
        radius: f32,
        elevated: bool,
    },
}

impl NearGoalTarget {
    fn xy(self) -> (f32, f32) {
        match self {
            Self::Node(node) => (node.x, node.y),
            Self::Ring { center, .. } => (center.x, center.y),
        }
    }

    fn heuristic(self, node: OutdoorNode) -> f32 {
        match self {
            Self::Node(goal) => (goal.x - node.x).hypot(goal.y - node.y) * NEAR_HEURISTIC_WEIGHT,
            Self::Ring { center, radius, .. } => {
                ((center.x - node.x).hypot(center.y - node.y) - radius).max(0.0)
                    * NEAR_HEURISTIC_WEIGHT
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum RingMatch {
    Miss,
    BlockedByDoor,
    Reached(Option<OutdoorNode>),
}

struct AstarOutcome {
    full_path: Option<Vec<OutdoorStep>>,
    partial_path: Option<Vec<OutdoorStep>>,
    budget_exceeded: bool,
    expansions: usize,
}

struct AstarPassOutcome {
    full_path: Option<Vec<OutdoorStep>>,
    partial_path: Option<Vec<OutdoorStep>>,
    touched_door: bool,
    budget_exceeded: bool,
    expansions: usize,
}

enum FarFieldOutcome {
    Solved(OutdoorPathResult),
    /// Macro terrain found a corridor wholly inside the resident collision window, so no
    /// out-of-window detour exists and near-field's failure classification should be preserved.
    StayedResident,
    /// Far-field search itself failed with a concrete diagnostic reason.
    Failed(OutdoorPathFailureReason),
}

struct AvoidCircleLocal {
    x: f32,
    y: f32,
    radius: f32,
}

struct NearSolver<'a> {
    scene: &'a CollisionScene,
    anchor: Guid,
    anchor_origin_global: Vector3,
    min_slope_normal_z: f32,
    max_rise_per_m: f32,
    spacing: f32,
    clearance_radius: f32,
    chest_clearance_radius: f32,
    soft_clearance_radius: f32,
    waist_lift: f32,
    chest_lift: f32,
    avoid_circles: Vec<AvoidCircleLocal>,
    doors: Vec<AnchoredDoorObstacle>,
    solid_obstacles: Vec<AnchoredObstacleVolume>,
    ground_cache: HashMap<(i32, i32), Option<OutdoorNode>>,
}

impl<'a> NearSolver<'a> {
    fn new(scene: &'a CollisionScene, req: &'a OutdoorPathRequest<'a>) -> Option<Self> {
        let from_norm = req.from.normalize_outdoor_landblock_frame().ok()?;
        let anchor = landblock_key(from_norm.landblock_id);
        scene.landblock_asset(anchor)?;
        let anchor_origin_global = WorldPosition {
            landblock_id: anchor,
            coords: Vector3::zero(),
            rotation: Quaternion::identity(),
        }
        .global_coords();
        let min_slope_normal_z = req.min_slope_normal_z.clamp(0.1, 0.999);
        let max_rise_per_m = ((1.0 / (min_slope_normal_z * min_slope_normal_z) - 1.0)
            .max(0.0)
            .sqrt())
        .clamp(0.65, 1.35);
        let clearance_radius = req.clearance_radius.clamp(
            OutdoorPathRequest::MIN_CLEARANCE_RADIUS_M,
            OutdoorPathRequest::MAX_CLEARANCE_RADIUS_M,
        );
        // Elevate the waist sphere enough above ground that it never touches a max-walkable
        // slope underneath while still intersecting every tree trunk, boulder, fence, and wall.
        // Cap the upper chest sphere radius and lift near retail standing headroom (~1.75m top)
        // so outdoor archways and porches do not falsely clip at > 2.1m overhead.
        let waist_lift = (clearance_radius / min_slope_normal_z.max(0.55)) + 0.15;
        let chest_clearance_radius = clearance_radius.min(MAX_CHEST_CLEARANCE_RADIUS_M);
        let chest_lift =
            (waist_lift + 0.35).min(STANDING_HEADROOM_M - chest_clearance_radius + 0.15);
        let soft_clearance_radius = (clearance_radius + SOFT_OBSTACLE_CLEARANCE_EXTRA_M)
            .min(MAX_SOFT_OBSTACLE_CLEARANCE_RADIUS_M);

        let avoid_circles = req
            .avoid_zones
            .iter()
            .filter(|z| {
                z.radius.is_finite() && z.radius > 0.0 && !z.position.landblock_id.is_null()
            })
            .map(|z| {
                let local = z.position.global_coords() - anchor_origin_global;
                AvoidCircleLocal {
                    x: local.x,
                    y: local.y,
                    radius: z.radius,
                }
            })
            .collect();

        let doors = req
            .blocking_doors
            .iter()
            .filter_map(|door| AnchoredDoorObstacle::from_door(door, anchor, false))
            .collect();

        let solid_obstacles = req
            .solid_obstacles
            .iter()
            .filter_map(|obs| AnchoredObstacleVolume::from_solid(obs, anchor, false))
            .collect();

        Some(Self {
            scene,
            anchor,
            anchor_origin_global,
            min_slope_normal_z,
            max_rise_per_m,
            spacing: req.spacing.clamp(
                OutdoorPathRequest::MIN_SPACING_M,
                OutdoorPathRequest::MAX_SPACING_M,
            ),
            clearance_radius,
            chest_clearance_radius,
            soft_clearance_radius,
            waist_lift,
            chest_lift,
            avoid_circles,
            doors,
            solid_obstacles,
            ground_cache: HashMap::new(),
        })
    }

    fn global_to_anchor(&self, global: Vector3) -> Vector3 {
        global - self.anchor_origin_global
    }

    fn chest_radius_for(&self, waist_radius: f32) -> f32 {
        self.chest_clearance_radius + (waist_radius - self.clearance_radius).max(0.0)
    }

    fn body_clear(&self, x: f32, y: f32, base_z: f32, radius: f32) -> bool {
        if self.point_hits_solid_obstacle(Vector3::new(x, y, base_z), radius) {
            return false;
        }
        let placement = SpatialMembership::outdoor();
        let chest_radius = self.chest_radius_for(radius);
        !self.scene.has_static_collider_contact(
            self.anchor,
            &placement,
            Vector3::new(x, y, base_z + self.waist_lift),
            radius,
        ) && !self.scene.has_static_collider_contact(
            self.anchor,
            &placement,
            Vector3::new(x, y, base_z + self.chest_lift),
            chest_radius,
        )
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

    fn is_inside_avoid_zone(&self, x: f32, y: f32) -> bool {
        for zone in &self.avoid_circles {
            let eff_r = zone.radius + self.clearance_radius;
            let dx = x - zone.x;
            let dy = y - zone.y;
            if dx * dx + dy * dy <= eff_r * eff_r {
                return true;
            }
        }
        false
    }

    fn landblock_has_static_colliders(&self, owner: Guid) -> bool {
        self.scene
            .landblock_asset(owner)
            .is_some_and(|asset| !asset.static_geometry.colliders.is_empty())
    }

    fn step_dz_allowed(&self, horiz: f32, dz: f32) -> bool {
        let max_up = horiz * self.max_rise_per_m + GROUNDED_STEP_UP_TOLERANCE_M;
        let max_down = horiz * self.max_rise_per_m + RETAIL_GROUNDED_STEP_DOWN_M;
        dz <= max_up && -dz <= max_down
    }

    /// Returns true if segment `a -> b` enters or crosses an avoid zone. Allows escaping away
    /// from an avoid zone when `a` already starts inside it.
    fn avoid_zone_blocks_segment(&self, a: Vector3, b: Vector3) -> bool {
        self.avoid_circles.iter().any(|zone| {
            segment_enters_circle_2d(
                a.x,
                a.y,
                b.x,
                b.y,
                zone.x,
                zone.y,
                zone.radius + self.clearance_radius,
            )
        })
    }

    fn sample_deck_surface(&self, x: f32, y: f32, start_z: f32, max_dist: f32) -> Option<f32> {
        let ray = StaticSurfaceRayRequest {
            anchor: self.anchor,
            start: Vector3::new(x, y, start_z),
            direction: Vector3::new(0.0, 0.0, -1.0),
            maximum_distance: max_dist,
            previous_cell: None,
            filter: PhysicalCollisionFilter::ALL,
        };
        let hit = self
            .scene
            .cast_static_surface_ray_with_policy(ray, CollisionQueryPolicy::AllowUncoveredQuery)
            .ok()?
            .value?;
        if hit.normal.z < self.min_slope_normal_z {
            return None;
        }
        if !self.body_clear(x, y, hit.point.z, self.clearance_radius) {
            return None;
        }
        Some(hit.point.z)
    }

    fn is_unwalkable_terrain(sample: &OutdoorTerrainSample, min_normal_z: f32) -> bool {
        sample.entirely_water_landblock || sample.normal.z < min_normal_z
    }

    /// Returns `(near_cliff, near_physical_cliff)` from a single 4-probe cardinal ring.
    fn cliff_proximity(&self, x: f32, y: f32) -> (bool, bool) {
        const OFFSETS: [(f32, f32); 4] = [
            (CLIFF_CLEARANCE_PROBE_M, 0.0),
            (-CLIFF_CLEARANCE_PROBE_M, 0.0),
            (0.0, CLIFF_CLEARANCE_PROBE_M),
            (0.0, -CLIFF_CLEARANCE_PROBE_M),
        ];
        let mut near_cliff = false;
        let mut near_physical_cliff = false;
        for (dx, dy) in OFFSETS {
            if let Some(t) = self
                .scene
                .sample_outdoor_terrain_point(self.anchor, Vector3::new(x + dx, y + dy, 0.0))
            {
                if Self::is_unwalkable_terrain(&t, self.min_slope_normal_z) {
                    near_cliff = true;
                }
                if Self::is_unwalkable_terrain(&t, RETAIL_WALKABLE_NORMAL_Z) {
                    near_physical_cliff = true;
                }
            }
        }
        (near_cliff, near_physical_cliff)
    }

    fn hits_physical_cliff_shoulder(&self, x: f32, y: f32, px: f32, py: f32) -> bool {
        for sign in [-1.0_f32, 1.0] {
            let sx = x + px * (PHYSICAL_CLIFF_SHOULDER_M * sign);
            let sy = y + py * (PHYSICAL_CLIFF_SHOULDER_M * sign);
            if self
                .scene
                .sample_outdoor_terrain_point(self.anchor, Vector3::new(sx, sy, 0.0))
                .is_some_and(|t| Self::is_unwalkable_terrain(&t, RETAIL_WALKABLE_NORMAL_Z))
            {
                return true;
            }
        }
        false
    }

    fn sample_ground_point(&self, gx: i32, gy: i32, x: f32, y: f32) -> Option<OutdoorNode> {
        let terrain = self
            .scene
            .sample_outdoor_terrain_point(self.anchor, Vector3::new(x, y, 0.0))?;
        if terrain.entirely_water_landblock {
            // Fast-reject ocean landblocks with zero static colliders; only probe elevated piers/
            // bridges when the landblock actually contains static structures.
            if !self.landblock_has_static_colliders(terrain.owner) {
                return None;
            }
            let deck_z = self.sample_deck_surface(x, y, terrain.z + 8.0, 9.0)?;
            let near_obstacle = !self.body_clear(x, y, deck_z, self.soft_clearance_radius);
            return Some(OutdoorNode {
                key: NodeKey { gx, gy, layer: 0 },
                x,
                y,
                z: deck_z,
                on_deck: true,
                is_water: false,
                near_obstacle,
                near_cliff: false,
                near_physical_cliff: false,
            });
        }

        if terrain.normal.z >= self.min_slope_normal_z
            && self.body_clear(x, y, terrain.z, self.clearance_radius)
        {
            let near_obstacle = !self.body_clear(x, y, terrain.z, self.soft_clearance_radius);
            let (near_cliff, near_physical_cliff) = self.cliff_proximity(x, y);
            return Some(OutdoorNode {
                key: NodeKey { gx, gy, layer: 0 },
                x,
                y,
                z: terrain.z,
                on_deck: false,
                is_water: terrain.is_water,
                near_obstacle,
                near_cliff,
                near_physical_cliff,
            });
        }

        // Terrain was blocked by a ramp/bridge approach or steep bank: probe low walkable decks
        // within grounded step reach (~1.5m above terrain) so buildings/roofs are never admitted.
        if let Some(deck_z) = self.sample_deck_surface(x, y, terrain.z + 1.5, 1.6)
            && deck_z > terrain.z + 0.05
            && deck_z <= terrain.z + 1.45
        {
            let near_obstacle = !self.body_clear(x, y, deck_z, self.soft_clearance_radius);
            return Some(OutdoorNode {
                key: NodeKey { gx, gy, layer: 0 },
                x,
                y,
                z: deck_z,
                on_deck: true,
                is_water: false,
                near_obstacle,
                near_cliff: false,
                near_physical_cliff: false,
            });
        }
        None
    }

    fn sample_ground_cell(&mut self, gx: i32, gy: i32) -> Option<OutdoorNode> {
        if let Some(&cached) = self.ground_cache.get(&(gx, gy)) {
            return cached;
        }
        let x = (gx as f32) * self.spacing;
        let y = (gy as f32) * self.spacing;
        let node = self.sample_ground_point(gx, gy, x, y);
        self.ground_cache.insert((gx, gy), node);
        node
    }

    /// Probes an elevated bridge/pier/stairs surface at `(gx, gy)` near `ref_z` when stepping
    /// from an already elevated surface above terrain. Rejects hits at or below local ground so
    /// terrain triangles on cell seams can never masquerade as elevated decks.
    fn sample_elevated_bridge_cell(&self, gx: i32, gy: i32, ref_z: f32) -> Option<OutdoorNode> {
        let x = (gx as f32) * self.spacing;
        let y = (gy as f32) * self.spacing;
        let terrain = self
            .scene
            .sample_outdoor_terrain_point(self.anchor, Vector3::new(x, y, 0.0))?;
        if !self.landblock_has_static_colliders(terrain.owner) {
            return None;
        }
        let deck_z = self.sample_deck_surface(x, y, ref_z + 1.5, 3.5)?;
        if !terrain.entirely_water_landblock && deck_z <= terrain.z + 0.25 {
            return None;
        }
        let near_obstacle = !self.body_clear(x, y, deck_z, self.soft_clearance_radius);
        Some(OutdoorNode {
            key: NodeKey { gx, gy, layer: 1 },
            x,
            y,
            z: deck_z,
            on_deck: true,
            is_water: false,
            near_obstacle,
            near_cliff: false,
            near_physical_cliff: false,
        })
    }

    /// Snaps the starting position onto the lattice. When `from_local` sits on an unwalkable
    /// slope (`normal.z < min_slope_normal_z`), biases the escape waypoint downhill along the
    /// terrain surface normal's XY projection so grounded steering slides off the steep face onto
    /// walkable terrain instead of fighting uphill or sideways across it.
    ///
    /// Returns `(snapped_node, escaped_steep_start)`.
    fn snap_start_endpoint(&mut self, from_local: Vector3) -> Option<(OutdoorNode, bool)> {
        let steep_terrain = self
            .scene
            .sample_outdoor_terrain_point(self.anchor, from_local)
            .filter(|t| !t.entirely_water_landblock && t.normal.z < self.min_slope_normal_z);
        let Some(terrain) = steep_terrain else {
            return self.snap_endpoint(from_local, true).map(|n| (n, false));
        };

        let down_len = terrain.normal.x.hypot(terrain.normal.y);
        if down_len <= 1e-4 {
            return self.snap_endpoint(from_local, true).map(|n| (n, false));
        }
        let down_x = terrain.normal.x / down_len;
        let down_y = terrain.normal.y / down_len;
        let from_z = from_local.z.min(terrain.z + 0.5);

        let base_gx = (from_local.x / self.spacing).round() as i32;
        let base_gy = (from_local.y / self.spacing).round() as i32;
        let mut best_aligned: Option<(f32, OutdoorNode)> = None;
        let mut best_downhill: Option<(f32, OutdoorNode)> = None;
        // Widen steep-start downhill search up to 9 rings (~18m at default 2m spacing) so a
        // player starting near the center of a 24m steep terrain triangle can still escape downhill.
        const MAX_STEEP_START_RINGS: i32 = 9;
        let mut max_ring = MAX_STEEP_START_RINGS;

        for ring in 0..=MAX_STEEP_START_RINGS {
            if ring > max_ring {
                break;
            }
            for (dx, dy) in chebyshev_ring(ring) {
                let Some(node) = self.sample_ground_cell(base_gx + dx, base_gy + dy) else {
                    continue;
                };
                if self
                    .blocking_door_on_segment(from_local, node.pos())
                    .is_some()
                    || self.solid_obstacle_blocks_segment(from_local, node.pos())
                {
                    continue;
                }
                let vx = node.x - from_local.x;
                let vy = node.y - from_local.y;
                let dist = vx.hypot(vy);
                let dot_down = vx * down_x + vy * down_y;
                if dot_down <= 0.0 || node.z > from_z + 0.35 {
                    continue;
                }
                let align = if dist > 1e-3 { dot_down / dist } else { 1.0 };
                let score = dist * (1.5 - 0.5 * align);

                if align >= 0.5 {
                    let mid_ok = self
                        .scene
                        .sample_outdoor_terrain_point(
                            self.anchor,
                            Vector3::new(
                                0.5 * (from_local.x + node.x),
                                0.5 * (from_local.y + node.y),
                                0.0,
                            ),
                        )
                        .is_some_and(|mid| mid.z <= from_z + 0.35);
                    let clear = mid_ok
                        && self.sweep_clear(
                            Vector3::new(from_local.x, from_local.y, from_z + self.waist_lift),
                            Vector3::new(node.x, node.y, node.z + self.waist_lift),
                            self.clearance_radius,
                        );
                    if clear && best_aligned.is_none_or(|(best_s, _)| score < best_s) {
                        best_aligned = Some((score, node));
                        max_ring = max_ring.min(ring + 2);
                    }
                }

                if best_downhill.is_none_or(|(best_s, _)| score < best_s) {
                    best_downhill = Some((score, node));
                }
            }
        }

        if let Some((_, node)) = best_aligned.or(best_downhill) {
            return Some((node, true));
        }
        self.snap_endpoint(from_local, true).map(|n| (n, false))
    }

    fn is_elevated_above_terrain(&self, local: Vector3) -> bool {
        self.scene
            .sample_outdoor_terrain_point(self.anchor, local)
            .is_some_and(|t| local.z > t.z + ELEVATED_ENDPOINT_MIN_HEIGHT_M)
    }

    fn sample_endpoint_cell(&mut self, gx: i32, gy: i32, ref_z: f32) -> Option<OutdoorNode> {
        let ground = self.sample_ground_cell(gx, gy);
        let cell_pos = Vector3::new(gx as f32 * self.spacing, gy as f32 * self.spacing, ref_z);
        if self.is_elevated_above_terrain(cell_pos) {
            if let Some(bridge) = self.sample_elevated_bridge_cell(gx, gy, ref_z) {
                // Match `expand_neighbor`'s deduplication rule: keep `layer = 0` when ground
                // already sampled the same deck within `BRIDGE_LAYER_DEDUP_Z_M` so A* `NodeKey`
                // equality still matches `goal.key`.
                if let Some(g) = ground
                    && (bridge.z - g.z).abs() <= BRIDGE_LAYER_DEDUP_Z_M
                {
                    return Some(g);
                }
                return Some(bridge);
            }
            // Never snap an elevated rooftop, balcony, or tower endpoint down onto ground meters
            // below; only accept ground when it sits within vertical step tolerance of `ref_z`.
            return ground.filter(|g| (ref_z - g.z).abs() <= ELEVATED_ENDPOINT_MAX_Z_DELTA_M);
        }
        ground
    }

    fn snap_endpoint(&mut self, local: Vector3, allow_avoid: bool) -> Option<OutdoorNode> {
        self.snap_endpoint_with_ground_fallback(local, allow_avoid, false)
            .or_else(|| {
                // Mid-air start positions over open terrain (no elevated deck anywhere nearby)
                // still fall back to ground beneath them; elevated goals never do.
                allow_avoid
                    .then(|| self.snap_endpoint_with_ground_fallback(local, true, true))
                    .flatten()
            })
    }

    fn snap_endpoint_with_ground_fallback(
        &mut self,
        local: Vector3,
        allow_avoid: bool,
        ground_only: bool,
    ) -> Option<OutdoorNode> {
        let base_gx = (local.x / self.spacing).round() as i32;
        let base_gy = (local.y / self.spacing).round() as i32;
        let mut best_clear: Option<(f32, OutdoorNode)> = None;
        let mut best_fallback: Option<(f32, OutdoorNode)> = None;
        for ring in 0..=4_i32 {
            for (dx, dy) in chebyshev_ring(ring) {
                let gx = base_gx + dx;
                let gy = base_gy + dy;
                let sampled = if ground_only {
                    self.sample_ground_cell(gx, gy)
                } else {
                    self.sample_endpoint_cell(gx, gy, local.z)
                };
                if let Some(node) = sampled {
                    if !allow_avoid && self.is_inside_avoid_zone(node.x, node.y) {
                        continue;
                    }
                    let d = (node.x - local.x).hypot(node.y - local.y);
                    // Avoid snapping an endpoint standing flush in front of a closed door or solid
                    // prop onto a grid vertex inside or across its blocking volume.
                    let target_slot = if self.blocking_door_on_segment(local, node.pos()).is_none()
                        && !self.solid_obstacle_blocks_segment(local, node.pos())
                    {
                        &mut best_clear
                    } else {
                        &mut best_fallback
                    };
                    if target_slot.is_none_or(|(best_d, _)| d < best_d) {
                        *target_slot = Some((d, node));
                    }
                }
            }
            if best_clear.is_some() {
                break;
            }
        }
        best_clear.or(best_fallback).map(|(_, node)| node)
    }

    fn ring_landing_for_node(
        &self,
        node: OutdoorNode,
        center: Vector3,
        radius: f32,
        elevated: bool,
    ) -> RingMatch {
        if self.is_inside_avoid_zone(node.x, node.y) {
            return RingMatch::Miss;
        }
        if elevated && (node.z - center.z).abs() > ELEVATED_ENDPOINT_MAX_Z_DELTA_M {
            return RingMatch::Miss;
        }
        let d = (center.x - node.x).hypot(center.y - node.y);
        if d <= radius {
            return if self.blocking_door_on_segment(node.pos(), center).is_some() {
                RingMatch::BlockedByDoor
            } else {
                RingMatch::Reached(None)
            };
        }
        // When a lattice vertex straddles the outer edge of `radius` (e.g. small `arrival_radius`
        // relative to `spacing`, or a prop whose collider leaves clear space inside `radius`),
        // project onto the continuous ring perimeter and verify walkability.
        if d <= radius + self.spacing * 0.75 {
            let target_d = (radius - 0.05).max(0.0);
            let t = (d - target_d) / d;
            let px = node.x + (center.x - node.x) * t;
            let py = node.y + (center.y - node.y) * t;
            if self.is_inside_avoid_zone(px, py) {
                return RingMatch::Miss;
            }
            let Some(landing) = self.sample_continuous_point(px, py, node.z, node.key.layer) else {
                return RingMatch::Miss;
            };
            if elevated && (landing.z - center.z).abs() > ELEVATED_ENDPOINT_MAX_Z_DELTA_M {
                return RingMatch::Miss;
            }
            if self.solid_obstacle_blocks_segment(node.pos(), landing.pos()) {
                return RingMatch::Miss;
            }
            if self
                .blocking_door_on_segment(node.pos(), landing.pos())
                .is_some()
                || self
                    .blocking_door_on_segment(landing.pos(), center)
                    .is_some()
            {
                return RingMatch::BlockedByDoor;
            }
            if self.is_direct_walkable_chord(node, landing) {
                return RingMatch::Reached(Some(landing));
            }
        }
        RingMatch::Miss
    }

    fn has_reachable_ring_candidate(
        &mut self,
        center: Vector3,
        radius: f32,
        elevated: bool,
    ) -> bool {
        let base_gx = (center.x / self.spacing).round() as i32;
        let base_gy = (center.y / self.spacing).round() as i32;
        let max_ring = ((radius + self.spacing * 0.75) / self.spacing).ceil() as i32;
        for ring in 0..=max_ring {
            for (dx, dy) in chebyshev_ring(ring) {
                let gx = base_gx + dx;
                let gy = base_gy + dy;
                if let Some(node) = self.sample_endpoint_cell(gx, gy, center.z)
                    && matches!(
                        self.ring_landing_for_node(node, center, radius, elevated),
                        RingMatch::Reached(_)
                    )
                {
                    return true;
                }
            }
        }
        false
    }

    fn is_resident_interior(&self, local: Vector3, inset: f32) -> bool {
        if self
            .scene
            .sample_outdoor_terrain_point(self.anchor, local)
            .is_none()
        {
            return false;
        }
        if inset <= 0.0 {
            return true;
        }
        for (dx, dy) in [(inset, 0.0), (-inset, 0.0), (0.0, inset), (0.0, -inset)] {
            if self
                .scene
                .sample_outdoor_terrain_point(
                    self.anchor,
                    Vector3::new(local.x + dx, local.y + dy, 0.0),
                )
                .is_none()
            {
                return false;
            }
        }
        true
    }

    fn sweep_clear(&self, start: Vector3, end: Vector3, radius: f32) -> bool {
        self.scene
            .is_static_sphere_sweep_clear(self.anchor, None, start, end, radius)
    }

    fn check_step_traversable(&self, a: OutdoorNode, b: OutdoorNode) -> bool {
        if self.avoid_zone_blocks_segment(a.pos(), b.pos())
            || self.solid_obstacle_blocks_segment(a.pos(), b.pos())
        {
            return false;
        }
        let horiz = (b.x - a.x).hypot(b.y - a.y);
        let dz = b.z - a.z;
        if !self.step_dz_allowed(horiz, dz) || !self.deck_transition_is_continuous(a, b, horiz) {
            return false;
        }
        // Check midpoint terrain continuity so an edge cannot jump across a narrow cliff seam or
        // ocean boundary between grid samples (unless both endpoints are on an elevated bridge).
        if horiz > 1.2 && a.key.layer == 0 && b.key.layer == 0 {
            let mx = 0.5 * (a.x + b.x);
            let my = 0.5 * (a.y + b.y);
            let Some(mid_t) = self
                .scene
                .sample_outdoor_terrain_point(self.anchor, Vector3::new(mx, my, 0.0))
            else {
                return false;
            };
            let chord_mid_z = 0.5 * (a.z + b.z);
            let on_low_deck = (a.on_deck || b.on_deck) && (chord_mid_z - mid_t.z) > 0.25;
            if !on_low_deck
                && (mid_t.entirely_water_landblock || mid_t.normal.z < self.min_slope_normal_z)
            {
                return false;
            }
            if !on_low_deck && (mid_t.z - chord_mid_z).abs() > 1.35 {
                return false;
            }
        }

        // Fast path: when both endpoints have verified `soft_clearance_radius` (>= clearance + 0.40m)
        // empty spheres around them and the step is short (<= 2.2m, e.g. cardinal 2.0m steps), the
        // two endpoint spheres plus a single midpoint contact sphere of radius `clearance + 0.05m`
        // strictly cover the entire swept capsule without running two full static sweeps.
        if !a.near_obstacle
            && !b.near_obstacle
            && horiz <= 2.2
            && self.soft_clearance_radius >= self.clearance_radius + 0.40
        {
            let mx = 0.5 * (a.x + b.x);
            let my = 0.5 * (a.y + b.y);
            let mz = 0.5 * (a.z + b.z);
            return self.body_clear(mx, my, mz, self.clearance_radius + 0.05);
        }

        let waist_a = Vector3::new(a.x, a.y, a.z + self.waist_lift);
        let waist_b = Vector3::new(b.x, b.y, b.z + self.waist_lift);
        if !self.sweep_clear(waist_a, waist_b, self.clearance_radius) {
            return false;
        }
        let chest_a = Vector3::new(a.x, a.y, a.z + self.chest_lift);
        let chest_b = Vector3::new(b.x, b.y, b.z + self.chest_lift);
        self.sweep_clear(chest_a, chest_b, self.chest_clearance_radius)
    }

    /// Verifies that any transition involving a raised static deck/dais whose vertical delta
    /// exceeds grounded single-step limits (`> 0.6m` up or `> 1.5m` down) follows a continuous
    /// walkable staircase/ramp rather than jumping across a sheer vertical dais wall or drop-off
    /// that the elevated waist sweep would clear.
    fn deck_transition_is_continuous(&self, a: OutdoorNode, b: OutdoorNode, horiz: f32) -> bool {
        let dz = b.z - a.z;
        if !(a.on_deck || b.on_deck)
            || horiz <= 0.30
            || (dz <= RETAIL_GROUNDED_STEP_UP_M && -dz <= RETAIL_GROUNDED_STEP_DOWN_M)
        {
            return true;
        }
        let substeps = ((horiz / 0.5).ceil() as usize).clamp(4, 8);
        let ray_ceiling = a.z.max(b.z) + 0.5;
        let mut prev_z = a.z;
        for step in 1..substeps {
            let t = (step as f32) / (substeps as f32);
            let sx = a.x + (b.x - a.x) * t;
            let sy = a.y + (b.y - a.y) * t;
            let ray = StaticSurfaceRayRequest {
                anchor: self.anchor,
                start: Vector3::new(sx, sy, ray_ceiling),
                direction: Vector3::new(0.0, 0.0, -1.0),
                maximum_distance: (ray_ceiling - a.z.min(b.z)) + RETAIL_GROUNDED_STEP_DOWN_M + 1.0,
                previous_cell: None,
                filter: PhysicalCollisionFilter::ALL,
            };
            let hit = self
                .scene
                .cast_static_surface_ray_with_policy(ray, CollisionQueryPolicy::AllowUncoveredQuery)
                .ok()
                .and_then(|q| q.value);
            let Some(surface_z) = hit
                .filter(|h| h.normal.z >= self.min_slope_normal_z)
                .map(|h| h.point.z)
            else {
                return false;
            };
            let sub_dz = surface_z - prev_z;
            if sub_dz > RETAIL_GROUNDED_STEP_UP_M || -sub_dz > RETAIL_GROUNDED_STEP_DOWN_M {
                return false;
            }
            prev_z = surface_z;
        }
        let final_dz = b.z - prev_z;
        final_dz <= RETAIL_GROUNDED_STEP_UP_M && -final_dz <= RETAIL_GROUNDED_STEP_DOWN_M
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

    /// Runs door-strict Pass 1 first; if no open detour exists and Pass 1 touched at least one
    /// closed door, runs a fast Pass 2 (reusing the warm `ground_cache`) to locate the minimal-door
    /// route and identify the blocking gate for prefix approach generation.
    ///
    /// Unlike bounded indoor dungeons, outdoor yards have tens of thousands of open tiles outside a
    /// walled keep, so a high single-pass penalty (10,000m) would exhaust `MAX_NEAR_EXPANSIONS` in
    /// the open yard before ever popping the closed gate edge.
    fn run_astar(&mut self, start: OutdoorNode, goal: NearGoalTarget) -> AstarOutcome {
        let pass1 = self.run_astar_pass(start, goal, false);
        if pass1.full_path.is_some() || !pass1.touched_door {
            return AstarOutcome {
                full_path: pass1.full_path,
                partial_path: pass1.partial_path,
                budget_exceeded: pass1.budget_exceeded,
                expansions: pass1.expansions,
            };
        }
        let pass2 = self.run_astar_pass(start, goal, true);
        if pass2.full_path.is_some() {
            return AstarOutcome {
                full_path: pass2.full_path,
                partial_path: None,
                budget_exceeded: false,
                expansions: pass1.expansions + pass2.expansions,
            };
        }
        AstarOutcome {
            full_path: None,
            partial_path: pass1.partial_path,
            budget_exceeded: pass1.budget_exceeded,
            expansions: pass1.expansions,
        }
    }

    fn run_astar_pass(
        &mut self,
        start: OutdoorNode,
        goal: NearGoalTarget,
        allow_doors: bool,
    ) -> AstarPassOutcome {
        let (goal_x, goal_y) = goal.xy();
        let heuristic = |node: OutdoorNode| -> f32 { goal.heuristic(node) };

        let mut state = NearAstarState::new(start.key, start, heuristic(start));
        let mut best_partial_key = start.key;
        let mut best_partial_dist = (goal_x - start.x).hypot(goal_y - start.y);
        let mut expansions = 0usize;
        let mut budget_exceeded = false;

        while let Some(current_entry) = state.pop_next_unclosed() {
            let cur_node = state.nodes_by_key[&current_entry.key];
            let d_goal = (goal_x - cur_node.x).hypot(goal_y - cur_node.y);
            if d_goal < best_partial_dist {
                best_partial_dist = d_goal;
                best_partial_key = current_entry.key;
            }

            let reached = match goal {
                NearGoalTarget::Node(goal_node) => {
                    if current_entry.key == goal_node.key
                        || (d_goal <= self.spacing * 0.75
                            && (cur_node.z - goal_node.z).abs() <= 1.2)
                    {
                        Some(None)
                    } else {
                        None
                    }
                }
                NearGoalTarget::Ring {
                    center,
                    radius,
                    elevated,
                } => match self.ring_landing_for_node(cur_node, center, radius, elevated) {
                    RingMatch::Reached(landing) => Some(landing),
                    RingMatch::BlockedByDoor => {
                        state.touched_door = true;
                        None
                    }
                    RingMatch::Miss => None,
                },
            };

            if let Some(ring_landing) = reached {
                let mut path =
                    state.reconstruct_path(current_entry.key, |node, edge| OutdoorStep {
                        node,
                        crossed_door: edge.flatten(),
                    });
                if let Some(landing) = ring_landing {
                    path.push(OutdoorStep {
                        node: landing,
                        crossed_door: None,
                    });
                }
                return AstarPassOutcome {
                    full_path: Some(path),
                    partial_path: None,
                    touched_door: state.touched_door,
                    budget_exceeded: false,
                    expansions,
                };
            }
            expansions += 1;
            if expansions > MAX_NEAR_EXPANSIONS {
                budget_exceeded = true;
                break;
            }

            expand_8_connected(|delta| {
                self.expand_neighbor(
                    cur_node,
                    current_entry.g_cost,
                    delta,
                    allow_doors,
                    &heuristic,
                    &mut state,
                )
            });
        }

        let partial = (best_partial_key != start.key).then(|| {
            state.reconstruct_path(best_partial_key, |node, edge| OutdoorStep {
                node,
                crossed_door: edge.flatten(),
            })
        });
        AstarPassOutcome {
            full_path: None,
            partial_path: partial,
            touched_door: state.touched_door,
            budget_exceeded,
            expansions,
        }
    }

    fn expand_neighbor<H>(
        &mut self,
        cur: OutdoorNode,
        cur_g: f32,
        delta: (i32, i32),
        allow_doors: bool,
        heuristic: &H,
        state: &mut NearAstarState,
    ) -> bool
    where
        H: Fn(OutdoorNode) -> f32,
    {
        let (dx, dy) = delta;
        let ngx = cur.key.gx + dx;
        let ngy = cur.key.gy + dy;
        let ground = self.sample_ground_cell(ngx, ngy);
        let mut candidates: [Option<OutdoorNode>; 2] = [ground, None];

        // If stepping from an elevated deck/bridge (or stepping off ground onto a bridge deck over
        // a ravine/water where ground returned `None`), also probe the bridge deck near `cur.z`.
        let needs_bridge_probe = cur.key.layer == 1
            || ground.is_none()
            || ground.is_some_and(|g| (cur.z - g.z).abs() > 1.2);
        if needs_bridge_probe
            && let Some(bridge) = self.sample_elevated_bridge_cell(ngx, ngy, cur.z)
            && ground.is_none_or(|g| (bridge.z - g.z).abs() > BRIDGE_LAYER_DEDUP_Z_M)
        {
            candidates[1] = Some(bridge);
        }

        let is_diagonal = dx != 0 && dy != 0;
        let mut any_valid = false;
        for next in candidates.into_iter().flatten() {
            let door_hit = self.blocking_door_on_segment(cur.pos(), next.pos());
            if door_hit.is_some() {
                state.touched_door = true;
                if !allow_doors {
                    continue;
                }
            }
            let step_len = (next.pos() - cur.pos()).length();
            let door_cost = if door_hit.is_some() {
                PASS2_DOOR_TIEBREAK_M
            } else {
                0.0
            };
            let water_cost = if next.is_water {
                step_len * (WATER_STEP_COST_MULTIPLIER - 1.0)
            } else {
                0.0
            };
            let obstacle_cost = if next.near_obstacle {
                NEAR_OBSTACLE_STEP_PENALTY_M
            } else {
                0.0
            };
            let cliff_cost = if next.near_cliff {
                NEAR_CLIFF_STEP_PENALTY_M
            } else {
                0.0
            };
            let tentative_g =
                cur_g + step_len + door_cost + water_cost + obstacle_cost + cliff_cost;
            let already_closed = state.closed.contains(&next.key);
            let worse_than_best = state
                .g_scores
                .get(&next.key)
                .is_some_and(|&best| tentative_g >= best - 1e-4);
            if (is_diagonal || any_valid) && (already_closed || worse_than_best) {
                continue;
            }
            if !self.check_step_traversable(cur, next) {
                continue;
            }
            any_valid = true;
            if already_closed || worse_than_best {
                continue;
            }
            state.g_scores.insert(next.key, tentative_g);
            state.came_from.insert(next.key, (cur.key, door_hit));
            state.nodes_by_key.insert(next.key, next);
            state.open.push(OpenEntry {
                f_cost: tentative_g + heuristic(next),
                g_cost: tentative_g,
                key: next.key,
            });
        }
        any_valid
    }

    /// Evaluates whether a string-pulled chord `a -> b` stays continuously grounded, clear of
    /// avoid zones and closed doors, and free of static obstacle sweeps (including thin ~1m tree
    /// trunks).
    fn is_direct_walkable_chord(&self, a: OutdoorNode, b: OutdoorNode) -> bool {
        if self.avoid_zone_blocks_segment(a.pos(), b.pos())
            || self.solid_obstacle_blocks_segment(a.pos(), b.pos())
            || self.blocking_door_on_segment(a.pos(), b.pos()).is_some()
        {
            return false;
        }
        let horiz = (b.x - a.x).hypot(b.y - a.y);
        if horiz <= 1e-4 {
            return true;
        }
        let preserve_clearance = !a.near_obstacle && !b.near_obstacle;
        let perp_x = -(b.y - a.y) / horiz;
        let perp_y = (b.x - a.x) / horiz;
        let preserve_physical_shoulder = !a.on_deck
            && !b.on_deck
            && !self.hits_physical_cliff_shoulder(a.x, a.y, perp_x, perp_y)
            && !self.hits_physical_cliff_shoulder(b.x, b.y, perp_x, perp_y);
        let steps = (horiz / STRING_PULL_GROUND_STEP_M).ceil().max(1.0) as usize;
        let sub_horiz = horiz / (steps as f32);

        let mut samples: Vec<Vector3> = Vec::with_capacity(steps + 1);
        samples.push(a.pos());
        let mut prev_node = a;
        let mut left_cliff = !a.near_cliff;
        let mut left_physical_cliff = !a.near_physical_cliff;

        for i in 1..=steps {
            let t = (i as f32) / (steps as f32);
            let sx = a.x + (b.x - a.x) * t;
            let sy = a.y + (b.y - a.y) * t;
            let next_node = if i == steps {
                b
            } else {
                let Some(node) =
                    self.sample_continuous_point(sx, sy, prev_node.z, prev_node.key.layer)
                else {
                    return false;
                };
                if preserve_clearance && node.near_obstacle {
                    return false;
                }
                if preserve_physical_shoulder
                    && !node.on_deck
                    && self.hits_physical_cliff_shoulder(sx, sy, perp_x, perp_y)
                {
                    return false;
                }
                if !node.near_cliff {
                    left_cliff = true;
                } else if !b.near_cliff
                    && (left_cliff || (i as f32) * sub_horiz > MAX_CLIFF_EXIT_CHORD_M)
                {
                    return false;
                }
                if !node.near_physical_cliff {
                    left_physical_cliff = true;
                } else if !b.near_physical_cliff
                    && (left_physical_cliff || (i as f32) * sub_horiz > MAX_CLIFF_EXIT_CHORD_M)
                {
                    return false;
                }
                node
            };
            let sub_dz = next_node.z - prev_node.z;
            if !self.step_dz_allowed(sub_horiz, sub_dz)
                || !self.deck_transition_is_continuous(prev_node, next_node, sub_horiz)
            {
                return false;
            }
            samples.push(next_node.pos());
            prev_node = next_node;
        }

        // Batch collinear vertical runs along `samples` into real 3D sphere sweeps so flat open
        // meadows sweep in O(1) while hillcrests follow terrain elevation accurately.
        let mut seg_start = 0usize;
        while seg_start + 1 < samples.len() {
            let mut seg_end = samples.len() - 1;
            for k in (seg_start + 1)..seg_end {
                let denom = (seg_end - seg_start) as f32;
                let frac = ((k - seg_start) as f32) / denom;
                let expected_z =
                    samples[seg_start].z + (samples[seg_end].z - samples[seg_start].z) * frac;
                if (samples[k].z - expected_z).abs() > STRING_PULL_CHORD_DEVIATION_M {
                    seg_end = k;
                    break;
                }
            }
            let p0 = samples[seg_start];
            let p1 = samples[seg_end];
            if !self.sweep_clear(
                Vector3::new(p0.x, p0.y, p0.z + self.waist_lift),
                Vector3::new(p1.x, p1.y, p1.z + self.waist_lift),
                self.clearance_radius,
            ) || !self.sweep_clear(
                Vector3::new(p0.x, p0.y, p0.z + self.chest_lift),
                Vector3::new(p1.x, p1.y, p1.z + self.chest_lift),
                self.chest_clearance_radius,
            ) {
                return false;
            }
            seg_start = seg_end;
        }
        true
    }

    fn sample_continuous_point(
        &self,
        sx: f32,
        sy: f32,
        prev_z: f32,
        prev_layer: u8,
    ) -> Option<OutdoorNode> {
        let ground = self.sample_ground_point(0, 0, sx, sy);
        if prev_layer == 0
            && let Some(g) = ground
            && (g.z - prev_z).abs() <= 1.6
        {
            return Some(g);
        }
        if let Some(terrain) = self
            .scene
            .sample_outdoor_terrain_point(self.anchor, Vector3::new(sx, sy, 0.0))
            && self.landblock_has_static_colliders(terrain.owner)
            && let Some(deck_z) = self.sample_deck_surface(sx, sy, prev_z + 1.5, 3.2)
            && (terrain.entirely_water_landblock || deck_z > terrain.z + 0.25)
        {
            let near_obstacle = !self.body_clear(sx, sy, deck_z, self.soft_clearance_radius);
            return Some(OutdoorNode {
                key: NodeKey {
                    gx: 0,
                    gy: 0,
                    layer: 1,
                },
                x: sx,
                y: sy,
                z: deck_z,
                on_deck: true,
                is_water: false,
                near_obstacle,
                near_cliff: false,
                near_physical_cliff: false,
            });
        }
        ground
    }

    fn string_pull(&self, nodes: &[OutdoorNode]) -> Vec<OutdoorNode> {
        string_pull_indices(nodes.len(), MAX_STRING_PULL_LOOKAHEAD_STEPS, |a, b| {
            self.is_direct_walkable_chord(nodes[a], nodes[b])
        })
        .into_iter()
        .map(|idx| nodes[idx])
        .collect()
    }

    fn pick_resident_carrot_from_macro(
        &mut self,
        macro_global: &[Vector3],
        require_window_exit: bool,
    ) -> Option<(OutdoorNode, f32)> {
        if macro_global.len() < 2 {
            return None;
        }
        let macro_local: Vec<Vector3> = macro_global
            .iter()
            .map(|&p| self.global_to_anchor(p))
            .collect();

        // Walk forward from index 0 so a peninsula/fjord U-turn that exits and re-enters the
        // resident window always targets the *first* exit boundary rather than jumping across the
        // impassable canyon to the re-entry side.
        let mut exit_idx = 0usize;
        for (idx, &pt) in macro_local.iter().enumerate() {
            if self.is_resident_interior(pt, 0.0) {
                exit_idx = idx;
            } else if idx > 0 {
                break;
            }
        }
        if exit_idx == 0 || (require_window_exit && exit_idx == macro_local.len() - 1) {
            return None;
        }

        // Prefer a carrot at least `RESIDENT_INSET_MARGIN_M` inside the resident perimeter so
        // near-field A* has maneuvering room around trees/rocks near the edge.
        let mut inset_idx = exit_idx;
        while inset_idx > 1
            && !self.is_resident_interior(macro_local[inset_idx], RESIDENT_INSET_MARGIN_M)
        {
            inset_idx -= 1;
        }

        const PROBE_OFFSETS: [(f32, f32); 13] = [
            (0.0, 0.0),
            (3.0, 0.0),
            (-3.0, 0.0),
            (0.0, 3.0),
            (0.0, -3.0),
            (3.0, 3.0),
            (3.0, -3.0),
            (-3.0, 3.0),
            (-3.0, -3.0),
            (6.0, 0.0),
            (-6.0, 0.0),
            (0.0, 6.0),
            (0.0, -6.0),
        ];

        let min_idx = inset_idx.saturating_sub(12).max(1);
        for idx in (min_idx..=inset_idx).rev() {
            let base = macro_local[idx];
            for (ox, oy) in PROBE_OFFSETS {
                let probe = Vector3::new(base.x + ox, base.y + oy, base.z);
                if let Some(node) = self.snap_endpoint(probe, false) {
                    let remaining = polyline_length_2d(&macro_global[idx..]);
                    return Some((node, remaining));
                }
            }
        }
        None
    }

    /// Greedy fallback when `macro_terrain` is unavailable and `to` lies outside the resident
    /// window: ray-march from `from` toward `to` to pick the farthest valid resident point.
    fn pick_greedy_resident_carrot(
        &mut self,
        from_local: Vector3,
        to_local: Vector3,
    ) -> Option<OutdoorNode> {
        let dir_x = to_local.x - from_local.x;
        let dir_y = to_local.y - from_local.y;
        let len = dir_x.hypot(dir_y);
        if len <= 1e-4 {
            return None;
        }
        let ux = dir_x / len;
        let uy = dir_y / len;

        // Walk out in 12m increments while staying inside resident coverage.
        let mut far_d = 0.0_f32;
        let mut d = 12.0_f32;
        while d < len.min(576.0) {
            let p = Vector3::new(from_local.x + ux * d, from_local.y + uy * d, from_local.z);
            if self.is_resident_interior(p, RESIDENT_INSET_MARGIN_M) {
                far_d = d;
                d += 12.0;
            } else {
                break;
            }
        }
        while far_d >= 6.0 {
            let p = Vector3::new(
                from_local.x + ux * far_d,
                from_local.y + uy * far_d,
                from_local.z,
            );
            if let Some(node) = self.snap_endpoint(p, false) {
                return Some(node);
            }
            far_d -= 8.0;
        }
        None
    }

    fn finalize_steps(
        &self,
        from: WorldPosition,
        from_local: Vector3,
        exact_goal_local: Option<Vector3>,
        steps: &[OutdoorStep],
        options: FinalizeOptions,
    ) -> OutdoorPathResult {
        let (slice, reachable_flag, reached_goal, goal_snap, blocked_by_door) =
            match door_approach_prefix(
                steps,
                &self.doors,
                (from_local.x, from_local.y),
                |s| s.crossed_door,
                |s| (s.node.x, s.node.y),
            ) {
                DoorApproachPrefix::Clear => (
                    steps,
                    options.reachable_if_clear,
                    options.reached_goal_if_clear,
                    exact_goal_local,
                    None,
                ),
                DoorApproachPrefix::BlockedAlreadyClose(door_guid) => {
                    return OutdoorPathResult {
                        reachable: false,
                        reached_goal: false,
                        waypoints: Vec::new(),
                        total_distance: 0.0,
                        macro_remaining_distance: options.macro_remaining_distance,
                        blocked_by_door: Some(door_guid),
                        failure_reason: Some(OutdoorPathFailureReason::BlockedByDoor),
                    };
                }
                DoorApproachPrefix::BlockedPrefix { door, prefix_end } => {
                    (&steps[..=prefix_end], false, false, None, Some(door))
                }
            };

        let raw_nodes: Vec<OutdoorNode> = slice.iter().map(|s| s.node).collect();
        let mut pulled = self.string_pull(&raw_nodes);

        // Snap the final waypoint to exact `to` when `reached_goal` is true and the final short
        // segment is directly walkable. Overwrite the penultimate corner only when the incoming
        // chord `prev -> exact_node` is also clear; otherwise append `exact_node` so corners are
        // never cut across obstacles, cliffs, avoid zones, or closed doors.
        if reached_goal
            && let Some(goal_local) = goal_snap
            && let Some(&last_node) = pulled.last()
            && (last_node.x - goal_local.x).hypot(last_node.y - goal_local.y) <= self.spacing * 1.5
            && let Some(exact_node) = self.sample_continuous_point(
                goal_local.x,
                goal_local.y,
                last_node.z,
                last_node.key.layer,
            )
            && self.is_direct_walkable_chord(last_node, exact_node)
        {
            let can_replace_last = pulled.len() < 2
                || self.is_direct_walkable_chord(pulled[pulled.len() - 2], exact_node);
            if can_replace_last {
                if let Some(last_mut) = pulled.last_mut() {
                    *last_mut = exact_node;
                }
            } else if (last_node.x - exact_node.x).hypot(last_node.y - exact_node.y) > 0.05 {
                pulled.push(exact_node);
            }
        }

        let mut waypoints: Vec<WorldPosition> = pulled
            .into_iter()
            .map(|n| outdoor_world_position(self.anchor, n.pos()))
            .collect();

        // Drop the redundant starting foot waypoint when another waypoint follows so `follow-path`
        // starts moving immediately toward the first corner — unless we snapped downhill off a
        // steep slope, in which case `waypoints[0]` is the required escape target.
        if !options.keep_start_waypoint
            && waypoints.len() > 1
            && waypoints[0].distance_to(&from) <= 0.5
        {
            waypoints.remove(0);
        }

        if waypoints.len() > MAX_PATH_WAYPOINTS {
            waypoints = downsample_waypoints(&waypoints, &[]).0;
        }

        let total_distance = polyline_distance_from(from, &waypoints);
        let reachable = reachable_flag
            && (!waypoints.is_empty()
                || (reached_goal
                    && from.distance_to(&outdoor_world_position(
                        self.anchor,
                        goal_snap.unwrap_or_else(Vector3::zero),
                    )) <= 0.5));
        let failure_reason = if reachable {
            None
        } else if blocked_by_door.is_some() {
            Some(OutdoorPathFailureReason::BlockedByDoor)
        } else {
            Some(
                options
                    .failure_reason_if_unreachable
                    .unwrap_or(OutdoorPathFailureReason::GoalUnreachable),
            )
        };

        OutdoorPathResult {
            reachable,
            reached_goal,
            waypoints,
            total_distance,
            macro_remaining_distance: options.macro_remaining_distance,
            blocked_by_door,
            failure_reason,
        }
    }

    fn solve_far_field_leg(
        &mut self,
        request: &OutdoorPathRequest<'_>,
        endpoints: FarFieldEndpoints,
    ) -> FarFieldOutcome {
        let spacing = self.spacing;
        let start_node = endpoints.start_node;
        let progressed = |steps: &[OutdoorStep]| {
            steps.last().is_some_and(|last| {
                (last.node.x - start_node.x).hypot(last.node.y - start_node.y) >= spacing
            })
        };

        // Far-field native-24m triangle-dual macro corridor over `StaticTerrainSource`.
        if let Some(macro_source) = request.macro_terrain {
            let mut graph =
                MacroTerrainGraph::new(self.scene, macro_source, self.min_slope_normal_z);
            let macro_corridor = match graph
                .solve_corridor(endpoints.macro_start_global, endpoints.to_global)
            {
                MacroCorridorOutcome::Found(corridor) => corridor,
                MacroCorridorOutcome::StartUnwalkable => {
                    return FarFieldOutcome::Failed(OutdoorPathFailureReason::StartUnwalkable);
                }
                MacroCorridorOutcome::GoalUnwalkable => {
                    return FarFieldOutcome::Failed(OutdoorPathFailureReason::GoalUnwalkable);
                }
                MacroCorridorOutcome::NodeBudgetExceeded => {
                    return FarFieldOutcome::Failed(OutdoorPathFailureReason::NodeBudgetExceeded);
                }
                MacroCorridorOutcome::GoalUnreachable => {
                    return FarFieldOutcome::Failed(OutdoorPathFailureReason::GoalUnreachable);
                }
            };
            if let Some((carrot_node, remaining_dist)) =
                self.pick_resident_carrot_from_macro(&macro_corridor, endpoints.to_is_resident)
            {
                let leg = self.run_astar(start_node, NearGoalTarget::Node(carrot_node));
                if let Some(steps) = leg.full_path {
                    return FarFieldOutcome::Solved(self.finalize_steps(
                        request.from,
                        endpoints.from_local,
                        None,
                        &steps,
                        FinalizeOptions {
                            reachable_if_clear: true,
                            reached_goal_if_clear: false,
                            keep_start_waypoint: endpoints.escaped_steep_start,
                            macro_remaining_distance: Some(remaining_dist),
                            failure_reason_if_unreachable: None,
                        },
                    ));
                }
                if let Some(steps) = leg.partial_path
                    && progressed(&steps)
                {
                    let last = steps.last().expect("progressed guarantees non-empty steps");
                    let extra = (last.node.x - carrot_node.x).hypot(last.node.y - carrot_node.y);
                    return FarFieldOutcome::Solved(self.finalize_steps(
                        request.from,
                        endpoints.from_local,
                        None,
                        &steps,
                        FinalizeOptions {
                            reachable_if_clear: true,
                            reached_goal_if_clear: false,
                            keep_start_waypoint: endpoints.escaped_steep_start,
                            macro_remaining_distance: Some(remaining_dist + extra),
                            failure_reason_if_unreachable: None,
                        },
                    ));
                }
                if leg.budget_exceeded {
                    return FarFieldOutcome::Failed(OutdoorPathFailureReason::NodeBudgetExceeded);
                }
                return FarFieldOutcome::Failed(OutdoorPathFailureReason::GoalUnreachable);
            }
            return if endpoints.to_is_resident {
                FarFieldOutcome::StayedResident
            } else {
                FarFieldOutcome::Failed(OutdoorPathFailureReason::GoalUnreachable)
            };
        }

        // Graceful resident-boundary fallback when `macro_terrain` is unmounted and `to` lies
        // outside the resident collision window.
        if !endpoints.to_is_resident
            && let Some(carrot_node) =
                self.pick_greedy_resident_carrot(endpoints.from_local, endpoints.to_local)
        {
            let leg = self.run_astar(start_node, NearGoalTarget::Node(carrot_node));
            if let Some(steps) = leg.full_path.or(leg.partial_path)
                && progressed(&steps)
            {
                return FarFieldOutcome::Solved(self.finalize_steps(
                    request.from,
                    endpoints.from_local,
                    None,
                    &steps,
                    FinalizeOptions {
                        reachable_if_clear: true,
                        reached_goal_if_clear: false,
                        keep_start_waypoint: endpoints.escaped_steep_start,
                        macro_remaining_distance: None,
                        failure_reason_if_unreachable: None,
                    },
                ));
            }
            if leg.budget_exceeded {
                return FarFieldOutcome::Failed(OutdoorPathFailureReason::NodeBudgetExceeded);
            }
        }

        if endpoints.to_is_resident {
            FarFieldOutcome::StayedResident
        } else {
            FarFieldOutcome::Failed(OutdoorPathFailureReason::GoalUnreachable)
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct FarFieldEndpoints {
    from_local: Vector3,
    to_local: Vector3,
    to_global: Vector3,
    macro_start_global: Vector3,
    start_node: OutdoorNode,
    to_is_resident: bool,
    escaped_steep_start: bool,
}

#[derive(Debug, Clone, Copy)]
struct FinalizeOptions {
    reachable_if_clear: bool,
    reached_goal_if_clear: bool,
    keep_start_waypoint: bool,
    macro_remaining_distance: Option<f32>,
    failure_reason_if_unreachable: Option<OutdoorPathFailureReason>,
}

#[derive(Debug, Clone, Copy)]
struct OutdoorStep {
    node: OutdoorNode,
    crossed_door: Option<Guid>,
}

fn outdoor_world_position(anchor: Guid, coords: Vector3) -> WorldPosition {
    WorldPosition {
        landblock_id: anchor,
        coords,
        rotation: Quaternion::identity(),
    }
    .normalize_outdoor_landblock_frame()
    .unwrap_or(WorldPosition {
        landblock_id: anchor,
        coords,
        rotation: Quaternion::identity(),
    })
}

fn polyline_length_2d(points: &[Vector3]) -> f32 {
    points
        .windows(2)
        .map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y))
        .sum()
}

fn unreachable_result(reason: OutdoorPathFailureReason) -> OutdoorPathResult {
    OutdoorPathResult {
        reachable: false,
        reached_goal: false,
        waypoints: Vec::new(),
        total_distance: 0.0,
        macro_remaining_distance: None,
        blocked_by_door: None,
        failure_reason: Some(reason),
    }
}

impl CollisionScene {
    /// Computes a collision-free, receding-horizon outdoor path from `request.from` to
    /// `request.to` (anywhere from 10m to 8km away).
    ///
    /// If the primary pass fails due to a pinched start or narrow town archway under wider
    /// clearance/spacing, retries once at tighter narrow-passage dimensions (`0.35m` clearance,
    /// and `1.0m` spacing when the primary near-field search exhausted in a small pocket) so
    /// tight market stalls and courtyard gates still route cleanly without slowing open terrain.
    ///
    /// Returns `None` only when `request.from` is not in a resident outdoor landblock.
    pub fn find_outdoor_path(&self, request: &OutdoorPathRequest<'_>) -> Option<OutdoorPathResult> {
        let (primary, primary_expansions) = self.find_outdoor_path_once(request)?;
        if primary.reachable
            || primary.blocked_by_door.is_some()
            || matches!(
                primary.failure_reason,
                Some(
                    OutdoorPathFailureReason::GoalUnwalkable
                        | OutdoorPathFailureReason::NodeBudgetExceeded
                )
            )
        {
            return Some(primary);
        }

        let mut best = primary;
        let mut last_expansions = primary_expansions;
        let mut narrowed = request.clone();

        if request.clearance_radius > NARROW_FALLBACK_CLEARANCE_RADIUS_M {
            narrowed.clearance_radius = NARROW_FALLBACK_CLEARANCE_RADIUS_M;
            if let Some((retry, expansions)) = self.find_outdoor_path_once(&narrowed) {
                if retry.reachable || retry.blocked_by_door.is_some() {
                    return Some(retry);
                }
                if best.failure_reason == Some(OutdoorPathFailureReason::StartUnwalkable)
                    && retry.failure_reason != Some(OutdoorPathFailureReason::StartUnwalkable)
                {
                    best = retry;
                }
                last_expansions = expansions;
            }
        }

        if request.spacing > NARROW_FALLBACK_SPACING_M
            && last_expansions <= NARROW_SPACING_RETRY_MAX_EXPANSIONS
        {
            narrowed.spacing = NARROW_FALLBACK_SPACING_M;
            if let Some((retry, _)) = self.find_outdoor_path_once(&narrowed) {
                if retry.reachable || retry.blocked_by_door.is_some() {
                    return Some(retry);
                }
                if best.failure_reason == Some(OutdoorPathFailureReason::StartUnwalkable)
                    && retry.failure_reason != Some(OutdoorPathFailureReason::StartUnwalkable)
                {
                    best = retry;
                }
            }
        }

        Some(best)
    }

    fn find_outdoor_path_once(
        &self,
        request: &OutdoorPathRequest<'_>,
    ) -> Option<(OutdoorPathResult, usize)> {
        let mut solver = NearSolver::new(self, request)?;
        let from_global = request.from.global_coords();
        let to_global = request.to.global_coords();
        let from_local = solver.global_to_anchor(from_global);
        let to_local = solver.global_to_anchor(to_global);
        let arrival_radius = if request.arrival_radius.is_finite() {
            request
                .arrival_radius
                .clamp(0.0, OutdoorPathRequest::MAX_ARRIVAL_RADIUS_M)
        } else {
            0.0
        };

        let planar_dist = (to_global.x - from_global.x).hypot(to_global.y - from_global.y);
        if planar_dist > OutdoorPathRequest::MAX_MACRO_RANGE_M {
            return Some((
                unreachable_result(OutdoorPathFailureReason::GoalUnreachable),
                0,
            ));
        }

        // Allow starting inside an avoid zone or on a steep slope so the solver can route cleanly
        // onto walkable ground (downhill along the surface normal when on an unwalkable slope).
        let Some((start_node, escaped_steep_start)) = solver.snap_start_endpoint(from_local) else {
            return Some((
                unreachable_result(OutdoorPathFailureReason::StartUnwalkable),
                0,
            ));
        };
        let macro_start_global = if escaped_steep_start {
            start_node.pos() + solver.anchor_origin_global
        } else {
            from_global
        };

        let to_is_resident = solver.is_resident_interior(to_local, 0.0);
        let goal_elevated = to_is_resident && solver.is_elevated_above_terrain(to_local);
        let start_matches_goal_elevation =
            !goal_elevated || (start_node.z - to_local.z).abs() <= ELEVATED_ENDPOINT_MAX_Z_DELTA_M;

        // Already standing at the destination (or within `arrival_radius` outside avoid zones and
        // on the open side of any closed doors).
        let already_at_goal = !escaped_steep_start
            && to_is_resident
            && start_matches_goal_elevation
            && (planar_dist <= 0.5
                || (arrival_radius > 0.0
                    && planar_dist <= arrival_radius
                    && !solver.is_inside_avoid_zone(start_node.x, start_node.y)
                    && solver
                        .blocking_door_on_segment(start_node.pos(), to_local)
                        .is_none()));
        if already_at_goal {
            return Some((
                OutdoorPathResult {
                    reachable: true,
                    reached_goal: true,
                    waypoints: vec![outdoor_world_position(solver.anchor, start_node.pos())],
                    total_distance: 0.0,
                    macro_remaining_distance: None,
                    blocked_by_door: None,
                    failure_reason: None,
                },
                0,
            ));
        }

        // 1. Direct near-field solve when `to` is inside the resident collision window.
        let mut near_goal_unwalkable = false;
        let mut near_failure: Option<OutdoorPathFailureReason> = None;
        let mut near_partial: Option<Vec<OutdoorStep>> = None;
        let mut near_expansions = 0usize;
        if to_is_resident {
            let near_target = if arrival_radius > 0.0 {
                solver
                    .has_reachable_ring_candidate(to_local, arrival_radius, goal_elevated)
                    .then_some(NearGoalTarget::Ring {
                        center: to_local,
                        radius: arrival_radius,
                        elevated: goal_elevated,
                    })
            } else {
                solver
                    .snap_endpoint(to_local, false)
                    .map(NearGoalTarget::Node)
            };
            if let Some(target) = near_target {
                let near = solver.run_astar(start_node, target);
                near_expansions = near.expansions;
                if let Some(steps) = near.full_path {
                    let exact_goal_local =
                        matches!(target, NearGoalTarget::Node(_)).then_some(to_local);
                    return Some((
                        solver.finalize_steps(
                            request.from,
                            from_local,
                            exact_goal_local,
                            &steps,
                            FinalizeOptions {
                                reachable_if_clear: true,
                                reached_goal_if_clear: true,
                                keep_start_waypoint: escaped_steep_start,
                                macro_remaining_distance: None,
                                failure_reason_if_unreachable: None,
                            },
                        ),
                        near_expansions,
                    ));
                }
                let start_pinched = !near.budget_exceeded
                    && near.expansions <= START_PINCH_MAX_EXPANSIONS
                    && near.partial_path.as_ref().is_none_or(|steps| {
                        steps.last().is_none_or(|last| {
                            (last.node.x - start_node.x).hypot(last.node.y - start_node.y)
                                <= solver.spacing * 2.0
                        })
                    });
                near_failure = Some(if near.budget_exceeded {
                    OutdoorPathFailureReason::NodeBudgetExceeded
                } else if start_pinched {
                    OutdoorPathFailureReason::StartUnwalkable
                } else {
                    OutdoorPathFailureReason::GoalUnreachable
                });
                near_partial = near.partial_path;
            } else {
                near_goal_unwalkable = true;
            }
            // Fall through: a peninsula/fjord/ridge cul-de-sac may require detouring outside the
            // resident window before circling back to `to`.
        }

        // 2. Far-field native-24m macro corridor or resident-boundary fallback.
        let far_failure = match solver.solve_far_field_leg(
            request,
            FarFieldEndpoints {
                from_local,
                to_local,
                to_global,
                macro_start_global,
                start_node,
                to_is_resident,
                escaped_steep_start,
            },
        ) {
            FarFieldOutcome::Solved(result) => return Some((result, near_expansions)),
            FarFieldOutcome::StayedResident => None,
            FarFieldOutcome::Failed(reason) => Some(reason),
        };

        if to_is_resident {
            if near_goal_unwalkable {
                return Some((
                    unreachable_result(OutdoorPathFailureReason::GoalUnwalkable),
                    near_expansions,
                ));
            }
            let reason = if request.macro_terrain.is_some()
                && far_failure == Some(OutdoorPathFailureReason::GoalUnreachable)
                && near_failure != Some(OutdoorPathFailureReason::StartUnwalkable)
            {
                // Bidirectional macro search proved globally disconnected, superseding near-field's
                // local 8k-node expansion cap on open mainland approaches.
                OutdoorPathFailureReason::GoalUnreachable
            } else if near_failure == Some(OutdoorPathFailureReason::NodeBudgetExceeded)
                || far_failure == Some(OutdoorPathFailureReason::NodeBudgetExceeded)
            {
                OutdoorPathFailureReason::NodeBudgetExceeded
            } else {
                near_failure
                    .or(far_failure)
                    .unwrap_or(OutdoorPathFailureReason::GoalUnreachable)
            };

            // Surface the closest reachable frontier path in `waypoints` when near-field A* made
            // meaningful progress toward `to` (e.g. walking up to a cliff pinch before jumping).
            if let Some(steps) = near_partial
                && let Some(last) = steps.last()
            {
                let start_to_goal = (to_local.x - start_node.x).hypot(to_local.y - start_node.y);
                let last_to_goal = (to_local.x - last.node.x).hypot(to_local.y - last.node.y);
                let moved = (last.node.x - start_node.x).hypot(last.node.y - start_node.y);
                if moved >= solver.spacing && (start_to_goal - last_to_goal) >= solver.spacing * 0.5
                {
                    return Some((
                        solver.finalize_steps(
                            request.from,
                            from_local,
                            None,
                            &steps,
                            FinalizeOptions {
                                reachable_if_clear: false,
                                reached_goal_if_clear: false,
                                keep_start_waypoint: escaped_steep_start,
                                macro_remaining_distance: None,
                                failure_reason_if_unreachable: Some(reason),
                            },
                        ),
                        near_expansions,
                    ));
                }
            }
            return Some((unreachable_result(reason), near_expansions));
        }

        Some((
            unreachable_result(far_failure.unwrap_or(OutdoorPathFailureReason::GoalUnreachable)),
            near_expansions,
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use anyhow::Result;
    use holtburger_common::{Guid, Quaternion, Vector3, position::WorldPosition};
    use holtburger_content::{
        ColliderScale, CollisionCylinder, CollisionShape, LandblockColliders,
        LandblockCollisionAsset, LandblockPlacement, PlacedCollider, StaticColliderPlacement,
        TerrainCellDiagonals, TerrainCollisionGrid, TerrainCollisionSurface,
    };

    use super::super::door_obstacle::segment_point_distance_2d_sq;
    use super::*;
    use crate::RETAIL_WALKABLE_NORMAL_Z;

    fn outdoor_pos(lb_x: u8, lb_y: u8, x: f32, y: f32, z: f32) -> WorldPosition {
        WorldPosition {
            landblock_id: Guid(((lb_x as u32) << 24) | ((lb_y as u32) << 16) | 0xffff),
            coords: Vector3::new(x, y, z),
            rotation: Quaternion::identity(),
        }
        .normalize_outdoor_landblock_frame()
        .unwrap()
    }

    fn flat_terrain_surface(owner: u32, z: f32) -> TerrainCollisionSurface {
        let heights = vec![z; 81];
        let samples = vec![0_u16; 81];
        let diagonals = TerrainCellDiagonals::for_landblock(owner);
        TerrainCollisionSurface::from_grid(TerrainCollisionGrid {
            grid_size: 9,
            tile_size: 24.0,
            heights: &heights,
            terrain_samples: &samples,
            cell_diagonals: &diagonals,
        })
        .unwrap()
    }

    fn tree_trunk(x: f32, y: f32, radius: f32, height: f32) -> PlacedCollider {
        PlacedCollider::new(
            Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                low_point: Vector3::zero(),
                radius,
                height,
            })),
            LandblockPlacement {
                origin: Vector3::new(x, y, 0.0),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
        )
        .unwrap()
    }

    #[test]
    fn outdoor_path_sweeps_around_narrow_tree_trunk_between_grid_samples() {
        // Place a 0.5m-radius tree trunk at (51.0, 50.0) — dead-center between 2.0m grid columns
        // x=50 and x=52! Point-sampled grids miss this trunk; 3D sphere-swept outdoor-path must
        // detour cleanly around it without string-pulling through the trunk.
        let owner = Guid(0x5050_ffff);
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: flat_terrain_surface(owner.0, 0.0),
            static_geometry: LandblockColliders::new(
                vec![tree_trunk(51.0, 50.0, 0.5, 6.0)],
                vec![],
            ),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let res = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x50, 40.0, 50.0, 0.0),
                to: outdoor_pos(0x50, 0x50, 62.0, 50.0, 0.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();

        assert!(
            res.reachable && res.reached_goal,
            "expected reachable path around trunk: {res:?}"
        );
        assert!(
            res.waypoints.len() >= 2,
            "path must detour around tree trunk instead of drawing a straight chord through it: {res:?}"
        );
        // Verify every polyline segment clears the trunk center (51.0, 50.0) by > 0.5 + 0.55 = 1.05m.
        let mut prev = outdoor_pos(0x50, 0x50, 40.0, 50.0, 0.0).global_coords();
        let trunk_global = outdoor_pos(0x50, 0x50, 51.0, 50.0, 0.0).global_coords();
        for wp in &res.waypoints {
            let next = wp.global_coords();
            let dist = segment_point_distance_2d_sq(
                prev.x,
                prev.y,
                next.x,
                next.y,
                trunk_global.x,
                trunk_global.y,
            )
            .sqrt();
            assert!(
                dist >= 1.0,
                "segment {prev:?} -> {next:?} clipped tree trunk (dist={dist:.2}m)"
            );
            prev = next;
        }
    }

    #[test]
    fn outdoor_path_honors_avoid_zones_and_allows_escaping_from_inside() {
        let owner = Guid(0x5050_ffff);
        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: flat_terrain_surface(owner.0, 0.0),
            static_geometry: LandblockColliders::new(vec![], vec![]),
        };
        let mut scene = CollisionScene::new();
        scene.insert(asset).unwrap();

        let hazard = OutdoorAvoidZone {
            position: outdoor_pos(0x50, 0x50, 60.0, 50.0, 0.0),
            radius: 8.0,
        };
        let detour = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x50, 40.0, 50.0, 0.0),
                to: outdoor_pos(0x50, 0x50, 80.0, 50.0, 0.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[hazard],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(detour.reachable && detour.reached_goal);
        assert!(
            detour.waypoints.len() >= 2,
            "must bend around avoid zone: {detour:?}"
        );

        // Starting right inside the hazard zone and heading away must still succeed.
        let escape = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x50, 58.0, 50.0, 0.0),
                to: outdoor_pos(0x50, 0x50, 36.0, 50.0, 0.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[hazard],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            escape.reachable && escape.reached_goal,
            "escaping out of an avoid zone must succeed: {escape:?}"
        );
    }

    struct MapTerrainSource {
        surfaces: HashMap<u32, TerrainCollisionSurface>,
    }

    impl StaticTerrainSource for MapTerrainSource {
        fn load_terrain_surface(&self, owner: u32) -> Result<Option<TerrainCollisionSurface>> {
            Ok(self.surfaces.get(&owner).cloned())
        }
    }

    #[test]
    fn outdoor_path_macro_routes_through_narrow_24m_cliff_pass_without_aliasing() {
        // Build a 3-landblock N-S strip (lb_y = 0x50, 0x51, 0x52; lb_x = 0x50):
        // - Start in 0x5052 (north plateau, z=100) — ONLY 0x5052 is resident in CollisionScene!
        // - 0x5051 has a sheer cliff wall across row 3..=4 (z drops 100 -> 0 in 1 cell!) EXCEPT
        //   a single narrow 24m ramp pass at col = 6 (where 48m sampling aliases right over the
        //   cliff or seals the pass!).
        // - Goal is in 0x5050 (south lowlands, z=0, outside resident window).
        let north_lb = 0x5052_ffff_u32;
        let mid_lb = 0x5051_ffff_u32;
        let south_lb = 0x5050_ffff_u32;

        let mut mid_heights = vec![0.0_f32; 81];
        for r in 0..9usize {
            for c in 0..9usize {
                let z = if c == 6 || c == 7 {
                    // Gentle 24m ramp pass down the east side (12.5m per 24m cell -> walkable!).
                    (r as f32) * 12.5
                } else if r >= 5 {
                    100.0
                } else {
                    0.0
                };
                mid_heights[r * 9 + c] = z;
            }
        }
        let samples = vec![0_u16; 81];
        let diagonals = TerrainCellDiagonals::for_landblock(mid_lb);
        let mid_surface = TerrainCollisionSurface::from_grid(TerrainCollisionGrid {
            grid_size: 9,
            tile_size: 24.0,
            heights: &mid_heights,
            terrain_samples: &samples,
            cell_diagonals: &diagonals,
        })
        .unwrap();

        let north_surface = flat_terrain_surface(north_lb, 100.0);
        let south_surface = flat_terrain_surface(south_lb, 0.0);

        let mut surfaces = HashMap::new();
        surfaces.insert(north_lb, north_surface.clone());
        surfaces.insert(mid_lb, mid_surface);
        surfaces.insert(south_lb, south_surface);
        let source = MapTerrainSource { surfaces };

        // Only the starting north landblock is resident!
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: north_lb,
                terrain: north_surface,
                static_geometry: LandblockColliders::new(vec![], vec![]),
            })
            .unwrap();

        let res = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x52, 48.0, 96.0, 100.0),
                to: outdoor_pos(0x50, 0x50, 48.0, 96.0, 0.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: Some(&source),
            })
            .unwrap();

        assert!(
            res.reachable,
            "macro receding-horizon path should be reachable: {res:?}"
        );
        assert!(
            !res.reached_goal,
            "goal is outside resident window -> reached_goal must be false"
        );
        assert!(res.macro_remaining_distance.is_some_and(|d| d > 150.0));
        // The frontier carrot must head EAST toward the narrow col=6 pass (x > 110m), NOT
        // straight south at x=48m over the sheer 100m cliff!
        let last = res.waypoints.last().unwrap();
        assert!(
            last.coords.x > 110.0,
            "receding-horizon carrot must steer east toward the 24m cliff pass, got {last:?}"
        );
    }

    #[test]
    fn outdoor_path_routes_around_open_yard_door_and_reports_blocked_walled_fortress_gate() {
        let owner = Guid(0x5050_ffff);
        let gate_guid = Guid(0x8000_2020);
        let gate = PathDoorObstacle {
            guid: gate_guid,
            position: outdoor_pos(0x50, 0x50, 50.0, 50.0, 0.0),
            radius: 1.35,
            height: 4.0,
            bounds: Some((
                owner,
                Vector3::new(47.8, 49.8, 0.0),
                Vector3::new(52.2, 50.2, 4.0),
            )),
        };

        // 1. Open yard: single-pass A* routes cleanly around the closed 4.4m door without
        //    string-pulling through it.
        let mut open_scene = CollisionScene::new();
        open_scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain_surface(owner.0, 0.0),
                static_geometry: LandblockColliders::new(vec![], vec![]),
            })
            .unwrap();
        let detour = open_scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x50, 50.0, 40.0, 0.0),
                to: outdoor_pos(0x50, 0x50, 50.0, 60.0, 0.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[gate],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            detour.reachable && detour.reached_goal && detour.blocked_by_door.is_none(),
            "open yard should route around closed door: {detour:?}"
        );
        assert!(detour.waypoints.len() >= 2);

        // 2. Walled fortress courtyard enclosing [44..56] x [50..62] with only the south gate at
        //    (50, 50) open in static walls -> closed gate blocks entry and returns approach prefix.
        let mut walls = Vec::new();
        // South flanking walls at y = 50 leaving gap x in (47.5, 52.5) for the closed gate.
        for x in [44.0, 45.5, 47.0, 53.0, 54.5, 56.0] {
            walls.push(tree_trunk(x, 50.0, 1.0, 6.0));
        }
        // West and east walls at x = 44 and x = 56 along y = 52..62.
        for y in [52.0, 54.0, 56.0, 58.0, 60.0, 62.0] {
            walls.push(tree_trunk(44.0, y, 1.0, 6.0));
            walls.push(tree_trunk(56.0, y, 1.0, 6.0));
        }
        // North wall at y = 62 along x = 46..54.
        for x in [46.0, 48.0, 50.0, 52.0, 54.0] {
            walls.push(tree_trunk(x, 62.0, 1.0, 6.0));
        }
        let mut fort_scene = CollisionScene::new();
        fort_scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain_surface(owner.0, 0.0),
                static_geometry: LandblockColliders::new(walls, vec![]),
            })
            .unwrap();

        let blocked = fort_scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x50, 50.0, 40.0, 0.0),
                to: outdoor_pos(0x50, 0x50, 50.0, 56.0, 0.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[gate],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            !blocked.reachable
                && !blocked.reached_goal
                && blocked.blocked_by_door == Some(gate_guid)
                && blocked.failure_reason == Some(OutdoorPathFailureReason::BlockedByDoor),
            "walled keep closed gate must report blocked_by_door: {blocked:?}"
        );
        let last = blocked
            .waypoints
            .last()
            .expect("approach from 10m away should return approach prefix");
        assert!(
            last.coords.y <= 48.35,
            "approach prefix should stop >= 1.5m south of gate leaf face (49.8), got {last:?}"
        );

        // 3. Standing right in front of the closed gate and walking away back south succeeds.
        let escape = fort_scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x50, 50.0, 49.5, 0.0),
                to: outdoor_pos(0x50, 0x50, 50.0, 40.0, 0.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[gate],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            escape.reachable && escape.reached_goal && escape.blocked_by_door.is_none(),
            "walking away from closed outdoor gate must succeed: {escape:?}"
        );
    }

    #[test]
    fn outdoor_path_keeps_string_pulled_chords_clear_of_steep_cliff_diagonal() {
        let owner = Guid(0x5050_ffff);
        // Raise a sharp cliff bastion at gx in 2..=4, gy in 4..=5 so cell diagonals around (72, 96)
        // form steep (< RETAIL_WALKABLE_NORMAL_Z) cliff faces adjacent to flat walkable terrain.
        let mut heights = vec![0.0_f32; 81];
        for gy in 4..=5usize {
            for gx in 2..=4usize {
                heights[gy * 9 + gx] = 36.0;
            }
        }
        let samples = vec![0_u16; 81];
        let diagonals = TerrainCellDiagonals::for_landblock(owner.0);
        let terrain = TerrainCollisionSurface::from_grid(TerrainCollisionGrid {
            grid_size: 9,
            tile_size: 24.0,
            heights: &heights,
            terrain_samples: &samples,
            cell_diagonals: &diagonals,
        })
        .unwrap();

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain,
                static_geometry: LandblockColliders::new(vec![], vec![]),
            })
            .unwrap();

        let from = outdoor_pos(0x50, 0x50, 30.0, 60.0, 0.0);
        let to = outdoor_pos(0x50, 0x50, 126.0, 156.0, 0.0);
        let res = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from,
                to,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "path around cliff bastion should be reachable: {res:?}"
        );

        // Verify every string-pulled chord keeps >= 1.0m perpendicular clearance from steep faces.
        let mut pts = Vec::with_capacity(res.waypoints.len() + 1);
        pts.push(from.coords);
        for wp in &res.waypoints {
            pts.push(wp.coords);
        }
        for pair in pts.windows(2) {
            let dx = pair[1].x - pair[0].x;
            let dy = pair[1].y - pair[0].y;
            let len = dx.hypot(dy);
            if len <= 1e-3 {
                continue;
            }
            let px = -dy / len;
            let py = dx / len;
            let steps = (len / 0.5).ceil().max(1.0) as usize;
            for i in 0..=steps {
                let t = (i as f32) / (steps as f32);
                let sx = pair[0].x + dx * t;
                let sy = pair[0].y + dy * t;
                for off in [-1.0_f32, 0.0, 1.0] {
                    let s = scene
                        .sample_outdoor_terrain_point(
                            owner,
                            Vector3::new(sx + off * px, sy + off * py, 0.0),
                        )
                        .expect("sample within landblock");
                    assert!(
                        s.normal.z >= RETAIL_WALKABLE_NORMAL_Z,
                        "chord grazed steep face (nz={:.3}) at ({:.1}, {:.1}) off={off}",
                        s.normal.z,
                        sx,
                        sy
                    );
                }
            }
        }
    }

    #[test]
    fn outdoor_path_snaps_steep_start_downhill_along_surface_normal() {
        let owner = Guid(0x5050_ffff);
        // Flat plateau (z=36) on gy >= 4, flat floor (z=0) on gy <= 3; cell row 3 (y in [72, 96])
        // is a steep south-facing wall whose downhill direction is -Y. Standing near the upper
        // lip (y = 92) puts the uphill plateau only 4m north vs flat ground 20m south — create a
        // diagonal split cell at (col=3, row=3) where the steep triangle sits 4m from the uphill
        // plateau and ~6m downhill from a flat triangle so Euclidean snap would go uphill while
        // downhill snap must descend along normal.xy.
        let mut heights = vec![0.0_f32; 81];
        for gy in 4..9usize {
            for gx in 0..=3usize {
                heights[gy * 9 + gx] = 36.0;
            }
        }
        let samples = vec![0_u16; 81];
        let diagonals = TerrainCellDiagonals::for_landblock(owner.0);
        let terrain = TerrainCollisionSurface::from_grid(TerrainCollisionGrid {
            grid_size: 9,
            tile_size: 24.0,
            heights: &heights,
            terrain_samples: &samples,
            cell_diagonals: &diagonals,
        })
        .unwrap();

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain,
                static_geometry: LandblockColliders::new(vec![], vec![]),
            })
            .unwrap();

        // Pick a point on the steep triangle in cell (col=3, row=3) where `from` is closer to the
        // uphill plateau (x=72 / y=96) than to the downhill flat triangle, and verify `wp[0]`
        // escapes downhill along `normal.xy` onto walkable ground.
        let start_xy = Vector3::new(76.0, 92.0, 0.0);
        let start_t = scene
            .sample_outdoor_terrain_point(owner, start_xy)
            .expect("steep start sample");
        assert!(
            start_t.normal.z < RETAIL_WALKABLE_NORMAL_Z,
            "fixture start must sit on an unwalkable slope, got nz={:.3}",
            start_t.normal.z
        );

        let from = outdoor_pos(0x50, 0x50, start_xy.x, start_xy.y, start_t.z);
        let to = outdoor_pos(0x50, 0x50, 140.0, 40.0, 0.0);
        let res = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from,
                to,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "escape path should succeed: {res:?}"
        );
        let wp0 = res.waypoints[0];
        let wp0_t = scene
            .sample_outdoor_terrain_point(owner, wp0.coords)
            .expect("wp0 terrain sample");
        assert!(
            wp0_t.normal.z >= RETAIL_WALKABLE_NORMAL_Z,
            "wp0 must land on walkable ground, got nz={:.3}",
            wp0_t.normal.z
        );
        assert!(
            wp0.coords.z <= start_t.z + 0.35,
            "wp0 must descend off the steep face rather than climb uphill: from_z={:.2}, wp0={wp0:?}",
            start_t.z
        );
        let vx = wp0.coords.x - from.coords.x;
        let vy = wp0.coords.y - from.coords.y;
        let dot_down = vx * start_t.normal.x + vy * start_t.normal.y;
        assert!(
            dot_down > 0.0,
            "wp0 must move downhill along surface normal ({:?}), got delta=({vx:.2}, {vy:.2})",
            start_t.normal
        );
    }

    #[test]
    fn outdoor_path_macro_traverses_single_triangle_mountain_ledge_at_retail_slope() {
        // Resident landblock 0x5050 (flat), macro-only landblock 0x504f immediately south.
        // Build a sheer east-west ridge across row 4 of 0x504f where NO 24m cell has BOTH
        // triangles walkable, yet a continuous chain of single walkable triangles snakes through
        // the ridge at col=4 so only a triangle-dual macro graph can traverse it.
        let north_owner = 0x5050_ffff_u32;
        let south_owner = 0x504f_ffff_u32;
        let north_terrain = flat_terrain_surface(north_owner, 0.0);

        let diagonals = TerrainCellDiagonals::for_landblock(south_owner);
        // Find an adjacent pair `(pass_col, pass_row)` and `(pass_col + 1, pass_row)` that both
        // use the SW-NE diagonal split. Raising `gy = pass_row + 1` for `gx <= pass_col` and
        // `gy = pass_row` for `gx >= pass_col + 2` makes EVERY 24m cell along `pass_row` contain
        // at least one steep triangle (`min_nz < RETAIL_WALKABLE_NORMAL_Z`), yet leaves an exact
        // edge-connected two-triangle mountain ledge:
        //   `(pass_col, pass_row, tri 0 [SW,SE,NE])` (flat, South+East)
        //   <-> `(pass_col + 1, pass_row, tri 1 [SW,NE,NW])` (flat, West+North).
        let (pass_col, pass_row) = (2..6usize)
            .flat_map(|r| (1..6usize).map(move |c| (c, r)))
            .find(|&(c, r)| {
                diagonals.uses_southwest_to_northeast_cut(c, r)
                    && diagonals.uses_southwest_to_northeast_cut(c + 1, r)
            })
            .expect("landblock 0x504f must have an adjacent pair of SW-NE split cells");
        let mut heights = vec![0.0_f32; 81];
        for gx in 0..=pass_col {
            heights[(pass_row + 1) * 9 + gx] = 36.0;
        }
        for gx in (pass_col + 2)..9usize {
            heights[pass_row * 9 + gx] = 36.0;
        }
        let samples = vec![0_u16; 81];
        let south_terrain = TerrainCollisionSurface::from_grid(TerrainCollisionGrid {
            grid_size: 9,
            tile_size: 24.0,
            heights: &heights,
            terrain_samples: &samples,
            cell_diagonals: &diagonals,
        })
        .unwrap();

        // Sanity-check that EVERY cell in `pass_row` of `south_terrain` has at least one steep
        // triangle (so a cell-level `min(tri0.nz, tri1.nz)` macro graph would falsely seal the
        // ridge!).
        for col in 0..8usize {
            let cell = &south_terrain.cells[pass_row * 8 + col];
            let min_nz = cell.immersed_triangles[0]
                .normal
                .z
                .min(cell.immersed_triangles[1].normal.z);
            assert!(
                min_nz < RETAIL_WALKABLE_NORMAL_Z,
                "fixture invariant failed: cell ({col}, {pass_row}) had min_nz={min_nz:.3} >= retail threshold"
            );
        }

        struct TwoBlockTerrain {
            north: TerrainCollisionSurface,
            south: TerrainCollisionSurface,
        }
        impl StaticTerrainSource for TwoBlockTerrain {
            fn load_terrain_surface(&self, owner: u32) -> Result<Option<TerrainCollisionSurface>> {
                match owner {
                    0x5050_ffff => Ok(Some(self.north.clone())),
                    0x504f_ffff => Ok(Some(self.south.clone())),
                    _ => Ok(None),
                }
            }
        }

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: north_owner,
                terrain: north_terrain.clone(),
                static_geometry: LandblockColliders::new(vec![], vec![]),
            })
            .unwrap();
        let macro_src = TwoBlockTerrain {
            north: north_terrain,
            south: south_terrain,
        };

        let res = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x50, 96.0, 96.0, 0.0),
                to: outdoor_pos(0x50, 0x4f, 96.0, 36.0, 0.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: Some(&macro_src),
            })
            .unwrap();

        assert!(
            res.reachable && !res.reached_goal,
            "triangle-dual macro graph must find the single-triangle mountain pass: {res:?}"
        );
    }

    #[test]
    fn bare_terrain_chord_does_not_skip_deep_trench_as_low_deck() {
        // Two flat plateaus (z = 40.0) separated by a deep, steep trench across row y = 96m
        // (z = 0.0, slope dz/dy = 40/24 = 1.67 => nz = 0.514 < RETAIL_WALKABLE_NORMAL_Z), with a
        // walkable crossing bridge-land only on the eastern edge (x >= 168m). Because neither
        // plateau is on a static deck (`on_deck == false`), string-pulling must NOT treat the
        // >0.25m elevated chord over the trench as a "low deck" and cut across it.
        let owner = 0x5050_ffff_u32;
        let mut heights = vec![40.0_f32; 81];
        for gx in 0..7usize {
            heights[4 * 9 + gx] = 0.0;
        }
        let samples = vec![0_u16; 81];
        let diagonals = TerrainCellDiagonals::for_landblock(owner);
        let terrain = TerrainCollisionSurface::from_grid(TerrainCollisionGrid {
            grid_size: 9,
            tile_size: 24.0,
            heights: &heights,
            terrain_samples: &samples,
            cell_diagonals: &diagonals,
        })
        .unwrap();

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner,
                terrain,
                static_geometry: LandblockColliders::new(vec![], vec![]),
            })
            .unwrap();

        let from = outdoor_pos(0x50, 0x50, 48.0, 48.0, 40.0);
        let to = outdoor_pos(0x50, 0x50, 48.0, 144.0, 40.0);
        let res = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from,
                to,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();

        assert!(
            res.reachable && res.reached_goal,
            "expected route around trench: {res:?}"
        );
        // Every emitted chord crossing y = 96m must do so via the walkable eastern crossing
        // (x > 130m), never string-pulling straight across the trench at x = 48m.
        let max_x = res
            .waypoints
            .iter()
            .map(|wp| wp.coords.x)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max_x > 130.0,
            "path cut across the bare-terrain trench instead of detouring east: max_x={max_x}, wps={:?}",
            res.waypoints
        );
    }

    #[test]
    fn outdoor_path_reports_structured_failure_reasons_and_partial_frontier_prefix() {
        let owner = 0x5050_ffff_u32;
        // Build two flat plateaus (y <= 96m at z=0 and y >= 120m at z=60) separated by a
        // full-width sheer steep wall across row 4 (y in (96, 120)), with no crossing anywhere.
        let mut heights = vec![0.0_f32; 81];
        for gy in 5..9usize {
            for gx in 0..9usize {
                heights[gy * 9 + gx] = 60.0;
            }
        }
        let samples = vec![0_u16; 81];
        let diagonals = TerrainCellDiagonals::for_landblock(owner);
        let terrain = TerrainCollisionSurface::from_grid(TerrainCollisionGrid {
            grid_size: 9,
            tile_size: 24.0,
            heights: &heights,
            terrain_samples: &samples,
            cell_diagonals: &diagonals,
        })
        .unwrap();

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner,
                terrain,
                static_geometry: LandblockColliders::new(vec![], vec![]),
            })
            .unwrap();

        // 1. Disconnected plateau: reachable=false, failure_reason=GoalUnreachable, AND `waypoints`
        //    contains the closest reachable frontier path walking up to the cliff lip (~y=94..96m).
        let from = outdoor_pos(0x50, 0x50, 96.0, 24.0, 0.0);
        let to = outdoor_pos(0x50, 0x50, 96.0, 150.0, 60.0);
        let disconnected = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from,
                to,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            !disconnected.reachable
                && !disconnected.reached_goal
                && disconnected.failure_reason == Some(OutdoorPathFailureReason::GoalUnreachable),
            "expected GoalUnreachable for split plateau: {disconnected:?}"
        );
        let lip = disconnected
            .waypoints
            .last()
            .expect("expected closest-frontier approach waypoints up to the cliff lip");
        assert!(
            lip.coords.y >= 92.0 && lip.coords.y <= 96.5,
            "frontier waypoint should stop near the cliff lip (~y=96m), got {lip:?}"
        );
        assert!(disconnected.total_distance > 65.0);

        // 2. Starting already at the cliff lip returns GoalUnreachable with empty waypoints.
        let at_lip = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x50, 96.0, 94.0, 0.0),
                to,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            !at_lip.reachable
                && at_lip.failure_reason == Some(OutdoorPathFailureReason::GoalUnreachable)
                && at_lip.waypoints.is_empty(),
            "already at lip should emit empty waypoints: {at_lip:?}"
        );

        // 3. Goal buried inside a wide solid obstacle / avoid zone -> GoalUnwalkable.
        let flat_owner = 0x5150_ffff_u32;
        let mut flat_scene = CollisionScene::new();
        flat_scene
            .insert(LandblockCollisionAsset {
                landblock_id: flat_owner,
                terrain: flat_terrain_surface(flat_owner, 0.0),
                static_geometry: LandblockColliders::new(
                    vec![tree_trunk(100.0, 100.0, 14.0, 6.0)],
                    vec![],
                ),
            })
            .unwrap();
        let goal_blocked = flat_scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x51, 0x50, 40.0, 100.0, 0.0),
                to: outdoor_pos(0x51, 0x50, 100.0, 100.0, 0.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 3.0,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            !goal_blocked.reachable
                && goal_blocked.failure_reason == Some(OutdoorPathFailureReason::GoalUnwalkable)
                && goal_blocked.waypoints.is_empty(),
            "goal buried inside 10m solid obstacle with arrival_radius=3m must report GoalUnwalkable: {goal_blocked:?}"
        );

        // 4. Start buried inside a wide solid obstacle -> StartUnwalkable.
        let start_blocked = flat_scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x51, 0x50, 100.0, 100.0, 0.0),
                to: outdoor_pos(0x51, 0x50, 40.0, 100.0, 0.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            !start_blocked.reachable
                && start_blocked.failure_reason == Some(OutdoorPathFailureReason::StartUnwalkable)
                && start_blocked.waypoints.is_empty(),
            "start buried inside 10m solid obstacle must report StartUnwalkable: {start_blocked:?}"
        );
    }

    #[test]
    fn outdoor_path_arrival_radius_lands_on_approach_side_and_respects_closed_gates() {
        let owner = Guid(0x5050_ffff);
        // Solid 1.8m-radius Standing Stone / boulder at (80, 50) backed by a solid wall at x=82.5
        // so only the western (approach) side of the prop is reachable from x=50.
        let mut colliders = vec![tree_trunk(80.0, 50.0, 1.8, 6.0)];
        for y in [42.0, 44.0, 46.0, 48.0, 50.0, 52.0, 54.0, 56.0, 58.0] {
            colliders.push(tree_trunk(83.0, y, 1.0, 6.0));
        }
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain_surface(owner.0, 0.0),
                static_geometry: LandblockColliders::new(colliders, vec![]),
            })
            .unwrap();

        let to = outdoor_pos(0x50, 0x50, 80.0, 50.0, 0.0);
        let res = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x50, 50.0, 50.0, 0.0),
                to,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 3.0,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            res.reachable && res.reached_goal && res.failure_reason.is_none(),
            "arrival_radius=3.0m should reach the open approach side of the solid prop: {res:?}"
        );
        let last = res.waypoints.last().expect("expected non-empty waypoints");
        let dist_to_prop = (last.coords.x - to.coords.x).hypot(last.coords.y - to.coords.y);
        assert!(
            dist_to_prop <= 3.05 && last.coords.x < 80.0,
            "final waypoint must stop within 3.0m on approach side, got {last:?} (dist={dist_to_prop:.2}m)"
        );

        // Already standing within arrival_radius on the open side succeeds immediately.
        let already = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x50, 77.2, 50.0, 0.0),
                to,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 3.0,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            already.reachable
                && already.reached_goal
                && already.failure_reason.is_none()
                && already.total_distance == 0.0,
            "starting inside arrival_radius should succeed immediately: {already:?}"
        );

        // Closed gate inside a walled enclosure: even if `to` sits just 1.5m behind the gate
        // (inside arrival_radius=3.0m from the outside), A* must NOT falsely "arrive" from
        // outside the closed gate — it must report BlockedByDoor!
        let gate_guid = Guid(0x8000_3030);
        let gate = PathDoorObstacle {
            guid: gate_guid,
            position: outdoor_pos(0x50, 0x50, 50.0, 50.0, 0.0),
            radius: 1.35,
            height: 4.0,
            bounds: Some((
                owner,
                Vector3::new(47.8, 49.8, 0.0),
                Vector3::new(52.2, 50.2, 4.0),
            )),
        };
        let mut walls = Vec::new();
        for x in [44.0, 45.5, 47.0, 53.0, 54.5, 56.0] {
            walls.push(tree_trunk(x, 50.0, 1.0, 6.0));
        }
        for y in [52.0, 54.0, 56.0, 58.0, 60.0] {
            walls.push(tree_trunk(44.0, y, 1.0, 6.0));
            walls.push(tree_trunk(56.0, y, 1.0, 6.0));
        }
        for x in [46.0, 48.0, 50.0, 52.0, 54.0] {
            walls.push(tree_trunk(x, 60.0, 1.0, 6.0));
        }
        let mut fort_scene = CollisionScene::new();
        fort_scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain_surface(owner.0, 0.0),
                static_geometry: LandblockColliders::new(walls, vec![]),
            })
            .unwrap();

        let behind_gate = fort_scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x50, 50.0, 40.0, 0.0),
                to: outdoor_pos(0x50, 0x50, 50.0, 51.5, 0.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 3.0,
                avoid_zones: &[],
                blocking_doors: &[gate],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            !behind_gate.reachable
                && behind_gate.blocked_by_door == Some(gate_guid)
                && behind_gate.failure_reason == Some(OutdoorPathFailureReason::BlockedByDoor),
            "arrival_radius must not count standing outside a closed gate as arrived: {behind_gate:?}"
        );
    }

    #[test]
    fn outdoor_path_escapes_steep_start_beyond_12m_downhill() {
        let owner = 0x5050_ffff_u32;
        // Flat floor on gy <= 3 (y <= 72), flat plateau on gy >= 4 (y >= 96), creating a 24m-wide
        // steep south-facing slope across y in (72, 96) with normal pointing -Y.
        let mut heights = vec![0.0_f32; 81];
        for gy in 4..9usize {
            for gx in 0..9usize {
                heights[gy * 9 + gx] = 36.0;
            }
        }
        let samples = vec![0_u16; 81];
        let diagonals = TerrainCellDiagonals::for_landblock(owner);
        let terrain = TerrainCollisionSurface::from_grid(TerrainCollisionGrid {
            grid_size: 9,
            tile_size: 24.0,
            heights: &heights,
            terrain_samples: &samples,
            cell_diagonals: &diagonals,
        })
        .unwrap();

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner,
                terrain,
                static_geometry: LandblockColliders::new(vec![], vec![]),
            })
            .unwrap();

        // Start 15m uphill from the y=72 flat floor (beyond old 12m cap, within new 18m cap).
        let start_xy = Vector3::new(96.0, 87.0, 0.0);
        let st = scene
            .sample_outdoor_terrain_point(Guid(owner), start_xy)
            .unwrap();
        assert!(st.normal.z < RETAIL_WALKABLE_NORMAL_Z);

        let res = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x50, start_xy.x, start_xy.y, st.z),
                to: outdoor_pos(0x50, 0x50, 96.0, 40.0, 0.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            res.reachable && res.reached_goal && res.failure_reason.is_none(),
            "steep start 15m from downhill flat ground must escape cleanly: {res:?}"
        );
        assert!(
            res.waypoints[0].coords.y <= 72.5,
            "first escape waypoint must land downhill on walkable floor, got {:?}",
            res.waypoints[0]
        );
    }

    #[test]
    fn outdoor_path_bidirectional_macro_proves_isolated_peak_goal_unreachable() {
        // Infinite flat mainland terrain everywhere except one isolated raised plateau at
        // 0x5050 cell (4, 4) surrounded on all sides by sheer 60m cliffs. Forward-only macro A*
        // would exhaust all 240k mainland expansions (NodeBudgetExceeded); bidirectional macro A*
        // exhausts the tiny 2-triangle peak immediately and proves GoalUnreachable!
        let owner = 0x5050_ffff_u32;
        let mut heights = vec![0.0_f32; 81];
        for gy in 4..=5usize {
            for gx in 4..=5usize {
                heights[gy * 9 + gx] = 60.0;
            }
        }
        let samples = vec![0_u16; 81];
        let diagonals = TerrainCellDiagonals::for_landblock(owner);
        let peak_surface = TerrainCollisionSurface::from_grid(TerrainCollisionGrid {
            grid_size: 9,
            tile_size: 24.0,
            heights: &heights,
            terrain_samples: &samples,
            cell_diagonals: &diagonals,
        })
        .unwrap();

        struct InfiniteMainlandWithPeak {
            peak_owner: u32,
            peak: TerrainCollisionSurface,
        }
        impl StaticTerrainSource for InfiniteMainlandWithPeak {
            fn load_terrain_surface(&self, id: u32) -> Result<Option<TerrainCollisionSurface>> {
                if id == self.peak_owner {
                    Ok(Some(self.peak.clone()))
                } else {
                    Ok(Some(flat_terrain_surface(id, 0.0)))
                }
            }
        }

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner,
                terrain: peak_surface.clone(),
                static_geometry: LandblockColliders::new(vec![], vec![]),
            })
            .unwrap();
        let macro_src = InfiniteMainlandWithPeak {
            peak_owner: owner,
            peak: peak_surface,
        };

        let res = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x50, 0x50, 24.0, 24.0, 0.0),
                to: outdoor_pos(0x50, 0x50, 108.0, 108.0, 60.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: Some(&macro_src),
            })
            .unwrap();
        assert!(
            !res.reachable
                && !res.reached_goal
                && res.failure_reason == Some(OutdoorPathFailureReason::GoalUnreachable),
            "isolated peak on infinite mainland must prove GoalUnreachable (not NodeBudgetExceeded): {res:?}"
        );
        assert!(
            !res.waypoints.is_empty(),
            "isolated resident peak should still emit closest-frontier approach waypoints: {res:?}"
        );
    }

    #[test]
    fn outdoor_path_routes_around_solid_world_signpost_and_supports_arrival_ring() {
        let owner = Guid(0x8090_ffff);
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: flat_terrain_surface(owner.0, 0.0),
                static_geometry: LandblockColliders::new(vec![], vec![]),
            })
            .unwrap();

        // Reproduce Zaikhal signpost sitting directly along the straight chord from (60, 60) -> (36, 84).
        let signpost_pos = outdoor_pos(0x80, 0x90, 54.0, 66.0, 0.0);
        let signpost = PathSolidObstacle {
            position: signpost_pos,
            radius: 0.5,
            height: 2.5,
            bounds: Some((
                owner,
                Vector3::new(53.6, 65.6, 0.0),
                Vector3::new(54.4, 66.4, 2.5),
            )),
        };

        let res = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x80, 0x90, 60.0, 60.0, 0.0),
                to: outdoor_pos(0x80, 0x90, 36.0, 84.0, 0.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[signpost],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            res.reachable && res.reached_goal,
            "route should detour around signpost: {res:?}"
        );
        assert!(res.blocked_by_door.is_none());
        assert!(
            res.waypoints.len() >= 2,
            "string-pulling must preserve detour around solid signpost: {:?}",
            res.waypoints
        );

        let anchored = AnchoredObstacleVolume::from_solid(&signpost, owner, false).unwrap();
        let mut pts = vec![Vector3::new(60.0, 60.0, 0.0)];
        pts.extend(res.waypoints.iter().map(|w| w.coords));
        for pair in pts.windows(2) {
            assert!(
                !solid_obstacle_blocks_segment(
                    &[anchored],
                    pair[0],
                    pair[1],
                    OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                    STANDING_HEADROOM_M,
                ),
                "outdoor chord {:?} -> {:?} clipped solid signpost AABB",
                pair[0],
                pair[1]
            );
        }

        // Targeting the signpost center with `arrival_radius = 2.5` should land cleanly on the
        // approach side without overlapping its solid footprint.
        let approach = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x80, 0x90, 64.0, 56.0, 0.0),
                to: signpost_pos,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 2.5,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[signpost],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            approach.reachable && approach.reached_goal,
            "arrival_radius should approach solid signpost cleanly: {approach:?}"
        );
        let final_wp = approach.waypoints.last().unwrap().coords;
        let dist = (final_wp.x - signpost_pos.coords.x).hypot(final_wp.y - signpost_pos.coords.y);
        assert!(
            dist <= 2.55,
            "final waypoint {final_wp:?} should lie within arrival_radius=2.5 (dist={dist:.2})"
        );
        assert!(
            !point_hits_solid_obstacle(
                &[anchored],
                final_wp,
                OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                STANDING_HEADROOM_M,
            ),
            "final approach waypoint {final_wp:?} must not overlap signpost clearance"
        );
    }

    #[test]
    fn outdoor_path_narrow_fallback_escapes_pinched_archway_and_classifies_sealed_start_pocket() {
        let owner = 0x5250_ffff_u32;
        // Build a 3-sided market archway pocket around (90, 92) with a ~0.95m-wide northern exit
        // gap between two pillars at (89.05, 93.0) and (90.95, 93.0) (each radius 0.50m -> 0.90m
        // clear gap: blocked at default clearance 0.55m, walkable at narrow fallback 0.35m).
        let archway_colliders = vec![
            tree_trunk(88.8, 92.0, 0.55, 6.0),
            tree_trunk(91.2, 92.0, 0.55, 6.0),
            tree_trunk(90.0, 90.8, 0.55, 6.0),
            tree_trunk(89.0, 93.1, 0.50, 6.0),
            tree_trunk(91.0, 93.1, 0.50, 6.0),
        ];
        let mut archway_scene = CollisionScene::new();
        archway_scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner,
                terrain: flat_terrain_surface(owner, 0.0),
                static_geometry: LandblockColliders::new(archway_colliders, vec![]),
            })
            .unwrap();

        let from = outdoor_pos(0x52, 0x50, 90.0, 92.0, 0.0);
        let to = outdoor_pos(0x52, 0x50, 104.0, 106.0, 0.0);
        let escaped = archway_scene
            .find_outdoor_path(&OutdoorPathRequest {
                from,
                to,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            escaped.reachable && escaped.reached_goal && escaped.failure_reason.is_none(),
            "narrow fallback must escape a town archway pinched under default 0.55m clearance: {escaped:?}"
        );

        // Now completely seal the northern gap too so the 1-node pocket around (90, 92) has no
        // traversable exit even at narrow clearance/spacing, while macro terrain stays open flat
        // ground inside the resident window: must classify as StartUnwalkable, not GoalUnreachable.
        let sealed_colliders = vec![
            tree_trunk(88.8, 92.0, 0.55, 6.0),
            tree_trunk(91.2, 92.0, 0.55, 6.0),
            tree_trunk(90.0, 90.8, 0.55, 6.0),
            tree_trunk(90.0, 93.2, 0.55, 6.0),
            tree_trunk(89.0, 91.0, 0.55, 6.0),
            tree_trunk(91.0, 91.0, 0.55, 6.0),
            tree_trunk(89.0, 93.0, 0.55, 6.0),
            tree_trunk(91.0, 93.0, 0.55, 6.0),
        ];
        let mut sealed_scene = CollisionScene::new();
        sealed_scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner,
                terrain: flat_terrain_surface(owner, 0.0),
                static_geometry: LandblockColliders::new(sealed_colliders, vec![]),
            })
            .unwrap();

        struct FlatMacro;
        impl StaticTerrainSource for FlatMacro {
            fn load_terrain_surface(&self, id: u32) -> Result<Option<TerrainCollisionSurface>> {
                Ok(Some(flat_terrain_surface(id, 0.0)))
            }
        }
        let macro_source = FlatMacro;
        let sealed = sealed_scene
            .find_outdoor_path(&OutdoorPathRequest {
                from,
                to,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: OutdoorPathRequest::DEFAULT_ARRIVAL_RADIUS_M,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: Some(&macro_source),
            })
            .unwrap();
        assert!(
            !sealed.reachable
                && sealed.failure_reason == Some(OutdoorPathFailureReason::StartUnwalkable)
                && sealed.waypoints.is_empty(),
            "sealed tiny start pocket must report StartUnwalkable even with flat resident macro terrain: {sealed:?}"
        );
    }

    #[test]
    fn outdoor_path_elevated_rooftop_goal_prefers_deck_and_never_snaps_to_ground_below() {
        let owner = 0x5350_ffff_u32;
        // Floating elevated terrace deck (z = 4.0 top, 0.4m thick, radius 4.0m) suspended over open
        // walkable flat ground (z = 0.0) with no ramp connecting ground to the terrace.
        let elevated_deck = PlacedCollider::new(
            Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                low_point: Vector3::zero(),
                radius: 4.0,
                height: 0.4,
            })),
            LandblockPlacement {
                origin: Vector3::new(52.0, 52.0, 3.6),
                orientation: Quaternion::identity(),
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
        )
        .unwrap();

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner,
                terrain: flat_terrain_surface(owner, 0.0),
                static_geometry: LandblockColliders::new(vec![elevated_deck], vec![]),
            })
            .unwrap();

        let roof_goal = outdoor_pos(0x53, 0x50, 52.0, 52.0, 4.0);

        // 1. From ground beside the overhang (exact goal): must not snap the z=4.0 goal to z=0.0.
        let ground_exact = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x53, 0x50, 42.0, 52.0, 0.0),
                to: roof_goal,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            !ground_exact.reachable,
            "ground path must not claim reachable by snapping elevated goal onto ground below: {ground_exact:?}"
        );

        // 2. From ground with arrival_radius > 0: must not match ground nodes underneath the roof.
        let ground_ring = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x53, 0x50, 42.0, 52.0, 0.0),
                to: roof_goal,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 2.5,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            !ground_ring.reachable,
            "ground ring arrival must not match an elevated rooftop target 4m overhead: {ground_ring:?}"
        );

        // 3. Standing directly beneath the rooftop on ground: must not short-circuit already_at_goal.
        let under_roof = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x53, 0x50, 52.0, 52.0, 0.0),
                to: roof_goal,
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            !under_roof.reachable,
            "standing on ground directly below an elevated terrace must not report already_at_goal: {under_roof:?}"
        );

        // 4. Starting and ending on the elevated terrace itself must snap onto z=4.0 and succeed.
        let on_roof = scene
            .find_outdoor_path(&OutdoorPathRequest {
                from: outdoor_pos(0x53, 0x50, 50.0, 52.0, 4.0),
                to: outdoor_pos(0x53, 0x50, 54.0, 52.0, 4.0),
                min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                arrival_radius: 0.0,
                avoid_zones: &[],
                blocking_doors: &[],
                solid_obstacles: &[],
                macro_terrain: None,
            })
            .unwrap();
        assert!(
            on_roof.reachable
                && on_roof.reached_goal
                && on_roof
                    .waypoints
                    .last()
                    .is_some_and(|wp| (wp.coords.z - 4.0).abs() < 0.25),
            "path across elevated terrace must snap both endpoints to z=4.0 deck: {on_roof:?}"
        );
    }

    #[test]
    fn outdoor_path_routes_around_raised_dais_side_walls_to_staircase_approach() {
        // Mirrors the Hunter's Leap exterior portal dais (`0xA8AC` cell `0x09`): a 2.0m-tall
        // flat stone dais (`x in [32, 40], y in [8, 19], z = 2.0`) with sheer vertical walls on
        // the North/East/West sides and a single South staircase/ramp rising from `y = 5` (`z = 0`)
        // to `y = 8` (`z = 2.0`). Approaches from East, West, and North must route around to the
        // South staircase entrance instead of stepping sideways onto the ramp across a > 0.6m
        // vertical dais side wall.
        let owner = 0x5450_ffff_u32;
        let poly = |verts: Vec<Vector3>, normal: Vector3, idx: usize| -> PlacedCollider {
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
                    box_bounds: holtburger_content::CollisionBox::from_points(
                        verts.iter().copied(),
                    )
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
                StaticColliderPlacement::OutdoorExplicit { source_index: idx },
            )
            .unwrap()
        };

        let ramp_normal = Vector3::new(0.0, -2.0, 3.0).normalize();
        let colliders = vec![
            // Flat dais top deck (z = 2.0).
            poly(
                vec![
                    Vector3::new(32.0, 8.0, 2.0),
                    Vector3::new(40.0, 8.0, 2.0),
                    Vector3::new(40.0, 19.0, 2.0),
                    Vector3::new(32.0, 19.0, 2.0),
                ],
                Vector3::new(0.0, 0.0, 1.0),
                0,
            ),
            // South staircase/ramp rising from (y=5, z=0) to (y=8, z=2.0).
            poly(
                vec![
                    Vector3::new(32.0, 5.0, 0.0),
                    Vector3::new(40.0, 5.0, 0.0),
                    Vector3::new(40.0, 8.0, 2.0),
                    Vector3::new(32.0, 8.0, 2.0),
                ],
                ramp_normal,
                1,
            ),
            // Sheer vertical side walls on East, West, and North of the dais + staircase skirts.
            poly(
                vec![
                    Vector3::new(40.0, 8.0, 0.0),
                    Vector3::new(40.0, 19.0, 0.0),
                    Vector3::new(40.0, 19.0, 2.0),
                    Vector3::new(40.0, 8.0, 2.0),
                ],
                Vector3::new(1.0, 0.0, 0.0),
                2,
            ),
            poly(
                vec![
                    Vector3::new(32.0, 19.0, 0.0),
                    Vector3::new(32.0, 8.0, 0.0),
                    Vector3::new(32.0, 8.0, 2.0),
                    Vector3::new(32.0, 19.0, 2.0),
                ],
                Vector3::new(-1.0, 0.0, 0.0),
                3,
            ),
            poly(
                vec![
                    Vector3::new(40.0, 19.0, 0.0),
                    Vector3::new(32.0, 19.0, 0.0),
                    Vector3::new(32.0, 19.0, 2.0),
                    Vector3::new(40.0, 19.0, 2.0),
                ],
                Vector3::new(0.0, 1.0, 0.0),
                4,
            ),
            // Vertical triangular side skirts flanking the staircase (`y in [5, 8]`, `x = 40` and `x = 32`).
            poly(
                vec![
                    Vector3::new(40.0, 5.0, 0.0),
                    Vector3::new(40.0, 8.0, 0.0),
                    Vector3::new(40.0, 8.0, 2.0),
                ],
                Vector3::new(1.0, 0.0, 0.0),
                5,
            ),
            poly(
                vec![
                    Vector3::new(32.0, 8.0, 0.0),
                    Vector3::new(32.0, 5.0, 0.0),
                    Vector3::new(32.0, 8.0, 2.0),
                ],
                Vector3::new(-1.0, 0.0, 0.0),
                6,
            ),
        ];

        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner,
                terrain: flat_terrain_surface(owner, 0.0),
                static_geometry: LandblockColliders::new(colliders, vec![]),
            })
            .unwrap();

        let dais_top = outdoor_pos(0x54, 0x50, 36.0, 13.0, 2.0);
        for (label, from) in [
            ("east", outdoor_pos(0x54, 0x50, 46.0, 12.0, 0.0)),
            ("west", outdoor_pos(0x54, 0x50, 26.0, 12.0, 0.0)),
            ("north", outdoor_pos(0x54, 0x50, 36.0, 24.0, 0.0)),
        ] {
            let res = scene
                .find_outdoor_path(&OutdoorPathRequest {
                    from,
                    to: dais_top,
                    min_slope_normal_z: RETAIL_WALKABLE_NORMAL_Z,
                    spacing: OutdoorPathRequest::DEFAULT_SPACING_M,
                    clearance_radius: OutdoorPathRequest::DEFAULT_CLEARANCE_RADIUS_M,
                    arrival_radius: 0.0,
                    avoid_zones: &[],
                    blocking_doors: &[],
                    solid_obstacles: &[],
                    macro_terrain: None,
                })
                .unwrap();
            assert!(
                res.reachable && res.reached_goal,
                "{label} approach to raised dais must be reachable via South staircase: {res:?}"
            );
            assert!(
                res.waypoints
                    .last()
                    .is_some_and(|wp| (wp.coords.z - 2.0).abs() < 0.25),
                "{label} approach must reach the z=2.0 dais top: {res:?}"
            );
            let entered_from_south = res.waypoints.iter().any(|wp| {
                wp.coords.y <= 5.5
                    && wp.coords.x >= 31.0
                    && wp.coords.x <= 41.0
                    && wp.coords.z <= 0.4
            });
            assert!(
                entered_from_south,
                "{label} approach must route in front of the South staircase (y <= 5.5) before climbing: {:?}",
                res.waypoints
            );
            let mut prev = from.coords;
            for wp in &res.waypoints {
                let next = wp.coords;
                let crosses_east_side = (prev.x > 40.0 && next.x <= 40.0)
                    || (prev.x >= 39.5 && next.x <= 39.5 && next.y > 5.5);
                let crosses_west_side = (prev.x < 32.0 && next.x >= 32.0)
                    || (prev.x <= 32.5 && next.x >= 32.5 && next.y > 5.5);
                assert!(
                    !((crosses_east_side || crosses_west_side)
                        && (next.z - prev.z) > RETAIL_GROUNDED_STEP_UP_M),
                    "{label} approach climbed a > 0.6m vertical side wall ({prev:?} -> {next:?}): {:?}",
                    res.waypoints
                );
                prev = next;
            }
        }
    }
}
