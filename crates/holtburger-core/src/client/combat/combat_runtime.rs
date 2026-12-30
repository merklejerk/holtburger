//! Shared combat request execution; world and existing operation owners retain state.
use crate::client::combat_engagement::CombatControlEffect;
use crate::client::control::ControlSource;
use crate::client::movement_types::ClientMovementPolicy;
use crate::client::types::{
    ActionResultReason, ActionResultSource, ClientAttackProfile, ClientCommand, ClientViewEvent,
    SpellCastAim,
};
use crate::client::{ClientRuntime, ClientState};
use anyhow::Result;
use holtburger_common::properties::{PropertyString, WorldObjectExt, WorldObjectPropertyAccessors};
use holtburger_common::{CharacterOption, Guid};
use holtburger_protocol::messages::combat::CombatMode;
use holtburger_protocol::messages::movement::MotionStance;
use holtburger_protocol::messages::*;
use holtburger_world::context::WorldContextExt;
use holtburger_world::entity::EntityMotionDirective;
use holtburger_world::spell::SpellCastingRoute;
use holtburger_world::{ContactState, SpatialBodyId};
use std::time::{Duration, Instant};

/// Resolved cast request shared by wire publication and pending-operation correlation.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PreparedSpellCast {
    /// Canonical spell identifier after stripping the frontend marker bit.
    spell_id: u32,
    /// Actual recipient after resolving self-target and untargeted spell routes.
    target: Option<Guid>,
}

/// Single-slot queued spell cast awaiting completion of the active busy operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::client) struct QueuedSpellCast {
    /// Validated spell and target resolved when the cast was requested.
    action: PreparedSpellCast,
    /// Character identity at submission; mismatched characters never replay.
    character: Guid,
    /// Portal/world generation at submission; mismatched generations never replay.
    generation: u64,
}

impl PreparedSpellCast {
    fn to_action(&self) -> GameAction {
        match self.target {
            Some(target) => GameAction::CastTargetedSpell(Box::new(CastTargetedSpellActionData {
                target,
                spell_id: self.spell_id,
            })),
            None => GameAction::CastUntargetedSpell(Box::new(CastUntargetedSpellActionData {
                spell_id: self.spell_id,
            })),
        }
    }
}

impl ClientRuntime {
    fn combat_refill_duration(&self) -> Duration {
        if self.world.player.last_server_motion_style == Some(MotionStance::DualWieldCombat) {
            Duration::from_millis(800)
        } else {
            Duration::from_secs(1)
        }
    }

    fn emit_combat_status_if_changed(&self, previous: crate::client::types::ClientCombatStatus) {
        let current = self.combat_engagement.status();
        if current != previous {
            let _ = self
                .client_view_event_tx
                .send(ClientViewEvent::CombatStatusUpdated(current));
        }
    }

    fn combat_request_ready(&self) -> bool {
        let Some(desired) = self.combat_engagement.status().desired else {
            return false;
        };
        let movement_ready = match desired.profile {
            // ACE owns melee range, visibility and approach. Local crowd geometry must not
            // prevent an attack request from reaching the server's admission checks.
            ClientAttackProfile::Melee { .. } => !self.movement.has_active_manual_drive(),
            ClientAttackProfile::Missile { .. } => self.missile_request_ready(),
        };
        !self.world.player_is_dead()
            && self.world.player_combat_mode() == desired.profile.combat_mode()
            && !self.world.is_player_combat_stance_desynced()
            && self
                .world
                .combat_target_status(desired.target)
                .is_available()
            && movement_ready
            && self.character.active_busy_operation.is_none()
            && !self.inventory_change_pending()
    }

    /// Physical prediction can gate jumping locally. Navigation has no local support solver,
    /// so ACE owns that decision (Player_Missile.cs:64, Player.cs:49); unknown support must not
    /// permanently prevent requests or become an invented grounded body.
    fn missile_request_ready(&self) -> bool {
        match self.movement.movement_policy() {
            ClientMovementPolicy::Navigation => true,
            ClientMovementPolicy::Physical => self
                .world
                .runtime_body_view(SpatialBodyId::LocalPlayer(self.world.player.guid))
                .is_some_and(|body| body.contact == ContactState::Grounded),
        }
    }

    /// Retires invalid or abandoned engagements; ACE owns melee approach after request admission.
    pub(in crate::client) fn maintain_combat_engagement(&mut self) {
        let previous = self.combat_engagement.status();
        let Some(desired) = previous.desired else {
            return;
        };
        let unavailable = !self
            .world
            .combat_target_status(desired.target)
            .is_available();
        let mode_changed = self.world.player_combat_mode() != desired.profile.combat_mode()
            && self.combat_engagement.has_sent_sequence();
        let melee = matches!(desired.profile, ClientAttackProfile::Melee { .. });
        let outside_leash = melee
            && self
                .world
                .cylinder_distance(self.world.player.guid, desired.target)
                .is_some_and(|distance| distance >= self.combat_tuning.melee_max_chase_distance());
        if unavailable
            || mode_changed
            || outside_leash
            || melee && self.movement.has_active_manual_drive()
        {
            self.combat_engagement.stop();
            self.emit_combat_status_if_changed(previous);
        }
    }

    /// Ends desired combat when another movement owner takes control.
    pub(in crate::client) fn interrupt_combat_for_movement(&mut self) {
        let previous = self.combat_engagement.status();
        if previous.desired.is_none() {
            return;
        }
        self.combat_engagement.stop();
        self.emit_combat_status_if_changed(previous);
    }

    /// Applies the active attack family's player-movement interruption policy.
    pub(in crate::client) fn interrupt_combat_for_player_movement(&mut self) {
        let Some(desired) = self.combat_engagement.status().desired else {
            return;
        };
        if matches!(desired.profile, ClientAttackProfile::Missile { .. }) {
            // RETAIL DIVERGENCE: retail requires the missile Ready forward command and cancels
            // auto-repeat after movement leaves it; jump also cancels it. ACE's accepted
            // missile loop has no ordinary-movement guard (Player_Missile.cs:280-304), so
            // preserving the sequence enables mobile missile combat. Restoring retail behavior
            // would make manual movement and jump retire missile fire. Census: five core
            // movement-interruption entry points; all 14 commands in all three missile stances
            // across nine humanoid motion tables; 22 supported humanoid layouts; and four
            // Olthoi entries retaining full-body fallback.
            return;
        }
        self.interrupt_combat_for_movement();
    }

    /// Whether a received server directive supersedes combat-owned movement.
    ///
    /// ACE melee sticky remains combat-owned for its sent target. All `TurnToObject` directives
    /// while missile-engaged are suppressed before world admission and ignored here; any other
    /// directive that reaches this policy retires missile combat rather than introducing chase
    /// movement.
    pub(in crate::client) fn server_motion_interrupts_combat(
        &self,
        data: &MovementEventData,
    ) -> bool {
        let Some(directive) = EntityMotionDirective::from_movement_event(data) else {
            return false;
        };
        // Facing-only TurnToObject directives (e.g., stale rotations from a prior target or recent
        // corpse interaction) must never cancel an active, charging, or waiting missile engagement.
        if self.combat_engagement.is_missile_engaged()
            && matches!(directive, EntityMotionDirective::TurnToObject { .. })
        {
            return false;
        }
        let Some(sent) = self.combat_engagement.sent_engagement() else {
            return true;
        };
        match sent.profile {
            ClientAttackProfile::Melee { .. } => directive.target_guid() != Some(sent.target),
            ClientAttackProfile::Missile { .. } => true,
        }
    }

    pub(in crate::client) async fn advance_combat_engagement(
        &mut self,
        now: Instant,
    ) -> Result<()> {
        self.drain_queued_spell_cast().await?;
        let previous = self.combat_engagement.status();
        let ready = self.combat_request_ready();
        let effect = self.combat_engagement.next_effect(now, ready);
        match effect {
            Some(CombatControlEffect::Attack(engagement)) => {
                self.send_targeted_attack(engagement.target, engagement.profile, now)
                    .await?;
            }
            Some(CombatControlEffect::Cancel) => {
                log::info!(">>> Retiring shared combat engagement");
                self.send_game_action(GameAction::CancelAttack(Box::new(
                    CancelAttackActionData {},
                )))
                .await?;
            }
            None => {}
        }
        self.emit_combat_status_if_changed(previous);
        Ok(())
    }

    async fn send_targeted_attack(
        &mut self,
        target: Guid,
        profile: ClientAttackProfile,
        now: Instant,
    ) -> Result<()> {
        let result = match profile {
            ClientAttackProfile::Melee { height, power } => {
                log::info!(
                    ">>> Shared melee engagement on 0x{:08X} ({:?}, power {:.2})",
                    target.0,
                    height,
                    power
                );
                self.send_game_action(GameAction::TargetedMeleeAttack(Box::new(
                    TargetedMeleeAttackActionData {
                        target_guid: target,
                        attack_height: height,
                        power_level: power,
                    },
                )))
                .await
            }
            ClientAttackProfile::Missile { height, accuracy } => {
                log::info!(
                    ">>> Shared missile engagement on 0x{:08X} ({:?}, accuracy {:.2})",
                    target.0,
                    height,
                    accuracy
                );
                self.send_game_action(GameAction::TargetedMissileAttack(Box::new(
                    TargetedMissileAttackActionData {
                        target_guid: target,
                        attack_height: height,
                        accuracy_level: accuracy,
                    },
                )))
                .await
            }
        };
        result?;
        let name = self
            .world
            .entities
            .get(target)
            .and_then(|entity| entity.get_string_prop(PropertyString::Name));
        self.combat_attribution.sent(target, name, now);
        self.emit_entity_combat_observed(target, now);
        Ok(())
    }

    /// Resolve name-only feedback once against successful physical attack history.
    pub(in crate::client) fn attribute_combat_outcome(
        &mut self,
        name: &str,
        now: Instant,
    ) -> crate::client::types::CombatOutcomeContext {
        let attribution = self.combat_attribution.resolve(name, now);
        crate::client::types::CombatOutcomeContext {
            world_generation: self.conn.world_generation,
            attribution,
        }
    }

    /// Interpret network text once; unsupported messages carry no cosmetic companion.
    pub(in crate::client) fn interpret_server_combat_text(
        &mut self,
        chat_type: ChatMessageTypeId,
        message: &str,
        now: Instant,
    ) -> Option<crate::client::types::ServerTextCombatOutcome> {
        use crate::client::server_combat_text::RecognizedCombatText;
        match crate::client::server_combat_text::recognize(chat_type, message)? {
            RecognizedCombatText::Outgoing(parsed) => {
                let attribution =
                    self.combat_attribution
                        .resolve_text(parsed.defender_name, parsed.source, now);
                Some(crate::client::types::ServerTextCombatOutcome::Outgoing {
                    context: crate::client::types::CombatOutcomeContext {
                        world_generation: self.conn.world_generation,
                        attribution,
                    },
                    kind: parsed.kind,
                })
            }
            RecognizedCombatText::SelfSpellResisted => Some(
                crate::client::types::ServerTextCombatOutcome::SelfSpellResisted {
                    world_generation: self.conn.world_generation,
                },
            ),
        }
    }

    pub(in crate::client) fn observe_attack_done(
        &mut self,
        wire_error: holtburger_protocol::errors::WeenieError,
        now: Instant,
    ) -> crate::client::types::AttackDoneOutcome {
        let previous = self.combat_engagement.status();
        let target_available = previous.desired.is_some_and(|desired| {
            self.world
                .combat_target_status(desired.target)
                .is_available()
        });
        let outcome = self
            .combat_engagement
            .attack_done(wire_error, target_available, now);
        if self.combat_engagement.sent_engagement().is_none() {
            self.combat_attribution.retire(now);
        }
        self.emit_combat_status_if_changed(previous);
        outcome
    }

    pub(in crate::client) fn observe_attack_commenced(&mut self) {
        let previous = self.combat_engagement.status();
        self.combat_engagement.attack_commenced();
        self.emit_combat_status_if_changed(previous);
    }

    pub(in crate::client) fn observe_combat_action_result(&mut self, reason: &ActionResultReason) {
        if let ActionResultReason::Weenie(error, _) = reason {
            self.combat_engagement.note_weenie_error(*error);
        }
    }

    pub(in crate::client) fn reset_combat_engagement(&mut self) {
        let previous = self.combat_engagement.status();
        self.combat_engagement.reset();
        self.combat_attribution.clear();
        self.emit_combat_status_if_changed(previous);
    }

    /// Establishes the server-side repeat policy used by the shared attack owner.
    ///
    /// ACE persists character options but does not acknowledge this action. Ordered session
    /// delivery is the contract: activation sends this before exposing an attack-capable world,
    /// then mirrors the requested value locally so teleport retries do not write it again.
    pub(in crate::client) async fn establish_attack_repeat_policy(&mut self) -> Result<()> {
        if self
            .world
            .player
            .character_option_enabled(CharacterOption::AutoRepeatAttacks)
        {
            return Ok(());
        }

        self.set_character_option(CharacterOption::AutoRepeatAttacks, true)
            .await
    }

    /// Stops any active combat engagement originated by `ControlSource::Automation`.
    pub(in crate::client) async fn cancel_automation_combat(&mut self) -> Result<()> {
        let previous = self.combat_engagement.status();
        if self.combat_engagement.stop_if_automation() {
            self.emit_combat_status_if_changed(previous);
            self.advance_combat_engagement(Instant::now()).await?;
        }
        Ok(())
    }

    pub(in crate::client) async fn handle_combat_command(
        &mut self,
        origin: ControlSource,
        command: ClientCommand,
    ) -> Result<()> {
        if !matches!(self.conn.state, ClientState::InWorld) {
            return Ok(());
        }
        match command {
            ClientCommand::CastSpell { spell_id, aim } => self.cast_spell(spell_id, aim).await,
            ClientCommand::BeginCombatEngagement {
                target,
                profile,
                intent_sequence,
            } => {
                let previous = self.combat_engagement.status();
                if !self.combat_engagement.admit_intent(origin, intent_sequence) {
                    return Ok(());
                }
                if self.world.player_is_dead() {
                    self.reject_combat_request("You cannot attack while dead.");
                    self.emit_combat_status_if_changed(previous);
                    return Ok(());
                }
                if !self.world.combat_target_status(target).is_available() {
                    self.reject_combat_request("Select a valid target before attacking.");
                    self.emit_combat_status_if_changed(previous);
                    return Ok(());
                }
                let profile = profile.normalized();
                self.combat_engagement.begin_from(
                    origin,
                    target,
                    profile,
                    Instant::now(),
                    self.combat_refill_duration(),
                );
                self.emit_combat_status_if_changed(previous);
                let desired_mode = profile.combat_mode();
                if self.world.player_combat_mode() != desired_mode
                    || self.world.is_player_combat_stance_desynced()
                {
                    self.request_combat_mode(desired_mode).await?;
                }
                Ok(())
            }
            ClientCommand::UpdateCombatProfile(profile) => {
                let previous = self.combat_engagement.status();
                self.combat_engagement.update_profile(profile);
                self.emit_combat_status_if_changed(previous);
                Ok(())
            }
            ClientCommand::StopCombatEngagement { intent_sequence } => {
                let previous = self.combat_engagement.status();
                if !self.combat_engagement.admit_intent(origin, intent_sequence) {
                    return Ok(());
                }
                self.combat_engagement.stop();
                self.emit_combat_status_if_changed(previous);
                self.advance_combat_engagement(Instant::now()).await
            }
            ClientCommand::ToggleCombatMode => {
                // An equipment transaction temporarily enters peace. Do not interpret that
                // intermediate stance as a new player request or interrupt its restoration.
                if self.equipment_change_pending() {
                    self.emit_action_result(
                        ActionResultSource::Client,
                        ActionResultReason::General(
                            "Wait for the equipment change to finish.".into(),
                        ),
                    );
                    return Ok(());
                }
                let current = self.world.player_combat_mode();
                if self.world.player.guid == Guid::NULL || current == CombatMode::Undef {
                    self.emit_action_result(
                        ActionResultSource::Client,
                        ActionResultReason::General(
                            "Character combat state has not arrived yet.".into(),
                        ),
                    );
                    return Ok(());
                }
                let stance_desynced_in_peace =
                    self.world.is_player_combat_stance_desynced_in_peace();
                let mode = if stance_desynced_in_peace {
                    CombatMode::NonCombat
                } else {
                    match current {
                        CombatMode::NonCombat => self.world.get_suggested_combat_mode(),
                        _ => CombatMode::NonCombat,
                    }
                };
                if mode == current && !stance_desynced_in_peace {
                    self.emit_action_result(
                        ActionResultSource::Client,
                        ActionResultReason::General(
                            "You cannot enter combat with the currently held equipment.".into(),
                        ),
                    );
                    return Ok(());
                }
                // Stance completion is a mode/motion update, not UseDone. The server owns its
                // animation queue, so do not arm use busy state.
                self.send_game_action(GameAction::ChangeCombatMode(Box::new(
                    ChangeCombatModeActionData { mode },
                )))
                .await
            }
            ClientCommand::SetCombatMode(mode) => {
                self.cancel_equipment_set_peace();
                self.stop_equipment_change(
                    "Combat mode changed by another command; the last request may still complete",
                );
                log::info!(">>> Changing combat mode to: {:?}", mode);
                self.request_combat_mode(mode).await
            }
            _ => unreachable!(),
        }
    }

    /// Requests `mode` from the server, transparently resyncing through `NonCombat` first when
    /// server motion stance is desynced in peace so server no-op guards do not drop the request.
    pub(in crate::client) async fn request_combat_mode(&mut self, mode: CombatMode) -> Result<()> {
        if mode != CombatMode::NonCombat && self.world.is_player_combat_stance_desynced_in_peace() {
            let now = Instant::now();
            self.expire_pending_combat_mode(now);
            if let Some(pending) = self.pending_combat_mode() {
                if mode != pending {
                    self.emit_action_result(
                        ActionResultSource::Client,
                        ActionResultReason::General(
                            "Wait for the pending combat-mode request.".into(),
                        ),
                    );
                }
                return Ok(());
            }
            self.session
                .send_action(GameAction::ChangeCombatMode(Box::new(
                    ChangeCombatModeActionData {
                        mode: CombatMode::NonCombat,
                    },
                )))
                .await?;
            self.portal.pending_combat_mode = Some(crate::client::PendingCombatMode {
                mode,
                phase: crate::client::PendingCombatModePhase::AwaitingPeaceResync,
                deadline: now + crate::client::COMBAT_MODE_TIMEOUT,
            });
            return Ok(());
        }
        self.send_game_action(GameAction::ChangeCombatMode(Box::new(
            ChangeCombatModeActionData { mode },
        )))
        .await
    }

    /// Dispatches the follow-up `ChangeCombatMode(target)` once the server echoes `NonCombat`
    /// for an in-flight peace resync.
    pub(in crate::client) async fn advance_pending_combat_mode_resync(&mut self) -> Result<()> {
        let now = Instant::now();
        self.expire_pending_combat_mode(now);
        let Some(pending) = self.portal.pending_combat_mode else {
            return Ok(());
        };
        if pending.phase != crate::client::PendingCombatModePhase::ReadyToSendTarget {
            return Ok(());
        }
        let target = pending.mode;
        self.portal.pending_combat_mode = Some(crate::client::PendingCombatMode {
            mode: target,
            phase: crate::client::PendingCombatModePhase::AwaitingTarget,
            deadline: now + crate::client::COMBAT_MODE_TIMEOUT,
        });
        if let Err(error) = self
            .session
            .send_action(GameAction::ChangeCombatMode(Box::new(
                ChangeCombatModeActionData { mode: target },
            )))
            .await
        {
            self.portal.pending_combat_mode = None;
            return Err(error);
        }
        Ok(())
    }

    pub(in crate::client) fn validate_spell_cast(
        &self,
        spell_id: u32,
        aim: SpellCastAim,
    ) -> Result<(), &'static str> {
        self.prepare_spell_cast(spell_id, aim).map(|_| ())
    }

    fn prepare_spell_cast(
        &self,
        spell_id: u32,
        aim: SpellCastAim,
    ) -> Result<PreparedSpellCast, &'static str> {
        let spell_id = spell_id & 0x7fff_ffff;
        let Some(spell) = self.world.spell_catalog.get(spell_id) else {
            return Err("Spell definition is unavailable.");
        };
        if self.character.described_character == Some(self.world.player.guid)
            && !self.world.player.spells.contains_key(&spell_id)
        {
            return Err("You do not know this spell.");
        }
        if !self.magic_stance_allows_cast() {
            return Err("Switch to Magic combat mode before casting spells.");
        }
        let target = match spell.casting_route() {
            // Retail behavior is to always send CastTargetedSpell with the caster's GUID for
            // self-targeted spells; CastUntargetedSpell omits the target recipient and suppresses
            // target-bound spell effects and fast-buff recoil on the server.
            SpellCastingRoute::SelfTarget => Some(self.world.player.guid),
            SpellCastingRoute::Untargeted => None,
            SpellCastingRoute::SelectedTarget => match aim {
                SpellCastAim::Untargeted => None,
                SpellCastAim::Normal { selection } => {
                    let Some(target) = selection.filter(|id| *id != Guid::NULL) else {
                        return Err("Select a target before casting this spell.");
                    };
                    Some(target)
                }
            },
        };
        if self.world.player.guid == Guid::NULL {
            return Err("Character identity has not arrived yet.");
        }
        Ok(PreparedSpellCast { spell_id, target })
    }

    pub(in crate::client) fn cancel_queued_spell_cast(&mut self) {
        self.portal.queued_spell_cast = None;
    }

    /// Competing gameplay commands supersede a queued spell; movement preserves slide-casting.
    pub(in crate::client) fn cancel_queued_spell_for_command(&mut self, cmd: &ClientCommand) {
        let cancels_queue = match cmd {
            ClientCommand::SetCombatMode(mode) => *mode != CombatMode::Magic,
            ClientCommand::ToggleCombatMode
            | ClientCommand::BeginCombatEngagement { .. }
            | ClientCommand::SetRestPosture(_)
            | ClientCommand::SoulEmote { .. }
            | ClientCommand::ApplyEquipmentSet { .. }
            | ClientCommand::SubmitInventory { .. }
            | ClientCommand::AutoMergeContainer { .. }
            | ClientCommand::Use { .. }
            | ClientCommand::UseWithTarget { .. }
            | ClientCommand::SubmitItemUse(_)
            | ClientCommand::SalvageItemsWith { .. }
            | ClientCommand::SubmitSalvage(_)
            | ClientCommand::VendorTrade(_)
            | ClientCommand::SubmitHousingPayment(_)
            | ClientCommand::SubmitHousingManagement(_)
            | ClientCommand::Trade(_)
            | ClientCommand::Recall(_)
            | ClientCommand::TeleportToMapPosition(_)
            | ClientCommand::Suicide
            | ClientCommand::Logout
            | ClientCommand::Disconnect
            | ClientCommand::Quit => true,
            _ => false,
        };
        if cancels_queue {
            self.cancel_queued_spell_cast();
        }
    }

    fn magic_stance_allows_cast(&self) -> bool {
        let now = Instant::now();
        match self
            .portal
            .pending_combat_mode
            .filter(|pending| now < pending.deadline)
        {
            // Only allow casting once `ChangeCombatMode(Magic)` has actually been sent on the wire.
            Some(pending) => {
                pending.mode == CombatMode::Magic
                    && pending.phase == crate::client::PendingCombatModePhase::AwaitingTarget
            }
            None => self.world.player_combat_mode() == CombatMode::Magic,
        }
    }

    fn queued_spell_cast_is_dispatchable(&self, queued: &QueuedSpellCast) -> bool {
        if !matches!(self.conn.state, ClientState::InWorld)
            || self.portal.activation.is_some()
            || queued.character != self.world.player.guid
            || queued.generation != self.conn.world_generation
            || self.world.player.guid == Guid::NULL
            || self.world.player_is_dead()
            || self.inventory_change_pending()
            || !self.magic_stance_allows_cast()
        {
            return false;
        }
        if self.character.described_character == Some(self.world.player.guid)
            && !self
                .world
                .player
                .spells
                .contains_key(&queued.action.spell_id)
        {
            return false;
        }
        if let Some(target) = queued.action.target
            && target != self.world.player.guid
        {
            let Some(entity) = self.world.entities.get(target) else {
                return false;
            };
            if entity.is_creature()
                && entity
                    .motion_command()
                    .is_some_and(InterpretedMotionCommand::is_dead)
            {
                return false;
            }
        }
        true
    }

    async fn dispatch_prepared_spell_cast(&mut self, action: PreparedSpellCast) -> Result<()> {
        if !self.arm_busy_operation(crate::client::PendingOperation::SpellCast {
            target: action.target,
        }) {
            unreachable!("spell cast dispatch requires idle busy ownership");
        }
        let result = self.send_game_action(action.to_action()).await;
        if let (Ok(()), Some(target)) = (&result, action.target) {
            self.record_sent_targeted_spell(target, action.spell_id);
        }
        if result.is_err() {
            self.clear_busy_operation();
        }
        result
    }

    /// Dispatches the retained queued spell once busy ownership is idle and preconditions hold.
    pub(in crate::client) async fn drain_queued_spell_cast(&mut self) -> Result<()> {
        if self.character.active_busy_operation.is_some() {
            return Ok(());
        }
        let Some(queued) = self.portal.queued_spell_cast.take() else {
            return Ok(());
        };
        if !self.queued_spell_cast_is_dispatchable(&queued) {
            return Ok(());
        }
        self.dispatch_prepared_spell_cast(queued.action).await
    }

    async fn cast_spell(&mut self, spell_id: u32, aim: SpellCastAim) -> Result<()> {
        let action = match self.prepare_spell_cast(spell_id, aim) {
            Ok(action) => action,
            Err(message) => {
                self.reject_combat_request(message);
                return Ok(());
            }
        };
        if self.character.active_busy_operation.is_some() {
            // RETAIL DIVERGENCE: Retail behavior is to send every spell cast immediately without
            // a local busy gate and let the server reject overlapping casts with YoureTooBusy
            // (with optional server-side single-cast recoil queueing only after release). Instead,
            // we retain a single replaceable client-side queued cast while any busy operation is
            // active and dispatch it when busy ownership completes, suppressing local busy
            // rejections. Restoring retail behavior would either emit repeated busy errors during
            // spell chaining or weaken core's single-in-flight busy/target-tracking invariant.
            // Census: all ClientCommand::CastSpell callers (h3d spell bar, h3d spells panel, TUI
            // spells tab, and scripting); wire actions remain standard
            // CastTargetedSpell/CastUntargetedSpell.
            self.portal.queued_spell_cast = Some(QueuedSpellCast {
                action,
                character: self.world.player.guid,
                generation: self.conn.world_generation,
            });
            return Ok(());
        }
        self.portal.queued_spell_cast = None;
        self.dispatch_prepared_spell_cast(action).await
    }

    /// Both explicit casts and spell-bearing item uses supply the same cosmetic identity hints.
    pub(in crate::client) fn record_sent_targeted_spell(&mut self, target: Guid, spell_id: u32) {
        if target == self.world.player.guid || target == Guid::NULL {
            return;
        }
        // Item use can proceed without catalog data; missing identity never invents attribution.
        let Some(spell) = self.world.spell_catalog.get(spell_id) else {
            return;
        };
        let now = Instant::now();
        let name = self
            .world
            .entities
            .get(target)
            .and_then(|entity| entity.get_string_prop(PropertyString::Name));
        self.combat_attribution
            .sent_cast(target, name, &spell.name, now);
        if !spell.is_beneficial() {
            self.emit_entity_combat_observed(target, now);
        }
    }

    pub(in crate::client) fn emit_attributed_combat_observation(
        &self,
        attribution: crate::client::types::CombatOutcomeAttribution,
        observed_at: Instant,
    ) {
        if let crate::client::types::CombatOutcomeAttribution::Attributed { target } = attribution {
            self.emit_entity_combat_observed(target, observed_at);
        }
    }

    pub(in crate::client) fn emit_entity_combat_observed(
        &self,
        target: Guid,
        observed_at: Instant,
    ) {
        if target == self.world.player.guid || target == Guid::NULL {
            return;
        }
        let Some(entity) = self.world.entities.get(target) else {
            return;
        };
        let _ = self
            .client_view_event_tx
            .send(ClientViewEvent::EntityCombatObserved {
                guid: target,
                world_generation: self.conn.world_generation,
                instance_sequence: entity.instance_sequence(),
                observed_at: self.dynamic_entity_host_time_at(observed_at),
            });
    }

    fn reject_combat_request(&mut self, message: &str) {
        self.emit_action_result(
            ActionResultSource::Client,
            ActionResultReason::General(message.into()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::builder::build_test_client;
    use crate::client::movement_types::{CharacterDrive, PlayerDriveIntent};
    use crate::client::test_support::captured_actions;
    use crate::client::types::{BusyOperationKind, ClientCombatStatus};
    use crate::client::types::{BusyOperationResult, ClientExitCause, ClientViewEvent};
    use holtburger_common::position::WorldPosition;
    use holtburger_common::properties::{ItemType, PropertyInt, WorldObjectPropertyAccessorsMut};
    use holtburger_protocol::errors::WeenieError;
    use holtburger_protocol::messages::movement::{
        MoveToObject, MoveToParameters, MovementInvalid, Origin,
    };
    use holtburger_world::WorldState;
    use holtburger_world::entity::{
        EntityMotionAdmission, EntityMotionDirective, EntityTurnToParameters, OrderedMotionScalar,
    };
    use holtburger_world::motion::begin_server_directed_motion;
    use holtburger_world::spell::{MagicSchool, SpellCatalog, SpellExtrasInfo, SpellInfo};
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    fn spell_info(school: MagicSchool, bitfield: u32, non_component_target_type: u32) -> SpellInfo {
        SpellInfo {
            name: "Test Spell".to_string(),
            description: String::new(),
            school,
            icon_id: 0,
            category: 0,
            bitfield,
            base_mana: 0,
            base_range_constant: 0.0,
            base_range_mod: 0.0,
            power: 0,
            spell_economy_mod: 0.0,
            formula_version: 0,
            component_loss: 0.0,
            meta_spell_type: 0,
            meta_spell_id: 0,
            extras: SpellExtrasInfo::None,
            components: [0; 8],
            caster_effect: 0,
            target_effect: 0,
            fizzle_effect: 0,
            recovery_interval: 0.0,
            recovery_amount: 0.0,
            display_order: 0,
            non_component_target_type,
            mana_mod: 0,
        }
    }

    fn world_with_spell(player_guid: Guid, spell_id: u32, spell: SpellInfo) -> WorldState {
        let mut world = WorldState::synthetic();
        world.player.guid = player_guid;
        let mut player =
            holtburger_world::entity::Entity::new(player_guid, "Mage".into(), Default::default());
        player.set_int_prop(PropertyInt::CombatMode, CombatMode::Magic as i32);
        world.entities.insert(player);
        world.spell_catalog = Arc::new(SpellCatalog {
            spells: HashMap::from([(spell_id, spell)]),
            ..Default::default()
        });
        world
    }

    /// Exercise the production wire decoder and message intake rather than bypassing recognition.
    async fn receive_text(
        client: &mut ClientRuntime,
        channel: u32,
        text: &str,
    ) -> Option<crate::client::types::ServerTextCombatOutcome> {
        use holtburger_protocol::traits::ProtocolPack;
        let mut bytes = Vec::new();
        GameMessage::ServerMessage(Box::new(ServerMessageData {
            message: text.into(),
            chat_type: channel,
        }))
        .pack(&mut bytes);
        let mut events = client.subscribe_client_view_events();
        client.handle_message(&bytes).await.unwrap();
        let received = events.try_recv().unwrap();
        let ClientViewEvent::ServerMessage {
            message,
            chat_type,
            combat_outcome,
        } = received
        else {
            panic!("expected one server message, got {received:?}");
        };
        assert_eq!(message, text);
        assert_eq!(chat_type.raw(), channel);
        while let Ok(event) = events.try_recv() {
            assert!(
                !matches!(
                    event,
                    ClientViewEvent::ServerMessage { .. } | ClientViewEvent::CombatFeedback(_)
                ),
                "duplicate combat/chat publication: {event:?}"
            );
        }
        combat_outcome
    }

    #[tokio::test]
    async fn network_text_preserves_unplaced_confirmations_and_unsupported_chat() {
        use crate::client::types::CombatOutcomeAttribution;
        let mut client = client(0);
        for (channel, text) in [
            (
                ChatMessageType::Magic as u32,
                "You burn Drudge for 0 points with Flame.",
            ),
            (
                ChatMessageType::Magic as u32,
                "With Harm Other VII you drain 12 points of health from Drudge.",
            ),
            (
                ChatMessageType::Magic as u32,
                "You scar Drudge for 42 points of periodic nether damage!",
            ),
            (
                ChatMessageType::Magic as u32,
                "With Surge of Affliction you drain 42 points of health from Drudge!",
            ),
            (
                ChatMessageType::CombatSelf as u32,
                "You bleed Drudge for 1 points of periodic health damage!",
            ),
            (ChatMessageType::Magic as u32, "Drudge resists your spell"),
        ] {
            let outcome = receive_text(&mut client, channel, text).await.unwrap();
            assert!(matches!(
                outcome,
                crate::client::types::ServerTextCombatOutcome::Outgoing {
                    context: crate::client::types::CombatOutcomeContext {
                        attribution: CombatOutcomeAttribution::Unplaced,
                        ..
                    },
                    ..
                }
            ));
        }
        assert_eq!(
            receive_text(
                &mut client,
                ChatMessageType::Magic as u32,
                "You resist the spell cast by Drudge",
            )
            .await,
            Some(
                crate::client::types::ServerTextCombatOutcome::SelfSpellResisted {
                    world_generation: client.conn.world_generation,
                }
            )
        );
        for (channel, text) in [
            (
                ChatMessageType::Magic as u32,
                "With Heal Other you restore 12 points of health to Drudge.",
            ),
            (
                ChatMessageType::Magic as u32,
                "With Drain Mana you drain 12 points of mana from Drudge.",
            ),
            (
                ChatMessageType::Magic as u32,
                "You gain 12 points of health due to casting Drain Health on Drudge.",
            ),
            (
                ChatMessageType::Magic as u32,
                "Drudge burns you for 12 points with Flame.",
            ),
            (ChatMessageType::Magic as u32, "You fail to affect Drudge."),
            (ChatMessageType::Combat as u32, "Drudge resists your spell"),
            (999, "Drudge resists your spell"),
        ] {
            assert!(receive_text(&mut client, channel, text).await.is_none());
        }
    }

    #[tokio::test]
    async fn successful_cast_with_same_name_creatures_attributes_network_text_until_reset() {
        use crate::client::types::{CombatOutcomeAttribution, ServerTextCombatOutcomeKind};
        let mut client = client(0);
        // Only GUID 2 receives a targeted cast; the other same-name creatures are unrelated.
        for guid in [Guid(2), Guid(3), Guid(4), Guid(5)] {
            let mut entity = holtburger_world::entity::Entity::new(
                guid,
                "Drudge".into(),
                WorldPosition::default(),
            );
            entity.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
            client.world.entities.insert(entity);
        }
        let aim = SpellCastAim::Normal {
            selection: Some(Guid(2)),
        };
        client.cast_spell(42, aim).await.unwrap();
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        for (text, kind) in [
            (
                "You burn Drudge for 0 points with Test Spell.",
                ServerTextCombatOutcomeKind::Damage {
                    amount: 0,
                    critical_hit: false,
                },
            ),
            (
                "Critical hit! You burn Drudge for 37 points with Test Spell.",
                ServerTextCombatOutcomeKind::Damage {
                    amount: 37,
                    critical_hit: true,
                },
            ),
            (
                "Drudge resists your spell",
                ServerTextCombatOutcomeKind::Resisted,
            ),
            (
                "You burn Drudge for 7 points of periodic nether damage!",
                ServerTextCombatOutcomeKind::Damage {
                    amount: 7,
                    critical_hit: false,
                },
            ),
            (
                "You burn Drudge for 7 points of periodic nether damage!",
                ServerTextCombatOutcomeKind::Damage {
                    amount: 7,
                    critical_hit: false,
                },
            ),
        ] {
            let outcome = receive_text(&mut client, ChatMessageType::Magic as u32, text)
                .await
                .unwrap();
            assert_eq!(
                outcome,
                crate::client::types::ServerTextCombatOutcome::Outgoing {
                    context: crate::client::types::CombatOutcomeContext {
                        world_generation: client.conn.world_generation,
                        attribution: CombatOutcomeAttribution::Attributed { target: Guid(2) },
                    },
                    kind,
                }
            );
        }
        let generation = client.conn.world_generation;
        client.bump_world_generation();
        let outcome = receive_text(
            &mut client,
            ChatMessageType::Magic as u32,
            "Drudge resists your spell",
        )
        .await
        .unwrap();
        assert_eq!(
            outcome,
            crate::client::types::ServerTextCombatOutcome::Outgoing {
                context: crate::client::types::CombatOutcomeContext {
                    world_generation: generation + 1,
                    attribution: CombatOutcomeAttribution::Unplaced,
                },
                kind: ServerTextCombatOutcomeKind::Resisted,
            }
        );
    }

    #[tokio::test]
    async fn targeted_item_spell_attributes_damage_and_resistance_after_use_completion() {
        use crate::client::types::{CombatOutcomeAttribution, ServerTextCombatOutcomeKind};
        use holtburger_common::properties::PropertyDataId;
        use holtburger_world::{entity::Entity, item_use::ItemUseIntent};

        let mut client = client(0);
        let mut wand = Entity::new(Guid(10), "Wand".into(), WorldPosition::default());
        wand.set_did_prop(PropertyDataId::Spell, Guid(42));
        client.world.entities.insert(wand);
        for guid in [Guid(2), Guid(3)] {
            client.world.entities.insert(Entity::new(
                guid,
                "Drudge".into(),
                WorldPosition::default(),
            ));
        }
        assert!(
            client
                .dispatch_item_use(&ItemUseIntent::Targeted {
                    source: Guid(10),
                    target: Guid(2),
                })
                .await
                .unwrap()
        );
        assert_eq!(
            client.application_snapshot().spell_cast_target,
            Some(Guid(2))
        );
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        assert_eq!(client.application_snapshot().spell_cast_target, None);
        for (text, kind) in [
            (
                "You burn Drudge for 37 points with Test Spell.",
                ServerTextCombatOutcomeKind::Damage {
                    amount: 37,
                    critical_hit: false,
                },
            ),
            (
                "Drudge resists your spell",
                ServerTextCombatOutcomeKind::Resisted,
            ),
        ] {
            let outcome = receive_text(&mut client, ChatMessageType::Magic as u32, text)
                .await
                .unwrap();
            assert_eq!(
                outcome,
                crate::client::types::ServerTextCombatOutcome::Outgoing {
                    context: crate::client::types::CombatOutcomeContext {
                        world_generation: client.conn.world_generation,
                        attribution: CombatOutcomeAttribution::Attributed { target: Guid(2) },
                    },
                    kind,
                }
            );
        }
    }

    #[tokio::test]
    async fn item_use_requires_sent_targeted_spell_identity_for_attribution() {
        use crate::client::types::CombatOutcomeAttribution;
        use holtburger_common::properties::PropertyDataId;
        use holtburger_world::{entity::Entity, item_use::ItemUseIntent};

        for mode in [
            "ordinary",
            "unknown-spell",
            "direct",
            "self",
            "busy",
            "failed",
        ] {
            let mut client = client(0);
            let mut wand = Entity::new(Guid(10), "Wand".into(), WorldPosition::default());
            if mode != "ordinary" {
                wand.set_did_prop(
                    PropertyDataId::Spell,
                    Guid(if mode == "unknown-spell" { 99 } else { 42 }),
                );
            }
            client.world.entities.insert(wand);
            let target = if mode == "self" { Guid(1) } else { Guid(2) };
            client.world.entities.insert(Entity::new(
                target,
                "Drudge".into(),
                WorldPosition::default(),
            ));
            if mode == "busy" {
                client.arm_busy_operation(crate::client::PendingOperation::UseWithTarget {
                    spell_target: None,
                });
            }
            if mode == "failed" {
                client.session = holtburger_session::Session::new_failing_send_test();
            }
            let intent = if mode == "direct" {
                ItemUseIntent::Direct {
                    source: Guid(10),
                    unrestricted: false,
                }
            } else {
                ItemUseIntent::Targeted {
                    source: Guid(10),
                    target,
                }
            };
            let result = client.dispatch_item_use(&intent).await;
            assert_eq!(result.is_err(), mode == "failed", "{mode}");
            if let Ok(dispatched) = result {
                assert_eq!(dispatched, mode != "busy", "{mode}");
            }
            let outcome = client
                .interpret_server_combat_text(
                    ChatMessageType::Magic.into(),
                    "You burn Drudge for 37 points with Test Spell.",
                    Instant::now(),
                )
                .unwrap();
            assert!(
                matches!(
                    outcome,
                    crate::client::types::ServerTextCombatOutcome::Outgoing {
                        context: crate::client::types::CombatOutcomeContext {
                            attribution: CombatOutcomeAttribution::Unplaced,
                            ..
                        },
                        ..
                    }
                ),
                "{mode}"
            );
        }
    }

    #[tokio::test]
    async fn rejected_busy_failed_self_and_untargeted_casts_do_not_supply_defender_hints() {
        use crate::client::types::CombatOutcomeAttribution;
        for mode in ["rejected", "busy", "failed", "self", "untargeted"] {
            let mut client = client(0);
            client
                .world
                .entities
                .insert(holtburger_world::entity::Entity::new(
                    Guid(2),
                    "Drudge".into(),
                    WorldPosition::default(),
                ));
            if mode == "busy" {
                client.arm_busy_operation(crate::client::PendingOperation::SpellCast {
                    target: Some(Guid(3)),
                });
            }
            if mode == "failed" {
                client.session = holtburger_session::Session::new_failing_send_test();
            }
            let aim = match mode {
                "untargeted" => SpellCastAim::Untargeted,
                "self" => SpellCastAim::Normal {
                    selection: Some(Guid(1)),
                },
                _ => SpellCastAim::Normal {
                    selection: Some(Guid(2)),
                },
            };
            let result = client
                .cast_spell(if mode == "rejected" { 99 } else { 42 }, aim)
                .await;
            assert_eq!(result.is_err(), mode == "failed");
            let outcome = receive_text(
                &mut client,
                ChatMessageType::Magic as u32,
                "You burn Drudge for 1 points with Test Spell.",
            )
            .await
            .unwrap();
            assert!(
                matches!(
                    outcome,
                    crate::client::types::ServerTextCombatOutcome::Outgoing {
                        context: crate::client::types::CombatOutcomeContext {
                            attribution: CombatOutcomeAttribution::Unplaced,
                            ..
                        },
                        ..
                    }
                ),
                "{mode}"
            );
        }
    }

    #[tokio::test]
    async fn successful_physical_send_with_same_name_creatures_attributes_feedback_until_reset() {
        use crate::client::types::CombatOutcomeAttribution;
        let mut client = client(0);
        // Only GUID 2 receives an attack request; the other same-name creatures are unrelated.
        for guid in [Guid(2), Guid(3), Guid(4), Guid(5)] {
            let mut entity = holtburger_world::entity::Entity::new(
                guid,
                "Drudge".into(),
                WorldPosition::default(),
            );
            entity.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
            client.world.entities.insert(entity);
        }
        let now = Instant::now();
        client
            .send_targeted_attack(
                Guid(2),
                ClientAttackProfile::Melee {
                    height: AttackHeight::Medium,
                    power: 0.5,
                },
                now,
            )
            .await
            .unwrap();
        let context = client.attribute_combat_outcome("Drudge", now);
        assert_eq!(context.world_generation, client.conn.world_generation);
        assert_eq!(
            context.attribution,
            CombatOutcomeAttribution::Attributed { target: Guid(2) }
        );
        client.bump_world_generation();
        let after = client.attribute_combat_outcome("Drudge", now);
        assert_eq!(after.world_generation, context.world_generation + 1);
        assert_eq!(after.attribution, CombatOutcomeAttribution::Unplaced);
    }

    #[tokio::test]
    async fn failed_physical_send_never_establishes_attribution_context() {
        use crate::client::types::CombatOutcomeAttribution;
        let mut client = client(0);
        client
            .world
            .entities
            .insert(holtburger_world::entity::Entity::new(
                Guid(2),
                "Drudge".into(),
                WorldPosition::default(),
            ));
        client.session = holtburger_session::Session::new_failing_send_test();
        let now = Instant::now();
        assert!(
            client
                .send_targeted_attack(
                    Guid(2),
                    ClientAttackProfile::Melee {
                        height: AttackHeight::Medium,
                        power: 0.5
                    },
                    now
                )
                .await
                .is_err()
        );
        assert_eq!(
            client.attribute_combat_outcome("Drudge", now).attribution,
            CombatOutcomeAttribution::Unplaced
        );
    }

    #[tokio::test]
    async fn melee_request_reaches_server_without_local_collision_preparation() {
        let mut client = client(0);
        let pose = WorldPosition {
            landblock_id: Guid(0x1234_0001),
            ..WorldPosition::default()
        };
        client
            .world
            .seed_local_player_entity(Guid(1), "Player", pose);
        client
            .world
            .player_entity_mut()
            .unwrap()
            .set_int_prop(PropertyInt::CombatMode, CombatMode::Melee as i32);
        client.world.add_entity(combat_target(Guid(2)));
        let capture = tempfile::NamedTempFile::new().unwrap();
        client
            .session
            .set_capture(capture.path().to_str().unwrap())
            .unwrap();
        let now = Instant::now();
        client.combat_engagement.begin(
            Guid(2),
            ClientAttackProfile::Melee {
                height: AttackHeight::Medium,
                power: 0.5,
            },
            now,
            Duration::ZERO,
        );
        client.advance_combat_engagement(now).await.unwrap();
        assert!(
            matches!(captured_actions(&capture).as_slice(), [GameAction::TargetedMeleeAttack(data)] if data.target_guid == Guid(2))
        );
    }

    fn client(flags: u32) -> ClientRuntime {
        let mut client = build_test_client(ClientState::InWorld);
        let mut spell = spell_info(MagicSchool::WarMagic, flags, 0);
        spell.components = [1, 2, 3, 4, 0x31, 0, 0, 0];
        client.world = world_with_spell(Guid(1), 42, spell);
        client.conn.published_recall_destinations = client.recall_destinations();
        client
    }

    fn server_motion(data: MovementTypeData, movement_type: MovementType) -> MovementEventData {
        MovementEventData {
            guid: Guid(1),
            object_instance_sequence: 1,
            movement_sequence: 1,
            server_control_sequence: 1,
            is_autonomous: false,
            movement_type,
            motion_flags: 0,
            current_style: MotionStance::SwordCombat.interpreted(),
            data,
        }
    }

    #[tokio::test]
    async fn melee_engagement_observes_manual_release_before_request_admission() {
        let dt = Duration::from_millis(crate::client::PHYSICS_TICK_MS);
        let held =
            || PlayerDriveIntent::ManualHeld(CharacterDrive::builder().walk().forward().build());
        for (case, initial, commands, retain_melee) in [
            ("held", held(), Vec::new(), false),
            (
                "released",
                held(),
                vec![PlayerDriveIntent::ReleaseManual],
                true,
            ),
            (
                "expired",
                PlayerDriveIntent::ManualPulse {
                    state: CharacterDrive::builder().walk().forward().build(),
                    duration: dt,
                },
                Vec::new(),
                true,
            ),
            (
                "reacquired",
                held(),
                vec![PlayerDriveIntent::ReleaseManual, held()],
                false,
            ),
        ] {
            let mut client = client(0);
            let now = Instant::now();
            let pose = WorldPosition {
                landblock_id: Guid(0x1234_0001),
                ..WorldPosition::default()
            };
            client
                .world
                .seed_local_player_entity(Guid(1), "Player", pose);
            let mut target = holtburger_world::entity::Entity::new(Guid(2), "Target".into(), pose);
            target.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
            client.world.add_entity(target);
            client
                .handle_command(ClientCommand::DriveSelf(initial))
                .await
                .unwrap();
            client
                .movement
                .tick(now, &mut client.world, &mut client.session)
                .await
                .unwrap();
            assert!(client.movement.has_active_manual_drive());
            for command in commands {
                client
                    .handle_command(ClientCommand::DriveSelf(command))
                    .await
                    .unwrap();
            }
            client
                .handle_command(ClientCommand::BeginCombatEngagement {
                    intent_sequence: 1,
                    target: Guid(2),
                    profile: ClientAttackProfile::Melee {
                        height: AttackHeight::Medium,
                        power: 0.5,
                    },
                })
                .await
                .unwrap();
            client
                .advance_physics_tick(
                    now + dt,
                    dt,
                    crate::client::runtime_profile::RuntimeScopeProfile::begin(
                        crate::client::runtime_profile::RuntimeProfileScope::PhysicsTick,
                        None,
                    ),
                    #[cfg(feature = "runtime-fixture")]
                    None,
                )
                .await
                .unwrap();
            assert_eq!(
                client
                    .combat_engagement
                    .status()
                    .desired
                    .map(|engagement| engagement.target),
                retain_melee.then_some(Guid(2)),
                "{case}",
            );
        }
    }

    #[tokio::test]
    async fn invalid_attack_starts_report_feedback_and_preserve_retained_intent() {
        for profile in [
            ClientAttackProfile::Melee {
                height: AttackHeight::High,
                power: 0.25,
            },
            ClientAttackProfile::Missile {
                height: AttackHeight::Low,
                accuracy: 0.75,
            },
        ] {
            for target in [Guid::NULL, Guid(1), Guid(3), Guid(4)] {
                for retained in [false, true] {
                    let mut client = client(0);
                    client.world.add_entity(combat_target(Guid(2)));
                    // A present world object is insufficient: physical attacks require a creature.
                    client
                        .world
                        .add_entity(holtburger_world::entity::Entity::new(
                            Guid(3),
                            "Item".into(),
                            WorldPosition {
                                landblock_id: Guid(0x1234_0001),
                                ..WorldPosition::default()
                            },
                        ));
                    if retained {
                        client
                            .handle_command(ClientCommand::BeginCombatEngagement {
                                intent_sequence: 1,
                                target: Guid(2),
                                profile,
                            })
                            .await
                            .unwrap();
                    }
                    let previous = ClientCombatStatus {
                        processed_intent_sequence: 2,
                        ..client.combat_engagement.status()
                    };
                    let sequence = client.session.game_action_sequence;
                    let mut events = client.subscribe_client_view_events();
                    client
                        .handle_command(ClientCommand::BeginCombatEngagement {
                            target,
                            profile,
                            intent_sequence: 2,
                        })
                        .await
                        .unwrap();
                    assert_eq!(client.combat_engagement.status(), previous);
                    assert_eq!(client.session.game_action_sequence, sequence);
                    let ClientViewEvent::ActionResult { source, reason } =
                        events.try_recv().unwrap()
                    else {
                        panic!("Expected rejected attack feedback");
                    };
                    assert_eq!(source, ActionResultSource::Client);
                    let ActionResultReason::General(message) = reason else {
                        panic!("Expected local attack refusal");
                    };
                    assert_eq!(message, "Select a valid target before attacking.");
                    let ClientViewEvent::CombatStatusUpdated(status) = events.try_recv().unwrap()
                    else {
                        panic!("Expected retained combat status after refusal");
                    };
                    assert_eq!(status, previous);
                    assert!(events.try_recv().is_err());
                }
            }
        }
    }

    /// Available world creature used by command tests independently of spell fixtures.
    fn combat_target(guid: Guid) -> holtburger_world::entity::Entity {
        let mut target = holtburger_world::entity::Entity::new(
            guid,
            "Target".into(),
            WorldPosition {
                landblock_id: Guid(0x1234_0001),
                ..WorldPosition::default()
            },
        );
        target.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        target
    }

    #[tokio::test]
    async fn begin_stop_receipts_advance_while_profile_and_runtime_updates_retain_identity() {
        let mut client = client(0);
        client.world.add_entity(combat_target(Guid(2)));
        let profile = ClientAttackProfile::Melee {
            height: AttackHeight::High,
            power: 0.25,
        };
        client
            .handle_command(ClientCommand::BeginCombatEngagement {
                intent_sequence: 11,
                target: Guid(2),
                profile,
            })
            .await
            .unwrap();
        assert_eq!(
            client.combat_engagement.status().processed_intent_sequence,
            11
        );
        let replacement = ClientAttackProfile::Melee {
            height: AttackHeight::Low,
            power: 0.75,
        };
        client
            .handle_command(ClientCommand::UpdateCombatProfile(replacement))
            .await
            .unwrap();
        assert_eq!(
            client.combat_engagement.status().processed_intent_sequence,
            11
        );
        assert_eq!(
            client.combat_engagement.status().desired.unwrap().profile,
            replacement
        );
        client.observe_attack_commenced();
        assert_eq!(
            client.combat_engagement.status().processed_intent_sequence,
            11
        );
        for intent_sequence in [12, 13] {
            let mut events = client.subscribe_client_view_events();
            client
                .handle_command(ClientCommand::StopCombatEngagement { intent_sequence })
                .await
                .unwrap();
            let ClientViewEvent::CombatStatusUpdated(status) = events.try_recv().unwrap() else {
                panic!("Expected stop acknowledgement even without a retained target");
            };
            assert_eq!(status.processed_intent_sequence, intent_sequence);
            assert!(status.desired.is_none());
        }
        client.combat_engagement.reset();
        assert_eq!(
            client.combat_engagement.status().processed_intent_sequence,
            13
        );
    }

    #[tokio::test]
    async fn superseded_begin_and_stop_cannot_overwrite_newer_intent() {
        let mut client = client(0);
        client.world.add_entity(combat_target(Guid(2)));
        let begin = |intent_sequence, power| ClientCommand::BeginCombatEngagement {
            target: Guid(2),
            intent_sequence,
            profile: ClientAttackProfile::Melee {
                height: AttackHeight::Medium,
                power,
            },
        };
        client.handle_command(begin(3, 0.75)).await.unwrap();
        let accepted = client.combat_engagement.status();
        let sequence = client.session.game_action_sequence;
        let mut events = client.subscribe_client_view_events();
        for command in [
            begin(1, 0.25),
            ClientCommand::StopCombatEngagement { intent_sequence: 2 },
            begin(3, 0.5),
        ] {
            client.handle_command(command).await.unwrap();
            assert_eq!(client.combat_engagement.status(), accepted);
            assert_eq!(client.session.game_action_sequence, sequence);
            assert!(events.try_recv().is_err());
        }
        client
            .handle_command(ClientCommand::StopCombatEngagement { intent_sequence: 5 })
            .await
            .unwrap();
        let stopped = client.combat_engagement.status();
        client.handle_command(begin(4, 1.0)).await.unwrap();
        assert_eq!(client.combat_engagement.status(), stopped);
        // Retirement preserves the watermark so a late request cannot restart an ended character action.
        client.combat_engagement.reset();
        client.handle_command(begin(4, 1.0)).await.unwrap();
        assert_eq!(
            client.combat_engagement.status().processed_intent_sequence,
            5
        );
        assert!(client.combat_engagement.status().desired.is_none());
        client
            .handle_command(ClientCommand::BeginCombatEngagement {
                target: Guid(3),
                intent_sequence: 7,
                profile: ClientAttackProfile::Melee {
                    height: AttackHeight::Medium,
                    power: 0.5,
                },
            })
            .await
            .unwrap();
        client.handle_command(begin(6, 1.0)).await.unwrap();
        assert_eq!(
            client.combat_engagement.status().processed_intent_sequence,
            7
        );
        assert!(client.combat_engagement.status().desired.is_none());
    }

    #[tokio::test]
    async fn manual_movement_interrupts_melee_but_preserves_missile_combat() {
        let mut client = client(0);
        client.world.add_entity(combat_target(Guid(2)));
        let begin = || ClientCommand::BeginCombatEngagement {
            intent_sequence: 1,
            target: Guid(2),
            profile: ClientAttackProfile::Melee {
                height: AttackHeight::Medium,
                power: 0.5,
            },
        };
        client.handle_command(begin()).await.unwrap();
        client
            .handle_command(ClientCommand::DriveSelf(
                PlayerDriveIntent::SynchronizeHeld(CharacterDrive::default()),
            ))
            .await
            .unwrap();
        assert!(client.combat_engagement.status().desired.is_some());

        client
            .handle_command(ClientCommand::DriveSelf(PlayerDriveIntent::ManualHeld(
                CharacterDrive::builder().run().forward().build(),
            )))
            .await
            .unwrap();
        assert_eq!(
            client.combat_engagement.status(),
            ClientCombatStatus {
                processed_intent_sequence: 1,
                ..ClientCombatStatus::default()
            }
        );

        client
            .handle_command(ClientCommand::BeginCombatEngagement {
                intent_sequence: 2,
                target: Guid(2),
                profile: ClientAttackProfile::Missile {
                    height: AttackHeight::Medium,
                    accuracy: 0.5,
                },
            })
            .await
            .unwrap();
        client
            .handle_command(ClientCommand::DriveSelf(PlayerDriveIntent::ManualHeld(
                CharacterDrive::builder().run().forward().build(),
            )))
            .await
            .unwrap();
        assert!(matches!(
            client
                .combat_engagement
                .status()
                .desired
                .map(|engagement| engagement.profile),
            Some(ClientAttackProfile::Missile { .. })
        ));
    }

    #[test]
    fn accepted_jump_policy_preserves_sent_missile_sequence() {
        let mut client = client(0);
        let now = Instant::now();
        client.combat_engagement.begin(
            Guid(2),
            ClientAttackProfile::Missile {
                height: AttackHeight::Medium,
                accuracy: 0.5,
            },
            now,
            Duration::ZERO,
        );
        assert!(matches!(
            client.combat_engagement.next_effect(now, true),
            Some(CombatControlEffect::Attack(_))
        ));

        client.interrupt_combat_for_player_movement();

        assert!(client.combat_engagement.has_sent_sequence());
        assert!(matches!(
            client
                .combat_engagement
                .status()
                .desired
                .map(|engagement| engagement.profile),
            Some(ClientAttackProfile::Missile { .. })
        ));
    }

    #[test]
    fn missile_request_admission_uses_the_selected_simulation_policy() {
        let mut client = client(0);
        client.world.seed_local_player_entity(
            Guid(1),
            "Archer",
            WorldPosition {
                landblock_id: Guid(0x1234_0000),
                ..WorldPosition::default()
            },
        );
        for policy in [
            ClientMovementPolicy::Physical,
            ClientMovementPolicy::Navigation,
        ] {
            client.movement = crate::client::movement::MovementSystem::with_policy(policy);
            for contact in [
                ContactState::Unknown,
                ContactState::Airborne,
                ContactState::Sliding,
                ContactState::Grounded,
            ] {
                client.world.apply_spatial_body_event(
                    &holtburger_world::SpatialBodyEvent::ContactChanged {
                        body_id: holtburger_world::SpatialBodyId::LocalPlayer(Guid(1)),
                        contact,
                    },
                );
                assert_eq!(
                    client.missile_request_ready(),
                    policy == ClientMovementPolicy::Navigation || contact == ContactState::Grounded,
                    "{policy:?} / {contact:?}"
                );
            }
        }
    }

    #[test]
    fn server_directives_interrupt_except_for_the_sent_attack_target() {
        let mut client = client(0);
        let now = Instant::now();
        client.combat_engagement.begin(
            Guid(2),
            ClientAttackProfile::Melee {
                height: AttackHeight::Medium,
                power: 0.5,
            },
            now,
            Duration::ZERO,
        );
        assert!(matches!(
            client.combat_engagement.next_effect(now, true),
            Some(CombatControlEffect::Attack(_))
        ));
        let object_motion = |target| {
            server_motion(
                MovementTypeData::MoveToObject(MoveToObject {
                    target,
                    origin: Origin::default(),
                    params: MoveToParameters::default(),
                    run_rate: 1.0,
                }),
                MovementType::MoveToObject,
            )
        };

        assert!(!client.server_motion_interrupts_combat(&object_motion(Guid(2))));
        assert!(client.server_motion_interrupts_combat(&object_motion(Guid(3))));
        assert!(client.server_motion_interrupts_combat(&server_motion(
            MovementTypeData::MoveToPosition(MoveToPosition {
                origin: Origin::default(),
                params: MoveToParameters::default(),
                run_rate: 1.0,
            }),
            MovementType::MoveToPosition,
        )));
        assert!(!client.server_motion_interrupts_combat(&server_motion(
            MovementTypeData::Invalid(MovementInvalid::default()),
            MovementType::Invalid,
        )));

        client.combat_engagement.reset();
        client.combat_engagement.begin(
            Guid(2),
            ClientAttackProfile::Missile {
                height: AttackHeight::Medium,
                accuracy: 0.5,
            },
            now,
            Duration::ZERO,
        );
        assert!(client.combat_engagement.next_effect(now, true).is_some());
        assert!(client.server_motion_interrupts_combat(&object_motion(Guid(2))));

        // Facing-only TurnToObject directives (e.g. stale turn from a prior target or corpse)
        // must not cancel a charging, waiting, or active missile engagement.
        let turn_motion = |target| {
            server_motion(
                MovementTypeData::TurnToObject(TurnToObject {
                    target,
                    desired_heading: 90.0,
                    params: TurnToParameters::default(),
                }),
                MovementType::TurnToObject,
            )
        };
        assert!(!client.server_motion_interrupts_combat(&turn_motion(Guid(2))));
        assert!(!client.server_motion_interrupts_combat(&turn_motion(Guid(99))));
    }

    #[test]
    fn recipient_intent_and_canonical_identity_survive_preparation() {
        for (flags, aim, expected) in [
            (
                8,
                SpellCastAim::Normal {
                    selection: Some(Guid(2)),
                },
                Some(Guid(1)),
            ),
            (
                0,
                SpellCastAim::Normal {
                    selection: Some(Guid(2)),
                },
                Some(Guid(2)),
            ),
            (8, SpellCastAim::Untargeted, Some(Guid(1))),
            (0, SpellCastAim::Untargeted, None),
        ] {
            let client = client(flags);
            let prepared = client.prepare_spell_cast(0x8000_002a, aim).unwrap();
            assert_eq!(prepared.target, expected);
            let action = prepared.to_action();
            match (action, expected) {
                (GameAction::CastTargetedSpell(data), Some(target)) => {
                    assert_eq!(data.target, target);
                    assert_eq!(data.spell_id, 42);
                }
                (GameAction::CastUntargetedSpell(data), None) => assert_eq!(data.spell_id, 42),
                actual => panic!("unexpected route: {actual:?}"),
            }
        }
        let mut client = client(0);
        assert!(
            client
                .prepare_spell_cast(42, SpellCastAim::Normal { selection: None })
                .is_err()
        );
        assert!(
            client
                .prepare_spell_cast(
                    42,
                    SpellCastAim::Normal {
                        selection: Some(Guid::NULL)
                    }
                )
                .is_err()
        );
        assert!(
            client
                .prepare_spell_cast(99, SpellCastAim::Untargeted)
                .is_err()
        );
        client.character.described_character = Some(Guid(1));
        assert_eq!(
            client
                .prepare_spell_cast(42, SpellCastAim::Untargeted)
                .unwrap_err(),
            "You do not know this spell."
        );
    }

    #[tokio::test]
    async fn cast_does_not_wait_for_stance_and_queues_overlap_silently() {
        let mut client = client(0);
        client
            .handle_command(ClientCommand::SetCombatMode(CombatMode::Magic))
            .await
            .unwrap();
        let command = || ClientCommand::CastSpell {
            spell_id: 42,
            aim: SpellCastAim::Normal {
                selection: Some(Guid(2)),
            },
        };
        client.handle_command(command()).await.unwrap();
        assert_eq!(client.session.game_action_sequence, 2);
        assert_eq!(
            client.active_busy_operation(),
            Some(BusyOperationKind::SpellCast)
        );
        assert_eq!(
            client
                .character
                .active_busy_operation
                .as_ref()
                .unwrap()
                .operation,
            crate::client::PendingOperation::SpellCast {
                target: Some(Guid(2))
            }
        );
        let mut events = client.subscribe_client_view_events();
        client.handle_command(command()).await.unwrap();
        assert_eq!(client.session.game_action_sequence, 2);
        assert!(events.try_recv().is_err());
        assert!(client.portal.queued_spell_cast.is_some());
        client.note_busy_error(WeenieError::YoureTooBusy, None);
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        assert!(client.character.active_busy_operation.is_none());
        assert!(client.portal.queued_spell_cast.is_none());
        assert_eq!(client.session.game_action_sequence, 2);
        let mut saw_error = false;
        while let Ok(event) = events.try_recv() {
            if let ClientViewEvent::BusyOperationFinished {
                operation: BusyOperationKind::SpellCast,
                result:
                    BusyOperationResult::Completed {
                        error: WeenieError::YoureTooBusy,
                        ..
                    },
            } = event
            {
                saw_error = true;
            }
        }
        assert!(saw_error);
        client.handle_command(command()).await.unwrap();
        client.handle_command(command()).await.unwrap();
        assert!(client.portal.queued_spell_cast.is_some());
        client.poll_busy_timeout(
            Instant::now() + crate::client::BUSY_OPERATION_TIMEOUT + Duration::from_secs(1),
        );
        assert!(client.character.active_busy_operation.is_none());
        assert!(client.portal.queued_spell_cast.is_none());
        client.handle_command(command()).await.unwrap();
        client.handle_command(command()).await.unwrap();
        assert!(client.portal.queued_spell_cast.is_some());
        client.set_exit_cause(ClientExitCause::ServerDisconnect);
        assert!(client.character.active_busy_operation.is_none());
        assert!(client.portal.queued_spell_cast.is_none());
    }

    fn magic_queue_client() -> ClientRuntime {
        let mut client = client(0);
        client
            .world
            .seed_local_player_entity(Guid(1), "Mage", WorldPosition::default());
        client
            .world
            .player_entity_mut()
            .unwrap()
            .set_int_prop(PropertyInt::CombatMode, CombatMode::Magic as i32);
        let targeted_spell = client.world.spell_catalog.get(42).unwrap().clone();
        let spells = &mut Arc::make_mut(&mut client.world.spell_catalog).spells;
        spells.insert(43, targeted_spell.clone());
        spells.insert(44, targeted_spell);
        spells.insert(45, spell_info(MagicSchool::LifeMagic, 0x08, 0));
        for (guid, name) in [(Guid(2), "Drudge A"), (Guid(3), "Drudge B")] {
            let mut creature =
                holtburger_world::entity::Entity::new(guid, name.into(), WorldPosition::default());
            creature.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
            client.world.entities.insert(creature);
        }
        client
    }

    #[tokio::test]
    async fn queued_spell_replaces_earlier_slot_and_drains_in_causal_order_on_use_done() {
        let mut client = magic_queue_client();
        let capture = tempfile::NamedTempFile::new().unwrap();
        client
            .session
            .set_capture(capture.path().to_str().unwrap())
            .unwrap();
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 42,
                aim: SpellCastAim::Normal {
                    selection: Some(Guid(2)),
                },
            })
            .await
            .unwrap();
        let mut events = client.subscribe_client_view_events();

        // First overlapping cast queues silently.
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 43,
                aim: SpellCastAim::Normal {
                    selection: Some(Guid(2)),
                },
            })
            .await
            .unwrap();
        assert!(events.try_recv().is_err());

        // Invalid cast rejects immediately without wiping the already-queued spell.
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 99,
                aim: SpellCastAim::Untargeted,
            })
            .await
            .unwrap();
        assert!(matches!(
            events.try_recv().unwrap(),
            ClientViewEvent::ActionResult { .. }
        ));
        assert_eq!(
            client
                .portal
                .queued_spell_cast
                .as_ref()
                .map(|queued| queued.action.spell_id),
            Some(43)
        );

        // Newer valid cast replaces the queued spell.
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 44,
                aim: SpellCastAim::Normal {
                    selection: Some(Guid(3)),
                },
            })
            .await
            .unwrap();
        assert!(events.try_recv().is_err());
        assert_eq!(captured_actions(&capture).len(), 1);

        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        assert!(client.portal.queued_spell_cast.is_none());
        assert_eq!(
            client
                .character
                .active_busy_operation
                .as_ref()
                .unwrap()
                .operation,
            crate::client::PendingOperation::SpellCast {
                target: Some(Guid(3))
            }
        );

        let drained: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        let finished_index = drained
            .iter()
            .position(|event| matches!(event, ClientViewEvent::BusyOperationFinished { .. }))
            .expect("first cast completion must be published");
        let next_busy_index = drained
            .iter()
            .position(|event| {
                matches!(
                    event,
                    ClientViewEvent::BusyStateUpdated {
                        busy: Some(BusyOperationKind::SpellCast)
                    }
                )
            })
            .expect("queued cast must arm busy state");
        assert!(finished_index < next_busy_index);

        let actions = captured_actions(&capture);
        assert_eq!(actions.len(), 2);
        assert!(matches!(
            &actions[0],
            GameAction::CastTargetedSpell(data) if data.spell_id == 42 && data.target == Guid(2)
        ));
        assert!(matches!(
            &actions[1],
            GameAction::CastTargetedSpell(data) if data.spell_id == 44 && data.target == Guid(3)
        ));
    }

    #[tokio::test]
    async fn queued_spell_drains_after_non_spell_busy_op_fizzle_and_tick_completion() {
        // Queue behind a non-spell busy op (e.g., healing kit / item use).
        let mut client = magic_queue_client();
        client.arm_busy_operation(crate::client::PendingOperation::UseWithTarget {
            spell_target: None,
        });
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 42,
                aim: SpellCastAim::Normal {
                    selection: Some(Guid(2)),
                },
            })
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 0);
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 1);
        assert_eq!(
            client.active_busy_operation(),
            Some(BusyOperationKind::SpellCast)
        );

        // Fizzle on the active spell still drains the queued spell after emitting the error.
        let mut events = client.subscribe_client_view_events();
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 43,
                aim: SpellCastAim::Normal {
                    selection: Some(Guid(3)),
                },
            })
            .await
            .unwrap();
        client
            .finish_busy_operation_from_use_done(WeenieError::YourSpellFizzled)
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 2);
        assert_eq!(
            client.application_snapshot().spell_cast_target,
            Some(Guid(3))
        );
        let drained: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        let fizzle_index = drained
            .iter()
            .position(|event| {
                matches!(
                    event,
                    ClientViewEvent::ActionResult {
                        reason: ActionResultReason::Weenie(WeenieError::YourSpellFizzled, None),
                        ..
                    }
                )
            })
            .expect("fizzle error must precede queued cast");
        let next_busy_index = drained
            .iter()
            .position(|event| {
                matches!(
                    event,
                    ClientViewEvent::BusyStateUpdated {
                        busy: Some(BusyOperationKind::SpellCast)
                    }
                )
            })
            .expect("queued cast must arm busy state");
        assert!(fizzle_index < next_busy_index);

        // Non-UseDone busy completion drains on the next combat-engagement tick.
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 44,
                aim: SpellCastAim::Normal {
                    selection: Some(Guid(2)),
                },
            })
            .await
            .unwrap();
        client.character.active_busy_operation = None;
        client
            .advance_combat_engagement(Instant::now())
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 3);
        assert_eq!(
            client.application_snapshot().spell_cast_target,
            Some(Guid(2))
        );
    }

    #[tokio::test]
    async fn movement_preserves_queued_spell_while_competing_actions_and_stance_loss_cancel_it() {
        // Movement and repeated SetCombatMode(Magic) preserve the queued cast.
        let mut client = magic_queue_client();
        client.arm_busy_operation(crate::client::PendingOperation::SpellCast {
            target: Some(Guid(2)),
        });
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 42,
                aim: SpellCastAim::Normal {
                    selection: Some(Guid(2)),
                },
            })
            .await
            .unwrap();
        client
            .handle_command(ClientCommand::DriveSelf(PlayerDriveIntent::ManualHeld(
                CharacterDrive::builder().forward().strafe_left().build(),
            )))
            .await
            .unwrap();
        client
            .handle_command(ClientCommand::SetCombatMode(CombatMode::Magic))
            .await
            .unwrap();
        assert!(client.portal.queued_spell_cast.is_some());
        let before_drain = client.session.game_action_sequence;
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, before_drain + 1);

        // Competing commands cancel the queued cast immediately.
        for command in [
            ClientCommand::ToggleCombatMode,
            ClientCommand::SetCombatMode(CombatMode::NonCombat),
            ClientCommand::BeginCombatEngagement {
                intent_sequence: 1,
                target: Guid(2),
                profile: ClientAttackProfile::Melee {
                    height: AttackHeight::Medium,
                    power: 0.5,
                },
            },
            ClientCommand::SetRestPosture(holtburger_world::motion::RestPosture::Sitting),
            ClientCommand::Use {
                guid: Guid(10),
                unrestricted: false,
            },
            ClientCommand::Recall(crate::client::recall::RecallDestination::Lifestone),
        ] {
            let mut client = magic_queue_client();
            client.arm_busy_operation(crate::client::PendingOperation::SpellCast {
                target: Some(Guid(2)),
            });
            client
                .handle_command(ClientCommand::CastSpell {
                    spell_id: 42,
                    aim: SpellCastAim::Normal {
                        selection: Some(Guid(2)),
                    },
                })
                .await
                .unwrap();
            assert!(client.portal.queued_spell_cast.is_some());
            client.handle_command(command).await.unwrap();
            assert!(client.portal.queued_spell_cast.is_none());
        }

        // Server-driven departure from Magic stance cancels the queued cast immediately.
        let mut client = magic_queue_client();
        client.arm_busy_operation(crate::client::PendingOperation::SpellCast {
            target: Some(Guid(2)),
        });
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 42,
                aim: SpellCastAim::Normal {
                    selection: Some(Guid(2)),
                },
            })
            .await
            .unwrap();
        client
            .world
            .player_entity_mut()
            .unwrap()
            .set_int_prop(PropertyInt::CombatMode, CombatMode::NonCombat as i32);
        client.handle_world_event(&holtburger_world::WorldEvent::CombatModeUpdated(
            CombatMode::NonCombat,
        ));
        assert!(client.portal.queued_spell_cast.is_none());
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 0);
    }

    #[tokio::test]
    async fn queued_spell_drain_validates_target_liveness_item_targets_and_lifecycle() {
        use holtburger_world::entity::{EntityMotionSnapshot, EntityNetworkMotion};

        // Despawned target drops silently on UseDone.
        let mut client = magic_queue_client();
        client.arm_busy_operation(crate::client::PendingOperation::SpellCast {
            target: Some(Guid(2)),
        });
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 42,
                aim: SpellCastAim::Normal {
                    selection: Some(Guid(2)),
                },
            })
            .await
            .unwrap();
        client.world.entities.remove(Guid(2));
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 0);
        assert!(client.character.active_busy_operation.is_none());

        // Dead creature target drops silently on UseDone.
        let mut client = magic_queue_client();
        client.arm_busy_operation(crate::client::PendingOperation::SpellCast {
            target: Some(Guid(2)),
        });
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 42,
                aim: SpellCastAim::Normal {
                    selection: Some(Guid(2)),
                },
            })
            .await
            .unwrap();
        client
            .world
            .entities
            .get_mut(Guid(2))
            .unwrap()
            .network_motion = EntityNetworkMotion::Initialized(EntityMotionSnapshot {
            forward_command: Some(InterpretedMotionCommand::DEAD),
            ..Default::default()
        });
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 0);
        assert!(client.character.active_busy_operation.is_none());

        // Non-creature inventory item target (e.g., weapon buff) still dispatches on UseDone.
        let mut client = magic_queue_client();
        let mut weapon = holtburger_world::entity::Entity::new(
            Guid(10),
            "Staff".into(),
            WorldPosition::default(),
        );
        weapon.set_int_prop(PropertyInt::ItemType, ItemType::MELEE_WEAPON.bits() as i32);
        client.world.entities.insert(weapon);
        client.arm_busy_operation(crate::client::PendingOperation::SpellCast {
            target: Some(Guid(2)),
        });
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 42,
                aim: SpellCastAim::Normal {
                    selection: Some(Guid(10)),
                },
            })
            .await
            .unwrap();
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 1);
        assert_eq!(
            client.application_snapshot().spell_cast_target,
            Some(Guid(10))
        );

        // Self-target dispatches while alive, drops silently when player dies.
        for player_dead in [false, true] {
            let mut client = magic_queue_client();
            client.arm_busy_operation(crate::client::PendingOperation::SpellCast {
                target: Some(Guid(2)),
            });
            client
                .handle_command(ClientCommand::CastSpell {
                    spell_id: 45,
                    aim: SpellCastAim::Normal { selection: None },
                })
                .await
                .unwrap();
            if player_dead {
                client.world.player_entity_mut().unwrap().network_motion =
                    EntityNetworkMotion::Initialized(EntityMotionSnapshot {
                        forward_command: Some(InterpretedMotionCommand::DEAD),
                        ..Default::default()
                    });
            }
            client
                .finish_busy_operation_from_use_done(WeenieError::None)
                .await
                .unwrap();
            assert_eq!(
                client.session.game_action_sequence,
                if player_dead { 0 } else { 1 }
            );
        }

        // World generation bump and portal retirement drop queued casts without replay.
        for retire_portal in [false, true] {
            let mut client = magic_queue_client();
            client.arm_busy_operation(crate::client::PendingOperation::SpellCast {
                target: Some(Guid(2)),
            });
            client
                .handle_command(ClientCommand::CastSpell {
                    spell_id: 42,
                    aim: SpellCastAim::Normal {
                        selection: Some(Guid(2)),
                    },
                })
                .await
                .unwrap();
            if retire_portal {
                client.retire_portal_epoch("portal");
            } else {
                client.bump_world_generation();
            }
            client
                .finish_busy_operation_from_use_done(WeenieError::None)
                .await
                .unwrap();
            assert_eq!(client.session.game_action_sequence, 0);
        }
    }
    #[tokio::test]
    async fn failed_send_releases_busy_and_publishes_idle() {
        let mut client = client(0);
        client.session = holtburger_session::Session::new_failing_send_test();
        let mut events = client.subscribe_client_view_events();
        assert!(
            client
                .handle_command(ClientCommand::CastSpell {
                    spell_id: 42,
                    aim: SpellCastAim::Normal {
                        selection: Some(Guid(2))
                    }
                })
                .await
                .is_err()
        );
        assert!(client.character.active_busy_operation.is_none());
        let mut states = Vec::new();
        let mut targets = Vec::new();
        while let Ok(event) = events.try_recv() {
            match event {
                ClientViewEvent::BusyStateUpdated { busy } => states.push(busy),
                ClientViewEvent::SpellCastTargetUpdated { target } => targets.push(target),
                _ => {}
            }
        }
        assert_eq!(states, [Some(BusyOperationKind::SpellCast), None]);
        assert_eq!(targets, [Some(Guid(2)), None]);
        assert_eq!(client.application_snapshot().spell_cast_target, None);
    }

    #[tokio::test]
    async fn physical_contact_edges_do_not_complete_spell_busy_state() {
        let mut client = client(0);
        client.world.seed_local_player_entity(
            Guid(1),
            "Caster",
            WorldPosition {
                landblock_id: Guid(0x1234_0000),
                ..WorldPosition::default()
            },
        );
        let entity = client.world.player_entity_mut().unwrap();
        entity.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        entity.set_int_prop(PropertyInt::CombatMode, CombatMode::Magic as i32);
        entity
            .physics
            .reconcile(holtburger_world::resolve_effective_entity_physics_state(
                holtburger_common::properties::PhysicsState::GRAVITY,
            ));
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 42,
                aim: SpellCastAim::Untargeted,
            })
            .await
            .unwrap();
        for contact in [
            holtburger_world::ContactState::Grounded,
            holtburger_world::ContactState::Airborne,
            holtburger_world::ContactState::Grounded,
        ] {
            client.world.apply_spatial_body_event(
                &holtburger_world::SpatialBodyEvent::ContactChanged {
                    body_id: holtburger_world::SpatialBodyId::LocalPlayer(Guid(1)),
                    contact,
                },
            );
            assert_eq!(
                client.active_busy_operation(),
                Some(BusyOperationKind::SpellCast)
            );
        }
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        assert!(client.character.active_busy_operation.is_none());
    }

    #[tokio::test]
    async fn new_character_entry_releases_previous_operation() {
        let mut client = client(0);
        client.arm_busy_operation(crate::client::PendingOperation::SpellCast { target: None });
        client.character_selection.character_id = Some(Guid(2));
        client.begin_world_entry_transition().await.unwrap();
        assert!(client.character.active_busy_operation.is_none());
    }

    #[test]
    fn naturally_untargeted_formula_ignores_selection() {
        let mut client = client(0);
        Arc::make_mut(&mut client.world.spell_catalog)
            .spells
            .get_mut(&42)
            .unwrap()
            .components[4] = 0x3a;
        assert!(matches!(
            client
                .prepare_spell_cast(
                    42,
                    SpellCastAim::Normal {
                        selection: Some(Guid(2))
                    }
                )
                .unwrap()
                .to_action(),
            GameAction::CastUntargetedSpell(_)
        ));
    }
    #[tokio::test]
    async fn manual_takeover_publishes_movement_without_cancelling_cast() {
        let mut client = client(0);
        let pose = WorldPosition {
            landblock_id: Guid(0x1000_0001),
            ..WorldPosition::default()
        };
        client
            .world
            .seed_local_player_entity(Guid(1), "Player", pose);
        let player = client.world.player_entity_mut().unwrap();
        player.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        player.set_int_prop(PropertyInt::CombatMode, CombatMode::Magic as i32);
        let capture = tempfile::NamedTempFile::new().unwrap();
        client
            .session
            .set_capture(capture.path().to_str().unwrap())
            .unwrap();
        client
            .handle_command(ClientCommand::CastSpell {
                spell_id: 42,
                aim: SpellCastAim::Untargeted,
            })
            .await
            .unwrap();
        let now = Instant::now();
        let scalar = |value| OrderedMotionScalar::from_f32(value).unwrap();
        let motion = begin_server_directed_motion(
            EntityMotionDirective::TurnToHeading {
                admission: EntityMotionAdmission {
                    object_instance_sequence: 1,
                    movement_sequence: 1,
                    server_control_sequence: 1,
                    is_autonomous: false,
                },
                params: EntityTurnToParameters {
                    flags: 0,
                    speed: scalar(1.0),
                    desired_heading_degrees: scalar(180.0),
                },
            },
            pose,
            None,
        );
        client
            .movement
            .admit_server_controlled_motion(Some(motion), now, &mut client.world);
        client
            .handle_command(ClientCommand::DriveSelf(PlayerDriveIntent::ManualHeld(
                CharacterDrive::builder().walk().turn_left().build(),
            )))
            .await
            .unwrap();
        client
            .movement
            .tick(now, &mut client.world, &mut client.session)
            .await
            .unwrap();
        assert!(client.movement.has_active_manual_drive());
        assert!(!client.movement.has_server_controlled_motion());
        assert_eq!(
            client.active_busy_operation(),
            Some(BusyOperationKind::SpellCast)
        );
        let actions = captured_actions(&capture);
        assert!(matches!(
            actions.first(),
            Some(GameAction::CastUntargetedSpell(_))
        ));
        assert!(
            actions[1..]
                .iter()
                .any(|action| matches!(action, GameAction::MoveToState(_)))
        );
        assert!(actions[1..].iter().all(|action| matches!(
            action,
            GameAction::MoveToState(_) | GameAction::AutonomousPosition(_)
        )));
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        assert!(client.character.active_busy_operation.is_none());
    }

    #[tokio::test]
    async fn repeat_policy_is_ordered_after_login_and_written_once() {
        let mut client = client(0);
        let capture = tempfile::NamedTempFile::new().unwrap();
        client
            .session
            .set_capture(capture.path().to_str().unwrap())
            .unwrap();

        client.send_login_complete().await.unwrap();
        client.establish_attack_repeat_policy().await.unwrap();
        client.establish_attack_repeat_policy().await.unwrap();

        let actions = captured_actions(&capture);
        assert_eq!(actions.len(), 2);
        assert!(matches!(actions[0], GameAction::LoginComplete(_)));
        let GameAction::SetSingleCharacterOption(data) = &actions[1] else {
            panic!("expected repeat option after login complete");
        };
        assert_eq!(data.option, CharacterOption::AutoRepeatAttacks);
        assert!(data.value);
        assert!(
            client
                .world
                .player
                .character_option_enabled(CharacterOption::AutoRepeatAttacks)
        );
    }

    #[tokio::test]
    async fn outgoing_combat_and_attributed_outcomes_emit_combat_observed_with_order_preserved() {
        use holtburger_protocol::messages::AttackHeight;
        use holtburger_world::entity::Entity;

        let mut client = client(0);
        let monster_guid = Guid(0x7000_0055);
        let mut monster = Entity::new(monster_guid, "Drudge".into(), WorldPosition::default());
        monster.sequences[8] = 9;
        monster.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        client.world.entities.insert(monster);

        let mut beneficial_spell = spell_info(MagicSchool::LifeMagic, 0x4, 0);
        beneficial_spell.name = "Heal Other".into();
        beneficial_spell.components = [1, 2, 3, 4, 0x31, 0, 0, 0];
        let mut harmful_spell = spell_info(MagicSchool::WarMagic, 0, 0);
        harmful_spell.name = "Flame Bolt".into();
        harmful_spell.components = [1, 2, 3, 4, 0x31, 0, 0, 0];
        client.world.spell_catalog = Arc::new(SpellCatalog {
            spells: HashMap::from([(42, harmful_spell), (43, beneficial_spell)]),
            ..Default::default()
        });
        client.world.player.spells = [(42, 0.0), (43, 0.0)].into_iter().collect();

        let mut events = client.subscribe_client_view_events();

        // Targeted melee send emits EntityCombatObserved for the target entity.
        client
            .send_targeted_attack(
                monster_guid,
                ClientAttackProfile::Melee {
                    height: AttackHeight::Medium,
                    power: 0.5,
                },
                Instant::now(),
            )
            .await
            .unwrap();
        let ev = events.try_recv().unwrap();
        assert!(matches!(
            ev,
            ClientViewEvent::EntityCombatObserved {
                guid,
                instance_sequence: 9,
                ..
            } if guid == monster_guid
        ));

        // Attributed damage text emits ServerMessage first, then EntityCombatObserved.
        let outcome = receive_text(
            &mut client,
            ChatMessageType::CombatSelf as u32,
            "You bleed Drudge for 1 points of periodic health damage!",
        )
        .await
        .unwrap();
        assert!(matches!(
            outcome,
            crate::client::types::ServerTextCombatOutcome::Outgoing {
                context: crate::client::types::CombatOutcomeContext {
                    attribution: crate::client::types::CombatOutcomeAttribution::Attributed { target },
                    ..
                },
                ..
            } if target == monster_guid
        ));
        while events.try_recv().is_ok() {}

        // Non-beneficial targeted spell emits EntityCombatObserved.
        client
            .cast_spell(
                42,
                SpellCastAim::Normal {
                    selection: Some(monster_guid),
                },
            )
            .await
            .unwrap();
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        let mut saw_harmful_combat = false;
        while let Ok(event) = events.try_recv() {
            if matches!(
                event,
                ClientViewEvent::EntityCombatObserved { guid, .. } if guid == monster_guid
            ) {
                saw_harmful_combat = true;
            }
        }
        assert!(saw_harmful_combat);

        // Beneficial targeted spell does NOT emit EntityCombatObserved.
        client
            .cast_spell(
                43,
                SpellCastAim::Normal {
                    selection: Some(monster_guid),
                },
            )
            .await
            .unwrap();
        client
            .finish_busy_operation_from_use_done(WeenieError::None)
            .await
            .unwrap();
        while let Ok(event) = events.try_recv() {
            assert!(
                !matches!(event, ClientViewEvent::EntityCombatObserved { .. }),
                "beneficial spell must not emit EntityCombatObserved: {event:?}"
            );
        }

        // Unplaced server text does NOT emit EntityCombatObserved.
        client
            .combat_attribution
            .retire(Instant::now() + Duration::from_secs(60));
        receive_text(
            &mut client,
            ChatMessageType::Magic as u32,
            "With Harm Other VII you drain 12 points of health from Drudge.",
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn toggle_combat_mode_resyncs_peace_when_motion_stance_desyncs_in_non_combat() {
        let mut client = crate::client::builder::build_test_client(ClientState::InWorld);
        let player_guid = Guid(1);
        let mut player =
            holtburger_world::entity::Entity::new(player_guid, "Archer".into(), Default::default());
        player.properties.ints.insert(
            holtburger_common::properties::PropertyInt::CombatMode,
            CombatMode::NonCombat as i32,
        );
        client.world.player.guid = player_guid;
        client.world.add_entity(player);
        client.world.player.last_server_motion_style = Some(MotionStance::BowCombat);

        client
            .handle_command(ClientCommand::ToggleCombatMode)
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 1);
        // Resyncing NonCombat while already in NonCombat must not arm pending_combat_mode.
        assert_eq!(client.pending_combat_mode(), None);

        client.world.player.last_server_motion_style = Some(MotionStance::NonCombat);
        client
            .handle_command(ClientCommand::ToggleCombatMode)
            .await
            .unwrap();
        assert_eq!(client.session.game_action_sequence, 2);
        assert_eq!(client.pending_combat_mode(), Some(CombatMode::Melee));
    }

    #[test]
    fn expiring_pending_magic_stance_cancels_queued_spell_cast() {
        let mut client = crate::client::builder::build_test_client(ClientState::InWorld);
        let player_guid = Guid(1);
        let mut player =
            holtburger_world::entity::Entity::new(player_guid, "Mage".into(), Default::default());
        player.properties.ints.insert(
            holtburger_common::properties::PropertyInt::CombatMode,
            CombatMode::NonCombat as i32,
        );
        client.world.player.guid = player_guid;
        client.world.add_entity(player);

        let now = Instant::now();
        let deadline = now + crate::client::COMBAT_MODE_TIMEOUT;
        client.portal.pending_combat_mode = Some(crate::client::PendingCombatMode {
            mode: CombatMode::Magic,
            phase: crate::client::PendingCombatModePhase::AwaitingTarget,
            deadline,
        });
        client.portal.queued_spell_cast = Some(QueuedSpellCast {
            action: PreparedSpellCast {
                spell_id: 42,
                target: None,
            },
            character: player_guid,
            generation: client.conn.world_generation,
        });

        client.expire_pending_combat_mode(now);
        assert!(client.portal.queued_spell_cast.is_some());

        client.expire_pending_combat_mode(deadline);
        assert_eq!(client.pending_combat_mode(), None);
        assert!(client.portal.queued_spell_cast.is_none());
    }

    #[tokio::test]
    async fn cast_spell_fails_fast_outside_magic_mode_and_allows_pending_magic_transition() {
        let mut client = client(0);
        let capture = tempfile::NamedTempFile::new().unwrap();
        client
            .session
            .set_capture(capture.path().to_str().unwrap())
            .unwrap();
        client
            .world
            .player_entity_mut()
            .unwrap()
            .set_int_prop(PropertyInt::CombatMode, CombatMode::NonCombat as i32);
        let mut events = client.subscribe_client_view_events();

        // Peace mode rejects immediately with a client notice and emits no wire action.
        assert_eq!(
            client.validate_spell_cast(42, SpellCastAim::Untargeted),
            Err("Switch to Magic combat mode before casting spells.")
        );
        client
            .cast_spell(42, SpellCastAim::Untargeted)
            .await
            .unwrap();
        assert!(captured_actions(&capture).is_empty());
        assert!(client.character.active_busy_operation.is_none());
        assert!(
            std::iter::from_fn(|| events.try_recv().ok()).any(|event| matches!(
                event,
                ClientViewEvent::ActionResult {
                    source: ActionResultSource::Client,
                    reason: ActionResultReason::General(ref msg),
                } if msg.contains("Magic combat mode")
            ))
        );

        // An in-flight transition into Magic combat mode permits casting without waiting.
        client.portal.pending_combat_mode = Some(crate::client::PendingCombatMode {
            mode: CombatMode::Magic,
            phase: crate::client::PendingCombatModePhase::AwaitingTarget,
            deadline: Instant::now() + crate::client::COMBAT_MODE_TIMEOUT,
        });
        assert!(
            client
                .validate_spell_cast(42, SpellCastAim::Untargeted)
                .is_ok()
        );
        client
            .cast_spell(42, SpellCastAim::Untargeted)
            .await
            .unwrap();
        assert_eq!(captured_actions(&capture).len(), 1);
    }

    #[tokio::test]
    async fn set_combat_mode_resyncs_through_peace_when_motion_stance_desynced() {
        let mut client = client(0);
        let capture = tempfile::NamedTempFile::new().unwrap();
        client
            .session
            .set_capture(capture.path().to_str().unwrap())
            .unwrap();
        client
            .world
            .player_entity_mut()
            .unwrap()
            .set_int_prop(PropertyInt::CombatMode, CombatMode::NonCombat as i32);
        client.world.player.last_server_motion_style = Some(MotionStance::SwordShieldCombat);
        let mut events = client.subscribe_client_view_events();

        // Requesting Melee while server motion stance is desynced in peace sends NonCombat first.
        client
            .handle_command(ClientCommand::SetCombatMode(CombatMode::Melee))
            .await
            .unwrap();
        let actions = captured_actions(&capture);
        assert_eq!(actions.len(), 1);
        assert!(matches!(
            actions[0],
            GameAction::ChangeCombatMode(ref data) if data.mode == CombatMode::NonCombat
        ));
        assert_eq!(client.pending_combat_mode(), Some(CombatMode::Melee));

        // Server echoes NonCombat (including a duplicate in the same batch) -> client suppresses
        // premature peace view events and sends Melee.
        client
            .handle_world_events(vec![
                holtburger_world::WorldEvent::CombatModeUpdated(CombatMode::NonCombat),
                holtburger_world::WorldEvent::CombatModeUpdated(CombatMode::NonCombat),
            ])
            .await
            .unwrap();
        let intermediate: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
            .filter(|e| matches!(e, ClientViewEvent::CombatModeUpdated { .. }))
            .collect();
        assert!(
            intermediate.is_empty(),
            "intermediate peace resync must not emit CombatModeUpdated: {intermediate:?}"
        );
        let actions = captured_actions(&capture);
        assert_eq!(actions.len(), 2);
        assert!(matches!(
            actions[1],
            GameAction::ChangeCombatMode(ref data) if data.mode == CombatMode::Melee
        ));

        // Server confirms Melee -> pending clears and CombatModeUpdated(Melee) is emitted.
        client
            .handle_world_events(vec![holtburger_world::WorldEvent::CombatModeUpdated(
                CombatMode::Melee,
            )])
            .await
            .unwrap();
        assert_eq!(client.pending_combat_mode(), None);
        assert!(
            std::iter::from_fn(|| events.try_recv().ok()).any(|e| matches!(
                e,
                ClientViewEvent::CombatModeUpdated {
                    mode: CombatMode::Melee
                }
            ))
        );
    }

    #[tokio::test]
    async fn spell_cast_is_blocked_during_magic_peace_resync_until_magic_action_is_sent() {
        let mut client = client(0);
        let capture = tempfile::NamedTempFile::new().unwrap();
        client
            .session
            .set_capture(capture.path().to_str().unwrap())
            .unwrap();
        client
            .world
            .player_entity_mut()
            .unwrap()
            .set_int_prop(PropertyInt::CombatMode, CombatMode::NonCombat as i32);
        client.world.player.last_server_motion_style = Some(MotionStance::SwordShieldCombat);

        client
            .handle_command(ClientCommand::SetCombatMode(CombatMode::Magic))
            .await
            .unwrap();
        assert!(
            client
                .validate_spell_cast(42, SpellCastAim::Untargeted)
                .is_err(),
            "must not transmit spell casts before ChangeCombatMode(Magic) is sent"
        );

        client
            .handle_world_events(vec![holtburger_world::WorldEvent::CombatModeUpdated(
                CombatMode::NonCombat,
            )])
            .await
            .unwrap();
        assert!(
            client
                .validate_spell_cast(42, SpellCastAim::Untargeted)
                .is_ok(),
            "once ChangeCombatMode(Magic) is in flight on the wire, casts may follow in FIFO order"
        );
    }

    #[tokio::test]
    async fn begin_combat_resyncs_melee_when_server_motion_stance_is_non_combat() {
        let mut client = client(0);
        let capture = tempfile::NamedTempFile::new().unwrap();
        client
            .session
            .set_capture(capture.path().to_str().unwrap())
            .unwrap();
        let pose = WorldPosition {
            landblock_id: Guid(0x5A48_01D8),
            ..WorldPosition::default()
        };
        let mut target =
            holtburger_world::entity::Entity::new(Guid(2), "Tusker Guard".into(), pose);
        target.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        client.world.add_entity(target);
        client
            .world
            .player_entity_mut()
            .unwrap()
            .set_int_prop(PropertyInt::CombatMode, CombatMode::Melee as i32);
        client.world.player.last_server_motion_style = Some(MotionStance::NonCombat);

        assert!(client.world.is_player_combat_stance_desynced());
        assert!(!client.world.is_player_combat_stance_desynced_in_peace());

        client
            .handle_command(ClientCommand::BeginCombatEngagement {
                intent_sequence: 1,
                target: Guid(2),
                profile: ClientAttackProfile::Melee {
                    height: AttackHeight::Medium,
                    power: 0.7,
                },
            })
            .await
            .unwrap();

        assert!(
            !client.combat_request_ready(),
            "must hold melee attack requests while server motion stance is NonCombat"
        );
        let actions = captured_actions(&capture);
        assert_eq!(actions.len(), 1);
        assert!(matches!(
            actions[0],
            GameAction::ChangeCombatMode(ref data) if data.mode == CombatMode::Melee
        ));

        client.world.player.last_server_motion_style = Some(MotionStance::TwoHandedSwordCombat);
        assert!(!client.world.is_player_combat_stance_desynced());
        assert!(
            client.combat_request_ready(),
            "attack requests unlock once server motion stance matches Melee"
        );
    }
}
