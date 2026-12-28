//! Camera-free targeted jump solver and settlement contracts shared by automation and clients.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use holtburger_common::position::WorldPosition;
use holtburger_common::{Guid, Quaternion, Vector3};
use holtburger_world::state::SelfJumpCapabilities;
use holtburger_world::{
    CollisionQueryPolicy, CollisionScene, ContactState, EntityCollisionSnapshot,
    PhysicalBodyDefinition, PhysicalCollisionFilter, RETAIL_GROUNDED_STEP_UP_M,
    RETAIL_WALKABLE_NORMAL_Z, SpatialBody, StaticSphereSweepRequest, WalkableSurfacePad,
};
use serde::{Deserialize, Serialize};

use crate::client::character_jump::{RETAIL_DOUBLE_GRAVITY, RETAIL_MINIMUM_JUMP_HEIGHT};
use crate::client::character_kinematics::retail_jump_kinematics;
use crate::client::character_motion::JumpExtent;
use crate::client::control::ControlSource;
use crate::client::precise_jump::{
    PreciseJumpLaunchParams, PreciseJumpWorldDisplacement, resolve_selected_precise_jump,
};
use crate::client::precise_jump_prediction::{
    PRECISE_JUMP_FIXED_TICK, PreciseJumpFlight, PreciseJumpFlightOutcome, PreciseJumpFlightRequest,
    PreciseJumpPredictionControl, PreciseJumpPredictionError,
    PreciseJumpPredictionIncompleteReason, PreciseJumpTarget, PreciseJumpTargetView,
    desired_landing_body_point, owner_for_position, point_between_anchors,
    predict_selected_precise_jump,
};
use crate::client::precise_jump_runtime::{
    PreciseJumpActionSequence, PreciseJumpTransactionFeedback, PreciseJumpTransactionOutcome,
    PreciseJumpTransactionRejection, PreparedPreciseJumpCommit,
};

/// Maximum fixed physics ticks evaluated per candidate rollout (matches interactive precise jump).
pub const TARGETED_JUMP_MAXIMUM_TICKS: u32 = 160;

/// Safety horizon for an in-flight targeted jump before emitting `TimedOut`.
const TARGETED_JUMP_AIRBORNE_DEADLINE: Duration = Duration::from_secs(10);

/// Small margin above minimum analytic extent to avoid f32 apex roundoff clipping a ledge lip.
const AUTO_POWER_SAFETY_MARGIN: f32 = 0.02;

/// Minimum extent separation between distinct candidates in the ascending auto-power ladder.
const AUTO_POWER_DEDUP_EPSILON: f32 = 0.005;

/// Minimum vertical descent (meters) for a jump to qualify as a downward drop eligible for the
/// safe-floor fallback when exact 0.35m touchdown is obstructed.
const DOWNWARD_DROP_MIN_DESCENT_M: f32 = 1.2;

/// Maximum elevation mismatch (meters) between touchdown and target floor for downward-drop fallback.
const DOWNWARD_DROP_MAX_Z_DELTA_M: f32 = 0.6;

/// Base horizontal distance (meters) between touchdown and target for shallow downward-drop
/// fallback, plus the maximum cap for deep (6-9m) drops where clearing the takeoff lip inevitably
/// carries the jumper farther horizontally before landing.
const DOWNWARD_DROP_MAX_HORIZ_MISS_M: f32 = 1.5;
const DOWNWARD_DROP_MAX_DEEP_HORIZ_MISS_M: f32 = 4.0;
const DOWNWARD_DROP_HORIZ_MISS_PER_DESCENT_M: f32 = 0.45;

/// Waist-height lift and sphere radius (meters) used to verify unobstructed walkability from a
/// downward-drop touchdown point to the requested target.
const DOWNWARD_DROP_SWEEP_LIFT_M: f32 = 0.55;
const DOWNWARD_DROP_SWEEP_RADIUS_M: f32 = 0.30;
/// Horizontal miss threshold (meters) above which intermediate downward floor probes verify
/// continuous walkable floor (rejecting chasms/trenches between separated ledges at the same Z).
const DOWNWARD_DROP_FLOOR_PROBE_MIN_HORIZ_M: f32 = 1.0;
const DOWNWARD_DROP_FLOOR_PROBE_STEP_M: f32 = 0.85;
const DOWNWARD_DROP_FLOOR_PROBE_RADIUS_M: f32 = 0.25;
const DOWNWARD_DROP_FLOOR_PROBE_DEPTH_M: f32 = 0.75;

/// Minimum interval width between consecutive coarse ladder steps eligible for midpoint refinement.
const AUTO_POWER_REFINEMENT_MIN_GAP: f32 = 0.08;

/// Maximum additional midpoint refinement rollouts when the coarse ladder is blocked.
const AUTO_POWER_REFINEMENT_MAX_PROBES: usize = 4;

/// Relative speed multipliers over analytic `d_xy / T(v_z)` and absolute fractions of
/// `max_run_speed` probed at minimum jump height on deep downward drops
/// (`delta.z <= -DOWNWARD_DROP_MIN_DESCENT_M`) so the jumper clears takeoff lips without
/// climbing into low doorway lintels or overshooting close pit targets.
const DOWNWARD_DROP_ANALYTIC_MULTIPLIERS: [f32; 3] = [1.5, 2.0, 2.6];
const DOWNWARD_DROP_SPEED_FRACTIONS: [f32; 4] = [0.28, 0.45, 0.70, 1.00];
const DOWNWARD_DROP_SPEED_DEDUP_EPSILON_MPS: f32 = 0.25;

/// Builds a deterministic, deduplicated ascending horizontal speed ladder (m/s) for deep downward
/// drops at retail's minimum jump height (`0.35m`).
fn build_downward_drop_speeds(
    delta: Vector3,
    gravity: f32,
    dt: f32,
    max_run_speed: f32,
) -> Vec<f32> {
    let v_z = (RETAIL_DOUBLE_GRAVITY * RETAIL_MINIMUM_JUMP_HEIGHT).sqrt();
    let v_c = v_z - 0.5 * gravity * dt;
    let disc = (v_c * v_c - 2.0 * gravity * delta.z).max(0.0);
    let flight_t = ((v_c + disc.sqrt()) / gravity).max(0.1);
    let analytic_speed = delta.x.hypot(delta.y) / flight_t;

    let mut raw = Vec::with_capacity(
        DOWNWARD_DROP_ANALYTIC_MULTIPLIERS.len() + DOWNWARD_DROP_SPEED_FRACTIONS.len(),
    );
    if analytic_speed.is_finite() && analytic_speed > 0.2 {
        for mult in DOWNWARD_DROP_ANALYTIC_MULTIPLIERS {
            raw.push((analytic_speed * mult).min(max_run_speed));
        }
    }
    for frac in DOWNWARD_DROP_SPEED_FRACTIONS {
        raw.push(max_run_speed * frac);
    }
    raw.sort_by(|a, b| a.total_cmp(b));
    let mut deduped = Vec::with_capacity(raw.len());
    for speed in raw {
        if speed <= analytic_speed + DOWNWARD_DROP_SPEED_DEDUP_EPSILON_MPS {
            continue;
        }
        if deduped
            .last()
            .is_none_or(|prev: &f32| (speed - *prev).abs() >= DOWNWARD_DROP_SPEED_DEDUP_EPSILON_MPS)
        {
            deduped.push(speed);
        }
    }
    deduped
}

/// Camera-free, pre-validated target specification for previewing or executing a targeted jump.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TargetedJumpTarget {
    position: WorldPosition,
    /// Unit surface normal when caller-supplied; defaults to `(0, 0, 1)` when `None`.
    normal: Option<Vector3>,
}

impl TargetedJumpTarget {
    /// Validates target position and optional surface normal once at the owning core boundary.
    pub fn new(position: WorldPosition, normal: Option<Vector3>) -> Result<Self, &'static str> {
        if position.landblock_id.is_null() {
            return Err("jump-to `target` requires a non-zero landblockId");
        }
        if !position.coords.x.is_finite()
            || !position.coords.y.is_finite()
            || !position.coords.z.is_finite()
        {
            return Err("jump-to `target` coordinates must be finite");
        }
        let normal = match normal {
            Some(n) => {
                if !n.x.is_finite() || !n.y.is_finite() || !n.z.is_finite() {
                    return Err("jump-to `normal` components must be finite");
                }
                let length = n.length();
                if !length.is_finite() || length <= 1e-5 {
                    return Err("jump-to `normal` must be non-zero");
                }
                Some(n * (1.0 / length))
            }
            None => None,
        };
        Ok(Self { position, normal })
    }

    pub const fn position(&self) -> WorldPosition {
        self.position
    }

    pub const fn normal(&self) -> Option<Vector3> {
        self.normal
    }

    /// Projects this already-validated target into the normalized collision anchor frame.
    pub(in crate::client) fn into_view(self) -> PreciseJumpTargetView {
        let anchor = owner_for_position(self.position.landblock_id);
        let committed_cell = ((self.position.landblock_id.0 & 0xffff) >= 0x0100)
            .then_some(self.position.landblock_id);
        PreciseJumpTargetView {
            anchor,
            point: self.position.coords,
            normal: self.normal.unwrap_or(Vector3::new(0.0, 0.0, 1.0)),
            committed_cell,
        }
    }
}

/// Request admitted by `ClientCommand::JumpTo`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TargetedJumpRequest {
    pub target: TargetedJumpTarget,
    pub launch: PreciseJumpLaunchParams,
    /// Optional world-generation guard for commands preceded by an off-tick auto-solve.
    pub expected_world_generation: Option<u64>,
}

/// Immutable snapshot captured on the runtime loop for off-tick jump solving.
pub struct TargetedJumpSnapshot {
    pub world_generation: u64,
    pub body: SpatialBody,
    pub capabilities: SelfJumpCapabilities,
    pub collision_scene: Arc<CollisionScene>,
    pub entity_collision: Arc<EntityCollisionSnapshot>,
}

impl TargetedJumpSnapshot {
    /// Returns a copy of this snapshot repositioned at a hypothetical grounded takeoff `from`
    /// without mutating live player state, enabling multi-hop jump-chain previews before leaping.
    pub fn with_takeoff_position(&self, from: WorldPosition) -> Result<Self, String> {
        if from.landblock_id.is_null()
            || !from.coords.x.is_finite()
            || !from.coords.y.is_finite()
            || !from.coords.z.is_finite()
        {
            return Err("jump takeoff `from` must be a finite, non-null WorldPosition".into());
        }
        let mut pose = if from.is_outdoor_frame() {
            from.normalize_outdoor_landblock_frame()
                .map_err(|_| "jump takeoff `from` is outside Dereth bounds".to_string())?
        } else {
            from
        };
        // Lift exact surface-level `from` coordinates (such as `WalkableSurfacePad.position`) by
        // the grounded rest epsilon (5 mm) so the support sphere starts tangent-clear of BSP ledge
        // polygons, matching a live grounded player body.
        const HYPOTHETICAL_TAKEOFF_SURFACE_EPSILON_M: f32 = 0.005;
        pose.coords.z += HYPOTHETICAL_TAKEOFF_SURFACE_EPSILON_M;
        let q = pose.rotation;
        let q_norm_sq = q.w * q.w + q.x * q.x + q.y * q.y + q.z * q.z;
        if !q_norm_sq.is_finite() || q_norm_sq < 1e-6 {
            pose.rotation = Quaternion::identity();
        }
        let mut body = self.body.clone();
        body.reposition_for_grounded_prediction(&self.collision_scene, pose)
            .map_err(|error| format!("failed to place jump takeoff `from`: {error}"))?;
        Ok(Self {
            world_generation: self.world_generation,
            body,
            capabilities: self.capabilities.clone(),
            collision_scene: Arc::clone(&self.collision_scene),
            entity_collision: Arc::clone(&self.entity_collision),
        })
    }
}

/// Compact jump-reachability summary computed for one [`WalkableSurfacePad`].
#[derive(Debug, Clone, PartialEq)]
pub struct WalkableSurfaceJumpEvaluation {
    /// `true` iff a collision-verified arc from `snapshot` lands on the pad.
    pub reachable: bool,
    /// Lowest verified jump power in `[0.001, 1.0]` when `reachable == true`.
    pub power: Option<JumpExtent>,
    /// Predicted touchdown surface position (when verified or a close miss was simulated).
    pub landed_position: Option<WorldPosition>,
    /// Maximum body Z altitude reached along the simulated arc.
    pub apex_z: Option<f32>,
    /// Structured failure reason when `reachable == false`.
    pub reason: Option<TargetedJumpUnreachableReason>,
}

/// Shared ballistic preflight state extracted once from a [`TargetedJumpSnapshot`] and reused
/// across single-target `solve_targeted_jump` and batch `evaluate_walkable_surface_jumps`.
struct JumpPreflight {
    physical_definition: PhysicalBodyDefinition,
    support_sphere: holtburger_world::GroundedSphere,
    walkable_normal_z: f32,
    max_run_speed: f32,
    gravity: f32,
    dt: f32,
}

impl JumpPreflight {
    fn from_snapshot(
        snapshot: &TargetedJumpSnapshot,
    ) -> Result<Self, TargetedJumpUnreachableReason> {
        if snapshot.body.contact == ContactState::Airborne {
            return Err(TargetedJumpUnreachableReason::Airborne);
        }
        let Some(physical) = snapshot.body.physical.as_ref() else {
            return Err(TargetedJumpUnreachableReason::BodyUnavailable);
        };
        let PhysicalBodyDefinition::Grounded { spheres, config } = physical.definition else {
            return Err(TargetedJumpUnreachableReason::BodyUnavailable);
        };
        let Ok(kinematics) = retail_jump_kinematics(
            snapshot.capabilities.run_rate_scalar,
            snapshot.capabilities.full_extent_jump_height,
        ) else {
            return Err(TargetedJumpUnreachableReason::BodyUnavailable);
        };
        Ok(Self {
            physical_definition: physical.definition,
            support_sphere: spheres.support,
            walkable_normal_z: config.walkable_normal_z,
            max_run_speed: kinematics.movement().base_run_forward_speed()
                * kinematics.movement().run_rate_scalar(),
            gravity: -config.gravity,
            dt: PRECISE_JUMP_FIXED_TICK.as_secs_f32(),
        })
    }

    fn prepare_target(
        &self,
        snapshot: &TargetedJumpSnapshot,
        target: TargetedJumpTarget,
    ) -> Result<(PreciseJumpTarget, PreciseJumpWorldDisplacement, f32), TargetedJumpUnreachableReason>
    {
        let target_view = target.into_view();
        if target_view.normal.z < self.walkable_normal_z {
            return Err(TargetedJumpUnreachableReason::NonWalkableTarget);
        }
        let Ok(validated_target) = PreciseJumpTarget::from_view(target_view) else {
            return Err(TargetedJumpUnreachableReason::InvalidTarget);
        };
        let desired = desired_landing_body_point(
            &snapshot.body,
            validated_target.view(),
            self.support_sphere,
        );
        let Ok(displacement) =
            PreciseJumpWorldDisplacement::new(desired - snapshot.body.pose.coords)
        else {
            return Err(TargetedJumpUnreachableReason::InvalidTarget);
        };
        let Some(min_raw) = compute_minimum_analytic_extent(
            displacement.get(),
            self.gravity,
            self.dt,
            self.max_run_speed,
            snapshot.capabilities.full_extent_jump_height,
        ) else {
            return Err(TargetedJumpUnreachableReason::BodyUnavailable);
        };
        Ok((validated_target, displacement, min_raw))
    }
}

/// Evaluates jump reachability from `snapshot` to each pad in `pads`.
///
/// Applies an O(1) analytic ballistic pre-filter before running collision rollouts so pads beyond
/// maximum Jump skill range return `OutOfRange` immediately without simulating flight arcs.
pub fn evaluate_walkable_surface_jumps(
    snapshot: &TargetedJumpSnapshot,
    pads: &[WalkableSurfacePad],
    cancelled: &AtomicBool,
) -> Result<Vec<WalkableSurfaceJumpEvaluation>, PreciseJumpPredictionError> {
    let quick_fail = |reason| WalkableSurfaceJumpEvaluation {
        reachable: false,
        power: None,
        landed_position: None,
        apex_z: None,
        reason: Some(reason),
    };
    if pads.is_empty() {
        return Ok(Vec::new());
    }
    let preflight = match JumpPreflight::from_snapshot(snapshot) {
        Ok(preflight) => preflight,
        Err(reason) => return Ok(vec![quick_fail(reason); pads.len()]),
    };

    let mut results = Vec::with_capacity(pads.len());
    for pad in pads {
        let Ok(target) = TargetedJumpTarget::new(pad.position, Some(pad.normal)) else {
            results.push(quick_fail(TargetedJumpUnreachableReason::InvalidTarget));
            continue;
        };
        let (_, _, min_raw) = match preflight.prepare_target(snapshot, target) {
            Ok(prepared) => prepared,
            Err(reason) => {
                results.push(quick_fail(reason));
                continue;
            }
        };
        if min_raw > JumpExtent::MAXIMUM.get() {
            results.push(quick_fail(TargetedJumpUnreachableReason::OutOfRange));
            continue;
        }
        let solution = solve_targeted_jump(snapshot, target, None, false, cancelled)?;
        results.push(WalkableSurfaceJumpEvaluation {
            reachable: solution.reachable,
            power: solution.power(),
            landed_position: solution.landed_position,
            apex_z: solution.apex_z,
            reason: solution.reason,
        });
    }
    Ok(results)
}

/// Structured reason why a targeted jump preview or auto-solve could not reach its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum TargetedJumpUnreachableReason {
    Airborne,
    OutOfRange,
    InsufficientPower,
    Blocked,
    NonWalkableTarget,
    CollisionUnavailable,
    FlightHorizonExhausted,
    BodyUnavailable,
    InvalidTarget,
}

/// Outcome of camera-free jump solving (single explicit power or auto-power ladder).
#[derive(Debug, Clone, PartialEq)]
pub struct TargetedJumpSolution {
    /// `true` iff a collision-verified landing matched the requested target surface.
    pub reachable: bool,
    /// Selected or auto-solved launch parameters (`None` if pre-flight failed before rollout).
    pub launch: Option<PreciseJumpLaunchParams>,
    /// Predicted landing surface position (best attempt when `reachable == false`).
    pub landed_position: Option<WorldPosition>,
    /// Maximum body Z altitude reached along the predicted trajectory (useful under low ceilings).
    pub apex_z: Option<f32>,
    /// Predicted flight duration in milliseconds for the selected/best rollout.
    pub flight_duration_ms: Option<u32>,
    /// Structured reason when `reachable == false`.
    pub reason: Option<TargetedJumpUnreachableReason>,
    /// Number of collision rollouts performed (`0` on pre-flight rejection, `1` for explicit power, `1..=17` for auto).
    pub attempts: u8,
    /// Sampled world positions along the simulated physics arc (populated when requested).
    pub trajectory: Vec<WorldPosition>,
}

impl TargetedJumpSolution {
    /// Selected or auto-solved vertical jump extent, if available.
    pub fn power(&self) -> Option<JumpExtent> {
        self.launch.map(PreciseJumpLaunchParams::extent)
    }

    /// Optional decoupled horizontal launch speed (m/s) selected by auto-solve on deep drops.
    pub fn horizontal_speed_override(&self) -> Option<f32> {
        self.launch
            .and_then(PreciseJumpLaunchParams::planar_speed_override)
    }
}

/// Active targeted jump snapshot exposed on `SelfView` while a jump is queued or in-flight.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TargetedJumpStatus {
    pub correlation_id: u64,
    pub target: WorldPosition,
    pub power: f32,
}

/// Cold lifecycle snapshot of a queued or in-flight targeted jump for frontend presentation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActiveTargetedJumpSnapshot {
    pub correlation_id: u64,
    pub origin: ControlSource,
    pub target: WorldPosition,
    /// Unit surface normal in AC Z-up coordinates.
    pub normal: Vector3,
    pub power: f32,
}

/// Terminal outcome of an admitted or pre-flight-rejected targeted jump command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum TargetedJumpOutcome {
    Landed,
    RejectedUnreachable,
    RejectedAirborne,
    RejectedUnsupported,
    RejectedOverburdened,
    RejectedLaunch,
    InterruptedByUser,
    Cancelled,
    Superseded,
    Teleported,
    TimedOut,
}

/// Terminal outcome emitted on `jump-finished` (for admitted jumps) or returned inline on
/// pre-flight rejections (`correlation_id: None`, no event emitted).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TargetedJumpFinished {
    /// Core-minted correlation ID for admitted jumps (`None` for pre-flight rejections).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<u64>,
    pub origin: ControlSource,
    pub outcome: TargetedJumpOutcome,
    /// Power actually committed (`None` if rejected before takeoff).
    pub power: Option<f32>,
    /// Actual player position when the jump settled or was rejected.
    pub position: Option<WorldPosition>,
    /// Diagnostic predicted first-impact landing point when `outcome == RejectedUnreachable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicted_landing: Option<WorldPosition>,
    /// Whether touchdown was within support-sphere tolerance of the requested target.
    pub matched_target: bool,
    /// Structured reachability reason when `outcome == RejectedUnreachable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreachable_reason: Option<TargetedJumpUnreachableReason>,
}

/// Converts a landing contact point in `flight_anchor` coordinates back to a canonical `WorldPosition`.
pub(in crate::client) fn world_position_from_landing(
    flight_anchor: Guid,
    contact_point: Vector3,
    committed_cell: Option<Guid>,
) -> WorldPosition {
    if let Some(cell) = committed_cell {
        let cell_anchor = owner_for_position(cell);
        let cell_coords = point_between_anchors(contact_point, flight_anchor, cell_anchor);
        return WorldPosition {
            landblock_id: cell,
            coords: cell_coords,
            rotation: Quaternion::identity(),
        };
    }
    let outdoor_frame = Guid((flight_anchor.0 & 0xffff_0000) | 1);
    let pos =
        WorldPosition::from_outdoor_frame(outdoor_frame, contact_point, Quaternion::identity());
    pos.normalize_outdoor_landblock_frame()
        .unwrap_or(pos)
        .normalize_outdoor_cell()
}

/// Computes the minimum unconstrained `JumpExtent` required to ballistically reach `delta`
/// at or below `max_run_speed` under discrete integration step `dt`.
///
/// Returns `None` if capabilities/gravity are invalid, or a raw extent that may exceed `1.0`
/// when the target is out of open-air ballistic range.
fn compute_minimum_analytic_extent(
    delta: Vector3,
    gravity: f32,
    dt: f32,
    max_run_speed: f32,
    full_extent_jump_height: f32,
) -> Option<f32> {
    if !gravity.is_finite()
        || gravity <= 0.0
        || !max_run_speed.is_finite()
        || max_run_speed <= 0.0
        || !full_extent_jump_height.is_finite()
        || full_extent_jump_height <= 0.0
    {
        return None;
    }
    let half_g_dt = 0.5 * gravity * dt;

    // Height floor: v_c^2 >= 2 * g * delta.z
    let v_c_height = if delta.z > 0.0 {
        (2.0 * gravity * delta.z).sqrt()
    } else {
        0.0
    };

    // Horizontal range floor: T_min = d_xy / max_run_speed, and
    // delta.z = v_c * T - 0.5 * g * T^2 => v_c >= (0.5 * g * T^2 + delta.z) / T.
    let d_xy = (delta.x * delta.x + delta.y * delta.y).sqrt();
    let v_c_range = if d_xy > 1e-4 {
        let t_min = d_xy / max_run_speed;
        ((0.5 * gravity * t_min * t_min + delta.z) / t_min).max(0.0)
    } else {
        0.0
    };

    let v_z_min = v_c_height.max(v_c_range) + half_g_dt;
    let raw_extent = (v_z_min * v_z_min / RETAIL_DOUBLE_GRAVITY) / full_extent_jump_height;
    raw_extent.is_finite().then_some(raw_extent.max(0.0))
}

/// Computes the lowest `JumpExtent` above retail's `0.35m` minimum jump height floor.
/// Any smaller extent resolves to the exact same vertical launch velocity.
fn minimum_effective_extent(full_extent_jump_height: f32) -> f32 {
    if !full_extent_jump_height.is_finite() || full_extent_jump_height <= 0.0 {
        return JumpExtent::MINIMUM.get();
    }
    (RETAIL_MINIMUM_JUMP_HEIGHT / full_extent_jump_height)
        .clamp(JumpExtent::MINIMUM.get(), JumpExtent::MAXIMUM.get())
}

/// Builds a deterministic, deduplicated ascending ladder of at most 6 candidate powers
/// from `min_extent` (clamped at retail's minimum effective height floor) up to `JumpExtent::MAXIMUM`.
fn build_power_ladder(min_extent: f32, full_extent_jump_height: f32) -> Vec<JumpExtent> {
    let min_floor = minimum_effective_extent(full_extent_jump_height);
    let min_val = min_extent.clamp(min_floor, JumpExtent::MAXIMUM.get());
    let margin_val = (min_val + AUTO_POWER_SAFETY_MARGIN).min(JumpExtent::MAXIMUM.get());

    let mut raw = Vec::with_capacity(6);
    raw.push(min_val);
    if margin_val > min_val + AUTO_POWER_DEDUP_EPSILON {
        raw.push(margin_val);
    }
    let span = JumpExtent::MAXIMUM.get() - margin_val;
    if span > AUTO_POWER_DEDUP_EPSILON {
        for frac in [0.25_f32, 0.50, 0.75, 1.0] {
            raw.push((margin_val + span * frac).min(JumpExtent::MAXIMUM.get()));
        }
    } else {
        raw.push(JumpExtent::MAXIMUM.get());
    }

    let mut ladder = Vec::with_capacity(6);
    for value in raw {
        let Ok(extent) = JumpExtent::new(value) else {
            continue;
        };
        let is_duplicate = ladder.last().is_some_and(|prev: &JumpExtent| {
            (extent.get() - prev.get()).abs() < AUTO_POWER_DEDUP_EPSILON
        });
        if !is_duplicate {
            ladder.push(extent);
        }
    }
    if ladder.is_empty() {
        ladder.push(JumpExtent::MAXIMUM);
    }
    ladder
}

/// Builds bounded ascending midpoint refinement probes across wide gaps in `coarse`.
fn build_refinement_ladder(coarse: &[JumpExtent]) -> Vec<JumpExtent> {
    let mut refined = Vec::with_capacity(AUTO_POWER_REFINEMENT_MAX_PROBES);
    for pair in coarse.windows(2) {
        let low = pair[0].get();
        let high = pair[1].get();
        if high - low < AUTO_POWER_REFINEMENT_MIN_GAP {
            continue;
        }
        if let Ok(mid) = JumpExtent::new((low + high) * 0.5) {
            refined.push(mid);
            if refined.len() >= AUTO_POWER_REFINEMENT_MAX_PROBES {
                break;
            }
        }
    }
    refined
}

/// Converts collision-simulated flight segments into deduplicated `WorldPosition` samples.
fn extract_trajectory(
    flight: &PreciseJumpFlight,
    landed_pos: Option<WorldPosition>,
) -> Vec<WorldPosition> {
    let mut points = Vec::with_capacity(flight.segments.len() + 2);
    let mut push_unique = |pos: WorldPosition| {
        let duplicate = points.last().is_some_and(|prev: &WorldPosition| {
            prev.landblock_id == pos.landblock_id && prev.coords.distance(&pos.coords) < 1e-4
        });
        if !duplicate {
            points.push(pos);
        }
    };
    if let Some(first) = flight.segments.first() {
        push_unique(world_position_from_landing(
            flight.anchor,
            first.start,
            first.committed_cell,
        ));
    }
    for segment in &flight.segments {
        push_unique(world_position_from_landing(
            flight.anchor,
            segment.end,
            segment.committed_cell,
        ));
    }
    if let Some(landed) = landed_pos {
        push_unique(landed);
    }
    points
}

struct BestJumpMiss {
    miss_distance: f32,
    launch: PreciseJumpLaunchParams,
    anchor: Guid,
    contact_point: Vector3,
    committed_cell: Option<Guid>,
    landed_pos: WorldPosition,
    apex_z: Option<f32>,
    duration_ms: u32,
    trajectory: Vec<WorldPosition>,
}

/// Solves a camera-free targeted jump against immutable collision snapshots.
///
/// When `power` is `Some(p)`, evaluates exactly that power (`attempts == 1`).
/// When `power` is `None`, computes the minimum analytic feasibility floor and probes an
/// ascending ladder (up to 6 coarse candidates plus up to 4 midpoint refinements if the coarse
/// pass is blocked by an obstacle lip or low overhang), returning the first collision-verified landing.
/// When `include_trajectory` is `true`, populates `solution.trajectory` directly from the
/// simulated collision segments.
pub fn solve_targeted_jump(
    snapshot: &TargetedJumpSnapshot,
    target: TargetedJumpTarget,
    power: Option<JumpExtent>,
    include_trajectory: bool,
    cancelled: &AtomicBool,
) -> Result<TargetedJumpSolution, PreciseJumpPredictionError> {
    let unreachable = |reason| {
        Ok(TargetedJumpSolution {
            reachable: false,
            launch: None,
            landed_position: None,
            apex_z: None,
            flight_duration_ms: None,
            reason: Some(reason),
            attempts: 0,
            trajectory: Vec::new(),
        })
    };

    let preflight = match JumpPreflight::from_snapshot(snapshot) {
        Ok(preflight) => preflight,
        Err(reason) => return unreachable(reason),
    };
    let (validated_target, displacement, min_raw) = match preflight.prepare_target(snapshot, target)
    {
        Ok(prepared) => prepared,
        Err(reason) => return unreachable(reason),
    };
    let heading = snapshot.body.pose.rotation.to_heading();
    let max_ticks = NonZeroU32::new(TARGETED_JUMP_MAXIMUM_TICKS).expect("non-zero max ticks");
    let now = Instant::now();

    let (candidates, out_of_range_ballistic, insufficient_explicit_power) = match power {
        Some(explicit) => (vec![explicit], false, min_raw > explicit.get() + 1e-4),
        None => {
            if min_raw > JumpExtent::MAXIMUM.get() {
                // Target is ballistically out of range even at full power; run 1 rollout at
                // MAXIMUM to provide a diagnostic landing position.
                (vec![JumpExtent::MAXIMUM], true, false)
            } else {
                (
                    build_power_ladder(min_raw, snapshot.capabilities.full_extent_jump_height),
                    false,
                    false,
                )
            }
        }
    };

    let mut state = JumpSearchState {
        attempts: 0,
        best_miss: None,
        best_downward_drop: None,
        incomplete_reason: None,
    };
    let search_ctx = JumpSearchContext {
        snapshot,
        physical_definition: preflight.physical_definition,
        heading,
        displacement,
        validated_target: &validated_target,
        max_ticks,
        now,
        dt: preflight.dt,
        include_trajectory,
        cancelled,
    };

    let analytic_candidates: Vec<PreciseJumpLaunchParams> = candidates
        .iter()
        .copied()
        .map(PreciseJumpLaunchParams::new)
        .collect();
    if let Some(solution) = run_jump_pass(&search_ctx, &mut state, &analytic_candidates)? {
        return Ok(solution);
    }

    // For deep downward drops (e.g. indoor 6-9m pit/stairwell drops under low 2.5-3.0m doorway
    // lintels), `d_xy / T(v_z)` at minimum jump height is often too slow to clear the takeoff
    // ledge lip before descending, while higher powers smash the lintel. Probe decoupled
    // horizontal speeds at retail's minimum jump height (`0.35m` apex) before midpoint refinement.
    if power.is_none()
        && !out_of_range_ballistic
        && displacement.get().z <= -DOWNWARD_DROP_MIN_DESCENT_M
        && state.incomplete_reason != Some(TargetedJumpUnreachableReason::CollisionUnavailable)
        && let Ok(min_extent) = JumpExtent::new(minimum_effective_extent(
            snapshot.capabilities.full_extent_jump_height,
        ))
    {
        let drop_candidates: Vec<PreciseJumpLaunchParams> = build_downward_drop_speeds(
            displacement.get(),
            preflight.gravity,
            preflight.dt,
            preflight.max_run_speed,
        )
        .into_iter()
        .filter_map(|speed| PreciseJumpLaunchParams::with_planar_speed_override(min_extent, speed))
        .collect();
        if let Some(solution) = run_jump_pass(&search_ctx, &mut state, &drop_candidates)? {
            return Ok(solution);
        }
    }

    // When auto-solve's coarse ladder is blocked (e.g. a parapet lip blocking low arcs while a
    // ceiling/overhang blocks high arcs), probe midpoints across wide ladder intervals.
    if power.is_none()
        && !out_of_range_ballistic
        && state.best_miss.is_some()
        && state.incomplete_reason != Some(TargetedJumpUnreachableReason::CollisionUnavailable)
    {
        let refined: Vec<PreciseJumpLaunchParams> = build_refinement_ladder(&candidates)
            .into_iter()
            .map(PreciseJumpLaunchParams::new)
            .collect();
        if !refined.is_empty()
            && let Some(solution) = run_jump_pass(&search_ctx, &mut state, &refined)?
        {
            return Ok(solution);
        }
    }

    // For downward drops (e.g. indoor 6m pit drops targeting a lower doorway), accept the closest
    // safe walkable touchdown at the target floor elevation within the descent-scaled horizontal
    // envelope (1.5m..=4.0m) whenever the waist-height sweep and intermediate floor probes pass.
    if !out_of_range_ballistic && let Some(miss) = state.best_downward_drop.take() {
        return Ok(TargetedJumpSolution {
            reachable: true,
            launch: Some(miss.launch),
            landed_position: Some(miss.landed_pos),
            apex_z: miss.apex_z,
            flight_duration_ms: Some(miss.duration_ms),
            reason: None,
            attempts: state.attempts,
            trajectory: miss.trajectory,
        });
    }

    let reason = if out_of_range_ballistic {
        TargetedJumpUnreachableReason::OutOfRange
    } else if insufficient_explicit_power {
        TargetedJumpUnreachableReason::InsufficientPower
    } else if state.best_miss.is_some() {
        TargetedJumpUnreachableReason::Blocked
    } else {
        state
            .incomplete_reason
            .unwrap_or(TargetedJumpUnreachableReason::Blocked)
    };

    let (miss_launch, landed_position, apex_z, flight_duration_ms, trajectory) =
        match state.best_miss {
            Some(miss) => (
                Some(miss.launch),
                Some(miss.landed_pos),
                miss.apex_z,
                Some(miss.duration_ms),
                miss.trajectory,
            ),
            None => (
                power.map(PreciseJumpLaunchParams::new),
                None,
                None,
                None,
                Vec::new(),
            ),
        };

    Ok(TargetedJumpSolution {
        reachable: false,
        launch: miss_launch,
        landed_position,
        apex_z,
        flight_duration_ms,
        reason: Some(reason),
        attempts: state.attempts,
        trajectory,
    })
}

struct JumpSearchContext<'a> {
    snapshot: &'a TargetedJumpSnapshot,
    physical_definition: PhysicalBodyDefinition,
    heading: f32,
    displacement: PreciseJumpWorldDisplacement,
    validated_target: &'a PreciseJumpTarget,
    max_ticks: NonZeroU32,
    now: Instant,
    dt: f32,
    include_trajectory: bool,
    cancelled: &'a AtomicBool,
}

struct JumpSearchState {
    attempts: u8,
    best_miss: Option<BestJumpMiss>,
    best_downward_drop: Option<BestJumpMiss>,
    incomplete_reason: Option<TargetedJumpUnreachableReason>,
}

fn run_jump_pass(
    ctx: &JumpSearchContext<'_>,
    state: &mut JumpSearchState,
    candidates: &[PreciseJumpLaunchParams],
) -> Result<Option<TargetedJumpSolution>, PreciseJumpPredictionError> {
    for &launch in candidates {
        let Ok(selected) = resolve_selected_precise_jump(
            PRECISE_JUMP_FIXED_TICK,
            &ctx.snapshot.capabilities,
            ctx.physical_definition,
            ctx.heading,
            ctx.displacement,
            launch,
        ) else {
            return Ok(Some(TargetedJumpSolution {
                reachable: false,
                launch: None,
                landed_position: None,
                apex_z: None,
                flight_duration_ms: None,
                reason: Some(TargetedJumpUnreachableReason::BodyUnavailable),
                attempts: 0,
                trajectory: Vec::new(),
            }));
        };

        state.attempts = state.attempts.saturating_add(1);
        let flight = predict_selected_precise_jump(
            PreciseJumpFlightRequest {
                body: &ctx.snapshot.body,
                collision_scene: &ctx.snapshot.collision_scene,
                entity_collision: &ctx.snapshot.entity_collision,
                target: ctx.validated_target,
                candidate: selected.candidate(),
                maximum_ticks: ctx.max_ticks,
                start_time: ctx.now,
            },
            PreciseJumpPredictionControl {
                cancelled: ctx.cancelled,
            },
        )?;
        let duration_ms = ((flight.solver_ticks as f32) * ctx.dt * 1000.0).round() as u32;
        let apex_z = flight
            .segments
            .iter()
            .flat_map(|seg| [seg.start.z, seg.end.z])
            .reduce(f32::max);

        match flight.outcome {
            PreciseJumpFlightOutcome::Landed {
                contact_point,
                committed_cell,
                matches_target,
                ..
            } => {
                let landed_pos =
                    world_position_from_landing(flight.anchor, contact_point, committed_cell);
                if matches_target {
                    let trajectory = if ctx.include_trajectory {
                        extract_trajectory(&flight, Some(landed_pos))
                    } else {
                        Vec::new()
                    };
                    return Ok(Some(TargetedJumpSolution {
                        reachable: true,
                        launch: Some(launch),
                        landed_position: Some(landed_pos),
                        apex_z,
                        flight_duration_ms: Some(duration_ms),
                        reason: None,
                        attempts: state.attempts,
                        trajectory,
                    }));
                }
                let miss_distance = contact_point.distance(&ctx.validated_target.view().point);
                let candidate_miss = BestJumpMiss {
                    miss_distance,
                    launch,
                    anchor: flight.anchor,
                    contact_point,
                    committed_cell,
                    landed_pos,
                    apex_z,
                    duration_ms,
                    trajectory: Vec::new(),
                };
                let qualifies_drop = state
                    .best_downward_drop
                    .as_ref()
                    .is_none_or(|best| miss_distance < best.miss_distance)
                    && best_miss_qualifies_as_downward_drop(
                        ctx.snapshot,
                        ctx.validated_target,
                        &candidate_miss,
                    );
                let improves_miss = state
                    .best_miss
                    .as_ref()
                    .is_none_or(|best| miss_distance < best.miss_distance);
                if qualifies_drop || improves_miss {
                    let trajectory = if ctx.include_trajectory {
                        extract_trajectory(&flight, Some(landed_pos))
                    } else {
                        Vec::new()
                    };
                    if qualifies_drop {
                        state.best_downward_drop = Some(BestJumpMiss {
                            trajectory: trajectory.clone(),
                            ..candidate_miss
                        });
                    }
                    if improves_miss {
                        state.best_miss = Some(BestJumpMiss {
                            trajectory,
                            ..candidate_miss
                        });
                    }
                }
            }
            PreciseJumpFlightOutcome::Incomplete(reason) => {
                let mapped = match reason {
                    PreciseJumpPredictionIncompleteReason::CollisionUnavailable { .. }
                    | PreciseJumpPredictionIncompleteReason::EnvCellUnavailable { .. } => {
                        TargetedJumpUnreachableReason::CollisionUnavailable
                    }
                    PreciseJumpPredictionIncompleteReason::FlightHorizonExhausted => {
                        TargetedJumpUnreachableReason::FlightHorizonExhausted
                    }
                    PreciseJumpPredictionIncompleteReason::BodyUnavailable
                    | PreciseJumpPredictionIncompleteReason::BodyDefinitionChanged
                    | PreciseJumpPredictionIncompleteReason::SessionChanged
                    | PreciseJumpPredictionIncompleteReason::Cancelled => {
                        TargetedJumpUnreachableReason::BodyUnavailable
                    }
                };
                if mapped == TargetedJumpUnreachableReason::CollisionUnavailable {
                    if state.best_downward_drop.is_some() {
                        state.incomplete_reason.get_or_insert(mapped);
                        return Ok(None);
                    }
                    return Ok(Some(TargetedJumpSolution {
                        reachable: false,
                        launch: Some(launch),
                        landed_position: state.best_miss.as_ref().map(|m| m.landed_pos),
                        apex_z: state.best_miss.as_ref().and_then(|m| m.apex_z),
                        flight_duration_ms: state.best_miss.as_ref().map(|m| m.duration_ms),
                        reason: Some(mapped),
                        attempts: state.attempts,
                        trajectory: state
                            .best_miss
                            .as_ref()
                            .map(|m| m.trajectory.clone())
                            .unwrap_or_default(),
                    }));
                }
                state.incomplete_reason.get_or_insert(mapped);
            }
        }
    }
    Ok(None)
}

#[derive(Debug, Clone, Copy)]
struct ActiveTargetedJump {
    correlation_id: u64,
    origin: ControlSource,
    launch: PreciseJumpLaunchParams,
    target: PreciseJumpTargetView,
    target_position: WorldPosition,
    /// Player Z elevation at launch, used to identify downward drops on touchdown.
    launch_z: Option<f32>,
}

#[derive(Debug, Default)]
enum TargetedJumpState {
    #[default]
    Idle,
    Queued(ActiveTargetedJump),
    InFlight {
        jump: ActiveTargetedJump,
        /// Last observed airborne pose, used to measure touchdown proximity before post-impact slide.
        last_airborne_pose: Option<WorldPosition>,
        deadline: Instant,
    },
}

/// Tracks one camera-free targeted jump from command admission through grounded touchdown.
#[derive(Debug, Default)]
pub(in crate::client) struct TargetedJumpTracker {
    state: TargetedJumpState,
}

impl TargetedJumpTracker {
    /// Whether a targeted jump is currently in-flight.
    pub(in crate::client) fn is_in_flight(&self) -> bool {
        matches!(self.state, TargetedJumpState::InFlight { .. })
    }

    fn active(&self) -> Option<&ActiveTargetedJump> {
        match &self.state {
            TargetedJumpState::Idle => None,
            TargetedJumpState::Queued(jump) | TargetedJumpState::InFlight { jump, .. } => {
                Some(jump)
            }
        }
    }

    /// Returns a read-only summary of the active queued or in-flight targeted jump.
    pub(in crate::client) fn status(&self) -> Option<TargetedJumpStatus> {
        self.active().map(|jump| TargetedJumpStatus {
            correlation_id: jump.correlation_id,
            target: jump.target_position,
            power: jump.launch.extent().get(),
        })
    }

    /// Returns a cold presentation snapshot of the active queued or in-flight targeted jump.
    pub(in crate::client) fn active_snapshot(&self) -> Option<ActiveTargetedJumpSnapshot> {
        self.active().map(|jump| ActiveTargetedJumpSnapshot {
            correlation_id: jump.correlation_id,
            origin: jump.origin,
            target: jump.target_position,
            normal: jump.target.normal,
            power: jump.launch.extent().get(),
        })
    }

    /// Queues a validated targeted jump, superseding any prior queued jump.
    pub(in crate::client) fn enqueue(
        &mut self,
        correlation_id: u64,
        origin: ControlSource,
        launch: PreciseJumpLaunchParams,
        target: PreciseJumpTargetView,
        target_position: WorldPosition,
        current_position: Option<WorldPosition>,
    ) -> Option<TargetedJumpFinished> {
        let prev_is_automation = self
            .active()
            .is_some_and(|jump| jump.origin == ControlSource::Automation);
        let supersede_outcome = if origin == ControlSource::User && prev_is_automation {
            TargetedJumpOutcome::InterruptedByUser
        } else {
            TargetedJumpOutcome::Superseded
        };
        let superseded = self.retire(supersede_outcome, current_position);
        self.state = TargetedJumpState::Queued(ActiveTargetedJump {
            correlation_id,
            origin,
            launch,
            target,
            target_position,
            launch_z: current_position.map(|p| p.coords.z),
        });
        superseded
    }

    /// Returns a `PreparedPreciseJumpCommit` if a targeted jump is queued for this tick.
    ///
    /// Does not clear `Queued` until `on_launch_result` or `preempt_queued` completes.
    pub(in crate::client) fn prepare_queued_commit(&self) -> Option<PreparedPreciseJumpCommit> {
        match self.state {
            TargetedJumpState::Queued(queued) => Some(PreparedPreciseJumpCommit::from_targeted(
                PreciseJumpActionSequence(queued.correlation_id),
                queued.launch,
                queued.target,
            )),
            TargetedJumpState::Idle | TargetedJumpState::InFlight { .. } => None,
        }
    }

    /// Preempts a queued jump when an interactive user precise jump owns the same tick.
    pub(in crate::client) fn preempt_queued(
        &mut self,
        current_position: Option<WorldPosition>,
    ) -> Option<TargetedJumpFinished> {
        let TargetedJumpState::Queued(queued) = self.state else {
            return None;
        };
        self.state = TargetedJumpState::Idle;
        let outcome = if queued.origin == ControlSource::Automation {
            TargetedJumpOutcome::InterruptedByUser
        } else {
            TargetedJumpOutcome::Superseded
        };
        Some(Self::finish(
            queued.correlation_id,
            queued.origin,
            outcome,
            None,
            current_position,
        ))
    }

    /// Processes the launch result from `tick_with_precise_jump` for a queued targeted jump.
    ///
    /// On immediate 1-tick touchdown (`ContactState::Grounded && velocity.z <= 0`), settles
    /// immediately as `Landed`.
    pub(in crate::client) fn on_launch_result(
        &mut self,
        feedback: Option<PreciseJumpTransactionFeedback>,
        body: Option<&SpatialBody>,
        collision_scene: Option<&CollisionScene>,
        now: Instant,
    ) -> Option<TargetedJumpFinished> {
        let TargetedJumpState::Queued(queued) = self.state else {
            return None;
        };
        let position = body.map(|b| b.pose);
        match feedback.map(|f| f.outcome) {
            Some(PreciseJumpTransactionOutcome::Committed) => {
                // Handle immediate 1-tick micro-hop / low-ceiling touchdown.
                if let Some(body) = body
                    && body.contact == ContactState::Grounded
                    && body.retained.velocity.z <= 0.0
                {
                    self.state = TargetedJumpState::Idle;
                    return Some(Self::landed_event(queued, None, body, collision_scene));
                }
                self.state = TargetedJumpState::InFlight {
                    jump: queued,
                    last_airborne_pose: position,
                    deadline: now + TARGETED_JUMP_AIRBORNE_DEADLINE,
                };
                None
            }
            Some(PreciseJumpTransactionOutcome::Rejected { reason }) => {
                self.state = TargetedJumpState::Idle;
                let outcome = match reason {
                    PreciseJumpTransactionRejection::Airborne => {
                        TargetedJumpOutcome::RejectedAirborne
                    }
                    PreciseJumpTransactionRejection::Unsupported => {
                        TargetedJumpOutcome::RejectedUnsupported
                    }
                    PreciseJumpTransactionRejection::Overburdened => {
                        TargetedJumpOutcome::RejectedOverburdened
                    }
                    PreciseJumpTransactionRejection::StaleAction
                    | PreciseJumpTransactionRejection::CommitPending
                    | PreciseJumpTransactionRejection::SessionChanged
                    | PreciseJumpTransactionRejection::LaunchRejected => {
                        TargetedJumpOutcome::RejectedLaunch
                    }
                };
                Some(Self::finish(
                    queued.correlation_id,
                    queued.origin,
                    outcome,
                    None,
                    position,
                ))
            }
            Some(PreciseJumpTransactionOutcome::Cancelled) | None => {
                self.state = TargetedJumpState::Idle;
                Some(Self::finish(
                    queued.correlation_id,
                    queued.origin,
                    TargetedJumpOutcome::RejectedLaunch,
                    None,
                    position,
                ))
            }
        }
    }

    /// Checks an in-flight targeted jump after a subsequent physics tick for touchdown or timeout.
    pub(in crate::client) fn on_post_tick(
        &mut self,
        body: Option<&SpatialBody>,
        collision_scene: Option<&CollisionScene>,
        now: Instant,
    ) -> Option<TargetedJumpFinished> {
        let TargetedJumpState::InFlight {
            jump,
            last_airborne_pose,
            deadline,
        } = &mut self.state
        else {
            return None;
        };
        if let Some(body) = body {
            if body.contact == ContactState::Grounded {
                let jump = *jump;
                let prev = *last_airborne_pose;
                self.state = TargetedJumpState::Idle;
                return Some(Self::landed_event(jump, prev, body, collision_scene));
            }
            *last_airborne_pose = Some(body.pose);
        }
        if now >= *deadline {
            let jump = *jump;
            self.state = TargetedJumpState::Idle;
            return Some(Self::finish(
                jump.correlation_id,
                jump.origin,
                TargetedJumpOutcome::TimedOut,
                Some(jump.launch.extent().get()),
                body.map(|b| b.pose),
            ));
        }
        None
    }

    /// Retires any queued or in-flight jump with `outcome`.
    pub(in crate::client) fn retire(
        &mut self,
        outcome: TargetedJumpOutcome,
        current_position: Option<WorldPosition>,
    ) -> Option<TargetedJumpFinished> {
        let (jump, committed_power) = match std::mem::take(&mut self.state) {
            TargetedJumpState::Idle => return None,
            TargetedJumpState::Queued(jump) => (jump, None),
            TargetedJumpState::InFlight { jump, .. } => (jump, Some(jump.launch.extent().get())),
        };
        Some(Self::finish(
            jump.correlation_id,
            jump.origin,
            outcome,
            committed_power,
            current_position,
        ))
    }

    /// Retires a queued (not yet airborne) jump with `outcome`, leaving in-flight jumps untouched.
    pub(in crate::client) fn retire_if_queued(
        &mut self,
        outcome: TargetedJumpOutcome,
        current_position: Option<WorldPosition>,
    ) -> Option<TargetedJumpFinished> {
        let TargetedJumpState::Queued(jump) = self.state else {
            return None;
        };
        self.state = TargetedJumpState::Idle;
        Some(Self::finish(
            jump.correlation_id,
            jump.origin,
            outcome,
            None,
            current_position,
        ))
    }

    /// Retires any queued or in-flight jump originated by `ControlSource::Automation`.
    pub(in crate::client) fn retire_automation(
        &mut self,
        outcome: TargetedJumpOutcome,
        current_position: Option<WorldPosition>,
    ) -> Option<TargetedJumpFinished> {
        if !self
            .active()
            .is_some_and(|jump| jump.origin == ControlSource::Automation)
        {
            return None;
        }
        self.retire(outcome, current_position)
    }

    fn finish(
        correlation_id: u64,
        origin: ControlSource,
        outcome: TargetedJumpOutcome,
        power: Option<f32>,
        position: Option<WorldPosition>,
    ) -> TargetedJumpFinished {
        TargetedJumpFinished {
            correlation_id: Some(correlation_id),
            origin,
            outcome,
            power,
            position,
            predicted_landing: None,
            matched_target: false,
            unreachable_reason: None,
        }
    }

    fn landed_event(
        jump: ActiveTargetedJump,
        last_airborne_pose: Option<WorldPosition>,
        body: &SpatialBody,
        collision_scene: Option<&CollisionScene>,
    ) -> TargetedJumpFinished {
        let body_anchor = owner_for_position(body.pose.landblock_id);
        let landed_in_target_frame =
            point_between_anchors(body.pose.coords, body_anchor, jump.target.anchor);
        let tolerance = body
            .physical
            .as_ref()
            .map_or(0.5, |phys| phys.definition.spheres().primary().radius);
        // Measure closest approach along the final landing tick so high-speed post-impact ground
        // coasting does not falsely flag a dead-on touchdown as a miss.
        let distance = match last_airborne_pose {
            Some(prev) => {
                let prev_anchor = owner_for_position(prev.landblock_id);
                let prev_in_target_frame =
                    point_between_anchors(prev.coords, prev_anchor, jump.target.anchor);
                point_to_segment_distance(
                    jump.target.point,
                    prev_in_target_frame,
                    landed_in_target_frame,
                )
            }
            None => landed_in_target_frame.distance(&jump.target.point),
        };
        let exact_match = distance <= tolerance;
        let committed_cell = WorldPosition::is_indoor_cell_id(body.pose.landblock_id)
            .then_some(body.pose.landblock_id);
        let target_in_body_frame =
            point_between_anchors(jump.target.point, jump.target.anchor, body_anchor);
        let drop_match = !exact_match
            && jump.launch_z.is_some_and(|launch_z| {
                qualifies_as_downward_drop(
                    collision_scene,
                    body_anchor,
                    committed_cell,
                    launch_z,
                    body.pose.coords,
                    target_in_body_frame,
                )
            });
        TargetedJumpFinished {
            correlation_id: Some(jump.correlation_id),
            origin: jump.origin,
            outcome: TargetedJumpOutcome::Landed,
            power: Some(jump.launch.extent().get()),
            position: Some(body.pose),
            predicted_landing: None,
            matched_target: exact_match || drop_match,
            unreachable_reason: None,
        }
    }
}

/// Checks whether a landing at `contact` from `launch_z` falls within the downward-drop envelope
/// for `target`: >= 1.2m descent, target elevation match (<= 0.6m), and descent-scaled horizontal
/// proximity (`1.5m` at 1.2m drop up to `4.0m` on deep 6-9m pit drops). Returns `Some(horiz_miss)`
/// when satisfied.
fn within_downward_drop_envelope(launch_z: f32, contact: Vector3, target: Vector3) -> Option<f32> {
    let descent = launch_z - target.z;
    if descent < DOWNWARD_DROP_MIN_DESCENT_M {
        return None;
    }
    if (contact.z - target.z).abs() > DOWNWARD_DROP_MAX_Z_DELTA_M {
        return None;
    }
    let max_horiz_miss = (DOWNWARD_DROP_MAX_HORIZ_MISS_M
        + (descent - DOWNWARD_DROP_MIN_DESCENT_M) * DOWNWARD_DROP_HORIZ_MISS_PER_DESCENT_M)
        .min(DOWNWARD_DROP_MAX_DEEP_HORIZ_MISS_M);
    let horiz_miss = (contact.x - target.x).hypot(contact.y - target.y);
    (horiz_miss <= max_horiz_miss).then_some(horiz_miss)
}

/// Evaluates whether a non-exact landing qualifies as a safe downward drop (e.g. into a dungeon
/// pit short of a lower doorway): satisfies [`within_downward_drop_envelope`], passes an
/// unobstructed waist-height static sweep from touchdown to target, and (for wider `> 1.0m`
/// fallback landings) passes interpolated downward walkable-floor continuity probes so chasms or
/// trenches between separated ledges at the same elevation are rejected while gentle walkable
/// slopes still pass.
fn qualifies_as_downward_drop(
    collision_scene: Option<&CollisionScene>,
    anchor: Guid,
    committed_cell: Option<Guid>,
    launch_z: f32,
    contact: Vector3,
    target_in_contact_frame: Vector3,
) -> bool {
    let Some(horiz_miss) =
        within_downward_drop_envelope(launch_z, contact, target_in_contact_frame)
    else {
        return false;
    };
    if horiz_miss <= 1e-4 {
        return true;
    }
    let Some(collision_scene) = collision_scene else {
        return true;
    };
    let start = contact + Vector3::new(0.0, 0.0, DOWNWARD_DROP_SWEEP_LIFT_M);
    let end = target_in_contact_frame + Vector3::new(0.0, 0.0, DOWNWARD_DROP_SWEEP_LIFT_M);
    let sweep = StaticSphereSweepRequest {
        anchor,
        start,
        displacement: end - start,
        previous_cell: committed_cell,
        radius: DOWNWARD_DROP_SWEEP_RADIUS_M,
        filter: PhysicalCollisionFilter::ALL,
    };
    let air_clear = collision_scene
        .sweep_static_sphere_with_policy(sweep, CollisionQueryPolicy::AllowUncoveredQuery)
        .is_ok_and(|query| query.value.is_none());
    if !air_clear {
        return false;
    }
    if horiz_miss <= DOWNWARD_DROP_FLOOR_PROBE_MIN_HORIZ_M {
        return true;
    }

    // Verify walkable floor continuity along the interpolated chord between touchdown and target.
    let steps = ((horiz_miss / DOWNWARD_DROP_FLOOR_PROBE_STEP_M).ceil() as usize).max(2);
    let probe_down = DOWNWARD_DROP_SWEEP_LIFT_M + DOWNWARD_DROP_FLOOR_PROBE_DEPTH_M;
    let mut prev_floor_z = contact.z;
    for step in 1..steps {
        let t = (step as f32) / (steps as f32);
        let chord_pt = contact + (target_in_contact_frame - contact) * t;
        let probe_start = chord_pt + Vector3::new(0.0, 0.0, DOWNWARD_DROP_SWEEP_LIFT_M);
        let probe = StaticSphereSweepRequest {
            anchor,
            start: probe_start,
            displacement: Vector3::new(0.0, 0.0, -probe_down),
            previous_cell: committed_cell,
            radius: DOWNWARD_DROP_FLOOR_PROBE_RADIUS_M,
            filter: PhysicalCollisionFilter::ALL,
        };
        let Ok(query) = collision_scene
            .sweep_static_sphere_with_policy(probe, CollisionQueryPolicy::AllowUncoveredQuery)
        else {
            return false;
        };
        let Some(hit) = query.value else {
            return false;
        };
        if hit.normal.z < RETAIL_WALKABLE_NORMAL_Z {
            return false;
        }
        let center_z = probe_start.z - hit.time_of_impact * probe_down;
        let floor_z = center_z - DOWNWARD_DROP_FLOOR_PROBE_RADIUS_M * hit.normal.z;
        if (floor_z - chord_pt.z).abs() > DOWNWARD_DROP_MAX_Z_DELTA_M
            || (floor_z - prev_floor_z).abs() > RETAIL_GROUNDED_STEP_UP_M
        {
            return false;
        }
        prev_floor_z = floor_z;
    }
    (target_in_contact_frame.z - prev_floor_z).abs() <= RETAIL_GROUNDED_STEP_UP_M
}

fn best_miss_qualifies_as_downward_drop(
    snapshot: &TargetedJumpSnapshot,
    validated_target: &PreciseJumpTarget,
    miss: &BestJumpMiss,
) -> bool {
    let target = validated_target.view();
    let target_in_miss_frame = point_between_anchors(target.point, target.anchor, miss.anchor);
    qualifies_as_downward_drop(
        Some(&snapshot.collision_scene),
        miss.anchor,
        miss.committed_cell,
        snapshot.body.pose.coords.z,
        miss.contact_point,
        target_in_miss_frame,
    )
}

fn point_to_segment_distance(point: Vector3, start: Vector3, end: Vector3) -> f32 {
    let ab = end - start;
    let ab_len_sq = ab.length_squared();
    if ab_len_sq <= 1e-8 {
        return point.distance(&start);
    }
    let t = ((point - start).dot(&ab) / ab_len_sq).clamp(0.0, 1.0);
    let closest = start + ab * t;
    point.distance(&closest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::precise_jump_prediction::tests::{
        PredictionFixture, fixture_with_polygons, flat_prediction_fixture,
    };

    fn snapshot_from_fixture(fixture: PredictionFixture) -> TargetedJumpSnapshot {
        let body = fixture.scene.body(fixture.body_id).unwrap().clone();
        let entity_collision = fixture.scene.entity_collision_snapshot().unwrap();
        TargetedJumpSnapshot {
            world_generation: 1,
            body,
            capabilities: fixture.capabilities,
            collision_scene: Arc::new(fixture.collision),
            entity_collision,
        }
    }

    fn outdoor_target(x: f32, y: f32, z: f32) -> TargetedJumpTarget {
        TargetedJumpTarget::new(
            WorldPosition::from_outdoor_frame(
                Guid(0xda55_0001),
                Vector3::new(x, y, z),
                Quaternion::identity(),
            ),
            None,
        )
        .unwrap()
    }

    #[test]
    fn auto_solver_reaches_flat_open_air_target_with_low_power() {
        let snapshot = snapshot_from_fixture(flat_prediction_fixture());
        let target = outdoor_target(114.0, 96.0, 0.0);
        let cancelled = AtomicBool::new(false);
        let solution = solve_targeted_jump(&snapshot, target, None, false, &cancelled).unwrap();
        assert!(
            solution.reachable,
            "expected flat target to be reachable: {solution:?}"
        );
        assert!(solution.power().unwrap().get() < 0.8);
        assert!(solution.landed_position.is_some());
        assert!(solution.flight_duration_ms.unwrap() > 0);
        assert_eq!(solution.reason, None);
        assert!(solution.trajectory.is_empty());

        let with_traj = solve_targeted_jump(&snapshot, target, None, true, &cancelled).unwrap();
        assert!(with_traj.reachable);
        assert!(
            with_traj.trajectory.len() >= 3,
            "expected physics trajectory samples: {:?}",
            with_traj.trajectory
        );
        assert!(
            with_traj
                .trajectory
                .iter()
                .map(|p| p.coords.z)
                .reduce(f32::max)
                .unwrap()
                > 0.1
        );
    }

    #[test]
    fn explicit_power_runs_exactly_one_rollout() {
        let snapshot = snapshot_from_fixture(flat_prediction_fixture());
        let target = outdoor_target(114.0, 96.0, 0.0);
        let cancelled = AtomicBool::new(false);
        let solution = solve_targeted_jump(
            &snapshot,
            target,
            Some(JumpExtent::new(0.8).unwrap()),
            false,
            &cancelled,
        )
        .unwrap();
        assert_eq!(solution.attempts, 1);
        assert!(solution.reachable);
        assert_eq!(solution.power(), Some(JumpExtent::new(0.8).unwrap()));
        assert!(solution.apex_z.unwrap() > 1.0);

        // Explicit under-powered jump reports InsufficientPower rather than Blocked.
        let low = solve_targeted_jump(
            &snapshot,
            target,
            Some(JumpExtent::new(0.05).unwrap()),
            false,
            &cancelled,
        )
        .unwrap();
        assert!(!low.reachable);
        assert_eq!(low.attempts, 1);
        assert_eq!(
            low.reason,
            Some(TargetedJumpUnreachableReason::InsufficientPower)
        );
    }

    #[test]
    fn auto_solver_reports_out_of_range_in_single_diagnostic_rollout() {
        let snapshot = snapshot_from_fixture(flat_prediction_fixture());
        let target = outdoor_target(50.0, 96.0, 0.0);
        let cancelled = AtomicBool::new(false);
        let solution = solve_targeted_jump(&snapshot, target, None, false, &cancelled).unwrap();
        assert!(!solution.reachable);
        assert_eq!(
            solution.reason,
            Some(TargetedJumpUnreachableReason::OutOfRange)
        );
        assert_eq!(solution.attempts, 1);
        assert!(solution.landed_position.is_some());
    }

    #[test]
    fn auto_solver_clears_low_ceiling_by_picking_lower_arc() {
        // Low downward-facing ceiling plane at z = 3.5m over the path from x=120 to x=116:
        // full-power jumps (~4.2m rise + player height) bonk it, while a lower arc clears it.
        let ceiling = (
            vec![
                Vector3::new(114.0, 92.0, 3.5),
                Vector3::new(114.0, 100.0, 3.5),
                Vector3::new(122.0, 100.0, 3.5),
                Vector3::new(122.0, 92.0, 3.5),
            ],
            Vector3::new(0.0, 0.0, -1.0),
        );
        let snapshot = snapshot_from_fixture(fixture_with_polygons(vec![ceiling]));
        let target = outdoor_target(116.0, 96.0, 0.0);
        let cancelled = AtomicBool::new(false);
        let solution = solve_targeted_jump(&snapshot, target, None, false, &cancelled).unwrap();
        assert!(
            solution.reachable,
            "expected low arc under ceiling: {solution:?}"
        );
        assert!(solution.power().unwrap().get() < 0.6);

        // Confirm full power actually hits the ceiling and misses the target.
        let full_power = solve_targeted_jump(
            &snapshot,
            target,
            Some(JumpExtent::MAXIMUM),
            false,
            &cancelled,
        )
        .unwrap();
        assert!(
            !full_power.reachable,
            "expected full power to bonk the low ceiling: {full_power:?}"
        );
    }

    #[test]
    fn auto_solver_clears_low_lip_below_overhang_via_refinement() {
        // For a 4m flat jump (`x = 120 -> 116`), the coarse ladder starts at ~0.29 / 0.31
        // (apex <= 1.31m) and steps next to ~0.48 (apex ~2.03m). A 1.45m barrier at x = 118
        // blocks the low coarse steps while a z = 3.65m overhang (~1.89m headroom above player
        // top sphere) blocks >= 0.48, leaving an intermediate window around 0.40 found by refinement.
        let lip = (
            vec![
                Vector3::new(118.0, 92.0, 0.0),
                Vector3::new(118.0, 100.0, 0.0),
                Vector3::new(118.0, 100.0, 1.45),
                Vector3::new(118.0, 92.0, 1.45),
            ],
            Vector3::new(1.0, 0.0, 0.0),
        );
        let overhang = (
            vec![
                Vector3::new(114.0, 92.0, 3.65),
                Vector3::new(114.0, 100.0, 3.65),
                Vector3::new(122.0, 100.0, 3.65),
                Vector3::new(122.0, 92.0, 3.65),
            ],
            Vector3::new(0.0, 0.0, -1.0),
        );
        let snapshot = snapshot_from_fixture(fixture_with_polygons(vec![lip, overhang]));
        let target = outdoor_target(116.0, 96.0, 0.0);
        let cancelled = AtomicBool::new(false);
        let solution = solve_targeted_jump(&snapshot, target, None, true, &cancelled).unwrap();
        assert!(
            solution.reachable,
            "expected solver to find intermediate arc clearing lip under overhang: {solution:?}"
        );
        let chosen = solution.power().unwrap().get();
        assert!(
            chosen > 0.31 && chosen < 0.48,
            "expected refined intermediate power, got {chosen} in {} attempts",
            solution.attempts
        );
        assert!(
            solution.attempts > 6,
            "expected refinement pass beyond initial 6-step ladder, got {}",
            solution.attempts
        );
        assert!(solution.trajectory.len() >= 3);
    }

    #[test]
    fn auto_solver_reports_blocked_when_wall_stands_in_path() {
        // Tall wall facing +X (toward player at x=120) at x = 117.0, z in [0, 8].
        let wall = (
            vec![
                Vector3::new(117.0, 92.0, 0.0),
                Vector3::new(117.0, 100.0, 0.0),
                Vector3::new(117.0, 100.0, 8.0),
                Vector3::new(117.0, 92.0, 8.0),
            ],
            Vector3::new(1.0, 0.0, 0.0),
        );
        let snapshot = snapshot_from_fixture(fixture_with_polygons(vec![wall]));
        let target = outdoor_target(114.0, 96.0, 0.0);
        let cancelled = AtomicBool::new(false);
        let solution = solve_targeted_jump(&snapshot, target, None, false, &cancelled).unwrap();
        assert!(!solution.reachable);
        assert_eq!(
            solution.reason,
            Some(TargetedJumpUnreachableReason::Blocked)
        );
        assert!(solution.landed_position.is_some());
    }

    #[test]
    fn rejects_invalid_and_non_walkable_targets() {
        let snapshot = snapshot_from_fixture(flat_prediction_fixture());
        let cancelled = AtomicBool::new(false);

        assert!(
            TargetedJumpTarget::new(
                WorldPosition {
                    landblock_id: Guid::NULL,
                    coords: Vector3::new(114.0, 96.0, 0.0),
                    rotation: Quaternion::identity(),
                },
                None,
            )
            .is_err()
        );

        let wall_normal_target = TargetedJumpTarget::new(
            WorldPosition::from_outdoor_frame(
                Guid(0xda55_0001),
                Vector3::new(114.0, 96.0, 0.0),
                Quaternion::identity(),
            ),
            Some(Vector3::new(1.0, 0.0, 0.0)),
        )
        .unwrap();
        let sol =
            solve_targeted_jump(&snapshot, wall_normal_target, None, false, &cancelled).unwrap();
        assert!(!sol.reachable);
        assert_eq!(
            sol.reason,
            Some(TargetedJumpUnreachableReason::NonWalkableTarget)
        );
        assert_eq!(sol.attempts, 0);

        let mut airborne_snapshot = snapshot;
        airborne_snapshot.body.contact = ContactState::Airborne;
        let sol = solve_targeted_jump(
            &airborne_snapshot,
            outdoor_target(114.0, 96.0, 0.0),
            None,
            false,
            &cancelled,
        )
        .unwrap();
        assert!(!sol.reachable);
        assert_eq!(sol.reason, Some(TargetedJumpUnreachableReason::Airborne));
        assert_eq!(sol.attempts, 0);
    }

    #[test]
    fn tracker_handles_launch_touchdown_rejection_preemption_and_timeout() {
        let fixture = flat_prediction_fixture();
        let mut body = fixture.scene.body(fixture.body_id).unwrap().clone();
        let target = PreciseJumpTargetView {
            anchor: Guid(0xda55_ffff),
            point: Vector3::new(114.0, 96.0, 0.0),
            normal: Vector3::new(0.0, 0.0, 1.0),
            committed_cell: None,
        };
        let target_pos = WorldPosition::from_outdoor_frame(
            Guid(0xda55_0001),
            Vector3::new(114.0, 96.0, 0.0),
            Quaternion::identity(),
        );
        let now = Instant::now();
        let mut tracker = TargetedJumpTracker::default();

        // 1. Enqueue, commit while airborne, then land (with post-impact slide across target).
        assert!(
            tracker
                .enqueue(
                    1,
                    ControlSource::Automation,
                    PreciseJumpLaunchParams::new(JumpExtent::new(0.8).unwrap()),
                    target,
                    target_pos,
                    Some(body.pose),
                )
                .is_none()
        );
        assert!(tracker.prepare_queued_commit().is_some());
        assert_eq!(tracker.status().unwrap().correlation_id, 1);
        body.contact = ContactState::Airborne;
        assert!(
            tracker
                .on_launch_result(
                    Some(PreciseJumpTransactionFeedback {
                        sequence: PreciseJumpActionSequence(1),
                        outcome: PreciseJumpTransactionOutcome::Committed,
                    }),
                    Some(&body),
                    None,
                    now,
                )
                .is_none()
        );
        assert!(tracker.is_in_flight());
        // Final airborne sample just before landing on target, followed by 0.6m post-impact slide.
        body.pose.coords = Vector3::new(114.2, 96.0, 0.1);
        assert!(
            tracker
                .on_post_tick(Some(&body), None, now + Duration::from_millis(60))
                .is_none()
        );

        body.contact = ContactState::Grounded;
        body.pose.coords = Vector3::new(113.4, 96.0, 0.0);
        let landed = tracker
            .on_post_tick(Some(&body), None, now + Duration::from_millis(500))
            .expect("expected landing event");
        assert_eq!(landed.correlation_id, Some(1));
        assert_eq!(landed.outcome, TargetedJumpOutcome::Landed);
        assert!(landed.matched_target);
        assert_eq!(landed.power, Some(0.8));

        // 2. Launch rejection emits exact Rejected* outcome without entering InFlight.
        tracker.enqueue(
            2,
            ControlSource::Automation,
            PreciseJumpLaunchParams::new(JumpExtent::MAXIMUM),
            target,
            target_pos,
            Some(body.pose),
        );
        let rejected = tracker
            .on_launch_result(
                Some(PreciseJumpTransactionFeedback {
                    sequence: PreciseJumpActionSequence(2),
                    outcome: PreciseJumpTransactionOutcome::Rejected {
                        reason: PreciseJumpTransactionRejection::Overburdened,
                    },
                }),
                Some(&body),
                None,
                now,
            )
            .expect("expected rejection event");
        assert_eq!(rejected.outcome, TargetedJumpOutcome::RejectedOverburdened);
        assert_eq!(rejected.power, None);

        // 3. Interactive preemption retires automation jump with InterruptedByUser.
        tracker.enqueue(
            3,
            ControlSource::Automation,
            PreciseJumpLaunchParams::new(JumpExtent::MAXIMUM),
            target,
            target_pos,
            Some(body.pose),
        );
        let preempted = tracker
            .preempt_queued(Some(body.pose))
            .expect("expected preemption event");
        assert_eq!(preempted.outcome, TargetedJumpOutcome::InterruptedByUser);

        // 4. In-flight airborne timeout fires after deadline.
        tracker.enqueue(
            4,
            ControlSource::Automation,
            PreciseJumpLaunchParams::new(JumpExtent::MAXIMUM),
            target,
            target_pos,
            Some(body.pose),
        );
        body.contact = ContactState::Airborne;
        assert!(
            tracker
                .on_launch_result(
                    Some(PreciseJumpTransactionFeedback {
                        sequence: PreciseJumpActionSequence(4),
                        outcome: PreciseJumpTransactionOutcome::Committed,
                    }),
                    Some(&body),
                    None,
                    now,
                )
                .is_none()
        );
        let timed_out = tracker
            .on_post_tick(Some(&body), None, now + TARGETED_JUMP_AIRBORNE_DEADLINE)
            .expect("expected timeout event");
        assert_eq!(timed_out.outcome, TargetedJumpOutcome::TimedOut);
    }

    #[test]
    fn downward_drop_fallback_accepts_clear_pit_floor_and_rejects_wall_blocked_or_flat() {
        let owner = Guid(0x0101_ffff);
        let side = holtburger_content::TERRAIN_GRID_CELLS + 1;
        let flat_terrain = holtburger_content::TerrainCollisionSurface::from_terrain(
            &holtburger_content::LandblockTerrain {
                grid_size: side,
                tile_size: 24.0,
                height_indices: vec![0; side * side],
                heights: vec![-6.0; side * side],
                terrain_samples: vec![0; side * side],
                cell_diagonals: holtburger_content::TerrainCellDiagonals::for_landblock(owner.0),
            },
        )
        .unwrap();

        let make_snapshot = |colliders: Vec<holtburger_content::PlacedCollider>, start_z: f32| {
            let mut scene = CollisionScene::new();
            scene
                .insert(holtburger_content::LandblockCollisionAsset {
                    landblock_id: owner.0,
                    terrain: flat_terrain.clone(),
                    static_geometry: holtburger_content::LandblockColliders::new(
                        colliders,
                        Vec::new(),
                    ),
                })
                .unwrap();
            let mut base = snapshot_from_fixture(flat_prediction_fixture());
            base.body.pose.landblock_id = Guid(0x0101_0001);
            base.body.pose.coords = Vector3::new(10.0, 10.0, start_z);
            base.collision_scene = Arc::new(scene);
            base
        };

        let target = PreciseJumpTarget::from_view(PreciseJumpTargetView {
            anchor: owner,
            point: Vector3::new(14.0, 10.0, -6.0),
            normal: Vector3::new(0.0, 0.0, 1.0),
            committed_cell: None,
        })
        .unwrap();
        let miss = BestJumpMiss {
            miss_distance: 1.0,
            launch: PreciseJumpLaunchParams::new(JumpExtent::new(0.15).unwrap()),
            anchor: owner,
            contact_point: Vector3::new(13.0, 10.0, -6.0),
            committed_cell: None,
            landed_pos: WorldPosition {
                landblock_id: Guid(0x0101_0001),
                coords: Vector3::new(13.0, 10.0, -6.0),
                rotation: Quaternion::identity(),
            },
            apex_z: Some(0.5),
            duration_ms: 900,
            trajectory: Vec::new(),
        };

        // 1. 6m downward drop landing 1.0m short on unobstructed pit floor -> accepted!
        let open_snapshot = make_snapshot(Vec::new(), 0.0);
        assert!(best_miss_qualifies_as_downward_drop(
            &open_snapshot,
            &target,
            &miss
        ));

        // 2. Flat jump (descent < 1.2m) landing 1.0m short -> rejected!
        let flat_snapshot = make_snapshot(Vec::new(), -5.5);
        assert!(!best_miss_qualifies_as_downward_drop(
            &flat_snapshot,
            &target,
            &miss
        ));

        // 3. Solid pillar between touchdown (13.0) and target (14.0) -> rejected!
        let wall = holtburger_content::PlacedCollider::new(
            Arc::new(holtburger_content::CollisionShape::Cylinder(
                holtburger_content::CollisionCylinder {
                    low_point: Vector3::zero(),
                    radius: 0.4,
                    height: 3.0,
                },
            )),
            holtburger_content::LandblockPlacement {
                origin: Vector3::new(13.5, 10.0, -6.0),
                orientation: Quaternion::identity(),
            },
            holtburger_content::ColliderScale::uniform(1.0).unwrap(),
            holtburger_content::StaticColliderPlacement::OutdoorExplicit { source_index: 0 },
        )
        .unwrap();
        let walled_snapshot = make_snapshot(vec![wall], 0.0);
        assert!(!best_miss_qualifies_as_downward_drop(
            &walled_snapshot,
            &target,
            &miss
        ));

        // 3b. Wide (> 1.0m) deep drop across a pit/chasm where two separated ledges share z=-6.0
        //     must be rejected by intermediate floor probes, while a continuous gentle ramp passes.
        let make_ledge_scene = |colliders: Vec<holtburger_content::PlacedCollider>| {
            let deep_pit = holtburger_content::TerrainCollisionSurface::from_terrain(
                &holtburger_content::LandblockTerrain {
                    grid_size: side,
                    tile_size: 24.0,
                    height_indices: vec![0; side * side],
                    heights: vec![-20.0; side * side],
                    terrain_samples: vec![0; side * side],
                    cell_diagonals: holtburger_content::TerrainCellDiagonals::for_landblock(
                        owner.0,
                    ),
                },
            )
            .unwrap();
            let mut scene = CollisionScene::new();
            scene
                .insert(holtburger_content::LandblockCollisionAsset {
                    landblock_id: owner.0,
                    terrain: deep_pit,
                    static_geometry: holtburger_content::LandblockColliders::new(
                        colliders,
                        Vec::new(),
                    ),
                })
                .unwrap();
            let mut base = snapshot_from_fixture(flat_prediction_fixture());
            base.body.pose.landblock_id = Guid(0x0101_0001);
            base.body.pose.coords = Vector3::new(10.0, 10.0, 2.0);
            base.collision_scene = Arc::new(scene);
            base
        };
        let make_pad = |x0: f32, x1: f32, z0: f32, z1: f32, source_index: usize| {
            let verts = vec![
                Vector3::new(x0, 8.0, z0),
                Vector3::new(x1, 8.0, z1),
                Vector3::new(x1, 12.0, z1),
                Vector3::new(x0, 12.0, z0),
            ];
            let n = Vector3::new(-(z1 - z0), 0.0, x1 - x0).normalize();
            let box_bounds =
                holtburger_content::CollisionBox::from_points(verts.iter().copied()).unwrap();
            let center = (box_bounds.minimum() + box_bounds.maximum()) * 0.5;
            let radius = verts
                .iter()
                .map(|v| v.distance(&center))
                .fold(0.5_f32, f32::max);
            let sphere = holtburger_common::Sphere { center, radius };
            let mut polygons = std::collections::HashMap::new();
            polygons.insert(
                0,
                holtburger_content::CollisionPolygon {
                    d: -n.dot(&verts[0]),
                    vertices: verts,
                    normal: n,
                },
            );
            holtburger_content::PlacedCollider::new(
                Arc::new(holtburger_content::CollisionShape::Bsp(
                    holtburger_content::BspSolid {
                        bsp: holtburger_dat::physics::BspNode::Leaf(
                            holtburger_dat::physics::BspLeaf {
                                index: 0,
                                solid: 0,
                                sphere: Some(sphere),
                                poly_ids: vec![0],
                            },
                        ),
                        bounds: sphere,
                        box_bounds,
                        polygons,
                    },
                )),
                holtburger_content::LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                holtburger_content::ColliderScale::uniform(1.0).unwrap(),
                holtburger_content::StaticColliderPlacement::OutdoorExplicit { source_index },
            )
            .unwrap()
        };
        let wide_target = PreciseJumpTarget::from_view(PreciseJumpTargetView {
            anchor: owner,
            point: Vector3::new(16.0, 10.0, -5.6),
            normal: Vector3::new(0.0, 0.0, 1.0),
            committed_cell: None,
        })
        .unwrap();
        let wide_miss = BestJumpMiss {
            miss_distance: 3.0,
            launch: miss.launch,
            anchor: owner,
            contact_point: Vector3::new(13.0, 10.0, -6.0),
            committed_cell: None,
            landed_pos: WorldPosition {
                landblock_id: Guid(0x0101_0001),
                coords: Vector3::new(13.0, 10.0, -6.0),
                rotation: Quaternion::identity(),
            },
            apex_z: miss.apex_z,
            duration_ms: miss.duration_ms,
            trajectory: Vec::new(),
        };
        let chasm_snapshot = make_ledge_scene(vec![
            make_pad(12.0, 13.4, -6.0, -6.0, 0),
            make_pad(15.6, 17.0, -5.6, -5.6, 1),
        ]);
        assert!(
            !best_miss_qualifies_as_downward_drop(&chasm_snapshot, &wide_target, &wide_miss),
            "separated ledges across a chasm at matching Z must fail floor probes"
        );
        let ramp_snapshot = make_ledge_scene(vec![make_pad(12.0, 17.0, -6.13, -5.47, 0)]);
        assert!(
            best_miss_qualifies_as_downward_drop(&ramp_snapshot, &wide_target, &wide_miss),
            "continuous gentle walkable ramp between touchdown and target must pass floor probes"
        );

        // 4. Live touchdown evaluation applies the same static waist-height sweep as preflight.
        let run_touchdown = |scene: &CollisionScene| {
            let now = Instant::now();
            let mut tracker = TargetedJumpTracker::default();
            let mut body = open_snapshot.body.clone();
            tracker.enqueue(
                10,
                ControlSource::Automation,
                miss.launch,
                *target.view(),
                WorldPosition {
                    landblock_id: Guid(0x0101_0001),
                    coords: target.view().point,
                    rotation: Quaternion::identity(),
                },
                Some(body.pose),
            );
            body.contact = ContactState::Airborne;
            assert!(
                tracker
                    .on_launch_result(
                        Some(PreciseJumpTransactionFeedback {
                            sequence: PreciseJumpActionSequence(10),
                            outcome: PreciseJumpTransactionOutcome::Committed,
                        }),
                        Some(&body),
                        Some(scene),
                        now,
                    )
                    .is_none()
            );
            body.contact = ContactState::Grounded;
            body.pose = miss.landed_pos;
            tracker
                .on_post_tick(Some(&body), Some(scene), now + Duration::from_millis(500))
                .expect("expected touchdown completion")
        };
        assert!(run_touchdown(&open_snapshot.collision_scene).matched_target);
        assert!(!run_touchdown(&walled_snapshot.collision_scene).matched_target);
    }

    #[test]
    fn with_takeoff_position_and_batch_walkable_surface_evaluation_solve_and_prefilter() {
        let mut snapshot = snapshot_from_fixture(flat_prediction_fixture());
        let lb = snapshot.body.pose.landblock_id;
        // Even if the live body is airborne far away, a hypothetical grounded `from` solves cleanly.
        snapshot.body.contact = ContactState::Airborne;
        let takeoff = WorldPosition::from_outdoor_frame(
            lb,
            Vector3::new(100.0, 96.0, 0.0),
            Quaternion::identity(),
        );
        let shifted = snapshot
            .with_takeoff_position(takeoff)
            .expect("valid hypothetical takeoff should succeed");
        assert_eq!(shifted.body.contact, ContactState::Grounded);

        let reachable_pad = WalkableSurfacePad {
            position: WorldPosition::from_outdoor_frame(
                lb,
                Vector3::new(105.0, 96.0, 0.0),
                Quaternion::identity(),
            ),
            normal: Vector3::new(0.0, 0.0, 1.0),
            area: 4.0,
            bounds_min: Vector3::new(104.0, 95.0, 0.0),
            bounds_max: Vector3::new(106.0, 97.0, 0.0),
        };
        let distant_pad = WalkableSurfacePad {
            position: WorldPosition::from_outdoor_frame(
                lb,
                Vector3::new(150.0, 96.0, 40.0),
                Quaternion::identity(),
            ),
            normal: Vector3::new(0.0, 0.0, 1.0),
            area: 4.0,
            bounds_min: Vector3::new(149.0, 95.0, 40.0),
            bounds_max: Vector3::new(151.0, 97.0, 40.0),
        };
        let cancelled = AtomicBool::new(false);
        let evals =
            evaluate_walkable_surface_jumps(&shifted, &[reachable_pad, distant_pad], &cancelled)
                .expect("batch jump evaluation should succeed");
        assert_eq!(evals.len(), 2);
        assert!(
            evals[0].reachable && evals[0].power.is_some() && evals[0].landed_position.is_some(),
            "nearby pad should be jump-reachable from hypothetical takeoff: {:?}",
            evals[0]
        );
        assert!(
            !evals[1].reachable
                && evals[1].reason == Some(TargetedJumpUnreachableReason::OutOfRange)
                && evals[1].power.is_none(),
            "distant elevated pad should short-circuit as OutOfRange: {:?}",
            evals[1]
        );
    }

    #[test]
    fn with_takeoff_position_updates_dynamic_placement_across_stacked_indoor_cells() {
        use holtburger_common::{Plane, Sphere};
        use holtburger_content::{
            BspSolid, CellCollisionPortal, CellCollisionPortalTarget, CellVisibility, CellVolume,
            ColliderScale, CollisionBox, CollisionPolygon, CollisionShape, LandblockColliders,
            LandblockCollisionAsset, LandblockPlacement, PlacedCollider, StaticColliderPlacement,
            TerrainCollisionSurface,
        };
        use holtburger_dat::physics::{BspLeaf, BspNode};
        use holtburger_world::{
            CollisionScene, PhysicalCollisionFilter, SpatialBody, SpatialBodyId, SpatialScene,
        };

        let owner = Guid(0x5860_ffff);
        let bottom = Guid(0x5860_013b);
        let mid = Guid(0x5860_0214);
        let upper = Guid(0x5860_0253);
        let up = Vector3::new(0.0, 0.0, 1.0);
        let down = Vector3::new(0.0, 0.0, -1.0);

        let quad = |cell: Guid, verts: Vec<Vector3>| -> PlacedCollider {
            let box_bounds = CollisionBox::from_points(verts.iter().copied()).unwrap();
            let center = (box_bounds.minimum() + box_bounds.maximum()) * 0.5;
            let radius = verts
                .iter()
                .map(|v| v.distance(&center))
                .fold(0.5_f32, f32::max);
            let sphere = Sphere { center, radius };
            let mut polygons = std::collections::HashMap::new();
            polygons.insert(
                0,
                CollisionPolygon {
                    d: -up.dot(&verts[0]),
                    vertices: verts,
                    normal: up,
                },
            );
            PlacedCollider::new(
                Arc::new(CollisionShape::Bsp(BspSolid {
                    bsp: BspNode::Leaf(BspLeaf {
                        index: 0,
                        solid: 0,
                        sphere: Some(sphere),
                        poly_ids: vec![0],
                    }),
                    bounds: sphere,
                    box_bounds,
                    polygons,
                })),
                LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                ColliderScale::uniform(1.0).unwrap(),
                StaticColliderPlacement::EnvCellShell { cell_id: cell.0 },
            )
            .unwrap()
        };

        let horiz_portal = |target_selector: u16, z: f32, normal: Vector3| CellCollisionPortal {
            target: CellCollisionPortalTarget::EnvCell(target_selector),
            plane: Plane {
                normal,
                d: -normal.dot(&Vector3::new(40.0, -70.0, z)),
            },
            aperture_vertices: vec![
                Vector3::new(35.0, -75.0, z),
                Vector3::new(45.0, -75.0, z),
                Vector3::new(45.0, -65.0, z),
                Vector3::new(35.0, -65.0, z),
            ],
            reciprocal_visibility_vertices: None,
            positive_side: false,
            outdoor_building: None,
        };

        let shaft_volume = |selector: u16, z_min: f32, z_max: f32, portals| CellVolume {
            visibility: CellVisibility {
                visible_cell_selectors: Vec::new(),
                seen_outside: false,
            },
            cell_selector: selector,
            placement: LandblockPlacement {
                origin: Vector3::zero(),
                orientation: Quaternion::identity(),
            },
            planes: vec![
                Plane {
                    normal: Vector3::new(1.0, 0.0, 0.0),
                    d: -35.0,
                },
                Plane {
                    normal: Vector3::new(-1.0, 0.0, 0.0),
                    d: 45.0,
                },
                Plane {
                    normal: Vector3::new(0.0, 1.0, 0.0),
                    d: 75.0,
                },
                Plane {
                    normal: Vector3::new(0.0, -1.0, 0.0),
                    d: -65.0,
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, 1.0),
                    d: -z_min,
                },
                Plane {
                    normal: Vector3::new(0.0, 0.0, -1.0),
                    d: z_max,
                },
            ],
            portals,
        };

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain: TerrainCollisionSurface::empty(),
            static_geometry: LandblockColliders::new(
                vec![
                    quad(
                        bottom,
                        vec![
                            Vector3::new(35.0, -75.0, 0.0),
                            Vector3::new(45.0, -75.0, 0.0),
                            Vector3::new(45.0, -65.0, 0.0),
                            Vector3::new(35.0, -65.0, 0.0),
                        ],
                    ),
                    quad(
                        mid,
                        vec![
                            Vector3::new(35.5, -72.0, 7.85),
                            Vector3::new(39.5, -72.0, 7.85),
                            Vector3::new(39.5, -68.0, 7.85),
                            Vector3::new(35.5, -68.0, 7.85),
                        ],
                    ),
                    quad(
                        upper,
                        vec![
                            Vector3::new(40.5, -72.0, 12.2),
                            Vector3::new(44.5, -72.0, 12.2),
                            Vector3::new(44.5, -68.0, 12.2),
                            Vector3::new(40.5, -68.0, 12.2),
                        ],
                    ),
                ],
                vec![
                    shaft_volume(0x013b, 0.0, 6.0, vec![horiz_portal(0x0214, 6.0, up)]),
                    shaft_volume(
                        0x0214,
                        6.0,
                        12.0,
                        vec![
                            horiz_portal(0x013b, 6.0, down),
                            horiz_portal(0x0253, 12.0, up),
                        ],
                    ),
                    shaft_volume(0x0253, 12.0, 20.0, vec![horiz_portal(0x0214, 12.0, down)]),
                ],
            ),
        };
        let mut collision_scene = CollisionScene::new();
        collision_scene.insert(asset).unwrap();
        let collision_scene = Arc::new(collision_scene);

        // Install a real dynamic `LocalPlayer` body on the bottom floor (`0x5860013B`) so
        // `physical.dynamic.placement` starts in `0x5860013B` just like in live gameplay.
        let now = Instant::now();
        let mut spatial_scene = SpatialScene::new();
        let player_id = SpatialBodyId::LocalPlayer(Guid(0x5000_0001));
        let bottom_pose = WorldPosition {
            landblock_id: bottom,
            coords: Vector3::new(40.0, -70.0, 0.005),
            rotation: Quaternion::identity(),
        };
        let mut player_body = SpatialBody::new(player_id, bottom_pose, now);
        player_body.contact = ContactState::Grounded;
        spatial_scene.register_body(player_body);

        spatial_scene
            .set_dynamic_physical_body(
                player_id,
                Some(crate::client::tests::stable_dynamic_body_definition()),
                PhysicalCollisionFilter::ALL,
                Some(bottom),
            )
            .unwrap();

        let body = spatial_scene.body(player_id).unwrap().clone();
        let entity_collision = spatial_scene.entity_collision_snapshot().unwrap();
        let snapshot = TargetedJumpSnapshot {
            world_generation: 1,
            body,
            capabilities: SelfJumpCapabilities {
                run_rate_scalar: 1.5,
                full_extent_jump_height: 6.5,
                burden: 0.0,
            },
            collision_scene,
            entity_collision,
        };

        // Hypothetical takeoff from mid ledge (`0x58600214`) to upper ledge (`0x58600253`) while
        // the live player body is still down in `0x5860013B`.
        let from_mid = WorldPosition {
            landblock_id: mid,
            coords: Vector3::new(38.0, -70.0, 7.85),
            rotation: Quaternion::identity(),
        };
        let target_upper = TargetedJumpTarget::new(
            WorldPosition {
                landblock_id: upper,
                coords: Vector3::new(42.5, -70.0, 12.2),
                rotation: Quaternion::identity(),
            },
            Some(up),
        )
        .unwrap();

        let shifted = snapshot
            .with_takeoff_position(from_mid)
            .expect("mid-ledge hypothetical takeoff should resolve cell membership");
        let cancelled = AtomicBool::new(false);
        let solution =
            solve_targeted_jump(&shifted, target_upper, None, false, &cancelled).unwrap();
        assert!(
            solution.reachable && solution.reason.is_none(),
            "cross-cell indoor hypothetical takeoff must succeed (not CollisionUnavailable): {solution:?}"
        );
        assert_eq!(
            solution.landed_position.unwrap().landblock_id,
            upper,
            "landing should commit to the upper shaft cell: {solution:?}"
        );
    }

    #[test]
    fn downward_drop_under_low_lintel_solves_with_decoupled_horizontal_speed() {
        // Synthetic Tusker-Pits-style drop: player stands at x=10, y=10, z=6.0 on an upper ledge
        // extending to x=11.2m under a low doorway lintel at z=8.4m (2.4m headroom), dropping
        // to a lower floor at z=0.0m, target at x=12.0m.
        // At minimum jump height (0.35m), analytic v_xy = 2.0 / 1.39 = 1.44 m/s barely moves
        // ~0.75m during the 0.52s spent above z=6.0 -> lands back on the takeoff ledge (x<=11.2m).
        // Meanwhile, higher powers climb into the z=8.4m lintel.
        // Decoupled horizontal-speed search at minimum jump height clears the 1.2m lip cleanly
        // while keeping apex below z=8.4m.
        use holtburger_common::Sphere;
        use holtburger_content::{
            BspSolid, ColliderScale, CollisionBox, CollisionPolygon, CollisionShape,
            LandblockColliders, LandblockCollisionAsset, LandblockPlacement, LandblockTerrain,
            PlacedCollider, StaticColliderPlacement, TERRAIN_CELL_METERS, TERRAIN_GRID_CELLS,
            TerrainCellDiagonals, TerrainCollisionSurface,
        };
        use holtburger_dat::physics::{BspLeaf, BspNode};
        use holtburger_world::{SpatialBodyId, SpatialScene};

        let owner = Guid(0x0101_ffff);
        let outdoor_cell = Guid(0x0101_0001);
        let up = Vector3::new(0.0, 0.0, 1.0);
        let down = Vector3::new(0.0, 0.0, -1.0);
        let make_quad = |verts: Vec<Vector3>, normal: Vector3, id: u32| -> PlacedCollider {
            let box_bounds = CollisionBox::from_points(verts.iter().copied()).unwrap();
            let center = (box_bounds.minimum() + box_bounds.maximum()) * 0.5;
            let radius = verts
                .iter()
                .map(|v| v.distance(&center))
                .fold(0.5_f32, f32::max);
            let sphere = Sphere { center, radius };
            let mut polygons = std::collections::HashMap::new();
            polygons.insert(
                0,
                CollisionPolygon {
                    d: -normal.dot(&verts[0]),
                    vertices: verts,
                    normal,
                },
            );
            PlacedCollider::new(
                Arc::new(CollisionShape::Bsp(BspSolid {
                    bsp: BspNode::Leaf(BspLeaf {
                        index: 0,
                        solid: 0,
                        sphere: Some(sphere),
                        poly_ids: vec![0],
                    }),
                    bounds: sphere,
                    box_bounds,
                    polygons,
                })),
                LandblockPlacement {
                    origin: Vector3::zero(),
                    orientation: Quaternion::identity(),
                },
                ColliderScale::uniform(1.0).unwrap(),
                StaticColliderPlacement::OutdoorExplicit {
                    source_index: id as usize,
                },
            )
            .unwrap()
        };

        let side = TERRAIN_GRID_CELLS + 1;
        let terrain = TerrainCollisionSurface::from_terrain(&LandblockTerrain {
            grid_size: side,
            tile_size: TERRAIN_CELL_METERS,
            height_indices: vec![0; side * side],
            heights: vec![0.0; side * side],
            terrain_samples: vec![0; side * side],
            cell_diagonals: TerrainCellDiagonals::for_landblock(owner.0),
        })
        .unwrap();

        let asset = LandblockCollisionAsset {
            landblock_id: owner.0,
            terrain,
            static_geometry: LandblockColliders::new(
                vec![
                    // Upper ledge: x in [6, 11.2], y in [6, 14], z = 6.0
                    make_quad(
                        vec![
                            Vector3::new(6.0, 6.0, 6.0),
                            Vector3::new(11.2, 6.0, 6.0),
                            Vector3::new(11.2, 14.0, 6.0),
                            Vector3::new(6.0, 14.0, 6.0),
                        ],
                        up,
                        1,
                    ),
                    // Low doorway lintel above the ledge lip: x in [8, 13], y in [6, 14], z = 8.4
                    make_quad(
                        vec![
                            Vector3::new(8.0, 6.0, 8.4),
                            Vector3::new(8.0, 14.0, 8.4),
                            Vector3::new(13.0, 14.0, 8.4),
                            Vector3::new(13.0, 6.0, 8.4),
                        ],
                        down,
                        2,
                    ),
                ],
                Vec::new(),
            ),
        };
        let mut collision_scene = CollisionScene::new();
        collision_scene.insert(asset).unwrap();
        let collision_scene = Arc::new(collision_scene);

        let now = Instant::now();
        let mut spatial_scene = SpatialScene::new();
        let player_id = SpatialBodyId::LocalPlayer(Guid(0x5000_0001));
        let takeoff_pose = WorldPosition {
            landblock_id: outdoor_cell,
            coords: Vector3::new(10.0, 10.0, 6.005),
            rotation: Quaternion::identity(),
        };
        let mut player_body = SpatialBody::new(player_id, takeoff_pose, now);
        player_body.contact = ContactState::Grounded;
        spatial_scene.register_body(player_body);
        spatial_scene
            .set_dynamic_physical_body(
                player_id,
                Some(crate::client::tests::stable_dynamic_body_definition()),
                PhysicalCollisionFilter::ALL,
                None,
            )
            .unwrap();

        let snapshot = TargetedJumpSnapshot {
            world_generation: 1,
            body: spatial_scene.body(player_id).unwrap().clone(),
            capabilities: SelfJumpCapabilities {
                run_rate_scalar: 1.5,
                full_extent_jump_height: 6.5,
                burden: 0.0,
            },
            collision_scene,
            entity_collision: spatial_scene.entity_collision_snapshot().unwrap(),
        };
        let target = TargetedJumpTarget::new(
            WorldPosition {
                landblock_id: outdoor_cell,
                coords: Vector3::new(12.0, 10.0, 0.0),
                rotation: Quaternion::identity(),
            },
            Some(up),
        )
        .unwrap();

        let cancelled = AtomicBool::new(false);
        let solution = solve_targeted_jump(&snapshot, target, None, false, &cancelled).unwrap();
        assert!(
            solution.reachable,
            "low-lintel deep drop should solve via decoupled horizontal speed: {solution:?}"
        );
        assert!(
            solution.landed_position.unwrap().coords.z < 0.5,
            "jumper must reach the lower floor, not land back on the z=6.0 ledge: {solution:?}"
        );
        assert!(
            solution.apex_z.unwrap() < 8.4,
            "arc must stay underneath the z=8.4m doorway lintel: {solution:?}"
        );
    }
}
