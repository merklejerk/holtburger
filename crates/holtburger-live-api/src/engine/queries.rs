//! Read-only state and static catalog queries on `LiveApiEngine`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use holtburger_common::Guid;
use holtburger_common::position::WorldPosition;
use holtburger_common::properties::{EquipMask, WorldObjectExt as _};
use holtburger_core::client::corpse::DeathLocationQuery;
use holtburger_core::client::inventory::component_targets::ComponentTargets;
use holtburger_core::client::recall::RecallDestination;
use holtburger_core::client::spell_inspection::SpellFormulaResult;
use holtburger_core::{ClientLifecycleState, CommandRejection};
use holtburger_world::entity_facts::{EntityStorageLocation, StorageCoverage};
use holtburger_world::inspection::{InspectionContext, ObjectInspection};
use holtburger_world::state::storage::StorageSlot;
use holtburger_world::stats::VitalType;
use serde_json::Value;

use super::projections::{
    build_entity_summary, build_inventory_item_view, entity_body_pose, equip_mask_slot_names,
    extract_entity_properties, format_combat_mode, from_core_attack_profile, project_allegiance,
    project_contact_state, project_entity_facts, project_fellowship, project_friends,
    project_outdoor_coords, project_spell_formula, project_squelch, project_weapon_profile,
    spell_view,
};
use super::{
    LiveApiEngine, SPELL_COMPONENTS_CAPABILITY, local_player_pose, map_rejection,
    spatial_anchor_and_cell, to_json,
};
use crate::event_log::{
    project_book, project_confirmation, project_lifecycle, project_object_inspection,
    project_trade, project_vendor,
};
use crate::hooks::{
    ApiError, ApiErrorCode, ApiResult, HudActionBarCellContent, HudBarsView, HudChatRulesView,
    HudMarkerGeometry, HudMarkersView, HudScreenshotRequest, ScreenshotView,
};
use crate::housing_views::HousingView;
use crate::sheet_views::{CharacterSheetView, EnchantmentsView, project_character_sheet};
use crate::types::{
    ApiInfo, ApiQuery, CellPortalView, CellTopologyView, CharacterOptionsView,
    CharacterSpellFormulaView, CombatView, ContactStateView, ContainerView, DeathLocationsView,
    EntityDetail, EntityFilter, EntitySummary, EquipmentView, EquippedItemView, HudStatusView,
    InventoryItemView, InventoryView, LIVE_API_VERSION, MovementPolicyView, SelectionView,
    SelfView, SkillDefinitionView, SocialView, SpellComponentView, SpellDefinitionView,
    SpellInclude, SpellListFilter, SpellbookView, TradeView, VendorView, WaypointView,
    WorldCellsView, to_camel_json,
};

impl LiveApiEngine {
    /// Unified read dispatcher used by WebSocket and V8 scripting (`op_query`).
    pub async fn query(&self, query: ApiQuery) -> ApiResult<Value> {
        match query {
            ApiQuery::Info => to_json(self.info().await?),
            ApiQuery::Characters => to_json(self.characters().await?),
            ApiQuery::SelfState => to_json(self.self_state().await?),
            ApiQuery::CharacterSheet => to_json(self.character_sheet().await?),
            ApiQuery::Enchantments => to_json(self.enchantments().await?),
            ApiQuery::Spellbook => to_json(self.spellbook().await?),
            ApiQuery::Recalls => to_json(self.recalls().await?),
            ApiQuery::CharacterOptions => to_json(self.character_options().await?),
            ApiQuery::ComponentTargets => to_json(self.component_targets().await?),
            ApiQuery::DeathLocations => to_json(self.death_locations().await?),
            ApiQuery::Entities { filter } => to_json(self.entities(filter).await?),
            ApiQuery::EntityDetail {
                guid,
                include_properties,
            } => to_json(self.entity_detail(guid, include_properties).await?),
            ApiQuery::Inventory => to_json(self.inventory().await?),
            ApiQuery::Equipment => to_json(self.equipment().await?),
            ApiQuery::Combat => to_json(self.combat().await?),
            ApiQuery::Trade => to_json(self.trade().await?),
            ApiQuery::Vendor => to_json(self.vendor().await?),
            ApiQuery::Housing => to_json(self.housing().await?),
            ApiQuery::Social => to_json(self.social().await?),
            ApiQuery::Selection => to_json(self.selection().await?),
            ApiQuery::Waypoint => to_json(self.waypoint().await?),
            ApiQuery::HudMarkers => to_json(self.hud_markers().await?),
            ApiQuery::HudStatus => to_json(self.hud_status().await?),
            ApiQuery::HudBars => to_json(self.hud_bars().await?),
            ApiQuery::HudChatRules => to_json(self.hud_chat_rules().await?),
            ApiQuery::WorldCells { landblock } => to_json(self.world_cells(landblock).await?),
            ApiQuery::ContentSpells(filter) => to_json(self.content_spells(filter).await?),
            ApiQuery::ContentSpell { id, include } => {
                to_json(self.content_spell(id, include).await?)
            }
            ApiQuery::ContentSpellComponents { search } => {
                to_json(self.content_spell_components(search.as_deref())?)
            }
            ApiQuery::ContentSkills => to_json(self.content_skills()?),
        }
    }

    pub async fn info(&self) -> ApiResult<ApiInfo> {
        let client = self.inner.client_kind.to_string();
        let mut capabilities = self.capabilities();
        let latest_event_seq = self.inner.event_log.latest_seq();
        #[cfg(feature = "server")]
        let schema_hash = Some(crate::server::openapi_schema_hash().to_string());
        #[cfg(not(feature = "server"))]
        let schema_hash = None;

        self.read_runtime(move |ctx| {
            if ctx.collision_scene().is_some() {
                capabilities.push("world.spatial".into());
            }
            let movement_policy = match ctx.movement_policy() {
                holtburger_core::ClientMovementPolicy::Physical => {
                    capabilities.push("movement.physical".into());
                    MovementPolicyView::Physical
                }
                holtburger_core::ClientMovementPolicy::Navigation => {
                    capabilities.push("movement.noclip".into());
                    MovementPolicyView::Navigation
                }
            };
            let player_guid = ctx.world().player.guid;
            let character_guid = (!player_guid.is_null()).then_some(player_guid);
            let character_name = ctx
                .world()
                .player_entity()
                .map(|entity| entity.name().to_string());
            let lifecycle_detail = project_lifecycle(&ctx.lifecycle());
            ApiInfo {
                api_version: LIVE_API_VERSION.into(),
                schema_hash,
                client,
                capabilities,
                movement_policy,
                lifecycle: lifecycle_detail.phase(),
                lifecycle_detail,
                world_generation: ctx.world_generation(),
                world_name: ctx.world_name().map(str::to_string),
                account_name: ctx.account_name().to_string(),
                character_guid,
                character_name,
                automation_paused: ctx.automation_paused(),
                entity_collision_enabled: ctx.entity_collision_enabled(),
                latest_event_seq,
            }
        })
        .await
    }

    pub async fn characters(&self) -> ApiResult<Vec<holtburger_core::ClientCharacterSummary>> {
        self.read_runtime(|ctx| match ctx.lifecycle() {
            ClientLifecycleState::CharacterSelection { characters, .. } => characters,
            _ => Vec::new(),
        })
        .await
    }

    pub async fn self_state(&self) -> ApiResult<SelfView> {
        self.read_runtime(|ctx| {
            let world = ctx.world();
            let guid = world.player.guid;
            let entity = world.player_entity();
            let position = local_player_pose(world);
            let authoritative_position = entity.map(|e| e.position);
            let heading = position.map(|p| p.rotation.to_heading());
            let summary = world.player_entity_summary();
            let vital = |ty: VitalType| -> (u32, u32) {
                world
                    .player
                    .vitals
                    .get(&ty)
                    .map_or((0, 0), |v| (v.current, v.buffed_max))
            };
            let (health, health_max) = vital(VitalType::Health);
            let (stamina, stamina_max) = vital(VitalType::Stamina);
            let (mana, mana_max) = vital(VitalType::Mana);
            let contact = world
                .scene
                .body(holtburger_world::SpatialBodyId::LocalPlayer(guid))
                .map_or(ContactStateView::Unknown, |body| {
                    project_contact_state(body.contact)
                });
            SelfView {
                guid,
                name: entity.map(|e| e.name().to_string()),
                position,
                authoritative_position,
                outdoor_coords: position.and_then(project_outdoor_coords),
                heading,
                health,
                health_max,
                stamina,
                stamina_max,
                mana,
                mana_max,
                pyreals: summary.pyreal_balance,
                burden: summary.burden,
                combat_mode: format_combat_mode(world.player_combat_mode()).into(),
                busy: ctx.busy(),
                confirmation: ctx.confirmation().map(project_confirmation),
                spell_cast_target: ctx.spell_cast_target(),
                spell_components_required: world.spell_components_required(),
                navigation: ctx.navigation(),
                jump: ctx.active_targeted_jump(),
                airborne: ctx.player_is_airborne(),
                contact,
                server_time: ctx.server_time(),
            }
        })
        .await
    }

    pub async fn character_sheet(&self) -> ApiResult<Option<CharacterSheetView>> {
        self.read_runtime(|ctx| ctx.character_sheet().map(project_character_sheet))
            .await
    }

    pub async fn enchantments(&self) -> ApiResult<Option<EnchantmentsView>> {
        self.read_runtime(|ctx| ctx.enchantments()).await
    }

    pub async fn spellbook(&self) -> ApiResult<SpellbookView> {
        self.read_runtime(|ctx| SpellbookView {
            known_spells: ctx.known_spells(),
            cast_target: ctx.spell_cast_target(),
        })
        .await
    }

    pub async fn recalls(&self) -> ApiResult<Vec<RecallDestination>> {
        self.read_runtime(|ctx| ctx.recall_destinations()).await
    }

    pub async fn component_targets(&self) -> ApiResult<ComponentTargets> {
        self.read_runtime(|ctx| ctx.component_targets())
            .await?
            .ok_or_else(|| map_rejection(CommandRejection::NotInWorld))
    }

    pub async fn character_options(&self) -> ApiResult<CharacterOptionsView> {
        self.read_runtime(|ctx| {
            let raw = ctx.world().player.character_options;
            let mut options = BTreeMap::new();
            for repr in 0..=0x34u32 {
                if let Some(opt) = holtburger_common::CharacterOption::from_repr(repr) {
                    options.insert(opt.to_string(), raw.is_enabled(opt));
                }
            }
            CharacterOptionsView {
                options1_mask: raw.options1.bits(),
                options2_mask: raw.options2.bits(),
                options,
            }
        })
        .await
    }

    pub async fn death_locations(&self) -> ApiResult<DeathLocationsView> {
        self.read_runtime(|ctx| {
            let last_outdoor = ctx.query_death_locations(DeathLocationQuery::LastOutdoor);
            let recent = ctx.query_death_locations(DeathLocationQuery::Recent);
            DeathLocationsView {
                last_outdoor: to_camel_json(last_outdoor),
                recent: to_camel_json(recent),
            }
        })
        .await
    }

    pub async fn entities(&self, filter: EntityFilter) -> ApiResult<Vec<EntitySummary>> {
        self.read_runtime(move |ctx| {
            let world = ctx.world();
            let self_pos = local_player_pose(world);
            let self_seen_outside = self_pos.is_some_and(|pos| {
                pos.is_indoors()
                    && ctx.collision_scene().is_some_and(|scene| {
                        scene
                            .cell_visibility(pos.landblock_id)
                            .is_some_and(|vis| vis.seen_outside)
                    })
            });
            let allowed_categories: Option<HashSet<String>> = filter.category.as_ref().map(|s| {
                s.split(',')
                    .map(|part| part.trim().to_ascii_lowercase())
                    .filter(|part| !part.is_empty())
                    .collect()
            });
            let name_needle = filter.name.as_ref().map(|n| n.to_ascii_lowercase());

            let mut out = Vec::new();
            for entity in world.iter_visible_entities() {
                let facts = world.client_entity_facts(entity.guid).ok().flatten();
                let body_position = entity_body_pose(world, entity.guid);
                let is_targeting_self = world.entity_is_targeting_player(entity.guid);
                let mut summary = build_entity_summary(
                    entity,
                    facts.as_ref(),
                    self_pos,
                    body_position,
                    is_targeting_self,
                );
                if filter.world_only
                    && (summary.container.is_some()
                        || summary.wielder.is_some()
                        || entity.placement_intent
                            != holtburger_world::EntityPlacementIntent::Independent
                        || entity.physics.is_authoritative_projectile()
                        || self_pos.is_some_and(|pos| {
                            !entity_in_player_world_scope(pos, entity.position, self_seen_outside)
                        }))
                {
                    continue;
                }
                if let Some(max_dist) = filter.max_distance
                    && summary.distance_to_self.is_none_or(|d| d > max_dist)
                {
                    continue;
                }
                if let Some(cats) = &allowed_categories
                    && !cats.contains(&summary.category)
                {
                    continue;
                }
                if let Some(needle) = &name_needle
                    && !summary.name.to_ascii_lowercase().contains(needle)
                {
                    continue;
                }
                if let Some(wcid) = filter.wcid
                    && summary.wcid != Some(wcid)
                {
                    continue;
                }
                if let Some(container) = filter.container
                    && summary.container != Some(container)
                {
                    continue;
                }
                if filter.include_facts {
                    summary.facts = facts.as_ref().map(|f| project_entity_facts(entity, f));
                }
                out.push(summary);
            }
            out.sort_by(|a, b| {
                a.distance_to_self
                    .unwrap_or(f32::MAX)
                    .total_cmp(&b.distance_to_self.unwrap_or(f32::MAX))
                    .then_with(|| a.guid.cmp(&b.guid))
            });
            if let Some(limit) = filter.limit {
                out.truncate(limit);
            }
            out
        })
        .await
    }

    pub async fn entity_detail(
        &self,
        guid: Guid,
        include_properties: bool,
    ) -> ApiResult<EntityDetail> {
        let host_origin = self.inner.started_at;
        let detail = self
            .read_runtime(move |ctx| {
                let world = ctx.world();
                let entity = world.get_visible_entity(guid)?;
                let facts = world
                    .client_entity_facts_with_host_origin(guid, host_origin)
                    .ok()
                    .flatten();
                let body_position = entity_body_pose(world, guid);
                let is_targeting_self = world.entity_is_targeting_player(guid);
                let mut summary = build_entity_summary(
                    entity,
                    facts.as_ref(),
                    local_player_pose(world),
                    body_position,
                    is_targeting_self,
                );
                summary.facts = facts.as_ref().map(|f| project_entity_facts(entity, f));
                let inspection = entity
                    .inspection_supplement
                    .is_some()
                    .then(|| {
                        let inspection_ctx = InspectionContext::new(&world.character_titles);
                        ObjectInspection::from_entity(entity, inspection_ctx)
                            .ok()
                            .map(|insp| project_object_inspection(&insp))
                    })
                    .flatten();
                Some(EntityDetail {
                    summary,
                    inspection,
                    armor_profile: entity.armor_profile.as_ref().and_then(to_camel_json),
                    creature_profile: entity.creature_profile.as_ref().and_then(to_camel_json),
                    weapon_profile: entity.weapon_profile.as_ref().map(project_weapon_profile),
                    spell_book: entity.spell_book.clone(),
                    book: entity.book.as_ref().map(project_book),
                    properties: include_properties.then(|| extract_entity_properties(entity)),
                })
            })
            .await?;
        detail.ok_or_else(|| ApiError::not_found(format!("entity {} not found", guid.0)))
    }

    pub async fn inventory(&self) -> ApiResult<InventoryView> {
        self.read_runtime(|ctx| {
            let world = ctx.world();
            let player_guid = world.player.guid;
            let summary = world.player_entity_summary();
            let world_container = world.world_container();
            let mut container_items: BTreeMap<Guid, Vec<InventoryItemView>> = BTreeMap::new();
            if !player_guid.is_null() {
                container_items.entry(player_guid).or_default();
            }

            let mut owned_containers = Vec::new();
            if !player_guid.is_null() {
                owned_containers.push(player_guid);
            }

            for entity in world.iter_visible_entities() {
                if let Ok(Some(facts)) = world.client_entity_facts(entity.guid) {
                    if let EntityStorageLocation::Contained { parent_guid, .. } = facts.location {
                        container_items
                            .entry(parent_guid)
                            .or_default()
                            .push(build_inventory_item_view(entity, parent_guid, Some(&facts)));
                    }
                    if facts.owned_by_player
                        && matches!(facts.storage, StorageCoverage::Container { .. })
                        && entity.guid != player_guid
                    {
                        owned_containers.push(entity.guid);
                    }
                }
            }
            if let Some(open_root) = world_container.root()
                && !owned_containers.contains(&open_root)
            {
                owned_containers.push(open_root);
            }

            let containers = owned_containers
                .into_iter()
                .map(|guid| {
                    let entity = world.get_visible_entity(guid);
                    let (item_capacity, pack_capacity) = world
                        .client_entity_facts(guid)
                        .ok()
                        .flatten()
                        .map_or((None, None), |f| match f.storage {
                            StorageCoverage::Container {
                                item_capacity,
                                pack_capacity,
                                ..
                            } => (item_capacity, pack_capacity),
                            StorageCoverage::NotEstablished => (None, None),
                        });
                    let mut items = container_items.remove(&guid).unwrap_or_default();
                    items.sort_by_key(|item| item.guid);
                    let mut used_item_slots = 0usize;
                    let mut used_pack_slots = 0usize;
                    let mut pending_item_count = 0usize;
                    for (item_guid, slot) in world.container_contents(guid) {
                        match slot {
                            StorageSlot::Item { .. } => used_item_slots += 1,
                            StorageSlot::Pack { .. } => used_pack_slots += 1,
                            StorageSlot::Pending => {}
                        }
                        if world.get_visible_entity(item_guid).is_none() {
                            pending_item_count += 1;
                        }
                    }
                    ContainerView {
                        guid,
                        name: entity.map(|e| e.name().to_string()),
                        item_capacity,
                        pack_capacity,
                        used_item_slots,
                        used_pack_slots,
                        items,
                        pending_item_count,
                    }
                })
                .collect();

            InventoryView {
                pyreals: summary.pyreal_balance,
                burden: summary.burden,
                containers,
                open_world_container: world_container.root(),
                projectile_supply: world.projectile_supply(),
            }
        })
        .await
    }

    pub async fn equipment(&self) -> ApiResult<EquipmentView> {
        self.read_runtime(|ctx| {
            let world = ctx.world();
            let player_guid = world.player.guid;
            let mut items = Vec::new();
            for entity in world.iter_visible_entities() {
                if let Ok(Some(facts)) = world.client_entity_facts(entity.guid)
                    && let EntityStorageLocation::Equipped { wearer_guid, mask } = facts.location
                    && wearer_guid == player_guid
                {
                    let raw_mask = mask.unwrap_or(0);
                    let slots = equip_mask_slot_names(EquipMask::from_bits_truncate(raw_mask));
                    items.push(EquippedItemView {
                        guid: entity.guid,
                        name: Some(entity.name().to_string()),
                        equip_mask: raw_mask,
                        slots,
                    });
                }
            }
            items.sort_by_key(|item| item.guid);
            EquipmentView { items }
        })
        .await
    }

    pub async fn combat(&self) -> ApiResult<CombatView> {
        self.read_runtime(|ctx| {
            let status = ctx.combat();
            let world = ctx.world();
            CombatView {
                combat_mode: format_combat_mode(world.player_combat_mode()).into(),
                state: status.state,
                target: status.desired.map(|d| d.target),
                profile: status.desired.map(|d| from_core_attack_profile(d.profile)),
                recent_attackers: world.recent_player_attackers(std::time::Instant::now()),
            }
        })
        .await
    }

    pub async fn trade(&self) -> ApiResult<TradeView> {
        self.read_runtime(|ctx| project_trade(&ctx.trade())).await
    }

    pub async fn vendor(&self) -> ApiResult<Option<VendorView>> {
        self.read_runtime(|ctx| ctx.world().vendor.as_ref().map(project_vendor))
            .await
    }

    pub async fn housing(&self) -> ApiResult<HousingView> {
        self.read_runtime(|ctx| (&ctx.housing()).into()).await
    }

    pub async fn social(&self) -> ApiResult<SocialView> {
        self.read_runtime(|ctx| SocialView {
            fellowship: ctx.world().fellowship.as_ref().map(project_fellowship),
            allegiance: project_allegiance(&ctx.allegiance()),
            friends: ctx.world().friends.as_ref().map(project_friends),
            squelch: ctx.world().squelch.as_ref().map(project_squelch),
            contracts: ctx.contracts(),
        })
        .await
    }

    pub async fn selection(&self) -> ApiResult<SelectionView> {
        let ui = self.require_ui("ui.selection")?;
        Ok(SelectionView {
            guid: ui.get_selection().await?,
        })
    }

    pub async fn waypoint(&self) -> ApiResult<WaypointView> {
        let hud = self.require_hud()?;
        Ok(WaypointView {
            waypoint: hud.get_waypoint().await?,
        })
    }

    /// Returns active 3D HUD markers mirrored by h3d, annotating whether referenced entity GUIDs
    /// or indoor EnvCells are currently tracked/resident in authoritative world state.
    pub async fn hud_markers(&self) -> ApiResult<HudMarkersView> {
        let hud = self.require_hud()?;
        let mut view = hud.get_markers().await?;
        self.read_runtime(move |ctx| {
            let world = ctx.world();
            let scene = ctx.collision_scene();
            let is_point_resident = |cell_id: Guid| -> bool {
                if !WorldPosition::is_indoor_cell_id(cell_id) {
                    return true;
                }
                scene
                    .as_ref()
                    .is_some_and(|scene| scene.has_resident_indoor_cell(cell_id))
            };
            for marker in &mut view.markers {
                marker.resident = match &marker.geometry {
                    HudMarkerGeometry::Ring { position, .. } => {
                        is_point_resident(position.landblock_id)
                    }
                    HudMarkerGeometry::Polyline { points, .. } => {
                        points.iter().all(|pt| is_point_resident(pt.landblock_id))
                    }
                    HudMarkerGeometry::Entity { guid, .. } => world.entities.contains(*guid),
                };
            }
            view
        })
        .await
    }

    pub async fn hud_status(&self) -> ApiResult<HudStatusView> {
        let hud = self.require_hud()?;
        Ok(HudStatusView {
            status: hud.get_status().await?,
        })
    }

    /// Returns active declarative chat-filter rules mirrored by h3d.
    pub async fn hud_chat_rules(&self) -> ApiResult<HudChatRulesView> {
        let hud = self.require_hud()?;
        hud.get_chat_rules().await
    }

    /// Returns h3d's configured action bars and spell bar, enriching item/spell names and slot labels
    /// from live `WorldState` and static spell catalogs.
    pub async fn hud_bars(&self) -> ApiResult<HudBarsView> {
        let hud = self.require_hud()?;
        let mut bars = hud.get_bars().await?;
        let catalogs = self.inner.catalogs.clone();
        self.read_runtime(move |ctx| {
            let world = ctx.world();
            for bar in &mut bars.action_bars {
                for cell in &mut bar.cells {
                    match &mut cell.content {
                        HudActionBarCellContent::Item {
                            item_guid, name, ..
                        } => {
                            if name.is_none()
                                && let Some(entity) = world.entities.get(*item_guid)
                            {
                                *name = Some(entity.name().to_string());
                            }
                        }
                        HudActionBarCellContent::Loadout { bindings, .. } => {
                            for binding in bindings {
                                if binding.slots.is_empty() {
                                    binding.slots = equip_mask_slot_names(
                                        EquipMask::from_bits_truncate(binding.equip_mask),
                                    );
                                }
                                if binding.name.is_none()
                                    && let Some(item_guid) = binding.item
                                    && let Some(entity) = world.entities.get(item_guid)
                                {
                                    binding.name = Some(entity.name().to_string());
                                }
                            }
                        }
                        HudActionBarCellContent::ChatMacro { .. } => {}
                    }
                }
            }
            for tab in &mut bars.spell_bar.tabs {
                for slot in &mut tab.slots {
                    if slot.name.is_none() {
                        slot.name = catalogs
                            .as_ref()
                            .and_then(|c| c.spells.get(slot.spell_id))
                            .or_else(|| world.spell_catalog.get(slot.spell_id))
                            .map(|spell| spell.name.clone());
                    }
                }
            }
            bars
        })
        .await
    }

    pub async fn capture_screenshot(&self, req: HudScreenshotRequest) -> ApiResult<ScreenshotView> {
        self.require_hud()?.capture_screenshot(req).await
    }

    /// Returns the resident indoor cell-portal topology for `landblock` (or the player's current landblock).
    pub async fn world_cells(&self, landblock: Option<Guid>) -> ApiResult<WorldCellsView> {
        self.read_runtime(move |ctx| -> ApiResult<WorldCellsView> {
            let Some(scene) = ctx.collision_scene() else {
                return Err(ApiError::unsupported("world.spatial"));
            };
            let player_pos = local_player_pose(ctx.world());
            let target_id = landblock
                .or_else(|| player_pos.map(|p| p.landblock_id))
                .ok_or_else(|| {
                    ApiError::new(
                        ApiErrorCode::NotInWorld,
                        "no landblock specified and player position is unavailable",
                    )
                })?;
            if target_id.is_null() {
                return Err(ApiError::invalid("landblockId must be non-null"));
            }
            let (normalized_owner, _) = spatial_anchor_and_cell(target_id);
            let player_cell = player_pos.map(|p| p.landblock_id);
            let is_outdoor = player_cell.is_none_or(|c| !WorldPosition::is_indoor_cell_id(c));
            let current_cell_id = player_cell.filter(|c| {
                WorldPosition::is_indoor_cell_id(*c)
                    && (c.0 & 0xffff_0000) == (normalized_owner.0 & 0xffff_0000)
            });
            let classified_cells = scene
                .classified_cell_topology(normalized_owner)
                .ok_or_else(|| {
                    ApiError::not_found(format!(
                        "landblock {} is not currently resident in the collision scene",
                        normalized_owner.0
                    ))
                })?;
            let cells = classified_cells
                .into_iter()
                .map(|cell| CellTopologyView {
                    cell_id: cell.cell_id,
                    origin: cell.origin,
                    floor_point: cell.floor_point,
                    seen_outside: cell.seen_outside,
                    visible_cells: cell.visible_cells,
                    portals: cell
                        .portals
                        .into_iter()
                        .map(|portal| CellPortalView {
                            other_cell_id: portal.other_cell_id,
                            is_outdoor: portal.is_outdoor,
                            center: portal.center,
                            floor_center: portal.floor_center,
                            min_z: portal.min_z,
                            height: portal.height,
                            width: portal.width,
                            walkable: portal.walkable,
                            traversal: portal.traversal,
                            drop_height: portal.drop_height,
                            inward_normal: portal.inward_normal,
                            vertices: portal.vertices,
                        })
                        .collect(),
                })
                .collect();
            Ok(WorldCellsView {
                landblock_id: normalized_owner,
                current_cell_id,
                is_outdoor,
                cells,
            })
        })
        .await?
    }

    pub async fn content_spells(
        &self,
        filter: SpellListFilter,
    ) -> ApiResult<Vec<SpellDefinitionView>> {
        let Some(catalogs) = &self.inner.catalogs else {
            return Err(ApiError::unsupported("content.spells"));
        };
        let search = filter.search.map(|value| value.to_ascii_lowercase());
        let school = filter.school.map(|value| value.to_ascii_lowercase());
        let mut ids = filter.ids.map_or_else(
            || catalogs.spells.spells.keys().copied().collect(),
            |ids| {
                ids.into_iter()
                    .map(|id| id & 0x7FFF_FFFF)
                    .collect::<Vec<_>>()
            },
        );
        ids.sort_unstable();
        ids.dedup();
        ids.retain(|&id| {
            catalogs.spells.get(id).is_some_and(|spell| {
                search
                    .as_ref()
                    .is_none_or(|needle| spell.name.to_ascii_lowercase().contains(needle))
                    && school.as_ref().is_none_or(|needle| {
                        format!("{:?}", spell.school)
                            .to_ascii_lowercase()
                            .contains(needle)
                    })
            })
        });

        let include_formula = filter.include == Some(SpellInclude::EffectiveComponents);
        let need_formulas = include_formula || filter.has_components;
        let component_catalog = filter
            .has_components
            .then(|| Arc::clone(&catalogs.spell_components));
        let (ids, mut formulas) = if filter.known || need_formulas {
            self.read_runtime(move |ctx| {
                if filter.known {
                    let known: HashSet<_> =
                        ctx.known_spells().unwrap_or_default().into_iter().collect();
                    ids.retain(|id| known.contains(id));
                }
                let filter_by_components =
                    filter.has_components && ctx.world().spell_components_required();
                let mut formulas =
                    (include_formula || filter_by_components).then(|| ctx.spell_formulas(&ids));
                if filter_by_components {
                    let Some(catalog) = component_catalog.as_deref() else {
                        ids.clear();
                        return (ids, formulas);
                    };
                    let Some(batch) = formulas.as_ref() else {
                        ids.clear();
                        return (ids, formulas);
                    };
                    let wcid_of = |component_id: u32| {
                        catalog.get(&component_id).and_then(|c| c.wcid)
                    };
                    let mut all_wcids = BTreeSet::new();
                    for result in batch.formulas.values() {
                        if let SpellFormulaResult::Ready { components } = result
                            && let Some(wcids) =
                                holtburger_world::spell::formula::required_component_wcids(
                                    *components,
                                    wcid_of,
                                )
                        {
                            all_wcids.extend(wcids);
                        }
                    }
                    let stock = ctx.world().component_stock(&all_wcids).ok();
                    ids.retain(|id| {
                        let Some(SpellFormulaResult::Ready { components }) =
                            batch.formulas.get(id)
                        else {
                            return false;
                        };
                        if components.iter().all(|&c| c == 0) {
                            return true;
                        }
                        let Some(stock) = stock.as_ref() else {
                            return false;
                        };
                        holtburger_world::spell::formula::evaluate_component_availability_with_stock(
                            *components,
                            stock,
                            wcid_of,
                        )
                        .has_all()
                            == Some(true)
                    });
                }
                if !include_formula {
                    formulas = None;
                }
                (ids, formulas)
            })
            .await?
        } else {
            (ids, None)
        };

        Ok(ids
            .into_iter()
            .filter_map(|id| {
                let mut spell = spell_view(id, catalogs.spells.get(id)?);
                if let Some(batch) = &mut formulas {
                    let formula =
                        batch
                            .formulas
                            .remove(&id)
                            .unwrap_or_else(|| SpellFormulaResult::Failed {
                                detail: "Spell definition is missing from the runtime catalog."
                                    .into(),
                            });
                    spell.effective_components = Some(CharacterSpellFormulaView {
                        character: batch.context.player,
                        formula: project_spell_formula(formula, Some(&catalogs.spell_components)),
                    });
                }
                Some(spell)
            })
            .collect())
    }

    pub async fn content_spell(
        &self,
        id: u32,
        include: Option<SpellInclude>,
    ) -> ApiResult<SpellDefinitionView> {
        self.content_spells(SpellListFilter {
            ids: Some(vec![id]),
            include,
            ..SpellListFilter::default()
        })
        .await?
        .pop()
        .ok_or_else(|| ApiError::not_found(format!("spell {id} not found")))
    }

    /// Look up the static formula component IDs and their optional restock template IDs.
    pub fn content_spell_components(
        &self,
        search: Option<&str>,
    ) -> ApiResult<Vec<SpellComponentView>> {
        let Some(catalogs) = &self.inner.catalogs else {
            return Err(ApiError::unsupported(SPELL_COMPONENTS_CAPABILITY));
        };
        let search = search.map(str::to_ascii_lowercase);
        Ok(catalogs
            .spell_components
            .iter()
            .filter(|(_, component)| {
                search
                    .as_ref()
                    .is_none_or(|needle| component.name.to_ascii_lowercase().contains(needle))
            })
            .map(|(&component_id, component)| SpellComponentView {
                component_id,
                wcid: component.wcid,
                name: component.name.clone(),
                category: component.category,
            })
            .collect())
    }

    pub fn content_skills(&self) -> ApiResult<Vec<SkillDefinitionView>> {
        let Some(catalogs) = &self.inner.catalogs else {
            return Err(ApiError::unsupported("content.skills"));
        };
        let mut out: Vec<_> = catalogs
            .skills
            .skill_base_hash
            .iter()
            .map(|(&id, base)| {
                let (trained_cost, specialized_cost) =
                    holtburger_world::stats::effective_skill_credit_costs(
                        holtburger_common::stats::SkillType::from_repr(id),
                        base,
                    );
                SkillDefinitionView {
                    id,
                    name: base.name.clone(),
                    description: base.description.clone(),
                    trained_cost: trained_cost as i32,
                    specialized_cost: specialized_cost as i32,
                }
            })
            .collect();
        out.sort_by_key(|s| s.id);
        Ok(out)
    }
}

/// Returns `true` when `entity_pos` belongs to the same reachable coordinate space as `self_pos`,
/// excluding stale entities retained in `WorldState`'s 25-second wire cache from a previous
/// dungeon or distant town immediately after a portal transition.
fn entity_in_player_world_scope(
    self_pos: WorldPosition,
    entity_pos: WorldPosition,
    self_seen_outside: bool,
) -> bool {
    if self_pos.landblock_id.is_null() {
        return true;
    }
    if entity_pos.landblock_id.is_null() {
        return false;
    }
    if self_pos.is_indoors() && !self_seen_outside {
        return entity_pos.is_indoors()
            && entity_pos.landblock_coords() == self_pos.landblock_coords();
    }
    self_pos
        .landblock_chebyshev_distance_to(&entity_pos)
        .is_some_and(|d| d <= 1)
}
