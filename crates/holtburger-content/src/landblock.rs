use anyhow::{Context, Result, ensure};
use holtburger_common::math::{Quaternion, Vector3};
use holtburger_dat::landblock::{CellLandblock, Frame, LandblockInfo};
use holtburger_dat::{EOR_CELL_NAMESPACE, ResourceKey};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::{ActiveRegionData, ContentDecodeCache, ContentRepository, TerrainCellDiagonals};

const LANDBLOCK_GRID_SIZE: usize = 9;
const LANDBLOCK_TILE_SIZE: f32 = 24.0;

/// Normalizes any landblock-owned cell DID to its CellLandblock root DID.
pub fn normalize_landblock_id(raw_landblock_id: u32) -> u32 {
    (raw_landblock_id & 0xffff_0000) | 0xffff
}

/// Complete shallow content facts for one outdoor landblock.
#[derive(Debug, Clone)]
pub struct LandblockAsset {
    /// Normalized CellLandblock DID (`0xXXYYFFFF`).
    pub landblock_id: u32,
    /// Closed scene-content class used to choose outdoor and EnvCell demand.
    pub scene_class: LandblockSceneClass,
    /// Canonical authored terrain and resolved height samples.
    pub terrain: LandblockTerrain,
    /// Every explicit object placement authored by LandblockInfo.
    pub explicit_objects: Vec<LandblockObject>,
    /// Every building placement and its authored transition metadata.
    pub buildings: Vec<LandblockBuilding>,
    /// Ordered references to the landblock's EnvCell records.
    pub env_cell_refs: Vec<LandblockEnvCellRef>,
    /// Ordered landblock restriction-table entries.
    pub restrictions: Vec<LandblockRestriction>,
}

/// Static scene-content classification for one normalized landblock owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandblockSceneClass {
    /// The owner has no traversable outdoor surface and is composed only of EnvCells.
    DungeonOnly,
    /// The owner is outdoor-capable and has no authored EnvCells.
    OutdoorOnly,
    /// The owner is outdoor-capable and also has authored EnvCells.
    OutdoorWithEnvCells,
}

/// Authored landblock terrain transposed into row-major order.
#[derive(Debug, Clone)]
pub struct LandblockTerrain {
    /// Number of vertices on either side of the square terrain grid.
    pub grid_size: usize,
    /// World-space distance between neighboring terrain vertices.
    pub tile_size: f32,
    /// Authored indices into the active region's height table.
    pub height_indices: Vec<u8>,
    /// World-space heights resolved from `height_indices`.
    pub heights: Vec<f32>,
    /// Authored packed terrain samples corresponding to the height vertices.
    pub terrain_samples: Vec<u16>,
    /// Retail's canonical triangle diagonal for each of the 8x8 terrain cells.
    pub cell_diagonals: TerrainCellDiagonals,
}

/// One explicit outdoor object placement.
#[derive(Debug, Clone)]
pub struct LandblockObject {
    /// Stable ordinal in `LandblockInfo.objects`.
    pub source_index: usize,
    /// Authored object DID, including unsupported DID families.
    pub source_did: u32,
    /// Coarse DID-family classification without filtering the source record.
    pub source_family: LandblockObjectSourceFamily,
    /// Authored landblock-local placement.
    pub placement: LandblockPlacement,
}

/// One outdoor building placement and its authored portal facts.
#[derive(Debug, Clone)]
pub struct LandblockBuilding {
    /// Stable ordinal in `LandblockInfo.buildings`.
    pub source_index: usize,
    /// Authored building model DID, including unsupported DID families.
    pub source_did: u32,
    /// Coarse DID-family classification without filtering the source record.
    pub source_family: LandblockObjectSourceFamily,
    /// Authored landblock-local placement.
    pub placement: LandblockPlacement,
    /// Authored building BSP leaf count.
    pub num_leaves: u32,
    /// Ordered building-transition records.
    pub portals: Vec<LandblockBuildingPortal>,
}

/// One building transition record authored in LandblockInfo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandblockBuildingPortal {
    /// Stable ordinal in the owning building's portal vector.
    pub source_index: usize,
    /// Raw authored portal flags.
    pub flags: u16,
    /// Raw authored target cell selector.
    pub other_cell_id: u16,
    /// Raw authored target portal selector.
    pub other_portal_id: u16,
    /// Raw authored local EnvCell selectors.
    pub stab_cell_ids: Vec<u16>,
    /// Full EnvCell DIDs derived from `stab_cell_ids`.
    pub linked_env_cell_ids: Vec<u32>,
}

/// Shallow reference to one EnvCell owned by the landblock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LandblockEnvCellRef {
    /// Stable selector offset from 0x0100, including cells beyond LandblockInfo's range.
    pub source_index: u32,
    /// Full EnvCell DID.
    pub env_cell_id: u32,
}

/// One restriction-table association.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LandblockRestriction {
    /// Authored cell identity used as the restriction-table key.
    pub cell_id: u32,
    /// Authored restriction object DID.
    pub restriction_object_id: u32,
}

/// Authored placement in Asheron's Call landblock-local coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LandblockPlacement {
    /// Local translation.
    pub origin: Vector3,
    /// Local rotation.
    pub orientation: Quaternion,
}

impl LandblockPlacement {
    /// Transforms a landblock-local point into the placed asset's authored coordinate space.
    pub fn to_local_space(&self, landblock_point: Vector3) -> Vector3 {
        self.orientation
            .conjugate()
            .rotate_vector(landblock_point - self.origin)
    }
}

/// Coarse identity family for an authored outdoor object DID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandblockObjectSourceFamily {
    /// Direct GfxObj (`0x01`) reference.
    GfxObj,
    /// SetupModel (`0x02`) reference.
    SetupModel,
    /// Any other authored DID family, preserved losslessly.
    Other(u8),
}

impl LandblockObjectSourceFamily {
    pub fn from_did(did: u32) -> Self {
        match (did >> 24) as u8 {
            0x01 => Self::GfxObj,
            0x02 => Self::SetupModel,
            family => Self::Other(family),
        }
    }
}

/// Builds shallow landblock facts without opening referenced deep assets.
#[derive(Debug, Default, Clone, Copy)]
pub struct LandblockAssetAssembler;

impl LandblockAssetAssembler {
    /// Loads and assembles one normalized landblock.
    ///
    /// `None` means the CellLandblock itself is absent. Once that source exists, decode and
    /// invariant failures are errors. `CellLandblock.has_objects` controls whether the matching
    /// LandblockInfo is required and prevents an unnecessary missing-record read for empty blocks.
    pub fn assemble(
        self,
        content: &ContentRepository,
        decode_cache: &ContentDecodeCache,
        active_region: &ActiveRegionData,
        raw_landblock_id: u32,
    ) -> Result<Option<LandblockAsset>> {
        let Some((landblock, info)) =
            load_landblock_records(content, decode_cache, raw_landblock_id)?
        else {
            return Ok(None);
        };
        let landblock_id = landblock.id;
        let terrain = assemble_terrain(&landblock, &active_region.descriptor)?;

        Ok(Some(assemble_from_records(
            landblock_id,
            terrain,
            info.as_deref(),
            content.archived_env_cells(landblock_id),
        )))
    }
}

/// Reads a landblock's authored terrain without loading objects, buildings, or interior records.
/// Only a missing CellLandblock returns `None`; scene classification does not filter terrain.
pub fn read_landblock_terrain(
    content: &ContentRepository,
    decode_cache: &ContentDecodeCache,
    active_region: &ActiveRegionData,
    raw_landblock_id: u32,
) -> Result<Option<LandblockTerrain>> {
    load_landblock(content, decode_cache, raw_landblock_id)?
        .map(|landblock| assemble_terrain(&landblock, &active_region.descriptor))
        .transpose()
}

/// Reads a landblock's outdoor terrain collision surface without loading objects, buildings, or
/// interior cell geometry.
///
/// Matches `LandblockAssetAssembler` and `NavigationSceneSource` by returning
/// `Some(TerrainCollisionSurface::empty())` for `LandblockSceneClass::DungeonOnly` landblocks so
/// non-resident dungeon blocks never appear as walkable flat ground during outdoor pathing.
pub fn read_outdoor_terrain_surface(
    content: &ContentRepository,
    decode_cache: &ContentDecodeCache,
    active_region: &ActiveRegionData,
    raw_landblock_id: u32,
) -> Result<Option<crate::TerrainCollisionSurface>> {
    let Some(landblock) = load_landblock(content, decode_cache, raw_landblock_id)? else {
        return Ok(None);
    };
    let landblock_id = landblock.id;
    let terrain = assemble_terrain(&landblock, &active_region.descriptor)?;
    if terrain.height_indices.iter().all(|&height| height == 0) {
        let info = if landblock.has_objects == 0 {
            None
        } else {
            let info_id = landblock_id & 0xffff_fffe;
            Some(
                decode_cache
                    .landblock_info(content, info_id)
                    .with_context(|| {
                        format!(
                            "CellLandblock 0x{landblock_id:08X} promises required LandblockInfo 0x{info_id:08X}"
                        )
                    })?,
            )
        };
        let declared_cells = info.as_deref().map_or(0, |info| info.num_cells);
        let archived_cells = content.archived_env_cells(landblock_id).len() as u32;
        let building_count = info.as_deref().map_or(0, |info| info.buildings.len());
        if classify_landblock_scene(
            landblock_id,
            &terrain.height_indices,
            declared_cells.max(archived_cells),
            building_count,
        ) == LandblockSceneClass::DungeonOnly
        {
            return Ok(Some(crate::TerrainCollisionSurface::empty()));
        }
    }
    crate::TerrainCollisionSurface::from_terrain(&terrain).map(Some)
}

/// Load and validate the terrain root independently of optional scene products.
fn load_landblock(
    content: &ContentRepository,
    decode_cache: &ContentDecodeCache,
    raw_landblock_id: u32,
) -> Result<Option<std::sync::Arc<CellLandblock>>> {
    let landblock_id = normalize_landblock_id(raw_landblock_id);
    let landblock_key = ResourceKey::new(EOR_CELL_NAMESPACE, landblock_id);
    if content.resource_metadata(landblock_key).is_none() {
        return Ok(None);
    }
    let landblock = decode_cache
        .cell_landblock(content, landblock_id)
        .with_context(|| format!("Could not load CellLandblock 0x{landblock_id:08X}"))?;
    ensure!(
        landblock.id == landblock_id,
        "CellLandblock source 0x{landblock_id:08X} decoded record id 0x{:08X}",
        landblock.id
    );
    Ok(Some(landblock))
}

/// Validated terrain and scene metadata used by shallow scene assembly.
type LandblockRecords = (
    std::sync::Arc<CellLandblock>,
    Option<std::sync::Arc<LandblockInfo>>,
);

fn load_landblock_records(
    content: &ContentRepository,
    decode_cache: &ContentDecodeCache,
    raw_landblock_id: u32,
) -> Result<Option<LandblockRecords>> {
    let Some(landblock) = load_landblock(content, decode_cache, raw_landblock_id)? else {
        return Ok(None);
    };
    let landblock_id = landblock.id;

    let info = if landblock.has_objects == 0 {
        None
    } else {
        let info_id = landblock_id & 0xffff_fffe;
        Some(
                decode_cache
                    .landblock_info(content, info_id)
                    .with_context(|| {
                        format!(
                            "CellLandblock 0x{landblock_id:08X} promises required LandblockInfo 0x{info_id:08X}"
                        )
                    })?,
            )
    };

    if let Some(info) = &info {
        let expected_id = landblock_id & 0xffff_fffe;
        ensure!(
            info.id == expected_id,
            "LandblockInfo source 0x{expected_id:08X} decoded record id 0x{:08X}",
            info.id
        );
    }

    Ok(Some((landblock, info)))
}

fn assemble_terrain(
    landblock: &CellLandblock,
    active_region: &holtburger_dat::file_type::RegionDesc,
) -> Result<LandblockTerrain> {
    let expected_sample_count = LANDBLOCK_GRID_SIZE * LANDBLOCK_GRID_SIZE;
    ensure!(
        landblock.height.len() == expected_sample_count,
        "CellLandblock 0x{:08X} has {} height indices; expected {expected_sample_count}",
        landblock.id,
        landblock.height.len()
    );
    ensure!(
        landblock.terrain.len() == expected_sample_count,
        "CellLandblock 0x{:08X} has {} terrain samples; expected {expected_sample_count}",
        landblock.id,
        landblock.terrain.len()
    );
    ensure!(
        active_region
            .land_defs
            .land_height_table
            .iter()
            .all(|height| height.is_finite()),
        "RegionDesc LandDefs.LandHeightTable contains a non-finite height"
    );

    let mut height_indices = Vec::with_capacity(expected_sample_count);
    let mut heights = Vec::with_capacity(expected_sample_count);
    let mut terrain_samples = Vec::with_capacity(expected_sample_count);
    for row in 0..LANDBLOCK_GRID_SIZE {
        for column in 0..LANDBLOCK_GRID_SIZE {
            let dat_index = column * LANDBLOCK_GRID_SIZE + row;
            let height_index = landblock.height[dat_index];
            height_indices.push(height_index);
            heights.push(active_region.land_defs.land_height_table[usize::from(height_index)]);
            terrain_samples.push(landblock.terrain[dat_index]);
        }
    }

    Ok(LandblockTerrain {
        grid_size: LANDBLOCK_GRID_SIZE,
        tile_size: LANDBLOCK_TILE_SIZE,
        height_indices,
        heights,
        terrain_samples,
        cell_diagonals: TerrainCellDiagonals::for_landblock(landblock.id),
    })
}

fn assemble_from_records(
    landblock_id: u32,
    terrain: LandblockTerrain,
    info: Option<&LandblockInfo>,
    archived_env_cells: &[u32],
) -> LandblockAsset {
    let explicit_objects = info
        .into_iter()
        .flat_map(|info| info.objects.iter())
        .enumerate()
        .map(|(source_index, object)| LandblockObject {
            source_index,
            source_did: object.id,
            source_family: LandblockObjectSourceFamily::from_did(object.id),
            placement: placement_from_frame(&object.frame),
        })
        .collect();
    let buildings: Vec<LandblockBuilding> = info
        .into_iter()
        .flat_map(|info| info.buildings.iter())
        .enumerate()
        .map(|(source_index, building)| LandblockBuilding {
            source_index,
            source_did: building.model_id,
            source_family: LandblockObjectSourceFamily::from_did(building.model_id),
            placement: placement_from_frame(&building.frame),
            num_leaves: building.num_leaves,
            portals: building
                .portals
                .iter()
                .enumerate()
                .map(|(portal_index, portal)| LandblockBuildingPortal {
                    source_index: portal_index,
                    flags: portal.flags,
                    other_cell_id: portal.other_cell_id,
                    other_portal_id: portal.other_portal_id,
                    stab_cell_ids: portal.stab_list.clone(),
                    linked_env_cell_ids: portal
                        .stab_list
                        .iter()
                        .map(|cell_id| (landblock_id & 0xffff_0000) | u32::from(*cell_id))
                        .collect(),
                })
                .collect(),
        })
        .collect();
    // Retail fetches the destination by ID before prefetching the metadata range. Our
    // whole-owner product includes archived cells beyond that range, while retaining missing
    // declared cells as errors.
    let env_cell_ids = (0..info.map_or(0, |info| info.num_cells))
        .map(|index| (landblock_id & 0xffff_0000) | (0x0100 + index))
        .chain(archived_env_cells.iter().copied())
        .collect::<BTreeSet<_>>();
    let scene_class = classify_landblock_scene(
        landblock_id,
        &terrain.height_indices,
        env_cell_ids.len() as u32,
        buildings.len(),
    );
    let env_cell_refs = env_cell_ids
        .into_iter()
        .map(|env_cell_id| LandblockEnvCellRef {
            source_index: (env_cell_id & 0xffff) - 0x0100,
            env_cell_id,
        })
        .collect();
    let mut restrictions = info
        .and_then(|info| info.restriction_tables.as_ref())
        .into_iter()
        .flat_map(|table| table.tables.iter())
        .map(|(cell_id, restriction_object_id)| LandblockRestriction {
            cell_id: *cell_id,
            restriction_object_id: *restriction_object_id,
        })
        .collect::<Vec<_>>();
    restrictions.sort_by_key(|restriction| restriction.cell_id);

    LandblockAsset {
        landblock_id,
        scene_class,
        terrain,
        explicit_objects,
        buildings,
        env_cell_refs,
        restrictions,
    }
}

/// Applies ACE's proven dungeon-only predicate, then retains exact EnvCell availability.
///
/// The northwest exception is evaluated before the authored terrain signature because those
/// water-cell edges are known to contain inconsistent height authoring. All other clauses are
/// jointly necessary: flat terrain alone, EnvCell presence alone, and an interior building alone
/// do not establish dungeon-only traversal.
fn classify_landblock_scene(
    landblock_id: u32,
    height_indices: &[u8],
    env_cell_count: u32,
    building_count: usize,
) -> LandblockSceneClass {
    let landblock_x = ((landblock_id >> 24) & 0xff) as u8;
    let landblock_y = ((landblock_id >> 16) & 0xff) as u8;
    if landblock_x < 0x08 && landblock_y > 0xf8 {
        return outdoor_scene_class(env_cell_count);
    }

    if height_indices.iter().any(|height| *height != 0)
        || env_cell_count == 0
        || building_count != 0
    {
        outdoor_scene_class(env_cell_count)
    } else {
        LandblockSceneClass::DungeonOnly
    }
}

fn outdoor_scene_class(env_cell_count: u32) -> LandblockSceneClass {
    if env_cell_count == 0 {
        LandblockSceneClass::OutdoorOnly
    } else {
        LandblockSceneClass::OutdoorWithEnvCells
    }
}

fn placement_from_frame(frame: &Frame) -> LandblockPlacement {
    LandblockPlacement {
        origin: frame.origin,
        orientation: frame.orientation,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use holtburger_common::math::{Quaternion, Vector3};
    use holtburger_dat::file_type::region::{GameTime, LandDefs, RegionDesc};
    use holtburger_dat::landblock::{BuildInfo, PortalInternal, RestrictionTable, Stab};
    use holtburger_dat::{DatFileType, HbaWriter};

    use super::*;

    #[test]
    fn shallow_assembly_transposes_terrain_and_preserves_all_authored_facts() {
        let mut height_table = [0.0; 256];
        for (index, height) in height_table.iter_mut().enumerate() {
            *height = index as f32 * 0.5;
        }
        let region = synthetic_region(height_table);
        let landblock = CellLandblock {
            id: 0xda55_ffff,
            has_objects: 1,
            terrain: (0..81).map(|index| 1_000 + index).collect(),
            height: (0..81).map(|index| index as u8).collect(),
            _align: (),
        };
        let info = LandblockInfo {
            id: 0xda55_fffe,
            num_cells: 2,
            objects: vec![Stab {
                id: 0x9900_0001,
                frame: identity_frame(1.0),
            }],
            pack_mask: 1,
            buildings: vec![BuildInfo {
                model_id: 0x0200_0001,
                frame: identity_frame(2.0),
                num_leaves: 3,
                portals: vec![PortalInternal {
                    flags: 4,
                    other_cell_id: 0x0100,
                    other_portal_id: 7,
                    stab_list: vec![0x0100, 0x0101],
                    _align: (),
                }],
            }],
            restriction_tables: Some(RestrictionTable {
                tables: HashMap::from([(0x0101, 0x5000_0002), (0x0100, 0x5000_0001)]),
            }),
        };

        let terrain =
            assemble_terrain(&landblock, &region).expect("synthetic terrain should assemble");
        let asset = assemble_from_records(landblock.id, terrain, Some(&info), &[]);

        assert_eq!(asset.scene_class, LandblockSceneClass::OutdoorWithEnvCells);
        assert_eq!(asset.terrain.height_indices[1], 9);
        assert_eq!(asset.terrain.heights[1], 4.5);
        assert_eq!(asset.terrain.terrain_samples[1], 1_009);
        assert_eq!(asset.explicit_objects.len(), 1);
        assert_eq!(
            asset.explicit_objects[0].source_family,
            LandblockObjectSourceFamily::Other(0x99)
        );
        assert_eq!(asset.buildings.len(), 1);
        assert_eq!(
            asset.buildings[0].portals[0].linked_env_cell_ids,
            vec![0xda55_0100, 0xda55_0101]
        );
        assert_eq!(
            asset.env_cell_refs,
            vec![
                LandblockEnvCellRef {
                    source_index: 0,
                    env_cell_id: 0xda55_0100,
                },
                LandblockEnvCellRef {
                    source_index: 1,
                    env_cell_id: 0xda55_0101,
                },
            ]
        );
        assert_eq!(asset.restrictions[0].cell_id, 0x0100);
        assert_eq!(asset.restrictions[1].cell_id, 0x0101);
    }

    #[test]
    fn shallow_assembly_rejects_non_finite_active_region_heights() {
        let mut height_table = [0.0; 256];
        height_table[2] = f32::NAN;
        let landblock = CellLandblock {
            id: 0xda55_ffff,
            has_objects: 0,
            terrain: vec![0; 81],
            height: vec![0; 81],
            _align: (),
        };

        let error = assemble_terrain(&landblock, &synthetic_region(height_table))
            .expect_err("non-finite region height tables should fail loudly");

        assert!(error.to_string().contains("non-finite"));
    }

    #[test]
    fn archive_discovery_includes_extra_cells_and_preserves_required_cell_failures() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("cells.hba");
        let mut writer = HbaWriter::new();
        for (owner, has_objects) in [(0x0007_ffff_u32, 1_u32), (0x0008_ffff, 0)] {
            let mut bytes = owner.to_le_bytes().to_vec();
            bytes.extend(has_objects.to_le_bytes());
            // Flat terrain: 81 u16 samples, 81 height bytes, then alignment.
            bytes.resize(
                (bytes.len() + LANDBLOCK_GRID_SIZE.pow(2) * 3).next_multiple_of(4),
                0,
            );
            writer
                .add(
                    EOR_CELL_NAMESPACE,
                    owner,
                    DatFileType::Landblock as u32,
                    bytes,
                )
                .unwrap();
            writer
                .add(
                    EOR_CELL_NAMESPACE,
                    (owner & 0xffff_0000) | 0x0219,
                    DatFileType::IndoorCell as u32,
                    vec![0],
                )
                .unwrap();
        }
        // Two declared cells, no objects, buildings, or restriction table.
        let info = [0x0007_fffe_u32, 2, 0, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        writer
            .add(
                EOR_CELL_NAMESPACE,
                0x0007_fffe,
                DatFileType::LandblockInfo as u32,
                info,
            )
            .unwrap();
        writer.write(&path).unwrap();
        let content = ContentRepository::from_hba_path(path).unwrap();
        let cache = ContentDecodeCache::new();
        let region = ActiveRegionData::new(Arc::new(synthetic_region([0.0; 256])));
        let asset = LandblockAssetAssembler
            .assemble(&content, &cache, &region, 0x0007_ffff)
            .unwrap()
            .unwrap();
        assert_eq!(asset.scene_class, LandblockSceneClass::DungeonOnly);
        assert_eq!(
            asset.env_cell_refs,
            vec![
                LandblockEnvCellRef {
                    source_index: 0,
                    env_cell_id: 0x0007_0100
                },
                LandblockEnvCellRef {
                    source_index: 1,
                    env_cell_id: 0x0007_0101
                },
                LandblockEnvCellRef {
                    source_index: 0x119,
                    env_cell_id: 0x0007_0219
                },
            ]
        );
        // A declared cell missing from the archive must still fail interior assembly.
        let error = crate::LandblockInteriorSystemAssembler
            .assemble(&content, &cache, &asset)
            .unwrap_err();
        assert!(format!("{error:#}").contains("Could not load required EnvCell 0x00070100"));
        // Cells discovered without metadata still participate in scene classification.
        let discovered = LandblockAssetAssembler
            .assemble(&content, &cache, &region, 0x0008_ffff)
            .unwrap()
            .unwrap();
        assert_eq!(discovered.scene_class, LandblockSceneClass::DungeonOnly);
        assert_eq!(
            discovered.env_cell_refs,
            vec![LandblockEnvCellRef {
                source_index: 0x119,
                env_cell_id: 0x0008_0219
            }]
        );
    }

    #[test]
    fn scene_class_matches_ace_predicate_env_cell_availability_and_northwest_exception() {
        let flat_heights = vec![0; LANDBLOCK_GRID_SIZE * LANDBLOCK_GRID_SIZE];

        assert_eq!(
            classify_landblock_scene(0x0005_ffff, &flat_heights, 817, 0),
            LandblockSceneClass::DungeonOnly
        );
        assert_eq!(
            classify_landblock_scene(0x0005_ffff, &flat_heights, 0, 0),
            LandblockSceneClass::OutdoorOnly
        );
        assert_eq!(
            classify_landblock_scene(0x0005_ffff, &flat_heights, 817, 1),
            LandblockSceneClass::OutdoorWithEnvCells
        );

        let mut non_flat_heights = flat_heights.clone();
        non_flat_heights[0] = 1;
        assert_eq!(
            classify_landblock_scene(0x0005_ffff, &non_flat_heights, 817, 0),
            LandblockSceneClass::OutdoorWithEnvCells
        );
        assert_eq!(
            classify_landblock_scene(0x07f9_ffff, &flat_heights, 817, 0),
            LandblockSceneClass::OutdoorWithEnvCells
        );
    }

    fn identity_frame(x: f32) -> Frame {
        Frame {
            origin: Vector3::new(x, 0.0, 0.0),
            orientation: Quaternion {
                w: 1.0,
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
        }
    }

    #[test]
    fn terrain_query_includes_dungeon_roots_without_loading_scene_records() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("terrain.hba");
        let mut writer = HbaWriter::new();
        // Record layout is ID/HasObjects, 81 u16 terrain samples, 81 height bytes, alignment.
        let record = |id: u32, has_objects: u32, nonflat: bool| {
            let mut bytes = Vec::new();
            bytes.extend(id.to_le_bytes());
            bytes.extend(has_objects.to_le_bytes());
            for vertex in 0..LANDBLOCK_GRID_SIZE.pow(2) {
                bytes.extend((vertex as u16 * 4).to_le_bytes());
            }
            bytes.extend(
                (0..LANDBLOCK_GRID_SIZE.pow(2))
                    .map(|vertex| if nonflat { vertex as u8 } else { 0 }),
            );
            bytes.resize(bytes.len().next_multiple_of(4), 0);
            bytes
        };
        for (id, has_objects, nonflat) in [
            (0x0105_ffff, 1, false),
            (0x0106_ffff, 0, true),
            (0x0107_ffff, 1, true),
        ] {
            writer
                .add(
                    EOR_CELL_NAMESPACE,
                    id,
                    DatFileType::Landblock as u32,
                    record(id, has_objects, nonflat),
                )
                .unwrap();
        }
        let mut info = Vec::new();
        info.extend(0x0105_fffe_u32.to_le_bytes());
        info.extend(1_u32.to_le_bytes());
        info.extend(0_u32.to_le_bytes());
        info.extend(0_u16.to_le_bytes());
        info.extend(0_u16.to_le_bytes());
        writer
            .add(
                EOR_CELL_NAMESPACE,
                0x0105_fffe,
                DatFileType::LandblockInfo as u32,
                info,
            )
            .unwrap();
        writer.write(&path).unwrap();
        let repository = ContentRepository::from_hba_path(&path).unwrap();
        let region = ActiveRegionData::new(Arc::new(synthetic_region(std::array::from_fn(|i| {
            i as f32
        }))));
        let cache = ContentDecodeCache::new();
        assert!(
            read_landblock_terrain(&repository, &cache, &region, 0x0104_ffff)
                .unwrap()
                .is_none()
        );
        let dungeon = read_landblock_terrain(&repository, &cache, &region, 0x0105_ffff)
            .unwrap()
            .unwrap();
        assert!(dungeon.heights.iter().all(|height| *height == 0.0));
        let full_dungeon = LandblockAssetAssembler
            .assemble(&repository, &cache, &region, 0x0105_ffff)
            .unwrap()
            .unwrap();
        assert_eq!(full_dungeon.scene_class, LandblockSceneClass::DungeonOnly);
        assert_eq!(
            dungeon.terrain_samples,
            full_dungeon.terrain.terrain_samples
        );
        let terrain = read_landblock_terrain(&repository, &cache, &region, 0x0106_ffff)
            .unwrap()
            .unwrap();
        assert_eq!(terrain.heights[1], LANDBLOCK_GRID_SIZE as f32);
        assert_eq!(terrain.terrain_samples[1], LANDBLOCK_GRID_SIZE as u16 * 4);
        let full = LandblockAssetAssembler
            .assemble(&repository, &cache, &region, 0x0106_ffff)
            .unwrap()
            .unwrap();
        assert_eq!(terrain.heights, full.terrain.heights);
        assert_eq!(terrain.cell_diagonals, full.terrain.cell_diagonals);
        let terrain_only = read_landblock_terrain(&repository, &cache, &region, 0x0107_ffff)
            .unwrap()
            .unwrap();
        assert_eq!(terrain_only.heights, terrain.heights);
        let error = LandblockAssetAssembler
            .assemble(&repository, &cache, &region, 0x0107_ffff)
            .unwrap_err();
        assert!(format!("{error:#}").contains("promises required LandblockInfo"));

        // `read_outdoor_terrain_surface` filters DungeonOnly to an empty surface while still
        // skipping `LandblockInfo` on non-flat outdoor blocks.
        assert!(
            read_outdoor_terrain_surface(&repository, &cache, &region, 0x0104_ffff)
                .unwrap()
                .is_none()
        );
        let dungeon_surface =
            read_outdoor_terrain_surface(&repository, &cache, &region, 0x0105_ffff)
                .unwrap()
                .unwrap();
        assert!(dungeon_surface.cells.is_empty());
        let outdoor_surface =
            read_outdoor_terrain_surface(&repository, &cache, &region, 0x0106_ffff)
                .unwrap()
                .unwrap();
        assert!(!outdoor_surface.cells.is_empty());
        let hilly_without_info =
            read_outdoor_terrain_surface(&repository, &cache, &region, 0x0107_ffff)
                .unwrap()
                .unwrap();
        assert_eq!(hilly_without_info.cells.len(), outdoor_surface.cells.len());
    }

    fn synthetic_region(land_height_table: [f32; 256]) -> RegionDesc {
        RegionDesc {
            id: 0x1300_0000,
            region_number: 1,
            version: 1,
            region_name: "test".to_string(),
            land_defs: LandDefs {
                num_block_length: 255,
                num_block_width: 255,
                square_length: 24.0,
                lblock_length: 192,
                vertex_per_cell: 1,
                max_obj_height: 48.0,
                sky_height: 400.0,
                road_width: 6.0,
                land_height_table,
            },
            game_time: GameTime {
                zero_time_of_year: 0.0,
                zero_year: 0,
                day_length: 0.0,
                days_per_year: 0,
                year_spec: String::new(),
                times_of_day: Vec::new(),
                days_of_the_week: Vec::new(),
                seasons: Vec::new(),
            },
            parts_mask: 0,
            sky_info: None,
            sound_info: None,
            scene_info: None,
            terrain_info: None,
            region_misc: None,
        }
    }
}
