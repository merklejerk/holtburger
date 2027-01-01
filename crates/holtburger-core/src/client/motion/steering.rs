//! Core-owned local steering over the shared `MotionOrder` directed-motion reducer.
//!
//! Runs identically under both `Physical` (3D swept collision) and `Navigation` (position-only)
//! movement compositions without bypassing physics or maintaining a frontend-side steering loop.

use std::time::{Duration, Instant};

use holtburger_common::Guid;
use holtburger_common::math::Vector3;
use holtburger_common::position::WorldPosition;
use holtburger_common::properties::{PropertyFloat, WorldObjectPropertyAccessors};
use holtburger_world::context::WorldContextExt as _;
use holtburger_world::motion::{
    DirectedMotionSupport, DirectedMotionTravel, MotionCommand, MotionOrder,
    ServerDirectedMotionResolution, ServerDirectedMotionState, ServerDirectedTarget,
    begin_local_move_to_object, begin_local_move_to_position, begin_local_turn_to_heading,
    begin_local_turn_to_object, resolve_server_directed_motion,
};
use holtburger_world::{ForwardObstruction, ForwardObstructionKind, WorldState};
use serde::{Deserialize, Serialize};

use crate::client::control::ControlSource;
use crate::client::motion::movement::signed_heading_delta;
use crate::client::movement_types::{CharacterDrive, Gait, LongitudinalMotion, Turn};

/// Default arrival radius when approaching a point or an entity without an authored use radius.
pub const DEFAULT_STEERING_ARRIVAL_DISTANCE_M: f32 = 1.0;
/// Default pass-through radius for intermediate `FollowPath` waypoints.
pub const DEFAULT_PATH_WAYPOINT_RADIUS_M: f32 = 1.2;
/// Maximum waypoint count admitted in a single `FollowPath` request.
pub const MAX_FOLLOW_PATH_WAYPOINTS: usize = holtburger_world::MAX_PATH_WAYPOINTS;
/// Maximum angular bend (radians, 30 deg) treated as a gentle bend for unconditional pass-through
/// plane advancement. Bends above 30 deg require positive outgoing-leg progress before advancing
/// past a missed corner.
const FOLLOW_PATH_GENTLE_BEND_MAX_RAD: f32 = 30.0_f32.to_radians();
/// Smooth client-side mouse-look yaw rate (radians/sec, 540 deg/s) used by `FollowPath` instead of
/// retail's capped ~100 deg/s keyboard turn. Matches brisk human mouselook (~0.17s for 90 deg,
/// ~1.4m turning radius at maxed run speed) so 90 deg corners carve smoothly in stride.
const FOLLOW_PATH_MOUSELOOK_YAW_RATE_RAD_S: f32 = 540.0_f32.to_radians();
/// Micro-jitter suppression deadband (radians) applied only while actively translating (`Moving`).
/// Never applied during in-place `InitialTurn` / `FinalTurn` phases, where `directed` uses a
/// tighter `0.0002 deg` completion threshold.
const FOLLOW_PATH_MOVING_YAW_DEADBAND_RAD: f32 = 1e-4;
/// Tiny completion overshoot (radians, ~0.011 deg) added on the final tick of an in-place
/// `FollowPath` mouselook turn so `progressing_turn_order` reliably observes the heading crossing
/// even under f32 quaternion/heading round-trip error.
const FOLLOW_PATH_TURN_FINISH_OVERSHOOT_RAD: f32 = 2e-4;
/// Fallback tick delta (seconds) on the initial `FollowPath` tick when `now == started_at`.
const FOLLOW_PATH_DEFAULT_TICK_DT_S: f32 = 1.0 / 60.0;
/// Maximum angular bend / heading error (radians, 115 deg) across which `FollowPath` carves
/// continuously via mouselook instead of braking to a 0.0 m/s in-place pivot. Only genuine
/// hairpins and U-turns (> 115 deg) pause to pivot in place.
const FOLLOW_PATH_HAIRPIN_PIVOT_MIN_RAD: f32 = 115.0_f32.to_radians();
/// Anti-orbit re-pivot heading threshold (radians, 65 deg) when already within
/// `FOLLOW_PATH_FINAL_ORBIT_GUARD_DIST_M` of the final `FollowPath` destination.
const FOLLOW_PATH_FINAL_ORBIT_REPIVOT_RAD: f32 = 65.0_f32.to_radians();
const FOLLOW_PATH_FINAL_ORBIT_GUARD_DIST_M: f32 = 1.5;
/// Minimum upcoming bend (radians, 15 deg) that engages pre-turn lookahead toward `wp[i + 1]`.
const FOLLOW_PATH_PRETURN_MIN_BEND_RAD: f32 = 15.0_f32.to_radians();
/// Maximum fraction of the upcoming bend angle blended ahead of the corner apex (~40 deg on a 90
/// deg bend) so the character curves naturally like a human pre-turning with mouselook.
const FOLLOW_PATH_MAX_PRETURN_BLEND: f32 = 0.45;
/// Pre-turn lookahead distance (meters) ahead of an intermediate corner apex (tighter indoors to
/// avoid clipping narrow doorframes and spiral-stair posts, wider on open outdoor terrain).
const INDOOR_PRETURN_LEAD_M: f32 = 1.1;
const OUTDOOR_PRETURN_LEAD_M: f32 = 2.4;
/// Minimum indoor bend or active heading error (radians, 65 deg) that briefly taps `WALK_FORWARD`
/// across a tight apex (`R_walk ~ 0.34m` at 540 deg/s) so 2m-wide spiral staircases and 90 deg
/// doorways never overshoot into the outer wall while gentler indoor bends (<= 65 deg) stay at Run.
const INDOOR_WALK_CORNER_MIN_RAD: f32 = 65.0_f32.to_radians();
const INDOOR_WALK_APEX_DIST_M: f32 = 1.35;
/// Minimum outdoor bend or active heading error (radians, 105 deg) that briefly taps `WALK_FORWARD`
/// across a sharp hairpin; 90 deg outdoor perimeter corners carve continuously at full Run.
const OUTDOOR_WALK_CORNER_MIN_RAD: f32 = 105.0_f32.to_radians();
const OUTDOOR_WALK_APEX_DIST_M: f32 = 1.8;
/// Multiplier on `waypoint_radius` for outdoor pass-through plane lateral corridor gating.
const FOLLOW_PATH_PASSTHROUGH_CORRIDOR_MULTIPLIER: f32 = 2.0;
/// Minimum corridor half-width (meters) for outdoor pass-through plane advancement when
/// `waypoint_radius` is tighter than the body's full-speed turning radius.
const FOLLOW_PATH_PASSTHROUGH_MIN_CORRIDOR_M: f32 = 1.8;
/// Tight intermediate advance radius (meters) on sharp outdoor bends (`>= 45 deg`) so
/// outdoor runners reach portal-avoidance and obstacle-detour apexes before pivoting instead of
/// cutting across the inside of the arc.
const OUTDOOR_SHARP_CORNER_RADIUS_M: f32 = 0.75;
/// Maximum lateral chord sagitta (`r * sin(bend / 2)`) allowed when rounding indoor bends.
/// Straight hallways (`bend == 0`) impose no clamp and honor the caller's full `waypointRadius`,
/// while 56 deg corridor bends admit ~0.75m and 90 deg doorways tighten to ~0.50m.
const INDOOR_MAX_CORNER_CUT_M: f32 = 0.35;
/// Floor on tightened indoor sharp-corner clearance (meters) for near-hairpin bends and stairs.
const INDOOR_SHARP_CORNER_RADIUS_M: f32 = 0.45;
/// Minimum vertical elevation delta (meters) between adjacent indoor waypoints that marks a
/// staircase/ramp transition, tightening intermediate corner clearance to
/// `INDOOR_SHARP_CORNER_RADIUS_M` so gentle stairwell entries never cut into side banisters.
const INDOOR_STAIR_CLAMP_MIN_DZ_M: f32 = 0.25;
/// Bend angle (radians, 20 deg) below which outdoor intermediate advance uses the full requested
/// radius.
const CORNER_GENTLE_BEND_RAD: f32 = 20.0_f32.to_radians();
/// Bend angle (radians, 45 deg) at or above which outdoor intermediate advance tightens fully to
/// `OUTDOOR_SHARP_CORNER_RADIUS_M`.
const CORNER_SHARP_BEND_RAD: f32 = 45.0_f32.to_radians();
/// Multiplier and half-width ceiling (meters) for indoor pass-through plane advancement.
const INDOOR_PASSTHROUGH_CORRIDOR_MULTIPLIER: f32 = 1.25;
const INDOOR_PASSTHROUGH_MAX_CORRIDOR_M: f32 = 0.95;
/// Maximum vertical separation (meters) admitted by `FollowPath` intermediate waypoint
/// advancement (start skip, radius, and pass-through plane) when the path carries real 3D
/// elevations, so multi-story or exterior-staircase waypoints directly above/below the runner are
/// never skipped prematurely.
const FOLLOW_PATH_LEVEL_MATCH_MAX_DZ_M: f32 = 1.1;
/// Walkable terrain slope allowance (`dz / dxy`, ~49 deg) and vertical pad (meters) applied when
/// `ServerDirectedMotionResolution::Complete` fires in 2D XY on an outdoor leg, admitting steep
/// walkable hills at `arrival_distance` while still catching wrong-floor staircases/balconies.
const FOLLOW_PATH_COMPLETE_MAX_WALKABLE_SLOPE: f32 = 1.15;
const FOLLOW_PATH_COMPLETE_SLOPE_PAD_M: f32 = 0.50;
/// Heading deviation (radians, 45 deg) above which an actively translating `MoveTo` leg (or the
/// final leg of a `FollowPath`) re-enters `InitialTurn` to pivot in place instead of orbiting.
const STEERING_ANTI_ORBIT_REPIVOT_RAD: f32 = 45.0_f32.to_radians();
/// Default follow distance when none is explicitly provided.
pub const DEFAULT_FOLLOW_DISTANCE_M: f32 = 2.0;
/// Extra distance before a settled `Follow` re-arms movement, preventing oscillation.
const FOLLOW_REARM_HYSTERESIS_M: f32 = 0.75;
/// Maximum planar/3D target distance admitted for local steering.
pub const MAX_STEERING_TARGET_DISTANCE_M: f32 = 384.0;
/// Floor on minimum reduction in remaining distance counted as forward progress for stuck detection.
const STUCK_PROGRESS_EPSILON_M: f32 = 0.15;
/// Minimum average closing speed (m/s) required over `stuck_timeout` while running so slow
/// oblique wall/doorframe grinding (~0.3–0.7 m/s) cannot reset the stuck timer repeatedly.
const STUCK_MIN_CLOSING_SPEED_RUN_MPS: f32 = 0.85;
/// Minimum average closing speed (m/s) required over `stuck_timeout` while walking.
const STUCK_MIN_CLOSING_SPEED_WALK_MPS: f32 = 0.35;
/// Minimum heading change (radians, ~1.15 deg) counted as angular progress while turning in place.
const STUCK_TURN_PROGRESS_EPSILON_RAD: f32 = 0.02;
/// Default stuck window for `MoveTo` and `Approach` goals.
pub const DEFAULT_STUCK_TIMEOUT_MS: u32 = 2_000;
/// Extended stuck timeout while `PositionOnly` (`Navigation`) steering traverses a solid wall or
/// dungeon void with `current_pose` frozen on the departure side (~150-180m at max Run speed).
const VOID_STUCK_TIMEOUT: Duration = Duration::from_secs(15);
/// Short lookahead distance (meters) checked along actively translating `MoveTo` / `FollowPath`
/// segments so newly-replicated closed doors halt steering cleanly inside interaction reach
/// without bumping and waiting out `stuck_timeout`.
const STEERING_DOOR_LOOKAHEAD_M: f32 = 1.8;

fn heading_delta_rad(a: f32, b: f32) -> f32 {
    signed_heading_delta(a, b).abs()
}

fn default_arrival_distance() -> f32 {
    DEFAULT_STEERING_ARRIVAL_DISTANCE_M
}

fn default_waypoint_radius() -> f32 {
    DEFAULT_PATH_WAYPOINT_RADIUS_M
}

fn default_follow_distance() -> f32 {
    DEFAULT_FOLLOW_DISTANCE_M
}

fn default_run_gait() -> Gait {
    Gait::Run
}

fn default_stuck_timeout_ms() -> u32 {
    DEFAULT_STUCK_TIMEOUT_MS
}

/// High-level local steering goal executed through `MovementSystem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum LocalSteeringGoal {
    /// Steer toward a fixed world position and stop within `arrival_distance`.
    #[serde(rename_all = "camelCase")]
    MoveTo {
        /// Target world position. Indoors, set `landblockId` to the target room's `cellId` from
        /// `GET /v1/world/cells`. Outdoors, steering follows streaming terrain even if `coords.z`
        /// is `0.0` (e.g. from `outdoor-coords` when `terrainResident` is `false`), and range,
        /// stuck-progress, and arrival distance are measured horizontally in XY.
        destination: WorldPosition,
        #[serde(default = "default_arrival_distance")]
        arrival_distance: f32,
        #[serde(default = "default_run_gait")]
        gait: Gait,
        #[serde(default)]
        final_heading: Option<f32>,
    },
    /// Steer continuously through an ordered sequence of waypoints (`1..=128`) without stopping
    /// at intermediate corners, settling only at the final waypoint.
    ///
    /// Straight and gentle bends honor `waypointRadius` directly; sharp indoor bends tighten
    /// clearance smoothly by chord sagitta (`<= 0.35m` lateral cut, floored at `0.45m`) and
    /// modulate `Run` down to `Walk` approaching/carving turns up to `65 deg` so high-Run
    /// characters round winding corridors without dead-stopping or backtracking. True hairpins
    /// (`> 65 deg`) pivot cleanly in place. The final waypoint settles within `arrivalDistance`
    /// with optional `finalHeading`.
    #[serde(rename_all = "camelCase")]
    FollowPath {
        waypoints: Vec<WorldPosition>,
        #[serde(default = "default_waypoint_radius")]
        waypoint_radius: f32,
        #[serde(default = "default_arrival_distance")]
        arrival_distance: f32,
        #[serde(default = "default_run_gait")]
        gait: Gait,
        #[serde(default)]
        final_heading: Option<f32>,
    },
    /// Steer toward a live entity and stop within `arrival_distance` (defaults to entity use radius or 1m).
    #[serde(rename_all = "camelCase")]
    Approach {
        target: Guid,
        #[serde(default)]
        arrival_distance: Option<f32>,
        #[serde(default = "default_run_gait")]
        gait: Gait,
    },
    /// Continuously follow a live entity within `follow_distance` until cancelled or lost.
    #[serde(rename_all = "camelCase")]
    Follow {
        target: Guid,
        #[serde(default = "default_follow_distance")]
        follow_distance: f32,
        #[serde(default = "default_run_gait")]
        gait: Gait,
    },
    /// Turn in place to face an absolute AC heading (radians).
    #[serde(rename_all = "camelCase")]
    FaceHeading { heading: f32 },
    /// Turn in place to face a live entity.
    #[serde(rename_all = "camelCase")]
    FaceEntity { target: Guid },
}

impl LocalSteeringGoal {
    /// Returns the translation gait for movement goals, or `None` for in-place turn goals.
    fn gait(&self) -> Option<Gait> {
        match *self {
            Self::MoveTo { gait, .. }
            | Self::FollowPath { gait, .. }
            | Self::Approach { gait, .. }
            | Self::Follow { gait, .. } => Some(gait),
            Self::FaceHeading { .. } | Self::FaceEntity { .. } => None,
        }
    }

    /// Validates finite numeric inputs and non-null entity targets before admission.
    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::MoveTo {
                destination,
                arrival_distance,
                final_heading,
                ..
            } => {
                if !destination.coords.x.is_finite()
                    || !destination.coords.y.is_finite()
                    || !destination.coords.z.is_finite()
                {
                    return Err("MoveTo destination coordinates must be finite");
                }
                if !arrival_distance.is_finite() || *arrival_distance < 0.0 {
                    return Err("MoveTo arrivalDistance must be finite and non-negative");
                }
                if final_heading.is_some_and(|heading| !heading.is_finite()) {
                    return Err("MoveTo finalHeading must be finite");
                }
            }
            Self::FollowPath {
                waypoints,
                waypoint_radius,
                arrival_distance,
                final_heading,
                ..
            } => {
                if waypoints.is_empty() || waypoints.len() > MAX_FOLLOW_PATH_WAYPOINTS {
                    return Err("FollowPath waypoints must contain 1..=128 positions");
                }
                for wp in waypoints {
                    if !wp.coords.x.is_finite()
                        || !wp.coords.y.is_finite()
                        || !wp.coords.z.is_finite()
                    {
                        return Err("FollowPath waypoint coordinates must be finite");
                    }
                }
                if !waypoint_radius.is_finite() || *waypoint_radius < 0.0 {
                    return Err("FollowPath waypointRadius must be finite and non-negative");
                }
                if !arrival_distance.is_finite() || *arrival_distance < 0.0 {
                    return Err("FollowPath arrivalDistance must be finite and non-negative");
                }
                if final_heading.is_some_and(|heading| !heading.is_finite()) {
                    return Err("FollowPath finalHeading must be finite");
                }
            }
            Self::Approach {
                target,
                arrival_distance,
                ..
            } => {
                if target.is_null() {
                    return Err("Approach target GUID must be non-null");
                }
                if arrival_distance.is_some_and(|d| !d.is_finite() || d < 0.0) {
                    return Err("Approach arrivalDistance must be finite and non-negative");
                }
            }
            Self::Follow {
                target,
                follow_distance,
                ..
            } => {
                if target.is_null() {
                    return Err("Follow target GUID must be non-null");
                }
                if !follow_distance.is_finite() || *follow_distance < 0.0 {
                    return Err("Follow followDistance must be finite and non-negative");
                }
            }
            Self::FaceHeading { heading } => {
                if !heading.is_finite() {
                    return Err("FaceHeading heading must be finite");
                }
            }
            Self::FaceEntity { target } => {
                if target.is_null() {
                    return Err("FaceEntity target GUID must be non-null");
                }
            }
        }
        Ok(())
    }

    pub const fn target_guid(&self) -> Option<Guid> {
        match *self {
            Self::Approach { target, .. }
            | Self::Follow { target, .. }
            | Self::FaceEntity { target } => Some(target),
            Self::MoveTo { .. } | Self::FollowPath { .. } | Self::FaceHeading { .. } => None,
        }
    }
}

/// Steering submission with stuck-detection and optional overall duration bounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalSteeringRequest {
    pub goal: LocalSteeringGoal,
    /// Fail with `Stuck` if distance fails to decrease by >= 0.15m within this window.
    #[serde(default = "default_stuck_timeout_ms")]
    pub stuck_timeout_ms: u32,
    /// Optional overall safety timeout in milliseconds.
    #[serde(default)]
    pub max_duration_ms: Option<u32>,
}

/// Terminal outcome emitted once when a local steering operation ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum LocalNavigationOutcome {
    Arrived,
    Stuck,
    TargetLost,
    TimedOut,
    Cancelled,
    Superseded,
    InterruptedByUser,
    InterruptedByServer,
    Teleported,
}

/// Per-tick inputs evaluated by `LocalSteeringRuntime::update_stuck_progress`.
struct StuckProgressTick {
    distance: Option<f32>,
    translating: bool,
    repivoted: bool,
    sliding: bool,
    timeout: Duration,
}

/// Coarse obstruction category diagnosed when local steering finishes with `Stuck`.
pub type LocalNavigationStuckReason = ForwardObstructionKind;

/// Cold-path obstruction diagnosis attached to `LocalNavigationFinished` on `Stuck`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct LocalNavigationStuckDetail {
    /// Primary obstruction category along the player's attempted heading.
    pub reason: LocalNavigationStuckReason,
    /// Outward surface normal of the obstructing geometry or slope, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<Vector3>,
    /// Solid entity obstructing forward travel (e.g. closed door or blocking creature), when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocking_entity: Option<Guid>,
}

impl From<ForwardObstruction> for LocalNavigationStuckDetail {
    fn from(value: ForwardObstruction) -> Self {
        Self {
            reason: value.kind,
            normal: value.normal,
            blocking_entity: value.blocking_entity,
        }
    }
}

/// Cold-path stall diagnosis attached to `LocalNavigationFinished` when `navigation`-policy
/// steering ends in `Stuck` or `TimedOut`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct NavigationStallDetail {
    /// True while uncommitted interpolation remained outside any valid cell volume.
    pub in_void: bool,
    /// Missing landblock owner when unloaded collision coverage blocked progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_owner: Option<Guid>,
    /// Last uncommitted interpolation sample when different from the last committed pose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_position: Option<WorldPosition>,
}

/// Event payload published when local steering concludes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct LocalNavigationFinished {
    pub correlation_id: u64,
    pub outcome: LocalNavigationOutcome,
    /// Cold-path obstruction diagnosis populated when `outcome` is `stuck` and a collision scene
    /// is available; omitted for all other outcomes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck_detail: Option<LocalNavigationStuckDetail>,
    /// Cold-path `navigation`-policy stall diagnosis populated when `outcome` is `stuck` or
    /// `timed-out` under reduced point-containment movement; omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navigation_detail: Option<NavigationStallDetail>,
}

/// Read-only snapshot of the currently active local steering operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct LocalSteeringStatus {
    pub correlation_id: u64,
    pub origin: ControlSource,
    pub goal: LocalSteeringGoal,
    /// True when `Follow` is currently settled within range and awaiting target movement.
    pub settled: bool,
    /// Current distance to the active waypoint/goal when measurable.
    pub remaining_distance: Option<f32>,
    /// Zero-based active waypoint index when `goal` is `follow-path`; omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waypoint_index: Option<usize>,
    /// Total waypoint count when `goal` is `follow-path`; omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waypoint_count: Option<usize>,
}

/// Cold lifecycle snapshot of active local steering, omitting per-tick remaining distance.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveLocalSteering {
    pub correlation_id: u64,
    pub origin: ControlSource,
    pub goal: LocalSteeringGoal,
    /// True when `Follow` is currently settled within range and awaiting target movement.
    pub settled: bool,
}

/// Outcome of advancing one tick of `LocalSteeringRuntime`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::client) enum LocalSteeringTick {
    /// Steering remains active; apply `order` locally and publish `wire_drive` to ACE.
    Active {
        order: MotionOrder,
        wire_drive: Option<CharacterDrive>,
        travel: Option<DirectedMotionTravel>,
        /// Smooth client-side mouselook yaw delta (radians, signed clockwise) applied via the
        /// relative-facing root-motion path on `FollowPath` instead of capped keyboard turning.
        facing_delta: f32,
    },
    /// `Follow` is settled in range; remain stationary without terminating the goal.
    Settled { order: MotionOrder },
    /// Goal terminated cleanly or failed, with optional immediate obstruction detail when
    /// diagnosed in-stride (e.g. a newly-replicated closed door ahead).
    Finished {
        outcome: LocalNavigationOutcome,
        stuck_detail: Option<LocalNavigationStuckDetail>,
    },
}

impl LocalSteeringTick {
    const fn finished(outcome: LocalNavigationOutcome) -> Self {
        Self::Finished {
            outcome,
            stuck_detail: None,
        }
    }
}

/// Active local steering state stored inside `MovementSystem`.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::client) struct LocalSteeringRuntime {
    pub correlation_id: u64,
    pub origin: ControlSource,
    pub goal: LocalSteeringGoal,
    /// Active waypoint cursor for `FollowPath` (0 for single-target goals).
    waypoint_index: usize,
    /// Player pose captured when the current leg began, used for pass-through plane checks.
    leg_start_pose: WorldPosition,
    /// Active directed reducer state; `None` while `Follow` is settled in range.
    directed: Option<ServerDirectedMotionState>,
    /// Current travel vector for `Navigation`-policy authored-offset integration.
    pub travel: Option<DirectedMotionTravel>,
    started_at: Instant,
    last_tick_at: Instant,
    stuck_timeout: Duration,
    max_duration: Option<Duration>,
    best_distance: Option<f32>,
    last_heading: Option<f32>,
    last_progress_at: Instant,
    last_distance: Option<f32>,
    /// True while an anti-orbit re-pivot is turning back toward the current leg's target.
    /// Prevents repeated ledge/wall edge-slides + re-pivots from resetting `best_distance` and
    /// `last_progress_at` and dragging out stuck detection.
    repivoting: bool,
}

impl LocalSteeringRuntime {
    /// Validates goal bounds and target availability synchronously against the live world.
    pub(in crate::client) fn validate_against_world(
        request: &LocalSteeringRequest,
        world: &WorldState,
    ) -> Result<WorldPosition, &'static str> {
        request.goal.validate()?;
        let current_pose = world
            .local_player_runtime_pose()
            .ok_or("local player pose is unavailable")?;
        if let Some(target) = request.goal.target_guid()
            && world
                .server_directed_target(world.player.guid, target)
                .is_none()
        {
            return Err("target entity is unavailable for steering");
        }
        if let LocalSteeringGoal::FollowPath { waypoints, .. } = &request.goal {
            let mut prev = current_pose;
            for wp in waypoints {
                let leg = position_distance(prev, *wp);
                if leg > MAX_STEERING_TARGET_DISTANCE_M {
                    return Err("FollowPath leg exceeds maximum 384m range");
                }
                prev = *wp;
            }
        } else {
            let initial_distance = Self::measure_distance(&request.goal, 0, current_pose, world);
            if initial_distance.is_some_and(|d| d > MAX_STEERING_TARGET_DISTANCE_M) {
                return Err("steering target exceeds maximum 384m range");
            }
        }
        Ok(current_pose)
    }

    /// Initializes a validated local steering runtime against the current authoritative world.
    pub(in crate::client) fn start(
        correlation_id: u64,
        origin: ControlSource,
        request: LocalSteeringRequest,
        now: Instant,
        world: &WorldState,
    ) -> Result<Self, &'static str> {
        let current_pose = Self::validate_against_world(&request, world)?;
        let run_rate = world.player_run_rate().unwrap_or(1.0).max(0.1);

        let mut waypoint_index = 0usize;
        if let LocalSteeringGoal::FollowPath {
            waypoints,
            waypoint_radius,
            ..
        } = &request.goal
        {
            let authoritative_z = path_has_authoritative_z(waypoints);
            while waypoint_index + 1 < waypoints.len() {
                if waypoint_level_mismatch(
                    current_pose,
                    waypoints[waypoint_index],
                    authoritative_z,
                    FOLLOW_PATH_LEVEL_MATCH_MAX_DZ_M,
                ) {
                    break;
                }
                let clearance = intermediate_waypoint_clearance(
                    current_pose,
                    waypoints,
                    waypoint_index,
                    *waypoint_radius,
                );
                if position_distance(current_pose, waypoints[waypoint_index])
                    <= clearance.effective_radius
                {
                    waypoint_index += 1;
                } else {
                    break;
                }
            }
        }

        let directed = Self::build_directed_state(
            &request.goal,
            waypoint_index,
            current_pose,
            current_pose,
            run_rate,
            world,
            false,
        )?;
        let initial_distance =
            Self::measure_distance(&request.goal, waypoint_index, current_pose, world);
        let stuck_timeout = Duration::from_millis(u64::from(request.stuck_timeout_ms.max(250)));
        let max_duration = request
            .max_duration_ms
            .filter(|&ms| ms > 0)
            .map(|ms| Duration::from_millis(u64::from(ms)));

        Ok(Self {
            correlation_id,
            origin,
            goal: request.goal,
            waypoint_index,
            leg_start_pose: current_pose,
            directed: Some(directed),
            travel: None,
            started_at: now,
            last_tick_at: now,
            stuck_timeout,
            max_duration,
            best_distance: initial_distance,
            last_heading: Some(current_pose.rotation.to_heading()),
            last_progress_at: now,
            last_distance: initial_distance,
            repivoting: false,
        })
    }

    pub(in crate::client) fn status(&self) -> LocalSteeringStatus {
        let (waypoint_index, waypoint_count) = match &self.goal {
            LocalSteeringGoal::FollowPath { waypoints, .. } => {
                (Some(self.waypoint_index), Some(waypoints.len()))
            }
            _ => (None, None),
        };
        LocalSteeringStatus {
            correlation_id: self.correlation_id,
            origin: self.origin,
            goal: self.goal.clone(),
            settled: self.directed.is_none(),
            remaining_distance: self.last_distance,
            waypoint_index,
            waypoint_count,
        }
    }

    pub(in crate::client) const fn is_actively_moving(&self) -> bool {
        self.directed.is_some()
    }

    pub(in crate::client) fn active_snapshot(&self) -> ActiveLocalSteering {
        ActiveLocalSteering {
            correlation_id: self.correlation_id,
            origin: self.origin,
            goal: self.goal.clone(),
            settled: self.directed.is_none(),
        }
    }

    pub(in crate::client) fn finish_event(
        &self,
        outcome: LocalNavigationOutcome,
    ) -> LocalNavigationFinished {
        self.finish_event_with_detail(outcome, None)
    }

    pub(in crate::client) fn finish_event_with_detail(
        &self,
        outcome: LocalNavigationOutcome,
        stuck_detail: Option<LocalNavigationStuckDetail>,
    ) -> LocalNavigationFinished {
        LocalNavigationFinished {
            correlation_id: self.correlation_id,
            outcome,
            stuck_detail,
            navigation_detail: None,
        }
    }

    /// Resolves the heading this steering goal was attempting to travel along.
    pub(in crate::client) fn attempted_heading(&self, world: &WorldState) -> Option<f32> {
        let current_pose = world.local_player_runtime_pose()?;
        let heading = match &self.goal {
            LocalSteeringGoal::MoveTo { destination, .. } => current_pose.heading_to(destination),
            LocalSteeringGoal::FollowPath { waypoints, .. } => {
                let target = waypoints
                    .get(self.waypoint_index)
                    .or_else(|| waypoints.last())?;
                current_pose.heading_to(target)
            }
            LocalSteeringGoal::Approach { target, .. }
            | LocalSteeringGoal::Follow { target, .. }
            | LocalSteeringGoal::FaceEntity { target } => world
                .server_directed_target(world.player.guid, *target)
                .map_or_else(
                    || current_pose.rotation.to_heading(),
                    |resolved| current_pose.heading_to(&resolved.pose),
                ),
            LocalSteeringGoal::FaceHeading { heading } => *heading,
        };
        Some(heading)
    }

    fn resolved_arrival_distance(
        goal: &LocalSteeringGoal,
        waypoint_index: usize,
        leg_start_pose: WorldPosition,
        world: &WorldState,
    ) -> f32 {
        match goal {
            LocalSteeringGoal::MoveTo {
                arrival_distance, ..
            } => *arrival_distance,
            LocalSteeringGoal::FollowPath {
                waypoints,
                waypoint_radius,
                arrival_distance,
                ..
            } => {
                if waypoint_index + 1 < waypoints.len() {
                    intermediate_waypoint_clearance(
                        leg_start_pose,
                        waypoints,
                        waypoint_index,
                        *waypoint_radius,
                    )
                    .effective_radius
                } else {
                    *arrival_distance
                }
            }
            LocalSteeringGoal::Approach {
                target,
                arrival_distance,
                ..
            } => arrival_distance.unwrap_or_else(|| {
                world
                    .entities
                    .get(*target)
                    .and_then(|entity| entity.get_float_prop(PropertyFloat::UseRadius))
                    .map(|radius| (radius as f32).clamp(0.5, 6.0))
                    .unwrap_or(DEFAULT_STEERING_ARRIVAL_DISTANCE_M)
            }),
            LocalSteeringGoal::Follow {
                follow_distance, ..
            } => *follow_distance,
            LocalSteeringGoal::FaceHeading { .. } | LocalSteeringGoal::FaceEntity { .. } => 0.0,
        }
    }

    fn build_directed_state(
        goal: &LocalSteeringGoal,
        waypoint_index: usize,
        current_pose: WorldPosition,
        leg_start_pose: WorldPosition,
        run_rate: f32,
        world: &WorldState,
        continuing_path_leg: bool,
    ) -> Result<ServerDirectedMotionState, &'static str> {
        let arrival = Self::resolved_arrival_distance(goal, waypoint_index, leg_start_pose, world);
        match goal {
            LocalSteeringGoal::MoveTo {
                destination,
                gait,
                final_heading,
                ..
            } => begin_local_move_to_position(
                current_pose,
                *destination,
                arrival,
                run_rate,
                matches!(gait, Gait::Run),
                *final_heading,
                None,
            )
            .ok_or("invalid MoveTo steering parameters"),
            LocalSteeringGoal::FollowPath {
                waypoints,
                gait,
                final_heading,
                ..
            } => {
                let destination = *waypoints
                    .get(waypoint_index)
                    .ok_or("invalid FollowPath waypoint index")?;
                let leg_final_heading = if waypoint_index + 1 < waypoints.len() {
                    None
                } else {
                    *final_heading
                };
                begin_local_move_to_position(
                    current_pose,
                    destination,
                    arrival,
                    run_rate,
                    matches!(gait, Gait::Run),
                    leg_final_heading,
                    continuing_path_leg.then_some(FOLLOW_PATH_HAIRPIN_PIVOT_MIN_RAD),
                )
                .ok_or("invalid FollowPath steering parameters")
            }
            LocalSteeringGoal::Approach { target, gait, .. }
            | LocalSteeringGoal::Follow { target, gait, .. } => {
                if world.entities.get(*target).is_none() {
                    return Err("target entity does not exist");
                }
                begin_local_move_to_object(
                    current_pose,
                    *target,
                    arrival,
                    run_rate,
                    matches!(gait, Gait::Run),
                    false,
                )
                .ok_or("invalid object steering parameters")
            }
            LocalSteeringGoal::FaceHeading { heading } => {
                begin_local_turn_to_heading(*heading).ok_or("invalid FaceHeading parameters")
            }
            LocalSteeringGoal::FaceEntity { target } => {
                if world.entities.get(*target).is_none() {
                    return Err("target entity does not exist");
                }
                begin_local_turn_to_object(*target).ok_or("invalid FaceEntity parameters")
            }
        }
    }

    fn measure_distance(
        goal: &LocalSteeringGoal,
        waypoint_index: usize,
        current_pose: WorldPosition,
        world: &WorldState,
    ) -> Option<f32> {
        match goal {
            LocalSteeringGoal::MoveTo { destination, .. } => {
                Some(position_distance(current_pose, *destination))
            }
            LocalSteeringGoal::FollowPath { waypoints, .. } => waypoints
                .get(waypoint_index)
                .map(|wp| position_distance(current_pose, *wp)),
            LocalSteeringGoal::Approach { target, .. }
            | LocalSteeringGoal::Follow { target, .. }
            | LocalSteeringGoal::FaceEntity { target } => world
                .server_directed_target(world.player.guid, *target)
                .map(|resolved| current_pose.distance_to(&resolved.pose)),
            LocalSteeringGoal::FaceHeading { .. } => None,
        }
    }

    /// Arms a new directed leg and resets stuck-progress baselines.
    fn arm_leg(
        &mut self,
        now: Instant,
        current_pose: WorldPosition,
        world: &WorldState,
        continuing_path_leg: bool,
    ) -> Result<Option<f32>, LocalNavigationOutcome> {
        let run_rate = world.player_run_rate().unwrap_or(1.0).max(0.1);
        let state = Self::build_directed_state(
            &self.goal,
            self.waypoint_index,
            current_pose,
            self.leg_start_pose,
            run_rate,
            world,
            continuing_path_leg,
        )
        .map_err(|_| LocalNavigationOutcome::TargetLost)?;
        let distance = Self::measure_distance(&self.goal, self.waypoint_index, current_pose, world);
        self.directed = Some(state);
        self.last_distance = distance;
        self.best_distance = distance;
        self.last_heading = Some(current_pose.rotation.to_heading());
        self.last_progress_at = now;
        self.repivoting = false;
        Ok(distance)
    }

    /// Advances past any intermediate `FollowPath` waypoints already within `waypoint_radius` or
    /// whose incoming pass-through plane has been crossed within corridor tolerance.
    fn advance_follow_path_waypoints(
        &mut self,
        now: Instant,
        current_pose: WorldPosition,
        world: &WorldState,
        check_doors: bool,
    ) -> Result<(), LocalNavigationOutcome> {
        let LocalSteeringGoal::FollowPath {
            waypoints,
            waypoint_radius,
            ..
        } = &self.goal
        else {
            return Ok(());
        };
        let authoritative_z = path_has_authoritative_z(waypoints);
        let mut advanced = false;
        while self.waypoint_index + 1 < waypoints.len() {
            let waypoint = waypoints[self.waypoint_index];
            let next_waypoint = waypoints[self.waypoint_index + 1];
            let clearance = intermediate_waypoint_clearance(
                self.leg_start_pose,
                waypoints,
                self.waypoint_index,
                *waypoint_radius,
            );
            if waypoint_level_mismatch(
                current_pose,
                waypoint,
                authoritative_z,
                FOLLOW_PATH_LEVEL_MATCH_MAX_DZ_M,
            ) {
                break;
            }
            let within_radius =
                position_distance(current_pose, waypoint) <= clearance.effective_radius;
            let crossed_plane = !advanced
                && crossed_waypoint_plane(
                    self.leg_start_pose,
                    current_pose,
                    waypoint,
                    clearance.effective_radius,
                    clearance.tight_indoor,
                )
                && (clearance.bend_rad <= FOLLOW_PATH_GENTLE_BEND_MAX_RAD
                    || (advancing_along_outgoing_leg(current_pose, waypoint, next_waypoint)
                        && (!check_doors
                            || world
                                .find_blocking_door_on_segment(
                                    current_pose,
                                    next_waypoint,
                                    position_distance(current_pose, next_waypoint),
                                )
                                .is_none())));
            if within_radius || crossed_plane {
                self.waypoint_index += 1;
                self.leg_start_pose = current_pose;
                advanced = true;
            } else {
                break;
            }
        }
        if advanced {
            self.arm_leg(now, current_pose, world, true)?;
        }
        Ok(())
    }

    fn min_stuck_progress_meters(&self) -> f32 {
        let min_speed = match self.goal.gait() {
            Some(Gait::Walk) => STUCK_MIN_CLOSING_SPEED_WALK_MPS,
            _ => STUCK_MIN_CLOSING_SPEED_RUN_MPS,
        };
        (min_speed * self.stuck_timeout.as_secs_f32()).max(STUCK_PROGRESS_EPSILON_M)
    }

    /// Phase-aware stuck detector: tracks angular progress while turning in place and linear
    /// remaining-distance progress while translating. Anti-orbit re-pivots mid-leg preserve
    /// `best_distance` and `last_progress_at` so repeated ledge/wall edge-slides trigger `Stuck`
    /// promptly on `timeout`. Sliding on an unwalkable steep slope (`ContactState::Sliding`)
    /// never resets `last_progress_at`. Returns `true` when stuck.
    fn update_stuck_progress(
        &mut self,
        now: Instant,
        current_pose: WorldPosition,
        tick: StuckProgressTick,
    ) -> bool {
        if !matches!(
            self.goal,
            LocalSteeringGoal::MoveTo { .. }
                | LocalSteeringGoal::FollowPath { .. }
                | LocalSteeringGoal::Approach { .. }
                | LocalSteeringGoal::Follow { .. }
        ) {
            return false;
        }
        let heading = current_pose.rotation.to_heading();
        if tick.translating {
            let resuming_from_repivot = self.repivoting;
            self.repivoting = false;
            if self.travel.is_none() && !resuming_from_repivot {
                self.best_distance = tick.distance;
                self.last_progress_at = now;
            } else if let Some(dist) = tick.distance {
                let min_progress = self.min_stuck_progress_meters();
                let improved = !tick.sliding
                    && self
                        .best_distance
                        .is_none_or(|best| best - dist >= min_progress);
                if improved {
                    self.best_distance = Some(dist);
                    self.last_progress_at = now;
                } else if now.duration_since(self.last_progress_at) >= tick.timeout {
                    return true;
                }
            }
            self.last_heading = Some(heading);
        } else if tick.repivoted || self.repivoting {
            // Re-entering `InitialTurn` mid-leg due to anti-orbit drift must NOT reset linear
            // stuck progress; otherwise ledge/wall edge-sliding can loop for many seconds.
            self.repivoting = true;
            self.last_heading = Some(heading);
            if now.duration_since(self.last_progress_at) >= tick.timeout {
                return true;
            }
        } else if self.travel.is_some() {
            // Entering FinalTurn from Moving gets a fresh angular stuck window.
            self.last_heading = Some(heading);
            self.last_progress_at = now;
        } else {
            let turned = self.last_heading.is_none_or(|prev| {
                heading_delta_rad(prev, heading) >= STUCK_TURN_PROGRESS_EPSILON_RAD
            });
            if turned {
                self.last_heading = Some(heading);
                self.last_progress_at = now;
            } else if now.duration_since(self.last_progress_at) >= tick.timeout {
                return true;
            }
        }
        false
    }

    /// Evaluates one tick against authoritative poses and support state.
    #[cfg(test)]
    pub(in crate::client) fn advance(
        &mut self,
        now: Instant,
        world: &WorldState,
        steady_order: MotionOrder,
        support: DirectedMotionSupport,
    ) -> LocalSteeringTick {
        self.advance_with_void(now, world, steady_order, support, false)
    }

    /// Evaluates one tick against authoritative poses, support state, and whether reduced
    /// `PositionOnly` navigation is currently traversing uncommitted void (`in_void`).
    pub(in crate::client) fn advance_with_void(
        &mut self,
        now: Instant,
        world: &WorldState,
        steady_order: MotionOrder,
        support: DirectedMotionSupport,
        in_void: bool,
    ) -> LocalSteeringTick {
        let check_doors = !matches!(support, DirectedMotionSupport::PositionOnly);
        let effective_stuck_timeout =
            if in_void && matches!(support, DirectedMotionSupport::PositionOnly) {
                self.stuck_timeout.max(VOID_STUCK_TIMEOUT)
            } else {
                self.stuck_timeout
            };

        if let Some(max_duration) = self.max_duration
            && now.duration_since(self.started_at) >= max_duration
        {
            return LocalSteeringTick::finished(LocalNavigationOutcome::TimedOut);
        }

        let Some(current_pose) = world.local_player_runtime_pose() else {
            return LocalSteeringTick::finished(LocalNavigationOutcome::TargetLost);
        };

        let tick_dt = now
            .checked_duration_since(self.last_tick_at)
            .map(|d| d.as_secs_f32())
            .filter(|&dt| dt > 0.0)
            .unwrap_or(FOLLOW_PATH_DEFAULT_TICK_DT_S)
            .clamp(1.0 / 240.0, 0.1);
        self.last_tick_at = now;

        if let Err(outcome) =
            self.advance_follow_path_waypoints(now, current_pose, world, check_doors)
        {
            return LocalSteeringTick::finished(outcome);
        }

        // Check entity presence and distance ceiling for entity-targeted goals.
        let object_target: Option<ServerDirectedTarget> = match self.goal.target_guid() {
            Some(target) => {
                let Some(resolved) = world.server_directed_target(world.player.guid, target) else {
                    return LocalSteeringTick::finished(LocalNavigationOutcome::TargetLost);
                };
                if current_pose.distance_to(&resolved.pose) > MAX_STEERING_TARGET_DISTANCE_M {
                    return LocalSteeringTick::finished(LocalNavigationOutcome::TargetLost);
                }
                Some(resolved)
            }
            None => None,
        };

        let mut distance =
            Self::measure_distance(&self.goal, self.waypoint_index, current_pose, world);
        self.last_distance = distance;

        // Handle settled `Follow` re-arming with hysteresis.
        if self.directed.is_none() {
            if let LocalSteeringGoal::Follow {
                follow_distance, ..
            } = self.goal
            {
                if distance.is_some_and(|d| d > follow_distance + FOLLOW_REARM_HYSTERESIS_M) {
                    match self.arm_leg(now, current_pose, world, false) {
                        Ok(d) => distance = d,
                        Err(outcome) => return LocalSteeringTick::finished(outcome),
                    }
                } else {
                    self.travel = None;
                    return LocalSteeringTick::Settled {
                        order: idle_order(steady_order, support),
                    };
                }
            } else {
                return LocalSteeringTick::finished(LocalNavigationOutcome::Arrived);
            }
        }

        let mut repivoted = false;
        loop {
            let Some(state) = self.directed else {
                return LocalSteeringTick::finished(LocalNavigationOutcome::Arrived);
            };

            match resolve_server_directed_motion(
                state,
                steady_order,
                current_pose,
                support,
                object_target,
            ) {
                ServerDirectedMotionResolution::Active(step) => {
                    // Anti-orbit / corner-drift guard: if an actively translating leg drifts too
                    // far off-axis, briefly re-enter `InitialTurn` to pivot straight at the target.
                    // `FollowPath` steers via smooth 540 deg/s mouselook, so corners up to
                    // `FOLLOW_PATH_HAIRPIN_PIVOT_MIN_RAD` (115 deg) carve continuously; only true
                    // hairpins (or tight near-final overshoots within 1.5m) pivot in place.
                    if !repivoted
                        && matches!(
                            self.goal,
                            LocalSteeringGoal::MoveTo { .. } | LocalSteeringGoal::FollowPath { .. }
                        )
                        && let Some(travel) = step.travel
                        && !travel.moving_away
                    {
                        let repivot_limit = match &self.goal {
                            LocalSteeringGoal::FollowPath { waypoints, .. } => {
                                let final_leg = self.waypoint_index + 1 >= waypoints.len();
                                if final_leg
                                    && distance
                                        .is_some_and(|d| d <= FOLLOW_PATH_FINAL_ORBIT_GUARD_DIST_M)
                                {
                                    FOLLOW_PATH_FINAL_ORBIT_REPIVOT_RAD
                                } else {
                                    FOLLOW_PATH_HAIRPIN_PIVOT_MIN_RAD
                                }
                            }
                            _ => STEERING_ANTI_ORBIT_REPIVOT_RAD,
                        };
                        let desired_heading = current_pose.heading_to(&travel.target);
                        let heading_error =
                            heading_delta_rad(current_pose.rotation.to_heading(), desired_heading);
                        if heading_error > repivot_limit {
                            let run_rate = world.player_run_rate().unwrap_or(1.0).max(0.1);
                            if let Ok(pivot_state) = Self::build_directed_state(
                                &self.goal,
                                self.waypoint_index,
                                current_pose,
                                self.leg_start_pose,
                                run_rate,
                                world,
                                false,
                            ) {
                                self.directed = Some(pivot_state);
                                repivoted = true;
                                continue;
                            }
                        }
                    }

                    // Proactive in-stride closed-door guard (physical movement only): when a
                    // closed door replicates into PVS across the next ~1.8m of a `MoveTo` /
                    // `FollowPath` leg, halt cleanly inside interaction reach instead of
                    // colliding and waiting out `stuck_timeout`. Reduced `PositionOnly` clients
                    // do not collide with doors and pass straight through.
                    if check_doors
                        && matches!(
                            self.goal,
                            LocalSteeringGoal::MoveTo { .. } | LocalSteeringGoal::FollowPath { .. }
                        )
                        && let Some(travel) = step.travel
                        && !travel.moving_away
                        && let Some(door) = world.find_blocking_door_on_segment(
                            current_pose,
                            travel.target,
                            STEERING_DOOR_LOOKAHEAD_M,
                        )
                    {
                        self.travel = None;
                        return LocalSteeringTick::Finished {
                            outcome: LocalNavigationOutcome::Stuck,
                            stuck_detail: Some(door.into()),
                        };
                    }

                    let sliding = matches!(
                        support,
                        DirectedMotionSupport::Physical(
                            holtburger_world::motion::MotionContact::RequiresSupport(
                                holtburger_world::spatial::ContactState::Sliding
                            )
                        )
                    );
                    if self.update_stuck_progress(
                        now,
                        current_pose,
                        StuckProgressTick {
                            distance,
                            translating: step.travel.is_some(),
                            repivoted,
                            sliding,
                            timeout: effective_stuck_timeout,
                        },
                    ) {
                        self.travel = None;
                        return LocalSteeringTick::finished(LocalNavigationOutcome::Stuck);
                    }

                    self.directed = Some(step.state);
                    self.travel = step.travel;
                    let (mut order, facing_delta) = self.apply_follow_path_mouselook(
                        step.order,
                        step.travel,
                        current_pose,
                        tick_dt,
                        check_doors.then_some(world),
                    );
                    order = self.modulate_corner_order(order, step.travel, current_pose, distance);
                    let wire_drive = motion_order_to_wire_drive(order, self.goal_gait());
                    return LocalSteeringTick::Active {
                        order,
                        wire_drive,
                        travel: step.travel,
                        facing_delta,
                    };
                }
                ServerDirectedMotionResolution::Complete { .. } => {
                    if let LocalSteeringGoal::FollowPath { waypoints, .. } = &self.goal {
                        let authoritative_z = path_has_authoritative_z(waypoints);
                        if let Some(&wp) = waypoints.get(self.waypoint_index) {
                            let dxy = current_pose.horizontal_distance_to(&wp);
                            let complete_max_dz = (dxy * FOLLOW_PATH_COMPLETE_MAX_WALKABLE_SLOPE
                                + FOLLOW_PATH_COMPLETE_SLOPE_PAD_M)
                                .max(FOLLOW_PATH_LEVEL_MATCH_MAX_DZ_M);
                            if waypoint_level_mismatch(
                                current_pose,
                                wp,
                                authoritative_z,
                                complete_max_dz,
                            ) {
                                self.travel = None;
                                return LocalSteeringTick::finished(LocalNavigationOutcome::Stuck);
                            }
                        }
                        if self.waypoint_index + 1 < waypoints.len() {
                            self.waypoint_index += 1;
                            self.leg_start_pose = current_pose;
                            match self.arm_leg(now, current_pose, world, true) {
                                Ok(d) => {
                                    distance = d;
                                    continue;
                                }
                                Err(outcome) => {
                                    self.travel = None;
                                    return LocalSteeringTick::finished(outcome);
                                }
                            }
                        }
                    }
                    self.travel = None;
                    if matches!(self.goal, LocalSteeringGoal::Follow { .. }) {
                        self.directed = None;
                        return LocalSteeringTick::Settled {
                            order: idle_order(steady_order, support),
                        };
                    } else {
                        return LocalSteeringTick::finished(LocalNavigationOutcome::Arrived);
                    }
                }
                ServerDirectedMotionResolution::Failed(_) => {
                    self.travel = None;
                    return LocalSteeringTick::finished(LocalNavigationOutcome::TargetLost);
                }
            }
        }
    }

    /// Replaces capped retail keyboard turning on `FollowPath` with smooth client-side mouselook
    /// yaw steps (`FOLLOW_PATH_MOUSELOOK_YAW_RATE_RAD_S`) and pre-turn lookahead toward the next
    /// leg as the runner approaches an intermediate bend.
    fn apply_follow_path_mouselook(
        &self,
        mut order: MotionOrder,
        travel: Option<DirectedMotionTravel>,
        current_pose: WorldPosition,
        tick_dt: f32,
        door_check_world: Option<&WorldState>,
    ) -> (MotionOrder, f32) {
        let LocalSteeringGoal::FollowPath {
            waypoints,
            waypoint_radius,
            ..
        } = &self.goal
        else {
            return (order, 0.0);
        };
        if self.waypoint_index >= waypoints.len() {
            return (order, 0.0);
        }
        let max_step = FOLLOW_PATH_MOUSELOOK_YAW_RATE_RAD_S * tick_dt;
        let facing_delta = if let Some(travel) = travel.filter(|t| !t.moving_away) {
            let aim_heading = follow_path_aim_heading(
                current_pose,
                self.leg_start_pose,
                waypoints,
                self.waypoint_index,
                *waypoint_radius,
                travel.target,
                door_check_world,
            );
            let delta = signed_heading_delta(current_pose.rotation.to_heading(), aim_heading);
            if delta.abs() <= FOLLOW_PATH_MOVING_YAW_DEADBAND_RAD {
                0.0
            } else {
                delta.clamp(-max_step, max_step)
            }
        } else if let Some(latched) = self
            .directed
            .and_then(ServerDirectedMotionState::active_turn_heading)
        {
            // In-place `InitialTurn` / `FinalTurn`: `directed` only exits once `|delta|` drops
            // below retail's `0.0002 deg` epsilon or crosses the latched target heading. Never
            // zero small residuals here; on the final step, step past the latched target by a
            // tiny ~0.011 deg overshoot so f32 quaternion round-trips cannot strand the turn.
            let delta = signed_heading_delta(current_pose.rotation.to_heading(), latched);
            if delta.abs() >= max_step {
                delta.clamp(-max_step, max_step)
            } else {
                let sign = if delta < 0.0 { -1.0 } else { 1.0 };
                (delta + sign * FOLLOW_PATH_TURN_FINISH_OVERSHOOT_RAD).clamp(-max_step, max_step)
            }
        } else {
            return (order, 0.0);
        };
        // Suppress keyboard turn commands so physics does not double-turn alongside `facing_delta`.
        order.turn = None;
        (order, facing_delta)
    }

    /// Briefly taps `WALK_FORWARD` across tight indoor 90 deg apexes (e.g. 2m spiral staircases
    /// and narrow doorways) or sharp outdoor hairpins so fast runners stay inside corridor bounds.
    /// Moderate indoor bends (<= 65 deg) and 90 deg outdoor perimeter bends stay at full Run.
    fn modulate_corner_order(
        &self,
        mut order: MotionOrder,
        travel: Option<DirectedMotionTravel>,
        current_pose: WorldPosition,
        distance: Option<f32>,
    ) -> MotionOrder {
        let LocalSteeringGoal::FollowPath {
            waypoints,
            waypoint_radius,
            gait: Gait::Run,
            ..
        } = &self.goal
        else {
            return order;
        };
        if !matches!(order.forward, Some((MotionCommand::RUN_FORWARD, speed)) if speed >= 0.0) {
            return order;
        }
        let Some(travel) = travel.filter(|travel| !travel.moving_away) else {
            return order;
        };
        let desired_heading = current_pose.heading_to(&travel.target);
        let heading_error = heading_delta_rad(current_pose.rotation.to_heading(), desired_heading);
        let upcoming_clearance = (self.waypoint_index + 1 < waypoints.len()).then(|| {
            intermediate_waypoint_clearance(
                self.leg_start_pose,
                waypoints,
                self.waypoint_index,
                *waypoint_radius,
            )
        });
        let tight_indoor = upcoming_clearance.map_or_else(
            || !travel.target.is_outdoor_frame(),
            |clearance| clearance.tight_indoor,
        );
        let (min_corner_rad, apex_dist) = if tight_indoor {
            (INDOOR_WALK_CORNER_MIN_RAD, INDOOR_WALK_APEX_DIST_M)
        } else {
            (OUTDOOR_WALK_CORNER_MIN_RAD, OUTDOOR_WALK_APEX_DIST_M)
        };
        let carving_tight_turn = heading_error > min_corner_rad;
        let approaching_tight_apex = upcoming_clearance.is_some_and(|clearance| {
            distance.is_some_and(|dist| dist <= apex_dist) && clearance.bend_rad > min_corner_rad
        });
        if carving_tight_turn || approaching_tight_apex {
            order.forward = Some((MotionCommand::WALK_FORWARD, 1.0));
        }
        order
    }

    const fn goal_gait(&self) -> Gait {
        match self.goal {
            LocalSteeringGoal::MoveTo { gait, .. }
            | LocalSteeringGoal::FollowPath { gait, .. }
            | LocalSteeringGoal::Approach { gait, .. }
            | LocalSteeringGoal::Follow { gait, .. } => gait,
            LocalSteeringGoal::FaceHeading { .. } | LocalSteeringGoal::FaceEntity { .. } => {
                Gait::Walk
            }
        }
    }
}

/// Computes the planar heading bend angle (radians, `0..=pi`) at `waypoint` between the incoming
/// segment `leg_start -> waypoint` and outgoing segment `waypoint -> next_waypoint`.
fn waypoint_bend_angle_rad(
    leg_start: WorldPosition,
    waypoint: WorldPosition,
    next_waypoint: WorldPosition,
) -> f32 {
    let incoming = leg_start.delta_to(&waypoint);
    let outgoing = waypoint.delta_to(&next_waypoint);
    let in_len = incoming.x.hypot(incoming.y);
    let out_len = outgoing.x.hypot(outgoing.y);
    if in_len <= 1e-3 || out_len <= 1e-3 {
        return 0.0;
    }
    let cos_theta =
        ((incoming.x * outgoing.x + incoming.y * outgoing.y) / (in_len * out_len)).clamp(-1.0, 1.0);
    cos_theta.acos()
}

/// Returns `true` when transitioning between `a` and `b` crosses a doorway or cell-portal
/// boundary (outdoor <-> indoor, or two distinct indoor `EnvCell`s).
fn crosses_cell_boundary(a: WorldPosition, b: WorldPosition) -> bool {
    a.is_outdoor_frame() != b.is_outdoor_frame()
        || (!a.is_outdoor_frame() && a.landblock_id != b.landblock_id)
}

/// Returns `true` when `waypoint` sits on a staircase/ramp transition requiring tight corner
/// clearance: any vertical transition indoors (`|dz| >= INDOOR_STAIR_CLAMP_MIN_DZ_M`), or a sharp
/// bend (`>= CORNER_SHARP_BEND_RAD`) onto an exterior staircase/ramp outdoors so hairpin turns
/// never cut underneath the stairs on ground-level terrain.
fn is_tight_stair_waypoint(
    leg_start: WorldPosition,
    waypoint: WorldPosition,
    next_waypoint: WorldPosition,
    bend_rad: f32,
) -> bool {
    let has_stair_dz = (waypoint.coords.z - leg_start.coords.z).abs()
        >= INDOOR_STAIR_CLAMP_MIN_DZ_M
        || (next_waypoint.coords.z - waypoint.coords.z).abs() >= INDOOR_STAIR_CLAMP_MIN_DZ_M;
    has_stair_dz && (!waypoint.is_outdoor_frame() || bend_rad >= CORNER_SHARP_BEND_RAD)
}

/// Derived geometry and tightness policy for one intermediate `FollowPath` waypoint.
#[derive(Debug, Clone, Copy)]
struct WaypointClearance {
    bend_rad: f32,
    effective_radius: f32,
    /// True indoors, across any outdoor <-> indoor doorway / cell boundary, or on sharp outdoor
    /// bends onto rising staircases (tightens corner cut, pass-through corridor, pre-turn lead,
    /// and walk-apex braking uniformly).
    tight_indoor: bool,
}

/// Computes derived clearance and tightness policy for intermediate `waypoints[waypoint_index]`.
///
/// Doorway/cell-portal threshold crossings and tight staircase transitions clamp directly to
/// `INDOOR_SHARP_CORNER_RADIUS_M` (`0.45m`) so runners square up through doorframes and onto
/// indoor or exterior building staircases instead of clipping jambs or cutting underneath stairs.
/// Otherwise, outdoors, gentle bends (`<= 20 deg`) keep the caller's full `requested_radius`,
/// while sharper bends tighten smoothly down to `OUTDOOR_SHARP_CORNER_RADIUS_M` (`0.75m`). Flat
/// indoor bends derive their cap from bounded chord sagitta (`INDOOR_MAX_CORNER_CUT_M / sin(bend / 2)`),
/// honoring `requested_radius` on straight hallways.
fn intermediate_waypoint_clearance(
    leg_start: WorldPosition,
    waypoints: &[WorldPosition],
    waypoint_index: usize,
    requested_radius: f32,
) -> WaypointClearance {
    let waypoint = waypoints[waypoint_index];
    let next_waypoint = waypoints[waypoint_index + 1];
    let bend_rad = waypoint_bend_angle_rad(leg_start, waypoint, next_waypoint);
    let doorway_or_stair = crosses_cell_boundary(leg_start, waypoint)
        || crosses_cell_boundary(waypoint, next_waypoint)
        || is_tight_stair_waypoint(leg_start, waypoint, next_waypoint, bend_rad);
    let tight_indoor = !waypoint.is_outdoor_frame() || doorway_or_stair;
    let cap = if doorway_or_stair {
        INDOOR_SHARP_CORNER_RADIUS_M
    } else if waypoint.is_outdoor_frame() {
        let t = ((bend_rad - CORNER_GENTLE_BEND_RAD)
            / (CORNER_SHARP_BEND_RAD - CORNER_GENTLE_BEND_RAD))
            .clamp(0.0, 1.0);
        requested_radius + (OUTDOOR_SHARP_CORNER_RADIUS_M - requested_radius) * t
    } else {
        let half_sin = (bend_rad * 0.5).sin();
        if half_sin <= 1e-4 {
            requested_radius
        } else {
            (INDOOR_MAX_CORNER_CUT_M / half_sin).max(INDOOR_SHARP_CORNER_RADIUS_M)
        }
    };
    WaypointClearance {
        bend_rad,
        effective_radius: requested_radius.min(cap),
        tight_indoor,
    }
}

/// Computes the desired heading for an actively translating `FollowPath` leg, smoothly blending
/// toward the outgoing leg's heading right before an intermediate corner apex so the character
/// pre-turns naturally like a human using mouse-look.
fn follow_path_aim_heading(
    current_pose: WorldPosition,
    leg_start: WorldPosition,
    waypoints: &[WorldPosition],
    waypoint_index: usize,
    requested_radius: f32,
    target: WorldPosition,
    door_check_world: Option<&WorldState>,
) -> f32 {
    let base_heading = current_pose.heading_to(&target);
    if waypoint_index + 1 >= waypoints.len() {
        return base_heading;
    }
    let wp = waypoints[waypoint_index];
    let next_wp = waypoints[waypoint_index + 1];
    let clearance =
        intermediate_waypoint_clearance(leg_start, waypoints, waypoint_index, requested_radius);
    if clearance.bend_rad <= FOLLOW_PATH_PRETURN_MIN_BEND_RAD
        || clearance.bend_rad > FOLLOW_PATH_HAIRPIN_PIVOT_MIN_RAD
    {
        return base_heading;
    }
    let leg_len = position_distance(leg_start, wp);
    let max_lead = if clearance.tight_indoor {
        INDOOR_PRETURN_LEAD_M
    } else {
        OUTDOOR_PRETURN_LEAD_M
    };
    let lead_dist = max_lead.min(leg_len * 0.45);
    let dist = position_distance(current_pose, wp);
    if dist >= lead_dist || lead_dist <= clearance.effective_radius + 0.05 {
        return base_heading;
    }
    // Never pre-turn into a leg blocked by a closed door (physical movement only) — approach
    // the doorway apex squarely.
    if let Some(world) = door_check_world
        && world
            .find_blocking_door_on_segment(
                current_pose,
                next_wp,
                position_distance(current_pose, next_wp).min(STEERING_DOOR_LOOKAHEAD_M + lead_dist),
            )
            .is_some()
    {
        return base_heading;
    }
    let t = ((lead_dist - dist) / (lead_dist - clearance.effective_radius)).clamp(0.0, 1.0);
    let next_heading = current_pose.heading_to(&next_wp);
    let bend_delta = signed_heading_delta(base_heading, next_heading);
    base_heading + bend_delta * (t * FOLLOW_PATH_MAX_PRETURN_BLEND)
}

/// Returns `true` when `current` has positive planar projection along the outgoing segment
/// `waypoint -> next_waypoint`, distinguishing a runner who clipped past a corner onto the next
/// leg from one approaching wide on the outside of a doorway or detour apex.
fn advancing_along_outgoing_leg(
    current: WorldPosition,
    waypoint: WorldPosition,
    next_waypoint: WorldPosition,
) -> bool {
    let outgoing = waypoint.delta_to(&next_waypoint);
    if outgoing.x * outgoing.x + outgoing.y * outgoing.y <= 1e-4 {
        return false;
    }
    let offset = waypoint.delta_to(&current);
    offset.x * outgoing.x + offset.y * outgoing.y > 0.0
}

/// Returns `true` when `waypoints` carry real 3D elevations rather than all-zero 2D outdoor
/// placeholders (`coords.z == 0.0` on every waypoint). Evaluated across the full path so a
/// legitimate sea-level coastal waypoint (`z == 0.0`) inside a 3D path still enforces level checks.
fn path_has_authoritative_z(waypoints: &[WorldPosition]) -> bool {
    waypoints
        .iter()
        .any(|wp| !wp.is_outdoor_frame() || wp.coords.z.abs() > 1e-3)
}

/// Returns `true` when `authoritative_z` is enabled and `current` sits on a different vertical
/// level from `waypoint` (`|dz| > max_dz`).
fn waypoint_level_mismatch(
    current: WorldPosition,
    waypoint: WorldPosition,
    authoritative_z: bool,
    max_dz: f32,
) -> bool {
    authoritative_z && (current.coords.z - waypoint.coords.z).abs() > max_dz
}

fn crossed_waypoint_plane(
    leg_start: WorldPosition,
    current: WorldPosition,
    waypoint: WorldPosition,
    waypoint_radius: f32,
    tight_indoor: bool,
) -> bool {
    let seg = leg_start.delta_to(&waypoint);
    let seg_xy_sq = seg.x * seg.x + seg.y * seg.y;
    if seg_xy_sq <= 1e-4 {
        return false;
    }
    if waypoint_level_mismatch(
        current,
        waypoint,
        path_has_authoritative_z(&[waypoint]),
        FOLLOW_PATH_LEVEL_MATCH_MAX_DZ_M,
    ) {
        return false;
    }
    let offset = waypoint.delta_to(&current);
    let corridor = if tight_indoor {
        (waypoint_radius * INDOOR_PASSTHROUGH_CORRIDOR_MULTIPLIER)
            .min(INDOOR_PASSTHROUGH_MAX_CORRIDOR_M)
    } else {
        (waypoint_radius * FOLLOW_PATH_PASSTHROUGH_CORRIDOR_MULTIPLIER)
            .max(FOLLOW_PATH_PASSTHROUGH_MIN_CORRIDOR_M)
    };
    if offset.x.hypot(offset.y) > corridor {
        return false;
    }
    offset.x * seg.x + offset.y * seg.y >= 0.0
}

fn position_distance(from: WorldPosition, to: WorldPosition) -> f32 {
    if to.is_outdoor_frame() {
        from.horizontal_distance_to(&to)
    } else {
        from.distance_to(&to)
    }
}

fn idle_order(steady_order: MotionOrder, support: DirectedMotionSupport) -> MotionOrder {
    MotionOrder {
        style: steady_order.style,
        ..MotionOrder::default()
    }
    .with_character_presentation(support.presentation())
}

/// Projects a resolved `MotionOrder` into an equivalent wire `CharacterDrive` for `MoveToState`.
pub(in crate::client) fn motion_order_to_wire_drive(
    order: MotionOrder,
    fallback_gait: Gait,
) -> Option<CharacterDrive> {
    let (gait, longitudinal) = match order.forward {
        Some((MotionCommand::RUN_FORWARD, speed)) if speed >= 0.0 => {
            (Gait::Run, Some(LongitudinalMotion::Forward))
        }
        Some((MotionCommand::WALK_FORWARD, speed)) if speed < 0.0 => {
            (Gait::Walk, Some(LongitudinalMotion::Backward))
        }
        Some((MotionCommand::WALK_BACKWARDS, _)) => {
            (Gait::Walk, Some(LongitudinalMotion::Backward))
        }
        Some((MotionCommand::WALK_FORWARD, _)) => (Gait::Walk, Some(LongitudinalMotion::Forward)),
        _ => (fallback_gait, None),
    };
    let turning = match order.turn {
        Some((MotionCommand::TURN_RIGHT, speed)) => Some(if speed >= 0.0 {
            Turn::Right
        } else {
            Turn::Left
        }),
        Some((MotionCommand::TURN_LEFT, speed)) => Some(if speed >= 0.0 {
            Turn::Left
        } else {
            Turn::Right
        }),
        _ => None,
    };
    if longitudinal.is_none() && turning.is_none() {
        return None;
    }
    Some(CharacterDrive {
        gait,
        longitudinal,
        lateral: None,
        turning,
        turn_rate_scalar: None,
    })
}

#[cfg(test)]
mod tests;
