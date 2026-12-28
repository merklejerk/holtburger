//! Far-field 24m native terrain triangle-dual macro corridor planner over [`StaticTerrainSource`].
//!
//! Used when an outdoor path target lies outside the resident [`CollisionScene`] landblocks (up to
//! [`MAX_MACRO_RANGE_M`]) to compute a cliff- and water-aware Dereth macro corridor and pick a
//! resident frontier carrot without prebaking any navmesh data.

use std::collections::{BinaryHeap, HashMap, HashSet};

use holtburger_common::{Guid, Vector3};
use holtburger_content::{
    StaticTerrainSource, TERRAIN_CELL_METERS, TERRAIN_GRID_CELLS, TerrainCollisionSurface,
};

use super::super::CollisionScene;
use super::OpenEntry;

/// Maximum planar distance (meters) accepted for far-field outdoor macro routing.
pub(super) const MAX_MACRO_RANGE_M: f32 = 8192.0;

const CELLS_PER_LANDBLOCK: i32 = TERRAIN_GRID_CELLS as i32;
const MAX_MACRO_CELL_COORD: i32 = 256 * CELLS_PER_LANDBLOCK;
const MAX_MACRO_EXPANSIONS: usize = 30_000;
const MACRO_HEURISTIC_WEIGHT: f32 = 1.15;
const WATER_STEP_COST_MULTIPLIER: f32 = 1.25;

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

struct MacroLandblockTriangles {
    walkable_mask: u128,
    water_mask: u128,
    sw_ne_cut_mask: u64,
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
                        let z = (immersed.vertices[0].z
                            + immersed.vertices[1].z
                            + immersed.vertices[2].z)
                            / 3.0;
                        (
                            z,
                            immersed.normal.z,
                            cell.triangle_is_water(usize::from(tri)),
                            false,
                        )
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
        (self.sw_ne_cut_mask & (1_u64 << (row * 8 + col))) != 0
    }

    fn is_walkable(&self, col: usize, row: usize, tri: u8) -> bool {
        (self.walkable_mask & (1_u128 << ((row * 8 + col) * 2 + usize::from(tri)))) != 0
    }

    fn is_water(&self, col: usize, row: usize, tri: u8) -> bool {
        (self.water_mask & (1_u128 << ((row * 8 + col) * 2 + usize::from(tri)))) != 0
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

pub(super) enum MacroCorridorOutcome {
    Found(Vec<Vector3>),
    StartUnwalkable,
    GoalUnwalkable,
    GoalUnreachable,
    NodeBudgetExceeded,
}

pub(super) struct MacroTerrainGraph<'a> {
    scene: &'a CollisionScene,
    source: &'a dyn StaticTerrainSource,
    min_slope_normal_z: f32,
    cache: HashMap<u32, Option<MacroLandblockTriangles>>,
}

impl<'a> MacroTerrainGraph<'a> {
    pub(super) fn new(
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

    fn edge_neighbors(&mut self, key: MacroTriKey, sw_ne: bool) -> [Option<MacroTriKey>; 3] {
        let diag = Some(MacroTriKey {
            cx: key.cx,
            cy: key.cy,
            tri: 1 - key.tri,
        });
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

    /// Runs bidirectional weighted A* over the native-24m terrain triangle dual graph.
    pub(super) fn solve_corridor(
        &mut self,
        from_global: Vector3,
        to_global: Vector3,
    ) -> MacroCorridorOutcome {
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

        while fwd.peek_next_unclosed_f().is_some() && bwd.peek_next_unclosed_f().is_some() {
            let expand_fwd = fwd.open.len() < bwd.open.len();
            let popped = if expand_fwd {
                self.expand_macro_frontier(&mut fwd, &bwd.g_scores, &mut expansions)
            } else {
                self.expand_macro_frontier(&mut bwd, &fwd.g_scores, &mut expansions)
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
        while let Some(&prev) = fwd.came_from.get(&cur) {
            tris.push(prev);
            cur = prev;
        }
        tris.reverse();
        cur = meet;
        while let Some(&next) = bwd.came_from.get(&cur) {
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
        let Some(entry) = frontier.pop_next_unclosed() else {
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
            if frontier.closed.contains(&next) {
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
            let water_mult = if cur_info.is_water || next_info.is_water {
                WATER_STEP_COST_MULTIPLIER
            } else {
                1.0
            };
            let tentative_g = entry.g_cost + base_step * water_mult;
            if frontier
                .g_scores
                .get(&next)
                .is_some_and(|&best| tentative_g >= best - 1e-3)
            {
                continue;
            }
            frontier.g_scores.insert(next, tentative_g);
            frontier.came_from.insert(next, entry.key);
            let h = (frontier.target_pos.x - next_info.centroid.x)
                .hypot(frontier.target_pos.y - next_info.centroid.y)
                * MACRO_HEURISTIC_WEIGHT;
            frontier.open.push(OpenEntry {
                f_cost: tentative_g + h,
                g_cost: tentative_g,
                key: next,
            });
        }
        MacroStepOutcome::Continue
    }
}

fn chebyshev_ring(ring: i32) -> impl Iterator<Item = (i32, i32)> {
    (-ring..=ring).flat_map(move |dy| {
        (-ring..=ring)
            .filter(move |&dx| dx.abs().max(dy.abs()) == ring)
            .map(move |dx| (dx, dy))
    })
}

struct MacroFrontier {
    target_pos: Vector3,
    open: BinaryHeap<OpenEntry<MacroTriKey>>,
    g_scores: HashMap<MacroTriKey, f32>,
    came_from: HashMap<MacroTriKey, MacroTriKey>,
    closed: HashSet<MacroTriKey>,
}

impl MacroFrontier {
    fn new(seed: MacroTriKey, seed_pos: Vector3, target_pos: Vector3) -> Self {
        let h =
            (target_pos.x - seed_pos.x).hypot(target_pos.y - seed_pos.y) * MACRO_HEURISTIC_WEIGHT;
        let mut g_scores = HashMap::new();
        let mut open = BinaryHeap::new();
        g_scores.insert(seed, 0.0);
        open.push(OpenEntry {
            f_cost: h,
            g_cost: 0.0,
            key: seed,
        });
        Self {
            target_pos,
            open,
            g_scores,
            came_from: HashMap::new(),
            closed: HashSet::new(),
        }
    }

    fn pop_next_unclosed(&mut self) -> Option<OpenEntry<MacroTriKey>> {
        while let Some(entry) = self.open.pop() {
            if self.closed.insert(entry.key) {
                return Some(entry);
            }
        }
        None
    }

    fn peek_next_unclosed_f(&mut self) -> Option<f32> {
        while let Some(entry) = self.open.peek() {
            if self.closed.contains(&entry.key) {
                self.open.pop();
            } else {
                return Some(entry.f_cost);
            }
        }
        None
    }
}

enum MacroStepOutcome {
    Continue,
    Met(MacroTriKey),
    BudgetExceeded,
}
