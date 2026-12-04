//! Prepared navigation scenes (terrain, outdoor static objects/buildings/scenery, room shells,
//! instanced indoor static objects, and cell containment), projected into the existing
//! collision/containment products.
//!
//! This layer owns archive decoding and shared geometry residency, never movement policy. The
//! simulation coordinator continues to own scene scheduling and active landblock retention.

use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, ensure};

use crate::{
    CellCollisionPortal, CellCollisionPortalTarget, CellVisibility, CellVolume, ColliderScale,
    LandblockColliders, LandblockCollisionAsset, LandblockObjectSourceFamily, LandblockPlacement,
    LandblockSceneClass, OutdoorBuildingTransit, PlacedCollider, SceneryTemplateParams,
    StaticColliderPlacement, StaticObjectColliderPart, TerrainCollisionGrid,
    TerrainCollisionSurface, append_static_object_parts,
    generated_scenery::{
        SceneryLookup, SceneryTerrainView, cell_for_local_position, resolve_generated_scenery_core,
    },
    navigation_bundle::{
        NavigationArchive, NavigationCell, NavigationRoomGeometry, NavigationSceneryCatalog,
        NavigationTerrain,
    },
    normalize_landblock_id,
};

type EnvironmentGeometry = BTreeMap<u32, NavigationRoomGeometry>;
type ObjectGeometry = Arc<[StaticObjectColliderPart]>;

struct CatalogSceneryLookup<'a> {
    catalog: &'a NavigationSceneryCatalog,
}

impl SceneryLookup for CatalogSceneryLookup<'_> {
    fn scene_ids_for_sample(&self, terrain_type: usize, scenery_type: usize) -> Option<&[u32]> {
        let scene_info_index = self
            .catalog
            .terrain_scene_types
            .get(terrain_type)
            .and_then(|indices| indices.get(scenery_type))
            .copied()?;
        self.catalog
            .scene_types
            .get(scene_info_index as usize)
            .map(Vec::as_slice)
    }

    fn scene_templates(&mut self, scene_id: u32) -> Result<Cow<'_, [SceneryTemplateParams]>> {
        let templates = self.catalog.scenes.get(&scene_id).with_context(|| {
            format!("navigation scenery catalog is missing Scene 0x{scene_id:08X}")
        })?;
        Ok(Cow::Borrowed(templates.as_slice()))
    }

    fn source_within_landblock(
        &mut self,
        source_did: u32,
        _source_family: LandblockObjectSourceFamily,
        frame: &LandblockPlacement,
    ) -> Result<bool> {
        let source = self.catalog.sources.get(&source_did).with_context(|| {
            format!("navigation scenery catalog is missing boundary for DID 0x{source_did:08X}")
        })?;
        Ok(source.boundary.within_landblock(frame))
    }
}

/// Thread-safe prepared navigation source, with immutable shapes shared across cell instances.
pub struct NavigationSceneSource {
    archive: NavigationArchive,
    /// Source Environment identities bound this cache; the full corpus has 769 small chunks.
    environments: Mutex<BTreeMap<u32, Arc<EnvironmentGeometry>>>,
    /// Source `GfxObj`/`SetupModel` identities for solid static objects across indoor and outdoor scenes.
    objects: Mutex<BTreeMap<u32, ObjectGeometry>>,
    /// Lazily decoded singleton generated-scenery catalog (`None` outer = not loaded yet).
    scenery_catalog: Mutex<Option<Option<Arc<NavigationSceneryCatalog>>>>,
}

impl NavigationSceneSource {
    /// Uses an already selected archive; callers verify its bootstrap companion when opening it.
    pub fn new(archive: NavigationArchive) -> Self {
        Self {
            archive,
            environments: Mutex::new(BTreeMap::new()),
            objects: Mutex::new(BTreeMap::new()),
            scenery_catalog: Mutex::new(None),
        }
    }

    /// Resolves geographic coverage without loading room structures or retail records.
    pub fn load_scene_class(&self, raw_owner: u32) -> Result<Option<LandblockSceneClass>> {
        Ok(self
            .archive
            .terrain(normalize_landblock_id(raw_owner))?
            .map(|terrain| terrain.scene_class))
    }

    /// Loads terrain, outdoor static colliders (explicit, generated scenery, building shells),
    /// placed room shells, indoor static colliders, and containment in exact
    /// `LandblockColliderAssembler` order. Missing coverage returns `None`.
    /// Missing references inside available coverage are errors, never open space.
    pub fn load_collision(&self, raw_owner: u32) -> Result<Option<LandblockCollisionAsset>> {
        let owner = normalize_landblock_id(raw_owner);
        let Some(terrain) = self.archive.terrain(owner)? else {
            return Ok(None);
        };
        let cells = match self.archive.cells(owner)? {
            Some(cells) => cells,
            None if terrain.scene_class == LandblockSceneClass::OutdoorOnly => Vec::new(),
            None => anyhow::bail!("navigation owner 0x{owner:08X} is missing its cell block"),
        };
        ensure!(
            cells.is_empty() == (terrain.scene_class == LandblockSceneClass::OutdoorOnly),
            "navigation owner 0x{owner:08X} cell coverage contradicts its scene class"
        );
        let claims = building_claims(&terrain, &cells)?;
        let mut colliders = Vec::new();
        let mut volumes = Vec::with_capacity(cells.len());
        let unit_scale = ColliderScale::uniform(1.0)?;

        // Match LandblockColliderAssembler::assemble_outdoor order: explicit -> generated -> buildings.
        if terrain.scene_class != LandblockSceneClass::DungeonOnly {
            for object in &terrain.explicit_objects {
                let parts = self.object_geometry(object.source_did).with_context(|| {
                    format!(
                        "navigation owner 0x{owner:08X} outdoor static object {} references missing DID 0x{:08X}",
                        object.source_index, object.source_did
                    )
                })?;
                append_static_object_parts(
                    &mut colliders,
                    &parts,
                    &object.placement,
                    unit_scale,
                    StaticColliderPlacement::OutdoorExplicit {
                        source_index: object.source_index,
                    },
                    object.source_did,
                )?;
            }

            if let Some(catalog) = self.scenery_catalog()? {
                let occupied_points =
                    terrain
                        .explicit_objects
                        .iter()
                        .map(|object| (object.placement.origin.x, object.placement.origin.y))
                        .chain(terrain.visual_explicit_points.iter().map(|&[x, y]| (x, y)))
                        .chain(terrain.buildings.iter().map(|building| {
                            (building.placement.origin.x, building.placement.origin.y)
                        }))
                        .collect::<Vec<_>>();
                let occupied_building_cells = terrain
                    .buildings
                    .iter()
                    .map(|building| {
                        cell_for_local_position(
                            building.placement.origin.x,
                            building.placement.origin.y,
                        )
                    })
                    .collect::<HashSet<_>>();
                let view = SceneryTerrainView {
                    grid_size: terrain.grid_size,
                    tile_size: terrain.tile_size,
                    heights: &terrain.heights,
                    terrain_samples: &terrain.terrain_samples,
                    cell_diagonals: &terrain.cell_diagonals,
                };
                let mut lookup = CatalogSceneryLookup {
                    catalog: catalog.as_ref(),
                };
                let generated = resolve_generated_scenery_core(
                    owner,
                    &view,
                    occupied_points,
                    &occupied_building_cells,
                    &mut lookup,
                )?;
                for (source_index, object) in generated.objects.iter().enumerate() {
                    let source = catalog.sources.get(&object.source_did).with_context(|| {
                        format!(
                            "navigation scenery catalog is missing source entry for DID 0x{:08X}",
                            object.source_did
                        )
                    })?;
                    if !source.has_collision {
                        continue;
                    }
                    let parts = self.object_geometry(object.source_did).with_context(|| {
                        format!(
                            "navigation owner 0x{owner:08X} generated scenery {source_index} references missing DID 0x{:08X}",
                            object.source_did
                        )
                    })?;
                    let whole_object_scale =
                        ColliderScale::uniform(object.scale).with_context(|| {
                            format!(
                                "navigation owner 0x{owner:08X} generated scenery {source_index} has invalid scale {}",
                                object.scale
                            )
                        })?;
                    append_static_object_parts(
                        &mut colliders,
                        &parts,
                        &object.placement,
                        whole_object_scale,
                        StaticColliderPlacement::OutdoorGenerated { source_index },
                        object.source_did,
                    )?;
                }
            }

            for building in &terrain.buildings {
                let Some(source_did) = building.source_did else {
                    continue;
                };
                let parts = self.object_geometry(source_did).with_context(|| {
                    format!(
                        "navigation owner 0x{owner:08X} building {} references missing DID 0x{source_did:08X}",
                        building.source_index
                    )
                })?;
                append_static_object_parts(
                    &mut colliders,
                    &parts,
                    &building.placement,
                    unit_scale,
                    StaticColliderPlacement::BuildingShell {
                        source_index: building.source_index,
                    },
                    source_did,
                )?;
            }
        }

        // Preserve LandblockColliderAssembler's shell-then-objects ordering for each interior cell.
        for cell in &cells {
            let cell_id = (owner & 0xffff_0000) | u32::from(cell.selector);
            let environment = self.environment(cell.structure.environment_id)?;
            let room = environment
                .get(&cell.structure.local_selector)
                .with_context(|| {
                    format!(
                        "navigation cell {:08X}/{:04X} references missing structure {:?}",
                        owner, cell.selector, cell.structure
                    )
                })?;
            if let Some(shape) = &room.shell {
                colliders.push(PlacedCollider::new(
                    Arc::clone(shape),
                    cell.placement,
                    unit_scale,
                    StaticColliderPlacement::EnvCellShell { cell_id },
                )?);
            }
            for object in &cell.static_objects {
                let parts = self.object_geometry(object.source_did).with_context(|| {
                    format!(
                        "navigation cell {:08X}/{:04X} static object {} references missing DID 0x{:08X}",
                        owner, cell.selector, object.source_index, object.source_did
                    )
                })?;
                append_static_object_parts(
                    &mut colliders,
                    &parts,
                    &object.placement,
                    unit_scale,
                    StaticColliderPlacement::IndoorStatic {
                        source_cell_id: cell_id,
                        source_index: object.source_index,
                    },
                    object.source_did,
                )?;
            }
            let portals = cell
                .portals
                .iter()
                .enumerate()
                .map(|(index, portal)| {
                    let aperture = room.portals.get(&portal.polygon_id).with_context(|| {
                        format!(
                            "navigation cell {:08X}/{:04X} portal {index} has no aperture {}",
                            owner, cell.selector, portal.polygon_id
                        )
                    })?;
                    let target = if portal.flags & 0x04 != 0 {
                        CellCollisionPortalTarget::Outdoor
                    } else {
                        ensure!(
                            cells
                                .binary_search_by_key(&portal.other_cell_id, |cell| cell.selector)
                                .is_ok(),
                            "navigation cell {:08X}/{:04X} portal {index} targets missing cell {:04X}",
                            owner,
                            cell.selector,
                            portal.other_cell_id
                        );
                        CellCollisionPortalTarget::EnvCell(portal.other_cell_id)
                    };
                    Ok(CellCollisionPortal {
                        plane: aperture.plane,
                        aperture_vertices: aperture.vertices.clone(),
                        // Reciprocal clipping is a visibility product, not a contact/traversal input.
                        reciprocal_visibility_vertices: None,
                        positive_side: portal.flags & 0x02 == 0,
                        target,
                        outdoor_building: claims.get(&(cell.selector, index)).copied(),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            volumes.push(CellVolume {
                visibility: CellVisibility {
                    visible_cell_selectors: cell.visible_cell_selectors.clone(),
                    seen_outside: cell.seen_outside,
                },
                cell_selector: cell.selector,
                placement: cell.placement,
                planes: room.planes.clone(),
                portals,
            });
        }
        let surface = match terrain.scene_class {
            LandblockSceneClass::DungeonOnly => TerrainCollisionSurface::empty(),
            LandblockSceneClass::OutdoorOnly | LandblockSceneClass::OutdoorWithEnvCells => {
                TerrainCollisionSurface::from_grid(TerrainCollisionGrid {
                    grid_size: terrain.grid_size,
                    tile_size: terrain.tile_size,
                    heights: &terrain.heights,
                    terrain_samples: &terrain.terrain_samples,
                    cell_diagonals: &terrain.cell_diagonals,
                })?
            }
        };
        Ok(Some(LandblockCollisionAsset {
            landblock_id: owner,
            terrain: surface,
            static_geometry: LandblockColliders::new(colliders, volumes),
        }))
    }

    fn environment(&self, id: u32) -> Result<Arc<EnvironmentGeometry>> {
        if let Some(rooms) = self
            .environments
            .lock()
            .expect("navigation geometry cache lock should not be poisoned")
            .get(&id)
        {
            return Ok(Arc::clone(rooms));
        }
        // Positioned reads and decoding do not hold the cache lock. If workers race, return the
        // first inserted product so every instance still shares the same immutable shapes.
        let rooms = Arc::new(
            self.archive
                .room_geometry(id)?
                .with_context(|| format!("navigation is missing Environment 0x{id:08X}"))?,
        );
        Ok(Arc::clone(
            self.environments
                .lock()
                .expect("navigation geometry cache lock should not be poisoned")
                .entry(id)
                .or_insert(rooms),
        ))
    }

    fn object_geometry(&self, source_did: u32) -> Result<ObjectGeometry> {
        if let Some(parts) = self
            .objects
            .lock()
            .expect("navigation object geometry cache lock should not be poisoned")
            .get(&source_did)
        {
            return Ok(Arc::clone(parts));
        }
        // Positioned reads and decoding do not hold the cache lock. If workers race, return the
        // first inserted product so every instance still shares the same immutable shapes.
        let parts: ObjectGeometry = self
            .archive
            .object_geometry(source_did)?
            .with_context(|| format!("navigation is missing object geometry 0x{source_did:08X}"))?
            .into();
        Ok(Arc::clone(
            self.objects
                .lock()
                .expect("navigation object geometry cache lock should not be poisoned")
                .entry(source_did)
                .or_insert(parts),
        ))
    }

    fn scenery_catalog(&self) -> Result<Option<Arc<NavigationSceneryCatalog>>> {
        if let Some(cached) = self
            .scenery_catalog
            .lock()
            .expect("navigation scenery catalog lock should not be poisoned")
            .as_ref()
        {
            return Ok(cached.as_ref().map(Arc::clone));
        }
        let loaded = self.archive.scenery_catalog()?.map(Arc::new);
        let mut guard = self
            .scenery_catalog
            .lock()
            .expect("navigation scenery catalog lock should not be poisoned");
        let entry = guard.get_or_insert(loaded);
        Ok(entry.as_ref().map(Arc::clone))
    }
}

fn building_claims(
    terrain: &NavigationTerrain,
    cells: &[NavigationCell],
) -> Result<BTreeMap<(u16, usize), OutdoorBuildingTransit>> {
    let mut claims = BTreeMap::new();
    for (building_index, building) in terrain.buildings.iter().enumerate() {
        for portal in &building.portals {
            let target = cells
                .binary_search_by_key(&portal.other_cell_id, |cell| cell.selector)
                .ok()
                .and_then(|index| cells.get(index))
                .with_context(|| {
                    format!(
                        "navigation building {building_index} targets missing cell {:04X}",
                        portal.other_cell_id
                    )
                })?;
            let portal_index = usize::from(portal.other_portal_id);
            let entry = target.portals.get(portal_index).with_context(|| {
                format!(
                    "navigation building {building_index} targets missing portal {portal_index}"
                )
            })?;
            ensure!(
                entry.flags & 0x04 != 0,
                "navigation building {building_index} targets a non-outside portal"
            );
            ensure!(
                claims
                    .insert(
                        (target.selector, portal_index),
                        OutdoorBuildingTransit {
                            building_index,
                            building_origin: building.placement.origin,
                        }
                    )
                    .is_none(),
                "multiple navigation buildings claim cell {:04X} portal {portal_index}",
                target.selector
            );
        }
    }
    Ok(claims)
}

#[cfg(test)]
mod tests;
