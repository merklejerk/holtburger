//! Focused conformance scenarios for the bounded local contact step.

use crate::DynamicEntityBodyOutcome;

use super::*;
use crate::spatial::bsp_query::CONTACT_EPSILON;
use crate::spatial::{
    ContactBodyUpdate, ContactStepActuation, MOBILE_CONTACT_CORRECTION_TRAVEL_RADIUS_RATIO,
    MOBILE_CONTACT_TICK_SECONDS, PHYSICAL_RETURN_START_THRESHOLD_M, PhysicalReferenceDomain,
    PlacedMotionPath, advance_body_contacts,
};
use holtburger_common::{RigidTransform, position::METERS_PER_LANDBLOCK};
use holtburger_content::TERRAIN_GRID_CELLS;

fn contact_stair_scene(step_height: f32, ceiling: bool) -> CollisionScene {
    let mut collision = flat_collision_scene();
    let mut asset = flat_collision_asset(0);
    let mut colliders = Vec::new();
    for (source_index, low, radius, height) in [
        (0, Vector3::new(91.5, 96.0, 0.0), 1.0, step_height),
        (1, Vector3::new(91.5, 96.0, 2.0), 4.0, 1.0),
    ] {
        if source_index == 1 && !ceiling {
            continue;
        }
        colliders.push(
            PlacedCollider::new(
                Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                    low_point: low,
                    radius,
                    height,
                })),
                LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                ColliderScale::uniform(1.0).unwrap(),
                StaticColliderPlacement::OutdoorExplicit { source_index },
            )
            .unwrap(),
        );
    }
    asset.static_geometry = LandblockColliders::new(colliders, Vec::new());
    collision.insert(asset).unwrap();
    collision
}

#[test]
fn upper_sphere_blocker_limits_both_spheres_coverage() {
    let owner = Guid(0xda55_ffff);
    let origin = Vector3::new(180.0, 96.0, 10.0);
    let primary = Sphere {
        center: Vector3::zero(),
        radius: 0.5,
    };
    let upper = Sphere {
        center: Vector3::new(0.0, 0.0, 2.0),
        radius: 0.5,
    };
    let blocker = PlacedCollider::new(
        Arc::new(CollisionShape::Ball(CollisionBall {
            center: Vector3::zero(),
            radius: 0.5,
        })),
        LandblockPlacement {
            origin: origin + upper.center + Vector3::new(4.0, 0.0, 0.0),
            orientation: Quaternion::identity(),
        },
        ColliderScale::uniform(1.0).unwrap(),
        StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
    )
    .unwrap();
    let mut collision = CollisionScene::new();
    collision
        .insert(LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(vec![blocker], Vec::new()),
        })
        .unwrap();
    for constraint in [None, Some(upper)] {
        let definition = PhysicalBodyDefinition::grounded(
            PhysicalSphereSet::new(primary, constraint).unwrap(),
            GROUNDED_CONFIG,
        )
        .unwrap();
        let id = SpatialBodyId::LocalPlayer(Guid(1));
        let mut body = SpatialBody::new(id, pose(origin), Instant::now());
        body.retained.velocity = Vector3::new(20.0 / MOBILE_CONTACT_TICK_SECONDS, 0.0, 0.0);
        body.physical = Some(PhysicalBodyState::new_dynamic(
            dynamic_definition(definition, false),
            PhysicalCollisionFilter::ALL,
            None,
        ));
        let result = advance_body_contacts(
            &collision,
            &[body],
            owner,
            MOBILE_CONTACT_TICK_SECONDS,
            |_, _| ContactStepActuation::ballistic(Vector3::zero()),
        )
        .unwrap();
        let update = &result[0];
        if constraint.is_some() {
            assert_eq!(update.unavailable_owner, None);
            assert!(update.displacement.x > 0.0 && update.displacement.x < 4.0);
            assert_eq!(update.membership.committed_cell(), None);
        } else {
            assert_eq!(update.unavailable_owner, Some(Guid(0xdb55_ffff)));
            assert_eq!(update.displacement, Vector3::zero());
        }
    }
}

#[test]
fn published_root_path_does_not_turn_offset_sphere_rotation_into_translation() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::Entity(Guid(1));
    let mut body = SpatialBody::new(id, pose(Vector3::new(90.0, 96.0, 4.0)), now);
    body.retained.velocity = Vector3::new(2.0, 0.0, 0.0);
    body.retained.omega = Vector3::new(0.0, 0.0, std::f32::consts::PI);
    scene.register_body(body);
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(
                free_definition(Vector3::new(1.0, 0.0, 0.0), 0.25),
                false,
            )),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    scene
        .refresh_dynamic_body_placement(id, &collision)
        .unwrap();
    let previous = scene.body(id).unwrap().clone();
    let result = crate::spatial::advance_body_contact_collection(
        &collision,
        std::slice::from_ref(&previous),
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |_, _, _| ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    let update = result.bodies.into_iter().next().unwrap();
    let mut current = previous.clone();
    update.apply_physical_state(&mut current).unwrap();
    assert_ne!(previous.pose.rotation, current.pose.rotation);
    let path = PlacedMotionPath::from_contact_motion(&previous, &current, &update.motion).unwrap();
    assert_eq!(path.initial().center(), previous.pose.coords);
    assert_eq!(path.final_point().center(), current.pose.coords);
    for leg in path.legs() {
        assert!((leg.end().center().y - previous.pose.coords.y).abs() < 0.00001);
        assert!((leg.end().center().z - previous.pose.coords.z).abs() < 0.00001);
        assert!(leg.end().center().x >= previous.pose.coords.x);
        assert!(leg.end().center().x <= current.pose.coords.x);
    }
}

#[test]
fn stationary_root_publication_preserves_complete_membership_and_refreshes() {
    let collision = thin_cell_collision_scene();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::LocalPlayer(Guid(1));
    scene.register_body(SpatialBody::new(
        id,
        pose(Vector3::new(99.75, 96.0, 1.0)),
        Instant::now(),
    ));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(
                free_definition(Vector3::zero(), 0.48),
                false,
            )),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    let before_refresh = scene.body(id).unwrap().clone();
    scene
        .refresh_dynamic_body_placement(id, &collision)
        .unwrap();
    let current = scene.body(id).unwrap();
    let membership = current.spatial_membership();
    assert!(membership.reaches_outdoors());
    assert!(membership.reached_env_cells().contains(&Guid(0xda55_0100)));
    for previous in [&before_refresh, current] {
        let path = PlacedMotionPath::from_contact_motion(previous, current, &[]).unwrap();
        assert_eq!(path.initial().placement(), &previous.spatial_membership());
        assert_eq!(path.final_point().placement(), &membership);
        assert_eq!(path.initial().center(), current.pose.coords);
        assert_eq!(path.final_point().center(), current.pose.coords);
    }
}

#[test]
fn root_publication_retains_upper_only_transit_between_outdoor_endpoints() {
    let collision = thin_cell_collision_scene();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::LocalPlayer(Guid(1));
    let spheres = PhysicalSphereSet::new(
        Sphere {
            center: Vector3::zero(),
            radius: 0.05,
        },
        Some(Sphere {
            center: Vector3::new(0.6, 0.0, 1.0),
            radius: 0.05,
        }),
    )
    .unwrap();
    scene.register_body(SpatialBody::new(
        id,
        pose(Vector3::new(99.3, 96.0, 1.0)),
        Instant::now(),
    ));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(
                PhysicalBodyDefinition::grounded(spheres, GROUNDED_CONFIG).unwrap(),
                false,
            )),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    scene
        .refresh_dynamic_body_placement(id, &collision)
        .unwrap();
    scene.body_mut(id).unwrap().retained.velocity =
        Vector3::new(1.0 / MOBILE_CONTACT_TICK_SECONDS, 0.0, 0.0);
    let previous = scene.body(id).unwrap().clone();
    let updates = advance_body_contacts(
        &collision,
        std::slice::from_ref(&previous),
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |_, _| ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    let update = &updates[0];
    assert!(update.unavailable_owner.is_none());
    let mut current = previous.clone();
    update.apply_physical_state(&mut current).unwrap();
    let path = PlacedMotionPath::from_contact_motion(&previous, &current, &update.motion).unwrap();
    let cell = Guid(0xda55_0100);
    assert_eq!(path.initial().placement(), &SpatialMembership::outdoor());
    assert_eq!(
        path.final_point().placement(),
        &SpatialMembership::outdoor()
    );
    assert!(path.legs().iter().any(|leg| {
        leg.end().center().x < 100.0
            && leg.end().placement().committed_cell().is_none()
            && leg.end().placement().reached_env_cells().contains(&cell)
    }));
    for leg in path.legs() {
        assert!(
            (leg.end().center().x - (previous.pose.coords.x + leg.end_fraction())).abs() < 0.0001
        );
        assert_eq!(leg.end().center().y, previous.pose.coords.y);
        assert_eq!(leg.end().center().z, previous.pose.coords.z);
    }
}

#[test]
fn contact_advance_steps_without_launching_and_respects_upper_clearance() {
    for ceiling in [false, true] {
        let now = Instant::now();
        let step_height = 0.3;
        let collision = contact_stair_scene(step_height, ceiling);
        let mut scene = SpatialScene::new();
        let id = SpatialBodyId::LocalPlayer(Guid(1));
        let definition = grounded_definition();
        let primary = definition.spheres().primary();
        let floor_z = primary.radius - primary.center.z;
        let mut body = SpatialBody::new(id, pose(Vector3::new(90.0, 96.0, floor_z)), now);
        body.retained.velocity = Vector3::new(5.0, 0.0, 0.0);
        scene.register_body(body);
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        let mut lifted = false;
        let mut descended = false;
        for _ in 0..96 {
            let updates = crate::spatial::advance_body_contacts(
                &collision,
                &[scene.body(id).unwrap().clone()],
                Guid(0xda55_ffff),
                crate::spatial::MOBILE_CONTACT_TICK_SECONDS,
                |body, ground| {
                    grounded_step_input(
                        body,
                        ground,
                        &GroundedBodyActuation::drive(Vector3::new(5.0, 0.0, 0.0)).unwrap(),
                    )
                },
            )
            .unwrap();
            let update = updates.into_iter().next().unwrap();
            assert!(update.unavailable_owner.is_none());
            let stair_travel =
                primary.radius * crate::spatial::MOBILE_CONTACT_CORRECTION_TRAVEL_RADIUS_RATIO;
            if update.displacement.z.abs() > stair_travel {
                lifted |= update.displacement.z > 0.0;
                descended |= update.displacement.z < 0.0;
                assert_eq!(update.velocity.z, 0.0, "stair adjustment became velocity");
                assert_eq!(
                    update.accepted_motion.velocity.z, 0.0,
                    "stair lift became observed travel"
                );
                assert_eq!(
                    update.supported_velocity.z, 0.0,
                    "stair lift became locomotion"
                );
            }
            let body = scene.body_mut(id).unwrap();
            body.pose.coords = body.pose.coords + update.displacement;
            body.retained.velocity = update.velocity;
            body.physical
                .as_mut()
                .unwrap()
                .dynamic
                .as_mut()
                .unwrap()
                .placement = update.membership;
        }
        if ceiling {
            assert!(!lifted, "upper sphere passed through the low ceiling");
            assert!(scene.body(id).unwrap().pose.coords.z < floor_z + step_height);
        } else {
            assert!(lifted, "fixture never exercised stair ascent");
            assert!(
                descended,
                "fixture never exercised stair descent: {:?}",
                scene.body(id).unwrap()
            );
            assert!(
                (scene.body(id).unwrap().pose.coords.z - floor_z).abs() < 0.0001,
                "final pose {:?}, velocity {:?}",
                scene.body(id).unwrap().pose.coords,
                scene.body(id).unwrap().retained.velocity
            );
        }
    }
}

#[test]
fn contact_correction_preserves_protected_ledge_footing() {
    let now = Instant::now();
    let height = GROUNDED_CONFIG.step_down_height + 0.3;
    let collision = contact_stair_scene(height, false);
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let mob = SpatialBodyId::Entity(Guid(2));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let floor_z = primary.radius - primary.center.z;
    let mut scene = SpatialScene::new();
    for (id, coords, movement) in [
        (
            player,
            Vector3::new(92.97, 96.0, height + floor_z),
            definition,
        ),
        (
            mob,
            Vector3::new(92.5, 96.0, height + primary.radius),
            free_definition(Vector3::zero(), primary.radius),
        ),
    ] {
        scene.register_body(SpatialBody::new(id, pose(coords), now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(movement, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
    }
    for _ in 0..2 {
        let bodies = [
            scene.body(player).unwrap().clone(),
            scene.body(mob).unwrap().clone(),
        ];
        let updates = advance_body_contacts(
            &collision,
            &bodies,
            Guid(0xda55_ffff),
            MOBILE_CONTACT_TICK_SECONDS,
            |_, _| ContactStepActuation::ballistic(Vector3::zero()),
        )
        .unwrap();
        let update = updates
            .iter()
            .find(|update| update.body_id == player)
            .unwrap();
        assert!(update.unavailable_owner.is_none());
        assert!(update.ground.walkable_support().is_some());
        // Small weighted corrections can remain on the ledge instead of being rejected.
        assert!(update.displacement.z.abs() < CONTACT_EPSILON);
        assert!(
            update.displacement.length()
                <= primary.radius * MOBILE_CONTACT_CORRECTION_TRAVEL_RADIUS_RATIO + CONTACT_EPSILON
        );
        assert_eq!(update.velocity, Vector3::zero());
        publish_contact_updates(&mut scene, updates);
    }
}

#[test]
fn separation_keeps_unprotected_creature_supported_but_ordinary_motion_can_leave_ledge() {
    let height = GROUNDED_CONFIG.step_down_height * 4.0;
    let edge_x = 92.5;
    let collision = collision_with_polygons(HashMap::from([(
        0,
        CollisionPolygon {
            vertices: vec![
                Vector3::new(90.0, 94.0, height),
                Vector3::new(edge_x, 94.0, height),
                Vector3::new(edge_x, 100.0, height),
                Vector3::new(90.0, 100.0, height),
            ],
            normal: Vector3::new(0.0, 0.0, 1.0),
            d: -height,
        },
    )]));
    let mut config = GROUNDED_CONFIG;
    config.edge_protection = EdgeProtection::None;
    let definition =
        PhysicalBodyDefinition::grounded(grounded_definition().spheres(), config).unwrap();
    let primary = definition.spheres().primary();
    let floor_z = primary.radius - primary.center.z;
    let creature = SpatialBodyId::Entity(Guid(1));
    let player = SpatialBodyId::LocalPlayer(Guid(2));
    let initial = pose(Vector3::new(
        edge_x - CONTACT_EPSILON,
        96.0,
        height + floor_z,
    ));
    let coast = GroundedBodyActuation::coast();
    for tangent in [false, true] {
        let now = Instant::now();
        let mut scene = SpatialScene::new();
        let mut peer = initial;
        peer.coords.x -= primary.radius * 0.5;
        if tangent {
            peer.coords.y -= primary.radius * 0.25;
        }
        for (id, position) in [(creature, initial), (player, peer)] {
            scene.register_body(SpatialBody::new(id, position, now));
            scene
                .set_dynamic_physical_body(
                    id,
                    Some(dynamic_definition(definition, false)),
                    PhysicalCollisionFilter::ALL,
                    None,
                )
                .unwrap();
            acquire_support(&mut scene, &collision, id, now);
        }
        let mut overlap_while_held = false;
        let mut slid_along_edge = false;
        let ticks = (2.0 * (2.0 * height / -config.gravity).sqrt() / MOBILE_CONTACT_TICK_SECONDS)
            .ceil() as usize;
        for _ in 0..ticks {
            let bodies = [
                scene.body(creature).unwrap().clone(),
                scene.body(player).unwrap().clone(),
            ];
            let updates = advance_body_contacts(
                &collision,
                &bodies,
                Guid(0xda55_ffff),
                MOBILE_CONTACT_TICK_SECONDS,
                |body, ground| grounded_step_input(body, ground, &coast),
            )
            .unwrap();
            let update = updates
                .iter()
                .find(|update| update.body_id == creature)
                .unwrap();
            assert!(update.unavailable_owner.is_none());
            assert!(
                update.ground.walkable_support().is_some(),
                "separation caused a ledge departure: {update:?}"
            );
            assert!(update.displacement.z.abs() < CONTACT_EPSILON);
            assert_eq!(update.velocity, Vector3::zero());
            let held_outward = update.displacement.x.abs() <= CONTACT_EPSILON;
            slid_along_edge |= held_outward && update.displacement.y > CONTACT_EPSILON;
            publish_contact_updates(&mut scene, updates);
            let actual = scene.body(creature).unwrap().pose;
            let peer = scene.body(player).unwrap().pose;
            overlap_while_held |=
                held_outward && actual.distance_to(&peer) < primary.radius * 2.0 - CONTACT_EPSILON;
        }
        assert!(
            overlap_while_held,
            "footing protection must tolerate unresolved overlap"
        );
        if tangent {
            assert!(
                slid_along_edge,
                "support-preserving movement along the edge must remain available"
            );
        }

        // The same unflagged creature can leave through ordinary drive, without its peer.
        let drive = GroundedBodyActuation::drive(Vector3::new(3.0, 0.0, 0.0)).unwrap();
        let mut departed = false;
        for _ in 0..ticks {
            let updates = advance_body_contacts(
                &collision,
                &[scene.body(creature).unwrap().clone()],
                Guid(0xda55_ffff),
                MOBILE_CONTACT_TICK_SECONDS,
                |body, ground| grounded_step_input(body, ground, &drive),
            )
            .unwrap();
            departed |= matches!(updates[0].ground, GroundState::Airborne);
            publish_contact_updates(&mut scene, updates);
        }
        assert!(
            departed,
            "separation protection must not enable ordinary EDGE_SLIDE"
        );
        assert!(
            scene.body(creature).unwrap().pose.coords.z
                < initial.coords.z - config.step_down_height
        );
    }
}

#[test]
fn contact_advance_keeps_projectile_speed_and_sweeps_small_mobile_targets() {
    for direction in [
        Vector3::new(1.0, 0.0, 0.0),
        Vector3::new(1.0, 1.0, 1.0).normalize(),
        Vector3::new(-1.0, 1.0, -1.0).normalize(),
        Vector3::new(0.0, 0.0, 1.0),
        Vector3::new(0.0, 0.0, -1.0),
    ] {
        for hit_target in [false, true] {
            let now = Instant::now();
            let collision = flat_collision_scene();
            let mut scene = SpatialScene::new();
            let projectile = SpatialBodyId::Entity(Guid(1));
            let target = SpatialBodyId::LocalPlayer(Guid(2));
            let radius = 0.05;
            let speed = 50.0;
            let origin = Vector3::new(90.0, 96.0, 10.0);
            for (id, position, velocity) in [
                (projectile, origin, direction * speed),
                (
                    target,
                    origin + direction * if hit_target { 0.25 } else { 2.0 },
                    Vector3::zero(),
                ),
            ] {
                install_free_dynamic_with_radius(
                    &mut scene,
                    id,
                    position,
                    velocity,
                    radius,
                    fallback_target(Arc::new(CollisionShape::Ball(CollisionBall {
                        center: Vector3::zero(),
                        radius,
                    }))),
                    now,
                );
            }
            let physical = scene
                .body_mut(projectile)
                .unwrap()
                .physical
                .as_mut()
                .unwrap();
            physical
                .dynamic
                .as_mut()
                .unwrap()
                .collision
                .dynamic_collision
                .missile = true;
            physical.response_policy.restitution = PhysicalRestitution::Inelastic;
            physical.response_policy.align_path = true;
            let bodies = scene.body_store.iter_bodies().cloned().collect::<Vec<_>>();
            let duration = crate::spatial::MOBILE_CONTACT_TICK_SECONDS;
            let updates = crate::spatial::advance_body_contacts(
                &collision,
                &bodies,
                Guid(0xda55_ffff),
                duration,
                |_, _| crate::spatial::ContactStepActuation::ballistic(Vector3::zero()),
            )
            .unwrap();
            let shot = updates
                .iter()
                .find(|update| update.body_id == projectile)
                .unwrap();
            let forward = shot.rotation.rotate_vector(Vector3::new(0.0, 1.0, 0.0));
            assert!(
                (forward - direction).length() < 0.0001,
                "{direction:?}: {forward:?}"
            );

            let target_update = updates
                .iter()
                .find(|update| update.body_id == target)
                .unwrap();
            assert_eq!(target_update.displacement, Vector3::zero());
            assert_eq!(target_update.velocity, Vector3::zero());
            assert!(shot.unavailable_owner.is_none());
            let travel = shot
                .motion
                .iter()
                .filter(|segment| {
                    matches!(segment, crate::spatial::ContactMotionSegment::Travel { .. })
                })
                .collect::<Vec<_>>();
            assert_eq!(travel.len(), 1);
            assert_eq!(
                shot.motion.iter().any(|segment| matches!(
                    segment,
                    crate::spatial::ContactMotionSegment::Impact { .. }
                )),
                hit_target
            );
            if hit_target {
                assert!(matches!(shot.projectile_impact,
                Some(crate::spatial::HardSphereSweepHit::Entity { body_id, .. }) if body_id == target));
                assert!(
                    (shot.displacement.length() - (0.25 - 2.0 * radius + CONTACT_EPSILON)).abs()
                        < 0.0001
                );
                assert_eq!(shot.velocity, Vector3::zero());
                assert!(travel[0].end_fraction() < 1.0);
            } else {
                assert!(shot.projectile_impact.is_none());
                assert!((shot.displacement.length() - speed * duration).abs() < 0.0001);
                assert_eq!(shot.velocity, direction * speed);
                assert_eq!(travel[0].end_fraction(), 1.0);
            }
        }
    }
}

#[test]
fn contact_advance_keeps_pinned_mobile_body_out_of_hard_geometry() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let mob = SpatialBodyId::Entity(Guid(2));
    let hard = SpatialBodyId::Entity(Guid(3));
    let radius = 0.5;
    for (id, x) in [(player, 90.0), (mob, 90.9), (hard, 91.9)] {
        scene.register_body(SpatialBody::new(
            id,
            pose(Vector3::new(x, 96.0, radius)),
            now,
        ));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(
                    free_definition(Vector3::zero(), radius),
                    false,
                )),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
    }
    scene
        .body_mut(hard)
        .unwrap()
        .physical
        .as_mut()
        .unwrap()
        .dynamic
        .as_mut()
        .unwrap()
        .demand
        .integration = LocalIntegrationDemand::Excluded;
    let steps = 128;
    let target_speed = 2.0;
    let mut sampled = 0;
    for _ in 0..steps {
        let bodies = scene.body_store.iter_bodies().cloned().collect::<Vec<_>>();
        let updates = crate::spatial::advance_body_contacts(
            &collision,
            &bodies,
            Guid(0xda55_ffff),
            crate::spatial::MOBILE_CONTACT_TICK_SECONDS,
            |body, _| {
                sampled += 1;
                if body.id == player {
                    crate::spatial::ContactStepActuation::driven(
                        Vector3::zero(),
                        Vector3::new(target_speed, 0.0, 0.0),
                        Vector3::new(0.0, 0.0, 1.0),
                    )
                } else {
                    crate::spatial::ContactStepActuation::ballistic(Vector3::zero())
                }
            },
        )
        .unwrap();
        for update in updates {
            assert!(update.unavailable_owner.is_none());
            let body = scene.body_mut(update.body_id).unwrap();
            let mut center = body.pose.coords;
            let mut elapsed = 0.0;
            for segment in &update.motion {
                let Some(path) = segment.path() else {
                    continue;
                };
                assert!((path.primary().initial().center() - center).length() < 0.0001);
                assert!(segment.start_fraction() >= elapsed);
                assert!(segment.end_fraction() >= segment.start_fraction());
                assert!(segment.end_fraction() <= 1.0);
                center = path.primary().final_point().center();
                elapsed = segment.end_fraction();
            }
            assert!((center - body.pose.coords - update.displacement).length() < 0.0001);
            body.pose.coords = body.pose.coords + update.displacement;
            body.retained.velocity = update.velocity;
            body.physical
                .as_mut()
                .unwrap()
                .dynamic
                .as_mut()
                .unwrap()
                .placement = update.membership;
        }
        assert!((scene.body(mob).unwrap().pose.coords.x - (90.9 + CONTACT_EPSILON)).abs() < 0.0001);
        for id in [player, mob] {
            assert!(
                scene
                    .body(id)
                    .unwrap()
                    .pose
                    .distance_to(&scene.body(hard).unwrap().pose)
                    >= 2.0 * radius - 2.0 * CONTACT_EPSILON
            );
        }
    }
    assert_eq!(
        sampled,
        steps * 2,
        "forces must not be replayed per contact pass"
    );
    let player_velocity = scene.body(player).unwrap().retained.velocity;
    assert!(player_velocity.x.abs() <= target_speed + CONTACT_EPSILON);
    assert_eq!(player_velocity.z, 0.0);
    assert_eq!(scene.body(mob).unwrap().retained.velocity, Vector3::zero());
}

#[test]
fn contact_advance_slides_ordinary_velocity_along_a_hard_entity() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let hard = SpatialBodyId::Entity(Guid(2));
    for (id, x) in [(player, 90.0), (hard, 91.0)] {
        scene.register_body(SpatialBody::new(id, pose(Vector3::new(x, 96.0, 0.5)), now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(
                    free_definition(Vector3::zero(), 0.5),
                    false,
                )),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
    }
    // Zero elasticity retains tangent motion; inelastic response would stop it too.
    scene
        .body_mut(player)
        .unwrap()
        .physical
        .as_mut()
        .unwrap()
        .response_policy
        .restitution = PhysicalRestitution::Elastic(PhysicalElasticity::ZERO);
    scene.body_mut(player).unwrap().retained.velocity = Vector3::new(2.0, 3.0, 0.0);
    scene
        .body_mut(hard)
        .unwrap()
        .physical
        .as_mut()
        .unwrap()
        .dynamic
        .as_mut()
        .unwrap()
        .demand
        .integration = LocalIntegrationDemand::Excluded;
    let bodies = scene.body_store.iter_bodies().cloned().collect::<Vec<_>>();
    let updates = crate::spatial::advance_body_contacts(
        &collision,
        &bodies,
        Guid(0xda55_ffff),
        crate::spatial::MOBILE_CONTACT_TICK_SECONDS,
        |_, _| crate::spatial::ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    assert_eq!(updates.len(), 1);
    let update = &updates[0];
    assert!(update.unavailable_owner.is_none());
    assert!((update.displacement.x - CONTACT_EPSILON).abs() < 0.0001);
    assert!(
        (update.displacement.y - 3.0 * crate::spatial::MOBILE_CONTACT_TICK_SECONDS).abs() < 0.0001
    );
    let normal = update
        .motion
        .iter()
        .find_map(|segment| match segment {
            crate::spatial::ContactMotionSegment::Impact { hit, .. } => Some(hit.contact().normal),
            _ => None,
        })
        .unwrap();
    // The permitted band gives tangential travel a small head start around the curved target.
    // Response must remove velocity along the actual contact normal, not its initial radial axis.
    assert!(normal.x < -0.99);
    let incoming = Vector3::new(2.0, 3.0, 0.0);
    let expected = incoming - normal * incoming.dot(&normal);
    assert!((update.velocity - expected).length() < 0.0001);
    let travel = update
        .motion
        .iter()
        .filter(|segment| matches!(segment, crate::spatial::ContactMotionSegment::Travel { .. }))
        .collect::<Vec<_>>();
    assert!(!travel.is_empty());
    assert_eq!(travel.first().unwrap().start_fraction(), 0.0);
    assert_eq!(travel.last().unwrap().end_fraction(), 1.0);
    assert!(
        travel
            .windows(2)
            .all(|pair| pair[0].end_fraction() == pair[1].start_fraction())
    );
    assert!(update.motion.iter().any(|segment| matches!(segment,
        crate::spatial::ContactMotionSegment::Impact {
            hit: crate::spatial::HardSphereSweepHit::Entity { body_id, .. }, fraction, ..
        } if *body_id == hard && *fraction > 0.0 && *fraction < 1.0)));
    let collected = crate::spatial::advance_body_contact_collection(
        &collision,
        &bodies,
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |_, _, _| ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    assert_eq!(collected.report_touches.len(), 2);
    for (recipient, peer) in [(player, hard), (hard, player)] {
        assert!(collected.report_touches.iter().any(|touch| {
            touch.contact.recipient == recipient && matches!(touch.contact.source,
                crate::spatial::CollisionReportSource::DynamicBody { peer: observed, .. } if observed == peer)
        }));
    }
    let mut lifetimes = crate::spatial::collision_report::CollisionReportLifetimes::default();
    assert_eq!(
        lifetimes
            .preview_touches(&collected.report_touches, now)
            .unwrap()
            .len(),
        2
    );
    lifetimes.commit_touches(&collected.report_touches, now);
    assert!(
        lifetimes
            .preview_touches(&collected.report_touches, now)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn contact_advance_preserves_unopposed_velocity_and_stops_at_unavailable_coverage() {
    for missing_coverage in [false, true] {
        let now = Instant::now();
        let mut collision = CollisionScene::new();
        collision.insert(flat_collision_asset(0)).unwrap();
        let mut scene = SpatialScene::new();
        let id = SpatialBodyId::LocalPlayer(Guid(1));
        let x = if missing_coverage { 191.89 } else { 90.0 };
        let radius = 0.1;
        scene.register_body(SpatialBody::new(id, pose(Vector3::new(x, 96.0, 1.0)), now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(
                    free_definition(Vector3::zero(), radius),
                    false,
                )),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        let duration = crate::spatial::MOBILE_CONTACT_TICK_SECONDS;
        // Running-jump-scale velocity must survive even for a small mobile body.
        let velocity = Vector3::new(18.0, 0.0, 13.0);
        scene.body_mut(id).unwrap().retained.velocity = velocity;
        let updates = crate::spatial::advance_body_contacts(
            &collision,
            &[scene.body(id).unwrap().clone()],
            Guid(0xda55_ffff),
            duration,
            |_, _| {
                crate::spatial::ContactStepActuation::ballistic(if missing_coverage {
                    Vector3::new(0.0, 0.0, -9.8)
                } else {
                    Vector3::zero()
                })
            },
        )
        .unwrap();
        let update = &updates[0];
        if missing_coverage {
            assert!(update.unavailable_owner.is_some());
            assert_eq!(update.displacement, Vector3::zero());
            assert_eq!(update.velocity, Vector3::zero());
            assert!(update.motion.is_empty());
        } else {
            assert!(update.unavailable_owner.is_none());
            assert!((update.displacement - velocity * duration).length() < 0.0001);
            assert_eq!(update.velocity, velocity);
            assert_eq!(update.motion.len(), 1);
        }
    }
}

#[test]
fn prepared_local_player_separates_without_inheriting_incoming_mob_velocity() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let mob = SpatialBodyId::Entity(Guid(2));
    for (id, x, speed) in [(player, 90.0, 0.0), (mob, 90.9, -3.0)] {
        scene.register_body(SpatialBody::new(id, pose(Vector3::new(x, 96.0, 0.5)), now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(
                    free_definition(Vector3::zero(), 0.5),
                    false,
                )),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        scene.body_mut(id).unwrap().retained.velocity = Vector3::new(speed, 0.0, 0.0);
    }
    let bodies = [
        scene.body(player).unwrap().clone(),
        scene.body(mob).unwrap().clone(),
    ];
    let updates = advance_body_contacts(
        &collision,
        &bodies,
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |_, _| ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    let player_update = updates
        .iter()
        .find(|update| update.body_id == player)
        .unwrap();
    assert!(player_update.displacement.x < 0.0);
    assert_eq!(player_update.velocity, Vector3::zero());
    assert_eq!(player_update.accepted_motion.velocity, Vector3::zero());
    assert_eq!(
        updates
            .iter()
            .find(|update| update.body_id == mob)
            .unwrap()
            .velocity,
        Vector3::zero()
    );
}

#[test]
fn contact_relaxation_yields_on_floor_and_respects_hard_entities_over_multiple_steps() {
    for pinned in [false, true] {
        let now = Instant::now();
        let collision = flat_collision_scene();
        let mut scene = SpatialScene::new();
        let player = SpatialBodyId::LocalPlayer(Guid(1));
        let mob = SpatialBodyId::Entity(Guid(2));
        let hard = SpatialBodyId::Entity(Guid(3));
        for (id, x) in [(player, 90.0), (mob, 90.9), (hard, 91.9)] {
            if id == hard && !pinned {
                continue;
            }
            scene.register_body(SpatialBody::new(id, pose(Vector3::new(x, 96.0, 0.5)), now));
            scene
                .set_dynamic_physical_body(
                    id,
                    Some(dynamic_definition(
                        free_definition(Vector3::zero(), 0.5),
                        false,
                    )),
                    PhysicalCollisionFilter::ALL,
                    None,
                )
                .unwrap();
            if id == hard {
                scene
                    .body_mut(id)
                    .unwrap()
                    .physical
                    .as_mut()
                    .unwrap()
                    .dynamic
                    .as_mut()
                    .unwrap()
                    .demand
                    .integration = LocalIntegrationDemand::Excluded;
            }
        }
        let anchor = Guid(0xda55_ffff);
        // A player biased against displacement relaxes more slowly when the mob is pinned.
        // Observe two seconds of recovery, independent of the configured tick duration.
        let recovery_ticks = (2.0 / crate::spatial::MOBILE_CONTACT_TICK_SECONDS).ceil() as usize;
        for _ in 0..recovery_ticks {
            let bodies = scene.body_store.iter_bodies().cloned().collect::<Vec<_>>();
            let updates = crate::spatial::advance_body_contacts(
                &collision,
                &bodies,
                anchor,
                crate::spatial::MOBILE_CONTACT_TICK_SECONDS,
                |_, _| crate::spatial::ContactStepActuation::ballistic(Vector3::zero()),
            )
            .unwrap();
            for update in updates {
                assert!(update.unavailable_owner.is_none());
                assert_eq!(
                    update.velocity,
                    Vector3::zero(),
                    "separation must not launch a body"
                );
                assert!(
                    update
                        .motion
                        .iter()
                        .filter_map(crate::spatial::ContactMotionSegment::path)
                        .all(|path| {
                            (path.primary().final_point().center().z - 0.5).abs() < 1e-6
                        })
                );
                let body = scene.body_mut(update.body_id).unwrap();
                body.pose.coords = body.pose.coords + update.displacement;
                body.retained.velocity = update.velocity;
                body.physical
                    .as_mut()
                    .unwrap()
                    .dynamic
                    .as_mut()
                    .unwrap()
                    .placement = update.membership;
            }
        }
        let player_x = scene.body(player).unwrap().pose.coords.x;
        let mob_x = scene.body(mob).unwrap().pose.coords.x;
        assert!(player_x < 90.0);
        if pinned {
            assert!(
                (mob_x - (90.9 + CONTACT_EPSILON)).abs() < 0.0001,
                "hard target allowed yielding through it"
            );
        } else {
            assert!(
                mob_x - 90.9 + CONTACT_EPSILON >= 90.0 - player_x,
                "mobile body should receive at least the player correction share"
            );
        }
        // Finite-time separation rate depends on the tunable player weight; residual
        // compression is allowed. The hard target and no-momentum checks above remain strict.
        assert!(
            mob_x - player_x > 0.9,
            "relaxation must reduce the initial overlap"
        );
    }
}

#[test]
fn contact_relaxation_bounds_total_travel_across_many_contacts() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let radius = 0.5;
    // Deliberately compressed grid: each body encounters several overlapping neighbors.
    for index in 0..9 {
        let id = if index == 4 {
            SpatialBodyId::LocalPlayer(Guid(index + 1))
        } else {
            SpatialBodyId::Entity(Guid(index + 1))
        };
        let center = Vector3::new(
            90.0 + (index % 3) as f32 * radius,
            96.0 + (index / 3) as f32 * radius,
            radius,
        );
        scene.register_body(SpatialBody::new(id, pose(center), now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(
                    free_definition(Vector3::zero(), radius),
                    false,
                )),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
    }
    let bodies = scene.body_store.iter_bodies().cloned().collect::<Vec<_>>();
    let updates = crate::spatial::advance_body_contacts(
        &collision,
        &bodies,
        Guid(0xda55_ffff),
        crate::spatial::MOBILE_CONTACT_TICK_SECONDS,
        |_, _| crate::spatial::ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    let allowance = radius * crate::spatial::MOBILE_CONTACT_CORRECTION_TRAVEL_RADIUS_RATIO;
    let rounding_tolerance = 0.0001;
    let mut exhausted = false;
    for update in updates {
        assert!(update.unavailable_owner.is_none());
        assert_eq!(update.velocity, Vector3::zero());
        let mut center = scene.body(update.body_id).unwrap().pose.coords;
        let mut travel = 0.0;
        for path in update
            .motion
            .iter()
            .filter_map(crate::spatial::ContactMotionSegment::path)
        {
            let next = path.primary().final_point().center();
            travel += (next - center).length();
            center = next;
        }
        // Net displacement alone would miss a body spending the allowance repeatedly
        // in opposing directions during the fixed passes.
        assert!(travel <= allowance + rounding_tolerance, "travel={travel}");
        assert!(update.displacement.length() <= travel + rounding_tolerance);
        exhausted |= travel >= allowance - rounding_tolerance;
    }
    assert!(
        exhausted,
        "fixture must exercise an exhausted correction allowance"
    );
}

#[test]
fn contact_relaxation_preserves_other_progress_when_one_correction_lacks_coverage() {
    let now = Instant::now();
    let mut collision = CollisionScene::new();
    collision.insert(flat_collision_asset(0)).unwrap();
    let mut scene = SpatialScene::new();
    let first = SpatialBodyId::LocalPlayer(Guid(1));
    let second = SpatialBodyId::Entity(Guid(2));
    for (id, x) in [(first, 191.74), (second, 191.89)] {
        scene.register_body(SpatialBody::new(id, pose(Vector3::new(x, 96.0, 1.0)), now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(
                    free_definition(Vector3::zero(), 0.1),
                    false,
                )),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
    }
    let bodies = scene.body_store.iter_bodies().cloned().collect::<Vec<_>>();
    let updates = crate::spatial::advance_body_contacts(
        &collision,
        &bodies,
        Guid(0xda55_ffff),
        crate::spatial::MOBILE_CONTACT_TICK_SECONDS,
        |_, _| crate::spatial::ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    let first_update = updates
        .iter()
        .find(|update| update.body_id == first)
        .unwrap();
    let second_update = updates
        .iter()
        .find(|update| update.body_id == second)
        .unwrap();
    assert!(first_update.displacement.x < 0.0);
    assert!(first_update.unavailable_owner.is_none());
    assert_eq!(second_update.displacement, Vector3::zero());
    assert!(second_update.unavailable_owner.is_some());

    // The public collection preserves ordinary motion even if the later separation cannot
    // prove coverage. Rejection is an observation, not a replacement for the accepted prefix.
    let collection = scene
        .advance_dynamic_entity_collection(&collision, MOBILE_CONTACT_TICK_SECONDS, now, |_| {
            Ok(PhysicalBodyInput::autonomous(
                PhysicalBodyActuation::free_flight(Vector3::new(0.0, 1.0, 0.0))?,
            ))
        })
        .unwrap();
    let DynamicEntityBodyOutcome::Integrated(second_result) = collection
        .outcomes
        .iter()
        .find(|outcome| outcome.body_id() == second)
        .unwrap()
    else {
        panic!("partial coverage must retain integrated movement")
    };
    assert!(second_result.displacement.y > 0.0);
    assert!(
        collection
            .coverage_rejections
            .iter()
            .any(|rejection| rejection.body_id == second)
    );
    assert_eq!(
        second_result.current_contact,
        scene.body(second).unwrap().contact
    );
}

fn publish_contact_updates(scene: &mut SpatialScene, updates: Vec<ContactBodyUpdate>) {
    for update in updates {
        assert!(update.unavailable_owner.is_none());
        let mut body = scene.body(update.body_id).unwrap().clone();
        update.apply_physical_state(&mut body).unwrap();
        scene.update_body(body).unwrap();
    }
}

#[test]
fn modest_step_head_on_contact_preserves_order_and_allows_escape() {
    for radii in [[0.5, 0.5], [0.1, 0.5]] {
        let now = Instant::now();
        let collision = flat_collision_scene();
        let mut scene = SpatialScene::new();
        let player = SpatialBodyId::LocalPlayer(Guid(1));
        let mob = SpatialBodyId::Entity(Guid(2));
        let separation = radii[0] + radii[1];
        for (index, id) in [player, mob].into_iter().enumerate() {
            scene.register_body(SpatialBody::new(
                id,
                pose(Vector3::new(90.0 + index as f32 * separation, 96.0, 1.0)),
                now,
            ));
            scene
                .set_dynamic_physical_body(
                    id,
                    Some(dynamic_definition(
                        free_definition(Vector3::zero(), radii[index]),
                        false,
                    )),
                    PhysicalCollisionFilter::ALL,
                    None,
                )
                .unwrap();
            let speed = radii[index] * MOBILE_CONTACT_CORRECTION_TRAVEL_RADIUS_RATIO
                / MOBILE_CONTACT_TICK_SECONDS;
            scene.body_mut(id).unwrap().retained.velocity =
                Vector3::new(if index == 0 { speed } else { -speed }, 0.0, 0.0);
        }
        for _ in 0..16 {
            let bodies = [
                scene.body(player).unwrap().clone(),
                scene.body(mob).unwrap().clone(),
            ];
            let updates = advance_body_contacts(
                &collision,
                &bodies,
                Guid(0xda55_ffff),
                MOBILE_CONTACT_TICK_SECONDS,
                |_, _| ContactStepActuation::ballistic(Vector3::zero()),
            )
            .unwrap();
            publish_contact_updates(&mut scene, updates);
            assert!(
                scene.body(player).unwrap().pose.coords.x < scene.body(mob).unwrap().pose.coords.x,
                "admitted opposing travel crossed body centers"
            );
            for id in [player, mob] {
                assert_eq!(scene.body(id).unwrap().retained.velocity.z, 0.0);
            }
        }
        let before =
            scene.body(mob).unwrap().pose.coords.x - scene.body(player).unwrap().pose.coords.x;
        // A reverse input must overcome only bounded motor recovery, never an overlap veto.
        for _ in 0..120 {
            let bodies = [
                scene.body(player).unwrap().clone(),
                scene.body(mob).unwrap().clone(),
            ];
            let updates = advance_body_contacts(
                &collision,
                &bodies,
                Guid(0xda55_ffff),
                MOBILE_CONTACT_TICK_SECONDS,
                |body, _| {
                    ContactStepActuation::driven(
                        Vector3::zero(),
                        Vector3::new(if body.id == player { -2.0 } else { 2.0 }, 0.0, 0.0),
                        Vector3::new(0.0, 0.0, 1.0),
                    )
                },
            )
            .unwrap();
            publish_contact_updates(&mut scene, updates);
        }
        let after =
            scene.body(mob).unwrap().pose.coords.x - scene.body(player).unwrap().pose.coords.x;
        assert!(
            after > before + separation,
            "reverse motors did not release contact"
        );
    }
}

#[test]
fn driven_corner_crowd_respects_hard_walls_and_releases_the_player() {
    let now = Instant::now();
    let mut collision = flat_collision_scene();
    let mut asset = flat_collision_asset(0);
    let corner = Vector3::new(92.0, 98.0, 1.0);
    let walls = [
        Quaternion::identity(),
        Quaternion::from_axis_angle(Vector3::new(0.0, 0.0, 1.0), std::f32::consts::FRAC_PI_2)
            .unwrap(),
    ]
    .into_iter()
    .enumerate()
    .map(|(source_index, orientation)| {
        PlacedCollider::new(
            polygon_wall_shape(),
            LandblockPlacement {
                origin: corner,
                orientation,
            },
            ColliderScale::uniform(1.0).unwrap(),
            StaticColliderPlacement::OutdoorExplicit { source_index },
        )
        .unwrap()
    })
    .collect();
    asset.static_geometry = LandblockColliders::new(walls, Vec::new());
    collision.insert(asset).unwrap();
    let mut scene = SpatialScene::new();
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let ids = [
        player,
        SpatialBodyId::Entity(Guid(2)),
        SpatialBodyId::Entity(Guid(3)),
    ];
    let radius = 0.5;
    for (id, (x, y)) in ids
        .into_iter()
        .zip([(90.55, 97.5), (91.5, 97.5), (91.5, 96.55)])
    {
        scene.register_body(SpatialBody::new(id, pose(Vector3::new(x, y, radius)), now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(
                    grounded_definition_with_spheres(
                        PhysicalSphereSet::new(
                            Sphere {
                                center: Vector3::zero(),
                                radius,
                            },
                            None,
                        )
                        .unwrap(),
                    ),
                    false,
                )),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
    }
    let mut release_origin = Vector3::zero();
    for step in 0..480 {
        if step == 360 {
            release_origin = scene.body(player).unwrap().pose.coords;
        }
        for id in ids {
            scene.wake_dynamic_body(id);
        }
        let update = scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32((step + 1) as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |body| {
                    let direction = if body.id == player && step >= 360 {
                        -1.0
                    } else {
                        1.0
                    };
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::grounded_drive(Vector3::new(
                            direction, direction, 0.0,
                        ))?,
                        PhysicalReferenceInput::body(None),
                        true,
                    ))
                },
            )
            .unwrap();
        assert!(update.coverage_rejections.is_empty());
        for id in ids {
            let body = scene.body(id).unwrap();
            assert!(
                body.pose.coords.x
                    <= corner.x - radius + crate::spatial::bsp_query::CONTACT_EPSILON,
                "crossed x wall: {:?}",
                body.pose.coords
            );
            assert!(
                body.pose.coords.y
                    <= corner.y - radius + crate::spatial::bsp_query::CONTACT_EPSILON,
                "crossed y wall: {:?}",
                body.pose.coords
            );
            assert_eq!(body.retained.velocity.z, 0.0);
            assert!((body.pose.coords.z - radius).abs() <= CONTACT_EPSILON);
        }
    }
    let escaped = scene.body(player).unwrap().pose.coords;
    assert!(
        escaped.x < release_origin.x - radius && escaped.y < release_origin.y - radius,
        "player could not reverse out of the corner: {release_origin:?} -> {escaped:?}"
    );
}

#[test]
fn clipped_body_paths_retain_only_accepted_upper_sphere_domains() {
    for (start_x, upper_inside) in [(99.49, true), (99.34, false)] {
        let now = Instant::now();
        let collision = thin_cell_collision_scene();
        let player = SpatialBodyId::LocalPlayer(Guid(1));
        let hard = SpatialBodyId::Entity(Guid(2));
        let radius = 0.05;
        let spheres = PhysicalSphereSet::new(
            Sphere {
                center: Vector3::zero(),
                radius,
            },
            Some(Sphere {
                center: Vector3::new(0.6, 0.0, 1.0),
                radius,
            }),
        )
        .unwrap();
        let mut scene = SpatialScene::new();
        scene.register_body(SpatialBody::new(
            player,
            pose(Vector3::new(start_x, 96.0, 1.0)),
            now,
        ));
        scene
            .set_dynamic_physical_body(
                player,
                Some(dynamic_definition(
                    grounded_definition_with_spheres(spheres),
                    false,
                )),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        scene.body_mut(player).unwrap().retained.velocity = Vector3::new(
            radius * MOBILE_CONTACT_CORRECTION_TRAVEL_RADIUS_RATIO / MOBILE_CONTACT_TICK_SECONDS,
            0.0,
            0.0,
        );
        install_free_dynamic_with_radius(
            &mut scene,
            hard,
            Vector3::new(start_x + 2.0 * radius + 0.003, 96.0, 1.0),
            Vector3::zero(),
            radius,
            fallback_target(Arc::new(CollisionShape::Ball(CollisionBall {
                center: Vector3::zero(),
                radius,
            }))),
            now,
        );
        scene
            .body_mut(hard)
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .dynamic
            .as_mut()
            .unwrap()
            .demand
            .integration = LocalIntegrationDemand::Excluded;
        let bodies = [
            scene.body(player).unwrap().clone(),
            scene.body(hard).unwrap().clone(),
        ];
        let updates = advance_body_contacts(
            &collision,
            &bodies,
            Guid(0xda55_ffff),
            MOBILE_CONTACT_TICK_SECONDS,
            |_, _| ContactStepActuation::ballistic(Vector3::zero()),
        )
        .unwrap();
        let update = &updates[0];
        assert!(update.unavailable_owner.is_none());
        assert!(
            update.displacement.x > 0.0 && update.displacement.x < 0.005,
            "fixture did not clip before the upper sphere's portal entry: {:?}",
            update.displacement
        );
        let cell = Guid(0xda55_0100);
        assert_eq!(update.membership.committed_cell(), None);
        assert_eq!(
            update.membership.reached_env_cells().contains(&cell),
            upper_inside
        );
        for segment in &update.motion {
            let Some(path) = segment.path() else {
                continue;
            };
            assert!(
                !path
                    .primary()
                    .final_point()
                    .placement()
                    .reached_env_cells()
                    .contains(&cell)
            );
            assert_eq!(
                path.membership().reached_env_cells().contains(&cell),
                upper_inside
            );
            assert_eq!(
                path.reached_membership()
                    .reached_env_cells()
                    .contains(&cell),
                upper_inside
            );
        }
        let previous = &bodies[0];
        let mut current = previous.clone();
        update.apply_physical_state(&mut current).unwrap();
        let published =
            PlacedMotionPath::from_contact_motion(previous, &current, &update.motion).unwrap();
        assert_eq!(published.final_point().placement(), &update.membership);
        assert_eq!(
            published
                .initial()
                .placement()
                .reached_env_cells()
                .contains(&cell),
            upper_inside
        );
        assert!(published.legs().iter().all(|leg| {
            leg.end().placement().reached_env_cells().contains(&cell) == upper_inside
        }));
    }
}

const BSP_STAIR_FRONT_X: f32 = 90.5;

fn bsp_stair_scene() -> CollisionScene {
    let mut polygons = HashMap::new();
    for (index, (front, end, height)) in [(BSP_STAIR_FRONT_X, 91.5, 0.3), (91.5, 100.0, 0.6)]
        .into_iter()
        .enumerate()
    {
        for (face, vertices, normal) in [
            (
                0,
                vec![
                    Vector3::new(front, 94.0, 0.0),
                    Vector3::new(front, 94.0, height),
                    Vector3::new(front, 98.0, height),
                    Vector3::new(front, 98.0, 0.0),
                ],
                Vector3::new(-1.0, 0.0, 0.0),
            ),
            (
                1,
                vec![
                    Vector3::new(front, 94.0, height),
                    Vector3::new(end, 94.0, height),
                    Vector3::new(end, 98.0, height),
                    Vector3::new(front, 98.0, height),
                ],
                Vector3::new(0.0, 0.0, 1.0),
            ),
        ] {
            let id = (index * 2 + face) as u16;
            let d = -normal.dot(&vertices[0]);
            polygons.insert(
                id,
                CollisionPolygon {
                    vertices,
                    normal,
                    d,
                },
            );
        }
    }
    collision_with_polygons(polygons)
}

#[test]
fn back_face_floor_overlap_recovers_support_before_walking() {
    let height = 384.0;
    let vertices = vec![
        Vector3::new(80.0, 86.0, height),
        Vector3::new(100.0, 86.0, height),
        Vector3::new(100.0, 106.0, height),
        Vector3::new(80.0, 106.0, height),
    ];
    let collision = collision_with_polygons(HashMap::from([
        (
            0,
            CollisionPolygon {
                vertices: vertices.clone(),
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: -height,
            },
        ),
        (
            1,
            CollisionPolygon {
                vertices: vertices.into_iter().rev().collect(),
                normal: Vector3::new(0.0, 0.0, -1.0),
                d: height,
            },
        ),
    ]));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let standing_z = height + primary.radius - primary.center.z;
    // Reproduce an endpoint rounded slightly beyond the admitted sweep contact band.
    let initial = pose(Vector3::new(
        90.0,
        96.0,
        standing_z - CONTACT_EPSILON * 1.125,
    ));
    let id = SpatialBodyId::LocalPlayer(Guid(1));
    let mut scene = SpatialScene::new();
    scene.register_body(SpatialBody::new(id, initial, Instant::now()));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    for _ in 0..3 {
        scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                Instant::now(),
                |_| {
                    Ok(PhysicalBodyInput::autonomous(
                        PhysicalBodyActuation::Grounded(
                            GroundedBodyActuation::drive(Vector3::new(1.0, 0.0, 0.0)).unwrap(),
                        ),
                    ))
                },
            )
            .unwrap();
        let body = scene.body(id).unwrap();
        assert!(
            body.physical
                .as_ref()
                .unwrap()
                .response
                .ground()
                .walkable_support()
                .is_some()
        );
        assert!((body.pose.coords.z - standing_z).abs() <= CONTACT_EPSILON);
        assert!(body.pose.coords.x > initial.coords.x);
    }
}

fn collision_with_polygons(polygons: HashMap<u16, CollisionPolygon>) -> CollisionScene {
    let box_bounds = CollisionBox::from_points(
        polygons
            .values()
            .flat_map(|polygon| polygon.vertices.iter().copied()),
    )
    .unwrap();
    let bounds = Sphere {
        center: box_bounds.center(),
        radius: box_bounds.circumradius(),
    };
    let shape = Arc::new(CollisionShape::Bsp(BspSolid {
        bsp: BspNode::Leaf(BspLeaf {
            index: 0,
            solid: 0,
            sphere: Some(bounds),
            poly_ids: polygons.keys().copied().collect(),
        }),
        bounds,
        box_bounds,
        polygons,
    }));
    let collider = PlacedCollider::new(
        shape,
        LandblockPlacement {
            origin: Vector3::zero(),
            orientation: Quaternion::identity(),
        },
        ColliderScale::uniform(1.0).unwrap(),
        StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
    )
    .unwrap();
    let mut asset = flat_collision_asset(0);
    asset.static_geometry = LandblockColliders::new(vec![collider], Vec::new());
    let mut collision = flat_collision_scene();
    collision.insert(asset).unwrap();
    collision
}

#[test]
fn crowd_correction_steps_up_without_generating_velocity_or_timed_travel() {
    let now = Instant::now();
    let collision = bsp_stair_scene();
    let mut scene = SpatialScene::new();
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let mob = SpatialBodyId::Entity(Guid(2));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let floor_z = primary.radius - primary.center.z;
    for (id, x) in [(player, 90.4), (mob, 91.05)] {
        scene.register_body(SpatialBody::new(
            id,
            pose(Vector3::new(x, 96.0, floor_z + 0.3)),
            now,
        ));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
    }
    let bodies = [
        scene.body(player).unwrap().clone(),
        scene.body(mob).unwrap().clone(),
    ];
    let updates = advance_body_contacts(
        &collision,
        &bodies,
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |_, _| ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    let moved = updates.iter().find(|update| update.body_id == mob).unwrap();
    assert!(
        moved.displacement.z > 0.2,
        "correction did not climb: {:?}",
        moved.displacement
    );
    assert!(moved.ground.walkable_support().is_some());
    assert_eq!(moved.velocity, Vector3::zero());
    assert_eq!(moved.accepted_motion.velocity, Vector3::zero());
    assert!(
        moved
            .motion
            .iter()
            .all(|segment| !matches!(segment, crate::spatial::ContactMotionSegment::Travel { .. }))
    );
}

#[test]
fn bsp_stairs_allow_forward_progress_with_a_mobile_body_on_the_steps() {
    for with_mob in [false, true] {
        let now = Instant::now();
        let collision = bsp_stair_scene();
        let mut scene = SpatialScene::new();
        let player = SpatialBodyId::LocalPlayer(Guid(1));
        let mob = SpatialBodyId::Entity(Guid(2));
        let definition = grounded_definition();
        let primary = definition.spheres().primary();
        let floor_z = primary.radius - primary.center.z;
        for (id, x, z) in [(player, 89.5, floor_z), (mob, 91.0, floor_z + 0.3)] {
            if id == mob && !with_mob {
                continue;
            }
            scene.register_body(SpatialBody::new(id, pose(Vector3::new(x, 96.0, z)), now));
            scene
                .set_dynamic_physical_body(
                    id,
                    Some(dynamic_definition(definition, false)),
                    PhysicalCollisionFilter::ALL,
                    None,
                )
                .unwrap();
        }
        // Occupied stairs now require sustained slow pushing; hard clearance and eventual
        // top support remain the invariant, not the former near-free-running completion time.
        let seconds = if with_mob {
            4.0 / crate::spatial::mobile_contact::MOBILE_PUSH_THROUGH_SPEED
        } else {
            2.0
        };
        for _ in 0..(seconds / MOBILE_CONTACT_TICK_SECONDS).round() as usize {
            let bodies = scene.body_store.iter_bodies().cloned().collect::<Vec<_>>();
            let updates = advance_body_contacts(
                &collision,
                &bodies,
                Guid(0xda55_ffff),
                MOBILE_CONTACT_TICK_SECONDS,
                |body, ground| {
                    let actuation = if body.id == player {
                        GroundedBodyActuation::drive(Vector3::new(5.0, 0.0, 0.0)).unwrap()
                    } else {
                        GroundedBodyActuation::coast()
                    };
                    grounded_step_input(body, ground, &actuation)
                },
            )
            .unwrap();
            for update in &updates {
                if let Some(support) = update.ground.walkable_support() {
                    assert!(
                        update.velocity.dot(&support.normal).abs()
                            <= crate::spatial::bsp_query::CONTACT_EPSILON,
                        "supported stair body retained normal velocity: {:?}",
                        update.velocity
                    );
                }
            }
            publish_contact_updates(&mut scene, updates);
            for body in scene.body_store.iter_bodies() {
                assert!(body.pose.coords.z >= floor_z - CONTACT_EPSILON);
            }
        }
        let position = scene.body(player).unwrap().pose.coords;
        assert!(
            position.x > 92.0,
            "stair progress stopped (mob={with_mob}): {position:?}, player {:?}, occupant {:?}",
            scene.body(player).map(|body| (
                body.retained.velocity,
                body.physical.as_ref().unwrap().response
            )),
            scene
                .body(mob)
                .map(|body| (body.pose.coords, body.retained.velocity))
        );
        assert!(
            (position.z - floor_z - 0.6).abs() < CONTACT_EPSILON,
            "player did not retain top support (mob={with_mob}): {position:?}"
        );
        if with_mob {
            assert!(
                scene.body(mob).unwrap().pose.coords.x > 91.5,
                "contact never moved the stair occupant"
            );
            // Mobile ordering is not exhaustive; stair clearance and support above are
            // the invariant, even when a strongly biased player passes the yielding occupant.
        }
    }
}

#[test]
fn retained_support_is_invalidated_by_launch_or_owner_replacement() {
    for replace_owner in [false, true] {
        let now = Instant::now();
        let mut collision = flat_collision_scene();
        let mut scene = SpatialScene::new();
        let player = SpatialBodyId::LocalPlayer(Guid(1));
        let definition = grounded_definition();
        let primary = definition.spheres().primary();
        scene.register_body(SpatialBody::new(
            player,
            pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z)),
            now,
        ));
        scene
            .set_dynamic_physical_body(
                player,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        // Grounded gravity belongs to the response, not an additive server force snapshot.
        scene.body_mut(player).unwrap().retained.acceleration = Vector3::new(99.0, 99.0, 99.0);
        let updates = advance_body_contacts(
            &collision,
            &[scene.body(player).unwrap().clone()],
            Guid(0xda55_ffff),
            MOBILE_CONTACT_TICK_SECONDS,
            |body, ground| {
                assert!(ground.walkable_support().is_some());
                grounded_step_input(body, ground, &GroundedBodyActuation::coast())
            },
        )
        .unwrap();
        publish_contact_updates(&mut scene, updates);
        if replace_owner {
            let mut replacement = flat_collision_asset(0);
            replacement.terrain = TerrainCollisionSurface::empty();
            collision.insert(replacement).unwrap();
        } else {
            scene.body_mut(player).unwrap().retained.velocity.z = 2.0;
        }
        let updates = advance_body_contacts(
            &collision,
            &[scene.body(player).unwrap().clone()],
            Guid(0xda55_ffff),
            MOBILE_CONTACT_TICK_SECONDS,
            |body, ground| {
                assert!(matches!(ground, GroundState::Airborne));
                grounded_step_input(body, ground, &GroundedBodyActuation::coast())
            },
        )
        .unwrap();
        let update = &updates[0];
        assert!(update.unavailable_owner.is_none());
        assert!(matches!(update.ground, GroundState::Airborne));
        assert_eq!(update.velocity.x, 0.0);
        assert_eq!(update.velocity.y, 0.0);
        if replace_owner {
            assert!(update.displacement.z < 0.0 && update.velocity.z < 0.0);
        } else {
            assert!(update.displacement.z > 0.0 && update.velocity.z > 0.0);
        }
    }
}

fn grounded_step_input(
    body: &SpatialBody,
    ground: GroundState,
    actuation: &GroundedBodyActuation,
) -> anyhow::Result<ContactStepActuation> {
    PhysicalBodyActuation::Grounded(actuation.clone()).contact_step_input(
        body.physical
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("contact input requires body physics"))?,
        body.pose.rotation,
        body.retained.acceleration,
        ground,
        None,
        MOBILE_CONTACT_TICK_SECONDS,
    )
}

#[test]
fn completed_pose_only_interpolation_can_gain_physics_and_capture_contact_return() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let remote = SpatialBodyId::Entity(Guid(1));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let position = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
    scene.register_body(SpatialBody::new(remote, position, now));
    assert!(scene.apply_authoritative_body_effect(
        remote,
        AuthoritativePoseEffect::Interpolate {
            pose: position,
            keep_heading: false,
            adjusted_max_speed_mps: None,
        },
        AuthoritativeBodyVectors::default(),
        now,
    ));
    let input = SolveBodyInput::velocity(
        remote,
        position,
        ContactState::Unknown,
        Vector3::zero(),
        Vector3::zero(),
    );
    let (solved, _) = scene
        .advance_pose_only_body_kinematics(
            &input,
            Duration::from_secs_f32(MOBILE_CONTACT_TICK_SECONDS),
        )
        .unwrap();
    assert!(scene.apply_solved_runtime_body_kinematics(&solved));
    let body = scene.body(remote).unwrap();
    assert!(!body.has_pose_reconciliation_work());
    assert!(body.has_pose_reconciliation_state());
    scene
        .set_dynamic_physical_body(
            remote,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    let collection = scene
        .advance_dynamic_entity_collection(&collision, MOBILE_CONTACT_TICK_SECONDS, now, |_| {
            Ok(PhysicalBodyInput::referenced(
                PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                crate::spatial::PhysicalReferenceInput::body(None),
                true,
            ))
        })
        .unwrap();
    assert!(collection.coverage_rejections.is_empty());
    let body = scene.body(remote).unwrap();
    assert_eq!(body.contact, ContactState::Grounded);
    assert_eq!(
        body.reconciliation
            .as_ref()
            .unwrap()
            .physical_reference()
            .unwrap(),
        position
    );
}

#[test]
fn confirmation_uses_newly_proved_support_before_movement() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let position = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
    let target = Vector3::new(2.0, 0.0, 0.0);
    let mut body = SpatialBody::new(player, position, now);
    body.retained.velocity = target;
    let mut confirmed = position;
    let (_, maximum) = crate::spatial::pose_reconciliation::retail_constraint_distances(position);
    confirmed.coords.x -= maximum;
    let mut reconciliation = crate::spatial::PoseReconciliationState::default();
    reconciliation.confirm(confirmed, position);
    body.reconciliation = Some(Box::new(reconciliation));
    scene.register_body(body);
    scene
        .set_dynamic_physical_body(
            player,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    assert_eq!(scene.body(player).unwrap().contact, ContactState::Unknown);
    let input = crate::spatial::PhysicalBodyInput::referenced(
        PhysicalBodyActuation::Grounded(GroundedBodyActuation::drive(target).unwrap()),
        crate::spatial::PhysicalReferenceInput::body(None),
        false,
    );
    scene
        .advance_dynamic_entity_collection(&collision, MOBILE_CONTACT_TICK_SECONDS, now, |_| {
            Ok(input.clone())
        })
        .unwrap();
    let body = scene.body(player).unwrap();
    assert_eq!(body.contact, ContactState::Grounded);
    // Exhausted confirmation travel suppresses character drive on the first supported tick.
    assert_eq!(body.retained.velocity, Vector3::zero());
}

#[test]
fn supported_character_bursts_stop_and_reverse_without_reference_lag() {
    for id in [
        SpatialBodyId::LocalPlayer(Guid(1)),
        SpatialBodyId::Entity(Guid(1)),
    ] {
        for speed in [2.0, 8.0, 17.2] {
            let now = Instant::now();
            let collision = flat_collision_scene();
            let mut scene = SpatialScene::new();
            let definition = grounded_definition();
            let sphere = definition.spheres().primary();
            scene.register_body(SpatialBody::new(
                id,
                pose(Vector3::new(90.0, 96.0, sphere.radius - sphere.center.z)),
                now,
            ));
            scene
                .set_dynamic_physical_body(
                    id,
                    Some(dynamic_definition(definition, false)),
                    PhysicalCollisionFilter::ALL,
                    None,
                )
                .unwrap();
            acquire_support(&mut scene, &collision, id, now);
            let forward = Vector3::new(0.0, speed, 0.0);
            let side = Vector3::new(speed, 0.0, 0.0);
            for (tick, command) in [
                forward,
                forward,
                forward,
                Vector3::zero(),
                forward * -1.0,
                forward * -1.0,
                side,
                Vector3::zero(),
            ]
            .into_iter()
            .enumerate()
            {
                let before = scene.body(id).unwrap().pose;
                let interval = MOBILE_CONTACT_TICK_SECONDS;
                let authored_offset =
                    (command != Vector3::zero()).then_some(holtburger_common::RigidTransform {
                        translation: command * interval,
                        rotation: Quaternion::identity(),
                    });
                scene
                    .advance_dynamic_entity_collection(
                        &collision,
                        interval,
                        now + Duration::from_secs_f32(tick as f32 * interval),
                        |_| {
                            Ok(PhysicalBodyInput::referenced(
                                PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                                PhysicalReferenceInput::body(authored_offset),
                                true,
                            ))
                        },
                    )
                    .unwrap();
                let body = scene.body(id).unwrap();
                assert!((body.retained.velocity - command).length() < CONTACT_EPSILON);
                assert!((body.nominal.velocity - command).length() < CONTACT_EPSILON);
                assert!(
                    (body.pose.coords - before.coords - command * interval).length()
                        < CONTACT_EPSILON
                );
                assert!(
                    !body.has_pose_reconciliation_work(),
                    "ordinary burst created return lag"
                );
                assert_eq!(body.contact, ContactState::Grounded);
            }
        }
    }
}

#[test]
fn ordinary_free_impacts_apply_authored_bounce_or_inelastic_stop() {
    for restitution in [
        PhysicalRestitution::Elastic(PhysicalElasticity::MAXIMUM),
        PhysicalRestitution::Inelastic,
    ] {
        let now = Instant::now();
        let collision = flat_collision_scene();
        let mut scene = SpatialScene::new();
        let mover = SpatialBodyId::Entity(Guid(1));
        let hard = SpatialBodyId::Entity(Guid(2));
        for (id, x) in [(mover, 90.0), (hard, 91.0)] {
            scene.register_body(SpatialBody::new(id, pose(Vector3::new(x, 96.0, 1.0)), now));
            scene
                .set_dynamic_physical_body(
                    id,
                    Some(dynamic_definition(
                        free_definition(Vector3::zero(), 0.5),
                        false,
                    )),
                    PhysicalCollisionFilter::ALL,
                    None,
                )
                .unwrap();
        }
        scene.body_mut(mover).unwrap().retained.velocity = Vector3::new(2.0, 3.0, 0.0);
        scene
            .body_mut(mover)
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .response_policy
            .restitution = restitution;
        scene
            .body_mut(hard)
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .dynamic
            .as_mut()
            .unwrap()
            .demand
            .integration = LocalIntegrationDemand::Excluded;
        let bodies = [
            scene.body(mover).unwrap().clone(),
            scene.body(hard).unwrap().clone(),
        ];
        let updates = advance_body_contacts(
            &collision,
            &bodies,
            Guid(0xda55_ffff),
            MOBILE_CONTACT_TICK_SECONDS,
            |_, _| ContactStepActuation::ballistic(Vector3::zero()),
        )
        .unwrap();
        let update = &updates[0];
        assert!(update.unavailable_owner.is_none());
        let (normal, fraction) = update
            .motion
            .iter()
            .find_map(|segment| match segment {
                crate::spatial::ContactMotionSegment::Impact { hit, fraction, .. } => {
                    Some((hit.contact().normal, *fraction))
                }
                _ => None,
            })
            .unwrap();
        assert!(normal.x < -0.99);
        let incoming = Vector3::new(2.0, 3.0, 0.0);
        let expected = match restitution {
            PhysicalRestitution::Elastic(elasticity) => {
                incoming - normal * ((1.0 + elasticity.get()) * incoming.dot(&normal))
            }
            PhysicalRestitution::Inelastic => Vector3::zero(),
        };
        assert!((update.velocity - expected).length() < 0.0001);
        let travel =
            (incoming * fraction + expected * (1.0 - fraction)) * MOBILE_CONTACT_TICK_SECONDS;
        assert!((update.displacement - travel).length() < 0.0001);
    }
}

#[test]
fn grounded_landing_bounces_then_settles_without_persistent_tiny_rebounds() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let mover = SpatialBodyId::Entity(Guid(1));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let floor_z = primary.radius - primary.center.z;
    scene.register_body(SpatialBody::new(
        mover,
        pose(Vector3::new(90.0, 96.0, floor_z + 0.3)),
        now,
    ));
    scene
        .set_dynamic_physical_body(
            mover,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    let initial_fall_speed = 2.0;
    scene.body_mut(mover).unwrap().retained.velocity.z = -initial_fall_speed;
    scene
        .body_mut(mover)
        .unwrap()
        .physical
        .as_mut()
        .unwrap()
        .response_policy
        .restitution = PhysicalRestitution::Elastic(PhysicalElasticity::MAXIMUM);
    let mut bounced = false;
    for _ in 0..240 {
        let updates = advance_body_contacts(
            &collision,
            &[scene.body(mover).unwrap().clone()],
            Guid(0xda55_ffff),
            MOBILE_CONTACT_TICK_SECONDS,
            |body, ground| grounded_step_input(body, ground, &GroundedBodyActuation::coast()),
        )
        .unwrap();
        let update = &updates[0];
        let rebound = update.velocity.z > initial_fall_speed * PhysicalElasticity::MAXIMUM.get();
        if !bounced && rebound {
            assert!(matches!(update.ground, GroundState::Airborne));
            assert!(
                update.motion.iter().any(|segment| matches!(
                    segment,
                    crate::spatial::ContactMotionSegment::Impact { .. }
                )),
                "accepted landing lost its impact while rebounding"
            );
        }
        bounced |= rebound;
        assert!(
            scene.body(mover).unwrap().pose.coords.z + update.displacement.z
                >= floor_z - CONTACT_EPSILON
        );
        publish_contact_updates(&mut scene, updates);
    }
    assert!(bounced, "landing did not exercise authored restitution");
    let body = scene.body(mover).unwrap();
    assert_eq!(body.retained.velocity, Vector3::zero());
    let PhysicalBodyResponseState::Grounded { ground, .. } =
        body.physical.as_ref().unwrap().response
    else {
        panic!("grounded fixture lost response");
    };
    assert!(
        ground.walkable_support().is_some(),
        "tiny rebounds prevented stable support"
    );
}

#[test]
fn supported_launch_replaces_velocity_then_continues_ballistically() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    scene.register_body(SpatialBody::new(
        player,
        pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z)),
        now,
    ));
    scene
        .set_dynamic_physical_body(
            player,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    // Distinct incoming motion and opposing drive expose accidental addition, friction or braking.
    scene.body_mut(player).unwrap().retained.velocity = Vector3::new(-2.0, 0.0, 0.0);
    let launch = crate::spatial::GroundedLaunch::new(Vector3::new(18.0, 0.0, 13.0)).unwrap();
    let drive = GroundedBodyActuation::drive(Vector3::new(-8.0, 0.0, 0.0)).unwrap();
    for step in 0..3 {
        // A request made while airborne is rejected by support admission, not re-applied.
        let input = if step == 1 {
            drive.clone()
        } else {
            drive.clone().with_launch(launch)
        };
        let updates = advance_body_contacts(
            &collision,
            &[scene.body(player).unwrap().clone()],
            Guid(0xda55_ffff),
            MOBILE_CONTACT_TICK_SECONDS,
            |body, ground| grounded_step_input(body, ground, &input),
        )
        .unwrap();
        let update = &updates[0];
        assert_eq!(update.launch_admitted, step == 0);
        assert!(matches!(update.ground, GroundState::Airborne));
        let expected = launch.velocity()
            + Vector3::new(
                0.0,
                0.0,
                GROUNDED_CONFIG.gravity * MOBILE_CONTACT_TICK_SECONDS * (step + 1) as f32,
            );
        assert!(
            (update.velocity - expected).length() < 0.0001,
            "velocity {:?}, expected {:?}",
            update.velocity,
            expected
        );
        assert!((update.displacement - expected * MOBILE_CONTACT_TICK_SECONDS).length() < 0.0001);
        publish_contact_updates(&mut scene, updates);
    }
}

#[test]
fn ordinary_edge_protection_keeps_footing_and_tangent_motion_but_accepts_short_drops() {
    for (protected, height, wall) in [
        (true, 3.0, false),
        (false, 3.0, false),
        (true, 0.3, false),
        (true, 3.0, true),
    ] {
        let now = Instant::now();
        let mut polygons = HashMap::from([(
            0,
            CollisionPolygon {
                vertices: vec![
                    Vector3::new(90.0, 94.0, height),
                    Vector3::new(92.5, 94.0, height),
                    Vector3::new(92.5, 100.0, height),
                    Vector3::new(90.0, 100.0, height),
                ],
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: -height,
            },
        )]);
        let wall_y = 96.7;
        if wall {
            polygons.insert(
                1,
                CollisionPolygon {
                    vertices: vec![
                        Vector3::new(90.0, wall_y, 0.0),
                        Vector3::new(95.0, wall_y, 0.0),
                        Vector3::new(95.0, wall_y, 6.0),
                        Vector3::new(90.0, wall_y, 6.0),
                    ],
                    normal: Vector3::new(0.0, -1.0, 0.0),
                    d: wall_y,
                },
            );
        }
        let collision = collision_with_polygons(polygons);
        let mut scene = SpatialScene::new();
        let player = SpatialBodyId::LocalPlayer(Guid(1));
        let mut config = GROUNDED_CONFIG;
        config.edge_protection = if protected {
            EdgeProtection::Creature
        } else {
            EdgeProtection::None
        };
        let definition =
            PhysicalBodyDefinition::grounded(grounded_definition().spheres(), config).unwrap();
        let primary = definition.spheres().primary();
        let floor_z = primary.radius - primary.center.z;
        let initial = Vector3::new(92.49, 96.0, height + floor_z);
        scene.register_body(SpatialBody::new(player, pose(initial), now));
        scene
            .set_dynamic_physical_body(
                player,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        let drive_velocity = Vector3::new(3.0, 1.0, 0.0);
        let drive = GroundedBodyActuation::drive(drive_velocity).unwrap();
        scene.body_mut(player).unwrap().retained.velocity = drive_velocity;
        for _ in 0..60 {
            let updates = advance_body_contacts(
                &collision,
                &[scene.body(player).unwrap().clone()],
                Guid(0xda55_ffff),
                MOBILE_CONTACT_TICK_SECONDS,
                |body, ground| grounded_step_input(body, ground, &drive),
            )
            .unwrap();
            assert!(updates[0].unavailable_owner.is_none());
            let start_center = scene.body(player).unwrap().pose.coords + primary.center;
            let mut accepted_center = start_center;
            for path in updates[0]
                .motion
                .iter()
                .filter_map(crate::spatial::ContactMotionSegment::path)
            {
                assert!(
                    (path.primary().initial().center() - accepted_center).length()
                        < CONTACT_EPSILON
                );
                accepted_center = path.primary().final_point().center();
            }
            assert!(
                (accepted_center - start_center - updates[0].displacement).length()
                    < CONTACT_EPSILON
            );
            if protected && height > config.step_down_height {
                assert!(
                    updates[0].ground.walkable_support().is_some(),
                    "lost protected footing: {:?}",
                    updates[0]
                );
            }
            publish_contact_updates(&mut scene, updates);
        }
        let final_pose = scene.body(player).unwrap().pose.coords;
        if wall {
            // Compare the fixed collision band plus world-coordinate float roundoff.
            let clearance_tolerance = CONTACT_EPSILON + wall_y.abs() * f32::EPSILON;
            assert!(
                final_pose.y <= wall_y - primary.radius + clearance_tolerance,
                "edge slide crossed hard wall: {final_pose:?}"
            );
        }
        if protected && height > config.step_down_height {
            assert!(
                final_pose.x <= 92.5 + primary.radius + CONTACT_EPSILON,
                "crossed protected edge: {final_pose:?}"
            );
            assert!(
                final_pose.y > initial.y + 0.1,
                "lost edge tangent motion: {final_pose:?}"
            );
            assert!((final_pose.z - initial.z).abs() < CONTACT_EPSILON);
        } else {
            assert!(
                final_pose.x > initial.x + 0.5,
                "did not leave edge: {final_pose:?}"
            );
            assert!(
                final_pose.z < initial.z - 0.1,
                "did not descend: {final_pose:?}"
            );
        }
    }
}

#[test]
fn centered_yaw_preserves_footing_without_sphere_traversal() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    scene.register_body(SpatialBody::new(
        player,
        pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z)),
        now,
    ));
    scene
        .set_dynamic_physical_body(
            player,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    let heading = 0.25;
    let input = GroundedBodyActuation::coast()
        .with_control_heading(heading)
        .unwrap();
    scene.body_mut(player).unwrap().retained.omega = Vector3::new(
        0.0,
        0.0,
        std::f32::consts::TAU / MOBILE_CONTACT_TICK_SECONDS,
    );
    let updates = advance_body_contacts(
        &collision,
        &[scene.body(player).unwrap().clone()],
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |body, ground| grounded_step_input(body, ground, &input),
    )
    .unwrap();
    let update = &updates[0];
    assert!(update.ground.walkable_support().is_some());
    assert!(update.motion.iter().all(|segment| !matches!(
        segment,
        crate::spatial::ContactMotionSegment::Rotation { .. }
    )));
    assert!(update.displacement.length() < CONTACT_EPSILON);
    assert_eq!(update.velocity, Vector3::zero());
    let direction = Vector3::new(1.0, 0.0, 0.0);
    assert!(
        (update.rotation.rotate_vector(direction)
            - Quaternion::from_heading(heading).rotate_vector(direction))
        .length()
            < 0.0001
    );
}

#[test]
fn offset_rotation_preserves_root_and_checks_hard_obstacles_during_full_turns() {
    for projectile in [false, true] {
        for obstruction in 0..3 {
            let now = Instant::now();
            let mut collision = flat_collision_scene();
            let wall_y = 96.15;
            if obstruction == 1 {
                collision = collision_with_polygons(HashMap::from([(
                    0,
                    CollisionPolygon {
                        vertices: vec![
                            Vector3::new(89.0, wall_y, 0.0),
                            Vector3::new(94.0, wall_y, 0.0),
                            Vector3::new(94.0, wall_y, 4.0),
                            Vector3::new(89.0, wall_y, 4.0),
                        ],
                        normal: Vector3::new(0.0, -1.0, 0.0),
                        d: wall_y,
                    },
                )]));
            }
            let mut scene = SpatialScene::new();
            let player = SpatialBodyId::LocalPlayer(Guid(1));
            let root = Vector3::new(90.0, 96.0, 2.0);
            let offset = Vector3::new(1.0, 0.0, 0.0);
            let radius = 0.1;
            scene.register_body(SpatialBody::new(player, pose(root), now));
            scene
                .set_dynamic_physical_body(
                    player,
                    Some(dynamic_definition(free_definition(offset, radius), false)),
                    PhysicalCollisionFilter::ALL,
                    None,
                )
                .unwrap();
            if projectile {
                scene
                    .body_mut(player)
                    .unwrap()
                    .physical
                    .as_mut()
                    .unwrap()
                    .dynamic
                    .as_mut()
                    .unwrap()
                    .collision
                    .dynamic_collision
                    .missile = true;
            }
            scene.body_mut(player).unwrap().retained.omega = Vector3::new(
                0.0,
                0.0,
                std::f32::consts::TAU / MOBILE_CONTACT_TICK_SECONDS,
            );
            let target_center = root + offset + Vector3::new(0.0, 0.25, 0.0);
            if obstruction == 2 {
                let hard = SpatialBodyId::Entity(Guid(2));
                install_free_dynamic_with_radius(
                    &mut scene,
                    hard,
                    target_center,
                    Vector3::zero(),
                    radius,
                    fallback_target(Arc::new(CollisionShape::Ball(CollisionBall {
                        center: Vector3::zero(),
                        radius,
                    }))),
                    now,
                );
                scene
                    .body_mut(hard)
                    .unwrap()
                    .physical
                    .as_mut()
                    .unwrap()
                    .dynamic
                    .as_mut()
                    .unwrap()
                    .demand
                    .integration = LocalIntegrationDemand::Excluded;
            }
            let bodies = scene.body_store.iter_bodies().cloned().collect::<Vec<_>>();
            let updates = advance_body_contacts(
                &collision,
                &bodies,
                Guid(0xda55_ffff),
                MOBILE_CONTACT_TICK_SECONDS,
                |_, _| ContactStepActuation::ballistic(Vector3::zero()),
            )
            .unwrap();
            let update = &updates[0];
            assert!(update.unavailable_owner.is_none());
            assert_eq!(
                update.projectile_impact.is_some(),
                projectile && obstruction != 0
            );
            assert!(
                update.displacement.length() < 0.0001,
                "rotation translated root: {:?}",
                update.displacement
            );
            assert_eq!(update.velocity, Vector3::zero());
            let chords = update
                .motion
                .iter()
                .filter(|segment| {
                    matches!(
                        segment,
                        crate::spatial::ContactMotionSegment::Rotation { .. }
                    )
                })
                .count();
            assert!(
                chords > 0,
                "full physical turn was mistaken for stationary geometry"
            );
            assert!(chords <= crate::spatial::MOBILE_CONTACT_ANGULAR_CHORDS);
            let final_center = root + update.rotation.rotate_vector(offset);
            let path_center = update
                .motion
                .iter()
                .filter_map(crate::spatial::ContactMotionSegment::path)
                .next_back()
                .unwrap()
                .primary()
                .final_point()
                .center();
            assert!((path_center - final_center).length() < 0.0001);
            if obstruction == 0 {
                assert_eq!(chords, crate::spatial::MOBILE_CONTACT_ANGULAR_CHORDS);
            } else {
                assert!(chords < crate::spatial::MOBILE_CONTACT_ANGULAR_CHORDS);
                if obstruction == 1 {
                    assert!(final_center.y + radius <= wall_y + CONTACT_EPSILON);
                } else {
                    assert!(
                        (final_center - target_center).length() >= 2.0 * radius - CONTACT_EPSILON
                    );
                }
            }
        }
    }
}

#[test]
fn angular_paths_preserve_upper_only_cell_membership() {
    let now = Instant::now();
    let collision = thin_cell_collision_scene();
    let mut scene = SpatialScene::new();
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let spheres = PhysicalSphereSet::new(
        Sphere {
            center: Vector3::zero(),
            radius: 0.05,
        },
        Some(Sphere {
            center: Vector3::new(0.54, 0.6, 1.0),
            radius: 0.05,
        }),
    )
    .unwrap();
    let definition = PhysicalBodyDefinition::grounded(spheres, GROUNDED_CONFIG).unwrap();
    scene.register_body(SpatialBody::new(
        player,
        pose(Vector3::new(99.4, 96.0, 1.0)),
        now,
    ));
    scene
        .set_dynamic_physical_body(
            player,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    scene.body_mut(player).unwrap().retained.omega = Vector3::new(0.0, 0.0, -20.0);
    let updates = advance_body_contacts(
        &collision,
        &[scene.body(player).unwrap().clone()],
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |_, _| ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    let update = &updates[0];
    assert!(update.unavailable_owner.is_none());
    assert!(update.displacement.length() < 0.0001);
    let cell = Guid(0xda55_0100);
    assert_eq!(update.membership.committed_cell(), None);
    assert!(update.membership.reached_env_cells().contains(&cell));
    assert!(!update.motion.is_empty());
    for segment in &update.motion {
        let Some(path) = segment.path() else {
            continue;
        };
        assert!(
            !path
                .primary()
                .final_point()
                .placement()
                .reached_env_cells()
                .contains(&cell)
        );
    }
    assert!(
        update
            .motion
            .iter()
            .filter_map(crate::spatial::ContactMotionSegment::path)
            .next_back()
            .unwrap()
            .membership()
            .reached_env_cells()
            .contains(&cell)
    );
    let previous = scene.body(player).unwrap();
    let mut current = previous.clone();
    update.apply_physical_state(&mut current).unwrap();
    let published =
        PlacedMotionPath::from_contact_motion(previous, &current, &update.motion).unwrap();
    assert_eq!(published.final_point().placement(), &update.membership);
    assert_eq!(
        published.initial().placement(),
        &SpatialMembership::outdoor()
    );
    for leg in published.legs() {
        assert_eq!(leg.end().center(), previous.pose.coords);
    }
}

#[test]
fn unavailable_angular_coverage_keeps_checked_rotation_and_peer_progress() {
    let now = Instant::now();
    let mut collision = CollisionScene::new();
    collision.insert(flat_collision_asset(0)).unwrap();
    let mut scene = SpatialScene::new();
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let peer = SpatialBodyId::Entity(Guid(2));
    for (id, root, offset) in [
        (
            player,
            Vector3::new(191.3, 96.0, 2.0),
            Vector3::new(0.6, -0.6, 0.0),
        ),
        (peer, Vector3::new(90.0, 96.0, 2.0), Vector3::zero()),
    ] {
        scene.register_body(SpatialBody::new(id, pose(root), now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(free_definition(offset, 0.05), false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
    }
    scene.body_mut(player).unwrap().retained.omega = Vector3::new(0.0, 0.0, 20.0);
    scene.body_mut(peer).unwrap().retained.velocity = Vector3::new(1.0, 0.0, 0.0);
    let updates = advance_body_contacts(
        &collision,
        &[
            scene.body(player).unwrap().clone(),
            scene.body(peer).unwrap().clone(),
        ],
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |_, _| ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    for update in updates {
        if update.body_id == player {
            assert!(update.unavailable_owner.is_some(), "{update:?}");
            assert!(update.displacement.length() < 0.0001);
            assert!(!update.motion.is_empty(), "lost checked angular prefix");
            assert_ne!(update.rotation, Quaternion::identity());
        } else {
            assert!(update.unavailable_owner.is_none());
            assert!((update.displacement.x - MOBILE_CONTACT_TICK_SECONDS).abs() < 0.0001);
        }
    }
}

#[test]
fn reference_prediction_can_leave_coverage_while_physical_motion_stops() {
    let now = Instant::now();
    let mut collision = CollisionScene::new();
    collision.insert(flat_collision_asset(0)).unwrap();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::Entity(Guid(1));
    let start = pose(Vector3::new(191.9, 96.0, 2.0));
    scene.register_body(SpatialBody::new(id, start, now));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(
                free_definition(Vector3::zero(), 0.05),
                false,
            )),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    let velocity = Vector3::new(50.0, 0.0, 0.0);
    scene.body_mut(id).unwrap().retained.velocity = velocity;
    let body = scene.body(id).unwrap();
    let actuation = PhysicalBodyActuation::free_flight(velocity).unwrap();
    let predicted = crate::spatial::physical_body::predict_reference_motion(
        body,
        &actuation,
        MOBILE_CONTACT_TICK_SECONDS,
        AuthoritativeBodyVectors {
            velocity,
            acceleration: Vector3::zero(),
            omega: Vector3::zero(),
        },
        None,
        body.pose,
        body.physical.as_ref().unwrap().response.ground(),
    )
    .unwrap();
    assert!(
        start.coords.x + predicted.displacement.x
            > holtburger_common::position::METERS_PER_LANDBLOCK
    );
    assert_eq!(body.pose, start, "prediction changed canonical placement");
    // The physical body is still travelling at 50 m/s, but a stationary authority sample
    // must predict no travel or rotation. Neither actual continuation nor the flight
    // actuation's retained velocity is a nominal input.
    let stationary = crate::spatial::physical_body::predict_reference_motion(
        body,
        &actuation,
        MOBILE_CONTACT_TICK_SECONDS,
        AuthoritativeBodyVectors {
            velocity: Vector3::zero(),
            acceleration: Vector3::zero(),
            omega: Vector3::zero(),
        },
        None,
        body.pose,
        body.physical.as_ref().unwrap().response.ground(),
    )
    .unwrap();
    assert_eq!(stationary.displacement, Vector3::zero());
    assert_eq!(stationary.flight_rotation, Some(start.rotation));
    let mut reference = start;
    reference.rotation =
        Quaternion::from_axis_angle(Vector3::new(0.0, 0.0, 1.0), std::f32::consts::FRAC_PI_2)
            .unwrap();
    let offset = holtburger_common::RigidTransform {
        translation: Vector3::new(MOBILE_CONTACT_TICK_SECONDS, 0.0, 0.0),
        rotation: Quaternion::identity(),
    };
    let authored = crate::spatial::physical_body::predict_reference_motion(
        body,
        &actuation,
        MOBILE_CONTACT_TICK_SECONDS,
        AuthoritativeBodyVectors {
            velocity: Vector3::zero(),
            acceleration: Vector3::zero(),
            omega: Vector3::zero(),
        },
        Some(
            crate::spatial::body_movement::ResolvedAuthoredMotion::project(
                offset,
                body.pose.rotation,
                MOBILE_CONTACT_TICK_SECONDS,
            ),
        ),
        reference,
        body.physical.as_ref().unwrap().response.ground(),
    )
    .unwrap();
    let expected = reference.rotation.rotate_vector(offset.translation);
    assert!((authored.displacement - expected).length() < 0.0001);
    assert!(
        (authored.displacement - offset.translation).length() > 0.001,
        "authored reference travel inherited the actual body's heading"
    );

    let updates = advance_body_contacts(
        &collision,
        std::slice::from_ref(body),
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |_, _| ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    assert!(updates[0].unavailable_owner.is_some());
    assert_eq!(updates[0].displacement, Vector3::zero());
    assert_eq!(updates[0].velocity, Vector3::zero());
}

/// Return follows an independent stationary/moving target, including a packet-like replacement.
#[test]
fn character_return_tracks_reference_without_accumulating_nominal_speed() {
    use crate::spatial::{PHYSICAL_RETURN_GAIN, RETAIL_INTERPOLATION_TARGET_THRESHOLD_M};

    for ordinary_speed in [0.0, 2.0] {
        let collision = flat_collision_scene();
        let mut scene = SpatialScene::new();
        let id = SpatialBodyId::LocalPlayer(Guid(1));
        let definition = grounded_definition();
        let primary = definition.spheres().primary();
        let start = Vector3::new(90.0, 96.0, primary.radius - primary.center.z);
        let ordinary = Vector3::new(ordinary_speed, 0.0, 0.0);
        let mut body = SpatialBody::new(id, pose(start), Instant::now());
        body.retained.velocity = ordinary;
        scene.register_body(body);
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        let h = MOBILE_CONTACT_TICK_SECONDS;
        let sampled = PhysicalBodyInput::referenced(
            PhysicalBodyActuation::grounded_drive(ordinary).unwrap(),
            PhysicalReferenceInput::body(None),
            true,
        );
        let mut reconciliation = PoseReconciliationState::default();
        let mut reference = start + Vector3::new(1.0, 0.0, 0.0);
        // Long enough to expose the rejected accumulating-velocity recurrence, then repeat
        // with a target behind the body to exercise bounded reversal and braking.
        let steps = (6.0 / h).ceil() as usize;
        for epoch in 0..2 {
            if epoch == 1 {
                reference = scene.body(id).unwrap().pose.coords - Vector3::new(1.0, 0.0, 0.0);
            }
            reconciliation.correct(pose(reference), scene.body(id).unwrap().pose, false);
            let initial_error = (reference - scene.body(id).unwrap().pose.coords).length();
            let maximum_drive =
                ordinary.length() + PHYSICAL_RETURN_GAIN * (initial_error + ordinary.length() * h);
            for _ in 0..steps {
                let previous = scene.body(id).unwrap().clone();
                let mut nominal_velocity = ordinary;
                let updates = crate::spatial::advance_body_contact_collection(
                    &collision,
                    std::slice::from_ref(&previous),
                    Guid(0xda55_ffff),
                    h,
                    |body, ground, delta_seconds| {
                        let mut pending = Some(reconciliation);
                        let input = sampled.step(body, ground, delta_seconds, &mut pending)?;
                        reconciliation =
                            pending.expect("step retains the supplied state container");
                        nominal_velocity = input.nominal_velocity;
                        assert!((nominal_velocity - ordinary).length() < 0.0001);
                        Ok(input.actuation)
                    },
                )
                .unwrap()
                .bodies;
                reference = reference + ordinary * h;
                let update = &updates[0];
                // A reversal can spend a tick braking to zero. Bound the full drive by its
                // initial error envelope instead of assuming immediate tracking during braking.
                assert!(update.velocity.length() <= maximum_drive + 0.0001);
                let mut accepted = previous.pose;
                accepted.coords = accepted.coords + update.displacement;
                reconciliation.finish_physical_tick(
                    accepted,
                    update.velocity - nominal_velocity,
                    crate::spatial::PhysicalReferenceDomain::Horizontal,
                );
                publish_contact_updates(&mut scene, updates);
            }
            assert!(
                reconciliation.is_empty(),
                "settled return retained its reference"
            );
            let body = scene.body(id).unwrap();
            assert!(
                (reference - body.pose.coords).length() <= RETAIL_INTERPOLATION_TARGET_THRESHOLD_M
            );
            assert!(
                (body.retained.velocity - ordinary).length()
                    <= PHYSICAL_RETURN_GAIN * RETAIL_INTERPOLATION_TARGET_THRESHOLD_M
            );
        }
    }
}

#[test]
fn contact_collection_discards_excess_time_and_consumes_launch_once() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::LocalPlayer(Guid(1));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    scene.register_body(SpatialBody::new(
        id,
        pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z)),
        now,
    ));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut scene, &collision, id, now);
    scene.wake_dynamic_body(id);
    let launch_velocity = Vector3::new(0.0, 0.0, 5.0);
    let gravity = Vector3::new(0.0, 0.0, -9.8);
    let mut intervals = Vec::new();
    let before = scene.body(id).unwrap().clone();
    let updates = crate::spatial::advance_body_contact_collection(
        &collision,
        std::slice::from_ref(&before),
        Guid(0xda55_ffff),
        1.0,
        |body, ground, interval| {
            intervals.push(interval);
            // Exercise launch priority through production movement preparation with a return target.
            let input = PhysicalBodyInput::referenced(
                PhysicalBodyActuation::Grounded(
                    GroundedBodyActuation::drive(Vector3::new(-10.0, 0.0, 0.0))?
                        .with_launch(GroundedLaunch::new(launch_velocity)?),
                ),
                PhysicalReferenceInput::body(None),
                true,
            );
            let mut state = PoseReconciliationState::default();
            let mut target = body.pose;
            target.coords.x -= 1.0;
            state.correct(target, body.pose, true);
            Ok(input
                .step(body, ground, interval, &mut Some(state))?
                .actuation)
        },
    )
    .unwrap()
    .bodies;
    let duration = MOBILE_CONTACT_TICK_SECONDS;
    assert_eq!(intervals.len(), 1);
    assert!(
        intervals
            .iter()
            .all(|step| *step <= MOBILE_CONTACT_TICK_SECONDS)
    );
    assert!(updates[0].launch_admitted);
    assert!((updates[0].velocity - launch_velocity - gravity * duration).length() < 0.00001);
    assert_eq!(
        scene.body(id).unwrap().pose,
        before.pose,
        "private collection mutated live body"
    );
    let mut end = 0.0;
    for segment in &updates[0].motion {
        assert!(segment.start_fraction() >= end - 0.00001);
        assert!(segment.end_fraction() <= 1.0);
        end = segment.end_fraction();
    }
    assert!((end - 1.0).abs() < 0.00001);
}

#[test]
fn report_shape_query_detects_crossing_and_escaping_overlap() {
    let shape = holtburger_content::PlacedCollisionShape::new(
        Arc::new(CollisionShape::Ball(CollisionBall {
            center: Vector3::zero(),
            radius: 0.05,
        })),
        LandblockPlacement {
            origin: Vector3::zero(),
            orientation: Quaternion::identity(),
        },
        ColliderScale::uniform(1.0).unwrap(),
    )
    .unwrap();
    let anchor = Guid(0xda55_ffff);
    for (start, end, expected) in [
        (
            Vector3::new(-1.0, 0.0, 0.0),
            Vector3::new(1.0, 0.0, 0.0),
            true,
        ),
        (Vector3::zero(), Vector3::new(1.0, 0.0, 0.0), true),
        (
            Vector3::new(-1.0, 1.0, 0.0),
            Vector3::new(1.0, 1.0, 0.0),
            false,
        ),
    ] {
        assert_eq!(
            crate::spatial::collision::sphere_path_touches_shape(&shape, start, end, 0.05, anchor,)
                .unwrap(),
            expected
        );
    }
}

#[test]
fn contact_collection_reports_crossed_ethereal_trigger_without_blocking() {
    for enabled in [true, false] {
        let collision = flat_collision_scene();
        let now = Instant::now();
        let mut scene = SpatialScene::new();
        let mover = SpatialBodyId::LocalPlayer(Guid(1));
        let trigger = SpatialBodyId::Entity(Guid(2));
        let radius = 0.05;
        for (id, x) in [(mover, 90.0), (trigger, 90.3)] {
            scene.register_body(SpatialBody::new(id, pose(Vector3::new(x, 96.0, 1.0)), now));
            let geometry = PreparedEntityTargetGeometry {
                setup_radius: 0.5,
                setup_height: 1.0,
                collision_animations: Default::default(),
                physics_bsp_parts: Vec::new(),
                fallback_setup_did: 0x0200_0001,
                fallback_shapes: vec![Arc::new(CollisionShape::Ball(CollisionBall {
                    center: Vector3::zero(),
                    radius,
                }))],
                fallback_scale: ColliderScale::uniform(1.0).unwrap(),
            };
            scene
                .set_dynamic_physical_body(
                    id,
                    Some(dynamic_definition_with_geometry(
                        free_definition(Vector3::zero(), radius),
                        false,
                        geometry,
                        false,
                    )),
                    PhysicalCollisionFilter::ALL,
                    None,
                )
                .unwrap();
            let dynamic = scene
                .body_mut(id)
                .unwrap()
                .physical
                .as_mut()
                .unwrap()
                .dynamic
                .as_mut()
                .unwrap();
            dynamic.collision.reporting.enabled = enabled;
            if id == trigger {
                dynamic.demand.integration = LocalIntegrationDemand::Excluded;
                dynamic.collision.dynamic_collision.target = EntityCollisionParticipation::Ethereal;
                dynamic.collision.reporting.as_environment = true;
            }
        }
        let travel = 0.6;
        let velocity = Vector3::new(travel / MOBILE_CONTACT_TICK_SECONDS, 0.0, 0.0);
        scene.body_mut(mover).unwrap().retained.velocity = velocity;
        let bodies = scene.body_store.iter_bodies().cloned().collect::<Vec<_>>();
        let result = crate::spatial::advance_body_contact_collection(
            &collision,
            &bodies,
            Guid(0xda55_ffff),
            MOBILE_CONTACT_TICK_SECONDS,
            |_, _, _| ContactStepActuation::ballistic(Vector3::zero()),
        )
        .unwrap();
        assert_eq!(result.bodies.len(), 1);
        assert!((result.bodies[0].displacement.x - travel).abs() < 0.0001);
        assert_eq!(result.bodies[0].velocity, velocity);
        assert_eq!(result.report_touches.len(), if enabled { 2 } else { 0 });
        if enabled {
            assert!(result.report_touches.iter().any(|touch| {
                touch.contact.recipient == mover && touch.source_is_ethereal
                    && matches!(touch.contact.source,
                        crate::spatial::CollisionReportSource::DynamicBody {
                            peer, classification: crate::spatial::CollisionReportClassification::Environment,
                        } if peer == trigger)
            }));
        }
    }
}

#[test]
fn contact_publication_preserves_world_point_across_cell_frames() {
    let now = Instant::now();
    let id = SpatialBodyId::Entity(Guid(1));
    let mut scene = SpatialScene::new();
    scene.register_body(SpatialBody::new(
        id,
        pose(Vector3::new(191.0, 96.0, 1.0)),
        now,
    ));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(grounded_definition(), false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    for initial_cell in [Guid(0xda55_003d), Guid(0xda55_0100)] {
        for membership in [
            SpatialMembership::outdoor(),
            SpatialMembership::interior(Guid(0xdb55_0101)),
        ] {
            let mut body = scene.body(id).unwrap().clone();
            body.pose.landblock_id = initial_cell;
            let displacement = Vector3::new(2.0, 0.0, 0.0);
            let expected = body.pose.global_coords() + displacement;
            let update = ContactBodyUpdate {
                body_id: id,
                displacement,
                rotation: body.pose.rotation,
                velocity: Vector3::zero(),
                acceleration: Vector3::zero(),
                accepted_motion: AcceptedBodyMotion::default(),
                supported_velocity: Vector3::zero(),
                supported_push: false,
                ground: GroundState::Airborne,
                stationary_fall_frames: 0,
                membership,
                motion: Vec::new(),
                unavailable_owner: None,
                launch_admitted: false,
                projectile_impact: None,
            };
            update.apply_physical_state(&mut body).unwrap();
            assert!((body.pose.global_coords() - expected).length() < 0.0001);
            assert_eq!(body.pose.landblock_id.0 & 0xffff_0000, 0xdb55_0000);
            assert!((body.pose.coords.x - 1.0).abs() < 0.0001);
            let physical = body.physical.as_ref().unwrap();
            assert_eq!(physical.response.cell(), update.membership.committed_cell());
            assert_eq!(
                physical.dynamic.as_ref().unwrap().placement,
                update.membership
            );
            if let Some(cell) = update.membership.committed_cell() {
                assert_eq!(body.pose.landblock_id, cell);
            } else {
                assert!(!body.pose.is_indoors());
            }
        }
    }
}

#[test]
fn sleeping_mobile_keeps_contact_mobility_and_wakes_on_publication() {
    let mut collision = flat_collision_scene();
    let now = Instant::now();
    let mut scene = SpatialScene::new();
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let sleeper = SpatialBodyId::Entity(Guid(2));
    let untouched = SpatialBodyId::Entity(Guid(3));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    for (id, x) in [
        (player, 90.0),
        (sleeper, 90.0 + primary.radius * 1.8),
        (untouched, 100.0),
    ] {
        scene.register_body(SpatialBody::new(
            id,
            pose(Vector3::new(x, 96.0, primary.radius - primary.center.z)),
            now,
        ));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        acquire_support(&mut scene, &collision, id, now);
        scene
            .body_mut(id)
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .dynamic
            .as_mut()
            .unwrap()
            .activity = if id == player {
            DynamicBodyActivity::Active
        } else {
            DynamicBodyActivity::Settled
        };
    }
    let snapshots = [player, sleeper, untouched].map(|id| scene.body(id).unwrap().clone());
    let mut sampled = Vec::new();
    let result = crate::spatial::advance_body_contact_collection(
        &collision,
        &snapshots,
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |body, ground, _| {
            sampled.push(body.id);
            grounded_step_input(body, ground, &GroundedBodyActuation::coast())
        },
    )
    .unwrap();
    assert!(!sampled.contains(&untouched));
    assert!(!sampled.contains(&sleeper));
    for update in result.bodies {
        let mut body = scene.body(update.body_id).unwrap().clone();
        update.apply_physical_state(&mut body).unwrap();
        let activity = body
            .physical
            .as_ref()
            .unwrap()
            .dynamic
            .as_ref()
            .unwrap()
            .activity;
        if body.id == sleeper {
            assert!(update.displacement.x > 0.0);
            assert_eq!(update.accepted_motion.velocity, Vector3::zero());
            assert_eq!(
                update.supported_velocity,
                update.displacement / MOBILE_CONTACT_TICK_SECONDS
            );
            assert_eq!(body.accepted_motion.velocity, Vector3::zero());
            assert_eq!(activity, DynamicBodyActivity::Active);
        } else if body.id == untouched {
            assert_eq!(update.displacement, Vector3::zero());
            assert_eq!(activity, DynamicBodyActivity::Settled);
        }
    }
    // Replacing the owner invalidates retained support even for the untouched sleeper.
    collision.insert(flat_collision_asset(0)).unwrap();
    let mut refreshed = Vec::new();
    advance_body_contacts(
        &collision,
        &snapshots,
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |body, ground| {
            refreshed.push(body.id);
            grounded_step_input(body, ground, &GroundedBodyActuation::coast())
        },
    )
    .unwrap();
    assert!(refreshed.contains(&untouched));
}

#[test]
fn authored_flight_travel_slides_without_becoming_retained_velocity() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let id = SpatialBodyId::Entity(Guid(1));
    let radius = 0.5;
    let start = pose(Vector3::new(90.0, 96.0, radius + 0.1));
    let physical_velocity = Vector3::new(2.0, 0.0, 0.0);
    let authored_velocity = Vector3::new(0.0, 3.0, -24.0);
    let mut scene = SpatialScene::new();
    let mut body = SpatialBody::new(id, start, now);
    body.retained.velocity = physical_velocity;
    scene.register_body(body);
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(
                free_definition(Vector3::zero(), radius),
                false,
            )),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    let duration = MOBILE_CONTACT_TICK_SECONDS;
    let mut body = scene.body(id).unwrap().clone();
    for tick in 1..=3 {
        let result = crate::spatial::advance_body_contact_collection(
            &collision,
            std::slice::from_ref(&body),
            Guid(0xda55_ffff),
            duration,
            |body, ground, interval| {
                PhysicalBodyActuation::free_flight_with_kinematic_velocity(
                    physical_velocity,
                    authored_velocity,
                )?
                .contact_step_input(
                    body.physical
                        .as_ref()
                        .ok_or_else(|| anyhow::anyhow!("contact input requires body physics"))?,
                    body.pose.rotation,
                    body.retained.acceleration,
                    ground,
                    None,
                    interval,
                )
            },
        )
        .unwrap();
        let update = &result.bodies[0];
        assert!(update.unavailable_owner.is_none());
        assert_eq!(update.velocity, physical_velocity);
        assert_eq!(update.supported_velocity, Vector3::zero());
        assert!(
            (update.accepted_motion.velocity * duration - update.displacement).length() < 0.0001
        );
        assert!(
            update.motion.iter().any(|segment| matches!(
                segment,
                crate::spatial::ContactMotionSegment::Impact { .. }
            ))
        );
        update.apply_physical_state(&mut body).unwrap();
        let elapsed = duration * tick as f32;
        assert!(
            (body.pose.coords.x - start.coords.x - physical_velocity.x * elapsed).abs() < 0.0001
        );
        assert!(
            (body.pose.coords.y - start.coords.y - authored_velocity.y * elapsed).abs() < 0.0001
        );
        assert!(
            (body.pose.coords.z - (radius - CONTACT_EPSILON)).abs() < 0.0001,
            "floor z: {}",
            body.pose.coords.z
        );
    }
}

#[test]
fn sampled_authored_flight_uses_each_interval_in_the_actual_body_frame() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let id = SpatialBodyId::Entity(Guid(1));
    let mut start = pose(Vector3::new(90.0, 96.0, 2.0));
    start.rotation = Quaternion::from_heading(0.7);
    let offset = holtburger_common::RigidTransform {
        translation: Vector3::new(0.2, 0.1, 0.0),
        rotation: Quaternion::from_heading(0.5),
    };
    let sampled = crate::spatial::PhysicalReferenceInput::body(Some(offset));
    let mut scene = SpatialScene::new();
    scene.register_body(SpatialBody::new(id, start, now));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(
                free_definition(Vector3::zero(), 0.5),
                false,
            )),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    let actuation = PhysicalBodyActuation::free_flight(Vector3::zero()).unwrap();
    let result = crate::spatial::advance_body_contact_collection(
        &collision,
        &[scene.body(id).unwrap().clone()],
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |body, ground, interval| {
            let input = sampled;
            actuation.contact_step_input(
                body.physical
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("contact input requires body physics"))?,
                body.pose.rotation,
                body.retained.acceleration,
                ground,
                input.authored_offset(),
                interval,
            )
        },
    )
    .unwrap();
    let update = &result.bodies[0];
    assert!(
        (update.displacement - start.rotation.rotate_vector(offset.translation)).length() < 0.0001
    );
    let axis = Vector3::new(1.0, 0.0, 0.0);
    let expected = start
        .rotation
        .multiply(&offset.rotation)
        .rotate_vector(axis);
    assert!((update.rotation.rotate_vector(axis) - expected).length() < 0.0001);
    assert_eq!(update.velocity, Vector3::zero());
}

#[test]
fn observed_collection_speed_includes_time_spent_blocked() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let mover = SpatialBodyId::Entity(Guid(1));
    let hard = SpatialBodyId::Entity(Guid(2));
    let radius = 0.5;
    let speed = 12.0;
    let duration = MOBILE_CONTACT_TICK_SECONDS;
    let clearance = speed * duration * 0.5;
    let mut scene = SpatialScene::new();
    for (id, x) in [(mover, 90.0), (hard, 90.0 + 2.0 * radius + clearance)] {
        scene.register_body(SpatialBody::new(id, pose(Vector3::new(x, 96.0, 1.0)), now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(
                    free_definition(Vector3::zero(), radius),
                    false,
                )),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
    }
    scene.body_mut(mover).unwrap().retained.velocity = Vector3::new(speed, 0.0, 0.0);
    scene
        .body_mut(mover)
        .unwrap()
        .physical
        .as_mut()
        .unwrap()
        .response_policy
        .restitution = PhysicalRestitution::Inelastic;
    scene
        .body_mut(hard)
        .unwrap()
        .physical
        .as_mut()
        .unwrap()
        .dynamic
        .as_mut()
        .unwrap()
        .demand
        .integration = LocalIntegrationDemand::Excluded;
    let result = crate::spatial::advance_body_contact_collection(
        &collision,
        &[
            scene.body(mover).unwrap().clone(),
            scene.body(hard).unwrap().clone(),
        ],
        Guid(0xda55_ffff),
        duration,
        |_, _, _| ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    let update = &result.bodies[0];
    assert_eq!(update.body_id, mover);
    assert!(
        (update.displacement.x - (clearance + CONTACT_EPSILON)).abs() < 0.0001,
        "travel {:?}, velocity {:?}",
        update.displacement,
        update.velocity
    );
    assert_eq!(update.velocity, Vector3::zero());
    assert!(
        (update.accepted_motion.velocity.x - (speed * 0.5 + CONTACT_EPSILON / duration)).abs()
            < 0.001
    );
    assert_eq!(update.supported_velocity, Vector3::zero());
    let body = scene.body_mut(mover).unwrap();
    update.apply_physical_state(body).unwrap();
    assert_eq!(body.accepted_motion, update.accepted_motion);
}

#[test]
fn moving_flight_returns_without_retaining_correction_or_authored_velocity() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let id = SpatialBodyId::Entity(Guid(1));
    let start = pose(Vector3::new(90.0, 96.0, 2.0));
    let authored_velocity = Vector3::new(0.0, 2.0, 0.0);
    let mut scene = SpatialScene::new();
    scene.register_body(SpatialBody::new(id, start, now));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(
                free_definition(Vector3::zero(), 0.5),
                false,
            )),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    let sample = crate::spatial::PhysicalBodyInput::referenced(
        PhysicalBodyActuation::free_flight_with_kinematic_velocity(
            Vector3::zero(),
            authored_velocity,
        )
        .unwrap(),
        crate::spatial::PhysicalReferenceInput::body(None),
        true,
    );
    let mut body = scene.body(id).unwrap().clone();
    let mut reference = start;
    reference.coords.x += 1.0;
    let mut reconciliation = PoseReconciliationState::default();
    reconciliation.correct(reference, start, true);
    let duration = MOBILE_CONTACT_TICK_SECONDS;
    for _ in 0..(4.0 / duration).ceil() as usize {
        let mut nominal_velocity = Vector3::zero();
        let result = crate::spatial::advance_body_contact_collection(
            &collision,
            std::slice::from_ref(&body),
            Guid(0xda55_ffff),
            duration,
            |body, ground, interval| {
                let mut pending = Some(reconciliation);
                let input = sample.step(body, ground, interval, &mut pending)?;
                reconciliation = pending.expect("step retains the supplied state container");
                nominal_velocity = input.nominal_velocity;
                Ok(input.actuation)
            },
        )
        .unwrap();
        let update = &result.bodies[0];
        assert_eq!(update.velocity, Vector3::zero());
        assert_eq!(nominal_velocity, Vector3::zero());
        assert_eq!(update.supported_velocity, Vector3::zero());
        assert!(
            update.displacement.x
                <= crate::spatial::PHYSICAL_RETURN_GAIN
                    * (reference.coords - body.pose.coords).length()
                    * duration
                    + 0.0001
        );
        update.apply_physical_state(&mut body).unwrap();
        reconciliation.finish_physical_tick(
            body.pose,
            body.retained.velocity - nominal_velocity,
            crate::spatial::PhysicalReferenceDomain::Spatial,
        );
        reference.coords = reference.coords + authored_velocity * duration;
    }
    assert!(
        reconciliation.is_empty(),
        "kinematic travel prevented return completion"
    );
    assert!(
        body.pose.distance_to(&reference)
            <= crate::spatial::pose_reconciliation::RETAIL_INTERPOLATION_TARGET_THRESHOLD_M
    );
}

#[test]
fn sleeping_body_tolerates_small_contact_displacement_after_the_peer_leaves() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let mut scene = SpatialScene::new();
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let sleeper = SpatialBodyId::Entity(Guid(2));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    for (id, x) in [(player, 90.0), (sleeper, 90.0 + primary.radius)] {
        scene.register_body(SpatialBody::new(
            id,
            pose(Vector3::new(x, 96.0, primary.radius - primary.center.z)),
            now,
        ));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        acquire_support(&mut scene, &collision, id, now);
    }
    scene
        .body_mut(sleeper)
        .unwrap()
        .physical
        .as_mut()
        .unwrap()
        .dynamic
        .as_mut()
        .unwrap()
        .activity = DynamicBodyActivity::Settled;
    let origin = scene.body(sleeper).unwrap().pose;
    let input = crate::spatial::PhysicalBodyInput::referenced(
        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
        crate::spatial::PhysicalReferenceInput::body(None),
        true,
    );
    let tick = scene
        .advance_dynamic_entity_collection(&collision, MOBILE_CONTACT_TICK_SECONDS, now, |_| {
            Ok(input.clone())
        })
        .unwrap();
    let pushed = tick
        .outcomes
        .iter()
        .find_map(|outcome| match outcome {
            DynamicEntityBodyOutcome::Integrated(update) if update.body_id == sleeper => {
                Some(update)
            }
            _ => None,
        })
        .unwrap();
    assert!(pushed.supported_motion.external_translation);
    assert!(scene.body(sleeper).unwrap().pose.coords.x > origin.coords.x);
    assert_eq!(
        scene.body(sleeper).unwrap().accepted_motion.velocity,
        Vector3::zero()
    );
    assert!(scene.body(sleeper).unwrap().has_pose_reconciliation_work());
    scene.remove_body(player);
    let duration = MOBILE_CONTACT_TICK_SECONDS;
    for tick in 1..=(3.0 / duration).ceil() as usize {
        scene
            .advance_dynamic_entity_collection(
                &collision,
                duration,
                now + Duration::from_secs_f32(tick as f32 * duration),
                |_| Ok(input.clone()),
            )
            .unwrap();
        if !scene.body(sleeper).unwrap().has_pose_reconciliation_work() {
            break;
        }
    }
    assert!(
        !scene.body(sleeper).unwrap().has_pose_reconciliation_work(),
        "contact return did not settle"
    );
    assert!(
        scene.body(sleeper).unwrap().pose.distance_to(&origin)
            <= crate::spatial::PHYSICAL_RETURN_START_THRESHOLD_M
    );
    let resting = scene.body(sleeper).unwrap().pose;
    scene
        .advance_dynamic_entity_collection(
            &collision,
            duration,
            now + Duration::from_secs(4),
            |_| Ok(input.clone()),
        )
        .unwrap();
    let body = scene.body(sleeper).unwrap();
    assert_eq!(body.pose, resting);
    assert_eq!(
        body.reconciliation
            .as_deref()
            .unwrap()
            .physical_reference()
            .unwrap(),
        origin
    );
    assert_eq!(
        body.physical
            .as_ref()
            .unwrap()
            .dynamic
            .as_ref()
            .unwrap()
            .activity,
        DynamicBodyActivity::Settled
    );
}

#[test]
fn collection_impact_retires_entity_flight_and_does_not_capture_a_new_return() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let guid = Guid(0x7200_0090);
    let id = SpatialBodyId::Entity(guid);
    let radius = 0.25;
    let start = pose(Vector3::new(90.0, 96.0, 0.6));
    let flight = Vector3::new(0.0, 0.0, -40.0);
    let authored = Vector3::new(2.0, 0.0, 0.0);
    let flags = holtburger_common::properties::PhysicsState::INELASTIC
        | holtburger_common::properties::PhysicsState::MISSILE
        | holtburger_common::properties::PhysicsState::ALIGN_PATH
        | holtburger_common::properties::PhysicsState::PATH_CLIPPED;
    let authoritative = crate::resolve_effective_entity_physics_state(flags);
    let mut world = crate::WorldState::synthetic();
    let mut entity = crate::entity::Entity::new(guid, "Projectile".to_owned(), start);
    entity.physics.reconcile(authoritative);
    world.entities.insert(entity);
    world.scene.register_body(SpatialBody::new(id, start, now));
    world
        .scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(
                free_definition(Vector3::zero(), radius),
                true,
            )),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    let body = world.scene.body_mut(id).unwrap();
    // A projectile item remains nonyielding after impact; character fixture defaults would
    // miss the transition from missile advancement to ordinary hard-target participation.
    body.physical
        .as_mut()
        .unwrap()
        .dynamic
        .as_mut()
        .unwrap()
        .collision
        .contact_response = crate::spatial::EntityContactResponse::Obstacle;
    body.retained.velocity = flight;
    body.physical.as_mut().unwrap().response_policy.restitution = PhysicalRestitution::Inelastic;
    body.physical
        .as_mut()
        .unwrap()
        .dynamic
        .as_mut()
        .unwrap()
        .collision
        .dynamic_collision = authoritative.dynamic_collision;
    let mut pending = PoseReconciliationState::default();
    let mut target = start;
    target.coords.x += 1.0;
    pending.correct(target, start, true);
    body.reconciliation = Some(Box::new(pending));
    let duration = MOBILE_CONTACT_TICK_SECONDS;
    let entities = &world.entities;
    let result = world
        .scene
        .advance_dynamic_entity_collection(&collision, duration, now, |body| {
            Ok(crate::spatial::PhysicalBodyInput::referenced(
                PhysicalBodyActuation::free_flight_with_kinematic_velocity(
                    body.retained.velocity,
                    authored,
                )?,
                crate::spatial::PhysicalReferenceInput::body(None),
                !entities
                    .get(guid)
                    .unwrap()
                    .physics
                    .is_authoritative_projectile(),
            ))
        })
        .unwrap();
    let DynamicEntityBodyOutcome::Integrated(update) = &result.outcomes[0] else {
        panic!("expected projectile impact")
    };
    assert!(update.dynamic_state_change.is_some());
    let impact_time = (start.coords.z - radius) / -flight.z;
    let maximum_impact_travel = (authored.x
        + crate::spatial::PHYSICAL_RETURN_GAIN * (target.coords.x - start.coords.x))
        * impact_time;
    assert!(
        update.displacement.x <= maximum_impact_travel + 0.0001,
        "the sampled flight command continued after impact"
    );
    let events = world.apply_integrated_body(update).unwrap();
    assert!(events.iter().any(
        |event| matches!(event, crate::WorldEvent::RuntimeBodyChanged { body_id } if *body_id == id)
    ));
    let entity = world.entities.get(guid).unwrap();
    assert!(entity.physics.is_authoritative_projectile());
    assert!(!entity.physics.effective().dynamic_collision.missile);
    assert!(!entity.physics.effective().dynamic_collision.path_clipped);
    assert!(!entity.physics.effective().response.align_path);
    let stopped = world.scene.body(id).unwrap().pose;
    assert!(!world.scene.body(id).unwrap().has_pose_reconciliation_work());
    assert_eq!(
        world.scene.body(id).unwrap().retained.velocity,
        Vector3::zero()
    );
    for tick in 1..=4 {
        let entities = &world.entities;
        let result = world
            .scene
            .advance_dynamic_entity_collection(
                &collision,
                duration,
                now + Duration::from_secs_f32(tick as f32 * duration),
                |body| {
                    Ok(crate::spatial::PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::free_flight(body.retained.velocity)?,
                        // No server stop vector has arrived; stale flight cannot seed local return.
                        crate::spatial::PhysicalReferenceInput::body(None),
                        !entities
                            .get(guid)
                            .unwrap()
                            .physics
                            .is_authoritative_projectile(),
                    ))
                },
            )
            .unwrap();
        for outcome in result.outcomes {
            let DynamicEntityBodyOutcome::Integrated(update) = outcome else {
                panic!("expected projectile continuation")
            };
            world.apply_integrated_body(&update).unwrap();
        }
        assert_eq!(world.scene.body(id).unwrap().pose, stopped);
        assert!(!world.scene.body(id).unwrap().has_pose_reconciliation_work());
    }
}

#[test]
fn authored_input_survives_settling_and_residency_reactivation() {
    // Residency refresh must restore a suspended body before the collection captures eligibility.
    for activity in [DynamicBodyActivity::Settled, DynamicBodyActivity::Suspended] {
        let now = Instant::now();
        let collision = flat_collision_scene();
        let mut scene = SpatialScene::new();
        let id = SpatialBodyId::Entity(Guid(1));
        let definition = grounded_definition();
        let sphere = definition.spheres().primary();
        let start = pose(Vector3::new(90.0, 96.0, sphere.radius - sphere.center.z));
        scene.register_body(SpatialBody::new(id, start, now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        scene
            .refresh_dynamic_body_placement(id, &collision)
            .unwrap();
        scene
            .body_mut(id)
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .dynamic
            .as_mut()
            .unwrap()
            .activity = activity;
        let duration = MOBILE_CONTACT_TICK_SECONDS;
        let speed = 2.0;
        let offset = holtburger_common::RigidTransform {
            translation: Vector3::new(0.0, speed * duration, 0.0),
            rotation: Quaternion::identity(),
        };
        let input = PhysicalBodyInput::referenced(
            PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
            PhysicalReferenceInput::body(Some(offset)),
            true,
        );
        let tick = scene
            .advance_dynamic_entity_collection(&collision, duration, now, |_| Ok(input.clone()))
            .unwrap();
        assert_eq!(tick.outcomes.len(), 1);
        let DynamicEntityBodyOutcome::Integrated(update) = &tick.outcomes[0] else {
            panic!("expected integrated body")
        };
        let body = scene.body(id).unwrap();
        assert!(body.pose.coords.y > start.coords.y);
        assert!(update.supported_motion.accepted.velocity.y > 0.0);
        assert!(!update.supported_motion.external_translation);
        assert!(
            (body.pose.coords - (start.coords + offset.translation)).length() < CONTACT_EPSILON
        );
        assert!(!body.has_pose_reconciliation_work());
    }
}

#[path = "footing_tests.rs"]
mod footing_tests;

#[path = "stationary_fall_tests.rs"]
mod stationary_fall_tests;

#[path = "arrival_placement_tests.rs"]
mod arrival_placement_tests;

#[path = "incremental_separation_tests.rs"]
mod incremental_separation_tests;

#[test]
fn supported_character_contacts_brake_incoming_motion_and_allow_escape() {
    for (player_speed, mob_speed) in [(0.0, -2.0), (2.0, 0.0), (2.0, -2.0)] {
        let now = Instant::now();
        let collision = flat_collision_scene();
        let mut scene = SpatialScene::new();
        let player = SpatialBodyId::LocalPlayer(Guid(1));
        let mob = SpatialBodyId::Entity(Guid(2));
        let separation = 2.0 * grounded_definition().spheres().primary().radius;
        for (id, x) in [(player, 90.0), (mob, 90.0 + separation)] {
            scene.register_body(SpatialBody::new(
                id,
                pose(Vector3::new(x, 96.0, 0.005)),
                now,
            ));
            scene
                .set_dynamic_physical_body(
                    id,
                    Some(dynamic_definition(grounded_definition(), false)),
                    PhysicalCollisionFilter::ALL,
                    None,
                )
                .unwrap();
            acquire_support(&mut scene, &collision, id, now);
        }
        let dt = MOBILE_CONTACT_TICK_SECONDS;
        let mut player_escape_direction = -1.0;
        for tick in 0..60 {
            if tick == 30 {
                // Choose retreat from the actual arrangement, since mobile order may change.
                player_escape_direction = if scene.body(player).unwrap().pose.coords.x
                    <= scene.body(mob).unwrap().pose.coords.x
                {
                    -1.0
                } else {
                    1.0
                };
            }
            for id in [player, mob] {
                scene.wake_dynamic_body(id);
            }
            let update = scene
                .advance_dynamic_entity_collection(
                    &collision,
                    dt,
                    now + Duration::from_secs_f32((tick + 1) as f32 * dt),
                    |body| {
                        let speed = match (tick < 30, body.id == player) {
                            (true, true) => player_speed,
                            (true, false) => mob_speed,
                            (false, true) => 2.0 * player_escape_direction,
                            (false, false) => -2.0 * player_escape_direction,
                        };
                        Ok(PhysicalBodyInput::referenced(
                            PhysicalBodyActuation::grounded_drive(Vector3::new(speed, 0.0, 0.0))?,
                            PhysicalReferenceInput::body(None),
                            true,
                        ))
                    },
                )
                .unwrap();
            assert!(update.coverage_rejections.is_empty());
            for outcome in &update.outcomes {
                let DynamicEntityBodyOutcome::Integrated(body) = outcome else {
                    panic!("expected crowd movement")
                };
                // Presentation follows net supported progress after separation, while
                // the retained physical velocity below keeps its no-incoming-force rule.
                let observed = body.supported_motion.accepted.velocity * dt;
                let error = observed - body.displacement;
                assert!(error.x.hypot(error.y) < CONTACT_EPSILON);
            }
            let player_body = scene.body(player).unwrap();
            let mob_body = scene.body(mob).unwrap();
            // Mobile endpoints may exchange order under the accepted approximate-contact policy.
            if tick < 30 {
                // Positional separation may move the player back; an approaching
                // peer must not leave backward momentum in its physical velocity.
                assert!(player_body.retained.velocity.x >= -CONTACT_EPSILON);
            }
            for body in [player_body, mob_body] {
                assert!(
                    body.physical
                        .as_ref()
                        .unwrap()
                        .response
                        .ground()
                        .walkable_support()
                        .is_some()
                );
            }
        }
        assert!(
            (scene.body(mob).unwrap().pose.coords.x - scene.body(player).unwrap().pose.coords.x)
                .abs()
                > separation
        );
    }
}

#[test]
fn character_drive_slides_past_hard_cylinder_corner_without_penetrating() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let source = SpatialBodyId::LocalPlayer(Guid(0x7700_0000));
    let start = Vector3::new(80.0, 79.0, 0.005);
    let target_radius = 0.5;
    let contact_distance = grounded_definition().spheres().primary().radius + target_radius;
    let diagonal = contact_distance * std::f32::consts::FRAC_1_SQRT_2;
    let obstacles = [
        start + Vector3::new(diagonal, diagonal, 0.0),
        start + Vector3::new(0.75, -1.7, 0.0),
    ];
    for (slot, coords) in std::iter::once(start).chain(obstacles).enumerate() {
        let id = if slot == 0 {
            source
        } else {
            SpatialBodyId::Entity(Guid(0x7700_0000 + slot as u32))
        };
        scene.register_body(SpatialBody::new(id, pose(coords), now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition_with_geometry(
                    grounded_definition(),
                    false,
                    fallback_target(Arc::new(CollisionShape::Cylinder(CollisionCylinder {
                        low_point: Vector3::zero(),
                        radius: target_radius,
                        height: 2.0,
                    }))),
                    false,
                )),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        acquire_support(&mut scene, &collision, id, now);
        if slot != 0 {
            scene
                .body_mut(id)
                .unwrap()
                .physical
                .as_mut()
                .unwrap()
                .dynamic
                .as_mut()
                .unwrap()
                .demand
                .integration = LocalIntegrationDemand::Excluded;
        }
    }
    // Recorded admitted tick length; the rounding failure depends on the chord.
    let dt = 0.03;
    for tick in 0..60 {
        scene.wake_dynamic_body(source);
        let update = scene
            .advance_dynamic_entity_collection(
                &collision,
                dt,
                now + Duration::from_secs_f32((tick + 1) as f32 * dt),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::grounded_drive(Vector3::new(2.0, 0.5, 0.0))?,
                        PhysicalReferenceInput::body(None),
                        true,
                    ))
                },
            )
            .unwrap();
        assert!(update.coverage_rejections.is_empty());
        let player = scene.body(source).unwrap();
        assert!(
            player
                .physical
                .as_ref()
                .unwrap()
                .response
                .ground()
                .walkable_support()
                .is_some()
        );
        for (index, obstacle) in obstacles.iter().enumerate() {
            let offset = player.pose.coords - *obstacle;
            let separation = (offset.x * offset.x + offset.y * offset.y).sqrt();
            // Coordinate storage and subtraction round at landblock scale.
            let roundoff = f32::EPSILON * (player.pose.coords.length() + obstacle.length());
            assert!(
                separation >= contact_distance - CONTACT_EPSILON - roundoff,
                "hard clearance lost: {separation}"
            );
            let id = SpatialBodyId::Entity(Guid(0x7700_0001 + index as u32));
            assert_eq!(scene.body(id).unwrap().pose.coords, *obstacle);
        }
    }
    // The player has cleared the first cylinder, not merely remained safely stuck
    // on its tangent. This catches the progress failure missed by clearance alone.
    assert!(scene.body(source).unwrap().pose.coords.x > obstacles[0].x + contact_distance);
}

#[test]
fn animated_obstacle_keeps_authored_target_geometry_and_does_not_yield_to_a_character() {
    let now = Instant::now();
    let (mut scene, collision, (player, obstacle)) = grounded_pair_fixture(false, now);
    let mut obstacle_pose = scene.body(obstacle).unwrap().pose;
    obstacle_pose.coords.y = scene.body(player).unwrap().pose.coords.y + 1.5;
    scene
        .relocate_dynamic_body(obstacle, obstacle_pose, now)
        .unwrap();
    let mut definition = dynamic_definition_with_geometry(
        grounded_definition(),
        false,
        fallback_target(Arc::new(CollisionShape::Cylinder(CollisionCylinder {
            low_point: Vector3::zero(),
            radius: 1.0,
            height: 2.0,
        }))),
        false,
    )
    .definition()
    .clone();
    definition.entity_collision.contact_response = crate::spatial::EntityContactResponse::Obstacle;
    scene
        .set_dynamic_physical_body(
            obstacle,
            Some(dynamic_configuration_with_demand(
                definition,
                LocalPhysicalDemand {
                    target: LocalTargetDemand::Retained,
                    integration: LocalIntegrationDemand::Eligible,
                },
            )),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    let mut alone = scene.clone();
    alone.remove_body(player).unwrap();
    let duration = MOBILE_CONTACT_TICK_SECONDS;
    let input = |body: &SpatialBody| -> anyhow::Result<PhysicalBodyInput> {
        if body.id == player {
            Ok(PhysicalBodyInput::autonomous(
                PhysicalBodyActuation::grounded_drive(Vector3::new(0.0, 4.0, 0.0))?,
            ))
        } else {
            Ok(PhysicalBodyInput::referenced(
                PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                PhysicalReferenceInput::body(Some(holtburger_common::RigidTransform {
                    translation: Vector3::new(0.0, duration, 0.0),
                    rotation: Quaternion::identity(),
                })),
                true,
            ))
        }
    };
    for tick in 1..=30 {
        let at = now + Duration::from_secs_f32(duration * tick as f32);
        scene
            .advance_dynamic_entity_collection(&collision, duration, at, input)
            .unwrap();
        alone
            .advance_dynamic_entity_collection(&collision, duration, at, input)
            .unwrap();
        assert_eq!(
            scene.body(obstacle).unwrap().pose,
            alone.body(obstacle).unwrap().pose,
            "character contact changed the obstacle's authored movement"
        );
        let spacing =
            scene.body(obstacle).unwrap().pose.coords.y - scene.body(player).unwrap().pose.coords.y;
        assert!(
            spacing
                >= 1.0 + grounded_definition().spheres().primary().radius
                    - crate::spatial::bsp_query::CONTACT_EPSILON
                    // Subtracting two placed f32 coordinates also incurs their rounding error.
                    - f32::EPSILON * (scene.body(obstacle).unwrap().pose.coords.y.abs()
                        + scene.body(player).unwrap().pose.coords.y.abs()),
            "character entered the authored target: spacing={spacing}"
        );
    }
    assert!(scene.body(obstacle).unwrap().pose.coords.y > obstacle_pose.coords.y);
}

#[test]
fn character_yielding_survives_freeze_and_thaw_without_promoting_obstacles() {
    let now = Instant::now();
    let (mut scene, _, (_, id)) = grounded_pair_fixture(false, now);
    for character in [true, false] {
        if !character {
            scene
                .body_mut(id)
                .unwrap()
                .physical
                .as_mut()
                .unwrap()
                .dynamic
                .as_mut()
                .unwrap()
                .collision
                .contact_response = crate::spatial::EntityContactResponse::Obstacle;
        }
        for frozen in [true, false] {
            let mut state = holtburger_common::properties::PhysicsState::GRAVITY;
            state.set(holtburger_common::properties::PhysicsState::FROZEN, frozen);
            scene
                .reconfigure_dynamic_body_for_state(
                    id,
                    crate::resolve_effective_entity_physics_state(state),
                )
                .unwrap();
            let response = scene
                .body(id)
                .unwrap()
                .physical
                .as_ref()
                .unwrap()
                .dynamic
                .as_ref()
                .unwrap()
                .collision
                .contact_response;
            assert_eq!(response.yields(), character && !frozen);
            if !character {
                assert_eq!(response, crate::spatial::EntityContactResponse::Obstacle);
            }
        }
    }
}

#[test]
fn fixed_body_authored_translation_crosses_owner_without_gaining_velocity() {
    let now = Instant::now();
    let mut collision = flat_collision_scene();
    let mut neighbor = flat_collision_asset(0);
    neighbor.landblock_id = 0xdb55_ffff;
    collision.insert(neighbor).unwrap();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::Entity(Guid(1));
    let initial = pose(Vector3::new(191.8, 96.0, 5.0));
    scene.register_body(SpatialBody::new(id, initial, now));
    let placement = PhysicalSphereSet::new(
        Sphere {
            center: Vector3::zero(),
            radius: 0.1,
        },
        None,
    )
    .unwrap();
    let mut definition = dynamic_definition(
        PhysicalBodyDefinition::fixed_position(placement).unwrap(),
        false,
    )
    .definition()
    .clone();
    definition.entity_collision.contact_response = crate::spatial::EntityContactResponse::Obstacle;
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_configuration_with_demand(
                definition,
                LocalPhysicalDemand {
                    target: LocalTargetDemand::Retained,
                    integration: LocalIntegrationDemand::Eligible,
                },
            )),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    let translation = Vector3::new(0.5, 0.0, 0.0);
    for tick in 1..=3 {
        let result = scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_millis(tick * 10),
                |body| {
                    Ok(PhysicalBodyInput::autonomous(
                        PhysicalBodyActuation::FixedPosition {
                            translation,
                            rotation: body.pose.rotation,
                        },
                    ))
                },
            )
            .unwrap();
        assert_eq!(result.outcomes.len(), 1);
        let body = scene.body(id).unwrap();
        assert!(
            (body.pose.global_coords() - initial.global_coords() - translation * tick as f32)
                .length()
                < 0.01
        );
        assert_eq!(body.pose.landblock_id.0 & 0xffff_0000, 0xdb55_0000);
        assert_eq!(body.retained.velocity, Vector3::zero());
        assert_eq!(body.retained.acceleration, Vector3::zero());
        let DynamicEntityBodyOutcome::Integrated(update) = &result.outcomes[0] else {
            panic!("expected fixed authored integration")
        };
        assert!((update.displacement - translation).length() < 0.0001);
    }
    let target = initial;
    let mut reconciliation = PoseReconciliationState::default();
    reconciliation.schedule_snap(target);
    scene.body_mut(id).unwrap().reconciliation = Some(Box::new(reconciliation));
    scene.wake_dynamic_body(id);
    let snapped = scene
        .advance_dynamic_entity_collection(
            &collision,
            MOBILE_CONTACT_TICK_SECONDS,
            now + Duration::from_secs(1),
            |_| panic!("fixed authority placement must not sample ordinary motion"),
        )
        .unwrap();
    assert!(
        matches!(snapped.outcomes.as_slice(), [DynamicEntityBodyOutcome::FixedPlacement(body_id)] if *body_id == id)
    );
    assert_eq!(scene.body(id).unwrap().pose, target);
}

#[test]
fn idle_characters_stop_external_speed_while_passive_bodies_coast() {
    for speed in [2.0, 8.0, 12.0] {
        for local in [false, true] {
            for character in [false, true] {
                let collision = flat_collision_scene();
                let now = Instant::now();
                let mut scene = SpatialScene::new();
                let id = if local {
                    SpatialBodyId::LocalPlayer(Guid(1))
                } else {
                    SpatialBodyId::Entity(Guid(1))
                };
                let definition = grounded_definition();
                let primary = definition.spheres().primary();
                let start = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
                scene.register_body(SpatialBody::new(id, start, now));
                scene
                    .set_dynamic_physical_body(
                        id,
                        Some(dynamic_definition(definition, false)),
                        PhysicalCollisionFilter::ALL,
                        None,
                    )
                    .unwrap();
                if !character {
                    scene
                        .body_mut(id)
                        .unwrap()
                        .physical
                        .as_mut()
                        .unwrap()
                        .dynamic
                        .as_mut()
                        .unwrap()
                        .collision
                        .contact_response = crate::spatial::EntityContactResponse::Obstacle;
                }
                scene.apply_authoritative_body_vectors(
                    id,
                    AuthoritativeBodyVectors {
                        velocity: Vector3::new(speed, 0.0, 0.0),
                        acceleration: Vector3::zero(),
                        omega: Vector3::zero(),
                    },
                    now,
                );
                for tick in 1..=20 {
                    scene
                        .advance_dynamic_entity_collection(
                            &collision,
                            MOBILE_CONTACT_TICK_SECONDS,
                            now + Duration::from_secs_f32(
                                tick as f32 * MOBILE_CONTACT_TICK_SECONDS,
                            ),
                            |_| {
                                Ok(PhysicalBodyInput::autonomous(
                                    PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                                ))
                            },
                        )
                        .unwrap();
                }
                let body = scene.body(id).unwrap();
                assert_eq!(body.contact, ContactState::Grounded);
                if character {
                    assert_eq!(body.retained.velocity, Vector3::zero());
                    assert!((body.pose.coords - start.coords).length() < CONTACT_EPSILON);
                    assert!(body.physical.as_ref().unwrap().is_settled());
                } else {
                    assert!(
                        body.retained.velocity.x > 0.0,
                        "passive body inherited character braking"
                    );
                }
            }
        }
    }
}

#[test]
fn nominal_coast_survives_correction_recapture_and_only_fresh_vectors_restart_it() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::Entity(Guid(1));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let start = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
    scene.register_body(SpatialBody::new(id, start, now));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    scene
        .body_mut(id)
        .unwrap()
        .physical
        .as_mut()
        .unwrap()
        .dynamic
        .as_mut()
        .unwrap()
        .collision
        .contact_response = crate::spatial::EntityContactResponse::Obstacle;
    let vectors = AuthoritativeBodyVectors {
        velocity: Vector3::new(8.0, 0.0, 0.0),
        ..AuthoritativeBodyVectors::default()
    };
    scene.apply_authoritative_body_vectors(id, vectors, now);
    let mut expected = vectors.velocity;
    let mut recapture_observed = false;
    for tick in 1..=120 {
        let touched = now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS);
        if tick == 15 {
            let body = scene.body(id).unwrap();
            let pose = body.pose;
            let before = body.nominal;
            scene.apply_authoritative_body_effect(
                id,
                AuthoritativePoseEffect::Interpolate {
                    pose,
                    keep_heading: true,
                    adjusted_max_speed_mps: None,
                },
                vectors,
                touched,
            );
            assert_eq!(
                scene.body(id).unwrap().nominal,
                before,
                "pose-only sample restarted nominal motion"
            );
        }
        if tick == 30 {
            assert!(expected.x < vectors.velocity.x);
            scene.apply_authoritative_body_vectors(id, vectors, touched);
            assert_eq!(scene.body(id).unwrap().nominal, vectors);
            expected = vectors.velocity;
        }
        expected = crate::spatial::physical_body::surface_friction(
            crate::spatial::physical_body::canonical_retained_velocity(expected),
            Vector3::new(0.0, 0.0, 1.0),
            PhysicalFriction::DEFAULT,
            MOBILE_CONTACT_TICK_SECONDS,
            PhysicalSurfaceMotion::Stable,
        );
        scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                touched,
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        PhysicalReferenceInput::body(None),
                        true,
                    ))
                },
            )
            .unwrap();
        let body = scene.body(id).unwrap();
        assert!(
            (body.nominal.velocity - expected).length() < 0.00001,
            "nominal decay reset at tick {tick}"
        );
        recapture_observed |= tick < 15 && !body.has_pose_reconciliation_work();
    }
    assert!(
        recapture_observed,
        "fixture did not exercise correction completion before recapture"
    );
    assert_eq!(scene.body(id).unwrap().nominal.velocity, Vector3::zero());
    assert_eq!(scene.body(id).unwrap().retained.velocity, Vector3::zero());
}

#[test]
fn nominal_free_acceleration_accumulates_across_admitted_ticks() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::Entity(Guid(1));
    scene.register_body(SpatialBody::new(
        id,
        pose(Vector3::new(90.0, 96.0, 10.0)),
        now,
    ));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(
                free_definition(Vector3::zero(), 0.25),
                false,
            )),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    let vectors = AuthoritativeBodyVectors {
        acceleration: Vector3::new(2.0, 0.0, 0.0),
        ..AuthoritativeBodyVectors::default()
    };
    scene.apply_authoritative_body_vectors(id, vectors, now);
    for tick in 1..=30 {
        scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |body| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::free_flight(body.retained.velocity)?,
                        PhysicalReferenceInput::body(None),
                        true,
                    ))
                },
            )
            .unwrap();
        let expected = vectors.acceleration * (tick as f32 * MOBILE_CONTACT_TICK_SECONDS);
        assert!((scene.body(id).unwrap().nominal.velocity - expected).length() < 0.00001);
    }
}

#[test]
fn short_stair_ascent_does_not_recover_to_a_historical_lower_floor() {
    let collision = bsp_stair_scene();
    let now = Instant::now();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::Entity(Guid(1));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let floor_z = primary.radius - primary.center.z;
    scene.register_body(SpatialBody::new(
        id,
        pose(Vector3::new(
            BSP_STAIR_FRONT_X - primary.radius - CONTACT_EPSILON,
            96.0,
            floor_z,
        )),
        now,
    ));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    scene.apply_authoritative_body_effect(
        id,
        AuthoritativePoseEffect::Interpolate {
            pose: scene.body(id).unwrap().pose,
            keep_heading: true,
            adjusted_max_speed_mps: None,
        },
        AuthoritativeBodyVectors::default(),
        now,
    );
    for tick in 0..300 {
        let speed = if tick == 0 {
            crate::spatial::PHYSICAL_RETURN_START_THRESHOLD_M * 0.5 / MOBILE_CONTACT_TICK_SECONDS
        } else {
            0.0
        };
        let result = scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::grounded_drive(Vector3::new(speed, 0.0, 0.0))?,
                        PhysicalReferenceInput::body(None),
                        true,
                    ))
                },
            )
            .unwrap();
        assert!(
            result
                .outcomes
                .iter()
                .all(|outcome| !matches!(outcome, DynamicEntityBodyOutcome::RecoveredPlacement(_))),
            "ordinary stair travel must not snap to its historical origin"
        );
    }
    let body = scene.body(id).unwrap();
    assert!(
        body.pose.coords.z > floor_z + CONTACT_EPSILON,
        "short motion must exercise stair ascent: {:?}",
        body.pose
    );
}

#[test]
fn reference_retires_after_stair_travel_and_return_to_lower_floor() {
    let collision = bsp_stair_scene();
    let now = Instant::now();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::Entity(Guid(1));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let floor_z = primary.radius - primary.center.z;
    scene.register_body(SpatialBody::new(
        id,
        pose(Vector3::new(89.5, 96.0, floor_z)),
        now,
    ));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    scene.apply_authoritative_body_effect(
        id,
        AuthoritativePoseEffect::Interpolate {
            pose: scene.body(id).unwrap().pose,
            keep_heading: true,
            adjusted_max_speed_mps: None,
        },
        AuthoritativeBodyVectors::default(),
        now,
    );
    for tick in 0..300 {
        let speed = if tick < 45 { 5.0 } else { 0.0 };
        let result = scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::grounded_drive(Vector3::new(speed, 0.0, 0.0))?,
                        PhysicalReferenceInput::body(None),
                        true,
                    ))
                },
            )
            .unwrap();
        assert!(
            result
                .outcomes
                .iter()
                .all(|outcome| !matches!(outcome, DynamicEntityBodyOutcome::RecoveredPlacement(_))),
            "ordinary stair travel must not snap to its historical origin"
        );
    }
    let body = scene.body(id).unwrap();
    assert!(body.pose.coords.x > 92.0);
    assert!((body.pose.coords.z - floor_z - 0.6).abs() < CONTACT_EPSILON);
    assert!(
        !body.has_pose_reconciliation_work(),
        "settled stair body retained reference {:?} at pose {:?}",
        body.reconciliation
            .as_ref()
            .map(|state| state.physical_reference()),
        body.pose
    );

    // Return from the upper landing through ordinary navigation: horizontal steering must
    // descend onto the lower treads, not preserve the upper landing's altitude.
    let target = pose(Vector3::new(89.5, 96.0, floor_z));
    scene.apply_authoritative_body_effect(
        id,
        AuthoritativePoseEffect::Interpolate {
            pose: target,
            keep_heading: true,
            adjusted_max_speed_mps: None,
        },
        AuthoritativeBodyVectors::default(),
        now,
    );
    for tick in 300..900 {
        scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::grounded_drive(Vector3::zero())?,
                        PhysicalReferenceInput::body(None),
                        true,
                    ))
                },
            )
            .unwrap();
    }
    let body = scene.body(id).unwrap();
    assert!(
        (body.pose.coords.z - floor_z).abs() < CONTACT_EPSILON,
        "return floated above the lower floor: {:?}",
        body.pose
    );
    assert!(
        body.pose.distance_to(&target)
            <= crate::spatial::pose_reconciliation::RETAIL_INTERPOLATION_TARGET_THRESHOLD_M
    );
    assert!(
        body.physical
            .as_ref()
            .unwrap()
            .response
            .ground()
            .walkable_support()
            .is_some()
    );
    assert!(!body.has_pose_reconciliation_work());
}

#[test]
fn observer_vector_departure_is_published_and_survives_a_vetoed_tick() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::Entity(Guid(1));
    let definition = grounded_definition();
    let sphere = definition.spheres().primary();
    let start = pose(Vector3::new(90.0, 96.0, sphere.radius - sphere.center.z));
    scene.register_body(SpatialBody::new(id, start, now));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut scene, &collision, id, now);
    let vectors = AuthoritativeBodyVectors {
        velocity: Vector3::new(0.0, 0.0, 4.0),
        ..AuthoritativeBodyVectors::default()
    };
    scene.apply_authoritative_body_vectors(id, vectors, now);
    assert_eq!(
        scene.body(id).unwrap().contact,
        ContactState::Grounded,
        "packet published an unsolved contact transition"
    );
    let input = PhysicalBodyInput::referenced(
        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
        PhysicalReferenceInput::body(None),
        true,
    );
    let before = scene.body(id).unwrap().clone();
    let veto = scene.tick_physical_body_transaction(
        id,
        &collision,
        input.clone(),
        MOBILE_CONTACT_TICK_SECONDS,
        now,
        |_, _| -> anyhow::Result<()> { anyhow::bail!("fixture veto") },
    );
    assert_eq!(veto.unwrap_err().to_string(), "fixture veto");
    assert_eq!(scene.body(id).unwrap(), &before);
    for tick in 0..120 {
        let result = scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| Ok(input.clone()),
            )
            .unwrap();
        if tick == 0 {
            let DynamicEntityBodyOutcome::Integrated(update) = &result.outcomes[0] else {
                panic!("expected integrated support")
            };
            assert_eq!(update.previous_contact, ContactState::Grounded);
            let body = scene.body(id).unwrap();
            assert_eq!(body.contact, ContactState::Airborne);
            assert!(body.pose.coords.z > start.coords.z);
            assert!(body.retained.velocity.z > 0.0);
        }
    }
    assert_eq!(scene.body(id).unwrap().contact, ContactState::Grounded);
    assert_eq!(scene.body(id).unwrap().retained.velocity, Vector3::zero());
    // A newer stop vector cancels the upward sample before a tick runs.
    let later = now + Duration::from_secs_f32(120.0 * MOBILE_CONTACT_TICK_SECONDS);
    scene.apply_authoritative_body_vectors(id, vectors, later);
    scene.apply_authoritative_body_vectors(id, AuthoritativeBodyVectors::default(), later);
    scene
        .advance_dynamic_entity_collection(&collision, MOBILE_CONTACT_TICK_SECONDS, later, |_| {
            Ok(input.clone())
        })
        .unwrap();
    let body = scene.body(id).unwrap();
    assert_eq!(body.contact, ContactState::Grounded);
    assert_eq!(body.retained.velocity, Vector3::zero());
    assert!((body.pose.coords.z - start.coords.z).abs() < CONTACT_EPSILON);
}

#[test]
fn sustained_authored_turning_keeps_nominal_and_actual_motion_aligned() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::Entity(Guid(1));
    let definition = grounded_definition();
    let sphere = definition.spheres().primary();
    scene.register_body(SpatialBody::new(
        id,
        pose(Vector3::new(90.0, 96.0, sphere.radius - sphere.center.z)),
        now,
    ));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut scene, &collision, id, now);
    scene.apply_authoritative_body_vectors(
        id,
        AuthoritativeBodyVectors {
            velocity: Vector3::new(0.0, 2.0, 0.0),
            ..AuthoritativeBodyVectors::default()
        },
        now,
    );
    for tick in 0..240 {
        let offset = (tick < 180).then_some(holtburger_common::RigidTransform {
            translation: Vector3::new(0.0, 2.0 * MOBILE_CONTACT_TICK_SECONDS, 0.0),
            rotation: Quaternion::from_axis_angle(
                Vector3::new(0.0, 0.0, 1.0),
                0.8 * MOBILE_CONTACT_TICK_SECONDS,
            )
            .unwrap(),
        });
        scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        PhysicalReferenceInput::body(offset),
                        true,
                    ))
                },
            )
            .unwrap();
        let body = scene.body(id).unwrap();
        assert_eq!(body.contact, ContactState::Grounded);
        assert!((body.nominal.velocity - body.retained.velocity).length() < CONTACT_EPSILON);
        assert!(
            !body.has_pose_reconciliation_work(),
            "unobstructed authored turn accumulated reference error at tick {tick}"
        );
    }
    assert_eq!(scene.body(id).unwrap().retained.velocity, Vector3::zero());
    assert!(
        scene
            .body(id)
            .unwrap()
            .physical
            .as_ref()
            .unwrap()
            .is_settled()
    );
}

#[test]
fn stationary_facing_corrections_preserve_animation_ownership() {
    // Captured remote facing differs from its heading reconstruction despite the same visible yaw.
    let reported = Quaternion {
        w: 0.900_554_7,
        x: 0.0,
        y: 0.0,
        z: -0.434_741_6,
    };
    let current = Quaternion::from_heading(reported.to_heading());
    let turned = Quaternion::from_heading(current.to_heading() + 0.2);
    for authority in [
        current,
        reported,
        Quaternion {
            w: -current.w,
            x: -current.x,
            y: -current.y,
            z: -current.z,
        },
        turned,
    ] {
        let now = Instant::now();
        let collision = flat_collision_scene();
        let mut scene = SpatialScene::new();
        let id = SpatialBodyId::Entity(Guid(1));
        let definition = grounded_definition();
        let sphere = definition.spheres().primary();
        let start = WorldPosition {
            rotation: current,
            ..pose(Vector3::new(90.0, 96.0, sphere.radius - sphere.center.z))
        };
        scene.register_body(SpatialBody::new(id, start, now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        acquire_support(&mut scene, &collision, id, now);
        for tick in 0..4 {
            let time = now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS);
            if tick % 2 == 0 {
                scene.apply_authoritative_body_effect(
                    id,
                    AuthoritativePoseEffect::Interpolate {
                        pose: WorldPosition {
                            rotation: authority,
                            ..scene.body(id).unwrap().pose
                        },
                        keep_heading: false,
                        adjusted_max_speed_mps: None,
                    },
                    AuthoritativeBodyVectors::default(),
                    time,
                );
            }
            scene.wake_dynamic_body(id);
            let outcome = scene
                .advance_dynamic_entity_collection(
                    &collision,
                    MOBILE_CONTACT_TICK_SECONDS,
                    time,
                    |_| {
                        Ok(PhysicalBodyInput::referenced(
                            PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                            PhysicalReferenceInput::body(None),
                            true,
                        ))
                    },
                )
                .unwrap();
            let [DynamicEntityBodyOutcome::Integrated(update)] = outcome.outcomes.as_slice() else {
                panic!("expected one integrated character");
            };
            assert!(!update.supported_motion.external_translation);
            assert_eq!(update.supported_motion.accepted.velocity, Vector3::zero());
            // Facing still changes physically, including a real turn; it never selects locomotion.
            let forward = Vector3::new(0.0, 1.0, 0.0);
            assert!(
                (scene.body(id).unwrap().pose.rotation.rotate_vector(forward)
                    - authority.rotate_vector(forward))
                .length()
                    < CONTACT_EPSILON
            );
        }
    }
}

#[test]
fn grounded_reference_uses_body_frame_across_conflicting_heading_updates() {
    for (keep_heading, moving) in [(true, true), (false, true), (true, false), (false, false)] {
        let now = Instant::now();
        let collision = flat_collision_scene();
        let mut scene = SpatialScene::new();
        let id = SpatialBodyId::Entity(Guid(1));
        let definition = grounded_definition();
        let sphere = definition.spheres().primary();
        scene.register_body(SpatialBody::new(
            id,
            pose(Vector3::new(90.0, 96.0, sphere.radius - sphere.center.z)),
            now,
        ));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        acquire_support(&mut scene, &collision, id, now);
        let omega = Vector3::new(0.0, 0.0, 0.4);
        scene.apply_authoritative_body_vectors(
            id,
            AuthoritativeBodyVectors {
                velocity: Vector3::new(0.0, 2.0, 0.0),
                omega,
                ..AuthoritativeBodyVectors::default()
            },
            now,
        );
        let interval = MOBILE_CONTACT_TICK_SECONDS;
        let offset = holtburger_common::RigidTransform {
            translation: Vector3::new(0.0, 2.0 * interval, 0.0),
            rotation: Quaternion::from_heading(0.8 * interval),
        };
        let mut target_heading = Quaternion::identity();
        for tick in 0..if moving { 180 } else { 1 } {
            let time = now + Duration::from_secs_f32(tick as f32 * interval);
            let before = scene.body(id).unwrap().pose;
            if tick % 15 == 0 {
                let mut reference = before;
                reference.rotation = before
                    .rotation
                    .multiply(&Quaternion::from_heading(std::f32::consts::PI));
                // A real positional error keeps correction active through later turns.
                if moving {
                    reference.coords.x += 0.5;
                }
                target_heading = reference.rotation;
                scene.apply_authoritative_body_effect(
                    id,
                    AuthoritativePoseEffect::Interpolate {
                        pose: reference,
                        keep_heading,
                        adjusted_max_speed_mps: None,
                    },
                    AuthoritativeBodyVectors::default(),
                    time,
                );
            }
            scene
                .advance_dynamic_entity_collection(&collision, interval, time, |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        PhysicalReferenceInput::body(moving.then_some(offset)),
                        true,
                    ))
                })
                .unwrap();
            let body = scene.body(id).unwrap();
            let expected_velocity = if moving {
                before.rotation.rotate_vector(offset.translation) / interval
            } else {
                Vector3::zero()
            };
            assert!(
                (body.nominal.velocity - expected_velocity).length() < CONTACT_EPSILON,
                "packet heading redirected ordinary travel at tick {tick}, keep_heading={keep_heading}"
            );
            // A fresh authority heading wins its admitted tick. Position return
            // remains active afterward, but must not override later authored turns.
            let intended_heading = if keep_heading || tick % 15 != 0 {
                if moving {
                    before.rotation.multiply(&offset.rotation)
                } else {
                    before.rotation
                }
            } else {
                target_heading
            };
            let expected_heading = crate::spatial::scene::integrate_angular_velocity(
                intended_heading,
                omega,
                interval,
            );
            let forward = Vector3::new(0.0, 1.0, 0.0);
            assert!(
                (body.pose.rotation.rotate_vector(forward)
                    - expected_heading.rotate_vector(forward))
                .length()
                    < CONTACT_EPSILON,
                "authority or ordinary turning lost heading ownership at tick {tick}, keep_heading={keep_heading}"
            );
            assert_eq!(body.contact, ContactState::Grounded);
            if !moving {
                assert!(!body.has_pose_reconciliation_work());
            }
        }
        // Let the last displaced reference retire, then recapture from the accepted body.
        for tick in 180..360 {
            scene
                .advance_dynamic_entity_collection(
                    &collision,
                    interval,
                    now + Duration::from_secs_f32(tick as f32 * interval),
                    |_| {
                        Ok(PhysicalBodyInput::referenced(
                            PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                            PhysicalReferenceInput::body(None),
                            true,
                        ))
                    },
                )
                .unwrap();
        }
        assert!(!scene.body(id).unwrap().has_pose_reconciliation_work());
        let before = scene.body(id).unwrap().pose;
        scene
            .advance_dynamic_entity_collection(
                &collision,
                interval,
                now + Duration::from_secs_f32(360.0 * interval),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        PhysicalReferenceInput::body(Some(offset)),
                        true,
                    ))
                },
            )
            .unwrap();
        assert!(
            (scene.body(id).unwrap().nominal.velocity
                - before.rotation.rotate_vector(offset.translation) / interval)
                .length()
                < CONTACT_EPSILON
        );
    }
}

#[test]
fn remote_return_preserves_command_heading_for_sideways_and_backward_travel() {
    use crate::spatial::{PHYSICAL_RETURN_GAIN, RETAIL_INTERPOLATION_TARGET_THRESHOLD_M};
    for direction in [Vector3::new(1.0, 0.0, 0.0), Vector3::new(0.0, -1.0, 0.0)] {
        let collision = flat_collision_scene();
        let now = Instant::now();
        let mut scene = SpatialScene::new();
        let id = SpatialBodyId::Entity(Guid(1));
        let definition = grounded_definition();
        let primary = definition.spheres().primary();
        let start = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
        scene.register_body(SpatialBody::new(id, start, now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        acquire_support(&mut scene, &collision, id, now);
        let mut target = start;
        target.coords = target.coords + direction * 2.0;
        scene.apply_authoritative_body_effect(
            id,
            AuthoritativePoseEffect::Interpolate {
                pose: target,
                keep_heading: true,
                adjusted_max_speed_mps: None,
            },
            AuthoritativeBodyVectors::default(),
            now,
        );
        let sample = PhysicalBodyInput::referenced(
            PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
            PhysicalReferenceInput::remote(None, start.rotation),
            true,
        );
        let before = scene.body(id).unwrap().clone();
        let veto = scene.tick_physical_body_transaction(
            id,
            &collision,
            sample.clone(),
            MOBILE_CONTACT_TICK_SECONDS,
            now,
            |_, _| -> anyhow::Result<()> { anyhow::bail!("reject proposed return") },
        );
        assert_eq!(veto.unwrap_err().to_string(), "reject proposed return");
        assert_eq!(scene.body(id).unwrap(), &before);
        for tick in 0..240 {
            let previous = scene.body(id).unwrap().pose;
            scene
                .advance_dynamic_entity_collection(
                    &collision,
                    MOBILE_CONTACT_TICK_SECONDS,
                    now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                    |_| Ok(sample.clone()),
                )
                .unwrap();
            let body = scene.body(id).unwrap();
            assert_eq!(body.contact, ContactState::Grounded);
            assert!(
                body.retained.velocity.length()
                    <= PHYSICAL_RETURN_GAIN * (target.coords - previous.coords).length()
                        + CONTACT_EPSILON
            );
            assert!((body.pose.coords - previous.coords).dot(&direction) >= -CONTACT_EPSILON);
            assert_eq!(body.nominal.velocity, Vector3::zero());
            assert_eq!(body.pose.rotation, start.rotation);
        }
        let body = scene.body(id).unwrap();
        assert!(
            (body.pose.coords - target.coords).length() <= RETAIL_INTERPOLATION_TARGET_THRESHOLD_M
        );
        assert_eq!(body.pose.rotation, start.rotation);
        // Ordinary forward motion resumes in the unchanged command frame.
        let speed = 2.0;
        let resumed = PhysicalBodyInput::referenced(
            PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
            PhysicalReferenceInput::remote(
                Some(holtburger_common::RigidTransform {
                    translation: Vector3::new(0.0, speed * MOBILE_CONTACT_TICK_SECONDS, 0.0),
                    rotation: Quaternion::identity(),
                }),
                start.rotation,
            ),
            true,
        );
        scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs(9),
                |_| Ok(resumed.clone()),
            )
            .unwrap();
        let body = scene.body(id).unwrap();
        assert!((body.nominal.velocity - Vector3::new(0.0, speed, 0.0)).length() < CONTACT_EPSILON);
        assert!((body.retained.velocity.y - speed).abs() < CONTACT_EPSILON);
        assert!(
            body.pose
                .rotation
                .rotate_vector(Vector3::new(0.0, 1.0, 0.0))
                .y
                > 0.99
        );
    }
}

#[test]
fn remote_command_sampling_and_physics_share_the_frame_after_return_and_authority_turn() {
    use crate::entity::{Entity, EntityMotionSnapshot, EntityNetworkMotion};
    use crate::motion::MotionCommand;
    use crate::state::motion_resolution::{
        BodyProjectionResolver,
        test_support::{FixtureCycle, explicit_motion_catalog},
    };
    use holtburger_common::properties::{PropertyDataId, WorldObjectPropertyAccessorsMut as _};
    use holtburger_protocol::messages::movement::InterpretedMotionCommand;
    let now = Instant::now();
    let collision = flat_collision_scene();
    let guid = Guid(1);
    let id = SpatialBodyId::Entity(guid);
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let start = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
    let mut world = crate::WorldState::synthetic();
    let table_id = 0x0900_0041;
    world.set_motion_sequences(explicit_motion_catalog(
        table_id,
        0x8000_003d,
        [FixtureCycle {
            command: MotionCommand::WALK_FORWARD.raw(),
            velocity: Some(Vector3::new(0.0, 2.0, 0.0)),
            omega: Some(Vector3::new(0.0, 0.0, 0.4)),
        }],
        [],
    ));
    let mut entity = Entity::new(guid, "Remote character".to_string(), start);
    entity
        .properties
        .set_did_prop(PropertyDataId::MotionTable, Guid(table_id));
    entity.network_motion = EntityNetworkMotion::Initialized(EntityMotionSnapshot::default());
    world.add_entity(entity);
    world
        .scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut world.scene, &collision, id, now);
    let mut reference = start;
    reference.coords.x += 2.0;
    assert!(world.apply_authoritative_pose_effect(
        guid,
        Vector3::zero(),
        Vector3::zero(),
        AuthoritativePoseEffect::Interpolate {
            pose: reference,
            keep_heading: true,
            adjusted_max_speed_mps: None,
        }
    ));
    let duration = Duration::from_secs_f32(MOBILE_CONTACT_TICK_SECONDS);
    let advance = |world: &mut crate::WorldState, tick: u32| {
        let authored = world.advance_authored_motion(duration);
        world.apply_authored_motion_physics(&authored).unwrap();
        let projection = BodyProjectionResolver::new(&world.entities, &world.motion_runtimes);
        world
            .scene
            .advance_dynamic_entity_collection(
                &collision,
                duration.as_secs_f32(),
                now + duration * tick,
                |_| {
                    let sample = projection
                        .remote_motion_sample(guid)
                        .expect("remote source must be interpreted before physics");
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        PhysicalReferenceInput::remote(sample.offset, sample.rotation),
                        true,
                    ))
                },
            )
            .unwrap();
    };
    for tick in 0..240 {
        advance(&mut world, tick);
    }
    let body = world.scene.body(id).unwrap();
    assert!(
        (body.pose.coords - reference.coords).length()
            <= crate::spatial::RETAIL_INTERPOLATION_TARGET_THRESHOLD_M
    );
    assert_eq!(body.pose.rotation, start.rotation);
    world.entities.get_mut(guid).unwrap().network_motion =
        EntityNetworkMotion::Initialized(EntityMotionSnapshot {
            forward_command: Some(InterpretedMotionCommand::WALK_FORWARD),
            ..EntityMotionSnapshot::default()
        });
    for tick in 240..480 {
        if tick == 330 {
            let mut authority = world.scene.body(id).unwrap().pose;
            authority.rotation = Quaternion::from_axis_angle(
                Vector3::new(0.0, 0.0, 1.0),
                std::f32::consts::FRAC_PI_3,
            )
            .unwrap();
            assert!(world.apply_authoritative_pose_effect(
                guid,
                Vector3::zero(),
                Vector3::zero(),
                AuthoritativePoseEffect::Interpolate {
                    pose: authority,
                    keep_heading: false,
                    adjusted_max_speed_mps: None,
                }
            ));
        }
        advance(&mut world, tick);
        let body = world.scene.body(id).unwrap();
        assert_eq!(body.contact, ContactState::Grounded);
        assert!(
            (body.retained.velocity - body.nominal.velocity).length() < 0.001,
            "ordinary source and actual travel diverged at tick {tick}"
        );
        assert!(
            !body.has_pose_reconciliation_work(),
            "ordinary turning manufactured return work at tick {tick}"
        );
    }
    world.entities.get_mut(guid).unwrap().network_motion =
        EntityNetworkMotion::Initialized(EntityMotionSnapshot::default());
    let stopped = world.scene.body(id).unwrap().pose.coords;
    for tick in 480..540 {
        advance(&mut world, tick);
    }
    let body = world.scene.body(id).unwrap();
    assert_eq!(body.retained.velocity, Vector3::zero());
    assert!((body.pose.coords - stopped).length() < CONTACT_EPSILON);
}

#[test]
fn sticky_pursuit_moves_and_faces_target_over_pending_authority_heading() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::Entity(Guid(1));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let start = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
    scene.register_body(SpatialBody::new(id, start, now));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut scene, &collision, id, now);
    let mut authority = start;
    authority.rotation = Quaternion::from_heading(0.7);
    scene.apply_authoritative_body_effect(
        id,
        AuthoritativePoseEffect::Interpolate {
            pose: authority,
            keep_heading: false,
            adjusted_max_speed_mps: None,
        },
        AuthoritativeBodyVectors::default(),
        now,
    );
    let mut target = start;
    target.coords.x += 5.0;
    let pursuit = crate::spatial::StickyBodyTarget {
        position: target,
        clearance: 1.3,
        speed_mps: 5.0,
        heading: start.heading_to(&target),
    };
    scene
        .advance_dynamic_entity_collection(&collision, MOBILE_CONTACT_TICK_SECONDS, now, |_| {
            Ok(PhysicalBodyInput::referenced(
                PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                PhysicalReferenceInput::Sticky(pursuit),
                true,
            ))
        })
        .unwrap();
    let body = scene.body(id).unwrap();
    assert_eq!(body.contact, ContactState::Grounded);
    assert!(
        (body.pose.coords.x - start.coords.x - pursuit.speed_mps * MOBILE_CONTACT_TICK_SECONDS)
            .abs()
            < CONTACT_EPSILON
    );
    let facing = body
        .pose
        .rotation
        .rotate_vector(Vector3::new(0.0, 1.0, 0.0));
    let expected = Quaternion::from_heading(start.heading_to(&target))
        .rotate_vector(Vector3::new(0.0, 1.0, 0.0));
    assert!((facing - expected).length() < CONTACT_EPSILON);
    assert!((body.nominal.velocity.x - pursuit.speed_mps).abs() < CONTACT_EPSILON);
}

#[test]
fn sticky_reference_cannot_replace_launch_or_airborne_continuation() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::LocalPlayer(Guid(1));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let start = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
    scene.register_body(SpatialBody::new(id, start, now));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut scene, &collision, id, now);
    let launch_velocity = Vector3::new(0.0, 0.0, 5.0);
    // Even a backoff request that preserves footing cannot hold an admitted launch down.
    let clearance = 1.3;
    let mut target = start;
    target.coords.x += clearance * 0.5;
    let pursuit = crate::spatial::StickyBodyTarget {
        position: target,
        clearance,
        speed_mps: 5.0,
        heading: start.heading_to(&target),
    };
    for tick in 0..3 {
        let input = PhysicalBodyInput::referenced(
            PhysicalBodyActuation::Grounded(if tick == 0 {
                GroundedBodyActuation::coast()
                    .with_launch(GroundedLaunch::new(launch_velocity).unwrap())
            } else {
                GroundedBodyActuation::coast()
            }),
            // Deliberately retain an old sample, stronger than core's launch/airborne filtering.
            PhysicalReferenceInput::Sticky(pursuit),
            true,
        );
        let result = scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| Ok(input.clone()),
            )
            .unwrap();
        let DynamicEntityBodyOutcome::Integrated(update) = &result.outcomes[0] else {
            panic!("expected integrated launch")
        };
        assert_eq!(update.launch_admitted, tick == 0);
        let body = scene.body(id).unwrap();
        assert_eq!(body.contact, ContactState::Airborne);
        let expected = launch_velocity
            + Vector3::new(
                0.0,
                0.0,
                GROUNDED_CONFIG.gravity * MOBILE_CONTACT_TICK_SECONDS * (tick + 1) as f32,
            );
        assert!((body.retained.velocity - expected).length() < CONTACT_EPSILON);
        assert!((body.pose.coords.x - start.coords.x).abs() < CONTACT_EPSILON);
    }
}

#[test]
fn sticky_retreat_preserves_footing_through_idle_but_allows_approach_and_server_reset() {
    use crate::spatial::pose_reconciliation::recovery::RECOVERY_WINDOW_SECONDS;

    let now = Instant::now();
    let height = GROUNDED_CONFIG.step_down_height * 4.0;
    let collision = contact_stair_scene(height, false);
    let mut config = GROUNDED_CONFIG;
    config.edge_protection = EdgeProtection::None;
    let definition =
        PhysicalBodyDefinition::grounded(grounded_definition().spheres(), config).unwrap();
    let primary = definition.spheres().primary();
    let floor_z = primary.radius - primary.center.z;
    let id = SpatialBodyId::Entity(Guid(1));
    let start = pose(Vector3::new(92.5 - CONTACT_EPSILON, 96.0, height + floor_z));
    let mut scene = SpatialScene::new();
    scene.register_body(SpatialBody::new(id, start, now));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut scene, &collision, id, now);
    let clearance = primary.radius * 3.0;
    let mut target = start;
    target.coords.x -= clearance * 0.25;
    let speed = crate::motion::RETAIL_RUN_FORWARD_BASE_SPEED_MPS * 5.0;
    let advance = |scene: &mut SpatialScene, target: WorldPosition, tick: usize| {
        let actual = scene.body(id).unwrap().pose;
        scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        PhysicalReferenceInput::Sticky(crate::spatial::StickyBodyTarget {
                            position: target,
                            clearance,
                            speed_mps: speed,
                            heading: actual.heading_to(&target),
                        }),
                        true,
                    ))
                },
            )
            .unwrap()
    };
    let ticks = (RECOVERY_WINDOW_SECONDS * 2.0 / MOBILE_CONTACT_TICK_SECONDS).ceil() as usize;
    for tick in 0..ticks {
        let result = advance(&mut scene, target, tick);
        assert!(
            result
                .outcomes
                .iter()
                .all(|outcome| !matches!(outcome, DynamicEntityBodyOutcome::RecoveredPlacement(_))),
            "retreat must preserve footing without a snap"
        );
        let body = scene.body(id).unwrap();
        assert_eq!(
            body.contact,
            ContactState::Grounded,
            "sticky backoff left its support"
        );
        assert!((body.pose.coords.z - start.coords.z).abs() < CONTACT_EPSILON);
    }
    let held = scene.body(id).unwrap();
    assert!(
        held.pose.distance_to(&target) < clearance - CONTACT_EPSILON,
        "ledge safety must allow unmet melee clearance"
    );
    assert_eq!(held.retained.velocity, Vector3::zero());

    // Sticky can expire or finish its action while prediction is still beyond the edge.
    // Idle return must not carry out the retreat that navigation deliberately held back.
    for tick in ticks..ticks * 2 {
        let result = scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        PhysicalReferenceInput::remote(None, start.rotation),
                        true,
                    ))
                },
            )
            .unwrap();
        let recovered = result
            .outcomes
            .iter()
            .any(|outcome| matches!(outcome, DynamicEntityBodyOutcome::RecoveredPlacement(_)));
        if recovered {
            // Checked placement clears contact for next-tick reacquisition at the server pose.
            assert!(scene.body(id).unwrap().pose.distance_to(&start) < CONTACT_EPSILON);
        } else {
            assert_eq!(
                scene.body(id).unwrap().contact,
                ContactState::Grounded,
                "idle return resumed a blocked sticky retreat over the ledge at tick {tick}"
            );
        }
        assert!((scene.body(id).unwrap().pose.coords.z - start.coords.z).abs() < CONTACT_EPSILON);
    }

    // Changing to approach uses this same body and source, exposing a leaked edge override.
    target.coords.x = start.coords.x + clearance * 4.0;
    let mut departed = false;
    for tick in ticks * 2..ticks * 3 {
        advance(&mut scene, target, tick);
        if scene.body(id).unwrap().contact == ContactState::Airborne {
            departed = true;
            break;
        }
    }
    assert!(
        departed,
        "sticky approach must keep the actor's ordinary edge policy"
    );

    // A server reset below the platform remains authoritative, including its following tick.
    let mut below = start;
    below.coords.x += clearance * 2.0;
    below.coords.z -= height * 0.5;
    scene.apply_authoritative_body_effect(
        id,
        AuthoritativePoseEffect::Reset {
            pose: below,
            cause: AuthoritativePoseResetCause::Teleport,
        },
        AuthoritativeBodyVectors::default(),
        now,
    );
    assert_eq!(scene.body(id).unwrap().pose, below);
    advance(&mut scene, target, ticks * 3);
    assert_eq!(scene.body(id).unwrap().contact, ContactState::Airborne);
    assert!(scene.body(id).unwrap().pose.coords.z <= below.coords.z);
}

#[test]
fn sticky_drive_approaches_actual_clearance_when_reference_is_across_target() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let id = SpatialBodyId::Entity(Guid(1));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let target = pose(Vector3::new(96.0, 96.0, primary.radius - primary.center.z));
    let clearance = 1.3;
    let reference_gap = clearance * 4.0;
    let speed = crate::motion::RETAIL_RUN_FORWARD_BASE_SPEED_MPS * 5.0;
    let ticks = (reference_gap / speed / MOBILE_CONTACT_TICK_SECONDS).ceil() as usize * 4;
    for side in [-1.0, 1.0] {
        for initial_gap in [reference_gap, clearance, clearance * 0.5] {
            let mut start = target;
            start.coords.x += side * initial_gap;
            let mut reference = target;
            reference.coords.x -= side * reference_gap;
            let mut scene = SpatialScene::new();
            scene.register_body(SpatialBody::new(id, start, now));
            scene
                .set_dynamic_physical_body(
                    id,
                    Some(dynamic_definition(definition, false)),
                    PhysicalCollisionFilter::ALL,
                    None,
                )
                .unwrap();
            acquire_support(&mut scene, &collision, id, now);
            // A retained reference can straddle the target after contact or fresh target travel.
            // Keep the historical server anchor at the start, not at the predicted reference.
            let mut reconciliation = PoseReconciliationState::default();
            reconciliation.correct(reference, start, true);
            scene.body_mut(id).unwrap().reconciliation = Some(Box::new(reconciliation));
            let mut desired = target;
            desired.coords.x += side * clearance;
            let mut nominal_arrived = false;
            for tick in 0..ticks {
                let before = scene.body(id).unwrap().pose;
                let result = scene
                    .advance_dynamic_entity_collection(
                        &collision,
                        MOBILE_CONTACT_TICK_SECONDS,
                        now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                        |_| {
                            Ok(PhysicalBodyInput::referenced(
                                PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                                PhysicalReferenceInput::Sticky(crate::spatial::StickyBodyTarget {
                                    position: target,
                                    clearance,
                                    speed_mps: speed,
                                    heading: before.heading_to(&target),
                                }),
                                true,
                            ))
                        },
                    )
                    .unwrap();
                assert!(result.outcomes.iter().all(|outcome| !matches!(
                    outcome,
                    DynamicEntityBodyOutcome::RecoveredPlacement(_)
                )));
                let body = scene.body(id).unwrap();
                assert!(
                    body.pose.distance_to(&desired)
                        <= before.distance_to(&desired) + CONTACT_EPSILON,
                    "sticky drive moved away from actual clearance: {:?} -> {:?}, desired {:?}",
                    before.coords,
                    body.pose.coords,
                    desired.coords
                );
                assert!(
                    body.pose.distance_to(&before)
                        <= speed * MOBILE_CONTACT_TICK_SECONDS + CONTACT_EPSILON,
                    "return drive must not add speed to sticky pursuit"
                );
                assert!(
                    (body.pose.coords.x - target.coords.x) * side
                        >= clearance.min(initial_gap) - CONTACT_EPSILON,
                    "sticky drive must not cross its clearance destination"
                );
                let nominal = body
                    .reconciliation
                    .as_ref()
                    .unwrap()
                    .physical_reference()
                    .unwrap();
                assert!(
                    (nominal.coords.x - target.coords.x) * -side >= clearance - CONTACT_EPSILON,
                    "prediction must approach clearance from its own side"
                );
                nominal_arrived |= ((nominal.coords.x - target.coords.x).abs() - clearance).abs()
                    < CONTACT_EPSILON;
            }
            assert!(scene.body(id).unwrap().pose.distance_to(&desired) < CONTACT_EPSILON);
            assert!(scene.body(id).unwrap().retained.velocity.length() < CONTACT_EPSILON);
            assert!(
                nominal_arrived,
                "prediction must continue independently of actual pursuit"
            );
        }
    }
}

#[test]
fn blocked_sticky_pursuit_keeps_reference_at_moving_target_clearance() {
    use crate::spatial::pose_reconciliation::recovery::RECOVERY_WINDOW_SECONDS;

    let collision = contact_stair_scene(2.0, false);
    let now = Instant::now();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::Entity(Guid(1));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    // Begin clear of the wall so legitimate pursuit first leaves the old authority anchor.
    // Starting against the wall would not expose a stale-anchor snap backward.
    let approach_distance = 4.0;
    let start = pose(Vector3::new(
        90.0 - approach_distance,
        96.0,
        primary.radius - primary.center.z,
    ));
    scene.register_body(SpatialBody::new(id, start, now));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut scene, &collision, id, now);
    scene.apply_authoritative_body_effect(
        id,
        AuthoritativePoseEffect::Interpolate {
            pose: start,
            keep_heading: true,
            adjusted_max_speed_mps: None,
        },
        AuthoritativeBodyVectors::default(),
        now,
    );
    let mut target = start;
    target.coords.x += 10.0;
    let clearance = 1.3;
    let pursuit_speed = 5.0;
    let pursuit_ticks = 900;
    let mut maximum_progress: f32 = 0.0;
    for tick in 0..pursuit_ticks {
        if tick == 120 {
            target.coords.x += 2.0;
        }
        let actual = scene.body(id).unwrap().pose;
        let sample = PhysicalBodyInput::referenced(
            PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
            PhysicalReferenceInput::Sticky(crate::spatial::StickyBodyTarget {
                position: target,
                clearance,
                speed_mps: pursuit_speed,
                heading: actual.heading_to(&target),
            }),
            true,
        );
        let outcome = scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| Ok(sample.clone()),
            )
            .unwrap();
        let body = scene.body(id).unwrap();
        assert!(
            outcome.outcomes.iter().all(|outcome| !matches!(
                outcome,
                DynamicEntityBodyOutcome::RecoveredPlacement(body_id) if *body_id == id
            )),
            "current pursuit intent must not snap the actor back to its obsolete starting anchor at tick {tick}: {:?} -> {:?}",
            actual.coords,
            body.pose.coords,
        );
        maximum_progress = maximum_progress.max(body.pose.coords.x - start.coords.x);
        assert_eq!(body.contact, ContactState::Grounded);
        assert!(
            body.pose.coords.x < 91.0,
            "hard obstacle must block actual pursuit"
        );
        let reference = body
            .reconciliation
            .as_ref()
            .unwrap()
            .physical_reference()
            .unwrap();
        assert!(reference.coords.x <= target.coords.x - clearance + CONTACT_EPSILON);
    }
    let body = scene.body(id).unwrap();
    let reference = body
        .reconciliation
        .as_ref()
        .unwrap()
        .physical_reference()
        .unwrap();
    assert!((reference.coords.x - (target.coords.x - clearance)).abs() < CONTACT_EPSILON);
    assert!(body.nominal.velocity.length() < CONTACT_EPSILON);
    assert!(
        maximum_progress >= approach_distance - primary.radius,
        "fixture must demonstrate actual travel away from the old server anchor"
    );

    // Core retains the same destination restriction if sticky target geometry disappears and
    // authored input supplies travel instead. Losing preparation must not revive the old anchor.
    let unavailable_target_ticks =
        (2.0 * RECOVERY_WINDOW_SECONDS / MOBILE_CONTACT_TICK_SECONDS).ceil() as usize;
    let input = PhysicalBodyInput::referenced(
        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
        PhysicalReferenceInput::remote(
            Some(RigidTransform {
                translation: Vector3::new(pursuit_speed * MOBILE_CONTACT_TICK_SECONDS, 0.0, 0.0),
                rotation: Quaternion::identity(),
            }),
            Quaternion::identity(),
        ),
        true,
    )
    .require_matching_recovery_reference();
    for tick in 0..unavailable_target_ticks {
        let outcome = scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(
                    (pursuit_ticks + tick) as f32 * MOBILE_CONTACT_TICK_SECONDS,
                ),
                |_| Ok(input.clone()),
            )
            .unwrap();
        assert!(
            outcome.outcomes.iter().all(|outcome| !matches!(
                outcome,
                DynamicEntityBodyOutcome::RecoveredPlacement(body_id) if *body_id == id
            )),
            "unavailable sticky geometry must not authorize a return to the old anchor"
        );
    }
}

#[test]
fn sticky_attack_keeps_its_hook_across_recovery_reanchor() {
    use crate::entity::{
        EntityMotionAction, EntityMotionAdmission, EntityMotionCommandSource, EntityMotionSnapshot,
        OrderedMotionScalar,
    };
    use crate::motion::{
        MotionCommand, MotionRuntimeRegistry, RemoteFramePolicy, RemoteMotionInput,
    };
    use holtburger_content::MotionSequenceCatalog;
    use holtburger_dat::file_type::animation::AnimationFlags;
    use holtburger_dat::file_type::motion_table::{AnimData, MotionData, MotionDataFlags};
    use holtburger_dat::file_type::setup_model::{
        AnimationFrame, AnimationHook, AnimationHookPayload, EtherealHookPayload,
    };
    use holtburger_dat::file_type::{Animation, MotionTable};
    use holtburger_dat::graphics::Frame;
    use std::collections::HashMap;

    let style = 0x8000_003d;
    let ready = 0x4500_0003;
    let attack = 0x1000_004a;
    let animation_id = 0x0300_0001;
    let motion = |anims| MotionData {
        bitfield: 0,
        flags: MotionDataFlags::empty(),
        anims,
        velocity: None,
        omega: None,
    };
    let animation = Animation {
        id: animation_id,
        flags: AnimationFlags::POS_FRAMES,
        num_parts: 0,
        num_frames: 4,
        pos_frames: vec![
            Frame {
                origin: Vector3::new(0.0, 1.0, 0.0),
                orientation: Quaternion::identity()
            };
            4
        ],
        part_frames: (0..4)
            .map(|index| AnimationFrame {
                frames: Vec::new(),
                hooks: if index == 1 {
                    vec![AnimationHook {
                        hook_type: 6,
                        direction: 1,
                        payload: AnimationHookPayload::Ethereal(EtherealHookPayload {
                            ethereal: true,
                        }),
                    }]
                } else {
                    Vec::new()
                },
            })
            .collect(),
    };
    let mut resting = animation.clone();
    resting.id = animation_id + 1;
    for frame in &mut resting.pos_frames {
        frame.origin = Vector3::zero();
    }
    for frame in &mut resting.part_frames {
        frame.hooks.clear();
    }
    let catalog = MotionSequenceCatalog::assemble(
        [MotionTable {
            id: 0x0900_0001,
            default_style: style,
            style_defaults: HashMap::from([(style, ready)]),
            cycles: HashMap::from([(
                MotionTable::cycle_key(style, ready),
                motion(vec![AnimData {
                    anim_id: resting.id,
                    low_frame: 0,
                    high_frame: -1,
                    framerate: 8.0,
                }]),
            )]),
            modifiers: HashMap::new(),
            links: HashMap::from([(
                MotionTable::cycle_key(style, ready),
                HashMap::from([(
                    attack,
                    motion(vec![AnimData {
                        anim_id: animation_id,
                        low_frame: 0,
                        high_frame: -1,
                        framerate: 8.0,
                    }]),
                )]),
            )]),
        }],
        [animation, resting],
        [],
    )
    .unwrap();
    let table = catalog.table(0x0900_0001).unwrap();
    let guid = Guid(1);
    let id = SpatialBodyId::Entity(guid);
    let now = Instant::now();
    let mut registry = MotionRuntimeRegistry::new();
    registry.enqueue_action(
        table,
        guid,
        EntityMotionAction {
            command: MotionCommand(attack),
            speed: OrderedMotionScalar::from_f32(1.0).unwrap(),
            action_sequence: 1,
            is_autonomous: false,
            admission: EntityMotionAdmission {
                object_instance_sequence: 1,
                movement_sequence: 1,
                server_control_sequence: 1,
                is_autonomous: false,
            },
            source: EntityMotionCommandSource::CommandList,
        },
    );
    registry.admit_sticky_target(table, guid, Some(Guid(2)), now);
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let start = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
    scene.register_body(SpatialBody::new(id, start, now));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut scene, &collision, id, now);
    let mut hooks = 0;
    let mut completed = false;
    let mut reanchored = false;
    for step in 0..30 {
        let before = scene.body(id).unwrap().pose;
        let tick = registry
            .drive_remote(
                table,
                guid,
                RemoteMotionInput {
                    snapshot: EntityMotionSnapshot::default(),
                    pose: before,
                    contact: crate::motion::MotionContact::RequiresSupport(ContactState::Grounded),
                    target: None,
                    frame_policy: RemoteFramePolicy::Command,
                    omega: Vector3::zero(),
                },
                MOBILE_CONTACT_TICK_SECONDS,
            )
            .clone();
        hooks += tick.hooks.len();
        let sticky = registry.get(guid).unwrap().sticky_target().is_some();
        if sticky && !tick.action_completed {
            assert_eq!(
                registry.get(guid).unwrap().active_action().unwrap().command,
                MotionCommand(attack)
            );
        }
        if sticky {
            assert!(
                tick.offset.translation.length() > 0.0,
                "fixture must offer competing attack root travel"
            );
        }
        let mut target = start;
        target.coords.x += 10.0 + step as f32 * MOBILE_CONTACT_TICK_SECONDS;
        let source = registry.get(guid).unwrap().remote_motion_sample().unwrap();
        let reference = if sticky {
            PhysicalReferenceInput::Sticky(crate::spatial::StickyBodyTarget {
                position: target,
                clearance: 1.3,
                speed_mps: 5.0,
                heading: before.heading_to(&target),
            })
        } else {
            PhysicalReferenceInput::remote(source.offset, source.rotation)
        };
        scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(step as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        reference,
                        true,
                    ))
                },
            )
            .unwrap();
        let after = scene.body(id).unwrap().pose;
        if sticky {
            assert!(
                (after.coords.x - before.coords.x - 5.0 * MOBILE_CONTACT_TICK_SECONDS).abs()
                    < CONTACT_EPSILON
            );
            assert!((after.coords.y - before.coords.y).abs() < CONTACT_EPSILON);
        }
        completed |= tick.action_completed;
        if !tick.hooks.is_empty() {
            let action = registry.get(guid).unwrap().active_action();
            assert!(action.is_some(), "the hook must precede action completion");
            // Checked recovery uses this exact source reset after placement. Reanchoring must
            // preserve the active action and its cursor rather than replaying its hook.
            registry.apply_remote_pose_effect(
                guid,
                AuthoritativePoseEffect::Reset {
                    pose: after,
                    cause: AuthoritativePoseResetCause::ForcedReposition,
                },
            );
            assert_eq!(registry.get(guid).unwrap().active_action(), action);
            reanchored = true;
        }
    }
    assert!(completed);
    assert!(reanchored);
    assert_eq!(hooks, 1);
    assert_eq!(registry.get(guid).unwrap().sticky_target(), None);
}

#[test]
fn incoming_mobile_motion_does_not_propagate_velocity_through_a_cluster() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let mut scene = SpatialScene::new();
    let radius = 0.5;
    let speed = 20.0;
    let ids = [
        SpatialBodyId::Entity(Guid(1)),
        SpatialBodyId::LocalPlayer(Guid(2)),
        SpatialBodyId::Entity(Guid(3)),
        SpatialBodyId::Entity(Guid(4)),
    ];
    for (index, id) in ids.into_iter().enumerate() {
        scene.register_body(SpatialBody::new(
            id,
            pose(Vector3::new(90.0 + index as f32 * 0.8, 96.0, 3.0)),
            now,
        ));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(
                    free_definition(Vector3::zero(), radius),
                    false,
                )),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
    }
    scene.body_mut(ids[0]).unwrap().retained.velocity = Vector3::new(speed, 0.0, 0.0);
    let bodies: Vec<_> = ids
        .iter()
        .map(|id| scene.body(*id).unwrap().clone())
        .collect();
    let result = crate::spatial::advance_body_contact_collection(
        &collision,
        &bodies,
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |_, _, _| ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    let mut separated = false;
    for body in &bodies {
        let update = result
            .bodies
            .iter()
            .find(|update| update.body_id == body.id)
            .unwrap();
        assert_eq!(
            update.velocity,
            Vector3::zero(),
            "incoming velocity must brake, not propagate to resting peers"
        );
        let ordinary = body.retained.velocity * MOBILE_CONTACT_TICK_SECONDS;
        let separation = update.displacement - ordinary;
        assert!(
            separation.length()
                <= radius * MOBILE_CONTACT_CORRECTION_TRAVEL_RADIUS_RATIO + CONTACT_EPSILON
        );
        separated |= separation.length() > CONTACT_EPSILON;
    }
    assert!(
        separated,
        "positional separation must still resolve crowd overlap"
    );
}

#[test]
fn proportional_return_scales_with_distance_and_converges_without_overshoot() {
    use crate::spatial::{
        PHYSICAL_RETURN_GAIN, PHYSICAL_RETURN_START_THRESHOLD_M,
        RETAIL_INTERPOLATION_TARGET_THRESHOLD_M,
    };
    for distance in [PHYSICAL_RETURN_START_THRESHOLD_M * 2.0, 2.0, 5.0, 10.0] {
        let collision = flat_collision_scene();
        let now = Instant::now();
        let mut scene = SpatialScene::new();
        let id = SpatialBodyId::Entity(Guid(1));
        let definition = grounded_definition();
        let primary = definition.spheres().primary();
        let start = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
        scene.register_body(SpatialBody::new(id, start, now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        acquire_support(&mut scene, &collision, id, now);
        let mut target = start;
        target.coords.x += distance;
        scene.apply_authoritative_body_effect(
            id,
            AuthoritativePoseEffect::Interpolate {
                pose: target,
                keep_heading: true,
                adjusted_max_speed_mps: None,
            },
            AuthoritativeBodyVectors::default(),
            now,
        );
        let duration = MOBILE_CONTACT_TICK_SECONDS;
        let ticks = ((distance / RETAIL_INTERPOLATION_TARGET_THRESHOLD_M).ln()
            / -(1.0 - PHYSICAL_RETURN_GAIN * duration).ln())
        .ceil() as usize
            + 30;
        let mut previous = start.coords.x;
        for tick in 0..ticks {
            let update = scene
                .advance_dynamic_entity_collection(
                    &collision,
                    duration,
                    now + Duration::from_secs_f32(tick as f32 * duration),
                    |_| {
                        Ok(PhysicalBodyInput::referenced(
                            PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                            PhysicalReferenceInput::remote(None, start.rotation),
                            true,
                        ))
                    },
                )
                .unwrap();
            let body = scene.body(id).unwrap();
            if tick == 0 {
                let DynamicEntityBodyOutcome::Integrated(first) = &update.outcomes[0] else {
                    panic!("expected swept return");
                };
                assert!(first.supported_motion.external_translation);
                assert!(
                    (body.retained.velocity.x - distance * PHYSICAL_RETURN_GAIN).abs()
                        < CONTACT_EPSILON
                );
            }
            assert!(body.pose.coords.x >= previous - CONTACT_EPSILON);
            assert!(body.pose.coords.x <= target.coords.x + CONTACT_EPSILON);
            assert_eq!(body.pose.rotation, start.rotation);
            assert_eq!(body.contact, ContactState::Grounded);
            assert_eq!(body.nominal.velocity, Vector3::zero());
            previous = body.pose.coords.x;
        }
        assert!(target.coords.x - previous <= RETAIL_INTERPOLATION_TARGET_THRESHOLD_M);
    }
}

/// A server home placement can arrive as ordinary interpolation, without a teleport epoch.
#[test]
fn stalled_remote_return_recovers_across_wall_but_rejects_occupied_destination() {
    use crate::spatial::pose_reconciliation::recovery::RECOVERY_WINDOW_SECONDS;
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Case {
        Clear,
        PredictedInsideWall,
        Occupied,
        MissingCell,
        ControlledPlayer,
        Sticky,
        UnpreparedSticky,
        PlayerContactClear,
        PlayerAtDestination,
        MobAtDestination,
        SharedDestination,
    }
    for case in [
        Case::Clear,
        Case::PredictedInsideWall,
        Case::Occupied,
        Case::MissingCell,
        Case::ControlledPlayer,
        Case::Sticky,
        Case::UnpreparedSticky,
        Case::PlayerAtDestination,
        Case::PlayerContactClear,
        Case::MobAtDestination,
        Case::SharedDestination,
    ] {
        let occupied = case == Case::Occupied;
        let expects_recovery = matches!(
            case,
            Case::Clear
                | Case::Occupied
                | Case::PredictedInsideWall
                | Case::Sticky
                | Case::UnpreparedSticky
                | Case::PlayerContactClear
                | Case::SharedDestination
        );
        let now = Instant::now();
        let mut collision = flat_collision_scene();
        let mut asset = flat_collision_asset(0);
        asset.static_geometry = LandblockColliders::new(
            vec![
                PlacedCollider::new(
                    polygon_wall_shape(),
                    LandblockPlacement {
                        origin: Vector3::new(92.0, 96.0, 1.0),
                        orientation: Quaternion::identity(),
                    },
                    ColliderScale::uniform(1.0).unwrap(),
                    StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
                )
                .unwrap(),
            ],
            Vec::new(),
        );
        collision.insert(asset).unwrap();
        let id = if case == Case::ControlledPlayer {
            SpatialBodyId::LocalPlayer(Guid(1))
        } else {
            SpatialBodyId::Entity(Guid(1))
        };
        let definition = grounded_definition();
        let primary = definition.spheres().primary();
        let start = pose(Vector3::new(
            if matches!(case, Case::PlayerContactClear | Case::SharedDestination) {
                92.0 - primary.center.x - primary.radius
            } else {
                90.0
            },
            if case == Case::SharedDestination {
                96.0 - primary.radius
            } else {
                96.0
            },
            primary.radius - primary.center.z,
        ));
        let mut target = pose(Vector3::new(
            if occupied { 92.0 } else { 94.0 },
            96.0,
            start.coords.z,
        ));
        if case == Case::MissingCell {
            target.landblock_id = Guid(target.landblock_id.0 & 0xffff_0000 | 0x100);
        }
        let mut scene = SpatialScene::new();
        scene.register_body(SpatialBody::new(id, start, now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        acquire_support(&mut scene, &collision, id, now);
        let peer = match case {
            Case::PlayerContactClear => Some((
                SpatialBodyId::LocalPlayer(Guid(2)),
                pose(start.coords + Vector3::new(0.0, primary.radius * 2.0, 0.0)),
            )),
            Case::PlayerAtDestination => Some((SpatialBodyId::LocalPlayer(Guid(2)), target)),
            Case::MobAtDestination => Some((SpatialBodyId::Entity(Guid(2)), target)),
            Case::SharedDestination => Some((
                SpatialBodyId::Entity(Guid(2)),
                pose(start.coords + Vector3::new(0.0, primary.radius * 2.0, 0.0)),
            )),
            _ => None,
        };
        if let Some((peer, peer_pose)) = peer {
            scene.register_body(SpatialBody::new(peer, peer_pose, now));
            scene
                .set_dynamic_physical_body(
                    peer,
                    Some(dynamic_definition(definition, false)),
                    PhysicalCollisionFilter::ALL,
                    None,
                )
                .unwrap();
            acquire_support(&mut scene, &collision, peer, now);
        }
        let input = PhysicalBodyInput::referenced(
            PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
            if case == Case::Sticky {
                PhysicalReferenceInput::Sticky(crate::spatial::StickyBodyTarget {
                    position: target,
                    clearance: 0.0,
                    speed_mps: 2.0,
                    heading: start.rotation.to_heading(),
                })
            } else {
                PhysicalReferenceInput::remote(None, start.rotation)
            },
            true,
        );
        let input = if case == Case::UnpreparedSticky {
            input.require_matching_recovery_reference()
        } else {
            input
        };
        let ticks = (RECOVERY_WINDOW_SECONDS * 3.0 / MOBILE_CONTACT_TICK_SECONDS).ceil() as usize;
        let mut world = crate::WorldState::synthetic();
        world.add_entity(crate::entity::Entity::new(
            Guid(1),
            "Returning mob".to_owned(),
            start,
        ));
        world.scene = scene;
        let mut recovered = false;
        for index in 0..ticks {
            if case == Case::SharedDestination {
                world.scene.apply_authoritative_body_effect(
                    SpatialBodyId::Entity(Guid(2)),
                    AuthoritativePoseEffect::Interpolate {
                        pose: target,
                        keep_heading: true,
                        adjusted_max_speed_mps: None,
                    },
                    AuthoritativeBodyVectors::default(),
                    now,
                );
            }
            // Repeated identical authority must not postpone recovery forever.
            if case == Case::Clear {
                let mut events = Vec::new();
                assert!(world.apply_entity_position_pack(Guid(1), &holtburger_protocol::messages::movement::PositionPack {
                    pos: target,
                    position_sequence: (index + 1) as u16,
                    flags: holtburger_protocol::messages::movement::UpdatePositionFlag::HAS_CONTACT,
                    ..Default::default()
                }, &mut events));
                assert!(
                    events
                        .iter()
                        .all(|event| !matches!(event, crate::WorldEvent::ForcedReposition { .. }))
                );
            } else {
                world.scene.apply_authoritative_body_effect(
                    id,
                    AuthoritativePoseEffect::Interpolate {
                        pose: target,
                        keep_heading: true,
                        adjusted_max_speed_mps: None,
                    },
                    AuthoritativeBodyVectors::default(),
                    now,
                );
            }
            if case == Case::PredictedInsideWall {
                let mut predicted = target;
                predicted.coords.x = 92.0;
                world
                    .scene
                    .body_mut(id)
                    .unwrap()
                    .reconciliation
                    .as_mut()
                    .unwrap()
                    .correct(predicted, start, true);
            }
            let scene = &mut world.scene;
            let tick = scene
                .advance_dynamic_entity_collection(
                    &collision,
                    MOBILE_CONTACT_TICK_SECONDS,
                    now + Duration::from_secs_f32(index as f32 * MOBILE_CONTACT_TICK_SECONDS),
                    |_| Ok(input.clone()),
                )
                .unwrap();
            if case == Case::SharedDestination {
                assert!(
                    tick.outcomes.iter().all(|outcome| !matches!(
                        outcome,
                        DynamicEntityBodyOutcome::RecoveredPlacement(SpatialBodyId::Entity(Guid(
                            2
                        )))
                    )),
                    "an earlier recovery must occupy the shared destination"
                );
            }
            if tick.outcomes.iter().any(|outcome| matches!(outcome, DynamicEntityBodyOutcome::RecoveredPlacement(body_id) if *body_id == id)) {
                assert!(expects_recovery, "{case:?}");
                assert_eq!(tick.outcomes.iter().filter(|outcome| outcome.body_id() == id).count(), 1);
                let body = scene.body(id).unwrap();
                assert!((body.pose.coords - target.coords).length() < CONTACT_EPSILON);
                assert!(body.reconciliation.is_none());
                assert_eq!(body.retained.velocity, Vector3::zero());
                assert_eq!(body.nominal.velocity, Vector3::zero());
                assert!(!recovered, "{case:?}: recovery must not repeat at its accepted destination");
                recovered = true;
                if !matches!(case, Case::Sticky | Case::UnpreparedSticky | Case::SharedDestination) {
                    break;
                }
            }
            if recovered {
                assert!(
                    (world.scene.body(id).unwrap().pose.coords - target.coords).length()
                        < CONTACT_EPSILON,
                    "{case:?}: sticky recovery must stay converged"
                );
            }
        }
        assert_eq!(recovered, expects_recovery, "{case:?}");
        if occupied {
            // Static wall occupancy escalates to AuthoritativeParked at the exact server pose
            // without falling or participating in crowd collision.
            let body = world.scene.body(id).unwrap();
            assert!((body.pose.coords - target.coords).length() < CONTACT_EPSILON);
            assert_eq!(
                dynamic_activity(&world.scene, id),
                DynamicBodyActivity::AuthoritativeParked
            );
            assert_eq!(body.sampling.mode, SpatialSampleMode::AuthoritativeOnly);
        }
    }
}

#[test]
fn moving_ledge_jump_does_not_recover_to_its_prelaunch_position() {
    use crate::spatial::pose_reconciliation::recovery::RECOVERY_WINDOW_SECONDS;

    let height = GROUNDED_CONFIG.step_down_height * 4.0;
    let platform_end_x = 92.0;
    let collision = collision_with_polygons(HashMap::from([(
        0,
        CollisionPolygon {
            vertices: vec![
                Vector3::new(88.0, 94.0, height),
                Vector3::new(platform_end_x, 94.0, height),
                Vector3::new(platform_end_x, 98.0, height),
                Vector3::new(88.0, 98.0, height),
            ],
            normal: Vector3::new(0.0, 0.0, 1.0),
            d: -height,
        },
    )]));
    let now = Instant::now();
    let guid = Guid(1);
    let id = SpatialBodyId::Entity(guid);
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let floor_z = primary.radius - primary.center.z;
    let start = pose(Vector3::new(90.0, 96.0, floor_z + height));
    let mut world = crate::WorldState::synthetic();
    world.add_entity(crate::entity::Entity::new(
        guid,
        "Jumping player".to_owned(),
        start,
    ));
    world
        .scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut world.scene, &collision, id, now);

    // A short correction was already waiting before takeoff in the captured incident.
    // Keep that grounded anchor on the platform while independent prediction travels away.
    let mut anchor = start;
    anchor.coords.x -= PHYSICAL_RETURN_START_THRESHOLD_M * 3.0;
    world.scene.apply_authoritative_body_effect(
        id,
        AuthoritativePoseEffect::Interpolate {
            pose: anchor,
            keep_heading: true,
            adjusted_max_speed_mps: None,
        },
        AuthoritativeBodyVectors::default(),
        now,
    );
    assert!(
        !world
            .scene
            .body_mut(id)
            .unwrap()
            .reconciliation
            .as_mut()
            .unwrap()
            .observe_recovery(
                start,
                anchor,
                RECOVERY_WINDOW_SECONDS * 0.75,
                true,
                PhysicalReferenceDomain::Horizontal,
            )
    );

    let launch_velocity = Vector3::new(4.0, 0.0, 4.0);
    let ticks = (RECOVERY_WINDOW_SECONDS * 3.0 / MOBILE_CONTACT_TICK_SECONDS).ceil() as usize;
    let mut landed = false;
    let mut saw_descent_below_platform = false;
    for (position_sequence, tick) in (1_u16..).zip(0..ticks) {
        let result = world
            .scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(if tick == 0 {
                            GroundedBodyActuation::coast()
                                .with_launch(GroundedLaunch::new(launch_velocity).unwrap())
                        } else {
                            GroundedBodyActuation::coast()
                        }),
                        PhysicalReferenceInput::remote(None, start.rotation),
                        true,
                    ))
                },
            )
            .unwrap();
        assert!(
            result
                .outcomes
                .iter()
                .all(|outcome| !matches!(outcome, DynamicEntityBodyOutcome::RecoveredPlacement(_))),
            "normal flight must not recover to the historical ledge: tick {tick}"
        );
        let body = world.scene.body(id).unwrap();
        saw_descent_below_platform |= body.pose.coords.z < start.coords.z - CONTACT_EPSILON;
        landed |= body.contact == ContactState::Grounded && body.pose.coords.z < start.coords.z;

        // A gap in server updates must not let a prelaunch watchdog interrupt ordinary flight.
        // Admit the landing packet through the real handler to retire the old destination.
        let current = body.pose;
        let contact = body.contact;
        if contact == ContactState::Grounded {
            let mut events = Vec::new();
            assert!(world.apply_entity_position_pack(
                guid,
                &holtburger_protocol::messages::movement::PositionPack {
                    pos: current,
                    position_sequence,
                    flags: holtburger_protocol::messages::movement::UpdatePositionFlag::HAS_CONTACT,
                    ..Default::default()
                },
                &mut events
            ));
        }
    }
    assert!(saw_descent_below_platform, "fixture must leave the ledge");
    assert!(landed, "the moving jump must reach the lower floor");
    let body = world.scene.body(id).unwrap();
    assert!((body.pose.coords.z - floor_z).abs() < CONTACT_EPSILON);
    assert!(
        body.pose.coords.x > platform_end_x,
        "landing must be beyond the upper platform"
    );
}

#[test]
fn vertical_recovery_distinguishes_wrong_floor_from_nominal_flight() {
    use crate::spatial::pose_reconciliation::recovery::RECOVERY_WINDOW_SECONDS;

    // Two walkable floors share XY; reaching the upper floor requires placement, not steering.
    let height = GROUNDED_CONFIG.step_down_height * 4.0;
    let collision = collision_with_polygons(HashMap::from([(
        0,
        CollisionPolygon {
            vertices: vec![
                Vector3::new(88.0, 94.0, height),
                Vector3::new(94.0, 94.0, height),
                Vector3::new(94.0, 98.0, height),
                Vector3::new(88.0, 98.0, height),
            ],
            normal: Vector3::new(0.0, 0.0, 1.0),
            d: -height,
        },
    )]));
    #[derive(Debug, Clone, Copy)]
    enum Case {
        Stranded,
        StickyStranded,
        ObservedStranded,
        ResumedStranded,
        Falling,
        Jumping,
    }
    let flat = flat_collision_scene();
    for case in [
        Case::Stranded,
        Case::StickyStranded,
        Case::ObservedStranded,
        Case::ResumedStranded,
        Case::Falling,
        Case::Jumping,
    ] {
        let stranded = matches!(
            case,
            Case::Stranded | Case::StickyStranded | Case::ObservedStranded | Case::ResumedStranded
        );
        let observed = matches!(case, Case::ObservedStranded | Case::ResumedStranded);
        let expects_recovery = stranded;
        let jumping = matches!(case, Case::Jumping);
        let now = Instant::now();
        let id = SpatialBodyId::Entity(Guid(1));
        let definition = grounded_definition();
        let primary = definition.spheres().primary();
        let lower = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
        let mut upper = lower;
        upper.coords.z += height;
        let start = if stranded || jumping { lower } else { upper };
        let authority = if jumping { lower } else { upper };
        let mut scene = SpatialScene::new();
        scene.register_body(SpatialBody::new(id, start, now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        if stranded || jumping {
            acquire_support(
                &mut scene,
                if stranded { &collision } else { &flat },
                id,
                now,
            );
        }
        scene.apply_authoritative_body_effect(
            id,
            AuthoritativePoseEffect::Interpolate {
                pose: authority,
                keep_heading: true,
                adjusted_max_speed_mps: None,
            },
            AuthoritativeBodyVectors::default(),
            now,
        );
        if observed {
            // A new non-contact observation supersedes an almost-expired placement watchdog.
            assert!(
                !scene
                    .body_mut(id)
                    .unwrap()
                    .reconciliation
                    .as_mut()
                    .unwrap()
                    .observe_recovery(
                        lower,
                        upper,
                        RECOVERY_WINDOW_SECONDS * 0.75,
                        true,
                        PhysicalReferenceDomain::Spatial,
                    )
            );
            scene.apply_authoritative_body_effect(
                id,
                AuthoritativePoseEffect::Observe { pose: upper },
                AuthoritativeBodyVectors::default(),
                now,
            );
        }
        let ticks = (RECOVERY_WINDOW_SECONDS * 3.0 / MOBILE_CONTACT_TICK_SECONDS).ceil() as usize;
        let mut recovered = false;
        for tick in 0..ticks {
            if matches!(case, Case::ResumedStranded)
                && tick
                    == (RECOVERY_WINDOW_SECONDS * 0.5 / MOBILE_CONTACT_TICK_SECONDS).ceil() as usize
            {
                scene.apply_authoritative_body_effect(
                    id,
                    AuthoritativePoseEffect::Interpolate {
                        pose: upper,
                        keep_heading: true,
                        adjusted_max_speed_mps: None,
                    },
                    AuthoritativeBodyVectors::default(),
                    now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                );
            }
            // The flight counterexample has no platform: authority is a historical airborne pose.
            let result = scene
                .advance_dynamic_entity_collection(
                    if stranded { &collision } else { &flat },
                    MOBILE_CONTACT_TICK_SECONDS,
                    now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                    |_| {
                        Ok(PhysicalBodyInput::referenced(
                            PhysicalBodyActuation::Grounded(if jumping && tick == 0 {
                                // Exercise ascent and descent during a flight longer than one watchdog window.
                                GroundedBodyActuation::coast().with_launch(
                                    GroundedLaunch::new(Vector3::new(
                                        0.0,
                                        0.0,
                                        (-GROUNDED_CONFIG.gravity * height * 4.0).sqrt(),
                                    ))
                                    .unwrap(),
                                )
                            } else {
                                GroundedBodyActuation::coast()
                            }),
                            if matches!(case, Case::StickyStranded) {
                                PhysicalReferenceInput::Sticky(crate::spatial::StickyBodyTarget {
                                    position: authority,
                                    clearance: 0.0,
                                    speed_mps: 2.0,
                                    heading: start.rotation.to_heading(),
                                })
                            } else {
                                PhysicalReferenceInput::remote(None, start.rotation)
                            },
                            true,
                        ))
                    },
                )
                .unwrap();
            if result.outcomes.iter().any(|outcome| {
                matches!(outcome,
                DynamicEntityBodyOutcome::RecoveredPlacement(body_id) if *body_id == id)
            }) {
                assert!(
                    expects_recovery,
                    "{case:?}: only correction-eligible authority permits recovery"
                );
                if matches!(case, Case::ObservedStranded) {
                    assert!(
                        (tick + 1) as f32 * MOBILE_CONTACT_TICK_SECONDS >= RECOVERY_WINDOW_SECONDS,
                        "Observe must discard pre-armed contact history and require a full settled window"
                    );
                }
                if matches!(case, Case::ResumedStranded) {
                    assert!(
                        (tick + 1) as f32 * MOBILE_CONTACT_TICK_SECONDS
                            >= RECOVERY_WINDOW_SECONDS * 1.5,
                        "a new correction must receive a full recovery window"
                    );
                }
                assert!(!recovered, "accepted recovery must remain converged");
                recovered = true;
            }
        }
        assert_eq!(recovered, expects_recovery, "{case:?}");
        let expected = if expects_recovery { upper } else { lower };
        assert!(scene.body(id).unwrap().pose.distance_to(&expected) < CONTACT_EPSILON);
    }
}

#[test]
fn recovery_placement_checks_hard_entities_and_accommodates_support() {
    use crate::spatial::mobile_contact::{RecoveryDestinationCheck, evaluate_recovery_destination};
    let collision = flat_collision_scene();
    let now = Instant::now();
    let id = SpatialBodyId::Entity(Guid(1));
    let hard = SpatialBodyId::Entity(Guid(2));
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let standing = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
    let mut scene = SpatialScene::new();
    let mut obstruction = standing;
    obstruction.coords.z += 1.0;
    for (body_id, position) in [(id, standing), (hard, obstruction)] {
        scene.register_body(SpatialBody::new(body_id, position, now));
        scene
            .set_dynamic_physical_body(
                body_id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        scene
            .refresh_dynamic_body_placement(body_id, &collision)
            .unwrap();
    }
    scene
        .body_mut(hard)
        .unwrap()
        .physical
        .as_mut()
        .unwrap()
        .dynamic
        .as_mut()
        .unwrap()
        .demand
        .integration = LocalIntegrationDemand::Excluded;
    let candidate = scene.body(id).unwrap().clone();
    assert_eq!(
        evaluate_recovery_destination(&collision, &candidate, &[scene.body(hard).unwrap().clone()])
            .unwrap(),
        RecoveryDestinationCheck::BlockedByStaticOrUnsupported
    );
    let mut below_floor = standing;
    below_floor.coords.z -= 0.05;
    let mut candidate = relocated_dynamic_body(&candidate, below_floor, now).unwrap();
    let membership = resolve_dynamic_body_placement(&collision, &candidate, None).unwrap();
    candidate
        .physical
        .as_mut()
        .unwrap()
        .dynamic
        .as_mut()
        .unwrap()
        .placement = membership;
    let RecoveryDestinationCheck::Clear {
        pose: recovered_pose,
        ..
    } = evaluate_recovery_destination(&collision, &candidate, &[]).unwrap()
    else {
        panic!("unobstructed below-floor recovery must clear after support lift");
    };
    assert!((recovered_pose.coords.z - standing.coords.z).abs() < 0.001);
}

/// Server arrivals can rest the vertical sphere bottom on terrain while the full sphere
/// still penetrates a slope. All such starts must reach clear placement without a timed tick.
#[test]
fn terrain_arrival_clears_slopes_above_and_below_vertical_bottom_tangency() {
    let owner = Guid(0xda55_ffff);
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let side = TERRAIN_GRID_CELLS + 1;
    let tile = METERS_PER_LANDBLOCK / TERRAIN_GRID_CELLS as f32;
    for slope in [0.0, 0.4, 1.25] {
        let terrain = LandblockTerrain {
            grid_size: side,
            tile_size: tile,
            height_indices: vec![0; side * side],
            heights: (0..side * side)
                .map(|index| (index / side) as f32 * tile * slope)
                .collect(),
            terrain_samples: vec![0; side * side],
            cell_diagonals: TerrainCellDiagonals::for_landblock(owner.0),
        };
        let mut collision = CollisionScene::new();
        collision
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain: TerrainCollisionSurface::from_terrain(&terrain).unwrap(),
                static_geometry: Default::default(),
            })
            .unwrap();
        let x = tile * 4.25;
        let y = tile * 5.25;
        let normal = Vector3::new(0.0, -slope, 1.0).normalize();
        let ground_height = y * slope;
        let bottom_tangent_z = ground_height + primary.radius - primary.center.z;
        let clear_z = ground_height + primary.radius / normal.z - primary.center.z;
        for start_z in [
            bottom_tangent_z - CONTACT_EPSILON * 4.0,
            bottom_tangent_z,
            bottom_tangent_z + CONTACT_EPSILON * 4.0,
            clear_z + primary.radius,
        ] {
            let id = SpatialBodyId::LocalPlayer(Guid(1));
            let initial = pose(Vector3::new(x, y, start_z));
            let mut scene = SpatialScene::new();
            scene.register_body(SpatialBody::new(id, initial, Instant::now()));
            scene
                .set_dynamic_physical_body(
                    id,
                    Some(dynamic_definition(definition, false)),
                    PhysicalCollisionFilter::ALL,
                    None,
                )
                .unwrap();
            scene
                .settle_dynamic_body_placement(id, &collision)
                .unwrap_or_else(|error| panic!("slope={slope} start_z={start_z}: {error:#}"));
            let placed = scene.body(id).unwrap().pose;
            assert_eq!(placed.coords.x, initial.coords.x);
            assert_eq!(placed.coords.y, initial.coords.y);
            assert!(
                (placed.coords.z - start_z.max(clear_z)).abs() <= CONTACT_EPSILON,
                "slope={slope} start_z={start_z} placed={placed:?} clear_z={clear_z}"
            );
            for sphere in definition.spheres().iter() {
                let contacts = collision
                    .placement_contacts(crate::PlacementRequest {
                        anchor: owner,
                        center: placed.coords + sphere.center,
                        radius: sphere.radius,
                        placement: &SpatialMembership::outdoor(),
                    })
                    .unwrap();
                assert!(
                    contacts
                        .iter()
                        .all(|contact| contact.depth <= CONTACT_EPSILON),
                    "slope={slope} start_z={start_z}: {contacts:?}"
                );
            }
            scene.settle_dynamic_body_placement(id, &collision).unwrap();
            assert_eq!(
                scene.body(id).unwrap().pose,
                placed,
                "repeating placement must not lift an already clear body"
            );
        }
    }
}

/// Synthetic terrain/ceiling geometry reproduces the observed portal's penetration depth.
#[test]
fn terrain_arrival_reinserts_the_endpoint_without_sweeping_the_lift() {
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let upper = definition.spheres().upper_constraint().unwrap();
    let standing_z = primary.radius - primary.center.z;
    // The stored Khayyaban arrival is this far beneath its authored terrain after server offset.
    const ARRIVAL_DEPTH: f32 = 4.656_083;
    let initial = pose(Vector3::new(90.0, 96.0, standing_z - ARRIVAL_DEPTH));
    for (roof, accepted) in [
        (None, true),
        (Some(-ARRIVAL_DEPTH * 0.5), true),
        (Some(standing_z + upper.center.z), false),
    ] {
        let collision = roof.map_or_else(flat_collision_scene, |height| {
            let mut polygons = HashMap::new();
            for (id, z, normal) in [
                (0, height, Vector3::new(0.0, 0.0, -1.0)),
                (
                    1,
                    height + primary.radius * 0.2,
                    Vector3::new(0.0, 0.0, 1.0),
                ),
            ] {
                let mut vertices = vec![
                    Vector3::new(80.0, 86.0, z),
                    Vector3::new(100.0, 86.0, z),
                    Vector3::new(100.0, 106.0, z),
                    Vector3::new(80.0, 106.0, z),
                ];
                if normal.z < 0.0 {
                    vertices.reverse();
                }
                polygons.insert(
                    id,
                    CollisionPolygon {
                        d: -normal.dot(&vertices[0]),
                        normal,
                        vertices,
                    },
                );
            }
            collision_with_polygons(polygons)
        });
        let id = SpatialBodyId::LocalPlayer(Guid(1));
        let mut scene = SpatialScene::new();
        scene.register_body(SpatialBody::new(id, initial, Instant::now()));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        let result = scene.settle_dynamic_body_placement(id, &collision);
        assert_eq!(result.is_ok(), accepted, "roof={roof:?}: {result:?}");
        if !accepted {
            assert_eq!(
                scene.body(id).unwrap().pose,
                initial,
                "rejected placement must remain atomic"
            );
            continue;
        }
        assert!((scene.body(id).unwrap().pose.coords.z - standing_z).abs() < CONTACT_EPSILON);
        // Placement consumes no time; ordinary simulation must retain the accepted footing.
        for _ in 0..12 {
            scene
                .advance_dynamic_entity_collection(
                    &collision,
                    MOBILE_CONTACT_TICK_SECONDS,
                    Instant::now(),
                    |_| {
                        Ok(PhysicalBodyInput::autonomous(
                            PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        ))
                    },
                )
                .unwrap();
            let body = scene.body(id).unwrap();
            assert!((body.pose.coords.z - standing_z).abs() < CONTACT_EPSILON);
            assert!(
                body.physical
                    .as_ref()
                    .unwrap()
                    .response
                    .ground()
                    .walkable_support()
                    .is_some()
            );
        }
    }
}

#[test]
fn ordinary_terrain_recovery_precedes_motor_selection_and_keeps_upward_velocity() {
    let collision = flat_collision_scene();
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let standing_z = primary.radius - primary.center.z;
    for upward_velocity in [0.0, 2.0] {
        let id = SpatialBodyId::Entity(Guid(1));
        let mut scene = SpatialScene::new();
        let mut body = SpatialBody::new(
            id,
            pose(Vector3::new(
                90.0,
                96.0,
                standing_z - GROUNDED_CONFIG.step_up_height * 8.0,
            )),
            Instant::now(),
        );
        body.retained.velocity.z = upward_velocity;
        scene.register_body(body);
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                Instant::now(),
                |_| {
                    Ok(PhysicalBodyInput::autonomous(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                    ))
                },
            )
            .unwrap();
        let body = scene.body(id).unwrap();
        assert!(body.pose.coords.z >= standing_z - CONTACT_EPSILON);
        if upward_velocity > 0.0 {
            assert!(body.retained.velocity.z > 0.0);
            assert_eq!(body.contact, ContactState::Airborne);
        } else {
            assert!(
                body.physical
                    .as_ref()
                    .unwrap()
                    .response
                    .ground()
                    .walkable_support()
                    .is_some()
            );
        }
    }
}

#[test]
fn obstructed_terrain_recovery_allows_escape_and_retries_after_clearance() {
    use crate::spatial::grounded_types::STATIONARY_FALL_SUPPORT_FRAMES;
    use crate::spatial::mobile_contact::{RecoveryDestinationCheck, evaluate_recovery_destination};

    let collision = flat_collision_scene();
    let now = Instant::now();
    let mover = SpatialBodyId::Entity(Guid(1));
    let hard = SpatialBodyId::Entity(Guid(2));
    let radius = grounded_definition().spheres().primary().radius;
    let definition = grounded_definition_with_spheres(
        PhysicalSphereSet::new(
            Sphere {
                center: Vector3::zero(),
                radius,
            },
            None,
        )
        .unwrap(),
    );
    let initial = pose(Vector3::new(90.0, 96.0, radius * 0.5));
    let obstruction = initial.coords + Vector3::new(radius, 0.0, radius * 2.0);
    let mut scene = SpatialScene::new();
    scene.register_body(SpatialBody::new(mover, initial, now));
    scene
        .set_dynamic_physical_body(
            mover,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    install_free_dynamic_with_radius(
        &mut scene,
        hard,
        obstruction,
        Vector3::zero(),
        radius,
        fallback_target(Arc::new(CollisionShape::Ball(CollisionBall {
            center: Vector3::zero(),
            radius,
        }))),
        now,
    );
    scene
        .body_mut(hard)
        .unwrap()
        .physical
        .as_mut()
        .unwrap()
        .dynamic
        .as_mut()
        .unwrap()
        .demand
        .integration = LocalIntegrationDemand::Excluded;
    scene
        .refresh_dynamic_body_placement(mover, &collision)
        .unwrap();
    scene
        .refresh_dynamic_body_placement(hard, &collision)
        .unwrap();

    // Exact reference recovery must still reject a terrain-penetrating endpoint when its
    // lift is obstructed, even though ordinary simulation can work free over later ticks.
    assert_eq!(
        evaluate_recovery_destination(
            &collision,
            scene.body(mover).unwrap(),
            &[scene.body(hard).unwrap().clone()],
        )
        .unwrap(),
        RecoveryDestinationCheck::BlockedByStaticOrUnsupported
    );
    for _ in 0..STATIONARY_FALL_SUPPORT_FRAMES {
        scene
            .advance_dynamic_entity_collection(&collision, MOBILE_CONTACT_TICK_SECONDS, now, |_| {
                Ok(PhysicalBodyInput::autonomous(
                    PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                ))
            })
            .unwrap();
        let position = scene.body(mover).unwrap().pose.coords;
        assert!(position.z < radius - CONTACT_EPSILON);
        assert!((position - obstruction).length() >= radius * 2.0 - CONTACT_EPSILON);
    }

    let escape_velocity = Vector3::new(-radius / MOBILE_CONTACT_TICK_SECONDS, 0.0, 0.0);
    scene.body_mut(mover).unwrap().retained.velocity = escape_velocity;
    for _ in 0..STATIONARY_FALL_SUPPORT_FRAMES {
        scene
            .advance_dynamic_entity_collection(&collision, MOBILE_CONTACT_TICK_SECONDS, now, |_| {
                Ok(PhysicalBodyInput::autonomous(
                    PhysicalBodyActuation::Grounded(
                        GroundedBodyActuation::drive(escape_velocity).unwrap(),
                    ),
                ))
            })
            .unwrap();
        assert!(
            (scene.body(mover).unwrap().pose.coords - obstruction).length()
                >= radius * 2.0 - CONTACT_EPSILON
        );
    }
    let position = scene.body(mover).unwrap().pose.coords;
    assert!(position.x < initial.coords.x - radius, "{position:?}");
    assert!(
        (position.z - radius).abs() <= CONTACT_EPSILON,
        "{position:?}"
    );
}

#[test]
fn terrain_recovery_does_not_pull_an_underground_room_outdoors() {
    let mut asset = flat_collision_asset(0);
    let cell = Guid((asset.landblock_id & 0xffff_0000) | 0x0100);
    asset.static_geometry = LandblockColliders::new(
        Vec::new(),
        vec![CellVolume {
            visibility: holtburger_content::CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: false,
            },
            cell_selector: 0x0100,
            placement: LandblockPlacement {
                origin: Vector3::new(90.0, 96.0, -5.0),
                orientation: Quaternion::identity(),
            },
            planes: [
                Vector3::new(1.0, 0.0, 0.0),
                Vector3::new(-1.0, 0.0, 0.0),
                Vector3::new(0.0, 1.0, 0.0),
                Vector3::new(0.0, -1.0, 0.0),
                Vector3::new(0.0, 0.0, 1.0),
                Vector3::new(0.0, 0.0, -1.0),
            ]
            .into_iter()
            .map(|normal| Plane { normal, d: 3.0 })
            .collect(),
            portals: Vec::new(),
        }],
    );
    let mut collision = flat_collision_scene();
    collision.insert(asset).unwrap();
    let id = SpatialBodyId::LocalPlayer(Guid(1));
    let initial = WorldPosition {
        landblock_id: cell,
        ..pose(Vector3::new(90.0, 96.0, -5.0))
    };
    let mut scene = SpatialScene::new();
    scene.register_body(SpatialBody::new(id, initial, Instant::now()));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(grounded_definition(), false)),
            PhysicalCollisionFilter::ALL,
            Some(cell),
        )
        .unwrap();
    scene.settle_dynamic_body_placement(id, &collision).unwrap();
    let body = scene.body(id).unwrap();
    assert_eq!(body.pose, initial);
    assert!(!body.spatial_membership().reaches_outdoors());
    let void = WorldPosition {
        coords: Vector3::new(90.0, 96.0, -0.25),
        ..initial
    };
    scene
        .relocate_dynamic_body(id, void, Instant::now())
        .unwrap();
    assert!(
        scene.settle_dynamic_body_placement(id, &collision).is_err(),
        "an indoor hint outside its room cannot authorize arrival"
    );
    assert_eq!(scene.body(id).unwrap().pose, void);
}

#[test]
fn arrival_outside_an_indoor_hint_publishes_an_outdoor_pose() {
    let cell = Guid(0xda55_0100);
    let mut asset = flat_collision_asset(0);
    asset.static_geometry = LandblockColliders::new(
        Vec::new(),
        vec![CellVolume {
            visibility: holtburger_content::CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: false,
            },
            cell_selector: 0x0100,
            placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            // The room occupies negative X, with an open portal onto outdoor space.
            planes: vec![Plane {
                normal: Vector3::new(-1.0, 0.0, 0.0),
                d: 0.0,
            }],
            portals: vec![CellCollisionPortal {
                plane: Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: 0.0,
                },
                aperture_vertices: Vec::new(),
                reciprocal_visibility_vertices: None,
                positive_side: true,
                target: CellCollisionPortalTarget::Outdoor,
                outdoor_building: None,
            }],
        }],
    );
    let mut collision = flat_collision_scene();
    collision.insert(asset).unwrap();
    let id = SpatialBodyId::LocalPlayer(Guid(1));
    let mut scene = SpatialScene::new();
    scene.register_body(SpatialBody::new(
        id,
        WorldPosition {
            landblock_id: cell,
            ..pose(Vector3::new(0.2, 96.0, 2.0))
        },
        Instant::now(),
    ));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(grounded_definition(), false)),
            PhysicalCollisionFilter::ALL,
            Some(cell),
        )
        .unwrap();
    scene.settle_dynamic_body_placement(id, &collision).unwrap();
    let body = scene.body(id).unwrap();
    assert!(body.spatial_membership().reaches_outdoors());
    assert_eq!(body.spatial_membership().committed_cell(), None);
    assert!(
        !body.pose.is_indoors(),
        "published pose must agree with accepted membership"
    );
}

#[test]
fn terrain_recovery_does_not_report_contacts_along_the_discarded_lift() {
    let collision = flat_collision_scene();
    let now = Instant::now();
    let mover = SpatialBodyId::Entity(Guid(1));
    let trigger = SpatialBodyId::Entity(Guid(2));
    let depth = GROUNDED_CONFIG.step_up_height * 8.0;
    let mut scene = SpatialScene::new();
    for (id, z, definition) in [
        (mover, -depth, grounded_definition()),
        (trigger, -depth * 0.5, free_definition(Vector3::zero(), 0.2)),
    ] {
        scene.register_body(SpatialBody::new(id, pose(Vector3::new(90.0, 96.0, z)), now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
    }
    let dynamic = scene
        .body_mut(trigger)
        .unwrap()
        .physical
        .as_mut()
        .unwrap()
        .dynamic
        .as_mut()
        .unwrap();
    dynamic.collision.dynamic_collision.target = EntityCollisionParticipation::Ethereal;
    dynamic.collision.dynamic_collision.mover_accepts_response = false;
    let result = scene
        .advance_dynamic_entity_collection(
            &collision,
            MOBILE_CONTACT_TICK_SECONDS,
            now,
            collection_input,
        )
        .unwrap();
    assert!(
        result.collision_reports.iter().all(|report| !matches!(
            report.contact.source,
            crate::spatial::CollisionReportSource::DynamicBody { .. }
        )),
        "reinsertion must not synthesize a trigger crossing: {:?}",
        result.collision_reports
    );
    assert!(scene.body(mover).unwrap().pose.coords.z >= 0.0);
}

#[test]
fn terrain_arrival_preserves_water_immersion_and_rejects_entirely_water_owners() {
    let owner = 0xda55_ffff;
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let standing_z = primary.radius - primary.center.z;
    for entirely_water in [false, true] {
        let mut samples = vec![0x10 << 2; 81];
        if !entirely_water {
            // Dry ground elsewhere makes this a shoreline owner; the arrival cell is flooded.
            samples[0] = 0;
        }
        let mut collision = flat_collision_scene();
        collision
            .insert(LandblockCollisionAsset {
                landblock_id: owner,
                terrain: TerrainCollisionSurface::from_terrain(&LandblockTerrain {
                    grid_size: 9,
                    tile_size: 24.0,
                    height_indices: vec![0; 81],
                    heights: vec![0.0; 81],
                    terrain_samples: samples,
                    cell_diagonals: TerrainCellDiagonals::for_landblock(owner),
                })
                .unwrap(),
                static_geometry: Default::default(),
            })
            .unwrap();
        let id = SpatialBodyId::LocalPlayer(Guid(1));
        let initial = pose(Vector3::new(
            90.0,
            96.0,
            standing_z - GROUNDED_CONFIG.step_up_height * 8.0,
        ));
        let mut scene = SpatialScene::new();
        scene.register_body(SpatialBody::new(id, initial, Instant::now()));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        let result = scene.settle_dynamic_body_placement(id, &collision);
        assert_eq!(result.is_err(), entirely_water);
        let expected = if entirely_water {
            initial.coords.z
        } else {
            standing_z - TERRAIN_WATER_COLLISION_DEPTH
        };
        assert!((scene.body(id).unwrap().pose.coords.z - expected).abs() < CONTACT_EPSILON);
    }
}

#[test]
fn sustained_mobile_resistance_is_slow_and_stable_across_tick_rates() {
    use crate::spatial::mobile_contact::MOBILE_PUSH_THROUGH_SPEED;
    let mut advances = Vec::new();
    for hz in [30, 60, 144] {
        for approaching in [false, true] {
            let now = Instant::now();
            let collision = flat_collision_scene();
            let mut scene = SpatialScene::new();
            let player = SpatialBodyId::LocalPlayer(Guid(1));
            let mob = SpatialBodyId::Entity(Guid(2));
            let definition = grounded_definition();
            let primary = definition.spheres().primary();
            let floor_z = primary.radius - primary.center.z;
            let spacing = 2.0 * primary.radius;
            for (id, x) in [(player, 90.0), (mob, 90.0 + spacing)] {
                scene.register_body(SpatialBody::new(
                    id,
                    pose(Vector3::new(x, 96.0, floor_z)),
                    now,
                ));
                scene
                    .set_dynamic_physical_body(
                        id,
                        Some(dynamic_definition(definition, false)),
                        PhysicalCollisionFilter::ALL,
                        None,
                    )
                    .unwrap();
                acquire_support(&mut scene, &collision, id, now);
            }
            let seconds = 4.0;
            let dt = 1.0 / hz as f32;
            for _ in 0..(seconds / dt).round() as usize {
                let bodies = [
                    scene.body(player).unwrap().clone(),
                    scene.body(mob).unwrap().clone(),
                ];
                let updates = advance_body_contacts(
                    &collision,
                    &bodies,
                    Guid(0xda55_ffff),
                    dt,
                    |body, ground| {
                        let speed = match (body.id == player, approaching) {
                            (true, false) => 2.0,
                            (false, true) => -2.0,
                            _ => 0.0,
                        };
                        grounded_step_input(
                            body,
                            ground,
                            &GroundedBodyActuation::drive(Vector3::new(speed, 0.0, 0.0)).unwrap(),
                        )
                    },
                )
                .unwrap();
                publish_contact_updates(&mut scene, updates);
            }
            let advance = scene.body(player).unwrap().pose.coords.x - 90.0;
            if approaching {
                // The same separation bias now acts on minute admitted overlap, not a full
                // running tick. A stationary player must not be carried along by the mob.
                assert!(
                    advance.abs() < MOBILE_PUSH_THROUGH_SPEED * seconds * 0.05,
                    "stationary player moved {advance} at {hz} Hz"
                );
            } else {
                let expected = MOBILE_PUSH_THROUGH_SPEED * seconds;
                assert!(
                    advance > expected * 0.7 && advance < expected * 1.1,
                    "pushing advanced {advance}, expected near {expected} at {hz} Hz"
                );
                assert!(scene.body(mob).unwrap().pose.coords.x > 90.0 + spacing + expected * 0.6);
                advances.push(advance);
            }
        }
    }
    assert!(
        advances.iter().copied().fold(f32::NEG_INFINITY, f32::max)
            - advances.iter().copied().fold(f32::INFINITY, f32::min)
            < crate::spatial::mobile_contact::MOBILE_CONTACT_TOLERANCE_METERS * 2.0
    );
}

#[test]
fn player_exemptions_remove_physical_resistance_and_report_touches() {
    use holtburger_common::properties::ObjectDescriptionFlag as Flags;
    for hard_peer in [false, true] {
        for pk in [false, true] {
            let collision = flat_collision_scene();
            let now = Instant::now();
            let mut scene = SpatialScene::new();
            let player = SpatialBodyId::LocalPlayer(Guid(1));
            let peer = SpatialBodyId::Entity(Guid(2));
            let speed = 1.0;
            for (id, x) in [(player, 90.0), (peer, 90.9)] {
                scene.register_body(SpatialBody::new(id, pose(Vector3::new(x, 96.0, 2.0)), now));
                scene
                    .set_dynamic_physical_body(
                        id,
                        Some(dynamic_definition(
                            free_definition(Vector3::zero(), 0.5),
                            false,
                        )),
                        PhysicalCollisionFilter::ALL,
                        None,
                    )
                    .unwrap();
                let flags = Flags::PLAYER
                    | if pk {
                        Flags::PLAYER_KILLER
                    } else {
                        Flags::empty()
                    };
                scene.set_player_collision_status(
                    id,
                    crate::PlayerCollisionStatus::from_description(flags),
                );
                let body = scene.body_mut(id).unwrap();
                if id == player {
                    body.retained.velocity = Vector3::new(speed, 0.0, 0.0);
                }
                let dynamic = body.physical.as_mut().unwrap().dynamic.as_mut().unwrap();
                dynamic.collision.reporting.enabled = true;
                if hard_peer && id == peer {
                    dynamic.demand.integration = LocalIntegrationDemand::Excluded;
                }
            }
            let bodies = [
                scene.body(player).unwrap().clone(),
                scene.body(peer).unwrap().clone(),
            ];
            let result = crate::spatial::advance_body_contact_collection(
                &collision,
                &bodies,
                Guid(0xda55_ffff),
                MOBILE_CONTACT_TICK_SECONDS,
                |_, _, _| ContactStepActuation::ballistic(Vector3::zero()),
            )
            .unwrap();
            let moved = result
                .bodies
                .iter()
                .find(|body| body.body_id == player)
                .unwrap();
            if pk {
                assert!(moved.displacement.x < speed * MOBILE_CONTACT_TICK_SECONDS);
                assert!(!result.report_touches.is_empty());
                scene
                    .collision_reports
                    .commit_touches(&result.report_touches, now);
                for id in [player, peer] {
                    scene.set_player_collision_status(
                        id,
                        crate::PlayerCollisionStatus::from_description(Flags::PLAYER),
                    );
                }
                let exempt = [
                    scene.body(player).unwrap().clone(),
                    scene.body(peer).unwrap().clone(),
                ];
                let next = crate::spatial::advance_body_contact_collection(
                    &collision,
                    &exempt,
                    Guid(0xda55_ffff),
                    MOBILE_CONTACT_TICK_SECONDS,
                    |_, _, _| ContactStepActuation::ballistic(Vector3::zero()),
                )
                .unwrap();
                assert!(next.report_touches.is_empty());
                let expired = scene
                    .collision_reports
                    .expire(
                        now + crate::spatial::collision_report::COLLISION_REPORT_EXPIRY
                            + Duration::from_nanos(1),
                    )
                    .unwrap();
                assert_eq!(expired.len(), result.report_touches.len());
                assert!(
                    expired
                        .iter()
                        .all(|report| report.phase == crate::CollisionReportPhase::Ended)
                );
            } else {
                assert!(
                    (moved.displacement.x - speed * MOBILE_CONTACT_TICK_SECONDS).abs()
                        < CONTACT_EPSILON
                );
                assert_eq!(moved.velocity, Vector3::new(speed, 0.0, 0.0));
                assert!(result.report_touches.is_empty());
                if !hard_peer {
                    let peer = result
                        .bodies
                        .iter()
                        .find(|body| body.body_id == peer)
                        .unwrap();
                    assert_eq!(peer.displacement, Vector3::zero());
                }
            }
        }
    }
}

/// Stable characters must not lift off a flared wall and have ledge protection undo every move.
#[test]
fn ledge_protected_character_slides_flared_walls_without_losing_support() {
    for yaw in [0.0_f32, 30.0] {
        let now = Instant::now();
        let mut collision = flat_collision_scene();
        let mut asset = flat_collision_asset(0);
        let facing =
            Quaternion::from_axis_angle(Vector3::new(0.0, 0.0, 1.0), yaw.to_radians()).unwrap();
        let flare = Quaternion::from_axis_angle(Vector3::new(0.0, 1.0, 0.0), 10.0_f32.to_radians())
            .unwrap();
        let origin = Vector3::new(96.0, 96.0, 1.0);
        asset.static_geometry = LandblockColliders::new(
            vec![
                PlacedCollider::new(
                    polygon_wall_shape(),
                    LandblockPlacement {
                        origin,
                        orientation: facing.multiply(&flare),
                    },
                    ColliderScale::uniform(1.0).unwrap(),
                    StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
                )
                .unwrap(),
            ],
            Vec::new(),
        );
        collision.insert(asset).unwrap();
        let mut scene = SpatialScene::new();
        let id = SpatialBodyId::LocalPlayer(Guid(1));
        let definition = grounded_definition();
        let PhysicalBodyDefinition::Grounded { config, .. } = definition else {
            unreachable!()
        };
        assert_eq!(config.edge_protection, EdgeProtection::Creature);
        let primary = definition.spheres().primary();
        let start = Vector3::new(96.0, 96.0, primary.radius - primary.center.z)
            + facing.rotate_vector(Vector3::new(-0.6, -0.5, 0.0));
        scene.register_body(SpatialBody::new(id, pose(start), now));
        scene
            .set_dynamic_physical_body(
                id,
                Some(dynamic_definition(definition, false)),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();
        acquire_support(&mut scene, &collision, id, now);
        let tangent = facing.rotate_vector(Vector3::new(0.0, 1.0, 0.0));
        let mut direction = 1.0;
        let mut travel = 0.0;
        for tick in 0..180 {
            let before = scene.body(id).unwrap().pose.coords;
            let along = (before - start).dot(&tangent);
            if along > 1.0 {
                direction = -1.0;
            } else if along < 0.0 {
                direction = 1.0;
            }
            let drive = facing.rotate_vector(Vector3::new(2.0, direction, 0.0));
            scene.wake_dynamic_body(id);
            scene
                .advance_dynamic_entity_collection(
                    &collision,
                    CONTACT_INTERVAL,
                    now + Duration::from_secs_f32((tick + 1) as f32 * CONTACT_INTERVAL),
                    |_| {
                        Ok(PhysicalBodyInput::referenced(
                            PhysicalBodyActuation::grounded_drive(drive)?,
                            PhysicalReferenceInput::body(None),
                            true,
                        ))
                    },
                )
                .unwrap();
            let after = scene.body(id).unwrap();
            travel += (after.pose.coords - before).dot(&tangent).abs();
            assert_eq!(
                after.contact,
                ContactState::Grounded,
                "yaw={yaw} tick={tick}"
            );
            assert!((after.pose.coords.z - start.z).abs() < 0.0001);
        }
        assert!(
            travel > 180.0 * CONTACT_INTERVAL * 0.9,
            "yaw={yaw} travel={travel}"
        );
    }
}

#[test]
fn coaxial_angular_rotation_with_offset_upper_sphere_preserves_grounded_support() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let player = SpatialBodyId::LocalPlayer(Guid(1));
    let spheres = PhysicalSphereSet::new(
        Sphere {
            center: Vector3::new(0.0, 0.0, 0.3),
            radius: 0.3,
        },
        Some(Sphere {
            center: Vector3::new(0.4, 0.0, 1.0),
            radius: 0.3,
        }),
    )
    .unwrap();
    let definition = PhysicalBodyDefinition::grounded(spheres, GROUNDED_CONFIG).unwrap();
    let mut scene = SpatialScene::new();
    scene.register_body(SpatialBody::new(
        player,
        pose(Vector3::new(90.0, 96.0, 0.0)),
        now,
    ));
    scene
        .set_dynamic_physical_body(
            player,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();

    // Establish resting ground support on sphere 0.
    let settle = advance_body_contacts(
        &collision,
        &[scene.body(player).unwrap().clone()],
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |_, _| ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    let mut grounded_body = scene.body(player).unwrap().clone();
    settle[0].apply_physical_state(&mut grounded_body).unwrap();
    assert!(matches!(
        settle[0].ground,
        GroundState::Supported(support)
            if matches!(support.source, crate::spatial::SupportSource::World(_))
    ));

    // Rotating about +Z keeps sphere 0 fixed on the rotation axis while swinging the upper
    // sphere; grounded support must remain intact without clearing to Airborne.
    grounded_body.retained.omega = Vector3::new(0.0, 0.0, 12.0);
    let rotated = advance_body_contacts(
        &collision,
        &[grounded_body],
        Guid(0xda55_ffff),
        MOBILE_CONTACT_TICK_SECONDS,
        |_, _| ContactStepActuation::ballistic(Vector3::zero()),
    )
    .unwrap();
    let update = &rotated[0];
    assert!(matches!(
        update.ground,
        GroundState::Supported(support)
            if matches!(support.source, crate::spatial::SupportSource::World(_))
    ));
    assert_eq!(update.displacement, Vector3::zero());
    assert_ne!(update.rotation, Quaternion::identity());
    assert!(!update.motion.is_empty());
}

/// Separates loss of packet contact authority from loss of height evidence during ordinary travel.
/// Both scenarios end with sustained grounded, stationary authority as a recovery control.
fn recovery_interruption_scenario(moving_height: bool) -> bool {
    use crate::spatial::pose_reconciliation::recovery::RECOVERY_WINDOW_SECONDS;
    use holtburger_protocol::messages::{
        GameMessage, PositionPack, UpdatePositionData, UpdatePositionFlag,
    };

    let height = GROUNDED_CONFIG.step_down_height * 4.0;
    let mut collision = if moving_height {
        collision_with_polygons(HashMap::from([(
            0,
            CollisionPolygon {
                vertices: vec![
                    Vector3::new(88.0, 90.0, height),
                    Vector3::new(96.0, 90.0, height),
                    Vector3::new(96.0, 175.0, height),
                    Vector3::new(88.0, 175.0, height),
                ],
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: -height,
            },
        )]))
    } else {
        flat_collision_scene()
    };
    if !moving_height {
        let mut asset = flat_collision_asset(0);
        asset.static_geometry = LandblockColliders::new(
            vec![
                PlacedCollider::new(
                    polygon_wall_shape(),
                    LandblockPlacement {
                        origin: Vector3::new(92.0, 96.0, 1.0),
                        orientation: Quaternion::identity(),
                    },
                    ColliderScale::uniform(1.0).unwrap(),
                    StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
                )
                .unwrap(),
            ],
            Vec::new(),
        );
        collision.insert(asset).unwrap();
    }
    let now = Instant::now();
    let guid = Guid(1);
    let id = SpatialBodyId::Entity(guid);
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let start = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
    let mut authority = start;
    if moving_height {
        authority.coords.z += height;
    } else {
        authority.coords.x += 4.0;
    }
    let mut world = crate::WorldState::synthetic();
    world.add_entity(crate::entity::Entity::new(
        guid,
        "Remote recovery subject".to_owned(),
        start,
    ));
    world
        .scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut world.scene, &collision, id, now);
    let packet_ticks =
        (RECOVERY_WINDOW_SECONDS * 0.25 / MOBILE_CONTACT_TICK_SECONDS).round() as usize;
    let phase_ticks = packet_ticks * 40;
    let total_ticks =
        phase_ticks + (RECOVERY_WINDOW_SECONDS * 2.0 / MOBILE_CONTACT_TICK_SECONDS).ceil() as usize;
    let mut recovered_during_interruption = false;
    let mut recovery_times = Vec::new();
    for tick in 0..total_ticks {
        let interrupted = tick < phase_ticks;
        if tick % packet_ticks == 0 {
            let contact = moving_height || !interrupted || (tick / packet_ticks).is_multiple_of(2);
            world.handle_message(&GameMessage::UpdatePosition(Box::new(UpdatePositionData {
                guid,
                pos: PositionPack {
                    pos: authority,
                    position_sequence: (tick / packet_ticks + 1) as u16,
                    flags: if contact {
                        UpdatePositionFlag::HAS_CONTACT
                    } else {
                        UpdatePositionFlag::NONE
                    },
                    ..Default::default()
                },
            })));
            assert_eq!(
                world.scene.body(id).unwrap().authoritative_pose(),
                Some(authority)
            );
        }
        let displacement = if moving_height && interrupted {
            Vector3::new(0.0, MOBILE_CONTACT_TICK_SECONDS, 0.0)
        } else {
            Vector3::zero()
        };
        let result = world
            .scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        PhysicalReferenceInput::remote(
                            Some(RigidTransform {
                                translation: displacement,
                                rotation: Quaternion::identity(),
                            }),
                            start.rotation,
                        ),
                        true,
                    ))
                },
            )
            .unwrap();
        assert!(result.coverage_rejections.is_empty());
        let placed = result.outcomes.iter().any(|outcome| matches!(outcome, DynamicEntityBodyOutcome::RecoveredPlacement(body) if *body == id));
        if placed {
            recovered_during_interruption |= interrupted;
            recovery_times.push(tick as f32 * MOBILE_CONTACT_TICK_SECONDS);
        } else {
            assert_eq!(
                world.scene.body(id).unwrap().contact,
                ContactState::Grounded
            );
        }
        authority.coords = authority.coords + displacement;
    }
    let first_recovery = *recovery_times
        .first()
        .expect("eligible authority must recover");
    let expected_start = if moving_height {
        0.0
    } else {
        phase_ticks as f32 * MOBILE_CONTACT_TICK_SECONDS
    };
    assert!(
        (first_recovery - expected_start - RECOVERY_WINDOW_SECONDS).abs()
            <= MOBILE_CONTACT_TICK_SECONDS * 2.0,
        "recovery must use a full eligible simulation-time window: {first_recovery}s"
    );
    let final_pose = world.scene.body(id).unwrap().pose;
    assert!(
        final_pose.distance_to(&authority)
            <= crate::spatial::RETAIL_INTERPOLATION_TARGET_THRESHOLD_M
    );
    assert!((final_pose.coords.z - authority.coords.z).abs() < CONTACT_EPSILON);
    recovered_during_interruption
}

#[test]
fn intermittent_packet_contact_requires_a_new_sustained_recovery_window() {
    assert!(!recovery_interruption_scenario(false));
}

#[test]
fn moving_grounded_remote_recovers_wrong_height() {
    assert!(
        recovery_interruption_scenario(true),
        "height disagreement must recover while ordinary movement continues"
    );
}

#[test]
fn settled_non_contact_observation_recovers_across_wall_while_moving_does_not() {
    use crate::spatial::pose_reconciliation::recovery::RECOVERY_WINDOW_SECONDS;
    use holtburger_protocol::messages::{
        GameMessage, PositionPack, UpdatePositionData, UpdatePositionFlag,
    };

    let now = Instant::now();
    let mut collision = flat_collision_scene();
    let mut asset = flat_collision_asset(0);
    asset.static_geometry = LandblockColliders::new(
        vec![
            PlacedCollider::new(
                polygon_wall_shape(),
                LandblockPlacement {
                    origin: Vector3::new(92.0, 96.0, 1.0),
                    orientation: Quaternion::identity(),
                },
                ColliderScale::uniform(1.0).unwrap(),
                StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
            )
            .unwrap(),
        ],
        Vec::new(),
    );
    collision.insert(asset).unwrap();

    let guid = Guid(1);
    let id = SpatialBodyId::Entity(guid);
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let start = pose(Vector3::new(90.0, 96.0, primary.radius - primary.center.z));
    let mut authority = pose(Vector3::new(96.0, 96.0, start.coords.z));

    let mut world = crate::WorldState::synthetic();
    world.add_entity(crate::entity::Entity::new(
        guid,
        "Non-contact remote player".to_owned(),
        start,
    ));
    world
        .scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut world.scene, &collision, id, now);

    // Phase 1: While remote non-contact observations keep moving every 0.5s, recovery must not fire.
    let packet_ticks =
        (RECOVERY_WINDOW_SECONDS * 0.25 / MOBILE_CONTACT_TICK_SECONDS).round() as usize;
    let moving_ticks = packet_ticks * 8;
    let mut seq = 1u16;
    for tick in 0..moving_ticks {
        if tick % packet_ticks == 0 {
            authority.coords.x += 1.0;
            world.handle_message(&GameMessage::UpdatePosition(Box::new(UpdatePositionData {
                guid,
                pos: PositionPack {
                    pos: authority,
                    position_sequence: seq,
                    flags: UpdatePositionFlag::NONE,
                    ..Default::default()
                },
            })));
            seq += 1;
        }
        let result = world
            .scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(tick as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        PhysicalReferenceInput::remote(None, start.rotation),
                        true,
                    ))
                },
            )
            .unwrap();
        assert!(
            result.outcomes.iter().all(|o| !matches!(
                o,
                DynamicEntityBodyOutcome::RecoveredPlacement(body) if *body == id
            )),
            "moving non-contact observations must not trigger settled recovery at tick {tick}"
        );
    }

    // Phase 2: Once non-contact authority settles at a fixed clear spot, recovery fires after one window.
    let settle_ticks =
        (RECOVERY_WINDOW_SECONDS * 2.0 / MOBILE_CONTACT_TICK_SECONDS).ceil() as usize;
    let mut recovered_at = None;
    for tick in 0..settle_ticks {
        let elapsed = (moving_ticks + tick) as f32 * MOBILE_CONTACT_TICK_SECONDS;
        let result = world
            .scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(elapsed),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        PhysicalReferenceInput::remote(None, start.rotation),
                        true,
                    ))
                },
            )
            .unwrap();
        if result.outcomes.iter().any(|o| {
            matches!(
                o,
                DynamicEntityBodyOutcome::RecoveredPlacement(body) if *body == id
            )
        }) {
            recovered_at = Some((tick + 1) as f32 * MOBILE_CONTACT_TICK_SECONDS);
            break;
        }
    }
    let recovered_at = recovered_at.expect("settled non-contact observation must recover");
    assert!(
        recovered_at <= RECOVERY_WINDOW_SECONDS + MOBILE_CONTACT_TICK_SECONDS * 2.0,
        "settled non-contact recovery took {recovered_at}s"
    );
    assert!(
        world.scene.body(id).unwrap().pose.distance_to(&authority) < CONTACT_EPSILON,
        "recovered body must match settled non-contact authority"
    );
}

#[test]
fn authoritative_parked_tracks_floating_and_wall_poses_without_gravity_loop_and_unparks_when_clear()
{
    use crate::spatial::pose_reconciliation::recovery::RECOVERY_WINDOW_SECONDS;
    use holtburger_protocol::messages::{
        GameMessage, PositionPack, UpdatePositionData, UpdatePositionFlag,
    };

    let now = Instant::now();
    let collision = flat_collision_scene();
    let guid = Guid(7);
    let id = SpatialBodyId::Entity(guid);
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let ground_z = primary.radius - primary.center.z;
    let start = pose(Vector3::new(90.0, 96.0, ground_z));
    // Floating 4.4m above flat terrain (reproduces Scenario 5 balcony hover).
    let floating = pose(Vector3::new(94.0, 96.0, ground_z + 4.4));

    let mut world = crate::WorldState::synthetic();
    world.add_entity(crate::entity::Entity::new(
        guid,
        "Floating TUI player".to_owned(),
        start,
    ));
    world
        .scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut world.scene, &collision, id, now);

    // Deliver settled non-contact floating pose.
    world.handle_message(&GameMessage::UpdatePosition(Box::new(UpdatePositionData {
        guid,
        pos: PositionPack {
            pos: floating,
            position_sequence: 1,
            flags: UpdatePositionFlag::NONE,
            ..Default::default()
        },
    })));

    let ticks = (RECOVERY_WINDOW_SECONDS * 3.0 / MOBILE_CONTACT_TICK_SECONDS).ceil() as usize;
    let mut parked_tick = None;
    for tick in 0..ticks {
        let elapsed = tick as f32 * MOBILE_CONTACT_TICK_SECONDS;
        let result = world
            .scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(elapsed),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        PhysicalReferenceInput::remote(None, start.rotation),
                        true,
                    ))
                },
            )
            .unwrap();
        if result
            .outcomes
            .iter()
            .any(|o| matches!(o, DynamicEntityBodyOutcome::RecoveredPlacement(body) if *body == id))
        {
            assert!(
                parked_tick.is_none(),
                "floating parked body must not bounce-loop and recover repeatedly"
            );
            parked_tick = Some(tick);
        }
        if parked_tick.is_some() {
            let body = world.scene.body(id).unwrap();
            assert_eq!(
                dynamic_activity(&world.scene, id),
                DynamicBodyActivity::AuthoritativeParked
            );
            assert!(
                body.pose.distance_to(&floating) < CONTACT_EPSILON,
                "floating parked body must stay pinned at authoritative elevation without falling"
            );
        }
    }
    assert!(parked_tick.is_some(), "floating settled pose must park");

    // Subsequent non-contact observation while parked tracks pose directly and emits events.
    let floating_shifted = pose(Vector3::new(96.0, 96.0, ground_z + 4.4));
    let events = world.handle_message(&GameMessage::UpdatePosition(Box::new(UpdatePositionData {
        guid,
        pos: PositionPack {
            pos: floating_shifted,
            position_sequence: 2,
            flags: UpdatePositionFlag::NONE,
            ..Default::default()
        },
    })));
    assert!(events.iter().any(|e| matches!(
        e,
        crate::WorldEvent::RuntimeBodyChanged { body_id } if *body_id == id
    )));
    assert!(
        world
            .scene
            .body(id)
            .unwrap()
            .pose
            .distance_to(&floating_shifted)
            < CONTACT_EPSILON
    );
    assert_eq!(
        dynamic_activity(&world.scene, id),
        DynamicBodyActivity::AuthoritativeParked
    );

    // Moving onto clear ground slightly above terrain (within PHYSICAL_RETURN_START_THRESHOLD_M,
    // matching typical quantized/linear server arrival) automatically unparks back to Active.
    let clear_ground = pose(Vector3::new(98.0, 96.0, ground_z + 0.05));
    world.handle_message(&GameMessage::UpdatePosition(Box::new(UpdatePositionData {
        guid,
        pos: PositionPack {
            pos: clear_ground,
            position_sequence: 3,
            flags: UpdatePositionFlag::NONE,
            ..Default::default()
        },
    })));
    let unpark_tick = world
        .scene
        .advance_dynamic_entity_collection(
            &collision,
            MOBILE_CONTACT_TICK_SECONDS,
            now + Duration::from_secs_f32((ticks + 1) as f32 * MOBILE_CONTACT_TICK_SECONDS),
            |_| {
                Ok(PhysicalBodyInput::referenced(
                    PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                    PhysicalReferenceInput::remote(None, start.rotation),
                    true,
                ))
            },
        )
        .unwrap();
    assert!(unpark_tick.outcomes.iter().any(|o| {
        matches!(o, DynamicEntityBodyOutcome::RecoveredPlacement(body) if *body == id)
    }));
    assert_eq!(
        dynamic_activity(&world.scene, id),
        DynamicBodyActivity::Active
    );
    assert_eq!(
        world.scene.body(id).unwrap().sampling.mode,
        SpatialSampleMode::SimulatingVelocity
    );
    assert!(
        world
            .scene
            .body(id)
            .unwrap()
            .pose
            .distance_to(&clear_ground)
            < CONTACT_EPSILON
    );
}

#[test]
fn authoritative_parked_unparks_on_collision_revision_change_and_peer_departure() {
    use crate::spatial::pose_reconciliation::recovery::RECOVERY_WINDOW_SECONDS;
    use holtburger_protocol::messages::{
        GameMessage, PositionPack, UpdatePositionData, UpdatePositionFlag,
    };

    let now = Instant::now();
    let definition = grounded_definition();
    let primary = definition.spheres().primary();
    let ground_z = primary.radius - primary.center.z;
    let start = pose(Vector3::new(90.0, 96.0, ground_z));
    let obstacle_spot = pose(Vector3::new(94.0, 96.0, ground_z));

    // Scene with a static obstacle occupying `obstacle_spot`.
    let mut collision = flat_collision_scene();
    let mut blocked_asset = flat_collision_asset(0);
    blocked_asset.static_geometry = LandblockColliders::new(
        vec![
            PlacedCollider::new(
                polygon_wall_shape(),
                LandblockPlacement {
                    origin: Vector3::new(94.0, 96.0, 1.0),
                    orientation: Quaternion::identity(),
                },
                ColliderScale::uniform(1.0).unwrap(),
                StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
            )
            .unwrap(),
        ],
        Vec::new(),
    );
    collision.insert(blocked_asset).unwrap();
    let blocked_revision = collision.revision();

    let remote_guid = Guid(11);
    let remote_id = SpatialBodyId::Entity(remote_guid);
    let peer_guid = Guid(12);
    let peer_id = SpatialBodyId::LocalPlayer(peer_guid);

    let mut world = crate::WorldState::synthetic();
    world.add_entity(crate::entity::Entity::new(
        remote_guid,
        "Blocked Remote".to_owned(),
        start,
    ));
    world
        .scene
        .set_dynamic_physical_body(
            remote_id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    acquire_support(&mut world.scene, &collision, remote_id, now);

    // Park the remote inside the static obstacle.
    world.handle_message(&GameMessage::UpdatePosition(Box::new(UpdatePositionData {
        guid: remote_guid,
        pos: PositionPack {
            pos: obstacle_spot,
            position_sequence: 1,
            flags: UpdatePositionFlag::NONE,
            ..Default::default()
        },
    })));
    let ticks = (RECOVERY_WINDOW_SECONDS * 2.0 / MOBILE_CONTACT_TICK_SECONDS).ceil() as usize;
    for tick in 0..ticks {
        let _ = world
            .scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32((tick + 1) as f32 * MOBILE_CONTACT_TICK_SECONDS),
                |_| {
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        PhysicalReferenceInput::remote(None, start.rotation),
                        true,
                    ))
                },
            )
            .unwrap();
        if dynamic_activity(&world.scene, remote_id) == DynamicBodyActivity::AuthoritativeParked {
            break;
        }
    }
    assert_eq!(
        dynamic_activity(&world.scene, remote_id),
        DynamicBodyActivity::AuthoritativeParked
    );

    // Place a blocking peer right on top of the parked spot, then remove the static obstacle
    // (collision revision change). Remote must stay parked while the peer overlaps it.
    collision.insert(flat_collision_asset(0)).unwrap();
    assert_ne!(collision.revision(), blocked_revision);
    world.seed_local_player_entity(peer_guid, "Peer", obstacle_spot);
    world
        .scene
        .set_dynamic_physical_body(
            peer_id,
            Some(dynamic_definition(definition, false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();
    let tick_with_peer = world
        .scene
        .advance_dynamic_entity_collection(
            &collision,
            MOBILE_CONTACT_TICK_SECONDS,
            now + Duration::from_secs_f32((ticks + 2) as f32 * MOBILE_CONTACT_TICK_SECONDS),
            |body| {
                Ok(PhysicalBodyInput::referenced(
                    PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                    if body.id == peer_id {
                        PhysicalReferenceInput::body(None)
                    } else {
                        PhysicalReferenceInput::remote(None, start.rotation)
                    },
                    true,
                ))
            },
        )
        .unwrap();
    assert!(
        !tick_with_peer.outcomes.iter().any(|o| {
            matches!(o, DynamicEntityBodyOutcome::RecoveredPlacement(body) if *body == remote_id)
        }),
        "parked remote must not unpark into an overlapping blocking peer"
    );
    assert_eq!(
        dynamic_activity(&world.scene, remote_id),
        DynamicBodyActivity::AuthoritativeParked
    );

    // Now move the peer away via normal physical travel -> peer movement triggers unpark recheck!
    let mut moved_away = false;
    for step in 0..20 {
        let tick = world
            .scene
            .advance_dynamic_entity_collection(
                &collision,
                MOBILE_CONTACT_TICK_SECONDS,
                now + Duration::from_secs_f32(
                    (ticks + 3 + step) as f32 * MOBILE_CONTACT_TICK_SECONDS,
                ),
                |body| {
                    let offset = (body.id == peer_id).then_some(RigidTransform {
                        translation: Vector3::new(0.25, 0.0, 0.0),
                        rotation: Quaternion::identity(),
                    });
                    Ok(PhysicalBodyInput::referenced(
                        PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                        if body.id == peer_id {
                            PhysicalReferenceInput::body(offset)
                        } else {
                            PhysicalReferenceInput::remote(None, start.rotation)
                        },
                        true,
                    ))
                },
            )
            .unwrap();
        if tick.outcomes.iter().any(|o| {
            matches!(o, DynamicEntityBodyOutcome::RecoveredPlacement(body) if *body == remote_id)
        }) {
            moved_away = true;
            break;
        }
    }
    assert!(
        moved_away,
        "parked remote must unpark once peer clears the spot"
    );
    assert_eq!(
        dynamic_activity(&world.scene, remote_id),
        DynamicBodyActivity::Active
    );
}
