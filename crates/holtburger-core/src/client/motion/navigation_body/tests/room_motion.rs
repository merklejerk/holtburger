//! Synthetic prepared-content integration: doorway passage and wall sliding through core ticks.

use super::*;
use crate::client::collision::{ClientBodyPolicy, ClientCollisionCoordinator};
use crate::client::movement::MovementSystem;
use crate::client::movement_types::ClientMovementPolicy;
use crate::client::simulation;
use holtburger_common::{Plane, properties::WorldObjectPropertyAccessorsMut};
use holtburger_content::navigation_bundle::{
    NAVIGATION_FILE, NavigationArchiveWriter, NavigationCell, NavigationPortalConnection,
    NavigationPortalGeometry, NavigationRoomGeometry, NavigationTerrain,
};
use holtburger_content::{
    BspSolid, CollisionBox, CollisionPolygon, CollisionShape, LandblockCellStructureRef,
    LandblockPlacement, LandblockSceneClass, TERRAIN_GRID_CELLS, TerrainCellDiagonals,
};
use holtburger_dat::physics::{BspLeaf, BspNode};
use std::{
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

const OWNER: u32 = 0x1234_ffff;
const FIRST: u16 = 0x0100;
const SECOND: u16 = 0x0101;
const ENVIRONMENT: u32 = 0x0d00_0001;
const APERTURE: u16 = 7;
const RADIUS: f32 = 0.1;

fn placement() -> LandblockPlacement {
    LandblockPlacement {
        origin: Vector3::zero(),
        orientation: Quaternion::identity(),
    }
}

fn pose(selector: u16, coords: Vector3) -> WorldPosition {
    WorldPosition {
        landblock_id: Guid((OWNER & 0xffff_0000) | u32::from(selector)),
        coords,
        rotation: Quaternion::identity(),
    }
}

fn room(selector: u16) -> NavigationRoomGeometry {
    let first = selector == FIRST;
    let normal = Vector3::new(if first { -1.0 } else { 1.0 }, 0.0, 0.0);
    let bounds = Sphere {
        center: Vector3::zero(),
        radius: 3.0,
    };
    // Four actual wall faces surround a one-metre aperture. There is no wall face in the hole.
    let polygons = [
        (-1.0, -0.5, -1.0, 1.0),
        (0.5, 1.0, -1.0, 1.0),
        (-0.5, 0.5, -1.0, -0.5),
        (-0.5, 0.5, 0.5, 1.0),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (low_y, high_y, low_z, high_z))| {
        let mut vertices = vec![
            Vector3::new(0.0, low_y, low_z),
            Vector3::new(0.0, low_y, high_z),
            Vector3::new(0.0, high_y, high_z),
            Vector3::new(0.0, high_y, low_z),
        ];
        if !first {
            vertices.reverse();
        }
        (
            index as u16,
            CollisionPolygon {
                vertices,
                normal,
                d: 0.0,
            },
        )
    })
    .collect::<HashMap<_, _>>();
    let shell = CollisionShape::Bsp(BspSolid {
        bsp: BspNode::Leaf(BspLeaf {
            index: 0,
            solid: 0,
            sphere: Some(bounds),
            poly_ids: (0..4).collect(),
        }),
        bounds,
        box_bounds: CollisionBox::from_points(
            polygons
                .values()
                .flat_map(|polygon| polygon.vertices.iter().copied()),
        )
        .unwrap(),
        polygons,
    });
    NavigationRoomGeometry {
        // Inward-facing volume planes describe x in [-2,0] or [0,2], y/z in [-1,1].
        planes: vec![
            Plane {
                normal: Vector3::new(1.0, 0.0, 0.0),
                d: if first { 2.0 } else { 0.0 },
            },
            Plane {
                normal: Vector3::new(-1.0, 0.0, 0.0),
                d: if first { 0.0 } else { 2.0 },
            },
            Plane {
                normal: Vector3::new(0.0, 1.0, 0.0),
                d: 1.0,
            },
            Plane {
                normal: Vector3::new(0.0, -1.0, 0.0),
                d: 1.0,
            },
            Plane {
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: 1.0,
            },
            Plane {
                normal: Vector3::new(0.0, 0.0, -1.0),
                d: 1.0,
            },
        ],
        shell: Some(Arc::new(shell)),
        portals: BTreeMap::from([(
            APERTURE,
            NavigationPortalGeometry {
                plane: Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: 0.0,
                },
                vertices: vec![
                    Vector3::new(0.0, -0.5, -0.5),
                    Vector3::new(0.0, 0.5, -0.5),
                    Vector3::new(0.0, 0.5, 0.5),
                    Vector3::new(0.0, -0.5, 0.5),
                ],
            },
        )]),
    }
}

fn prepared_source() -> (TempDir, Arc<PreparedNavigationSource>) {
    let (temp, _hba_source) = source(vec![Sphere {
        center: Vector3::zero(),
        radius: RADIUS,
    }]);
    let mut writer = NavigationArchiveWriter::create(temp.path().join(NAVIGATION_FILE)).unwrap();
    let grid_size = TERRAIN_GRID_CELLS + 1;
    writer
        .add_terrain(
            OWNER,
            &NavigationTerrain {
                scene_class: LandblockSceneClass::DungeonOnly,
                grid_size,
                tile_size: holtburger_common::position::METERS_PER_LANDBLOCK
                    / TERRAIN_GRID_CELLS as f32,
                heights: vec![0.0; grid_size * grid_size],
                terrain_samples: vec![0; grid_size * grid_size],
                cell_diagonals: TerrainCellDiagonals::for_landblock(OWNER),
                buildings: Vec::new(),
                explicit_objects: Vec::new(),
                visual_explicit_points: Vec::new(),
            },
        )
        .unwrap();
    let cells = [FIRST, SECOND].map(|selector| NavigationCell {
        visible_cell_selectors: Vec::new(),
        selector,
        seen_outside: false,
        structure: LandblockCellStructureRef {
            environment_id: ENVIRONMENT,
            local_selector: u32::from(selector),
        },
        placement: placement(),
        portals: vec![NavigationPortalConnection {
            flags: if selector == FIRST { 0 } else { 0x02 },
            polygon_id: APERTURE,
            other_cell_id: if selector == FIRST { SECOND } else { FIRST },
        }],
        static_objects: Vec::new(),
    });
    writer.add_cells(OWNER, &cells).unwrap();
    writer
        .add_room_geometry(
            ENVIRONMENT,
            &BTreeMap::from([
                (u32::from(FIRST), room(FIRST)),
                (u32::from(SECOND), room(SECOND)),
            ]),
        )
        .unwrap();
    writer.finish().unwrap();
    let content = prepared_content(temp.path());
    (temp, content)
}

async fn runtime(
    source: Arc<PreparedNavigationSource>,
    start: Vector3,
    velocity: Vector3,
) -> (WorldState, ClientCollisionCoordinator, MovementSystem) {
    let mut world = WorldState::synthetic();
    world.seed_local_player_entity(
        Guid(0x5000_0001),
        "Player",
        pose(FIRST, Vector3::new(-1.5, 0.0, 0.0)),
    );
    let mut entity = Entity::new(REMOTE, "Remote".into(), pose(FIRST, start));
    entity.flags = ObjectDescriptionFlag::PLAYER;
    entity.velocity = velocity;
    entity
        .properties
        .set_did_prop(PropertyDataId::Setup, Guid(SETUP));
    world.add_entity(entity);
    let mut coordinator = ClientCollisionCoordinator::with_policy(
        source.clone(),
        ClientBodyPolicy::Navigation(Arc::new(NavigationBodySource::new(source))),
    );
    coordinator.observe(&mut world);
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            coordinator.poll(&mut world, Instant::now());
            if coordinator.snapshot().revision > 0
                && world
                    .scene
                    .body(SpatialBodyId::Entity(REMOTE))
                    .is_some_and(|body| body.physical.is_some())
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    (
        world,
        coordinator,
        MovementSystem::with_policy(ClientMovementPolicy::Navigation),
    )
}

#[tokio::test]
async fn prepared_remote_envelope_traverses_a_passable_doorway_through_core_ticks() {
    let (_temp, source) = prepared_source();
    let (mut world, coordinator, mut movement) = runtime(
        source,
        Vector3::new(-0.6, 0.0, 0.0),
        Vector3::new(3.0, 0.0, 0.0),
    )
    .await;
    let snapshot = coordinator.snapshot();
    let dt = Duration::from_millis(20);
    let now = Instant::now();
    for step in 0..20 {
        simulation::tick(
            now + dt * step,
            dt,
            &mut world,
            &mut movement,
            Some(&snapshot),
        )
        .unwrap();
    }
    let body = world.scene.body(SpatialBodyId::Entity(REMOTE)).unwrap();
    assert_eq!(
        body.pose.landblock_id,
        pose(SECOND, Vector3::zero()).landblock_id
    );
    assert!(
        body.pose.coords.x > 0.5,
        "doorway did not admit travel: {:?}",
        body.pose
    );
    assert!(body.physical.is_some());
}

#[tokio::test]
async fn prepared_remote_envelope_slides_along_shell_outside_the_passable_aperture() {
    let (_temp, source) = prepared_source();
    let (mut world, coordinator, mut movement) = runtime(
        source,
        Vector3::new(-0.6, 0.8, 0.0),
        Vector3::new(3.0, -0.25, 0.0),
    )
    .await;
    let snapshot = coordinator.snapshot();
    let dt = Duration::from_millis(20);
    let now = Instant::now();
    for step in 0..12 {
        simulation::tick(
            now + dt * step,
            dt,
            &mut world,
            &mut movement,
            Some(&snapshot),
        )
        .unwrap();
    }
    let body = world.scene.body(SpatialBodyId::Entity(REMOTE)).unwrap();
    assert_eq!(
        body.pose.landblock_id,
        pose(FIRST, Vector3::zero()).landblock_id
    );
    assert!(
        body.pose.coords.x <= -RADIUS + 0.001 && body.pose.coords.x > -0.2,
        "shell failed to constrain inward travel: {:?}",
        body.pose
    );
    assert!(
        body.pose.coords.y < 0.76 && body.pose.coords.y > 0.6,
        "shell failed to preserve tangent travel: {:?}",
        body.pose
    );
}

#[tokio::test]
async fn remote_missing_setup_holds_then_resumes_from_committed_pose_after_hydration() {
    let (_temp, source) = prepared_source();
    let (mut world, mut coordinator, mut movement) = runtime(
        source,
        Vector3::new(-0.6, 0.0, 0.0),
        Vector3::new(3.0, 0.0, 0.0),
    )
    .await;
    let id = SpatialBodyId::Entity(REMOTE);
    let initial = world.scene.body(id).unwrap().pose;
    world
        .entities
        .get_mut(REMOTE)
        .unwrap()
        .properties
        .set_did_prop(PropertyDataId::Setup, Guid(SETUP + 1));
    coordinator.observe(&mut world);
    assert!(world.scene.body(id).unwrap().physical.is_none());
    let snapshot = coordinator.snapshot();
    let now = Instant::now();
    let dt = Duration::from_millis(20);
    for step in 0..5 {
        coordinator.poll(&mut world, now + dt * step);
        simulation::tick(
            now + dt * step,
            dt,
            &mut world,
            &mut movement,
            Some(&snapshot),
        )
        .unwrap();
        assert_eq!(world.scene.body(id).unwrap().pose, initial);
        assert!(world.scene.body(id).unwrap().physical.is_none());
        tokio::task::yield_now().await;
    }
    world
        .entities
        .get_mut(REMOTE)
        .unwrap()
        .properties
        .set_did_prop(PropertyDataId::Setup, Guid(SETUP));
    coordinator.observe(&mut world);
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            coordinator.poll(&mut world, Instant::now());
            if world.scene.body(id).unwrap().physical.is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(world.scene.body(id).unwrap().pose, initial);
    simulation::tick(now + dt * 5, dt, &mut world, &mut movement, Some(&snapshot)).unwrap();
    let resumed = world.scene.body(id).unwrap().pose;
    assert!(resumed.coords.x > initial.coords.x);
    assert!(
        (resumed.coords.x - initial.coords.x - 3.0 * dt.as_secs_f32()).abs() < 0.001,
        "unavailable intervals must not become catch-up travel: {:?} -> {:?}",
        initial,
        resumed
    );
}

#[tokio::test]
async fn navigation_activation_accepts_outside_point_once_resident_cell_is_loaded() {
    use crate::client::builder::build_test_client;
    use crate::client::{ClientState, ClientWorldActivationPhase, ClientWorldActivationState};

    let (_temp, content) = prepared_source();
    let mut client = build_test_client(ClientState::EnteringWorld);
    let guid = Guid(0x5000_0002);
    // Resident dungeon cell FIRST, but coordinates intentionally fall outside its convex volume.
    let outside_pose = pose(FIRST, Vector3::new(99.0, 99.0, 0.0));
    client
        .world
        .seed_local_player_entity(guid, "Rogue", outside_pose);
    client.movement = MovementSystem::with_policy(ClientMovementPolicy::Navigation);
    client.collision_coordinator = Some(ClientCollisionCoordinator::with_policy(
        content.clone(),
        ClientBodyPolicy::Navigation(Arc::new(NavigationBodySource::new(content.clone()))),
    ));
    client.start_world_activation(ClientWorldActivationState::Teleport, guid);
    client.portal.activation.as_mut().unwrap().phase =
        ClientWorldActivationPhase::TeleportDestinationInstalled;

    let coordinator = client.collision_coordinator.as_mut().unwrap();
    coordinator.observe(&mut client.world);
    tokio::time::timeout(Duration::from_secs(1), async {
        while coordinator.snapshot().revision == 0 {
            coordinator.poll(&mut client.world, Instant::now());
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        coordinator.snapshot().scene.point_placement(outside_pose),
        Ok(holtburger_world::PointPlacement::Outside)
    ));

    client
        .try_complete_world_activation()
        .await
        .expect("resident dungeon cell activation must not disconnect on outside coordinates");
    assert!(client.portal.activation.is_none());
    assert_eq!(client.conn.state, ClientState::InWorld);
}

fn outdoor_source_with_wall(wall_x: Option<f32>) -> (TempDir, Arc<PreparedNavigationSource>) {
    use holtburger_content::navigation_bundle::NavigationStaticObjectPlacement;
    use holtburger_content::{ColliderScale, StaticObjectColliderPart};

    let (temp, _hba_source) = source(vec![Sphere {
        center: Vector3::new(0.0, 0.0, 0.5),
        radius: 0.5,
    }]);
    let mut writer = NavigationArchiveWriter::create(temp.path().join(NAVIGATION_FILE)).unwrap();
    let grid_size = TERRAIN_GRID_CELLS + 1;
    let mut explicit_objects = Vec::new();
    if let Some(wx) = wall_x {
        let wall_did = 0x0100_9999;
        let normal = Vector3::new(-1.0, 0.0, 0.0);
        let bounds = Sphere {
            center: Vector3::zero(),
            radius: 5.0,
        };
        let wall = CollisionPolygon {
            vertices: vec![
                Vector3::new(0.0, -4.0, 0.0),
                Vector3::new(0.0, 4.0, 0.0),
                Vector3::new(0.0, 4.0, 4.0),
                Vector3::new(0.0, -4.0, 4.0),
            ],
            normal,
            d: 0.0,
        };
        let shape = Arc::new(CollisionShape::Bsp(BspSolid {
            bsp: BspNode::Leaf(BspLeaf {
                index: 0,
                solid: 0,
                sphere: Some(bounds),
                poly_ids: vec![0],
            }),
            bounds,
            box_bounds: CollisionBox::from_points([
                Vector3::new(-0.1, -4.0, 0.0),
                Vector3::new(0.1, 4.0, 4.0),
            ])
            .unwrap(),
            polygons: HashMap::from([(0, wall)]),
        }));
        writer
            .add_object_geometry(
                wall_did,
                &[StaticObjectColliderPart {
                    local_placement: placement(),
                    scale: ColliderScale::uniform(1.0).unwrap(),
                    shape,
                }],
            )
            .unwrap();
        explicit_objects.push(NavigationStaticObjectPlacement {
            source_did: wall_did,
            source_index: 0,
            placement: LandblockPlacement {
                origin: Vector3::new(wx, 24.0, 0.0),
                orientation: Quaternion::identity(),
            },
        });
    }
    writer
        .add_terrain(
            OWNER,
            &NavigationTerrain {
                scene_class: LandblockSceneClass::OutdoorOnly,
                grid_size,
                tile_size: holtburger_common::position::METERS_PER_LANDBLOCK
                    / TERRAIN_GRID_CELLS as f32,
                heights: vec![0.0; grid_size * grid_size],
                terrain_samples: vec![0; grid_size * grid_size],
                cell_diagonals: TerrainCellDiagonals::for_landblock(OWNER),
                buildings: Vec::new(),
                explicit_objects,
                visual_explicit_points: Vec::new(),
            },
        )
        .unwrap();
    writer.finish().unwrap();
    let content = prepared_content(temp.path());
    (temp, content)
}

async fn prepare_outdoor_local_player(
    content: Arc<PreparedNavigationSource>,
    initial: WorldPosition,
) -> (
    WorldState,
    ClientCollisionCoordinator,
    Arc<crate::SimulationSceneSnapshot>,
) {
    let player_guid = Guid(0x5000_0001);
    let mut world = WorldState::synthetic();
    world.seed_local_player_entity(player_guid, "Player", initial);
    world
        .entities
        .get_mut(player_guid)
        .unwrap()
        .properties
        .set_did_prop(PropertyDataId::Setup, Guid(SETUP));
    world
        .entities
        .get_mut(player_guid)
        .unwrap()
        .physics
        .reconcile(resolve_effective_entity_physics_state(
            PhysicsState::GRAVITY,
        ));
    let body_id = SpatialBodyId::LocalPlayer(player_guid);
    let mut coordinator = ClientCollisionCoordinator::with_policy(
        content.clone(),
        ClientBodyPolicy::Navigation(Arc::new(NavigationBodySource::new(content))),
    );
    coordinator.observe(&mut world);
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            coordinator.poll(&mut world, Instant::now());
            if coordinator.snapshot().revision > 0
                && world
                    .scene
                    .body(body_id)
                    .is_some_and(|body| body.physical.is_some())
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let snapshot = coordinator.snapshot();
    (world, coordinator, snapshot)
}

#[tokio::test]
async fn local_navigation_player_prepares_no_peer_body_and_drops_to_terrain_when_idle() {
    use holtburger_world::{ContactState, PhysicalCollisionExclusions};

    let (_temp, content) = outdoor_source_with_wall(None);
    let initial = WorldPosition::from_outdoor_frame(
        Guid(OWNER),
        Vector3::new(24.0, 24.0, 2.0),
        Quaternion::identity(),
    );
    let (mut world, _coordinator, snapshot) = prepare_outdoor_local_player(content, initial).await;
    let player_id = SpatialBodyId::LocalPlayer(world.player.guid);
    assert!(
        world
            .scene
            .body(player_id)
            .unwrap()
            .physical
            .as_ref()
            .unwrap()
            .collision_filter
            .excludes(PhysicalCollisionExclusions::ENTITY_RESPONSE)
    );

    let mut movement = MovementSystem::with_policy(ClientMovementPolicy::Navigation);
    let start = Instant::now();
    let dt = Duration::from_secs_f32(1.0 / 30.0);
    for step in 1..=90 {
        simulation::tick(
            start + dt * step,
            dt,
            &mut world,
            &mut movement,
            Some(&snapshot),
        )
        .unwrap();
    }
    let body = world.scene.body(player_id).unwrap();
    assert!(
        body.pose.coords.z.abs() < 0.05,
        "floating TUI player should drop to flat terrain z=0: {:?}",
        body.pose.coords
    );
    assert_eq!(body.contact, ContactState::Grounded);
    assert!(body.physical.as_ref().unwrap().is_settled());
}

#[tokio::test]
async fn local_navigation_player_separates_incrementally_while_yawing_then_grounds() {
    use holtburger_world::ContactState;

    let (_temp, content) = outdoor_source_with_wall(None);
    let initial = WorldPosition::from_outdoor_frame(
        Guid(OWNER),
        Vector3::new(24.0, 24.0, -0.7),
        Quaternion::identity(),
    );
    let (mut world, _coordinator, snapshot) = prepare_outdoor_local_player(content, initial).await;
    let player_id = SpatialBodyId::LocalPlayer(world.player.guid);
    let mut movement = MovementSystem::with_policy(ClientMovementPolicy::Navigation);
    let start = Instant::now();
    let dt = Duration::from_secs_f32(1.0 / 30.0);

    // Queue standalone yaw on the first separation tick; settling must continue uninterrupted.
    movement.enqueue_drive_intent(
        crate::client::movement_types::PlayerDriveIntent::RotateFacing { delta_radians: 0.5 },
        start,
    );
    let _ = movement.prepare_tick(start, &mut world);
    simulation::tick(start + dt, dt, &mut world, &mut movement, Some(&snapshot)).unwrap();
    let after_first = world.scene.body(player_id).unwrap().pose;
    assert!(
        after_first.coords.z > initial.coords.z && after_first.coords.z < -0.1,
        "first tick should apply one bounded incremental lift: {:?}",
        after_first.coords
    );
    assert_ne!(
        after_first.rotation, initial.rotation,
        "standalone yaw must still apply during incremental separation"
    );

    for step in 2..=60 {
        simulation::tick(
            start + dt * step,
            dt,
            &mut world,
            &mut movement,
            Some(&snapshot),
        )
        .unwrap();
    }
    let final_body = world.scene.body(player_id).unwrap();
    assert!(
        final_body.pose.coords.z.abs() < 0.05,
        "buried player should lift out and settle on z=0 terrain: {:?}",
        final_body.pose.coords
    );
    assert_eq!(final_body.contact, ContactState::Grounded);
}

#[tokio::test]
async fn local_navigation_steering_ghosts_through_static_wall_and_settles_after_stopping() {
    use holtburger_world::ContactState;

    let (_temp, content) = outdoor_source_with_wall(Some(26.0));
    let initial = WorldPosition::from_outdoor_frame(
        Guid(OWNER),
        Vector3::new(24.0, 24.0, 2.0),
        Quaternion::identity(),
    );
    let (mut world, _coordinator, snapshot) = prepare_outdoor_local_player(content, initial).await;
    let player_id = SpatialBodyId::LocalPlayer(world.player.guid);
    let mut movement = MovementSystem::with_policy(ClientMovementPolicy::Navigation);
    let start = Instant::now();
    let dt = Duration::from_secs_f32(1.0 / 30.0);

    // 1. Idle ticks start gravity drop.
    for step in 1..=3 {
        simulation::tick(
            start + dt * step,
            dt,
            &mut world,
            &mut movement,
            Some(&snapshot),
        )
        .unwrap();
    }
    let mid_drop_z = world.scene.body(player_id).unwrap().pose.coords.z;
    assert!(
        mid_drop_z < initial.coords.z,
        "idle ticks should start dropping"
    );

    // 2. Active navigation immediately interrupts settling and ghosts straight through x=26 wall.
    for step in 4..=18 {
        let now = start + dt * step;
        let events = movement
            .advance_navigation(
                &mut world,
                &snapshot.scene,
                now,
                crate::client::movement::LocalNavigationInput {
                    interval: dt,
                    facing_rotation: None,
                    authored_offset: Some(holtburger_common::RigidTransform {
                        translation: Vector3::new(0.3, 0.0, 0.0),
                        rotation: Quaternion::identity(),
                    }),
                    sticky_target: None,
                },
            )
            .unwrap();
        assert!(!events.is_empty());
    }
    let past_wall = world.scene.body(player_id).unwrap().pose;
    assert!(
        past_wall.coords.x > 27.0,
        "TUI navigation must phase through x=26 wall: {:?}",
        past_wall.coords
    );

    // 3. Once navigation stops, idle ticks settle the player down onto z=0 terrain on the far side.
    for step in 19..=90 {
        simulation::tick(
            start + dt * step,
            dt,
            &mut world,
            &mut movement,
            Some(&snapshot),
        )
        .unwrap();
    }
    let settled = world.scene.body(player_id).unwrap();
    assert!(settled.pose.coords.x > 27.0);
    assert!(
        settled.pose.coords.z.abs() < 0.05,
        "player should settle to ground after passing through wall: {:?}",
        settled.pose.coords
    );
    assert_eq!(settled.contact, ContactState::Grounded);
}
