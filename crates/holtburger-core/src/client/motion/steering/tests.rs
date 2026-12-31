use super::*;
use holtburger_common::{Quaternion, Vector3};
use holtburger_world::entity::Entity;
use holtburger_world::motion::MotionContact;
use holtburger_world::spatial::ContactState;

fn world_with_player_and_target(player_x: f32, target_x: f32) -> (WorldState, Guid) {
    let mut world = WorldState::synthetic();
    let player_guid = Guid(0x5000_0001);
    let target_guid = Guid(0x7000_0002);
    let player = Entity::new(
        player_guid,
        "Player".into(),
        WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(player_x, 0.0, 0.0),
            rotation: Quaternion::from_heading(std::f32::consts::FRAC_PI_2),
        },
    );
    world.player.guid = player_guid;
    world.add_entity(player);

    let target = Entity::new(
        target_guid,
        "Target".into(),
        WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(target_x, 0.0, 0.0),
            rotation: Quaternion::identity(),
        },
    );
    world.add_entity(target);
    (world, target_guid)
}

#[test]
fn move_to_arrives_and_detects_stuck_under_physical_and_navigation_support() {
    let (mut world, _target) = world_with_player_and_target(0.0, 20.0);
    let now = Instant::now();
    let req = LocalSteeringRequest {
        goal: LocalSteeringGoal::MoveTo {
            destination: WorldPosition {
                landblock_id: Guid(0x0101_0001),
                coords: Vector3::new(10.0, 0.0, 0.0),
                rotation: Quaternion::identity(),
            },
            arrival_distance: 1.0,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 500,
        max_duration_ms: None,
    };

    for support in [
        DirectedMotionSupport::Physical(MotionContact::RequiresSupport(ContactState::Grounded)),
        DirectedMotionSupport::PositionOnly,
    ] {
        let mut runtime =
            LocalSteeringRuntime::start(1, ControlSource::Automation, req.clone(), now, &world)
                .unwrap();
        let step = runtime.advance(now, &world, MotionOrder::default(), support);
        assert!(matches!(step, LocalSteeringTick::Active { .. }));

        // Without pose progress past stuck_timeout_ms, reports Stuck.
        let stuck = runtime.advance(
            now + Duration::from_millis(600),
            &world,
            MotionOrder::default(),
            support,
        );
        assert_eq!(
            stuck,
            LocalSteeringTick::Finished {
                outcome: LocalNavigationOutcome::Stuck,
                stuck_detail: None,
            }
        );

        // Fresh runtime that moves within arrival_distance reports Arrived.
        let mut arriving =
            LocalSteeringRuntime::start(2, ControlSource::Automation, req.clone(), now, &world)
                .unwrap();
        let _ = world.set_local_player_runtime_pose(WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(9.5, 0.0, 0.0),
            rotation: Quaternion::from_heading(std::f32::consts::FRAC_PI_2),
        });
        let done = arriving.advance(
            now + Duration::from_millis(100),
            &world,
            MotionOrder::default(),
            support,
        );
        assert_eq!(
            done,
            LocalSteeringTick::Finished {
                outcome: LocalNavigationOutcome::Arrived,
                stuck_detail: None,
            }
        );
        // Reset player pose for next support loop iteration.
        let _ = world.set_local_player_runtime_pose(WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(0.0, 0.0, 0.0),
            rotation: Quaternion::from_heading(std::f32::consts::FRAC_PI_2),
        });
    }
}

#[test]
fn follow_settles_in_range_rearms_and_fails_on_target_despawn() {
    let (mut world, target) = world_with_player_and_target(0.0, 1.0);
    let now = Instant::now();
    let req = LocalSteeringRequest {
        goal: LocalSteeringGoal::Follow {
            target,
            follow_distance: 2.0,
            gait: Gait::Run,
        },
        stuck_timeout_ms: 1_000,
        max_duration_ms: None,
    };
    let mut runtime =
        LocalSteeringRuntime::start(7, ControlSource::Automation, req, now, &world).unwrap();

    // Already within follow_distance -> settles rather than finishing.
    let settled = runtime.advance(
        now,
        &world,
        MotionOrder::default(),
        DirectedMotionSupport::PositionOnly,
    );
    assert!(matches!(settled, LocalSteeringTick::Settled { .. }));
    assert!(runtime.status().settled);

    // Target moves far away -> re-arms Active steering.
    world.entities.get_mut(target).unwrap().position = WorldPosition {
        landblock_id: Guid(0x0101_0001),
        coords: Vector3::new(15.0, 0.0, 0.0),
        rotation: Quaternion::identity(),
    };
    let rearmed = runtime.advance(
        now + Duration::from_millis(100),
        &world,
        MotionOrder::default(),
        DirectedMotionSupport::PositionOnly,
    );
    assert!(matches!(rearmed, LocalSteeringTick::Active { .. }));
    assert!(!runtime.status().settled);

    // Despawn target -> TargetLost.
    world.remove_entity(target);
    let lost = runtime.advance(
        now + Duration::from_millis(200),
        &world,
        MotionOrder::default(),
        DirectedMotionSupport::PositionOnly,
    );
    assert_eq!(
        lost,
        LocalSteeringTick::Finished {
            outcome: LocalNavigationOutcome::TargetLost,
            stuck_detail: None,
        }
    );
}

#[test]
fn turn_in_place_progress_does_not_trip_linear_stuck_timer() {
    let (mut world, _target) = world_with_player_and_target(0.0, 20.0);
    // Face West (0 rad) while moving East (PI rad): forces a full 180-degree InitialTurn.
    let _ = world.set_local_player_runtime_pose(WorldPosition {
        landblock_id: Guid(0x0101_0001),
        coords: Vector3::new(0.0, 0.0, 0.0),
        rotation: Quaternion::from_heading(0.0),
    });
    let now = Instant::now();
    let req = LocalSteeringRequest {
        goal: LocalSteeringGoal::MoveTo {
            destination: WorldPosition {
                landblock_id: Guid(0x0101_0001),
                coords: Vector3::new(10.0, 0.0, 0.0),
                rotation: Quaternion::identity(),
            },
            arrival_distance: 1.0,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 500,
        max_duration_ms: None,
    };
    let mut runtime =
        LocalSteeringRuntime::start(9, ControlSource::Automation, req, now, &world).unwrap();

    // Advance past stuck_timeout_ms (900ms > 500ms) while turning in place with no translation.
    for step_idx in 1..=6 {
        let heading = (step_idx as f32) * 0.45;
        let _ = world.set_local_player_runtime_pose(WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(0.0, 0.0, 0.0),
            rotation: Quaternion::from_heading(heading),
        });
        let tick = runtime.advance(
            now + Duration::from_millis(step_idx * 150),
            &world,
            MotionOrder::default(),
            DirectedMotionSupport::PositionOnly,
        );
        assert!(
            matches!(tick, LocalSteeringTick::Active { .. }),
            "turn progress at step {step_idx} should stay Active, got {tick:?}"
        );
    }

    // Once facing East (PI rad), translation begins and gets a fresh stuck window.
    let _ = world.set_local_player_runtime_pose(WorldPosition {
        landblock_id: Guid(0x0101_0001),
        coords: Vector3::new(0.0, 0.0, 0.0),
        rotation: Quaternion::from_heading(std::f32::consts::PI),
    });
    let translating = runtime.advance(
        now + Duration::from_millis(1_050),
        &world,
        MotionOrder::default(),
        DirectedMotionSupport::PositionOnly,
    );
    assert!(matches!(
        translating,
        LocalSteeringTick::Active {
            travel: Some(_),
            ..
        }
    ));

    // Staying blocked past stuck_timeout_ms during translation still reports Stuck.
    let stuck = runtime.advance(
        now + Duration::from_millis(1_600),
        &world,
        MotionOrder::default(),
        DirectedMotionSupport::PositionOnly,
    );
    assert_eq!(
        stuck,
        LocalSteeringTick::Finished {
            outcome: LocalNavigationOutcome::Stuck,
            stuck_detail: None,
        }
    );
}

#[test]
fn outdoor_move_to_uses_horizontal_distance_for_range_progress_and_arrival() {
    let (mut world, _target) = world_with_player_and_target(0.0, 20.0);
    // Standing high on Mount Esper (z = 241.5m) facing East toward a target 300m away with z = 0.
    let _ = world.set_local_player_runtime_pose(WorldPosition {
        landblock_id: Guid(0x0101_0001),
        coords: Vector3::new(0.0, 0.0, 241.5),
        rotation: Quaternion::from_heading(std::f32::consts::FRAC_PI_2),
    });
    let destination = WorldPosition {
        landblock_id: Guid(0x0201_0001),
        coords: Vector3::new(108.0, 0.0, 0.0), // 192 + 108 = 300m horizontal; 3D = 385.1m > 384m
        rotation: Quaternion::identity(),
    };
    let req = LocalSteeringRequest {
        goal: LocalSteeringGoal::MoveTo {
            destination,
            arrival_distance: 1.0,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 500,
        max_duration_ms: None,
    };
    let now = Instant::now();
    let mut runtime = LocalSteeringRuntime::start(11, ControlSource::Automation, req, now, &world)
        .expect("300m horizontal outdoor goal should pass 384m cap despite 241.5m z delta");
    let active = runtime.advance(
        now,
        &world,
        MotionOrder::default(),
        DirectedMotionSupport::PositionOnly,
    );
    assert!(matches!(active, LocalSteeringTick::Active { .. }));

    // Climbing higher while moving closer horizontally still counts as progress (no false Stuck).
    let _ = world.set_local_player_runtime_pose(WorldPosition {
        landblock_id: Guid(0x0101_0001),
        coords: Vector3::new(5.0, 0.0, 250.0),
        rotation: Quaternion::from_heading(std::f32::consts::FRAC_PI_2),
    });
    let progressing = runtime.advance(
        now + Duration::from_millis(400),
        &world,
        MotionOrder::default(),
        DirectedMotionSupport::PositionOnly,
    );
    assert!(matches!(progressing, LocalSteeringTick::Active { .. }));

    // Reaching XY within arrival_distance arrives even while z differs by 245m.
    let _ = world.set_local_player_runtime_pose(WorldPosition {
        landblock_id: Guid(0x0201_0001),
        coords: Vector3::new(107.5, 0.0, 245.0),
        rotation: Quaternion::from_heading(std::f32::consts::FRAC_PI_2),
    });
    let arrived = runtime.advance(
        now + Duration::from_millis(800),
        &world,
        MotionOrder::default(),
        DirectedMotionSupport::PositionOnly,
    );
    assert_eq!(
        arrived,
        LocalSteeringTick::Finished {
            outcome: LocalNavigationOutcome::Arrived,
            stuck_detail: None,
        }
    );

    // Indoor MoveTo still preserves full 3D distance so multi-story rooms don't arrive early.
    let _ = world.set_local_player_runtime_pose(WorldPosition {
        landblock_id: Guid(0x0101_0100),
        coords: Vector3::new(10.0, 0.0, 0.0),
        rotation: Quaternion::from_heading(std::f32::consts::FRAC_PI_2),
    });
    let indoor_req = LocalSteeringRequest {
        goal: LocalSteeringGoal::MoveTo {
            destination: WorldPosition {
                landblock_id: Guid(0x0101_0100),
                coords: Vector3::new(10.0, 0.0, 6.0),
                rotation: Quaternion::identity(),
            },
            arrival_distance: 1.0,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 500,
        max_duration_ms: None,
    };
    let mut indoor =
        LocalSteeringRuntime::start(12, ControlSource::Automation, indoor_req, now, &world)
            .unwrap();
    let indoor_step = indoor.advance(
        now,
        &world,
        MotionOrder::default(),
        DirectedMotionSupport::PositionOnly,
    );
    assert!(matches!(indoor_step, LocalSteeringTick::Active { .. }));
}

#[test]
fn follow_path_advances_continuously_through_gentle_bends_and_pivots_on_sharp_corners() {
    let (mut world, _target) = world_with_player_and_target(0.0, 20.0);
    let landblock_id = Guid(0x0101_0001);
    let pos = |x: f32, y: f32| WorldPosition {
        landblock_id,
        coords: Vector3::new(x, y, 0.0),
        rotation: Quaternion::identity(),
    };
    let _ = world.set_local_player_runtime_pose(pos(0.0, 0.0));
    let now = Instant::now();

    // Validation rejects empty waypoint lists.
    let empty_req = LocalSteeringRequest {
        goal: LocalSteeringGoal::FollowPath {
            waypoints: Vec::new(),
            waypoint_radius: DEFAULT_PATH_WAYPOINT_RADIUS_M,
            arrival_distance: 1.0,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 1_000,
        max_duration_ms: None,
    };
    assert!(
        LocalSteeringRuntime::start(10, ControlSource::Automation, empty_req, now, &world).is_err()
    );

    let req = LocalSteeringRequest {
        goal: LocalSteeringGoal::FollowPath {
            waypoints: vec![pos(0.0, 10.0), pos(6.0, 20.0), pos(6.0, 8.0)],
            waypoint_radius: 1.2,
            arrival_distance: 1.0,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 1_000,
        max_duration_ms: None,
    };
    let mut runtime =
        LocalSteeringRuntime::start(11, ControlSource::Automation, req, now, &world).unwrap();
    assert_eq!(runtime.status().waypoint_index, Some(0));
    assert_eq!(runtime.status().waypoint_count, Some(3));

    let support = DirectedMotionSupport::PositionOnly;
    let first = runtime.advance(now, &world, MotionOrder::default(), support);
    assert!(matches!(first, LocalSteeringTick::Active { .. }));

    // Reach within waypoint_radius (1.2m) of waypoint 0 while facing North (+Y).
    // Waypoint 1 at (6, 20) is a ~29 deg bend (<= 60 deg), so the runner keeps forward travel
    // engaged instead of braking to pivot in place.
    let _ = world.set_local_player_runtime_pose(pos(0.0, 9.2));
    let gentle_bend = runtime.advance(
        now + Duration::from_millis(200),
        &world,
        MotionOrder::default(),
        support,
    );
    match gentle_bend {
        LocalSteeringTick::Active { travel, .. } => {
            assert!(
                travel.is_some(),
                "gentle bend (<= 35 deg) should transition directly into Moving without stopping"
            );
        }
        other => panic!("expected Active continuous turn on gentle bend, got {other:?}"),
    }
    assert_eq!(runtime.status().waypoint_index, Some(1));

    // Reach within OUTDOOR_SHARP_CORNER_RADIUS_M of waypoint 1 still facing roughly North.
    // Waypoint 2 at (6, 8) is a ~180 deg hairpin (> 35 deg), so the runner reaches the apex and
    // pivots cleanly in place before reversing.
    let _ =
        world.set_local_player_runtime_pose(pos(6.0, 20.0 - (OUTDOOR_SHARP_CORNER_RADIUS_M - 0.1)));
    let sharp_corner = runtime.advance(
        now + Duration::from_millis(400),
        &world,
        MotionOrder::default(),
        support,
    );
    match sharp_corner {
        LocalSteeringTick::Active { travel, .. } => {
            assert!(
                travel.is_none(),
                "sharp corner (> 35 deg) should pivot in place before resuming forward run"
            );
        }
        other => panic!("expected Active initial turn on sharp corner, got {other:?}"),
    }
    assert_eq!(runtime.status().waypoint_index, Some(2));

    // Reaching within arrival_distance of the final waypoint completes the path.
    let _ = world.set_local_player_runtime_pose(pos(6.0, 8.5));
    let finished = runtime.advance(
        now + Duration::from_millis(600),
        &world,
        MotionOrder::default(),
        support,
    );
    assert_eq!(
        finished,
        LocalSteeringTick::Finished {
            outcome: LocalNavigationOutcome::Arrived,
            stuck_detail: None,
        }
    );
}

#[test]
fn follow_path_advances_across_passthrough_plane_and_repivots_instead_of_orbiting() {
    let (mut world, _target) = world_with_player_and_target(0.0, 20.0);
    let landblock_id = Guid(0x0101_0001);
    let pos = |x: f32, y: f32, z: f32| WorldPosition {
        landblock_id,
        coords: Vector3::new(x, y, z),
        rotation: Quaternion::identity(),
    };
    let _ = world.set_local_player_runtime_pose(pos(0.0, 0.0, 0.0));
    let now = Instant::now();

    // Tight 0.7m waypointRadius (much smaller than ~3.3m running turn radius).
    let req = LocalSteeringRequest {
        goal: LocalSteeringGoal::FollowPath {
            waypoints: vec![pos(0.0, 10.0, 0.0), pos(3.0, 20.0, 0.0)],
            waypoint_radius: 0.7,
            arrival_distance: 0.7,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 1_000,
        max_duration_ms: None,
    };
    let mut runtime =
        LocalSteeringRuntime::start(21, ControlSource::Automation, req, now, &world).unwrap();
    let support = DirectedMotionSupport::PositionOnly;
    assert!(matches!(
        runtime.advance(now, &world, MotionOrder::default(), support),
        LocalSteeringTick::Active {
            travel: Some(_),
            ..
        }
    ));

    // Passing 0.85m laterally past waypoint 0 (outside 0.7m radius, inside corridor gate)
    // crosses the pass-through plane and advances smoothly onto waypoint 1 without braking.
    let _ = world.set_local_player_runtime_pose(pos(0.85, 10.05, 0.0));
    let passthrough = runtime.advance(
        now + Duration::from_millis(200),
        &world,
        MotionOrder::default(),
        support,
    );
    assert!(
        matches!(
            passthrough,
            LocalSteeringTick::Active {
                travel: Some(_),
                ..
            }
        ),
        "crossing pass-through plane within corridor gate should keep running: {passthrough:?}"
    );
    assert_eq!(runtime.status().waypoint_index, Some(1));

    // Overshooting the final waypoint while still in `Moving` (facing North, target now > 45 deg
    // behind/beside the runner) must brake into `InitialTurn` (`travel: None`) rather than orbit.
    let _ = world.set_local_player_runtime_pose(pos(4.0, 21.0, 0.0));
    let repivot = runtime.advance(
        now + Duration::from_millis(400),
        &world,
        MotionOrder::default(),
        support,
    );
    assert!(
        matches!(repivot, LocalSteeringTick::Active { travel: None, .. }),
        "overshooting final waypoint > 45 deg off-axis must re-pivot instead of orbiting: {repivot:?}"
    );

    // Multi-story guard: crossing XY plane 3m below an indoor waypoint must not skip it.
    let indoor_pos = |x: f32, y: f32, z: f32| WorldPosition {
        landblock_id: Guid(0x0101_0100),
        coords: Vector3::new(x, y, z),
        rotation: Quaternion::identity(),
    };
    assert!(!crossed_waypoint_plane(
        indoor_pos(0.0, 0.0, 0.0),
        indoor_pos(0.2, 10.2, 0.0),
        indoor_pos(0.0, 10.0, 3.0),
        0.7,
        true,
    ));
}

#[test]
fn mid_leg_anti_orbit_repivots_do_not_reset_stuck_timeout() {
    let (mut world, _target) = world_with_player_and_target(0.0, 10.0);
    let landblock_id = Guid(0x0101_0100);
    let pos = |x: f32, y: f32, yaw_rad: f32| WorldPosition {
        landblock_id,
        coords: Vector3::new(x, y, 0.0),
        rotation: Quaternion::from_axis_angle(Vector3::new(0.0, 0.0, 1.0), yaw_rad)
            .expect("unit Z axis"),
    };
    let _ = world.set_local_player_runtime_pose(pos(0.0, 0.0, 0.0));
    let now = Instant::now();

    let req = LocalSteeringRequest {
        goal: LocalSteeringGoal::MoveTo {
            destination: pos(0.0, 10.0, 0.0),
            arrival_distance: 0.7,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 1_000,
        max_duration_ms: Some(10_000),
    };
    let mut runtime =
        LocalSteeringRuntime::start(22, ControlSource::Automation, req, now, &world).unwrap();
    let support = DirectedMotionSupport::PositionOnly;

    // Make initial forward progress to y = 4.0 (distance = 6.0m) at t = 200ms.
    let _ = world.set_local_player_runtime_pose(pos(0.0, 4.0, 0.0));
    assert!(matches!(
        runtime.advance(
            now + Duration::from_millis(200),
            &world,
            MotionOrder::default(),
            support
        ),
        LocalSteeringTick::Active {
            travel: Some(_),
            ..
        }
    ));

    // Simulate edge-sliding along a drop ledge / diagonal wall at fixed distance ~6.0m while
    // oscillating yaw > 45 deg off-axis so `Moving -> InitialTurn` anti-orbit re-pivots fire
    // repeatedly. Without the re-pivot guard, each re-pivot would reset `last_progress_at` and
    // drag stuck detection out for many seconds.
    let mut stuck_at_ms = None;
    for step in 1..=25 {
        let elapsed_ms = 200 + step * 100;
        let yaw = if step % 2 == 1 { 1.1 } else { 0.05 };
        let _ = world.set_local_player_runtime_pose(pos(0.0, 4.0, yaw));
        let tick = runtime.advance(
            now + Duration::from_millis(elapsed_ms),
            &world,
            MotionOrder::default(),
            support,
        );
        if matches!(
            tick,
            LocalSteeringTick::Finished {
                outcome: LocalNavigationOutcome::Stuck,
                ..
            }
        ) {
            stuck_at_ms = Some(elapsed_ms);
            break;
        }
    }
    assert_eq!(
        stuck_at_ms,
        Some(1_200),
        "anti-orbit re-pivots without distance progress must trip Stuck right at stuck_timeout (200ms + 1000ms)"
    );
}

#[test]
fn hillside_crab_walk_creep_and_steep_sliding_trip_stuck_within_single_timeout() {
    let (mut world, _target) = world_with_player_and_target(0.0, 40.0);
    let landblock_id = Guid(0x0101_0001);
    let pos = |x: f32| WorldPosition {
        landblock_id,
        coords: Vector3::new(x, 0.0, 0.0),
        rotation: Quaternion::from_heading(std::f32::consts::FRAC_PI_2),
    };
    let now = Instant::now();
    let req = LocalSteeringRequest {
        goal: LocalSteeringGoal::MoveTo {
            destination: pos(40.0),
            arrival_distance: 1.0,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 3_000,
        max_duration_ms: Some(30_000),
    };

    // 1. Slow hillside/wall crab-walk creeping 0.10 m/s (< 0.35 m/s minimum closing speed) must
    //    trip Stuck cleanly at 1x stuck_timeout_ms instead of resetting every 1.5s for 25s.
    let _ = world.set_local_player_runtime_pose(pos(0.0));
    let mut runtime =
        LocalSteeringRuntime::start(23, ControlSource::Automation, req.clone(), now, &world)
            .unwrap();
    let grounded =
        DirectedMotionSupport::Physical(MotionContact::RequiresSupport(ContactState::Grounded));
    let _ = runtime.advance(now, &world, MotionOrder::default(), grounded);
    let mut stuck_at_ms = None;
    for step in 1..=50 {
        let elapsed_ms = step * 200;
        let _ = world.set_local_player_runtime_pose(pos(elapsed_ms as f32 * 0.0001));
        if matches!(
            runtime.advance(
                now + Duration::from_millis(elapsed_ms),
                &world,
                MotionOrder::default(),
                grounded
            ),
            LocalSteeringTick::Finished {
                outcome: LocalNavigationOutcome::Stuck,
                ..
            }
        ) {
            stuck_at_ms = Some(elapsed_ms);
            break;
        }
    }
    assert_eq!(
        stuck_at_ms,
        Some(3_000),
        "slow 0.10 m/s crab-walk must trip Stuck at 3000ms instead of resetting forever"
    );

    // 2. Sustained steep-slope sliding (`ContactState::Sliding`) must never reset the stuck timer
    //    even if sliding incidentally closes distance faster than the creep floor.
    let _ = world.set_local_player_runtime_pose(pos(0.0));
    let mut slide_runtime =
        LocalSteeringRuntime::start(24, ControlSource::Automation, req, now, &world).unwrap();
    let sliding =
        DirectedMotionSupport::Physical(MotionContact::RequiresSupport(ContactState::Sliding));
    let _ = slide_runtime.advance(now, &world, MotionOrder::default(), grounded);
    let mut slide_stuck_at_ms = None;
    for step in 1..=30 {
        let elapsed_ms = step * 200;
        let _ = world.set_local_player_runtime_pose(pos(elapsed_ms as f32 * 0.001));
        if matches!(
            slide_runtime.advance(
                now + Duration::from_millis(elapsed_ms),
                &world,
                MotionOrder::default(),
                sliding
            ),
            LocalSteeringTick::Finished {
                outcome: LocalNavigationOutcome::Stuck,
                ..
            }
        ) {
            slide_stuck_at_ms = Some(elapsed_ms);
            break;
        }
    }
    assert_eq!(
        slide_stuck_at_ms,
        Some(3_000),
        "sustained ContactState::Sliding must trip Stuck at 3000ms without resetting progress"
    );

    // 3. Oblique doorframe/wall grinding at 0.50 m/s (< STUCK_MIN_CLOSING_SPEED_RUN_MPS = 0.85 m/s)
    //    must also trip Stuck cleanly at 1x stuck_timeout_ms instead of resetting every cycle.
    let _ = world.set_local_player_runtime_pose(pos(0.0));
    let grind_req = LocalSteeringRequest {
        goal: LocalSteeringGoal::MoveTo {
            destination: pos(40.0),
            arrival_distance: 1.0,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 2_000,
        max_duration_ms: Some(30_000),
    };
    let mut grind_runtime =
        LocalSteeringRuntime::start(25, ControlSource::Automation, grind_req, now, &world).unwrap();
    let _ = grind_runtime.advance(now, &world, MotionOrder::default(), grounded);
    let mut grind_stuck_at_ms = None;
    for step in 1..=30 {
        let elapsed_ms = step * 200;
        let _ = world.set_local_player_runtime_pose(pos(elapsed_ms as f32 * 0.0005));
        if matches!(
            grind_runtime.advance(
                now + Duration::from_millis(elapsed_ms),
                &world,
                MotionOrder::default(),
                grounded
            ),
            LocalSteeringTick::Finished {
                outcome: LocalNavigationOutcome::Stuck,
                ..
            }
        ) {
            grind_stuck_at_ms = Some(elapsed_ms);
            break;
        }
    }
    assert_eq!(
        grind_stuck_at_ms,
        Some(2_000),
        "slow 0.50 m/s wall/doorframe grinding must trip Stuck in a single timeout window"
    );
}

#[test]
fn indoor_follow_path_tightens_sharp_corners_and_passthrough_corridor() {
    let (mut world, _target) = world_with_player_and_target(0.0, 10.0);
    let indoor_cell = Guid(0x01AE_01DC);
    let at = |x: f32, y: f32, rot: Quaternion| WorldPosition {
        landblock_id: indoor_cell,
        coords: Vector3::new(x, y, 0.0),
        rotation: rot,
    };
    let east_heading =
        at(0.0, 0.0, Quaternion::identity()).heading_to(&at(5.0, 0.0, Quaternion::identity()));
    let north_heading =
        at(5.0, 0.0, Quaternion::identity()).heading_to(&at(5.0, 5.0, Quaternion::identity()));
    let facing_east = Quaternion::from_heading(east_heading);
    let facing_north = Quaternion::from_heading(north_heading);
    let pos = |x: f32, y: f32| at(x, y, facing_east);
    let _ = world.set_local_player_runtime_pose(pos(0.0, 0.0));
    let now = Instant::now();

    // 90-degree indoor doorway turn at (5.0, 0.0) -> (5.0, 5.0), followed by a straight segment
    // to (5.0, 10.0), using default 1.2m waypoint_radius.
    let req = LocalSteeringRequest {
        goal: LocalSteeringGoal::FollowPath {
            waypoints: vec![pos(5.0, 0.0), pos(5.0, 5.0), pos(5.0, 10.0)],
            waypoint_radius: DEFAULT_PATH_WAYPOINT_RADIUS_M,
            arrival_distance: 0.7,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 2_000,
        max_duration_ms: None,
    };
    let mut runtime =
        LocalSteeringRuntime::start(30, ControlSource::Automation, req, now, &world).unwrap();
    let support = DirectedMotionSupport::PositionOnly;
    let _ = runtime.advance(now, &world, MotionOrder::default(), support);

    // At 1.0m and 0.6m before the 90-degree doorway apex, must NOT advance early and clip the jamb.
    for (ms, x) in [(200_u64, 4.0_f32), (300, 4.4)] {
        let _ = world.set_local_player_runtime_pose(pos(x, 0.0));
        let _ = runtime.advance(
            now + Duration::from_millis(ms),
            &world,
            MotionOrder::default(),
            support,
        );
        assert_eq!(
            runtime.status().waypoint_index,
            Some(0),
            "indoor 90-deg doorway turn must not cut corner at x={x}"
        );
    }

    // Even crossing the incoming plane slightly wide (y = -0.6m, x = 5.1m) must not plane-skip a
    // sharp (> 35 deg) indoor corner before reaching the apex.
    let _ = world.set_local_player_runtime_pose(pos(5.1, -0.6));
    let _ = runtime.advance(
        now + Duration::from_millis(350),
        &world,
        MotionOrder::default(),
        support,
    );
    assert_eq!(
        runtime.status().waypoint_index,
        Some(0),
        "sharp indoor corner must not early-skip via pass-through plane"
    );

    // Once within INDOOR_SHARP_CORNER_RADIUS_M (0.45m) of the 90-deg doorway apex, advances and
    // carves continuously via mouselook (`travel: Some`, `order.turn: None`) with brief Walk
    // modulation instead of braking to a 0.0 m/s dead stop.
    let _ = world.set_local_player_runtime_pose(pos(4.65, 0.0));
    let carve = runtime.advance(
        now + Duration::from_millis(400),
        &world,
        MotionOrder::default(),
        support,
    );
    let expected_sign = signed_heading_delta(east_heading, north_heading).signum();
    match carve {
        LocalSteeringTick::Active {
            order,
            travel: Some(_),
            facing_delta,
            ..
        } => {
            assert_eq!(
                order.forward.map(|(cmd, _)| cmd),
                Some(MotionCommand::WALK_FORWARD)
            );
            assert_eq!(order.turn, None);
            assert!(
                facing_delta * expected_sign > 0.0,
                "mouselook turn must steer toward outgoing North leg, got facing_delta={facing_delta}"
            );
        }
        other => {
            panic!(
                "arriving at 90-deg indoor doorway apex should carve continuously via mouselook, got {other:?}"
            )
        }
    }
    assert_eq!(runtime.status().waypoint_index, Some(1));

    // Straight indoor leg (0-deg bend at (5, 5) -> (5, 10)) keeps smooth running within 0.85m cap.
    let _ = world.set_local_player_runtime_pose(at(5.0, 4.3, facing_north));
    let straight = runtime.advance(
        now + Duration::from_millis(600),
        &world,
        MotionOrder::default(),
        support,
    );
    assert!(
        matches!(
            straight,
            LocalSteeringTick::Active {
                travel: Some(_),
                ..
            }
        ),
        "straight indoor waypoint within 0.85m should advance smoothly without braking: {straight:?}"
    );
    assert_eq!(runtime.status().waypoint_index, Some(2));

    // Indoor pass-through plane corridor stays tight (<= 0.95m), rejecting wide 1.5m lateral slips.
    assert!(!crossed_waypoint_plane(
        pos(0.0, 0.0),
        pos(5.1, 1.5),
        pos(5.0, 0.0),
        DEFAULT_PATH_WAYPOINT_RADIUS_M,
        true,
    ));
}

#[test]
fn follow_path_halts_immediately_for_newly_replicated_closed_door_without_waiting_stuck_timeout() {
    use holtburger_common::properties::{ObjectDescriptionFlag, PhysicsState};

    let (mut world, _target) = world_with_player_and_target(0.0, 10.0);
    let cell = Guid(0x015E_02AF);
    let facing_north = Quaternion::identity();
    let at = |x: f32, y: f32| WorldPosition {
        landblock_id: cell,
        coords: Vector3::new(x, y, 0.0),
        rotation: facing_north,
    };
    let _ = world.set_local_player_runtime_pose(at(0.0, 0.0));
    let now = Instant::now();

    let door_guid = Guid(0x7015_E052);
    let mut door = Entity::new(door_guid, "Door".into(), at(0.0, 8.0));
    door.flags = ObjectDescriptionFlag::STUCK | ObjectDescriptionFlag::DOOR;
    door.physics = holtburger_world::EntityPhysicsRuntimeState::reconciled(
        holtburger_world::resolve_effective_entity_physics_state(PhysicsState::empty()),
    );
    world.add_entity(door);

    let req = LocalSteeringRequest {
        goal: LocalSteeringGoal::FollowPath {
            waypoints: vec![at(0.0, 14.0)],
            waypoint_radius: DEFAULT_PATH_WAYPOINT_RADIUS_M,
            arrival_distance: 0.7,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 3_000,
        max_duration_ms: None,
    };
    let mut runtime =
        LocalSteeringRuntime::start(41, ControlSource::Automation, req, now, &world).unwrap();
    let support = DirectedMotionSupport::Physical(
        holtburger_world::motion::MotionContact::RequiresSupport(
            holtburger_world::spatial::ContactState::Grounded,
        ),
    );

    // 8m away from the closed door: keeps running normally.
    assert!(matches!(
        runtime.advance(now, &world, MotionOrder::default(), support),
        LocalSteeringTick::Active {
            travel: Some(_),
            ..
        }
    ));

    // Approaching within STEERING_DOOR_LOOKAHEAD_M (1.8m) of the door's blocking cylinder:
    // halts on the very next tick (50ms, well below 3000ms stuck_timeout_ms) with ClosedDoor.
    let _ = world.set_local_player_runtime_pose(at(0.0, 6.2));
    let blocked = runtime.advance(
        now + Duration::from_millis(50),
        &world,
        MotionOrder::default(),
        support,
    );
    match blocked {
        LocalSteeringTick::Finished {
            outcome: LocalNavigationOutcome::Stuck,
            stuck_detail: Some(detail),
        } => {
            assert_eq!(detail.reason, ForwardObstructionKind::ClosedDoor);
            assert_eq!(detail.blocking_entity, Some(door_guid));
            assert!(detail.normal.is_some_and(|n| n.y < -0.5));
        }
        other => panic!("expected immediate ClosedDoor Stuck halt, got {other:?}"),
    }

    // Reduced PositionOnly (TUI) steering does not collide with doors and passes straight through.
    let tui_req = LocalSteeringRequest {
        goal: LocalSteeringGoal::FollowPath {
            waypoints: vec![at(0.0, 12.0)],
            waypoint_radius: 1.0,
            arrival_distance: 0.7,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 3_000,
        max_duration_ms: None,
    };
    let mut tui_runtime =
        LocalSteeringRuntime::start(410, ControlSource::Automation, tui_req, now, &world).unwrap();
    assert!(matches!(
        tui_runtime.advance(
            now,
            &world,
            MotionOrder::default(),
            DirectedMotionSupport::PositionOnly,
        ),
        LocalSteeringTick::Active {
            travel: Some(_),
            ..
        }
    ));
    assert!(matches!(
        tui_runtime.advance(
            now + Duration::from_millis(50),
            &world,
            MotionOrder::default(),
            DirectedMotionSupport::PositionOnly,
        ),
        LocalSteeringTick::Active {
            travel: Some(_),
            ..
        }
    ));

    // PositionOnly void crossing extends the effective stuck timeout to VOID_STUCK_TIMEOUT so
    // crossing solid walls between dungeon rooms does not falsely abort at stuck_timeout_ms,
    // while infinite voids still abort cleanly once VOID_STUCK_TIMEOUT elapses.
    let mut void_runtime = LocalSteeringRuntime::start(
        411,
        ControlSource::Automation,
        LocalSteeringRequest {
            goal: LocalSteeringGoal::MoveTo {
                destination: at(0.0, 40.0),
                arrival_distance: 1.0,
                gait: Gait::Run,
                final_heading: None,
            },
            stuck_timeout_ms: 2_000,
            max_duration_ms: None,
        },
        now,
        &world,
    )
    .unwrap();
    assert!(matches!(
        void_runtime.advance_with_void(
            now,
            &world,
            MotionOrder::default(),
            DirectedMotionSupport::PositionOnly,
            true,
        ),
        LocalSteeringTick::Active {
            travel: Some(_),
            ..
        }
    ));
    // Still active past the normal 2s stuck timeout while traversing a void.
    assert!(matches!(
        void_runtime.advance_with_void(
            now + Duration::from_secs(5),
            &world,
            MotionOrder::default(),
            DirectedMotionSupport::PositionOnly,
            true,
        ),
        LocalSteeringTick::Active {
            travel: Some(_),
            ..
        }
    ));
    // Aborts cleanly once VOID_STUCK_TIMEOUT (15s) elapses without re-entering a valid cell.
    assert_eq!(
        void_runtime.advance_with_void(
            now + VOID_STUCK_TIMEOUT,
            &world,
            MotionOrder::default(),
            DirectedMotionSupport::PositionOnly,
            true,
        ),
        LocalSteeringTick::Finished {
            outcome: LocalNavigationOutcome::Stuck,
            stuck_detail: None,
        }
    );

    // Walking *up to* an approach waypoint 2.2m before the door must arrive cleanly without false
    // door interruption.
    let _ = world.set_local_player_runtime_pose(at(0.0, 5.5));
    let approach_req = LocalSteeringRequest {
        goal: LocalSteeringGoal::MoveTo {
            destination: at(0.0, 5.8),
            arrival_distance: 0.5,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 3_000,
        max_duration_ms: None,
    };
    let mut approach =
        LocalSteeringRuntime::start(42, ControlSource::Automation, approach_req, now, &world)
            .unwrap();
    assert_eq!(
        approach.advance(now, &world, MotionOrder::default(), support),
        LocalSteeringTick::Finished {
            outcome: LocalNavigationOutcome::Arrived,
            stuck_detail: None,
        }
    );

    // Opening the door (ETHEREAL) lets FollowPath pass cleanly through y = 8.0.
    world.entities.get_mut(door_guid).unwrap().physics =
        holtburger_world::EntityPhysicsRuntimeState::reconciled(
            holtburger_world::resolve_effective_entity_physics_state(PhysicsState::ETHEREAL),
        );
    let _ = world.set_local_player_runtime_pose(at(0.0, 6.2));
    let mut open_runtime = LocalSteeringRuntime::start(
        43,
        ControlSource::Automation,
        LocalSteeringRequest {
            goal: LocalSteeringGoal::FollowPath {
                waypoints: vec![at(0.0, 14.0)],
                waypoint_radius: DEFAULT_PATH_WAYPOINT_RADIUS_M,
                arrival_distance: 0.7,
                gait: Gait::Run,
                final_heading: None,
            },
            stuck_timeout_ms: 3_000,
            max_duration_ms: None,
        },
        now,
        &world,
    )
    .unwrap();
    assert!(matches!(
        open_runtime.advance(now, &world, MotionOrder::default(), support),
        LocalSteeringTick::Active {
            travel: Some(_),
            ..
        }
    ));
}

#[test]
fn follow_path_outdoor_sharp_bend_tightens_apex_and_disables_early_plane_skip() {
    let (mut world, _target) = world_with_player_and_target(0.0, 20.0);
    let landblock_id = Guid(0x7F90_0001);
    let at = |x: f32, y: f32, rot: Quaternion| WorldPosition {
        landblock_id,
        coords: Vector3::new(x, y, 0.0),
        rotation: rot,
    };
    let east_heading =
        at(0.0, 0.0, Quaternion::identity()).heading_to(&at(10.0, 0.0, Quaternion::identity()));
    let north_heading =
        at(10.0, 0.0, Quaternion::identity()).heading_to(&at(10.0, 10.0, Quaternion::identity()));
    let facing_east = Quaternion::from_heading(east_heading);
    let facing_north = Quaternion::from_heading(north_heading);
    let _ = world.set_local_player_runtime_pose(at(0.0, 0.0, facing_east));
    let now = Instant::now();

    // Wide 2.5m outdoor waypointRadius around a 90-deg detour apex at (10, 0) -> (10, 10) -> (10, 20).
    let req = LocalSteeringRequest {
        goal: LocalSteeringGoal::FollowPath {
            waypoints: vec![
                at(10.0, 0.0, facing_east),
                at(10.0, 10.0, facing_north),
                at(10.0, 20.0, facing_north),
            ],
            waypoint_radius: 2.5,
            arrival_distance: 1.0,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 2_000,
        max_duration_ms: None,
    };
    let mut runtime =
        LocalSteeringRuntime::start(50, ControlSource::Automation, req, now, &world).unwrap();
    let support = DirectedMotionSupport::PositionOnly;
    let _ = runtime.advance(now, &world, MotionOrder::default(), support);

    // Inside requested 2.5m radius but outside tightened OUTDOOR_SHARP_CORNER_RADIUS_M: must NOT
    // cut the 90-deg outdoor detour corner early, yet starts smoothly pre-turning within
    // `OUTDOOR_PRETURN_LEAD_M` at full Run.
    let expected_turn_sign = signed_heading_delta(east_heading, north_heading).signum();
    for (ms, x) in [
        (200_u64, 10.0 - 2.0),
        (300, 10.0 - (OUTDOOR_SHARP_CORNER_RADIUS_M + 0.25)),
    ] {
        let _ = world.set_local_player_runtime_pose(at(x, 0.0, facing_east));
        let preturn = runtime.advance(
            now + Duration::from_millis(ms),
            &world,
            MotionOrder::default(),
            support,
        );
        match preturn {
            LocalSteeringTick::Active {
                order,
                travel: Some(_),
                facing_delta,
                ..
            } => {
                assert_eq!(
                    order.forward.map(|(cmd, _)| cmd),
                    Some(MotionCommand::RUN_FORWARD),
                    "outdoor 90-deg pre-turn approach should keep full Run at x={x}"
                );
                assert_eq!(order.turn, None);
                assert!(
                    facing_delta * expected_turn_sign > 0.0,
                    "approaching 90-deg outdoor corner at x={x} should pre-turn toward North, got {facing_delta}"
                );
            }
            other => panic!("expected active pre-turn tick at x={x}, got {other:?}"),
        }
        assert_eq!(
            runtime.status().waypoint_index,
            Some(0),
            "sharp outdoor detour apex must not cut corner at x={x}"
        );
    }

    // Crossing the incoming plane 1.2m laterally off the 90-deg apex must not plane-skip early.
    let _ = world.set_local_player_runtime_pose(at(10.1, -1.2, facing_east));
    let _ = runtime.advance(
        now + Duration::from_millis(350),
        &world,
        MotionOrder::default(),
        support,
    );
    assert_eq!(
        runtime.status().waypoint_index,
        Some(0),
        "sharp outdoor corner must not early-skip via pass-through plane"
    );

    // Reaching within OUTDOOR_SHARP_CORNER_RADIUS_M advances cleanly and carves at full Run via
    // mouselook without braking to 0.0 m/s.
    let _ = world.set_local_player_runtime_pose(at(
        10.0 - (OUTDOOR_SHARP_CORNER_RADIUS_M - 0.1),
        0.0,
        facing_east,
    ));
    let carve = runtime.advance(
        now + Duration::from_millis(400),
        &world,
        MotionOrder::default(),
        support,
    );
    match carve {
        LocalSteeringTick::Active {
            order,
            travel: Some(_),
            facing_delta,
            ..
        } => {
            assert_eq!(
                order.forward.map(|(cmd, _)| cmd),
                Some(MotionCommand::RUN_FORWARD),
                "outdoor 90-deg perimeter turn should stay at full Run via mouselook"
            );
            assert_eq!(order.turn, None);
            assert!(facing_delta * expected_turn_sign > 0.0);
        }
        other => {
            panic!(
                "arriving at 90-deg outdoor apex should carve continuously via mouselook, got {other:?}"
            )
        }
    }
    assert_eq!(runtime.status().waypoint_index, Some(1));

    // Straight outdoor leg (0-deg bend at (10, 10) -> (10, 20)) keeps full 2.5m smooth rounding.
    let _ = world.set_local_player_runtime_pose(at(10.0, 8.0, facing_north));
    let straight = runtime.advance(
        now + Duration::from_millis(600),
        &world,
        MotionOrder::default(),
        support,
    );
    assert!(
        matches!(
            straight,
            LocalSteeringTick::Active {
                travel: Some(_),
                ..
            }
        ),
        "straight outdoor waypoint within requested 2.5m radius should advance smoothly: {straight:?}"
    );
    assert_eq!(runtime.status().waypoint_index, Some(2));
}

#[test]
fn indoor_straight_hallway_honors_requested_waypoint_radius_without_clamping() {
    let (mut world, _target) = world_with_player_and_target(0.0, 20.0);
    let cell = Guid(0x01D7_0273);
    let facing_north = Quaternion::identity();
    let at = |y: f32| WorldPosition {
        landblock_id: cell,
        coords: Vector3::new(0.0, y, 0.0),
        rotation: facing_north,
    };
    let now = Instant::now();
    let support = DirectedMotionSupport::PositionOnly;

    for requested_radius in [0.5_f32, 1.5, 3.0] {
        let _ = world.set_local_player_runtime_pose(at(0.0));
        let req = LocalSteeringRequest {
            goal: LocalSteeringGoal::FollowPath {
                waypoints: vec![at(10.0), at(20.0)],
                waypoint_radius: requested_radius,
                arrival_distance: 0.8,
                gait: Gait::Walk,
                final_heading: None,
            },
            stuck_timeout_ms: 2_000,
            max_duration_ms: None,
        };
        let mut runtime =
            LocalSteeringRuntime::start(60, ControlSource::Automation, req, now, &world).unwrap();
        let _ = runtime.advance(now, &world, MotionOrder::default(), support);

        // Just outside requested_radius: must stay on wp[0].
        let _ = world.set_local_player_runtime_pose(at(10.0 - (requested_radius + 0.15)));
        let _ = runtime.advance(
            now + Duration::from_millis(100),
            &world,
            MotionOrder::default(),
            support,
        );
        assert_eq!(
            runtime.status().waypoint_index,
            Some(0),
            "straight indoor hallway should not advance outside requested radius {requested_radius}"
        );

        // Just inside requested_radius (even for 1.5m and 3.0m!): must advance immediately.
        let _ = world.set_local_player_runtime_pose(at(10.0 - (requested_radius - 0.10)));
        let _ = runtime.advance(
            now + Duration::from_millis(200),
            &world,
            MotionOrder::default(),
            support,
        );
        assert_eq!(
            runtime.status().waypoint_index,
            Some(1),
            "straight indoor hallway must honor full requested radius {requested_radius}"
        );
    }
}

#[test]
fn indoor_winding_corridor_carves_moderate_bends_at_run_with_mouselook_and_preturn() {
    let (mut world, _target) = world_with_player_and_target(0.0, 20.0);
    let cell = Guid(0x01D7_0270);
    let at = |x: f32, y: f32, heading: f32| WorldPosition {
        landblock_id: cell,
        coords: Vector3::new(x, y, 0.0),
        rotation: Quaternion::from_heading(heading),
    };
    let wp0 = at(0.0, 10.0, 0.0);
    // +56 deg bend from North (+Y) toward NE, then straight ahead.
    let bend_rad = 56.0_f32.to_radians();
    let wp1 = at(bend_rad.sin() * 6.0, 10.0 + bend_rad.cos() * 6.0, 0.0);
    let wp2 = at(bend_rad.sin() * 14.0, 10.0 + bend_rad.cos() * 14.0, 0.0);
    let north = at(0.0, 0.0, 0.0).heading_to(&wp0);
    let outgoing_heading = wp0.heading_to(&wp1);
    let expected_turn_sign = signed_heading_delta(north, outgoing_heading).signum();

    let _ = world.set_local_player_runtime_pose(at(0.0, 0.0, north));
    let now = Instant::now();
    let support = DirectedMotionSupport::PositionOnly;
    let req = LocalSteeringRequest {
        goal: LocalSteeringGoal::FollowPath {
            waypoints: vec![wp0, wp1, wp2],
            waypoint_radius: 0.75,
            arrival_distance: 0.8,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: 2_500,
        max_duration_ms: None,
    };
    let mut runtime =
        LocalSteeringRuntime::start(61, ControlSource::Automation, req, now, &world).unwrap();

    // Far from the 56 deg corner (10m away): full run speed, zero yaw step.
    match runtime.advance(now, &world, MotionOrder::default(), support) {
        LocalSteeringTick::Active {
            order,
            travel: Some(_),
            facing_delta,
            ..
        } => {
            assert_eq!(
                order.forward.map(|(cmd, _)| cmd),
                Some(MotionCommand::RUN_FORWARD)
            );
            assert_eq!(order.turn, None);
            assert_eq!(facing_delta, 0.0);
        }
        other => panic!("expected active run tick far from corner, got {other:?}"),
    }

    // Approaching within `INDOOR_PRETURN_LEAD_M` (0.85m before 56 deg bend): stays at full Run
    // while pre-turning smoothly via mouselook toward the outgoing leg.
    let _ = world.set_local_player_runtime_pose(at(0.0, 9.15, north));
    match runtime.advance(
        now + Duration::from_millis(16),
        &world,
        MotionOrder::default(),
        support,
    ) {
        LocalSteeringTick::Active {
            order,
            wire_drive,
            travel: Some(_),
            facing_delta,
        } => {
            assert_eq!(
                order.forward.map(|(cmd, _)| cmd),
                Some(MotionCommand::RUN_FORWARD)
            );
            assert_eq!(order.turn, None);
            assert_eq!(wire_drive.map(|d| d.gait), Some(Gait::Run));
            assert!(
                facing_delta * expected_turn_sign > 0.0,
                "pre-turn lookahead should steer smoothly toward outgoing leg, got {facing_delta}"
            );
            assert!(
                facing_delta.abs() <= FOLLOW_PATH_MOUSELOOK_YAW_RATE_RAD_S * 0.02 + 1e-4,
                "mouselook step must stay capped at FOLLOW_PATH_MOUSELOOK_YAW_RATE_RAD_S * dt"
            );
        }
        other => panic!("expected pre-turning Run tick before 56 deg bend, got {other:?}"),
    }

    // Clipping slightly past wp0 onto the outgoing leg advances immediately onto wp1 and carves at
    // full Run with mouselook (no dead stop and no keyboard turn command).
    let past_x = bend_rad.sin() * 0.70;
    let past_y = 10.0 + bend_rad.cos() * 0.70;
    let _ = world.set_local_player_runtime_pose(at(past_x, past_y, north));
    match runtime.advance(
        now + Duration::from_millis(32),
        &world,
        MotionOrder::default(),
        support,
    ) {
        LocalSteeringTick::Active {
            order,
            travel: Some(_),
            facing_delta,
            ..
        } => {
            assert_eq!(runtime.status().waypoint_index, Some(1));
            assert_eq!(
                order.forward.map(|(cmd, _)| cmd),
                Some(MotionCommand::RUN_FORWARD)
            );
            assert_eq!(order.turn, None);
            assert!(facing_delta * expected_turn_sign > 0.0);
        }
        other => {
            panic!(
                "expected continuous Run mouselook carve after passing 56 deg corner, got {other:?}"
            )
        }
    }

    // Once aligned with outgoing leg heading, yaw delta settles back to 0 at full Run.
    let _ = world.set_local_player_runtime_pose(at(
        bend_rad.sin() * 2.0,
        10.0 + bend_rad.cos() * 2.0,
        outgoing_heading,
    ));
    match runtime.advance(
        now + Duration::from_millis(48),
        &world,
        MotionOrder::default(),
        support,
    ) {
        LocalSteeringTick::Active {
            order,
            travel: Some(_),
            facing_delta,
            ..
        } => {
            assert_eq!(
                order.forward.map(|(cmd, _)| cmd),
                Some(MotionCommand::RUN_FORWARD)
            );
            assert_eq!(facing_delta, 0.0);
        }
        other => panic!("expected aligned Run tick on outgoing leg, got {other:?}"),
    }
}

#[test]
fn follow_path_mouselook_completes_initial_and_final_turn_inside_small_residual_deadband() {
    let (mut world, _target) = world_with_player_and_target(0.0, 20.0);
    let cell = Guid(0x8A02_01CD);
    let wp_cell = Guid(0x8A02_01C2);
    let start_coords = Vector3::new(73.35, -60.81, 0.005);
    let wp0 = WorldPosition {
        landblock_id: wp_cell,
        coords: Vector3::new(63.75, -60.75, 0.0),
        rotation: Quaternion::identity(),
    };
    let wp1 = WorldPosition {
        landblock_id: wp_cell,
        coords: Vector3::new(59.25, -66.0, 0.0),
        rotation: Quaternion::identity(),
    };
    let start_pos = |heading: f32| WorldPosition {
        landblock_id: cell,
        coords: start_coords,
        rotation: Quaternion::from_heading(heading),
    };
    let target_heading = start_pos(0.0).heading_to(&wp0);
    let now = Instant::now();
    let support =
        DirectedMotionSupport::Physical(MotionContact::RequiresSupport(ContactState::Grounded));

    // Both sides of the `(3.49e-6, 1e-4]` sub-milliradian band must actively turn past
    // `progress.desired_heading` and enter `Moving` on the next tick instead of deadlocking.
    for offset in [-5.5e-5_f32, 5.0e-5_f32] {
        let mut pose = start_pos(target_heading + offset);
        let _ = world.set_local_player_runtime_pose(pose);
        let req = LocalSteeringRequest {
            goal: LocalSteeringGoal::FollowPath {
                waypoints: vec![wp0, wp1],
                waypoint_radius: 1.5,
                arrival_distance: 0.8,
                gait: Gait::Run,
                final_heading: None,
            },
            stuck_timeout_ms: 2_000,
            max_duration_ms: None,
        };
        let mut runtime =
            LocalSteeringRuntime::start(71, ControlSource::Automation, req, now, &world).unwrap();

        let step1 = runtime.advance(now, &world, MotionOrder::default(), support);
        let facing_delta = match step1 {
            LocalSteeringTick::Active {
                travel: None,
                facing_delta,
                ..
            } => {
                assert!(
                    facing_delta.abs() > offset.abs(),
                    "in-place turn inside small residual band must overshoot target (offset={offset}, facing_delta={facing_delta})"
                );
                facing_delta
            }
            other => panic!("expected InitialTurn Active tick for offset={offset}, got {other:?}"),
        };

        // Apply the emitted relative facing yaw through the same quaternion path as simulation.
        let yaw = Quaternion::from_axis_angle(Vector3::new(0.0, 0.0, 1.0), -facing_delta).unwrap();
        pose.rotation = pose.rotation.multiply(&yaw);
        let _ = world.set_local_player_runtime_pose(pose);

        let step2 = runtime.advance(
            now + Duration::from_millis(30),
            &world,
            MotionOrder::default(),
            support,
        );
        assert!(
            matches!(
                step2,
                LocalSteeringTick::Active {
                    travel: Some(_),
                    ..
                }
            ),
            "after applying mouselook yaw step, FollowPath must enter Moving for offset={offset}, got {step2:?}"
        );
    }

    // Mid-turn lateral pose drift must still finish against the latched `progress.desired_heading`
    // rather than stalling at a shifted live `heading_to(&waypoint)`.
    let mut drift_pose = start_pos(target_heading + 0.5);
    let _ = world.set_local_player_runtime_pose(drift_pose);
    let drift_req = LocalSteeringRequest {
        goal: LocalSteeringGoal::FollowPath {
            waypoints: vec![wp0, wp1],
            waypoint_radius: 1.5,
            arrival_distance: 0.8,
            gait: Gait::Run,
            final_heading: Some(1.2),
        },
        stuck_timeout_ms: 2_000,
        max_duration_ms: None,
    };
    let mut runtime =
        LocalSteeringRuntime::start(72, ControlSource::Automation, drift_req, now, &world).unwrap();
    let mut entered_moving = false;
    for tick in 0..20 {
        let t = now + Duration::from_millis(30 * tick);
        if tick == 1 {
            // Shift laterally so live `heading_to(&wp0)` moves short of the latched heading.
            drift_pose.coords.y -= 0.08;
            let _ = world.set_local_player_runtime_pose(drift_pose);
        }
        match runtime.advance(t, &world, MotionOrder::default(), support) {
            LocalSteeringTick::Active {
                travel: Some(_), ..
            } => {
                entered_moving = true;
                break;
            }
            LocalSteeringTick::Active {
                travel: None,
                facing_delta,
                ..
            } => {
                let yaw = Quaternion::from_axis_angle(Vector3::new(0.0, 0.0, 1.0), -facing_delta)
                    .unwrap();
                drift_pose.rotation = drift_pose.rotation.multiply(&yaw);
                let _ = world.set_local_player_runtime_pose(drift_pose);
            }
            other => panic!("unexpected tick during drifted InitialTurn: {other:?}"),
        }
    }
    assert!(
        entered_moving,
        "FollowPath must exit InitialTurn cleanly even after lateral drift"
    );

    // Advance through wp0 onto the final leg, then test FinalTurn from inside `(3.49e-6, 1e-4]`.
    let _ = world.set_local_player_runtime_pose(wp0);
    let _ = runtime.advance(
        now + Duration::from_millis(600),
        &world,
        MotionOrder::default(),
        support,
    );
    assert_eq!(runtime.status().waypoint_index, Some(1));
    let mut final_pose = WorldPosition {
        landblock_id: wp_cell,
        coords: wp1.coords,
        rotation: Quaternion::from_heading(1.2 - 5e-5),
    };
    let _ = world.set_local_player_runtime_pose(final_pose);
    let mut arrived = false;
    for tick in 21..26 {
        let t = now + Duration::from_millis(30 * tick);
        match runtime.advance(t, &world, MotionOrder::default(), support) {
            LocalSteeringTick::Finished {
                outcome: LocalNavigationOutcome::Arrived,
                ..
            } => {
                arrived = true;
                break;
            }
            LocalSteeringTick::Active { facing_delta, .. } => {
                let yaw = Quaternion::from_axis_angle(Vector3::new(0.0, 0.0, 1.0), -facing_delta)
                    .unwrap();
                final_pose.rotation = final_pose.rotation.multiply(&yaw);
                let _ = world.set_local_player_runtime_pose(final_pose);
            }
            other => panic!("unexpected tick during FinalTurn: {other:?}"),
        }
    }
    assert!(
        arrived,
        "FollowPath FinalTurn must settle cleanly from inside the sub-milliradian band"
    );
}

#[test]
fn indoor_staircase_entry_tightens_waypoint_clearance_even_on_gentle_bend() {
    let cell = Guid(0xa9b4_011e);
    let leg_start = WorldPosition {
        landblock_id: cell,
        coords: Vector3::new(0.0, 0.0, 0.0),
        rotation: Quaternion::identity(),
    };
    let stair_entry = WorldPosition {
        landblock_id: cell,
        coords: Vector3::new(1.0, 0.0, INDOOR_STAIR_CLAMP_MIN_DZ_M + 0.15),
        rotation: Quaternion::identity(),
    };
    // Gentle ~22-deg bend continuing up a staircase (`dz > INDOOR_STAIR_CLAMP_MIN_DZ_M`).
    let stair_mid = WorldPosition {
        landblock_id: cell,
        coords: Vector3::new(2.0, 0.4, 1.5),
        rotation: Quaternion::identity(),
    };
    let stair_clearance = intermediate_waypoint_clearance(
        leg_start,
        &[stair_entry, stair_mid],
        0,
        DEFAULT_PATH_WAYPOINT_RADIUS_M,
    );
    assert!(
        (stair_clearance.effective_radius - INDOOR_SHARP_CORNER_RADIUS_M).abs() < 1e-4,
        "sloping indoor stair waypoint must tighten to INDOOR_SHARP_CORNER_RADIUS_M, got {}",
        stair_clearance.effective_radius
    );

    // Flat approach into a sloping stair leg (only outgoing dz >= INDOOR_STAIR_CLAMP_MIN_DZ_M)
    // must also tighten to INDOOR_SHARP_CORNER_RADIUS_M.
    let flat_to_stair_entry = WorldPosition {
        coords: Vector3::new(1.0, 0.0, 0.0),
        ..stair_entry
    };
    let entry_clearance = intermediate_waypoint_clearance(
        leg_start,
        &[flat_to_stair_entry, stair_mid],
        0,
        DEFAULT_PATH_WAYPOINT_RADIUS_M,
    );
    assert!(
        (entry_clearance.effective_radius - INDOOR_SHARP_CORNER_RADIUS_M).abs() < 1e-4,
        "flat approach into sloping indoor stair leg must tighten to INDOOR_SHARP_CORNER_RADIUS_M, got {}",
        entry_clearance.effective_radius
    );

    // Same gentle ~22-deg bend on a flat indoor floor keeps the wider sagitta clearance.
    let flat_entry = WorldPosition {
        coords: Vector3::new(1.0, 0.0, 0.0),
        ..stair_entry
    };
    let flat_mid = WorldPosition {
        coords: Vector3::new(2.0, 0.4, 0.0),
        ..stair_mid
    };
    let flat_clearance = intermediate_waypoint_clearance(
        leg_start,
        &[flat_entry, flat_mid],
        0,
        DEFAULT_PATH_WAYPOINT_RADIUS_M,
    );
    assert!(
        (flat_clearance.effective_radius - DEFAULT_PATH_WAYPOINT_RADIUS_M).abs() < 1e-4,
        "flat indoor gentle bend should keep requested waypoint radius, got {}",
        flat_clearance.effective_radius
    );
}

#[test]
fn follow_path_start_preserves_nearby_doorway_threshold_waypoint() {
    // Reproduces Holtburg Scroll Shop doorway entry: runner stands 1.06m outside an open
    // exterior doorway (`wp[0]`, outdoor) followed by vestibule (`wp[1]`, indoor) and room
    // (`wp[2]`, indoor). `FollowPath::start` must NOT skip `wp[0]` even though it lies inside
    // `DEFAULT_PATH_WAYPOINT_RADIUS_M` (1.2m), and doorway clearance must clamp to
    // `INDOOR_SHARP_CORNER_RADIUS_M` (0.45m).
    let outdoor = Guid(0xa9b3_003c);
    let vestibule = Guid(0xa9b3_0104);
    let room = Guid(0xa9b3_0100);
    let start_pose = WorldPosition {
        landblock_id: outdoor,
        coords: Vector3::new(185.47, 83.26, 116.01),
        rotation: Quaternion::identity(),
    };
    let wp0 = WorldPosition {
        landblock_id: outdoor,
        coords: Vector3::new(184.68, 82.55, 116.0),
        rotation: Quaternion::identity(),
    };
    let wp1 = WorldPosition {
        landblock_id: vestibule,
        coords: Vector3::new(184.48, 82.95, 116.1),
        rotation: Quaternion::identity(),
    };
    let wp2 = WorldPosition {
        landblock_id: room,
        coords: Vector3::new(181.80, 84.92, 116.1),
        rotation: Quaternion::identity(),
    };

    let door_clearance = intermediate_waypoint_clearance(
        start_pose,
        &[wp0, wp1, wp2],
        0,
        DEFAULT_PATH_WAYPOINT_RADIUS_M,
    );
    assert!(
        (door_clearance.effective_radius - INDOOR_SHARP_CORNER_RADIUS_M).abs() < 1e-4
            && door_clearance.tight_indoor,
        "outdoor -> indoor doorway threshold must tighten to INDOOR_SHARP_CORNER_RADIUS_M, got {door_clearance:?}"
    );
    // Wide 1.2m lateral slip beside an outdoor doorway threshold must NOT trigger plane skip.
    assert!(!crossed_waypoint_plane(
        start_pose,
        WorldPosition {
            landblock_id: outdoor,
            coords: Vector3::new(184.5, 83.75, 116.0),
            rotation: Quaternion::identity(),
        },
        wp0,
        door_clearance.effective_radius,
        door_clearance.tight_indoor,
    ));

    let (mut world, _target) = world_with_player_and_target(0.0, 10.0);
    let _ = world.set_local_player_runtime_pose(start_pose);

    let request = LocalSteeringRequest {
        goal: LocalSteeringGoal::FollowPath {
            waypoints: vec![wp0, wp1, wp2],
            waypoint_radius: DEFAULT_PATH_WAYPOINT_RADIUS_M,
            arrival_distance: 1.0,
            gait: Gait::Run,
            final_heading: None,
        },
        stuck_timeout_ms: DEFAULT_STUCK_TIMEOUT_MS,
        max_duration_ms: None,
    };
    let runtime = LocalSteeringRuntime::start(
        1,
        ControlSource::Automation,
        request,
        Instant::now(),
        &world,
    )
    .expect("FollowPath start");
    assert_eq!(
        runtime.status().waypoint_index,
        Some(0),
        "FollowPath::start must preserve doorway threshold waypoint wp[0] rather than cutting into the jamb"
    );
}

#[test]
fn outdoor_hairpin_staircase_tightens_clearance_without_affecting_gentle_hills() {
    let outdoor = Guid(0xd599_0040);
    let at = |x: f32, y: f32, z: f32| WorldPosition {
        landblock_id: outdoor,
        coords: Vector3::new(x, y, z),
        rotation: Quaternion::identity(),
    };
    // Asheron's Castle exterior staircase hairpin: approach west to (169.8, 168.9, 374.45),
    // then hairpin ~150 deg east up the stairs to (171.0, 169.2, 375.7).
    let hairpin = intermediate_waypoint_clearance(
        at(170.7, 168.6, 374.1),
        &[at(169.8, 168.9, 374.45), at(171.0, 169.2, 375.7)],
        0,
        DEFAULT_PATH_WAYPOINT_RADIUS_M,
    );
    assert!(
        (hairpin.effective_radius - INDOOR_SHARP_CORNER_RADIUS_M).abs() < 1e-4
            && hairpin.tight_indoor,
        "outdoor hairpin onto rising staircase must tighten to INDOOR_SHARP_CORNER_RADIUS_M, got {hairpin:?}"
    );

    // Gentle straight-ish climb on an outdoor hillside keeps the full requested radius.
    let hill = intermediate_waypoint_clearance(
        at(10.0, 10.0, 0.0),
        &[at(15.0, 10.0, 1.5), at(20.0, 10.5, 3.0)],
        0,
        DEFAULT_PATH_WAYPOINT_RADIUS_M,
    );
    assert!(
        (hill.effective_radius - DEFAULT_PATH_WAYPOINT_RADIUS_M).abs() < 1e-4 && !hill.tight_indoor,
        "gentle outdoor hill climb should preserve full waypoint radius, got {hill:?}"
    );
}

fn start_follow_path(
    correlation_id: u64,
    waypoints: Vec<WorldPosition>,
    arrival_distance: f32,
    now: Instant,
    world: &WorldState,
) -> LocalSteeringRuntime {
    LocalSteeringRuntime::start(
        correlation_id,
        ControlSource::Automation,
        LocalSteeringRequest {
            goal: LocalSteeringGoal::FollowPath {
                waypoints,
                arrival_distance,
                waypoint_radius: DEFAULT_PATH_WAYPOINT_RADIUS_M,
                gait: Gait::Run,
                final_heading: None,
            },
            max_duration_ms: Some(10_000),
            stuck_timeout_ms: DEFAULT_STUCK_TIMEOUT_MS,
        },
        now,
        world,
    )
    .expect("start FollowPath")
}

#[test]
fn outdoor_follow_path_does_not_skip_ground_waypoint_from_elevated_staircase() {
    let (mut world, _target) = world_with_player_and_target(0.0, 20.0);
    let outdoor = Guid(0xd599_0040);
    let at = |x: f32, y: f32, z: f32| WorldPosition {
        landblock_id: outdoor,
        coords: Vector3::new(x, y, z),
        rotation: Quaternion::identity(),
    };
    let now = Instant::now();
    let support = DirectedMotionSupport::PositionOnly;

    let ground_wp = at(170.4, 168.6, 374.1);
    let under_stairs_door = at(175.6, 171.0, 374.0);
    let _ = world.set_local_player_runtime_pose(at(168.5, 168.3, 374.1));
    let mut runtime = start_follow_path(
        70,
        vec![ground_wp, under_stairs_door],
        DEFAULT_STEERING_ARRIVAL_DISTANCE_M,
        now,
        &world,
    );
    let _ = runtime.advance(now, &world, MotionOrder::default(), support);

    // Runner climbs 1.4m up an exterior staircase (`z = 375.5`) directly beside `ground_wp`
    // (`z = 374.1`, 0.58m away in XY). Must fail loudly as `Stuck` rather than advancing past
    // `ground_wp` onto the wrong vertical floor.
    let _ = world.set_local_player_runtime_pose(at(170.7, 169.1, 375.5));
    let elevated_tick = runtime.advance(
        now + Duration::from_millis(100),
        &world,
        MotionOrder::default(),
        support,
    );
    assert!(
        matches!(
            elevated_tick,
            LocalSteeringTick::Finished {
                outcome: LocalNavigationOutcome::Stuck,
                ..
            }
        ),
        "elevated runner reaching ground waypoint XY on wrong floor must fail as Stuck: {elevated_tick:?}"
    );
    assert_eq!(
        runtime.status().waypoint_index,
        Some(0),
        "elevated runner on exterior stairs must not skip ground-level waypoint underneath"
    );

    // Starting directly on the elevated stair above `ground_wp` must also keep `waypoint_index == 0`.
    let start_elevated = start_follow_path(
        73,
        vec![ground_wp, under_stairs_door],
        DEFAULT_STEERING_ARRIVAL_DISTANCE_M,
        now,
        &world,
    );
    assert_eq!(
        start_elevated.status().waypoint_index,
        Some(0),
        "starting FollowPath above waypoints[0] on a higher level must not skip waypoints[0]"
    );

    // On the same ground level (`z = 374.05`), the exact same XY position advances normally.
    let _ = world.set_local_player_runtime_pose(at(168.5, 168.3, 374.1));
    let mut ground_runtime = start_follow_path(
        72,
        vec![ground_wp, under_stairs_door],
        DEFAULT_STEERING_ARRIVAL_DISTANCE_M,
        now,
        &world,
    );
    let _ = ground_runtime.advance(now, &world, MotionOrder::default(), support);
    let _ = world.set_local_player_runtime_pose(at(170.7, 169.1, 374.05));
    let _ = ground_runtime.advance(
        now + Duration::from_millis(200),
        &world,
        MotionOrder::default(),
        support,
    );
    assert_eq!(
        ground_runtime.status().waypoint_index,
        Some(1),
        "ground-level runner within waypoint_radius should advance cleanly"
    );

    // Placeholder all-zero `coords.z == 0.0` outdoor paths still advance purely in 2D XY even on
    // high terrain (`z = 120.0`).
    let _ = world.set_local_player_runtime_pose(at(160.0, 168.6, 120.0));
    let mut placeholder_runtime = start_follow_path(
        71,
        vec![at(170.4, 168.6, 0.0), at(180.0, 168.6, 0.0)],
        DEFAULT_STEERING_ARRIVAL_DISTANCE_M,
        now,
        &world,
    );
    let _ = placeholder_runtime.advance(now, &world, MotionOrder::default(), support);
    let _ = world.set_local_player_runtime_pose(at(170.7, 169.1, 120.0));
    let _ = placeholder_runtime.advance(
        now + Duration::from_millis(100),
        &world,
        MotionOrder::default(),
        support,
    );
    assert_eq!(
        placeholder_runtime.status().waypoint_index,
        Some(1),
        "placeholder z=0.0 outdoor paths should still advance in 2D XY"
    );

    // A coastal 3D path containing a legitimate sea-level waypoint (`z = 0.0 -> z = 2.0`) must
    // still guard `z = 0.0` against an elevated runner (`z = 2.0` directly above it).
    let _ = world.set_local_player_runtime_pose(at(170.4, 168.6, 2.0));
    let coastal_runtime = start_follow_path(
        74,
        vec![at(170.4, 168.6, 0.0), at(180.0, 168.6, 2.0)],
        DEFAULT_STEERING_ARRIVAL_DISTANCE_M,
        now,
        &world,
    );
    assert_eq!(
        coastal_runtime.status().waypoint_index,
        Some(0),
        "sea-level z=0.0 waypoint inside a 3D coastal path must still enforce level matching"
    );
}

#[test]
fn outdoor_follow_path_steep_walkable_hill_arrives_within_arrival_distance() {
    let (mut world, _target) = world_with_player_and_target(0.0, 20.0);
    let outdoor = Guid(0xd599_0040);
    let at = |x: f32, y: f32, z: f32| WorldPosition {
        landblock_id: outdoor,
        coords: Vector3::new(x, y, z),
        rotation: Quaternion::identity(),
    };
    let now = Instant::now();
    let support = DirectedMotionSupport::PositionOnly;

    // 42-degree walkable hill (`tan(42 deg) ~ 0.90`): arriving at `dxy = 1.5m` short of the peak
    // carries `|dz| = 1.35m` (> `FOLLOW_PATH_LEVEL_MATCH_MAX_DZ_M = 1.1m`) and must arrive
    // cleanly rather than falsely reporting `Stuck`.
    let hill_peak = at(110.0, 100.0, 109.0);
    let _ = world.set_local_player_runtime_pose(at(100.0, 100.0, 100.0));
    let mut runtime = start_follow_path(75, vec![hill_peak], 1.6, now, &world);
    let _ = runtime.advance(now, &world, MotionOrder::default(), support);

    let _ = world.set_local_player_runtime_pose(at(108.5, 100.0, 107.65));
    let tick = runtime.advance(
        now + Duration::from_millis(100),
        &world,
        MotionOrder::default(),
        support,
    );
    assert!(
        matches!(
            tick,
            LocalSteeringTick::Finished {
                outcome: LocalNavigationOutcome::Arrived,
                ..
            }
        ),
        "steep walkable hill arrival within arrival_distance must succeed: {tick:?}"
    );
}
