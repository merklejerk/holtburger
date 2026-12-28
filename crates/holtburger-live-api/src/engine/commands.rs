//! Command validation, short-circuit prechecks, and translation to `ClientCommand`.

use std::time::Duration;

use base64::Engine as _;
use holtburger_common::position::WorldPosition;
use holtburger_common::properties::EquipMask;
use holtburger_common::{Guid, Vector3};
use holtburger_core::client::appraisal::AppraisalOutputDemand;
use holtburger_core::client::container_auto_merge::AutoMergePolicy;
use holtburger_core::client::control::ClientReadContext;
use holtburger_core::client::corpse::CorpseConsentAction;
use holtburger_core::client::equipment_set::EquipmentBinding;
use holtburger_core::client::housing_execution::HousingPaymentRequest;
use holtburger_core::client::housing_management::{
    HousingManagementAction, HousingManagementRequest,
};
use holtburger_core::client::housing_payment::{
    HousingPaymentDraft, HousingPaymentPurpose, HousingPreviewOperation, HousingPreviewOutcome,
    HousingPreviewRequest,
};
use holtburger_core::client::inventory::component_targets::ComponentTargetError;
use holtburger_core::client::inventory_plan::InventoryTarget;
use holtburger_core::client::item_use::ItemUseRequest;
use holtburger_core::client::movement_types::{CharacterDrive, PlayerDriveIntent};
use holtburger_core::client::types::SpellCastAim;
use holtburger_core::client::vendor_transaction::VendorTradeRequest;
use holtburger_core::{
    ClientCommand, ClientLifecycleState, CommandRejection, ControlSource, TargetedJumpFinished,
    TargetedJumpOutcome, TargetedJumpRequest, TargetedJumpTarget,
};
use holtburger_protocol::messages::combat::CombatMode;
use holtburger_world::context::WorldContext as _;
use holtburger_world::crafting::salvage::find_salvage_tool;
use holtburger_world::item_use::{ItemUseIntent, evaluate_item_use};
use holtburger_world::progression::ProgressionIntent;
use holtburger_world::state::storage::StorageLocation;

use super::projections::{
    combat_mode_spec_to_core, count_satisfied_equipment_bindings, default_equipment_storage_policy,
    format_combat_mode, into_core_attack_profile, normalize_chat_text,
    validate_equipment_set_bindings,
};
use super::settlement::{SettlementMatcher, settlement_matcher};
use super::{
    LiveApiEngine, SPELL_COMPONENTS_CAPABILITY, immediate_accepted, local_player_pose,
    map_rejection, run_targeted_jump_solver, settled_response, validate_optional_jump_power,
};
use crate::hooks::{
    ApiError, ApiErrorCode, ApiResult, HudPlayCueRequest, normalize_chat_rules_request,
    normalize_hud_namespace, normalize_marker_namespace, normalize_markers_request,
    normalize_status_panel,
};
use crate::housing_views::{HousingCommandSpec, HousingManagementActionSpec};
use crate::sheet_views::{ProgressionCommandSpec, ProgressionUnavailableView};
use crate::types::{
    AllegianceCommandSpec, ApiCommand, ChatCommandSpec, CombatModeOutcome, CommandOutcome,
    CommandResponse, CorpseConsentCommandSpec, EquipmentSetOutcome, FellowshipCommandSpec,
    FriendsCommandSpec, InventoryOutcome, MAX_DRIVE_PULSE_MS, SquelchCommandSpec, WaitPolicy,
    WaitUntil,
};

impl LiveApiEngine {
    /// Unified mutation executor shared by `POST /v1/command`, `WS /v1/ws`, TUI V8 scripting, and
    /// `holtburger-3d` plugins.
    pub async fn execute(
        &self,
        command: ApiCommand,
        wait: WaitPolicy,
    ) -> ApiResult<CommandResponse> {
        // Compute settlement metadata before consuming `command` during translation.
        let matcher = settlement_matcher(&command);
        let core_cmd = match command {
            // Frontend UI/HUD hooks are handled directly without going through ClientRuntime.
            ApiCommand::SetSelection { guid } => {
                let ui = self.require_ui("ui.selection")?;
                if let Some(target) = guid {
                    self.read_runtime(move |ctx| -> ApiResult<()> {
                        if !matches!(ctx.lifecycle(), ClientLifecycleState::InWorld) {
                            return Err(ApiError::new(
                                ApiErrorCode::NotInWorld,
                                "cannot select an entity while not in-world",
                            ));
                        }
                        let selectable = ctx.world().get_visible_entity(target).is_some()
                            || ctx.world().vendor.as_ref().is_some_and(|vendor| {
                                vendor.items.iter().any(|item| item.guid == target)
                            });
                        if !selectable {
                            return Err(ApiError::not_found(format!(
                                "entity {} not found in world state",
                                target.0
                            )));
                        }
                        Ok(())
                    })
                    .await??;
                }
                let previous = ui.get_selection().await.ok().flatten();
                ui.set_selection(guid).await?;
                if previous != guid {
                    self.notify_selection_changed(guid);
                }
                return Ok(immediate_accepted(self.inner.event_log.latest_seq()));
            }
            ApiCommand::UiPrint { request } => {
                let ui = self.require_ui("ui.print")?;
                if request.message.trim().is_empty() {
                    return Err(ApiError::invalid("ui-print `message` must not be empty"));
                }
                ui.print(request).await?;
                return Ok(immediate_accepted(self.inner.event_log.latest_seq()));
            }
            ApiCommand::HudToast { request } => {
                let hud = self.require_hud()?;
                if request.message.trim().is_empty() {
                    return Err(ApiError::invalid("hud-toast `message` must not be empty"));
                }
                let cue = request.cue;
                hud.toast(request).await?;
                if let Some(cue) = cue {
                    hud.play_cue(HudPlayCueRequest { cue }).await?;
                }
                return Ok(immediate_accepted(self.inner.event_log.latest_seq()));
            }
            ApiCommand::HudUpsertMarkers { request } => {
                let hud = self.require_hud()?;
                let normalized = normalize_markers_request(request)?;
                hud.upsert_markers(normalized).await?;
                return Ok(immediate_accepted(self.inner.event_log.latest_seq()));
            }
            ApiCommand::HudClearMarkers { namespace } => {
                let hud = self.require_hud()?;
                let normalized = normalize_marker_namespace(namespace)?;
                hud.clear_markers(normalized).await?;
                return Ok(immediate_accepted(self.inner.event_log.latest_seq()));
            }
            ApiCommand::HudSetWaypoint { mut waypoint } => {
                let hud = self.require_hud()?;
                if let Some(input) = waypoint.as_mut() {
                    let pos_to_check = input.position.filter(|pos| pos.is_indoors());
                    let (in_world, outdoor_landblock) = self
                        .read_runtime(move |ctx| {
                            let in_world = matches!(ctx.lifecycle(), ClientLifecycleState::InWorld);
                            let outdoor = pos_to_check.and_then(|pos| {
                                ctx.collision_scene().and_then(|scene| {
                                    scene.landblock_has_outdoor_terrain(pos.landblock_id)
                                })
                            });
                            (in_world, outdoor)
                        })
                        .await?;
                    if !in_world {
                        return Err(ApiError::new(
                            ApiErrorCode::NotInWorld,
                            "cannot set a navigation waypoint while not in-world",
                        ));
                    }
                    if let Some(mut pos) = pos_to_check {
                        match outdoor_landblock {
                            Some(true) => {
                                pos.landblock_id =
                                    Guid((pos.landblock_id.0 & 0xffff_0000) | 0xffff);
                                input.position = Some(pos);
                            }
                            Some(false) => {
                                return Err(ApiError::invalid(
                                    "waypoints require an outdoor position (dungeon landblock is indoor-only)",
                                ));
                            }
                            None => {}
                        }
                    }
                }
                let previous = hud.get_waypoint().await.ok().flatten();
                let next = hud.set_waypoint(waypoint).await?;
                if previous != next {
                    self.notify_waypoint_changed(next);
                }
                return Ok(immediate_accepted(self.inner.event_log.latest_seq()));
            }
            ApiCommand::HudSetStatus { title, content } => {
                let hud = self.require_hud()?;
                let next = normalize_status_panel(title.as_deref(), content.as_deref())?;
                let previous = hud.get_status().await.ok().flatten();
                hud.set_status(next.clone()).await?;
                if previous != next {
                    self.notify_status_changed(next);
                }
                return Ok(immediate_accepted(self.inner.event_log.latest_seq()));
            }
            ApiCommand::HudPlayCue { request } => {
                let hud = self.require_hud()?;
                hud.play_cue(request).await?;
                return Ok(immediate_accepted(self.inner.event_log.latest_seq()));
            }
            ApiCommand::HudUpsertChatRules { request } => {
                let hud = self.require_hud()?;
                let normalized = normalize_chat_rules_request(request)?;
                hud.upsert_chat_rules(normalized).await?;
                return Ok(immediate_accepted(self.inner.event_log.latest_seq()));
            }
            ApiCommand::HudClearChatRules { namespace } => {
                let hud = self.require_hud()?;
                let normalized = normalize_hud_namespace(namespace, "chat rule")?;
                hud.clear_chat_rules(normalized).await?;
                return Ok(immediate_accepted(self.inner.event_log.latest_seq()));
            }
            ApiCommand::SendCustomOpcode {
                envelope,
                opcode,
                data_base64,
            } => {
                let payload = base64::engine::general_purpose::STANDARD
                    .decode(data_base64.trim())
                    .map_err(|err| ApiError::invalid(format!("invalid base64 payload: {err}")))?;
                envelope
                    .validate(opcode, payload.len())
                    .map_err(ApiError::invalid)?;
                ClientCommand::SendCustomOpcode {
                    kind: envelope,
                    opcode,
                    payload,
                }
            }
            ApiCommand::JumpTo {
                target,
                normal,
                power,
                horizontal_speed_override,
            } => {
                return self
                    .execute_jump_to(target, normal, power, horizontal_speed_override, wait)
                    .await;
            }
            ApiCommand::SnapFacing {
                heading,
                target,
                target_position,
            } => {
                let resolved_heading = self
                    .resolve_snap_facing_heading(heading, target, target_position)
                    .await?;
                ClientCommand::DriveSelf(PlayerDriveIntent::SnapFacing {
                    heading: resolved_heading,
                })
            }
            ApiCommand::SelectCharacter { guid } => ClientCommand::SelectCharacter(guid),
            ApiCommand::Logout => ClientCommand::Logout,
            ApiCommand::RespondConfirmation {
                request_id,
                accepted,
            } => ClientCommand::RespondToConfirmation {
                request_id,
                accepted,
            },
            ApiCommand::Chat { action } => match action {
                ChatCommandSpec::Say { message } => {
                    ClientCommand::Talk(normalize_chat_text(message))
                }
                ChatCommandSpec::Tell { target, message } => ClientCommand::Tell {
                    target,
                    message: normalize_chat_text(message),
                },
                ChatCommandSpec::Channel { channel, message } => ClientCommand::ChannelMessage {
                    channel,
                    message: normalize_chat_text(message),
                },
                ChatCommandSpec::Emote { message } => {
                    ClientCommand::Emote(normalize_chat_text(message))
                }
                ChatCommandSpec::SoulEmote { token } => {
                    self.ensure_soul_emote_peace_stance().await?;
                    ClientCommand::SoulEmote {
                        token,
                        request_id: None,
                    }
                }
                ChatCommandSpec::ServerCommand { command } => {
                    ClientCommand::Talk(normalize_server_command(command)?)
                }
            },
            ApiCommand::Fellowship { action } => match action {
                FellowshipCommandSpec::Create { name } => ClientCommand::CreateParty { name },
                FellowshipCommandSpec::Invite { target } => ClientCommand::InviteToParty { target },
                FellowshipCommandSpec::Uninvite { target } => {
                    ClientCommand::UninviteFromParty { target }
                }
                FellowshipCommandSpec::PromoteLeader { target } => {
                    ClientCommand::PromotePartyLeader { target }
                }
                FellowshipCommandSpec::Leave => ClientCommand::LeaveParty,
                FellowshipCommandSpec::Disband => ClientCommand::DisbandParty,
                FellowshipCommandSpec::SetOpen { open } => ClientCommand::SetPartyOpenness { open },
            },
            ApiCommand::Allegiance { action } => match action {
                AllegianceCommandSpec::Query => ClientCommand::QueryAllegiance,
                AllegianceCommandSpec::Swear { target } => {
                    ClientCommand::SwearAllegiance { target }
                }
                AllegianceCommandSpec::Unswear { target } => ClientCommand::Unswear { target },
            },
            ApiCommand::Friends { action } => match action {
                FriendsCommandSpec::Add { name } => ClientCommand::AddFriend { name },
                FriendsCommandSpec::Remove { guid } => ClientCommand::RemoveFriend { guid },
            },
            ApiCommand::Squelch { action } => match action {
                SquelchCommandSpec::Add { name, scope } => ClientCommand::AddIgnore { name, scope },
                SquelchCommandSpec::Remove { guid, scope } => {
                    ClientCommand::RemoveIgnore { guid, scope }
                }
            },
            ApiCommand::CorpseConsent { action } => match action {
                CorpseConsentCommandSpec::Grant { player_name } => {
                    ClientCommand::AddPlayerPermission { player_name }
                }
                CorpseConsentCommandSpec::Revoke { player_name } => {
                    ClientCommand::RemovePlayerPermission { player_name }
                }
                CorpseConsentCommandSpec::ListReceived => {
                    ClientCommand::ManageCorpseConsent(CorpseConsentAction::List)
                }
                CorpseConsentCommandSpec::ClearReceived => {
                    ClientCommand::ManageCorpseConsent(CorpseConsentAction::Clear)
                }
                CorpseConsentCommandSpec::RemoveReceived { player_name } => {
                    ClientCommand::ManageCorpseConsent(CorpseConsentAction::Remove { player_name })
                }
            },
            ApiCommand::Progression { action } => {
                return self.execute_progression(action, wait).await;
            }
            ApiCommand::SetCharacterTitle { title_id } => {
                let character = self
                    .read_runtime(|ctx| -> ApiResult<Guid> {
                        let player = require_in_world_automation(ctx)?;
                        if ctx.character_sheet().is_none() {
                            return Err(ApiError::invalid(
                                "character description is not ready for title selection",
                            ));
                        }
                        Ok(player)
                    })
                    .await??;
                ClientCommand::SetCharacterTitle {
                    character,
                    title_id,
                }
            }
            ApiCommand::Suicide => ClientCommand::Suicide,
            ApiCommand::EnterPkLite => ClientCommand::EnterPkLite,
            ApiCommand::AbandonContract { id } => ClientCommand::AbandonContract { id },
            ApiCommand::SetComponentTargets { character, changes } => changes
                .into_command(
                    character,
                    self.inner
                        .catalogs
                        .as_ref()
                        .map(|catalogs| catalogs.spell_components.as_ref()),
                )
                .map_err(|error| match error {
                    ComponentTargetError::CatalogUnavailable => {
                        ApiError::unsupported(SPELL_COMPONENTS_CAPABILITY)
                    }
                    _ => ApiError::invalid(error.to_string()),
                })?,
            ApiCommand::SetCharacterOption { option, value } => {
                if matches!(
                    option,
                    holtburger_common::CharacterOption::CharacterOptions1Default
                        | holtburger_common::CharacterOption::CharacterOptions2Default
                ) {
                    return Err(ApiError::invalid(format!(
                        "{option} is a default bitmask sentinel, not a toggleable character option"
                    )));
                }
                ClientCommand::SetCharacterOption { option, value }
            }
            ApiCommand::SetCombatMode { mode } => {
                let requested = combat_mode_spec_to_core(mode);
                if self.inner.handle.is_automation_paused() {
                    return Err(map_rejection(CommandRejection::AutomationPaused));
                }
                let (in_world, current, stance_desynced_in_peace) = self
                    .read_runtime(|ctx| {
                        (
                            matches!(ctx.lifecycle(), ClientLifecycleState::InWorld),
                            ctx.world().player_combat_mode(),
                            ctx.world().is_player_combat_stance_desynced_in_peace(),
                        )
                    })
                    .await?;
                if !in_world {
                    return Err(map_rejection(CommandRejection::NotInWorld));
                }
                if current == requested && !stance_desynced_in_peace {
                    let seq = self.inner.event_log.latest_seq();
                    return Ok(if wait.until == WaitUntil::Settled {
                        settled_response(
                            None,
                            CommandOutcome::CombatMode(CombatModeOutcome {
                                mode: format_combat_mode(current).into(),
                                matched: true,
                            }),
                            seq,
                        )
                    } else {
                        super::accepted_unsettled(None, seq)
                    });
                }
                ClientCommand::SetCombatMode(requested)
            }
            ApiCommand::BeginCombat { target, profile } => ClientCommand::BeginCombatEngagement {
                intent_sequence: 0,
                target,
                profile: into_core_attack_profile(profile)?,
            },
            ApiCommand::UpdateCombatProfile { profile } => {
                ClientCommand::UpdateCombatProfile(into_core_attack_profile(profile)?)
            }
            ApiCommand::StopCombat => ClientCommand::StopCombatEngagement { intent_sequence: 0 },
            ApiCommand::CastSpell(crate::types::CastSpellCommand { spell_id, mut aim }) => {
                if matches!(aim, SpellCastAim::Normal { selection: None })
                    && let Some(ui) = self.inner.ui.as_ref()
                {
                    let selection = ui.get_selection().await.ok().flatten();
                    aim = SpellCastAim::Normal { selection };
                }
                let check_aim = aim;
                self.read_runtime(move |ctx| -> ApiResult<()> {
                    if !matches!(ctx.lifecycle(), ClientLifecycleState::InWorld) {
                        return Ok(());
                    }
                    ctx.validate_spell_cast(spell_id, check_aim)
                        .map_err(ApiError::invalid)
                })
                .await??;
                ClientCommand::CastSpell { spell_id, aim }
            }
            ApiCommand::SetRestPosture { posture } => ClientCommand::SetRestPosture(posture),
            ApiCommand::CancelRestPosture => ClientCommand::CancelRestPosture,
            ApiCommand::Recall { destination } => ClientCommand::Recall(destination),
            ApiCommand::UseEntity { guid, unrestricted } => {
                if !unrestricted {
                    let rejection = self
                        .read_runtime(move |ctx| {
                            holtburger_world::interaction::entity_use_rejection(ctx.world(), guid)
                        })
                        .await?;
                    if let Some(rejection) = rejection {
                        return Err(ApiError::invalid(rejection.to_string()));
                    }
                }
                ClientCommand::Use { guid, unrestricted }
            }
            ApiCommand::RequestAppraisal { guid, facts_only } => ClientCommand::RequestAppraisal {
                guid,
                output: if facts_only {
                    AppraisalOutputDemand::FactsOnly
                } else {
                    AppraisalOutputDemand::Full
                },
                allow_cached_preview: true,
            },
            ApiCommand::QueryHealth { guid } => ClientCommand::QueryHealth(guid),
            ApiCommand::ReadBookPage { book, page_index } => {
                if i32::try_from(page_index).is_err() {
                    return Err(ApiError::invalid(format!(
                        "pageIndex {page_index} exceeds i32 wire range"
                    )));
                }
                let player = self
                    .read_runtime(move |ctx| -> ApiResult<Guid> {
                        let player = require_in_world_automation(ctx)?;
                        let Some(entity) = ctx.world().get_visible_entity(book) else {
                            return Err(ApiError::not_found(format!(
                                "book entity {} not found in world state",
                                book.0
                            )));
                        };
                        if let Some(book_data) = entity.book.as_ref()
                            && usize::try_from(page_index)
                                .is_ok_and(|idx| idx >= book_data.pages.len())
                        {
                            return Err(ApiError::invalid(format!(
                                "book pageIndex {page_index} is out of range (book has {} pages)",
                                book_data.pages.len()
                            )));
                        }
                        Ok(player)
                    })
                    .await??;
                ClientCommand::ReadBookPage {
                    player,
                    book,
                    page_index,
                }
            }
            ApiCommand::UseItem { source, target } => {
                let intent = match target {
                    Some(target) => ItemUseIntent::Targeted { source, target },
                    None => ItemUseIntent::Direct {
                        source,
                        unrestricted: false,
                    },
                };
                let sequence = self.next_seq();
                let request = self
                    .read_runtime(move |ctx| -> Result<ItemUseRequest, String> {
                        let world = ctx.world();
                        let eval = evaluate_item_use(world, &intent).map_err(|e| e.to_string())?;
                        let source_owned = world
                            .client_entity_facts(source)
                            .ok()
                            .flatten()
                            .is_some_and(|f| f.owned_by_player);
                        Ok(ItemUseRequest {
                            sequence,
                            player: world.player.guid,
                            source_owned,
                            intent,
                            expected: eval.consequence(),
                        })
                    })
                    .await?
                    .map_err(ApiError::invalid)?;
                ClientCommand::SubmitItemUse(request)
            }
            ApiCommand::Salvage { tool, items } => {
                let resolved_tool = match tool {
                    Some(guid) => guid,
                    None => self
                        .read_runtime(|ctx| find_salvage_tool(ctx.world(), None).map(|t| t.guid))
                        .await?
                        .ok_or_else(|| {
                            ApiError::invalid("no Ust salvage tool found in inventory")
                        })?,
                };
                ClientCommand::SalvageItemsWith {
                    tool: resolved_tool,
                    items,
                }
            }
            ApiCommand::Inventory { intent } => {
                let settling = wait.until == WaitUntil::Settled;
                if settling && self.inner.handle.is_automation_paused() {
                    return Err(map_rejection(CommandRejection::AutomationPaused));
                }
                let item_guid = intent.item;
                let target = intent.target;
                let (in_world, exists, already_in_target, storage) = self
                    .read_runtime(move |ctx| {
                        let in_world = matches!(ctx.lifecycle(), ClientLifecycleState::InWorld);
                        let world = ctx.world();
                        let storage = default_equipment_storage_policy(world);
                        if !settling || !in_world {
                            return (in_world, true, false, storage);
                        }
                        if world.get_visible_entity(item_guid).is_none() {
                            return (true, false, false, storage);
                        }
                        let already = match target {
                            InventoryTarget::Container { guid } => matches!(
                                world.storage_location(item_guid),
                                Some(StorageLocation::Contained { parent, .. }) if parent == guid
                            ),
                            InventoryTarget::Equipment { mask } => {
                                world.equipment_mask(item_guid)
                                    == Some(EquipMask::from_bits_truncate(mask))
                            }
                            InventoryTarget::EquipPreferred { alternate: false } => {
                                world.equipment_mask(item_guid).is_some()
                            }
                            InventoryTarget::Item { guid } | InventoryTarget::Pack { guid } => {
                                guid == item_guid
                            }
                            _ => false,
                        };
                        (true, true, already, storage)
                    })
                    .await?;
                if settling {
                    if !in_world {
                        return Err(map_rejection(CommandRejection::NotInWorld));
                    }
                    if !exists {
                        return Err(ApiError::not_found(format!(
                            "inventory item {} not found",
                            item_guid.0
                        )));
                    }
                    if already_in_target {
                        return Ok(settled_response(
                            None,
                            CommandOutcome::Inventory(InventoryOutcome {
                                item: item_guid,
                                settled_by: "already-in-target".into(),
                                source_stack_count: None,
                                created_item: None,
                                error: None,
                            }),
                            self.inner.event_log.latest_seq(),
                        ));
                    }
                }
                ClientCommand::SubmitInventory { intent, storage }
            }
            ApiCommand::ApplyEquipmentSet { bindings } => {
                validate_equipment_set_bindings(&bindings)?;
                let settling = wait.until == WaitUntil::Settled;
                if settling && self.inner.handle.is_automation_paused() {
                    return Err(map_rejection(CommandRejection::AutomationPaused));
                }
                let bindings_for_check = bindings.clone();
                let (in_world, satisfied, storage) = self
                    .read_runtime(move |ctx| {
                        let in_world = matches!(ctx.lifecycle(), ClientLifecycleState::InWorld);
                        let world = ctx.world();
                        let storage = default_equipment_storage_policy(world);
                        let satisfied = if settling && in_world {
                            count_satisfied_equipment_bindings(world, &bindings_for_check)
                        } else {
                            0
                        };
                        (in_world, satisfied, storage)
                    })
                    .await?;
                if settling {
                    if !in_world {
                        return Err(map_rejection(CommandRejection::NotInWorld));
                    }
                    if satisfied == bindings.len() {
                        return Ok(settled_response(
                            None,
                            CommandOutcome::EquipmentSet(EquipmentSetOutcome {
                                settled_by: "already-equipped".into(),
                                satisfied,
                                total: bindings.len(),
                                error: None,
                            }),
                            self.inner.event_log.latest_seq(),
                        ));
                    }
                }
                ClientCommand::ApplyEquipmentSet {
                    bindings: bindings
                        .into_iter()
                        .map(|b| EquipmentBinding {
                            item: b.item,
                            target: EquipMask::from_bits_truncate(b.equip_mask),
                        })
                        .collect(),
                    storage,
                }
            }
            ApiCommand::AutoMergeContainer { container } => ClientCommand::AutoMergeContainer {
                container,
                policy: AutoMergePolicy {
                    step_timeout_ms: 2_500,
                    operation_timeout_ms: 15_000,
                },
            },
            ApiCommand::CloseContainer { guid } => ClientCommand::CloseContainer(guid),
            ApiCommand::Trade { action } => ClientCommand::Trade(action),
            ApiCommand::VendorTrade { trade } => ClientCommand::VendorTrade(VendorTradeRequest {
                sequence: self.next_seq(),
                draft: trade.into(),
            }),
            ApiCommand::Housing { action } => return self.execute_housing(action, wait).await,
            ApiCommand::Steer { request } => ClientCommand::StartLocalSteering(request),
            ApiCommand::StopMovement => ClientCommand::DriveSelf(PlayerDriveIntent::Stop),
            ApiCommand::DrivePulse { pulse } => {
                let duration_ms = pulse.duration_ms.clamp(50, MAX_DRIVE_PULSE_MS);
                ClientCommand::DriveSelf(PlayerDriveIntent::ManualPulse {
                    state: CharacterDrive {
                        gait: pulse.gait,
                        longitudinal: pulse.longitudinal,
                        lateral: pulse.lateral,
                        turning: pulse.turning,
                        turn_rate_scalar: None,
                    },
                    duration: Duration::from_millis(u64::from(duration_ms)),
                })
            }
        };

        self.submit_and_wait_core_command(core_cmd, matcher, wait)
            .await
    }

    async fn ensure_soul_emote_peace_stance(&self) -> ApiResult<()> {
        self.read_runtime(|ctx| -> ApiResult<()> {
            if ctx.automation_paused() {
                return Err(map_rejection(CommandRejection::AutomationPaused));
            }
            if !matches!(ctx.lifecycle(), ClientLifecycleState::InWorld) {
                return Err(map_rejection(CommandRejection::NotInWorld));
            }
            let mode = ctx.world().player_combat_mode();
            if !matches!(mode, CombatMode::NonCombat | CombatMode::Undef) {
                return Err(ApiError::invalid(format!(
                    "soul-emote requires peace combat mode (currently `{}`)",
                    format_combat_mode(mode),
                )));
            }
            Ok(())
        })
        .await?
    }

    async fn resolve_snap_facing_heading(
        &self,
        heading: Option<f32>,
        target: Option<Guid>,
        target_position: Option<WorldPosition>,
    ) -> ApiResult<f32> {
        let count = usize::from(heading.is_some())
            + usize::from(target.is_some())
            + usize::from(target_position.is_some());
        if count != 1 {
            return Err(ApiError::invalid(
                "snap-facing requires exactly one of `heading`, `target`, or `targetPosition`",
            ));
        }
        if let Some(h) = heading {
            if !h.is_finite() {
                return Err(ApiError::invalid("heading must be finite"));
            }
            return Ok(h);
        }
        self.read_runtime(move |ctx| -> ApiResult<f32> {
            let origin = local_player_pose(ctx.world()).ok_or_else(|| {
                ApiError::invalid("local player position is unavailable for snap-facing")
            })?;
            let dest = if let Some(guid) = target {
                ctx.world()
                    .runtime_pose_for_guid(guid)
                    .filter(|p| !p.landblock_id.is_null())
                    .ok_or_else(|| {
                        ApiError::not_found(format!(
                            "target entity {guid:?} is not visible or has no position"
                        ))
                    })?
            } else {
                target_position.expect("checked count == 1")
            };
            let origin_global = origin.global_coords();
            let dest_global = dest.global_coords();
            let dx = dest_global.x - origin_global.x;
            let dy = dest_global.y - origin_global.y;
            if dx * dx + dy * dy < 1e-6 {
                return Ok(origin.rotation.to_heading());
            }
            Ok(origin_global.heading_to(&dest_global))
        })
        .await?
    }

    fn rejected_jump_response(
        &self,
        outcome: TargetedJumpOutcome,
        position: Option<WorldPosition>,
        predicted_landing: Option<WorldPosition>,
        unreachable_reason: Option<holtburger_core::TargetedJumpUnreachableReason>,
    ) -> CommandResponse {
        CommandResponse {
            accepted: false,
            correlation_id: None,
            settled: true,
            timed_out: false,
            outcome: Some(CommandOutcome::Jump(TargetedJumpFinished {
                correlation_id: None,
                origin: ControlSource::Automation,
                outcome,
                power: None,
                position,
                predicted_landing,
                matched_target: false,
                unreachable_reason,
            })),
            latest_event_seq: self.inner.event_log.latest_seq(),
        }
    }

    async fn execute_jump_to(
        &self,
        target: WorldPosition,
        normal: Option<Vector3>,
        power: Option<f32>,
        horizontal_speed_override: Option<f32>,
        wait: WaitPolicy,
    ) -> ApiResult<CommandResponse> {
        enum JumpPrep {
            Airborne(Option<WorldPosition>),
            Explicit(holtburger_core::PreciseJumpLaunchParams),
            AutoSolve(Box<holtburger_core::TargetedJumpSnapshot>),
        }

        let jump_target = TargetedJumpTarget::new(target, normal).map_err(ApiError::invalid)?;
        let explicit_power = validate_optional_jump_power(power)?;
        let explicit_launch = match (explicit_power, horizontal_speed_override) {
            (Some(p), None) => Some(holtburger_core::PreciseJumpLaunchParams::new(p)),
            (Some(p), Some(speed)) => Some(
                holtburger_core::PreciseJumpLaunchParams::with_planar_speed_override(p, speed)
                    .ok_or_else(|| {
                        ApiError::invalid(
                            "jump-to `horizontalSpeedOverride` must be finite and greater than 0",
                        )
                    })?,
            ),
            (None, Some(_)) => {
                return Err(ApiError::invalid(
                    "jump-to `horizontalSpeedOverride` requires explicit `power`",
                ));
            }
            (None, None) => None,
        };

        // Single runtime read: enforce pause/lifecycle/airborne preconditions and, when power is
        // omitted, capture the immutable collision snapshot without a second round-trip.
        let prep = self
            .read_runtime(move |ctx| -> ApiResult<JumpPrep> {
                if ctx.automation_paused() {
                    return Err(map_rejection(CommandRejection::AutomationPaused));
                }
                if !matches!(ctx.lifecycle(), ClientLifecycleState::InWorld) {
                    return Err(map_rejection(CommandRejection::NotInWorld));
                }
                if ctx.player_is_airborne() || ctx.active_targeted_jump().is_some() {
                    return Ok(JumpPrep::Airborne(local_player_pose(ctx.world())));
                }
                match explicit_launch {
                    Some(launch) => Ok(JumpPrep::Explicit(launch)),
                    None => {
                        if ctx.collision_scene().is_none() {
                            return Err(ApiError::unsupported("world.spatial"));
                        }
                        Ok(JumpPrep::AutoSolve(Box::new(
                            ctx.targeted_jump_snapshot().map_err(map_rejection)?,
                        )))
                    }
                }
            })
            .await??;

        let (launch, expected_world_generation) = match prep {
            JumpPrep::Airborne(position) => {
                return Ok(self.rejected_jump_response(
                    TargetedJumpOutcome::RejectedAirborne,
                    position,
                    None,
                    None,
                ));
            }
            JumpPrep::Explicit(launch) => (launch, None),
            JumpPrep::AutoSolve(snapshot) => {
                let world_generation = snapshot.world_generation;
                let start_pose = snapshot.body.pose;
                let solution =
                    run_targeted_jump_solver(*snapshot, jump_target, None, false).await?;
                if !solution.reachable {
                    return Ok(self.rejected_jump_response(
                        TargetedJumpOutcome::RejectedUnreachable,
                        Some(start_pose),
                        solution.landed_position,
                        solution.reason,
                    ));
                }
                let solved = solution.launch.ok_or_else(|| {
                    ApiError::runtime("reachable targeted jump solution missing launch parameters")
                })?;
                (solved, Some(world_generation))
            }
        };

        let core_cmd = ClientCommand::JumpTo(TargetedJumpRequest {
            target: jump_target,
            launch,
            expected_world_generation,
        });
        self.submit_and_wait_core_command(core_cmd, Some(SettlementMatcher::Jump), wait)
            .await
    }

    async fn execute_progression(
        &self,
        action: ProgressionCommandSpec,
        wait: WaitPolicy,
    ) -> ApiResult<CommandResponse> {
        let intent: ProgressionIntent = action.into();
        let quote = self
            .read_runtime(
                move |ctx| -> ApiResult<holtburger_world::progression::ProgressionQuote> {
                    require_in_world_automation(ctx)?;
                    ctx.evaluate_progression(intent).map_err(|reason| {
                        ApiError::invalid(ProgressionUnavailableView::from(reason).to_string())
                    })
                },
            )
            .await??;

        let matcher = SettlementMatcher::Progression {
            target: intent.target(),
            before_state: quote.target_state,
            xp_spent: quote.xp_spent,
            credits_spent: quote.credits_spent,
        };
        self.submit_and_wait_core_command(
            ClientCommand::SubmitProgressionIntent(intent),
            Some(matcher),
            wait,
        )
        .await
    }

    async fn execute_housing(
        &self,
        action: HousingCommandSpec,
        wait: WaitPolicy,
    ) -> ApiResult<CommandResponse> {
        match action {
            HousingCommandSpec::Refresh => {
                self.read_runtime(|ctx| -> ApiResult<()> {
                    require_in_world_automation(ctx)?;
                    Ok(())
                })
                .await??;
                self.submit_and_wait_core_command(
                    ClientCommand::RefreshHousing,
                    Some(SettlementMatcher::HousingRefresh),
                    wait,
                )
                .await
            }
            HousingCommandSpec::QueryAccess => {
                self.read_runtime(|ctx| -> ApiResult<()> {
                    require_in_world_automation(ctx)?;
                    if ctx.housing().pending_management.is_some() {
                        return Err(ApiError::invalid(
                            "wait for the pending housing management request to finish",
                        ));
                    }
                    if matches!(
                        ctx.world().housing.home,
                        holtburger_world::housing::HomeKnowledge::None
                    ) {
                        return Err(ApiError::invalid(
                            "there is no effective home to query access records for",
                        ));
                    }
                    Ok(())
                })
                .await??;
                self.submit_and_wait_core_command(
                    ClientCommand::QueryHousingAccess,
                    Some(SettlementMatcher::HousingAccess),
                    wait,
                )
                .await
            }
            HousingCommandSpec::Search { house_type } => {
                if !(1..=4).contains(&house_type) {
                    return Err(ApiError::invalid(
                        "houseType must be 1 (cottage), 2 (villa), 3 (mansion), or 4 (apartment)",
                    ));
                }
                self.read_runtime(move |ctx| -> ApiResult<()> {
                    require_in_world_automation(ctx)?;
                    if let Some(pending) = ctx.housing().search.pending_type
                        && pending != house_type
                    {
                        return Err(ApiError::invalid(
                            "wait for the current housing search to finish",
                        ));
                    }
                    Ok(())
                })
                .await??;
                self.submit_and_wait_core_command(
                    ClientCommand::SearchHousing { house_type },
                    Some(SettlementMatcher::HousingSearch { house_type }),
                    wait,
                )
                .await
            }
            HousingCommandSpec::Pay {
                crystal,
                purpose,
                items,
            } => {
                self.execute_housing_pay(crystal, purpose, items, wait)
                    .await
            }
            HousingCommandSpec::Manage { operation } => {
                self.execute_housing_manage(operation, wait).await
            }
        }
    }

    async fn execute_housing_pay(
        &self,
        crystal: Guid,
        purpose: HousingPaymentPurpose,
        items: Vec<Guid>,
        wait: WaitPolicy,
    ) -> ApiResult<CommandResponse> {
        let sequence = self.next_seq();
        let draft = HousingPaymentDraft {
            crystal,
            purpose,
            items,
        };
        let request = self
            .read_runtime(move |ctx| -> ApiResult<HousingPaymentRequest> {
                let player = require_in_world_automation(ctx)?;
                let profile = ctx
                    .world()
                    .housing
                    .crystal
                    .clone()
                    .filter(|profile| profile.crystal == crystal)
                    .ok_or_else(|| {
                        ApiError::invalid(
                            "house crystal profile is not loaded; use the nearby crystal first",
                        )
                    })?;
                let preview_req = HousingPreviewRequest {
                    sequence,
                    draft: draft.clone(),
                    operation: HousingPreviewOperation::Quote,
                };
                let quote = match ctx.preview_housing_payment(&preview_req) {
                    Ok(HousingPreviewOutcome::Ready { quote, .. }) => quote,
                    Ok(HousingPreviewOutcome::Rejected { reason }) | Err(reason) => {
                        return Err(ApiError::invalid(reason));
                    }
                };
                match purpose {
                    HousingPaymentPurpose::Purchase if !quote.complete => {
                        return Err(ApiError::invalid("purchase requires the full payment"));
                    }
                    HousingPaymentPurpose::Maintenance if !quote.contributes => {
                        return Err(ApiError::invalid(
                            "select items that contribute to maintenance",
                        ));
                    }
                    _ => {}
                }
                Ok(HousingPaymentRequest {
                    sequence,
                    player,
                    draft,
                    profile,
                    quote,
                })
            })
            .await??;

        self.submit_and_wait_core_command(
            ClientCommand::SubmitHousingPayment(request),
            Some(SettlementMatcher::HousingPayment { sequence }),
            wait,
        )
        .await
    }

    async fn execute_housing_manage(
        &self,
        operation: HousingManagementActionSpec,
        wait: WaitPolicy,
    ) -> ApiResult<CommandResponse> {
        let named = match &operation {
            HousingManagementActionSpec::AddGuest { name }
            | HousingManagementActionSpec::RemoveGuest { name }
            | HousingManagementActionSpec::Storage { name, .. }
            | HousingManagementActionSpec::BootGuest { name } => Some(name.as_str()),
            _ => None,
        };
        if let Some(name) = named {
            if name.trim().is_empty() {
                return Err(ApiError::invalid("guest character name must not be empty"));
            }
            if name != name.trim() {
                return Err(ApiError::invalid(
                    "guest character name must not have leading or trailing whitespace",
                ));
            }
        }
        let sequence = self.next_seq();
        let action: HousingManagementAction = operation.into();
        let request = self
            .read_runtime(move |ctx| -> ApiResult<HousingManagementRequest> {
                let player = require_in_world_automation(ctx)?;
                if !matches!(
                    ctx.world().housing.home,
                    holtburger_world::housing::HomeKnowledge::Owned { .. }
                ) {
                    return Err(ApiError::invalid(
                        "no owned effective home is available to manage",
                    ));
                }
                Ok(HousingManagementRequest {
                    sequence,
                    player,
                    generation: ctx.world().housing.access_generation,
                    action,
                })
            })
            .await??;

        self.submit_and_wait_core_command(
            ClientCommand::SubmitHousingManagement(request),
            Some(SettlementMatcher::HousingManagement { sequence }),
            wait,
        )
        .await
    }
}

/// Validates that automation is not paused and the client is in-world with a bound player GUID.
fn require_in_world_automation(ctx: &ClientReadContext<'_>) -> ApiResult<Guid> {
    if ctx.automation_paused() {
        return Err(map_rejection(CommandRejection::AutomationPaused));
    }
    if !matches!(ctx.lifecycle(), ClientLifecycleState::InWorld)
        || ctx.world().player.guid.is_null()
    {
        return Err(map_rejection(CommandRejection::NotInWorld));
    }
    Ok(ctx.world().player.guid)
}

/// Normalizes a Live API `server-command` into the server's `@`-prefixed `Talk` payload.
fn normalize_server_command(command: String) -> ApiResult<String> {
    let normalized = normalize_chat_text(command);
    let trimmed = normalized.trim();
    let body = trimmed
        .strip_prefix('@')
        .or_else(|| trimmed.strip_prefix('/'))
        .unwrap_or(trimmed)
        .trim_start();
    if body.is_empty() {
        return Err(ApiError::invalid("server-command must not be empty"));
    }
    Ok(format!("@{body}"))
}

#[cfg(test)]
mod tests {
    use super::normalize_server_command;

    #[test]
    fn normalize_server_command_rewrites_slash_and_bare_commands_to_at_prefix() {
        assert_eq!(
            normalize_server_command("/teledungeon 01D7".into()).unwrap(),
            "@teledungeon 01D7"
        );
        assert_eq!(
            normalize_server_command("@teledungeon 01D7".into()).unwrap(),
            "@teledungeon 01D7"
        );
        assert_eq!(
            normalize_server_command("teledungeon 01D7".into()).unwrap(),
            "@teledungeon 01D7"
        );
        assert_eq!(
            normalize_server_command("  /allegiance info  ".into()).unwrap(),
            "@allegiance info"
        );
        for invalid in ["", "   ", "/", "@", "/   ", "@  "] {
            assert!(
                normalize_server_command(invalid.into()).is_err(),
                "expected {invalid:?} to fail validation"
            );
        }
    }
}
