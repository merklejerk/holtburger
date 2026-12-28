use crate::client::control::{
    ClientCommandEnvelope, CommandAdmission, CommandRejection, ControlSource,
};
use crate::client::inventory::component_targets::ComponentTargetUpdate;
use crate::client::progression::{
    ClientProgressionEvaluation, ClientProgressionFeedback, ClientProgressionQuote,
    ClientProgressionRejection,
};
use crate::client::steering::LocalNavigationOutcome;
use crate::client::types::{
    ActionResultReason, ActionResultSource, CharacterManagementOperation, ChatTellTarget,
    ClientCommand, ClientExitCause, ClientViewEvent,
};
use crate::client::{ClientRuntime, ClientState};
use crate::motion_command_for_soul_emote_pose;
use anyhow::{Result, anyhow, ensure};
use holtburger_common::CharacterOption;
use holtburger_common::Guid;
use holtburger_protocol::messages::game_action::*;
use holtburger_protocol::messages::game_message::GameMessage;
use holtburger_protocol::messages::*;
use holtburger_world::progression::{ProgressionIntent, StatTarget};
use std::time::Instant;

fn render_soul_emote_text(text: &str) -> String {
    text.replace("%p", "their")
}

/// Raw mutations admitted by the runtime's inventory gate. Controllers reuse this
/// classification; guarded workflows retain their own typed receipt/admission handlers.
pub(in crate::client) fn inventory_command_requires_guard(command: &ClientCommand) -> bool {
    // Casting consumes components and competes with equipment stance transitions, so it shares
    // ordinary inventory admission.
    matches!(
        command,
        ClientCommand::Use { .. }
            | ClientCommand::UseWithTarget { .. }
            | ClientCommand::SalvageItemsWith { .. }
            | ClientCommand::VendorTrade(_)
            | ClientCommand::Trade(
                crate::client::trade::TradeRequest::Open { .. }
                    | crate::client::trade::TradeRequest::Accept { .. }
                    | crate::client::trade::TradeRequest::Add { .. }
            )
            | ClientCommand::CastSpell { .. }
    )
}

impl ClientRuntime {
    fn resolve_legacy_channel(
        kind: crate::client::types::ChatChannelDestination,
    ) -> Option<ChatChannel> {
        match kind {
            crate::client::types::ChatChannelDestination::Fellowship => Some(ChatChannel::Fellow),
            crate::client::types::ChatChannelDestination::AllegianceBroadcast => {
                Some(ChatChannel::AllegianceBroadcast)
            }
            crate::client::types::ChatChannelDestination::Vassals => Some(ChatChannel::Vassals),
            crate::client::types::ChatChannelDestination::Patron => Some(ChatChannel::Patron),
            crate::client::types::ChatChannelDestination::Monarch => Some(ChatChannel::Monarch),
            crate::client::types::ChatChannelDestination::CoVassals => Some(ChatChannel::CoVassals),
            _ => None,
        }
    }

    fn resolve_turbine_channel(
        &self,
        kind: crate::client::types::ChatChannelDestination,
    ) -> Option<(TurbineChatChannelId, TurbineChatType)> {
        if !self.turbine_chat.enabled {
            return None;
        }

        let channels = self.turbine_chat.channels.as_ref()?;

        match kind {
            crate::client::types::ChatChannelDestination::Allegiance => channels
                .allegiance
                .map(|channel| (channel, TurbineChatType::Allegiance)),
            crate::client::types::ChatChannelDestination::General => channels
                .channel_for_type(TurbineChatType::General)
                .map(|channel| (channel, TurbineChatType::General)),
            crate::client::types::ChatChannelDestination::Trade => channels
                .channel_for_type(TurbineChatType::Trade)
                .map(|channel| (channel, TurbineChatType::Trade)),
            crate::client::types::ChatChannelDestination::Lfg => channels
                .channel_for_type(TurbineChatType::Lfg)
                .map(|channel| (channel, TurbineChatType::Lfg)),
            crate::client::types::ChatChannelDestination::Roleplay => channels
                .channel_for_type(TurbineChatType::Roleplay)
                .map(|channel| (channel, TurbineChatType::Roleplay)),
            crate::client::types::ChatChannelDestination::Society => channels
                .channel_for_type(TurbineChatType::Society)
                .map(|channel| (channel, TurbineChatType::Society)),
            crate::client::types::ChatChannelDestination::Olthoi => channels
                .channel_for_type(TurbineChatType::Olthoi)
                .map(|channel| (channel, TurbineChatType::Olthoi)),
            _ => None,
        }
    }

    /// Sends one server-backed preference and mirrors it after transport acceptance.
    pub(in crate::client) async fn set_character_option(
        &mut self,
        option: CharacterOption,
        value: bool,
    ) -> Result<()> {
        self.send_game_action(GameAction::SetSingleCharacterOption(Box::new(
            SetSingleCharacterOptionActionData { option, value },
        )))
        .await?;
        self.world
            .player
            .set_character_option_enabled(option, value);
        self.emit_player_options_updated();
        Ok(())
    }

    /// Character whose server-backed component targets are ready for reads and writes.
    pub(in crate::client) fn component_target_character(&self) -> Option<Guid> {
        let player = self.world.player.guid;
        (self.conn.state == ClientState::InWorld
            && !player.is_null()
            && self.character.described_character == Some(player))
        .then_some(player)
    }

    async fn set_component_targets(
        &mut self,
        ComponentTargetUpdate { edits, .. }: ComponentTargetUpdate,
    ) -> Result<()> {
        let targets = &self.world.player.desired_comps;
        let edits = edits.unwrap_or_else(|| targets.iter().map(|&(wcid, _)| (wcid, 0)).collect());
        ensure!(
            !edits.contains_key(&0),
            "A component target requires a positive item template ID"
        );
        let edits: Vec<_> = edits
            .into_iter()
            .filter(|&(wcid, quantity)| {
                targets
                    .iter()
                    .find(|&&(id, _)| id == wcid)
                    .map_or(0, |&(_, current)| current)
                    != quantity
            })
            .collect();
        for (sent, &(component_wcid, quantity)) in edits.iter().enumerate() {
            self.send_game_action(GameAction::SetDesiredComponentLevel(Box::new(
                SetDesiredComponentLevelActionData {
                    component_wcid,
                    quantity,
                },
            )))
            .await
            .map_err(|error| {
                anyhow!(
                    "Sent {sent} of {} component target changes: {error}",
                    edits.len()
                )
            })?;
            self.world
                .player
                .set_desired_component_level(component_wcid, quantity);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(in crate::client) async fn handle_command(&mut self, cmd: ClientCommand) -> Result<()> {
        self.handle_command_envelope(ClientCommandEnvelope::user(cmd))
            .await
    }

    pub(in crate::client) async fn handle_command_envelope(
        &mut self,
        envelope: ClientCommandEnvelope,
    ) -> Result<()> {
        let ClientCommandEnvelope {
            origin,
            command: cmd,
            ack,
        } = envelope;
        let reply = |ack: Option<tokio::sync::oneshot::Sender<CommandAdmission>>,
                     admission: CommandAdmission| {
            if let Some(tx) = ack {
                let _ = tx.send(admission);
            }
        };

        if let ClientCommand::SetAutomationFellowshipUpdates { active } = cmd {
            if let Err(error) = self.set_automation_fellowship_updates(active).await {
                reply(
                    ack,
                    CommandAdmission::Rejected(CommandRejection::Failed {
                        message: error.to_string(),
                    }),
                );
                return Err(error);
            }
            reply(
                ack,
                CommandAdmission::Accepted {
                    correlation_id: None,
                },
            );
            return Ok(());
        }

        if origin == ControlSource::Automation && self.is_automation_paused() {
            reply(
                ack,
                CommandAdmission::Rejected(CommandRejection::AutomationPaused),
            );
            return Ok(());
        }

        if let ClientCommand::SetAutomationPaused(paused) = cmd {
            self.automation_paused
                .store(paused, std::sync::atomic::Ordering::Release);
            if paused {
                self.movement.enqueue_cancel_automation();
                self.retire_automation_targeted_jump(
                    crate::client::targeted_jump::TargetedJumpOutcome::Cancelled,
                );
                if let Err(error) = self.cancel_automation_combat().await {
                    reply(
                        ack,
                        CommandAdmission::Rejected(CommandRejection::Failed {
                            message: error.to_string(),
                        }),
                    );
                    return Err(error);
                }
            }
            let _ = self
                .client_view_event_tx
                .send(ClientViewEvent::AutomationPausedChanged(paused));
            reply(
                ack,
                CommandAdmission::Accepted {
                    correlation_id: None,
                },
            );
            return Ok(());
        }

        if let ClientCommand::StartLocalSteering(request) = cmd {
            if self.portal.activation.is_some() || !matches!(self.conn.state, ClientState::InWorld)
            {
                reply(
                    ack,
                    CommandAdmission::Rejected(CommandRejection::NotInWorld),
                );
                return Ok(());
            }
            if let Err(message) =
                crate::client::steering::LocalSteeringRuntime::validate_against_world(
                    &request,
                    &self.world,
                )
            {
                reply(
                    ack,
                    CommandAdmission::Rejected(CommandRejection::Validation {
                        message: message.to_string(),
                    }),
                );
                return Ok(());
            }
            self.cancel_rest_posture();
            if origin == ControlSource::User {
                self.retire_automation_targeted_jump(
                    crate::client::targeted_jump::TargetedJumpOutcome::InterruptedByUser,
                );
            }
            self.retire_queued_targeted_jump(
                crate::client::targeted_jump::TargetedJumpOutcome::Superseded,
            );
            let correlation_id = self.mint_correlation_id();
            self.movement
                .enqueue_start_local_steering(correlation_id, origin, request);
            reply(
                ack,
                CommandAdmission::Accepted {
                    correlation_id: Some(correlation_id),
                },
            );
            return Ok(());
        }

        if let ClientCommand::StopLocalSteering = cmd {
            let outcome = if origin == ControlSource::User {
                LocalNavigationOutcome::InterruptedByUser
            } else {
                LocalNavigationOutcome::Cancelled
            };
            self.movement.enqueue_stop_local_steering(outcome);
            self.retire_targeted_jump(if origin == ControlSource::User {
                crate::client::targeted_jump::TargetedJumpOutcome::InterruptedByUser
            } else {
                crate::client::targeted_jump::TargetedJumpOutcome::Cancelled
            });
            reply(
                ack,
                CommandAdmission::Accepted {
                    correlation_id: None,
                },
            );
            return Ok(());
        }

        if let ClientCommand::JumpTo(request) = cmd {
            if self.portal.activation.is_some() || !matches!(self.conn.state, ClientState::InWorld)
            {
                reply(
                    ack,
                    CommandAdmission::Rejected(CommandRejection::NotInWorld),
                );
                return Ok(());
            }
            if let Some(expected_gen) = request.expected_world_generation
                && expected_gen != self.conn.world_generation
            {
                reply(
                    ack,
                    CommandAdmission::Rejected(CommandRejection::Validation {
                        message: "world generation changed before jump could launch".into(),
                    }),
                );
                return Ok(());
            }
            if self.targeted_jump.is_in_flight() || self.player_is_airborne() {
                reply(
                    ack,
                    CommandAdmission::Rejected(CommandRejection::Validation {
                        message: "cannot start a jump while already airborne".into(),
                    }),
                );
                return Ok(());
            }
            let target_view = request.target.into_view();
            self.cancel_rest_posture();
            self.movement
                .retire_server_movement_takeover(&mut self.world);
            self.movement
                .enqueue_stop_local_steering(if origin == ControlSource::User {
                    LocalNavigationOutcome::InterruptedByUser
                } else {
                    LocalNavigationOutcome::Superseded
                });
            let correlation_id = self.mint_correlation_id();
            let current_position = self.local_player_pose();
            if let Some(superseded) = self.targeted_jump.enqueue(
                correlation_id,
                origin,
                request.launch,
                target_view,
                request.target.position(),
                current_position,
            ) {
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::TargetedJumpFinished(superseded));
            }
            self.publish_local_movement_state_if_changed();
            reply(
                ack,
                CommandAdmission::Accepted {
                    correlation_id: Some(correlation_id),
                },
            );
            return Ok(());
        }

        // Fail fast on lifecycle / busy mismatches for admitted commands so callers awaiting
        // settlement receive a structured rejection instead of hanging until timeout.
        if origin == ControlSource::Automation {
            match &cmd {
                ClientCommand::SelectCharacter(_)
                    if !matches!(self.conn.state, ClientState::CharacterSelection) =>
                {
                    reply(
                        ack,
                        CommandAdmission::Rejected(CommandRejection::InvalidLifecycleState {
                            expected: "character-selection".into(),
                        }),
                    );
                    return Ok(());
                }
                ClientCommand::Logout if !matches!(self.conn.state, ClientState::InWorld) => {
                    reply(
                        ack,
                        CommandAdmission::Rejected(CommandRejection::InvalidLifecycleState {
                            expected: "in-world".into(),
                        }),
                    );
                    return Ok(());
                }
                ClientCommand::Use { .. }
                | ClientCommand::CastSpell { .. }
                | ClientCommand::Recall(_) => {
                    if !matches!(self.conn.state, ClientState::InWorld) {
                        reply(
                            ack,
                            CommandAdmission::Rejected(CommandRejection::NotInWorld),
                        );
                        return Ok(());
                    }
                    if let Some(active) = self.character.active_busy_operation.as_ref() {
                        reply(
                            ack,
                            CommandAdmission::Rejected(CommandRejection::Busy {
                                active: active.operation.kind(),
                            }),
                        );
                        return Ok(());
                    }
                }
                ClientCommand::ReadBookPage {
                    player, page_index, ..
                } => {
                    if !matches!(self.conn.state, ClientState::InWorld)
                        || *player != self.world.player.guid
                    {
                        reply(
                            ack,
                            CommandAdmission::Rejected(CommandRejection::NotInWorld),
                        );
                        return Ok(());
                    }
                    if i32::try_from(*page_index).is_err() {
                        reply(
                            ack,
                            CommandAdmission::Rejected(CommandRejection::Validation {
                                message: format!(
                                    "book page index {page_index} exceeds i32 wire range"
                                ),
                            }),
                        );
                        return Ok(());
                    }
                }
                ClientCommand::SubmitProgressionIntent(_)
                | ClientCommand::SendCustomOpcode {
                    kind: crate::OutgoingCustomOpcodeKind::GameAction,
                    ..
                } if !matches!(self.conn.state, ClientState::InWorld) => {
                    reply(
                        ack,
                        CommandAdmission::Rejected(CommandRejection::NotInWorld),
                    );
                    return Ok(());
                }
                _ => {}
            }
        }

        if let ClientCommand::SetComponentTargets(update) = &cmd {
            let rejection = match self.component_target_character() {
                None => Some(CommandRejection::NotInWorld),
                Some(character) if update.character != character => {
                    Some(CommandRejection::Validation {
                        message: "The character for these component targets is no longer active"
                            .into(),
                    })
                }
                Some(_) => None,
            };
            if let Some(rejection) = rejection {
                reply(ack, CommandAdmission::Rejected(rejection));
                return Ok(());
            }
        }

        let correlation_id = match &cmd {
            ClientCommand::SubmitItemUse(request) => Some(u64::from(request.sequence)),
            ClientCommand::SubmitSalvage(request) => Some(u64::from(request.sequence)),
            ClientCommand::VendorTrade(request) => Some(u64::from(request.sequence)),
            _ => None,
        };

        let result = self.handle_command_with_origin(origin, cmd).await;
        match &result {
            Ok(()) => reply(ack, CommandAdmission::Accepted { correlation_id }),
            Err(error) => reply(
                ack,
                CommandAdmission::Rejected(CommandRejection::Failed {
                    message: error.to_string(),
                }),
            ),
        }
        result
    }

    async fn handle_command_with_origin(
        &mut self,
        origin: ControlSource,
        cmd: ClientCommand,
    ) -> Result<()> {
        #[cfg(feature = "runtime-fixture")]
        if let Some(capture) = &mut self.runtime_fixture {
            capture.record_command(&cmd)?;
        }
        self.poll_auto_merge(std::time::Instant::now());
        if self.interrupt_auto_merge(&cmd) {
            return self.reject_auto_merge_conflict(cmd).await;
        }
        self.cancel_rest_for_command(&cmd);
        self.cancel_queued_spell_for_command(&cmd);
        if let ClientCommand::SubmitInventory { intent, .. } = &cmd {
            self.portal.equipment_set.supersede_item(intent.item);
            if let crate::client::inventory_plan::InventoryTarget::Stack { guid, .. }
            | crate::client::inventory_plan::InventoryTarget::Pack { guid } = intent.target
            {
                self.portal.equipment_set.supersede_item(guid);
            }
        }
        if self.inventory_change_pending() && inventory_command_requires_guard(&cmd) {
            if let ClientCommand::Trade(_) = &cmd {
                self.report_trade_failure("An inventory change is still pending".into());
                return Ok(());
            }
            if let ClientCommand::VendorTrade(request) = &cmd {
                self.reject_vendor_request(request, "An inventory change is still pending".into());
                return Ok(());
            }
            self.emit_action_result(
                ActionResultSource::Client,
                ActionResultReason::General("An inventory change is still pending".into()),
            );
            return Ok(());
        }
        match cmd {
            ClientCommand::SetRestPosture(posture) => self.request_rest_posture(posture).await,
            ClientCommand::CancelRestPosture => {
                self.cancel_rest_posture();
                Ok(())
            }
            ClientCommand::Barber(request) => self.handle_barber_request(request).await,
            ClientCommand::ApplyEquipmentSet { bindings, storage } => {
                self.apply_equipment_set(bindings, storage).await
            }
            ClientCommand::SubmitHousingManagement(request) => {
                self.submit_housing_management(request).await
            }
            ClientCommand::RefreshHousing => self.query_home().await,
            ClientCommand::QueryHousingAccess => self.query_housing_access().await,
            ClientCommand::SearchHousing { house_type } => self.search_housing(house_type).await,
            ClientCommand::SubmitHousingPayment(request) => {
                self.submit_housing_payment(request).await
            }
            ClientCommand::PreviewHousingPayment(request) => {
                self.preview_housing_payment(request);
                Ok(())
            }
            ClientCommand::Trade(request) => self.submit_trade(request).await,
            ClientCommand::QuerySpellInspection(query) => {
                self.query_spell_inspection(query);
                Ok(())
            }
            ClientCommand::PreviewSalvage(request) => {
                self.preview_salvage(request);
                Ok(())
            }
            ClientCommand::SubmitSalvage(request) => self.submit_salvage(request).await,
            ClientCommand::SubmitItemUse(request) => self.submit_item_use(request).await,
            ClientCommand::QueryItemUseTarget(query) => {
                self.query_item_use_target(query);
                Ok(())
            }
            ClientCommand::SubmitInventory { intent, storage } => {
                self.submit_inventory_intent(intent, &storage).await
            }
            ClientCommand::AutoMergeContainer { container, policy } => {
                self.start_auto_merge(container, policy).await
            }
            ClientCommand::PreviewInventory(request) => {
                self.preview_inventory_intent(request);
                Ok(())
            }
            ClientCommand::SetEntityCollisionDisabled(disabled) => {
                let coordinator = self.collision_coordinator.as_mut().ok_or_else(|| {
                    anyhow::anyhow!("entity collision override requires client collision")
                })?;
                let disabled = coordinator.set_entity_collision_disabled(&mut self.world, disabled);
                self.precise_jump.invalidate();
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::EntityCollisionDisabled(disabled));
                Ok(())
            }
            ClientCommand::Login(_)
            | ClientCommand::SelectCharacter(_)
            | ClientCommand::CreateCharacter(_)
            | ClientCommand::DeleteCharacter { .. }
            | ClientCommand::RestoreCharacter(_) => self.handle_auth_command(cmd).await,

            ClientCommand::QueryDeathLocations(query) => {
                self.query_death_locations(query);
                Ok(())
            }
            ClientCommand::ManageCorpseConsent(action) => {
                self.send_game_action(action.game_action()).await
            }
            ClientCommand::QueryAllegiance => self.query_allegiance().await,
            ClientCommand::AddFriend { name } => self.add_friend(name).await,
            ClientCommand::AddIgnore { name, scope } => self.add_ignore(name, scope).await,
            ClientCommand::RemoveIgnore { guid, scope } => self.remove_ignore(guid, scope).await,
            ClientCommand::RemoveFriend { guid } => self.remove_friend(guid).await,
            ClientCommand::AbandonContract { id } => self.abandon_contract(id).await,

            ClientCommand::Talk(_)
            | ClientCommand::Tell { .. }
            | ClientCommand::ChannelMessage { .. }
            | ClientCommand::Emote(_)
            | ClientCommand::SoulEmote { .. } => self.handle_chat_command(cmd).await,

            ClientCommand::Identify(_)
            | ClientCommand::RequestAppraisal { .. }
            | ClientCommand::CancelAppraisal { .. }
            | ClientCommand::ReadBookPage { .. }
            | ClientCommand::QueryHealth(_)
            | ClientCommand::Use { .. }
            | ClientCommand::CloseContainer(_)
            | ClientCommand::UseWithTarget { .. }
            | ClientCommand::SalvageItemsWith { .. }
            | ClientCommand::VendorTrade(_)
            | ClientCommand::SetCharacterTitle { .. }
            | ClientCommand::SetCharacterOption { .. }
            | ClientCommand::SetComponentTargets(_)
            | ClientCommand::Recall(_)
            | ClientCommand::TeleportToMapPosition(_)
            | ClientCommand::SwearAllegiance { .. }
            | ClientCommand::Unswear { .. }
            | ClientCommand::Suicide
            | ClientCommand::EnterPkLite
            | ClientCommand::SendCustomOpcode { .. }
            | ClientCommand::AddPlayerPermission { .. }
            | ClientCommand::RemovePlayerPermission { .. }
            | ClientCommand::RespondToConfirmation { .. } => {
                self.handle_interaction_command(cmd).await
            }

            ClientCommand::SetFellowshipUpdatesSubscribed { enabled } => {
                self.set_fellowship_updates_subscribed(enabled).await
            }
            ClientCommand::CreateParty { .. }
            | ClientCommand::ShowPartyStatus
            | ClientCommand::InviteToParty { .. }
            | ClientCommand::PromotePartyLeader { .. }
            | ClientCommand::LeaveParty
            | ClientCommand::DisbandParty
            | ClientCommand::SetPartyOpenness { .. }
            | ClientCommand::UninviteFromParty { .. } => self.handle_party_command(cmd).await,

            ClientCommand::DriveSelf(_) | ClientCommand::ControlCharacter(_) => {
                if origin == ControlSource::User {
                    self.retire_automation_targeted_jump(
                        crate::client::targeted_jump::TargetedJumpOutcome::InterruptedByUser,
                    );
                }
                self.handle_movement_command(origin, cmd).await
            }
            ClientCommand::StartLocalSteering(_)
            | ClientCommand::StopLocalSteering
            | ClientCommand::JumpTo(_)
            | ClientCommand::SetAutomationPaused(_)
            | ClientCommand::SetAutomationFellowshipUpdates { .. } => {
                unreachable!("handled in handle_command_envelope")
            }

            ClientCommand::SetPreciseJumpAim(request) => {
                let collision = self
                    .collision_coordinator
                    .as_ref()
                    .map(crate::client::collision::ClientCollisionCoordinator::snapshot);
                if let Some(evaluation) = self.precise_jump.submit_aim(
                    request,
                    self.conn.world_generation,
                    self.camera.identity(),
                    &self.world,
                    collision,
                ) {
                    let _ = self.client_view_event_tx.send(
                        crate::client::types::ClientViewEvent::PreciseJumpEvaluation(evaluation),
                    );
                }
                Ok(())
            }
            ClientCommand::QueryEntitySelectionCandidates(request) => {
                self.query_entity_selection_candidates(request)
            }
            ClientCommand::CancelPreciseJump(request) => {
                let feedback = self.precise_jump.cancel(request);
                let _ = self.client_view_event_tx.send(
                    crate::client::types::ClientViewEvent::PreciseJumpTransactionFeedback(feedback),
                );
                Ok(())
            }
            ClientCommand::CommitPreciseJump(request) => {
                if let Some(feedback) = self.precise_jump.queue_commit(
                    request,
                    self.conn.world_generation,
                    self.camera.identity(),
                ) {
                    let _ = self.client_view_event_tx.send(
                        crate::client::types::ClientViewEvent::PreciseJumpTransactionFeedback(
                            feedback,
                        ),
                    );
                }
                Ok(())
            }

            ClientCommand::StartClientCamera(_)
            | ClientCommand::SetClientCameraIntent(_)
            | ClientCommand::SetClientCameraClearance(_)
            | ClientCommand::StopClientCamera(_) => self.handle_camera_command(cmd).await,

            ClientCommand::EvaluateProgression {
                request_id,
                intents,
            } => {
                let evaluations = intents
                    .into_iter()
                    .map(|intent| ClientProgressionEvaluation {
                        intent,
                        result: self.quote_progression(intent),
                    })
                    .collect();
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::ProgressionEvaluated {
                        request_id,
                        evaluations,
                    });
                Ok(())
            }
            ClientCommand::SubmitProgression(_) | ClientCommand::SubmitProgressionIntent(_) => {
                self.handle_progression_command(cmd).await
            }

            ClientCommand::ToggleCombatMode
            | ClientCommand::SetCombatMode(_)
            | ClientCommand::CastSpell { .. }
            | ClientCommand::BeginCombatEngagement { .. }
            | ClientCommand::UpdateCombatProfile(_)
            | ClientCommand::StopCombatEngagement { .. } => {
                self.handle_combat_command(origin, cmd).await
            }

            ClientCommand::Ping
            | ClientCommand::RequestCurrentApplicationState
            | ClientCommand::AcknowledgeClientWorldReveal { .. }
            | ClientCommand::QueryEntityDebugInfo(_)
            | ClientCommand::Logout
            | ClientCommand::Disconnect
            | ClientCommand::Quit => self.handle_system_command(cmd).await,
        }
    }

    /// Preserve each workflow's correlated rejection while the merge still owns admission.
    async fn reject_auto_merge_conflict(&mut self, cmd: ClientCommand) -> Result<()> {
        const REASON: &str =
            "Auto-merge stopped; inventory change still pending. Try again shortly.";
        match cmd {
            // These handlers reject at their inventory admission gate and publish the exact
            // receipt their frontend is awaiting. A generic toast would strand that workflow.
            ClientCommand::SubmitItemUse(request) => return self.submit_item_use(request).await,
            ClientCommand::SubmitSalvage(request) => return self.submit_salvage(request).await,
            ClientCommand::ApplyEquipmentSet { bindings, storage } => {
                return self.apply_equipment_set(bindings, storage).await;
            }
            ClientCommand::VendorTrade(request) => {
                self.reject_vendor_request(&request, REASON.into());
                return Ok(());
            }
            ClientCommand::Trade(_) => {
                self.report_trade_failure(REASON.into());
                return Ok(());
            }
            // A refused begin still acknowledges its sequence, without retaining an attack.
            ClientCommand::BeginCombatEngagement {
                intent_sequence, ..
            } if self
                .combat_engagement
                .admit_intent(ControlSource::User, intent_sequence) =>
            {
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::CombatStatusUpdated(
                        self.combat_engagement.status(),
                    ));
            }
            _ => {}
        }
        self.emit_action_result(
            ActionResultSource::Client,
            ActionResultReason::General(REASON.into()),
        );
        Ok(())
    }

    pub(in crate::client) async fn disconnect(&mut self) -> Result<()> {
        self.disconnect_with_cause(ClientExitCause::ExplicitDisconnect)
            .await
    }

    pub(in crate::client) async fn disconnect_with_cause(
        &mut self,
        cause: ClientExitCause,
    ) -> Result<()> {
        self.session.send_disconnect().await?;
        self.finish_disconnect(cause);
        Ok(())
    }

    pub(in crate::client) fn pending_combat_mode(
        &self,
    ) -> Option<holtburger_protocol::messages::combat::CombatMode> {
        self.portal
            .pending_combat_mode
            .filter(|pending| Instant::now() < pending.deadline)
            .map(|pending| pending.mode)
    }

    pub(in crate::client) fn expire_pending_combat_mode(&mut self, now: Instant) {
        if let Some(pending) = self.portal.pending_combat_mode
            && now >= pending.deadline
        {
            self.portal.pending_combat_mode = None;
            if pending.mode == holtburger_protocol::messages::combat::CombatMode::Magic
                && self.world.player_combat_mode()
                    != holtburger_protocol::messages::combat::CombatMode::Magic
            {
                self.cancel_queued_spell_cast();
            }
        }
    }

    fn inventory_action_item_guid(action: &GameAction) -> Option<Guid> {
        match action {
            GameAction::PutItemInContainer(data) => Some(data.item_guid),
            GameAction::GetAndWieldItem(data) => Some(data.item_guid),
            GameAction::StackableSplitToContainer(data) => Some(data.stack_guid),
            GameAction::StackableMerge(data) => Some(data.merge_from_guid),
            GameAction::GiveObjectRequest(data) => Some(data.item_guid),
            GameAction::DropItem(data) => Some(data.item_guid),
            _ => None,
        }
    }

    fn requires_pre_action_stop_flush(action: &GameAction) -> bool {
        matches!(
            action,
            GameAction::Use(_)
                | GameAction::UseWithTarget(_)
                | GameAction::GiveObjectRequest(_)
                | GameAction::CastTargetedSpell(_)
                | GameAction::CastUntargetedSpell(_)
        )
    }

    pub(in crate::client) async fn send_game_action(&mut self, action: GameAction) -> Result<()> {
        let now = Instant::now();
        self.expire_pending_combat_mode(now);
        if Self::requires_pre_action_stop_flush(&action) {
            let flush_events = self
                .movement
                .flush_pending_stop_publication(now, &mut self.world, &mut self.session)
                .await?;
            for event in flush_events {
                self.handle_runtime_world_event(&event);
            }
        }
        let requested_mode = match &action {
            GameAction::ChangeCombatMode(data) => Some(data.mode),
            _ => None,
        };
        if let Some(mode) = requested_mode
            && let Some(pending) = self.pending_combat_mode()
        {
            // Server behavior can omit a reply for a redundant combat request.
            // Keep one outstanding request rather than queue uncorrelatable confirmations.
            if mode != pending {
                self.emit_action_result(
                    ActionResultSource::Client,
                    ActionResultReason::General("Wait for the pending combat-mode request.".into()),
                );
            }
            return Ok(());
        }
        let inventory_item = Self::inventory_action_item_guid(&action);
        let transfer = match &action {
            GameAction::PutItemInContainer(data)
                if self.world.is_world_container_content(data.item_guid)
                    || self.world.has_world_container_access(data.container_guid) =>
            {
                Some(data.item_guid)
            }
            _ => None,
        };
        if let Some(item) = transfer {
            self.world.retain_inventory_transfer(item);
        }
        let result = self.session.send_action(action).await;
        if result.is_ok() {
            if let Some(item_guid) = inventory_item {
                self.portal.record_inventory_request_item(item_guid, now);
            }
            if let Some(mode) = requested_mode
                && mode != self.world.player_combat_mode()
            {
                self.portal.pending_combat_mode = Some(crate::client::PendingCombatMode {
                    mode,
                    phase: crate::client::PendingCombatModePhase::AwaitingTarget,
                    deadline: now + crate::client::COMBAT_MODE_TIMEOUT,
                });
            }
        }
        if result.is_err()
            && let Some(item) = transfer
        {
            self.world.finish_inventory_transfer(item);
        }
        result
    }

    /// Admission failures are domain feedback, not fatal errors in the transport run loop.
    fn admit_character_command(&self, command: &ClientCommand) -> Result<()> {
        if matches!(command, ClientCommand::Login(_)) {
            return Ok(());
        }
        ensure!(
            self.conn.state == ClientState::CharacterSelection,
            "Character operations require character selection."
        );
        self.character_selection.ensure_available()?;
        let characters = &self.character_selection.characters;
        match command {
            ClientCommand::CreateCharacter(_) => ensure!(
                characters.len() < self.character_selection.max_slots as usize,
                "The server's character slots are full."
            ),
            ClientCommand::DeleteCharacter { slot } => ensure!(
                (*slot as usize) < characters.len(),
                "Character deletion slot is outside the server roster."
            ),
            ClientCommand::RestoreCharacter(guid) => ensure!(
                characters
                    .iter()
                    .any(|c| c.guid == *guid && c.delete_time != 0),
                "Character is not pending deletion in the server roster."
            ),
            ClientCommand::SelectCharacter(guid) => ensure!(
                characters
                    .iter()
                    .any(|c| c.guid == *guid && c.delete_time == 0),
                "Character is not available in the server roster."
            ),
            _ => {}
        }
        Ok(())
    }

    async fn handle_auth_command(&mut self, cmd: ClientCommand) -> Result<()> {
        let management_operation = match &cmd {
            ClientCommand::CreateCharacter(_) => Some(CharacterManagementOperation::Create),
            ClientCommand::DeleteCharacter { .. } => Some(CharacterManagementOperation::Delete),
            ClientCommand::RestoreCharacter(_) => Some(CharacterManagementOperation::Restore),
            _ => None,
        };
        if let Err(error) = self.admit_character_command(&cmd) {
            if let Some(operation) = management_operation
                && !self.character_selection.management.blocks_submission()
            {
                self.character_selection
                    .reject(operation, error.to_string());
                self.emit_character_management();
            }
            self.emit_action_result(
                ActionResultSource::Client,
                ActionResultReason::General(error.to_string()),
            );
            return Ok(());
        }
        let result = match cmd {
            ClientCommand::Login(password) => {
                self.conn.authenticating = true;
                self.send_status_event();
                log::info!("Attempting login...");
                self.session
                    .send_login_request(&self.character_selection.account_name, &password)
                    .await
                    .inspect_err(|error| {
                        self.fail_connection(
                            crate::client::ConnectionFailureCause::Local {
                                operation: crate::client::ConnectionOperation::SendLogin,
                                diagnostic: format!("{error:#}"),
                            },
                            ClientExitCause::RuntimeFailure,
                        )
                    })
            }
            ClientCommand::SelectCharacter(id) => {
                log::info!("Selecting character: 0x{:08X}", id);
                // Selection is the command's input, so publish it before starting the
                // activation barrier. `select_character` also stores it, but only after the
                // asynchronous request setup; beginning the transition first would leave the
                // barrier without the identity it is required to hydrate.
                self.character_selection.entry_rejection = None;
                self.character_selection.character_id = Some(id);
                self.begin_world_entry_transition().await?;
                self.character_selection
                    .select_character(id, &mut self.session)
                    .await
                    .inspect_err(|error| {
                        self.fail_connection(
                            crate::client::ConnectionFailureCause::Local {
                                operation: crate::client::ConnectionOperation::ServerTraffic,
                                diagnostic: format!("{error:#}"),
                            },
                            ClientExitCause::RuntimeFailure,
                        )
                    })
            }
            ClientCommand::CreateCharacter(request) => {
                log::info!("Creating character: {}", request.name);
                self.character_selection
                    .create_character(*request, &mut self.session)
                    .await
            }
            ClientCommand::DeleteCharacter { slot } => {
                log::info!("Deleting character in slot {}", slot);
                self.character_selection
                    .delete_character(slot, &mut self.session)
                    .await
            }
            ClientCommand::RestoreCharacter(guid) => {
                log::info!("Restoring character: 0x{:08X}", guid);
                self.character_selection
                    .restore_character(guid, &mut self.session)
                    .await
            }
            _ => unreachable!(),
        };
        if management_operation.is_some() {
            self.emit_character_management();
        }
        result
    }

    async fn handle_chat_command(&mut self, cmd: ClientCommand) -> Result<()> {
        match cmd {
            ClientCommand::Talk(text) => {
                log::info!(">>> You say: \"{}\"", text);
                self.send_talk(&text).await
            }
            ClientCommand::Tell { target, message } => {
                log::info!(">>> Tell {:?}: {}", target, message);
                let action = match target {
                    ChatTellTarget::Player { name } => GameAction::Tell(Box::new(TellActionData {
                        target: name,
                        message,
                    })),
                    ChatTellTarget::Npc { guid, .. } => {
                        GameAction::TalkDirect(Box::new(TalkDirectActionData {
                            target: guid.0,
                            message,
                        }))
                    }
                };
                self.send_game_action(action).await
            }
            ClientCommand::ChannelMessage { channel, message } => {
                log::info!(">>> You send {:?}: \"{}\"", channel, message);
                if let Some((room_id, chat_type)) = self.resolve_turbine_channel(channel) {
                    let context_id = self.turbine_chat.next_context_id;
                    self.turbine_chat.next_context_id =
                        self.turbine_chat.next_context_id.wrapping_add(1).max(1);

                    return self
                        .session
                        .send_message(&GameMessage::TurbineChat(Box::new(
                            TurbineChatMessageData {
                                blob_type: TurbineChatBlobType::RequestBinary,
                                dispatch_type: TurbineChatDispatchType::SendToRoomById,
                                target_type: 1,
                                target_id: 0,
                                transport_type: 0,
                                transport_id: 0,
                                cookie: 0,
                                payload: TurbineChatPayload::RequestSendToRoomById {
                                    context_id,
                                    room_id,
                                    message,
                                    extra_data_size: 0x0C,
                                    sender_id: self.world.player.guid.0,
                                    hresult: 0,
                                    chat_type: chat_type.into(),
                                },
                            },
                        )))
                        .await;
                }

                if let Some(channel) = Self::resolve_legacy_channel(channel) {
                    return self
                        .send_game_action(GameAction::ChatChannel(Box::new(
                            ChatChannelActionData {
                                channel: channel.into(),
                                message,
                            },
                        )))
                        .await;
                }

                let _ = self.client_view_event_tx.send(ClientViewEvent::ChatError {
                    message: format!(
                        "No supported chat transport is available for {:?}.",
                        channel
                    ),
                });
                Ok(())
            }
            ClientCommand::Emote(text) => {
                log::info!(">>> You emote: \"{}\"", text);
                self.send_game_action(GameAction::Emote(Box::new(EmoteActionData {
                    message: text,
                })))
                .await
            }
            ClientCommand::SoulEmote { token, request_id } => {
                let Some(resolved) = self.world.soul_emote_catalog.resolve(&token) else {
                    if let Some(request_id) = request_id {
                        let _ =
                            self.client_view_event_tx
                                .send(ClientViewEvent::LocalMotionFeedback {
                                    request_id,
                                    world_generation: self.conn.world_generation,
                                    outcome: holtburger_world::motion::LocalMotionOutcome::Refused,
                                });
                    }
                    self.emit_action_result(
                        ActionResultSource::Client,
                        ActionResultReason::General(format!("Unknown soul emote token: {}", token)),
                    );
                    return Ok(());
                };

                let pose = resolved.pose.to_string();
                let message = resolved
                    .other_emote
                    .map(render_soul_emote_text)
                    .or_else(|| resolved.my_emote.map(str::to_owned))
                    .unwrap_or_else(|| resolved.token.to_string());

                let motion_command = motion_command_for_soul_emote_pose(&pose);
                if self.world.player.guid != Guid::NULL
                    && let Some(command) = motion_command
                {
                    self.movement.enqueue_authored_motion_request(
                        command,
                        // World admission requires peace. An older autonomous echo must not
                        // put a stale combat style back onto the outgoing social command.
                        crate::client::movement_types::MotionStyle::Explicit(
                            MotionStance::NonCombat,
                        ),
                        request_id,
                    );
                }

                if motion_command.is_none()
                    && let Some(request_id) = request_id
                {
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::LocalMotionFeedback {
                            request_id,
                            world_generation: self.conn.world_generation,
                            outcome: holtburger_world::motion::LocalMotionOutcome::Unsupported,
                        });
                }

                log::info!(">>> You soul emote: \"{}\"", message);
                self.send_game_action(GameAction::SoulEmote(Box::new(SoulEmoteActionData {
                    message,
                })))
                .await
            }
            _ => unreachable!(),
        }
    }

    fn resolve_appraisal_instance(world: &holtburger_world::WorldState, guid: Guid) -> Option<u16> {
        world
            .entities
            .get(guid)
            .map(|entity| entity.instance_sequence())
            .or_else(|| {
                world
                    .vendor
                    .as_ref()
                    .is_some_and(|vendor| vendor.items.iter().any(|item| item.guid == guid))
                    .then_some(0)
            })
    }

    pub(in crate::client) async fn advance_appraisals(&mut self, now: Instant) -> Result<()> {
        if !matches!(self.conn.state, ClientState::InWorld) {
            return Ok(());
        }
        let mut to_send = Vec::new();
        loop {
            let world = &self.world;
            let Some(guid) = self
                .appraisal
                .pop_next_dispatch(now, |guid| Self::resolve_appraisal_instance(world, guid))
            else {
                break;
            };
            to_send.push(guid);
        }
        self.emit_settled_appraisal_facts();
        for guid in to_send {
            log::info!(">>> Identifying: 0x{:08X}", guid);
            self.send_game_action(GameAction::IdentifyObject(Box::new(
                IdentifyObjectActionData { guid },
            )))
            .await?;
        }
        Ok(())
    }

    async fn handle_interaction_command(&mut self, cmd: ClientCommand) -> Result<()> {
        match cmd {
            ClientCommand::Identify(guid) => {
                let instance = Self::resolve_appraisal_instance(&self.world, guid);
                self.appraisal.request(
                    guid,
                    instance,
                    crate::client::appraisal::AppraisalOutputDemand::Full,
                    false,
                );
                self.advance_appraisals(Instant::now()).await
            }
            ClientCommand::RequestAppraisal {
                guid,
                output,
                allow_cached_preview,
            } => {
                let instance = Self::resolve_appraisal_instance(&self.world, guid);
                self.appraisal
                    .request(guid, instance, output, allow_cached_preview);
                self.advance_appraisals(Instant::now()).await
            }
            ClientCommand::CancelAppraisal { guid, output } => {
                self.appraisal.cancel_client(guid, output);
                self.advance_appraisals(Instant::now()).await
            }
            ClientCommand::ReadBookPage {
                player,
                book,
                page_index,
            } => {
                if player != self.world.player.guid {
                    return Err(anyhow!("book page request belongs to another character"));
                }
                log::info!(">>> Reading book page {} from 0x{:08X}", page_index, book);
                let page_index = i32::try_from(page_index).map_err(|_| {
                    anyhow!("book page index {} exceeds i32 wire range", page_index)
                })?;
                self.send_game_action(GameAction::BookPageData(Box::new(BookPageDataActionData {
                    guid: book,
                    page_index,
                })))
                .await
            }
            ClientCommand::QueryHealth(guid) => {
                log::info!(">>> Querying health for: 0x{:08X}", guid.0);
                self.send_game_action(GameAction::QueryHealth(Box::new(QueryHealthActionData {
                    target_guid: guid,
                })))
                .await
            }
            ClientCommand::Use { guid, unrestricted } => {
                if !unrestricted
                    && let Some(rejection) =
                        holtburger_world::interaction::entity_use_rejection(&self.world, guid)
                {
                    // Retail rejects before sending Use or incrementing busy state.
                    self.emit_action_result(
                        ActionResultSource::Client,
                        ActionResultReason::General(rejection.to_string()),
                    );
                    return Ok(());
                }
                self.dispatch_item_use(&holtburger_world::item_use::ItemUseIntent::Direct {
                    source: guid,
                    unrestricted,
                })
                .await?;
                Ok(())
            }
            ClientCommand::UseWithTarget { item, target } => {
                self.dispatch_item_use(&holtburger_world::item_use::ItemUseIntent::Targeted {
                    source: item,
                    target,
                })
                .await?;
                Ok(())
            }
            ClientCommand::SalvageItemsWith { tool, items } => {
                self.salvage_items_with(tool, items).await
            }
            ClientCommand::VendorTrade(request) => self.submit_vendor_trade(request).await,
            ClientCommand::CloseContainer(guid) => self.close_container(guid).await,
            ClientCommand::SetCharacterTitle {
                character,
                title_id,
            } => {
                if character != self.world.player.guid
                    || self.character.described_character != Some(character)
                    || !matches!(self.conn.state, ClientState::InWorld)
                {
                    self.emit_action_result(
                        ActionResultSource::Client,
                        ActionResultReason::General(
                            "Title selection requires the current ready character".into(),
                        ),
                    );
                    return Ok(());
                }
                self.send_game_action(GameAction::TitleSet(Box::new(TitleSetActionData {
                    title_id,
                })))
                .await?;
                let event = self.world.set_player_character_title(title_id);
                self.handle_world_event(&event);
                Ok(())
            }
            ClientCommand::SetCharacterOption { option, value } => {
                log::info!(">>> Setting character option {:?} to {}", option, value);
                self.set_character_option(option, value).await
            }
            ClientCommand::SetComponentTargets(update) => self.set_component_targets(update).await,
            ClientCommand::AddPlayerPermission { player_name } => {
                log::info!(">>> Permitting {} to loot corpse", player_name);
                self.send_game_action(GameAction::AddPlayerPermission(Box::new(
                    AddPlayerPermissionActionData { player_name },
                )))
                .await
            }
            ClientCommand::RemovePlayerPermission { player_name } => {
                log::info!(">>> Revoking corpse permission from {}", player_name);
                self.send_game_action(GameAction::RemovePlayerPermission(Box::new(
                    RemovePlayerPermissionActionData { player_name },
                )))
                .await
            }
            ClientCommand::Recall(destination) => self.recall(destination).await,
            ClientCommand::TeleportToMapPosition(position) => {
                self.teleport_to_map_position(position).await
            }
            ClientCommand::SwearAllegiance { target } => self.swear_allegiance(target).await,
            ClientCommand::Unswear { target } => self.break_allegiance(target).await,
            ClientCommand::Suicide => {
                log::info!(">>> Initiating suicide");
                self.send_game_action(GameAction::Suicide(Box::new(SuicideActionData)))
                    .await
            }
            ClientCommand::EnterPkLite => {
                log::info!(">>> Entering PK Lite");
                self.send_game_action(GameAction::EnterPkLite(Box::new(EnterPkLiteActionData)))
                    .await
            }
            ClientCommand::SendCustomOpcode {
                kind,
                opcode,
                payload,
            } => {
                kind.validate(opcode, payload.len())
                    .map_err(anyhow::Error::msg)?;
                match kind {
                    crate::OutgoingCustomOpcodeKind::Message => {
                        self.session
                            .send_message(&GameMessage::Unknown(opcode, payload))
                            .await
                    }
                    crate::OutgoingCustomOpcodeKind::GameAction => {
                        self.send_game_action(GameAction::Unknown(opcode, payload))
                            .await
                    }
                }
            }
            ClientCommand::RespondToConfirmation {
                request_id,
                accepted,
            } => {
                let Some(confirmation) = self
                    .character
                    .active_confirmation
                    .clone()
                    .filter(|request| request.request_id == request_id)
                else {
                    self.emit_action_result(
                        ActionResultSource::Client,
                        ActionResultReason::General(
                            "That confirmation request is no longer active.".to_string(),
                        ),
                    );
                    self.emit_active_character_confirmation_updated();
                    return Ok(());
                };

                log::info!(
                    ">>> Responding to confirmation {:?} (context 0x{:08X}) with {}",
                    confirmation.confirmation_type,
                    confirmation.context,
                    accepted
                );
                self.send_game_action(GameAction::ConfirmationResponse(Box::new(
                    ConfirmationResponseActionData {
                        confirmation_type: confirmation.confirmation_type,
                        context: confirmation.context,
                        accepted,
                    },
                )))
                .await?;

                self.character.active_confirmation = None;
                self.emit_active_character_confirmation_updated();
                Ok(())
            }
            _ => unreachable!(),
        }
    }

    async fn handle_progression_command(&mut self, cmd: ClientCommand) -> Result<()> {
        match cmd {
            ClientCommand::SubmitProgression(submitted) => self.submit_progression(submitted).await,
            ClientCommand::SubmitProgressionIntent(intent) => {
                self.submit_progression_intent(intent).await
            }
            _ => unreachable!(),
        }
    }

    async fn submit_progression_intent(
        &mut self,
        intent: holtburger_world::progression::ProgressionIntent,
    ) -> Result<()> {
        match self.quote_progression(intent) {
            Ok(quote) => self.submit_progression(quote).await,
            Err(unavailable) => {
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::ProgressionFeedback(
                        ClientProgressionFeedback::Rejected {
                            intent,
                            reason: unavailable.into(),
                        },
                    ));
                Ok(())
            }
        }
    }

    async fn submit_progression(&mut self, submitted: ClientProgressionQuote) -> Result<()> {
        let intent = submitted.quote.intent;
        let reject = if !matches!(self.conn.state, ClientState::InWorld)
            || self.portal.activation.is_some()
            || self.character.described_character != Some(self.world.player.guid)
        {
            Some(ClientProgressionRejection::CharacterNotReady)
        } else {
            None
        };
        let quote = match reject.map_or_else(
            || self.character.progression.validate(&self.world, submitted),
            Err,
        ) {
            Ok(quote) => quote,
            Err(reason) => {
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::ProgressionFeedback(
                        ClientProgressionFeedback::Rejected { intent, reason },
                    ));
                return Ok(());
            }
        };

        let action = match intent {
            ProgressionIntent::Raise {
                target: StatTarget::Attribute(attribute),
                ..
            }
            | ProgressionIntent::RaiseMax {
                target: StatTarget::Attribute(attribute),
            } => GameAction::RaiseAttribute(Box::new(RaiseAttributeActionData {
                attribute_type: attribute as u32,
                xp_spent: quote.xp_spent,
            })),
            ProgressionIntent::Raise {
                target: StatTarget::Vital(vital),
                ..
            }
            | ProgressionIntent::RaiseMax {
                target: StatTarget::Vital(vital),
            } => GameAction::RaiseVital(Box::new(RaiseVitalActionData {
                vital_type: vital as u32,
                xp_spent: quote.xp_spent,
            })),
            ProgressionIntent::Raise {
                target: StatTarget::Skill(skill),
                ..
            }
            | ProgressionIntent::RaiseMax {
                target: StatTarget::Skill(skill),
            } => GameAction::RaiseSkill(Box::new(RaiseSkillActionData {
                skill_type: skill as u32,
                xp_spent: quote.xp_spent,
            })),
            ProgressionIntent::Train { skill } => {
                GameAction::TrainSkill(Box::new(TrainSkillActionData {
                    skill_type: skill as u32,
                    credits_spent: i32::try_from(quote.credits_spent)
                        .expect("validated DAT training cost must fit the wire type"),
                }))
            }
        };
        self.character.progression.guard(quote, Instant::now());
        self.emit_character_sheet();
        match self.send_game_action(action).await {
            Ok(()) => {
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::ProgressionFeedback(
                        ClientProgressionFeedback::Submitted {
                            target: intent.target(),
                        },
                    ));
                Ok(())
            }
            Err(error) => {
                if self.character.progression.release(intent.target()) {
                    self.emit_character_sheet();
                }
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::ProgressionFeedback(
                        ClientProgressionFeedback::DispatchFailed {
                            intent,
                            message: error.to_string(),
                        },
                    ));
                Err(error)
            }
        }
    }

    async fn handle_movement_command(
        &mut self,
        origin: ControlSource,
        cmd: ClientCommand,
    ) -> Result<()> {
        match cmd {
            ClientCommand::DriveSelf(intent) => {
                if matches!(
                    intent,
                    crate::client::movement_types::PlayerDriveIntent::Stop
                ) {
                    self.retire_targeted_jump(if origin == ControlSource::User {
                        crate::client::targeted_jump::TargetedJumpOutcome::InterruptedByUser
                    } else {
                        crate::client::targeted_jump::TargetedJumpOutcome::Cancelled
                    });
                }
                if self.portal.activation.is_some()
                    || !matches!(self.conn.state, ClientState::InWorld)
                {
                    // Activation owns the input boundary. A stale held-drive edge must not be
                    // replayed after the destination handoff, and it is not a runtime failure.
                    return Ok(());
                }
                log::info!(">>> Queueing self drive intent: {:?}", intent);
                if intent.interrupts_combat() {
                    self.interrupt_combat_for_player_movement();
                }
                self.movement
                    .enqueue_drive_intent_from(origin, intent, Instant::now());
                Ok(())
            }
            ClientCommand::ControlCharacter(event) => {
                if self.portal.activation.is_some()
                    || !matches!(self.conn.state, ClientState::InWorld)
                {
                    return Ok(());
                }
                self.movement.enqueue_character_motion_event(event);
                Ok(())
            }
            _ => unreachable!(),
        }
    }

    async fn handle_camera_command(&mut self, cmd: ClientCommand) -> Result<()> {
        match cmd {
            ClientCommand::StartClientCamera(request) => {
                if self.portal.activation.is_none()
                    && !matches!(self.conn.state, ClientState::InWorld)
                {
                    return Ok(());
                }
                let receipt = self.start_camera(request)?;
                log::info!(
                    "accepted client camera generation {} for player {:?}",
                    receipt.identity.camera_generation,
                    receipt.identity.player_guid
                );
                Ok(())
            }
            ClientCommand::SetClientCameraIntent(request) => {
                if self.portal.activation.is_some()
                    || !matches!(self.conn.state, ClientState::InWorld)
                {
                    return Ok(());
                }
                self.set_camera_intent(request).map(|_| ())
            }
            ClientCommand::SetClientCameraClearance(request) => {
                if self.portal.activation.is_some()
                    || !matches!(self.conn.state, ClientState::InWorld)
                {
                    return Ok(());
                }
                self.set_camera_clearance(request).map(|_| ())
            }
            ClientCommand::StopClientCamera(identity) => {
                self.stop_camera(identity);
                Ok(())
            }
            _ => unreachable!(),
        }
    }

    async fn handle_system_command(&mut self, cmd: ClientCommand) -> Result<()> {
        match cmd {
            ClientCommand::Ping => {
                log::info!(">>> Sending Ping");
                self.send_game_action(GameAction::PingRequest(Box::new(PingRequestActionData)))
                    .await
            }
            ClientCommand::RequestCurrentApplicationState => {
                log::info!(">>> Client requested current application snapshot");
                self.emit_current_application_snapshot();
                Ok(())
            }
            ClientCommand::AcknowledgeClientWorldReveal { world_generation } => {
                log::info!(
                    ">>> Client acknowledged world reveal for generation {}",
                    world_generation
                );
                self.acknowledge_world_reveal(world_generation).await
            }
            ClientCommand::QueryEntityDebugInfo(guid) => {
                log::info!(">>> Client requested Debug Snapshot for {}", guid);
                if let Some(entity) = self.world.get_visible_entity(guid) {
                    let snapshot_event =
                        crate::client::types::ClientViewEvent::EntityDebugInfoSnapshot {
                            entity: Box::new(entity.clone()),
                        };
                    let _ = self.client_view_event_tx.send(snapshot_event);
                }
                Ok(())
            }
            ClientCommand::Logout => self.logout().await,
            ClientCommand::Disconnect | ClientCommand::Quit => {
                log::info!("Disconnecting...");
                // First attempt a graceful logout from the world
                if matches!(self.conn.state, ClientState::InWorld) {
                    let _ = self
                        .session
                        .send_message(&GameMessage::CharacterLogOff)
                        .await;
                    // Small delay to allow logout to process? Or just proceed to session disconnect.
                    // AC usually waits for the Server's response, but here we can just fire and move on.
                }
                self.disconnect().await?;
                Ok(())
            }
            _ => unreachable!(),
        }
    }

    pub(in crate::client) async fn send_talk(&mut self, text: &str) -> Result<()> {
        self.send_game_action(GameAction::Talk(Box::new(TalkActionData {
            message: text.to_string(),
        })))
        .await
    }

    pub(in crate::client) async fn send_login_complete(&mut self) -> Result<()> {
        self.send_game_action(GameAction::LoginComplete(Box::new(LoginCompleteActionData)))
            .await
    }
}

#[cfg(test)]
mod tests {
    use crate::client::builder;
    use crate::client::control::{ClientCommandEnvelope, CommandAdmission, CommandRejection};
    use crate::client::types::{
        ActionResultReason, ActionResultSource, ActiveCharacterConfirmation, BusyOperationKind,
        CharacterManagementOperation, ClientCommand, ClientViewEvent,
    };
    use crate::client::{ClientRuntime, ClientState};
    use holtburger_common::position::WorldPosition;
    use holtburger_common::properties::{
        ObjectDescriptionFlag, PropertyDataId, PropertyInt, Usable,
        WorldObjectPropertyAccessorsMut as _,
    };
    use holtburger_common::{CharacterOption, CharacterOptions1, ConfirmationType, Guid};
    use holtburger_content::SoulEmoteCatalog;
    use holtburger_protocol::errors::WeenieError;
    use holtburger_protocol::messages::combat::CombatMode;
    use holtburger_protocol::messages::movement::MotionStance;
    use holtburger_protocol::messages::{
        CharacterCreateAppearanceData, CharacterCreateRequestData, CharacterEntry,
        SkillAdvancementClass,
    };
    use holtburger_world::RuntimeBodyResetCause;
    use holtburger_world::entity::{Entity, EntityMotionSnapshot, EntityNetworkMotion};
    use holtburger_world::motion::{LocalMotionFeedback, LocalMotionOutcome};
    use holtburger_world::spell::SpellCatalog;
    use holtburger_world::state::motion_resolution::test_support::{
        FIXTURE_STAND_COMMAND, explicit_motion_catalog,
    };
    use holtburger_world::state::{
        FellowshipDepartedMemberState, FellowshipLockEntryState, FellowshipLockState,
        FellowshipMemberState, FellowshipState, TradeSide, TradeState,
    };
    use holtburger_world::vendor::{CoreVendorItem, VendorState};
    use std::sync::Arc;
    use std::time::Instant;

    fn build_test_client() -> ClientRuntime {
        let mut client = builder::build_test_client(ClientState::InWorld);
        client.world.soul_emote_catalog = Arc::new(
            SoulEmoteCatalog::from_asset(&holtburger_dat::file_type::ChatPoseTable {
                id: holtburger_dat::file_type::ChatPoseTable::FILE_ID,
                chat_pose_hash: std::collections::HashMap::from([
                    ("wave".into(), "Wave".into()),
                    ("bow".into(), "BowDeepState".into()),
                ]),
                chat_emote_hash: std::collections::HashMap::from([(
                    "Wave".into(),
                    holtburger_dat::file_type::ChatEmoteData {
                        my_emote: "wave.".into(),
                        other_emote: "waves.".into(),
                    },
                )]),
            })
            .unwrap(),
        );
        client
    }

    #[tokio::test]
    async fn unavailable_allegiance_chat_never_substitutes_a_privileged_broadcast() {
        use crate::client::types::ChatChannelDestination;
        let mut client = build_test_client();
        client.turbine_chat.enabled = false;
        let mut events = client.subscribe_client_view_events();
        let before = client.session.game_action_sequence;
        client
            .handle_command(ClientCommand::ChannelMessage {
                channel: ChatChannelDestination::Allegiance,
                message: "hello".to_string(),
            })
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, before);
        assert!(matches!(
            events.try_recv().unwrap(),
            ClientViewEvent::ChatError { .. }
        ));
        assert!(matches!(client.conn.state, ClientState::InWorld));
        client
            .handle_command(ClientCommand::ChannelMessage {
                channel: ChatChannelDestination::AllegianceBroadcast,
                message: "notice".to_string(),
            })
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, before + 1);
    }

    #[tokio::test]
    async fn character_title_selection_is_optimistic_and_server_reconciled() {
        let mut client = build_test_client();
        let character = Guid(1);
        client
            .world
            .seed_local_player_entity(character, "Player", WorldPosition::default());
        client.character.described_character = Some(character);
        client.world.player.character_titles = Some([1].into_iter().collect());
        client.world.set_player_character_title(1);
        let mut views = client.subscribe_client_view_events();
        // Core does not enforce registry membership or require local title content.
        client
            .handle_command(ClientCommand::SetCharacterTitle {
                character,
                title_id: 999,
            })
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 1);
        assert_eq!(
            client
                .world
                .player_int_property(PropertyInt::CharacterTitleId),
            Some(999)
        );
        let mut published = false;
        while let Ok(event) = views.try_recv() {
            if let ClientViewEvent::CharacterSheetUpdated(Some(sheet)) = event {
                assert_eq!(sheet.title_selection.unwrap().selected_id, 999);
                published = true;
            }
        }
        assert!(published);
        let event = client.world.set_player_character_title(1);
        client.handle_world_event(&event);
        assert_eq!(
            client
                .character_sheet()
                .unwrap()
                .title_selection
                .as_ref()
                .unwrap()
                .selected_id,
            1
        );
        client
            .handle_command(ClientCommand::SetCharacterTitle {
                character: Guid(999),
                title_id: 42,
            })
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 1);
        client.conn.state = ClientState::EnteringWorld;
        client
            .handle_command(ClientCommand::SetCharacterTitle {
                character,
                title_id: 42,
            })
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 1);
        client.finish_disconnect(crate::ClientExitCause::ExplicitDisconnect);
        assert!(client.world.player.character_titles.is_none());
        assert!(client.character_sheet().is_none());
    }

    #[tokio::test]
    async fn book_page_request_rejects_a_replaced_character() {
        let mut client = build_test_client();
        client.world.player.guid = Guid(0x5000_0002);
        let error = client
            .handle_interaction_command(ClientCommand::ReadBookPage {
                player: Guid(0x5000_0001),
                book: Guid(0x6000_0042),
                page_index: 0,
            })
            .await
            .expect_err("stale character request must be rejected");
        assert!(error.to_string().contains("another character"));
    }

    fn seed_action_capable_player(client: &mut ClientRuntime, guid: Guid) {
        const MOTION_TABLE_ID: u32 = 0x0900_2001;
        client.world.set_motion_sequences(explicit_motion_catalog(
            MOTION_TABLE_ID,
            holtburger_protocol::messages::movement::MotionStance::NonCombat as u32,
            [
                holtburger_world::state::motion_resolution::test_support::FixtureCycle {
                    command: 0x4300_00ec,
                    velocity: None,
                    omega: None,
                },
            ],
            [],
        ));
        client
            .world
            .seed_local_player_entity(guid, "Player", WorldPosition::default());
        client
            .world
            .entities
            .get_mut(guid)
            .expect("seeded player should exist")
            .set_did_prop(PropertyDataId::MotionTable, Guid(MOTION_TABLE_ID));
    }

    #[tokio::test]
    async fn combat_toggle_waits_for_world_and_preserves_server_authority_and_use_busy() {
        let mut client = build_test_client();
        seed_action_capable_player(&mut client, Guid(1));
        // ACE initializes peace without requiring a CombatMode property in login data.
        assert_eq!(
            client.world.player_int_property(PropertyInt::CombatMode),
            None
        );
        client.conn.state = ClientState::EnteringWorld;
        client
            .handle_command(ClientCommand::ToggleCombatMode)
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 0);

        client.conn.state = ClientState::InWorld;
        assert!(
            client.arm_busy_operation(crate::client::PendingOperation::Use { source: Guid::NULL })
        );
        client
            .handle_command(ClientCommand::ToggleCombatMode)
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 1);
        assert_eq!(client.world.player_combat_mode(), CombatMode::NonCombat);
        assert_eq!(
            client.application_snapshot().combat_mode,
            CombatMode::NonCombat
        );
        assert_eq!(
            client
                .character
                .active_busy_operation
                .as_ref()
                .unwrap()
                .operation
                .kind(),
            BusyOperationKind::Use
        );

        client
            .world
            .entities
            .get_mut(Guid(1))
            .unwrap()
            .set_int_prop(PropertyInt::CombatMode, CombatMode::Melee as i32);
        client.handle_world_event(&holtburger_world::WorldEvent::CombatModeUpdated(
            CombatMode::Melee,
        ));
        client
            .handle_command(ClientCommand::ToggleCombatMode)
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 2);
        assert_eq!(client.world.player_combat_mode(), CombatMode::Melee);
    }

    #[tokio::test]
    async fn talk_is_forwarded_without_local_world_state() {
        let mut client = builder::build_test_client(ClientState::EnteringWorld);

        client
            .handle_command(ClientCommand::Talk("portal chat".to_string()))
            .await
            .unwrap();

        assert_eq!(client.session.game_action_sequence, 1);
        assert!(client.session.bytes_out > 0);
    }

    #[tokio::test]
    async fn component_targets_reject_other_characters_and_send_only_changed_rows() {
        let mut client = build_test_client();
        let character = Guid(1);
        let wcid = 689;
        let quantity = MAX_COMPONENT_TARGET;
        client.world.player.guid = character;
        client.character.described_character = Some(character);
        use crate::client::inventory::component_targets::{
            ComponentTargetChanges, ComponentTargetError, MAX_COMPONENT_TARGET,
        };
        use holtburger_content::spells::ComponentDefinition;
        let catalog = [(
            1,
            ComponentDefinition {
                wcid: Some(wcid),
                name: "Scarab".into(),
                icon: 0,
                category: None,
            },
        )]
        .into();
        let edit = ComponentTargetChanges::Edit {
            quantities: vec![(wcid, quantity)],
        };
        let command = |target| edit.clone().into_command(target, Some(&catalog)).unwrap();
        let (ack, admission) = tokio::sync::oneshot::channel();
        let mut stale = ClientCommandEnvelope::user(command(Guid(2)));
        stale.ack = Some(ack);
        client.handle_command_envelope(stale).await.unwrap();
        assert!(matches!(
            admission.await.unwrap(),
            CommandAdmission::Rejected(CommandRejection::Validation { .. })
        ));
        assert!(client.world.player.desired_comps.is_empty());
        let duplicate = ComponentTargetChanges::Edit {
            quantities: vec![(wcid, quantity), (wcid, 0)],
        };
        assert!(matches!(
            duplicate.into_command(character, Some(&catalog)),
            Err(ComponentTargetError::DuplicateTemplate)
        ));
        assert_eq!(client.session.game_action_sequence, 0);
        for _ in 0..2 {
            client.handle_command(command(character)).await.unwrap();
        }
        assert_eq!(client.world.player.desired_comps, vec![(wcid, quantity)]);
        assert_eq!(client.session.game_action_sequence, 1);
        let clear = ComponentTargetChanges::Clear
            .into_command(character, None)
            .unwrap();
        client.handle_command(clear).await.unwrap();
        assert!(client.world.player.desired_comps.is_empty());
        assert_eq!(client.session.game_action_sequence, 2);
    }

    #[tokio::test]
    async fn set_character_option_updates_world_state_and_projects_view_event() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();

        client
            .handle_command(ClientCommand::SetCharacterOption {
                option: CharacterOption::UseCraftingChanceOfSuccessDialog,
                value: true,
            })
            .await
            .unwrap();

        assert!(
            client
                .world
                .player
                .character_option_enabled(CharacterOption::UseCraftingChanceOfSuccessDialog)
        );
        assert_eq!(client.session.game_action_sequence, 1);
        assert!(client.session.bytes_out > 0);

        let mut saw_projection = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::PlayerOptionsUpdated { options }
                    if options
                        .options1
                        .contains(CharacterOptions1::USE_CRAFT_SUCCESS_DIALOG)
            ) {
                saw_projection = true;
                break;
            }
        }

        assert!(saw_projection);
    }

    #[tokio::test]
    async fn request_initial_view_state_does_not_emit_reference_data_events() {
        let mut client = build_test_client();
        client.world.spell_catalog = Arc::new(SpellCatalog::default());
        let mut events = client.subscribe_client_view_events();

        client
            .handle_command(ClientCommand::RequestCurrentApplicationState)
            .await
            .unwrap();

        let mut saw_reference_data_event = false;
        while let Ok(event) = events.try_recv() {
            if matches!(event, ClientViewEvent::PlayerSpellsUpdated { .. }) {
                saw_reference_data_event = true;
                break;
            }
        }
        assert!(!saw_reference_data_event);
    }

    #[tokio::test]
    async fn request_initial_view_state_projects_cached_fellowship_state() {
        let mut client = build_test_client();
        client.world.fellowship = Some(FellowshipState {
            name: "Raid Bus".to_string(),
            leader_guid: Some(Guid(0x5000_0001)),
            share_xp: true,
            even_share: false,
            open: true,
            is_locked: true,
            members: vec![FellowshipMemberState {
                guid: Guid(0x5000_0001),
                name: "Player".to_string(),
                level: 12,
                cached_cp: 0,
                cached_luminance: 0,
                max_health: 180,
                max_stamina: 150,
                max_mana: 120,
                current_health: 170,
                current_stamina: 140,
                current_mana: 110,
                share_loot: true,
            }],
            departed_members: vec![FellowshipDepartedMemberState {
                guid: Guid(0x5000_0044),
                departed_timestamp: 1_712_345_678,
            }],
            locks: vec![FellowshipLockEntryState {
                name: "Leader Lock".to_string(),
                lock: FellowshipLockState {
                    unknown_1: 1,
                    unknown_2: 2,
                    unknown_3: 3,
                    timestamp: 4,
                    sequence: 5,
                },
            }],
        });
        let mut events = client.subscribe_client_view_events();

        client
            .handle_command(ClientCommand::RequestCurrentApplicationState)
            .await
            .unwrap();

        let mut saw_fellowship = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::FellowshipStateUpdated { fellowship: Some(fellowship), .. }
                    if fellowship.name == "Raid Bus"
                        && fellowship.members.len() == 1
                        && fellowship.departed_members.len() == 1
                        && fellowship.locks.len() == 1
            ) {
                saw_fellowship = true;
                break;
            }
        }

        assert!(saw_fellowship);
    }

    #[tokio::test]
    async fn request_initial_view_state_projects_runtime_body_snapshot() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();

        client
            .handle_command(ClientCommand::RequestCurrentApplicationState)
            .await
            .unwrap();

        let mut saw_snapshot = false;
        while let Ok(event) = events.try_recv() {
            if matches!(event, ClientViewEvent::RuntimeBodySnapshot { .. }) {
                saw_snapshot = true;
                break;
            }
        }

        assert!(saw_snapshot);
    }

    #[tokio::test]
    async fn request_initial_view_state_projects_trade_and_vendor_snapshot() {
        let mut client = build_test_client();
        let player_guid = client.world.player.guid;
        let vendor_guid = Guid(0x7000_0001);

        client.world.vendor = Some(VendorState {
            vendor_guid,
            items: vec![CoreVendorItem {
                guid: Guid(0x7000_1001),
                wcid: 1234,
                ..CoreVendorItem::default()
            }],
            buy_multiplier: 1.0,
            sell_multiplier: 1.0,
            merchandise_item_types: 0xDEAD_BEEF,
            value_limits: Default::default(),
            alternate_currency_wcid: 0,
            alternate_currency_amount: 0,
            alternate_currency_name: String::from("Pyreals"),
        });
        client.world.trade = Some(TradeState {
            revision: 1,
            partner_guid: vendor_guid,
            initiator_guid: player_guid,
            self_side: TradeSide {
                guid: player_guid,
                accepted: false,
                items: vec![Guid(0x7000_2001)],
            },
            partner_side: TradeSide {
                guid: vendor_guid,
                accepted: false,
                items: vec![Guid(0x7000_2002)],
            },
        });

        let mut events = client.subscribe_client_view_events();

        client
            .handle_command(ClientCommand::RequestCurrentApplicationState)
            .await
            .unwrap();

        let mut saw_vendor = false;
        let mut saw_trade = false;
        while let Ok(event) = events.try_recv() {
            if let ClientViewEvent::ApplicationSnapshot(snapshot) = event {
                saw_vendor = snapshot.vendor.is_some();
                saw_trade = snapshot.trade.trade.is_some();
            }
        }

        assert!(saw_vendor);
        assert!(saw_trade);

        assert_eq!(
            ClientRuntime::resolve_appraisal_instance(&client.world, Guid(0x7000_1001)),
            Some(0)
        );
        client.world.vendor = None;
        assert_eq!(
            ClientRuntime::resolve_appraisal_instance(&client.world, Guid(0x7000_1001)),
            None
        );
    }

    #[tokio::test]
    async fn unusable_entities_reject_before_busy_and_allow_explicit_override() {
        for (flags, expected) in [
            (
                ObjectDescriptionFlag::DOOR,
                "You can't open or close this Door that way",
            ),
            (ObjectDescriptionFlag::empty(), "The Door cannot be used"),
        ] {
            let mut client = build_test_client();
            let guid = Guid(7);
            let mut entity = Entity::new(guid, "Door".into(), WorldPosition::default());
            entity.flags = flags;
            entity
                .properties
                .ints
                .insert(PropertyInt::ItemUseable, Usable::NO.bits() as i32);
            client.world.add_entity(entity);
            let mut events = client.subscribe_client_view_events();
            client
                .handle_command(ClientCommand::Use {
                    guid,
                    unrestricted: false,
                })
                .await
                .unwrap();
            assert_eq!(client.session.game_action_sequence, 0);
            assert!(client.character.active_busy_operation.is_none());
            assert!(std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(
                event,
                ClientViewEvent::ActionResult { source: ActionResultSource::Client, reason: ActionResultReason::General(message) } if message == expected
            )));
            client
                .handle_command(ClientCommand::Use {
                    guid,
                    unrestricted: true,
                })
                .await
                .unwrap();
            assert_eq!(client.session.game_action_sequence, 1);
            assert!(client.character.active_busy_operation.is_some());
            client
                .handle_command(ClientCommand::Use {
                    guid,
                    unrestricted: true,
                })
                .await
                .unwrap();
            assert_eq!(client.session.game_action_sequence, 1);
        }
    }

    #[tokio::test]
    async fn container_use_reports_progress_and_sends_the_wire_command() {
        let mut client = build_test_client();
        let guid = Guid(7);
        let mut entity = Entity::new(guid, "Locked chest".into(), WorldPosition::default());
        entity
            .flags
            .insert(holtburger_common::properties::ObjectDescriptionFlag::REQUIRES_PACK_SLOT);
        client.world.add_entity(entity);
        let mut events = client.subscribe_client_view_events();
        client
            .handle_command(ClientCommand::Use {
                guid,
                unrestricted: false,
            })
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 1);
        assert!(
            std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(
                event,
                ClientViewEvent::EntityUseFeedback(
                    holtburger_world::interaction::EntityUseFeedback::Using { .. }
                )
            ))
        );
        // Existing busy admission owns repeat rejection; it must not manufacture another local use.
        client
            .handle_command(ClientCommand::Use {
                guid,
                unrestricted: false,
            })
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 1);
        assert!(
            !std::iter::from_fn(|| events.try_recv().ok())
                .any(|event| matches!(event, ClientViewEvent::EntityUseFeedback(_)))
        );
    }

    #[tokio::test]
    async fn confirmation_receipts_reject_repeated_context_and_recover_exact_request() {
        for accepted in [false, true] {
            let mut client = build_test_client();
            let old =
                ActiveCharacterConfirmation::received(ConfirmationType::YesNo, 7, "Old?".into());
            let current =
                ActiveCharacterConfirmation::received(ConfirmationType::YesNo, 7, "New?".into());
            assert_ne!(old.request_id, current.request_id);
            client.character.active_confirmation = Some(current.clone());
            assert_eq!(
                client.application_snapshot().active_confirmation,
                Some(current.clone())
            );
            client
                .handle_command(ClientCommand::RespondToConfirmation {
                    request_id: old.request_id,
                    accepted,
                })
                .await
                .unwrap();
            assert_eq!(client.session.game_action_sequence, 0);
            assert_eq!(client.character.active_confirmation, Some(current.clone()));
            client
                .handle_command(ClientCommand::RespondToConfirmation {
                    request_id: current.request_id,
                    accepted,
                })
                .await
                .unwrap();
            assert_eq!(client.session.game_action_sequence, 1);
            assert!(client.application_snapshot().active_confirmation.is_none());
            // Duplicate UI submission cannot send the answer twice.
            client
                .handle_command(ClientCommand::RespondToConfirmation {
                    request_id: current.request_id,
                    accepted,
                })
                .await
                .unwrap();
            assert_eq!(client.session.game_action_sequence, 1);
        }
    }

    #[test]
    fn confirmations_retire_on_disconnect_but_survive_in_world_status() {
        let mut client = build_test_client();
        let confirmation =
            ActiveCharacterConfirmation::received(ConfirmationType::YesNo, 7, "Proceed?".into());
        client.character.active_confirmation = Some(confirmation.clone());
        client.set_state(ClientState::InWorld);
        assert_eq!(
            client.application_snapshot().active_confirmation,
            Some(confirmation)
        );
        client.finish_disconnect(crate::ClientExitCause::ExplicitDisconnect);
        assert!(client.application_snapshot().active_confirmation.is_none());
    }

    #[tokio::test]
    async fn respond_to_confirmation_uses_active_confirmation_state() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();
        client.character.active_confirmation = Some(ActiveCharacterConfirmation {
            request_id: 1,
            confirmation_type: ConfirmationType::CraftInteraction,
            context: 0xDEADBEEF,
            text: "Craft this item?".to_string(),
        });

        client
            .handle_command(ClientCommand::RespondToConfirmation {
                request_id: 1,
                accepted: true,
            })
            .await
            .unwrap();

        assert_eq!(client.session.game_action_sequence, 1);
        assert!(client.session.bytes_out > 0);
        assert!(client.character.active_confirmation.is_none());

        let mut saw_clear = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::ActiveCharacterConfirmationUpdated { confirmation: None }
            ) {
                saw_clear = true;
                break;
            }
        }

        assert!(saw_clear);
    }

    #[tokio::test]
    async fn swear_allegiance_sends_guid_directly() {
        let mut client = build_test_client();

        client
            .handle_command(ClientCommand::SwearAllegiance {
                target: Guid(0x5000_0042),
            })
            .await
            .unwrap();

        assert_eq!(client.session.game_action_sequence, 1);
        assert!(client.session.bytes_out > 0);
    }

    #[tokio::test]
    async fn select_character_resets_runtime_bodies_before_entering_world() {
        let mut client = builder::build_test_client(ClientState::Connected);
        let mut events = client.subscribe_client_view_events();
        let player_guid = Guid(0x5000_0001);
        let player_pose = WorldPosition {
            landblock_id: Guid(0x0102_0000),
            ..WorldPosition::default()
        };

        client.world.player.guid = player_guid;
        client.world.set_local_player_runtime_pose(player_pose);
        client.conn.state = ClientState::CharacterSelection;
        client.character_selection.characters = vec![CharacterEntry {
            guid: player_guid,
            name: "Player".to_string(),
            delete_time: 0,
        }];

        client
            .handle_command(ClientCommand::SelectCharacter(player_guid))
            .await
            .unwrap();

        let mut saw_reset = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::RuntimeBodiesReset {
                    cause: RuntimeBodyResetCause::TeleportOrWorldReset
                }
            ) {
                saw_reset = true;
                break;
            }
        }

        assert!(saw_reset);
        assert!(matches!(client.conn.state, ClientState::EnteringWorld));
    }

    #[tokio::test]
    async fn respond_to_confirmation_without_active_request_emits_client_action_result() {
        let mut client = build_test_client();
        let mut view_events = client.subscribe_client_view_events();

        client
            .handle_command(ClientCommand::RespondToConfirmation {
                request_id: 1,
                accepted: true,
            })
            .await
            .unwrap();

        let mut saw_result = false;
        while let Ok(event) = view_events.try_recv() {
            if let ClientViewEvent::ActionResult { source, reason } = event {
                assert_eq!(source, ActionResultSource::Client);
                assert_eq!(
                    reason,
                    ActionResultReason::General(
                        "That confirmation request is no longer active.".to_string(),
                    )
                );
                saw_result = true;
                break;
            }
        }

        assert!(saw_result);
    }

    #[tokio::test]
    async fn social_motion_death_refusal_preserves_its_specific_reason() {
        let mut client = build_test_client();
        seed_action_capable_player(&mut client, Guid(1));
        client
            .world
            .entities
            .get_mut(Guid(1))
            .unwrap()
            .network_motion = EntityNetworkMotion::Initialized(EntityMotionSnapshot {
            current_style: Some(MotionStance::NonCombat),
            forward_command: Some(
                holtburger_protocol::messages::movement::InterpretedMotionCommand::DEAD,
            ),
            ..EntityMotionSnapshot::default()
        });
        client
            .handle_command(ClientCommand::SoulEmote {
                token: "wave".into(),
                request_id: Some(7),
            })
            .await
            .unwrap();
        client
            .movement
            .tick(Instant::now(), &mut client.world, &mut client.session)
            .await
            .unwrap();
        assert_eq!(
            client.movement.take_authored_motion_rejections(),
            vec![WeenieError::Dead]
        );
        assert_eq!(
            client
                .movement
                .take_authored_request_feedback(&mut client.world),
            vec![LocalMotionFeedback {
                request_id: 7,
                outcome: LocalMotionOutcome::Refused
            }]
        );
    }

    #[tokio::test]
    async fn a_replacement_world_epoch_can_reuse_retired_request_identity() {
        let mut client = build_test_client();
        seed_action_capable_player(&mut client, Guid(1));
        client
            .handle_command(ClientCommand::SoulEmote {
                token: "wave".into(),
                request_id: Some(7),
            })
            .await
            .unwrap();
        let _prepared = client
            .movement
            .prepare_tick(Instant::now(), &mut client.world);
        client.bump_world_generation();
        client
            .movement
            .retire_movement_epoch(crate::client::steering::LocalNavigationOutcome::Teleported);
        client
            .handle_command(ClientCommand::SoulEmote {
                token: "wave".into(),
                request_id: Some(7),
            })
            .await
            .unwrap();
        client
            .movement
            .tick(Instant::now(), &mut client.world, &mut client.session)
            .await
            .unwrap();
        client
            .movement
            .advance_local_authored_motion(&mut client.world, std::time::Duration::from_millis(30))
            .unwrap();
        assert_eq!(
            client
                .movement
                .take_authored_request_feedback(&mut client.world),
            vec![
                LocalMotionFeedback {
                    request_id: 7,
                    outcome: LocalMotionOutcome::Accepted
                },
                LocalMotionFeedback {
                    request_id: 7,
                    outcome: LocalMotionOutcome::Unsupported
                },
            ]
        );
    }

    #[test]
    fn social_readiness_is_revoked_before_publishing_a_combat_mode_change() {
        let mut client = build_test_client();
        seed_action_capable_player(&mut client, Guid(1));
        client.publish_social_motion_readiness();
        let mut events = client.subscribe_client_view_events();
        client
            .world
            .entities
            .get_mut(Guid(1))
            .unwrap()
            .set_int_prop(PropertyInt::CombatMode, CombatMode::Magic as i32);
        client.handle_world_event(&holtburger_world::WorldEvent::CombatModeUpdated(
            CombatMode::Magic,
        ));
        assert!(matches!(
            events.try_recv().unwrap(),
            ClientViewEvent::SocialMotionReadyUpdated { ready: false }
        ));
        assert!(matches!(
            events.try_recv().unwrap(),
            ClientViewEvent::CombatModeUpdated {
                mode: CombatMode::Magic
            }
        ));
    }

    #[test]
    fn social_motion_readiness_requires_mode_and_motion_stance_to_agree() {
        let mut client = build_test_client();
        seed_action_capable_player(&mut client, Guid(1));
        assert!(client.world.player_social_motion_ready());
        client.world.player.last_server_motion_style = Some(MotionStance::Magic);
        assert!(!client.world.player_social_motion_ready());
        client.world.player.last_server_motion_style = Some(MotionStance::NonCombat);
        client
            .world
            .entities
            .get_mut(Guid(1))
            .unwrap()
            .set_int_prop(PropertyInt::CombatMode, CombatMode::Magic as i32);
        assert!(!client.world.player_social_motion_ready());
        client
            .world
            .entities
            .get_mut(Guid(1))
            .unwrap()
            .set_int_prop(PropertyInt::CombatMode, CombatMode::NonCombat as i32);
        assert!(client.world.player_social_motion_ready());
    }

    #[tokio::test]
    async fn server_stance_takeover_explicitly_cancels_an_uncommitted_emote() {
        let mut client = build_test_client();
        seed_action_capable_player(&mut client, Guid(1));
        client
            .handle_command(ClientCommand::SoulEmote {
                token: "wave".into(),
                request_id: Some(8),
            })
            .await
            .unwrap();
        // A stance packet can be processed after chat admission but before the movement tick.
        client
            .movement
            .admit_server_controlled_motion(None, Instant::now(), &mut client.world);
        client
            .movement
            .tick(Instant::now(), &mut client.world, &mut client.session)
            .await
            .unwrap();
        assert_eq!(
            client
                .movement
                .take_authored_request_feedback(&mut client.world),
            vec![LocalMotionFeedback {
                request_id: 8,
                outcome: LocalMotionOutcome::Cancelled
            }]
        );
        assert!(!client.world.has_local_authored_motion(Guid(1)));
    }

    #[tokio::test]
    async fn correlated_emote_exposes_selector_failure_without_stopping_the_client() {
        let mut client = build_test_client();
        seed_action_capable_player(&mut client, Guid(1));
        client
            .handle_command(ClientCommand::SoulEmote {
                token: "wave".into(),
                request_id: Some(7),
            })
            .await
            .unwrap();
        client
            .movement
            .tick(Instant::now(), &mut client.world, &mut client.session)
            .await
            .unwrap();
        client
            .movement
            .advance_local_authored_motion(&mut client.world, std::time::Duration::from_millis(30))
            .unwrap();
        assert_eq!(
            client
                .movement
                .take_authored_request_feedback(&mut client.world),
            vec![
                LocalMotionFeedback {
                    request_id: 7,
                    outcome: LocalMotionOutcome::Accepted
                },
                LocalMotionFeedback {
                    request_id: 7,
                    outcome: LocalMotionOutcome::Unsupported
                }
            ]
        );
        assert!(matches!(client.conn.state, ClientState::InWorld));
    }

    #[tokio::test]
    async fn soul_emote_command_sends_dedicated_game_action() {
        let mut client = build_test_client();
        let guid = Guid(0x5000_0001);
        seed_action_capable_player(&mut client, guid);

        client
            .handle_command(ClientCommand::SoulEmote {
                token: "wave".to_string(),
                request_id: None,
            })
            .await
            .unwrap();

        assert_eq!(client.session.game_action_sequence, 1);

        client
            .movement
            .tick(Instant::now(), &mut client.world, &mut client.session)
            .await
            .unwrap();

        assert_eq!(client.session.game_action_sequence, 2);
        assert!(client.session.bytes_out > 0);
        assert!(client.world.has_authored_motion_actions(guid));
    }

    #[tokio::test]
    async fn combat_soul_emotes_keep_chat_but_refuse_motion_without_sending_a_motion_packet() {
        for token in ["wave", "bow"] {
            let mut client = build_test_client();
            let guid = Guid(0x5000_0001);
            seed_action_capable_player(&mut client, guid);
            client.world.player.last_server_motion_style = Some(MotionStance::Magic);
            client
                .handle_command(ClientCommand::SoulEmote {
                    token: token.into(),
                    request_id: None,
                })
                .await
                .unwrap();
            let chat_bytes = client.session.bytes_out;
            assert_eq!(client.session.game_action_sequence, 1);
            client
                .movement
                .tick(Instant::now(), &mut client.world, &mut client.session)
                .await
                .unwrap();
            assert_eq!(client.session.game_action_sequence, 1);
            assert_eq!(client.session.bytes_out, chat_bytes);
            assert_eq!(
                client.movement.take_authored_motion_rejections(),
                vec![WeenieError::CantChatEmoteInCombat]
            );
            assert!(!client.world.has_local_authored_motion(guid));
            assert!(!client.world.has_authored_motion_actions(guid));
        }
    }

    #[tokio::test]
    async fn soul_emotes_preserve_one_shot_requests_and_replace_held_poses() {
        let mut client = build_test_client();
        let guid = Guid(0x5000_0001);
        seed_action_capable_player(&mut client, guid);
        for token in ["wave", "bow", "wave"] {
            client
                .handle_command(ClientCommand::SoulEmote {
                    token: token.into(),
                    request_id: None,
                })
                .await
                .unwrap();
        }
        client
            .movement
            .tick(Instant::now(), &mut client.world, &mut client.session)
            .await
            .unwrap();
        assert_eq!(
            client.session.game_action_sequence, 6,
            "each request sends its chat action and motion edge"
        );
        let runtime = client.world.motion_runtimes.get(guid).unwrap();
        assert_eq!(runtime.state().substate.raw(), FIXTURE_STAND_COMMAND);
        assert_eq!(
            runtime.action_count(),
            2,
            "neither one-shot edge is overwritten by its neighbor"
        );
        assert!(runtime.has_local_command());
    }

    #[tokio::test]
    async fn soul_emote_queue_overflow_reports_a_refusal_without_terminating_movement() {
        let mut client = build_test_client();
        seed_action_capable_player(&mut client, Guid(0x5000_0001));
        for _ in 0..=holtburger_world::motion::MAX_AUTHORED_ACTIONS {
            client
                .handle_command(ClientCommand::SoulEmote {
                    token: "wave".into(),
                    request_id: None,
                })
                .await
                .unwrap();
        }
        client
            .movement
            .tick(Instant::now(), &mut client.world, &mut client.session)
            .await
            .unwrap();
        assert_eq!(
            client.movement.take_authored_motion_rejections(),
            [WeenieError::TooManyActions]
        );
        assert!(client.movement.take_authored_motion_rejections().is_empty());
    }

    #[tokio::test]
    async fn explicit_stop_replaces_a_local_pose_without_needing_a_server_snapshot() {
        let mut client = build_test_client();
        let guid = Guid(0x5000_0001);
        seed_action_capable_player(&mut client, guid);
        let now = Instant::now();
        client
            .handle_command(ClientCommand::SoulEmote {
                token: "bow".into(),
                request_id: None,
            })
            .await
            .unwrap();
        client
            .movement
            .tick(now, &mut client.world, &mut client.session)
            .await
            .unwrap();
        client
            .movement
            .enqueue_drive_intent(crate::client::movement_types::PlayerDriveIntent::Stop, now);
        client
            .movement
            .tick(now, &mut client.world, &mut client.session)
            .await
            .unwrap();
        client
            .movement
            .advance_local_authored_motion(&mut client.world, std::time::Duration::from_millis(30))
            .unwrap();
        assert!(!client.world.has_local_authored_motion(guid));
        assert_ne!(
            client
                .world
                .motion_runtimes
                .state(guid)
                .unwrap()
                .substate
                .raw(),
            0x4300_00ec
        );
    }

    #[tokio::test]
    async fn soul_emote_without_player_identity_skips_only_local_motion() {
        let mut client = build_test_client();

        client
            .handle_command(ClientCommand::SoulEmote {
                token: "wave".to_string(),
                request_id: None,
            })
            .await
            .unwrap();
        client
            .movement
            .tick(Instant::now(), &mut client.world, &mut client.session)
            .await
            .unwrap();

        assert_eq!(client.session.game_action_sequence, 1);
        assert!(client.session.bytes_out > 0);
    }

    #[test]
    fn render_soul_emote_text_expands_possessive_placeholder() {
        assert_eq!(
            super::render_soul_emote_text("puts %p hands on %p hips."),
            "puts their hands on their hips."
        );
    }

    #[tokio::test]
    async fn soul_emote_command_rejects_unknown_token() {
        let mut client = build_test_client();
        let mut view_events = client.subscribe_client_view_events();

        client
            .handle_command(ClientCommand::SoulEmote {
                token: "ploop".to_string(),
                request_id: None,
            })
            .await
            .unwrap();

        assert_eq!(client.session.game_action_sequence, 0);
        assert_eq!(client.session.bytes_out, 0);

        let mut saw_result = false;
        while let Ok(event) = view_events.try_recv() {
            if let ClientViewEvent::ActionResult { source, reason } = event {
                assert_eq!(source, ActionResultSource::Client);
                assert_eq!(
                    reason,
                    ActionResultReason::General("Unknown soul emote token: ploop".to_string())
                );
                saw_result = true;
                break;
            }
        }

        assert!(saw_result);
    }

    fn character_creation_request() -> CharacterCreateRequestData {
        CharacterCreateRequestData {
            account_name: String::new(),
            unknown_constant: 1,
            heritage: 6,
            gender: 1,
            appearance: CharacterCreateAppearanceData {
                eyes: 0,
                nose: 0,
                mouth: 0,
                hair_color: 0,
                eye_color: 0,
                hair_style: 0,
                headgear_style: u32::MAX,
                headgear_color: 0,
                shirt_style: 0,
                shirt_color: 0,
                pants_style: 0,
                pants_color: 0,
                footwear_style: 0,
                footwear_color: 0,
                skin_hue: 1.0,
                hair_hue: 1.0,
                headgear_hue: 0.0,
                shirt_hue: 0.0,
                pants_hue: 0.0,
                footwear_hue: 0.0,
            },
            template_option: 0,
            strength_ability: 100,
            endurance_ability: 10,
            coordination_ability: 100,
            quickness_ability: 100,
            focus_ability: 10,
            self_ability: 10,
            character_slot: 0,
            class_id: 1,
            skill_advancement_classes: vec![SkillAdvancementClass::Untrained; 55],
            name: "Bestie".to_string(),
            start_area: 2,
            is_admin: false,
            is_sentinel: false,
        }
    }

    #[tokio::test]
    async fn character_admission_rejections_do_not_disconnect_or_send() {
        let mut client = builder::build_test_client(ClientState::Connected);
        client
            .handle_command(ClientCommand::CreateCharacter(Box::new(
                character_creation_request(),
            )))
            .await
            .unwrap();
        assert_eq!(client.conn.state, ClientState::Connected);
        assert_eq!(client.session.bytes_out, 0);
        assert!(matches!(
            client.application_snapshot().character_management,
            crate::client::types::CharacterManagementState::Rejected {
                operation: CharacterManagementOperation::Create,
                ..
            }
        ));

        client.conn.state = ClientState::CharacterSelection;
        client.character_selection.max_slots = 0;
        client
            .handle_command(ClientCommand::CreateCharacter(Box::new(
                character_creation_request(),
            )))
            .await
            .unwrap();
        assert_eq!(client.conn.state, ClientState::CharacterSelection);
        assert_eq!(client.session.bytes_out, 0);
        assert!(matches!(
            client.application_snapshot().character_management,
            crate::client::types::CharacterManagementState::Rejected { .. }
        ));
    }

    #[tokio::test]
    async fn pending_creation_blocks_duplicate_management_and_entry_without_losing_progress() {
        let mut client = builder::build_test_client(ClientState::CharacterSelection);
        let pending = crate::client::types::CharacterManagementState::Creating {
            name: "Bestie".into(),
        };
        client.character_selection.management = pending.clone();
        let guid = Guid(0x5000_0001);
        for command in [
            ClientCommand::CreateCharacter(Box::new(character_creation_request())),
            ClientCommand::DeleteCharacter { slot: 0 },
            ClientCommand::RestoreCharacter(guid),
            ClientCommand::SelectCharacter(guid),
        ] {
            client.handle_command(command).await.unwrap();
            assert_eq!(client.application_snapshot().character_management, pending);
        }
        assert_eq!(client.session.bytes_out, 0);
        assert_eq!(client.conn.state, ClientState::CharacterSelection);
    }

    #[tokio::test]
    async fn failed_creation_send_releases_the_pending_operation() {
        let mut client = builder::build_test_client(ClientState::CharacterSelection);
        client.character_selection.max_slots = 1;
        client.session = holtburger_session::Session::new_failing_send_test();
        assert!(
            client
                .handle_command(ClientCommand::CreateCharacter(Box::new(
                    character_creation_request()
                )))
                .await
                .is_err()
        );
        assert!(matches!(
            client.application_snapshot().character_management,
            crate::client::types::CharacterManagementState::Rejected {
                operation: CharacterManagementOperation::Create,
                ..
            }
        ));
        assert!(!client.character_selection.management.blocks_submission());
    }

    #[tokio::test]
    async fn create_character_command_sends_auth_message() {
        let mut client = builder::build_test_client(ClientState::CharacterSelection);
        client.character_selection.max_slots = 4;
        client.character_selection.characters = (0..3)
            .map(|slot| CharacterEntry {
                guid: Guid(0x5000_1234 + slot),
                name: format!("Character {slot}"),
                delete_time: 10,
            })
            .collect();

        client
            .handle_command(ClientCommand::CreateCharacter(Box::new(
                character_creation_request(),
            )))
            .await
            .unwrap();

        assert!(client.session.bytes_out > 0);
        assert_eq!(
            client.character_selection.management.pending_operation(),
            Some(CharacterManagementOperation::Create)
        );
    }

    #[tokio::test]
    async fn delete_character_command_sends_auth_message() {
        let mut client = builder::build_test_client(ClientState::CharacterSelection);
        client.character_selection.max_slots = 4;
        client.character_selection.characters = (0..3)
            .map(|slot| CharacterEntry {
                guid: Guid(0x5000_1234 + slot),
                name: format!("Character {slot}"),
                delete_time: 10,
            })
            .collect();

        client
            .handle_command(ClientCommand::DeleteCharacter { slot: 2 })
            .await
            .unwrap();

        assert!(client.session.bytes_out > 0);
        assert_eq!(
            client.character_selection.management.pending_operation(),
            Some(CharacterManagementOperation::Delete)
        );
    }

    #[tokio::test]
    async fn restore_character_command_sends_auth_message() {
        let mut client = builder::build_test_client(ClientState::CharacterSelection);
        client.character_selection.max_slots = 4;
        client.character_selection.characters = (0..3)
            .map(|slot| CharacterEntry {
                guid: Guid(0x5000_1234 + slot),
                name: format!("Character {slot}"),
                delete_time: 10,
            })
            .collect();

        client
            .handle_command(ClientCommand::RestoreCharacter(Guid(0x5000_1234)))
            .await
            .unwrap();

        assert!(client.session.bytes_out > 0);
        assert_eq!(
            client.character_selection.management.pending_operation(),
            Some(CharacterManagementOperation::Restore)
        );
    }

    #[tokio::test]
    async fn send_custom_game_action_opcode_rejected_when_not_in_world() {
        let mut client = builder::build_test_client(ClientState::CharacterSelection);
        let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
        client
            .handle_command_envelope(ClientCommandEnvelope {
                command: ClientCommand::SendCustomOpcode {
                    kind: crate::OutgoingCustomOpcodeKind::GameAction,
                    opcode: 0x00FA_CE01,
                    payload: vec![1, 2, 3],
                },
                origin: crate::ControlSource::Automation,
                ack: Some(ack_tx),
            })
            .await
            .unwrap();
        assert_eq!(
            ack_rx.await.unwrap(),
            CommandAdmission::Rejected(CommandRejection::NotInWorld)
        );
        assert_eq!(client.session.bytes_out, 0);
    }

    #[tokio::test]
    async fn overlapping_busy_command_is_not_sent_to_wire() {
        let mut client = build_test_client();

        client
            .handle_command(ClientCommand::Use {
                guid: Guid(42),
                unrestricted: true,
            })
            .await
            .unwrap();

        assert_eq!(client.session.game_action_sequence, 1);

        client
            .handle_command(ClientCommand::Use {
                guid: Guid(43),
                unrestricted: true,
            })
            .await
            .unwrap();

        assert_eq!(client.session.game_action_sequence, 1);
        assert!(matches!(
            client.character.active_busy_operation,
            Some(crate::client::PendingBusyOperation {
                operation: crate::client::PendingOperation::Use { source: Guid(42) },
                ..
            })
        ));
    }

    #[tokio::test]
    async fn submit_progression_intent_quotes_submits_and_guards_atomically() {
        use crate::{ClientProgressionFeedback, ClientProgressionRejection};
        use holtburger_common::properties::{PropertyInt64, WorldObjectPropertyAccessorsMut};
        use holtburger_dat::file_type::XpTable;
        use holtburger_world::progression::{ProgressionIntent, StatTarget};
        use holtburger_world::stats::{Attribute, AttributeType};
        use std::sync::Arc;

        let mut client = build_test_client();
        let player = Guid(0x5000_0001);
        client
            .world
            .seed_local_player_entity(player, "Player", WorldPosition::default());
        client
            .world
            .player_entity_mut()
            .expect("seeded player")
            .properties
            .set_int64_prop(PropertyInt64::AvailableExperience, 500);
        client.world.xp_table = Arc::new(XpTable {
            attribute_xp_list: vec![0, 100, 300, 600],
            ..XpTable::default()
        });
        client.world.player.attributes.insert(
            AttributeType::StrengthAttr,
            Attribute {
                attr_type: AttributeType::StrengthAttr,
                ranks: 1,
                max_ranks: 3,
                start: 10,
                spent_xp: 100,
                next_rank_xp: Some(300),
                base: 11,
                current: 11,
                breakdown: Default::default(),
            },
        );
        client.character.described_character = Some(player);
        let mut events = client.subscribe_client_view_events();

        let intent = ProgressionIntent::Raise {
            target: StatTarget::Attribute(AttributeType::StrengthAttr),
            ranks: 1,
        };
        // Read-only quote matches before submission without mutating scope_id.
        let readonly_quote = client.evaluate_progression_readonly(intent).unwrap();
        assert_eq!(readonly_quote.xp_spent, 200);
        assert_eq!(readonly_quote.resulting_ranks, 2);

        // First atomic submission succeeds without any prior EvaluateProgression call.
        client
            .handle_command(ClientCommand::SubmitProgressionIntent(intent))
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 1);

        let mut saw_submitted = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::ProgressionFeedback(ClientProgressionFeedback::Submitted {
                    target: StatTarget::Attribute(AttributeType::StrengthAttr)
                })
            ) {
                saw_submitted = true;
            }
        }
        assert!(saw_submitted, "expected Submitted progression feedback");

        // Second immediate submission is rejected by the per-target guard.
        assert_eq!(
            client.evaluate_progression_readonly(intent),
            Err(crate::client::progression::ClientProgressionUnavailable::AwaitingTargetUpdate)
        );
        client
            .handle_command(ClientCommand::SubmitProgressionIntent(intent))
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 1);

        let mut saw_rejected = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::ProgressionFeedback(ClientProgressionFeedback::Rejected {
                    reason: ClientProgressionRejection::AwaitingTargetUpdate,
                    ..
                })
            ) {
                saw_rejected = true;
            }
        }
        assert!(saw_rejected, "expected guarded target rejection");
    }
}
