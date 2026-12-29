//! Lazy per-landblock navigation tile cache embedded in `ResidentLandblock`.
//!
//! Because `ResidentLandblock` is `Arc`-shared across immutable `CollisionScene` snapshots, cached
//! tiles automatically survive residency swaps for unchanged landblocks and drop automatically
//! when a landblock is evicted.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use holtburger_common::Vector3;
use holtburger_content::{
    CellCollisionPortalTarget, CellVolume, LandblockCollisionAsset, PlacedCollider,
    StaticColliderPlacement, TERRAIN_GRID_CELLS, TerrainCollisionSurfaceKind,
};

use crate::{RETAIL_GROUNDED_STEP_UP_M, RETAIL_WALKABLE_NORMAL_Z};

use super::HORIZONTAL_PORTAL_MAX_HEIGHT_M;
use super::heightfield::{
    INDOOR_VOXEL_CS, MultiSpanHeightfield, NavTile, OUTDOOR_BUILDING_VOXEL_CS, OUTDOOR_TILE_SIZE_M,
    OUTDOOR_TILES_PER_AXIS, OUTDOOR_VOXEL_CS,
};

/// Lazily populated outdoor and indoor navigation tiles for one resident landblock.
#[derive(Debug, Default)]
pub(in crate::spatial::collision) struct LandblockNavTiles {
    inner: RwLock<LandblockNavTilesState>,
}

#[derive(Debug, Default)]
struct LandblockNavTilesState {
    outdoor_tiles: [Option<Arc<NavTile>>; OUTDOOR_TILES_PER_AXIS * OUTDOOR_TILES_PER_AXIS],
    indoor_tiles: HashMap<u16, Arc<NavTile>>,
    /// Lazy index from full `cell_id` to collider indices inside `asset.static_geometry.colliders`.
    cell_collider_index: Option<HashMap<u32, Vec<usize>>>,
}

impl LandblockNavTiles {
    /// Returns the cached `48m x 48m` outdoor tile `(tx, ty)`, building it lazily on first access.
    pub(super) fn get_or_build_outdoor_tile(
        &self,
        asset: &LandblockCollisionAsset,
        tx: u8,
        ty: u8,
    ) -> Arc<NavTile> {
        let slot = (ty as usize) * OUTDOOR_TILES_PER_AXIS + (tx as usize);
        if let Ok(guard) = self.inner.read()
            && let Some(tile) = &guard.outdoor_tiles[slot]
        {
            return Arc::clone(tile);
        }

        let built = Arc::new(build_outdoor_tile(asset, tx, ty));
        if let Ok(mut guard) = self.inner.write() {
            let entry = &mut guard.outdoor_tiles[slot];
            if let Some(existing) = entry {
                return Arc::clone(existing);
            }
            *entry = Some(Arc::clone(&built));
        }
        built
    }

    /// Returns the cached indoor `EnvCell` tile for `cell_selector`, building it lazily on first access.
    pub(super) fn get_or_build_indoor_tile(
        &self,
        asset: &LandblockCollisionAsset,
        cell_selector: u16,
    ) -> Option<Arc<NavTile>> {
        if let Ok(guard) = self.inner.read()
            && let Some(tile) = guard.indoor_tiles.get(&cell_selector)
        {
            return Some(Arc::clone(tile));
        }

        let vol = asset.static_geometry.cell_volume(cell_selector)?;
        let lb = asset.landblock_id & 0xffff_0000;
        let cell_id = lb | u32::from(cell_selector);

        // Ensure the lightweight collider-by-cell index exists once per landblock.
        let (own_indices, neighbor_indices) = {
            let mut guard = self.inner.write().ok()?;
            if let Some(existing) = guard.indoor_tiles.get(&cell_selector) {
                return Some(Arc::clone(existing));
            }
            let by_cell = guard
                .cell_collider_index
                .get_or_insert_with(|| index_indoor_colliders(asset));
            let own = by_cell.get(&cell_id).cloned().unwrap_or_default();
            let mut neighbors = Vec::new();
            for portal in &vol.portals {
                if let CellCollisionPortalTarget::EnvCell(other_sel) = portal.target {
                    let other_id = lb | u32::from(other_sel);
                    if other_id != cell_id
                        && let Some(other_list) = by_cell.get(&other_id)
                    {
                        neighbors.extend_from_slice(other_list);
                    }
                }
            }
            (own, neighbors)
        };

        let all_colliders = &asset.static_geometry.colliders;
        let own_refs: Vec<&PlacedCollider> =
            own_indices.iter().map(|&i| &all_colliders[i]).collect();
        let neighbor_refs: Vec<&PlacedCollider> = neighbor_indices
            .iter()
            .map(|&i| &all_colliders[i])
            .collect();

        let built = Arc::new(build_indoor_cell_tile(vol, &own_refs, &neighbor_refs));
        if let Ok(mut guard) = self.inner.write() {
            return Some(Arc::clone(
                guard.indoor_tiles.entry(cell_selector).or_insert(built),
            ));
        }
        Some(built)
    }
}

fn index_indoor_colliders(asset: &LandblockCollisionAsset) -> HashMap<u32, Vec<usize>> {
    let mut by_cell: HashMap<u32, Vec<usize>> = HashMap::new();
    for (idx, c) in asset.static_geometry.colliders.iter().enumerate() {
        match c.source_placement {
            StaticColliderPlacement::EnvCellShell { cell_id }
            | StaticColliderPlacement::IndoorStatic {
                source_cell_id: cell_id,
                ..
            } => {
                by_cell.entry(cell_id).or_default().push(idx);
            }
            _ => {}
        }
    }
    by_cell
}

fn build_outdoor_tile(asset: &LandblockCollisionAsset, tx: u8, ty: u8) -> NavTile {
    if asset.terrain.entirely_water || asset.terrain.cells.is_empty() {
        return NavTile { quads: Vec::new() };
    }

    let ox = f32::from(tx) * OUTDOOR_TILE_SIZE_M;
    let oy = f32::from(ty) * OUTDOOR_TILE_SIZE_M;
    let tile_min = Vector3::new(ox, oy, f32::NEG_INFINITY);
    let tile_max = Vector3::new(
        ox + OUTDOOR_TILE_SIZE_M,
        oy + OUTDOOR_TILE_SIZE_M,
        f32::INFINITY,
    );
    // Collect vertical `Outdoor` portal polygons overlapping this tile so we both select fine
    // building voxel resolution and seal open doorway holes against hollow BuildingShell leaks.
    let mut outdoor_portal_seals: Vec<Vec<Vector3>> = Vec::new();
    for vol in asset.static_geometry.cell_volumes() {
        for portal in &vol.portals {
            if !matches!(portal.target, CellCollisionPortalTarget::Outdoor)
                || portal.aperture_vertices.len() < 3
            {
                continue;
            }
            let mut min_x = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            let mut min_z = f32::INFINITY;
            let mut max_z = f32::NEG_INFINITY;
            let mut verts = Vec::with_capacity(portal.aperture_vertices.len());
            for &raw_v in &portal.aperture_vertices {
                let v = vol.placement.origin + vol.placement.orientation.rotate_vector(raw_v);
                min_x = min_x.min(v.x);
                max_x = max_x.max(v.x);
                min_y = min_y.min(v.y);
                max_y = max_y.max(v.y);
                min_z = min_z.min(v.z);
                max_z = max_z.max(v.z);
                verts.push(v);
            }
            if (max_z - min_z) < HORIZONTAL_PORTAL_MAX_HEIGHT_M {
                continue;
            }
            if max_x >= tile_min.x - 1e-3
                && min_x <= tile_max.x + 1e-3
                && max_y >= tile_min.y - 1e-3
                && min_y <= tile_max.y + 1e-3
            {
                outdoor_portal_seals.push(verts);
            }
        }
    }

    let has_building_shell = !outdoor_portal_seals.is_empty()
        || asset.static_geometry.colliders.iter().any(|collider| {
            matches!(
                collider.source_placement,
                StaticColliderPlacement::BuildingShell { .. }
            ) && {
                let b = collider.geometry.bounds;
                b.maximum().x >= tile_min.x
                    && b.minimum().x <= tile_max.x
                    && b.maximum().y >= tile_min.y
                    && b.minimum().y <= tile_max.y
            }
        });
    let cs = if has_building_shell {
        OUTDOOR_BUILDING_VOXEL_CS
    } else {
        OUTDOOR_VOXEL_CS
    };
    let dim = (OUTDOOR_TILE_SIZE_M / cs).round() as usize;
    let mut hf = MultiSpanHeightfield::new(ox, oy, dim, dim, cs);

    // Rasterize the 2x2 authored terrain cells (each 24m x 24m) covering this 48m x 48m tile.
    let cx0 = usize::from(tx) * 2;
    let cy0 = usize::from(ty) * 2;
    for cy in cy0..(cy0 + 2).min(TERRAIN_GRID_CELLS) {
        for cx in cx0..(cx0 + 2).min(TERRAIN_GRID_CELLS) {
            let cell_idx = cy * TERRAIN_GRID_CELLS + cx;
            if let Some(cell) = asset.terrain.cells.get(cell_idx) {
                let immersed = cell.triangles(TerrainCollisionSurfaceKind::Immersed);
                for (i, tri) in immersed.iter().enumerate() {
                    let is_water = cell.triangle_is_water(i);
                    let walkable = tri.normal.z >= RETAIL_WALKABLE_NORMAL_Z;
                    hf.rasterize_triangle(
                        tri.vertices[0],
                        tri.vertices[1],
                        tri.vertices[2],
                        walkable,
                        is_water,
                        tri.normal.z,
                    );
                }
            }
        }
    }

    // Rasterize ONLY outdoor colliders (never indoor EnvCells — preserves non-Euclidean tunnels).
    for collider in &asset.static_geometry.colliders {
        let is_outdoor = matches!(
            collider.source_placement,
            StaticColliderPlacement::OutdoorExplicit { .. }
                | StaticColliderPlacement::OutdoorGenerated { .. }
                | StaticColliderPlacement::BuildingShell { .. }
        );
        if is_outdoor {
            hf.rasterize_collider(collider, tile_min, tile_max);
        }
    }

    // Seal vertical Outdoor doorway openings AFTER outdoor colliders so real BuildingShell wall
    // columns at the jambs retain erosion while open doorway columns block outdoor-to-outdoor
    // leaks into hollow BuildingShell interiors.
    for verts in &outdoor_portal_seals {
        hf.rasterize_portal_seal(verts);
    }

    hf.build_nav_tile()
}

fn build_indoor_cell_tile(
    vol: &CellVolume,
    own_colliders: &[&PlacedCollider],
    neighbor_colliders: &[&PlacedCollider],
) -> NavTile {
    if own_colliders.is_empty() && neighbor_colliders.is_empty() {
        return NavTile { quads: Vec::new() };
    }

    // Derive cell bounds from own colliders AND authored portal apertures so upper-air
    // stairwell/atrium cells (whose walkable floor lives in the cell directly below) receive
    // accurate XY/Z bounds and rasterize the adjacent floor polygon cleanly.
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut min_z = f32::INFINITY;
    let mut max_z = f32::NEG_INFINITY;
    for c in own_colliders {
        let b = c.geometry.bounds;
        min_x = min_x.min(b.minimum().x);
        min_y = min_y.min(b.minimum().y);
        max_x = max_x.max(b.maximum().x);
        max_y = max_y.max(b.maximum().y);
        min_z = min_z.min(b.minimum().z);
        max_z = max_z.max(b.maximum().z);
    }
    // Track whether this cell has a horizontal floor/ceiling portal (stairwell, atrium) while
    // computing portal bounds in a single pass. Vertical-portal cells (rooms, doorways, windows,
    // bar-counter apertures) clamp neighbor rasterization near `min_z` so lower adjacent room
    // floors do not leak ghost walkable quads into elevated window/counter cells.
    let mut has_horizontal_portal = false;
    for portal in &vol.portals {
        let mut pz_min = f32::INFINITY;
        let mut pz_max = f32::NEG_INFINITY;
        for &raw_v in &portal.aperture_vertices {
            let v = vol.placement.origin + vol.placement.orientation.rotate_vector(raw_v);
            min_x = min_x.min(v.x);
            min_y = min_y.min(v.y);
            max_x = max_x.max(v.x);
            max_y = max_y.max(v.y);
            min_z = min_z.min(v.z);
            max_z = max_z.max(v.z);
            pz_min = pz_min.min(v.z);
            pz_max = pz_max.max(v.z);
        }
        if portal.aperture_vertices.len() >= 3 && (pz_max - pz_min) < HORIZONTAL_PORTAL_MAX_HEIGHT_M
        {
            has_horizontal_portal = true;
        }
    }
    if !min_x.is_finite() || !max_x.is_finite() {
        return NavTile { quads: Vec::new() };
    }

    const MAX_INDOOR_GRID_DIM: usize = 256;
    let pad = INDOOR_VOXEL_CS;
    min_x -= pad;
    min_y -= pad;
    max_x += pad;
    max_y += pad;
    // Scale voxel size up only if an unusually large cavern EnvCell exceeds 256 * 0.40m = 102.4m
    // so the tile footprint is never truncated.
    let max_span = (max_x - min_x).max(max_y - min_y);
    let cs = INDOOR_VOXEL_CS.max(max_span / (MAX_INDOOR_GRID_DIM as f32));
    let width = (((max_x - min_x) / cs).ceil() as usize).clamp(2, MAX_INDOOR_GRID_DIM);
    let height = (((max_y - min_y) / cs).ceil() as usize).clamp(2, MAX_INDOOR_GRID_DIM);
    let mut hf = MultiSpanHeightfield::new(min_x, min_y, width, height, cs);

    let tile_min = Vector3::new(min_x, min_y, min_z - 1.5);
    let tile_max = Vector3::new(max_x, max_y, max_z + 1.5);
    for c in own_colliders {
        hf.rasterize_collider(c, tile_min, tile_max);
    }
    let neighbor_min_z = if has_horizontal_portal {
        min_z - 1.5
    } else {
        min_z - RETAIL_GROUNDED_STEP_UP_M
    };
    let neighbor_tile_min = Vector3::new(min_x, min_y, neighbor_min_z);
    for c in neighbor_colliders {
        hf.rasterize_collider(c, neighbor_tile_min, tile_max);
    }

    hf.build_nav_tile()
}
