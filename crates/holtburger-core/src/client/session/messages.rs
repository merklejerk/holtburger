use crate::client::{ClientRuntime, ClientWorldActivationState, types::*};
use anyhow::Result;
use holtburger_common::properties::WorldObjectExt as _;
use holtburger_common::sequence::is_newer_u16;
use holtburger_common::{ConfirmationType, Guid};
use holtburger_protocol::errors::{CharacterError, WeenieError};
use holtburger_protocol::messages::*;
use holtburger_protocol::opcodes::GameOpcode;
use holtburger_protocol::traits::ProtocolUnpack;
use holtburger_world::entity::Entity;
use holtburger_world::{AuthoritativePoseEffect, AuthoritativePoseResetCause, WorldEvent};
use std::time::Instant;

fn confirmation_done_requires_auto_response(confirmation_type: ConfirmationType) -> bool {
    matches!(
        confirmation_type,
        ConfirmationType::AlterSkill
            | ConfirmationType::AlterAttribute
            | ConfirmationType::CraftInteraction
            | ConfirmationType::Augmentation
            | ConfirmationType::YesNo
    )
}

impl ClientRuntime {
    /// Correlates object turns with an operation that already owns target-facing presentation.
    fn suppresses_local_target_turn(&self, data: &MovementEventData) -> bool {
        if data.guid != self.world.player.guid || data.is_autonomous {
            return false;
        }
        let MovementTypeData::TurnToObject(turn) = &data.data else {
            return false;
        };
        let active_op = self
            .character
            .active_busy_operation
            .as_ref()
            .filter(|pending| pending.deadline > std::time::Instant::now())
            .map(|pending| &pending.operation);
        let casting_target = match active_op {
            Some(crate::client::PendingOperation::SpellCast {
                target: Some(target),
            }) => Some(*target),
            _ => None,
        };
        let intentional_item_use = matches!(
            active_op,
            Some(
                crate::client::PendingOperation::Use { .. }
                    | crate::client::PendingOperation::UseWithTarget { .. }
                    | crate::client::PendingOperation::GuardedUse { .. }
            )
        );
        // Stationary, grounded spell casts retain retail animated TurnToObject so the caster turns
        // smoothly toward the target; suppress when turning would interrupt active/queued local
        // steering, manual drive, targeted jump, airborne motion, or active missile fire on its
        // target (without blocking intentional item/door/portal use while holding a bow).
        let suppress_cast_turn = casting_target == Some(turn.target)
            && (self.movement.has_local_movement_or_pending()
                || self.targeted_jump.active_snapshot().is_some()
                || self.player_is_airborne());
        let suppress_missile_turn = !intentional_item_use
            && self.combat_engagement.active_missile_target() == Some(turn.target);
        suppress_cast_turn || suppress_missile_turn
    }

    fn apply_local_position_authority(
        &mut self,
        position: holtburger_common::position::WorldPosition,
        known_teleport_sequence: u16,
        known_force_position_sequence: u16,
        teleport_sequence: u16,
        force_position_sequence: u16,
        discontinuity_already_handled: bool,
    ) -> Vec<WorldEvent> {
        // PlayerTeleport establishes the destination epoch before ACE sends its position. That
        // makes the destination packet look same-epoch, even though portal activation requires
        // one unconditional runtime reset to the destination pose.
        let installs_teleport_destination =
            self.portal.activation.as_ref().is_some_and(|activation| {
                matches!(
                    activation.phase,
                    crate::client::ClientWorldActivationPhase::TeleportAwaitingDestination
                )
            });
        let reset_cause = if installs_teleport_destination
            || is_newer_u16(teleport_sequence, known_teleport_sequence)
        {
            Some(AuthoritativePoseResetCause::Teleport)
        } else if is_newer_u16(force_position_sequence, known_force_position_sequence) {
            Some(AuthoritativePoseResetCause::ForcedReposition)
        } else {
            None
        };
        let events = match reset_cause {
            Some(cause) => self
                .world
                .apply_player_pose_effect(AuthoritativePoseEffect::Reset {
                    pose: position,
                    cause,
                }),
            None => self.world.set_player_position(position),
        };
        if let Some(cause) = reset_cause {
            self.movement.reset_navigation_progress();
            let nav_outcome = match cause {
                AuthoritativePoseResetCause::Teleport => {
                    crate::client::steering::LocalNavigationOutcome::Teleported
                }
                AuthoritativePoseResetCause::ForcedReposition
                | AuthoritativePoseResetCause::WorldReset
                | AuthoritativePoseResetCause::MissingCellRecovery => {
                    crate::client::steering::LocalNavigationOutcome::InterruptedByServer
                }
            };
            self.retire_local_movement_goals(
                nav_outcome,
                crate::client::targeted_jump::TargetedJumpOutcome::Teleported,
            );
        }

        if installs_teleport_destination {
            self.portal
                .activation
                .as_mut()
                .expect("teleport destination requires an active activation")
                .phase = crate::client::ClientWorldActivationPhase::TeleportDestinationInstalled;
        }
        if reset_cause.is_some() && !discontinuity_already_handled && !installs_teleport_destination
        {
            self.reset_camera();
            if let Some(coordinator) = self.collision_coordinator.as_mut() {
                coordinator.invalidate();
            }
            self.bump_world_generation();
            let _ = self
                .client_view_event_tx
                .send(ClientViewEvent::PresentationDiscontinuity {
                    world_generation: self.conn.world_generation,
                    kind: ClientPresentationDiscontinuityKind::ForcedReposition,
                });
        }

        events
    }

    pub(in crate::client) async fn begin_world_entry_transition(&mut self) -> Result<()> {
        let player_guid = self.character_selection.character_id.ok_or_else(|| {
            anyhow::anyhow!("cannot enter the world without a selected character")
        })?;
        self.retire_character_state(false);
        self.begin_contracts();
        self.begin_squelch();
        // ACE Session.InitSessionForWorldLogin restarts this character's event stamps at one.
        self.character.event_ordering = Some(
            crate::client::event_ordering::GameEventOrdering::new(player_guid),
        );
        self.refresh_spell_inspection_context();
        self.start_world_activation_with_reset(
            ClientWorldActivationState::InitialEntry,
            player_guid,
        );
        Ok(())
    }

    async fn enter_world(&mut self) -> Result<()> {
        if self.conn.state == ClientState::InWorld && self.portal.activation.is_none() {
            return Ok(());
        }

        // Synthetic/non-network callers may still feed StartGame directly. Real network entry
        // remains gated by `try_complete_world_activation`; this fallback preserves the broad
        // TUI authority API when no activation has been started.
        if self.portal.activation.is_some() {
            return self.try_complete_world_activation().await;
        }
        self.establish_attack_repeat_policy().await?;
        self.set_state(ClientState::InWorld);
        self.sync_fellowship_updates().await?;
        self.emit_current_application_snapshot();
        Ok(())
    }

    pub(in crate::client) async fn handle_world_events(
        &mut self,
        initial_events: Vec<WorldEvent>,
    ) -> Result<()> {
        let mut pending_events = initial_events;
        let mut sheet_changed = false;

        while !pending_events.is_empty() {
            let teleport_batch = pending_events
                .iter()
                .any(|event| matches!(event, WorldEvent::TeleportStarted { .. }));
            let discontinuity_already_handled = pending_events.iter().any(|event| {
                matches!(event, WorldEvent::RuntimeBodiesReset { .. } | WorldEvent::TeleportStarted { .. })
                    || matches!(event, WorldEvent::ForcedReposition { guid, .. } if *guid == self.world.player.guid)
            });
            let mut follow_up_events = Vec::new();
            // Enter portal space before publishing any replacement pose from this packet. The
            // world has already retired outgoing motion; projecting it under the old lifecycle
            // lets a frontend render a standing player before capturing its outgoing frame.
            // Consume the lifecycle edge here exactly once, including its generation change.
            for event in &pending_events {
                if matches!(event, WorldEvent::TeleportStarted { .. }) {
                    self.handle_runtime_world_event_with_context(event, teleport_batch);
                }
            }
            // Packet-scoped authority/control effects must finish mutating the canonical runtime
            // before any event in this batch projects a dynamic entity view. Otherwise an
            // `EntityMoved` upsert can publish the newly authoritative pose before the local
            // correction/reset effect has established its runtime consequence.
            for event in &pending_events {
                match event {
                    WorldEvent::SelfMotionAcknowledged { sequence, reason } => {
                        self.movement.record_server_control_sequence(*sequence);
                        if *reason
                            == holtburger_world::events::SelfMotionAcknowledgement::TargetFacing
                        {
                            self.movement
                                .admit_server_gesture(Instant::now(), &mut self.world);
                            self.flush_navigation_completions();
                            self.publish_local_movement_state_if_changed();
                        }
                    }
                    WorldEvent::SelfServerControlledMotion(data) => {
                        if self.world.player_is_dead() {
                            self.reset_combat_engagement();
                            self.retire_targeted_jump(
                                crate::client::targeted_jump::TargetedJumpOutcome::Cancelled,
                            );
                        }
                        if holtburger_world::entity::EntityMotionDirective::from_movement_event(
                            data,
                        )
                        .is_some()
                        {
                            self.cancel_rest_posture();
                        }
                        if self.server_motion_interrupts_combat(data) {
                            self.interrupt_combat_for_movement();
                        }
                        self.movement
                            .record_server_control_sequence(data.server_control_sequence);
                        let admission =
                            crate::client::simulation::handle_server_controlled_movement(
                                data,
                                &mut self.movement,
                                &mut self.world,
                            );
                        if admission
                            == crate::client::simulation::ServerMotionAdmission::DisplacesLocalMovement
                        {
                            self.retire_queued_targeted_jump(
                                crate::client::targeted_jump::TargetedJumpOutcome::Cancelled,
                            );
                            let _ = self
                                .client_view_event_tx
                                .send(ClientViewEvent::LocalMovementDisplaced);
                        }
                        self.flush_navigation_completions();
                        self.publish_local_movement_state_if_changed();
                    }
                    WorldEvent::SelfUpdatePosition {
                        position,
                        known_teleport_sequence,
                        known_force_position_sequence,
                        teleport_sequence,
                        force_position_sequence,
                        ..
                    } => {
                        self.movement
                            .record_force_position_sequence(*force_position_sequence);
                        follow_up_events.extend(self.apply_local_position_authority(
                            *position,
                            *known_teleport_sequence,
                            *known_force_position_sequence,
                            *teleport_sequence,
                            *force_position_sequence,
                            discontinuity_already_handled,
                        ));
                    }
                    WorldEvent::SelfAutonomousPosition {
                        position,
                        known_teleport_sequence,
                        known_force_position_sequence,
                        teleport_sequence,
                        force_position_sequence,
                        server_control_sequence,
                    } => {
                        self.movement.record_autonomous_position_sequences(
                            *teleport_sequence,
                            *force_position_sequence,
                            *server_control_sequence,
                        );
                        follow_up_events.extend(self.apply_local_position_authority(
                            *position,
                            *known_teleport_sequence,
                            *known_force_position_sequence,
                            *teleport_sequence,
                            *force_position_sequence,
                            discontinuity_already_handled,
                        ));
                    }
                    _ => {}
                }
            }

            for event in &pending_events {
                if matches!(event, WorldEvent::TeleportStarted { .. }) {
                    continue;
                }
                sheet_changed |= self.world_event_changes_character_sheet(event);
                self.handle_runtime_world_event_with_context(event, teleport_batch);
                let admitted_guid = match event {
                    WorldEvent::EntitySpawned(entity)
                    | WorldEvent::EntityReplaced(entity)
                    | WorldEvent::PlayerInfo(entity) => Some(entity.guid),
                    WorldEvent::EntityScenePlacementChanged {
                        guid, placement, ..
                    } if !matches!(
                        placement,
                        holtburger_world::ResolvedScenePlacement::Unresolved(_)
                    ) =>
                    {
                        Some(*guid)
                    }
                    _ => None,
                };
                if let Some(guid) = admitted_guid {
                    self.replay_entity_cues(guid)?;
                }
            }

            pending_events = follow_up_events;
        }

        self.finish_character_world_events(sheet_changed);
        self.advance_pending_combat_mode_resync().await?;
        self.try_complete_world_activation().await?;
        Ok(())
    }

    pub(in crate::client) async fn handle_message(
        &mut self,
        data: &[u8],
    ) -> Result<Vec<WorldEvent>> {
        if self.conn.state == ClientState::Disconnected {
            return Ok(Vec::new());
        }
        #[cfg(feature = "runtime-fixture")]
        if let Some(capture) = &mut self.runtime_fixture {
            capture.record(
                crate::client::runtime_fixture::RuntimeFixtureInput::Message(data.to_vec()),
            );
        }
        if let Some(ref dump_dir) = self.message_dump_dir {
            let path = dump_dir.join(format!("{:05}.bin", self.conn.message_counter));
            std::fs::write(path, data)?;
            self.conn.message_counter += 1;
        }

        if data.starts_with(
            &(holtburger_protocol::opcodes::GameOpcode::GameEvent as u32).to_le_bytes(),
        ) {
            let header = GameEventHeader::unpack(data, &mut 4)
                .ok_or_else(|| anyhow::anyhow!("Truncated game-event ordering header"))?;
            if let Some(ordering) = &mut self.character.event_ordering
                && header.target == ordering.target()
            {
                let ready = ordering.receive(header.sequence, data, Instant::now())?;
                let mut events = Vec::new();
                for data in ready {
                    events.extend(self.handle_ordered_message(&data).await?);
                }
                return Ok(events);
            }
        }
        self.handle_ordered_message(data).await
    }

    /// Only ordered character events or independent messages may mutate client authority.
    async fn handle_ordered_message(&mut self, data: &[u8]) -> Result<Vec<WorldEvent>> {
        let mut offset = 0;
        let message = <GameMessage as ProtocolUnpack>::unpack(data, &mut offset);
        if message.is_none() {
            let opcode = data.first_chunk::<4>().copied().map(u32::from_le_bytes);
            if let Some(opcode) = opcode
                && matches!(
                    GameOpcode::from_repr(opcode),
                    Some(
                        GameOpcode::CharacterError
                            | GameOpcode::AccountBoot
                            | GameOpcode::AccountBanned
                    )
                )
            {
                let diagnostic = format!("Malformed server lifecycle reply 0x{opcode:08X}");
                self.fail_connection(
                    crate::client::ConnectionFailureCause::Local {
                        operation: crate::client::ConnectionOperation::ServerTraffic,
                        diagnostic: diagnostic.clone(),
                    },
                    ClientExitCause::RuntimeFailure,
                );
                anyhow::bail!(diagnostic);
            }
            let opcode_str =
                opcode.map_or_else(|| "Unknown".to_string(), |opcode| format!("0x{opcode:08X}"));
            log::warn!(
                "Failed to unpack GameMessage {} ({} bytes): {:02X?}",
                opcode_str,
                data.len(),
                data
            );
            return Ok(Vec::new());
        }
        let message = message.unwrap();
        // After F653 retires the character, only account/lifecycle replies may cross the
        // gap before ACE sends the refreshed roster. Late world packets cannot restore it.
        if self.conn.state == ClientState::LoggingOut
            && self.world.player.guid == Guid::NULL
            && !matches!(
                message,
                GameMessage::CharacterList(_)
                    | GameMessage::ServerName(_)
                    | GameMessage::CharacterError(_)
                    | GameMessage::AccountBoot(_)
                    | GameMessage::AccountBanned(_)
            )
        {
            return Ok(Vec::new());
        }

        // ACE sends no world baseline after an entry refusal. Until a new entry is
        // explicitly requested, late character traffic must not recreate activation/state.
        if self.conn.state == ClientState::CharacterSelection
            && self.character_selection.entry_rejection.is_some()
            && !matches!(
                message,
                GameMessage::CharacterList(_)
                    | GameMessage::ServerName(_)
                    | GameMessage::CharacterError(_)
                    | GameMessage::AccountBoot(_)
                    | GameMessage::AccountBanned(_)
                    | GameMessage::CharacterCreateResponse(_)
                    | GameMessage::CharacterDeleteResponse
                    | GameMessage::ServerMessage(_)
            )
        {
            return Ok(Vec::new());
        }

        log::debug!("GameMessage: {:?}", message);

        if !matches!(
            self.conn.state,
            ClientState::EnteringWorld | ClientState::InWorld
        ) && let GameMessage::GameEvent(event) = &message
            && matches!(
                event.event,
                GameEvent::StartBarber(_)
                    | GameEvent::SendClientContractTrackerTable(_)
                    | GameEvent::SendClientContractTracker(_)
                    | GameEvent::FriendsListUpdate(_)
                    | GameEvent::SetSquelchDb(_)
                    | GameEvent::AllegianceUpdate(_)
                    | GameEvent::AllegianceUpdateDone(_)
                    | GameEvent::AllegianceUpdateAborted(_)
                    | GameEvent::AllegianceLoginNotification(_)
                    | GameEvent::FellowshipFullUpdate(_)
                    | GameEvent::FellowshipUpdateFellow(_)
                    | GameEvent::FellowshipQuit(_)
                    | GameEvent::FellowshipDismiss(_)
                    | GameEvent::FellowshipDisband
            )
        {
            return Ok(Vec::new());
        }

        // Housing replies have no request ID. Outside an active character lifetime,
        // late replies cannot restore the previous character's replacement facts.
        if !matches!(
            self.conn.state,
            ClientState::EnteringWorld | ClientState::InWorld
        ) && let GameMessage::GameEvent(event) = &message
            && matches!(
                event.event,
                GameEvent::HouseData(_)
                    | GameEvent::HouseProfile(_)
                    | GameEvent::HouseStatus(_)
                    | GameEvent::UpdateRentTime(_)
                    | GameEvent::UpdateRentPayment(_)
                    | GameEvent::UpdateHar(_)
                    | GameEvent::HouseTransaction(_)
                    | GameEvent::AvailableHouses(_)
            )
        {
            log::debug!("Discarding housing reply outside a character lifetime");
            return Ok(Vec::new());
        }

        if let GameMessage::ServerName(data) = &message {
            self.conn.world_name = Some(data.name.clone());
            let _ = self
                .client_view_event_tx
                .send(ClientViewEvent::WorldNameUpdated(data.name.clone()));
        }

        // A deletion can retire a missing-object placeholder before a create ever arrives.
        if let GameMessage::ObjectDelete(data) = &message {
            self.portal.confirm_inventory_request_item(data.guid);
            if self.world.entities.get(data.guid).is_none() {
                self.character.entity_cue_inbox.remove(data.guid);
            }
        }

        if let GameMessage::InventoryRemoveObject(data) = &message {
            self.portal.confirm_inventory_request_item(data.object_guid);
            self.observe_auto_merge_removal(data.object_guid);
        }
        if let GameMessage::SetStackSize(data) = &message {
            self.portal.confirm_inventory_request_item(data.object_guid);
        }
        if let GameMessage::GameEvent(event) = &message
            && let GameEvent::PlayerDescription(description) = &event.event
            && description.guid != self.world.player.guid
        {
            self.clear_busy_operation();
            self.reset_container_access();
            self.character.recent_deaths.clear();
        }
        if let GameMessage::GameEvent(event) = &message {
            self.observe_trade_reply(&event.event);
            self.observe_allegiance_reply(&event.event);
        }
        let previous_container_root = self.world.world_container().root();

        self.observe_death_count(&message);

        // Pass to world state for tracking positioning and spawning
        let world_events = if let GameMessage::UpdateMotion(data) = &message
            && self.suppresses_local_target_turn(data)
        {
            // RETAIL DIVERGENCE: Retail behavior is to install non-autonomous target turns.
            // Installing them interrupts held movement/jump during mobile casting or mobile
            // missile fire. Scope: local TurnToObject matching an outstanding cast while actively
            // moving/airborne, or a sent missile target; stationary grounded casts retain retail
            // animated TurnToObject. World death policy takes precedence.
            let mut events = Vec::new();
            self.world.admit_self_motion(data, true, &mut events);
            events
        } else {
            self.world.handle_message_at(&message, Instant::now())
        };
        if let GameMessage::GameEvent(event) = &message
            && let GameEvent::PlayerDescription(description) = &event.event
        {
            self.character.described_character = Some(description.guid);
        }
        self.handle_world_events(world_events.clone()).await?;
        self.advance_appraisals(Instant::now()).await?;
        if self.conn.state == ClientState::InWorld
            && self.allegiance_refresh_required(&world_events)
        {
            self.query_allegiance().await?;
        }
        if world_events
            .iter()
            .any(|event| matches!(event, WorldEvent::HousingRefreshRequired))
        {
            self.query_home().await?;
        }
        self.observe_container_message(&message, previous_container_root)
            .await?;
        self.reconcile_housing_payment();
        self.advance_housing_access_query(Instant::now()).await?;

        match message {
            GameMessage::UpdatePosition(_) => Ok(()),
            GameMessage::UpdateMotion(_) => Ok(()),
            GameMessage::AutonomousPosition(_) => Ok(()),
            GameMessage::CharacterLogOff => {
                // Retail ExecuteLogOff retires the character, retaining login. ACE
                // Session.SendFinalLogOffMessages follows this ACK with a fresh roster.
                if matches!(
                    self.conn.state,
                    ClientState::InWorld | ClientState::EnteringWorld | ClientState::LoggingOut
                ) {
                    self.retire_logged_out_character();
                }
                Ok(())
            }
            GameMessage::CharacterList(data) => {
                self.conn.authenticating = false;
                self.retire_character_session(false);
                self.character_selection.replace_roster(&data);
                self.turbine_chat.enabled = data.use_turbine_chat;
                if !data.use_turbine_chat {
                    self.turbine_chat.channels = None;
                }

                log::info!("Character List for account: {}", data.account_name);
                for (i, c) in self.character_selection.characters.iter().enumerate() {
                    log::info!("  [{}] {} (0x{:08X})", i + 1, c.name, c.guid);
                }

                self.set_state(ClientState::CharacterSelection);
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::CharacterList(
                        self.character_selection.characters.clone(),
                    ));
                Ok(())
            }
            GameMessage::CharacterCreateResponse(data) => {
                let operation = self.character_selection.accept_character_response(&data);
                if operation.is_some() {
                    self.emit_character_management();
                    self.send_status_event();
                }
                let _ =
                    self.client_view_event_tx
                        .send(ClientViewEvent::CharacterManagementResponse {
                            operation,
                            response: (*data).clone(),
                        });
                Ok(())
            }
            GameMessage::CharacterDeleteResponse => {
                if matches!(
                    self.character_selection.management,
                    CharacterManagementState::Deleting
                ) {
                    self.character_selection.management = CharacterManagementState::Idle;
                    self.emit_character_management();
                }
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::CharacterDeleteResponse);
                Ok(())
            }
            GameMessage::CharacterEnterWorldServerReady => {
                if let Some(guid) = self.character_selection.character_id
                    && !self.character_selection.enter_world_sent
                {
                    let account = self.character_selection.account_name.clone();
                    self.character_selection
                        .send_character_enter_world(guid, account, &mut self.session)
                        .await
                        .inspect_err(|error| {
                            self.fail_connection(
                                crate::client::ConnectionFailureCause::Local {
                                    operation: crate::client::ConnectionOperation::ServerTraffic,
                                    diagnostic: format!("{error:#}"),
                                },
                                ClientExitCause::RuntimeFailure,
                            )
                        })?;
                    self.character_selection.enter_world_sent = true;
                }
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::CharacterEnterWorldServerReady);
                Ok(())
            }
            GameMessage::GameEvent(ev) => match &ev.event {
                GameEvent::StartBarber(payload) => self.start_barber(payload),
                GameEvent::PlayerDescription(_) | GameEvent::StartGame => {
                    if self.conn.state == ClientState::EnteringWorld {
                        self.enter_world().await?;
                    }
                    Ok(())
                }
                GameEvent::PingResponse(_) => {
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::PingResponse);
                    Ok(())
                }
                GameEvent::ViewContents(_data) => Ok(()),
                GameEvent::Tell(data) => {
                    let _ = self.client_view_event_tx.send(ClientViewEvent::Tell {
                        speaker: ChatSpeaker::from_guid(
                            data.sender_name.clone(),
                            Guid(data.sender_id),
                        ),
                        message: data.message.clone(),
                        chat_type: data.chat_type.into(),
                    });
                    Ok(())
                }
                GameEvent::ChannelBroadcast(data) => {
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::ChannelMessage {
                            channel: ChatChannelInfo::legacy(data.channel),
                            speaker: ChatSpeaker::unknown(data.sender_name.clone()),
                            message: data.message.clone(),
                        });
                    Ok(())
                }
                GameEvent::SetTurbineChatChannels(data) => {
                    self.turbine_chat.channels = Some((**data).clone());
                    Ok(())
                }
                GameEvent::PopupString(data) => {
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::PopupString {
                            message: data.message.clone(),
                        });
                    Ok(())
                }
                GameEvent::CharacterConfirmationRequest(data) => {
                    self.character.active_confirmation =
                        Some(ActiveCharacterConfirmation::received(
                            data.confirmation_type,
                            data.context,
                            data.text.clone(),
                        ));
                    self.emit_active_character_confirmation_updated();
                    Ok(())
                }
                GameEvent::CharacterConfirmationDone(data) => {
                    if let Some(confirmation) =
                        self.character
                            .active_confirmation
                            .clone()
                            .filter(|confirmation| {
                                confirmation.confirmation_type == data.confirmation_type
                                    && confirmation.context == data.context
                            })
                    {
                        if confirmation_done_requires_auto_response(confirmation.confirmation_type)
                        {
                            self.session
                                .send_action(GameAction::ConfirmationResponse(Box::new(
                                    ConfirmationResponseActionData {
                                        confirmation_type: confirmation.confirmation_type,
                                        context: confirmation.context,
                                        accepted: false,
                                    },
                                )))
                                .await?;
                        }

                        self.character.active_confirmation = None;
                        self.emit_active_character_confirmation_updated();
                    }
                    Ok(())
                }
                GameEvent::CommunicationTransientString(data) => {
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::TransientString {
                            message: data.message.clone(),
                        });
                    Ok(())
                }
                GameEvent::AttackDone(data) => {
                    let outcome = self.observe_attack_done(data.error, Instant::now());
                    let feedback = crate::client::types::CombatFeedback::AttackDone { outcome };
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::CombatFeedback(feedback));
                    Ok(())
                }
                GameEvent::AttackerNotification(data) => {
                    let now = Instant::now();
                    let context = self.attribute_combat_outcome(&data.defender_name, now);
                    let attribution = context.attribution;
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::CombatFeedback(
                            crate::client::types::CombatFeedback::AttackerNotification {
                                context,
                                defender_name: data.defender_name.clone(),
                                damage_type: data.damage_type,
                                health_percent: data.health_percent,
                                damage: data.damage,
                                critical_hit: data.critical_hit,
                                attack_conditions: data.attack_conditions,
                            },
                        ));
                    self.emit_attributed_combat_observation(attribution, now);
                    Ok(())
                }
                GameEvent::DefenderNotification(data) => {
                    self.world
                        .record_player_attacker_by_name(&data.attacker_name, Instant::now());
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::CombatFeedback(
                            crate::client::types::CombatFeedback::DefenderNotification {
                                attacker_name: data.attacker_name.clone(),
                                damage_type: data.damage_type,
                                health_percent: data.health_percent,
                                damage: data.damage,
                                damage_location: data.damage_location,
                                critical_hit: data.critical_hit,
                                attack_conditions: data.attack_conditions,
                            },
                        ));
                    Ok(())
                }
                GameEvent::EvasionAttackerNotification(data) => {
                    let now = Instant::now();
                    let context = self.attribute_combat_outcome(&data.defender_name, now);
                    let attribution = context.attribution;
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::CombatFeedback(
                            crate::client::types::CombatFeedback::EvasionAttackerNotification {
                                context,
                                defender_name: data.defender_name.clone(),
                            },
                        ));
                    self.emit_attributed_combat_observation(attribution, now);
                    Ok(())
                }
                GameEvent::EvasionDefenderNotification(data) => {
                    self.world
                        .record_player_attacker_by_name(&data.attacker_name, Instant::now());
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::CombatFeedback(
                            crate::client::types::CombatFeedback::EvasionDefenderNotification {
                                attacker_name: data.attacker_name.clone(),
                            },
                        ));
                    Ok(())
                }
                GameEvent::CombatCommenceAttack => {
                    self.observe_attack_commenced();
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::CombatFeedback(
                            crate::client::types::CombatFeedback::AttackCommenced,
                        ));
                    Ok(())
                }
                GameEvent::VictimNotification(data) => {
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::CombatFeedback(
                            crate::client::types::CombatFeedback::VictimNotification {
                                death_message: data.death_message.clone(),
                            },
                        ));
                    Ok(())
                }
                GameEvent::KillerNotification(data) => {
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::CombatFeedback(
                            crate::client::types::CombatFeedback::KillerNotification {
                                death_message: data.death_message.clone(),
                            },
                        ));
                    Ok(())
                }
                GameEvent::WeenieError(data) => {
                    self.note_busy_error(data.error, None);
                    self.emit_action_result(
                        ActionResultSource::Wire,
                        ActionResultReason::Weenie(data.error, None),
                    );
                    Ok(())
                }
                GameEvent::WeenieErrorWithString(data) => {
                    self.note_busy_error(data.error, Some(data.parameter.clone()));
                    self.emit_action_result(
                        ActionResultSource::Wire,
                        ActionResultReason::Weenie(data.error, Some(data.parameter.clone())),
                    );
                    Ok(())
                }
                GameEvent::InventoryPutObjInContainer(data) => {
                    self.observe_vendor_transfer(data.item_guid, data.container_guid);
                    self.portal.confirm_inventory_request_item(data.item_guid);
                    self.portal.equipment_set.confirmed_removal(data.item_guid);
                    Ok(())
                }
                GameEvent::WieldObject(data) => {
                    self.portal.confirm_inventory_request_item(data.object_guid);
                    self.portal.equipment_set.confirmed_wield(data.object_guid);
                    Ok(())
                }
                GameEvent::InventoryPutObjectIn3D(data) => {
                    self.portal.confirm_inventory_request_item(data.object_guid);
                    Ok(())
                }
                GameEvent::InventoryServerSaveFailed(data) => {
                    // Retail substitutes the previous pending inventory request item when the
                    // server sends `Guid::NULL` (e.g. quest-timer pickup rejections).
                    let item_guid = if data.item_guid.is_null() {
                        self.portal
                            .take_fallback_inventory_request_item(Instant::now())
                            .unwrap_or(Guid::NULL)
                    } else {
                        self.portal.confirm_inventory_request_item(data.item_guid);
                        data.item_guid
                    };
                    if data.error == WeenieError::TradeAiRefuseEmote {
                        let _ = self
                            .client_view_event_tx
                            .send(ClientViewEvent::InventoryItemExamined { item_guid });
                    } else {
                        self.observe_vendor_failure(item_guid, data.error);
                        let equipment_owned = self.reject_equipment_item(item_guid, data.error);
                        let inventory_owned =
                            self.reject_inventory_operation_item(item_guid, data.error);
                        let equipment_set_owned =
                            self.reject_equipment_set_item(item_guid, data.error);
                        if !equipment_owned && !inventory_owned && !equipment_set_owned {
                            self.emit_action_result(
                                ActionResultSource::Wire,
                                ActionResultReason::InventoryServerSaveFailed {
                                    item_guid,
                                    error: data.error,
                                },
                            );
                        }
                    }
                    Ok(())
                }
                GameEvent::UseDone(data) => {
                    self.finish_busy_operation_from_use_done(data.error).await?;
                    Ok(())
                }
                GameEvent::TradeFailure(data) => {
                    if self.world.trade.is_some() {
                        let message = if data.reason == WeenieError::None {
                            "The server refused that trade item.".into()
                        } else {
                            crate::errors::format_weenie_error(data.reason, None)
                        };
                        self.report_trade_failure(message);
                    }
                    Ok(())
                }
                GameEvent::RegisterTrade(data) => {
                    let partner_guid = if data.initiator == self.world.player.guid {
                        data.partner
                    } else {
                        data.initiator
                    };
                    let partner_name = self
                        .world
                        .entities
                        .get(partner_guid)
                        .map(|e: &Entity| e.name().to_string())
                        .unwrap_or_else(|| format!("0x{:08X}", partner_guid.0));
                    let message = format!("Trade started with {}.", partner_name);
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::ServerMessage {
                            combat_outcome: None,
                            message: message.clone(),
                            chat_type: (ChatMessageType::System as u32).into(),
                        });
                    Ok(())
                }
                GameEvent::SalvageOperationsResult(data) => {
                    use holtburger_common::{properties::MaterialType, stats::SkillType};
                    let skill = SkillType::from_repr(data.skill).map_or_else(
                        || format!("skill {}", data.skill),
                        |skill| skill.to_string(),
                    );
                    for row in &data.results {
                        let material = MaterialType::from_repr(row.material).map_or_else(
                            || format!("material {}", row.material),
                            |material| material.to_string(),
                        );
                        let _ = self
                            .client_view_event_tx
                            .send(ClientViewEvent::ServerMessage {
                                combat_outcome: None,
                                message: format!(
                                    "You obtain {} {} (workmanship {:.2}) using {}.",
                                    row.units, material, row.workmanship, skill
                                ),
                                chat_type: (ChatMessageType::Salvaging as u32).into(),
                            });
                    }
                    if data.augmentation_bonus > 0 {
                        let _ = self
                            .client_view_event_tx
                            .send(ClientViewEvent::ServerMessage {
                                combat_outcome: None,
                                message: format!(
                                    "Your augmentation has given you a return bonus of {}%!",
                                    data.augmentation_bonus
                                ),
                                chat_type: (ChatMessageType::Salvaging as u32).into(),
                            });
                    }
                    for guid in &data.rejected {
                        let name = self
                            .world
                            .entities
                            .get(*guid)
                            .map_or_else(|| guid.to_string(), |item| item.name().to_string());
                        let _ = self
                            .client_view_event_tx
                            .send(ClientViewEvent::ServerMessage {
                                combat_outcome: None,
                                message: format!("The {name} was not suitable for salvaging."),
                                chat_type: (ChatMessageType::Salvaging as u32).into(),
                            });
                    }
                    Ok(())
                }
                GameEvent::QueryItemManaResponse(data) => {
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::ItemManaResponse {
                            target: data.target,
                            mana: data.mana,
                            success: data.success,
                        });
                    Ok(())
                }
                GameEvent::Unknown(opcode, payload) => {
                    self.emit_custom_opcode(
                        crate::IncomingCustomOpcodeKind::GameEvent,
                        *opcode,
                        payload.clone(),
                    );
                    Ok(())
                }
                _ => Ok(()),
            },
            GameMessage::PlayerCreate(data) => {
                let player_id = data.guid;
                self.world.player.guid = player_id;
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::LocalPlayerEstablished {
                        player_guid: player_id,
                    });

                // Early fellowship packets can precede PlayerCreate. Refresh actor permissions
                // with the retained roster instead of waiting for another server party update.
                if self.world.fellowship.is_some() {
                    self.emit_fellowship_state_updated();
                }

                if self.portal.activation.is_none() {
                    self.start_world_activation_with_reset(
                        ClientWorldActivationState::InitialEntry,
                        player_id,
                    );
                } else if let Some(activation) = self.portal.activation.as_ref()
                    && activation.player_guid != player_id
                {
                    // The server's PlayerCreate is the first exact local-player identity. Keep
                    // the selected identity in the activation so a mismatched response cannot
                    // silently retarget the barrier to a different character.
                    log::error!(
                        "PlayerCreate identity 0x{:08X} disagrees with activation character 0x{:08X}",
                        player_id.0,
                        activation.player_guid.0
                    );
                }

                let name = self
                    .character_selection
                    .characters
                    .iter()
                    .find(|c| c.guid == player_id)
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| {
                        // try search by character_id if we have it
                        if let Some(char_id) = self.character_selection.character_id {
                            self.character_selection
                                .characters
                                .iter()
                                .find(|c| c.guid == char_id)
                                .map(|c| c.name.clone())
                                .unwrap_or_else(|| "Unknown".to_string())
                        } else {
                            "Unknown".to_string()
                        }
                    });

                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::PlayerEntered {
                        guid: player_id,
                        name: name.clone(),
                    });

                self.try_complete_world_activation().await?;
                Ok(())
            }
            GameMessage::PlayerKilled(data) => {
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::CombatFeedback(
                        crate::client::types::CombatFeedback::PlayerKilled {
                            death_message: data.death_message.clone(),
                            victim_id: data.victim_id,
                            killer_id: data.killer_id,
                        },
                    ));
                Ok(())
            }
            GameMessage::PlayerTeleport(data) => {
                log::info!(
                    "Portal transition started (seq: {})",
                    data.teleport_sequence
                );
                // `WorldState::handle_message` already emitted the paired reset and
                // `TeleportStarted` edge above. Its batch handler owns the one activation
                // generation; starting another transition here would make a single server
                // teleport observable as two generations.
                Ok(())
            }
            GameMessage::PrivateUpdatePropertyInt(_) | GameMessage::PublicUpdatePropertyInt(_) => {
                Ok(())
            }
            GameMessage::PlaySound(data) => {
                self.observe_lock_sound(data.target, data.sound_id);
                self.route_entity_cue(
                    data.target,
                    crate::client::entity_cues::PendingEntityCue::Sound {
                        sound_id: data.sound_id,
                        volume: data.volume,
                    },
                )
            }
            GameMessage::PlayScriptId(data) => self.route_entity_cue(
                data.target,
                crate::client::entity_cues::PendingEntityCue::Script(
                    crate::ClientDynamicScriptInvocation::DirectScript {
                        script_id: data.script_id,
                    },
                ),
            ),
            GameMessage::PlayScript(data) => self.route_entity_cue(
                data.target,
                crate::client::entity_cues::PendingEntityCue::Script(
                    crate::ClientDynamicScriptInvocation::TableCue {
                        cue: data.script_cue,
                        intensity: data.intensity,
                    },
                ),
            ),
            GameMessage::GameAction(data) => self.handle_game_action(&data.action).await,
            GameMessage::ServerMessage(data) => {
                let now = Instant::now();
                let chat_type = data.chat_type.into();
                self.observe_recall_server_message(chat_type, &data.message);
                let combat_outcome =
                    self.interpret_server_combat_text(chat_type, &data.message, now);
                let attribution = match &combat_outcome {
                    Some(crate::client::types::ServerTextCombatOutcome::Outgoing {
                        context,
                        ..
                    }) => Some(context.attribution),
                    Some(crate::client::types::ServerTextCombatOutcome::SelfSpellResisted {
                        ..
                    })
                    | None => None,
                };
                let _ = self
                    .client_view_event_tx
                    .send(ClientViewEvent::ServerMessage {
                        combat_outcome,
                        message: data.message.clone(),
                        chat_type: data.chat_type.into(),
                    });
                if let Some(attribution) = attribution {
                    self.emit_attributed_combat_observation(attribution, now);
                }
                Ok(())
            }
            GameMessage::CharacterError(data) => {
                let error = crate::client::CharacterErrorCode::from(data.error_id);
                log::warn!("Server character error: {error}");
                if error == crate::client::CharacterErrorCode::Known(CharacterError::None) {
                    return Ok(Vec::new());
                }
                if self.conn.authenticating
                    || matches!(
                        error,
                        crate::client::CharacterErrorCode::Known(
                            CharacterError::Logon
                                | CharacterError::ServerCrash1
                                | CharacterError::ServerCrash2
                        )
                    )
                {
                    self.fail_connection(
                        crate::client::ConnectionFailureCause::Character(error),
                        ClientExitCause::ServerDisconnect,
                    );
                    return Ok(Vec::new());
                }
                let pending_initial_entry = self.conn.state == ClientState::EnteringWorld
                    && self.world.player.guid == Guid::NULL
                    && self.portal.activation.as_ref().is_some_and(|activation| {
                        matches!(
                            activation.phase,
                            crate::client::ClientWorldActivationPhase::InitialEntry
                        )
                    });
                if pending_initial_entry {
                    // ACE CharacterHandler refuses these before InitSessionForWorldLogin.
                    if matches!(
                        error,
                        crate::client::CharacterErrorCode::Known(
                            CharacterError::LogonServerFull
                                | CharacterError::EnterGameCharacterNotOwned
                                | CharacterError::EnterGameCharacterInWorld
                                | CharacterError::EnterGameGeneric
                                | CharacterError::EnterGameCouldntPlaceCharacter
                        )
                    ) {
                        self.reject_world_entry(error);
                    } else {
                        self.fail_connection(
                            crate::client::ConnectionFailureCause::Character(error),
                            ClientExitCause::ServerDisconnect,
                        );
                    }
                    return Ok(Vec::new());
                }
                if self.conn.state == ClientState::CharacterSelection
                    && let Some(operation) = self.character_selection.management.pending_operation()
                {
                    self.character_selection
                        .reject(operation, error.to_string());
                    self.emit_character_management();
                }
                self.emit_action_result(
                    ActionResultSource::Wire,
                    ActionResultReason::Character(error),
                );
                if error == crate::client::CharacterErrorCode::Known(CharacterError::Logoff)
                    && self.conn.state == ClientState::LoggingOut
                    && self.world.player.guid != Guid::NULL
                {
                    self.set_state(ClientState::InWorld);
                }
                Ok(())
            }
            GameMessage::AccountBoot(data) => {
                self.fail_connection(
                    crate::client::ConnectionFailureCause::AccountBoot(data.reason),
                    ClientExitCause::ServerDisconnect,
                );
                Ok(())
            }
            GameMessage::AccountBanned(data) => {
                self.fail_connection(
                    crate::client::ConnectionFailureCause::AccountBanned(*data),
                    ClientExitCause::ServerDisconnect,
                );
                Ok(())
            }
            GameMessage::DddInterrogation => {
                let resp =
                    GameMessage::DddInterrogationResponse(Box::new(DddInterrogationResponseData {
                        language: 1,
                        lists: Vec::new(),
                    }));
                self.session.send_message(&resp).await.inspect_err(|error| {
                    self.fail_connection(
                        crate::client::ConnectionFailureCause::Local {
                            operation: crate::client::ConnectionOperation::ServerTraffic,
                            diagnostic: format!("{error:#}"),
                        },
                        ClientExitCause::RuntimeFailure,
                    )
                })
            }
            GameMessage::ServerName(_data) => Ok(()),
            GameMessage::HearSpeech(data) => {
                let sender = if data.sender_name.is_empty() {
                    "You".to_string()
                } else {
                    data.sender_name.clone()
                };
                let _ = self.client_view_event_tx.send(ClientViewEvent::Chat {
                    speaker: ChatSpeaker::from_guid(sender, Guid(data.sender)),
                    message: data.message.clone(),
                    chat_type: data.chat_type.into(),
                });
                Ok(())
            }
            GameMessage::HearRangedSpeech(data) => {
                let _ = self.client_view_event_tx.send(ClientViewEvent::Chat {
                    speaker: ChatSpeaker::from_guid(data.sender_name.clone(), Guid(data.sender)),
                    message: data.message.clone(),
                    chat_type: data.chat_type.into(),
                });
                Ok(())
            }
            GameMessage::EmoteText(data) => {
                let _ = self.client_view_event_tx.send(ClientViewEvent::Emote {
                    speaker: ChatSpeaker::from_guid(data.sender_name.clone(), Guid(data.sender)),
                    text: data.text.clone(),
                });
                Ok(())
            }
            GameMessage::SoulEmote(data) => {
                let _ = self.client_view_event_tx.send(ClientViewEvent::SoulEmote {
                    speaker: ChatSpeaker::from_guid(data.sender_name.clone(), Guid(data.sender)),
                    text: data.text.clone(),
                });
                Ok(())
            }
            GameMessage::TurbineChat(data) => {
                if let TurbineChatPayload::EventSendToRoom {
                    channel,
                    sender_name,
                    message,
                    chat_type,
                    sender_id,
                    ..
                } = &data.payload
                {
                    let channel_info =
                        ChatChannelInfo::turbine(*channel, *chat_type, data.dispatch_type);
                    let _ = self
                        .client_view_event_tx
                        .send(ClientViewEvent::ChannelMessage {
                            channel: channel_info,
                            speaker: ChatSpeaker::from_guid(sender_name.clone(), Guid(*sender_id)),
                            message: message.clone(),
                        });
                }
                Ok(())
            }
            GameMessage::Unknown(opcode, payload) => {
                self.emit_custom_opcode(crate::IncomingCustomOpcodeKind::Message, opcode, payload);
                Ok(())
            }
            _ => Ok(()),
        }?;

        if self.portal.equipment_operation.is_some() {
            self.advance_equipment_change(Instant::now()).await?;
        }
        self.publish_entity_facts();
        Ok(world_events)
    }

    fn emit_custom_opcode(
        &self,
        kind: crate::IncomingCustomOpcodeKind,
        opcode: u32,
        payload: Vec<u8>,
    ) {
        if payload.len() <= crate::MAX_CUSTOM_OPCODE_INCOMING_BYTES {
            let _ = self
                .client_view_event_tx
                .send(ClientViewEvent::CustomOpcode {
                    kind,
                    opcode,
                    payload,
                });
        } else {
            log::warn!(
                "Dropping oversized incoming custom {kind:?} 0x{opcode:08X} ({} bytes)",
                payload.len()
            );
        }
    }

    async fn handle_game_action(&mut self, _data: &GameAction) -> Result<()> {
        // `LoginComplete` is a client action (opcode 0x00A1), not a server completion echo. The
        // active lifecycle is published by `try_complete_world_activation` after the outbound
        // action succeeds; waiting for an inbound mirror would leave the client in portal space.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DynamicEntityEvent;
    use crate::client::movement_types::{CharacterDrive, PlayerDriveIntent};
    use crate::client::{ClientState, PendingOperation, builder};
    use holtburger_common::position::WorldPosition;
    use holtburger_common::properties::{
        PropertyDataId, PropertyInt64, PropertyString, PropertyUpdate,
        WorldObjectPropertyAccessorsMut,
    };
    use holtburger_common::{
        CharacterOptions1, CharacterOptions2, ConfirmationType, Quaternion, Vector3,
    };
    use holtburger_content::MotionSequenceCatalog;
    use holtburger_dat::file_type::animation::{Animation, AnimationFlags};
    use holtburger_dat::file_type::motion_table::{
        AnimData, MotionData, MotionDataFlags, MotionTable,
    };
    use holtburger_dat::file_type::setup_model::AnimationFrame;
    use holtburger_protocol::errors::WeenieError;
    use holtburger_protocol::messages::movement::{
        InterpretedMotionState, MotionItem, MotionStance, MovementStateFlags, TurnToHeading,
        TurnToObject, TurnToParameters,
    };
    use holtburger_protocol::traits::ProtocolPack;
    use holtburger_world::WorldEvent;
    use holtburger_world::motion::MotionCommand;
    use holtburger_world::player::PlayerCharacterOptions;
    use holtburger_world::state::motion_resolution::test_support::FIXTURE_STAND_COMMAND;
    use holtburger_world::stats::{Skill, SkillType, TrainingLevel};
    use std::collections::HashMap;
    use std::time::Duration;

    fn build_test_client() -> ClientRuntime {
        builder::build_test_client(ClientState::Connected)
    }

    fn encode_message(message: &GameMessage) -> Vec<u8> {
        let mut encoded = Vec::new();
        message.pack(&mut encoded);
        encoded
    }

    #[tokio::test]
    async fn death_retires_combat_and_suppressed_motion_only_advances_control_sequence() {
        let mut client = build_test_client();
        let guid = Guid(0x5000_0001);
        client
            .world
            .seed_local_player_entity(guid, "Local", WorldPosition::default());
        client.combat_engagement.begin(
            Guid(2),
            ClientAttackProfile::Missile {
                height: AttackHeight::Medium,
                accuracy: 0.5,
            },
            Instant::now(),
            std::time::Duration::ZERO,
        );
        let packet = MovementEventData {
            guid,
            object_instance_sequence: 0,
            movement_sequence: 1,
            server_control_sequence: 1,
            is_autonomous: false,
            movement_type: MovementType::Invalid,
            motion_flags: 0,
            current_style: MotionStance::NonCombat.interpreted(),
            data: MovementTypeData::Invalid(MovementInvalid {
                state: InterpretedMotionState {
                    flags: MovementStateFlags::FORWARD_COMMAND,
                    forward_command: Some(InterpretedMotionCommand::DEAD),
                    ..Default::default()
                },
                ..Default::default()
            }),
        };
        client
            .handle_message(&encode_message(&GameMessage::UpdateMotion(Box::new(
                packet.clone(),
            ))))
            .await
            .unwrap();
        assert!(client.combat_engagement.status().desired.is_none());
        let mut fresh = packet;
        fresh.server_control_sequence = 2;
        fresh.movement_sequence = 2;
        fresh.current_style = MotionStance::BowCombat.interpreted();
        fresh.data = MovementTypeData::Invalid(MovementInvalid::default());
        client
            .handle_message(&encode_message(&GameMessage::UpdateMotion(Box::new(fresh))))
            .await
            .unwrap();
        assert!(client.world.player_is_dead());
        assert_eq!(client.world.player.server_control_sequence, 2);
        assert!(!client.movement.has_server_controlled_motion());
        client.conn.state = ClientState::InWorld;
        client
            .handle_combat_command(
                crate::client::control::ControlSource::User,
                ClientCommand::BeginCombatEngagement {
                    target: Guid(2),
                    intent_sequence: 1,
                    profile: ClientAttackProfile::Missile {
                        height: AttackHeight::Medium,
                        accuracy: 0.5,
                    },
                },
            )
            .await
            .unwrap();
        assert!(client.combat_engagement.status().desired.is_none());
    }

    #[tokio::test]
    async fn relog_restores_wire_cooldowns_before_inventory_descriptions_arrive() {
        use holtburger_common::properties::{
            InventoryEntryKind, ItemType, ObjectDescriptionFlag, WeenieHeaderFlag,
            WeenieHeaderFlag2,
        };
        use holtburger_protocol::messages::magic::Enchantment;
        use holtburger_protocol::messages::{
            DescriptionVectorFlag, EnchantmentMask, ObjectDescriptionData,
        };
        use holtburger_protocol::opcodes::GameEventOpcode;
        use holtburger_world::{
            entity_facts::EntityDescription, item_cooldowns::ItemCooldownDefinition,
        };

        let player = Guid(0x5000_0001);
        let item = Guid(0x8000_0001);
        let mut client = build_test_client();
        for start_time in [-12.0, -20.0] {
            client.character_selection.character_id = Some(player);
            client.begin_world_entry_transition().await.unwrap();
            let mut events = client.subscribe_client_view_events();
            let cooldown = Enchantment {
                spell_id: 0x8000 | 213,
                layer: 1,
                spell_category: 0x8000,
                has_spell_set_id: 1,
                spell_set_id: Some(0),
                start_time,
                duration: 45.0,
                ..Default::default()
            };
            // Author ACE's login registry explicitly: PlayerDescription's existing packer
            // writes an empty registry, so a roundtrip through it cannot test this path.
            // ACE GameEventPlayerDescription.cs and Network/Structure/EnchantmentRegistry.cs.
            let mut body = Vec::new();
            for word in [
                0u32,
                1,
                DescriptionVectorFlag::ENCHANTMENT.bits(),
                1,
                EnchantmentMask::COOLDOWN.bits(),
                1,
            ] {
                word.pack(&mut body);
            }
            cooldown.pack(&mut body);
            // Empty options, options1, spell list, spell filters, then the owned-item roster.
            for word in [0u32, 0, 0, 0, 1] {
                word.pack(&mut body);
            }
            item.pack(&mut body);
            (InventoryEntryKind::Item as u32).pack(&mut body);
            0u32.pack(&mut body); // No equipped objects.
            let message = GameMessage::GameEvent(Box::new(GameEventMessage {
                target: player,
                sequence: 1,
                event: GameEvent::Unknown(GameEventOpcode::PlayerDescription as u32, body),
            }));
            client
                .handle_message(&encode_message(&message))
                .await
                .unwrap();
            let restored = client.application_snapshot().enchantments.unwrap();
            assert_eq!(restored.cooldowns.len(), 1);
            let timer = restored.cooldowns[0];
            assert_eq!(timer.group_id, 213);
            assert!(
                timer.remaining_seconds > 0.0
                    && timer.remaining_seconds <= cooldown.duration + start_time
            );
            assert!(std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(
                event, ClientViewEvent::PlayerEnchantmentsUpdated { resolved, .. } if resolved.cooldowns.len() == 1
            )));

            let mut description = ObjectDescriptionData::with_guid(item);
            let public = &mut description.public_weenie_desc;
            public.name = Some("Essence".into());
            public.item_type = ItemType::FOOD.bits();
            public.obj_desc_flags = ObjectDescriptionFlag::INCLUDES_SECOND_HEADER;
            public.weenie_flags = WeenieHeaderFlag::CONTAINER;
            public.weenie_flags2 =
                WeenieHeaderFlag2::COOLDOWN | WeenieHeaderFlag2::COOLDOWN_DURATION;
            public.container_id = Some(player);
            public.cooldown = Some(213);
            public.cooldown_duration = Some(45.0);
            client
                .handle_message(&encode_message(&GameMessage::ObjectCreate(Box::new(
                    description,
                ))))
                .await
                .unwrap();
            let snapshot = client.application_snapshot();
            let record = snapshot
                .entities
                .entities
                .iter()
                .find(|record| record.guid == item)
                .unwrap();
            let EntityDescription::Known { cooldown, .. } = record.description else {
                panic!("known item");
            };
            assert_eq!(
                cooldown,
                Some(ItemCooldownDefinition {
                    group_id: Some(213),
                    duration_seconds: Some(45.0)
                })
            );
            client.retire_logged_out_character();
        }
    }

    #[tokio::test]
    async fn fellowship_before_player_create_republishes_with_established_actor() {
        use holtburger_protocol::messages::{
            FellowshipFullUpdateEventData, FellowshipMemberData, PlayerCreateData,
        };
        let mut client = build_test_client();
        let player = Guid(0x5000_0001);
        client.character_selection.character_id = Some(player);
        client.begin_world_entry_transition().await.unwrap();
        client.conn.state = ClientState::EnteringWorld;
        let mut events = client.subscribe_client_view_events();
        let early_party = encode_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: player,
            sequence: 1,
            event: GameEvent::FellowshipFullUpdate(Box::new(FellowshipFullUpdateEventData {
                fellows: vec![FellowshipMemberData {
                    guid: player,
                    name: "Leader".to_string(),
                    level: 1,
                    cached_cp: 0,
                    cached_luminance: 0,
                    max_health: 0,
                    max_stamina: 0,
                    max_mana: 0,
                    current_health: 0,
                    current_stamina: 0,
                    current_mana: 0,
                    share_loot: 0,
                }],
                fellowship_name: "Early Raid".to_string(),
                leader_guid: player,
                share_xp: true,
                even_share: true,
                open: false,
                is_locked: false,
                departed_members: Vec::new(),
                fellowship_locks: Vec::new(),
            })),
        })));
        client.handle_message(&early_party).await.unwrap();
        let mut saw_early = false;
        while let Ok(event) = events.try_recv() {
            if let ClientViewEvent::FellowshipStateUpdated {
                player_guid,
                fellowship: Some(party),
            } = event
            {
                assert_eq!(player_guid, None);
                assert!(!party.capabilities(player_guid).is_leader);
                saw_early = true;
            }
        }
        assert!(saw_early);
        let created = encode_message(&GameMessage::PlayerCreate(Box::new(PlayerCreateData {
            guid: player,
        })));
        client.handle_message(&created).await.unwrap();
        let mut saw_refresh = false;
        while let Ok(event) = events.try_recv() {
            if let ClientViewEvent::FellowshipStateUpdated {
                player_guid,
                fellowship: Some(party),
            } = event
            {
                assert_eq!(player_guid, Some(player));
                assert_eq!(party.name, "Early Raid");
                assert!(party.capabilities(player_guid).is_leader);
                saw_refresh = true;
            }
        }
        assert!(saw_refresh);
    }

    #[tokio::test]
    async fn fellowship_recovery_retains_portal_facts_and_retires_character_facts() {
        use holtburger_protocol::messages::FellowshipFullUpdateEventData;
        let mut client = build_test_client();
        let player = Guid(0x5000_0001);
        client.world.player.guid = player;
        client.conn.state = ClientState::InWorld;
        let encoded = encode_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: player,
            sequence: 1,
            event: GameEvent::FellowshipFullUpdate(Box::new(FellowshipFullUpdateEventData {
                fellows: Vec::new(),
                fellowship_name: "Raid".to_string(),
                leader_guid: player,
                share_xp: true,
                even_share: true,
                open: false,
                is_locked: false,
                departed_members: Vec::new(),
                fellowship_locks: Vec::new(),
            })),
        })));
        client.handle_message(&encoded).await.unwrap();
        assert_eq!(
            client
                .application_snapshot()
                .fellowship
                .as_ref()
                .unwrap()
                .name,
            "Raid"
        );
        client.bump_world_generation();
        client.send_status_event();
        assert!(client.application_snapshot().fellowship.is_some());

        client.character_selection.character_id = Some(player);
        client.begin_world_entry_transition().await.unwrap();
        assert!(client.application_snapshot().fellowship.is_none());
        client.conn.state = ClientState::EnteringWorld;
        client.handle_message(&encoded).await.unwrap();
        assert!(client.application_snapshot().fellowship.is_some());
        client.finish_disconnect(ClientExitCause::ExplicitDisconnect);
        assert!(client.application_snapshot().fellowship.is_none());
        client.handle_message(&encoded).await.unwrap();
        assert!(client.application_snapshot().fellowship.is_none());
    }

    #[tokio::test]
    async fn server_motion_notifies_displacement_only_when_local_movement_is_displaced() {
        const TABLE: u32 = 0x0900_0020;
        const EAT: u32 = 0x4000_001a;
        const DRINK: u32 = 0x4000_001b;
        const HEAL_SELF: u32 = 0x1000_010e;
        const HEAL_OTHER: u32 = 0x1000_010f;
        const THRUST_MEDIUM: u32 = 0x1000_0058;
        for (command, preserves_movement) in [
            (EAT, true),
            (DRINK, true),
            (HEAL_SELF, true),
            (HEAL_OTHER, true),
            (THRUST_MEDIUM, false),
        ] {
            let is_action = MotionCommand(command).is_action();
            let mut client = build_test_client();
            let guid = Guid(0x5000_0001);
            client
                .world
                .seed_local_player_entity(guid, "Healer", WorldPosition::default());
            const ANIMATION: u32 = 0x0300_0001;
            let style = MotionStance::NonCombat as u32;
            let motion = MotionData {
                bitfield: 0,
                flags: MotionDataFlags::empty(),
                anims: vec![AnimData {
                    anim_id: ANIMATION,
                    low_frame: 0,
                    high_frame: -1,
                    framerate: 1.0,
                }],
                velocity: None,
                omega: None,
            };
            client.world.set_motion_sequences(
                MotionSequenceCatalog::assemble(
                    [MotionTable {
                        id: TABLE,
                        default_style: style,
                        style_defaults: HashMap::from([(style, FIXTURE_STAND_COMMAND)]),
                        cycles: HashMap::from([
                            (MotionTable::cycle_key(style, EAT), motion.clone()),
                            (MotionTable::cycle_key(style, DRINK), motion.clone()),
                            (
                                MotionTable::cycle_key(style, FIXTURE_STAND_COMMAND),
                                motion.clone(),
                            ),
                            (
                                MotionTable::cycle_key(style, MotionCommand::RUN_FORWARD.raw()),
                                MotionData {
                                    flags: MotionDataFlags::HAS_VELOCITY,
                                    velocity: Some(Vector3::new(1.0, 0.0, 0.0)),
                                    ..motion.clone()
                                },
                            ),
                        ]),
                        modifiers: HashMap::new(),
                        links: HashMap::from([(
                            MotionTable::cycle_key(style, FIXTURE_STAND_COMMAND),
                            HashMap::from([(command, motion)]),
                        )]),
                    }],
                    [Animation {
                        id: ANIMATION,
                        flags: AnimationFlags::empty(),
                        num_parts: 0,
                        num_frames: 1,
                        pos_frames: Vec::new(),
                        part_frames: vec![AnimationFrame {
                            frames: Vec::new(),
                            hooks: Vec::new(),
                        }],
                    }],
                    [],
                )
                .unwrap(),
            );
            client
                .world
                .player_entity_mut()
                .unwrap()
                .set_did_prop(PropertyDataId::MotionTable, Guid(TABLE));
            let now = Instant::now();
            client.movement.enqueue_drive_intent(
                PlayerDriveIntent::ManualHeld(CharacterDrive::builder().run().forward().build()),
                now,
            );
            client
                .movement
                .tick(now, &mut client.world, &mut client.session)
                .await
                .unwrap();
            assert!(client.movement.has_active_manual_drive());
            let mut events = client.client_view_event_tx.subscribe();
            let gesture = MovementEventData {
                guid,
                object_instance_sequence: client.world.player.instance_sequence,
                movement_sequence: 1,
                server_control_sequence: 1,
                is_autonomous: false,
                movement_type: MovementType::Invalid,
                motion_flags: 0,
                current_style: MotionStance::NonCombat.interpreted(),
                data: MovementTypeData::Invalid(MovementInvalid {
                    state: InterpretedMotionState {
                        flags: MovementStateFlags::CURRENT_STYLE
                            | MovementStateFlags::FORWARD_COMMAND,
                        current_style: Some(MotionStance::NonCombat.interpreted()),
                        forward_command: Some(InterpretedMotionCommand(if is_action {
                            MotionCommand::READY.raw() as u16
                        } else {
                            command as u16
                        })),
                        num_commands: u32::from(is_action),
                        commands: if is_action {
                            vec![MotionItem::new(command as u16, 1, false, 1.0)]
                        } else {
                            Vec::new()
                        },
                        ..Default::default()
                    },
                    sticky_object: None,
                }),
            };
            let encoded_gesture =
                encode_message(&GameMessage::UpdateMotion(Box::new(gesture.clone())));
            client.handle_message(&encoded_gesture).await.unwrap();
            assert_eq!(client.world.has_authored_motion_actions(guid), is_action);
            assert_eq!(
                client.movement.has_active_manual_drive(),
                preserves_movement
            );
            assert_eq!(
                std::iter::from_fn(|| events.try_recv().ok())
                    .filter(|event| matches!(event, ClientViewEvent::LocalMovementDisplaced))
                    .count(),
                usize::from(!preserves_movement),
            );

            // A duplicate packet must not publish another admission outcome.
            client.handle_message(&encoded_gesture).await.unwrap();
            assert!(
                !std::iter::from_fn(|| events.try_recv().ok())
                    .any(|event| matches!(event, ClientViewEvent::LocalMovementDisplaced))
            );

            // Substate consumption returns to Ready without revoking held movement.
            if !is_action {
                let mut ready = gesture.clone();
                ready.movement_sequence = 2;
                ready.server_control_sequence = 2;
                let MovementTypeData::Invalid(ref mut data) = ready.data else {
                    unreachable!("fixture uses interpreted state");
                };
                data.state.forward_command =
                    Some(InterpretedMotionCommand(MotionCommand::READY.raw() as u16));
                client
                    .handle_message(&encode_message(&GameMessage::UpdateMotion(Box::new(ready))))
                    .await
                    .unwrap();
                assert!(client.movement.has_active_manual_drive());
                assert!(
                    !std::iter::from_fn(|| events.try_recv().ok())
                        .any(|event| matches!(event, ClientViewEvent::LocalMovementDisplaced))
                );
            }

            // A server-directed turn still displaces independent movement.
            let takeover = MovementEventData {
                movement_sequence: 3,
                server_control_sequence: 3,
                movement_type: MovementType::TurnToHeading,
                data: MovementTypeData::TurnToHeading(TurnToHeading {
                    params: TurnToParameters {
                        desired_heading: 180.0,
                        speed: 1.0,
                        movement_parameters: 0,
                    },
                }),
                ..gesture
            };
            client
                .handle_message(&encode_message(&GameMessage::UpdateMotion(Box::new(
                    takeover,
                ))))
                .await
                .unwrap();
            assert!(!client.movement.has_active_manual_drive());
            assert_eq!(
                std::iter::from_fn(|| events.try_recv().ok())
                    .filter(|event| matches!(event, ClientViewEvent::LocalMovementDisplaced))
                    .count(),
                1
            );
        }
    }

    #[tokio::test]
    async fn stance_switch_preserves_manual_movement_and_republishes_with_new_style() {
        const TABLE: u32 = 0x0900_0021;
        const STAND_ANIM: u32 = 0x0300_0001;
        const RUN_ANIM: u32 = 0x0300_0002;
        const STANCE_LINK_ANIM: u32 = 0x0300_0003;
        const STOP_ANIM: u32 = 0x0300_0004;
        let peace = MotionStance::NonCombat as u32;
        let sword = MotionStance::SwordCombat as u32;
        let clip_motion = |anim_id: u32, velocity: Option<Vector3>| MotionData {
            bitfield: 0,
            flags: if velocity.is_some() {
                MotionDataFlags::HAS_VELOCITY
            } else {
                MotionDataFlags::empty()
            },
            anims: vec![AnimData {
                anim_id,
                low_frame: 0,
                high_frame: -1,
                framerate: 4.0,
            }],
            velocity,
            omega: None,
        };
        let anim = |id: u32| Animation {
            id,
            flags: AnimationFlags::empty(),
            num_parts: 0,
            num_frames: 4,
            pos_frames: Vec::new(),
            part_frames: (0..4)
                .map(|_| AnimationFrame {
                    frames: Vec::new(),
                    hooks: Vec::new(),
                })
                .collect(),
        };

        let mut client = build_test_client();
        let guid = Guid(0x5000_0002);
        client
            .world
            .seed_local_player_entity(guid, "Runner", WorldPosition::default());
        client.world.set_motion_sequences(
            MotionSequenceCatalog::assemble(
                [MotionTable {
                    id: TABLE,
                    default_style: peace,
                    style_defaults: HashMap::from([
                        (peace, FIXTURE_STAND_COMMAND),
                        (sword, FIXTURE_STAND_COMMAND),
                    ]),
                    cycles: HashMap::from([
                        (
                            MotionTable::cycle_key(peace, FIXTURE_STAND_COMMAND),
                            clip_motion(STAND_ANIM, None),
                        ),
                        (
                            MotionTable::cycle_key(sword, FIXTURE_STAND_COMMAND),
                            clip_motion(STAND_ANIM, None),
                        ),
                        (
                            MotionTable::cycle_key(peace, MotionCommand::RUN_FORWARD.raw()),
                            clip_motion(RUN_ANIM, Some(Vector3::new(0.0, 4.0, 0.0))),
                        ),
                        (
                            MotionTable::cycle_key(sword, MotionCommand::RUN_FORWARD.raw()),
                            clip_motion(RUN_ANIM, Some(Vector3::new(0.0, 4.0, 0.0))),
                        ),
                    ]),
                    modifiers: HashMap::new(),
                    links: HashMap::from([
                        (
                            MotionTable::cycle_key(peace, FIXTURE_STAND_COMMAND),
                            HashMap::from([(sword, clip_motion(STANCE_LINK_ANIM, None))]),
                        ),
                        (
                            MotionTable::cycle_key(sword, FIXTURE_STAND_COMMAND),
                            HashMap::from([(peace, clip_motion(STANCE_LINK_ANIM, None))]),
                        ),
                        (
                            MotionTable::cycle_key(peace, MotionCommand::RUN_FORWARD.raw()),
                            HashMap::from([(FIXTURE_STAND_COMMAND, clip_motion(STOP_ANIM, None))]),
                        ),
                    ]),
                }],
                [
                    anim(STAND_ANIM),
                    anim(RUN_ANIM),
                    anim(STANCE_LINK_ANIM),
                    anim(STOP_ANIM),
                ],
                [],
            )
            .unwrap(),
        );
        client
            .world
            .player_entity_mut()
            .unwrap()
            .set_did_prop(PropertyDataId::MotionTable, Guid(TABLE));
        client.world.player.skills.insert(
            SkillType::Run,
            Skill {
                skill_type: SkillType::Run,
                ranks: 0,
                max_ranks: 0,
                init: 300,
                spent_xp: 0,
                next_rank_xp: None,
                base: 300,
                current: 300,
                training: TrainingLevel::Trained,
                trained_cost: 0,
                specialized_cost: 0,
                breakdown: Default::default(),
            },
        );

        let now = Instant::now();
        client.movement.enqueue_drive_intent(
            PlayerDriveIntent::ManualHeld(CharacterDrive::builder().run().forward().build()),
            now,
        );
        client
            .movement
            .tick(now, &mut client.world, &mut client.session)
            .await
            .unwrap();
        let initial_tick = client
            .movement
            .advance_local_authored_motion(&mut client.world, Duration::from_millis(250))
            .unwrap()
            .unwrap();
        assert!(initial_tick.offset.translation.y > 0.0);

        let mut events = client.client_view_event_tx.subscribe();
        let stance_switch = MovementEventData {
            guid,
            object_instance_sequence: client.world.player.instance_sequence,
            movement_sequence: 1,
            server_control_sequence: 1,
            is_autonomous: false,
            movement_type: MovementType::Invalid,
            motion_flags: 0,
            current_style: MotionStance::SwordCombat.interpreted(),
            data: MovementTypeData::Invalid(MovementInvalid {
                state: InterpretedMotionState {
                    flags: MovementStateFlags::CURRENT_STYLE | MovementStateFlags::FORWARD_COMMAND,
                    current_style: Some(MotionStance::SwordCombat.interpreted()),
                    forward_command: Some(InterpretedMotionCommand(
                        MotionCommand::READY.raw() as u16
                    )),
                    ..Default::default()
                },
                sticky_object: None,
            }),
        };
        client
            .handle_message(&encode_message(&GameMessage::UpdateMotion(Box::new(
                stance_switch,
            ))))
            .await
            .unwrap();

        assert!(client.movement.has_active_manual_drive());
        assert!(
            !std::iter::from_fn(|| events.try_recv().ok())
                .any(|event| matches!(event, ClientViewEvent::LocalMovementDisplaced))
        );

        let during_switch = client
            .movement
            .advance_local_authored_motion(&mut client.world, Duration::from_millis(250))
            .unwrap()
            .unwrap();
        assert!(
            during_switch.offset.translation.y > 0.0,
            "grounded manual movement must not stall during a stance switch"
        );
        let playback = client.world.motion_runtimes.motion_playback(guid).unwrap();
        assert_eq!(
            playback.activity,
            holtburger_world::motion::OrdinaryMotionActivity::Gesture
        );
        assert!(playback.locomotion_command_active);
        assert_eq!(
            playback.ordinary.unwrap().clip.animation_id(),
            STANCE_LINK_ANIM
        );
        assert_eq!(playback.locomotion.unwrap().clip.animation_id(), RUN_ANIM);

        let before_seq = client.session.game_action_sequence;
        client
            .movement
            .tick(
                now + Duration::from_millis(30),
                &mut client.world,
                &mut client.session,
            )
            .await
            .unwrap();
        assert_eq!(
            client.world.player.last_server_motion_style,
            Some(MotionStance::SwordCombat)
        );
        assert_eq!(
            client.session.game_action_sequence,
            before_seq + 1,
            "manual movement should republish MoveToState with the new stance"
        );
    }

    fn server_controlled_motion(
        guid: holtburger_common::Guid,
        server_control_sequence: u16,
        movement_sequence: u16,
    ) -> GameMessage {
        GameMessage::UpdateMotion(Box::new(MovementEventData {
            guid,
            object_instance_sequence: 7,
            movement_sequence,
            server_control_sequence,
            is_autonomous: false,
            movement_type: MovementType::Invalid,
            motion_flags: 0,
            current_style: MotionStance::SwordCombat.interpreted(),
            data: MovementTypeData::Invalid(MovementInvalid::default()),
        }))
    }

    fn server_controlled_move_to_position(
        guid: holtburger_common::Guid,
        server_control_sequence: u16,
        movement_sequence: u16,
        origin: WorldPosition,
        desired_heading: f32,
    ) -> GameMessage {
        GameMessage::UpdateMotion(Box::new(MovementEventData {
            guid,
            object_instance_sequence: 7,
            movement_sequence,
            server_control_sequence,
            is_autonomous: false,
            movement_type: MovementType::MoveToPosition,
            motion_flags: 0,
            current_style: MotionStance::SwordCombat.interpreted(),
            data: MovementTypeData::MoveToPosition(MoveToPosition {
                origin: Origin {
                    cell_id: origin.landblock_id,
                    position: origin.coords,
                },
                params: MoveToParameters {
                    desired_heading,
                    ..Default::default()
                },
                run_rate: 1.0,
            }),
        }))
    }

    #[tokio::test]
    async fn test_player_teleport_emits_teleport_started_view_event() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();
        let generation_before = client.conn.world_generation;

        let encoded = encode_message(&GameMessage::PlayerTeleport(Box::new(PlayerTeleportData {
            teleport_sequence: 42,
        })));

        client.handle_message(&encoded).await.unwrap();

        let mut saw_teleport_started = false;
        while let Ok(event) = events.try_recv() {
            if matches!(event, ClientViewEvent::TeleportStarted { sequence: 42 }) {
                saw_teleport_started = true;
                break;
            }
        }

        assert!(saw_teleport_started);
        assert_eq!(client.conn.world_generation, generation_before + 1);
        assert!(matches!(
            client.lifecycle(),
            ClientLifecycleState::PortalSpace {
                cause: ClientWorldActivationCause::Teleport,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn teleport_enters_portal_before_publishing_retired_death_motion() {
        use holtburger_world::entity::{EntityMotionSnapshot, EntityNetworkMotion};

        let mut client = build_test_client();
        let guid = Guid(0x5000_0001);
        client
            .world
            .seed_local_player_entity(guid, "Local", WorldPosition::default());
        client.world.player_entity_mut().unwrap().network_motion =
            EntityNetworkMotion::Initialized(EntityMotionSnapshot {
                current_style: Some(MotionStance::BowCombat),
                forward_command: Some(InterpretedMotionCommand::DEAD),
                ..Default::default()
            });
        let mut events = client.subscribe_client_view_events();
        let generation_before = client.conn.world_generation;
        let encoded = encode_message(&GameMessage::PlayerTeleport(Box::new(PlayerTeleportData {
            teleport_sequence: 42,
        })));

        client.handle_message(&encoded).await.unwrap();

        let mut entered_portal = false;
        let mut saw_retired_motion = false;
        let mut teleport_edges = 0;
        while let Ok(event) = events.try_recv() {
            match event {
                ClientViewEvent::LifecycleChanged(ClientLifecycleState::PortalSpace { .. }) => {
                    entered_portal = true;
                }
                ClientViewEvent::EntityMotionUpdated {
                    guid: entity_guid,
                    motion,
                } if entity_guid == guid => {
                    assert!(
                        entered_portal,
                        "retired motion must not reach the outgoing world"
                    );
                    assert!(!motion.snapshot().unwrap().indicates_death_motion());
                    saw_retired_motion = true;
                }
                ClientViewEvent::DynamicEntity(_) => {
                    assert!(entered_portal, "entity projection must follow portal entry");
                }
                ClientViewEvent::TeleportStarted { sequence: 42 } => teleport_edges += 1,
                _ => {}
            }
        }
        assert!(entered_portal);
        assert!(saw_retired_motion);
        assert_eq!(teleport_edges, 1);
        assert_eq!(client.conn.world_generation, generation_before + 1);
    }

    #[tokio::test]
    async fn teleport_destination_position_replaces_the_pre_portal_runtime_pose() {
        let mut client = build_test_client();
        let guid = holtburger_common::Guid(0x5000_0001);
        let outdoors = WorldPosition {
            landblock_id: holtburger_common::Guid(0x7c65_0032),
            coords: holtburger_common::Vector3::new(10.0, 10.0, 0.0),
            rotation: Quaternion::identity(),
        };
        let dungeon = WorldPosition {
            landblock_id: holtburger_common::Guid(0x01d9_0100),
            // Keep the local-coordinate delta below the ordinary snap threshold. The portal edge,
            // rather than incidental coordinate distance or grounded state, owns this reset.
            coords: holtburger_common::Vector3::new(11.0, 10.0, 0.0),
            rotation: Quaternion::identity(),
        };
        client
            .world
            .seed_local_player_entity(guid, "Player", outdoors);
        let _ = client.world.set_local_player_runtime_pose(outdoors);
        let teleport = encode_message(&GameMessage::PlayerTeleport(Box::new(PlayerTeleportData {
            teleport_sequence: 42,
        })));
        client.handle_message(&teleport).await.unwrap();
        let teleport_generation = client.conn.world_generation;

        let destination =
            encode_message(&GameMessage::UpdatePosition(Box::new(UpdatePositionData {
                guid,
                pos: PositionPack {
                    flags: UpdatePositionFlag::NONE,
                    pos: dungeon,
                    teleport_sequence: 42,
                    ..PositionPack::default()
                },
            })));
        client.handle_message(&destination).await.unwrap();

        assert_eq!(client.world.local_player_runtime_pose(), Some(dungeon));
        assert_eq!(client.conn.world_generation, teleport_generation);
        let runtime = client
            .world
            .runtime_body_view(holtburger_world::SpatialBodyId::LocalPlayer(guid))
            .unwrap();
        assert_eq!(runtime.velocity, holtburger_common::Vector3::zero());
        assert_eq!(runtime.omega, holtburger_common::Vector3::zero());
    }

    #[tokio::test]
    async fn five_self_position_echoes_confirm_without_replacing_runtime_pose() {
        let mut client = build_test_client();
        let guid = holtburger_common::Guid(0x5000_0002);
        let authoritative = WorldPosition {
            landblock_id: holtburger_common::Guid(0x7c65_0032),
            coords: holtburger_common::Vector3::new(10.0, 10.0, 0.0),
            rotation: Quaternion::identity(),
        };
        let runtime = WorldPosition {
            coords: holtburger_common::Vector3::new(12.0, 10.0, 0.0),
            ..authoritative
        };
        client
            .world
            .seed_local_player_entity(guid, "Player", authoritative);
        let player = client
            .world
            .entities
            .get_mut(guid)
            .expect("seeded player entity must exist");
        player.wcid = Some(42);
        player.set_did_prop(
            holtburger_common::properties::PropertyDataId::Setup,
            holtburger_common::Guid(0x0200_0001),
        );
        client.world.set_local_player_runtime_pose(runtime);
        let mut events = client.subscribe_client_view_events();

        let mut echoed = authoritative;
        for position_sequence in 1..=5 {
            echoed.coords.x = 10.0 + position_sequence as f32 * 0.1;
            let update =
                encode_message(&GameMessage::UpdatePosition(Box::new(UpdatePositionData {
                    guid,
                    pos: PositionPack {
                        flags: UpdatePositionFlag::HAS_CONTACT,
                        pos: echoed,
                        position_sequence,
                        ..PositionPack::default()
                    },
                })));
            client.handle_message(&update).await.unwrap();
            assert_eq!(client.world.local_player_runtime_pose(), Some(runtime));
        }

        let projected_poses = std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|event| {
                let ClientViewEvent::DynamicEntity(DynamicEntityEvent::Upserted { entity }) = event
                else {
                    return None;
                };
                if entity.identity.guid != guid {
                    return None;
                }
                let crate::DynamicEntityPlacementView::World { pose, .. } = entity.placement else {
                    return None;
                };
                Some(pose)
            })
            .collect::<Vec<_>>();

        assert!(projected_poses.len() >= 5);
        assert!(projected_poses.into_iter().all(|pose| pose == runtime));
        assert_eq!(client.world.player_position(), Some(echoed));
        assert_eq!(client.world.local_player_runtime_pose(), Some(runtime));
    }

    #[tokio::test]
    async fn test_item_mana_response_projects_to_client_view_event() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();

        let encoded = encode_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: holtburger_common::Guid(0x5000_0001),
            sequence: 0,
            event: GameEvent::QueryItemManaResponse(Box::new(QueryItemManaResponseEventData {
                target: holtburger_common::Guid(0x8000_0006),
                mana: 0.5,
                success: 1,
            })),
        })));

        client.handle_message(&encoded).await.unwrap();

        let mut saw_item_mana_response = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::ItemManaResponse {
                    target: holtburger_common::Guid(0x8000_0006),
                    mana,
                    success: 1,
                } if (mana - 0.5).abs() < f32::EPSILON
            ) {
                saw_item_mana_response = true;
                break;
            }
        }

        assert!(saw_item_mana_response);
    }

    #[tokio::test]
    async fn soul_emote_message_projects_distinct_view_event_with_resolution() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();

        client.world.soul_emote_catalog = std::sync::Arc::new(
            holtburger_content::SoulEmoteCatalog::from_asset(
                &holtburger_dat::file_type::ChatPoseTable {
                    id: holtburger_dat::file_type::ChatPoseTable::FILE_ID,
                    chat_pose_hash: std::collections::HashMap::from([(
                        "wave".into(),
                        "Wave".into(),
                    )]),
                    chat_emote_hash: std::collections::HashMap::from([(
                        "Wave".into(),
                        holtburger_dat::file_type::ChatEmoteData {
                            my_emote: "wave.".into(),
                            other_emote: "waves.".into(),
                        },
                    )]),
                },
            )
            .unwrap(),
        );

        let encoded = encode_message(&GameMessage::SoulEmote(Box::new(SoulEmoteData {
            sender: 0x5000_0002,
            sender_name: "Fellow".to_string(),
            text: "wave.".to_string(),
        })));

        client.handle_message(&encoded).await.unwrap();

        let mut saw_soul_emote = false;
        while let Ok(event) = events.try_recv() {
            if let ClientViewEvent::SoulEmote { speaker, text } = event {
                let (name, kind) = speaker.into_name_and_kind();
                assert_eq!(name, "Fellow");
                assert_eq!(kind, ChatSpeakerKind::Player);
                assert_eq!(text, "wave.");
                saw_soul_emote = true;
                break;
            }
        }

        assert!(saw_soul_emote);
    }

    #[tokio::test]
    async fn unknown_soul_emote_message_preserves_raw_token_without_inventing_resolution() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();

        let encoded = encode_message(&GameMessage::SoulEmote(Box::new(SoulEmoteData {
            sender: 0x5000_0002,
            sender_name: "Fellow".to_string(),
            text: "*mystery*".to_string(),
        })));

        client.handle_message(&encoded).await.unwrap();

        let mut saw_soul_emote = false;
        while let Ok(event) = events.try_recv() {
            if let ClientViewEvent::SoulEmote { speaker, text } = event {
                let (name, kind) = speaker.into_name_and_kind();
                assert_eq!(name, "Fellow");
                assert_eq!(kind, ChatSpeakerKind::Player);
                assert_eq!(text, "*mystery*");
                saw_soul_emote = true;
                break;
            }
        }

        assert!(saw_soul_emote);
    }

    #[tokio::test]
    async fn cast_turn_correlation_preserves_authority_and_ends_with_operation() {
        let mut client = build_test_client();
        let guid = Guid(0x5000_0001);
        let target = Guid(0x5000_0002);
        client.world.seed_local_player_entity(
            guid,
            "Player",
            WorldPosition {
                landblock_id: Guid(0x0100_0001),
                ..Default::default()
            },
        );
        assert!(client.arm_busy_operation(PendingOperation::SpellCast {
            target: Some(target)
        }));
        let params = TurnToParameters {
            movement_parameters: 0,
            speed: 1.0,
            desired_heading: 180.0,
        };
        let mut turn = MovementEventData {
            guid,
            object_instance_sequence: client.world.player.instance_sequence,
            movement_sequence: 20,
            server_control_sequence: 10,
            is_autonomous: false,
            movement_type: MovementType::TurnToObject,
            motion_flags: 0,
            current_style: MotionStance::NonCombat.interpreted(),
            data: MovementTypeData::TurnToObject(TurnToObject {
                target,
                desired_heading: 180.0,
                params: params.clone(),
            }),
        };
        // Stationary grounded casts retain retail animated TurnToObject instead of suppressing it.
        assert!(
            !client.suppresses_local_target_turn(&turn),
            "stationary grounded spell cast should let ACE's smooth TurnToObject through"
        );

        // Engage an active manual forward drive so TurnToObject would interrupt mobile casting.
        let now = Instant::now();
        client.movement.enqueue_drive_intent(
            crate::client::movement_types::PlayerDriveIntent::ManualHeld(
                crate::client::movement_types::CharacterDrive::builder()
                    .run()
                    .forward()
                    .build(),
            ),
            now,
        );
        let _ = client.movement.prepare_tick(now, &mut client.world);
        assert!(client.suppresses_local_target_turn(&turn));
        for unrelated in [
            MovementEventData {
                guid: target,
                ..turn.clone()
            },
            MovementEventData {
                is_autonomous: true,
                ..turn.clone()
            },
            MovementEventData {
                data: MovementTypeData::TurnToObject(TurnToObject {
                    target: Guid(0x5000_0003),
                    desired_heading: 180.0,
                    params: params.clone(),
                }),
                ..turn.clone()
            },
            MovementEventData {
                movement_type: MovementType::TurnToHeading,
                data: MovementTypeData::TurnToHeading(TurnToHeading { params }),
                ..turn.clone()
            },
        ] {
            assert!(!client.suppresses_local_target_turn(&unrelated));
        }
        client
            .handle_message(&encode_message(&GameMessage::UpdateMotion(Box::new(
                turn.clone(),
            ))))
            .await
            .unwrap();
        assert_eq!(client.world.player.server_control_sequence, 10);
        assert!(!client.movement.has_server_controlled_motion());
        turn.server_control_sequence = 9;
        turn.movement_sequence = 19;
        client
            .handle_message(&encode_message(&GameMessage::UpdateMotion(Box::new(
                turn.clone(),
            ))))
            .await
            .unwrap();
        assert_eq!(client.world.player.server_control_sequence, 10);
        assert_eq!(
            client.world.player_entity().unwrap().movement_sequence(),
            20
        );

        client
            .character
            .active_busy_operation
            .as_mut()
            .unwrap()
            .deadline = std::time::Instant::now();
        assert!(!client.suppresses_local_target_turn(&turn));
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        assert!(!client.suppresses_local_target_turn(&turn));
        turn.server_control_sequence = 11;
        turn.movement_sequence = 21;
        client
            .handle_message(&encode_message(&GameMessage::UpdateMotion(Box::new(
                turn.clone(),
            ))))
            .await
            .unwrap();
        assert!(client.movement.has_server_controlled_motion());
        assert!(
            client.arm_busy_operation(crate::client::PendingOperation::SpellCast { target: None })
        );
        assert!(
            !client.suppresses_local_target_turn(&turn),
            "untargeted casts cannot correlate turns"
        );
        client.clear_busy_operation();
        assert!(
            client.arm_busy_operation(crate::client::PendingOperation::Use { source: Guid::NULL })
        );
        assert!(!client.suppresses_local_target_turn(&turn));
    }

    #[tokio::test]
    async fn sent_missile_turn_preserves_manual_movement_authority() {
        let mut client = build_test_client();
        let guid = Guid(0x5000_0001);
        let target = Guid(0x5000_0002);
        client.world.seed_local_player_entity(
            guid,
            "Player",
            WorldPosition {
                landblock_id: Guid(0x0100_0001),
                ..Default::default()
            },
        );
        let now = Instant::now();
        client.combat_engagement.begin(
            target,
            ClientAttackProfile::Missile {
                height: holtburger_protocol::messages::combat::AttackHeight::Medium,
                accuracy: 0.5,
            },
            now,
            std::time::Duration::ZERO,
        );
        assert!(client.combat_engagement.next_effect(now, true).is_some());
        let turn = MovementEventData {
            guid,
            object_instance_sequence: client.world.player.instance_sequence,
            movement_sequence: 20,
            server_control_sequence: 10,
            is_autonomous: false,
            movement_type: MovementType::TurnToObject,
            motion_flags: 0,
            current_style: MotionStance::BowCombat.interpreted(),
            data: MovementTypeData::TurnToObject(TurnToObject {
                target,
                desired_heading: 180.0,
                params: TurnToParameters {
                    movement_parameters: 0,
                    speed: 1.0,
                    desired_heading: 180.0,
                },
            }),
        };

        assert!(client.suppresses_local_target_turn(&turn));
        client
            .handle_message(&encode_message(&GameMessage::UpdateMotion(Box::new(turn))))
            .await
            .unwrap();

        assert_eq!(client.world.player.server_control_sequence, 10);
        assert!(!client.movement.has_server_controlled_motion());
        assert!(client.combat_engagement.has_sent_sequence());
    }

    #[tokio::test]
    async fn lead_scarab_spell_cast_preserves_active_local_steering() {
        use crate::ControlSource;
        use crate::client::movement_types::Gait;
        use crate::client::steering::{LocalSteeringGoal, LocalSteeringRequest};
        use holtburger_common::properties::{PropertyDataId, WorldObjectPropertyAccessorsMut as _};

        const TABLE: u32 = 0x0900_0025;
        const ANIMATION: u32 = 0x0300_0025;
        const MAGIC_SELF_HEART: u32 = 0x4000_002d;
        let magic = MotionStance::Magic as u32;
        let ready = MotionCommand::READY.raw();

        let mut client = build_test_client();
        let guid = Guid(0x5000_0001);
        client.world.seed_local_player_entity(
            guid,
            "Player",
            WorldPosition {
                landblock_id: Guid(0x0100_0001),
                coords: Vector3::new(10.0, 10.0, 0.0),
                ..Default::default()
            },
        );
        let motion = MotionData {
            bitfield: 0,
            flags: MotionDataFlags::empty(),
            anims: vec![AnimData {
                anim_id: ANIMATION,
                low_frame: 0,
                high_frame: -1,
                framerate: 1.0,
            }],
            velocity: None,
            omega: None,
        };
        client.world.set_motion_sequences(
            MotionSequenceCatalog::assemble(
                [MotionTable {
                    id: TABLE,
                    default_style: magic,
                    style_defaults: HashMap::from([(magic, ready)]),
                    cycles: HashMap::from([
                        (MotionTable::cycle_key(magic, ready), motion.clone()),
                        (
                            MotionTable::cycle_key(magic, MAGIC_SELF_HEART),
                            motion.clone(),
                        ),
                        (
                            MotionTable::cycle_key(magic, MotionCommand::RUN_FORWARD.raw()),
                            MotionData {
                                flags: MotionDataFlags::HAS_VELOCITY,
                                velocity: Some(Vector3::new(0.0, 4.0, 0.0)),
                                ..motion
                            },
                        ),
                    ]),
                    modifiers: HashMap::new(),
                    links: HashMap::new(),
                }],
                [Animation {
                    id: ANIMATION,
                    flags: AnimationFlags::empty(),
                    num_parts: 0,
                    num_frames: 1,
                    pos_frames: Vec::new(),
                    part_frames: vec![AnimationFrame {
                        frames: Vec::new(),
                        hooks: Vec::new(),
                    }],
                }],
                [],
            )
            .unwrap(),
        );
        client
            .world
            .player_entity_mut()
            .unwrap()
            .set_did_prop(PropertyDataId::MotionTable, Guid(TABLE));

        let now = Instant::now();
        client.movement.enqueue_start_local_steering(
            140,
            ControlSource::Automation,
            LocalSteeringRequest {
                goal: LocalSteeringGoal::MoveTo {
                    destination: WorldPosition {
                        landblock_id: Guid(0x0100_0001),
                        coords: Vector3::new(10.0, 40.0, 0.0),
                        ..Default::default()
                    },
                    arrival_distance: 1.0,
                    gait: Gait::Run,
                    final_heading: None,
                },
                stuck_timeout_ms: crate::DEFAULT_STUCK_TIMEOUT_MS,
                max_duration_ms: None,
            },
        );
        client
            .movement
            .tick(now, &mut client.world, &mut client.session)
            .await
            .unwrap();
        assert!(client.movement.has_local_steering());

        let mut events = client.client_view_event_tx.subscribe();
        // Exact ACE non-fast-tick Level-1 Heal Self I sequence: Lead Scarab no-gesture windup
        // (`forward_command = 0`), Willow Talisman release (`MagicSelfHeart`), and `Ready` return.
        for (seq, forward_command) in [
            (1_u16, MotionCommand::NO_GESTURE.raw() as u16),
            (2_u16, MAGIC_SELF_HEART as u16),
            (3_u16, ready as u16),
        ] {
            let packet = MovementEventData {
                guid,
                object_instance_sequence: client.world.player.instance_sequence,
                movement_sequence: seq,
                server_control_sequence: seq,
                is_autonomous: false,
                movement_type: MovementType::Invalid,
                motion_flags: 0,
                current_style: MotionStance::Magic.interpreted(),
                data: MovementTypeData::Invalid(MovementInvalid {
                    state: InterpretedMotionState {
                        flags: MovementStateFlags::CURRENT_STYLE
                            | MovementStateFlags::FORWARD_COMMAND
                            | MovementStateFlags::FORWARD_SPEED,
                        current_style: Some(MotionStance::Magic.interpreted()),
                        forward_command: Some(InterpretedMotionCommand(forward_command)),
                        forward_speed: Some(2.0),
                        ..Default::default()
                    },
                    sticky_object: None,
                }),
            };
            client
                .handle_message(&encode_message(&GameMessage::UpdateMotion(Box::new(
                    packet,
                ))))
                .await
                .unwrap();
            assert!(
                client.movement.has_local_steering(),
                "active local steering must survive cast packet seq={seq} forward=0x{forward_command:04x}"
            );
        }

        assert!(client.movement.take_navigation_completions().is_empty());
        assert!(
            !std::iter::from_fn(|| events.try_recv().ok())
                .any(|event| matches!(event, ClientViewEvent::LocalMovementDisplaced))
        );
    }

    #[tokio::test]
    async fn failed_spell_cast_use_done_retires_orphaned_magic_substate_and_network_motion() {
        use holtburger_world::motion::{CharacterMotionPresentation, OrdinaryMotionActivity};

        const TABLE: u32 = 0x0900_0026;
        const READY_ANIM: u32 = 0x0300_0026;
        const HOLD_ANIM: u32 = 0x0300_0027;
        const RETURN_ANIM: u32 = 0x0300_0028;
        const RUN_ANIM: u32 = 0x0300_0029;
        const MAGIC_SELF_HEART: u32 = 0x4000_002d;
        let magic = MotionStance::Magic as u32;
        let ready = MotionCommand::READY.raw();

        let make_motion = |anim_id: u32, framerate: f32, velocity: Option<Vector3>| MotionData {
            bitfield: 0,
            flags: if velocity.is_some() {
                MotionDataFlags::HAS_VELOCITY
            } else {
                MotionDataFlags::empty()
            },
            anims: vec![AnimData {
                anim_id,
                low_frame: 0,
                high_frame: -1,
                framerate,
            }],
            velocity,
            omega: None,
        };
        let make_anim = |id: u32| Animation {
            id,
            flags: AnimationFlags::empty(),
            num_parts: 0,
            num_frames: 4,
            pos_frames: Vec::new(),
            part_frames: vec![
                AnimationFrame {
                    frames: Vec::new(),
                    hooks: Vec::new(),
                };
                4
            ],
        };

        let mut client = build_test_client();
        let guid = Guid(0x5000_0002);
        client.world.seed_local_player_entity(
            guid,
            "Player",
            WorldPosition {
                landblock_id: Guid(0x0100_0001),
                coords: Vector3::new(10.0, 10.0, 0.0),
                ..Default::default()
            },
        );
        client.world.set_motion_sequences(
            MotionSequenceCatalog::assemble(
                [MotionTable {
                    id: TABLE,
                    default_style: magic,
                    style_defaults: HashMap::from([(magic, ready)]),
                    cycles: HashMap::from([
                        (
                            MotionTable::cycle_key(magic, ready),
                            make_motion(READY_ANIM, 4.0, None),
                        ),
                        (
                            MotionTable::cycle_key(magic, MAGIC_SELF_HEART),
                            make_motion(HOLD_ANIM, 0.0, None),
                        ),
                        (
                            MotionTable::cycle_key(magic, MotionCommand::RUN_FORWARD.raw()),
                            make_motion(RUN_ANIM, 4.0, Some(Vector3::new(0.0, 4.0, 0.0))),
                        ),
                    ]),
                    modifiers: HashMap::new(),
                    links: HashMap::from([(
                        MotionTable::cycle_key(magic, MAGIC_SELF_HEART),
                        HashMap::from([(ready, make_motion(RETURN_ANIM, 4.0, None))]),
                    )]),
                }],
                [READY_ANIM, HOLD_ANIM, RETURN_ANIM, RUN_ANIM].map(make_anim),
                [],
            )
            .unwrap(),
        );
        let player_entity = client.world.player_entity_mut().unwrap();
        player_entity.wcid = Some(1);
        player_entity.set_did_prop(PropertyDataId::Setup, Guid(0x0200_0001));
        player_entity.set_did_prop(PropertyDataId::MotionTable, Guid(TABLE));

        let motion_packet = |seq: u16, instance_sequence: u16, forward_command: u32| {
            encode_message(&GameMessage::UpdateMotion(Box::new(MovementEventData {
                guid,
                object_instance_sequence: instance_sequence,
                movement_sequence: seq,
                server_control_sequence: seq,
                is_autonomous: false,
                movement_type: MovementType::Invalid,
                motion_flags: 0,
                current_style: MotionStance::Magic.interpreted(),
                data: MovementTypeData::Invalid(MovementInvalid {
                    state: InterpretedMotionState {
                        flags: MovementStateFlags::CURRENT_STYLE
                            | MovementStateFlags::FORWARD_COMMAND
                            | MovementStateFlags::FORWARD_SPEED,
                        current_style: Some(MotionStance::Magic.interpreted()),
                        forward_command: Some(InterpretedMotionCommand(forward_command as u16)),
                        forward_speed: Some(1.0),
                        ..Default::default()
                    },
                    sticky_object: None,
                }),
            })))
        };
        let use_done_packet = |sequence: u32, error: WeenieError| {
            encode_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
                target: guid,
                sequence,
                event: GameEvent::UseDone(Box::new(UseDoneEventData { error })),
            })))
        };
        let run_order = holtburger_world::motion::MotionOrder {
            style: Some(MotionCommand(magic)),
            forward: Some((MotionCommand::RUN_FORWARD, 1.0)),
            ..Default::default()
        };

        // FailCast: MagicSelfHeart hold followed by UseDone without Ready.
        assert!(client.arm_busy_operation(PendingOperation::SpellCast { target: None }));
        let instance_sequence = client.world.player.instance_sequence;
        client
            .handle_message(&motion_packet(1, instance_sequence, MAGIC_SELF_HEART))
            .await
            .unwrap();
        client
            .world
            .drive_manual_motion_for_body(
                guid,
                run_order,
                CharacterMotionPresentation::Grounded,
                Duration::from_secs(1),
            )
            .unwrap();
        assert_eq!(
            client
                .world
                .motion_runtimes
                .motion_playback(guid)
                .unwrap()
                .activity,
            OrdinaryMotionActivity::Gesture
        );

        let mut events = client.client_view_event_tx.subscribe();
        client
            .handle_message(&use_done_packet(1, WeenieError::YourSpellFizzled))
            .await
            .unwrap();
        assert_eq!(
            client
                .world
                .entities
                .get(guid)
                .unwrap()
                .network_motion
                .snapshot()
                .unwrap()
                .forward_command,
            None
        );
        assert!(
            std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(
                event,
                ClientViewEvent::DynamicEntity(crate::DynamicEntityEvent::Upserted { entity })
                    if entity.identity.guid == guid
            )),
            "retiring orphaned cast gesture on UseDone should publish updated player playback"
        );
        assert_eq!(
            client
                .world
                .motion_runtimes
                .motion_playback(guid)
                .unwrap()
                .ordinary
                .unwrap()
                .clip
                .animation_id(),
            RETURN_ANIM
        );
        client
            .world
            .drive_manual_motion_for_body(
                guid,
                run_order,
                CharacterMotionPresentation::Grounded,
                Duration::from_secs(2),
            )
            .unwrap();
        assert_eq!(
            client
                .world
                .motion_runtimes
                .motion_playback(guid)
                .unwrap()
                .activity,
            OrdinaryMotionActivity::Locomotion
        );
        assert_eq!(
            client.world.motion_runtimes.state(guid).unwrap().substate,
            MotionCommand::READY
        );

        // Normal FinishCast: UpdateMotion(Ready) precedes UseDone(None); UseDone is a no-op
        // that does not restart the in-progress return link.
        assert!(client.arm_busy_operation(PendingOperation::SpellCast { target: None }));
        client
            .handle_message(&motion_packet(2, instance_sequence, MAGIC_SELF_HEART))
            .await
            .unwrap();
        client
            .handle_message(&motion_packet(3, instance_sequence, ready))
            .await
            .unwrap();
        client
            .world
            .drive_manual_motion_for_body(
                guid,
                run_order,
                CharacterMotionPresentation::Grounded,
                Duration::from_millis(250),
            )
            .unwrap();
        let frame_before = client
            .world
            .motion_runtimes
            .get(guid)
            .unwrap()
            .sequence()
            .frame_number();
        client
            .handle_message(&use_done_packet(2, WeenieError::None))
            .await
            .unwrap();
        assert_eq!(
            client
                .world
                .motion_runtimes
                .get(guid)
                .unwrap()
                .sequence()
                .frame_number(),
            frame_before
        );
    }

    #[tokio::test]
    async fn queued_local_steering_suppresses_targeted_spell_turn_to_object() {
        use crate::ControlSource;
        use crate::client::movement_types::Gait;
        use crate::client::steering::{LocalSteeringGoal, LocalSteeringRequest};

        let mut client = build_test_client();
        let guid = Guid(0x5000_0001);
        let target = Guid(0x5000_0002);
        client.world.seed_local_player_entity(
            guid,
            "Player",
            WorldPosition {
                landblock_id: Guid(0x0100_0001),
                coords: Vector3::new(10.0, 10.0, 0.0),
                ..Default::default()
            },
        );

        // Queue `steer` and immediately arm a targeted spell cast without an intervening tick.
        client.movement.enqueue_start_local_steering(
            141,
            ControlSource::Automation,
            LocalSteeringRequest {
                goal: LocalSteeringGoal::MoveTo {
                    destination: WorldPosition {
                        landblock_id: Guid(0x0100_0001),
                        coords: Vector3::new(10.0, 40.0, 0.0),
                        ..Default::default()
                    },
                    arrival_distance: 1.0,
                    gait: Gait::Run,
                    final_heading: None,
                },
                stuck_timeout_ms: crate::DEFAULT_STUCK_TIMEOUT_MS,
                max_duration_ms: None,
            },
        );
        assert!(
            client.arm_busy_operation(crate::client::PendingOperation::SpellCast {
                target: Some(target),
            })
        );

        let turn = MovementEventData {
            guid,
            object_instance_sequence: client.world.player.instance_sequence,
            movement_sequence: 20,
            server_control_sequence: 10,
            is_autonomous: false,
            movement_type: MovementType::TurnToObject,
            motion_flags: 0,
            current_style: MotionStance::Magic.interpreted(),
            data: MovementTypeData::TurnToObject(TurnToObject {
                target,
                desired_heading: 180.0,
                params: TurnToParameters {
                    movement_parameters: 0,
                    speed: 1.0,
                    desired_heading: 180.0,
                },
            }),
        };

        assert!(client.suppresses_local_target_turn(&turn));
        client
            .handle_message(&encode_message(&GameMessage::UpdateMotion(Box::new(turn))))
            .await
            .unwrap();
        assert_eq!(client.world.player.server_control_sequence, 10);
        assert!(client.movement.has_local_steering());
        assert!(client.movement.take_navigation_completions().is_empty());
    }

    #[tokio::test]
    async fn test_current_server_controlled_update_motion_sends_heartbeat() {
        let mut client = build_test_client();
        let player_guid = holtburger_common::Guid(0x50000001);
        let position = WorldPosition {
            landblock_id: holtburger_common::Guid(0x01000000),
            ..WorldPosition::default()
        };
        client.world.player.guid = player_guid;
        client.world.player.server_control_sequence = 9;
        client
            .world
            .seed_local_player_entity(player_guid, "Player", position);

        let encoded = encode_message(&server_controlled_motion(player_guid, 10, 20));

        client.handle_message(&encoded).await.unwrap();

        assert_eq!(client.world.player.server_control_sequence, 10);
        assert_eq!(client.session.packet_sequence, 1);
        assert_eq!(client.session.bytes_out, 0);
    }

    #[tokio::test]
    async fn test_entering_world_does_not_auto_subscribe_to_fellowship_updates() {
        let mut client = build_test_client();
        client.conn.state = ClientState::EnteringWorld;

        let encoded = encode_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: holtburger_common::Guid::NULL,
            sequence: 1,
            event: GameEvent::StartGame,
        })));

        client.handle_message(&encoded).await.unwrap();

        assert_eq!(client.conn.state, ClientState::InWorld);
        assert_eq!(client.session.game_action_sequence, 1);
        assert!(client.session.bytes_out > 0);
    }

    #[tokio::test]
    async fn character_enter_world_server_ready_completes_entry_in_core() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();
        client.character_selection.character_id = Some(holtburger_common::Guid(0x5000_0001));

        let encoded = encode_message(&GameMessage::CharacterEnterWorldServerReady);

        client.handle_message(&encoded).await.unwrap();

        let mut saw_ready = false;
        while let Ok(event) = events.try_recv() {
            if matches!(event, ClientViewEvent::CharacterEnterWorldServerReady) {
                saw_ready = true;
                break;
            }
        }

        assert!(saw_ready);
        assert!(client.session.bytes_out > 0);
        assert_eq!(client.session.packet_sequence, 2);
    }

    #[tokio::test]
    async fn test_stale_server_controlled_update_motion_skips_heartbeat() {
        let mut client = build_test_client();
        let player_guid = holtburger_common::Guid(0x50000001);
        client.world.player.guid = player_guid;
        client.world.player.server_control_sequence = 10;
        client
            .world
            .seed_local_player_entity(player_guid, "Player", WorldPosition::default());

        let encoded = encode_message(&server_controlled_motion(player_guid, 9, 19));

        client.handle_message(&encoded).await.unwrap();

        assert_eq!(client.world.player.server_control_sequence, 10);
        assert_eq!(client.session.packet_sequence, 1);
        assert_eq!(client.session.bytes_out, 0);
    }

    #[tokio::test]
    async fn server_controlled_move_to_position_registers_authored_directive() {
        let mut client = build_test_client();
        let player_guid = holtburger_common::Guid(0x50000001);
        let start = WorldPosition {
            landblock_id: holtburger_common::Guid(0x01000000),
            coords: holtburger_common::Vector3::new(10.0, 20.0, 0.0),
            rotation: Quaternion::identity(),
        };
        let destination = WorldPosition {
            landblock_id: holtburger_common::Guid(0x01000000),
            coords: holtburger_common::Vector3::new(32.0, 48.0, 0.0),
            rotation: Quaternion::from_heading(90.0_f32.to_radians()),
        };

        client.world.player.guid = player_guid;
        client.world.player.server_control_sequence = 9;
        client
            .world
            .seed_local_player_entity(player_guid, "Player", start);

        let encoded = encode_message(&server_controlled_move_to_position(
            player_guid,
            10,
            20,
            destination,
            90.0_f32.to_radians(),
        ));

        client.handle_message(&encoded).await.unwrap();

        assert_eq!(client.world.player.server_control_sequence, 10);
        assert_eq!(client.world.player_position(), Some(start));
        let body = client
            .world
            .scene
            .body(holtburger_world::SpatialBodyId::LocalPlayer(player_guid))
            .expect("server-controlled movement should retain the local runtime body");
        assert_eq!(body.pose, start);
        assert!(client.movement.has_server_controlled_motion());
        assert!(client.world.scene.apply_runtime_body_contact(
            holtburger_world::SpatialBodyId::LocalPlayer(player_guid),
            holtburger_world::ContactState::Grounded,
        ));
        assert!(client.movement.has_server_controlled_motion());
        assert_eq!(client.session.packet_sequence, 1);
    }

    #[tokio::test]
    async fn external_stat_packets_publish_one_final_sheet_and_release_target_guard() {
        use holtburger_common::properties::{PropertyFloat, PropertyInt, PropertyInt64};
        use holtburger_world::progression::{
            ProgressionIntent, ProgressionQuote, ProgressionTargetState, StatTarget,
        };
        use holtburger_world::stats::{AttributeType, SkillType, VitalType};

        let mut client = build_test_client();
        let character = Guid(0x5000_0001);
        client
            .world
            .seed_local_player_entity(character, "Player", WorldPosition::default());
        // The completed description makes the sheet available during ordinary play.
        client.character.described_character = Some(character);
        client.conn.state = ClientState::InWorld;
        let mut events = client.subscribe_client_view_events();

        let attribute = |ranks, xp| {
            GameMessage::PrivateUpdateAttribute(Box::new(PrivateUpdateAttributeData {
                sequence: 1,
                object_guid: None,
                attribute: AttributeType::StrengthAttr as u32,
                ranks,
                start: 9809,
                xp,
            }))
        };
        client
            .handle_message(&encode_message(&attribute(1, 100)))
            .await
            .unwrap();
        while events.try_recv().is_ok() {}

        client.character.progression.guard(
            ProgressionQuote {
                character,
                intent: ProgressionIntent::Raise {
                    target: StatTarget::Attribute(AttributeType::StrengthAttr),
                    ranks: 1,
                },
                target_state: ProgressionTargetState {
                    training: None,
                    ranks: 1,
                    spent_xp: 100,
                },
                resulting_ranks: 2,
                xp_spent: 1,
                credits_spent: 0,
                available_xp: 0,
                available_credits: 0,
            },
            Instant::now(),
        );
        client
            .handle_message(&encode_message(&attribute(190, 4_019_438_644)))
            .await
            .unwrap();
        let projected: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        let sheets: Vec<_> = projected
            .iter()
            .filter_map(|event| match event {
                ClientViewEvent::CharacterSheetUpdated(Some(sheet)) => Some(sheet.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(sheets.len(), 1, "direct and derived events share one sheet");
        let strength = &sheets[0].attributes[0];
        assert_eq!(strength.ranks, 190);
        assert_eq!(strength.spent_xp, 4_019_438_644);
        assert!(sheets[0].guarded_targets.is_empty());

        let messages = [
            GameMessage::PrivateUpdatePropertyInt(Box::new(PrivateUpdatePropertyIntData {
                sequence: 1,
                guid: Guid::NULL,
                property: PropertyInt::Level as u32,
                value: 999,
            })),
            GameMessage::PrivateUpdatePropertyInt64(Box::new(PrivateUpdatePropertyInt64Data {
                sequence: 1,
                guid: Guid::NULL,
                property: PropertyInt64::TotalExperience as u32,
                value: 191_226_310_247,
            })),
            GameMessage::PrivateUpdateSkill(Box::new(PrivateUpdateSkillData {
                sequence: 1,
                object_guid: None,
                skill: SkillType::Jump as u32,
                ranks: 226,
                adjust_pp: 0,
                status: 3,
                xp: 4_100_490_438,
                init: 5000,
                resistance: 0,
                last_used: 0.0,
            })),
            GameMessage::PrivateUpdateVital(Box::new(PrivateUpdateVitalData {
                sequence: 1,
                object_guid: None,
                vital: VitalType::Health as u32,
                ranks: 196,
                start: 94_803,
                xp: 4_285_430_197,
                current: 95_000,
            })),
            GameMessage::PrivateUpdatePropertyInt(Box::new(PrivateUpdatePropertyIntData {
                sequence: 1,
                guid: Guid::NULL,
                property: PropertyInt::ArmorLevel as u32,
                value: 75,
            })),
            GameMessage::PrivateUpdatePropertyFloat(Box::new(PrivateUpdatePropertyFloatData {
                sequence: 1,
                guid: Guid::NULL,
                property: PropertyFloat::ResistFire as u32,
                value: 0.8,
            })),
        ];
        for message in messages {
            while events.try_recv().is_ok() {}
            client
                .handle_message(&encode_message(&message))
                .await
                .unwrap();
            let projected: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
            assert_eq!(
                projected
                    .iter()
                    .filter(|event| matches!(event, ClientViewEvent::CharacterSheetUpdated(_)))
                    .count(),
                1,
                "each authoritative packet publishes one sheet"
            );
            if matches!(message, GameMessage::PrivateUpdateVital(_)) {
                assert_eq!(
                    projected
                        .iter()
                        .filter(|event| matches!(
                            event,
                            ClientViewEvent::PlayerVitalsUpdated { .. }
                        ))
                        .count(),
                    1,
                    "a vital packet's direct and derived events share one HUD update"
                );
            }
        }
        let sheet = client.application_snapshot().character_sheet.unwrap();
        assert_eq!(sheet.level.level, 999);
        assert_eq!(sheet.level.current_xp, 191_226_310_247);
        assert_eq!(sheet.skills[0].stat.spent_xp, 4_100_490_438);
        assert_eq!(sheet.vitals[0].spent_xp, 4_285_430_197);
        assert_eq!(sheet.armor, client.world.player_armor());
        assert_eq!(sheet.resistances, client.world.player_resistances());
        assert_eq!(sheet.vitae, client.world.player_vitae());
    }

    #[tokio::test]
    async fn character_identity_and_luminance_capacity_packets_refresh_the_sheet() {
        let mut client = build_test_client();
        let character = Guid(0x5000_0001);
        client
            .world
            .seed_local_player_entity(character, "Player", WorldPosition::default());
        client.character.described_character = Some(character);
        client.conn.state = ClientState::InWorld;
        let mut events = client.subscribe_client_view_events();
        let messages = [
            GameMessage::PrivateUpdatePropertyString(Box::new(PrivateUpdatePropertyStringData {
                sequence: 1,
                guid: Guid::NULL,
                property: PropertyString::Name as u32,
                value: "Renamed Character".into(),
            })),
            GameMessage::PrivateUpdatePropertyString(Box::new(PrivateUpdatePropertyStringData {
                sequence: 1,
                guid: Guid::NULL,
                property: PropertyString::Template as u32,
                value: "Adventurer".into(),
            })),
            GameMessage::PrivateUpdatePropertyInt64(Box::new(PrivateUpdatePropertyInt64Data {
                sequence: 1,
                guid: Guid::NULL,
                property: PropertyInt64::MaximumLuminance as u32,
                value: 1_000_000,
            })),
        ];
        for message in messages {
            client
                .handle_message(&encode_message(&message))
                .await
                .unwrap();
            assert_eq!(
                std::iter::from_fn(|| events.try_recv().ok())
                    .filter(|event| matches!(event, ClientViewEvent::CharacterSheetUpdated(_)))
                    .count(),
                1,
            );
        }
        let sheet = client.application_snapshot().character_sheet.unwrap();
        assert_eq!(sheet.name.as_deref(), Some("Renamed Character"));
        assert_eq!(sheet.title.as_deref(), Some("Adventurer"));
        assert_eq!(sheet.maximum_luminance, Some(1_000_000));
        assert!(
            !client.world_event_changes_character_sheet(&WorldEvent::PropertiesUpdated {
                guid: Guid(character.0 + 1),
                updates: vec![PropertyUpdate::String(PropertyString::Name, "Other".into())],
            })
        );
    }

    #[tokio::test]
    async fn character_knowledge_requires_description_and_resets_on_character_entry() {
        let mut client = build_test_client();
        let player = Guid(0x50000001);
        let mut events = client.subscribe_client_view_events();
        client.world.player.add_spell(7, &mut Vec::new());
        client.handle_world_event(&WorldEvent::PlayerSpellsChanged(vec![7]));
        assert_eq!(client.application_snapshot().known_spells, None);
        assert_eq!(client.application_snapshot().character_options, None);
        assert!(
            !std::iter::from_fn(|| events.try_recv().ok())
                .any(|event| matches!(event, ClientViewEvent::PlayerSpellsUpdated { .. }))
        );

        let description = PlayerDescriptionEventData {
            guid: player,
            sequence: 0,
            name: "Player".into(),
            wee_type: 1,
            pos: None,
            properties: Default::default(),
            positions: Default::default(),
            attributes: Default::default(),
            skills: Default::default(),
            enchantments: Vec::new(),
            spells: Default::default(),
            has_health: true,
            options1: Default::default(),
            options2: Default::default(),
            shortcuts: Vec::new(),
            hotbar_spells: Vec::new(),
            desired_comps: Vec::new(),
            spellbook_filters: 0,
            gameplay_options: Vec::new(),
            inventory: Vec::new(),
            equipped_objects: Vec::new(),
        };
        let message = GameMessage::GameEvent(Box::new(GameEventMessage {
            target: player,
            sequence: 0,
            event: GameEvent::PlayerDescription(Box::new(description)),
        }));
        client
            .handle_message(&encode_message(&message))
            .await
            .unwrap();
        assert_eq!(client.application_snapshot().known_spells, Some(vec![]));
        assert!(
            client
                .application_snapshot()
                .enchantments
                .unwrap()
                .instances
                .is_empty()
        );
        assert_eq!(
            client.application_snapshot().character_options,
            Some(PlayerCharacterOptions::default())
        );
        let flags = (holtburger_common::properties::EnchantmentTypeFlags::BODY_ARMOR_VALUE
            | holtburger_common::properties::EnchantmentTypeFlags::ADDITIVE
            | holtburger_common::properties::EnchantmentTypeFlags::BENEFICIAL)
            .bits();
        let effect = holtburger_protocol::messages::magic::Enchantment {
            spell_id: 123,
            spell_category: 7,
            power_level: 5,
            duration: -1.0,
            stat_mod_type: flags,
            stat_mod_value: 2.0,
            ..Default::default()
        };
        client.world.player.enchantments.upsert(effect);
        let snapshot_effects = client.application_snapshot().enchantments.unwrap();
        assert_eq!(snapshot_effects.instances[0].key.spell_id, 123);
        let mut changes = Vec::new();
        client.world.player.add_spell(3, &mut changes);
        client.world.player.add_spell(1, &mut changes);
        client.handle_world_events(changes).await.unwrap();
        assert_eq!(client.application_snapshot().known_spells, Some(vec![1, 3]));
        let mut changes = Vec::new();
        client.world.player.remove_spell(1, &mut changes);
        client.handle_world_events(changes).await.unwrap();
        assert_eq!(client.application_snapshot().known_spells, Some(vec![3]));

        // Home knowledge is retained independently of repeated player hydration and travel.
        client.portal.activation = None;
        client.conn.state = ClientState::InWorld;
        client.query_home().await.unwrap();
        let home_reply = GameMessage::GameEvent(Box::new(GameEventMessage {
            target: player,
            sequence: 1,
            event: GameEvent::HouseData(Box::new(HouseData {
                buy_time: 100,
                rent_time: 200,
                house_type: 1,
                maintenance_free: false,
                buy: vec![],
                rent: vec![],
                position: Default::default(),
            })),
        }));
        client
            .handle_message(&encode_message(&home_reply))
            .await
            .unwrap();
        let home = client.housing_snapshot();
        let query_sequence = client.session.game_action_sequence;
        let mut repeated_description = message.clone();
        if let GameMessage::GameEvent(event) = &mut repeated_description
            && let GameEvent::PlayerDescription(description) = &mut event.event
        {
            // Preserve the latest authoritative spell set in this repeated hydration fixture.
            description.spells = std::collections::BTreeMap::from([(3, 1.0)]);
        }
        client
            .handle_message(&encode_message(&repeated_description))
            .await
            .unwrap();
        assert_eq!(client.housing_snapshot(), home);
        assert_eq!(client.session.game_action_sequence, query_sequence);
        // Scene replacement is independent of character knowledge.
        client.start_world_activation(ClientWorldActivationState::Teleport, player);
        assert_eq!(client.housing_snapshot(), home);
        assert_eq!(client.session.game_action_sequence, query_sequence);
        assert_eq!(client.application_snapshot().known_spells, Some(vec![3]));
        assert!(client.application_snapshot().character_options.is_some());
        client.character_selection.character_id = Some(Guid(0x50000002));
        // PlayerCreate may already establish the selected identity before description hydration.
        client.world.player.guid = Guid(0x50000002);
        client.begin_world_entry_transition().await.unwrap();
        assert_eq!(
            client.housing_snapshot(),
            crate::client::housing::HousingSnapshot::default()
        );
        assert_eq!(client.application_snapshot().known_spells, None);
        assert!(client.application_snapshot().enchantments.is_none());
        assert_eq!(client.application_snapshot().character_options, None);
    }

    #[tokio::test]
    async fn test_spell_world_event_projects_supplied_snapshot() {
        let mut client = build_test_client();
        client.character.described_character = Some(client.world.player.guid);
        let mut events = client.subscribe_client_view_events();

        client.handle_world_event(&WorldEvent::PlayerSpellsChanged(vec![300, 100, 200]));

        let mut saw_spell_snapshot = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::PlayerSpellsUpdated { spell_ids }
                    if spell_ids == vec![300, 100, 200]
            ) {
                saw_spell_snapshot = true;
                break;
            }
        }

        assert!(saw_spell_snapshot);
    }

    #[tokio::test]
    async fn server_text_preserves_channel_and_verbatim_content() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();
        let message = "  The door is locked!\nTry another entrance.  ".to_string();
        for (sequence, event) in [
            GameEvent::CommunicationTransientString(Box::new(
                CommunicationTransientStringEventData {
                    message: message.clone(),
                },
            )),
            GameEvent::PopupString(Box::new(PopupStringEventData {
                message: message.clone(),
            })),
        ]
        .into_iter()
        .enumerate()
        {
            let encoded = encode_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
                target: Guid::NULL,
                sequence: sequence as u32,
                event,
            })));
            client.handle_message(&encoded).await.unwrap();
        }
        assert!(
            matches!(events.try_recv().unwrap(), ClientViewEvent::TransientString { message: text } if text == message)
        );
        assert!(
            matches!(events.try_recv().unwrap(), ClientViewEvent::PopupString { message: text } if text == message)
        );
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn test_confirmation_request_projects_active_confirmation_state() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();

        let encoded = encode_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: holtburger_common::Guid::NULL,
            sequence: 0x0E,
            event: GameEvent::CharacterConfirmationRequest(Box::new(
                CharacterConfirmationRequestEventData {
                    confirmation_type: ConfirmationType::CraftInteraction,
                    context: 0xDEADBEEF,
                    text: "Craft this item? Success chance is 42%.".to_string(),
                },
            )),
        })));

        client.handle_message(&encoded).await.unwrap();

        assert!(matches!(
            client.character.active_confirmation,
            Some(ActiveCharacterConfirmation {
                confirmation_type: ConfirmationType::CraftInteraction,
                context: 0xDEADBEEF,
                ..
            })
        ));

        let mut saw_projection = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::ActiveCharacterConfirmationUpdated {
                    confirmation: Some(ActiveCharacterConfirmation {
                        confirmation_type: ConfirmationType::CraftInteraction,
                        context: 0xDEADBEEF,
                        ..
                    }),
                }
            ) {
                saw_projection = true;
                break;
            }
        }

        assert!(saw_projection);
    }

    #[tokio::test]
    async fn test_confirmation_done_clears_matching_active_confirmation_state() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();
        client.character.active_confirmation = Some(ActiveCharacterConfirmation {
            request_id: 1,
            confirmation_type: ConfirmationType::CraftInteraction,
            context: 0xDEADBEEF,
            text: "Craft this item?".to_string(),
        });

        let encoded = encode_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: holtburger_common::Guid::NULL,
            sequence: 0x0F,
            event: GameEvent::CharacterConfirmationDone(Box::new(
                CharacterConfirmationDoneEventData {
                    confirmation_type: ConfirmationType::CraftInteraction,
                    context: 0xDEADBEEF,
                },
            )),
        })));

        client.handle_message(&encoded).await.unwrap();

        assert!(client.character.active_confirmation.is_none());
        assert_eq!(client.session.game_action_sequence, 1);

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
    async fn test_confirmation_done_does_not_auto_respond_for_fellowship() {
        let mut client = build_test_client();
        client.character.active_confirmation = Some(ActiveCharacterConfirmation {
            request_id: 1,
            confirmation_type: ConfirmationType::Fellowship,
            context: 0xDEADBEEF,
            text: "Join fellowship?".to_string(),
        });

        let encoded = encode_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: holtburger_common::Guid::NULL,
            sequence: 0x10,
            event: GameEvent::CharacterConfirmationDone(Box::new(
                CharacterConfirmationDoneEventData {
                    confirmation_type: ConfirmationType::Fellowship,
                    context: 0xDEADBEEF,
                },
            )),
        })));

        client.handle_message(&encoded).await.unwrap();

        assert!(client.character.active_confirmation.is_none());
        assert_eq!(client.session.game_action_sequence, 0);
    }

    #[tokio::test]
    async fn test_character_create_response_projects_pending_operation() {
        let mut client = build_test_client();
        let mut view_events = client.subscribe_client_view_events();
        client.character_selection.management = CharacterManagementState::Creating {
            name: "Bestie".into(),
        };

        let encoded = encode_message(&GameMessage::CharacterCreateResponse(Box::new(
            CharacterCreateResponseData {
                response: CharacterGenerationVerificationResponse::Ok,
                guid: Some(holtburger_common::Guid(0x5000_1234)),
                name: Some("Bestie".to_string()),
                seconds_disabled: Some(0),
            },
        )));

        client.handle_message(&encoded).await.unwrap();

        let mut saw_view = false;
        while let Ok(event) = view_events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::CharacterManagementResponse {
                    operation: Some(CharacterManagementOperation::Create),
                    response: CharacterCreateResponseData {
                        response: CharacterGenerationVerificationResponse::Ok,
                        ..
                    },
                }
            ) {
                saw_view = true;
                break;
            }
        }
        assert!(saw_view);
    }

    #[tokio::test]
    async fn selection_character_error_resolves_creation_in_the_recovery_snapshot() {
        let mut client = build_test_client();
        client.conn.state = ClientState::CharacterSelection;
        client.character_selection.management =
            CharacterManagementState::Creating { name: "Amy".into() };
        let encoded = encode_message(&GameMessage::CharacterError(Box::new(CharacterErrorData {
            error_id: CharacterError::LogonServerFull as u32,
        })));
        client.handle_message(&encoded).await.unwrap();
        assert_eq!(client.conn.state, ClientState::CharacterSelection);
        assert!(matches!(
            client.application_snapshot().character_management,
            CharacterManagementState::Rejected {
                operation: CharacterManagementOperation::Create,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn test_character_delete_response_projects_event() {
        let mut client = build_test_client();
        let mut view_events = client.subscribe_client_view_events();
        client.character_selection.management = CharacterManagementState::Deleting;

        let encoded = encode_message(&GameMessage::CharacterDeleteResponse);

        client.handle_message(&encoded).await.unwrap();

        let mut saw_view = false;
        while let Ok(event) = view_events.try_recv() {
            if matches!(event, ClientViewEvent::CharacterDeleteResponse) {
                saw_view = true;
                break;
            }
        }
        assert!(saw_view);
    }

    #[tokio::test]
    async fn test_player_info_world_event_projects_player_options() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();
        client.world.player.character_options.options1 =
            CharacterOptions1::USE_CRAFT_SUCCESS_DIALOG;
        client.world.player.character_options.options2 = CharacterOptions2::SHOW_HELM;

        client.handle_world_event(&WorldEvent::PlayerInfo(Box::new(Entity::new(
            holtburger_common::Guid(0x50000001),
            "Test Player".to_string(),
            WorldPosition::default(),
        ))));

        let mut saw_options_projection = false;
        let mut saw_authoritative_player_spawn = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::PlayerOptionsUpdated { options }
                    if options.options1 == CharacterOptions1::USE_CRAFT_SUCCESS_DIALOG
                        && options.options2 == CharacterOptions2::SHOW_HELM
            ) {
                saw_options_projection = true;
            }

            if matches!(
                event,
                ClientViewEvent::EntitySpawned { entity }
                    if entity.guid == holtburger_common::Guid(0x50000001)
                        && entity.name() == "Test Player"
            ) {
                saw_authoritative_player_spawn = true;
            }
        }

        assert!(saw_options_projection);
        assert!(saw_authoritative_player_spawn);
    }

    #[tokio::test]
    async fn use_done_finishes_busy_operation_with_weenie_hint() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();
        client.arm_busy_operation(crate::client::PendingOperation::UseWithTarget {
            spell_target: None,
        });

        let encoded_error = encode_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: holtburger_common::Guid::NULL,
            sequence: 0x11,
            event: GameEvent::WeenieError(Box::new(WeenieErrorEventData {
                error: WeenieError::FullInventoryLocation,
            })),
        })));
        client.handle_message(&encoded_error).await.unwrap();

        let encoded_done = encode_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: holtburger_common::Guid::NULL,
            sequence: 0x12,
            event: GameEvent::UseDone(Box::new(UseDoneEventData {
                error: WeenieError::None,
            })),
        })));
        client.handle_message(&encoded_done).await.unwrap();

        assert!(client.character.active_busy_operation.is_none());

        let mut saw_completion = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::BusyOperationFinished {
                    operation: BusyOperationKind::UseWithTarget,
                    result: BusyOperationResult::Completed {
                        error: WeenieError::FullInventoryLocation,
                        parameter: None,
                    },
                }
            ) {
                saw_completion = true;
                break;
            }
        }

        assert!(saw_completion);
    }

    #[tokio::test]
    async fn use_done_with_explicit_error_finishes_busy_operation_directly() {
        let mut client = build_test_client();
        let mut events = client.subscribe_client_view_events();
        client.arm_busy_operation(crate::client::PendingOperation::UseWithTarget {
            spell_target: None,
        });

        let encoded = encode_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: holtburger_common::Guid::NULL,
            sequence: 0x13,
            event: GameEvent::UseDone(Box::new(UseDoneEventData {
                error: WeenieError::NoObject,
            })),
        })));
        client.handle_message(&encoded).await.unwrap();

        let mut saw_completion = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::BusyOperationFinished {
                    operation: BusyOperationKind::UseWithTarget,
                    result: BusyOperationResult::Completed {
                        error: WeenieError::NoObject,
                        parameter: None,
                    },
                }
            ) {
                saw_completion = true;
                break;
            }
        }

        assert!(saw_completion);
    }

    #[tokio::test]
    async fn character_roster_adopts_exact_server_account_identity() {
        for account_name in ["account", "Account"] {
            let mut client = build_test_client();
            client.character_selection.account_name = "ACCOUNT".into();
            client.conn.authenticating = true;
            client
                .handle_message(&encode_message(&GameMessage::CharacterList(Box::new(
                    CharacterListData {
                        characters: vec![],
                        max_slots: 11,
                        account_name: account_name.into(),
                        use_turbine_chat: false,
                        has_tod_expansion: true,
                    },
                ))))
                .await
                .unwrap();

            assert_eq!(client.character_selection.account_name, account_name);
            assert_eq!(client.conn.state, ClientState::CharacterSelection);
            assert!(!client.conn.authenticating);
        }
    }

    #[tokio::test]
    async fn authentication_rejections_are_retained_and_terminal() {
        for raw in [
            CharacterError::Logon as u32,
            CharacterError::AccountDoesntExist as u32,
            0xfedc_ba98,
        ] {
            let mut client = build_test_client();
            client.conn.authenticating = true;
            let encoded =
                encode_message(&GameMessage::CharacterError(Box::new(CharacterErrorData {
                    error_id: raw,
                })));
            client.handle_message(&encoded).await.unwrap();
            let outcome = client.exit_outcome().unwrap().clone();
            assert_eq!(client.conn.state, ClientState::Disconnected);
            assert_eq!(outcome.cause, ClientExitCause::ServerDisconnect);
            assert_eq!(
                outcome.failure.as_ref().unwrap().cause,
                crate::client::ConnectionFailureCause::Character(raw.into())
            );
            assert_eq!(
                client.application_snapshot().lifecycle,
                ClientLifecycleState::Exiting {
                    outcome: outcome.clone()
                }
            );
            client
                .handle_message(&encode_message(&GameMessage::CharacterList(Box::new(
                    CharacterListData {
                        characters: vec![],
                        max_slots: 11,
                        account_name: "test".into(),
                        use_turbine_chat: false,
                        has_tod_expansion: true,
                    },
                ))))
                .await
                .unwrap();
            assert_eq!(client.exit_outcome(), Some(&outcome));
            assert_eq!(client.conn.state, ClientState::Disconnected);
        }
    }

    #[tokio::test]
    async fn entry_refusal_restores_roster_and_blocks_late_world_traffic() {
        let mut client = build_test_client();
        client.conn.state = ClientState::CharacterSelection;
        let guid = Guid(0x5000_1234);
        client.character_selection.characters.push(CharacterEntry {
            guid,
            name: "Amy".into(),
            delete_time: 0,
        });
        client.character_selection.character_id = Some(guid);
        client.begin_world_entry_transition().await.unwrap();
        client
            .handle_message(&encode_message(&GameMessage::CharacterError(Box::new(
                CharacterErrorData {
                    error_id: CharacterError::EnterGameCharacterInWorld as u32,
                },
            ))))
            .await
            .unwrap();
        assert_eq!(client.conn.state, ClientState::CharacterSelection);
        assert!(client.portal.activation.is_none());
        assert!(client.character.event_ordering.is_none());
        assert!(client.exit_outcome().is_none());
        assert!(client.character_selection.character_id.is_none());
        let before = client.application_snapshot();
        let sent = client.session.bytes_out;
        client
            .handle_message(&encode_message(
                &GameMessage::CharacterEnterWorldServerReady,
            ))
            .await
            .unwrap();
        client
            .handle_message(&encode_message(&GameMessage::PlayerCreate(Box::new(
                PlayerCreateData { guid },
            ))))
            .await
            .unwrap();
        assert_eq!(client.session.bytes_out, sent);
        assert_eq!(client.world.player.guid, Guid::NULL);
        assert_eq!(client.application_snapshot().lifecycle, before.lifecycle);
        client
            .handle_command(ClientCommand::SelectCharacter(guid))
            .await
            .unwrap();
        assert!(client.character_selection.entry_rejection.is_none());
        assert_eq!(client.conn.state, ClientState::EnteringWorld);
    }

    #[tokio::test]
    async fn ban_is_terminal_even_in_the_retired_character_logout_gap() {
        let mut client = build_test_client();
        client.conn.state = ClientState::LoggingOut;
        let data = AccountBannedData {
            duration_seconds: 3600,
            reason: Some(" - test reason".into()),
        };
        client
            .handle_message(&encode_message(&GameMessage::AccountBanned(Box::new(
                data.clone(),
            ))))
            .await
            .unwrap();
        assert_eq!(
            client
                .exit_outcome()
                .unwrap()
                .failure
                .as_ref()
                .unwrap()
                .cause,
            crate::client::ConnectionFailureCause::AccountBanned(data)
        );
        let diagnostic = client.exit_outcome().unwrap().diagnostic();
        assert!(diagnostic.contains("3600 seconds"));
        assert!(diagnostic.contains("test reason"));
    }
    #[tokio::test]
    async fn boot_preserves_optional_reason_and_in_world_eviction_is_terminal() {
        for reason in [
            None,
            Some(String::new()),
            Some("custom server explanation".into()),
        ] {
            let mut client = build_test_client();
            client.conn.authenticating = true;
            client
                .handle_message(&encode_message(&GameMessage::AccountBoot(Box::new(
                    BootAccountData {
                        reason: reason.clone(),
                    },
                ))))
                .await
                .unwrap();
            assert_eq!(
                client
                    .exit_outcome()
                    .unwrap()
                    .failure
                    .as_ref()
                    .unwrap()
                    .cause,
                crate::client::ConnectionFailureCause::AccountBoot(reason)
            );
        }
        for code in [CharacterError::Logon, CharacterError::ServerCrash1] {
            let mut client = build_test_client();
            client.conn.state = ClientState::InWorld;
            client
                .handle_message(&encode_message(&GameMessage::CharacterError(Box::new(
                    CharacterErrorData {
                        error_id: code as u32,
                    },
                ))))
                .await
                .unwrap();
            assert_eq!(client.conn.state, ClientState::Disconnected);
            assert!(client.exit_outcome().unwrap().failure.is_some());
        }
        let mut client = build_test_client();
        client.conn.authenticating = true;
        client
            .handle_message(&encode_message(&GameMessage::CharacterError(Box::new(
                CharacterErrorData {
                    error_id: CharacterError::None as u32,
                },
            ))))
            .await
            .unwrap();
        assert_eq!(client.conn.state, ClientState::Connected);
        assert!(client.exit_outcome().is_none());
    }
}
