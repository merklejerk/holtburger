use super::common::{
    build_autonomous_position, build_motion_state_raw_motion_state, encode_contact_long_jump,
    normalize_heading, raw_motion_state_with_motion_style, signed_heading_delta,
};
use super::navigation_progress::NavigationProgress;
use super::position_publication::{PositionPublication, PositionSample};
use crate::client::character_motion::{
    CharacterMotionController, CharacterMotionEvent, CharacterMotionEventResult,
    CharacterMotionReadiness, CharacterMotionRejection, CharacterMotionSequence, JumpAttempt,
    SequencedCharacterMotionEvent,
};
use crate::client::control::ControlSource;
use crate::client::movement_types::{
    CharacterDrive, ClientMovementPolicy, MotionStyle, MovementPacketMetadata, PlayerDriveIntent,
};
use crate::client::steering::{
    ActiveLocalSteering, LocalNavigationFinished, LocalNavigationOutcome, LocalSteeringRequest,
    LocalSteeringRuntime, LocalSteeringStatus, LocalSteeringTick,
};
use crate::client::types::{
    ClientCharacterMotionFeedback, ClientCharacterMotionOutcome, ClientCharacterMotionRejection,
};
use anyhow::{Context as _, Result};
use holtburger_common::sequence::is_newer_u16;
use holtburger_common::{Guid, Quaternion, RigidTransform, Vector3};
use holtburger_protocol::messages::game_action::*;
use holtburger_protocol::messages::game_message::RawMotionState;
use holtburger_protocol::messages::movement::{InterpretedMotionCommand, MotionItem};
use holtburger_session::Session;
use holtburger_world::context::WorldContextExt as _;
use holtburger_world::motion::{
    CharacterMotionPresentation, DirectedMotionSupport, DirectedMotionTravel, LocalMotionFeedback,
    LocalMotionOutcome, MotionCommand, MotionContact, MotionOrder, SequenceTick,
    ServerDirectedMotionResolution, ServerDirectedMotionState, resolve_server_directed_motion,
};
use holtburger_world::spatial::ContactState;
use holtburger_world::{SpatialBodyId, WorldEvent, WorldState};
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
struct MovementSequenceDiagnostics {
    last_force_position_sequence: Option<u16>,
    last_teleport_sequence: Option<u16>,
    last_server_control_sequence: Option<u16>,
}

fn client_character_motion_feedback(
    sequence: CharacterMotionSequence,
    result: CharacterMotionEventResult,
) -> ClientCharacterMotionFeedback {
    let outcome = match result {
        CharacterMotionEventResult::ChargeAccepted => ClientCharacterMotionOutcome::ChargeAccepted,
        CharacterMotionEventResult::ChargeContinues => {
            ClientCharacterMotionOutcome::ChargeContinues
        }
        CharacterMotionEventResult::Reset => ClientCharacterMotionOutcome::Reset,
        CharacterMotionEventResult::Rejected(rejection) => ClientCharacterMotionOutcome::Rejected {
            reason: match rejection {
                CharacterMotionRejection::ChargeNotActive => {
                    ClientCharacterMotionRejection::ChargeNotActive
                }
                CharacterMotionRejection::Airborne => ClientCharacterMotionRejection::Airborne,
                CharacterMotionRejection::Unsupported => {
                    ClientCharacterMotionRejection::Unsupported
                }
                CharacterMotionRejection::Overburdened => {
                    ClientCharacterMotionRejection::Overburdened
                }
                CharacterMotionRejection::CapabilityUnavailable => {
                    ClientCharacterMotionRejection::CapabilityUnavailable
                }
            },
        },
        CharacterMotionEventResult::JumpReleased(_) => {
            unreachable!("release feedback is owned by the physical commit transaction")
        }
        CharacterMotionEventResult::IgnoredStale { .. } => {
            unreachable!("stale events do not produce renderer feedback")
        }
    };
    ClientCharacterMotionFeedback { sequence, outcome }
}

impl MovementSequenceDiagnostics {
    fn record_force_position_sequence(&mut self, force_position_sequence: u16) {
        if let Some(old_seq) = self.last_force_position_sequence {
            if is_newer_u16(force_position_sequence, old_seq) {
                log::warn!(
                    "Server forced reposition (rubber band): force seq {} -> {}",
                    old_seq,
                    force_position_sequence
                );
            } else if force_position_sequence != old_seq {
                log::debug!(
                    "Ignoring stale forced reposition: force seq {} after {}",
                    force_position_sequence,
                    old_seq
                );
            }
        }

        self.last_force_position_sequence = Some(force_position_sequence);
    }

    fn record_autonomous_position_sequences(
        &mut self,
        teleport_sequence: u16,
        force_position_sequence: u16,
        server_control_sequence: u16,
    ) {
        match self.last_teleport_sequence {
            Some(old_seq) if is_newer_u16(teleport_sequence, old_seq) => {
                log::info!(
                    "Server-forced resync teleport epoch advanced: teleport seq {} -> {} (force seq {}, server-control seq {})",
                    old_seq,
                    teleport_sequence,
                    force_position_sequence,
                    server_control_sequence
                );
            }
            Some(old_seq) if teleport_sequence != old_seq => {
                log::debug!(
                    "Ignoring stale server-forced resync: teleport seq {} after {} (force seq {}, server-control seq {})",
                    teleport_sequence,
                    old_seq,
                    force_position_sequence,
                    server_control_sequence
                );
            }
            None => {
                log::info!(
                    "Tracking teleport sequence {} for autonomous resync (force seq {}, server-control seq {})",
                    teleport_sequence,
                    force_position_sequence,
                    server_control_sequence
                );
            }
            _ => {}
        }

        self.last_teleport_sequence = Some(teleport_sequence);
        self.last_force_position_sequence = Some(force_position_sequence);
        self.last_server_control_sequence = Some(server_control_sequence);
    }

    fn record_server_control_sequence(&mut self, server_control_sequence: u16) {
        match self.last_server_control_sequence {
            Some(old_seq) if is_newer_u16(server_control_sequence, old_seq) => {
                log::debug!(
                    "Server-controlled motion epoch advanced: {} -> {}",
                    old_seq,
                    server_control_sequence
                );
            }
            Some(old_seq) if server_control_sequence != old_seq => {
                log::warn!(
                    "Server-controlled motion reordered/stale: {} after {}",
                    server_control_sequence,
                    old_seq
                );
            }
            None => {
                log::debug!(
                    "Tracking server-controlled motion sequence: {}",
                    server_control_sequence
                );
            }
            _ => {}
        }

        self.last_server_control_sequence = Some(server_control_sequence);
    }
}

/// Accepted input flags retained across policy preparation until this tick publishes movement.
#[must_use]
pub(crate) struct PreparedMovementTick {
    /// Manual ownership before expiry or queued release, needed for its final stop notification.
    had_active_manual_motion: bool,
    /// Last explicit-stop decision after reducing input in producer order.
    explicit_stop_requested: bool,
}

/// Contributions admitted together for one reduced local simulation interval.
pub(crate) struct LocalNavigationInput {
    /// Admitted time available to rate-based sticky pursuit.
    pub interval: Duration,
    /// Relative local yaw, composed with the selected source's rotation once.
    pub facing_rotation: Option<Quaternion>,
    /// Already advanced authored root.
    pub authored_offset: Option<RigidTransform>,
    /// Sticky facts sampled before any body moved this interval.
    pub sticky_target: Option<holtburger_world::StickyBodyTarget>,
}

/// Queued terminal local-steering completion awaiting flush into `ClientViewEvent`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PendingNavigationCompletion {
    pub(crate) event: LocalNavigationFinished,
    pub(crate) stuck_heading: Option<f32>,
}

impl PendingNavigationCompletion {
    const fn plain(event: LocalNavigationFinished) -> Self {
        Self {
            event,
            stuck_heading: None,
        }
    }
}

pub(crate) struct MovementSystem {
    /// Immutable policy chosen together with the coordinator source at composition.
    movement_policy: ClientMovementPolicy,
    /// Candidate progress belongs to the current client intent, never to packet publication.
    navigation_progress: NavigationProgress,
    sequence_diagnostics: MovementSequenceDiagnostics,
    /// Drive and jump lifecycle commands retain their shared admission order.
    queued_control_commands: Vec<QueuedControlCommand>,
    character_motion: CharacterMotionController,
    pending_jump_attempt: Option<PendingJumpAttempt>,
    character_motion_feedback: Vec<ClientCharacterMotionFeedback>,
    /// Expected local queue refusals published by ClientRuntime through ordinary action feedback.
    authored_motion_rejections: Vec<holtburger_protocol::errors::WeenieError>,
    pending_authored_commands: Vec<AuthoredMotionIntent>,
    /// Immediate refusals before a command reaches the world playback owner.
    authored_request_feedback: Vec<LocalMotionFeedback>,
    /// Ordered absolute correction and subsequent relative input for physical integration.
    pending_facing: PendingFacing,
    /// Sole selected source of local locomotion; absence leaves authoritative playback in charge.
    active_movement: Option<ActiveMovement>,
    /// Control source that acquired the current manual drive/pulse.
    manual_origin: ControlSource,
    /// Terminal completions produced by `ActiveMovement::LocalSteered`, drained once per tick.
    navigation_completions: Vec<PendingNavigationCompletion>,
    /// Resolved `MotionOrder` for the active `LocalSteered` tick, consumed by authored playback.
    local_steering_order: Option<MotionOrder>,
    /// Lifetime of manual input, retained independently while server playback owns movement.
    manual_input: ManualInputLifetime,
    /// One local authored stop order awaiting the simulation tick that owns cursor advancement.
    pending_manual_playback_stop: bool,
    /// Last successfully published movement, independent of the selected simulation source.
    published_motion: Option<PublishedMotion>,
    /// A local takeover must reach ACE even when its drive equals the last published drive.
    movement_publication_required: bool,
    /// Shared successful-send baseline for movement and autonomous position packets.
    position_publication: PositionPublication,
}

/// Facing composition retains relative mouse input across ordinary held-drive acquisitions.
#[derive(Debug, Default)]
struct PendingFacing {
    /// Optional absolute baseline supplied by an explicit facing command.
    absolute_heading: Option<f32>,
    /// Subsequent relative input composed with ordinary root motion in the physical solver.
    delta_radians: f32,
    /// When `true` (explicit user `RotateFacing`), publish an `AutonomousPosition` immediately
    /// after simulation rather than waiting for `PositionPublication`'s heading/travel budget.
    immediate_sync: bool,
}

impl PendingFacing {
    fn queue_relative(&mut self, delta_radians: f32, immediate_sync: bool) {
        self.delta_radians =
            normalize_heading(self.delta_radians + normalize_heading(delta_radians));
        self.immediate_sync |= immediate_sync;
    }

    fn clear_relative(&mut self) {
        self.delta_radians = 0.0;
        self.immediate_sync = false;
    }
}

/// Relative yaw displacement consumed by one simulation tick alongside its sync policy.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct RelativeFacingDelta {
    /// Signed clockwise yaw change (radians) to compose into this tick's root motion.
    pub delta_radians: f32,
    /// Whether committing this yaw change forces an immediate `AutonomousPosition` sync.
    pub immediate_sync: bool,
}

/// Client-only ordering retained around the actor-neutral jump attempt.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PendingJumpAttempt {
    pub sequence: CharacterMotionSequence,
    pub attempt: JumpAttempt,
}

/// Ordered input to the movement owner; category must never reorder lifecycle edges.
#[derive(Debug, Clone, PartialEq)]
enum QueuedControlCommand {
    Drive {
        origin: ControlSource,
        intent: PlayerDriveIntent,
    },
    /// Authored command admitted in the same input order; world owns its playback class.
    Authored(AuthoredMotionIntent),
    CharacterMotion(SequencedCharacterMotionEvent),
    /// Server admission carries target facts captured before later world mutations.
    ServerDirective(Option<ServerDirectedMotionState>),
    /// Core-owned local steering goal.
    StartLocalSteering {
        correlation_id: u64,
        origin: ControlSource,
        request: LocalSteeringRequest,
    },
    /// Explicit cancellation of active local steering.
    StopLocalSteering(LocalNavigationOutcome),
    /// Stops automation-owned movement without disturbing user controls.
    CancelAutomation,
}

/// A selected movement source owns only the data needed by its execution mechanism.
#[derive(Debug, Clone, PartialEq)]
enum ActiveMovement {
    /// Drive values live in the character controller; input lifetime is independently retained.
    Manual,
    /// Core-owned local steering over the shared directed-motion `MotionOrder` reducer.
    LocalSteered(Box<LocalSteeringRuntime>),
    /// Server approach/turn state, including its receipt-time target facts and progress.
    ServerDirected {
        /// Retained command reduction state.
        state: ServerDirectedMotionState,
        /// Direction sampled by that reduction, consumed with this tick's authored travel budget.
        travel: Option<DirectedMotionTravel>,
    },
}

/// Input lifetime survives temporary server ownership without turning expired pulses into holds.
#[derive(Debug, Clone, Copy, PartialEq)]
enum ManualInputLifetime {
    None,
    Held,
    Pulse { until: Instant },
}

/// An authored-command publication invalidates drive deduplication without inventing a drive snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PublishedMotion {
    Drive(PublishedDrive),
    Authored,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PublishedDrive {
    state: CharacterDrive,
    motion_style: MotionStyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AuthoredMotionIntent {
    /// Optional submitting caller identity, preserved independently of wire stamps.
    request_id: Option<u32>,
    command: InterpretedMotionCommand,
    motion_style: MotionStyle,
}

fn published_drive(state: CharacterDrive, motion_style: MotionStyle) -> PublishedDrive {
    PublishedDrive {
        state,
        motion_style,
    }
}

impl MovementSystem {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::with_policy(ClientMovementPolicy::Physical)
    }

    pub(crate) fn movement_policy(&self) -> ClientMovementPolicy {
        self.movement_policy
    }

    pub(crate) fn with_policy(movement_policy: ClientMovementPolicy) -> Self {
        Self {
            movement_policy,
            navigation_progress: NavigationProgress::default(),
            sequence_diagnostics: MovementSequenceDiagnostics::default(),
            queued_control_commands: Vec::new(),
            character_motion: CharacterMotionController::new(),
            pending_jump_attempt: None,
            character_motion_feedback: Vec::new(),
            authored_motion_rejections: Vec::new(),
            pending_authored_commands: Vec::new(),
            authored_request_feedback: Vec::new(),
            pending_facing: PendingFacing::default(),
            active_movement: None,
            manual_origin: ControlSource::User,
            navigation_completions: Vec::new(),
            local_steering_order: None,
            manual_input: ManualInputLifetime::None,
            pending_manual_playback_stop: false,
            published_motion: None,
            movement_publication_required: false,
            position_publication: PositionPublication::default(),
        }
    }

    /// Admit server control after earlier input, before packet-scoped view publication.
    /// Reduction is immediate so simulation cannot observe the displaced local source; wire
    /// publication remains tick-owned and superseded local effects are discarded here.
    pub(crate) fn admit_server_controlled_motion(
        &mut self,
        motion: Option<ServerDirectedMotionState>,
        now: Instant,
        world: &mut WorldState,
    ) {
        self.queued_control_commands
            .push(QueuedControlCommand::ServerDirective(motion));
        self.process_control_commands(now, world, false);
    }

    /// A takeover explicitly retires commands that have not reached wire or playback admission.
    fn cancel_pending_authored_commands(&mut self) {
        for intent in self.pending_authored_commands.drain(..) {
            if let Some(request_id) = intent.request_id {
                self.authored_request_feedback.push(LocalMotionFeedback {
                    request_id,
                    outcome: LocalMotionOutcome::Cancelled,
                });
            }
        }
    }

    /// Gesture packets retire server-directed automatic approach without discarding held manual
    /// input, active local steering, or jump charge. Playback arbitration decides whether local
    /// movement can advance the body now.
    pub(crate) fn admit_server_gesture(&mut self, now: Instant, world: &mut WorldState) {
        self.process_control_commands(now, world, false);
        self.expire_active_movement(now);
        if !self.has_active_manual_drive() && !self.has_local_steering() {
            // The gesture retires the server-directed automatic source. Its replacement authored
            // motion must start at the committed pose, not inherit a cancelled approach's gap candidate.
            self.retire_active_movement();
            if self.manual_input != ManualInputLifetime::None
                && !self.character_motion.effective_drive().is_stationary()
            {
                self.active_movement = Some(ActiveMovement::Manual);
            }
        }
        // ACE can stop physics at a gesture boundary even when the held axes are unchanged.
        // Publish local movement takeover once with the newly admitted server-control sequence.
        self.movement_publication_required |=
            self.has_active_manual_drive() || self.has_local_steering();
        self.pending_facing = PendingFacing::default();
        self.cancel_pending_authored_commands();
    }

    fn select_server_directive(&mut self, motion: Option<ServerDirectedMotionState>) {
        self.finish_local_steering(LocalNavigationOutcome::InterruptedByServer);
        self.navigation_progress.reset();
        self.active_movement = motion.map(|state| ActiveMovement::ServerDirected {
            state,
            travel: None,
        });
        self.movement_publication_required = false;
        self.character_motion.cancel_charge();
        self.pending_jump_attempt = None;
        self.cancel_pending_authored_commands();
        self.pending_facing = PendingFacing::default();
        self.pending_manual_playback_stop = false;
    }

    fn navigation_stall_detail(
        &self,
        outcome: LocalNavigationOutcome,
    ) -> Option<crate::client::steering::NavigationStallDetail> {
        (self.movement_policy == ClientMovementPolicy::Navigation
            && matches!(
                outcome,
                LocalNavigationOutcome::Stuck | LocalNavigationOutcome::TimedOut
            ))
        .then(|| self.navigation_progress.stall_detail())
        .flatten()
    }

    fn finish_local_steering(&mut self, outcome: LocalNavigationOutcome) -> bool {
        if let Some(ActiveMovement::LocalSteered(steering)) = &self.active_movement {
            let mut event = steering.finish_event(outcome);
            event.navigation_detail = self.navigation_stall_detail(outcome);
            self.navigation_completions
                .push(PendingNavigationCompletion::plain(event));
            self.retire_active_movement();
            true
        } else {
            false
        }
    }

    /// Cancels active local steering and any queued `StartLocalSteering` commands without disturbing
    /// held manual drive input (used by forced-reposition discontinuities).
    pub(crate) fn cancel_local_steering_and_queued(&mut self, outcome: LocalNavigationOutcome) {
        if self.finish_local_steering(outcome) {
            self.pending_manual_playback_stop = true;
            self.movement_publication_required = true;
        }
        let mut kept = Vec::with_capacity(self.queued_control_commands.len());
        for queued in std::mem::take(&mut self.queued_control_commands) {
            if let QueuedControlCommand::StartLocalSteering { correlation_id, .. } = queued {
                self.navigation_completions
                    .push(PendingNavigationCompletion::plain(
                        LocalNavigationFinished {
                            correlation_id,
                            outcome,
                            stuck_detail: None,
                            navigation_detail: None,
                        },
                    ));
            } else {
                kept.push(queued);
            }
        }
        self.queued_control_commands = kept;
    }

    /// A terminal movement boundary retires its uncommitted gap samples as one operation.
    /// Budget-free ticks within an active client-directed engagement do not call this.
    fn retire_active_movement(&mut self) {
        self.navigation_progress.reset();
        self.local_steering_order = None;
        self.active_movement = None;
    }

    pub(crate) fn clear_server_controlled_motion(&mut self) {
        if self.has_server_controlled_motion() {
            self.retire_active_movement();
        }
    }

    /// Atomically retires both movement-system server-directed motion and world-owned sticky
    /// target / server directive state so the two owners cannot drift out of sync.
    pub(crate) fn retire_server_movement_takeover(&mut self, world: &mut WorldState) {
        self.clear_server_controlled_motion();
        Self::clear_local_server_movement_takeover(world);
    }

    /// Retires every movement product owned by the current world-placement epoch.
    ///
    /// World activation rejects frontend drive commands while the destination is hidden. Clearing
    /// authority state here prevents a pre-activation held drive or queued command from resuming
    /// after that rejection boundary. Protocol sequence diagnostics intentionally survive because
    /// the connected session and its server-authored ordering epochs remain continuous.
    pub(crate) fn retire_movement_epoch(&mut self, outcome: LocalNavigationOutcome) {
        self.cancel_local_steering_and_queued(outcome);
        self.queued_control_commands.clear();
        self.character_motion.clear();
        self.manual_input = ManualInputLifetime::None;
        self.manual_origin = ControlSource::User;
        self.pending_jump_attempt = None;
        self.character_motion_feedback.clear();
        self.authored_request_feedback.clear();
        self.authored_motion_rejections.clear();
        self.pending_authored_commands.clear();
        self.pending_facing = PendingFacing::default();
        self.retire_active_movement();
        self.pending_manual_playback_stop = false;
        self.published_motion = None;
        self.movement_publication_required = false;
        self.position_publication = PositionPublication::default();
    }

    pub(crate) fn has_active_manual_drive(&self) -> bool {
        matches!(self.active_movement, Some(ActiveMovement::Manual))
    }

    pub(crate) fn has_local_steering(&self) -> bool {
        matches!(self.active_movement, Some(ActiveMovement::LocalSteered(_)))
    }

    /// Whether locally initiated movement (active/queued local steering or manual drive ownership,
    /// including stationary jump charging) is active or pending in the control queue. Excludes
    /// `ServerDirected` motion so stationary spell casts still turn toward their target while
    /// prior server motion settles.
    pub(crate) fn has_local_movement_or_pending(&self) -> bool {
        let mut manual_active = self.has_active_manual_drive();
        let mut manual_automation =
            manual_active && self.manual_origin == ControlSource::Automation;
        let mut steering_active = self.has_local_steering();
        let mut steering_automation = matches!(
            &self.active_movement,
            Some(ActiveMovement::LocalSteered(steering))
                if steering.origin == ControlSource::Automation
        );
        for command in &self.queued_control_commands {
            match command {
                QueuedControlCommand::StartLocalSteering { origin, .. } => {
                    steering_active = true;
                    steering_automation = *origin == ControlSource::Automation;
                    manual_active = false;
                    manual_automation = false;
                }
                QueuedControlCommand::StopLocalSteering(_) => {
                    steering_active = false;
                    steering_automation = false;
                }
                QueuedControlCommand::ServerDirective(_) => {
                    steering_active = false;
                    steering_automation = false;
                    manual_active = false;
                    manual_automation = false;
                }
                QueuedControlCommand::Drive { origin, intent } => match intent {
                    PlayerDriveIntent::ManualHeld(_) | PlayerDriveIntent::ManualPulse { .. } => {
                        manual_active = true;
                        manual_automation = *origin == ControlSource::Automation;
                        steering_active = false;
                        steering_automation = false;
                    }
                    PlayerDriveIntent::ReleaseManual => {
                        manual_active = false;
                        manual_automation = false;
                    }
                    PlayerDriveIntent::Stop => {
                        manual_active = false;
                        manual_automation = false;
                        steering_active = false;
                        steering_automation = false;
                    }
                    PlayerDriveIntent::RotateFacing { .. }
                    | PlayerDriveIntent::SnapFacing { .. } => {
                        steering_active = false;
                        steering_automation = false;
                    }
                    PlayerDriveIntent::SynchronizeHeld(_) => {}
                },
                QueuedControlCommand::CancelAutomation => {
                    if steering_automation {
                        steering_active = false;
                        steering_automation = false;
                    }
                    if manual_automation {
                        manual_active = false;
                        manual_automation = false;
                    }
                }
                QueuedControlCommand::Authored(_) | QueuedControlCommand::CharacterMotion(_) => {}
            }
        }
        manual_active || steering_active
    }

    pub(crate) fn active_local_steering_key(&self) -> Option<(u64, bool)> {
        match &self.active_movement {
            Some(ActiveMovement::LocalSteered(steering)) => {
                Some((steering.correlation_id, !steering.is_actively_moving()))
            }
            _ => None,
        }
    }

    pub(crate) fn local_steering_status(&self) -> Option<LocalSteeringStatus> {
        match &self.active_movement {
            Some(ActiveMovement::LocalSteered(steering)) => Some(steering.status()),
            _ => None,
        }
    }

    pub(crate) fn active_local_steering(&self) -> Option<ActiveLocalSteering> {
        match &self.active_movement {
            Some(ActiveMovement::LocalSteered(steering)) => Some(steering.active_snapshot()),
            _ => None,
        }
    }

    /// Whether the local adapter, rather than the authoritative snapshot scan, drives this tick.
    pub(crate) fn drives_local_authored_playback_this_tick(&self) -> bool {
        self.has_server_controlled_motion()
            || self.has_local_steering()
            || self.has_active_manual_drive()
            || self.pending_manual_playback_stop
    }

    pub(crate) fn has_server_controlled_motion(&self) -> bool {
        matches!(
            self.active_movement,
            Some(ActiveMovement::ServerDirected { .. })
        )
    }

    /// Whether local locomotion (manual drive, active local steering, or server-directed
    /// approach/turn) is currently driving the player. Settled `Follow` and stationary manual
    /// drives return `false`.
    pub(crate) fn has_active_locomotion(&self) -> bool {
        match &self.active_movement {
            Some(ActiveMovement::Manual) => {
                !self.character_motion.effective_drive().is_stationary()
            }
            Some(ActiveMovement::LocalSteered(steering)) => steering.is_actively_moving(),
            Some(ActiveMovement::ServerDirected { .. }) => true,
            None => false,
        }
    }

    pub(crate) fn enqueue_drive_intent(&mut self, intent: PlayerDriveIntent, now: Instant) {
        self.enqueue_drive_intent_from(ControlSource::User, intent, now);
    }

    pub(crate) fn enqueue_drive_intent_from(
        &mut self,
        origin: ControlSource,
        intent: PlayerDriveIntent,
        now: Instant,
    ) {
        let _ = now;
        self.queued_control_commands
            .push(QueuedControlCommand::Drive { origin, intent });
    }

    pub(crate) fn enqueue_start_local_steering(
        &mut self,
        correlation_id: u64,
        origin: ControlSource,
        request: LocalSteeringRequest,
    ) {
        self.queued_control_commands
            .push(QueuedControlCommand::StartLocalSteering {
                correlation_id,
                origin,
                request,
            });
    }

    pub(crate) fn enqueue_stop_local_steering(&mut self, outcome: LocalNavigationOutcome) {
        self.queued_control_commands
            .push(QueuedControlCommand::StopLocalSteering(outcome));
    }

    pub(crate) fn enqueue_cancel_automation(&mut self) {
        self.queued_control_commands
            .push(QueuedControlCommand::CancelAutomation);
    }

    /// Resolves local support and standing-charge presentation for authored and observed playback.
    pub(crate) fn character_presentation(
        &self,
        contact: ContactState,
    ) -> CharacterMotionPresentation {
        if contact == ContactState::Unknown {
            CharacterMotionPresentation::StanceDefault
        } else {
            CharacterMotionPresentation::resolve(
                contact,
                false,
                self.character_motion.is_standing_long_jump(),
            )
        }
    }

    pub(crate) fn enqueue_character_motion_event(&mut self, event: SequencedCharacterMotionEvent) {
        self.queued_control_commands
            .push(QueuedControlCommand::CharacterMotion(event));
    }

    /// Drop only unsent posture targets when a newer input supersedes them.
    pub(crate) fn cancel_queued_rest_posture(&mut self) {
        let is_posture = |intent: &AuthoredMotionIntent| {
            MotionCommand::from_interpreted(intent.command)
                .and_then(holtburger_world::motion::RestPosture::from_command)
                .is_some()
        };
        self.pending_authored_commands
            .retain(|intent| !is_posture(intent));
        self.queued_control_commands.retain(|command| {
            !matches!(command, QueuedControlCommand::Authored(intent) if is_posture(intent))
        });
    }

    pub(crate) fn enqueue_authored_motion(
        &mut self,
        command: InterpretedMotionCommand,
        motion_style: MotionStyle,
    ) {
        self.enqueue_authored_motion_request(command, motion_style, None);
    }

    pub(crate) fn enqueue_authored_motion_request(
        &mut self,
        command: InterpretedMotionCommand,
        motion_style: MotionStyle,
        request_id: Option<u32>,
    ) {
        self.queued_control_commands
            .push(QueuedControlCommand::Authored(AuthoredMotionIntent {
                command,
                motion_style,
                request_id,
            }));
    }

    /// A semantic acquisition replaces the selected source and owns its mandatory notification.
    fn acquire_manual_control(&mut self, origin: ControlSource, until: Option<Instant>) {
        let interruption = if origin == ControlSource::User {
            LocalNavigationOutcome::InterruptedByUser
        } else {
            LocalNavigationOutcome::Superseded
        };
        let displaced_steering = self.finish_local_steering(interruption);
        self.navigation_progress.reset();
        self.movement_publication_required |=
            self.has_server_controlled_motion() || displaced_steering;
        self.manual_origin = origin;
        self.manual_input = match until {
            Some(until) => ManualInputLifetime::Pulse { until },
            None => ManualInputLifetime::Held,
        };
        self.active_movement = Some(ActiveMovement::Manual);
        self.pending_facing.absolute_heading = None;
        self.pending_manual_playback_stop = false;
    }

    fn ingest_drive_intent(
        &mut self,
        origin: ControlSource,
        command: PlayerDriveIntent,
        now: Instant,
    ) {
        let had_manual_drive = matches!(self.active_movement, Some(ActiveMovement::Manual));
        match command {
            PlayerDriveIntent::SynchronizeHeld(state) => {
                self.character_motion.replace_drive(state);
            }
            PlayerDriveIntent::ReleaseManual => {
                self.manual_input = ManualInputLifetime::None;
                self.character_motion.release_input();
                if had_manual_drive {
                    self.retire_active_movement();
                    self.pending_manual_playback_stop = true;
                    self.movement_publication_required = true;
                }
            }
            PlayerDriveIntent::ManualHeld(state) => {
                self.character_motion.replace_drive(state);
                self.acquire_manual_control(origin, None);
            }
            PlayerDriveIntent::ManualPulse { state, duration } => {
                self.character_motion.replace_drive(state);
                self.acquire_manual_control(origin, Some(now + duration));
            }
            PlayerDriveIntent::RotateFacing { delta_radians } => {
                if self.has_server_controlled_motion() || self.has_local_steering() {
                    self.character_motion.release_input();
                    self.acquire_manual_control(origin, None);
                }
                self.pending_facing.queue_relative(delta_radians, true);
            }
            PlayerDriveIntent::SnapFacing { heading } => {
                if self.has_server_controlled_motion() || self.has_local_steering() {
                    self.character_motion.release_input();
                    self.acquire_manual_control(origin, None);
                }
                self.pending_facing = PendingFacing {
                    absolute_heading: Some(heading),
                    delta_radians: 0.0,
                    immediate_sync: false,
                };
            }
            PlayerDriveIntent::Stop => {
                self.manual_input = ManualInputLifetime::None;
                let had_server_directive = self.has_server_controlled_motion();
                let had_local_steering =
                    self.finish_local_steering(if origin == ControlSource::User {
                        LocalNavigationOutcome::InterruptedByUser
                    } else {
                        LocalNavigationOutcome::Cancelled
                    });
                self.movement_publication_required |=
                    had_server_directive || had_local_steering || had_manual_drive;
                self.pending_manual_playback_stop |=
                    had_server_directive || had_local_steering || had_manual_drive;
                self.cancel_pending_authored_commands();
                self.character_motion.release_input();
                self.pending_jump_attempt = None;
                self.pending_facing = PendingFacing::default();
                self.retire_active_movement();
            }
        }
    }

    fn expire_active_movement(&mut self, now: Instant) {
        if matches!(self.manual_input, ManualInputLifetime::Pulse { until } if now >= until) {
            self.manual_input = ManualInputLifetime::None;
            if self.has_active_manual_drive() {
                self.retire_active_movement();
                self.pending_manual_playback_stop = true;
            }
        }
    }

    /// Accept external input before other controllers inspect this tick's movement ownership.
    pub(crate) fn prepare_tick(
        &mut self,
        now: Instant,
        world: &mut WorldState,
    ) -> PreparedMovementTick {
        let had_active_manual_motion = matches!(self.active_movement, Some(ActiveMovement::Manual));
        self.expire_active_movement(now);
        PreparedMovementTick {
            had_active_manual_motion,
            explicit_stop_requested: self.process_control_commands(now, world, false),
        }
    }

    /// Standalone movement tests run both stages without an intervening policy owner.
    #[cfg(test)]
    pub(crate) async fn tick(
        &mut self,
        now: Instant,
        world: &mut WorldState,
        session: &mut Session,
    ) -> Result<Vec<WorldEvent>> {
        let prepared = self.prepare_tick(now, world);
        self.advance_tick(prepared, now, world, session).await
    }

    /// Apply derived controller commands and publish the prepared movement exactly once.
    pub(crate) async fn advance_tick(
        &mut self,
        prepared: PreparedMovementTick,
        now: Instant,
        world: &mut WorldState,
        session: &mut Session,
    ) -> Result<Vec<WorldEvent>> {
        let had_active_manual_motion = prepared.had_active_manual_motion;
        let explicit_stop_requested =
            self.process_control_commands(now, world, prepared.explicit_stop_requested);

        let mut events = Vec::new();
        if let Some(heading) = self.pending_facing.absolute_heading.take() {
            events.extend(
                self.execute_snap_facing(
                    now,
                    heading,
                    world,
                    session,
                    MovementPacketMetadata::default(),
                )
                .await?,
            );
        }

        let command_sent = !self.pending_authored_commands.is_empty();
        for intent in std::mem::take(&mut self.pending_authored_commands) {
            self.execute_authored_motion_at(intent, world, session, now)
                .await?;
        }

        if !command_sent {
            let support = self.directed_motion_support(world);
            let in_void = self.navigation_progress.is_in_void();
            match self.active_movement.as_mut() {
                Some(ActiveMovement::Manual) => events.extend(
                    self.execute_motion_state_at(
                        self.character_motion.effective_drive(),
                        world,
                        session,
                        now,
                    )
                    .await?,
                ),
                Some(ActiveMovement::LocalSteered(steering)) => {
                    let style = world.resolve_player_motion_style().ok().map(MotionCommand);
                    let steady_order = MotionOrder {
                        style,
                        ..MotionOrder::default()
                    };
                    let tick =
                        steering.advance_with_void(now, world, steady_order, support, in_void);
                    let finished_completion = match tick {
                        LocalSteeringTick::Finished {
                            outcome,
                            stuck_detail,
                        } => {
                            let stuck_heading = (outcome == LocalNavigationOutcome::Stuck
                                && stuck_detail.is_none())
                            .then(|| steering.attempted_heading(world))
                            .flatten();
                            let mut event =
                                steering.finish_event_with_detail(outcome, stuck_detail);
                            event.navigation_detail = self.navigation_stall_detail(outcome);
                            Some(PendingNavigationCompletion {
                                event,
                                stuck_heading,
                            })
                        }
                        _ => None,
                    };
                    match tick {
                        LocalSteeringTick::Active {
                            order,
                            wire_drive,
                            facing_delta,
                            ..
                        } => {
                            self.local_steering_order = Some(order);
                            if facing_delta != 0.0 {
                                self.pending_facing.queue_relative(facing_delta, false);
                            }
                            if let Some(drive) = wire_drive {
                                events.extend(
                                    self.execute_motion_state_at(drive, world, session, now)
                                        .await?,
                                );
                            } else if self.should_send_stop_pulse() {
                                events.extend(
                                    self.execute_stop_at(
                                        now,
                                        world,
                                        session,
                                        MovementPacketMetadata::default(),
                                        false,
                                    )
                                    .await?,
                                );
                            }
                        }
                        LocalSteeringTick::Settled { order } => {
                            self.local_steering_order = Some(order);
                            if self.should_send_stop_pulse() {
                                events.extend(
                                    self.execute_stop_at(
                                        now,
                                        world,
                                        session,
                                        MovementPacketMetadata::default(),
                                        false,
                                    )
                                    .await?,
                                );
                            }
                        }
                        LocalSteeringTick::Finished { .. } => {
                            if let Some(completion) = finished_completion {
                                self.navigation_completions.push(completion);
                            }
                            self.retire_active_movement();
                            self.pending_manual_playback_stop = true;
                            events.extend(
                                self.execute_stop_at(
                                    now,
                                    world,
                                    session,
                                    MovementPacketMetadata::default(),
                                    true,
                                )
                                .await?,
                            );
                        }
                    }
                }
                None if had_active_manual_motion
                    || explicit_stop_requested
                    || self.movement_publication_required =>
                {
                    events.extend(
                        self.execute_stop_at(
                            now,
                            world,
                            session,
                            MovementPacketMetadata::default(),
                            had_active_manual_motion || explicit_stop_requested,
                        )
                        .await?,
                    );
                }
                None | Some(ActiveMovement::ServerDirected { .. }) => {}
            }
        }

        Ok(events)
    }

    /// Flush any deferred local stop-movement publication onto the wire immediately so an
    /// imminent `UseWithTarget` cannot race ahead of a trailing stop `MoveToState` packet and
    /// cancel the server's approach chain.
    pub(crate) async fn flush_pending_stop_publication(
        &mut self,
        now: Instant,
        world: &mut WorldState,
        session: &mut Session,
    ) -> Result<Vec<WorldEvent>> {
        if self.active_movement.is_none()
            && (self.movement_publication_required || self.pending_manual_playback_stop)
        {
            return self
                .execute_stop_at(
                    now,
                    world,
                    session,
                    MovementPacketMetadata::default(),
                    self.pending_manual_playback_stop,
                )
                .await;
        }
        Ok(Vec::new())
    }

    fn clear_local_server_movement_takeover(world: &mut WorldState) {
        world.admit_entity_sticky_target(world.player.guid, None);
        world.retire_local_player_server_directive();
    }

    /// Continue producer-ordered reduction, carrying the prior stage's stop decision.
    fn process_control_commands(
        &mut self,
        now: Instant,
        world: &mut WorldState,
        mut explicit_stop_requested: bool,
    ) -> bool {
        for command in std::mem::take(&mut self.queued_control_commands) {
            match command {
                QueuedControlCommand::Drive {
                    origin,
                    intent: command,
                } => {
                    let is_stop = matches!(command, PlayerDriveIntent::Stop);
                    let supersedes_local_command = command.supersedes_local_motion();
                    let had_sticky_target = is_stop
                        && world
                            .motion_runtimes
                            .get(world.player.guid)
                            .and_then(|rt| rt.sticky_target())
                            .is_some();
                    if supersedes_local_command {
                        Self::clear_local_server_movement_takeover(world);
                    }
                    explicit_stop_requested |= is_stop;
                    if is_stop {
                        let had_locomotion = world.has_manual_locomotion(world.player.guid);
                        world.motion_runtimes.clear_locomotion(world.player.guid);
                        if had_sticky_target {
                            self.movement_publication_required = true;
                        }
                        if had_sticky_target
                            || had_locomotion
                            || world.has_local_authored_motion(world.player.guid)
                        {
                            self.pending_manual_playback_stop = true;
                        }
                    }
                    // Passive updates and scoped releases cannot displace a newer emote owner.
                    if supersedes_local_command {
                        world
                            .motion_runtimes
                            .release_local_command(world.player.guid);
                    }
                    self.ingest_drive_intent(origin, command, now);
                }
                QueuedControlCommand::Authored(intent) => {
                    self.pending_authored_commands.push(intent);
                }
                QueuedControlCommand::CharacterMotion(input) => {
                    self.process_character_motion_event(input, world);
                }
                QueuedControlCommand::ServerDirective(motion) => {
                    world.motion_runtimes.clear_locomotion(world.player.guid);
                    self.select_server_directive(motion);
                    explicit_stop_requested = false;
                }
                QueuedControlCommand::StartLocalSteering {
                    correlation_id,
                    origin,
                    request,
                } => {
                    Self::clear_local_server_movement_takeover(world);
                    world
                        .motion_runtimes
                        .release_local_command(world.player.guid);
                    let had_server = self.has_server_controlled_motion();
                    self.finish_local_steering(LocalNavigationOutcome::Superseded);
                    match LocalSteeringRuntime::start(correlation_id, origin, request, now, world) {
                        Ok(steering) => {
                            self.navigation_progress.reset();
                            self.character_motion.release_input();
                            self.manual_input = ManualInputLifetime::None;
                            self.pending_jump_attempt = None;
                            self.pending_facing = PendingFacing::default();
                            self.cancel_pending_authored_commands();
                            self.movement_publication_required |= had_server;
                            self.pending_manual_playback_stop = false;
                            self.local_steering_order = None;
                            self.active_movement =
                                Some(ActiveMovement::LocalSteered(Box::new(steering)));
                            world.motion_runtimes.clear_locomotion(world.player.guid);
                        }
                        Err(_) => {
                            self.navigation_completions
                                .push(PendingNavigationCompletion::plain(
                                    LocalNavigationFinished {
                                        correlation_id,
                                        outcome: LocalNavigationOutcome::TargetLost,
                                        stuck_detail: None,
                                        navigation_detail: None,
                                    },
                                ));
                        }
                    }
                }
                QueuedControlCommand::StopLocalSteering(outcome) => {
                    if self.finish_local_steering(outcome) {
                        self.pending_manual_playback_stop = true;
                        self.movement_publication_required = true;
                        explicit_stop_requested = true;
                    }
                }
                QueuedControlCommand::CancelAutomation => {
                    if matches!(
                        &self.active_movement,
                        Some(ActiveMovement::LocalSteered(steering))
                            if steering.origin == ControlSource::Automation
                    ) && self.finish_local_steering(LocalNavigationOutcome::Cancelled)
                    {
                        self.navigation_progress.reset();
                        self.pending_manual_playback_stop = true;
                        self.movement_publication_required = true;
                        explicit_stop_requested = true;
                    }
                    if matches!(self.active_movement, Some(ActiveMovement::Manual))
                        && self.manual_origin == ControlSource::Automation
                    {
                        self.manual_input = ManualInputLifetime::None;
                        self.character_motion.release_input();
                        self.retire_active_movement();
                        self.pending_manual_playback_stop = true;
                        self.movement_publication_required = true;
                        explicit_stop_requested = true;
                    }
                }
            }
        }
        explicit_stop_requested
    }

    fn process_character_motion_event(
        &mut self,
        input: SequencedCharacterMotionEvent,
        world: &mut WorldState,
    ) {
        let readiness = self.character_motion_readiness(world);
        let result = self.character_motion.apply_event(input, readiness);
        if matches!(result, CharacterMotionEventResult::IgnoredStale { .. }) {
            return;
        }

        let reset = matches!(input.event, CharacterMotionEvent::Reset);
        if reset {
            self.pending_facing.clear_relative();
            self.manual_input = ManualInputLifetime::None;
            let had_manual_drive = matches!(self.active_movement, Some(ActiveMovement::Manual));
            if had_manual_drive {
                self.retire_active_movement();
                self.pending_manual_playback_stop = true;
            }
            self.pending_jump_attempt = None;
        } else if matches!(result, CharacterMotionEventResult::ChargeAccepted) {
            // Retail takes control before attempting the jump. A stale/repeated begin or
            // rejected release cannot independently acquire control.
            self.acquire_manual_control(ControlSource::User, None);
            Self::clear_local_server_movement_takeover(world);
        }
        match result {
            CharacterMotionEventResult::JumpReleased(attempt) => {
                assert!(
                    self.pending_jump_attempt.is_none(),
                    "accepted jump release replaced an unresolved jump attempt"
                );
                self.pending_jump_attempt = Some(PendingJumpAttempt {
                    sequence: input.sequence,
                    attempt,
                });
            }
            CharacterMotionEventResult::IgnoredStale { .. } => {
                unreachable!("stale character-motion events return before side effects")
            }
            result => self
                .character_motion_feedback
                .push(client_character_motion_feedback(input.sequence, result)),
        }
    }

    fn character_motion_readiness(&self, world: &WorldState) -> CharacterMotionReadiness {
        if self.movement_policy == ClientMovementPolicy::Navigation {
            return CharacterMotionReadiness::Unsupported;
        }
        if self.pending_jump_attempt.is_some() {
            return CharacterMotionReadiness::Airborne;
        }
        let Ok(capabilities) = world.resolve_self_jump_capabilities() else {
            return CharacterMotionReadiness::CapabilityUnavailable;
        };
        if capabilities.is_overburdened() {
            return CharacterMotionReadiness::Overburdened;
        }
        let body_id = SpatialBodyId::LocalPlayer(world.player.guid);
        match world.runtime_body_view(body_id).map(|body| body.contact) {
            Some(ContactState::Grounded) => CharacterMotionReadiness::Ready,
            Some(ContactState::Airborne) => CharacterMotionReadiness::Airborne,
            Some(ContactState::Sliding | ContactState::Unknown) | None => {
                CharacterMotionReadiness::Unsupported
            }
        }
    }

    /// Consume additive yaw once, when the physical solver admits this tick.
    pub(crate) fn take_relative_facing_delta(&mut self) -> RelativeFacingDelta {
        RelativeFacingDelta {
            delta_radians: std::mem::take(&mut self.pending_facing.delta_radians),
            immediate_sync: std::mem::take(&mut self.pending_facing.immediate_sync),
        }
    }

    /// Discards uncommitted intent samples after an authoritative placement reset.
    pub(crate) fn reset_navigation_progress(&mut self) {
        self.navigation_progress.reset();
    }

    /// Commits reduced local locomotion only after point containment, independently of physical
    /// body availability. Authored playback still advances separately and must not add its root.
    pub(crate) fn advance_navigation(
        &mut self,
        world: &mut WorldState,
        collision: &holtburger_world::CollisionScene,
        now: Instant,
        input: LocalNavigationInput,
    ) -> Result<Vec<WorldEvent>> {
        let LocalNavigationInput {
            interval,
            facing_rotation,
            authored_offset,
            sticky_target,
        } = input;
        let Some(committed) = world.local_player_runtime_pose() else {
            self.navigation_progress.reset();
            return Ok(Vec::new());
        };
        let physics = world
            .player_entity()
            .context("navigation movement requires a player entity")?
            .physics
            .effective();
        if !physics.supports_local_simulation()
            || physics.integration_eligibility
                != holtburger_world::EntityIntegrationEligibility::Eligible
        {
            self.navigation_progress.reset();
            return Ok(Vec::new());
        }
        let mut source_rotation = None;
        let accepted = if let Some(target) = sticky_target {
            source_rotation = Some(Quaternion::from_heading(target.heading));
            self.navigation_progress
                .advance_sticky(collision, committed, target, interval)?
        } else if let Some(offset) = authored_offset {
            let offset = facing_rotation.map_or(offset, |rotation| {
                RigidTransform {
                    translation: Vector3::zero(),
                    rotation,
                }
                .combine(&offset)
            });
            source_rotation = Some(committed.rotation.multiply(&offset.rotation));
            let travel = match &self.active_movement {
                Some(ActiveMovement::ServerDirected { travel, .. }) => *travel,
                Some(ActiveMovement::LocalSteered(steering)) => steering.travel,
                _ => None,
            };
            let scale = world
                .player_entity()
                .context("navigation authored motion requires a player entity")?
                .scale
                .effective();
            self.navigation_progress
                .advance_authored(collision, committed, offset, scale, travel)?
        } else {
            self.navigation_progress.reset();
            None
        };
        let mut pose = accepted.unwrap_or(committed);
        if let Some(rotation) = source_rotation {
            pose.rotation = rotation;
        } else if let Some(rotation) = facing_rotation {
            pose.rotation = pose.rotation.multiply(&rotation);
        }
        if pose == committed {
            return Ok(Vec::new());
        }
        // When a model-free physical body is attached for idle settling, relocate it through the
        // scene transaction so cell membership, contact, and residual velocity stay coherent across
        // indoor/outdoor crossings instead of carrying stale topology into the next idle tick.
        if world
            .scene
            .body(SpatialBodyId::LocalPlayer(world.player.guid))
            .is_some_and(|body| body.physical.is_some())
        {
            Ok(world.relocate_local_player_runtime_body(pose, now))
        } else {
            Ok(world.set_local_player_runtime_pose(pose))
        }
    }

    pub(crate) fn take_pending_jump_attempt(&mut self) -> Option<PendingJumpAttempt> {
        self.pending_jump_attempt.take()
    }

    /// Drain producer outcomes after simulation so even same-tick completion reaches the caller.
    pub(crate) fn take_authored_request_feedback(
        &mut self,
        world: &mut WorldState,
    ) -> Vec<LocalMotionFeedback> {
        let mut feedback = std::mem::take(&mut self.authored_request_feedback);
        feedback.extend(world.motion_runtimes.take_local_feedback(world.player.guid));
        feedback
    }

    /// Drain expected refusals once, preserving client-versus-wire attribution.
    pub(crate) fn take_authored_motion_rejections(
        &mut self,
    ) -> Vec<holtburger_protocol::errors::WeenieError> {
        std::mem::take(&mut self.authored_motion_rejections)
    }

    pub(crate) fn take_character_motion_feedback(&mut self) -> Vec<ClientCharacterMotionFeedback> {
        std::mem::take(&mut self.character_motion_feedback)
    }

    pub(crate) fn take_navigation_completions(&mut self) -> Vec<PendingNavigationCompletion> {
        std::mem::take(&mut self.navigation_completions)
    }

    fn directed_motion_support(&self, world: &WorldState) -> DirectedMotionSupport {
        match self.movement_policy {
            ClientMovementPolicy::Navigation => DirectedMotionSupport::PositionOnly,
            ClientMovementPolicy::Physical => {
                let contact = world
                    .runtime_body_view(SpatialBodyId::LocalPlayer(world.player.guid))
                    .map_or(ContactState::Unknown, |body| body.contact);
                let contact = world
                    .player_entity()
                    .map_or(MotionContact::RequiresSupport(contact), |entity| {
                        entity.motion_contact(contact)
                    });
                DirectedMotionSupport::Physical(contact)
            }
        }
    }

    /// Shared command-to-table mapping for authored manual motion and local visual locomotion.
    fn local_drive_order(
        world: &WorldState,
        state: CharacterDrive,
        run_rate: f32,
    ) -> Result<MotionOrder> {
        let stance = world
            .resolve_player_motion_style()
            .map_err(|error| anyhow::anyhow!("local motion table unavailable: {error}"))?;
        let stance = MotionCommand(stance);
        crate::motion_order_for_drive(state, run_rate, stance)
            .map_err(|error| anyhow::anyhow!("local motion order invalid: {error}"))
    }

    fn local_motion_presentation(
        &self,
        world: &WorldState,
        guid: Guid,
    ) -> Result<CharacterMotionPresentation> {
        if self.movement_policy == ClientMovementPolicy::Navigation {
            return Ok(CharacterMotionPresentation::Grounded);
        }
        let contact = world
            .runtime_body_view(SpatialBodyId::LocalPlayer(guid))
            .map(|body| body.contact)
            .unwrap_or(ContactState::Unknown);
        Ok(
            match world
                .player_entity()
                .context("manual player entity is unavailable")?
                .motion_contact(contact)
            {
                MotionContact::Unrestricted(_) => CharacterMotionPresentation::Grounded,
                MotionContact::RequiresSupport(contact) => self.character_presentation(contact),
            },
        )
    }

    /// Advances the held local drive's authored motion once and returns that complete tick.
    ///
    /// Manual locomotion and accepted gestures advance independently in the world runtime.
    /// Physical actuation consumes one selected offset; body semantics consume one hook stream.
    /// Retained manual playback continues after input stops so authored stop links finish.
    pub(crate) fn advance_local_authored_motion(
        &mut self,
        world: &mut WorldState,
        dt: Duration,
    ) -> Result<Option<SequenceTick>> {
        let guid = world.player.guid;
        if guid == Guid::NULL {
            return Ok(None);
        }
        if matches!(self.active_movement, Some(ActiveMovement::LocalSteered(_))) {
            let Some(order) = self.local_steering_order else {
                return Ok(None);
            };
            // Route local steering through the same dual-track manual locomotion path as held
            // input so concurrent spell windup/release gestures play on the upper-body track
            // without stalling translation or allowing sticky-object facing to hijack heading.
            let presentation = self.local_motion_presentation(world, guid)?;
            let tick = world
                .drive_manual_motion_for_body(guid, order, presentation, dt)
                .map_err(|error| {
                    anyhow::anyhow!("local steering authored playback failed: {error}")
                })?;
            return Ok(Some(tick));
        }
        if let Some(ActiveMovement::ServerDirected { state, .. }) = self.active_movement {
            let Some(current_pose) = world.local_player_runtime_pose() else {
                return Ok(None);
            };
            let contact = world
                .runtime_body_view(SpatialBodyId::LocalPlayer(guid))
                .map_or(ContactState::Unknown, |body| body.contact);
            let snapshot = world
                .player_entity()
                .and_then(|entity| entity.network_motion.snapshot());
            let steady_order = snapshot.map(MotionOrder::from_snapshot).unwrap_or_default();
            let target = world.server_directed_target_for_state(guid, state);
            let contact = world
                .player_entity()
                .ok_or_else(|| anyhow::anyhow!("server-directed player entity is unavailable"))?
                .motion_contact(contact);
            let support = match self.movement_policy {
                ClientMovementPolicy::Physical => DirectedMotionSupport::Physical(contact),
                ClientMovementPolicy::Navigation => DirectedMotionSupport::PositionOnly,
            };
            let mut terminal_order = steady_order;
            let order = match resolve_server_directed_motion(
                state,
                steady_order,
                current_pose,
                support,
                target,
            ) {
                ServerDirectedMotionResolution::Active(step) => {
                    self.active_movement = Some(ActiveMovement::ServerDirected {
                        state: step.state,
                        travel: step.travel,
                    });
                    step.order
                }
                ServerDirectedMotionResolution::Complete { sticky_target } => {
                    if let Some(target) = sticky_target {
                        world.admit_entity_sticky_target(guid, Some(target));
                    }
                    log::info!("movement: completed server-directed motion");
                    self.retire_active_movement();
                    terminal_order.with_character_presentation(support.presentation())
                }
                ServerDirectedMotionResolution::Failed(failure) => {
                    log::log!(
                        failure.log_level(),
                        "movement: server-directed motion failed: {failure:?}"
                    );
                    self.retire_active_movement();
                    // Retail behavior is to stop forward, sidestep, and turn commands on failure.
                    terminal_order = MotionOrder {
                        style: steady_order.style,
                        ..MotionOrder::default()
                    };
                    terminal_order.with_character_presentation(support.presentation())
                }
            };
            let tick = world
                .drive_authored_motion_for_body(guid, order, dt)
                .map_err(|error| {
                    anyhow::anyhow!("local server-directed authored playback failed: {error}")
                })?;
            if !self.has_server_controlled_motion()
                && let Some(directive) = snapshot.and_then(|snapshot| snapshot.directive)
            {
                anyhow::ensure!(
                    world.motion_runtimes.retain_terminal_directive(
                        guid,
                        directive,
                        terminal_order,
                    ),
                    "server-directed terminal playback runtime is unavailable"
                );
            }
            return Ok(Some(tick));
        }
        if !self.has_active_manual_drive()
            && !self.pending_manual_playback_stop
            && world.has_local_authored_motion(guid)
        {
            return world
                .advance_local_authored_motion_command(dt)
                .map_err(Into::into);
        }
        if !self.has_active_manual_drive()
            && !self.pending_manual_playback_stop
            && !world.has_manual_locomotion(guid)
            && (world.has_authored_motion_actions(guid) || world.has_pending_motion_gesture(guid))
        {
            // The local adapter consumes this tick's root offset, while the world retains the
            // wire timeline and any terminal directive through the action's authored return.
            let tick = world
                .advance_authored_motion_for_body(guid, dt)
                .context("local action authored playback source is unavailable")?;
            return Ok(Some(tick));
        }
        let (state, run_rate) = match self.active_movement {
            Some(ActiveMovement::Manual) => {
                let run_rate = world
                    .player_run_rate()
                    .ok_or_else(|| anyhow::anyhow!("manual local run-rate is unavailable"))?;
                (self.character_motion.effective_drive(), run_rate)
            }
            _ if std::mem::take(&mut self.pending_manual_playback_stop)
                || world.has_manual_locomotion(guid) =>
            {
                (CharacterDrive::builder().walk().build(), 1.0)
            }
            _ => return Ok(None),
        };

        let order = Self::local_drive_order(world, state, run_rate)?;
        let presentation = self.local_motion_presentation(world, guid)?;
        // Retail accepts turn-in-place while unsupported but replaces planar locomotion with
        // `Falling` until walkable contact returns. World arbitration applies this
        // presentation after resolving gesture ownership.
        let tick = world
            .drive_manual_motion_for_body(guid, order, presentation, dt)
            .map_err(|error| anyhow::anyhow!("manual local authored playback failed: {error}"))?;
        Ok(Some(tick))
    }

    pub(crate) fn record_force_position_sequence(&mut self, force_position_sequence: u16) {
        self.sequence_diagnostics
            .record_force_position_sequence(force_position_sequence);
    }

    pub(crate) fn record_autonomous_position_sequences(
        &mut self,
        teleport_sequence: u16,
        force_position_sequence: u16,
        server_control_sequence: u16,
    ) {
        self.sequence_diagnostics
            .record_autonomous_position_sequences(
                teleport_sequence,
                force_position_sequence,
                server_control_sequence,
            );
    }

    pub(crate) fn record_server_control_sequence(&mut self, server_control_sequence: u16) {
        self.sequence_diagnostics
            .record_server_control_sequence(server_control_sequence);
    }

    /// Retail behavior is to cancel autorun and publish the resulting movement after teleport.
    /// Publish idle at the installed destination even though the previous movement epoch is gone.
    pub(crate) async fn publish_teleport_idle(
        &mut self,
        world: &WorldState,
        session: &mut Session,
        now: Instant,
    ) -> Result<()> {
        self.send_stop_pulse(world, session, MovementPacketMetadata::default(), now)
            .await?;
        self.note_stop_published();
        Ok(())
    }

    fn should_send_stop_pulse(&self) -> bool {
        self.movement_publication_required || self.published_motion.is_some()
    }

    fn note_drive_published(&mut self, intent: PublishedDrive) {
        self.published_motion = Some(PublishedMotion::Drive(intent));
        self.movement_publication_required = false;
    }

    fn note_authored_motion_sent(&mut self) {
        self.published_motion = Some(PublishedMotion::Authored);
        // This packet already notified ACE of the takeover; a deferred stop would erase it.
        self.movement_publication_required = false;
    }

    fn note_stop_published(&mut self) {
        self.published_motion = None;
        self.movement_publication_required = false;
    }

    async fn execute_motion_state_at(
        &mut self,
        state: CharacterDrive,
        world: &mut WorldState,
        session: &mut Session,
        now: Instant,
    ) -> Result<Vec<WorldEvent>> {
        self.execute_motion_state_with_metadata_at(
            state,
            MovementPacketMetadata::default(),
            world,
            session,
            now,
        )
        .await
    }

    async fn execute_stop_at(
        &mut self,
        now: Instant,
        world: &mut WorldState,
        session: &mut Session,
        metadata: MovementPacketMetadata,
        had_active_local_motion: bool,
    ) -> Result<Vec<WorldEvent>> {
        let state_events = Vec::new();

        if self.should_send_stop_pulse() {
            log::info!(
                "movement: sending stop pulse (had_active_local_motion={}, published_motion_active={})",
                had_active_local_motion,
                self.published_motion.is_some(),
            );
            self.send_stop_pulse(world, session, metadata, now).await?;
            if had_active_local_motion {
                self.send_autonomous_position_sync(now, world, session, metadata)
                    .await?;
            }
            self.note_stop_published();
        }

        Ok(state_events)
    }

    async fn execute_motion_state_with_metadata_at(
        &mut self,
        state: CharacterDrive,
        metadata: MovementPacketMetadata,
        world: &mut WorldState,
        session: &mut Session,
        now: Instant,
    ) -> Result<Vec<WorldEvent>> {
        let state_events = Vec::new();

        if self.should_send_motion_state_pulse(state, metadata.motion_style) {
            log::info!("movement: sending resolved motion pulse state={:?}", state);
            let raw = build_motion_state_raw_motion_state(world, state, metadata.motion_style);
            self.send_motion_packet(world, session, raw, metadata, now)
                .await?;
            self.note_drive_published(published_drive(state, metadata.motion_style));
        }

        Ok(state_events)
    }

    async fn execute_authored_motion_at(
        &mut self,
        intent: AuthoredMotionIntent,
        world: &mut WorldState,
        session: &mut Session,
        now: Instant,
    ) -> Result<()> {
        let movement_sequence = world.player.next_move_seq();
        let rest_posture = match world.submit_local_authored_motion_command(
            intent.command,
            1.0,
            movement_sequence,
            intent.request_id,
        ) {
            Ok(posture) => posture,
            Err(holtburger_world::state::LocalAuthoredMotionCommandError::Refused { reason }) => {
                if let Some(request_id) = intent.request_id {
                    self.authored_request_feedback.push(LocalMotionFeedback {
                        request_id,
                        outcome: LocalMotionOutcome::Refused,
                    });
                }
                self.authored_motion_rejections.push(reason);
                return Ok(());
            }
            Err(holtburger_world::state::LocalAuthoredMotionCommandError::UnsupportedCommand {
                ..
            }) if intent.request_id.is_some() => {
                if let Some(request_id) = intent.request_id {
                    self.authored_request_feedback.push(LocalMotionFeedback {
                        request_id,
                        outcome: LocalMotionOutcome::Unsupported,
                    });
                }
                return Ok(());
            }
            Err(error) => {
                return Err(anyhow::anyhow!(
                    "local authored motion command failed: {error}"
                ));
            }
        };
        // Retire server-directed takeover only after admission succeeds so a refused emote cannot
        // silently cancel an active server directive.
        self.retire_server_movement_takeover(world);
        // A newer accepted command supersedes an unsimulated stop of the previous pose.
        self.pending_manual_playback_stop = false;
        // Resting is retained forward state used by the server for regeneration and defense.
        // Social animations retain their separate sequenced command-list contract.
        let raw_state = if let Some(posture) = rest_posture {
            RawMotionState {
                flags: holtburger_protocol::messages::movement::RawMotionFlags::FORWARD_COMMAND
                    | holtburger_protocol::messages::movement::RawMotionFlags::FORWARD_SPEED,
                forward_command: Some(posture.command().raw()),
                forward_speed: Some(1.0),
                ..Default::default()
            }
        } else {
            RawMotionState {
                commands: vec![MotionItem::new(
                    intent.command,
                    movement_sequence,
                    true,
                    1.0,
                )],
                ..Default::default()
            }
        };
        let raw_motion_state =
            raw_motion_state_with_motion_style(world, raw_state, intent.motion_style);
        self.send_motion_packet(
            world,
            session,
            raw_motion_state,
            MovementPacketMetadata::default(),
            now,
        )
        .await?;
        self.note_authored_motion_sent();
        Ok(())
    }

    async fn execute_snap_facing(
        &mut self,
        now: Instant,
        desired_heading: f32,
        world: &mut WorldState,
        session: &mut Session,
        metadata: MovementPacketMetadata,
    ) -> Result<Vec<WorldEvent>> {
        let normalized_heading = normalize_heading(desired_heading);
        let Some(current_pose) = world.local_player_runtime_pose() else {
            return Ok(Vec::new());
        };
        let current_heading = current_pose.rotation.to_heading();

        log::info!(
            "movement: snap facing from {:.3} rad to {:.3} rad",
            current_heading,
            normalized_heading,
        );

        if signed_heading_delta(current_heading, normalized_heading).abs() <= 1e-4 {
            return Ok(Vec::new());
        }

        let mut next_pos = current_pose;
        next_pos.rotation = Quaternion::from_heading(normalized_heading);
        let world_events = world.set_local_player_runtime_pose(next_pos);

        self.send_autonomous_position_sync(now, world, session, metadata)
            .await?;

        Ok(world_events)
    }

    /// One routine publication decision after physics has committed this tick's movement.
    pub(crate) async fn publish_position_after_simulation(
        &mut self,
        now: Instant,
        world: &WorldState,
        session: &mut Session,
        relative_facing_changed: bool,
    ) -> Result<bool> {
        if relative_facing_changed {
            // ACE has no held turn command for relative yaw. Send its accepted facing now,
            // rather than waiting for positional travel or the ordinary heartbeat.
            return self
                .send_autonomous_position_sync(
                    now,
                    world,
                    session,
                    MovementPacketMetadata::default(),
                )
                .await;
        }
        let Some((pulse, sample)) =
            build_autonomous_position(world, MovementPacketMetadata::default())
        else {
            self.position_publication = PositionPublication::default();
            return Ok(false);
        };
        let Some(reason) = self.position_publication.observe(sample, now) else {
            return Ok(false);
        };
        log::trace!(
            "movement: position publication {reason:?} at {:?}",
            sample.pose
        );
        self.submit_autonomous_position(now, session, pulse, sample)
            .await
    }

    pub(crate) async fn send_autonomous_position_sync(
        &mut self,
        now: Instant,
        world: &WorldState,
        session: &mut Session,
        metadata: MovementPacketMetadata,
    ) -> Result<bool> {
        let Some((pulse, sample)) = build_autonomous_position(world, metadata) else {
            self.position_publication = PositionPublication::default();
            return Ok(false);
        };
        self.submit_autonomous_position(now, session, pulse, sample)
            .await
    }

    /// Commit publication only after the session accepts the matching captured packet.
    async fn submit_autonomous_position(
        &mut self,
        now: Instant,
        session: &mut Session,
        pulse: AutonomousPositionActionData,
        sample: PositionSample,
    ) -> Result<bool> {
        session
            .send_action(GameAction::AutonomousPosition(Box::new(pulse)))
            .await?;
        self.position_publication.record(sample, now);
        Ok(true)
    }

    fn should_send_motion_state_pulse(
        &self,
        state: CharacterDrive,
        motion_style: MotionStyle,
    ) -> bool {
        if self.movement_publication_required || self.published_motion.is_none() {
            return true;
        }

        self.published_motion != Some(PublishedMotion::Drive(published_drive(state, motion_style)))
    }

    /// Movement, authored-command, and stop packets carry the same position/contact contract.
    async fn send_motion_packet(
        &mut self,
        world: &WorldState,
        session: &mut Session,
        raw_motion_state: RawMotionState,
        metadata: MovementPacketMetadata,
        now: Instant,
    ) -> Result<()> {
        let data = MoveToStateActionData {
            raw_motion_state,
            position: world.local_player_runtime_pose().unwrap_or_default(),
            instance_sequence: world.player.instance_sequence,
            server_control_sequence: world.player.server_control_sequence,
            teleport_sequence: world.player.teleport_sequence,
            force_position_sequence: world.player.force_position_sequence,
            contact_long_jump: encode_contact_long_jump(world, metadata),
        };
        let sample = PositionSample::capture(world);
        session
            .send_action(GameAction::MoveToState(Box::new(data)))
            .await?;
        if let Some(sample) = sample {
            self.position_publication.record(sample, now);
        }
        Ok(())
    }

    async fn send_stop_pulse(
        &mut self,
        world: &WorldState,
        session: &mut Session,
        metadata: MovementPacketMetadata,
        now: Instant,
    ) -> Result<()> {
        let raw = raw_motion_state_with_motion_style(
            world,
            RawMotionState::default(),
            metadata.motion_style,
        );
        self.send_motion_packet(world, session, raw, metadata, now)
            .await
    }
}

#[cfg(test)]
mod tests;
