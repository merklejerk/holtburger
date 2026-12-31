//! Multi-producer control attribution, pause gate, and unicast read-only runtime access.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use anyhow::{Result, anyhow};
use holtburger_common::Guid;
use holtburger_world::WorldState;
use holtburger_world::enchantments::ResolvedEnchantments;
use holtburger_world::state::contracts::ContractsSnapshot;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::ClientCharacterSheet;
use crate::client::ClientRuntime;
use crate::client::allegiance::AllegianceSnapshot;
use crate::client::corpse::{DeathLocationQuery, DeathLocationResult};
use crate::client::housing::HousingSnapshot;
use crate::client::recall::RecallDestination;
use crate::client::steering::LocalSteeringStatus;
use crate::client::trade::TradeSnapshot;
use crate::client::types::{
    ActiveCharacterConfirmation, BusyOperationKind, ClientApplicationSnapshot, ClientCombatStatus,
    ClientCommand, ClientLifecycleState, ClientViewEvent,
};

/// Identifies whether a command originated from direct human interaction or automation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum ControlSource {
    #[default]
    User,
    Automation,
}

/// Immediate synchronous admission result returned by `ClientRuntime` for an enveloped command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CommandAdmission {
    #[serde(rename_all = "camelCase")]
    Accepted {
        /// Core-minted correlation ID for commands that emit correlated follow-up events.
        correlation_id: Option<u64>,
    },
    Rejected(CommandRejection),
}

/// Structured reason why `ClientRuntime` refused to admit a command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "kebab-case")]
pub enum CommandRejection {
    AutomationPaused,
    NotInWorld,
    #[serde(rename_all = "camelCase")]
    InvalidLifecycleState {
        expected: String,
    },
    #[serde(rename_all = "camelCase")]
    Busy {
        active: BusyOperationKind,
    },
    #[serde(rename_all = "camelCase")]
    Validation {
        message: String,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        message: String,
    },
}

/// Enveloped command submitted to `ClientRuntime` with explicit source attribution and optional ack.
pub struct ClientCommandEnvelope {
    pub origin: ControlSource,
    pub command: ClientCommand,
    pub ack: Option<oneshot::Sender<CommandAdmission>>,
}

impl ClientCommandEnvelope {
    pub fn user(command: ClientCommand) -> Self {
        Self {
            origin: ControlSource::User,
            command,
            ack: None,
        }
    }

    pub fn automation(
        command: ClientCommand,
        ack: Option<oneshot::Sender<CommandAdmission>>,
    ) -> Self {
        Self {
            origin: ControlSource::Automation,
            command,
            ack,
        }
    }
}

/// Strictly read-only borrow of `ClientRuntime` exposed inside `ClientRuntimeHandle::read(...)`.
///
/// Lazy accessors avoid cloning unrelated snapshot sections when a caller only needs one slice.
pub struct ClientReadContext<'a> {
    runtime: &'a ClientRuntime,
}

impl<'a> ClientReadContext<'a> {
    pub(in crate::client) fn new(runtime: &'a ClientRuntime) -> Self {
        Self { runtime }
    }

    pub fn world(&self) -> &'a WorldState {
        &self.runtime.world
    }

    /// Snapshot of the resident static collision scene (full physical in h3d, room-shell/terrain in TUI).
    pub fn collision_scene(&self) -> Option<std::sync::Arc<holtburger_world::CollisionScene>> {
        self.runtime
            .collision_coordinator
            .as_ref()
            .map(|coordinator| std::sync::Arc::clone(&coordinator.snapshot().scene))
    }

    /// Whether physical dynamic-entity obstruction (doors/creatures) is currently active for local movement.
    pub fn entity_collision_enabled(&self) -> bool {
        self.runtime
            .collision_coordinator
            .as_ref()
            .is_some_and(|coordinator| coordinator.entity_collision_enabled())
    }

    /// Core-owned movement composition policy (`Physical` for 3D collision/jumps, `Navigation` for reduced point-containment).
    pub fn movement_policy(&self) -> crate::client::movement_types::ClientMovementPolicy {
        self.runtime.movement.movement_policy()
    }

    pub fn lifecycle(&self) -> ClientLifecycleState {
        self.runtime.lifecycle()
    }

    pub fn application_snapshot(&self) -> ClientApplicationSnapshot {
        self.runtime.application_snapshot()
    }

    pub fn world_generation(&self) -> u64 {
        self.runtime.conn.world_generation
    }

    pub fn world_name(&self) -> Option<&'a str> {
        self.runtime.conn.world_name.as_deref()
    }

    pub fn account_name(&self) -> &'a str {
        &self.runtime.character_selection.account_name
    }

    pub fn server_time(&self) -> Option<f64> {
        self.runtime
            .world
            .server_time
            .as_ref()
            .map(|_| self.runtime.world.current_server_time())
    }

    pub fn combat(&self) -> ClientCombatStatus {
        self.runtime.combat_engagement.status()
    }

    pub fn busy(&self) -> Option<BusyOperationKind> {
        self.runtime
            .character
            .active_busy_operation
            .as_ref()
            .map(|op| op.operation.kind())
    }

    pub fn equipment_change_pending(&self) -> bool {
        self.runtime.equipment_change_pending()
    }

    pub fn is_world_container_closing(&self, guid: Guid) -> bool {
        self.runtime
            .character
            .closing_containers
            .contains_key(&guid)
    }

    pub fn confirmation(&self) -> Option<&'a ActiveCharacterConfirmation> {
        self.runtime.character.active_confirmation.as_ref()
    }

    pub fn trade(&self) -> TradeSnapshot {
        self.runtime.trade_snapshot()
    }

    pub fn allegiance(&self) -> AllegianceSnapshot {
        self.runtime.allegiance_snapshot()
    }

    pub fn housing(&self) -> HousingSnapshot {
        self.runtime.housing_snapshot()
    }

    pub fn contracts(&self) -> Option<ContractsSnapshot> {
        self.runtime.contracts_snapshot()
    }

    pub fn character_sheet(&self) -> Option<ClientCharacterSheet> {
        self.runtime.character_sheet().map(|sheet| *sheet)
    }

    pub fn known_spells(&self) -> Option<Vec<u32>> {
        self.runtime.known_spell_ids()
    }

    /// Validates whether `spell_id` and `aim` satisfy core's local spell-cast preconditions.
    pub fn validate_spell_cast(
        &self,
        spell_id: u32,
        aim: crate::client::types::SpellCastAim,
    ) -> Result<(), &'static str> {
        self.runtime.validate_spell_cast(spell_id, aim)
    }

    pub fn enchantments(&self) -> Option<ResolvedEnchantments> {
        self.runtime
            .character
            .described_character
            .filter(|&guid| guid == self.runtime.world.player.guid)
            .map(|_| {
                self.runtime
                    .world
                    .player
                    .enchantments
                    .resolved(std::time::Instant::now())
            })
    }

    pub fn recall_destinations(&self) -> Vec<RecallDestination> {
        self.runtime.recall_destinations()
    }

    pub fn navigation(&self) -> Option<LocalSteeringStatus> {
        self.runtime.movement.local_steering_status()
    }

    /// Whether the local player's physical body is currently airborne.
    pub fn player_is_airborne(&self) -> bool {
        self.runtime.player_is_airborne()
    }

    /// Active queued or in-flight targeted jump status, if any.
    pub fn active_targeted_jump(&self) -> Option<crate::client::targeted_jump::TargetedJumpStatus> {
        self.runtime.targeted_jump.status()
    }

    /// Captures an immutable collision + player-body snapshot for off-tick targeted-jump solving.
    pub fn targeted_jump_snapshot(
        &self,
    ) -> std::result::Result<crate::client::targeted_jump::TargetedJumpSnapshot, CommandRejection>
    {
        let Some(collision_scene) = self.collision_scene() else {
            return Err(CommandRejection::Failed {
                message: "world collision scene is unavailable".into(),
            });
        };
        let world = &self.runtime.world;
        let player_guid = world.player.guid;
        if player_guid.is_null() {
            return Err(CommandRejection::NotInWorld);
        }
        let Some(body) = world
            .scene
            .body(holtburger_world::SpatialBodyId::LocalPlayer(player_guid))
            .cloned()
        else {
            return Err(CommandRejection::Failed {
                message: "local player physical body is unavailable".into(),
            });
        };
        let Ok(capabilities) = world.resolve_self_jump_capabilities() else {
            return Err(CommandRejection::Failed {
                message: "local player jump capabilities are unavailable".into(),
            });
        };
        let entity_collision =
            world
                .scene
                .entity_collision_snapshot()
                .map_err(|error| CommandRejection::Failed {
                    message: format!("failed to capture entity collision snapshot: {error}"),
                })?;
        Ok(crate::client::targeted_jump::TargetedJumpSnapshot {
            world_generation: self.world_generation(),
            body,
            capabilities,
            collision_scene,
            entity_collision,
        })
    }

    pub fn automation_paused(&self) -> bool {
        self.runtime.is_automation_paused()
    }

    pub fn opened_corpses(&self) -> &'a BTreeSet<Guid> {
        self.runtime.character.opened_corpses.ids()
    }

    pub fn spell_cast_target(&self) -> Option<Guid> {
        self.runtime.active_spell_cast_target()
    }

    /// Evaluates historical death locations synchronously without sending a command round-trip.
    pub fn query_death_locations(&self, query: DeathLocationQuery) -> DeathLocationResult {
        self.runtime.evaluate_death_locations_readonly(query)
    }

    /// Evaluates a salvage preview synchronously against authoritative world state.
    pub fn preview_salvage(
        &self,
        tool: crate::client::salvage::SalvageToolSelection,
        items: &[Guid],
    ) -> holtburger_world::crafting::salvage::SalvageEvaluation {
        self.runtime.evaluate_salvage_readonly(tool, items)
    }

    /// Reads saved targets when a character is active, including an empty target list.
    pub fn component_targets(
        &self,
    ) -> Option<crate::client::inventory::component_targets::ComponentTargets> {
        use crate::client::inventory::component_targets::{ComponentTargets, MAX_COMPONENT_TARGET};
        let character = self.runtime.component_target_character()?;
        Some(ComponentTargets {
            character,
            targets: self.world().player.desired_comps.clone(),
            max_target: MAX_COMPONENT_TARGET,
        })
    }

    /// Quotes the draft and optionally tops it up from the active character's component targets.
    pub fn preview_vendor_trade(
        &self,
        draft: holtburger_world::vendor::VendorDraft,
        fill: Option<(
            &crate::client::vendor_transaction::SpellComponentCatalog,
            &crate::client::vendor_transaction::VendorFillOptions,
        )>,
    ) -> crate::client::vendor_transaction::VendorPreviewOutcome {
        self.runtime.evaluate_vendor_preview(draft, fill)
    }

    /// Evaluates a spell inspection synchronously against authoritative character facts.
    pub fn inspect_spell(
        &self,
        spell_id: u32,
    ) -> crate::client::spell_inspection::SpellInspectionOutcome {
        self.runtime.evaluate_spell_inspection_readonly(spell_id)
    }

    /// Resolve a set of formulas against the same active character context.
    pub fn spell_formulas(
        &self,
        ids: &[u32],
    ) -> crate::client::spell_inspection::SpellFormulaBatch {
        self.runtime.read_spell_formulas(ids)
    }

    /// Evaluates a character progression intent synchronously without mutating runtime state.
    pub fn evaluate_progression(
        &self,
        intent: holtburger_world::progression::ProgressionIntent,
    ) -> std::result::Result<
        holtburger_world::progression::ProgressionQuote,
        crate::client::progression::ClientProgressionUnavailable,
    > {
        self.runtime.evaluate_progression_readonly(intent)
    }

    /// Evaluates an inventory gesture preview synchronously against authoritative world state.
    pub fn preview_inventory(
        &self,
        intent: crate::client::inventory_plan::InventoryIntent,
        storage: &crate::client::inventory_storage::EquipmentStoragePolicy,
    ) -> crate::client::inventory_plan::InventoryPreview {
        match self.runtime.evaluate_inventory_intent(intent, storage) {
            Ok(plan) => crate::client::inventory_plan::InventoryPreview::from(&plan),
            Err(reason) => crate::client::inventory_plan::InventoryPreview::Rejected { reason },
        }
    }

    /// Evaluates a housing payment draft preview synchronously against authoritative world state.
    pub fn preview_housing_payment(
        &self,
        request: &crate::client::housing_payment::HousingPreviewRequest,
    ) -> std::result::Result<crate::client::housing_payment::HousingPreviewOutcome, String> {
        self.runtime.evaluate_housing_preview(request)
    }
}

pub(in crate::client) type ClientReadTask = Box<dyn FnOnce(&ClientReadContext<'_>) + Send>;

/// Cloneable, thread-safe handle to a running `ClientRuntime`.
///
/// Frontends, live API servers, and scripting engines all share this single ingress/query surface.
#[derive(Clone)]
pub struct ClientRuntimeHandle {
    command_tx: mpsc::UnboundedSender<ClientCommandEnvelope>,
    read_tx: mpsc::UnboundedSender<ClientReadTask>,
    /// Weak reference so retaining a handle never keeps the broadcast channel open after `ClientRuntime` drops.
    view_tx: Weak<broadcast::Sender<ClientViewEvent>>,
    automation_paused: Arc<AtomicBool>,
}

impl ClientRuntimeHandle {
    pub(in crate::client) fn new(
        command_tx: mpsc::UnboundedSender<ClientCommandEnvelope>,
        read_tx: mpsc::UnboundedSender<ClientReadTask>,
        view_tx: Weak<broadcast::Sender<ClientViewEvent>>,
        automation_paused: Arc<AtomicBool>,
    ) -> Self {
        Self {
            command_tx,
            read_tx,
            view_tx,
            automation_paused,
        }
    }

    /// Subscribes to the live `ClientViewEvent` broadcast stream.
    ///
    /// Returns an already-closed receiver if the owning `ClientRuntime` has already dropped.
    pub fn subscribe(&self) -> broadcast::Receiver<ClientViewEvent> {
        match self.view_tx.upgrade() {
            Some(tx) => tx.subscribe(),
            None => broadcast::channel(1).1,
        }
    }

    /// Submits a human-originated command without waiting for an admission receipt.
    pub fn send_user(&self, command: ClientCommand) -> Result<()> {
        self.command_tx
            .send(ClientCommandEnvelope::user(command))
            .map_err(|_| anyhow!("client runtime is no longer accepting commands"))
    }

    /// Acquires (`active = true`) or releases (`active = false`) reference-counted automation
    /// demand for live ACE fellowship vital updates, bypassing automation pause gating.
    pub fn set_automation_fellowship_updates(&self, active: bool) {
        let _ = self.command_tx.send(ClientCommandEnvelope {
            origin: ControlSource::Automation,
            command: ClientCommand::SetAutomationFellowshipUpdates { active },
            ack: None,
        });
    }

    /// Submits an automation-originated command and awaits its synchronous admission result.
    pub fn send_automation(
        &self,
        command: ClientCommand,
    ) -> impl std::future::Future<Output = Result<CommandAdmission>> + Send + 'static {
        self.send_acknowledged(command, ControlSource::Automation)
    }

    /// Waits for core to process a user command and return its result.
    pub fn send_user_acknowledged(
        &self,
        command: ClientCommand,
    ) -> impl std::future::Future<Output = Result<CommandAdmission>> + Send + 'static {
        self.send_acknowledged(command, ControlSource::User)
    }

    fn send_acknowledged(
        &self,
        command: ClientCommand,
        origin: ControlSource,
    ) -> impl std::future::Future<Output = Result<CommandAdmission>> + Send + 'static {
        let (ack_tx, ack_rx) = oneshot::channel();
        let send_result = self
            .command_tx
            .send(ClientCommandEnvelope {
                origin,
                command,
                ack: Some(ack_tx),
            })
            .map_err(|_| anyhow!("client runtime is no longer accepting commands"));
        async move {
            send_result?;
            ack_rx
                .await
                .map_err(|_| anyhow!("client runtime dropped command before admission"))
        }
    }

    /// Executes a non-blocking read-only closure directly against authoritative runtime state.
    /// Never broadcasts a global `ApplicationSnapshot` to other subscribers.
    pub fn read<T: Send + 'static>(
        &self,
        f: impl FnOnce(&ClientReadContext<'_>) -> T + Send + 'static,
    ) -> impl std::future::Future<Output = Result<T>> + Send + 'static {
        let (reply_tx, reply_rx) = oneshot::channel();
        let task: ClientReadTask = Box::new(move |ctx| {
            let _ = reply_tx.send(f(ctx));
        });
        let send_result = self
            .read_tx
            .send(task)
            .map_err(|_| anyhow!("client runtime is no longer accepting read queries"));
        async move {
            send_result?;
            reply_rx
                .await
                .map_err(|_| anyhow!("client runtime dropped read query before replying"))
        }
    }

    /// Returns whether automation control commands are currently paused by the user.
    pub fn is_automation_paused(&self) -> bool {
        self.automation_paused.load(Ordering::Acquire)
    }

    /// Pauses or resumes automation control. Pausing immediately cancels active automation
    /// movement and automation-started combat engagements without disturbing user controls.
    pub fn set_automation_paused(&self, paused: bool) -> Result<()> {
        self.send_user(ClientCommand::SetAutomationPaused(paused))?;
        if paused {
            // Immediately block concurrent automation submissions before the runtime drains the queue.
            self.automation_paused.store(true, Ordering::Release);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::builder::build_test_client;
    use crate::client::movement_types::{CharacterDrive, Gait, PlayerDriveIntent};
    use crate::client::steering::{
        LocalNavigationOutcome, LocalSteeringGoal, LocalSteeringRequest,
    };
    use crate::client::types::{ClientAttackProfile, ClientState};
    use holtburger_common::position::WorldPosition;
    use holtburger_common::properties::{
        ItemType, PropertyInt, WorldObjectPropertyAccessors, WorldObjectPropertyAccessorsMut,
    };
    use holtburger_common::{Quaternion, Vector3};
    use holtburger_protocol::messages::combat::{AttackHeight, CombatMode};
    use holtburger_world::entity::Entity;

    fn seed_player_and_mob(client: &mut ClientRuntime) -> (Guid, Guid) {
        let player_guid = Guid(0x5000_0001);
        let mob_guid = Guid(0x7000_0002);
        let mut player = Entity::new(
            player_guid,
            "Player".into(),
            WorldPosition {
                landblock_id: Guid(0x0101_0001),
                coords: Vector3::new(10.0, 10.0, 0.0),
                rotation: Quaternion::identity(),
            },
        );
        player.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        player.set_int_prop(PropertyInt::CombatMode, CombatMode::Melee as i32);
        client.world.player.guid = player_guid;
        client.world.add_entity(player);

        let mut mob = Entity::new(
            mob_guid,
            "Drudge".into(),
            WorldPosition {
                landblock_id: Guid(0x0101_0001),
                coords: Vector3::new(20.0, 10.0, 0.0),
                rotation: Quaternion::identity(),
            },
        );
        mob.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        mob.set_int_prop(PropertyInt::Level, 42);
        client.world.add_entity(mob);
        (player_guid, mob_guid)
    }

    #[tokio::test]
    async fn automation_pause_blocks_automation_allows_user_and_cancels_active_automation() {
        let mut client = build_test_client(ClientState::InWorld);
        let (_player, mob) = seed_player_and_mob(&mut client);
        let handle = client.create_handle();
        let mut events = handle.subscribe();

        // Start automation combat + steering.
        let (ack_tx, ack_rx) = oneshot::channel();
        client
            .handle_command_envelope(ClientCommandEnvelope::automation(
                ClientCommand::BeginCombatEngagement {
                    intent_sequence: 0,
                    target: mob,
                    profile: ClientAttackProfile::Melee {
                        height: AttackHeight::Medium,
                        power: 0.5,
                    },
                },
                Some(ack_tx),
            ))
            .await
            .unwrap();
        assert!(matches!(
            ack_rx.await.unwrap(),
            CommandAdmission::Accepted { .. }
        ));
        assert!(client.combat_engagement.status().desired.is_some());

        let (nav_tx, nav_rx) = oneshot::channel();
        client
            .handle_command_envelope(ClientCommandEnvelope::automation(
                ClientCommand::StartLocalSteering(LocalSteeringRequest {
                    goal: LocalSteeringGoal::MoveTo {
                        destination: WorldPosition {
                            landblock_id: Guid(0x0101_0001),
                            coords: Vector3::new(30.0, 10.0, 0.0),
                            rotation: Quaternion::identity(),
                        },
                        arrival_distance: 1.0,
                        gait: Gait::Run,
                        final_heading: None,
                    },
                    stuck_timeout_ms: 2_000,
                    max_duration_ms: None,
                }),
                Some(nav_tx),
            ))
            .await
            .unwrap();
        let CommandAdmission::Accepted {
            correlation_id: Some(nav_id),
        } = nav_rx.await.unwrap()
        else {
            panic!("expected correlation id for steering");
        };
        let _ = client
            .movement
            .prepare_tick(std::time::Instant::now(), &mut client.world);
        assert!(client.movement.has_local_steering());

        // Pause automation: cancels active automation combat & steering.
        client
            .handle_command_envelope(ClientCommandEnvelope::user(
                ClientCommand::SetAutomationPaused(true),
            ))
            .await
            .unwrap();
        let _ = client
            .movement
            .prepare_tick(std::time::Instant::now(), &mut client.world);
        assert!(client.is_automation_paused());
        assert!(client.combat_engagement.status().desired.is_none());
        assert!(!client.movement.has_local_steering());
        let completions = client.movement.take_navigation_completions();
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].event.correlation_id, nav_id);
        assert_eq!(
            completions[0].event.outcome,
            LocalNavigationOutcome::Cancelled
        );

        // Subsequent automation command is rejected cleanly.
        let (rej_tx, rej_rx) = oneshot::channel();
        client
            .handle_command_envelope(ClientCommandEnvelope::automation(
                ClientCommand::Ping,
                Some(rej_tx),
            ))
            .await
            .unwrap();
        assert_eq!(
            rej_rx.await.unwrap(),
            CommandAdmission::Rejected(CommandRejection::AutomationPaused)
        );

        // User command still executes while automation is paused.
        let (user_tx, user_rx) = oneshot::channel();
        client
            .handle_command_envelope(ClientCommandEnvelope {
                origin: ControlSource::User,
                command: ClientCommand::BeginCombatEngagement {
                    intent_sequence: 1,
                    target: mob,
                    profile: ClientAttackProfile::Melee {
                        height: AttackHeight::High,
                        power: 0.75,
                    },
                },
                ack: Some(user_tx),
            })
            .await
            .unwrap();
        assert!(matches!(
            user_rx.await.unwrap(),
            CommandAdmission::Accepted { .. }
        ));
        assert_eq!(
            client.combat_engagement.status().processed_intent_sequence,
            1
        );

        let mut saw_paused_event = false;
        while let Ok(event) = events.try_recv() {
            if matches!(event, ClientViewEvent::AutomationPausedChanged(true)) {
                saw_paused_event = true;
            }
        }
        assert!(saw_paused_event);
    }

    #[tokio::test]
    async fn automation_combat_does_not_collide_with_user_intent_watermark() {
        let mut client = build_test_client(ClientState::InWorld);
        let (_player, mob) = seed_player_and_mob(&mut client);

        // User begins combat with sequence 5.
        client
            .handle_command_envelope(ClientCommandEnvelope::user(
                ClientCommand::BeginCombatEngagement {
                    intent_sequence: 5,
                    target: mob,
                    profile: ClientAttackProfile::Melee {
                        height: AttackHeight::Medium,
                        power: 0.5,
                    },
                },
            ))
            .await
            .unwrap();
        assert_eq!(
            client.combat_engagement.status().processed_intent_sequence,
            5
        );

        // Automation stops with sequence 0 (would be dropped if sharing user's watermark!).
        client
            .handle_command_envelope(ClientCommandEnvelope::automation(
                ClientCommand::StopCombatEngagement { intent_sequence: 0 },
                None,
            ))
            .await
            .unwrap();
        assert!(client.combat_engagement.status().desired.is_none());
        // User's processed_intent_sequence watermark stays intact at 5.
        assert_eq!(
            client.combat_engagement.status().processed_intent_sequence,
            5
        );

        // User's next sequence 6 is still cleanly admitted.
        client
            .handle_command_envelope(ClientCommandEnvelope::user(
                ClientCommand::BeginCombatEngagement {
                    intent_sequence: 6,
                    target: mob,
                    profile: ClientAttackProfile::Melee {
                        height: AttackHeight::Low,
                        power: 1.0,
                    },
                },
            ))
            .await
            .unwrap();
        assert_eq!(
            client.combat_engagement.status().processed_intent_sequence,
            6
        );
        assert!(client.combat_engagement.status().desired.is_some());
    }

    #[tokio::test]
    async fn user_drive_interrupts_automation_local_steering() {
        let mut client = build_test_client(ClientState::InWorld);
        let (_player, _mob) = seed_player_and_mob(&mut client);
        let now = std::time::Instant::now();

        let (ack_tx, ack_rx) = oneshot::channel();
        client
            .handle_command_envelope(ClientCommandEnvelope::automation(
                ClientCommand::StartLocalSteering(LocalSteeringRequest {
                    goal: LocalSteeringGoal::MoveTo {
                        destination: WorldPosition {
                            landblock_id: Guid(0x0101_0001),
                            coords: Vector3::new(40.0, 10.0, 0.0),
                            rotation: Quaternion::identity(),
                        },
                        arrival_distance: 1.0,
                        gait: Gait::Run,
                        final_heading: None,
                    },
                    stuck_timeout_ms: 2_000,
                    max_duration_ms: None,
                }),
                Some(ack_tx),
            ))
            .await
            .unwrap();
        let CommandAdmission::Accepted {
            correlation_id: Some(correlation_id),
        } = ack_rx.await.unwrap()
        else {
            panic!("expected correlation id");
        };
        let _ = client.movement.prepare_tick(now, &mut client.world);
        assert!(client.movement.has_local_steering());

        // User presses forward: must interrupt automation steering immediately.
        client
            .handle_command_envelope(ClientCommandEnvelope::user(ClientCommand::DriveSelf(
                PlayerDriveIntent::ManualHeld(CharacterDrive::builder().run().forward().build()),
            )))
            .await
            .unwrap();
        let _ = client.movement.prepare_tick(now, &mut client.world);
        assert!(!client.movement.has_local_steering());
        assert!(client.movement.has_active_manual_drive());
        let completions = client.movement.take_navigation_completions();
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].event.correlation_id, correlation_id);
        assert_eq!(
            completions[0].event.outcome,
            LocalNavigationOutcome::InterruptedByUser
        );
    }

    #[tokio::test]
    async fn unicast_read_returns_raw_properties_without_broadcasting_snapshot() {
        let mut client = build_test_client(ClientState::InWorld);
        let (_player, mob) = seed_player_and_mob(&mut client);
        let handle = client.create_handle();
        let mut events = handle.subscribe();

        let read_fut = handle.read(move |ctx| {
            let level = ctx
                .world()
                .entities
                .get(mob)
                .and_then(|entity| entity.get_int_prop(PropertyInt::Level));
            (ctx.lifecycle(), level, ctx.automation_paused())
        });
        client.drain_reads_for_test();
        let (lifecycle, level, paused) = read_fut.await.unwrap();

        assert_eq!(lifecycle, ClientLifecycleState::InWorld);
        assert_eq!(level, Some(42));
        assert!(!paused);
        assert!(
            events.try_recv().is_err(),
            "unicast read must never broadcast ApplicationSnapshot"
        );
    }

    #[tokio::test]
    async fn local_movement_targets_publish_on_change_and_clear_on_cancel() {
        use crate::client::character_motion::JumpExtent;
        use crate::client::targeted_jump::{TargetedJumpRequest, TargetedJumpTarget};

        let mut client = build_test_client(ClientState::InWorld);
        let _ = seed_player_and_mob(&mut client);
        let mut events = client.create_handle().subscribe();

        // Idle publication is a no-op.
        client.publish_local_movement_state_if_changed();
        assert!(events.try_recv().is_err());

        // Start automation MoveTo -> publishes once after MovementSystem consumes the command.
        let destination = WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(24.0, 12.0, 0.0),
            rotation: Quaternion::identity(),
        };
        let (nav_tx, nav_rx) = oneshot::channel();
        client
            .handle_command_envelope(ClientCommandEnvelope::automation(
                ClientCommand::StartLocalSteering(LocalSteeringRequest {
                    goal: LocalSteeringGoal::MoveTo {
                        destination,
                        arrival_distance: 1.5,
                        gait: Gait::Run,
                        final_heading: None,
                    },
                    stuck_timeout_ms: 2_000,
                    max_duration_ms: None,
                }),
                Some(nav_tx),
            ))
            .await
            .unwrap();
        let CommandAdmission::Accepted {
            correlation_id: Some(nav_id),
        } = nav_rx.await.unwrap()
        else {
            panic!("expected accepted MoveTo");
        };
        let _ = client
            .movement
            .prepare_tick(std::time::Instant::now(), &mut client.world);
        client.publish_local_movement_state_if_changed();
        // Repeating with unchanged state emits nothing.
        client.publish_local_movement_state_if_changed();

        let first = events.try_recv().expect("expected MoveTo targets event");
        match first {
            ClientViewEvent::LocalMovementTargetsUpdated(targets) => {
                let steering = targets.steering.expect("steering target");
                assert_eq!(steering.correlation_id, nav_id);
                assert_eq!(steering.origin, ControlSource::Automation);
                assert!(!steering.settled);
                assert!(matches!(
                    steering.goal,
                    LocalSteeringGoal::MoveTo {
                        arrival_distance,
                        ..
                    } if (arrival_distance - 1.5).abs() < 1e-6
                ));
                assert!(targets.targeted_jump.is_none());
            }
            other => panic!("unexpected event: {other:?}"),
        }
        assert!(matches!(
            events.try_recv(),
            Ok(ClientViewEvent::LocalLocomotionActiveChanged(true))
        ));
        assert!(events.try_recv().is_err());

        // Admitting JumpTo stops steering and publishes targeted jump immediately.
        let jump_pos = WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(15.0, 10.0, 2.0),
            rotation: Quaternion::identity(),
        };
        let (jump_tx, jump_rx) = oneshot::channel();
        client
            .handle_command_envelope(ClientCommandEnvelope::automation(
                ClientCommand::JumpTo(TargetedJumpRequest {
                    target: TargetedJumpTarget::new(jump_pos, Some(Vector3::new(0.0, 0.0, 1.0)))
                        .unwrap(),
                    launch: crate::PreciseJumpLaunchParams::new(JumpExtent::new(0.6).unwrap()),
                    expected_world_generation: None,
                }),
                Some(jump_tx),
            ))
            .await
            .unwrap();
        let CommandAdmission::Accepted {
            correlation_id: Some(jump_id),
        } = jump_rx.await.unwrap()
        else {
            panic!("expected accepted JumpTo");
        };
        let _ = client
            .movement
            .prepare_tick(std::time::Instant::now(), &mut client.world);
        client.publish_local_movement_state_if_changed();

        let mut last_targets = None;
        let mut locomotion_edges = Vec::new();
        while let Ok(ev) = events.try_recv() {
            match ev {
                ClientViewEvent::LocalMovementTargetsUpdated(targets) => {
                    last_targets = Some(targets);
                }
                ClientViewEvent::LocalLocomotionActiveChanged(active) => {
                    locomotion_edges.push(active);
                }
                _ => {}
            }
        }
        // Transitioning directly from MoveTo to JumpTo keeps locomotion continuously active.
        assert!(locomotion_edges.is_empty());
        let after_jump = last_targets.expect("expected jump targets event");
        assert!(after_jump.steering.is_none());
        let jump = after_jump.targeted_jump.expect("expected targeted jump");
        assert_eq!(jump.correlation_id, jump_id);
        assert_eq!(jump.origin, ControlSource::Automation);
        assert_eq!(jump.target, jump_pos);

        // Pausing automation clears the queued targeted jump and publishes empty targets + inactive locomotion.
        client
            .handle_command_envelope(ClientCommandEnvelope::user(
                ClientCommand::SetAutomationPaused(true),
            ))
            .await
            .unwrap();
        let mut cleared = None;
        let mut cleared_locomotion = None;
        while let Ok(ev) = events.try_recv() {
            match ev {
                ClientViewEvent::LocalMovementTargetsUpdated(targets) => {
                    cleared = Some(targets);
                }
                ClientViewEvent::LocalLocomotionActiveChanged(active) => {
                    cleared_locomotion = Some(active);
                }
                _ => {}
            }
        }
        assert_eq!(
            cleared,
            Some(crate::client::types::ClientLocalMovementTargets::default())
        );
        assert_eq!(cleared_locomotion, Some(false));
    }

    #[tokio::test]
    async fn local_locomotion_active_tracks_manual_turns_steering_and_server_directives() {
        use crate::client::movement::MovementSystem;
        use crate::client::movement_types::{
            CharacterDrive, ClientMovementPolicy, PlayerDriveIntent, Turn,
        };
        use holtburger_world::motion::begin_local_turn_to_heading;

        let mut client = build_test_client(ClientState::InWorld);
        client.movement = MovementSystem::with_policy(ClientMovementPolicy::Navigation);
        let (_, mob_guid) = seed_player_and_mob(&mut client);
        let mut events = client.create_handle().subscribe();
        let now = std::time::Instant::now();

        let drain_locomotion_edges = |rx: &mut broadcast::Receiver<ClientViewEvent>| -> Vec<bool> {
            let mut edges = Vec::new();
            while let Ok(ev) = rx.try_recv() {
                if let ClientViewEvent::LocalLocomotionActiveChanged(active) = ev {
                    edges.push(active);
                }
            }
            edges
        };

        assert!(!client.application_snapshot().local_locomotion_active);

        // Manual in-place turn activates locomotion; releasing clears it.
        client.movement.enqueue_drive_intent(
            PlayerDriveIntent::ManualHeld(CharacterDrive {
                turning: Some(Turn::Right),
                ..CharacterDrive::default()
            }),
            now,
        );
        let _ = client.movement.prepare_tick(now, &mut client.world);
        client.publish_local_movement_state_if_changed();
        assert!(client.application_snapshot().local_locomotion_active);
        assert_eq!(drain_locomotion_edges(&mut events), vec![true]);

        client
            .movement
            .enqueue_drive_intent(PlayerDriveIntent::ReleaseManual, now);
        let _ = client.movement.prepare_tick(now, &mut client.world);
        client.publish_local_movement_state_if_changed();
        assert!(!client.application_snapshot().local_locomotion_active);
        assert_eq!(drain_locomotion_edges(&mut events), vec![false]);

        // Local steering in-place turn (FaceHeading) activates locomotion.
        client.movement.enqueue_start_local_steering(
            10,
            ControlSource::Automation,
            LocalSteeringRequest {
                goal: LocalSteeringGoal::FaceHeading { heading: 1.5 },
                stuck_timeout_ms: 2_000,
                max_duration_ms: None,
            },
        );
        let _ = client.movement.prepare_tick(now, &mut client.world);
        client.publish_local_movement_state_if_changed();
        assert!(client.application_snapshot().local_locomotion_active);
        assert_eq!(drain_locomotion_edges(&mut events), vec![true]);

        // Settled Follow (target directly ahead within follow_distance) must report inactive locomotion.
        client.world.entities.get_mut(mob_guid).unwrap().position = WorldPosition {
            landblock_id: Guid(0x0101_0001),
            coords: Vector3::new(10.0, 11.0, 0.0),
            rotation: Quaternion::identity(),
        };
        client.movement.enqueue_start_local_steering(
            11,
            ControlSource::Automation,
            LocalSteeringRequest {
                goal: LocalSteeringGoal::Follow {
                    target: mob_guid,
                    follow_distance: 2.0,
                    gait: Gait::Run,
                },
                stuck_timeout_ms: 2_000,
                max_duration_ms: None,
            },
        );
        let prepared = client.movement.prepare_tick(now, &mut client.world);
        let _ = client
            .movement
            .advance_tick(prepared, now, &mut client.world, &mut client.session)
            .await
            .unwrap();
        client.publish_local_movement_state_if_changed();
        assert!(
            client
                .movement
                .active_local_steering()
                .is_some_and(|steering| steering.settled)
        );
        assert!(!client.application_snapshot().local_locomotion_active);
        assert_eq!(drain_locomotion_edges(&mut events), vec![false]);

        // Server-directed motion activates locomotion; clearing it deactivates locomotion.
        let directive = begin_local_turn_to_heading(0.5).expect("valid turn directive");
        client
            .movement
            .admit_server_controlled_motion(Some(directive), now, &mut client.world);
        client.publish_local_movement_state_if_changed();
        assert!(client.application_snapshot().local_locomotion_active);
        assert_eq!(drain_locomotion_edges(&mut events), vec![true]);

        client.movement.clear_server_controlled_motion();
        client.publish_local_movement_state_if_changed();
        assert!(!client.application_snapshot().local_locomotion_active);
        assert_eq!(drain_locomotion_edges(&mut events), vec![false]);
    }

    #[tokio::test]
    async fn dropping_runtime_closes_event_stream_even_while_handle_is_retained() {
        let mut client = build_test_client(ClientState::Connected);
        let handle = client.create_handle();
        let mut subscribed_before_drop = handle.subscribe();

        drop(client);

        assert!(matches!(
            subscribed_before_drop.recv().await,
            Err(broadcast::error::RecvError::Closed)
        ));
        let mut subscribed_after_drop = handle.subscribe();
        assert!(matches!(
            subscribed_after_drop.recv().await,
            Err(broadcast::error::RecvError::Closed)
        ));
    }
}
