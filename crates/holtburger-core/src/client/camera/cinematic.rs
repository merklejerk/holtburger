//! Automated GTA-style cinematic camera director over world-owned collision queries.
//!
//! Runs as a sibling mode to [`crate::KinematicBoomController`] inside `ClientCameraRuntime`.
//! Every published camera placement is settled against `CollisionScene` using the frontend's
//! projection clearance radius and carries authoritative landblock / EnvCell residency.

use anyhow::{Result, ensure};
use holtburger_common::position::WorldPosition;
use holtburger_common::{Guid, Quaternion, Vector3};
use holtburger_protocol::messages::combat::CombatMode;
use holtburger_world::context::{WorldContext as _, WorldContextExt as _};
use holtburger_world::entity_classification::{EntityClass, classify_entity};
use holtburger_world::spatial::SphereCollisionQuery;
use holtburger_world::{
    CollisionQueryPolicy, FreeSphereSettleConfig, FreeSphereSettleOutcome, FreeSphereState,
    MotionWaypoint, MotionWaypointPlacement, PhysicalCollisionExclusions, PhysicalCollisionFilter,
    PlacedMotionPathRequest, SpatialBodyId, StaticSphereSweepRequest, StaticSurfaceRayRequest,
    WorldState, settle_free_sphere_with_policy,
};

use crate::client::camera::runtime::{
    CameraSecondaryInterest, CameraSecondaryInterestKind, ClientCameraReseedReason,
};
use crate::kinematic_boom::{
    KinematicBoomClearance, KinematicBoomConvergence, KinematicBoomDiagnostics,
    KinematicBoomPathLeg, KinematicBoomPathPoint, KinematicBoomPlacedPath, KinematicBoomPlacement,
    KinematicBoomTargetSample, serialize_kinematic_boom_path, stationary_kinematic_boom_path,
};
use crate::placed_motion::{landblock_key, reanchor_point};

const DIRECTION_EPSILON: f32 = 1.0e-5;
const CAMERA_COLLISION_FILTER: PhysicalCollisionFilter =
    PhysicalCollisionFilter::excluding(PhysicalCollisionExclusions::ENTIRELY_WATER_BARRIER);

// --- Centralized director tuning tables (all shot geometry, scoring, and detection constants) ---

/// Range and framing constants for [`resolve_secondary_interest`] and pivot bias.
const SECONDARY_COMBAT_TARGET_MAX_DISTANCE: f32 = 28.0;
const SECONDARY_MONSTER_RANGE_COMBAT: f32 = 14.0;
const SECONDARY_MONSTER_RANGE_PEACE: f32 = 8.0;
const SECONDARY_IDLE_FOCAL_MAX_DISTANCE: f32 = 6.0;
const SECONDARY_IDLE_FOCAL_MIN_HORIZONTAL_DISTANCE: f32 = 0.25;
const SECONDARY_IDLE_FOCAL_CONE_DEGREES: f32 = 45.0;
const SECONDARY_TARGET_PIVOT_HEIGHT_OFFSET: f32 = 1.1;
const SECONDARY_COMBAT_LOS_HEIGHT_OFFSET: f32 = 1.2;

/// Locomotion velocity filter and emergency cut-threshold ratios.
const VELOCITY_EMA_TAU_SECONDS: f32 = 0.18;
const VELOCITY_TELEPORT_SPIKE_SPEED: f32 = 40.0;
const TRAVEL_DIRECTION_MIN_SPEED: f32 = 0.35;
const TELEPORT_COMFORT_MULTIPLIER: f32 = 1.5;
const CRAMPED_MIN_COMFORT_RATIO: f32 = 0.7;
const MOVING_SWEEP_SQUEEZE_FRACTION: f32 = 0.6;
const DEFAULT_UNINITIALIZED_REACH: f32 = 6.0;

/// Relative offset preset for [`CinematicShotArchetype::DampedTracking`].
#[derive(Clone, Copy)]
struct TrackingPreset {
    forward: f32,
    lateral: f32,
    elevation: f32,
    score_bonus: f32,
}

const INDOOR_TRACKING_PRESETS: &[TrackingPreset] = &[
    TrackingPreset {
        forward: -4.2,
        lateral: 1.8,
        elevation: 1.5,
        score_bonus: 1.7,
    },
    TrackingPreset {
        forward: -3.5,
        lateral: -1.5,
        elevation: 1.2,
        score_bonus: 1.5,
    },
];

const OUTDOOR_TRACKING_PRESETS: &[TrackingPreset] = &[
    // High 3/4 helicopter tracking shot.
    TrackingPreset {
        forward: -10.5,
        lateral: 8.5,
        elevation: 8.5,
        score_bonus: 3.1,
    },
    // Low side-tracking "camera car" shot.
    TrackingPreset {
        forward: 2.0,
        lateral: 6.5,
        elevation: 1.4,
        score_bonus: 2.8,
    },
    // Elevated front-3/4 leading crane shot.
    TrackingPreset {
        forward: 9.0,
        lateral: -6.5,
        elevation: 5.5,
        score_bonus: 2.6,
    },
];

/// Framing geometry for [`CinematicShotArchetype::CombatTwoShot`].
#[derive(Clone, Copy)]
struct CombatFramePreset {
    back_distance: f32,
    lateral_distance: f32,
    elevation: f32,
}

const COMBAT_TWO_SHOT_MIN_TARGET_DIST: f32 = 1.5;
const COMBAT_TWO_SHOT_MAX_TARGET_DIST: f32 = 18.0;
const COMBAT_TWO_SHOT_INDOOR_FRAME: CombatFramePreset = CombatFramePreset {
    back_distance: 2.5,
    lateral_distance: 5.8,
    elevation: 1.5,
};
const COMBAT_TWO_SHOT_OUTDOOR_FRAME: CombatFramePreset = CombatFramePreset {
    back_distance: 4.5,
    lateral_distance: 9.5,
    elevation: 1.9,
};
const COMBAT_TWO_SHOT_LATERAL_FACTOR: f32 = 0.85;
const COMBAT_TWO_SHOT_BACK_FACTOR: f32 = 0.65;
const COMBAT_TWO_SHOT_DRIFT_MIN_REACH: f32 = 4.2;
const COMBAT_TWO_SHOT_DRIFT_SPEED: f32 = 0.25;
const COMBAT_TWO_SHOT_BASE_BONUS: f32 = 3.2;
const COMBAT_TWO_SHOT_TARGET_LOS_BONUS: f32 = 2.0;

/// Framing geometry for [`CinematicShotArchetype::TripodPassBy`].
#[derive(Clone, Copy)]
struct TripodPassByPreset {
    lead_time_seconds: f32,
    lead_min: f32,
    lead_max: f32,
    lateral_distance: f32,
    elevation: f32,
}

const TRIPOD_PASS_BY_MIN_SPEED: f32 = 0.8;
const TRIPOD_PASS_BY_INDOOR: TripodPassByPreset = TripodPassByPreset {
    lead_time_seconds: 1.9,
    lead_min: 3.0,
    lead_max: 9.0,
    lateral_distance: 1.4,
    elevation: 1.3,
};
const TRIPOD_PASS_BY_OUTDOOR: TripodPassByPreset = TripodPassByPreset {
    lead_time_seconds: 2.3,
    lead_min: 5.5,
    lead_max: 16.0,
    lateral_distance: 4.0,
    elevation: 1.6,
};
const TRIPOD_PASS_BY_SCORE_BONUS: f32 = 2.6;

/// Probe fan and scoring constants for [`CinematicShotArchetype::HighCornerMount`].
const HIGH_CORNER_PROBE_REACH: f32 = 11.0;
const HIGH_CORNER_AZIMUTH_STEPS: usize = 12;
const HIGH_CORNER_ELEVATION_RADIANS: [f32; 2] = [0.28, 0.56];
const HIGH_CORNER_BASE_BONUS: f32 = 2.4;
const HIGH_CORNER_HEIGHT_CAP: f32 = 3.0;
const HIGH_CORNER_HEIGHT_WEIGHT: f32 = 0.45;
const HIGH_CORNER_FORWARD_DOT_WEIGHT: f32 = 0.9;

/// Sweep geometry and scoring for [`CinematicShotArchetype::SlowPartialArc`].
#[derive(Clone, Copy)]
struct PartialArcPreset {
    radius: f32,
    elevation: f32,
    idle_bonus: f32,
    moving_bonus: f32,
}

const PARTIAL_ARC_IDLE_SPEED_THRESHOLD: f32 = 0.4;
const PARTIAL_ARC_INDOOR: PartialArcPreset = PartialArcPreset {
    radius: 4.2,
    elevation: 1.4,
    idle_bonus: 1.9,
    moving_bonus: 1.0,
};
const PARTIAL_ARC_OUTDOOR: PartialArcPreset = PartialArcPreset {
    radius: 11.5,
    elevation: 4.2,
    idle_bonus: 2.7,
    moving_bonus: 2.0,
};
const PARTIAL_ARC_AZIMUTH_STEPS: usize = 4;
const PARTIAL_ARC_MIN_RADIUS: f32 = 2.2;
const PARTIAL_ARC_SPEED_DEGREES_PER_SEC: f32 = 14.0;
const PARTIAL_ARC_MAX_SWEEP_DEGREES: f32 = 42.0;

/// Candidate acceptance bounds, scoring weights, and cramped-room fallback geometry.
const CANDIDATE_MIN_DIST_INDOOR: f32 = 2.0;
const CANDIDATE_MIN_DIST_OUTDOOR: f32 = 2.8;
const CANDIDATE_MAX_COMFORT_FRACTION: f32 = 0.85;
const CANDIDATE_IDEAL_DIST_INDOOR: f32 = 5.5;
const CANDIDATE_IDEAL_DIST_OUTDOOR: f32 = 11.0;
const CANDIDATE_DISTANCE_SCORE_PEAK: f32 = 1.5;
const CANDIDATE_REPEAT_ARCHETYPE_PENALTY: f32 = 1.25;
const CANDIDATE_NARROW_AZIMUTH_PENALTY: f32 = 2.2;
const CANDIDATE_WIDE_AZIMUTH_BONUS: f32 = 0.8;
const CRAMPED_FALLBACK_DIRECTIONS: usize = 8;
const CRAMPED_FALLBACK_REACH: f32 = 3.5;
const CRAMPED_FALLBACK_ELEVATION: f32 = 0.8;
const CRAMPED_FALLBACK_WALL_MARGIN: f32 = 0.10;

/// Resolves an optional secondary framing target for cinematic mode using already-owned
/// combat and world state (4-tier priority cascade: targeted attack, external spell target,
/// nearby hostile monster, or nearby facing NPC/vendor/portal/lifestone when idle).
pub(in crate::client) fn resolve_secondary_interest(
    world: &WorldState,
    desired_combat_target: Option<Guid>,
    spell_cast_target: Option<Guid>,
    locomotion_active: bool,
) -> Option<CameraSecondaryInterest> {
    let player_guid = world.player.guid;
    let player_pose = world
        .scene
        .body(SpatialBodyId::LocalPlayer(player_guid))
        .map(|body| body.pose)
        .or_else(|| world.player_entity().map(|entity| entity.position))?;

    let entity_pose = |guid: Guid| -> Option<WorldPosition> {
        world
            .scene
            .body(SpatialBodyId::Entity(guid))
            .map(|body| body.pose)
            .or_else(|| world.get_entity(guid).map(|entity| entity.position))
    };

    let within_range = |pose: WorldPosition, max_dist: f32| -> Option<(f32, Vector3)> {
        let delta = compatible_world_delta(player_pose, pose)?;
        let dist = delta.length();
        (dist.is_finite() && dist <= max_dist).then_some((dist, delta))
    };

    // Priority 1 & 2: active targeted melee/missile attack, then active external spell target.
    for target_guid in [desired_combat_target, spell_cast_target]
        .into_iter()
        .flatten()
    {
        if world.combat_target_status(target_guid).is_available()
            && let Some(pose) = entity_pose(target_guid)
            && within_range(pose, SECONDARY_COMBAT_TARGET_MAX_DISTANCE).is_some()
        {
            return Some(CameraSecondaryInterest {
                position: pose,
                kind: CameraSecondaryInterestKind::Combat,
            });
        }
    }

    // Priority 3: nearest live hostile monster within engagement distance.
    let in_combat = world.player_combat_mode() != CombatMode::NonCombat;
    let monster_range = if in_combat {
        SECONDARY_MONSTER_RANGE_COMBAT
    } else {
        SECONDARY_MONSTER_RANGE_PEACE
    };
    let mut nearest_monster: Option<(f32, WorldPosition)> = None;
    for entity in world.entities.iter() {
        if entity.guid == player_guid || entity.is_dead() {
            continue;
        }
        if classify_entity(entity) != EntityClass::Monster {
            continue;
        }
        let pose = entity_pose(entity.guid).unwrap_or(entity.position);
        if let Some((dist, _)) = within_range(pose, monster_range)
            && nearest_monster
                .as_ref()
                .is_none_or(|(best_dist, _)| dist < *best_dist)
        {
            nearest_monster = Some((dist, pose));
        }
    }
    if let Some((_, position)) = nearest_monster {
        return Some(CameraSecondaryInterest {
            position,
            kind: CameraSecondaryInterestKind::Combat,
        });
    }

    // Priority 4: nearest NPC/Vendor/Portal/LifeStone directly ahead when idle in peace mode.
    if in_combat || locomotion_active {
        return None;
    }
    let forward = heading_from_rotation(player_pose.rotation);
    let min_cos = SECONDARY_IDLE_FOCAL_CONE_DEGREES.to_radians().cos();
    let mut nearest_focal: Option<(f32, WorldPosition)> = None;
    for entity in world.entities.iter() {
        if entity.guid == player_guid || entity.is_dead() {
            continue;
        }
        if !matches!(
            classify_entity(entity),
            EntityClass::Npc | EntityClass::Vendor | EntityClass::Portal | EntityClass::LifeStone
        ) {
            continue;
        }
        let pose = entity_pose(entity.guid).unwrap_or(entity.position);
        let Some((dist, delta)) = within_range(pose, SECONDARY_IDLE_FOCAL_MAX_DISTANCE) else {
            continue;
        };
        let horiz = delta.x.hypot(delta.y);
        if horiz <= SECONDARY_IDLE_FOCAL_MIN_HORIZONTAL_DISTANCE {
            continue;
        }
        let cos_angle = (delta.x * forward.x + delta.y * forward.y) / horiz;
        if cos_angle >= min_cos
            && nearest_focal
                .as_ref()
                .is_none_or(|(best_dist, _)| dist < *best_dist)
        {
            nearest_focal = Some((dist, pose));
        }
    }
    nearest_focal.map(|(_, position)| CameraSecondaryInterest {
        position,
        kind: CameraSecondaryInterestKind::IdleFocal,
    })
}

/// Tuned policy for the cinematic camera director.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::client::camera) struct CinematicCameraProfile {
    /// Minimum hold duration before soft/aesthetic triggers (combat start, doorway exit) may cut.
    pub min_shot_hold_seconds: f32,
    /// Lower bound of organic shot hold duration in seconds.
    pub target_shot_duration_min: f32,
    /// Upper bound of organic shot hold duration in seconds.
    pub target_shot_duration_max: f32,
    /// Continuous LOS obstruction duration before forcing an emergency cut.
    pub los_grace_seconds: f32,
    /// Continuous wall-squeeze duration on a moving shot before cutting cleanly.
    pub squeeze_grace_seconds: f32,
    /// Continuous out-of-comfort-range duration before cutting (teleports still cut immediately).
    pub distance_grace_seconds: f32,
    /// Continuous absence of combat interest required before re-entry can trigger a fresh cut.
    pub combat_rearm_cooldown_seconds: f32,
    /// Critically damped spring smooth time for 3-axis `visual_pivot` panning.
    pub pivot_smooth_time: f32,
    /// Maximum distance the smoothed `visual_pivot` may lag behind desired pivot.
    pub max_pivot_lag: f32,
    /// Critically damped spring smooth time for moving camera positions.
    pub position_smooth_time: f32,
    /// Minimum camera-to-player comfort distance before forcing a cut.
    pub min_comfort_distance: f32,
    /// Maximum camera-to-player comfort distance outdoors before forcing a cut.
    pub max_outdoor_comfort_distance: f32,
    /// Maximum camera-to-player comfort distance indoors before forcing a cut.
    pub max_indoor_comfort_distance: f32,
    /// Minimum azimuth separation (radians) preferred between consecutive shots (30-degree rule).
    pub min_azimuth_separation_radians: f32,
    /// Maximum world-space offset (meters) a secondary look-at target may pull the pivot.
    pub max_secondary_pivot_bias: f32,
    /// Weight applied toward a combat secondary target before clamping.
    pub combat_pivot_bias_weight: f32,
    /// Weight applied toward an idle NPC/landmark focal target before clamping.
    pub idle_focal_pivot_bias_weight: f32,
    /// Distance retained before obstructing surfaces during candidate sweeps.
    pub surface_clearance: f32,
    /// Additional aesthetic wall pull-back margin so stationary mounts avoid grazing corners.
    pub wall_pullback_margin: f32,
    /// Free-sphere settlement configuration shared with the boom solver.
    pub placement: FreeSphereSettleConfig,
}

impl Default for CinematicCameraProfile {
    fn default() -> Self {
        Self {
            min_shot_hold_seconds: 2.5,
            target_shot_duration_min: 6.0,
            target_shot_duration_max: 10.5,
            los_grace_seconds: 0.45,
            squeeze_grace_seconds: 0.45,
            distance_grace_seconds: 0.45,
            combat_rearm_cooldown_seconds: 3.0,
            pivot_smooth_time: 0.32,
            max_pivot_lag: 2.2,
            position_smooth_time: 0.55,
            min_comfort_distance: 1.3,
            max_outdoor_comfort_distance: 36.0,
            max_indoor_comfort_distance: 18.0,
            min_azimuth_separation_radians: 30.0_f32.to_radians(),
            max_secondary_pivot_bias: 2.2,
            combat_pivot_bias_weight: 0.30,
            idle_focal_pivot_bias_weight: 0.20,
            surface_clearance: 0.005,
            wall_pullback_margin: 0.35,
            placement: FreeSphereSettleConfig {
                maximum_contact_passes: 8,
                separation_epsilon: 0.000_5,
            },
        }
    }
}

/// Distinct cinematic framing behaviors chosen according to scene geometry and activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::client::camera) enum CinematicShotArchetype {
    /// Stationary world-anchored tripod ahead of the player's motion, panning as they pass.
    TripodPassBy,
    /// Stationary elevated mount tucked into an open room or corridor corner.
    HighCornerMount,
    /// Smoothly damped chase/helicopter/side tracking shot translating with the player.
    DampedTracking,
    /// Gentle partial angular sweep around the player (capped at <= 45 degrees).
    SlowPartialArc,
    /// Off-axis two-shot framing both the player and an active combat target.
    CombatTwoShot,
}

/// Runtime parameters of the currently held cinematic shot.
#[derive(Debug, Clone, Copy)]
struct ActiveShot {
    archetype: CinematicShotArchetype,
    /// Starting framing distance used for diagnostics, reach reporting, and cramped-room clamping.
    desired_reach: f32,
    /// Whether this shot was framed for an indoor EnvCell context.
    started_indoor: bool,
    /// Time elapsed since this shot began.
    elapsed_seconds: f32,
    /// Planned voluntary hold duration before rotating to a fresh angle.
    target_duration_seconds: f32,
    /// Continuous seconds with obstructed LOS to the player pivot.
    occluded_seconds: f32,
    /// Continuous seconds with moving-shot collision squeeze.
    squeezed_seconds: f32,
    /// Continuous seconds outside the shot's comfort distance band.
    out_of_range_seconds: f32,
    /// Whether this shot moves each tick or remains locked on a tripod.
    motion: ShotMotion,
}

#[derive(Debug, Clone, Copy)]
enum ShotMotion {
    Stationary,
    /// Tracks a world-relative horizontal offset + height relative to `player_pivot`.
    Tracking {
        offset: Vector3,
    },
    /// Sweeps a gentle partial arc around `player_pivot`.
    PartialArc {
        radius: f32,
        elevation_offset: f32,
        current_angle: f32,
        angular_velocity: f32,
        remaining_sweep: f32,
    },
    /// Gentle lateral drift for combat two-shots when space permits.
    LateralDrift {
        velocity: Vector3,
    },
}

/// Output of one solved cinematic camera tick.
#[derive(Debug, Clone)]
pub(in crate::client::camera) struct CinematicTickOutput {
    pub kind: CinematicTickKind,
    pub clearance: KinematicBoomClearance,
    pub desired_reach: f32,
    pub rendered_reach: f32,
    pub path: KinematicBoomPlacedPath,
    pub diagnostics: KinematicBoomDiagnostics,
    pub convergence: KinematicBoomConvergence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::client::camera) enum CinematicTickKind {
    Advanced,
    Reseeded(ClientCameraReseedReason),
}

/// Per-tick spatial context shared across candidate probing, scoring, and moving-shot sweeps.
#[derive(Clone, Copy)]
struct ShotQueryContext<'a> {
    scene: &'a dyn SphereCollisionQuery,
    anchor: Guid,
    cast_seed: KinematicBoomPlacement,
    player_pivot: Vector3,
    desired_pivot: Vector3,
    player_heading: Vector3,
    is_indoor: bool,
    clearance: KinematicBoomClearance,
    secondary_interest: Option<CameraSecondaryInterest>,
}

/// Shared travel basis derived once per cut selection.
#[derive(Clone, Copy)]
struct CutBasis {
    horizontal_speed: f32,
    travel_dir: Vector3,
    lateral: Vector3,
    side_sign: f32,
}

/// Landblock-aware 3D critically damped spring (exact closed-form, unconditionally stable).
#[derive(Debug, Clone, Copy)]
pub(in crate::client::camera) struct CriticallyDampedSpring3 {
    anchor: Guid,
    pos: Vector3,
    vel: Vector3,
}

impl CriticallyDampedSpring3 {
    pub(in crate::client::camera) fn new(pose: WorldPosition, initial_velocity: Vector3) -> Self {
        let anchor = landblock_key(pose.landblock_id);
        let coords = reanchor_point(pose.coords, landblock_key(pose.landblock_id), anchor);
        Self {
            anchor,
            pos: coords,
            vel: initial_velocity,
        }
    }

    pub(in crate::client::camera) fn snap(&mut self, anchor: Guid, pos: Vector3, vel: Vector3) {
        self.anchor = landblock_key(anchor);
        self.pos = pos;
        self.vel = vel;
    }

    pub(in crate::client::camera) fn position_in(&self, target_anchor: Guid) -> Vector3 {
        let target_owner = landblock_key(target_anchor);
        reanchor_point(self.pos, self.anchor, target_owner)
    }

    /// Advances the spring in `target_anchor`'s local frame with zero overshoot for any `dt > 0`.
    pub(in crate::client::camera) fn step(
        &mut self,
        target_anchor: Guid,
        target: Vector3,
        smooth_time: f32,
        dt: f32,
    ) -> Vector3 {
        let target_owner = landblock_key(target_anchor);
        let current = reanchor_point(self.pos, self.anchor, target_owner);
        let smooth_time = smooth_time.max(1.0e-4);
        let omega = 2.0 / smooth_time;
        let x = omega * dt.max(0.0);
        let exp = (-x).exp();
        let change = current - target;
        let temp = (self.vel + change * omega) * dt.max(0.0);
        let new_vel = (self.vel - temp * omega) * exp;
        let new_pos = target + (change + temp) * exp;
        self.anchor = target_owner;
        self.pos = new_pos;
        self.vel = new_vel;
        new_pos
    }

    pub(in crate::client::camera) fn set_position_clamped(&mut self, anchor: Guid, pos: Vector3) {
        self.anchor = landblock_key(anchor);
        self.pos = pos;
    }

    pub(in crate::client::camera) fn world_position(&self) -> Result<WorldPosition> {
        let pose = WorldPosition {
            landblock_id: self.anchor,
            coords: self.pos,
            rotation: Quaternion::identity(),
        };
        Ok(pose.normalize_outdoor_landblock_frame()?)
    }
}

/// Evaluated candidate viewpoint before final shot selection.
#[derive(Debug, Clone, Copy)]
struct ShotCandidate {
    archetype: CinematicShotArchetype,
    placement: KinematicBoomPlacement,
    desired_reach: f32,
    azimuth_radians: f32,
    motion: ShotMotion,
    initial_velocity: Vector3,
    score: f32,
}

/// Stateful cinematic camera director.
#[derive(Debug, Clone)]
pub(in crate::client::camera) struct CinematicCameraController {
    profile: CinematicCameraProfile,
    requested_clearance: KinematicBoomClearance,
    committed_clearance: Option<KinematicBoomClearance>,
    placement: KinematicBoomPlacement,
    pivot_spring: CriticallyDampedSpring3,
    camera_spring: CriticallyDampedSpring3,
    active_shot: Option<ActiveShot>,
    last_archetype: Option<CinematicShotArchetype>,
    last_azimuth_radians: Option<f32>,
    /// Continuous seconds without combat interest; gates re-arming of `combat_started` cuts.
    combat_absent_seconds: f32,
    smoothed_velocity: Vector3,
    last_player_pivot: Option<WorldPosition>,
    rng_state: u64,
}

impl CinematicCameraController {
    pub(in crate::client::camera) fn new(
        profile: CinematicCameraProfile,
        initial_pivot: WorldPosition,
        initial_placement: KinematicBoomPlacement,
        initial_clearance: KinematicBoomClearance,
    ) -> Self {
        let seed = u64::from(initial_placement.pose.landblock_id.0)
            ^ ((initial_pivot.coords.x.to_bits() as u64) << 17)
            ^ ((initial_pivot.coords.y.to_bits() as u64) << 33)
            ^ 0x9e37_79b9_7f4a_7c15;
        Self {
            profile,
            requested_clearance: initial_clearance,
            committed_clearance: None,
            placement: initial_placement,
            pivot_spring: CriticallyDampedSpring3::new(initial_pivot, Vector3::zero()),
            camera_spring: CriticallyDampedSpring3::new(initial_placement.pose, Vector3::zero()),
            active_shot: None,
            last_archetype: None,
            last_azimuth_radians: None,
            combat_absent_seconds: profile.combat_rearm_cooldown_seconds,
            smoothed_velocity: Vector3::zero(),
            last_player_pivot: Some(initial_pivot),
            rng_state: if seed == 0 {
                0x517c_c1b7_2722_0a95
            } else {
                seed
            },
        }
    }

    pub(in crate::client::camera) fn request_clearance(
        &mut self,
        clearance: KinematicBoomClearance,
    ) -> bool {
        if clearance.revision <= self.requested_clearance.revision {
            return false;
        }
        self.requested_clearance = clearance;
        true
    }

    pub(in crate::client::camera) fn committed_clearance(&self) -> Option<KinematicBoomClearance> {
        self.committed_clearance
    }

    pub(in crate::client::camera) fn camera(&self) -> KinematicBoomPlacement {
        self.placement
    }

    pub(in crate::client::camera) fn visual_pivot(&self) -> WorldPosition {
        self.pivot_spring
            .world_position()
            .unwrap_or(self.placement.pose)
    }

    pub(in crate::client::camera) fn desired_reach(&self) -> f32 {
        self.active_shot
            .map(|shot| shot.desired_reach)
            .unwrap_or(DEFAULT_UNINITIALIZED_REACH)
    }

    pub(in crate::client::camera) fn rendered_reach(&self) -> f32 {
        placement_distance(self.placement.pose, self.visual_pivot())
    }

    /// Clears locomotion velocity continuity across target pose resets without forcing a cut;
    /// actual teleports cut through distance, residency, and LOS checks.
    pub(in crate::client::camera) fn invalidate_target_path(&mut self) {
        self.smoothed_velocity = Vector3::zero();
        self.last_player_pivot = None;
    }

    #[cfg(test)]
    pub(in crate::client::camera) fn active_archetype(&self) -> Option<CinematicShotArchetype> {
        self.active_shot.map(|shot| shot.archetype)
    }

    /// Advances the director for one physics tick and emits a collision-proven camera path.
    pub(in crate::client::camera) fn advance(
        &mut self,
        scene: &dyn SphereCollisionQuery,
        duration_seconds: f32,
        target_samples: &[KinematicBoomTargetSample],
        secondary_interest: Option<CameraSecondaryInterest>,
    ) -> Result<CinematicTickOutput> {
        ensure!(
            duration_seconds.is_finite() && duration_seconds > 0.0,
            "cinematic camera tick duration must be finite and positive"
        );
        let latest = target_samples
            .last()
            .ok_or_else(|| anyhow::anyhow!("cinematic camera requires a nonempty target path"))?;
        let anchor = landblock_key(latest.target_seed.placement.pose.landblock_id);
        let player_pivot = reanchor_point(
            latest.visual_pivot.coords,
            landblock_key(latest.visual_pivot.landblock_id),
            anchor,
        );
        let player_heading = heading_from_rotation(latest.target_seed.placement.pose.rotation);
        let is_indoor = latest.target_seed.placement.cell.is_some();

        self.update_velocity(anchor, latest.visual_pivot, duration_seconds);
        let desired_pivot = self.compute_desired_pivot(anchor, player_pivot, secondary_interest);

        let mut diagnostics = KinematicBoomDiagnostics::default();
        let clearance = self.requested_clearance;
        let cast_seed = match settle_cast_origin(
            scene,
            self.profile.placement,
            latest.target_seed.placement,
            clearance.radius,
            &mut diagnostics,
        )? {
            Some(seed) if is_valid_residency(seed.cell, is_indoor, anchor) => seed,
            _ => {
                // Player body itself is currently wedged in solid geometry (e.g., recall landing
                // inside a lifestone); publish a safe stationary fallback at the target seed.
                let pivot = world_point_from_anchor(anchor, desired_pivot)?;
                self.pivot_spring
                    .snap(anchor, desired_pivot, Vector3::zero());
                self.placement = latest.target_seed.placement;
                return Ok(CinematicTickOutput {
                    kind: CinematicTickKind::Reseeded(ClientCameraReseedReason::PlacementRecovery),
                    clearance: self.committed_clearance.unwrap_or(clearance),
                    desired_reach: 0.0,
                    rendered_reach: 0.0,
                    path: stationary_kinematic_boom_path(self.placement, pivot),
                    diagnostics,
                    convergence: KinematicBoomConvergence::Settled,
                });
            }
        };

        let ctx = ShotQueryContext {
            scene,
            anchor,
            cast_seed,
            player_pivot,
            desired_pivot,
            player_heading,
            is_indoor,
            clearance,
            secondary_interest,
        };

        let has_combat_interest = secondary_interest
            .is_some_and(|interest| interest.kind == CameraSecondaryInterestKind::Combat);
        let combat_rearmed = if has_combat_interest {
            let armed = self.combat_absent_seconds >= self.profile.combat_rearm_cooldown_seconds;
            self.combat_absent_seconds = 0.0;
            armed
        } else {
            self.combat_absent_seconds = (self.combat_absent_seconds + duration_seconds)
                .min(self.profile.combat_rearm_cooldown_seconds);
            false
        };

        let needs_initial = self.active_shot.is_none() || self.committed_clearance.is_none();
        if needs_initial {
            return self.perform_cut(
                &ctx,
                ClientCameraReseedReason::InitialPlacement,
                diagnostics,
            );
        }

        let mut shot = self.active_shot.expect("active shot checked above");
        let cam_coords = reanchor_point(
            self.placement.pose.coords,
            landblock_key(self.placement.pose.landblock_id),
            anchor,
        );
        let dist = (cam_coords - player_pivot).length();
        let max_comfort = if is_indoor {
            self.profile.max_indoor_comfort_distance
        } else {
            self.profile.max_outdoor_comfort_distance
        };
        // Never demand more clearance than a cramped-room shot started with.
        let effective_min_comfort = self
            .profile
            .min_comfort_distance
            .min(shot.desired_reach * CRAMPED_MIN_COMFORT_RATIO);
        let hard_residency_invalid = !is_valid_residency(self.placement.cell, is_indoor, anchor);
        let teleported_out_of_range =
            !dist.is_finite() || dist > max_comfort * TELEPORT_COMFORT_MULTIPLIER;

        if dist < effective_min_comfort || dist > max_comfort {
            shot.out_of_range_seconds += duration_seconds;
        } else {
            shot.out_of_range_seconds = 0.0;
        }

        let past_min_hold = shot.elapsed_seconds >= self.profile.min_shot_hold_seconds;
        let soft_combat_cut = past_min_hold
            && combat_rearmed
            && shot.archetype != CinematicShotArchetype::CombatTwoShot;
        let soft_environment_cut = past_min_hold && shot.started_indoor != is_indoor;
        let voluntary_cut = shot.elapsed_seconds >= shot.target_duration_seconds;

        let mut must_cut = hard_residency_invalid
            || teleported_out_of_range
            || shot.out_of_range_seconds >= self.profile.distance_grace_seconds
            || soft_combat_cut
            || soft_environment_cut
            || voluntary_cut;

        // If clearance grew on a stationary shot, re-verify the stationary camera still fits.
        if !must_cut
            && self
                .committed_clearance
                .is_some_and(|committed| clearance.radius > committed.radius)
            && matches!(shot.motion, ShotMotion::Stationary)
        {
            match settle_cast_origin(
                scene,
                self.profile.placement,
                self.placement,
                clearance.radius,
                &mut diagnostics,
            )? {
                Some(reverified) if is_valid_residency(reverified.cell, is_indoor, anchor) => {
                    self.placement = reverified;
                }
                _ => must_cut = true,
            }
        }

        if must_cut {
            return self.perform_cut(&ctx, ClientCameraReseedReason::CinematicCut, diagnostics);
        }

        // Advance the currently held shot smoothly.
        let initial_visual_pivot = self.visual_pivot();
        let smoothed_pivot =
            self.step_pivot_spring(anchor, desired_pivot, player_pivot, duration_seconds);
        let final_visual_pivot = world_point_from_anchor(anchor, smoothed_pivot)?;

        shot.elapsed_seconds += duration_seconds;

        let path = match shot.motion {
            ShotMotion::Stationary => {
                stationary_pan_path(self.placement, initial_visual_pivot, final_visual_pivot)
            }
            ShotMotion::Tracking { offset } => self.advance_moving_camera(
                &ctx,
                player_pivot + offset,
                duration_seconds,
                (initial_visual_pivot, final_visual_pivot),
                &mut shot,
                &mut diagnostics,
            )?,
            ShotMotion::PartialArc {
                radius,
                elevation_offset,
                ref mut current_angle,
                angular_velocity,
                ref mut remaining_sweep,
            } => {
                let step_angle = (angular_velocity.abs() * duration_seconds).min(*remaining_sweep)
                    * angular_velocity.signum();
                *current_angle += step_angle;
                *remaining_sweep = (*remaining_sweep - step_angle.abs()).max(0.0);
                let desired_cam = player_pivot
                    + Vector3::new(
                        current_angle.cos() * radius,
                        current_angle.sin() * radius,
                        elevation_offset,
                    );
                self.advance_moving_camera(
                    &ctx,
                    desired_cam,
                    duration_seconds,
                    (initial_visual_pivot, final_visual_pivot),
                    &mut shot,
                    &mut diagnostics,
                )?
            }
            ShotMotion::LateralDrift { velocity } => {
                let desired_cam =
                    self.camera_spring.position_in(anchor) + velocity * duration_seconds;
                self.advance_moving_camera(
                    &ctx,
                    desired_cam,
                    duration_seconds,
                    (initial_visual_pivot, final_visual_pivot),
                    &mut shot,
                    &mut diagnostics,
                )?
            }
        };

        // Check LOS from the committed camera position back to the player pivot.
        if has_static_los(
            scene,
            self.placement,
            anchor,
            player_pivot,
            &mut diagnostics,
        ) {
            shot.occluded_seconds = 0.0;
        } else {
            shot.occluded_seconds += duration_seconds;
        }

        if shot.occluded_seconds >= self.profile.los_grace_seconds
            || shot.squeezed_seconds >= self.profile.squeeze_grace_seconds
        {
            return self.perform_cut(&ctx, ClientCameraReseedReason::CinematicCut, diagnostics);
        }

        self.active_shot = Some(shot);
        self.committed_clearance = Some(clearance);

        let rendered_reach = placement_distance(self.placement.pose, final_visual_pivot);

        Ok(CinematicTickOutput {
            kind: CinematicTickKind::Advanced,
            clearance,
            desired_reach: shot.desired_reach,
            rendered_reach,
            path,
            diagnostics,
            convergence: KinematicBoomConvergence::Settled,
        })
    }

    fn perform_cut(
        &mut self,
        ctx: &ShotQueryContext<'_>,
        reason: ClientCameraReseedReason,
        mut diagnostics: KinematicBoomDiagnostics,
    ) -> Result<CinematicTickOutput> {
        let chosen = self.select_next_shot(ctx, &mut diagnostics)?;

        let duration_span = (self.profile.target_shot_duration_max
            - self.profile.target_shot_duration_min)
            .max(0.0);
        let target_duration_seconds =
            self.profile.target_shot_duration_min + self.next_unit_f32() * duration_span;

        let chosen_coords = reanchor_point(
            chosen.placement.pose.coords,
            landblock_key(chosen.placement.pose.landblock_id),
            ctx.anchor,
        );
        self.placement = chosen.placement;
        self.camera_spring
            .snap(ctx.anchor, chosen_coords, chosen.initial_velocity);
        self.pivot_spring
            .snap(ctx.anchor, ctx.desired_pivot, Vector3::zero());

        self.active_shot = Some(ActiveShot {
            archetype: chosen.archetype,
            desired_reach: chosen.desired_reach,
            started_indoor: ctx.is_indoor,
            elapsed_seconds: 0.0,
            target_duration_seconds,
            occluded_seconds: 0.0,
            squeezed_seconds: 0.0,
            out_of_range_seconds: 0.0,
            motion: chosen.motion,
        });
        self.last_archetype = Some(chosen.archetype);
        self.last_azimuth_radians = Some(chosen.azimuth_radians);
        self.committed_clearance = Some(ctx.clearance);

        let pivot_world = world_point_from_anchor(ctx.anchor, ctx.desired_pivot)?;
        let rendered_reach = placement_distance(self.placement.pose, pivot_world);

        Ok(CinematicTickOutput {
            kind: CinematicTickKind::Reseeded(reason),
            clearance: ctx.clearance,
            desired_reach: chosen.desired_reach,
            rendered_reach,
            path: stationary_kinematic_boom_path(self.placement, pivot_world),
            diagnostics,
            convergence: KinematicBoomConvergence::Settled,
        })
    }

    fn advance_moving_camera(
        &mut self,
        ctx: &ShotQueryContext<'_>,
        desired_cam: Vector3,
        duration_seconds: f32,
        (initial_visual_pivot, final_visual_pivot): (WorldPosition, WorldPosition),
        shot: &mut ActiveShot,
        diagnostics: &mut KinematicBoomDiagnostics,
    ) -> Result<KinematicBoomPlacedPath> {
        let start_coords = reanchor_point(
            self.placement.pose.coords,
            landblock_key(self.placement.pose.landblock_id),
            ctx.anchor,
        );
        let spring_target = self.camera_spring.step(
            ctx.anchor,
            desired_cam,
            self.profile.position_smooth_time,
            duration_seconds,
        );
        let displacement = spring_target - start_coords;
        let step_len = displacement.length();
        if step_len <= DIRECTION_EPSILON {
            return Ok(stationary_pan_path(
                self.placement,
                initial_visual_pivot,
                final_visual_pivot,
            ));
        }

        diagnostics.continuity_sweeps += 1;
        let sweep = ctx.scene.sweep_sphere(
            StaticSphereSweepRequest {
                anchor: ctx.anchor,
                start: start_coords,
                displacement,
                previous_cell: self.placement.cell,
                radius: ctx.clearance.radius,
                filter: CAMERA_COLLISION_FILTER,
            },
            CollisionQueryPolicy::AllowUncoveredQuery,
        )?;
        diagnostics.collision_proof.include(sweep.unavailable_owner);

        let safe_len = match sweep.value {
            Some(hit) => {
                let allowed =
                    (step_len * hit.time_of_impact - self.profile.surface_clearance).max(0.0);
                if allowed < step_len * MOVING_SWEEP_SQUEEZE_FRACTION {
                    shot.squeezed_seconds += duration_seconds;
                } else {
                    shot.squeezed_seconds = (shot.squeezed_seconds - duration_seconds).max(0.0);
                }
                allowed
            }
            None => {
                shot.squeezed_seconds = (shot.squeezed_seconds - duration_seconds).max(0.0);
                step_len
            }
        };

        let safe_end = start_coords + displacement * (safe_len / step_len);
        let path = match ctx
            .scene
            .environment()
            .transit_motion_path(PlacedMotionPathRequest {
                previous_cell: self.placement.cell,
                anchor: ctx.anchor,
                start: start_coords,
                radius: ctx.clearance.radius,
                waypoints: &[MotionWaypoint {
                    center: safe_end,
                    end_fraction: 1.0,
                    placement: MotionWaypointPlacement::Traverse,
                }],
            }) {
            Ok(path) if !path.has_recovery() => path,
            _ => {
                // Hold stationary on transient transit recovery instead of cutting on tick 1;
                // sustained blocks still trigger a clean cut via `squeeze_grace_seconds`.
                shot.squeezed_seconds += duration_seconds;
                self.camera_spring
                    .snap(ctx.anchor, start_coords, Vector3::zero());
                return Ok(stationary_pan_path(
                    self.placement,
                    initial_visual_pivot,
                    final_visual_pivot,
                ));
            }
        };

        let final_point = path.final_point();
        let committed_cell = final_point.placement().committed_cell();
        if !is_valid_residency(committed_cell, ctx.is_indoor, ctx.anchor) {
            shot.squeezed_seconds += duration_seconds;
            self.camera_spring
                .snap(ctx.anchor, start_coords, Vector3::zero());
            return Ok(stationary_pan_path(
                self.placement,
                initial_visual_pivot,
                final_visual_pivot,
            ));
        }
        let final_pose = pose_from_transit_point(
            ctx.anchor,
            final_point.center(),
            committed_cell,
            self.placement.pose.rotation,
        )?;
        self.placement = KinematicBoomPlacement {
            pose: final_pose,
            cell: committed_cell,
        };
        self.camera_spring
            .set_position_clamped(ctx.anchor, final_point.center());

        serialize_kinematic_boom_path(&path, initial_visual_pivot, final_visual_pivot)
    }

    fn select_next_shot(
        &mut self,
        ctx: &ShotQueryContext<'_>,
        diagnostics: &mut KinematicBoomDiagnostics,
    ) -> Result<ShotCandidate> {
        let horizontal_speed = self.smoothed_velocity.x.hypot(self.smoothed_velocity.y);
        let travel_dir = if horizontal_speed > TRAVEL_DIRECTION_MIN_SPEED {
            Vector3::new(
                self.smoothed_velocity.x / horizontal_speed,
                self.smoothed_velocity.y / horizontal_speed,
                0.0,
            )
        } else {
            ctx.player_heading
        };
        let basis = CutBasis {
            horizontal_speed,
            travel_dir,
            lateral: Vector3::new(-travel_dir.y, travel_dir.x, 0.0),
            side_sign: if self.next_unit_f32() < 0.5 {
                1.0
            } else {
                -1.0
            },
        };

        let mut best: Option<ShotCandidate> = None;
        self.consider_combat_two_shot(ctx, &basis, diagnostics, &mut best)?;
        self.consider_tripod_pass_by(ctx, &basis, diagnostics, &mut best)?;
        if ctx.is_indoor {
            self.consider_high_corner_mounts(ctx, &basis, diagnostics, &mut best)?;
        }
        self.consider_damped_tracking(ctx, &basis, diagnostics, &mut best)?;
        self.consider_slow_partial_arc(ctx, &basis, diagnostics, &mut best)?;

        match best {
            Some(winner) => Ok(winner),
            None => self.cramped_room_fallback(ctx, diagnostics),
        }
    }

    fn consider_combat_two_shot(
        &self,
        ctx: &ShotQueryContext<'_>,
        basis: &CutBasis,
        diagnostics: &mut KinematicBoomDiagnostics,
        best: &mut Option<ShotCandidate>,
    ) -> Result<()> {
        let Some(interest) = ctx
            .secondary_interest
            .filter(|i| i.kind == CameraSecondaryInterestKind::Combat)
        else {
            return Ok(());
        };
        let target_coords = reanchor_point(
            interest.position.coords,
            landblock_key(interest.position.landblock_id),
            ctx.anchor,
        );
        let to_target = target_coords - ctx.player_pivot;
        let horiz_dist = to_target.x.hypot(to_target.y);
        if !(COMBAT_TWO_SHOT_MIN_TARGET_DIST..=COMBAT_TWO_SHOT_MAX_TARGET_DIST)
            .contains(&horiz_dist)
        {
            return Ok(());
        }
        let axis = Vector3::new(to_target.x / horiz_dist, to_target.y / horiz_dist, 0.0);
        let perp = Vector3::new(-axis.y, axis.x, 0.0);
        let frame = if ctx.is_indoor {
            COMBAT_TWO_SHOT_INDOOR_FRAME
        } else {
            COMBAT_TWO_SHOT_OUTDOOR_FRAME
        };
        for sign in [basis.side_sign, -basis.side_sign] {
            let desired = ctx.player_pivot
                + perp * (sign * frame.lateral_distance * COMBAT_TWO_SHOT_LATERAL_FACTOR)
                - axis * (frame.back_distance * COMBAT_TWO_SHOT_BACK_FACTOR)
                + Vector3::new(0.0, 0.0, frame.elevation);
            if let Some(mut candidate) = self.evaluate_candidate(
                ctx,
                desired,
                CinematicShotArchetype::CombatTwoShot,
                diagnostics,
            )? {
                let drift_speed = if candidate.desired_reach > COMBAT_TWO_SHOT_DRIFT_MIN_REACH {
                    COMBAT_TWO_SHOT_DRIFT_SPEED
                } else {
                    0.0
                };
                if drift_speed > 0.0 {
                    let velocity = perp * (-sign * drift_speed);
                    candidate.motion = ShotMotion::LateralDrift { velocity };
                    candidate.initial_velocity = velocity;
                }
                candidate.score += COMBAT_TWO_SHOT_BASE_BONUS;
                if has_static_los(
                    ctx.scene,
                    candidate.placement,
                    ctx.anchor,
                    target_coords + Vector3::new(0.0, 0.0, SECONDARY_COMBAT_LOS_HEIGHT_OFFSET),
                    diagnostics,
                ) {
                    candidate.score += COMBAT_TWO_SHOT_TARGET_LOS_BONUS;
                }
                consider_candidate(best, candidate);
            }
        }
        Ok(())
    }

    fn consider_tripod_pass_by(
        &self,
        ctx: &ShotQueryContext<'_>,
        basis: &CutBasis,
        diagnostics: &mut KinematicBoomDiagnostics,
        best: &mut Option<ShotCandidate>,
    ) -> Result<()> {
        if basis.horizontal_speed <= TRIPOD_PASS_BY_MIN_SPEED {
            return Ok(());
        }
        let preset = if ctx.is_indoor {
            TRIPOD_PASS_BY_INDOOR
        } else {
            TRIPOD_PASS_BY_OUTDOOR
        };
        let lead = (basis.horizontal_speed * preset.lead_time_seconds)
            .clamp(preset.lead_min, preset.lead_max);
        for sign in [basis.side_sign, -basis.side_sign] {
            let desired = ctx.player_pivot
                + basis.travel_dir * lead
                + basis.lateral * (sign * preset.lateral_distance)
                + Vector3::new(0.0, 0.0, preset.elevation);
            if let Some(mut candidate) = self.evaluate_candidate(
                ctx,
                desired,
                CinematicShotArchetype::TripodPassBy,
                diagnostics,
            )? {
                candidate.score += TRIPOD_PASS_BY_SCORE_BONUS;
                consider_candidate(best, candidate);
            }
        }
        Ok(())
    }

    fn consider_high_corner_mounts(
        &mut self,
        ctx: &ShotQueryContext<'_>,
        basis: &CutBasis,
        diagnostics: &mut KinematicBoomDiagnostics,
        best: &mut Option<ShotCandidate>,
    ) -> Result<()> {
        let base_phase = self.next_unit_f32() * std::f32::consts::TAU;
        let step_radians = std::f32::consts::TAU / (HIGH_CORNER_AZIMUTH_STEPS as f32);
        for step in 0..HIGH_CORNER_AZIMUTH_STEPS {
            let angle = base_phase + (step as f32) * step_radians;
            for elev_angle in HIGH_CORNER_ELEVATION_RADIANS {
                let cos_e = elev_angle.cos();
                let dir = Vector3::new(angle.cos() * cos_e, angle.sin() * cos_e, elev_angle.sin());
                let desired = ctx.player_pivot + dir * HIGH_CORNER_PROBE_REACH;
                if let Some(mut candidate) = self.evaluate_candidate(
                    ctx,
                    desired,
                    CinematicShotArchetype::HighCornerMount,
                    diagnostics,
                )? {
                    let cam_coords = reanchor_point(
                        candidate.placement.pose.coords,
                        landblock_key(candidate.placement.pose.landblock_id),
                        ctx.anchor,
                    );
                    let height_above = cam_coords.z - ctx.player_pivot.z;
                    let to_cam = cam_coords - ctx.player_pivot;
                    let forward_dot = (to_cam.x * basis.travel_dir.x
                        + to_cam.y * basis.travel_dir.y)
                        / to_cam.length().max(1.0);
                    candidate.score += HIGH_CORNER_BASE_BONUS
                        + (height_above.clamp(0.0, HIGH_CORNER_HEIGHT_CAP)
                            * HIGH_CORNER_HEIGHT_WEIGHT)
                        + forward_dot * HIGH_CORNER_FORWARD_DOT_WEIGHT;
                    consider_candidate(best, candidate);
                }
            }
        }
        Ok(())
    }

    fn consider_damped_tracking(
        &self,
        ctx: &ShotQueryContext<'_>,
        basis: &CutBasis,
        diagnostics: &mut KinematicBoomDiagnostics,
        best: &mut Option<ShotCandidate>,
    ) -> Result<()> {
        let presets = if ctx.is_indoor {
            INDOOR_TRACKING_PRESETS
        } else {
            OUTDOOR_TRACKING_PRESETS
        };
        for preset in presets {
            let offset = basis.travel_dir * preset.forward
                + basis.lateral * (basis.side_sign * preset.lateral)
                + Vector3::new(0.0, 0.0, preset.elevation);
            if let Some(mut candidate) = self.evaluate_candidate(
                ctx,
                ctx.player_pivot + offset,
                CinematicShotArchetype::DampedTracking,
                diagnostics,
            )? {
                let cam_coords = reanchor_point(
                    candidate.placement.pose.coords,
                    landblock_key(candidate.placement.pose.landblock_id),
                    ctx.anchor,
                );
                candidate.motion = ShotMotion::Tracking {
                    offset: cam_coords - ctx.player_pivot,
                };
                candidate.initial_velocity = self.smoothed_velocity;
                candidate.score += preset.score_bonus;
                consider_candidate(best, candidate);
            }
        }
        Ok(())
    }

    fn consider_slow_partial_arc(
        &mut self,
        ctx: &ShotQueryContext<'_>,
        basis: &CutBasis,
        diagnostics: &mut KinematicBoomDiagnostics,
        best: &mut Option<ShotCandidate>,
    ) -> Result<()> {
        let preset = if ctx.is_indoor {
            PARTIAL_ARC_INDOOR
        } else {
            PARTIAL_ARC_OUTDOOR
        };
        let bonus = if basis.horizontal_speed < PARTIAL_ARC_IDLE_SPEED_THRESHOLD {
            preset.idle_bonus
        } else {
            preset.moving_bonus
        };
        let base_angle = self.next_unit_f32() * std::f32::consts::TAU;
        let step_radians = std::f32::consts::TAU / (PARTIAL_ARC_AZIMUTH_STEPS as f32);
        for step in 0..PARTIAL_ARC_AZIMUTH_STEPS {
            let angle = base_angle + (step as f32) * step_radians;
            let desired = ctx.player_pivot
                + Vector3::new(
                    angle.cos() * preset.radius,
                    angle.sin() * preset.radius,
                    preset.elevation,
                );
            if let Some(mut candidate) = self.evaluate_candidate(
                ctx,
                desired,
                CinematicShotArchetype::SlowPartialArc,
                diagnostics,
            )? {
                let cam_coords = reanchor_point(
                    candidate.placement.pose.coords,
                    landblock_key(candidate.placement.pose.landblock_id),
                    ctx.anchor,
                );
                let rel = cam_coords - ctx.player_pivot;
                let actual_radius = rel.x.hypot(rel.y);
                if actual_radius >= PARTIAL_ARC_MIN_RADIUS {
                    let actual_angle = rel.y.atan2(rel.x);
                    let angular_velocity =
                        basis.side_sign * PARTIAL_ARC_SPEED_DEGREES_PER_SEC.to_radians();
                    candidate.motion = ShotMotion::PartialArc {
                        radius: actual_radius,
                        elevation_offset: rel.z,
                        current_angle: actual_angle,
                        angular_velocity,
                        remaining_sweep: PARTIAL_ARC_MAX_SWEEP_DEGREES.to_radians(),
                    };
                    candidate.initial_velocity = Vector3::new(
                        -actual_angle.sin() * actual_radius * angular_velocity,
                        actual_angle.cos() * actual_radius * angular_velocity,
                        0.0,
                    );
                    candidate.score += bonus;
                    consider_candidate(best, candidate);
                }
            }
        }
        Ok(())
    }

    /// Guaranteed safe fallback for ultra-cramped rooms/alcoves: pick the longest clear radial
    /// sweep among 8 directions around the player so we never fail to produce a valid camera.
    fn cramped_room_fallback(
        &self,
        ctx: &ShotQueryContext<'_>,
        diagnostics: &mut KinematicBoomDiagnostics,
    ) -> Result<ShotCandidate> {
        let mut fallback = ShotCandidate {
            archetype: CinematicShotArchetype::DampedTracking,
            placement: ctx.cast_seed,
            desired_reach: 0.0,
            azimuth_radians: 0.0,
            motion: ShotMotion::Stationary,
            initial_velocity: Vector3::zero(),
            score: -1.0,
        };
        let step_radians = std::f32::consts::TAU / (CRAMPED_FALLBACK_DIRECTIONS as f32);
        for step in 0..CRAMPED_FALLBACK_DIRECTIONS {
            let angle = (step as f32) * step_radians;
            let desired = ctx.player_pivot
                + Vector3::new(
                    angle.cos() * CRAMPED_FALLBACK_REACH,
                    angle.sin() * CRAMPED_FALLBACK_REACH,
                    CRAMPED_FALLBACK_ELEVATION,
                );
            if let Some(placement) = cast_candidate_placement(
                ctx,
                desired,
                self.profile.surface_clearance,
                CRAMPED_FALLBACK_WALL_MARGIN,
                diagnostics,
            )? {
                if !is_valid_residency(placement.cell, ctx.is_indoor, ctx.anchor) {
                    continue;
                }
                let coords = reanchor_point(
                    placement.pose.coords,
                    landblock_key(placement.pose.landblock_id),
                    ctx.anchor,
                );
                let dist = (coords - ctx.player_pivot).length();
                if dist > fallback.score {
                    fallback = ShotCandidate {
                        archetype: CinematicShotArchetype::DampedTracking,
                        placement,
                        desired_reach: dist,
                        azimuth_radians: angle,
                        motion: ShotMotion::Stationary,
                        initial_velocity: Vector3::zero(),
                        score: dist,
                    };
                }
            }
        }
        Ok(fallback)
    }

    fn evaluate_candidate(
        &self,
        ctx: &ShotQueryContext<'_>,
        desired_coords: Vector3,
        archetype: CinematicShotArchetype,
        diagnostics: &mut KinematicBoomDiagnostics,
    ) -> Result<Option<ShotCandidate>> {
        let Some(placement) = cast_candidate_placement(
            ctx,
            desired_coords,
            self.profile.surface_clearance,
            self.profile.wall_pullback_margin,
            diagnostics,
        )?
        else {
            return Ok(None);
        };

        if !is_valid_residency(placement.cell, ctx.is_indoor, ctx.anchor) {
            return Ok(None);
        }

        let cam_coords = reanchor_point(
            placement.pose.coords,
            landblock_key(placement.pose.landblock_id),
            ctx.anchor,
        );
        let rel = cam_coords - ctx.player_pivot;
        let dist = rel.length();
        let min_dist = if ctx.is_indoor {
            CANDIDATE_MIN_DIST_INDOOR
        } else {
            CANDIDATE_MIN_DIST_OUTDOOR
        };
        let max_dist = if ctx.is_indoor {
            self.profile.max_indoor_comfort_distance * CANDIDATE_MAX_COMFORT_FRACTION
        } else {
            self.profile.max_outdoor_comfort_distance * CANDIDATE_MAX_COMFORT_FRACTION
        };
        if dist < min_dist || dist > max_dist {
            return Ok(None);
        }

        if !has_static_los(
            ctx.scene,
            placement,
            ctx.anchor,
            ctx.player_pivot,
            diagnostics,
        ) {
            return Ok(None);
        }

        let azimuth_radians = rel.y.atan2(rel.x);
        let ideal_dist = if ctx.is_indoor {
            CANDIDATE_IDEAL_DIST_INDOOR
        } else {
            CANDIDATE_IDEAL_DIST_OUTDOOR
        };
        let mut score = CANDIDATE_DISTANCE_SCORE_PEAK
            - ((dist - ideal_dist).abs() / ideal_dist).min(CANDIDATE_DISTANCE_SCORE_PEAK);
        if self.last_archetype == Some(archetype) {
            score -= CANDIDATE_REPEAT_ARCHETYPE_PENALTY;
        }
        if let Some(prev_az) = self.last_azimuth_radians {
            let delta = shortest_angle_delta(prev_az, azimuth_radians).abs();
            if delta < self.profile.min_azimuth_separation_radians {
                score -= CANDIDATE_NARROW_AZIMUTH_PENALTY;
            } else {
                score += (delta / std::f32::consts::PI) * CANDIDATE_WIDE_AZIMUTH_BONUS;
            }
        }

        Ok(Some(ShotCandidate {
            archetype,
            placement,
            desired_reach: dist,
            azimuth_radians,
            motion: ShotMotion::Stationary,
            initial_velocity: Vector3::zero(),
            score,
        }))
    }

    fn update_velocity(&mut self, anchor: Guid, current_pivot: WorldPosition, dt: f32) {
        if let Some(prev) = self.last_player_pivot {
            let prev_coords = reanchor_point(prev.coords, landblock_key(prev.landblock_id), anchor);
            let curr_coords = reanchor_point(
                current_pivot.coords,
                landblock_key(current_pivot.landblock_id),
                anchor,
            );
            let raw_vel = (curr_coords - prev_coords) * (1.0 / dt.max(1.0e-4));
            // Ignore teleport-sized spikes so velocity stays representative of locomotion.
            if raw_vel.length_squared()
                <= VELOCITY_TELEPORT_SPIKE_SPEED * VELOCITY_TELEPORT_SPIKE_SPEED
            {
                let alpha = 1.0 - (-dt / VELOCITY_EMA_TAU_SECONDS).exp();
                self.smoothed_velocity =
                    self.smoothed_velocity + (raw_vel - self.smoothed_velocity) * alpha;
            }
        }
        self.last_player_pivot = Some(current_pivot);
    }

    fn compute_desired_pivot(
        &self,
        anchor: Guid,
        player_pivot: Vector3,
        secondary_interest: Option<CameraSecondaryInterest>,
    ) -> Vector3 {
        let Some(interest) = secondary_interest else {
            return player_pivot;
        };
        let target_coords = reanchor_point(
            interest.position.coords,
            landblock_key(interest.position.landblock_id),
            anchor,
        ) + Vector3::new(0.0, 0.0, SECONDARY_TARGET_PIVOT_HEIGHT_OFFSET);
        let delta = target_coords - player_pivot;
        let dist = delta.length();
        if !dist.is_finite()
            || dist <= DIRECTION_EPSILON
            || dist > SECONDARY_COMBAT_TARGET_MAX_DISTANCE
        {
            return player_pivot;
        }
        let weight = match interest.kind {
            CameraSecondaryInterestKind::Combat => self.profile.combat_pivot_bias_weight,
            CameraSecondaryInterestKind::IdleFocal => self.profile.idle_focal_pivot_bias_weight,
        };
        player_pivot + clamp_length(delta * weight, self.profile.max_secondary_pivot_bias)
    }

    fn step_pivot_spring(
        &mut self,
        anchor: Guid,
        desired_pivot: Vector3,
        player_pivot: Vector3,
        dt: f32,
    ) -> Vector3 {
        let stepped =
            self.pivot_spring
                .step(anchor, desired_pivot, self.profile.pivot_smooth_time, dt);
        let offset = stepped - desired_pivot;
        let max_lag = self.profile.max_pivot_lag;
        let clamped = if offset.length_squared() > max_lag * max_lag {
            let pos = desired_pivot + clamp_length(offset, max_lag);
            self.pivot_spring.set_position_clamped(anchor, pos);
            pos
        } else {
            stepped
        };
        let from_player = clamped - player_pivot;
        let hard_bound = self.profile.max_secondary_pivot_bias + self.profile.max_pivot_lag;
        if from_player.length_squared() > hard_bound * hard_bound {
            let pos = player_pivot + clamp_length(from_player, hard_bound);
            self.pivot_spring.set_position_clamped(anchor, pos);
            pos
        } else {
            clamped
        }
    }

    fn next_unit_f32(&mut self) -> f32 {
        // Deterministic splitmix64 step; avoids external RNG dependencies and keeps tests repeatable.
        self.rng_state = self.rng_state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.rng_state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        ((z >> 40) as f32) / ((1u32 << 24) as f32)
    }
}

/// Indoor shots must remain inside a resident EnvCell of the player's landblock so portal culling
/// never loses the player's room or leaks into empty dungeon void.
fn is_valid_residency(cell: Option<Guid>, is_indoor: bool, anchor: Guid) -> bool {
    !is_indoor || cell.is_some_and(|committed| landblock_key(committed) == anchor)
}

fn stationary_pan_path(
    placement: KinematicBoomPlacement,
    initial_visual_pivot: WorldPosition,
    final_visual_pivot: WorldPosition,
) -> KinematicBoomPlacedPath {
    KinematicBoomPlacedPath {
        initial: KinematicBoomPathPoint {
            position: placement.pose.into(),
            visual_pivot: initial_visual_pivot.into(),
        },
        legs: vec![KinematicBoomPathLeg {
            end_fraction: 1.0,
            end: KinematicBoomPathPoint {
                position: placement.pose.into(),
                visual_pivot: final_visual_pivot.into(),
            },
        }],
    }
}

fn consider_candidate(best: &mut Option<ShotCandidate>, candidate: ShotCandidate) {
    if best
        .as_ref()
        .is_none_or(|current| candidate.score > current.score)
    {
        *best = Some(candidate);
    }
}

fn settle_cast_origin(
    scene: &dyn SphereCollisionQuery,
    config: FreeSphereSettleConfig,
    placement: KinematicBoomPlacement,
    radius: f32,
    diagnostics: &mut KinematicBoomDiagnostics,
) -> Result<Option<KinematicBoomPlacement>> {
    let settled = settle_free_sphere_with_policy(
        scene,
        config,
        FreeSphereState {
            pose: placement.pose,
            cell: placement.cell,
            radius,
        },
        CAMERA_COLLISION_FILTER,
        CollisionQueryPolicy::AllowUncoveredQuery,
    )?;
    Ok(match settled {
        FreeSphereSettleOutcome::Settled {
            body,
            contact_passes,
            unavailable_owner,
            ..
        } => {
            diagnostics.contact_passes += contact_passes;
            diagnostics.collision_proof.include(unavailable_owner);
            Some(KinematicBoomPlacement {
                pose: body.pose,
                cell: body.cell,
            })
        }
        FreeSphereSettleOutcome::BudgetExceeded {
            contact_passes,
            unavailable_owner,
        }
        | FreeSphereSettleOutcome::RecoveryUnavailable {
            contact_passes,
            unavailable_owner,
        } => {
            diagnostics.contact_passes += contact_passes;
            diagnostics.collision_proof.include(unavailable_owner);
            None
        }
    })
}

fn cast_candidate_placement(
    ctx: &ShotQueryContext<'_>,
    desired_coords: Vector3,
    surface_clearance: f32,
    wall_pullback_margin: f32,
    diagnostics: &mut KinematicBoomDiagnostics,
) -> Result<Option<KinematicBoomPlacement>> {
    let seed_coords = reanchor_point(
        ctx.cast_seed.pose.coords,
        landblock_key(ctx.cast_seed.pose.landblock_id),
        ctx.anchor,
    );
    let ray = desired_coords - seed_coords;
    let ray_len = ray.length();
    if !ray_len.is_finite() || ray_len <= DIRECTION_EPSILON {
        return Ok(None);
    }

    diagnostics.clearance_sweeps += 1;
    let sweep = ctx.scene.sweep_sphere(
        StaticSphereSweepRequest {
            anchor: ctx.anchor,
            start: seed_coords,
            displacement: ray,
            previous_cell: ctx.cast_seed.cell,
            radius: ctx.clearance.radius,
            filter: CAMERA_COLLISION_FILTER,
        },
        CollisionQueryPolicy::AllowUncoveredQuery,
    )?;
    diagnostics.collision_proof.include(sweep.unavailable_owner);

    let safe_dist = match sweep.value {
        Some(hit) => {
            (ray_len * hit.time_of_impact - surface_clearance - wall_pullback_margin).max(0.0)
        }
        None => ray_len,
    };
    if safe_dist <= DIRECTION_EPSILON {
        return Ok(None);
    }

    let safe_point = seed_coords + ray * (safe_dist / ray_len);
    let Ok(path) = ctx
        .scene
        .environment()
        .transit_motion_path(PlacedMotionPathRequest {
            previous_cell: ctx.cast_seed.cell,
            anchor: ctx.anchor,
            start: seed_coords,
            radius: ctx.clearance.radius,
            waypoints: &[MotionWaypoint {
                center: safe_point,
                end_fraction: 1.0,
                placement: MotionWaypointPlacement::Traverse,
            }],
        })
    else {
        return Ok(None);
    };
    if path.has_recovery() {
        return Ok(None);
    }

    let final_point = path.final_point();
    let cell = final_point.placement().committed_cell();
    let pose = pose_from_transit_point(
        ctx.anchor,
        final_point.center(),
        cell,
        ctx.cast_seed.pose.rotation,
    )?;
    Ok(Some(KinematicBoomPlacement { pose, cell }))
}

fn has_static_los(
    scene: &dyn SphereCollisionQuery,
    camera: KinematicBoomPlacement,
    anchor: Guid,
    target_coords_in_anchor: Vector3,
    diagnostics: &mut KinematicBoomDiagnostics,
) -> bool {
    let cam_coords = reanchor_point(
        camera.pose.coords,
        landblock_key(camera.pose.landblock_id),
        anchor,
    );
    let delta = target_coords_in_anchor - cam_coords;
    let dist = delta.length();
    if !dist.is_finite() || dist <= 0.15 {
        return true;
    }
    let dir = delta * (1.0 / dist);
    // Stop slightly before the target pivot to avoid self-grazing near floors/props.
    let max_distance = (dist - 0.12).max(0.05);
    match scene.environment().cast_static_surface_ray_with_policy(
        StaticSurfaceRayRequest {
            anchor,
            start: cam_coords,
            direction: dir,
            maximum_distance: max_distance,
            previous_cell: camera.cell,
            filter: CAMERA_COLLISION_FILTER,
        },
        CollisionQueryPolicy::AllowUncoveredQuery,
    ) {
        Ok(result) => {
            diagnostics
                .collision_proof
                .include(result.unavailable_owner);
            result.value.is_none()
        }
        Err(_) => false,
    }
}

fn pose_from_transit_point(
    anchor: Guid,
    center: Vector3,
    cell: Option<Guid>,
    rotation: Quaternion,
) -> Result<WorldPosition> {
    let mut pose = WorldPosition {
        landblock_id: anchor,
        coords: center,
        rotation,
    };
    if let Some(cell) = cell {
        let cell_owner = landblock_key(cell);
        pose.coords = reanchor_point(pose.coords, anchor, cell_owner);
        pose.landblock_id = cell;
    } else {
        pose = pose.normalize_outdoor_landblock_frame()?;
    }
    Ok(pose)
}

fn world_point_from_anchor(anchor: Guid, coords: Vector3) -> Result<WorldPosition> {
    Ok(WorldPosition {
        landblock_id: landblock_key(anchor),
        coords,
        rotation: Quaternion::identity(),
    }
    .normalize_outdoor_landblock_frame()?)
}

fn is_indoor_landblock(id: Guid) -> bool {
    let cell = id.0 & 0xffff;
    cell >= 0x0100 && cell != 0xffff
}

fn compatible_world_delta(from: WorldPosition, to: WorldPosition) -> Option<Vector3> {
    let from_indoor = is_indoor_landblock(from.landblock_id);
    if from_indoor != is_indoor_landblock(to.landblock_id) {
        return None;
    }
    let from_owner = landblock_key(from.landblock_id);
    let to_owner = landblock_key(to.landblock_id);
    if from_indoor && from_owner != to_owner {
        return None;
    }
    let to_in_from = reanchor_point(to.coords, to_owner, from_owner);
    Some(to_in_from - from.coords)
}

fn placement_distance(a: WorldPosition, b: WorldPosition) -> f32 {
    let owner = landblock_key(a.landblock_id);
    let a_coords = reanchor_point(a.coords, landblock_key(a.landblock_id), owner);
    let b_coords = reanchor_point(b.coords, landblock_key(b.landblock_id), owner);
    (a_coords - b_coords).length()
}

fn heading_from_rotation(rotation: Quaternion) -> Vector3 {
    let forward = rotation.rotate_vector(Vector3::new(0.0, 1.0, 0.0));
    let len = forward.x.hypot(forward.y);
    if len > DIRECTION_EPSILON {
        Vector3::new(forward.x / len, forward.y / len, 0.0)
    } else {
        Vector3::new(0.0, 1.0, 0.0)
    }
}

fn clamp_length(vector: Vector3, max_length: f32) -> Vector3 {
    let len_sq = vector.length_squared();
    if len_sq > max_length * max_length && len_sq > 0.0 {
        vector * (max_length / len_sq.sqrt())
    } else {
        vector
    }
}

fn shortest_angle_delta(from: f32, to: f32) -> f32 {
    (to - from + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinematic_boom::KinematicBoomTargetSeed;
    use holtburger_common::Plane;
    use holtburger_content::{
        CellVolume, LandblockColliders, LandblockCollisionAsset, LandblockTerrain,
        TERRAIN_GRID_CELLS, TerrainCellDiagonals, TerrainCollisionSurface,
    };
    use holtburger_world::CollisionScene;

    const OUTDOOR_OWNER: Guid = Guid(0xda55_ffff);
    const INDOOR_CELL: Guid = Guid(0x0100_0100);
    const INDOOR_OWNER: Guid = Guid(0x0100_ffff);

    fn flat_outdoor_scene(owner: Guid) -> CollisionScene {
        let side = TERRAIN_GRID_CELLS + 1;
        let terrain = TerrainCollisionSurface::from_terrain(&LandblockTerrain {
            grid_size: side,
            tile_size: 24.0,
            height_indices: vec![0; side * side],
            heights: vec![0.0; side * side],
            terrain_samples: vec![0; side * side],
            cell_diagonals: TerrainCellDiagonals::for_landblock(owner.0),
        })
        .unwrap();
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain,
                static_geometry: LandblockColliders::default(),
            })
            .unwrap();
        scene
    }

    fn indoor_box_scene(half_xy: f32, height: f32) -> CollisionScene {
        let planes = vec![
            Plane {
                normal: Vector3::new(1.0, 0.0, 0.0),
                d: half_xy,
            },
            Plane {
                normal: Vector3::new(-1.0, 0.0, 0.0),
                d: half_xy,
            },
            Plane {
                normal: Vector3::new(0.0, 1.0, 0.0),
                d: half_xy,
            },
            Plane {
                normal: Vector3::new(0.0, -1.0, 0.0),
                d: half_xy,
            },
            Plane {
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: 0.0,
            },
            Plane {
                normal: Vector3::new(0.0, 0.0, -1.0),
                d: height,
            },
        ];
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: INDOOR_OWNER.0,
                terrain: TerrainCollisionSurface::empty(),
                static_geometry: LandblockColliders::new(
                    Vec::new(),
                    vec![CellVolume {
                        visibility: holtburger_content::CellVisibility {
                            visible_cell_selectors: Vec::new(),
                            seen_outside: false,
                        },
                        cell_selector: (INDOOR_CELL.0 & 0xffff) as u16,
                        placement: holtburger_content::LandblockPlacement {
                            origin: Vector3::zero(),
                            orientation: Quaternion::identity(),
                        },
                        planes,
                        portals: Vec::new(),
                    }],
                ),
            })
            .unwrap();
        scene
    }

    fn target_sample(
        landblock_id: Guid,
        coords: Vector3,
        cell: Option<Guid>,
    ) -> KinematicBoomTargetSample {
        let pose = WorldPosition {
            landblock_id,
            coords,
            rotation: Quaternion::identity(),
        };
        let pivot = WorldPosition {
            landblock_id,
            coords: coords + Vector3::new(0.0, 0.0, 1.5),
            rotation: Quaternion::identity(),
        };
        KinematicBoomTargetSample {
            end_fraction: 1.0,
            visual_pivot: pivot,
            target_seed: KinematicBoomTargetSeed {
                placement: KinematicBoomPlacement { pose, cell },
            },
        }
    }

    #[test]
    fn critically_damped_spring_converges_without_overshoot_and_across_landblocks() {
        let start = WorldPosition {
            landblock_id: Guid(0xda55_ffff),
            coords: Vector3::new(190.0, 50.0, 2.0),
            rotation: Quaternion::identity(),
        };
        let mut spring = CriticallyDampedSpring3::new(start, Vector3::zero());
        let next_owner = Guid(0xdb55_ffff);
        let target_in_next = Vector3::new(8.0, 50.0, 2.0);
        let mut prev_x = -2.0_f32;
        for _ in 0..120 {
            let pos = spring.step(next_owner, target_in_next, 0.30, 1.0 / 60.0);
            assert!(pos.x >= prev_x - 1.0e-5, "must advance monotonically");
            assert!(pos.x <= target_in_next.x + 1.0e-4, "must not overshoot");
            prev_x = pos.x;
        }
        assert!((prev_x - target_in_next.x).abs() < 0.02);
    }

    #[test]
    fn outdoor_director_selects_cleared_shot_and_advances_smoothly() {
        let scene = flat_outdoor_scene(OUTDOOR_OWNER);
        let sample = target_sample(OUTDOOR_OWNER, Vector3::new(96.0, 96.0, 0.5), None);
        let clearance = KinematicBoomClearance {
            revision: 1,
            radius: 0.25,
        };
        let mut director = CinematicCameraController::new(
            CinematicCameraProfile::default(),
            sample.visual_pivot,
            sample.target_seed.placement,
            clearance,
        );
        let first = director
            .advance(&scene, 1.0 / 60.0, &[sample], None)
            .unwrap();
        assert_eq!(
            first.kind,
            CinematicTickKind::Reseeded(ClientCameraReseedReason::InitialPlacement)
        );
        assert!(first.rendered_reach >= 2.0);

        let second = director
            .advance(&scene, 1.0 / 60.0, &[sample], None)
            .unwrap();
        assert_eq!(second.kind, CinematicTickKind::Advanced);
        assert!(second.rendered_reach >= 2.0);
    }

    #[test]
    fn indoor_director_stays_inside_room_bounds_and_selects_valid_cell() {
        let scene = indoor_box_scene(6.0, 4.5);
        let sample = target_sample(INDOOR_CELL, Vector3::new(0.0, 0.0, 0.5), Some(INDOOR_CELL));
        let clearance = KinematicBoomClearance {
            revision: 1,
            radius: 0.20,
        };
        let mut director = CinematicCameraController::new(
            CinematicCameraProfile::default(),
            sample.visual_pivot,
            sample.target_seed.placement,
            clearance,
        );
        let tick = director
            .advance(&scene, 1.0 / 60.0, &[sample], None)
            .unwrap();
        assert_eq!(director.camera().cell, Some(INDOOR_CELL));
        let pos = director.camera().pose.coords;
        assert!(pos.x.abs() < 6.0 && pos.y.abs() < 6.0);
        assert!(pos.z > 0.0 && pos.z < 4.5);
        assert!(tick.rendered_reach >= 1.5);
    }

    #[test]
    fn secondary_combat_interest_biases_pivot_within_clamp_and_selects_two_shot() {
        let scene = flat_outdoor_scene(OUTDOOR_OWNER);
        let sample = target_sample(OUTDOOR_OWNER, Vector3::new(96.0, 96.0, 0.5), None);
        let clearance = KinematicBoomClearance {
            revision: 1,
            radius: 0.25,
        };
        let profile = CinematicCameraProfile::default();
        let mut director = CinematicCameraController::new(
            profile,
            sample.visual_pivot,
            sample.target_seed.placement,
            clearance,
        );
        let distant_combat = CameraSecondaryInterest {
            position: WorldPosition {
                landblock_id: OUTDOOR_OWNER,
                coords: Vector3::new(116.0, 96.0, 0.5),
                rotation: Quaternion::identity(),
            },
            kind: CameraSecondaryInterestKind::Combat,
        };
        director
            .advance(&scene, 1.0 / 60.0, &[sample], Some(distant_combat))
            .unwrap();
        let pivot_offset = (director.visual_pivot().coords - sample.visual_pivot.coords).length();
        assert!(
            pivot_offset > 1.0,
            "secondary interest should pull pivot toward target"
        );
        assert!(
            pivot_offset <= profile.max_secondary_pivot_bias + 1.0e-3,
            "pivot bias must stay strictly clamped to keep player framed"
        );

        let close_combat = CameraSecondaryInterest {
            position: WorldPosition {
                landblock_id: OUTDOOR_OWNER,
                coords: Vector3::new(104.0, 96.0, 0.5),
                rotation: Quaternion::identity(),
            },
            kind: CameraSecondaryInterestKind::Combat,
        };
        let mut close_director = CinematicCameraController::new(
            profile,
            sample.visual_pivot,
            sample.target_seed.placement,
            clearance,
        );
        close_director
            .advance(&scene, 1.0 / 60.0, &[sample], Some(close_combat))
            .unwrap();
        assert_eq!(
            close_director.active_archetype(),
            Some(CinematicShotArchetype::CombatTwoShot)
        );
    }

    #[test]
    fn target_path_invalidation_holds_shot_unless_player_teleports_out_of_frame() {
        let scene = flat_outdoor_scene(OUTDOOR_OWNER);
        let sample = target_sample(OUTDOOR_OWNER, Vector3::new(96.0, 96.0, 0.5), None);
        let clearance = KinematicBoomClearance {
            revision: 1,
            radius: 0.25,
        };
        let mut director = CinematicCameraController::new(
            CinematicCameraProfile::default(),
            sample.visual_pivot,
            sample.target_seed.placement,
            clearance,
        );
        director
            .advance(&scene, 1.0 / 60.0, &[sample], None)
            .unwrap();

        // Repeated small server position corrections must not trigger alternating cuts.
        for step in 1..=10 {
            director.invalidate_target_path();
            let nudged = target_sample(
                OUTDOOR_OWNER,
                Vector3::new(96.0 + (step as f32) * 0.08, 96.0, 0.5),
                None,
            );
            let tick = director.advance(&scene, 0.1, &[nudged], None).unwrap();
            assert_eq!(
                tick.kind,
                CinematicTickKind::Advanced,
                "small target reset should not force a cinematic cut"
            );
        }

        // A genuine teleport beyond comfort range still cuts immediately.
        director.invalidate_target_path();
        let teleported = target_sample(OUTDOOR_OWNER, Vector3::new(10.0, 10.0, 0.5), None);
        let cut = director.advance(&scene, 0.1, &[teleported], None).unwrap();
        assert_eq!(
            cut.kind,
            CinematicTickKind::Reseeded(ClientCameraReseedReason::CinematicCut)
        );
    }

    #[test]
    fn combat_interest_boundary_flicker_respects_hold_and_rearm_hysteresis() {
        let scene = flat_outdoor_scene(OUTDOOR_OWNER);
        let sample = target_sample(OUTDOOR_OWNER, Vector3::new(96.0, 96.0, 0.5), None);
        let clearance = KinematicBoomClearance {
            revision: 1,
            radius: 0.25,
        };
        let profile = CinematicCameraProfile {
            min_shot_hold_seconds: 2.0,
            target_shot_duration_min: 20.0,
            target_shot_duration_max: 20.0,
            combat_rearm_cooldown_seconds: 3.0,
            ..CinematicCameraProfile::default()
        };
        let mut director = CinematicCameraController::new(
            profile,
            sample.visual_pivot,
            sample.target_seed.placement,
            clearance,
        );
        director.advance(&scene, 0.1, &[sample], None).unwrap();

        let combat = CameraSecondaryInterest {
            position: WorldPosition {
                landblock_id: OUTDOOR_OWNER,
                coords: Vector3::new(104.0, 96.0, 0.5),
                rotation: Quaternion::identity(),
            },
            kind: CameraSecondaryInterestKind::Combat,
        };

        // Flickering combat interest before min_shot_hold_seconds must not cut.
        for tick_idx in 0..15 {
            let interest = (tick_idx % 2 == 0).then_some(combat);
            let tick = director.advance(&scene, 0.1, &[sample], interest).unwrap();
            assert_eq!(
                tick.kind,
                CinematicTickKind::Advanced,
                "combat boundary flicker during min_shot_hold must not cut"
            );
        }

        // Brief absence (< combat_rearm_cooldown_seconds) followed by re-entry after min_hold
        // must still not force a cut.
        for _ in 0..10 {
            let tick = director.advance(&scene, 0.1, &[sample], None).unwrap();
            assert_eq!(tick.kind, CinematicTickKind::Advanced);
        }
        let tick = director
            .advance(&scene, 0.1, &[sample], Some(combat))
            .unwrap();
        assert_eq!(
            tick.kind,
            CinematicTickKind::Advanced,
            "combat interest re-entering before cooldown must not cut"
        );

        // Once combat interest stays absent for the full rearm cooldown, re-entry cuts cleanly.
        for _ in 0..32 {
            let tick = director.advance(&scene, 0.1, &[sample], None).unwrap();
            assert_eq!(tick.kind, CinematicTickKind::Advanced);
        }
        let cut = director
            .advance(&scene, 0.1, &[sample], Some(combat))
            .unwrap();
        assert_eq!(
            cut.kind,
            CinematicTickKind::Reseeded(ClientCameraReseedReason::CinematicCut)
        );
    }

    #[test]
    fn cramped_room_fallback_holds_steadily_without_rapid_cutting() {
        let scene = indoor_box_scene(1.1, 2.2);
        let sample = target_sample(INDOOR_CELL, Vector3::new(0.0, 0.0, 0.5), Some(INDOOR_CELL));
        let clearance = KinematicBoomClearance {
            revision: 1,
            radius: 0.20,
        };
        let profile = CinematicCameraProfile {
            target_shot_duration_min: 10.0,
            target_shot_duration_max: 10.0,
            ..CinematicCameraProfile::default()
        };
        let mut director = CinematicCameraController::new(
            profile,
            sample.visual_pivot,
            sample.target_seed.placement,
            clearance,
        );
        director.advance(&scene, 0.1, &[sample], None).unwrap();
        for _ in 0..30 {
            let tick = director.advance(&scene, 0.1, &[sample], None).unwrap();
            assert_eq!(
                tick.kind,
                CinematicTickKind::Advanced,
                "cramped room fallback closer than min_comfort_distance must not re-cut every tick"
            );
        }
    }

    #[test]
    fn voluntary_cut_respects_hold_duration_and_rotates_on_expiry() {
        let scene = flat_outdoor_scene(OUTDOOR_OWNER);
        let sample = target_sample(OUTDOOR_OWNER, Vector3::new(96.0, 96.0, 0.5), None);
        let clearance = KinematicBoomClearance {
            revision: 1,
            radius: 0.25,
        };
        let profile = CinematicCameraProfile {
            target_shot_duration_min: 2.0,
            target_shot_duration_max: 2.0,
            ..CinematicCameraProfile::default()
        };
        let mut director = CinematicCameraController::new(
            profile,
            sample.visual_pivot,
            sample.target_seed.placement,
            clearance,
        );
        director.advance(&scene, 0.1, &[sample], None).unwrap();
        for _ in 0..18 {
            let tick = director.advance(&scene, 0.1, &[sample], None).unwrap();
            assert_eq!(tick.kind, CinematicTickKind::Advanced);
        }
        let mut cut_seen = false;
        for _ in 0..5 {
            let tick = director.advance(&scene, 0.1, &[sample], None).unwrap();
            if tick.kind == CinematicTickKind::Reseeded(ClientCameraReseedReason::CinematicCut) {
                cut_seen = true;
                break;
            }
        }
        assert!(
            cut_seen,
            "director should rotate cleanly after target_shot_duration"
        );
    }

    #[test]
    fn cramped_room_falls_back_gracefully_without_error() {
        let scene = indoor_box_scene(1.1, 2.2);
        let sample = target_sample(INDOOR_CELL, Vector3::new(0.0, 0.0, 0.5), Some(INDOOR_CELL));
        let clearance = KinematicBoomClearance {
            revision: 1,
            radius: 0.20,
        };
        let mut director = CinematicCameraController::new(
            CinematicCameraProfile::default(),
            sample.visual_pivot,
            sample.target_seed.placement,
            clearance,
        );
        let tick = director
            .advance(&scene, 1.0 / 60.0, &[sample], None)
            .unwrap();
        assert_eq!(director.camera().cell, Some(INDOOR_CELL));
        assert!(matches!(tick.kind, CinematicTickKind::Reseeded(_)));
    }

    struct OccludableScene {
        inner: CollisionScene,
        wall_scene: CollisionScene,
        occluded: bool,
    }

    impl SphereCollisionQuery for OccludableScene {
        fn environment(&self) -> &CollisionScene {
            if self.occluded {
                &self.wall_scene
            } else {
                &self.inner
            }
        }
        fn terrain_surface(&self) -> holtburger_content::TerrainCollisionSurfaceKind {
            self.environment().terrain_surface()
        }
        fn entity_contacts(
            &self,
            anchor: Guid,
            center: Vector3,
            radius: f32,
            placement: &holtburger_world::SpatialMembership,
        ) -> Result<Vec<holtburger_world::StaticContact>> {
            self.environment()
                .entity_contacts(anchor, center, radius, placement)
        }
        fn entity_sweep_sphere(
            &self,
            request: StaticSphereSweepRequest,
        ) -> Result<Option<holtburger_world::StaticSphereSweepHit>> {
            self.environment().entity_sweep_sphere(request)
        }
        fn sweep_sphere(
            &self,
            request: StaticSphereSweepRequest,
            policy: CollisionQueryPolicy,
        ) -> Result<
            holtburger_world::UncoveredCollisionQuery<
                Option<holtburger_world::StaticSphereSweepHit>,
            >,
        > {
            self.environment().sweep_sphere(request, policy)
        }
    }

    fn outdoor_scene_with_blocker(owner: Guid, blocker_center: Vector3) -> CollisionScene {
        let side = TERRAIN_GRID_CELLS + 1;
        let terrain = TerrainCollisionSurface::from_terrain(&LandblockTerrain {
            grid_size: side,
            tile_size: 24.0,
            height_indices: vec![0; side * side],
            heights: vec![0.0; side * side],
            terrain_samples: vec![0; side * side],
            cell_diagonals: TerrainCellDiagonals::for_landblock(owner.0),
        })
        .unwrap();
        let shape = std::sync::Arc::new(holtburger_content::CollisionShape::Cylinder(
            holtburger_content::CollisionCylinder {
                low_point: Vector3::zero(),
                radius: 1.5,
                height: 20.0,
            },
        ));
        let collider = holtburger_content::PlacedCollider {
            geometry: holtburger_content::PlacedCollisionShape::new(
                shape,
                holtburger_content::LandblockPlacement {
                    origin: Vector3::new(blocker_center.x, blocker_center.y, 0.0),
                    orientation: Quaternion::identity(),
                },
                holtburger_content::ColliderScale::uniform(1.0).unwrap(),
            )
            .unwrap(),
            source_placement: holtburger_content::StaticColliderPlacement::OutdoorExplicit {
                source_index: 0,
            },
        };
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: owner.0,
                terrain,
                static_geometry: LandblockColliders::new(vec![collider], Vec::new()),
            })
            .unwrap();
        scene
    }

    #[test]
    fn los_occlusion_grace_ignores_brief_flicker_and_cuts_when_sustained() {
        let clear_scene = flat_outdoor_scene(OUTDOOR_OWNER);
        let sample = target_sample(OUTDOOR_OWNER, Vector3::new(96.0, 96.0, 0.5), None);
        let clearance = KinematicBoomClearance {
            revision: 1,
            radius: 0.25,
        };
        let profile = CinematicCameraProfile {
            target_shot_duration_min: 10.0,
            target_shot_duration_max: 10.0,
            los_grace_seconds: 0.35,
            ..CinematicCameraProfile::default()
        };
        let mut director = CinematicCameraController::new(
            profile,
            sample.visual_pivot,
            sample.target_seed.placement,
            clearance,
        );
        director
            .advance(&clear_scene, 0.05, &[sample], None)
            .unwrap();

        let cam_pos = director.camera().pose.coords;
        let midpoint = (cam_pos + sample.visual_pivot.coords) * 0.5;
        let mut wrapper = OccludableScene {
            inner: clear_scene,
            wall_scene: outdoor_scene_with_blocker(OUTDOOR_OWNER, midpoint),
            occluded: true,
        };

        for _ in 0..4 {
            let tick = director.advance(&wrapper, 0.05, &[sample], None).unwrap();
            assert_eq!(tick.kind, CinematicTickKind::Advanced);
        }
        wrapper.occluded = false;
        let tick = director.advance(&wrapper, 0.05, &[sample], None).unwrap();
        assert_eq!(tick.kind, CinematicTickKind::Advanced);

        wrapper.occluded = true;
        let mut cut = false;
        for _ in 0..10 {
            let tick = director.advance(&wrapper, 0.05, &[sample], None).unwrap();
            if tick.kind == CinematicTickKind::Reseeded(ClientCameraReseedReason::CinematicCut) {
                cut = true;
                break;
            }
        }
        assert!(
            cut,
            "sustained LOS occlusion must trigger a clean CinematicCut"
        );
    }

    #[test]
    fn indoor_director_never_escapes_env_cell_through_unsealed_face() {
        let planes = vec![
            Plane {
                normal: Vector3::new(1.0, 0.0, 0.0),
                d: 5.0,
            },
            Plane {
                normal: Vector3::new(0.0, 1.0, 0.0),
                d: 5.0,
            },
            Plane {
                normal: Vector3::new(0.0, -1.0, 0.0),
                d: 5.0,
            },
            Plane {
                normal: Vector3::new(0.0, 0.0, 1.0),
                d: 0.0,
            },
            Plane {
                normal: Vector3::new(0.0, 0.0, -1.0),
                d: 4.0,
            },
        ];
        let mut scene = CollisionScene::new();
        scene
            .insert(LandblockCollisionAsset {
                landblock_id: INDOOR_OWNER.0,
                terrain: TerrainCollisionSurface::empty(),
                static_geometry: LandblockColliders::new(
                    Vec::new(),
                    vec![CellVolume {
                        visibility: holtburger_content::CellVisibility {
                            visible_cell_selectors: Vec::new(),
                            seen_outside: false,
                        },
                        cell_selector: (INDOOR_CELL.0 & 0xffff) as u16,
                        placement: holtburger_content::LandblockPlacement {
                            origin: Vector3::zero(),
                            orientation: Quaternion::identity(),
                        },
                        planes,
                        portals: Vec::new(),
                    }],
                ),
            })
            .unwrap();
        let sample = target_sample(INDOOR_CELL, Vector3::new(0.0, 0.0, 0.5), Some(INDOOR_CELL));
        let clearance = KinematicBoomClearance {
            revision: 1,
            radius: 0.20,
        };
        let mut director = CinematicCameraController::new(
            CinematicCameraProfile {
                target_shot_duration_min: 1.0,
                target_shot_duration_max: 1.0,
                ..CinematicCameraProfile::default()
            },
            sample.visual_pivot,
            sample.target_seed.placement,
            clearance,
        );
        for _ in 0..80 {
            director.advance(&scene, 0.1, &[sample], None).unwrap();
            assert_eq!(
                director.camera().cell,
                Some(INDOOR_CELL),
                "indoor cinematic camera must never leave a resident EnvCell into void"
            );
        }
    }
}
