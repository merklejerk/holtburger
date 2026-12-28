use crate::SimulationSceneSnapshot;
use crate::client::character_jump::{
    CharacterJumpReadiness, CharacterJumpRejection, ResolvedJump, resolve_character_jump,
};
use crate::client::character_kinematics::retail_jump_kinematics;
use crate::client::movement::{LocalNavigationInput, MovementSystem, PendingJumpAttempt};
use crate::client::movement_types::ClientMovementPolicy;
use crate::client::types::{
    ClientCharacterMotionFeedback, ClientCharacterMotionOutcome, ClientCharacterMotionRejection,
};
use crate::client::{
    PreciseJumpTransactionFeedback, PreciseJumpTransactionOutcome, PreciseJumpTransactionRejection,
};
use anyhow::{Context, Result};
use holtburger_common::Quaternion;
use holtburger_common::position::WorldPosition;
use holtburger_common::{Guid, RigidTransform, Vector3};
use holtburger_protocol::messages::*;
use holtburger_world::entity::EntityMotionDirective;
use holtburger_world::motion::{
    LocomotionPresentationSource, ServerDirectedMotionState, begin_server_directed_motion,
};
use holtburger_world::state::SelfJumpCapabilities;
use holtburger_world::{
    AuthoredBodyMotionTick, BodyProjectionResolver, ContactState, DynamicBodyKinematics,
    GroundedBodyActuation, GroundedLaunch, PhysicalBodyActuation, PhysicalBodyDefinition,
    PhysicalBodyState, SolveBodyInput, SpatialBodyId, WorldEvent, WorldState,
    admit_physical_duration,
};
use holtburger_world::{PlacedMotionPath, SpatialBody, SpatialMembership};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const AUTO_MOVE_DISTANCE_LIMIT: f32 = 500.0;
const ACTIVE_SOLVE_RADIUS_M: f32 = 96.0;

/// One fixed-tick client simulation product, including an optional committed local jump.
#[derive(Debug)]
pub(in crate::client) struct ClientSimulationTick {
    /// World mutations emitted by ordinary physical and pose-only advancement.
    pub events: Vec<WorldEvent>,
    /// A relative manual turn changed accepted facing and requires immediate position publication.
    pub relative_facing_changed: bool,
    /// Committed local collision scripts consumed by core's common entity-cue dispatcher.
    pub collision_script_cues: Vec<crate::ClientDynamicScriptCue>,
    /// Explicit placement consequences consumed by dynamic publication.
    pub body_motions: HashMap<Guid, ClientBodyMotion>,
    /// Jump packet facts present only after the local physical launch committed.
    pub committed_jump: Option<CommittedPlayerJump>,
    /// Release outcome emitted only after the physical transaction accepts or rejects it.
    pub character_motion_feedback: Option<ClientCharacterMotionFeedback>,
    /// Precise-jump result emitted only after the shared physical launch transaction resolves.
    pub precise_jump_feedback: Option<PreciseJumpTransactionFeedback>,
}

/// Placement provenance retained until publication; physical motion always carries its route.
#[derive(Debug)]
pub(in crate::client) enum ClientBodyMotion {
    /// Accepted physical geometry, including intermediate placement boundaries.
    Physical {
        previous_pose: WorldPosition,
        path: PlacedMotionPath,
    },
    /// Endpoint projection without a fully traversed physical path.
    PoseOnly {
        previous_pose: WorldPosition,
        previous_membership: SpatialMembership,
    },
    /// Discontinuous placement, with no interpolated transit.
    CorrectionSnap {
        previous_pose: WorldPosition,
        previous_membership: SpatialMembership,
    },
}

/// Maximum incremental static separation speed (m/s) for idle TUI settling, keeping
/// per-tick position reports smooth and ACE-friendly.
const TUI_IDLE_SEPARATION_SPEED_MPS: f32 = 4.0;

/// Mutually exclusive local-player participation modes for one physical collection tick.
enum LocalPlayerPhysicalMode {
    /// Local player is driven externally this tick (TUI active navigation, incremental separation,
    /// or stalled/unprepared idle state).
    Excluded,
    /// TUI idle gravity coasting: no launch or sticky pursuit; yaw-only rotation still applies.
    NavigationIdleCoast {
        /// Optional authored yaw-only transform (zero translation).
        yaw_offset: Option<RigidTransform>,
        /// Relative manual yaw composed with the idle coast tick.
        facing_rotation: Option<Quaternion>,
    },
    /// Standard physical local-player simulation (`ClientMovementPolicy::Physical`).
    Physical {
        /// Selected authored root motion, independent from controller-owned velocity.
        authored_offset: Option<RigidTransform>,
        /// Relative manual yaw composed with the physical reference after choosing linear input.
        facing_rotation: Option<Quaternion>,
        /// One-shot resolved grounded release, never replayed on later intervals.
        launch: Option<GroundedLaunch>,
    },
}

impl LocalPlayerPhysicalMode {
    const fn is_excluded(&self) -> bool {
        matches!(self, Self::Excluded)
    }

    const fn allows_sticky_pursuit(&self) -> bool {
        matches!(self, Self::Physical { launch: None, .. })
    }

    fn launch(&self) -> Option<GroundedLaunch> {
        match self {
            Self::Physical { launch, .. } => *launch,
            Self::Excluded | Self::NavigationIdleCoast { .. } => None,
        }
    }

    fn authored_offset(&self) -> Option<RigidTransform> {
        match self {
            Self::Physical {
                authored_offset, ..
            } => *authored_offset,
            Self::NavigationIdleCoast { yaw_offset, .. } => *yaw_offset,
            Self::Excluded => None,
        }
    }

    fn facing_rotation(&self) -> Option<Quaternion> {
        match self {
            Self::Physical {
                facing_rotation, ..
            }
            | Self::NavigationIdleCoast {
                facing_rotation, ..
            } => *facing_rotation,
            Self::Excluded => None,
        }
    }
}

/// Complete per-tick ownership decision for TUI's `ClientMovementPolicy::Navigation` local player.
struct NavigationLocalTickPlan {
    /// How `tick_physical_entities` treats `SpatialBodyId::LocalPlayer`.
    physical_mode: LocalPlayerPhysicalMode,
    /// Whether `movement.advance_navigation` should run after `tick_physical_entities`.
    run_navigation_step: bool,
    /// Immediate world events produced by an incremental static separation or yaw step.
    events: Vec<WorldEvent>,
    /// Pre-step motion record produced by an incremental static separation or yaw step.
    motion: Option<ClientBodyMotion>,
}

/// Physical advancement and its immediate client consequences.
struct PhysicalSimulationTick {
    /// World changes emitted after scene publication.
    events: Vec<WorldEvent>,
    /// Generation-bound default scripts resolved from the scene's committed callback starts.
    collision_script_cues: Vec<crate::ClientDynamicScriptCue>,
    /// Complete per-entity placement consequences.
    body_motions: HashMap<Guid, ClientBodyMotion>,
    /// Whether the local pending launch was accepted.
    jump_committed: bool,
}

/// Release facts retained across the local-physics-to-network transaction boundary.
#[derive(Debug)]
pub(in crate::client) struct CommittedPlayerJump {
    /// One resolution whose world velocity drove physics and whose local velocity drives the wire.
    pub resolved: ResolvedJump,
    /// Exact pre-integration release position used by retail `JumpPack`.
    pub position: WorldPosition,
    pub instance_sequence: u16,
    pub server_control_sequence: u16,
    pub teleport_sequence: u16,
    pub force_position_sequence: u16,
}

struct PreparedPlayerJump {
    sequence: crate::client::character_motion::CharacterMotionSequence,
    committed: CommittedPlayerJump,
    launch: GroundedLaunch,
}

struct PreparedPrecisePlayerJump {
    sequence: crate::client::PreciseJumpActionSequence,
    committed: CommittedPlayerJump,
}

/// Pose-only projection inputs retained for diagnostic and remote dead-reckoning consumers.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::client) struct ClientProjectionRequest {
    pub bodies: Vec<SolveBodyInput>,
}

#[cfg(test)]
pub(in crate::client) fn tick(
    now: Instant,
    dt: Duration,
    world: &mut WorldState,
    movement: &mut MovementSystem,
    collision: Option<&SimulationSceneSnapshot>,
) -> Result<ClientSimulationTick> {
    tick_with_precise_jump(now, dt, world, movement, collision, None)
}

pub(in crate::client) fn tick_with_precise_jump(
    now: Instant,
    dt: Duration,
    world: &mut WorldState,
    movement: &mut MovementSystem,
    collision: Option<&SimulationSceneSnapshot>,
    precise_jump: Option<crate::client::precise_jump_runtime::PreparedPreciseJumpCommit>,
) -> Result<ClientSimulationTick> {
    // Admit time before advancing authored cursors or applying their one-shot physics
    // effects. Discarded catch-up must not become input for a shorter physical solve.
    let dt = admit_physical_duration(dt);
    if dt.is_zero() {
        return Ok(ClientSimulationTick {
            events: Vec::new(),
            collision_script_cues: Vec::new(),
            body_motions: HashMap::new(),
            relative_facing_changed: false,
            committed_jump: None,
            character_motion_feedback: None,
            precise_jump_feedback: None,
        });
    }

    world.retain_locomotion(collision.is_some());

    // Authored playback advances once per tick, before any basis is read from it. A held local
    // drive advances its world-owned cursor explicitly below; excluding it here prevents that
    // same cursor from first advancing from a stale authoritative snapshot.
    let local_guid = world.player.guid;
    // Authoritative death retires manual playback priority. The world advances its animation
    // while the existing death projection rules suppress physical root actuation.
    let local_dead = world.player_is_dead();
    let excluded = (!local_dead
        && (movement.drives_local_authored_playback_this_tick()
            || world.has_authored_motion_actions(local_guid)
            || world.has_local_authored_motion(local_guid)
            || world.has_manual_locomotion(local_guid)
            || world.has_pending_motion_gesture(local_guid)))
    .then_some(local_guid)
    .filter(|guid| !guid.is_null());
    let mut authored_ticks = world.advance_authored_motion_except(dt, excluded);
    let authored_tick =
        if !local_dead && (collision.is_some() || world.has_local_authored_motion(local_guid)) {
            movement.advance_local_authored_motion(world, dt)?
        } else {
            None
        };
    let authored_offset = authored_tick.as_ref().map(|tick| tick.offset);
    // Mouse yaw shares the root-motion integration path. Rewriting the pose before this solve
    // would reset physical support and break the boom camera's preceding target endpoint.
    let facing = if collision.is_some() {
        movement.take_relative_facing_delta()
    } else {
        crate::client::motion::movement::RelativeFacingDelta::default()
    };
    let facing_delta = facing.delta_radians;
    let facing_start = (facing_delta != 0.0 && !local_dead)
        .then(|| world.local_player_runtime_pose())
        .flatten();
    let facing_rotation = if facing_start.is_some() {
        world
            .scene
            .wake_dynamic_body(SpatialBodyId::LocalPlayer(local_guid));
        Some(
            Quaternion::from_axis_angle(Vector3::new(0.0, 0.0, 1.0), -facing_delta)
                .context("relative facing displacement must produce a finite rotation")?,
        )
    } else {
        None
    };
    if let Some(tick) = authored_tick {
        authored_ticks.push(AuthoredBodyMotionTick {
            guid: local_guid,
            tick,
        });
    }
    let mut events = world.apply_authored_motion_physics(&authored_ticks)?;

    if let Some(collision) = collision {
        world.publish_authored_collision_poses(&collision.scene)?;
    }

    let pending_jump = movement
        .take_pending_jump_attempt()
        .map(|pending| prepare_player_jump(world, pending));
    let precise_jump = precise_jump.map(|pending| {
        prepare_precise_player_jump(
            world,
            pending,
            now,
            pending_jump.as_ref().is_some_and(Result::is_ok),
        )
    });
    let mut committed_jump = None;
    let mut body_motions = HashMap::new();
    let mut collision_script_cues = Vec::new();
    let mut character_motion_feedback = pending_jump
        .as_ref()
        .and_then(|result| result.as_ref().err().copied());
    let mut precise_jump_feedback = precise_jump
        .as_ref()
        .and_then(|result| result.as_ref().err().copied());
    let precise_jump_committed = if let Some(Ok(jump)) = precise_jump {
        movement.retire_server_movement_takeover(world);
        precise_jump_feedback = Some(PreciseJumpTransactionFeedback {
            sequence: jump.sequence,
            outcome: PreciseJumpTransactionOutcome::Committed,
        });
        committed_jump = Some(jump.committed);
        true
    } else {
        false
    };

    let prepared_jump = pending_jump
        .as_ref()
        .and_then(|result| result.as_ref().ok());
    let navigation_sticky_target =
        if movement.movement_policy() == ClientMovementPolicy::Navigation && !local_dead {
            world.prepare_position_only_sticky_target(local_guid)
        } else {
            None
        };
    let (local_physical_mode, run_navigation_step, idle_separation_motion) =
        if movement.movement_policy() == ClientMovementPolicy::Navigation {
            let plan = prepare_navigation_local_tick(
                world,
                movement,
                collision,
                NavigationLocalTickContext {
                    dt,
                    local_dead,
                    authored_offset,
                    facing_rotation,
                    has_sticky_target: navigation_sticky_target.is_some(),
                },
            )?;
            events.extend(plan.events);
            (plan.physical_mode, plan.run_navigation_step, plan.motion)
        } else {
            (
                LocalPlayerPhysicalMode::Physical {
                    authored_offset,
                    facing_rotation,
                    launch: prepared_jump.map(|jump| jump.launch),
                },
                false,
                None,
            )
        };

    if let Some(collision) = collision {
        let physical_tick = tick_physical_entities(
            now,
            dt,
            world,
            movement,
            collision,
            local_physical_mode,
            precise_jump_committed,
        )?;
        events.extend(physical_tick.events);
        collision_script_cues = physical_tick.collision_script_cues;
        body_motions = physical_tick.body_motions;
        if let Some(motion) = idle_separation_motion {
            body_motions.insert(local_guid, motion);
        }
        let jump_committed = physical_tick.jump_committed;
        if let Some(Ok(jump)) = pending_jump {
            if jump_committed {
                character_motion_feedback = Some(ClientCharacterMotionFeedback {
                    sequence: jump.sequence,
                    outcome: ClientCharacterMotionOutcome::JumpCommitted,
                });
                committed_jump = Some(jump.committed);
            } else {
                character_motion_feedback = Some(rejected_release(
                    jump.sequence,
                    ClientCharacterMotionRejection::LaunchRejected,
                ));
            }
        }
    } else if let Some(Ok(jump)) = pending_jump {
        character_motion_feedback = Some(rejected_release(
            jump.sequence,
            ClientCharacterMotionRejection::CollisionUnavailable,
        ));
    }

    if local_dead {
        movement.reset_navigation_progress();
    }
    if run_navigation_step && let Some(collision) = collision {
        let previous_placement = world
            .scene
            .body_for_guid(local_guid)
            .map(|body| (body.pose, body.spatial_membership()));
        events.extend(movement.advance_navigation(
            world,
            &collision.scene,
            now,
            LocalNavigationInput {
                interval: dt,
                facing_rotation,
                authored_offset,
                sticky_target: navigation_sticky_target,
            },
        )?);
        if let Some((previous_pose, previous_membership)) = previous_placement
            && world.local_player_runtime_pose() != Some(previous_pose)
        {
            body_motions.insert(
                local_guid,
                ClientBodyMotion::PoseOnly {
                    previous_pose,
                    previous_membership,
                },
            );
        }
    }
    events.extend(tick_pose_only_remote_entities(
        dt,
        world,
        collision.is_some(),
        movement.movement_policy(),
        &mut body_motions,
    )?);

    let relative_facing_changed = facing.immediate_sync
        && facing_start.is_some_and(|start| {
            world
                .local_player_runtime_pose()
                .is_some_and(|end| end.rotation != start.rotation)
        });
    Ok(ClientSimulationTick {
        relative_facing_changed,
        events,
        collision_script_cues,
        body_motions,
        committed_jump,
        character_motion_feedback,
        precise_jump_feedback,
    })
}

/// Current player facts admitted by the same eligibility rules for either jump input path.
struct PlayerJumpContext<'a> {
    /// Current jump height and burden used by launch conversion.
    capabilities: SelfJumpCapabilities,
    /// Supported physical actor supplying release pose and retained motion.
    body: &'a SpatialBody,
    /// Admitted grounded-body definition and response policy used by precise release.
    physical: &'a PhysicalBodyState,
}

fn player_jump_context(
    world: &WorldState,
) -> Result<PlayerJumpContext<'_>, ClientCharacterMotionRejection> {
    let capabilities = world
        .resolve_self_jump_capabilities()
        .map_err(|_| ClientCharacterMotionRejection::CapabilityUnavailable)?;
    if capabilities.is_overburdened() {
        return Err(ClientCharacterMotionRejection::Overburdened);
    }
    let body = world
        .scene
        .body(SpatialBodyId::LocalPlayer(world.player.guid))
        .ok_or(ClientCharacterMotionRejection::BodyUnavailable)?;
    let physical = body
        .physical
        .as_ref()
        .ok_or(ClientCharacterMotionRejection::BodyUnavailable)?;
    if !matches!(physical.definition, PhysicalBodyDefinition::Grounded { .. }) {
        return Err(ClientCharacterMotionRejection::BodyUnavailable);
    }
    match body.contact {
        ContactState::Grounded => Ok(PlayerJumpContext {
            capabilities,
            body,
            physical,
        }),
        ContactState::Airborne => Err(ClientCharacterMotionRejection::Airborne),
        ContactState::Sliding | ContactState::Unknown => {
            Err(ClientCharacterMotionRejection::Unsupported)
        }
    }
}

fn prepare_precise_player_jump(
    world: &mut WorldState,
    pending: crate::client::precise_jump_runtime::PreparedPreciseJumpCommit,
    now: Instant,
    ordinary_selected: bool,
) -> Result<PreparedPrecisePlayerJump, PreciseJumpTransactionFeedback> {
    let sequence = pending.sequence();
    let context = player_jump_context(world).map_err(|reason| {
        rejected_precise_release(
            sequence,
            match reason {
                ClientCharacterMotionRejection::Airborne => {
                    PreciseJumpTransactionRejection::Airborne
                }
                ClientCharacterMotionRejection::Unsupported => {
                    PreciseJumpTransactionRejection::Unsupported
                }
                ClientCharacterMotionRejection::Overburdened => {
                    PreciseJumpTransactionRejection::Overburdened
                }
                _ => PreciseJumpTransactionRejection::LaunchRejected,
            },
        )
    })?;
    let (sequence, resolved) = pending.resolve_at_release(context.body, &context.capabilities)?;
    let reject =
        || rejected_precise_release(sequence, PreciseJumpTransactionRejection::LaunchRejected);
    if ordinary_selected {
        return Err(reject());
    }
    let position = context.body.pose;
    let body = context.body;
    let physical = context.physical;
    let kinematics = DynamicBodyKinematics::new(
        resolved.world_velocity(),
        body.retained.acceleration,
        body.retained.omega,
        physical.response_policy.align_path,
    )
    .ok_or_else(reject)?;
    if !world.apply_local_player_kinematic_launch(kinematics, now) {
        return Err(reject());
    }
    Ok(PreparedPrecisePlayerJump {
        sequence,
        committed: CommittedPlayerJump {
            resolved,
            position,
            instance_sequence: world.player.instance_sequence,
            server_control_sequence: world.player.server_control_sequence,
            teleport_sequence: world.player.teleport_sequence,
            force_position_sequence: world.player.force_position_sequence,
        },
    })
}

fn prepare_player_jump(
    world: &WorldState,
    pending: PendingJumpAttempt,
) -> Result<PreparedPlayerJump, ClientCharacterMotionFeedback> {
    let reject = |reason| rejected_release(pending.sequence, reason);
    let context = player_jump_context(world).map_err(reject)?;
    let capabilities = context.capabilities;
    let body = context.body;
    let kinematics = retail_jump_kinematics(
        capabilities.run_rate_scalar,
        capabilities.full_extent_jump_height,
    )
    .map_err(|_| reject(ClientCharacterMotionRejection::CapabilityUnavailable))?;
    let position = body.pose;
    let resolved = resolve_character_jump(
        kinematics,
        pending.attempt,
        position.rotation.to_heading(),
        CharacterJumpReadiness::Supported,
    )
    .map_err(|error| {
        reject(match error {
            CharacterJumpRejection::Airborne => ClientCharacterMotionRejection::Airborne,
            CharacterJumpRejection::Unsupported => ClientCharacterMotionRejection::Unsupported,
            CharacterJumpRejection::InvalidHeading
            | CharacterJumpRejection::InvalidTurnRate
            | CharacterJumpRejection::InvalidRunRate => {
                ClientCharacterMotionRejection::LaunchRejected
            }
        })
    })?;
    let launch = GroundedLaunch::new(resolved.world_velocity())
        .map_err(|_| reject(ClientCharacterMotionRejection::LaunchRejected))?;
    Ok(PreparedPlayerJump {
        sequence: pending.sequence,
        committed: CommittedPlayerJump {
            resolved,
            position,
            instance_sequence: world.player.instance_sequence,
            server_control_sequence: world.player.server_control_sequence,
            teleport_sequence: world.player.teleport_sequence,
            force_position_sequence: world.player.force_position_sequence,
        },
        launch,
    })
}

fn rejected_release(
    sequence: crate::client::character_motion::CharacterMotionSequence,
    reason: ClientCharacterMotionRejection,
) -> ClientCharacterMotionFeedback {
    ClientCharacterMotionFeedback {
        sequence,
        outcome: ClientCharacterMotionOutcome::Rejected { reason },
    }
}

fn rejected_precise_release(
    sequence: crate::client::PreciseJumpActionSequence,
    reason: PreciseJumpTransactionRejection,
) -> PreciseJumpTransactionFeedback {
    PreciseJumpTransactionFeedback {
        sequence,
        outcome: PreciseJumpTransactionOutcome::Rejected { reason },
    }
}

/// Builds pose-only projection inputs directly from authoritative scene membership.
///
/// The returned values are consumed by the client projection lane, never by a collision callback.
/// Local-player collision uses the transaction path in [`tick`].
pub(in crate::client) fn build_projection_request(
    world: &WorldState,
) -> Option<ClientProjectionRequest> {
    let local_pose = world.local_player_runtime_pose();
    let candidates = local_pose.map_or_else(
        || world.entities.iter().map(|entity| entity.guid).collect(),
        |pose| {
            world
                .scene
                .get_entities_in_range(&pose, ACTIVE_SOLVE_RADIUS_M)
        },
    );
    let mut bodies = Vec::<SolveBodyInput>::new();

    for guid in candidates {
        if guid == Guid::NULL || guid == world.player.guid {
            continue;
        }
        let body_id = SpatialBodyId::Entity(guid);

        let Some(input) = world.resolve_body_projection_input(body_id) else {
            continue;
        };

        if !input.has_motion()
            && !world
                .scene
                .body(body_id)
                .is_some_and(|body| body.has_pose_reconciliation_work())
        {
            continue;
        }

        bodies.push(input);
    }

    if bodies.is_empty() {
        return None;
    }

    Some(ClientProjectionRequest { bodies })
}

/// Per-tick inputs needed to classify TUI local-player ownership.
struct NavigationLocalTickContext {
    dt: Duration,
    local_dead: bool,
    authored_offset: Option<RigidTransform>,
    facing_rotation: Option<Quaternion>,
    has_sticky_target: bool,
}

/// Resolves TUI local-player tick ownership: active translation remains on `NavigationProgress`
/// (phase-through steering); idle eligible players with a physical body run one bounded static
/// separation step and then coast under gravity.
fn prepare_navigation_local_tick(
    world: &mut WorldState,
    movement: &mut MovementSystem,
    collision: Option<&SimulationSceneSnapshot>,
    ctx: NavigationLocalTickContext,
) -> Result<NavigationLocalTickPlan> {
    let NavigationLocalTickContext {
        dt,
        local_dead,
        authored_offset,
        facing_rotation,
        has_sticky_target,
    } = ctx;
    if local_dead {
        return Ok(NavigationLocalTickPlan {
            physical_mode: LocalPlayerPhysicalMode::Excluded,
            run_navigation_step: false,
            events: Vec::new(),
            motion: None,
        });
    }
    let drives_translation = has_sticky_target
        || authored_offset.is_some_and(|offset| offset.translation.length() > 0.0);
    if drives_translation {
        return Ok(NavigationLocalTickPlan {
            physical_mode: LocalPlayerPhysicalMode::Excluded,
            run_navigation_step: true,
            events: Vec::new(),
            motion: None,
        });
    }
    let local_body_id = SpatialBodyId::LocalPlayer(world.player.guid);
    let local_eligible = world.player_entity().is_some_and(|entity| {
        let physics = entity.physics.effective();
        physics.supports_local_simulation()
            && physics.integration_eligibility
                == holtburger_world::EntityIntegrationEligibility::Eligible
    });
    let local_has_physical = world
        .scene
        .body(local_body_id)
        .is_some_and(|body| body.physical.is_some());
    let (Some(collision), true, true) = (collision, local_has_physical, local_eligible) else {
        return Ok(NavigationLocalTickPlan {
            physical_mode: LocalPlayerPhysicalMode::Excluded,
            run_navigation_step: true,
            events: Vec::new(),
            motion: None,
        });
    };

    movement.reset_navigation_progress();
    let pre_sep_placement = world
        .scene
        .body(local_body_id)
        .map(|body| (body.pose, body.spatial_membership()));
    let max_step = TUI_IDLE_SEPARATION_SPEED_MPS * dt.as_secs_f32();
    match world.scene.step_incremental_static_separation(
        local_body_id,
        &collision.scene,
        max_step,
    )? {
        holtburger_world::IncrementalStaticSeparationOutcome::Clear => {
            Ok(NavigationLocalTickPlan {
                physical_mode: LocalPlayerPhysicalMode::NavigationIdleCoast {
                    yaw_offset: authored_offset.map(|offset| RigidTransform {
                        translation: Vector3::zero(),
                        rotation: offset.rotation,
                    }),
                    facing_rotation,
                },
                run_navigation_step: false,
                events: Vec::new(),
                motion: None,
            })
        }
        holtburger_world::IncrementalStaticSeparationOutcome::Advanced { .. } => {
            // Apply standalone yaw in place without emitting a duplicate RuntimeBodyChanged.
            let _ = apply_standalone_yaw_rotation(world, facing_rotation, authored_offset);
            Ok(NavigationLocalTickPlan {
                physical_mode: LocalPlayerPhysicalMode::Excluded,
                run_navigation_step: false,
                events: vec![WorldEvent::RuntimeBodyChanged {
                    body_id: local_body_id,
                }],
                motion: pre_sep_placement.map(|(previous_pose, previous_membership)| {
                    ClientBodyMotion::PoseOnly {
                        previous_pose,
                        previous_membership,
                    }
                }),
            })
        }
        holtburger_world::IncrementalStaticSeparationOutcome::Stalled => {
            let events = apply_standalone_yaw_rotation(world, facing_rotation, authored_offset);
            let motion = (!events.is_empty())
                .then_some(pre_sep_placement)
                .flatten()
                .map(
                    |(previous_pose, previous_membership)| ClientBodyMotion::PoseOnly {
                        previous_pose,
                        previous_membership,
                    },
                );
            Ok(NavigationLocalTickPlan {
                physical_mode: LocalPlayerPhysicalMode::Excluded,
                run_navigation_step: false,
                events,
                motion,
            })
        }
    }
}

/// Applies yaw-only rotation in place without interrupting active TUI incremental separation.
fn apply_standalone_yaw_rotation(
    world: &mut WorldState,
    facing_rotation: Option<Quaternion>,
    authored_offset: Option<RigidTransform>,
) -> Vec<WorldEvent> {
    let rotation = match (
        facing_rotation,
        authored_offset.map(|offset| offset.rotation),
    ) {
        (Some(facing), Some(authored)) => Some(facing.multiply(&authored)),
        (Some(facing), None) => Some(facing),
        (None, Some(authored)) => Some(authored),
        (None, None) => None,
    };
    let Some(rotation) = rotation else {
        return Vec::new();
    };
    let Some(mut pose) = world.local_player_runtime_pose() else {
        return Vec::new();
    };
    let next_rotation = pose.rotation.multiply(&rotation);
    if next_rotation == pose.rotation {
        return Vec::new();
    }
    pose.rotation = next_rotation;
    world.set_local_player_runtime_pose(pose)
}

/// Advances every prepared authoritative body against one immutable tick-start population.
/// This is the architectural seam that makes peer response directional without giving the
/// local player or server-authored remotes a privileged collision path.
fn tick_physical_entities(
    now: Instant,
    dt: Duration,
    world: &mut WorldState,
    movement: &mut MovementSystem,
    collision: &SimulationSceneSnapshot,
    local: LocalPlayerPhysicalMode,
    precise_jump_committed: bool,
) -> Result<PhysicalSimulationTick> {
    let local_body_id = SpatialBodyId::LocalPlayer(world.player.guid);
    // Settled bodies are normally absent from the collection schedule. A one-shot launch is fresh
    // integration work, so wake it before the scheduler takes its active-body snapshot.
    if local.launch().is_some() {
        world.scene.wake_dynamic_body(local_body_id);
    }
    if !world.has_manual_locomotion(world.player.guid) {
        world.motion_runtimes.clear_locomotion(world.player.guid);
    }
    let sticky_targets = world.prepare_sticky_body_targets();
    let projection = BodyProjectionResolver::new(&world.entities, &world.motion_runtimes);
    let entities = &world.entities;
    let motion_runtimes = &world.motion_runtimes;
    let collection = world.scene.advance_dynamic_entity_collection_except(
        collision.scene.as_ref(),
        dt.as_secs_f32(),
        now,
        local.is_excluded().then_some(local_body_id),
        |body| {
            let guid = body.id.authoritative_guid().ok_or_else(|| {
                anyhow::anyhow!(
                    "client physical body {:?} has no authoritative entity",
                    body.id
                )
            })?;
            let entity = entities.get(guid).ok_or_else(|| {
                anyhow::anyhow!(
                    "client physical body {:?} outlived its authoritative entity",
                    body.id
                )
            })?;
            let definition = body
                .physical
                .as_ref()
                .ok_or_else(|| {
                    anyhow::anyhow!("sampled body {:?} lost its physical definition", body.id)
                })?
                .definition;
            let remote_sample = if body.id == local_body_id {
                None
            } else {
                projection.remote_motion_sample(guid)
            };
            let authored_offset = if body.id == local_body_id {
                local.authored_offset()
            } else {
                remote_sample.and_then(|sample| sample.offset)
            };
            let object_scale = entity.scale.effective();
            let actuation = if body.id == local_body_id {
                local_player_actuation(body, definition, local.launch())?
            } else {
                remote_entity_actuation(body, definition)?
            };
            // Select linear actuation from its original owner before adding manual yaw.
            // A rotation-only reference must not replace a client-directed velocity drive.
            let authored_offset = match local.facing_rotation() {
                Some(rotation) if body.id == local_body_id => {
                    let yaw = RigidTransform {
                        translation: Vector3::zero(),
                        rotation,
                    };
                    Some(match authored_offset {
                        Some(offset) => yaw.combine(&offset),
                        None => yaw,
                    })
                }
                _ => authored_offset,
            };
            let authored_offset = authored_offset.map(|offset| {
                if matches!(definition, PhysicalBodyDefinition::Grounded { .. }) {
                    holtburger_world::gate_authored_offset(offset, body.contact, object_scale)
                } else {
                    RigidTransform {
                        translation: offset.translation * object_scale,
                        ..offset
                    }
                }
            });
            let input = holtburger_world::PhysicalBodyInput::referenced(
                actuation,
                match sticky_targets.get(&guid) {
                    Some(target)
                        if body.id != local_body_id
                            || (local.allows_sticky_pursuit()
                                && !motion_runtimes
                                    .get(guid)
                                    .is_some_and(|runtime| runtime.manual_displacement())) =>
                    {
                        holtburger_world::PhysicalReferenceInput::Sticky(*target)
                    }
                    _ => match remote_sample {
                        Some(sample) => holtburger_world::PhysicalReferenceInput::remote(
                            authored_offset,
                            sample.rotation,
                        ),
                        None => holtburger_world::PhysicalReferenceInput::body(authored_offset),
                    },
                },
                !entity.physics.is_authoritative_projectile(),
            );
            let sticky_target = motion_runtimes
                .get(guid)
                .and_then(|runtime| runtime.sticky_target());
            Ok(if sticky_target.is_some() {
                input.require_matching_recovery_reference()
            } else {
                input
            })
        },
    )?;
    let mut events = Vec::new();
    let mut jump_committed = false;
    let mut body_motions = HashMap::new();
    // Reporting remains a scene-owned collision lifecycle. Coverage is orthogonal: preserve
    // accepted prefixes and client locomotion policy; residency refresh retries missing owners.
    let holtburger_world::DynamicEntityCollectionTick {
        outcomes,
        mut snap_previous_placements,
        collision_reports,
        coverage_rejections: _,
    } = collection;
    let collision_script_cues =
        crate::client::entity_cues::collision_script_cues(world, &collision_reports)?;
    for outcome in outcomes {
        let guid = outcome
            .body_id()
            .authoritative_guid()
            .context("published collection body has no entity")?;
        let update = match outcome {
            holtburger_world::DynamicEntityBodyOutcome::Integrated(update) => update,
            holtburger_world::DynamicEntityBodyOutcome::FixedPlacement(body_id) => {
                let (previous_pose, previous_membership) = snap_previous_placements
                    .remove(&body_id)
                    .context("fixed placement outcome missing pre-step placement")?;
                events.push(WorldEvent::RuntimeBodyAdvanced {
                    body_id,
                    kind: holtburger_world::RuntimeBodyAdvanceKind::CorrectionSnap,
                });
                body_motions.insert(
                    guid,
                    ClientBodyMotion::CorrectionSnap {
                        previous_pose,
                        previous_membership,
                    },
                );
                continue;
            }
            holtburger_world::DynamicEntityBodyOutcome::RecoveredPlacement(body_id) => {
                let (previous_pose, previous_membership) = snap_previous_placements
                    .remove(&body_id)
                    .context("recovered placement outcome missing pre-step placement")?;
                events.extend(world.apply_recovered_body(body_id)?);
                body_motions.insert(
                    guid,
                    ClientBodyMotion::CorrectionSnap {
                        previous_pose,
                        previous_membership,
                    },
                );
                continue;
            }
        };
        let body_id = update.body_id;
        if body_id == local_body_id && update.launch_admitted {
            jump_committed = true;
        }
        events.extend(world.apply_integrated_body(&update)?);
        let post_solve_contact = update.current_contact;
        // A precise jump transitions `body.contact` to `Airborne` before integration, so
        // `update.previous_contact` already equals `Airborne`; reconcile support explicitly.
        if update.previous_contact != post_solve_contact
            || (body_id == local_body_id && precise_jump_committed)
        {
            if body_id == local_body_id
                && (movement.drives_local_authored_playback_this_tick()
                    || world.has_manual_locomotion(world.player.guid))
            {
                movement.advance_local_authored_motion(world, Duration::ZERO)?;
            } else if let Some(guid) = body_id.authoritative_guid() {
                world.reconcile_authored_motion_support(guid, post_solve_contact);
            }
        }
        if update.is_character && body_id != local_body_id {
            let presentation = holtburger_world::motion::CharacterMotionPresentation::resolve(
                post_solve_contact,
                false,
                false,
            );
            let source = LocomotionPresentationSource::Observed(update.supported_motion);
            world.present_character_locomotion(body_id, source, presentation, dt)?;
        }
        let previous_pose = update.previous_pose;
        body_motions.insert(
            guid,
            ClientBodyMotion::Physical {
                previous_pose,
                path: update.path,
            },
        );
    }
    Ok(PhysicalSimulationTick {
        events,
        collision_script_cues,
        jump_committed,
        body_motions,
    })
}

fn remote_entity_actuation(
    body: &holtburger_world::SpatialBody,
    definition: PhysicalBodyDefinition,
) -> Result<PhysicalBodyActuation> {
    match definition {
        PhysicalBodyDefinition::FixedPosition { .. } => Ok(PhysicalBodyActuation::FixedPosition {
            translation: Vector3::zero(),
            rotation: body.pose.rotation,
        }),
        PhysicalBodyDefinition::FreeSphere { .. } => {
            Ok(PhysicalBodyActuation::free_flight(body.retained.velocity)?)
        }
        PhysicalBodyDefinition::Grounded { .. } => {
            // Authored travel is retained once in PhysicalBodyInput and consumed by the admitted tick.
            // Support preparation handles outward observer velocity; positive world Z alone also
            // describes uphill walking and must not be promoted to a controller launch.
            Ok(PhysicalBodyActuation::Grounded(
                GroundedBodyActuation::coast(),
            ))
        }
    }
}

/// Resolves local control after the caller has admitted nonzero time and captured the definition.
fn local_player_actuation(
    body: &holtburger_world::SpatialBody,
    definition: PhysicalBodyDefinition,
    launch: Option<GroundedLaunch>,
) -> Result<PhysicalBodyActuation> {
    Ok(match definition {
        PhysicalBodyDefinition::FixedPosition { .. } => PhysicalBodyActuation::FixedPosition {
            translation: Vector3::zero(),
            rotation: body.pose.rotation,
        },
        PhysicalBodyDefinition::FreeSphere { .. } => {
            PhysicalBodyActuation::free_flight_with_kinematic_velocity(
                body.retained.velocity,
                Vector3::zero(),
            )?
        }
        PhysicalBodyDefinition::Grounded { .. } => {
            let mut grounded = GroundedBodyActuation::coast();
            if let Some(launch) = launch {
                grounded = grounded.with_launch(launch);
            }
            PhysicalBodyActuation::Grounded(grounded)
        }
    })
}

fn tick_pose_only_remote_entities(
    dt: Duration,
    world: &mut WorldState,
    collision_enabled: bool,
    policy: ClientMovementPolicy,
    body_motions: &mut HashMap<Guid, ClientBodyMotion>,
) -> Result<Vec<WorldEvent>> {
    let Some(request) = build_projection_request(world) else {
        return Ok(Vec::new());
    };
    let mut events = Vec::new();
    for input in request.bodies {
        let physical = world
            .scene
            .body(input.body_id)
            .is_some_and(|body| body.physical.is_some());
        // Content preparation is asynchronous. Until its movement geometry is known, a
        // physical candidate cannot safely fall back to unconstrained dead reckoning.
        let awaiting_physics = !physical
            && (collision_enabled || policy == ClientMovementPolicy::Navigation)
            && matches!(input.body_id, SpatialBodyId::Entity(guid)
                if crate::client::collision::remote_body_requires_physics(world, guid, policy));
        if physical || awaiting_physics {
            continue;
        }
        let previous_placement = world
            .scene
            .body(input.body_id)
            .map(|body| (body.pose, body.spatial_membership()));
        let Some((solved, kind)) = world.scene.advance_pose_only_body_kinematics(&input, dt) else {
            continue;
        };
        let applied = world.apply_pose_only_body_tick(&solved, kind);
        if !applied.is_empty() {
            let guid = solved
                .body_id
                .authoritative_guid()
                .context("pose-only body has no entity")?;
            let (previous_pose, previous_membership) =
                previous_placement.context("pose-only body missing pre-step placement")?;
            body_motions.insert(
                guid,
                match kind {
                    holtburger_world::RuntimeBodyAdvanceKind::Integrated => {
                        ClientBodyMotion::PoseOnly {
                            previous_pose,
                            previous_membership,
                        }
                    }
                    holtburger_world::RuntimeBodyAdvanceKind::CorrectionSnap => {
                        ClientBodyMotion::CorrectionSnap {
                            previous_pose,
                            previous_membership,
                        }
                    }
                },
            );
        }
        events.extend(applied);
    }
    Ok(events)
}

/// Effect of an admitted server motion on the client's independent movement controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::client) enum ServerMotionAdmission {
    /// Gesture playback allows the latest held movement to survive.
    PreservesLocalMovement,
    /// Server authority displaces local movement, even if its directive cannot be resolved.
    DisplacesLocalMovement,
}

pub(in crate::client) fn handle_server_controlled_movement(
    data: &MovementEventData,
    movement: &mut MovementSystem,
    world: &mut WorldState,
) -> ServerMotionAdmission {
    log::info!(
        ">>> Processing server-initiated movement: {:?}. Control Sequence: {}",
        data.movement_type,
        data.server_control_sequence
    );
    let motion = build_server_controlled_motion(data, world);
    if EntityMotionDirective::from_movement_event(data).is_none()
        && world.permits_gesture_locomotion(world.player.guid)
    {
        movement.admit_server_gesture(Instant::now(), world);
        ServerMotionAdmission::PreservesLocalMovement
    } else {
        movement.admit_server_controlled_motion(motion, Instant::now(), world);
        ServerMotionAdmission::DisplacesLocalMovement
    }
}

fn build_server_controlled_motion(
    data: &MovementEventData,
    world: &WorldState,
) -> Option<ServerDirectedMotionState> {
    let guid = world.player.guid;
    if guid == Guid::NULL {
        return None;
    }

    let current_pos = world.local_player_runtime_pose()?;
    let directive = EntityMotionDirective::from_movement_event(data)?;
    let object_target = directive
        .target_guid()
        .and_then(|target| world.server_directed_target(guid, target));
    let target_pose = match directive {
        EntityMotionDirective::MoveToPosition { target, .. } => Some(target.world_position()),
        EntityMotionDirective::MoveToObject {
            fallback_target, ..
        } => Some(
            object_target.map_or_else(|| fallback_target.world_position(), |target| target.pose),
        ),
        EntityMotionDirective::TurnToHeading { .. }
        | EntityMotionDirective::TurnToObject { .. } => None,
    };
    if let Some(target_pose) = target_pose {
        let distance = current_pos.distance_to(&target_pose);
        if distance > AUTO_MOVE_DISTANCE_LIMIT {
            log::warn!(
                "Aborting auto-move: target is {:.2}m away (limit {}m)",
                distance,
                AUTO_MOVE_DISTANCE_LIMIT
            );
            return None;
        }
    }
    Some(begin_server_directed_motion(
        directive,
        current_pos,
        object_target,
    ))
}

#[cfg(test)]
fn should_send_immediate_server_controlled_sync(data: &MovementEventData) -> bool {
    !matches!(data.data, MovementTypeData::Invalid(_))
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_common::position::WorldPosition;
    use holtburger_common::properties::{
        PhysicsState, PropertyDataId, WorldObjectPropertyAccessorsMut as _,
    };
    use holtburger_protocol::messages::motion::{MoveToParameters, MoveToPosition, Origin};
    use holtburger_protocol::messages::{
        MotionStance, MovementEventData, MovementType, MovementTypeData,
    };
    use holtburger_world::{SpatialBodyEvent, entity::Entity};

    #[test]
    fn hidden_remote_retains_vectors_but_only_accepts_server_position_changes() {
        for policy in [
            ClientMovementPolicy::Physical,
            ClientMovementPolicy::Navigation,
        ] {
            for collision_enabled in [false, true] {
                let mut world = WorldState::synthetic();
                let guid = Guid(0x7000_0043);
                let id = SpatialBodyId::Entity(guid);
                let pose = WorldPosition {
                    landblock_id: Guid(0x1234_0001),
                    coords: Vector3::new(12.0, 12.0, 24.0),
                    rotation: Quaternion::identity(),
                };
                let mut entity = Entity::new(guid, "Hidden remote".to_owned(), pose);
                entity
                    .physics
                    .reconcile(holtburger_world::resolve_effective_entity_physics_state(
                        PhysicsState::HIDDEN | PhysicsState::GRAVITY,
                    ));
                entity.velocity = Vector3::new(2.0, 0.0, 0.0);
                entity.acceleration = Vector3::new(0.0, 0.0, -9.8);
                entity.omega = Vector3::new(0.0, 0.0, 1.0);
                world.add_entity(entity);
                let retained = world.scene.body(id).unwrap().retained;
                let dt = Duration::from_millis(30);
                let mut motions = HashMap::new();
                for _ in 0..10 {
                    tick_pose_only_remote_entities(
                        dt,
                        &mut world,
                        collision_enabled,
                        policy,
                        &mut motions,
                    )
                    .unwrap();
                }
                assert_eq!(world.scene.body(id).unwrap().pose, pose);
                assert_eq!(world.scene.body(id).unwrap().retained, retained);
                let mut destination = pose;
                destination.coords.y += 1.0;
                world.scene.apply_authoritative_body_effect(
                    id,
                    holtburger_world::AuthoritativePoseEffect::Interpolate {
                        pose: destination,
                        keep_heading: false,
                        adjusted_max_speed_mps: None,
                    },
                    holtburger_world::AuthoritativeBodyVectors {
                        velocity: retained.velocity,
                        acceleration: retained.acceleration,
                        omega: retained.omega,
                    },
                    Instant::now(),
                );
                for _ in 0..100 {
                    tick_pose_only_remote_entities(
                        dt,
                        &mut world,
                        collision_enabled,
                        policy,
                        &mut motions,
                    )
                    .unwrap();
                }
                assert_eq!(world.scene.body(id).unwrap().pose, destination);
                assert_eq!(world.scene.body(id).unwrap().retained, retained);
            }
        }
    }

    #[test]
    fn stalled_tick_discards_catch_up_before_projection_and_does_not_replay_it() {
        let mut world = WorldState::synthetic();
        let mut movement = MovementSystem::new();
        let now = Instant::now();
        let guid = Guid(0x7000_0043);
        let pose = WorldPosition {
            landblock_id: Guid(0x1234_0002),
            coords: Vector3::new(12.0, 12.0, 24.0),
            rotation: Quaternion::identity(),
        };
        let speed = 3.0;
        let mut entity = Entity::new(guid, "Fixture".to_owned(), pose);
        entity.velocity = Vector3::new(speed, 0.0, 0.0);
        world.add_entity(entity);
        let body_id = SpatialBodyId::Entity(guid);
        let stalled = Duration::from_secs(2);
        tick(now, stalled, &mut world, &mut movement, None).unwrap();
        let after_stall = world.scene.body(body_id).unwrap().pose.coords;
        let admitted = holtburger_world::MOBILE_CONTACT_TICK_SECONDS;
        assert!((after_stall.x - pose.coords.x - speed * admitted).abs() < 0.0001);
        let ordinary = Duration::from_millis(30);
        tick(now + ordinary, ordinary, &mut world, &mut movement, None).unwrap();
        let after_next = world.scene.body(body_id).unwrap().pose.coords;
        assert!((after_next.x - after_stall.x - speed * ordinary.as_secs_f32()).abs() < 0.0001);
    }

    #[test]
    fn physical_candidate_waits_for_geometry_before_projecting_server_velocity() {
        let mut world = WorldState::synthetic();
        let guid = Guid(0x7000_0042);
        let pose = WorldPosition {
            landblock_id: Guid(0x1234_0002),
            coords: Vector3::new(12.0, 12.0, 24.0),
            rotation: Quaternion::identity(),
        };
        let mut entity = Entity::new(guid, "Fixture".to_owned(), pose);
        entity.wcid = Some(850);
        entity
            .properties
            .set_did_prop(PropertyDataId::Setup, Guid(0x0200_048a));
        entity
            .physics
            .reconcile(holtburger_world::resolve_effective_entity_physics_state(
                PhysicsState::GRAVITY,
            ));
        entity.velocity = Vector3::new(0.0, 0.0, -1.0);
        world.add_entity(entity);
        let body_id = SpatialBodyId::Entity(guid);
        let dt = Duration::from_millis(30);

        tick_pose_only_remote_entities(
            dt,
            &mut world,
            true,
            ClientMovementPolicy::Physical,
            &mut HashMap::new(),
        )
        .unwrap();
        assert_eq!(world.scene.body(body_id).unwrap().pose, pose);

        // Clients without collision preparation retain their explicit pose-only simulation.
        tick_pose_only_remote_entities(
            dt,
            &mut world,
            false,
            ClientMovementPolicy::Physical,
            &mut HashMap::new(),
        )
        .unwrap();
        assert!(world.scene.body(body_id).unwrap().pose.coords.z < pose.coords.z);
    }

    #[test]
    fn applying_spatial_events_keeps_world_semantics() {
        let mut world = WorldState::synthetic();
        let player_guid = Guid(0x5000_0001);
        let remote_guid = Guid(0x5000_0002);
        let remote_pose = WorldPosition {
            landblock_id: Guid(0x1234_0000),
            coords: Vector3::new(9.0, 7.0, 0.0),
            rotation: Quaternion::identity(),
        };

        let player_pose = WorldPosition {
            landblock_id: Guid(0x1234_0000),
            ..Default::default()
        };
        world.seed_local_player_entity(player_guid, "Player", player_pose);
        world.add_entity(Entity::new(remote_guid, "Remote".to_string(), player_pose));

        let mut events = world.apply_spatial_body_event(&SpatialBodyEvent::ContactChanged {
            body_id: SpatialBodyId::LocalPlayer(player_guid),
            contact: ContactState::Grounded,
        });
        events.extend(
            world.apply_spatial_body_event(&SpatialBodyEvent::ForcedReposition {
                body_id: SpatialBodyId::Entity(remote_guid),
                pose: remote_pose,
            }),
        );

        assert_eq!(world.player.last_runtime_walkable, Some(true));
        assert_eq!(
            world
                .scene
                .body(SpatialBodyId::Entity(remote_guid))
                .expect("remote runtime body should still exist")
                .pose,
            remote_pose
        );
        assert!(events.iter().any(|event| matches!(
            event,
            WorldEvent::PlayerGroundedUpdated { grounded } if *grounded
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            WorldEvent::ForcedReposition { guid, pos, sequence }
                if *guid == remote_guid && *pos == remote_pose && *sequence == 0
        )));
    }

    #[test]
    fn invalid_server_controlled_motion_skips_immediate_sync() {
        assert!(!should_send_immediate_server_controlled_sync(
            &MovementEventData {
                guid: Guid(0x5000_0001),
                object_instance_sequence: 7,
                movement_sequence: 20,
                server_control_sequence: 10,
                is_autonomous: false,
                movement_type: MovementType::Invalid,
                motion_flags: 0,
                current_style: MotionStance::SwordCombat.interpreted(),
                data: MovementTypeData::Invalid(Default::default()),
            }
        ));
    }

    #[test]
    fn move_to_position_server_controlled_motion_keeps_immediate_sync() {
        assert!(should_send_immediate_server_controlled_sync(
            &MovementEventData {
                guid: Guid(0x5000_0001),
                object_instance_sequence: 7,
                movement_sequence: 20,
                server_control_sequence: 10,
                is_autonomous: false,
                movement_type: MovementType::MoveToPosition,
                motion_flags: 0,
                current_style: MotionStance::SwordCombat.interpreted(),
                data: MovementTypeData::MoveToPosition(MoveToPosition {
                    origin: Origin {
                        cell_id: Guid(0x1234_0000),
                        position: Vector3::new(32.0, 48.0, 0.0),
                    },
                    params: MoveToParameters {
                        desired_heading: 0.0,
                        ..Default::default()
                    },
                    run_rate: 1.0,
                }),
            }
        ));
    }
}
