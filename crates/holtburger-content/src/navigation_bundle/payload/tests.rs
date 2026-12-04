use super::*;
use holtburger_common::Quaternion;
use tempfile::TempDir;

const OWNER: u32 = 0x8602_ffff;
const ENVIRONMENT: u32 = 0x0d00_0001;

fn placement() -> LandblockPlacement {
    LandblockPlacement {
        origin: Vector3::new(150.0, -235.6, -9.0),
        orientation: Quaternion::identity(),
    }
}

fn cell() -> NavigationCell {
    NavigationCell {
        visible_cell_selectors: Vec::new(),
        selector: 0x0100,
        seen_outside: true,
        structure: LandblockCellStructureRef {
            environment_id: ENVIRONMENT,
            local_selector: 2,
        },
        placement: placement(),
        portals: vec![NavigationPortalConnection {
            flags: 1,
            polygon_id: 3,
            other_cell_id: 0x0101,
        }],
        static_objects: Vec::new(),
    }
}

fn plane() -> Plane {
    Plane {
        normal: Vector3::new(1.0, 0.0, 0.0),
        d: -1.25,
    }
}
fn sphere() -> Sphere {
    Sphere {
        center: Vector3::new(1.0, 2.0, 3.0),
        radius: 4.0,
    }
}
fn leaf(index: i32) -> BspNode {
    BspNode::Leaf(BspLeaf {
        index,
        solid: index & 1,
        sphere: Some(sphere()),
        poly_ids: vec![3],
    })
}

fn geometry() -> NavigationRoomGeometry {
    let root = BspNode::Internal(InternalNode {
        tag: *b"BPnn",
        plane: plane(),
        pos: Some(Box::new(leaf(1))),
        neg: Some(Box::new(BspNode::Port(BspPortal {
            plane: plane(),
            pos: Box::new(leaf(2)),
            neg: Box::new(leaf(3)),
            sphere: None,
            poly_ids: vec![3],
            portal_polys: vec![PortalPoly {
                poly_id: 3,
                portal_index: 0,
            }],
        }))),
        sphere: Some(sphere()),
        poly_ids: vec![3],
    });
    let polygon = CollisionPolygon {
        vertices: vec![
            Vector3::zero(),
            Vector3::new(1.0, 0.0, 0.0),
            Vector3::new(0.0, 1.0, 0.0),
        ],
        normal: Vector3::new(0.0, 0.0, 1.0),
        d: 0.0,
    };
    NavigationRoomGeometry {
        planes: vec![plane()],
        shell: Some(Arc::new(CollisionShape::Bsp(BspSolid {
            bsp: root,
            bounds: sphere(),
            box_bounds: CollisionBox::from_points([Vector3::zero(), Vector3::new(2.0, 3.0, 4.0)])
                .unwrap(),
            polygons: std::collections::HashMap::from([(3, polygon)]),
        }))),
        portals: BTreeMap::from([(
            3,
            NavigationPortalGeometry {
                plane: plane(),
                vertices: vec![Vector3::zero(), Vector3::new(1.0, 0.0, 0.0)],
            },
        )]),
    }
}

fn assert_spheres(left: Option<Sphere>, right: Option<Sphere>) {
    assert_eq!(
        left.map(|s| (s.center, s.radius)),
        right.map(|s| (s.center, s.radius))
    );
}

fn assert_trees(left: &BspNode, right: &BspNode) {
    match (left, right) {
        (BspNode::Leaf(a), BspNode::Leaf(b)) => {
            assert_eq!(
                (a.index, a.solid, &a.poly_ids),
                (b.index, b.solid, &b.poly_ids)
            );
            assert_spheres(a.sphere, b.sphere);
        }
        (BspNode::Port(a), BspNode::Port(b)) => {
            assert_eq!(a.plane, b.plane);
            assert_spheres(a.sphere, b.sphere);
            assert_eq!(a.poly_ids, b.poly_ids);
            assert_eq!(a.portal_polys, b.portal_polys);
            assert_trees(&a.pos, &b.pos);
            assert_trees(&a.neg, &b.neg);
        }
        (BspNode::Internal(a), BspNode::Internal(b)) => {
            assert_eq!(a.tag, b.tag);
            assert_eq!(a.plane, b.plane);
            assert_spheres(a.sphere, b.sphere);
            assert_eq!(a.poly_ids, b.poly_ids);
            for (a, b) in [
                (a.pos.as_deref(), b.pos.as_deref()),
                (a.neg.as_deref(), b.neg.as_deref()),
            ] {
                match (a, b) {
                    (Some(a), Some(b)) => assert_trees(a, b),
                    (None, None) => {}
                    _ => panic!("child presence changed"),
                }
            }
        }
        _ => panic!("BSP node kind changed"),
    }
}

#[test]
fn cells_keep_negative_placement_and_portal_identity_without_retail_decoding() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("navigation.hnav");
    let source = vec![cell()];
    let mut writer = NavigationArchiveWriter::create(&path).unwrap();
    writer.add_cells(OWNER, &source).unwrap();
    writer.finish().unwrap();
    let decoded = NavigationArchive::open(&path)
        .unwrap()
        .cells(OWNER)
        .unwrap()
        .unwrap();
    assert_eq!(
        rmp_serde::to_vec(&source).unwrap(),
        rmp_serde::to_vec(&decoded).unwrap()
    );
    assert_eq!(decoded[0].placement.origin, placement().origin);
}

#[test]
fn shared_geometry_preserves_every_physics_node_and_resolved_polygon() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("navigation.hnav");
    let source = BTreeMap::from([(2, geometry())]);
    let mut writer = NavigationArchiveWriter::create(&path).unwrap();
    writer.add_room_geometry(ENVIRONMENT, &source).unwrap();
    writer.finish().unwrap();
    let decoded = NavigationArchive::open(&path)
        .unwrap()
        .room_geometry(ENVIRONMENT)
        .unwrap()
        .unwrap();
    let a = source[&2].shell.as_ref().unwrap().as_bsp().unwrap();
    let b = decoded[&2].shell.as_ref().unwrap().as_bsp().unwrap();
    assert_trees(&a.bsp, &b.bsp);
    assert_spheres(Some(a.bounds), Some(b.bounds));
    assert_eq!(a.box_bounds.minimum(), b.box_bounds.minimum());
    assert_eq!(a.box_bounds.maximum(), b.box_bounds.maximum());
    assert_eq!(a.polygons[&3].vertices, b.polygons[&3].vertices);
    assert_eq!(a.polygons[&3].normal, b.polygons[&3].normal);
    assert_eq!(a.polygons[&3].d, b.polygons[&3].d);
    assert_eq!(source[&2].planes, decoded[&2].planes);
    assert_eq!(source[&2].portals[&3].plane, decoded[&2].portals[&3].plane);
    assert_eq!(
        source[&2].portals[&3].vertices,
        decoded[&2].portals[&3].vertices
    );
}

fn terrain() -> NavigationTerrain {
    let size = crate::terrain_topology::TERRAIN_GRID_CELLS + 1;
    NavigationTerrain {
        scene_class: LandblockSceneClass::OutdoorWithEnvCells,
        grid_size: size,
        tile_size: 24.0,
        heights: vec![12.5; size * size],
        terrain_samples: vec![0x40; size * size],
        cell_diagonals: TerrainCellDiagonals::for_landblock(OWNER),
        buildings: vec![NavigationBuilding {
            source_did: Some(0x0100_0001),
            source_index: 0,
            placement: placement(),
            portals: vec![NavigationBuildingPortal {
                other_cell_id: 0x0100,
                other_portal_id: 1,
            }],
        }],
        explicit_objects: vec![NavigationStaticObjectPlacement {
            source_did: 0x0200_0002,
            source_index: 3,
            placement: placement(),
        }],
        visual_explicit_points: vec![[12.0, 34.0]],
    }
}

#[test]
fn terrain_and_entrance_metadata_are_ready_without_a_region_archive() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("navigation.hnav");
    let source = terrain();
    let mut writer = NavigationArchiveWriter::create(&path).unwrap();
    writer.add_terrain(OWNER, &source).unwrap();
    writer.finish().unwrap();
    let decoded = NavigationArchive::open(&path)
        .unwrap()
        .terrain(OWNER)
        .unwrap()
        .unwrap();
    assert_eq!(source.scene_class, decoded.scene_class);
    assert_eq!(source.heights, decoded.heights);
    assert_eq!(source.terrain_samples, decoded.terrain_samples);
    assert_eq!(source.cell_diagonals, decoded.cell_diagonals);
    assert_eq!(source.tile_size, decoded.tile_size);
    assert_eq!(
        rmp_serde::to_vec(&source.buildings).unwrap(),
        rmp_serde::to_vec(&decoded.buildings).unwrap()
    );
}

#[test]
fn duplicate_cell_selectors_fail_on_generation_and_loading() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("navigation.hnav");
    let cells = vec![cell(), cell()];
    let mut writer = NavigationArchiveWriter::create(&path).unwrap();
    assert!(matches!(
        writer.add_cells(OWNER, &cells),
        Err(NavigationArchiveError::Product(_))
    ));
    writer
        .add_block(
            NavigationBlockKey {
                kind: NavigationBlockKind::Cells,
                id: OWNER,
            },
            &rmp_serde::to_vec(&cells).unwrap(),
        )
        .unwrap();
    writer.finish().unwrap();
    assert!(matches!(
        NavigationArchive::open(&path).unwrap().cells(OWNER),
        Err(NavigationArchiveError::Product(_))
    ));
}

#[test]
fn malformed_payload_and_non_bsp_shell_fail_clearly() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("navigation.hnav");
    let mut writer = NavigationArchiveWriter::create(&path).unwrap();
    let mut room = geometry();
    room.shell = Some(Arc::new(CollisionShape::Ball(crate::CollisionBall {
        center: Vector3::zero(),
        radius: 1.0,
    })));
    assert!(matches!(
        writer.add_room_geometry(ENVIRONMENT, &BTreeMap::from([(2, room)])),
        Err(NavigationArchiveError::Product(_))
    ));
    writer
        .add_block(
            NavigationBlockKey {
                kind: NavigationBlockKind::Cells,
                id: OWNER,
            },
            &[0xc1],
        )
        .unwrap();
    writer.finish().unwrap();
    assert!(matches!(
        NavigationArchive::open(&path).unwrap().cells(OWNER),
        Err(NavigationArchiveError::Decode(_))
    ));
}

#[test]
fn inverted_and_nonfinite_shell_bounds_are_rejected() {
    for (minimum, maximum) in [
        (Vector3::new(2.0, 0.0, 0.0), Vector3::zero()),
        (Vector3::new(f32::NAN, 0.0, 0.0), Vector3::zero()),
        (Vector3::zero(), Vector3::new(f32::INFINITY, 0.0, 0.0)),
    ] {
        let mut wire = SolidWire::from_shape(geometry().shell.as_ref().unwrap()).unwrap();
        wire.minimum = minimum;
        wire.maximum = maximum;
        assert!(matches!(
            wire.into_shape(),
            Err(NavigationArchiveError::Product(_))
        ));
    }
}

#[test]
fn malformed_terrain_dimensions_and_choices_are_rejected() {
    let source = terrain();
    let mut wire = TerrainWire {
        class: SceneClassWire::Mixed,
        grid_size: source.grid_size as u32,
        tile_size: source.tile_size,
        heights: source.heights,
        samples: source.terrain_samples,
        diagonals: source.cell_diagonals.to_cell_bytes(),
        buildings: source.buildings,
        explicit_objects: source.explicit_objects,
        visual_explicit_points: source.visual_explicit_points,
    };
    let grid = wire.grid_size;
    wire.grid_size -= 1;
    assert!(validate_terrain(&wire).is_err());
    wire.grid_size = grid;
    let height = wire.heights.pop().unwrap();
    assert!(validate_terrain(&wire).is_err());
    wire.heights.push(height);
    let tile = wire.tile_size;
    wire.tile_size = 0.0;
    assert!(validate_terrain(&wire).is_err());
    wire.tile_size = tile;
    wire.diagonals[0] = 2;
    assert!(validate_terrain(&wire).is_err());
    wire.diagonals.pop();
    assert!(validate_terrain(&wire).is_err());
}

#[test]
fn visibility_lists_preserve_direction_and_reject_missing_targets() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("visibility.hnav");
    let mut first = cell();
    let mut second = cell();
    second.selector += 1;
    first.visible_cell_selectors = vec![second.selector];
    let mut writer = NavigationArchiveWriter::create(&path).unwrap();
    writer.add_cells(OWNER, &[first.clone(), second]).unwrap();
    writer.finish().unwrap();
    let decoded = NavigationArchive::open(&path)
        .unwrap()
        .cells(OWNER)
        .unwrap()
        .unwrap();
    assert_eq!(
        decoded[0].visible_cell_selectors,
        first.visible_cell_selectors
    );
    assert!(decoded[1].visible_cell_selectors.is_empty());
    let broken = dir.path().join("broken.hnav");
    let mut writer = NavigationArchiveWriter::create(&broken).unwrap();
    let error = writer.add_cells(OWNER, &[first.clone()]).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("visibility references missing cell")
    );
    writer
        .add_block(
            NavigationBlockKey {
                kind: NavigationBlockKind::Cells,
                id: OWNER,
            },
            &rmp_serde::to_vec(&vec![first]).unwrap(),
        )
        .unwrap();
    writer.finish().unwrap();
    let error = NavigationArchive::open(&broken)
        .unwrap()
        .cells(OWNER)
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("visibility references missing cell")
    );
}

#[test]
fn object_geometry_and_cell_static_placements_round_trip_and_validate() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("objects.hnav");
    let object_did = 0x0200_1234;
    let parts = vec![
        StaticObjectColliderPart {
            local_placement: LandblockPlacement {
                origin: Vector3::new(0.5, 1.0, 1.5),
                orientation: Quaternion::identity(),
            },
            scale: ColliderScale::from_components(Vector3::new(1.0, 2.0, 0.5)).unwrap(),
            shape: geometry().shell.unwrap(),
        },
        StaticObjectColliderPart {
            local_placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            scale: ColliderScale::uniform(1.0).unwrap(),
            shape: Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                low_point: Vector3::new(0.0, 0.0, 0.25),
                radius: 0.75,
                height: 2.5,
            })),
        },
        StaticObjectColliderPart {
            local_placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            scale: ColliderScale::uniform(1.0).unwrap(),
            shape: Arc::new(CollisionShape::Ball(CollisionBall {
                center: Vector3::new(0.0, 0.0, 1.0),
                radius: 0.5,
            })),
        },
    ];
    let mut placed_cell = cell();
    placed_cell
        .static_objects
        .push(NavigationStaticObjectPlacement {
            source_did: object_did,
            source_index: 7,
            placement: placement(),
        });

    let mut writer = NavigationArchiveWriter::create(&path).unwrap();
    assert!(writer.add_object_geometry(object_did, &[]).is_err());
    writer.add_cells(OWNER, &[placed_cell.clone()]).unwrap();
    writer.add_object_geometry(object_did, &parts).unwrap();
    writer.finish().unwrap();

    let archive = NavigationArchive::open(&path).unwrap();
    let decoded_cells = archive.cells(OWNER).unwrap().unwrap();
    assert_eq!(decoded_cells[0].static_objects.len(), 1);
    assert_eq!(decoded_cells[0].static_objects[0].source_did, object_did);
    assert_eq!(decoded_cells[0].static_objects[0].source_index, 7);
    assert_eq!(
        decoded_cells[0].static_objects[0].placement.origin,
        placement().origin
    );
    let decoded_parts = archive.object_geometry(object_did).unwrap().unwrap();
    assert_eq!(decoded_parts.len(), parts.len());
    assert_eq!(
        decoded_parts[0].local_placement.origin,
        Vector3::new(0.5, 1.0, 1.5)
    );
    assert_eq!(decoded_parts[0].scale, parts[0].scale);
    assert!(matches!(
        decoded_parts[0].shape.as_ref(),
        CollisionShape::Bsp(_)
    ));
    assert!(matches!(
        decoded_parts[1].shape.as_ref(),
        CollisionShape::Cylinder(c) if c.radius == 0.75 && c.height == 2.5
    ));
    assert!(matches!(
        decoded_parts[2].shape.as_ref(),
        CollisionShape::Ball(b) if b.radius == 0.5 && b.center == Vector3::new(0.0, 0.0, 1.0)
    ));
    assert!(archive.object_geometry(object_did + 1).unwrap().is_none());
}
