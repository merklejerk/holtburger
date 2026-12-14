//! Operation-specific completion routing over the runtime's single admission owner.

use crate::client::item_use::{ItemUseCompletion, ItemUseFinished};
use crate::client::{
    BUSY_OPERATION_TIMEOUT, ClientRuntime, PendingBusyOperation, PendingOperation,
    RECALL_CHANNEL_TIMEOUT, RECALL_START_CONFIRM_TIMEOUT,
};
use crate::{ActionResultReason, ActionResultSource, BusyOperationKind, BusyOperationResult};
use holtburger_common::properties::WorldObjectExt;
use holtburger_protocol::errors::WeenieError;
use holtburger_protocol::messages::{ChatMessageType, ChatMessageTypeId};
use std::time::Instant;

/// Returns `true` for wire `WeenieError` codes that reject or cancel a channeled recall action.
/// Unrelated errors (such as a portal-touch quest denial from a preceding or concurrent collision)
/// must not prematurely abort `PendingOperation::Recall`.
fn is_recall_weenie_error(error: WeenieError) -> bool {
    matches!(
        error,
        WeenieError::YoureTooBusy
            | WeenieError::YouHaveMovedTooFar
            | WeenieError::YouHaveBeenInPKBattleTooRecently
            | WeenieError::ExitTrainingAcademyToUseCommand
            | WeenieError::OlthoiCanOnlyRecallToLifestone
            | WeenieError::YouMustOwnHouseToUseCommand
            | WeenieError::YouAreNotInAllegiance
            | WeenieError::YourAllegianceDoesNotHaveHometown
            | WeenieError::YourMonarchDoesNotOwnAMansionOrVilla
            | WeenieError::YourMonarchsHouseIsNotAMansionOrVilla
            | WeenieError::YourMonarchHasClosedTheMansion
            | WeenieError::OnlyPKsMayUseCommand
            | WeenieError::OnlyPKLiteMayUseCommand
    )
}

impl ClientRuntime {
    /// Retire local ownership without claiming that the server stopped processing it.
    pub(in crate::client) fn clear_busy_operation(&mut self) {
        self.cancel_queued_spell_cast();
        self.character.lock_use = None;
        if let Some(pending) = self.character.active_busy_operation.take() {
            self.emit_pending_abort(&pending.operation, "Interaction ended".into());
            self.emit_item_use_finished(&pending.operation, ItemUseCompletion::Aborted);
            if matches!(
                pending.operation,
                PendingOperation::Housing(_) | PendingOperation::HousingManagement(_)
            ) {
                self.emit_housing_snapshot();
            }
            self.emit_busy_state_updated();
        }
    }

    pub(in crate::client) fn arm_busy_operation(&mut self, operation: PendingOperation) -> bool {
        if let Some(active) = self.character.active_busy_operation.as_ref() {
            log::debug!(
                "Ignoring busy-tracked {:?} while {:?} is still pending.",
                operation,
                active.operation
            );
            return false;
        }
        let timeout = match operation {
            PendingOperation::Recall { confirmed: false } => RECALL_START_CONFIRM_TIMEOUT,
            PendingOperation::Recall { confirmed: true } => RECALL_CHANNEL_TIMEOUT,
            _ => BUSY_OPERATION_TIMEOUT,
        };
        let deadline = Instant::now() + timeout;
        self.track_lock_use(&operation, deadline);
        self.character.active_busy_operation = Some(PendingBusyOperation {
            operation,
            deadline,
            pending_error: None,
        });
        self.emit_busy_state_updated();
        true
    }

    /// The active operation interprets errors; unrelated feedback retains its ordinary owner.
    pub(in crate::client) fn note_busy_error(
        &mut self,
        error: WeenieError,
        parameter: Option<String>,
    ) {
        // Retail sends informational `WeenieError` codes (such as `ITeleported` right before a
        // portal transition or chat-channel join/leave notices) over the same wire event. They
        // must never poison an active busy operation.
        if error == WeenieError::None || !crate::errors::is_actually_weenie_error(error) {
            return;
        }
        self.reject_housing_access_from_wire(error);
        self.reject_housing_management_from_wire(error);
        if self.reject_housing_from_wire(error, parameter.as_deref()) {
            return;
        }
        if is_recall_weenie_error(error)
            && self
                .character
                .active_busy_operation
                .as_ref()
                .is_some_and(|pending| matches!(pending.operation, PendingOperation::Recall { .. }))
        {
            self.character.active_busy_operation = None;
            self.publish_busy_completion(
                BusyOperationKind::Recall,
                BusyOperationResult::Completed { error, parameter },
            );
            return;
        }
        if let Some(pending) = &mut self.character.active_busy_operation
            && !matches!(
                pending.operation,
                PendingOperation::Housing(_) | PendingOperation::HousingManagement(_)
            )
        {
            pending.pending_error = Some((error, parameter));
        }
    }

    /// Confirms or rejects a pending recall from server chat notices (recalls never send `UseDone`).
    pub(in crate::client) fn observe_recall_server_message(
        &mut self,
        chat_type: ChatMessageTypeId,
        message: &str,
    ) {
        let Some(pending) = self.character.active_busy_operation.as_mut() else {
            return;
        };
        let PendingOperation::Recall { confirmed } = &mut pending.operation else {
            return;
        };
        if chat_type.known() == Some(ChatMessageType::Recall) {
            let matches_player = self
                .world
                .player_entity()
                .map(|entity| entity.name())
                .filter(|name| !name.is_empty())
                .is_none_or(|name| {
                    message
                        .strip_prefix(name)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
                });
            if matches_player {
                *confirmed = true;
                pending.deadline = Instant::now() + RECALL_CHANNEL_TIMEOUT;
            }
            return;
        }
        if message
            .to_ascii_lowercase()
            .contains("has not been attuned")
        {
            self.character.active_busy_operation = None;
            self.publish_busy_completion(
                BusyOperationKind::Recall,
                BusyOperationResult::Failed {
                    message: message.to_owned(),
                },
            );
        }
    }

    /// Completes an active recall cleanly when the server begins the teleport transition.
    pub(in crate::client) fn complete_recall_on_teleport(&mut self) {
        if self
            .character
            .active_busy_operation
            .as_ref()
            .is_some_and(|pending| matches!(pending.operation, PendingOperation::Recall { .. }))
        {
            self.character.active_busy_operation = None;
            self.publish_busy_completion(
                BusyOperationKind::Recall,
                BusyOperationResult::Completed {
                    error: WeenieError::None,
                    parameter: None,
                },
            );
        }
    }

    /// Route before taking ownership, so a continuation or ignored completion retains its lock.
    pub(in crate::client) async fn finish_busy_operation_from_use_done(
        &mut self,
        error: WeenieError,
    ) -> anyhow::Result<()> {
        let error = if crate::errors::is_actually_weenie_error(error) {
            error
        } else {
            WeenieError::None
        };
        if self
            .character
            .active_busy_operation
            .as_ref()
            .is_some_and(|pending| {
                matches!(
                    pending.operation,
                    PendingOperation::Housing(_)
                        | PendingOperation::HousingManagement(_)
                        | PendingOperation::Recall { .. }
                )
            })
        {
            // UseDone may belong to the preceding ordinary Use or an internal recovery Use.
            if error != WeenieError::None {
                self.emit_action_result(
                    ActionResultSource::Wire,
                    ActionResultReason::Weenie(error, None),
                );
            }
            return Ok(());
        }
        if self.finish_vendor_use_done(error).await? {
            if self.character.active_busy_operation.is_none() {
                self.finish_queued_spell_after_use_done(error).await?;
            }
            return Ok(());
        }
        let mut completed_error = None;
        if let Some(pending) = self.character.active_busy_operation.take() {
            let (resolved_error, parameter) = if error == WeenieError::None {
                pending.pending_error.unwrap_or((error, None))
            } else {
                (error, None)
            };
            completed_error = Some(resolved_error);
            // Wrong-key errors carry no target; resolve it before retiring captured use intent.
            if resolved_error == WeenieError::KeyDoesntFitThisLock
                && let PendingOperation::GuardedUse {
                    intent: holtburger_world::item_use::ItemUseIntent::Targeted { target, .. },
                    ..
                } = &pending.operation
            {
                self.emit_lock_feedback(
                    *target,
                    crate::client::lock_feedback::LockFeedbackOutcome::Failed,
                );
            }
            self.emit_item_use_finished(
                &pending.operation,
                ItemUseCompletion::Completed {
                    error: resolved_error,
                    message: crate::errors::format_weenie_error(
                        resolved_error,
                        parameter.as_deref(),
                    ),
                },
            );
            let busy_result = match (resolved_error == WeenieError::None)
                .then(|| self.pending_lock_rejection_message())
                .flatten()
            {
                Some(message) => BusyOperationResult::Failed { message },
                None => BusyOperationResult::Completed {
                    error: resolved_error,
                    parameter,
                },
            };
            self.publish_busy_completion(pending.operation.kind(), busy_result);
            self.complete_lock_use(resolved_error);
        }
        // Server spell failures/aborts send UseDone without a trailing Ready motion update,
        // leaving an admitted Magic* release substate pinned indefinitely.
        self.retire_orphaned_player_cast_gesture();
        if error != WeenieError::None {
            self.emit_action_result(
                ActionResultSource::Wire,
                ActionResultReason::Weenie(error, None),
            );
        }
        if let Some(resolved_error) = completed_error {
            self.finish_queued_spell_after_use_done(resolved_error)
                .await?;
        }
        Ok(())
    }

    async fn finish_queued_spell_after_use_done(
        &mut self,
        error: WeenieError,
    ) -> anyhow::Result<()> {
        if error == WeenieError::YoureTooBusy {
            self.cancel_queued_spell_cast();
            Ok(())
        } else {
            self.drain_queued_spell_cast().await
        }
    }

    fn emit_item_use_finished(&self, operation: &PendingOperation, outcome: ItemUseCompletion) {
        if let PendingOperation::GuardedUse { sequence, .. } = operation {
            let _ =
                self.client_view_event_tx
                    .send(crate::client::ClientViewEvent::ItemUseFinished(
                        ItemUseFinished {
                            sequence: *sequence,
                            outcome,
                        },
                    ));
        }
    }

    /// One publication path for terminal operations; modules publish their own receipts first.
    pub(in crate::client) fn publish_busy_completion(
        &mut self,
        kind: BusyOperationKind,
        result: BusyOperationResult,
    ) {
        if matches!(
            kind,
            BusyOperationKind::HousingPurchase
                | BusyOperationKind::HousingMaintenance
                | BusyOperationKind::HousingManagement
        ) {
            self.emit_housing_snapshot();
        }
        self.emit_busy_state_updated();
        self.emit_busy_operation_finished(kind, result);
    }

    pub(in crate::client) fn emit_pending_abort(
        &mut self,
        operation: &PendingOperation,
        message: String,
    ) {
        match operation {
            PendingOperation::Vendor(execution) => self.emit_vendor_abort(execution, message),
            PendingOperation::Housing(execution) => self.emit_housing_abort(execution, message),
            PendingOperation::HousingManagement(execution) => {
                self.emit_housing_management_abort(execution, message)
            }
            PendingOperation::Use { .. }
            | PendingOperation::UseWithTarget { .. }
            | PendingOperation::GuardedUse { .. }
            | PendingOperation::SpellCast { .. }
            | PendingOperation::Recall { .. } => {}
        }
    }

    pub(in crate::client) fn expire_busy_operation(&mut self, now: Instant) {
        if self
            .character
            .lock_use
            .as_ref()
            .is_some_and(|pending| now >= pending.deadline)
        {
            self.character.lock_use = None;
        }
        if let Some(pending) = self
            .character
            .active_busy_operation
            .take_if(|pending| now >= pending.deadline)
        {
            self.cancel_queued_spell_cast();
            if matches!(pending.operation, PendingOperation::SpellCast { .. }) {
                self.retire_orphaned_player_cast_gesture();
            }
            self.emit_pending_abort(&pending.operation, "Transaction timed out".into());
            self.emit_item_use_finished(&pending.operation, ItemUseCompletion::TimedOut);
            let result = match pending.operation {
                PendingOperation::Recall { confirmed: false } => BusyOperationResult::Failed {
                    message: "recall did not start (server busy or rejected)".into(),
                },
                _ => BusyOperationResult::TimedOut,
            };
            self.publish_busy_completion(pending.operation.kind(), result);
        }
    }

    fn retire_orphaned_player_cast_gesture(&mut self) {
        if self.world.retire_orphaned_player_cast_gesture() {
            self.emit_dynamic_entity_upsert(self.world.player.guid);
        }
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn guarded_receipts_resolve_errors_and_retire_exactly_once() {
        use holtburger_common::Guid;
        use holtburger_world::item_use::ItemUseIntent;
        for terminal in ["completion", "timeout", "abort"] {
            let mut client =
                crate::client::builder::build_test_client(crate::client::ClientState::InWorld);
            let mut events = client.subscribe_client_view_events();
            client.arm_busy_operation(PendingOperation::GuardedUse {
                sequence: 42,
                spell_target: None,
                intent: ItemUseIntent::Targeted {
                    source: Guid(2),
                    target: Guid(3),
                },
            });
            client.note_busy_error(WeenieError::KeyDoesntFitThisLock, None);
            match terminal {
                "completion" => client
                    .finish_busy_operation_from_use_done(WeenieError::None)
                    .await
                    .unwrap(),
                "timeout" => client.expire_busy_operation(Instant::now() + BUSY_OPERATION_TIMEOUT),
                "abort" => client.clear_busy_operation(),
                _ => unreachable!(),
            }
            client
                .finish_busy_operation_from_use_done(WeenieError::None)
                .await
                .unwrap();
            let receipts: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
                .filter_map(|event| {
                    if let crate::client::ClientViewEvent::ItemUseFinished(result) = event {
                        Some(result)
                    } else {
                        None
                    }
                })
                .collect();
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].sequence, 42);
            assert_eq!(
                receipts[0].outcome,
                match terminal {
                    "completion" => ItemUseCompletion::Completed {
                        error: WeenieError::KeyDoesntFitThisLock,
                        message: crate::errors::format_weenie_error(
                            WeenieError::KeyDoesntFitThisLock,
                            None
                        ),
                    },
                    "timeout" => ItemUseCompletion::TimedOut,
                    "abort" => ItemUseCompletion::Aborted,
                    _ => unreachable!(),
                }
            );
            assert!(client.character.active_busy_operation.is_none());
        }
    }

    use super::*;
    use crate::{ClientExitCause, ClientViewEvent};
    use holtburger_common::Guid;

    #[tokio::test]
    async fn spell_target_level_matches_snapshot_and_all_operation_endings() {
        for target in [None, Some(Guid::NULL), Some(Guid(1)), Some(Guid(2))] {
            for ending in ["success", "fizzle", "timeout", "disconnect", "clear"] {
                for operation in [
                    PendingOperation::SpellCast { target },
                    PendingOperation::UseWithTarget {
                        spell_target: target,
                    },
                    PendingOperation::GuardedUse {
                        sequence: 42,
                        intent: holtburger_world::item_use::ItemUseIntent::Targeted {
                            source: Guid(100),
                            target: Guid(2),
                        },
                        spell_target: target,
                    },
                ] {
                    let mut client = crate::client::builder::build_test_client(
                        crate::client::ClientState::InWorld,
                    );
                    client.world.player.guid = Guid(1);
                    let mut events = client.subscribe_client_view_events();
                    assert!(client.arm_busy_operation(operation));
                    let expected = target.filter(|guid| *guid == Guid(2));
                    assert_eq!(client.application_snapshot().spell_cast_target, expected);
                    // A refused overlapping operation cannot replace the retained recipient.
                    assert!(!client.arm_busy_operation(PendingOperation::SpellCast {
                        target: Some(Guid(3))
                    }));
                    assert_eq!(client.application_snapshot().spell_cast_target, expected);
                    match ending {
                        "success" => client
                            .finish_busy_operation_from_use_done(WeenieError::None)
                            .await
                            .unwrap(),
                        "fizzle" => client
                            .finish_busy_operation_from_use_done(WeenieError::YourSpellFizzled)
                            .await
                            .unwrap(),
                        "timeout" => {
                            client.expire_busy_operation(Instant::now() + BUSY_OPERATION_TIMEOUT)
                        }
                        "disconnect" => client.set_exit_cause(ClientExitCause::ServerDisconnect),
                        "clear" => client.clear_busy_operation(),
                        _ => unreachable!(),
                    }
                    assert_eq!(client.application_snapshot().spell_cast_target, None);
                    let targets: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
                        .filter_map(|event| {
                            if let ClientViewEvent::SpellCastTargetUpdated { target } = event {
                                Some(target)
                            } else {
                                None
                            }
                        })
                        .collect();
                    let expected_events = match expected {
                        Some(guid) => vec![Some(guid), None],
                        None => Vec::new(),
                    };
                    assert_eq!(targets, expected_events, "{ending}");
                }
            }
        }
    }

    fn ordinary_operations() -> [PendingOperation; 3] {
        [
            PendingOperation::Use { source: Guid(100) },
            PendingOperation::UseWithTarget { spell_target: None },
            PendingOperation::SpellCast {
                target: Some(Guid(200)),
            },
        ]
    }

    #[tokio::test]
    async fn ordinary_completion_preserves_error_evidence_and_publishes_once() {
        for operation in ordinary_operations() {
            let mut client =
                crate::client::builder::build_test_client(crate::client::ClientState::InWorld);
            let kind = operation.kind();
            client.arm_busy_operation(operation);
            let mut events = client.subscribe_client_view_events();
            client.note_busy_error(WeenieError::FullInventoryLocation, Some("source".into()));
            client
                .finish_busy_operation_from_use_done(WeenieError::None)
                .await
                .unwrap();
            client
                .finish_busy_operation_from_use_done(WeenieError::None)
                .await
                .unwrap();
            let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(
                        event,
                        ClientViewEvent::BusyStateUpdated { busy: None }
                    ))
                    .count(),
                1
            );
            let completions: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    ClientViewEvent::BusyOperationFinished { operation, result } => {
                        Some((*operation, result))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                completions,
                vec![(
                    kind,
                    &BusyOperationResult::Completed {
                        error: WeenieError::FullInventoryLocation,
                        parameter: Some("source".into()),
                    }
                )]
            );
            assert!(client.character.active_busy_operation.is_none());
        }
    }

    #[test]
    fn ordinary_timeout_and_exit_release_admission_once() {
        for operation in ordinary_operations() {
            for exiting in [false, true] {
                let mut client =
                    crate::client::builder::build_test_client(crate::client::ClientState::InWorld);
                let kind = operation.kind();
                client.arm_busy_operation(operation.clone());
                let deadline = client
                    .character
                    .active_busy_operation
                    .as_ref()
                    .unwrap()
                    .deadline;
                let mut events = client.subscribe_client_view_events();
                if exiting {
                    client.set_exit_cause(ClientExitCause::ExplicitDisconnect);
                    client.set_exit_cause(ClientExitCause::ExplicitDisconnect);
                } else {
                    client.expire_busy_operation(deadline);
                    client.expire_busy_operation(deadline);
                }
                let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
                assert!(client.character.active_busy_operation.is_none());
                assert_eq!(
                    events
                        .iter()
                        .filter(|event| matches!(
                            event,
                            ClientViewEvent::BusyStateUpdated { busy: None }
                        ))
                        .count(),
                    1
                );
                let completions: Vec<_> = events
                    .iter()
                    .filter_map(|event| match event {
                        ClientViewEvent::BusyOperationFinished { operation, result } => {
                            Some((*operation, result))
                        }
                        _ => None,
                    })
                    .collect();
                if exiting {
                    assert!(completions.is_empty());
                } else {
                    assert_eq!(completions, vec![(kind, &BusyOperationResult::TimedOut)]);
                }
            }
        }
    }

    #[tokio::test]
    async fn informational_weenie_error_iteleported_does_not_fail_portal_use() {
        let mut client =
            crate::client::builder::build_test_client(crate::client::ClientState::InWorld);
        assert!(client.arm_busy_operation(PendingOperation::Use { source: Guid(100) }));
        let mut events = client.subscribe_client_view_events();

        // Retail sends `WeenieError::ITeleported` immediately before `UseDone(None)` and
        // `PortalSpace`; it is informational and must not poison `PendingOperation::Use`.
        client.note_busy_error(WeenieError::ITeleported, None);
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();

        let completions: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| match event {
                ClientViewEvent::BusyOperationFinished { operation, result } => {
                    Some((operation, result))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            completions,
            vec![(
                BusyOperationKind::Use,
                BusyOperationResult::Completed {
                    error: WeenieError::None,
                    parameter: None,
                }
            )]
        );
    }
}
