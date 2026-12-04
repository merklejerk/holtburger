//! Prepared product schema. Field/variant changes require a format review.
//!
//! Geometry wire records describe resolved runtime geometry, not retail byte layouts. Ordered
//! vectors/maps make generation deterministic; no model/render resources are decoded on read.

use std::{collections::BTreeMap, sync::Arc};

use holtburger_common::{Plane, Sphere, Vector3};
use holtburger_dat::physics::{BspLeaf, BspNode, BspPortal, InternalNode, PortalPoly};
use serde::{Deserialize, Serialize};

use super::{
    NavigationArchive, NavigationArchiveError, NavigationArchiveWriter, NavigationBlockKey,
    NavigationBlockKind, Result,
};
use crate::{
    BspSolid, ColliderScale, CollisionBall, CollisionBox, CollisionCylinder, CollisionPolygon,
    CollisionShape, LandblockCellStructureRef, LandblockPlacement, LandblockSceneClass,
    SceneryBoundary, SceneryTemplateParams, StaticObjectColliderPart, TerrainCellDiagonals,
};

/// One solid static object placed inside an interior cell, referencing shared collision geometry
/// in a `SharedObjectGeometry` block by `source_did`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigationStaticObjectPlacement {
    /// Authoritative `GfxObj` or `SetupModel` identity keyed in `SharedObjectGeometry`.
    pub source_did: u32,
    /// Stable ordinal in the cell's authored static-object vector.
    pub source_index: usize,
    /// Authored landblock-local placement (not relative to the cell origin).
    pub placement: LandblockPlacement,
}

/// One placed cell's navigation facts. Visual references are excluded; solid indoor static objects
/// are embedded as lightweight instanced placement references.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigationCell {
    /// Directed potentially visible local cells; the current cell is implicit.
    pub visible_cell_selectors: Vec<u16>,
    /// Low-word cell identity within the block's normalized owner.
    pub selector: u16,
    /// Whether the outdoor neighborhood contributes to this cell's visibility.
    pub seen_outside: bool,
    /// Shared structure containing this cell's shell and containment geometry.
    pub structure: LandblockCellStructureRef,
    /// Authored placement in the owner's coordinate frame, including negative coordinates.
    pub placement: LandblockPlacement,
    /// Ordered authored portal connections; geometry resides in the shared structure.
    pub portals: Vec<NavigationPortalConnection>,
    /// Solid indoor static object placements in authored order (visual-only props omitted).
    pub static_objects: Vec<NavigationStaticObjectPlacement>,
}

/// Per-instance portal semantics, separate from the structure's shared aperture geometry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigationPortalConnection {
    /// Side and outdoor-transition flags consumed by traversal.
    pub flags: u16,
    /// Polygon identity within the shared room structure.
    pub polygon_id: u16,
    /// Target local cell selector, or authored outdoor marker.
    pub other_cell_id: u16,
}

/// Resolved aperture in a room structure's local coordinates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigationPortalGeometry {
    /// Authored aperture plane used by traversal.
    pub plane: Plane,
    /// Resolved ordered polygon corners; no source vertex array lookup is needed.
    pub vertices: Vec<Vector3>,
}

/// Immutable room geometry shared by every cell referencing one Environment structure.
#[derive(Debug, Clone)]
pub struct NavigationRoomGeometry {
    /// Convex cell-BSP containment planes, independent of physics contacts.
    pub planes: Vec<Plane>,
    /// Prepared physics BSP, absent when the structure has no physical shell.
    pub shell: Option<Arc<CollisionShape>>,
    /// Resolved apertures keyed by source polygon identity.
    pub portals: BTreeMap<u16, NavigationPortalGeometry>,
}

/// Outdoor facts needed by the reduced scene, already resolved from region/source records.
#[derive(Debug, Clone)]
pub struct NavigationTerrain {
    /// Canonical classification used for geographic demand and activation.
    pub scene_class: LandblockSceneClass,
    /// Width of the resolved square terrain grid.
    pub grid_size: usize,
    /// Distance between adjacent terrain vertices in metres.
    pub tile_size: f32,
    /// Resolved vertex heights; source height-table indices are not needed.
    pub heights: Vec<f32>,
    /// Authored samples supplying terrain collision, roads, and generated scenery.
    pub terrain_samples: Vec<u16>,
    /// Resolved triangle diagonals used by terrain collision and scenery height sampling.
    pub cell_diagonals: TerrainCellDiagonals,
    /// Ordered building registrations carrying both portal entrances and solid shell references.
    pub buildings: Vec<NavigationBuilding>,
    /// Solid explicit outdoor static object placements in authored order.
    pub explicit_objects: Vec<NavigationStaticObjectPlacement>,
    /// Non-solid explicit outdoor object `(x, y)` origins retained for generated-scenery spacing.
    pub visual_explicit_points: Vec<[f32; 2]>,
}

/// Building transition metadata and optional solid exterior shell reference.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigationBuilding {
    /// Authoritative building DID in `SharedObjectGeometry`, or `None` when the building has no
    /// solid collision parts.
    pub source_did: Option<u32>,
    /// Stable ordinal in `LandblockInfo.buildings` for `BuildingShell` collider identity parity.
    pub source_index: usize,
    /// Authored landblock-local building placement used by entrance registration and shell placement.
    pub placement: LandblockPlacement,
    /// Ordered entrance records; their indices retain authored portal identity.
    pub portals: Vec<NavigationBuildingPortal>,
}

/// One building's registration of a cell-to-outdoor portal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigationBuildingPortal {
    /// Local indoor destination selector.
    pub other_cell_id: u16,
    /// Portal-vector selector in that destination cell.
    pub other_portal_id: u16,
}

/// Prepared boundary and solidity facts for one generated-scenery source DID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NavigationScenerySource {
    /// Retail `obj_within_block` boundary acceptance rule pre-extracted from portal content.
    pub boundary: SceneryBoundary,
    /// Whether `SharedObjectGeometry` contains collision parts for this DID.
    pub has_collision: bool,
}

/// Self-contained runtime generated-scenery catalog stored as `SceneryCatalog` (`id = 0`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NavigationSceneryCatalog {
    /// Per-terrain-type list of scene-type indices (from `RegionDesc.terrain_info`).
    pub terrain_scene_types: Vec<Vec<u32>>,
    /// Per-scene-type list of `Scene` DIDs (from `RegionDesc.scene_info`).
    pub scene_types: Vec<Vec<u32>>,
    /// Pre-extracted templates for each referenced `Scene` DID, preserving authored ordinals.
    pub scenes: BTreeMap<u32, Vec<SceneryTemplateParams>>,
    /// Pre-extracted boundary and solidity facts keyed by scenery object DID.
    pub sources: BTreeMap<u32, NavigationScenerySource>,
}

/// Stable tree schema, preserving all runtime physics-node facts.
#[derive(Serialize, Deserialize)]
enum TreeWire {
    Portal {
        plane: Plane,
        positive: Box<TreeWire>,
        negative: Box<TreeWire>,
        sphere: Option<Sphere>,
        polygons: Vec<u16>,
        portal_polygons: Vec<(i16, i16)>,
    },
    Leaf {
        index: i32,
        solid: i32,
        sphere: Option<Sphere>,
        polygons: Vec<u16>,
    },
    Internal {
        tag: [u8; 4],
        plane: Plane,
        positive: Option<Box<TreeWire>>,
        negative: Option<Box<TreeWire>>,
        sphere: Option<Sphere>,
        polygons: Vec<u16>,
    },
}

impl From<&BspNode> for TreeWire {
    fn from(node: &BspNode) -> Self {
        match node {
            BspNode::Port(node) => Self::Portal {
                plane: node.plane,
                positive: Box::new(Self::from(node.pos.as_ref())),
                negative: Box::new(Self::from(node.neg.as_ref())),
                sphere: node.sphere,
                polygons: node.poly_ids.clone(),
                portal_polygons: node
                    .portal_polys
                    .iter()
                    .map(|p| (p.poly_id, p.portal_index))
                    .collect(),
            },
            BspNode::Leaf(node) => Self::Leaf {
                index: node.index,
                solid: node.solid,
                sphere: node.sphere,
                polygons: node.poly_ids.clone(),
            },
            BspNode::Internal(node) => Self::Internal {
                tag: node.tag,
                plane: node.plane,
                positive: node.pos.as_deref().map(|n| Box::new(Self::from(n))),
                negative: node.neg.as_deref().map(|n| Box::new(Self::from(n))),
                sphere: node.sphere,
                polygons: node.poly_ids.clone(),
            },
        }
    }
}

impl From<TreeWire> for BspNode {
    fn from(node: TreeWire) -> Self {
        match node {
            TreeWire::Portal {
                plane,
                positive,
                negative,
                sphere,
                polygons,
                portal_polygons,
            } => Self::Port(BspPortal {
                plane,
                pos: Box::new(Self::from(*positive)),
                neg: Box::new(Self::from(*negative)),
                sphere,
                poly_ids: polygons,
                portal_polys: portal_polygons
                    .into_iter()
                    .map(|(poly_id, portal_index)| PortalPoly {
                        poly_id,
                        portal_index,
                    })
                    .collect(),
            }),
            TreeWire::Leaf {
                index,
                solid,
                sphere,
                polygons,
            } => Self::Leaf(BspLeaf {
                index,
                solid,
                sphere,
                poly_ids: polygons,
            }),
            TreeWire::Internal {
                tag,
                plane,
                positive,
                negative,
                sphere,
                polygons,
            } => Self::Internal(InternalNode {
                tag,
                plane,
                pos: positive.map(|n| Box::new(Self::from(*n))),
                neg: negative.map(|n| Box::new(Self::from(*n))),
                sphere,
                poly_ids: polygons,
            }),
        }
    }
}

/// Resolved polygon schema; normals and plane constants are not recomputed while loading.
#[derive(Serialize, Deserialize)]
struct PolygonWire {
    vertices: Vec<Vector3>,
    normal: Vector3,
    d: f32,
}

/// Prepared BSP schema with source-independent bounds and ordered physics polygons.
#[derive(Serialize, Deserialize)]
struct SolidWire {
    tree: TreeWire,
    sphere: Sphere,
    minimum: Vector3,
    maximum: Vector3,
    polygons: BTreeMap<u16, PolygonWire>,
}

impl SolidWire {
    fn from_shape(shape: &CollisionShape) -> Result<Self> {
        let solid = shape.as_bsp().ok_or_else(|| {
            NavigationArchiveError::Product("solid geometry must be a BSP".into())
        })?;
        Ok(Self {
            tree: TreeWire::from(&solid.bsp),
            sphere: solid.bounds,
            minimum: solid.box_bounds.minimum(),
            maximum: solid.box_bounds.maximum(),
            polygons: solid
                .polygons
                .iter()
                .map(|(id, p)| {
                    (
                        *id,
                        PolygonWire {
                            vertices: p.vertices.clone(),
                            normal: p.normal,
                            d: p.d,
                        },
                    )
                })
                .collect(),
        })
    }

    fn into_shape(self) -> Result<Arc<CollisionShape>> {
        if self.minimum.x > self.maximum.x
            || self.minimum.y > self.maximum.y
            || self.minimum.z > self.maximum.z
        {
            return Err(NavigationArchiveError::Product(
                "inverted BSP bounds".into(),
            ));
        }
        let box_bounds = CollisionBox::from_points([self.minimum, self.maximum])
            .ok_or_else(|| NavigationArchiveError::Product("invalid BSP bounds".into()))?;
        Ok(Arc::new(CollisionShape::Bsp(BspSolid {
            bsp: BspNode::from(self.tree),
            bounds: self.sphere,
            box_bounds,
            polygons: self
                .polygons
                .into_iter()
                .map(|(id, p)| {
                    (
                        id,
                        CollisionPolygon {
                            vertices: p.vertices,
                            normal: p.normal,
                            d: p.d,
                        },
                    )
                })
                .collect(),
        })))
    }
}

/// Resolved collision shape schema for instanced indoor static objects.
#[derive(Serialize, Deserialize)]
enum ShapeWire {
    Bsp(SolidWire),
    Cylinder {
        low_point: Vector3,
        radius: f32,
        height: f32,
    },
    Ball {
        center: Vector3,
        radius: f32,
    },
}

impl ShapeWire {
    fn from_shape(shape: &CollisionShape) -> Result<Self> {
        Ok(match shape {
            CollisionShape::Bsp(_) => Self::Bsp(SolidWire::from_shape(shape)?),
            CollisionShape::Cylinder(cylinder) => Self::Cylinder {
                low_point: cylinder.low_point,
                radius: cylinder.radius,
                height: cylinder.height,
            },
            CollisionShape::Ball(ball) => Self::Ball {
                center: ball.center,
                radius: ball.radius,
            },
        })
    }

    fn into_shape(self) -> Result<Arc<CollisionShape>> {
        match self {
            Self::Bsp(solid) => solid.into_shape(),
            Self::Cylinder {
                low_point,
                radius,
                height,
            } => {
                if !vector_is_finite(low_point)
                    || !radius.is_finite()
                    || radius < 0.0
                    || !height.is_finite()
                    || height < 0.0
                {
                    return Err(NavigationArchiveError::Product(
                        "invalid cylinder collider geometry".into(),
                    ));
                }
                Ok(Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                    low_point,
                    radius,
                    height,
                })))
            }
            Self::Ball { center, radius } => {
                if !vector_is_finite(center) || !radius.is_finite() || radius < 0.0 {
                    return Err(NavigationArchiveError::Product(
                        "invalid sphere collider geometry".into(),
                    ));
                }
                Ok(Arc::new(CollisionShape::Ball(CollisionBall {
                    center,
                    radius,
                })))
            }
        }
    }
}

fn vector_is_finite(vector: Vector3) -> bool {
    vector.x.is_finite() && vector.y.is_finite() && vector.z.is_finite()
}

/// One resolved collision part of an instanced static object.
#[derive(Serialize, Deserialize)]
struct ObjectPartWire {
    local_placement: LandblockPlacement,
    scale: Vector3,
    shape: ShapeWire,
}

impl ObjectPartWire {
    fn from_part(part: &StaticObjectColliderPart) -> Result<Self> {
        Ok(Self {
            local_placement: part.local_placement,
            scale: part.scale.components(),
            shape: ShapeWire::from_shape(part.shape.as_ref())?,
        })
    }

    fn into_part(self) -> Result<StaticObjectColliderPart> {
        let scale = ColliderScale::from_components(self.scale)
            .map_err(|err| NavigationArchiveError::Product(err.to_string()))?;
        Ok(StaticObjectColliderPart {
            local_placement: self.local_placement,
            scale,
            shape: self.shape.into_shape()?,
        })
    }
}

/// A shared structure's complete reduced navigation product.
#[derive(Serialize, Deserialize)]
struct RoomWire {
    planes: Vec<Plane>,
    shell: Option<SolidWire>,
    portals: BTreeMap<u16, NavigationPortalGeometry>,
}

impl RoomWire {
    fn from_geometry(room: &NavigationRoomGeometry) -> Result<Self> {
        Ok(Self {
            planes: room.planes.clone(),
            shell: room
                .shell
                .as_deref()
                .map(SolidWire::from_shape)
                .transpose()?,
            portals: room.portals.clone(),
        })
    }

    fn into_geometry(self) -> Result<NavigationRoomGeometry> {
        Ok(NavigationRoomGeometry {
            planes: self.planes,
            shell: self.shell.map(SolidWire::into_shape).transpose()?,
            portals: self.portals,
        })
    }
}

/// Fixed outdoor classification, avoiding dependency on enum source order.
#[derive(Serialize, Deserialize)]
enum SceneClassWire {
    Dungeon,
    Outdoor,
    Mixed,
}

/// Prepared terrain schema, retaining source samples, resolved triangulation, and outdoor placements.
#[derive(Serialize, Deserialize)]
pub(super) struct TerrainWire {
    class: SceneClassWire,
    grid_size: u32,
    tile_size: f32,
    heights: Vec<f32>,
    samples: Vec<u16>,
    diagonals: Vec<u8>,
    buildings: Vec<NavigationBuilding>,
    explicit_objects: Vec<NavigationStaticObjectPlacement>,
    visual_explicit_points: Vec<[f32; 2]>,
}

impl NavigationArchiveWriter {
    /// Writes sorted per-instance cell facts; the key carries their shared owner identity.
    pub fn add_cells(&mut self, owner: u32, cells: &[NavigationCell]) -> Result<()> {
        validate_cells(cells)?;
        self.add_block(
            NavigationBlockKey {
                kind: NavigationBlockKind::Cells,
                id: owner,
            },
            &rmp_serde::to_vec(cells)?,
        )
    }

    /// Writes prepared structures in stable selector order, sharing their source Environment key.
    pub fn add_room_geometry(
        &mut self,
        environment: u32,
        rooms: &BTreeMap<u32, NavigationRoomGeometry>,
    ) -> Result<()> {
        let wire = rooms
            .iter()
            .map(|(id, room)| Ok((*id, RoomWire::from_geometry(room)?)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        self.add_block(
            NavigationBlockKey {
                kind: NavigationBlockKind::SharedGeometry,
                id: environment,
            },
            &rmp_serde::to_vec(&wire)?,
        )
    }

    /// Writes prepared indoor static-object collision parts, keyed by source `GfxObj`/`SetupModel` DID.
    pub fn add_object_geometry(
        &mut self,
        source_did: u32,
        parts: &[StaticObjectColliderPart],
    ) -> Result<()> {
        if parts.is_empty() {
            return Err(NavigationArchiveError::Product(format!(
                "object geometry 0x{source_did:08X} must contain at least one collision part"
            )));
        }
        let wire = parts
            .iter()
            .map(ObjectPartWire::from_part)
            .collect::<Result<Vec<_>>>()?;
        self.add_block(
            NavigationBlockKey {
                kind: NavigationBlockKind::SharedObjectGeometry,
                id: source_did,
            },
            &rmp_serde::to_vec(&wire)?,
        )
    }

    /// Stages resolved outdoor facts for 4x4 superblock grouping on [`Self::finish`].
    pub fn add_terrain(&mut self, owner: u32, terrain: &NavigationTerrain) -> Result<()> {
        let wire = TerrainWire {
            class: match terrain.scene_class {
                LandblockSceneClass::DungeonOnly => SceneClassWire::Dungeon,
                LandblockSceneClass::OutdoorOnly => SceneClassWire::Outdoor,
                LandblockSceneClass::OutdoorWithEnvCells => SceneClassWire::Mixed,
            },
            grid_size: u32::try_from(terrain.grid_size)
                .map_err(|_| NavigationArchiveError::Size)?,
            tile_size: terrain.tile_size,
            heights: terrain.heights.clone(),
            samples: terrain.terrain_samples.clone(),
            diagonals: terrain.cell_diagonals.to_cell_bytes(),
            buildings: terrain.buildings.clone(),
            explicit_objects: terrain.explicit_objects.clone(),
            visual_explicit_points: terrain.visual_explicit_points.clone(),
        };
        validate_terrain(&wire)?;
        self.stage_terrain_wire(owner, wire)
    }

    /// Writes the singleton prepared generated-scenery catalog (`id = 0`).
    pub fn add_scenery_catalog(&mut self, catalog: &NavigationSceneryCatalog) -> Result<()> {
        self.add_block(
            NavigationBlockKey {
                kind: NavigationBlockKind::SceneryCatalog,
                id: 0,
            },
            &rmp_serde::to_vec(catalog)?,
        )
    }
}

impl NavigationArchive {
    /// Decodes the selected owner's cell instances, preserving portal-vector order.
    pub fn cells(&self, owner: u32) -> Result<Option<Vec<NavigationCell>>> {
        let Some(bytes) = self.read_block(NavigationBlockKey {
            kind: NavigationBlockKind::Cells,
            id: owner,
        })?
        else {
            return Ok(None);
        };
        let cells: Vec<NavigationCell> = rmp_serde::from_slice(&bytes)?;
        validate_cells(&cells)?;
        Ok(Some(cells))
    }

    /// Loads one Environment's prepared structures; callers cache the immutable shared result.
    pub fn room_geometry(
        &self,
        environment: u32,
    ) -> Result<Option<BTreeMap<u32, NavigationRoomGeometry>>> {
        let Some(bytes) = self.read_block(NavigationBlockKey {
            kind: NavigationBlockKind::SharedGeometry,
            id: environment,
        })?
        else {
            return Ok(None);
        };
        let wire: BTreeMap<u32, RoomWire> = rmp_serde::from_slice(&bytes)?;
        Ok(Some(
            wire.into_iter()
                .map(|(id, room)| Ok((id, room.into_geometry()?)))
                .collect::<Result<_>>()?,
        ))
    }

    /// Loads one static object's prepared collision parts; callers cache the immutable shared result.
    pub fn object_geometry(
        &self,
        source_did: u32,
    ) -> Result<Option<Vec<StaticObjectColliderPart>>> {
        let Some(bytes) = self.read_block(NavigationBlockKey {
            kind: NavigationBlockKind::SharedObjectGeometry,
            id: source_did,
        })?
        else {
            return Ok(None);
        };
        let wire: Vec<ObjectPartWire> = rmp_serde::from_slice(&bytes)?;
        if wire.is_empty() {
            return Err(NavigationArchiveError::Product(format!(
                "object geometry 0x{source_did:08X} must contain at least one collision part"
            )));
        }
        Ok(Some(
            wire.into_iter()
                .map(ObjectPartWire::into_part)
                .collect::<Result<_>>()?,
        ))
    }

    /// Loads resolved terrain from its 4x4 superblock; source region data is not involved.
    pub fn terrain(&self, owner: u32) -> Result<Option<NavigationTerrain>> {
        let sb_id = super::terrain_superblock_id(owner);
        if let Some(superblock) = self.cached_terrain_superblock(sb_id) {
            return Ok(superblock.get(&owner).cloned());
        }
        let Some(bytes) = self.read_block(NavigationBlockKey {
            kind: NavigationBlockKind::Terrain,
            id: sb_id,
        })?
        else {
            return Ok(None);
        };
        let wire_entries: Vec<(u32, TerrainWire)> = rmp_serde::from_slice(&bytes)?;
        let mut decoded = BTreeMap::new();
        let mut previous_owner: Option<u32> = None;
        for (entry_owner, wire) in wire_entries {
            if super::terrain_superblock_id(entry_owner) != sb_id {
                return Err(NavigationArchiveError::Product(format!(
                    "terrain owner 0x{entry_owner:08X} does not belong to superblock 0x{sb_id:04X}"
                )));
            }
            if previous_owner.is_some_and(|prev| prev >= entry_owner) {
                return Err(NavigationArchiveError::Product(format!(
                    "terrain superblock 0x{sb_id:04X} owners must be strictly increasing"
                )));
            }
            previous_owner = Some(entry_owner);
            let cell_diagonals = validate_terrain(&wire)?;
            decoded.insert(
                entry_owner,
                NavigationTerrain {
                    scene_class: match wire.class {
                        SceneClassWire::Dungeon => LandblockSceneClass::DungeonOnly,
                        SceneClassWire::Outdoor => LandblockSceneClass::OutdoorOnly,
                        SceneClassWire::Mixed => LandblockSceneClass::OutdoorWithEnvCells,
                    },
                    grid_size: wire.grid_size as usize,
                    tile_size: wire.tile_size,
                    heights: wire.heights,
                    terrain_samples: wire.samples,
                    cell_diagonals,
                    buildings: wire.buildings,
                    explicit_objects: wire.explicit_objects,
                    visual_explicit_points: wire.visual_explicit_points,
                },
            );
        }
        let cached = self.insert_terrain_superblock(sb_id, Arc::new(decoded));
        Ok(cached.get(&owner).cloned())
    }

    /// Loads the prepared runtime generated-scenery catalog, when present in the archive.
    pub fn scenery_catalog(&self) -> Result<Option<NavigationSceneryCatalog>> {
        let Some(bytes) = self.read_block(NavigationBlockKey {
            kind: NavigationBlockKind::SceneryCatalog,
            id: 0,
        })?
        else {
            return Ok(None);
        };
        let catalog: NavigationSceneryCatalog = rmp_serde::from_slice(&bytes)?;
        Ok(Some(catalog))
    }
}

fn validate_cells(cells: &[NavigationCell]) -> Result<()> {
    if cells
        .windows(2)
        .any(|pair| pair[0].selector >= pair[1].selector)
    {
        return Err(NavigationArchiveError::Product(
            "cell selectors must be strictly increasing".into(),
        ));
    }
    for cell in cells {
        for visible in &cell.visible_cell_selectors {
            if cells
                .binary_search_by_key(visible, |candidate| candidate.selector)
                .is_err()
            {
                return Err(NavigationArchiveError::Product(format!(
                    "cell {:04X} visibility references missing cell {visible:04X}",
                    cell.selector
                )));
            }
        }
    }
    Ok(())
}

fn validate_terrain(terrain: &TerrainWire) -> Result<TerrainCellDiagonals> {
    if terrain.grid_size as usize != crate::terrain_topology::TERRAIN_GRID_CELLS + 1 {
        return Err(NavigationArchiveError::Product(
            "unsupported terrain grid size".into(),
        ));
    }
    let count = (crate::terrain_topology::TERRAIN_GRID_CELLS + 1).pow(2);
    if terrain.heights.len() != count || terrain.samples.len() != count {
        return Err(NavigationArchiveError::Product(
            "terrain sample counts do not match the grid".into(),
        ));
    }
    if !terrain.tile_size.is_finite() || terrain.tile_size <= 0.0 {
        return Err(NavigationArchiveError::Product(
            "invalid terrain tile size".into(),
        ));
    }
    TerrainCellDiagonals::from_cell_bytes(&terrain.diagonals)
        .ok_or_else(|| NavigationArchiveError::Product("invalid terrain diagonal choices".into()))
}

#[cfg(test)]
mod tests;
