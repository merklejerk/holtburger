//! Remote command progress and its frame belong to the same owner as authored playback.

use super::{BodyMotionRuntime, MotionRuntimeRegistry};
use crate::entity::{EntityMotionAction, EntityMotionDirective, EntityMotionSnapshot};
use crate::motion::{
    CharacterMotionPresentation, MotionContact, MotionOrder, SequenceTick,
    ServerDirectedMotionResolution, ServerDirectedMotionState, ServerDirectedTarget,
    begin_server_directed_motion, resolve_server_directed_motion,
};
use crate::spatial::{AuthoritativePoseEffect, integrate_angular_velocity};
use holtburger_common::position::WorldPosition;
use holtburger_common::{Guid, Quaternion, RigidTransform, Vector3};
use holtburger_content::MotionSequenceTable;

/// Source facts sampled once by the world before the remote command is interpreted.
pub(crate) struct RemoteMotionInput {
    /// Current admitted wire command snapshot.
    pub snapshot: EntityMotionSnapshot,
    /// Actual position; rotation seeds command frames and refreshes body-following sources.
    pub pose: WorldPosition,
    /// Physical contact and world-resolved animation eligibility.
    pub contact: MotionContact,
    /// Current target lookup, with absence retaining retail's admission/failure rules.
    pub target: Option<ServerDirectedTarget>,
    /// Supported character commands retain their ordinary source frame.
    pub frame_policy: RemoteFramePolicy,
    /// Nominal angular velocity, independent of collision-clipped actual continuation.
    pub omega: Vector3,
}

/// Only simulated character commands need an orientation independent of the actual body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteFramePolicy {
    /// Fixed, passive, free-flight, and pose-only sources retain their prior body-frame reduction.
    Body,
    /// Character source turns persist independently of collision-clipped body orientation.
    Command,
}

/// One remote source contribution, including command orientation during motionless playback.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RemoteMotionSample {
    /// An installed moving sequence supplies its offset, including stationary individual samples.
    pub offset: Option<RigidTransform>,
    /// Source orientation at interval start, sampled alongside this exact offset.
    pub rotation: Quaternion,
}

/// Active remote directive reducer state tracked while remote playback owns the body.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ActiveRemoteDirective {
    /// Wire admission identity for the currently executing directive.
    directive: EntityMotionDirective,
    /// Pure-reducer successor for the next movement sample.
    state: ServerDirectedMotionState,
}

/// Durable terminal tombstone for a completed, failed, or locally superseded wire directive.
///
/// Stored independently of `RemoteMotionState` so local/manual playback clearing the transient
/// remote sample cannot erase the tombstone and resurrect a stale directive on a later tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct RetiredRemoteDirective {
    /// Wire admission identity retained after completion, failure, or local takeover.
    directive: EntityMotionDirective,
    /// Return order before support presentation; failures and local takeovers stop locomotion.
    order: MotionOrder,
}

/// Entity-owned remote sample and active directive state, preserved across content rebinding.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct RemoteMotionState {
    /// Next source orientation; character commands advance it independently of body corrections.
    rotation: Quaternion,
    /// Active remote directive reducer state, when a wire directive is still executing.
    directive: Option<ActiveRemoteDirective>,
    /// The completed sample's starting frame, consumed after the source orientation advances.
    sample: RemoteMotionSample,
    /// Angular source for the current admitted sample, supplied alongside its body facts.
    omega: Vector3,
}

impl RemoteMotionState {
    fn new(rotation: Quaternion) -> Self {
        Self {
            rotation,
            directive: None,
            sample: RemoteMotionSample {
                offset: None,
                rotation,
            },
            omega: Vector3::zero(),
        }
    }

    pub fn sample(&mut self, offset: RigidTransform, contributes_motion: bool, quantum: f32) {
        self.sample = RemoteMotionSample {
            offset: contributes_motion.then_some(offset),
            rotation: self.rotation,
        };
        self.rotation = integrate_angular_velocity(
            self.rotation.multiply(&offset.rotation),
            self.omega,
            quantum,
        );
    }

    fn order(
        &mut self,
        guid: Guid,
        input: RemoteMotionInput,
        sticky: &mut super::StickyMotion,
        retired: &mut Option<RetiredRemoteDirective>,
    ) -> MotionOrder {
        self.omega = input.omega;
        if input.frame_policy == RemoteFramePolicy::Body {
            self.rotation = input.pose.rotation;
        }
        let pose = WorldPosition {
            rotation: self.rotation,
            ..input.pose
        };
        let steady = MotionOrder::from_snapshot(input.snapshot);
        let terminal = steady.with_character_presentation(
            input
                .contact
                .presentation(CharacterMotionPresentation::Grounded),
        );
        let Some(directive) = input.snapshot.directive else {
            self.directive = None;
            *retired = None;
            return terminal;
        };
        if let Some(tombstone) = *retired
            && tombstone.directive == directive
        {
            self.directive = None;
            return tombstone.order.with_character_presentation(
                input
                    .contact
                    .presentation(CharacterMotionPresentation::Grounded),
            );
        }
        *retired = None;
        let state = match self.directive {
            Some(active) if active.directive == directive => active.state,
            _ => begin_server_directed_motion(directive, pose, input.target),
        };
        match resolve_server_directed_motion(
            state,
            steady,
            pose,
            crate::motion::DirectedMotionSupport::Physical(input.contact),
            input.target,
        ) {
            ServerDirectedMotionResolution::Active(step) => {
                self.directive = Some(ActiveRemoteDirective {
                    directive,
                    state: step.state,
                });
                step.order
            }
            ServerDirectedMotionResolution::Complete { sticky_target } => {
                if let Some(target) = sticky_target {
                    sticky.admit(Some(target), std::time::Instant::now());
                }
                self.directive = None;
                *retired = Some(RetiredRemoteDirective {
                    directive,
                    order: steady,
                });
                terminal
            }
            ServerDirectedMotionResolution::Failed(failure) => {
                log::log!(
                    failure.log_level(),
                    "entity 0x{guid:08X} server-directed motion failed: {failure:?}"
                );
                let stopped = MotionOrder {
                    style: steady.style,
                    ..MotionOrder::default()
                };
                self.directive = None;
                *retired = Some(RetiredRemoteDirective {
                    directive,
                    order: stopped,
                });
                stopped.with_character_presentation(
                    input
                        .contact
                        .presentation(CharacterMotionPresentation::Grounded),
                )
            }
        }
    }
}

impl MotionRuntimeRegistry {
    /// Transfers a locally resolved terminal directive to ordinary world playback.
    /// The wire snapshot stays authoritative; its unchanged directive cannot acquire playback again.
    /// Returns false when the body has no playback runtime to receive the handoff.
    pub fn retain_terminal_directive(
        &mut self,
        guid: Guid,
        directive: EntityMotionDirective,
        order: MotionOrder,
    ) -> bool {
        self.mutate_body(guid, |runtime| {
            if let Some(remote) = &mut runtime.remote_motion {
                remote.directive = None;
            }
            runtime.retired_directive = Some(RetiredRemoteDirective { directive, order });
        })
        .is_some()
    }

    /// Marks a wire directive as retired after local movement takeover, initializing the runtime if
    /// needed and returning ordinary locomotion playback to `order` without disturbing gestures.
    pub(crate) fn retire_superseded_directive(
        &mut self,
        table: &MotionSequenceTable,
        guid: Guid,
        directive: EntityMotionDirective,
        order: MotionOrder,
    ) {
        self.upsert_body(table, guid, |runtime| {
            runtime.bind_table(table);
            if let Some(remote) = &mut runtime.remote_motion {
                remote.directive = None;
            }
            runtime.retired_directive = Some(RetiredRemoteDirective { directive, order });
            let ordinary_is_locomotion_only = runtime.ordinary_is_locomotion
                && runtime.active_action.is_none()
                && runtime.action_queue.is_empty()
                && runtime.pending_override.is_none();
            if ordinary_is_locomotion_only {
                runtime.accept_order(table, order);
                runtime.sequence.remove_transition_prefix();
            }
        });
    }

    /// Applies one accepted packet in order, before any later packet or positive-duration tick.
    pub(crate) fn accept_remote(
        &mut self,
        table: &MotionSequenceTable,
        guid: Guid,
        input: RemoteMotionInput,
        actions: impl IntoIterator<Item = EntityMotionAction>,
        sticky_target: Option<Guid>,
    ) {
        let actions: Vec<_> = actions.into_iter().collect();
        self.upsert_body(table, guid, |runtime| {
            runtime.bind_table(table);
            runtime.local_command_owned = false;
            let incoming_gesture_actions = !actions.is_empty()
                && actions
                    .iter()
                    .all(|action| action.command.is_movement_override_action());
            let order = runtime.remote_order(table, guid, input, incoming_gesture_actions);
            let previous_resolution = runtime.ordinary_resolution;
            runtime.accept_order(table, order);
            for action in actions {
                if runtime.enqueue_action(action) == super::MotionActionEnqueueOutcome::Overflow {
                    log::warn!(
                        "body 0x{guid:08X} rejected action 0x{:08X}: retail six-action queue is full",
                        action.command.raw()
                    );
                }
            }
            // Packet admission updates ordinary playback without taking ownership of displacement.
            // The local controller decides whether this is a gesture or an actual source takeover;
            // retaining manual playback here preserves its cursor across windup/release packets.
            runtime.advance_authored(table, order, 0.0);
            runtime.report_selection(
                table,
                guid,
                previous_resolution,
                runtime.ordinary_resolution,
            );
            // Retail move_to_interpreted_state applies motion before re-establishing packet sticky.
            runtime
                .sticky
                .admit(sticky_target, std::time::Instant::now());
        });
    }

    /// Interpret and advance remote intent through the same playback owner as local commands.
    pub(crate) fn drive_remote(
        &mut self,
        table: &MotionSequenceTable,
        guid: Guid,
        input: RemoteMotionInput,
        quantum: f32,
    ) -> &SequenceTick {
        self.upsert_body(table, guid, |runtime| {
            runtime.bind_table(table);
            if runtime.local_command_owned {
                runtime.advance_local_command(table, quantum);
            } else {
                let order = runtime.remote_order(table, guid, input, false);
                runtime.drive_for_guid(table, guid, order, quantum);
            }
        });
        &self
            .bodies
            .get(&guid)
            .expect("upserted remote runtime disappeared")
            .tick
    }

    /// Authority updates source heading once when the event is admitted, independently of the
    /// physical body's pending correction. A rejected physical transaction cannot replay it here.
    pub(crate) fn apply_remote_pose_effect(&mut self, guid: Guid, effect: AuthoritativePoseEffect) {
        self.mutate_body(guid, |runtime| match effect {
            AuthoritativePoseEffect::Initialize { .. } | AuthoritativePoseEffect::Reset { .. } => {
                runtime.remote_motion = None;
                runtime.retired_directive = None;
                runtime.sticky = super::StickyMotion::default();
            }
            AuthoritativePoseEffect::Interpolate {
                pose,
                keep_heading: false,
                ..
            }
            | AuthoritativePoseEffect::Snap { pose } => {
                runtime
                    .remote_motion
                    .get_or_insert_with(|| RemoteMotionState::new(pose.rotation))
                    .rotation = pose.rotation;
            }
            AuthoritativePoseEffect::Observe { .. }
            | AuthoritativePoseEffect::Interpolate {
                keep_heading: true, ..
            } => {}
        });
    }
}

impl BodyMotionRuntime {
    /// Resolve physical remote intent while retaining eligible gestures on ordinary playback.
    /// Incoming gesture actions matter before packet admission has populated the action queue.
    fn remote_order(
        &mut self,
        table: &MotionSequenceTable,
        guid: Guid,
        input: RemoteMotionInput,
        incoming_gesture_actions: bool,
    ) -> MotionOrder {
        let unsupported = input
            .contact
            .presentation(CharacterMotionPresentation::Grounded)
            == CharacterMotionPresentation::Falling;
        let snapshot = input.snapshot;
        let commanded = MotionOrder::from_snapshot(snapshot);
        let remote = self
            .remote_motion
            .get_or_insert_with(|| RemoteMotionState::new(input.pose.rotation));
        let resolved = remote.order(guid, input, &mut self.sticky, &mut self.retired_directive);
        if snapshot.directive.is_some() {
            return resolved;
        }
        // RETAIL DIVERGENCE: support replaces ordinary commands with Falling in retail.
        // Retaining accepted gestures permits remote airborne composition; reverting this
        // erases gestures at admission or next tick. Scope is the explicit movement-compatible gesture
        // allowlist and 22 humanoid CharGen layouts.
        // Physical support still selects the lower-body pose.
        let style = commanded.style.unwrap_or(self.state.style);
        // Eligibility is based on executable content, not just a recognized command number.
        // An unsupported gesture must not discard the observer's current takeoff transition.
        let gesture_command = commanded.forward.is_some_and(|(command, _)| {
            command.movement_override_gesture().is_some()
                && table.cycle(style.raw(), command.raw()).is_some()
        });
        let gesture_return = commanded.forward.is_none_or(|(command, _)| {
            command == super::MotionCommand::READY
                || table.is_default_cycle(style.raw(), command.raw())
        });
        let ongoing_gesture = self.has_layerable_gesture(table);
        let incoming_stance_change = commanded
            .style
            .is_some_and(|next| self.models_other_style(table, next))
            && self.permits_stance_transition_from_current_state();
        let stance_locomotion_follow_up = matches!(
            self.pending_override,
            Some(super::PendingMotionOverride::StanceTransition)
        ) && commanded
            .forward
            .is_some_and(|(command, _)| command.is_locomotion_command());
        let preserve_gesture = self.gesture_actions_allow_locomotion()
            && (gesture_command
                || stance_locomotion_follow_up
                || (gesture_return
                    && (incoming_gesture_actions || ongoing_gesture || incoming_stance_change)));
        if self.has_manual_locomotion() || preserve_gesture {
            // A gesture received during takeoff must not sit behind the old locomotion entry.
            // Existing gesture entries and queued gesture actions retain their clocks and hooks.
            if unsupported && preserve_gesture && !ongoing_gesture {
                self.sequence.remove_transition_prefix();
            }
            if unsupported && stance_locomotion_follow_up && !self.has_manual_locomotion() {
                MotionOrder {
                    style: commanded.style,
                    ..MotionOrder::default()
                }
            } else {
                commanded
            }
        } else {
            resolved
        }
    }

    pub(super) fn retain_sticky_heading(&mut self, heading: f32) {
        if let Some(remote) = &mut self.remote_motion {
            remote.rotation = Quaternion::from_heading(heading);
        }
    }

    /// The last interpreted remote interval; observed animation cannot change this source sample.
    pub fn remote_motion_sample(&self) -> Option<RemoteMotionSample> {
        self.remote_motion.map(|remote| remote.sample)
    }
}
