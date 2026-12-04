use super::*;
use crate::{
    BspSolid, CollisionBox, CollisionShape, LandblockCellStructureRef, LandblockPlacement,
    TERRAIN_GRID_CELLS, TerrainCellDiagonals,
    navigation_bundle::{
        NavigationArchiveWriter, NavigationBuilding, NavigationBuildingPortal,
        NavigationPortalConnection, NavigationPortalGeometry,
    },
};
use holtburger_common::{Plane, Quaternion, Sphere, Vector3};
use holtburger_dat::physics::{BspLeaf, BspNode};
use tempfile::TempDir;

const OWNER: u32 = 0x8602_ffff;
const ENVIRONMENT: u32 = 0x0d00_0001;
const STRUCTURE: u32 = 2;
const FIRST: u16 = 0x0100;
const SECOND: u16 = 0x0101;
const APERTURE: u16 = 3;

fn placement() -> LandblockPlacement {
    LandblockPlacement {
        origin: Vector3::new(150.0, -235.0, -9.0),
        orientation: Quaternion::identity(),
    }
}

fn cells() -> Vec<NavigationCell> {
    [FIRST, SECOND]
        .into_iter()
        .map(|selector| NavigationCell {
            visible_cell_selectors: Vec::new(),
            selector,
            seen_outside: false,
            structure: LandblockCellStructureRef {
                environment_id: ENVIRONMENT,
                local_selector: STRUCTURE,
            },
            placement: placement(),
            portals: vec![NavigationPortalConnection {
                flags: if selector == FIRST { 0x02 } else { 0x04 },
                polygon_id: APERTURE,
                other_cell_id: SECOND,
            }],
            static_objects: Vec::new(),
        })
        .collect()
}

fn rooms() -> EnvironmentGeometry {
    let sphere = Sphere {
        center: Vector3::zero(),
        radius: 1.0,
    };
    let plane = Plane {
        normal: Vector3::new(1.0, 0.0, 0.0),
        d: 0.0,
    };
    BTreeMap::from([(
        STRUCTURE,
        NavigationRoomGeometry {
            planes: vec![plane],
            shell: Some(Arc::new(CollisionShape::Bsp(BspSolid {
                bsp: BspNode::Leaf(BspLeaf {
                    index: 0,
                    solid: 1,
                    sphere: Some(sphere),
                    poly_ids: Vec::new(),
                }),
                bounds: sphere,
                box_bounds: CollisionBox::from_points([
                    Vector3::zero(),
                    Vector3::new(1.0, 1.0, 1.0),
                ])
                .unwrap(),
                polygons: Default::default(),
            }))),
            portals: BTreeMap::from([(
                APERTURE,
                NavigationPortalGeometry {
                    plane,
                    vertices: vec![
                        Vector3::zero(),
                        Vector3::new(0.0, 1.0, 0.0),
                        Vector3::new(0.0, 0.0, 1.0),
                    ],
                },
            )]),
        },
    )])
}

fn terrain() -> NavigationTerrain {
    let grid_size = TERRAIN_GRID_CELLS + 1;
    NavigationTerrain {
        scene_class: LandblockSceneClass::OutdoorWithEnvCells,
        grid_size,
        tile_size: 24.0,
        heights: vec![0.0; grid_size * grid_size],
        terrain_samples: vec![0; grid_size * grid_size],
        cell_diagonals: TerrainCellDiagonals::from_cell_bytes(&vec![0; TERRAIN_GRID_CELLS.pow(2)])
            .unwrap(),
        buildings: vec![NavigationBuilding {
            source_did: None,
            source_index: 0,
            placement: placement(),
            portals: vec![NavigationBuildingPortal {
                other_cell_id: SECOND,
                other_portal_id: 0,
            }],
        }],
        explicit_objects: Vec::new(),
        visual_explicit_points: Vec::new(),
    }
}

fn source(
    cells: Option<&[NavigationCell]>,
    rooms: Option<&EnvironmentGeometry>,
    terrain: &NavigationTerrain,
) -> (TempDir, NavigationSceneSource) {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("navigation.hnav");
    let mut writer = NavigationArchiveWriter::create(&path).unwrap();
    writer.add_terrain(OWNER, terrain).unwrap();
    if let Some(cells) = cells {
        writer.add_cells(OWNER, cells).unwrap();
    }
    if let Some(rooms) = rooms {
        writer.add_room_geometry(ENVIRONMENT, rooms).unwrap();
    }
    writer.finish().unwrap();
    (
        temp,
        NavigationSceneSource::new(NavigationArchive::open(path).unwrap()),
    )
}

#[test]
fn prepared_scene_preserves_placement_portals_entrances_and_shared_shapes() {
    let (_temp, source) = source(Some(&cells()), Some(&rooms()), &terrain());
    let scene = source
        .load_collision((OWNER & 0xffff_0000) | u32::from(FIRST))
        .unwrap()
        .unwrap();
    assert_eq!(scene.landblock_id, OWNER);
    assert_eq!(scene.terrain.cells.len(), TERRAIN_GRID_CELLS.pow(2));
    let volumes = scene.static_geometry.cell_volumes();
    assert_eq!(volumes.len(), 2);
    assert_eq!(volumes[0].placement.origin, placement().origin);
    assert_eq!(
        volumes[0].portals[0].target,
        CellCollisionPortalTarget::EnvCell(SECOND)
    );
    assert!(!volumes[0].portals[0].positive_side);
    assert!(volumes[1].portals[0].positive_side);
    assert_eq!(
        volumes[1].portals[0].outdoor_building,
        Some(OutdoorBuildingTransit {
            building_index: 0,
            building_origin: placement().origin,
        })
    );
    let colliders = &scene.static_geometry.colliders;
    assert_eq!(colliders.len(), 2);
    assert!(Arc::ptr_eq(&colliders[0].shape, &colliders[1].shape));
    let second = source.load_collision(OWNER).unwrap().unwrap();
    assert!(Arc::ptr_eq(
        &colliders[0].shape,
        &second.static_geometry.colliders[0].shape
    ));
    assert_eq!(
        source.load_scene_class(OWNER).unwrap(),
        Some(LandblockSceneClass::OutdoorWithEnvCells)
    );
}

#[test]
fn dungeon_has_no_outdoor_surface_and_absent_coverage_stays_absent() {
    let mut terrain = terrain();
    terrain.scene_class = LandblockSceneClass::DungeonOnly;
    terrain.buildings.clear();
    let (_temp, source) = source(Some(&cells()), Some(&rooms()), &terrain);
    assert!(
        source
            .load_collision(OWNER)
            .unwrap()
            .unwrap()
            .terrain
            .cells
            .is_empty()
    );
    assert!(source.load_collision(0x1234_ffff).unwrap().is_none());
    assert!(source.load_scene_class(0x1234_ffff).unwrap().is_none());
}

#[test]
fn outdoor_only_needs_no_cell_or_environment_block() {
    let mut terrain = terrain();
    terrain.scene_class = LandblockSceneClass::OutdoorOnly;
    terrain.buildings.clear();
    let (_temp, source) = source(None, None, &terrain);
    assert!(
        source
            .load_collision(OWNER)
            .unwrap()
            .unwrap()
            .static_geometry
            .cell_volumes()
            .is_empty()
    );
}

#[test]
fn missing_geometry_and_topology_fail_instead_of_becoming_open_space() {
    for (case, expected) in [
        (0, "Environment"),
        (1, "missing structure"),
        (2, "no aperture"),
        (3, "targets missing cell"),
        (4, "missing its cell block"),
        (5, "contradicts its scene class"),
    ] {
        let mut cells = cells();
        let mut rooms = rooms();
        if case == 1 {
            cells[0].structure.local_selector += 1;
        }
        if case == 2 {
            rooms.get_mut(&STRUCTURE).unwrap().portals.clear();
        }
        if case == 3 {
            cells[0].portals[0].other_cell_id = SECOND + 1;
        }
        if case == 5 {
            cells.clear();
        }
        let (_temp, source) = source(
            (case != 4).then_some(cells.as_slice()),
            (case != 0).then_some(&rooms),
            &terrain(),
        );
        let message = source.load_collision(OWNER).unwrap_err().to_string();
        assert!(message.contains(expected), "case {case}: {message}");
    }
}

#[test]
fn broken_building_claims_are_explicit_errors() {
    for (case, expected) in [
        (0, "missing cell"),
        (1, "missing portal"),
        (2, "non-outside"),
        (3, "multiple navigation buildings"),
    ] {
        let mut terrain = terrain();
        match case {
            0 => terrain.buildings[0].portals[0].other_cell_id = SECOND + 1,
            1 => terrain.buildings[0].portals[0].other_portal_id = 1,
            2 => terrain.buildings[0].portals[0].other_cell_id = FIRST,
            3 => terrain.buildings.push(terrain.buildings[0].clone()),
            _ => unreachable!(),
        }
        let (_temp, source) = source(Some(&cells()), Some(&rooms()), &terrain);
        let message = source.load_collision(OWNER).unwrap_err().to_string();
        assert!(message.contains(expected), "case {case}: {message}");
    }
}

#[test]
fn indoor_static_objects_instantiate_with_composed_placements_and_fail_when_missing() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("with_statics.hnav");
    let object_did = 0x0200_4321;
    let bsp_part = StaticObjectColliderPart {
        local_placement: LandblockPlacement {
            origin: Vector3::new(1.0, 2.0, 3.0),
            orientation: Quaternion::identity(),
        },
        scale: ColliderScale::from_components(Vector3::new(1.0, 1.5, 2.0)).unwrap(),
        shape: rooms().get(&STRUCTURE).unwrap().shell.clone().unwrap(),
    };
    let cyl_part = StaticObjectColliderPart {
        local_placement: LandblockPlacement {
            origin: Vector3::new(0.0, 0.5, 0.0),
            orientation: Quaternion::identity(),
        },
        scale: ColliderScale::uniform(1.0).unwrap(),
        shape: Arc::new(CollisionShape::Cylinder(crate::CollisionCylinder {
            low_point: Vector3::zero(),
            radius: 0.5,
            height: 1.8,
        })),
    };
    let parts = [bsp_part.clone(), cyl_part.clone()];
    let mut cells = cells();
    cells[0]
        .static_objects
        .push(crate::navigation_bundle::NavigationStaticObjectPlacement {
            source_did: object_did,
            source_index: 4,
            placement: LandblockPlacement {
                origin: Vector3::new(10.0, 20.0, 30.0),
                orientation: Quaternion::identity(),
            },
        });

    let mut writer = NavigationArchiveWriter::create(&path).unwrap();
    writer.add_cells(OWNER, &cells).unwrap();
    writer.add_room_geometry(ENVIRONMENT, &rooms()).unwrap();
    writer.add_object_geometry(object_did, &parts).unwrap();
    writer.add_terrain(OWNER, &terrain()).unwrap();
    writer.finish().unwrap();

    let nav_source = NavigationSceneSource::new(NavigationArchive::open(&path).unwrap());
    let asset = nav_source.load_collision(OWNER).unwrap().unwrap();
    // Order: FIRST shell, FIRST indoor static (BSP + Cylinder parts), SECOND shell.
    assert_eq!(asset.static_geometry.colliders.len(), 4);
    let indoor_bsp = &asset.static_geometry.colliders[1];
    assert_eq!(
        indoor_bsp.source_placement,
        StaticColliderPlacement::IndoorStatic {
            source_cell_id: (OWNER & 0xffff_0000) | u32::from(FIRST),
            source_index: 4,
        }
    );
    assert_eq!(indoor_bsp.placement.origin, Vector3::new(11.0, 22.0, 33.0));
    assert_eq!(indoor_bsp.scale, bsp_part.scale);
    assert!(matches!(indoor_bsp.shape.as_ref(), CollisionShape::Bsp(_)));

    let indoor_cyl = &asset.static_geometry.colliders[2];
    assert_eq!(indoor_cyl.placement.origin, Vector3::new(10.0, 20.5, 30.0));
    assert_eq!(indoor_cyl.scale, cyl_part.scale);
    assert!(matches!(
        indoor_cyl.shape.as_ref(),
        CollisionShape::Cylinder(c) if c.radius == 0.5 && c.height == 1.8
    ));

    // Missing shared object geometry must fail loudly, never silently omit the static object.
    let broken_path = dir.path().join("missing_static.hnav");
    let mut broken = NavigationArchiveWriter::create(&broken_path).unwrap();
    broken.add_cells(OWNER, &cells).unwrap();
    broken.add_room_geometry(ENVIRONMENT, &rooms()).unwrap();
    broken.add_terrain(OWNER, &terrain()).unwrap();
    broken.finish().unwrap();
    let broken_source = NavigationSceneSource::new(NavigationArchive::open(&broken_path).unwrap());
    let err = broken_source.load_collision(OWNER).unwrap_err().to_string();
    assert!(err.contains("missing DID"), "{err}");
}

#[test]
fn outdoor_explicit_generated_scenery_and_building_shells_preserve_assembler_order() {
    use crate::navigation_bundle::{
        NavigationSceneryCatalog, NavigationScenerySource, NavigationStaticObjectPlacement,
    };
    use crate::{CollisionBall, SceneryBoundary, SceneryTemplateParams};

    let dir = TempDir::new().unwrap();
    let path = dir.path().join("outdoor_parity.hnav");
    let explicit_did = 0x0100_0010;
    let scenery_did = 0x0100_0020;
    let building_did = 0x0200_0030;
    let scene_did = 0x1200_0001;

    let ball_part = |r: f32| StaticObjectColliderPart {
        local_placement: LandblockPlacement {
            origin: Vector3::zero(),
            orientation: Quaternion::identity(),
        },
        scale: ColliderScale::uniform(1.0).unwrap(),
        shape: Arc::new(CollisionShape::Ball(CollisionBall {
            center: Vector3::zero(),
            radius: r,
        })),
    };

    let mut t = terrain();
    t.buildings[0].source_did = Some(building_did);
    t.buildings[0].source_index = 2;
    t.buildings[0].placement = LandblockPlacement {
        origin: Vector3::new(100.0, 100.0, 0.0),
        orientation: Quaternion::identity(),
    };
    t.explicit_objects.push(NavigationStaticObjectPlacement {
        source_did: explicit_did,
        source_index: 5,
        placement: LandblockPlacement {
            origin: Vector3::new(50.0, 50.0, 0.0),
            orientation: Quaternion::identity(),
        },
    });
    // Place a visual-only explicit object right where cell (0,0)'s scenery template would spawn
    // (10, 10) to verify visual_explicit_points suppresses generated scenery within 2 m.
    t.visual_explicit_points.push([10.0, 10.0]);

    let catalog = NavigationSceneryCatalog {
        terrain_scene_types: vec![vec![0]],
        scene_types: vec![vec![scene_did]],
        scenes: BTreeMap::from([(
            scene_did,
            vec![SceneryTemplateParams {
                object_id: scenery_did,
                base_frame: LandblockPlacement {
                    origin: Vector3::new(10.0, 10.0, 0.0),
                    orientation: Quaternion::identity(),
                },
                frequency: 1.0,
                displace_x: 0.0,
                displace_y: 0.0,
                min_scale: 1.5,
                max_scale: 1.5,
                max_rotation_degrees: 0.0,
                min_slope: 0.0,
                max_slope: 1.0,
                align: false,
                is_weenie: false,
            }],
        )]),
        sources: BTreeMap::from([(
            scenery_did,
            NavigationScenerySource {
                boundary: SceneryBoundary::PointOnly,
                has_collision: true,
            },
        )]),
    };

    let mut writer = NavigationArchiveWriter::create(&path).unwrap();
    writer.add_cells(OWNER, &cells()).unwrap();
    writer.add_room_geometry(ENVIRONMENT, &rooms()).unwrap();
    writer
        .add_object_geometry(explicit_did, &[ball_part(1.0)])
        .unwrap();
    writer
        .add_object_geometry(scenery_did, &[ball_part(2.0)])
        .unwrap();
    writer
        .add_object_geometry(building_did, &[ball_part(3.0)])
        .unwrap();
    writer.add_scenery_catalog(&catalog).unwrap();
    writer.add_terrain(OWNER, &t).unwrap();
    writer.finish().unwrap();

    let nav_source = NavigationSceneSource::new(NavigationArchive::open(&path).unwrap());
    let asset = nav_source.load_collision(OWNER).unwrap().unwrap();
    let colliders = &asset.static_geometry.colliders;

    // First collider must be OutdoorExplicit (index 5).
    assert_eq!(
        colliders[0].source_placement,
        StaticColliderPlacement::OutdoorExplicit { source_index: 5 }
    );
    // Followed by OutdoorGenerated colliders with scale 1.5, none at (10, 10) due to visual point.
    let generated_end = colliders
        .iter()
        .position(|c| {
            matches!(
                c.source_placement,
                StaticColliderPlacement::BuildingShell { .. }
            )
        })
        .expect("building shell should follow generated scenery");
    assert!(
        generated_end > 1,
        "expected at least one generated scenery collider"
    );
    for gen_collider in &colliders[1..generated_end] {
        assert!(matches!(
            gen_collider.source_placement,
            StaticColliderPlacement::OutdoorGenerated { .. }
        ));
        assert_eq!(gen_collider.scale, ColliderScale::uniform(1.5).unwrap());
        let dx = gen_collider.placement.origin.x - 10.0;
        let dy = gen_collider.placement.origin.y - 10.0;
        assert!(
            dx * dx + dy * dy >= 4.0,
            "visual explicit point should suppress nearby scenery"
        );
    }
    // BuildingShell follows OutdoorGenerated, then interior EnvCellShells follow BuildingShell.
    assert_eq!(
        colliders[generated_end].source_placement,
        StaticColliderPlacement::BuildingShell { source_index: 2 }
    );
    assert!(matches!(
        colliders[generated_end + 1].source_placement,
        StaticColliderPlacement::EnvCellShell { .. }
    ));
}
