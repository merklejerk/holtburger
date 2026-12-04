//! Bounded, non-atomic static separation settles buried or overlapping bodies over multiple ticks
//! without peer interaction or atomic rollback.

use super::*;
use crate::{IncrementalStaticSeparationOutcome, PhysicalCollisionExclusions};

fn register_no_peer_body(scene: &mut SpatialScene, id: SpatialBodyId, initial: WorldPosition) {
    scene.register_body(SpatialBody::new(id, initial, Instant::now()));
    scene
        .set_dynamic_physical_body(
            id,
            Some(dynamic_definition(grounded_definition(), false)),
            PhysicalCollisionFilter::ALL
                .with_exclusion(PhysicalCollisionExclusions::ENTITY_RESPONSE, true),
            None,
        )
        .unwrap();
}

#[test]
fn clear_pose_returns_clear_without_moving() {
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::LocalPlayer(Guid(1));
    let initial = pose(Vector3::new(90.0, 90.0, 1.0));
    register_no_peer_body(&mut scene, id, initial);

    let outcome = scene
        .step_incremental_static_separation(id, &collision, 0.2)
        .unwrap();
    assert_eq!(outcome, IncrementalStaticSeparationOutcome::Clear);
    assert_eq!(scene.body(id).unwrap().pose, initial);
}

#[test]
fn deeply_buried_below_terrain_lifts_incrementally_across_ticks() {
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::LocalPlayer(Guid(1));
    let initial = pose(Vector3::new(90.0, 90.0, -0.75));
    register_no_peer_body(&mut scene, id, initial);

    let max_step = 0.2;
    let mut steps = 0;
    let mut prev_z = initial.coords.z;
    loop {
        let outcome = scene
            .step_incremental_static_separation(id, &collision, max_step)
            .unwrap();
        match outcome {
            IncrementalStaticSeparationOutcome::Advanced { pose, .. } => {
                steps += 1;
                let dz = pose.coords.z - prev_z;
                assert!(dz > 0.0 && dz <= max_step + 1e-4, "unexpected lift dz={dz}");
                prev_z = pose.coords.z;
                assert!(steps <= 10, "terrain lift failed to converge");
            }
            IncrementalStaticSeparationOutcome::Clear => break,
            IncrementalStaticSeparationOutcome::Stalled => panic!("unexpected terrain lift stall"),
        }
    }
    assert!(
        steps >= 3,
        "expected multiple bounded lift steps, got {steps}"
    );
    assert!(
        scene.body(id).unwrap().pose.coords.z >= -CONTACT_EPSILON,
        "final z should clear flat z=0 terrain: {}",
        scene.body(id).unwrap().pose.coords.z
    );
}

#[test]
fn embedded_in_static_wall_separates_over_multiple_ticks_and_ignores_peers() {
    let normal = Vector3::new(0.0, 1.0, 0.0);
    let wall = CollisionPolygon {
        d: -96.0,
        normal,
        vertices: vec![
            Vector3::new(86.0, 96.0, 4.0),
            Vector3::new(94.0, 96.0, 4.0),
            Vector3::new(94.0, 96.0, 0.0),
            Vector3::new(86.0, 96.0, 0.0),
        ],
    };
    let collision = collision_with_polygons(HashMap::from([(0, wall)]));
    let sphere = grounded_definition().spheres().primary();
    let id = SpatialBodyId::LocalPlayer(Guid(1));
    let peer = SpatialBodyId::Entity(Guid(2));
    let initial = pose(Vector3::new(
        90.0,
        96.0 + sphere.radius * 0.2,
        sphere.radius - sphere.center.z,
    ));

    let mut scene = SpatialScene::new();
    register_no_peer_body(&mut scene, id, initial);
    // Place an overlapping mobile peer directly on top of the player; static separation must ignore it.
    scene.register_body(SpatialBody::new(peer, initial, Instant::now()));
    scene
        .set_dynamic_physical_body(
            peer,
            Some(dynamic_definition(grounded_definition(), false)),
            PhysicalCollisionFilter::ALL,
            None,
        )
        .unwrap();

    let max_step = 0.08;
    let mut steps = 0;
    let mut prev_y = initial.coords.y;
    loop {
        let outcome = scene
            .step_incremental_static_separation(id, &collision, max_step)
            .unwrap();
        match outcome {
            IncrementalStaticSeparationOutcome::Advanced { pose, .. } => {
                steps += 1;
                let dy = pose.coords.y - prev_y;
                assert!(
                    dy > 0.0 && dy <= max_step + 1e-4,
                    "unexpected wall push dy={dy}"
                );
                prev_y = pose.coords.y;
                assert!(steps <= 20, "wall separation failed to converge");
            }
            IncrementalStaticSeparationOutcome::Clear => break,
            IncrementalStaticSeparationOutcome::Stalled => {
                panic!("unexpected wall separation stall")
            }
        }
    }
    assert!(steps >= 2, "expected multiple bounded steps, got {steps}");
    assert!(
        scene.body(id).unwrap().pose.coords.y >= 96.0 + sphere.radius - CONTACT_EPSILON * 2.0,
        "final y should clear wall: {}",
        scene.body(id).unwrap().pose.coords.y
    );
}

#[test]
fn missing_scene_coverage_stalls_cleanly_without_error() {
    let empty_collision = CollisionScene::new();
    let mut scene = SpatialScene::new();
    let id = SpatialBodyId::LocalPlayer(Guid(1));
    let initial = pose(Vector3::new(90.0, 90.0, 0.0));
    register_no_peer_body(&mut scene, id, initial);

    let outcome = scene
        .step_incremental_static_separation(id, &empty_collision, 0.2)
        .unwrap();
    assert_eq!(outcome, IncrementalStaticSeparationOutcome::Stalled);
    assert_eq!(scene.body(id).unwrap().pose, initial);
}

#[test]
fn excluded_body_is_skipped_while_other_bodies_still_advance() {
    let now = Instant::now();
    let collision = flat_collision_scene();
    let mut scene = SpatialScene::new();
    let local = SpatialBodyId::LocalPlayer(Guid(1));
    let remote = SpatialBodyId::Entity(Guid(2));
    let high_local = pose(Vector3::new(90.0, 90.0, 5.0));
    let high_remote = pose(Vector3::new(94.0, 90.0, 5.0));
    register_no_peer_body(&mut scene, local, high_local);
    register_no_peer_body(&mut scene, remote, high_remote);

    scene
        .advance_dynamic_entity_collection_except(
            &collision,
            MOBILE_CONTACT_TICK_SECONDS,
            now,
            Some(local),
            |_| {
                Ok(PhysicalBodyInput::autonomous(
                    PhysicalBodyActuation::Grounded(GroundedBodyActuation::coast()),
                ))
            },
        )
        .unwrap();

    // Excluded local body stays frozen at z=5 while remote body falls under gravity.
    assert_eq!(scene.body(local).unwrap().pose, high_local);
    assert!(scene.body(remote).unwrap().pose.coords.z < high_remote.coords.z);
}
