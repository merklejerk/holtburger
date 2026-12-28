//! Pure lifecycle owner for one desired targeted-attack engagement.

use crate::client::control::ControlSource;
use crate::client::types::{
    AttackDoneOutcome, ClientAttackProfile, ClientCombatControlState, ClientCombatEngagement,
    ClientCombatRefillEstimate, ClientCombatStatus,
};
use holtburger_common::Guid;
use holtburger_protocol::errors::WeenieError;
use std::time::{Duration, Instant};

const STANDARD_REFILL_DURATION: Duration = Duration::from_secs(1);
/// Maximum consecutive recoverable cancellations without an intervening commence/repeat before
/// retiring to `Idle` so callers observe a clean terminal failure instead of spinning forever.
const MAX_CONSECUTIVE_CANCELS: u8 = 5;

fn cancel_retry_backoff(attempt: u8) -> Duration {
    match attempt {
        1 => Duration::from_millis(250),
        2 => Duration::from_millis(500),
        _ => Duration::from_millis(1_000),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::client) enum CombatControlEffect {
    Attack(ClientCombatEngagement),
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum CombatPhase {
    Idle,
    Charging { ready_at: Instant },
    Waiting { retry_at: Instant },
    Active,
    Retiring { cancel_sent: bool },
}

/// Owns request cardinality separately from presentation feedback and physical readiness.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::client) struct CombatEngagementRuntime {
    /// Command acknowledgement, independent of the retained engagement's target and profile.
    processed_intent_sequence: u64,
    origin: Option<ControlSource>,
    desired: Option<ClientCombatEngagement>,
    sent: Option<ClientCombatEngagement>,
    phase: CombatPhase,
    profile_dirty: bool,
    profile_update_ready: bool,
    refill: Option<ClientCombatRefillEstimate>,
    pending_error: Option<WeenieError>,
    consecutive_cancels: u8,
}

impl Default for CombatEngagementRuntime {
    fn default() -> Self {
        Self {
            processed_intent_sequence: 0,
            origin: None,
            desired: None,
            sent: None,
            phase: CombatPhase::Idle,
            profile_dirty: false,
            profile_update_ready: false,
            refill: None,
            pending_error: None,
            consecutive_cancels: 0,
        }
    }
}

impl CombatEngagementRuntime {
    pub(in crate::client) fn has_sent_sequence(self) -> bool {
        self.sent.is_some()
    }

    /// Server sequence currently owning attack repetition, if one has been sent.
    pub(in crate::client) fn sent_engagement(self) -> Option<ClientCombatEngagement> {
        self.sent
    }

    /// Target GUID of an active (non-retiring) desired missile engagement, if any.
    pub(in crate::client) fn active_missile_target(self) -> Option<Guid> {
        if matches!(self.phase, CombatPhase::Retiring { .. }) {
            return None;
        }
        self.desired.and_then(|engagement| {
            matches!(engagement.profile, ClientAttackProfile::Missile { .. })
                .then_some(engagement.target)
        })
    }

    /// True when an active (non-retiring) desired engagement uses a missile profile.
    pub(in crate::client) fn is_missile_engaged(self) -> bool {
        self.active_missile_target().is_some()
    }

    pub(in crate::client) fn status(self) -> ClientCombatStatus {
        ClientCombatStatus {
            processed_intent_sequence: self.processed_intent_sequence,
            desired: self.desired,
            state: match self.phase {
                CombatPhase::Idle => ClientCombatControlState::Idle,
                CombatPhase::Charging { .. } => ClientCombatControlState::Charging,
                CombatPhase::Waiting { .. } => ClientCombatControlState::WaitingForReadiness,
                CombatPhase::Active => ClientCombatControlState::Active,
                CombatPhase::Retiring { .. } => ClientCombatControlState::Retiring,
            },
            refill: self.refill,
        }
    }

    /// Admit only newer user begin/stop requests, including refusals. Automation requests bypass
    /// the user UI's monotonic Escape-key watermark so both control sources never collide.
    #[must_use]
    pub(in crate::client) fn admit_intent(&mut self, origin: ControlSource, sequence: u64) -> bool {
        if origin == ControlSource::Automation {
            return true;
        }
        if sequence <= self.processed_intent_sequence {
            return false;
        }
        self.processed_intent_sequence = sequence;
        true
    }

    #[cfg(test)]
    pub(in crate::client) fn begin(
        &mut self,
        target: Guid,
        profile: ClientAttackProfile,
        now: Instant,
        refill_duration: Duration,
    ) {
        self.begin_from(ControlSource::User, target, profile, now, refill_duration);
    }

    pub(in crate::client) fn begin_from(
        &mut self,
        origin: ControlSource,
        target: Guid,
        profile: ClientAttackProfile,
        now: Instant,
        refill_duration: Duration,
    ) {
        let desired = ClientCombatEngagement {
            target,
            profile: profile.normalized(),
        };
        let replacing_sent = self.sent.is_some_and(|sent| {
            sent.target != target || sent.profile.combat_mode() != profile.combat_mode()
        });
        self.origin = Some(origin);
        self.desired = Some(desired);
        self.refill = None;
        self.pending_error = None;
        self.consecutive_cancels = 0;

        if replacing_sent {
            self.profile_dirty = false;
            self.profile_update_ready = false;
            self.phase = CombatPhase::Retiring { cancel_sent: false };
            return;
        }
        if self.sent.is_some() {
            // If a prior stop() is still awaiting the server's cancel AttackDone for the same
            // target, stay in Retiring with `desired` re-armed so attack_done transitions straight
            // to an immediate restart instead of dropping the new engagement.
            self.profile_dirty = self.sent != Some(desired);
            self.profile_update_ready = false;
            return;
        }

        self.profile_dirty = false;
        self.profile_update_ready = false;
        let charge = refill_duration.mul_f32(desired.profile.initial_charge_fraction());
        self.refill = Some(ClientCombatRefillEstimate {
            started_at: now,
            duration: charge,
        });
        self.phase = CombatPhase::Charging {
            ready_at: now + charge,
        };
    }

    pub(in crate::client) fn update_profile(&mut self, profile: ClientAttackProfile) {
        let Some(mut desired) = self.desired else {
            return;
        };
        let profile = profile.normalized();
        if desired.profile.combat_mode() != profile.combat_mode() && self.sent.is_some() {
            desired.profile = profile;
            self.desired = Some(desired);
            self.profile_dirty = false;
            self.profile_update_ready = false;
            self.refill = None;
            self.phase = CombatPhase::Retiring { cancel_sent: false };
            return;
        }
        desired.profile = profile;
        self.desired = Some(desired);
        self.profile_dirty = self.sent.is_some_and(|sent| sent != desired);
        self.profile_update_ready = false;
    }

    pub(in crate::client) fn stop(&mut self) {
        self.origin = None;
        self.desired = None;
        self.profile_dirty = false;
        self.profile_update_ready = false;
        self.refill = None;
        self.pending_error = None;
        self.consecutive_cancels = 0;
        self.phase = if self.sent.is_some() {
            CombatPhase::Retiring { cancel_sent: false }
        } else {
            CombatPhase::Idle
        };
    }

    /// Retires only engagements owned by `ControlSource::Automation`.
    pub(in crate::client) fn stop_if_automation(&mut self) -> bool {
        if self.origin == Some(ControlSource::Automation) {
            self.stop();
            true
        } else {
            false
        }
    }

    pub(in crate::client) fn reset(&mut self) {
        // Retiring an engagement is not a new command. Preserve the receipt so an idle
        // update can still retire the lease that owned the latest processed begin.
        *self = Self {
            processed_intent_sequence: self.processed_intent_sequence,
            ..Self::default()
        };
    }

    pub(in crate::client) fn next_effect(
        &mut self,
        now: Instant,
        ready: bool,
    ) -> Option<CombatControlEffect> {
        match self.phase {
            CombatPhase::Idle => None,
            CombatPhase::Charging { ready_at } => {
                if now < ready_at {
                    return None;
                }
                if !ready {
                    self.phase = CombatPhase::Waiting { retry_at: now };
                    return None;
                }
                self.issue_desired_attack()
            }
            CombatPhase::Waiting { retry_at } => {
                if ready && now >= retry_at {
                    self.issue_desired_attack()
                } else {
                    None
                }
            }
            CombatPhase::Active if self.profile_update_ready && ready => {
                self.issue_desired_attack()
            }
            CombatPhase::Active => None,
            CombatPhase::Retiring { cancel_sent } => {
                self.phase = CombatPhase::Retiring { cancel_sent: true };
                (!cancel_sent).then_some(CombatControlEffect::Cancel)
            }
        }
    }

    fn issue_desired_attack(&mut self) -> Option<CombatControlEffect> {
        let desired = self.desired?;
        self.sent = Some(desired);
        self.phase = CombatPhase::Active;
        self.profile_dirty = false;
        self.profile_update_ready = false;
        self.refill = None;
        Some(CombatControlEffect::Attack(desired))
    }

    pub(in crate::client) fn attack_commenced(&mut self) {
        if self.sent.is_some() && !matches!(self.phase, CombatPhase::Retiring { .. }) {
            self.consecutive_cancels = 0;
            self.phase = CombatPhase::Active;
        }
    }

    pub(in crate::client) fn note_weenie_error(&mut self, error: WeenieError) {
        if self.sent.is_some()
            && matches!(
                error,
                WeenieError::YouChargedTooFar
                    | WeenieError::MissileOutOfRange
                    | WeenieError::ObjectGone
                    | WeenieError::NoObject
                    | WeenieError::YoureTooBusy
                    | WeenieError::YouCantDoThatWhileInTheAir
            )
        {
            self.pending_error = Some(error);
        }
    }

    pub(in crate::client) fn attack_done(
        &mut self,
        wire_error: WeenieError,
        target_available: bool,
        now: Instant,
    ) -> AttackDoneOutcome {
        let pending = self.pending_error.take();
        // Stray `AttackDone` arriving when no attack sequence is in-flight on the server (e.g.
        // while `Charging` a new target) must never clobber the active phase or refill timer.
        if self.sent.is_none() {
            return if wire_error == WeenieError::None {
                AttackDoneOutcome::RepeatReady
            } else {
                AttackDoneOutcome::SequenceEnded
            };
        }
        if wire_error == WeenieError::None {
            self.consecutive_cancels = 0;
            if matches!(self.phase, CombatPhase::Active) {
                self.refill = Some(ClientCombatRefillEstimate {
                    started_at: now,
                    duration: STANDARD_REFILL_DURATION,
                });
                self.profile_update_ready = self.profile_dirty;
            }
            return AttackDoneOutcome::RepeatReady;
        }

        let error = pending.unwrap_or(wire_error);
        let was_retiring = matches!(self.phase, CombatPhase::Retiring { .. });
        self.sent = None;
        self.refill = None;
        self.profile_dirty = false;
        self.profile_update_ready = false;

        // The server sends `ActionCancelled` when retiring an attack sequence, when a target dies
        // mid-cycle, or when no engagement is desired. Classify expected sequence terminations as
        // clean `SequenceEnded` instead of failures.
        if was_retiring || self.desired.is_none() || !target_available {
            self.consecutive_cancels = 0;
            if self.desired.is_some() && target_available {
                self.phase = CombatPhase::Waiting { retry_at: now };
            } else {
                self.desired = None;
                self.phase = CombatPhase::Idle;
            }
            return AttackDoneOutcome::SequenceEnded;
        }

        let recoverable = matches!(
            error,
            WeenieError::ActionCancelled
                | WeenieError::YouChargedTooFar
                | WeenieError::YoureTooBusy
                | WeenieError::YouCantDoThatWhileInTheAir
        );
        if recoverable && self.consecutive_cancels < MAX_CONSECUTIVE_CANCELS {
            self.consecutive_cancels += 1;
            let backoff = cancel_retry_backoff(self.consecutive_cancels);
            self.phase = CombatPhase::Waiting {
                retry_at: now + backoff,
            };
            return AttackDoneOutcome::Interrupted { error };
        }

        self.desired = None;
        self.consecutive_cancels = 0;
        self.phase = CombatPhase::Idle;
        AttackDoneOutcome::Failed { error }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_protocol::messages::combat::AttackHeight;

    fn melee(power: f32) -> ClientAttackProfile {
        ClientAttackProfile::Melee {
            height: AttackHeight::Medium,
            power,
        }
    }

    #[test]
    fn repeat_completion_does_not_emit_a_cadence_request() {
        let start = Instant::now();
        let mut runtime = CombatEngagementRuntime::default();
        runtime.begin(Guid(2), melee(0.5), start, STANDARD_REFILL_DURATION);
        assert_eq!(runtime.next_effect(start, true), None);
        assert!(matches!(
            runtime.next_effect(start + Duration::from_millis(500), true),
            Some(CombatControlEffect::Attack(_))
        ));

        assert_eq!(
            runtime.attack_done(WeenieError::None, true, start + Duration::from_secs(1)),
            AttackDoneOutcome::RepeatReady
        );
        assert_eq!(
            runtime.next_effect(start + Duration::from_secs(2), true),
            None
        );
    }

    #[test]
    fn control_update_is_coalesced_to_one_completion_edge() {
        let start = Instant::now();
        let mut runtime = CombatEngagementRuntime::default();
        runtime.begin(Guid(2), melee(0.0), start, STANDARD_REFILL_DURATION);
        runtime.next_effect(start, true).unwrap();
        runtime.update_profile(melee(0.2));
        runtime.update_profile(melee(0.8));
        assert_eq!(runtime.next_effect(start, true), None);
        assert_eq!(
            runtime.attack_done(WeenieError::None, true, start),
            AttackDoneOutcome::RepeatReady
        );
        let Some(CombatControlEffect::Attack(update)) = runtime.next_effect(start, true) else {
            panic!("completion should release the latest controls");
        };
        assert_eq!(update.profile, melee(0.8));
        assert_eq!(runtime.next_effect(start, true), None);
    }

    #[test]
    fn control_update_waits_for_request_readiness_without_retiring_the_sequence() {
        let start = Instant::now();
        let mut runtime = CombatEngagementRuntime::default();
        runtime.begin(Guid(2), melee(0.0), start, STANDARD_REFILL_DURATION);
        runtime.next_effect(start, true).unwrap();
        runtime.update_profile(melee(0.8));
        assert_eq!(
            runtime.attack_done(WeenieError::None, true, start),
            AttackDoneOutcome::RepeatReady
        );

        assert_eq!(runtime.next_effect(start, false), None);
        assert!(runtime.has_sent_sequence());
        assert_eq!(runtime.status().state, ClientCombatControlState::Active);
        let Some(CombatControlEffect::Attack(update)) = runtime.next_effect(start, true) else {
            panic!("request readiness should release the pending control update");
        };
        assert_eq!(update.profile, melee(0.8));
    }

    #[test]
    fn stop_cancels_once_and_late_feedback_cannot_rearm() {
        let start = Instant::now();
        let mut runtime = CombatEngagementRuntime::default();
        runtime.begin(Guid(2), melee(0.0), start, STANDARD_REFILL_DURATION);
        runtime.next_effect(start, true).unwrap();
        runtime.stop();
        assert_eq!(
            runtime.next_effect(start, true),
            Some(CombatControlEffect::Cancel)
        );
        assert_eq!(runtime.next_effect(start, true), None);
        assert_eq!(
            runtime.attack_done(WeenieError::ActionCancelled, true, start),
            AttackDoneOutcome::SequenceEnded
        );
        assert_eq!(runtime.status(), ClientCombatStatus::default());
    }

    #[test]
    fn recoverable_cancel_retries_after_bounded_backoff_even_when_already_ready() {
        let start = Instant::now();
        let mut runtime = CombatEngagementRuntime::default();
        runtime.begin(Guid(2), melee(0.0), start, STANDARD_REFILL_DURATION);
        runtime.next_effect(start, true).unwrap();
        assert_eq!(
            runtime.attack_done(WeenieError::ActionCancelled, true, start),
            AttackDoneOutcome::Interrupted {
                error: WeenieError::ActionCancelled
            }
        );
        assert_eq!(runtime.next_effect(start, true), None);
        assert_eq!(
            runtime.next_effect(start + Duration::from_millis(249), true),
            None
        );
        assert!(matches!(
            runtime.next_effect(start + Duration::from_millis(250), true),
            Some(CombatControlEffect::Attack(_))
        ));
    }

    #[test]
    fn repeated_cancels_without_commence_retire_cleanly_to_idle() {
        let mut now = Instant::now();
        let mut runtime = CombatEngagementRuntime::default();
        runtime.begin(Guid(2), melee(0.0), now, STANDARD_REFILL_DURATION);
        runtime.next_effect(now, true).unwrap();

        for attempt in 1..=MAX_CONSECUTIVE_CANCELS {
            runtime.note_weenie_error(WeenieError::YoureTooBusy);
            assert_eq!(
                runtime.attack_done(WeenieError::ActionCancelled, true, now),
                AttackDoneOutcome::Interrupted {
                    error: WeenieError::YoureTooBusy
                }
            );
            now += cancel_retry_backoff(attempt);
            assert!(matches!(
                runtime.next_effect(now, true),
                Some(CombatControlEffect::Attack(_))
            ));
        }

        runtime.note_weenie_error(WeenieError::YoureTooBusy);
        assert_eq!(
            runtime.attack_done(WeenieError::ActionCancelled, true, now),
            AttackDoneOutcome::Failed {
                error: WeenieError::YoureTooBusy
            }
        );
        assert_eq!(runtime.status().state, ClientCombatControlState::Idle);
        assert_eq!(runtime.status().desired, None);
    }

    #[test]
    fn stop_then_begin_same_target_while_retiring_rearms_cleanly_on_cancel_ack() {
        let start = Instant::now();
        let mut runtime = CombatEngagementRuntime::default();
        runtime.begin(Guid(2), melee(0.0), start, STANDARD_REFILL_DURATION);
        runtime.next_effect(start, true).unwrap();
        runtime.stop();
        assert_eq!(
            runtime.next_effect(start, true),
            Some(CombatControlEffect::Cancel)
        );
        runtime.begin(Guid(2), melee(0.0), start, STANDARD_REFILL_DURATION);
        assert_eq!(
            runtime.attack_done(WeenieError::ActionCancelled, true, start),
            AttackDoneOutcome::SequenceEnded
        );
        assert!(matches!(
            runtime.next_effect(start, true),
            Some(CombatControlEffect::Attack(e)) if e.target == Guid(2)
        ));
    }

    #[test]
    fn target_death_cancel_terminates_as_clean_sequence_ended() {
        let start = Instant::now();
        let mut runtime = CombatEngagementRuntime::default();
        runtime.begin(Guid(2), melee(0.0), start, STANDARD_REFILL_DURATION);
        runtime.next_effect(start, true).unwrap();
        assert_eq!(
            runtime.attack_done(WeenieError::ActionCancelled, false, start),
            AttackDoneOutcome::SequenceEnded
        );
        assert_eq!(runtime.status().state, ClientCombatControlState::Idle);
        assert_eq!(runtime.status().desired, None);
    }

    #[test]
    fn active_sequence_remains_server_owned_until_cancellation_feedback() {
        let start = Instant::now();
        let mut runtime = CombatEngagementRuntime::default();
        runtime.begin(Guid(2), melee(0.0), start, STANDARD_REFILL_DURATION);
        runtime.next_effect(start, true).unwrap();

        assert_eq!(runtime.next_effect(start, false), None);
        assert!(runtime.has_sent_sequence());
        assert_eq!(runtime.status().state, ClientCombatControlState::Active);
        assert_eq!(
            runtime.status().desired.map(|engagement| engagement.target),
            Some(Guid(2))
        );

        assert_eq!(
            runtime.attack_done(WeenieError::ActionCancelled, true, start),
            AttackDoneOutcome::Interrupted {
                error: WeenieError::ActionCancelled
            }
        );
        assert!(!runtime.has_sent_sequence());
        assert_eq!(
            runtime.next_effect(start + Duration::from_millis(250), false),
            None
        );
        assert!(matches!(
            runtime.next_effect(start + Duration::from_millis(250), true),
            Some(CombatControlEffect::Attack(_))
        ));
    }

    #[test]
    fn elapsed_charge_reports_waiting_until_attack_is_ready() {
        let start = Instant::now();
        let mut runtime = CombatEngagementRuntime::default();
        runtime.begin(Guid(2), melee(0.5), start, STANDARD_REFILL_DURATION);

        assert_eq!(
            runtime.next_effect(start + Duration::from_millis(500), false),
            None
        );
        assert_eq!(
            runtime.status().state,
            ClientCombatControlState::WaitingForReadiness
        );
        assert!(matches!(
            runtime.next_effect(start + Duration::from_millis(501), true),
            Some(CombatControlEffect::Attack(_))
        ));
    }

    #[test]
    fn unrelated_weenie_error_does_not_corrupt_successful_attack_done_and_stray_does_not_clobber_charging()
     {
        let start = Instant::now();
        let mut runtime = CombatEngagementRuntime::default();
        runtime.begin(Guid(2), melee(0.0), start, STANDARD_REFILL_DURATION);
        runtime.next_effect(start, true).unwrap();

        // An unrelated transient error arriving before a successful AttackDone(None) must not
        // poison the healthy swing.
        runtime.note_weenie_error(WeenieError::YoureTooBusy);
        assert_eq!(
            runtime.attack_done(WeenieError::None, true, start),
            AttackDoneOutcome::RepeatReady
        );
        assert!(runtime.has_sent_sequence());
        assert_eq!(runtime.status().state, ClientCombatControlState::Active);

        // Stray AttackDone arriving while Charging a new target (sent == None) must leave Charging intact.
        let mut fresh = CombatEngagementRuntime::default();
        fresh.begin(Guid(3), melee(0.5), start, STANDARD_REFILL_DURATION);
        assert_eq!(fresh.status().state, ClientCombatControlState::Charging);
        assert_eq!(
            fresh.attack_done(WeenieError::ActionCancelled, true, start),
            AttackDoneOutcome::SequenceEnded
        );
        assert_eq!(fresh.status().state, ClientCombatControlState::Charging);
        assert_eq!(fresh.status().desired.map(|d| d.target), Some(Guid(3)));
    }

    #[test]
    fn active_missile_target_clears_when_retiring() {
        let start = Instant::now();
        let mut runtime = CombatEngagementRuntime::default();
        runtime.begin(
            Guid(9),
            ClientAttackProfile::Missile {
                height: AttackHeight::Medium,
                accuracy: 0.5,
            },
            start,
            STANDARD_REFILL_DURATION,
        );
        runtime.next_effect(start + Duration::from_millis(500), true);
        assert_eq!(runtime.active_missile_target(), Some(Guid(9)));
        assert!(runtime.is_missile_engaged());

        runtime.stop();
        assert_eq!(runtime.active_missile_target(), None);
        assert!(!runtime.is_missile_engaged());
    }
}
