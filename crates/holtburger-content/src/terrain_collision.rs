//! Terrain obstruction triangles shared by host collision consumers.
//!
//! This surface preserves the authored grid and canonical diagonal topology transported to the
//! frontend. Authored geometry provides viewer clearance; immersed geometry lowers water vertices
//! for body movement. Both surfaces retain their own face normals.

use anyhow::{Result, ensure};
use holtburger_common::math::Vector3;

use crate::{LandblockTerrain, TERRAIN_GRID_CELLS, TerrainCellDiagonals};

/// World-space width of one authored terrain grid cell in metres.
pub const TERRAIN_CELL_METERS: f32 = 24.0;

/// Borrowed resolved grid facts used by collision, independent of source height-table indices.
#[derive(Debug, Clone, Copy)]
pub struct TerrainCollisionGrid<'a> {
    /// Width of the square vertex grid.
    pub grid_size: usize,
    /// Distance between adjacent vertices in metres.
    pub tile_size: f32,
    /// Resolved vertex heights in row-major order.
    pub heights: &'a [f32],
    /// Authored samples supplying water classification for each vertex.
    pub terrain_samples: &'a [u16],
    /// The resolved triangle choice for each terrain cell.
    pub cell_diagonals: &'a TerrainCellDiagonals,
}

impl<'a> From<&'a LandblockTerrain> for TerrainCollisionGrid<'a> {
    fn from(terrain: &'a LandblockTerrain) -> Self {
        Self {
            grid_size: terrain.grid_size,
            tile_size: terrain.tile_size,
            heights: &terrain.heights,
            terrain_samples: &terrain.terrain_samples,
            cell_diagonals: &terrain.cell_diagonals,
        }
    }
}

/// Retail's full-water depth, applied vertically at authored water collision vertices.
pub const TERRAIN_WATER_COLLISION_DEPTH: f32 = 0.9;

/// One upward-facing terrain obstruction triangle in landblock-local AC coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct TerrainCollisionTriangle {
    /// Triangle corners in counter-clockwise order when viewed from above.
    pub vertices: [Vector3; 3],
    /// Unit face normal derived once from `vertices`.
    pub normal: Vector3,
}

/// Authored and immersed triangles covering one terrain cell with identical topology.
#[derive(Debug, Clone, PartialEq)]
pub struct TerrainCollisionCell {
    /// Movement triangles with continuous water immersion, using the canonical diagonal.
    pub immersed_triangles: [TerrainCollisionTriangle; 2],
    /// Undisplaced terrain triangles matching the rendered surface and its face normals.
    pub authored_triangles: [TerrainCollisionTriangle; 2],
}

/// Terrain geometry admitted by one collision consumer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerrainCollisionSurfaceKind {
    /// Body movement follows the continuously immersed water surface.
    Immersed,
    /// Viewer clearance follows the undisplaced rendered terrain surface.
    Authored,
}

impl TerrainCollisionCell {
    /// Selects precomputed geometry without changing topology or recomputing normals.
    pub fn triangles(
        &self,
        surface: TerrainCollisionSurfaceKind,
    ) -> &[TerrainCollisionTriangle; 2] {
        match surface {
            TerrainCollisionSurfaceKind::Immersed => &self.immersed_triangles,
            TerrainCollisionSurfaceKind::Authored => &self.authored_triangles,
        }
    }

    /// Returns `true` when triangle `tri_index` (`0` or `1`) is displaced downward by water
    /// immersion relative to its undisplaced authored surface.
    pub fn triangle_is_water(&self, tri_index: usize) -> bool {
        let immersed = &self.immersed_triangles[tri_index];
        let authored = &self.authored_triangles[tri_index];
        let avg_imm =
            (immersed.vertices[0].z + immersed.vertices[1].z + immersed.vertices[2].z) / 3.0;
        let avg_auth =
            (authored.vertices[0].z + authored.vertices[1].z + authored.vertices[2].z) / 3.0;
        (avg_auth - avg_imm) > Self::WATER_DISPLACEMENT_EPSILON_M
    }

    /// Minimum downward authored-vs-immersed Z offset (meters) classifying a water surface.
    pub const WATER_DISPLACEMENT_EPSILON_M: f32 = 0.05;
}

/// Derived terrain collision geometry for one outdoor landblock.
#[derive(Debug, Clone, PartialEq)]
pub struct TerrainCollisionSurface {
    /// Landblock-local cells in south-to-north, west-to-east row-major order.
    pub cells: Vec<TerrainCollisionCell>,
    /// Whether every authored terrain vertex belongs to retail's water surface classes.
    pub entirely_water: bool,
}

impl TerrainCollisionSurface {
    /// Empty non-water collision surface for owners without traversable outdoor terrain.
    pub const fn empty() -> Self {
        Self {
            cells: Vec::new(),
            entirely_water: false,
        }
    }

    /// Builds obstruction triangles from one validated canonical terrain asset.
    pub fn from_terrain(terrain: &LandblockTerrain) -> Result<Self> {
        Self::from_grid(terrain.into())
    }

    /// Builds the same collision surface from full or prepared resolved terrain facts.
    pub fn from_grid(terrain: TerrainCollisionGrid<'_>) -> Result<Self> {
        let expected_grid_size = TERRAIN_GRID_CELLS + 1;
        ensure!(
            terrain.grid_size == expected_grid_size,
            "terrain collision requires a {expected_grid_size}x{expected_grid_size} source grid; got {}x{}",
            terrain.grid_size,
            terrain.grid_size
        );
        ensure!(
            terrain.tile_size.is_finite() && terrain.tile_size > 0.0,
            "terrain collision requires a finite positive tile size"
        );
        let expected_samples = expected_grid_size * expected_grid_size;
        ensure!(
            terrain.heights.len() == expected_samples,
            "terrain collision received {} heights; expected {expected_samples}",
            terrain.heights.len()
        );
        ensure!(
            terrain.heights.iter().all(|height| height.is_finite()),
            "terrain collision received a non-finite height"
        );
        ensure!(
            terrain.terrain_samples.len() == expected_samples,
            "terrain collision received {} terrain samples; expected {expected_samples}",
            terrain.terrain_samples.len()
        );

        let vertices = (0..expected_grid_size)
            .flat_map(|row| {
                (0..expected_grid_size)
                    .map(move |column| terrain_collision_vertices(terrain, column, row))
            })
            .collect::<Vec<_>>();
        let mut cells = Vec::with_capacity(TERRAIN_GRID_CELLS * TERRAIN_GRID_CELLS);
        for row in 0..TERRAIN_GRID_CELLS {
            for column in 0..TERRAIN_GRID_CELLS {
                let corners = [
                    (column, row),
                    (column + 1, row),
                    (column, row + 1),
                    (column + 1, row + 1),
                ]
                .map(|(column, row)| vertices[row * expected_grid_size + column]);
                let triangles = |corners| {
                    terrain
                        .cell_diagonals
                        .cell_triangles(column, row, corners)
                        .map(TerrainCollisionTriangle::from_vertices)
                };
                cells.push(TerrainCollisionCell {
                    immersed_triangles: triangles(corners.map(|(_, immersed)| immersed)),
                    authored_triangles: triangles(corners.map(|(authored, _)| authored)),
                });
            }
        }
        for cell in &cells {
            for triangle in cell
                .immersed_triangles
                .iter()
                .chain(&cell.authored_triangles)
            {
                ensure!(
                    triangle.normal.z > 0.0,
                    "terrain triangles must face upward; got normal {:?}",
                    triangle.normal
                );
            }
        }
        let entirely_water = terrain
            .terrain_samples
            .iter()
            .copied()
            .all(terrain_sample_is_water);
        Ok(Self {
            cells,
            entirely_water,
        })
    }

    /// Evaluates grounded elevation, slope normal, and water classification at one landblock-local
    /// planar `(local_x, local_y)` point.
    pub fn sample_local_point(&self, local_x: f32, local_y: f32) -> Option<TerrainSurfaceSample> {
        if !local_x.is_finite() || !local_y.is_finite() {
            return None;
        }
        if self.cells.is_empty() {
            return self.entirely_water.then_some(TerrainSurfaceSample {
                z: 0.0,
                normal: Vector3::new(0.0, 0.0, 1.0),
                is_water: true,
                entirely_water_landblock: true,
            });
        }
        let side = TERRAIN_GRID_CELLS as i32;
        let indexed = self.cells.len() == (side * side) as usize;
        let mut best: Option<(f32, &TerrainCollisionCell, usize, [f32; 3])> = None;
        if indexed {
            let col = (local_x / TERRAIN_CELL_METERS)
                .floor()
                .clamp(0.0, (side - 1) as f32) as usize;
            let row = (local_y / TERRAIN_CELL_METERS)
                .floor()
                .clamp(0.0, (side - 1) as f32) as usize;
            let cell = &self.cells[row * TERRAIN_GRID_CELLS + col];
            if let Some((tri_index, weights, min_weight)) =
                select_terrain_triangle(&cell.immersed_triangles, local_x, local_y)
            {
                best = Some((min_weight, cell, tri_index, weights));
            }
        } else {
            for cell in &self.cells {
                if let Some((tri_index, weights, min_weight)) =
                    select_terrain_triangle(&cell.immersed_triangles, local_x, local_y)
                    && best.is_none_or(|(best_min, ..)| min_weight > best_min)
                {
                    best = Some((min_weight, cell, tri_index, weights));
                }
            }
        }
        let (_, cell, tri_index, weights) = best?;
        let immersed = &cell.immersed_triangles[tri_index];
        let authored = &cell.authored_triangles[tri_index];
        let z = weights[0] * immersed.vertices[0].z
            + weights[1] * immersed.vertices[1].z
            + weights[2] * immersed.vertices[2].z;
        let authored_z = weights[0] * authored.vertices[0].z
            + weights[1] * authored.vertices[1].z
            + weights[2] * authored.vertices[2].z;
        // `TerrainCollisionSurface` lowers water vertices by `TERRAIN_WATER_COLLISION_DEPTH` (0.9m)
        // on immersed triangles while preserving undisplaced authored triangles.
        let is_water = self.entirely_water
            || (authored_z - z) > TerrainCollisionCell::WATER_DISPLACEMENT_EPSILON_M;
        Some(TerrainSurfaceSample {
            z,
            normal: immersed.normal,
            is_water,
            entirely_water_landblock: self.entirely_water,
        })
    }
}

/// Grounded terrain elevation, slope normal, and water state sampled at one local `(x, y)` point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TerrainSurfaceSample {
    /// Grounded surface elevation in metres (immersed on water triangles).
    pub z: f32,
    /// Unit upward surface normal of the sampled immersed triangle (XY points downhill).
    pub normal: Vector3,
    /// Whether the sampled point lies on water (shallow wadeable or whole-water landblock).
    pub is_water: bool,
    /// Whether every terrain vertex in the owning landblock is water (impassable ocean/deep water).
    pub entirely_water_landblock: bool,
}

/// Static outdoor landblock terrain provider independent of resident collision scenes.
pub trait StaticTerrainSource: Send + Sync + 'static {
    /// Loads one outdoor landblock's canonical terrain surface without opening buildings,
    /// objects, or interior EnvCells. Missing landblocks return `Ok(None)`.
    fn load_terrain_surface(&self, owner: u32) -> Result<Option<TerrainCollisionSurface>>;
}

fn select_terrain_triangle(
    triangles: &[TerrainCollisionTriangle; 2],
    x: f32,
    y: f32,
) -> Option<(usize, [f32; 3], f32)> {
    const EDGE_EPSILON: f32 = -1e-4;
    let mut best: Option<(usize, [f32; 3], f32)> = None;
    for (idx, tri) in triangles.iter().enumerate() {
        let [a, b, c] = tri.vertices;
        let det = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
        if det.abs() <= 1e-8 {
            continue;
        }
        let inv_det = 1.0 / det;
        let w0 = ((b.x - x) * (c.y - y) - (c.x - x) * (b.y - y)) * inv_det;
        let w1 = ((c.x - x) * (a.y - y) - (a.x - x) * (c.y - y)) * inv_det;
        let w2 = ((a.x - x) * (b.y - y) - (b.x - x) * (a.y - y)) * inv_det;
        let min_w = w0.min(w1).min(w2);
        if min_w >= EDGE_EPSILON && best.is_none_or(|(_, _, prev)| min_w > prev) {
            best = Some((idx, [w0, w1, w2], min_w));
        }
    }
    best
}

fn terrain_sample_is_water(sample: u16) -> bool {
    // Retail's fixed `SurfChar` table marks terrain types 16 through 20 as water.
    let terrain_type = (sample >> 2) & 0x1f;
    (0x10..=0x14).contains(&terrain_type)
}

impl TerrainCollisionTriangle {
    fn from_vertices(vertices: [Vector3; 3]) -> Self {
        let first_edge = vertices[1] - vertices[0];
        let second_edge = vertices[2] - vertices[0];
        let normal = cross(first_edge, second_edge).normalize();
        Self { vertices, normal }
    }
}

/// Derives authored and immersed coordinates together from one canonical grid sample.
fn terrain_collision_vertices(
    terrain: TerrainCollisionGrid<'_>,
    column: usize,
    row: usize,
) -> (Vector3, Vector3) {
    let index = row * terrain.grid_size + column;
    let authored = Vector3::new(
        column as f32 * terrain.tile_size,
        row as f32 * terrain.tile_size,
        terrain.heights[index],
    );
    // RETAIL DIVERGENCE: Retail selects discontinuous 0.1/0.45 quarter-cell depths and a 0.9
    // fully-flooded plane offset. Lowering water vertices instead makes the existing collision
    // triangles interpolate a continuous immersion depth; restoring the retail lookup
    // reintroduces visible body-height snaps at shoreline quadrant boundaries. A
    // client-content census found 60,491 partial-water cells among 4,161,600 cells; only 1,233
    // fully flooded cells are sloped, where vertical lowering also differs slightly from
    // retail's normal-distance offset.
    let mut immersed = authored;
    if terrain_sample_is_water(terrain.terrain_samples[index]) {
        immersed.z -= TERRAIN_WATER_COLLISION_DEPTH;
    }
    (authored, immersed)
}

fn cross(left: Vector3, right: Vector3) -> Vector3 {
    Vector3::new(
        left.y * right.z - left.z * right.y,
        left.z * right.x - left.x * right.z,
        left.x * right.y - left.y * right.x,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TerrainCellDiagonals;

    fn terrain(landblock_id: u32) -> LandblockTerrain {
        LandblockTerrain {
            grid_size: 9,
            tile_size: 24.0,
            height_indices: vec![0; 81],
            heights: (0..9)
                .flat_map(|row| (0..9).map(move |column| (row * 10 + column) as f32))
                .collect(),
            terrain_samples: vec![0; 81],
            cell_diagonals: TerrainCellDiagonals::for_landblock(landblock_id),
        }
    }

    #[test]
    fn emits_two_upward_triangles_for_every_authored_cell() {
        let surface = TerrainCollisionSurface::from_terrain(&terrain(0xda55_ffff)).unwrap();
        assert_eq!(surface.cells.len(), 64);
        for row in 0..8 {
            for column in 0..8 {
                let cell = &surface.cells[row * 8 + column];
                assert!(
                    cell.immersed_triangles
                        .iter()
                        .all(|triangle| triangle.normal.z > 0.0)
                );
            }
        }
    }

    #[test]
    fn partial_water_vertices_tilt_the_collision_surface() {
        const WATER_SAMPLE: u16 = 0x10 << 2;

        let mut partial = terrain(0xda55_ffff);
        partial.heights.fill(0.0);
        partial.terrain_samples[0] = WATER_SAMPLE;
        let surface = TerrainCollisionSurface::from_terrain(&partial).unwrap();
        assert!(!surface.entirely_water);
        let cell = &surface.cells[0];
        let southwest = Vector3::new(0.0, 0.0, -TERRAIN_WATER_COLLISION_DEPTH);
        let dry_vertices = cell
            .immersed_triangles
            .iter()
            .flat_map(|triangle| triangle.vertices)
            .filter(|vertex| *vertex != southwest);
        assert!(
            cell.immersed_triangles
                .iter()
                .any(|triangle| triangle.vertices.contains(&southwest))
        );
        assert!(dry_vertices.into_iter().all(|vertex| vertex.z == 0.0));
        assert!(
            cell.immersed_triangles
                .iter()
                .any(|triangle| triangle.normal.z < 1.0)
        );
        assert!(cell.authored_triangles.iter().all(|triangle| {
            triangle.vertices.iter().all(|vertex| vertex.z == 0.0)
                && triangle.normal == Vector3::new(0.0, 0.0, 1.0)
        }));
    }

    #[test]
    fn fully_flooded_flat_cell_retains_a_flat_lowered_surface() {
        const WATER_SAMPLE: u16 = 0x10 << 2;

        let mut flooded = terrain(0xda55_ffff);
        flooded.heights.fill(0.0);
        for index in [0, 1, 9, 10] {
            flooded.terrain_samples[index] = WATER_SAMPLE;
        }
        let surface = TerrainCollisionSurface::from_terrain(&flooded).unwrap();
        assert!(!surface.entirely_water);
        assert!(surface.cells[0].immersed_triangles.iter().all(|triangle| {
            triangle
                .vertices
                .iter()
                .all(|vertex| vertex.z == -TERRAIN_WATER_COLLISION_DEPTH)
                && triangle.normal == Vector3::new(0.0, 0.0, 1.0)
        }));
        assert!(
            surface.cells[0]
                .authored_triangles
                .iter()
                .all(|triangle| { triangle.vertices.iter().all(|vertex| vertex.z == 0.0) })
        );
    }

    #[test]
    fn classifies_only_a_wholly_water_landblock_as_entirely_water() {
        const WATER_SAMPLE: u16 = 0x10 << 2;

        let mut flooded = terrain(0xda55_ffff);
        flooded.terrain_samples.fill(WATER_SAMPLE);
        assert!(
            TerrainCollisionSurface::from_terrain(&flooded)
                .unwrap()
                .entirely_water
        );

        flooded.terrain_samples[40] = 0;
        assert!(
            !TerrainCollisionSurface::from_terrain(&flooded)
                .unwrap()
                .entirely_water
        );
    }

    #[test]
    fn triangle_vertices_follow_the_canonical_diagonal() {
        let terrain = terrain(0xda55_ffff);
        let surface = TerrainCollisionSurface::from_terrain(&terrain).unwrap();
        let vertex = |column: usize, row: usize| {
            Vector3::new(
                column as f32 * terrain.tile_size,
                row as f32 * terrain.tile_size,
                terrain.heights[row * terrain.grid_size + column],
            )
        };
        for row in 0..8 {
            for column in 0..8 {
                let cell = &surface.cells[row * 8 + column];
                let southwest = vertex(column, row);
                let southeast = vertex(column + 1, row);
                let northwest = vertex(column, row + 1);
                let northeast = vertex(column + 1, row + 1);
                let expected = if terrain
                    .cell_diagonals
                    .uses_southwest_to_northeast_cut(column, row)
                {
                    [
                        [southwest, southeast, northeast],
                        [southwest, northeast, northwest],
                    ]
                } else {
                    [
                        [southwest, southeast, northwest],
                        [northeast, northwest, southeast],
                    ]
                };
                assert_eq!(cell.immersed_triangles[0].vertices, expected[0]);
                assert_eq!(cell.immersed_triangles[1].vertices, expected[1]);
                assert_eq!(cell.authored_triangles, cell.immersed_triangles);
            }
        }
    }

    #[test]
    fn rejects_malformed_canonical_terrain() {
        let mut malformed_heights = terrain(0xda55_ffff);
        malformed_heights.heights.pop();
        assert!(TerrainCollisionSurface::from_terrain(&malformed_heights).is_err());

        let mut malformed_samples = terrain(0xda55_ffff);
        malformed_samples.terrain_samples.pop();
        assert!(TerrainCollisionSurface::from_terrain(&malformed_samples).is_err());
    }
}
