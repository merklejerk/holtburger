//! Transport-free Live API engine shared by REST, WebSocket, and in-process V8 scripting.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use holtburger_common::properties::{
    EquipMask, PropertyFloat, WorldObjectExt as _, WorldObjectPropertyAccessors as _,
};
use holtburger_common::{Guid, Vector3};
use holtburger_content::spells::SpellComponentCatalog;
use holtburger_core::client::appraisal::AppraisalOutputDemand;
use holtburger_core::client::container_auto_merge::AutoMergePolicy;
use holtburger_core::client::corpse::DeathLocationQuery;
use holtburger_core::client::equipment_set::EquipmentBinding;
use holtburger_core::client::inventory::component_targets::{
    ComponentTargetError, ComponentTargets,
};
use holtburger_core::client::inventory_storage::EquipmentStoragePolicy;
use holtburger_core::client::item_use::ItemUseRequest;
use holtburger_core::client::movement_types::{CharacterDrive, PlayerDriveIntent};
use holtburger_core::client::recall::RecallDestination;
use holtburger_core::client::salvage::SalvageToolSelection;
use holtburger_core::client::spell_inspection::{SpellFormulaResult, SpellInspectionOutcome};
use holtburger_core::client::types::ClientAttackProfile;
use holtburger_core::client::vendor_transaction::VendorTradeRequest;
use holtburger_core::{
    BusyOperationKind, ClientCommand, ClientLifecycleState, ClientRuntimeHandle, CommandAdmission,
    CommandRejection, ControlSource, JumpExtent, TargetedJumpFinished, TargetedJumpOutcome,
    TargetedJumpRequest, TargetedJumpTarget, solve_targeted_jump,
};
use holtburger_protocol::messages::combat::{AttackHeight, CombatMode};
use holtburger_world::crafting::salvage::find_salvage_tool;
use holtburger_world::entity::Entity;
use holtburger_world::entity_facts::{
    ClientEntityFacts, EntityDescription, EntityStorageLocation, StorageCoverage,
};
use holtburger_world::item_use::{ItemUseIntent, evaluate_item_use};
use holtburger_world::motion::RestPosture;
use holtburger_world::spell::SpellExtrasInfo;
use holtburger_world::state::allegiance::AllegianceMember;
use holtburger_world::state::squelch::SquelchScope;
use holtburger_world::state::storage::{PackEntryKind, StorageSlot};
use holtburger_world::stats::VitalType;
use holtburger_world::vendor::VendorDraft;
use serde_json::Value;
use tokio::sync::broadcast;

use crate::event_log::{
    EventLog, decode_damage_types, ingest_client_view_event, project_confirmation,
    project_lifecycle, project_salvage_evaluation, project_trade, project_vendor,
    project_vendor_preview_result,
};
use crate::hooks::{
    ApiError, ApiErrorCode, ApiResult, ClientHudHook, ClientUiHook, HudPlayCueRequest,
    HudScreenshotRequest, HudScreenshotResponse, HudStatusPanel, HudWaypointView,
    StaticReferenceCatalogs, normalize_status_panel, validate_marker_namespace,
    validate_markers_request,
};
use crate::sheet_views::{CharacterSheetView, EnchantmentsView, project_character_sheet};
use crate::types::{
    AllegianceCommandSpec, AllegianceMemberView, AllegianceProfileView, AllegianceView, ApiCommand,
    ApiEvent, ApiEventEnvelope, ApiEventTopic, ApiInfo, ApiPreviewRequest, ApiPreviewResponse,
    ApiQuery, AppraisalOutcome, AttackHeightSpec, AttackProfileSpec, BusyOperationOutcome,
    CellPortalView, CellTopologyView, CharacterOptionsView, CharacterSpellFormulaView,
    ChatCommandSpec, CombatModeOutcome, CombatModeSpec, CombatView, CommandOutcome,
    CommandResponse, ContactStateView, ContainerView, CorpseConsentCommandSpec,
    DEFAULT_SPHERE_SWEEP_RADIUS, DeathLocationsView, EntityDetail, EntityFactsView, EntityFilter,
    EntityPropertiesView, EntitySummary, EquipmentView, EquippedItemView, EventsPage,
    FellowshipCommandSpec, FellowshipMemberView, FellowshipView, FriendView, FriendsCommandSpec,
    HudStatusView, InventoryItemDeltaView, InventoryItemView, InventoryOutcome, InventoryView,
    ItemUseCapabilityView, ItemUseOutcome, ItemUseTargetPreview, JumpToPreview, LIVE_API_VERSION,
    LifecycleOutcome, LifecyclePhase, LifecyclePhaseView, LockToolView, MAX_DRIVE_PULSE_MS,
    MAX_RAYCAST_BATCH, MAX_WAIT_TIMEOUT_MS, OutdoorCoordsPreview, OutdoorCoordsView,
    PortalTraversalKind, ProjectileSupplyView, RaycastHitView, RaycastPreview, RaycastSpec,
    RemovedInventoryItemView, RestPostureSpec, SelectionView, SelfView, SkillDefinitionView,
    SocialView, SpellCastReadinessView, SpellCastingRouteView, SpellComponentView,
    SpellDefinitionView, SpellFormulaPreview, SpellInclude, SpellIngredientView,
    SpellInspectionPreview, SpellListFilter, SpellbookView, SphereSweepPreview,
    SquelchCharacterView, SquelchCommandSpec, SquelchGlobalView, SquelchView, TradeView,
    VendorView, WaitPolicy, WaitUntil, WaypointView, WeaponProfileView, WorldCellsView,
    to_camel_json,
};

/// Live metadata snapshot pushed whenever lifecycle, world, or character changes (e.g., for discovery).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryMetadataSnapshot {
    pub lifecycle: LifecyclePhase,
    pub world: Option<String>,
    pub account: String,
    pub character: Option<String>,
}

const SPELL_COMPONENTS_CAPABILITY: &str = "content.spell-components";

/// Configuration for building a `LiveApiEngine`.
pub struct LiveApiEngineConfig {
    pub client_kind: &'static str,
    pub catalogs: Option<StaticReferenceCatalogs>,
    pub ui: Option<Arc<dyn ClientUiHook>>,
    pub hud: Option<Arc<dyn ClientHudHook>>,
}

/// Transport-neutral Live API core shared by REST, WebSocket, and TUI V8 scripting.
#[derive(Clone)]
pub struct LiveApiEngine {
    inner: Arc<LiveApiEngineInner>,
}

struct LiveApiEngineInner {
    client_kind: &'static str,
    started_at: std::time::Instant,
    handle: ClientRuntimeHandle,
    event_log: EventLog,
    catalogs: Option<StaticReferenceCatalogs>,
    ui: Option<Arc<dyn ClientUiHook>>,
    hud: Option<Arc<dyn ClientHudHook>>,
    next_request_seq: AtomicU32,
    pump_task: tokio::task::JoinHandle<()>,
}

impl Drop for LiveApiEngineInner {
    fn drop(&mut self) {
        self.pump_task.abort();
    }
}

/// Snapshots current lifecycle/world/character metadata for PID discovery files.
pub(crate) fn snapshot_discovery_metadata(
    ctx: &holtburger_core::client::control::ClientReadContext<'_>,
) -> DiscoveryMetadataSnapshot {
    DiscoveryMetadataSnapshot {
        lifecycle: project_lifecycle(&ctx.lifecycle()).phase(),
        world: ctx.world_name().map(str::to_string),
        account: ctx.account_name().to_string(),
        character: ctx.world().player_entity().map(|e| e.name().to_string()),
    }
}

impl LiveApiEngine {
    /// Creates a new `LiveApiEngine` and starts its background `ClientViewEvent` ingestion task.
    pub fn start(handle: ClientRuntimeHandle, config: LiveApiEngineConfig) -> Self {
        let event_log = EventLog::new();
        let mut rx = handle.subscribe();
        let pump_log = event_log.clone();

        let task = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => ingest_client_view_event(&pump_log, &event),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        Self {
            inner: Arc::new(LiveApiEngineInner {
                client_kind: config.client_kind,
                started_at: std::time::Instant::now(),
                handle,
                event_log,
                catalogs: config.catalogs,
                ui: config.ui,
                hud: config.hud,
                next_request_seq: AtomicU32::new(1),
                pump_task: task,
            }),
        }
    }

    pub fn client_kind(&self) -> &'static str {
        self.inner.client_kind
    }

    pub fn runtime_handle(&self) -> &ClientRuntimeHandle {
        &self.inner.handle
    }

    pub fn event_log(&self) -> &EventLog {
        &self.inner.event_log
    }

    /// Emits a `selection` event into the semantic log when the frontend's selected entity changes.
    pub fn notify_selection_changed(&self, guid: Option<Guid>) {
        self.inner.event_log.push(
            ApiEventTopic::Selection,
            ApiEvent::SelectionChanged { guid },
        );
    }

    /// Emits a `hud` event into the semantic log when the frontend's outdoor navigation waypoint changes.
    pub fn notify_waypoint_changed(&self, waypoint: Option<HudWaypointView>) {
        self.inner
            .event_log
            .push(ApiEventTopic::Hud, ApiEvent::WaypointChanged { waypoint });
    }

    /// Emits a `hud` event into the semantic log when the persistent API status HUD panel changes.
    pub fn notify_status_changed(&self, status: Option<HudStatusPanel>) {
        self.inner
            .event_log
            .push(ApiEventTopic::Hud, ApiEvent::StatusChanged { status });
    }

    /// Emits a local `user-message` event on `automation` for `/api say` and `/bot`.
    pub fn emit_user_message(&self, text: String) -> ApiEventEnvelope {
        self.inner
            .event_log
            .push(ApiEventTopic::Automation, ApiEvent::UserMessage { text })
    }

    /// Computes capabilities directly from mounted hooks and catalogs (impossible to drift).
    pub fn capabilities(&self) -> Vec<String> {
        let mut caps = vec![
            "core.session".into(),
            "core.self".into(),
            "core.world".into(),
            "core.inventory".into(),
            "core.combat".into(),
            "core.magic".into(),
            "core.crafting".into(),
            "core.trade".into(),
            "core.social".into(),
            "core.movement".into(),
        ];
        if self.inner.catalogs.is_some() {
            caps.push("content.spells".into());
            caps.push("content.skills".into());
            caps.push(SPELL_COMPONENTS_CAPABILITY.into());
        }
        if self.inner.ui.is_some() {
            caps.push("ui.selection".into());
            caps.push("ui.print".into());
        }
        if self.inner.hud.is_some() {
            caps.push("h3d.hud".into());
        }
        caps
    }

    fn next_seq(&self) -> u32 {
        self.inner.next_request_seq.fetch_add(1, Ordering::Relaxed)
    }

    pub async fn poll_events(
        &self,
        since: u64,
        topics: Option<&HashSet<ApiEventTopic>>,
        limit: usize,
        wait_ms: u32,
    ) -> EventsPage {
        self.inner
            .event_log
            .poll(since, topics, limit, wait_ms)
            .await
    }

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
            ApiQuery::Social => to_json(self.social().await?),
            ApiQuery::Selection => to_json(self.selection().await?),
            ApiQuery::Waypoint => to_json(self.waypoint().await?),
            ApiQuery::WorldCells { landblock } => to_json(self.world_cells(landblock).await?),
            ApiQuery::ContentSpells { filter } => to_json(self.content_spells(filter).await?),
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

        self.inner
            .handle
            .read(move |ctx| {
                if ctx.collision_scene().is_some() {
                    capabilities.push("world.spatial".into());
                }
                let player_guid = ctx.world().player.guid;
                let character_guid = (!player_guid.is_null()).then_some(player_guid);
                let character_name = ctx
                    .world()
                    .player_entity()
                    .map(|entity| entity.name().to_string());
                let lifecycle_detail = project_lifecycle(&ctx.lifecycle());
                ApiInfo {
                    api_version: LIVE_API_VERSION.into(),
                    client,
                    capabilities,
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
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn characters(&self) -> ApiResult<Vec<holtburger_core::ClientCharacterSummary>> {
        self.inner
            .handle
            .read(|ctx| match ctx.lifecycle() {
                ClientLifecycleState::CharacterSelection { characters, .. } => characters,
                _ => Vec::new(),
            })
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn self_state(&self) -> ApiResult<SelfView> {
        self.inner
            .handle
            .read(|ctx| {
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
                    navigation: ctx.navigation(),
                    jump: ctx.active_targeted_jump(),
                    airborne: ctx.player_is_airborne(),
                    contact,
                    server_time: ctx.server_time(),
                }
            })
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn character_sheet(&self) -> ApiResult<Option<CharacterSheetView>> {
        self.inner
            .handle
            .read(|ctx| ctx.character_sheet().map(project_character_sheet))
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn enchantments(&self) -> ApiResult<Option<EnchantmentsView>> {
        self.inner
            .handle
            .read(|ctx| ctx.enchantments())
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn spellbook(&self) -> ApiResult<SpellbookView> {
        self.inner
            .handle
            .read(|ctx| SpellbookView {
                known_spells: ctx.known_spells(),
                cast_target: ctx.spell_cast_target(),
            })
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn recalls(&self) -> ApiResult<Vec<RecallDestination>> {
        self.inner
            .handle
            .read(|ctx| ctx.recall_destinations())
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn component_targets(&self) -> ApiResult<ComponentTargets> {
        self.inner
            .handle
            .read(|ctx| ctx.component_targets())
            .await
            .map_err(|error| ApiError::runtime(error.to_string()))?
            .ok_or_else(|| map_rejection(CommandRejection::NotInWorld))
    }

    pub async fn character_options(&self) -> ApiResult<CharacterOptionsView> {
        self.inner
            .handle
            .read(|ctx| {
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
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn death_locations(&self) -> ApiResult<DeathLocationsView> {
        self.inner
            .handle
            .read(|ctx| {
                let last_outdoor = ctx.query_death_locations(DeathLocationQuery::LastOutdoor);
                let recent = ctx.query_death_locations(DeathLocationQuery::Recent);
                DeathLocationsView {
                    last_outdoor: to_camel_json(last_outdoor),
                    recent: to_camel_json(recent),
                }
            })
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn entities(&self, filter: EntityFilter) -> ApiResult<Vec<EntitySummary>> {
        self.inner
            .handle
            .read(move |ctx| {
                let world = ctx.world();
                let self_pos = world.local_player_runtime_pose();
                let allowed_categories: Option<HashSet<String>> =
                    filter.category.as_ref().map(|s| {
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
                    let mut summary =
                        build_entity_summary(entity, facts.as_ref(), self_pos, body_position);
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
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn entity_detail(
        &self,
        guid: Guid,
        include_properties: bool,
    ) -> ApiResult<EntityDetail> {
        let host_origin = self.inner.started_at;
        let detail = self
            .inner
            .handle
            .read(move |ctx| {
                let world = ctx.world();
                let entity = world.get_visible_entity(guid)?;
                let facts = world
                    .client_entity_facts_with_host_origin(guid, host_origin)
                    .ok()
                    .flatten();
                let body_position = entity_body_pose(world, guid);
                let summary = build_entity_summary(
                    entity,
                    facts.as_ref(),
                    world.local_player_runtime_pose(),
                    body_position,
                );
                Some(EntityDetail {
                    summary,
                    facts: facts.as_ref().map(|f| project_entity_facts(entity, f)),
                    armor_profile: entity.armor_profile.as_ref().and_then(to_camel_json),
                    creature_profile: entity.creature_profile.as_ref().and_then(to_camel_json),
                    weapon_profile: entity.weapon_profile.as_ref().map(project_weapon_profile),
                    spell_book: entity.spell_book.clone(),
                    properties: include_properties.then(|| extract_entity_properties(entity)),
                })
            })
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))?;
        detail.ok_or_else(|| ApiError::not_found(format!("entity {} not found", guid.0)))
    }

    pub async fn inventory(&self) -> ApiResult<InventoryView> {
        self.inner
            .handle
            .read(|ctx| {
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
                        if let EntityStorageLocation::Contained { parent_guid, .. } = facts.location
                        {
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
                        ContainerView {
                            guid,
                            name: entity.map(|e| e.name().to_string()),
                            item_capacity,
                            pack_capacity,
                            items,
                        }
                    })
                    .collect();

                InventoryView {
                    pyreals: summary.pyreal_balance,
                    burden: summary.burden,
                    containers,
                    open_world_container: world_container.root(),
                    projectile_supply: project_projectile_supply(world.projectile_supply()),
                }
            })
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn equipment(&self) -> ApiResult<EquipmentView> {
        self.inner
            .handle
            .read(|ctx| {
                let world = ctx.world();
                let player_guid = world.player.guid;
                let mut items = Vec::new();
                for entity in world.iter_visible_entities() {
                    if let Ok(Some(facts)) = world.client_entity_facts(entity.guid)
                        && let EntityStorageLocation::Equipped { wearer_guid, mask } =
                            facts.location
                        && wearer_guid == player_guid
                    {
                        let raw_mask = mask.unwrap_or(0);
                        let slots = EquipMask::from_bits_truncate(raw_mask)
                            .iter_names()
                            .map(|(name, _)| name.to_ascii_lowercase().replace('_', "-"))
                            .collect();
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
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn combat(&self) -> ApiResult<CombatView> {
        self.inner
            .handle
            .read(|ctx| {
                let status = ctx.combat();
                CombatView {
                    combat_mode: format_combat_mode(ctx.world().player_combat_mode()).into(),
                    state: status.state,
                    target: status.desired.map(|d| d.target),
                    profile: status.desired.map(|d| from_core_attack_profile(d.profile)),
                }
            })
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn trade(&self) -> ApiResult<TradeView> {
        self.inner
            .handle
            .read(|ctx| project_trade(&ctx.trade()))
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn vendor(&self) -> ApiResult<Option<VendorView>> {
        self.inner
            .handle
            .read(|ctx| ctx.world().vendor.as_ref().map(project_vendor))
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn social(&self) -> ApiResult<SocialView> {
        self.inner
            .handle
            .read(|ctx| SocialView {
                fellowship: ctx.world().fellowship.as_ref().map(project_fellowship),
                allegiance: project_allegiance(&ctx.allegiance()),
                friends: ctx.world().friends.as_ref().map(project_friends),
                squelch: ctx.world().squelch.as_ref().map(project_squelch),
                contracts: ctx.contracts(),
            })
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub async fn selection(&self) -> ApiResult<SelectionView> {
        let Some(ui) = &self.inner.ui else {
            return Err(ApiError::unsupported("ui.selection"));
        };
        Ok(SelectionView {
            guid: ui.get_selection().await?,
        })
    }

    pub async fn waypoint(&self) -> ApiResult<WaypointView> {
        let Some(hud) = &self.inner.hud else {
            return Err(ApiError::unsupported("h3d.hud"));
        };
        Ok(WaypointView {
            waypoint: hud.get_waypoint().await?,
        })
    }

    pub async fn hud_status(&self) -> ApiResult<HudStatusView> {
        let Some(hud) = &self.inner.hud else {
            return Err(ApiError::unsupported("h3d.hud"));
        };
        Ok(HudStatusView {
            status: hud.get_status().await?,
        })
    }

    pub async fn capture_screenshot(
        &self,
        req: HudScreenshotRequest,
    ) -> ApiResult<HudScreenshotResponse> {
        let Some(hud) = &self.inner.hud else {
            return Err(ApiError::unsupported("h3d.hud"));
        };
        hud.capture_screenshot(req).await
    }

    /// Returns the resident indoor cell-portal topology for `landblock` (or the player's current landblock).
    pub async fn world_cells(&self, landblock: Option<Guid>) -> ApiResult<WorldCellsView> {
        self.inner
            .handle
            .read(move |ctx| -> ApiResult<WorldCellsView> {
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
                let is_outdoor = player_cell.is_none_or(|c| (c.0 & 0xffff) < 0x0100);
                let current_cell_id = player_cell.filter(|c| {
                    (c.0 & 0xffff) >= 0x0100
                        && (c.0 & 0xffff_0000) == (normalized_owner.0 & 0xffff_0000)
                });
                let raw_cells =
                    scene
                        .resident_cell_topology(normalized_owner)
                        .ok_or_else(|| {
                            ApiError::not_found(format!(
                                "landblock {} is not currently resident in the collision scene",
                                normalized_owner.0
                            ))
                        })?;
                let cells = project_cell_topology(raw_cells, Some(scene.as_ref()));
                Ok(WorldCellsView {
                    landblock_id: normalized_owner,
                    current_cell_id,
                    is_outdoor,
                    cells,
                })
            })
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))?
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
        let (ids, mut formulas) = if filter.known || include_formula {
            self.inner
                .handle
                .read(move |ctx| {
                    if filter.known {
                        let known: HashSet<_> =
                            ctx.known_spells().unwrap_or_default().into_iter().collect();
                        ids.retain(|id| known.contains(id));
                    }
                    let formulas = include_formula.then(|| ctx.spell_formulas(&ids));
                    (ids, formulas)
                })
                .await
                .map_err(|error| ApiError::runtime(error.to_string()))?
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
            .map(|(&id, base)| SkillDefinitionView {
                id,
                name: base.name.clone(),
                description: base.description.clone(),
                trained_cost: base.trained_cost,
                specialized_cost: base.specialized_cost,
            })
            .collect();
        out.sort_by_key(|s| s.id);
        Ok(out)
    }

    /// Evaluates pure read-only world previews synchronously via `handle.read(...)`.
    pub async fn preview(&self, request: ApiPreviewRequest) -> ApiResult<ApiPreviewResponse> {
        match request {
            ApiPreviewRequest::ItemUseTarget { source, target } => {
                let preview = self
                    .inner
                    .handle
                    .read(move |ctx| {
                        if !matches!(ctx.lifecycle(), ClientLifecycleState::InWorld) {
                            return ItemUseTargetPreview {
                                eligible: false,
                                reason: Some("Character is not in the world.".into()),
                                lockpick_success_percent: None,
                            };
                        }
                        match evaluate_item_use(
                            ctx.world(),
                            &ItemUseIntent::Targeted { source, target },
                        ) {
                            Ok(_) => ItemUseTargetPreview {
                                eligible: true,
                                reason: None,
                                lockpick_success_percent: ctx
                                    .world()
                                    .estimate_lockpick_success_percent(source, target),
                            },
                            Err(reason) => ItemUseTargetPreview {
                                eligible: false,
                                reason: Some(reason),
                                lockpick_success_percent: None,
                            },
                        }
                    })
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?;
                Ok(ApiPreviewResponse::ItemUseTarget(preview))
            }
            ApiPreviewRequest::Salvage { tool, items } => {
                let selection = match tool {
                    Some(guid) => SalvageToolSelection::Exact { guid },
                    None => SalvageToolSelection::Discover { preferred: None },
                };
                let eval = self
                    .inner
                    .handle
                    .read(move |ctx| ctx.preview_salvage(selection, &items))
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?;
                Ok(ApiPreviewResponse::Salvage {
                    outcome: project_salvage_evaluation(&eval),
                })
            }
            ApiPreviewRequest::Vendor { trade, fill } => {
                let draft = VendorDraft::from(trade);
                let vendor = draft.vendor;
                let fill = fill
                    .map(|options| {
                        let catalog = self
                            .inner
                            .catalogs
                            .as_ref()
                            .map(|catalogs| Arc::clone(&catalogs.spell_components))
                            .ok_or_else(|| ApiError::unsupported(SPELL_COMPONENTS_CAPABILITY))?;
                        Ok::<_, ApiError>((catalog, options))
                    })
                    .transpose()?;
                let outcome = self
                    .inner
                    .handle
                    .read(move |ctx| {
                        ctx.preview_vendor_trade(
                            draft,
                            fill.as_ref()
                                .map(|(catalog, options)| (catalog.as_ref(), options)),
                        )
                    })
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?;
                Ok(ApiPreviewResponse::Vendor(project_vendor_preview_result(
                    vendor, outcome,
                )))
            }
            ApiPreviewRequest::SpellInspection { spell_id } => {
                let catalog_base_mana = self
                    .inner
                    .catalogs
                    .as_ref()
                    .and_then(|c| c.spells.get(spell_id))
                    .map(|s| s.base_mana);
                let (outcome, readiness) = self
                    .inner
                    .handle
                    .read(move |ctx| {
                        use holtburger_world::context::WorldContext as _;
                        let outcome = ctx.inspect_spell(spell_id);
                        let world = ctx.world();
                        let player_guid = world.player.guid;
                        let known = ctx.known_spells().map(|ids| ids.contains(&spell_id));
                        let has_caster_equipped = !player_guid.is_null()
                            && world.iter_visible_entities().any(|entity| {
                                world.equipment_mask(entity.guid).is_some_and(|mask| {
                                    mask.intersects(EquipMask::CASTER)
                                        && entity.wielder_id() == Some(player_guid)
                                })
                            });
                        let in_magic_mode = world.player_combat_mode() == CombatMode::Magic;
                        let base_mana = catalog_base_mana
                            .or_else(|| world.spell_catalog.get(spell_id).map(|s| s.base_mana));
                        let current_mana =
                            world.player.vitals.get(&VitalType::Mana).map(|v| v.current);
                        let sufficient_mana =
                            base_mana.zip(current_mana).map(|(cost, mana)| mana >= cost);
                        (
                            outcome,
                            SpellCastReadinessView {
                                known,
                                has_caster_equipped,
                                in_magic_mode,
                                sufficient_mana,
                            },
                        )
                    })
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?;
                Ok(ApiPreviewResponse::SpellInspection {
                    outcome: project_spell_inspection(
                        outcome,
                        readiness,
                        self.inner
                            .catalogs
                            .as_ref()
                            .map(|catalogs| catalogs.spell_components.as_ref()),
                    ),
                })
            }
            ApiPreviewRequest::Raycast {
                rays,
                include_dynamic_doors,
            } => {
                if rays.is_empty() || rays.len() > MAX_RAYCAST_BATCH {
                    return Err(ApiError::invalid(format!(
                        "raycast batch size must be in 1..={MAX_RAYCAST_BATCH}"
                    )));
                }
                self.inner
                    .handle
                    .read(move |ctx| -> ApiResult<ApiPreviewResponse> {
                        let Some(scene) = ctx.collision_scene() else {
                            return Err(ApiError::unsupported("world.spatial"));
                        };
                        let default_origin = local_player_pose(ctx.world()).map(|mut p| {
                            p.coords.z += 1.5;
                            p
                        });
                        let solid_doors: Vec<(Guid, holtburger_common::position::WorldPosition, f32)> =
                            if include_dynamic_doors {
                                let world = ctx.world();
                                world
                                    .entities
                                    .iter()
                                    .filter_map(|entity| {
                                        let pos = entity.position;
                                        if pos.landblock_id.is_null() {
                                            return None;
                                        }
                                        let is_world_placed = world
                                            .client_entity_facts(entity.guid)
                                            .ok()
                                            .flatten()
                                            .is_none_or(|facts| {
                                                matches!(
                                                    facts.location,
                                                    holtburger_world::entity_facts::EntityStorageLocation::None
                                                )
                                            });
                                        let dynamic_collision =
                                            entity.physics.effective().dynamic_collision;
                                        let blocks_movement = is_world_placed
                                            && !dynamic_collision.missile
                                            && dynamic_collision.target
                                                == holtburger_world::EntityCollisionParticipation::Solid;
                                        let is_door = holtburger_world::entity_classification::classify_entity(
                                            entity,
                                        ) == holtburger_world::entity_classification::EntityClass::Door;
                                        if !blocks_movement || !is_door {
                                            return None;
                                        }
                                        let scale = entity
                                            .get_float_prop(PropertyFloat::DefaultScale)
                                            .unwrap_or(1.0)
                                            .clamp(0.5, 4.0)
                                            as f32;
                                        Some((entity.guid, pos, scale))
                                    })
                                    .collect()
                            } else {
                                Vec::new()
                            };
                        let mut results = Vec::with_capacity(rays.len());
                        for RaycastSpec { from, to } in rays {
                            let origin = from.or(default_origin).ok_or_else(|| {
                                ApiError::invalid(
                                    "raycast `from` omitted and local player position is unavailable",
                                )
                            })?;
                            if origin.landblock_id.is_null() || to.landblock_id.is_null() {
                                return Err(ApiError::invalid(
                                    "raycast `from` and `to` require non-null landblockId",
                                ));
                            }
                            let origin_global = origin.global_coords();
                            let displacement = to.global_coords() - origin_global;
                            let distance = displacement.length();
                            if !distance.is_finite() {
                                return Err(ApiError::invalid("raycast coordinates must be finite"));
                            }
                            let (anchor, previous_cell) = spatial_anchor_and_cell(origin.landblock_id);
                            if distance <= 1e-5 {
                                results.push(RaycastHitView {
                                    hit: false,
                                    anchor,
                                    distance: None,
                                    point: None,
                                    normal: None,
                                    cell_id: None,
                                    entity_guid: None,
                                    uncovered: false,
                                });
                                continue;
                            }
                            let direction = displacement * (1.0 / distance);
                            let req = holtburger_world::StaticSurfaceRayRequest {
                                anchor,
                                start: origin.coords,
                                direction,
                                maximum_distance: distance,
                                previous_cell,
                                filter: holtburger_world::PhysicalCollisionFilter::ALL,
                            };
                            let query = scene
                                .cast_static_surface_ray_with_policy(
                                    req,
                                    holtburger_world::CollisionQueryPolicy::AllowUncoveredQuery,
                                )
                                .map_err(|e| ApiError::invalid(e.to_string()))?;
                            let mut entry = match query.value {
                                Some(hit) => RaycastHitView {
                                    hit: true,
                                    anchor,
                                    distance: Some(hit.distance),
                                    point: Some(hit.point),
                                    normal: Some(hit.normal),
                                    cell_id: hit.placement.committed_cell(),
                                    entity_guid: None,
                                    uncovered: query.unavailable_owner.is_some(),
                                },
                                None => RaycastHitView {
                                    hit: false,
                                    anchor,
                                    distance: None,
                                    point: None,
                                    normal: None,
                                    cell_id: None,
                                    entity_guid: None,
                                    uncovered: query.unavailable_owner.is_some(),
                                },
                            };
                            if include_dynamic_doors && !solid_doors.is_empty() {
                                let max_door_dist = entry.distance.unwrap_or(distance);
                                let mut closest_door: Option<(f32, Vector3, Guid, Guid)> = None;
                                for &(door_guid, door_pos, scale) in &solid_doors {
                                    if let Some((hit_t, normal)) = ray_intersects_vertical_cylinder(
                                        origin_global,
                                        direction,
                                        max_door_dist,
                                        door_pos.global_coords(),
                                        DYNAMIC_DOOR_RAY_RADIUS * scale,
                                        DYNAMIC_DOOR_RAY_HEIGHT * scale,
                                    ) && closest_door.is_none_or(|(best_t, ..)| hit_t < best_t)
                                    {
                                        closest_door =
                                            Some((hit_t, normal, door_guid, door_pos.landblock_id));
                                    }
                                }
                                if let Some((hit_t, normal, door_guid, door_cell)) = closest_door {
                                    entry = RaycastHitView {
                                        hit: true,
                                        anchor,
                                        distance: Some(hit_t),
                                        point: Some(origin.coords + direction * hit_t),
                                        normal: Some(normal),
                                        cell_id: Some(door_cell),
                                        entity_guid: Some(door_guid),
                                        uncovered: false,
                                    };
                                }
                            }
                            results.push(entry);
                        }
                        Ok(ApiPreviewResponse::Raycast(RaycastPreview { results }))
                    })
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?
            }
            ApiPreviewRequest::SphereSweep { from, to, radius } => {
                let radius = radius.unwrap_or(DEFAULT_SPHERE_SWEEP_RADIUS);
                if !radius.is_finite() || radius <= 0.01 || radius > 5.0 {
                    return Err(ApiError::invalid(
                        "sphere-sweep radius must be finite and in (0.01, 5.0]",
                    ));
                }
                self.inner
                    .handle
                    .read(move |ctx| -> ApiResult<ApiPreviewResponse> {
                        let Some(scene) = ctx.collision_scene() else {
                            return Err(ApiError::unsupported("world.spatial"));
                        };
                        let origin = from
                            .or_else(|| {
                                local_player_pose(ctx.world()).map(|mut p| {
                                    p.coords.z += 0.5;
                                    p
                                })
                            })
                            .ok_or_else(|| {
                                ApiError::invalid(
                                    "sphere-sweep `from` omitted and local player position is unavailable",
                                )
                            })?;
                        if origin.landblock_id.is_null() || to.landblock_id.is_null() {
                            return Err(ApiError::invalid(
                                "sphere-sweep `from` and `to` require non-null landblockId",
                            ));
                        }
                        let displacement = to.global_coords() - origin.global_coords();
                        if !displacement.length().is_finite() {
                            return Err(ApiError::invalid(
                                "sphere-sweep coordinates must be finite",
                            ));
                        }
                        let (anchor, previous_cell) = spatial_anchor_and_cell(origin.landblock_id);
                        let req = holtburger_world::StaticSphereSweepRequest {
                            anchor,
                            start: origin.coords,
                            displacement,
                            previous_cell,
                            radius,
                            filter: holtburger_world::PhysicalCollisionFilter::ALL,
                        };
                        let query = scene
                            .sweep_static_sphere_with_policy(
                                req,
                                holtburger_world::CollisionQueryPolicy::AllowUncoveredQuery,
                            )
                            .map_err(|e| ApiError::invalid(e.to_string()))?;
                        let (blocked, fraction, normal) = match query.value {
                            Some(hit) => (true, hit.time_of_impact, Some(hit.normal)),
                            None => (false, 1.0, None),
                        };
                        let point = origin.coords + displacement * fraction;
                        Ok(ApiPreviewResponse::SphereSweep(SphereSweepPreview {
                            blocked,
                            anchor,
                            fraction,
                            point,
                            normal,
                            uncovered: query.unavailable_owner.is_some(),
                        }))
                    })
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?
            }
            ApiPreviewRequest::OutdoorCoords { coords, position } => {
                let mut target_pos = match (coords, position) {
                    (Some(text), None) => {
                        let (lat, lon) = holtburger_common::position::parse_printed_outdoor_coords(
                            &text,
                        )
                        .ok_or_else(|| {
                            ApiError::invalid(format!(
                                "invalid outdoor coordinates '{text}'; expected format like '42.3N, 15.8E'"
                            ))
                        })?;
                        holtburger_common::position::WorldPosition::from_outdoor_degrees(
                            lat, lon, 0.0,
                        )
                        .ok_or_else(|| {
                            ApiError::invalid(format!(
                                "outdoor coordinates '{text}' are outside Dereth bounds"
                            ))
                        })?
                    }
                    (None, Some(pos)) => {
                        if !pos.coords.x.is_finite()
                            || !pos.coords.y.is_finite()
                            || !pos.coords.z.is_finite()
                        {
                            return Err(ApiError::invalid(
                                "outdoor-coords `position` coordinates must be finite",
                            ));
                        }
                        let normalized = pos.normalize_outdoor_landblock_frame().map_err(|_| {
                            ApiError::invalid(
                                "outdoor-coords `position` must be a valid outdoor WorldPosition",
                            )
                        })?;
                        normalized.normalize_outdoor_cell()
                    }
                    _ => {
                        return Err(ApiError::invalid(
                            "outdoor-coords requires exactly one of `coords` or `position`",
                        ));
                    }
                };
                let sample_terrain = position.is_none();
                self.inner
                    .handle
                    .read(move |ctx| -> ApiResult<ApiPreviewResponse> {
                        let mut terrain_resident = false;
                        if sample_terrain && let Some(scene) = ctx.collision_scene() {
                            let (anchor, previous_cell) =
                                spatial_anchor_and_cell(target_pos.landblock_id);
                            let req = holtburger_world::StaticSurfaceRayRequest {
                                anchor,
                                start: holtburger_common::math::Vector3::new(
                                    target_pos.coords.x,
                                    target_pos.coords.y,
                                    1000.0,
                                ),
                                direction: holtburger_common::math::Vector3::new(0.0, 0.0, -1.0),
                                maximum_distance: 2000.0,
                                previous_cell,
                                filter: holtburger_world::PhysicalCollisionFilter::ALL,
                            };
                            if let Ok(query) = scene.cast_static_surface_ray_with_policy(
                                req,
                                holtburger_world::CollisionQueryPolicy::AllowUncoveredQuery,
                            ) && query.unavailable_owner.is_none()
                                && let Some(hit) = query.value
                            {
                                terrain_resident = true;
                                target_pos.coords.z = hit.point.z;
                            }
                        }
                        let outdoor_coords =
                            project_outdoor_coords(target_pos).ok_or_else(|| {
                                ApiError::invalid(
                                    "position could not be converted to outdoor coords",
                                )
                            })?;
                        Ok(ApiPreviewResponse::OutdoorCoords(OutdoorCoordsPreview {
                            position: target_pos,
                            outdoor_coords,
                            terrain_resident,
                        }))
                    })
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?
            }
            ApiPreviewRequest::JumpTo {
                target,
                normal,
                power,
                include_trajectory,
            } => {
                let jump_target =
                    TargetedJumpTarget::new(target, normal).map_err(ApiError::invalid)?;
                let jump_power = validate_optional_jump_power(power)?;
                let snapshot = self
                    .inner
                    .handle
                    .read(|ctx| -> ApiResult<holtburger_core::TargetedJumpSnapshot> {
                        if ctx.collision_scene().is_none() {
                            return Err(ApiError::unsupported("world.spatial"));
                        }
                        ctx.targeted_jump_snapshot().map_err(map_rejection)
                    })
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))??;
                let solution =
                    run_targeted_jump_solver(snapshot, jump_target, jump_power, include_trajectory)
                        .await?;
                Ok(ApiPreviewResponse::JumpTo(JumpToPreview {
                    reachable: solution.reachable,
                    power: solution.power.map(JumpExtent::get),
                    landed_position: solution.landed_position,
                    apex_z: solution.apex_z,
                    flight_duration_ms: solution.flight_duration_ms,
                    reason: solution.reason,
                    attempts: solution.attempts,
                    trajectory: include_trajectory.then_some(solution.trajectory),
                }))
            }
        }
    }

    /// Unified mutation executor shared by `POST /v1/command`, `WS /v1/ws`, and V8 scripting.
    pub async fn execute(
        &self,
        command: ApiCommand,
        wait: WaitPolicy,
    ) -> ApiResult<CommandResponse> {
        // Frontend UI/HUD hooks are handled directly without going through ClientRuntime.
        match command {
            ApiCommand::SetSelection { guid } => {
                let ui = self
                    .inner
                    .ui
                    .as_ref()
                    .ok_or_else(|| ApiError::unsupported("ui.selection"))?;
                if let Some(target) = guid {
                    self.inner
                        .handle
                        .read(move |ctx| -> ApiResult<()> {
                            if !matches!(ctx.lifecycle(), ClientLifecycleState::InWorld) {
                                return Err(ApiError::new(
                                    ApiErrorCode::NotInWorld,
                                    "cannot select an entity while not in-world",
                                ));
                            }
                            if ctx.world().get_visible_entity(target).is_none() {
                                return Err(ApiError::not_found(format!(
                                    "entity {} not found in world state",
                                    target.0
                                )));
                            }
                            Ok(())
                        })
                        .await
                        .map_err(|e| ApiError::runtime(e.to_string()))??;
                }
                let previous = ui.get_selection().await.ok().flatten();
                ui.set_selection(guid).await?;
                if previous != guid {
                    self.notify_selection_changed(guid);
                }
                Ok(immediate_accepted(self.inner.event_log.latest_seq()))
            }
            ApiCommand::UiPrint { request } => {
                let ui = self
                    .inner
                    .ui
                    .as_ref()
                    .ok_or_else(|| ApiError::unsupported("ui.print"))?;
                if request.message.trim().is_empty() {
                    return Err(ApiError::invalid("ui-print `message` must not be empty"));
                }
                ui.print(request).await?;
                Ok(immediate_accepted(self.inner.event_log.latest_seq()))
            }
            ApiCommand::HudToast { request } => {
                let hud = self
                    .inner
                    .hud
                    .as_ref()
                    .ok_or_else(|| ApiError::unsupported("h3d.hud"))?;
                if request.message.trim().is_empty() {
                    return Err(ApiError::invalid("hud-toast `message` must not be empty"));
                }
                let cue = request.cue;
                hud.toast(request).await?;
                if let Some(cue) = cue {
                    hud.play_cue(HudPlayCueRequest { cue }).await?;
                }
                Ok(immediate_accepted(self.inner.event_log.latest_seq()))
            }
            ApiCommand::HudUpsertMarkers { request } => {
                let hud = self
                    .inner
                    .hud
                    .as_ref()
                    .ok_or_else(|| ApiError::unsupported("h3d.hud"))?;
                validate_markers_request(&request)?;
                hud.upsert_markers(request).await?;
                Ok(immediate_accepted(self.inner.event_log.latest_seq()))
            }
            ApiCommand::HudClearMarkers { namespace } => {
                let hud = self
                    .inner
                    .hud
                    .as_ref()
                    .ok_or_else(|| ApiError::unsupported("h3d.hud"))?;
                validate_marker_namespace(namespace.as_deref())?;
                hud.clear_markers(namespace).await?;
                Ok(immediate_accepted(self.inner.event_log.latest_seq()))
            }
            ApiCommand::HudSetWaypoint { mut waypoint } => {
                let hud = self
                    .inner
                    .hud
                    .as_ref()
                    .ok_or_else(|| ApiError::unsupported("h3d.hud"))?;
                if let Some(input) = waypoint.as_mut() {
                    let pos_to_check = input
                        .position
                        .filter(|pos| pos.is_indoors() && (pos.landblock_id.0 & 0xffff) != 0xffff);
                    let (in_world, outdoor_landblock) = self
                        .inner
                        .handle
                        .read(move |ctx| {
                            let in_world = matches!(ctx.lifecycle(), ClientLifecycleState::InWorld);
                            let outdoor = pos_to_check.and_then(|pos| {
                                ctx.collision_scene().and_then(|scene| {
                                    scene.landblock_has_outdoor_terrain(pos.landblock_id)
                                })
                            });
                            (in_world, outdoor)
                        })
                        .await
                        .map_err(|e| ApiError::runtime(e.to_string()))?;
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
                Ok(immediate_accepted(self.inner.event_log.latest_seq()))
            }
            ApiCommand::HudSetStatus { title, content } => {
                let hud = self
                    .inner
                    .hud
                    .as_ref()
                    .ok_or_else(|| ApiError::unsupported("h3d.hud"))?;
                let next = normalize_status_panel(title.as_deref(), content.as_deref())?;
                let previous = hud.get_status().await.ok().flatten();
                hud.set_status(next.clone()).await?;
                if previous != next {
                    self.notify_status_changed(next);
                }
                Ok(immediate_accepted(self.inner.event_log.latest_seq()))
            }
            ApiCommand::HudPlayCue { request } => {
                let hud = self
                    .inner
                    .hud
                    .as_ref()
                    .ok_or_else(|| ApiError::unsupported("h3d.hud"))?;
                hud.play_cue(request).await?;
                Ok(immediate_accepted(self.inner.event_log.latest_seq()))
            }
            ApiCommand::SnapFacing {
                heading,
                target,
                target_position,
            } => {
                let resolved_heading = self
                    .resolve_snap_facing_heading(heading, target, target_position)
                    .await?;
                self.execute_core_command(
                    ApiCommand::SnapFacing {
                        heading: Some(resolved_heading),
                        target: None,
                        target_position: None,
                    },
                    wait,
                )
                .await
            }
            ApiCommand::JumpTo {
                target,
                normal,
                power,
            } => self.execute_jump_to(target, normal, power, wait).await,
            ApiCommand::Chat {
                action: ChatCommandSpec::SoulEmote { token },
            } => {
                self.ensure_soul_emote_peace_stance().await?;
                self.execute_core_command(
                    ApiCommand::Chat {
                        action: ChatCommandSpec::SoulEmote { token },
                    },
                    wait,
                )
                .await
            }
            other => self.execute_core_command(other, wait).await,
        }
    }

    async fn ensure_soul_emote_peace_stance(&self) -> ApiResult<()> {
        self.inner
            .handle
            .read(|ctx| -> ApiResult<()> {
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
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))?
    }

    async fn resolve_snap_facing_heading(
        &self,
        heading: Option<f32>,
        target: Option<Guid>,
        target_position: Option<holtburger_common::position::WorldPosition>,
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
        self.inner
            .handle
            .read(move |ctx| -> ApiResult<f32> {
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
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))?
    }

    fn rejected_jump_response(
        &self,
        outcome: TargetedJumpOutcome,
        position: Option<holtburger_common::position::WorldPosition>,
        predicted_landing: Option<holtburger_common::position::WorldPosition>,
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
        target: holtburger_common::position::WorldPosition,
        normal: Option<holtburger_common::Vector3>,
        power: Option<f32>,
        wait: WaitPolicy,
    ) -> ApiResult<CommandResponse> {
        enum JumpPrep {
            Airborne(Option<holtburger_common::position::WorldPosition>),
            Explicit(JumpExtent),
            AutoSolve(Box<holtburger_core::TargetedJumpSnapshot>),
        }

        let jump_target = TargetedJumpTarget::new(target, normal).map_err(ApiError::invalid)?;
        let explicit_power = validate_optional_jump_power(power)?;

        // Single runtime read: enforce pause/lifecycle/airborne preconditions and, when power is
        // omitted, capture the immutable collision snapshot without a second round-trip.
        let prep = self
            .inner
            .handle
            .read(move |ctx| -> ApiResult<JumpPrep> {
                if ctx.automation_paused() {
                    return Err(map_rejection(CommandRejection::AutomationPaused));
                }
                if !matches!(ctx.lifecycle(), ClientLifecycleState::InWorld) {
                    return Err(map_rejection(CommandRejection::NotInWorld));
                }
                if ctx.player_is_airborne() || ctx.active_targeted_jump().is_some() {
                    return Ok(JumpPrep::Airborne(local_player_pose(ctx.world())));
                }
                match explicit_power {
                    Some(p) => Ok(JumpPrep::Explicit(p)),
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
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))??;

        let (resolved_power, expected_world_generation) = match prep {
            JumpPrep::Airborne(position) => {
                return Ok(self.rejected_jump_response(
                    TargetedJumpOutcome::RejectedAirborne,
                    position,
                    None,
                    None,
                ));
            }
            JumpPrep::Explicit(p) => (p, None),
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
                let solved = solution.power.ok_or_else(|| {
                    ApiError::runtime("reachable targeted jump solution missing power")
                })?;
                (solved, Some(world_generation))
            }
        };

        let core_cmd = ClientCommand::JumpTo(TargetedJumpRequest {
            target: jump_target,
            power: resolved_power,
            expected_world_generation,
        });
        self.submit_and_wait_core_command(core_cmd, Some(SettlementMatcher::Jump), wait)
            .await
    }

    async fn execute_core_command(
        &self,
        command: ApiCommand,
        wait: WaitPolicy,
    ) -> ApiResult<CommandResponse> {
        // Fast-path no-ops and fail-fast checks for async-settling combat-mode / inventory commands
        // so `wait.until = "settled"` never hangs when the character is already in the desired state.
        if let Some(short_circuit) = self.precheck_settling_command(&command, wait).await? {
            return Ok(short_circuit);
        }

        let waiter_kind = settlement_matcher(&command);
        let core_cmd = self.translate_command(command).await?;
        self.submit_and_wait_core_command(core_cmd, waiter_kind, wait)
            .await
    }

    async fn submit_and_wait_core_command(
        &self,
        core_cmd: ClientCommand,
        waiter_kind: Option<SettlementMatcher>,
        wait: WaitPolicy,
    ) -> ApiResult<CommandResponse> {
        let needs_spawn_drain = wait.until == WaitUntil::Settled
            && matches!(
                waiter_kind,
                Some(
                    SettlementMatcher::ItemUse
                        | SettlementMatcher::Inventory { is_split: true, .. }
                )
            );
        let needs_carried_diff = needs_spawn_drain
            || (wait.until == WaitUntil::Settled
                && matches!(waiter_kind, Some(SettlementMatcher::AutoMerge)));
        let use_entity_guid = match waiter_kind {
            Some(SettlementMatcher::UseEntity { guid }) if wait.until == WaitUntil::Settled => {
                Some(guid)
            }
            _ => None,
        };
        let needs_trace = needs_spawn_drain || use_entity_guid.is_some();
        let split_source = match waiter_kind {
            Some(SettlementMatcher::Inventory {
                item,
                is_split: true,
            }) => Some(item),
            _ => None,
        };
        let (pre_existing_pending, before_carried, split_source_wcid, expect_open_world_container) =
            if needs_carried_diff || use_entity_guid.is_some() {
                self.inner
                    .handle
                    .read(move |ctx| {
                        let world = ctx.world();
                        let pending = if needs_spawn_drain {
                            pending_carried_entity_guids(world)
                        } else {
                            HashSet::new()
                        };
                        let carried = if needs_carried_diff {
                            snapshot_carried_items(world)
                        } else {
                            BTreeMap::new()
                        };
                        let wcid = split_source
                            .and_then(|guid| world.get_visible_entity(guid))
                            .and_then(|entity| entity.wcid);
                        let expect_open = use_entity_guid.is_some_and(|guid| {
                            world.world_container().root() != Some(guid)
                                && world.client_entity_facts(guid).ok().flatten().is_some_and(
                                    |facts| {
                                        matches!(facts.location, EntityStorageLocation::None)
                                            && (facts.corpse.is_some()
                                                || matches!(
                                                    facts.storage,
                                                    StorageCoverage::Container { .. }
                                                ))
                                    },
                                )
                        });
                        (pending, carried, wcid, expect_open)
                    })
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?
            } else {
                (HashSet::new(), BTreeMap::new(), None, false)
            };

        // Subscribe BEFORE enqueueing the command so fast synchronous completions cannot race.
        let mut live_rx = (wait.until == WaitUntil::Settled && waiter_kind.is_some())
            .then(|| self.inner.event_log.subscribe_live());

        let admission = self
            .inner
            .handle
            .send_automation(core_cmd)
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))?;

        let correlation_id = match admission {
            CommandAdmission::Accepted { correlation_id } => correlation_id,
            CommandAdmission::Rejected(rejection) => return Err(map_rejection(rejection)),
        };

        if wait.until == WaitUntil::Accepted || waiter_kind.is_none() {
            return Ok(CommandResponse {
                accepted: true,
                correlation_id,
                settled: false,
                timed_out: false,
                outcome: None,
                latest_event_seq: self.inner.event_log.latest_seq(),
            });
        }

        let matcher = waiter_kind.expect("checked is_some above");
        let timeout = Duration::from_millis(u64::from(wait.timeout_ms.min(MAX_WAIT_TIMEOUT_MS)));
        let deadline = tokio::time::Instant::now() + timeout;
        let rx = live_rx.as_mut().expect("subscribed before send");
        let mut trace = SettlementTrace::default();

        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Ok(CommandResponse {
                    accepted: true,
                    correlation_id,
                    settled: false,
                    timed_out: true,
                    outcome: None,
                    latest_event_seq: self.inner.event_log.latest_seq(),
                });
            }
            let remaining = deadline.saturating_duration_since(now);
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(envelope)) => {
                    if let Some(mut outcome) = match_settlement(&matcher, correlation_id, &envelope)
                    {
                        let mut latest_seq = envelope.seq;
                        match (&matcher, &mut outcome) {
                            (SettlementMatcher::ItemUse, CommandOutcome::ItemUse(item_use)) => {
                                latest_seq = self
                                    .drain_pending_carried_spawns(
                                        rx,
                                        deadline,
                                        &pre_existing_pending,
                                        &mut trace,
                                        latest_seq,
                                    )
                                    .await?;
                                self.finalize_item_use_outcome(item_use, &before_carried, &trace)
                                    .await?;
                            }
                            (
                                SettlementMatcher::Inventory {
                                    item,
                                    is_split: true,
                                },
                                CommandOutcome::Inventory(inv),
                            ) if inv.settled_by == "updated" => {
                                latest_seq = self
                                    .drain_pending_carried_spawns(
                                        rx,
                                        deadline,
                                        &pre_existing_pending,
                                        &mut trace,
                                        latest_seq,
                                    )
                                    .await?;
                                let (source_stack, created) = self
                                    .resolve_split_outcome(
                                        *item,
                                        split_source_wcid,
                                        &before_carried,
                                        &trace,
                                    )
                                    .await?;
                                inv.source_stack_count = source_stack;
                                inv.created_item = created;
                            }
                            (
                                SettlementMatcher::AutoMerge,
                                CommandOutcome::AutoMerge(auto_merge),
                            ) => {
                                let after_carried = self
                                    .inner
                                    .handle
                                    .read(|ctx| snapshot_carried_items(ctx.world()))
                                    .await
                                    .map_err(|e| ApiError::runtime(e.to_string()))?;
                                let (_, updated, removed) =
                                    diff_carried_items(&before_carried, &after_carried);
                                auto_merge.updated_items = updated;
                                auto_merge.removed_items = removed;
                            }
                            (SettlementMatcher::UseEntity { guid }, CommandOutcome::Busy(busy))
                                if expect_open_world_container =>
                            {
                                while let Ok(env) = rx.try_recv() {
                                    latest_seq = latest_seq.max(env.seq);
                                    trace.observe(&env.event);
                                }
                                let target_guid = *guid;
                                let opened = self
                                    .inner
                                    .handle
                                    .read(move |ctx| {
                                        ctx.world().world_container().root() == Some(target_guid)
                                    })
                                    .await
                                    .map_err(|e| ApiError::runtime(e.to_string()))?;
                                busy.opened_container = Some(opened);
                                if !opened && busy.succeeded {
                                    busy.succeeded = false;
                                    busy.error =
                                        trace.messages.last().cloned().or_else(|| {
                                            Some("world container did not open".into())
                                        });
                                }
                            }
                            _ => {}
                        }
                        return Ok(CommandResponse {
                            accepted: true,
                            correlation_id,
                            settled: true,
                            timed_out: false,
                            outcome: Some(outcome),
                            latest_event_seq: latest_seq,
                        });
                    }
                    if needs_trace {
                        trace.observe(&envelope.event);
                    }
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => {
                    return Ok(CommandResponse {
                        accepted: true,
                        correlation_id,
                        settled: false,
                        timed_out: true,
                        outcome: None,
                        latest_event_seq: self.inner.event_log.latest_seq(),
                    });
                }
            }
        }
    }

    async fn read_new_pending_carried_guids(
        &self,
        pre_existing_pending: &HashSet<Guid>,
    ) -> ApiResult<HashSet<Guid>> {
        let pre_existing = pre_existing_pending.clone();
        self.inner
            .handle
            .read(move |ctx| {
                pending_carried_entity_guids(ctx.world())
                    .into_iter()
                    .filter(|guid| !pre_existing.contains(guid))
                    .collect()
            })
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    /// Waits briefly for carried items already placed on `UIQueue` (`InventoryPutObjInContainer`)
    /// whose `CreateObject` arrives on `SmartboxQueue` right after `UseDone` or `SetStackSize`.
    async fn drain_pending_carried_spawns(
        &self,
        rx: &mut broadcast::Receiver<ApiEventEnvelope>,
        command_deadline: tokio::time::Instant,
        pre_existing_pending: &HashSet<Guid>,
        trace: &mut SettlementTrace,
        mut latest_seq: u64,
    ) -> ApiResult<u64> {
        while let Ok(env) = rx.try_recv() {
            latest_seq = latest_seq.max(env.seq);
            trace.observe(&env.event);
        }

        let mut pending = self
            .read_new_pending_carried_guids(pre_existing_pending)
            .await?;

        // Catch any EntitySpawned/Chat emitted while the world read was executing.
        while let Ok(env) = rx.try_recv() {
            latest_seq = latest_seq.max(env.seq);
            trace.observe(&env.event);
        }

        for guid in &trace.spawned_guids {
            pending.remove(guid);
        }
        for guid in &trace.despawned_guids {
            pending.remove(guid);
        }

        if pending.is_empty() {
            return Ok(latest_seq);
        }

        let drain_deadline =
            command_deadline.min(tokio::time::Instant::now() + PENDING_SPAWN_DRAIN_CAP);
        while !pending.is_empty() {
            let now = tokio::time::Instant::now();
            if now >= drain_deadline {
                break;
            }
            let remaining = drain_deadline.saturating_duration_since(now);
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(env)) => {
                    latest_seq = latest_seq.max(env.seq);
                    if let ApiEvent::EntitySpawned { guid, .. }
                    | ApiEvent::EntityDespawned { guid } = &env.event
                    {
                        pending.remove(guid);
                    }
                    trace.observe(&env.event);
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                    pending = self
                        .read_new_pending_carried_guids(pre_existing_pending)
                        .await?;
                }
                Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => break,
            }
        }
        Ok(latest_seq)
    }

    async fn finalize_item_use_outcome(
        &self,
        outcome: &mut ItemUseOutcome,
        before_carried: &BTreeMap<Guid, InventoryItemView>,
        trace: &SettlementTrace,
    ) -> ApiResult<()> {
        let after_carried = self
            .inner
            .handle
            .read(|ctx| snapshot_carried_items(ctx.world()))
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))?;

        let (spawned_items, updated_items, removed_items) =
            diff_carried_items(before_carried, &after_carried);

        outcome.messages = trace.messages.clone();
        outcome.spawned_items = spawned_items;
        outcome.updated_items = updated_items;
        outcome.removed_items = removed_items;
        Ok(())
    }

    async fn resolve_split_outcome(
        &self,
        source_item: Guid,
        source_wcid: Option<u32>,
        before_carried: &BTreeMap<Guid, InventoryItemView>,
        trace: &SettlementTrace,
    ) -> ApiResult<(Option<u32>, Option<InventoryItemView>)> {
        let after_carried = self
            .inner
            .handle
            .read(|ctx| snapshot_carried_items(ctx.world()))
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))?;

        let source_stack = after_carried
            .get(&source_item)
            .and_then(|item| item.stack_count);
        let mut candidates: Vec<&InventoryItemView> = after_carried
            .values()
            .filter(|item| item.guid != source_item && !before_carried.contains_key(&item.guid))
            .collect();
        if candidates.is_empty() {
            candidates = trace
                .spawned_guids
                .iter()
                .filter(|&&guid| guid != source_item)
                .filter_map(|guid| after_carried.get(guid))
                .collect();
        }
        let created = if let Some(wcid) = source_wcid
            && let Some(matched) = candidates.iter().find(|item| item.wcid == Some(wcid))
        {
            Some((*matched).clone())
        } else {
            candidates.first().map(|item| (*item).clone())
        };
        Ok((source_stack, created))
    }

    async fn precheck_settling_command(
        &self,
        command: &ApiCommand,
        wait: WaitPolicy,
    ) -> ApiResult<Option<CommandResponse>> {
        if wait.until != WaitUntil::Settled {
            return Ok(None);
        }
        if !matches!(
            command,
            ApiCommand::SetCombatMode { .. } | ApiCommand::Inventory { .. }
        ) {
            return Ok(None);
        }
        if self.inner.handle.is_automation_paused() {
            return Err(map_rejection(CommandRejection::AutomationPaused));
        }
        match command {
            ApiCommand::SetCombatMode { mode } => {
                let requested = combat_mode_spec_to_core(*mode);
                let (in_world, current) = self
                    .inner
                    .handle
                    .read(|ctx| {
                        (
                            matches!(ctx.lifecycle(), ClientLifecycleState::InWorld),
                            ctx.world().player_combat_mode(),
                        )
                    })
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?;
                if !in_world {
                    return Err(map_rejection(CommandRejection::NotInWorld));
                }
                if current == requested {
                    return Ok(Some(CommandResponse {
                        accepted: true,
                        correlation_id: None,
                        settled: true,
                        timed_out: false,
                        outcome: Some(CommandOutcome::CombatMode(CombatModeOutcome {
                            mode: format_combat_mode(current).into(),
                            matched: true,
                        })),
                        latest_event_seq: self.inner.event_log.latest_seq(),
                    }));
                }
            }
            ApiCommand::Inventory { intent } => {
                use holtburger_core::client::inventory_plan::InventoryTarget;
                use holtburger_world::context::WorldContext as _;
                let item_guid = intent.item;
                let target = intent.target;
                let (in_world, exists, already_in_target) = self
                    .inner
                    .handle
                    .read(move |ctx| {
                        if !matches!(ctx.lifecycle(), ClientLifecycleState::InWorld) {
                            return (false, false, false);
                        }
                        let world = ctx.world();
                        if world.get_visible_entity(item_guid).is_none() {
                            return (true, false, false);
                        }
                        let already = match target {
                            InventoryTarget::Container { guid } => matches!(
                                world.storage_location(item_guid),
                                Some(holtburger_world::state::storage::StorageLocation::Contained {
                                    parent,
                                    ..
                                }) if parent == guid
                            ),
                            InventoryTarget::Equipment { mask } => {
                                world.equipment_mask(item_guid)
                                    == Some(EquipMask::from_bits_retain(mask))
                            }
                            InventoryTarget::EquipPreferred { alternate: false } => {
                                world.equipment_mask(item_guid).is_some()
                            }
                            InventoryTarget::Item { guid } | InventoryTarget::Pack { guid } => {
                                guid == item_guid
                            }
                            _ => false,
                        };
                        (true, true, already)
                    })
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?;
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
                    return Ok(Some(CommandResponse {
                        accepted: true,
                        correlation_id: None,
                        settled: true,
                        timed_out: false,
                        outcome: Some(CommandOutcome::Inventory(InventoryOutcome {
                            item: item_guid,
                            settled_by: "already-in-target".into(),
                            source_stack_count: None,
                            created_item: None,
                            error: None,
                        })),
                        latest_event_seq: self.inner.event_log.latest_seq(),
                    }));
                }
            }
            _ => {}
        }
        Ok(None)
    }

    async fn translate_command(&self, command: ApiCommand) -> ApiResult<ClientCommand> {
        Ok(match command {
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
                ChatCommandSpec::SoulEmote { token } => ClientCommand::SoulEmote {
                    token,
                    request_id: None,
                },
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
                SquelchCommandSpec::Add { name } => ClientCommand::AddIgnore {
                    name,
                    scope: SquelchScope::Account,
                },
                SquelchCommandSpec::Remove { guid } => ClientCommand::RemoveIgnore {
                    guid,
                    scope: SquelchScope::Account,
                },
            },
            ApiCommand::CorpseConsent { action } => match action {
                CorpseConsentCommandSpec::Grant { player_name } => {
                    ClientCommand::AddPlayerPermission { player_name }
                }
                CorpseConsentCommandSpec::Revoke { player_name } => {
                    ClientCommand::RemovePlayerPermission { player_name }
                }
            },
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
                ClientCommand::SetCombatMode(combat_mode_spec_to_core(mode))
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
            ApiCommand::CastSpell { spell_id, aim } => ClientCommand::CastSpell { spell_id, aim },
            ApiCommand::SetRestPosture { posture } => {
                ClientCommand::SetRestPosture(match posture {
                    RestPostureSpec::Standing => RestPosture::Standing,
                    RestPostureSpec::Crouching => RestPosture::Crouching,
                    RestPostureSpec::Sitting => RestPosture::Sitting,
                    RestPostureSpec::Lying => RestPosture::Lying,
                })
            }
            ApiCommand::CancelRestPosture => ClientCommand::CancelRestPosture,
            ApiCommand::Recall { destination } => ClientCommand::Recall(destination),
            ApiCommand::UseEntity { guid, unrestricted } => {
                if !unrestricted {
                    let rejection = self
                        .inner
                        .handle
                        .read(move |ctx| {
                            holtburger_world::interaction::entity_use_rejection(ctx.world(), guid)
                        })
                        .await
                        .map_err(|e| ApiError::runtime(e.to_string()))?;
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
                    .inner
                    .handle
                    .read(|ctx| ctx.world().player.guid)
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?;
                if player.is_null() {
                    return Err(ApiError::new(
                        ApiErrorCode::NotInWorld,
                        "cannot read book page while not in-world",
                    ));
                }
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
                    .inner
                    .handle
                    .read(move |ctx| -> Result<ItemUseRequest, String> {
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
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?
                    .map_err(ApiError::invalid)?;
                ClientCommand::SubmitItemUse(request)
            }
            ApiCommand::Salvage { tool, items } => {
                let resolved_tool = match tool {
                    Some(guid) => guid,
                    None => self
                        .inner
                        .handle
                        .read(|ctx| find_salvage_tool(ctx.world(), None).map(|t| t.guid))
                        .await
                        .map_err(|e| ApiError::runtime(e.to_string()))?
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
                let storage = self
                    .inner
                    .handle
                    .read(|ctx| default_equipment_storage_policy(ctx.world()))
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?;
                ClientCommand::SubmitInventory { intent, storage }
            }
            ApiCommand::ApplyEquipmentSet { bindings } => {
                let storage = self
                    .inner
                    .handle
                    .read(|ctx| default_equipment_storage_policy(ctx.world()))
                    .await
                    .map_err(|e| ApiError::runtime(e.to_string()))?;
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
            ApiCommand::Steer { request } => ClientCommand::StartLocalSteering(request),
            ApiCommand::StopMovement => ClientCommand::StopLocalSteering,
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
            ApiCommand::SnapFacing {
                heading: Some(heading),
                target: None,
                target_position: None,
            } => {
                if !heading.is_finite() {
                    return Err(ApiError::invalid("heading must be finite"));
                }
                ClientCommand::DriveSelf(PlayerDriveIntent::SnapFacing { heading })
            }
            ApiCommand::SnapFacing { .. } => {
                unreachable!("snap-facing targets resolved before translate_command")
            }
            ApiCommand::JumpTo { .. }
            | ApiCommand::SetSelection { .. }
            | ApiCommand::UiPrint { .. }
            | ApiCommand::HudToast { .. }
            | ApiCommand::HudUpsertMarkers { .. }
            | ApiCommand::HudClearMarkers { .. }
            | ApiCommand::HudSetWaypoint { .. }
            | ApiCommand::HudSetStatus { .. }
            | ApiCommand::HudPlayCue { .. } => {
                unreachable!("direct/UI/HUD commands handled before translate_command")
            }
        })
    }
}

const PENDING_SPAWN_DRAIN_CAP: Duration = Duration::from_millis(750);

#[derive(Default)]
struct SettlementTrace {
    messages: Vec<String>,
    spawned_guids: Vec<Guid>,
    despawned_guids: Vec<Guid>,
}

impl SettlementTrace {
    fn observe(&mut self, event: &ApiEvent) {
        match event {
            ApiEvent::Chat {
                channel,
                speaker: None,
                message,
            } if matches!(channel.as_str(), "craft" | "salvaging" | "system") => {
                self.messages.push(message.clone());
            }
            ApiEvent::EntitySpawned { guid, .. } if !self.spawned_guids.contains(guid) => {
                self.spawned_guids.push(*guid);
            }
            ApiEvent::EntityDespawned { guid } if !self.despawned_guids.contains(guid) => {
                self.despawned_guids.push(*guid);
            }
            _ => {}
        }
    }
}

/// Snapshots every currently visible player-owned contained item for exact before/after diffs.
fn snapshot_carried_items(
    world: &holtburger_world::WorldState,
) -> BTreeMap<Guid, InventoryItemView> {
    let mut carried = BTreeMap::new();
    for entity in world.iter_visible_entities() {
        if let Ok(Some(facts)) = world.client_entity_facts(entity.guid)
            && facts.owned_by_player
            && let EntityStorageLocation::Contained { parent_guid, .. } = facts.location
        {
            carried.insert(
                entity.guid,
                build_inventory_item_view(entity, parent_guid, Some(&facts)),
            );
        }
    }
    carried
}

/// Computes exact semantic carried-item diffs between two snapshots (immune to slot-shift churn
/// and 25-second `ObjectDelete` retention cache delays).
fn diff_carried_items(
    before: &BTreeMap<Guid, InventoryItemView>,
    after: &BTreeMap<Guid, InventoryItemView>,
) -> (
    Vec<InventoryItemView>,
    Vec<InventoryItemDeltaView>,
    Vec<RemovedInventoryItemView>,
) {
    let mut spawned = Vec::new();
    let mut updated = Vec::new();
    let mut removed = Vec::new();

    for (guid, after_item) in after {
        match before.get(guid) {
            None => spawned.push(after_item.clone()),
            Some(before_item)
                if before_item.stack_count != after_item.stack_count
                    || before_item.name != after_item.name
                    || before_item.container != after_item.container =>
            {
                updated.push(InventoryItemDeltaView {
                    guid: *guid,
                    name: after_item.name.clone(),
                    wcid: after_item.wcid,
                    container: after_item.container,
                    previous_stack_count: before_item.stack_count,
                    stack_count: after_item.stack_count,
                });
            }
            Some(_) => {}
        }
    }

    for (guid, before_item) in before {
        if !after.contains_key(guid) {
            removed.push(RemovedInventoryItemView {
                guid: *guid,
                name: before_item.name.clone(),
                wcid: before_item.wcid,
                container: before_item.container,
                previous_stack_count: before_item.stack_count,
            });
        }
    }

    (spawned, updated, removed)
}

/// Carried item GUIDs announced in `world.storage` (`InventoryPutObjInContainer`) whose
/// `CreateObject` entity description has not arrived yet.
fn pending_carried_entity_guids(world: &holtburger_world::WorldState) -> HashSet<Guid> {
    let player_guid = world.player.guid;
    if player_guid.is_null() {
        return HashSet::new();
    }
    let mut pending = HashSet::new();
    let mut visited = HashSet::from([player_guid]);
    let mut queue = vec![player_guid];
    while let Some(container) = queue.pop() {
        for (guid, slot) in world.container_contents(container) {
            if world.get_visible_entity(guid).is_none() {
                pending.insert(guid);
            }
            if matches!(
                slot,
                StorageSlot::Pack {
                    kind: PackEntryKind::Container,
                    ..
                }
            ) && visited.insert(guid)
            {
                queue.push(guid);
            }
        }
    }
    pending
}

enum SettlementMatcher {
    Busy(BusyOperationKind),
    UseEntity { guid: Guid },
    ItemUse,
    Appraisal { guid: Guid, facts_only: bool },
    Navigation,
    Jump,
    VendorTrade,
    CombatMode { expected: &'static str },
    Inventory { item: Guid, is_split: bool },
    AutoMerge,
    SelectCharacter,
    Logout,
}

fn settlement_matcher(command: &ApiCommand) -> Option<SettlementMatcher> {
    match command {
        ApiCommand::CastSpell { .. } => Some(SettlementMatcher::Busy(BusyOperationKind::SpellCast)),
        ApiCommand::UseEntity { guid, .. } => Some(SettlementMatcher::UseEntity { guid: *guid }),
        ApiCommand::UseItem { .. } => Some(SettlementMatcher::ItemUse),
        ApiCommand::RequestAppraisal { guid, facts_only } => Some(SettlementMatcher::Appraisal {
            guid: *guid,
            facts_only: *facts_only,
        }),
        // Continuous `Follow` never emits `LocalNavigationFinished` on arrival, so do not wait.
        ApiCommand::Steer { request }
            if !matches!(
                request.goal,
                holtburger_core::client::steering::LocalSteeringGoal::Follow { .. }
            ) =>
        {
            Some(SettlementMatcher::Navigation)
        }
        ApiCommand::VendorTrade { .. } => Some(SettlementMatcher::VendorTrade),
        ApiCommand::SetCombatMode { mode } => Some(SettlementMatcher::CombatMode {
            expected: format_combat_mode(combat_mode_spec_to_core(*mode)),
        }),
        ApiCommand::Inventory { intent } => Some(SettlementMatcher::Inventory {
            item: intent.item,
            is_split: matches!(
                intent.target,
                holtburger_core::client::inventory_plan::InventoryTarget::Split { .. }
            ),
        }),
        ApiCommand::AutoMergeContainer { .. } => Some(SettlementMatcher::AutoMerge),
        ApiCommand::SelectCharacter { .. } => Some(SettlementMatcher::SelectCharacter),
        ApiCommand::Logout => Some(SettlementMatcher::Logout),
        _ => None,
    }
}

fn expected_busy_operation(matcher: &SettlementMatcher) -> Option<BusyOperationKind> {
    match matcher {
        SettlementMatcher::Busy(expected) => Some(*expected),
        SettlementMatcher::UseEntity { .. } => Some(BusyOperationKind::Use),
        _ => None,
    }
}

fn match_settlement(
    matcher: &SettlementMatcher,
    correlation_id: Option<u64>,
    envelope: &ApiEventEnvelope,
) -> Option<CommandOutcome> {
    if let Some(expected) = expected_busy_operation(matcher) {
        match &envelope.event {
            ApiEvent::BusyOperationFinished {
                operation,
                succeeded,
                error,
                timed_out,
            } if *operation == expected => {
                return Some(CommandOutcome::Busy(BusyOperationOutcome {
                    operation: *operation,
                    succeeded: *succeeded,
                    error: error.clone(),
                    timed_out: *timed_out,
                    teleported: None,
                    opened_container: None,
                }));
            }
            ApiEvent::LifecycleChanged {
                lifecycle: LifecyclePhaseView::PortalSpace { .. },
            } => {
                return Some(CommandOutcome::Busy(BusyOperationOutcome {
                    operation: expected,
                    succeeded: expected == BusyOperationKind::Use,
                    error: (expected != BusyOperationKind::Use)
                        .then(|| "operation interrupted by portal transition".into()),
                    timed_out: false,
                    teleported: Some(true),
                    opened_container: None,
                }));
            }
            ApiEvent::LifecycleChanged {
                lifecycle:
                    LifecyclePhaseView::LoggingOut
                    | LifecyclePhaseView::CharacterSelection { .. }
                    | LifecyclePhaseView::Exiting { .. },
            } => {
                return Some(CommandOutcome::Busy(BusyOperationOutcome {
                    operation: expected,
                    succeeded: false,
                    error: Some("operation aborted by lifecycle transition".into()),
                    timed_out: false,
                    teleported: None,
                    opened_container: None,
                }));
            }
            _ => return None,
        }
    }
    match (matcher, &envelope.event) {
        (SettlementMatcher::ItemUse, ApiEvent::ItemUseFinished { sequence, outcome })
            if correlation_id == Some(u64::from(*sequence)) =>
        {
            Some(CommandOutcome::ItemUse(ItemUseOutcome {
                sequence: *sequence,
                completion: outcome.clone(),
                messages: Vec::new(),
                spawned_items: Vec::new(),
                updated_items: Vec::new(),
                removed_items: Vec::new(),
            }))
        }
        (
            SettlementMatcher::Appraisal { guid, facts_only },
            ApiEvent::AppraisalCompleted {
                guid: event_guid,
                facts_only: event_facts_only,
                status,
                reason,
                inspection,
            },
        ) if event_guid == guid && (*facts_only || !*event_facts_only) => {
            Some(CommandOutcome::Appraisal(AppraisalOutcome {
                guid: *event_guid,
                facts_only: *event_facts_only,
                status: *status,
                reason: reason.clone(),
                inspection: inspection.clone(),
            }))
        }
        (SettlementMatcher::Navigation, ApiEvent::NavigationFinished { finished })
            if correlation_id == Some(finished.correlation_id) =>
        {
            Some(CommandOutcome::Navigation(*finished))
        }
        (SettlementMatcher::Jump, ApiEvent::JumpFinished { finished })
            if correlation_id.is_some() && finished.correlation_id == correlation_id =>
        {
            Some(CommandOutcome::Jump(*finished))
        }
        (SettlementMatcher::VendorTrade, ApiEvent::VendorTradeFinished { result })
            if correlation_id == Some(u64::from(result.sequence)) =>
        {
            Some(CommandOutcome::VendorTrade(result.clone()))
        }
        (SettlementMatcher::CombatMode { expected }, ApiEvent::CombatModeUpdated { mode })
            if mode == expected || mode == "peace" =>
        {
            Some(CommandOutcome::CombatMode(CombatModeOutcome {
                matched: mode == expected,
                mode: mode.clone(),
            }))
        }
        (
            SettlementMatcher::Inventory { item, .. },
            ApiEvent::EntityFactsChanged { upserted, removed },
        ) if upserted.contains(item) || removed.contains(item) => {
            Some(CommandOutcome::Inventory(InventoryOutcome {
                item: *item,
                settled_by: "updated".into(),
                source_stack_count: None,
                created_item: None,
                error: None,
            }))
        }
        (SettlementMatcher::Inventory { item, .. }, ApiEvent::EntityDespawned { guid })
            if guid == item =>
        {
            Some(CommandOutcome::Inventory(InventoryOutcome {
                item: *item,
                settled_by: "despawned".into(),
                source_stack_count: None,
                created_item: None,
                error: None,
            }))
        }
        (SettlementMatcher::Inventory { item, .. }, ApiEvent::ErrorNotice { source, message })
            if source != "chat" =>
        {
            Some(CommandOutcome::Inventory(InventoryOutcome {
                item: *item,
                settled_by: "rejected".into(),
                source_stack_count: None,
                created_item: None,
                error: Some(message.clone()),
            }))
        }
        (SettlementMatcher::AutoMerge, ApiEvent::AutoMergeFinished { outcome }) => {
            Some(CommandOutcome::AutoMerge(outcome.clone()))
        }
        (
            SettlementMatcher::SelectCharacter,
            ApiEvent::LifecycleChanged {
                lifecycle: lifecycle @ LifecyclePhaseView::InWorld,
            },
        ) => Some(CommandOutcome::Lifecycle(LifecycleOutcome {
            lifecycle: lifecycle.phase(),
            rejection: None,
        })),
        (
            SettlementMatcher::SelectCharacter,
            ApiEvent::LifecycleChanged {
                lifecycle:
                    lifecycle @ LifecyclePhaseView::CharacterSelection {
                        rejection: Some(reason),
                        ..
                    },
            },
        ) => Some(CommandOutcome::Lifecycle(LifecycleOutcome {
            lifecycle: lifecycle.phase(),
            rejection: Some(reason.clone()),
        })),
        (
            SettlementMatcher::Logout,
            ApiEvent::LifecycleChanged {
                lifecycle: lifecycle @ LifecyclePhaseView::CharacterSelection { .. },
            },
        ) => Some(CommandOutcome::Lifecycle(LifecycleOutcome {
            lifecycle: lifecycle.phase(),
            rejection: None,
        })),
        _ => None,
    }
}

fn immediate_accepted(latest_event_seq: u64) -> CommandResponse {
    CommandResponse {
        accepted: true,
        correlation_id: None,
        settled: true,
        timed_out: false,
        outcome: None,
        latest_event_seq,
    }
}

fn map_rejection(rejection: CommandRejection) -> ApiError {
    match rejection {
        CommandRejection::AutomationPaused => ApiError::new(
            ApiErrorCode::AutomationPaused,
            "automation is paused by the user",
        ),
        CommandRejection::NotInWorld => ApiError::new(
            ApiErrorCode::NotInWorld,
            "character is not currently in the world",
        ),
        CommandRejection::InvalidLifecycleState { expected } => ApiError::new(
            ApiErrorCode::InvalidLifecycleState,
            format!("invalid lifecycle state; expected {expected}"),
        ),
        CommandRejection::Busy { active } => ApiError::new(
            ApiErrorCode::Busy,
            format!("character is busy ({active:?})"),
        ),
        CommandRejection::Validation { message } => ApiError::invalid(message),
        CommandRejection::Failed { message } => ApiError::new(ApiErrorCode::Internal, message),
    }
}

fn local_player_pose(
    world: &holtburger_world::WorldState,
) -> Option<holtburger_common::position::WorldPosition> {
    world
        .local_player_runtime_pose()
        .or_else(|| world.player_entity().map(|e| e.position))
}

async fn run_targeted_jump_solver(
    snapshot: holtburger_core::TargetedJumpSnapshot,
    target: TargetedJumpTarget,
    power: Option<JumpExtent>,
    include_trajectory: bool,
) -> ApiResult<holtburger_core::TargetedJumpSolution> {
    tokio::task::spawn_blocking(move || {
        let cancelled = AtomicBool::new(false);
        solve_targeted_jump(&snapshot, target, power, include_trajectory, &cancelled)
    })
    .await
    .map_err(|e| ApiError::runtime(format!("targeted jump solver panicked: {e}")))?
    .map_err(|e| ApiError::runtime(format!("targeted jump solver failed: {e}")))
}

fn validate_optional_jump_power(power: Option<f32>) -> ApiResult<Option<JumpExtent>> {
    match power {
        Some(value) => JumpExtent::new(value).map(Some).map_err(|_| {
            ApiError::invalid("jump-to `power` must be finite and within [0.001, 1.0]")
        }),
        None => Ok(None),
    }
}

fn spatial_anchor_and_cell(landblock_id: Guid) -> (Guid, Option<Guid>) {
    let anchor = Guid((landblock_id.0 & 0xffff_0000) | 0xffff);
    let cell = ((landblock_id.0 & 0xffff) >= 0x0100).then_some(landblock_id);
    (anchor, cell)
}

fn to_json<T: serde::Serialize>(value: T) -> ApiResult<Value> {
    serde_json::to_value(value).map_err(|e| ApiError::new(ApiErrorCode::Internal, e.to_string()))
}

pub(crate) fn format_combat_mode(mode: CombatMode) -> &'static str {
    match mode {
        CombatMode::NonCombat => "peace",
        CombatMode::Melee => "melee",
        CombatMode::Missile => "missile",
        CombatMode::Magic => "magic",
        CombatMode::Undef => "undef",
    }
}

fn combat_mode_spec_to_core(mode: CombatModeSpec) -> CombatMode {
    match mode {
        CombatModeSpec::Peace => CombatMode::NonCombat,
        CombatModeSpec::Melee => CombatMode::Melee,
        CombatModeSpec::Missile => CombatMode::Missile,
        CombatModeSpec::Magic => CombatMode::Magic,
    }
}

fn project_weapon_profile(
    profile: &holtburger_protocol::messages::object::types::WeaponProfile,
) -> WeaponProfileView {
    let weapon_skill_name = holtburger_common::stats::SkillType::from_repr(profile.weapon_skill)
        .map(|s| format!("{s:?}"));
    WeaponProfileView {
        damage_type: profile.damage_type,
        damage_types: decode_damage_types(profile.damage_type),
        weapon_time: profile.weapon_time,
        weapon_skill: profile.weapon_skill,
        weapon_skill_name,
        damage: profile.damage,
        damage_variance: profile.damage_variance,
        damage_mod: profile.damage_mod,
        weapon_length: profile.weapon_length,
        max_velocity: profile.max_velocity,
        weapon_offense: profile.weapon_offense,
        max_velocity_estimated: profile.max_velocity_estimated,
    }
}

fn into_core_attack_profile(spec: AttackProfileSpec) -> ApiResult<ClientAttackProfile> {
    let profile = match spec {
        AttackProfileSpec::Melee { height, power } => ClientAttackProfile::Melee {
            height: into_core_height(height),
            power,
        },
        AttackProfileSpec::Missile { height, accuracy } => ClientAttackProfile::Missile {
            height: into_core_height(height),
            accuracy,
        },
    };
    profile.validated().map_err(ApiError::invalid)
}

fn from_core_attack_profile(profile: ClientAttackProfile) -> AttackProfileSpec {
    match profile {
        ClientAttackProfile::Melee { height, power } => AttackProfileSpec::Melee {
            height: from_core_height(height),
            power,
        },
        ClientAttackProfile::Missile { height, accuracy } => AttackProfileSpec::Missile {
            height: from_core_height(height),
            accuracy,
        },
    }
}

fn into_core_height(height: AttackHeightSpec) -> AttackHeight {
    match height {
        AttackHeightSpec::Low => AttackHeight::Low,
        AttackHeightSpec::Medium => AttackHeight::Medium,
        AttackHeightSpec::High => AttackHeight::High,
    }
}

fn from_core_height(height: AttackHeight) -> AttackHeightSpec {
    match height {
        AttackHeight::Low => AttackHeightSpec::Low,
        AttackHeight::Medium => AttackHeightSpec::Medium,
        AttackHeight::High => AttackHeightSpec::High,
    }
}

fn entity_body_pose(
    world: &holtburger_world::WorldState,
    guid: Guid,
) -> Option<holtburger_common::position::WorldPosition> {
    world
        .runtime_body_id_for_guid(guid)
        .and_then(|body_id| world.scene.body(body_id))
        .map(|body| body.pose)
}

fn build_entity_summary(
    entity: &Entity,
    facts: Option<&ClientEntityFacts>,
    self_pos: Option<holtburger_common::position::WorldPosition>,
    body_position: Option<holtburger_common::position::WorldPosition>,
) -> EntitySummary {
    let class = holtburger_world::entity_classification::classify_entity(entity);
    let category = serde_json::to_value(class)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".into());
    let is_vendor = class == holtburger_world::entity_classification::EntityClass::Vendor
        || facts
            .and_then(|f| f.nearby.as_ref())
            .is_some_and(|n| n.vendor);
    let is_hostile = facts.is_some_and(|f| f.is_hostile);
    let is_dead = entity.motion_command().is_some_and(|cmd| cmd.is_dead())
        || entity
            .creature_profile
            .as_ref()
            .is_some_and(|p| p.health == 0);
    let stack_count = facts.and_then(|f| match &f.description {
        EntityDescription::Known { stack_count, .. } => *stack_count,
        EntityDescription::Pending => None,
    });
    let (container, wielder) = match facts.map(|f| f.location) {
        Some(EntityStorageLocation::Contained { parent_guid, .. }) => (Some(parent_guid), None),
        Some(EntityStorageLocation::Equipped { wearer_guid, .. }) => (None, Some(wearer_guid)),
        _ => (None, None),
    };
    let is_world_placed = container.is_none() && wielder.is_none();
    let distance_to_self = (is_world_placed && !entity.position.landblock_id.is_null())
        .then(|| self_pos.map(|p| p.distance_to(&entity.position)))
        .flatten();
    let scale = entity
        .properties
        .get_float_prop(PropertyFloat::DefaultScale)
        .map(|v| v as f32)
        .filter(|v| v.is_finite() && (*v - 1.0).abs() > 1e-4);
    EntitySummary {
        guid: entity.guid,
        name: entity.name().to_string(),
        wcid: entity.wcid,
        category,
        is_hostile,
        is_dead,
        is_vendor,
        position: entity.position,
        body_position: is_world_placed.then_some(body_position).flatten(),
        distance_to_self,
        health_fraction: entity.health.map(|h| h.fraction),
        stack_count,
        container,
        wielder,
        scale,
        facts: None,
    }
}

fn extract_entity_properties(entity: &Entity) -> EntityPropertiesView {
    let props = &entity.properties;
    EntityPropertiesView {
        ints: props
            .ints
            .iter()
            .map(|(k, &v)| (format!("{k:?}"), v))
            .collect(),
        int64s: props
            .int64s
            .iter()
            .map(|(k, &v)| (format!("{k:?}"), v))
            .collect(),
        floats: props
            .floats
            .iter()
            .map(|(k, &v)| (format!("{k:?}"), v))
            .collect(),
        bools: props
            .bools
            .iter()
            .map(|(k, &v)| (format!("{k:?}"), v))
            .collect(),
        strings: props
            .strings
            .iter()
            .map(|(k, v)| (format!("{k:?}"), v.clone()))
            .collect(),
        dids: props
            .dids
            .iter()
            .map(|(k, &v)| (format!("{k:?}"), v))
            .collect(),
        iids: props
            .iids
            .iter()
            .map(|(k, &v)| (format!("{k:?}"), v))
            .collect(),
    }
}

fn spell_view(id: u32, info: &holtburger_world::spell::SpellInfo) -> SpellDefinitionView {
    let duration = match &info.extras {
        SpellExtrasInfo::Enchantment { duration, .. } => Some(*duration),
        _ => None,
    };
    let casting_route = match info.casting_route() {
        holtburger_world::spell::SpellCastingRoute::SelfTarget => SpellCastingRouteView::SelfTarget,
        holtburger_world::spell::SpellCastingRoute::Untargeted => SpellCastingRouteView::Untargeted,
        holtburger_world::spell::SpellCastingRoute::SelectedTarget => {
            SpellCastingRouteView::SelectedTarget
        }
    };
    SpellDefinitionView {
        id,
        name: info.name.clone(),
        description: info.description.clone(),
        school: format!("{:?}", info.school),
        icon_id: info.icon_id,
        category: info.category,
        bitfield: info.bitfield,
        is_beneficial: info.is_beneficial(),
        casting_route,
        base_mana: info.base_mana,
        base_range_constant: info.base_range_constant,
        base_range_mod: info.base_range_mod,
        power: info.power,
        components: info
            .components
            .iter()
            .copied()
            .filter(|&c| c != 0)
            .collect(),
        effective_components: None,
        duration,
    }
}

fn project_use_capability(facts: Option<&ClientEntityFacts>) -> ItemUseCapabilityView {
    match facts.map(|f| &f.description) {
        None | Some(EntityDescription::Pending) => ItemUseCapabilityView::Unavailable,
        Some(EntityDescription::Known { use_capability, .. }) => match use_capability {
            holtburger_world::item_use::ItemUseCapability::Unavailable => {
                ItemUseCapabilityView::Unavailable
            }
            holtburger_world::item_use::ItemUseCapability::Unsupported => {
                ItemUseCapabilityView::Unsupported
            }
            holtburger_world::item_use::ItemUseCapability::Direct => ItemUseCapabilityView::Direct,
            holtburger_world::item_use::ItemUseCapability::SalvageTool => {
                ItemUseCapabilityView::SalvageTool
            }
            holtburger_world::item_use::ItemUseCapability::Targeted => {
                ItemUseCapabilityView::Targeted
            }
        },
    }
}

fn project_projectile_supply(
    supply: holtburger_world::projectile_supply::ProjectileSupply,
) -> ProjectileSupplyView {
    match supply {
        holtburger_world::projectile_supply::ProjectileSupply::Pending { appraisal } => {
            ProjectileSupplyView::Pending { appraisal }
        }
        holtburger_world::projectile_supply::ProjectileSupply::NotApplicable => {
            ProjectileSupplyView::NotApplicable
        }
        holtburger_world::projectile_supply::ProjectileSupply::Finite { count } => {
            ProjectileSupplyView::Finite { count }
        }
        holtburger_world::projectile_supply::ProjectileSupply::Unlimited => {
            ProjectileSupplyView::Unlimited
        }
    }
}

fn build_inventory_item_view(
    entity: &Entity,
    container: Guid,
    facts: Option<&ClientEntityFacts>,
) -> InventoryItemView {
    let class = holtburger_world::entity_classification::classify_entity(entity);
    let category = serde_json::to_value(class)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".into());
    let stack_count = facts
        .and_then(|f| match &f.description {
            EntityDescription::Known { stack_count, .. } => *stack_count,
            EntityDescription::Pending => None,
        })
        .or_else(|| entity.is_stackable().then(|| entity.stack_size()));
    InventoryItemView {
        guid: entity.guid,
        name: entity.name().to_string(),
        wcid: entity.wcid,
        container,
        category,
        stack_count,
        max_stack_size: entity.max_stack_size(),
        use_capability: project_use_capability(facts),
    }
}

fn project_entity_facts(entity: &Entity, facts: &ClientEntityFacts) -> EntityFactsView {
    use holtburger_common::properties::{PropertyBool, WorldObjectPropertyAccessors as _};
    let use_capability = project_use_capability(Some(facts));
    let lock_tool = facts.lock_tool.as_ref().map(|tool| match tool {
        holtburger_world::entity_facts::LockToolFacts::Key => LockToolView::Key,
        holtburger_world::entity_facts::LockToolFacts::Lockpick { bonus } => {
            LockToolView::Lockpick { bonus: *bonus }
        }
    });
    let (item_capacity, pack_capacity) = match facts.storage {
        StorageCoverage::Container {
            item_capacity,
            pack_capacity,
            ..
        } => (item_capacity, pack_capacity),
        StorageCoverage::NotEstablished => (None, None),
    };
    let (is_corpse, corpse_open) = match &facts.corpse {
        Some(holtburger_world::entity_facts::CorpseState::Opened) => (true, true),
        Some(holtburger_world::entity_facts::CorpseState::Unopened) => (true, false),
        None => (false, false),
    };
    let dynamic_collision = entity.physics.effective().dynamic_collision;
    let is_world_placed = matches!(facts.location, EntityStorageLocation::None)
        && !entity.position.landblock_id.is_null();
    let blocks_movement = is_world_placed
        && !dynamic_collision.missile
        && dynamic_collision.target == holtburger_world::EntityCollisionParticipation::Solid;
    let is_world_door = is_world_placed
        && holtburger_world::entity_classification::classify_entity(entity)
            == holtburger_world::entity_classification::EntityClass::Door;
    // Retail AC does not broadcast `PropertyBool::Open` until appraisal, and does not
    // re-broadcast it when a door toggles open or closed remotely. On world-placed doors,
    // live dynamic collision (`PhysicsState::ETHEREAL` clearing solid collision) is the
    // authoritative open/closed state; fall back to `PropertyBool::Open` for non-door entities.
    let is_open = if is_world_door {
        Some(!blocks_movement)
    } else {
        entity.get_bool_prop_opt(PropertyBool::Open)
    };
    EntityFactsView {
        use_capability,
        is_locked: facts.is_locked,
        is_open,
        blocks_movement,
        lock_tool,
        owned_by_player: facts.owned_by_player,
        can_pick_up: facts.can_pick_up,
        world_container_content: facts.world_container_content,
        can_receive_give: facts.can_receive_give,
        can_trade: facts.can_trade,
        can_offer_trade: facts.can_offer_trade,
        is_hostile: facts.is_hostile,
        is_corpse,
        corpse_open,
        item_capacity,
        pack_capacity,
        summon_owner: facts.summon.as_ref().map(|s| s.owner),
    }
}

fn project_spell_inspection(
    outcome: SpellInspectionOutcome,
    readiness: SpellCastReadinessView,
    catalog: Option<&SpellComponentCatalog>,
) -> SpellInspectionPreview {
    match outcome {
        SpellInspectionOutcome::Pending => SpellInspectionPreview::Pending,
        SpellInspectionOutcome::Missing => SpellInspectionPreview::Missing,
        SpellInspectionOutcome::Ready {
            range_metres,
            formula,
        } => SpellInspectionPreview::Ready {
            range_metres,
            formula: project_spell_formula(formula, catalog),
            readiness,
        },
    }
}

fn project_spell_formula(
    formula: SpellFormulaResult,
    catalog: Option<&SpellComponentCatalog>,
) -> SpellFormulaPreview {
    match formula {
        SpellFormulaResult::Pending => SpellFormulaPreview::Pending,
        SpellFormulaResult::Failed { detail } => SpellFormulaPreview::Failed { detail },
        SpellFormulaResult::Ready { components } => {
            let ingredients = catalog.map(|catalog| {
                let mut counts = BTreeMap::<u32, u8>::new();
                for id in components.into_iter().filter(|&id| id != 0) {
                    *counts.entry(id).or_default() += 1;
                }
                counts
                    .into_iter()
                    .map(|(component_id, units_per_cast)| {
                        let definition = catalog.get(&component_id);
                        SpellIngredientView {
                            component_id,
                            name: definition.map(|component| component.name.clone()),
                            wcid: definition.and_then(|component| component.wcid),
                            units_per_cast,
                        }
                    })
                    .collect()
            });
            SpellFormulaPreview::Ready {
                components,
                ingredients,
            }
        }
    }
}

fn project_fellowship(
    fellowship: &holtburger_world::state::fellowship::FellowshipState,
) -> FellowshipView {
    FellowshipView {
        name: fellowship.name.clone(),
        leader_guid: fellowship.leader_guid,
        share_xp: fellowship.share_xp,
        even_share: fellowship.even_share,
        open: fellowship.open,
        is_locked: fellowship.is_locked,
        members: fellowship
            .members
            .iter()
            .map(|m| FellowshipMemberView {
                guid: m.guid,
                name: m.name.clone(),
                level: m.level,
                max_health: m.max_health,
                max_stamina: m.max_stamina,
                max_mana: m.max_mana,
                current_health: m.current_health,
                current_stamina: m.current_stamina,
                current_mana: m.current_mana,
                share_loot: m.share_loot,
            })
            .collect(),
    }
}

fn project_friends(friends: &holtburger_world::state::friends::FriendsState) -> Vec<FriendView> {
    friends
        .members
        .values()
        .map(|f| FriendView {
            guid: f.guid,
            name: f.name.clone(),
            online: f.online,
        })
        .collect()
}

fn project_allegiance_member(member: AllegianceMember) -> AllegianceMemberView {
    AllegianceMemberView {
        guid: member.guid,
        name: member.name,
        title: member.title.map(str::to_string),
        rank: member.rank,
        level: member.level,
        online: member.online,
        contributed_xp: member.contributed_xp,
    }
}

fn default_equipment_storage_policy(
    world: &holtburger_world::WorldState,
) -> EquipmentStoragePolicy {
    let mut packs: Vec<_> = world
        .container_contents(world.player.guid)
        .filter_map(|(guid, slot)| match slot {
            StorageSlot::Pack {
                index,
                kind: PackEntryKind::Container,
            } => Some((index, guid)),
            _ => None,
        })
        .collect();
    packs.sort_unstable();
    EquipmentStoragePolicy {
        preferred: BTreeMap::new(),
        fallback: std::iter::once(world.player.guid)
            .chain(packs.into_iter().map(|(_, guid)| guid))
            .collect(),
    }
}

fn project_allegiance(
    snapshot: &holtburger_core::client::allegiance::AllegianceSnapshot,
) -> AllegianceView {
    let profile = snapshot.profile.as_ref().map(|p| {
        let roles = snapshot.player_guid.map(|player| p.relationships(player));
        AllegianceProfileView {
            name: p.name.clone(),
            rank: p.rank,
            total_members: p.total_members,
            total_descendants: p.total_descendants,
            monarch: roles
                .as_ref()
                .and_then(|r| r.monarch)
                .map(AllegianceMember::from)
                .map(project_allegiance_member),
            patron: roles
                .as_ref()
                .and_then(|r| r.patron)
                .map(AllegianceMember::from)
                .map(project_allegiance_member),
            self_member: roles
                .as_ref()
                .and_then(|r| r.self_member)
                .map(AllegianceMember::from)
                .map(project_allegiance_member),
            direct_vassals: roles
                .as_ref()
                .map(|r| {
                    r.direct_vassals
                        .iter()
                        .copied()
                        .map(AllegianceMember::from)
                        .map(project_allegiance_member)
                        .collect()
                })
                .unwrap_or_default(),
        }
    });
    AllegianceView {
        player_guid: snapshot.player_guid,
        refreshing: snapshot.refreshing,
        can_swear: snapshot.can_swear,
        profile,
    }
}

fn project_squelch(squelch: &holtburger_world::state::squelch::SquelchState) -> SquelchView {
    let characters = squelch
        .characters
        .iter()
        .map(|(&guid, rec)| {
            let mgmt = rec.management();
            SquelchCharacterView {
                guid,
                name: rec.name.clone(),
                account: rec.account,
                coverage: format!("{:?}", mgmt.coverage),
                removal_scope: mgmt.removal_scope.map(|s| format!("{s:?}")),
            }
        })
        .collect();
    SquelchView {
        accounts: squelch.accounts.clone(),
        characters,
        globals: SquelchGlobalView {
            name: squelch.globals.name.clone(),
            coverage: format!("{:?}", squelch.globals.filter.coverage()),
        },
    }
}

/// Horizontal occlusion cylinder radius (meters) approximated for a closed dynamic door at scale 1.0.
const DYNAMIC_DOOR_RAY_RADIUS: f32 = 1.35;
/// Vertical occlusion cylinder height (meters) approximated for a closed dynamic door at scale 1.0.
const DYNAMIC_DOOR_RAY_HEIGHT: f32 = 3.6;

/// Intersects a finite ray `(origin, dir, max_dist)` against a vertical cylinder centered at
/// `base` with horizontal `radius` and vertical span `[base.z - 0.1, base.z + height]`.
/// Returns `(hit_distance, outward_normal)` for the nearest valid entry hit in `(0.05, max_dist]`.
fn ray_intersects_vertical_cylinder(
    origin: Vector3,
    dir: Vector3,
    max_dist: f32,
    base: Vector3,
    radius: f32,
    height: f32,
) -> Option<(f32, Vector3)> {
    let ox = origin.x - base.x;
    let oy = origin.y - base.y;
    let a = dir.x * dir.x + dir.y * dir.y;
    if a <= 1e-8 {
        return None;
    }
    let b = 2.0 * (ox * dir.x + oy * dir.y);
    let c = ox * ox + oy * oy - radius * radius;
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        return None;
    }
    let sqrt_disc = disc.sqrt();
    let t0 = (-b - sqrt_disc) / (2.0 * a);
    let t1 = (-b + sqrt_disc) / (2.0 * a);
    for t in [t0, t1] {
        if t <= 0.05 || t > max_dist {
            continue;
        }
        let z = origin.z + t * dir.z;
        if z < base.z - 0.1 || z > base.z + height {
            continue;
        }
        let hx = origin.x + t * dir.x - base.x;
        let hy = origin.y + t * dir.y - base.y;
        let len = (hx * hx + hy * hy).sqrt();
        let normal = if len > 1e-5 {
            Vector3::new(hx / len, hy / len, 0.0)
        } else {
            Vector3::new(-dir.x, -dir.y, 0.0).normalize()
        };
        return Some((t, normal));
    }
    None
}

/// Minimum portal aperture height (meters) to classify as a vertical doorway.
const WALKABLE_PORTAL_MIN_HEIGHT: f32 = 1.8;
/// Maximum portal aperture height (meters) to classify as a horizontal floor/ceiling opening.
const HORIZONTAL_PORTAL_MAX_HEIGHT: f32 = 0.05;
/// Maximum Z offset (meters) above the owning cell origin for a horizontal floor opening.
const HORIZONTAL_FLOOR_MAX_OFFSET: f32 = 0.5;
/// Minimum horizontal aperture span (meters) to classify as a traversable doorway or drop opening.
const WALKABLE_PORTAL_MIN_WIDTH: f32 = 0.8;
/// Maximum sill/step-up elevation (meters) above connecting floors to classify as walkable.
const WALKABLE_PORTAL_MAX_SILL_OFFSET: f32 = 0.65;
/// Maximum downward step (meters) a grounded actor can walk off before retail edge protection blocks.
/// Mirrors `holtburger-world`'s grounded `step_down_height` (1.5m).
const PORTAL_MAX_STEP_DOWN: f32 = 1.5;
/// Horizontal offset (meters) on either side of a vertical portal for floor-continuity probing.
const PORTAL_FLOOR_PROBE_OFFSET: f32 = 0.4;
/// Maximum downward probe distance (meters) when measuring floor elevation across a portal.
const MAX_PORTAL_DROP_PROBE_DISTANCE: f32 = 32.0;
/// Minimum upward normal Z component required for a probed surface to count as a floor/ramp.
const MIN_FLOOR_PROBE_NORMAL_Z: f32 = 0.1;
/// Minimum upward normal Z component for a walkable retail ramp/staircase surface (~53 deg).
const MIN_WALKABLE_RAMP_NORMAL_Z: f32 = 0.6;
/// Upper bound on normal Z to distinguish an angled ramp/staircase from a flat horizontal floor.
const MAX_SLOPED_RAMP_NORMAL_Z: f32 = 0.985;
/// Maximum uphill Z rise across the `2 * PORTAL_FLOOR_PROBE_OFFSET` span on a continuous walkable
/// staircase/ramp (e.g. a 45 deg staircase rises ~0.8m across 0.8m plus tread step margin).
const MAX_STAIR_PORTAL_RISE: f32 = 1.35;
/// Maximum depth below a horizontal or angled stairwell portal's `minZ` where a continuous
/// walkable staircase surface still bridges the two cells.
const STAIR_PORTAL_HEADROOM_DEPTH: f32 = 2.5;
/// Vertical lift above portal `minZ` for doorway `floorCenter` waypoints.
const PORTAL_FLOOR_CENTER_LIFT: f32 = 0.15;

/// Sampled floor elevation, surface slope, and resident cell returned by a static downward probe.
#[derive(Debug, Clone, Copy)]
struct FloorProbeSample {
    z: f32,
    normal_z: f32,
    cell_id: Option<Guid>,
}

fn is_walkable_sloped_ramp(sample: FloorProbeSample) -> bool {
    sample.normal_z >= MIN_WALKABLE_RAMP_NORMAL_Z && sample.normal_z < MAX_SLOPED_RAMP_NORMAL_Z
}

/// Computes the 2D unit normal perpendicular to a vertical portal's widest horizontal span,
/// oriented from `from_origin` toward `other_origin` (or outward from `from_origin` through
/// `center` when both cells share an origin).
fn portal_outward_normal_2d(
    vertices: &[Vector3],
    from_origin: Vector3,
    other_origin: Option<Vector3>,
    center: Vector3,
) -> Option<(f32, f32)> {
    let mut best_dx = 0.0_f32;
    let mut best_dy = 0.0_f32;
    let mut best_len_sq = 0.0_f32;
    for (i, a) in vertices.iter().enumerate() {
        for b in &vertices[i + 1..] {
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let len_sq = dx * dx + dy * dy;
            if len_sq > best_len_sq {
                best_len_sq = len_sq;
                best_dx = dx;
                best_dy = dy;
            }
        }
    }
    let len = best_len_sq.sqrt();
    if len <= 1e-4 {
        return None;
    }
    let mut nx = -best_dy / len;
    let mut ny = best_dx / len;
    let ref_vec = match other_origin {
        Some(other) => {
            let ox = other.x - from_origin.x;
            let oy = other.y - from_origin.y;
            if ox * ox + oy * oy > 1e-4 {
                (ox, oy)
            } else {
                (center.x - from_origin.x, center.y - from_origin.y)
            }
        }
        None => (center.x - from_origin.x, center.y - from_origin.y),
    };
    if ref_vec.0 * nx + ref_vec.1 * ny < 0.0 {
        nx = -nx;
        ny = -ny;
    }
    Some((nx, ny))
}

fn probe_scene_floor_z(
    scene: &holtburger_world::CollisionScene,
    cell_id: Guid,
    x: f32,
    y: f32,
    start_z: f32,
) -> Option<FloorProbeSample> {
    let (anchor, previous_cell) = spatial_anchor_and_cell(cell_id);
    let req = holtburger_world::StaticSurfaceRayRequest {
        anchor,
        start: Vector3::new(x, y, start_z),
        direction: Vector3::new(0.0, 0.0, -1.0),
        maximum_distance: MAX_PORTAL_DROP_PROBE_DISTANCE,
        previous_cell,
        filter: holtburger_world::PhysicalCollisionFilter::ALL,
    };
    let hit = scene
        .cast_static_surface_ray_with_policy(
            req,
            holtburger_world::CollisionQueryPolicy::AllowUncoveredQuery,
        )
        .ok()?
        .value?;
    if hit.normal.z < MIN_FLOOR_PROBE_NORMAL_Z {
        return None;
    }
    Some(FloorProbeSample {
        z: hit.point.z,
        normal_z: hit.normal.z,
        cell_id: hit.placement.committed_cell(),
    })
}

/// Projects raw collision cell topology into Live API views with derived doorway walkability,
/// drop-off classification, and floor-projected threshold centers.
fn project_cell_topology(
    cells: Vec<holtburger_world::CellTopology>,
    scene: Option<&holtburger_world::CollisionScene>,
) -> Vec<CellTopologyView> {
    project_cell_topology_with_probe(cells, |cell_id, x, y, start_z| {
        scene.and_then(|s| probe_scene_floor_z(s, cell_id, x, y, start_z))
    })
}

fn project_cell_topology_with_probe<F>(
    cells: Vec<holtburger_world::CellTopology>,
    mut probe_floor: F,
) -> Vec<CellTopologyView>
where
    F: FnMut(Guid, f32, f32, f32) -> Option<FloorProbeSample>,
{
    let origins: HashMap<Guid, Vector3> = cells.iter().map(|c| (c.cell_id, c.origin)).collect();
    cells
        .into_iter()
        .map(|cell| {
            let from_cell_id = cell.cell_id;
            let from_origin = cell.origin;
            let portals = cell
                .portals
                .into_iter()
                .map(|portal| {
                    let other_origin = portal
                        .other_cell_id
                        .and_then(|id| origins.get(&id))
                        .copied();
                    project_cell_portal(
                        portal,
                        from_cell_id,
                        from_origin,
                        other_origin,
                        &mut probe_floor,
                    )
                })
                .collect();
            CellTopologyView {
                cell_id: cell.cell_id,
                origin: cell.origin,
                seen_outside: cell.seen_outside,
                visible_cells: cell.visible_cells,
                portals,
            }
        })
        .collect()
}

fn project_cell_portal<F>(
    portal: holtburger_world::CellPortalTopology,
    from_cell_id: Guid,
    from_origin: Vector3,
    other_origin: Option<Vector3>,
    probe_floor: &mut F,
) -> CellPortalView
where
    F: FnMut(Guid, f32, f32, f32) -> Option<FloorProbeSample>,
{
    if portal.vertices.is_empty() {
        return CellPortalView {
            other_cell_id: portal.other_cell_id,
            is_outdoor: portal.is_outdoor,
            center: portal.center,
            floor_center: portal.center,
            min_z: portal.center.z,
            height: 0.0,
            width: 0.0,
            walkable: false,
            traversal: PortalTraversalKind::None,
            drop_height: None,
            vertices: portal.vertices,
        };
    }

    let mut min_z = f32::INFINITY;
    let mut max_z = f32::NEG_INFINITY;
    for v in &portal.vertices {
        min_z = min_z.min(v.z);
        max_z = max_z.max(v.z);
    }
    let height = (max_z - min_z).max(0.0);

    let mut width = 0.0_f32;
    for (i, a) in portal.vertices.iter().enumerate() {
        for b in &portal.vertices[i + 1..] {
            let dx = a.x - b.x;
            let dy = a.y - b.y;
            width = width.max((dx * dx + dy * dy).sqrt());
        }
    }

    let from_origin_z = from_origin.z;
    let other_origin_z = other_origin.map(|o| o.z);
    let ref_floor_z = other_origin_z.map_or(from_origin_z, |z| from_origin_z.max(z));
    let wide_enough = width >= WALKABLE_PORTAL_MIN_WIDTH;
    let vertical_tall = height >= WALKABLE_PORTAL_MIN_HEIGHT && wide_enough;
    let vertical_aperture = vertical_tall && min_z <= ref_floor_z + WALKABLE_PORTAL_MAX_SILL_OFFSET;
    let horizontal_floor_opening = height <= HORIZONTAL_PORTAL_MAX_HEIGHT
        && wide_enough
        && min_z <= from_origin_z + HORIZONTAL_FLOOR_MAX_OFFSET
        && other_origin_z.is_some_and(|oz| oz < from_origin_z);

    let mut floor_center_z = min_z + PORTAL_FLOOR_CENTER_LIFT;
    let (traversal, drop_height) = if vertical_tall {
        classify_vertical_portal_traversal(
            &VerticalPortalContext {
                portal: &portal,
                from_cell_id,
                from_origin,
                other_origin,
                min_z,
                max_z,
                passes_origin_sill: vertical_aperture,
            },
            probe_floor,
        )
    } else if wide_enough {
        // Horizontal or angled stairwell portals (including shared-origin outdoor bunkers and
        // mid-staircase diagonal cuts with `0.05 < height < 1.8`) are walkable in both directions
        // whenever a continuous walkable ramp/stair surface passes directly beneath the portal.
        let center_sample = probe_either_cell(
            probe_floor,
            from_cell_id,
            portal.other_cell_id,
            portal.center.x,
            portal.center.y,
            max_z + 1.5,
        );
        if let Some(sample) = center_sample
            && is_walkable_sloped_ramp(sample)
            && sample.z >= min_z - STAIR_PORTAL_HEADROOM_DEPTH
            && sample.z <= max_z + WALKABLE_PORTAL_MAX_SILL_OFFSET
        {
            floor_center_z = sample.z + PORTAL_FLOOR_CENTER_LIFT;
            (PortalTraversalKind::Walk, None)
        } else if horizontal_floor_opening {
            let target_cell = portal.other_cell_id.unwrap_or(from_cell_id);
            let far_z = probe_floor(target_cell, portal.center.x, portal.center.y, min_z + 0.5)
                .map(|sample| sample.z)
                .or(other_origin_z)
                .unwrap_or(min_z);
            let drop = (min_z - far_z).max(0.0);
            if drop > PORTAL_MAX_STEP_DOWN {
                (PortalTraversalKind::Drop, Some(drop))
            } else {
                (PortalTraversalKind::Walk, None)
            }
        } else {
            (PortalTraversalKind::None, None)
        }
    } else {
        (PortalTraversalKind::None, None)
    };

    let walkable = traversal == PortalTraversalKind::Walk;
    let floor_center = Vector3::new(portal.center.x, portal.center.y, floor_center_z);

    CellPortalView {
        other_cell_id: portal.other_cell_id,
        is_outdoor: portal.is_outdoor,
        center: portal.center,
        floor_center,
        min_z,
        height,
        width,
        walkable,
        traversal,
        drop_height,
        vertices: portal.vertices,
    }
}

struct VerticalPortalContext<'a> {
    portal: &'a holtburger_world::CellPortalTopology,
    from_cell_id: Guid,
    from_origin: Vector3,
    other_origin: Option<Vector3>,
    min_z: f32,
    max_z: f32,
    passes_origin_sill: bool,
}

fn probe_either_cell<F>(
    probe_floor: &mut F,
    primary_cell: Guid,
    fallback_cell: Option<Guid>,
    x: f32,
    y: f32,
    start_z: f32,
) -> Option<FloorProbeSample>
where
    F: FnMut(Guid, f32, f32, f32) -> Option<FloorProbeSample>,
{
    probe_floor(primary_cell, x, y, start_z)
        .or_else(|| fallback_cell.and_then(|cell| probe_floor(cell, x, y, start_z)))
}

fn classify_vertical_portal_traversal<F>(
    ctx: &VerticalPortalContext<'_>,
    probe_floor: &mut F,
) -> (PortalTraversalKind, Option<f32>)
where
    F: FnMut(Guid, f32, f32, f32) -> Option<FloorProbeSample>,
{
    let sill_fallback = || {
        if ctx.passes_origin_sill {
            (PortalTraversalKind::Walk, None)
        } else {
            (PortalTraversalKind::None, None)
        }
    };
    let Some(other_cell_id) = ctx.portal.other_cell_id else {
        return sill_fallback();
    };
    let Some((nx, ny)) = portal_outward_normal_2d(
        &ctx.portal.vertices,
        ctx.from_origin,
        ctx.other_origin,
        ctx.portal.center,
    ) else {
        return sill_fallback();
    };
    let probe_start_z = (ctx.min_z + 1.0).min(ctx.max_z - 0.1).max(ctx.min_z + 0.25);
    let near_x = ctx.portal.center.x - nx * PORTAL_FLOOR_PROBE_OFFSET;
    let near_y = ctx.portal.center.y - ny * PORTAL_FLOOR_PROBE_OFFSET;
    let far_x = ctx.portal.center.x + nx * PORTAL_FLOOR_PROBE_OFFSET;
    let far_y = ctx.portal.center.y + ny * PORTAL_FLOOR_PROBE_OFFSET;

    let mut near = probe_floor(ctx.from_cell_id, near_x, near_y, probe_start_z);
    let mut far = probe_floor(other_cell_id, far_x, far_y, probe_start_z);

    // When subdivided cells share an origin, verify side orientation against reported cells.
    if near.and_then(|s| s.cell_id) == Some(other_cell_id)
        && far.and_then(|s| s.cell_id) == Some(ctx.from_cell_id)
    {
        std::mem::swap(&mut near, &mut far);
    }

    let (Some(near_sample), Some(far_sample)) = (near, far) else {
        return sill_fallback();
    };

    // Reject elevated windows whose sill sits well above the floor on both sides.
    if ctx.min_z > near_sample.z + WALKABLE_PORTAL_MAX_SILL_OFFSET
        && ctx.min_z > far_sample.z + WALKABLE_PORTAL_MAX_SILL_OFFSET
    {
        return (PortalTraversalKind::None, None);
    }

    let drop = near_sample.z - far_sample.z;
    if drop > PORTAL_MAX_STEP_DOWN {
        (PortalTraversalKind::Drop, Some(drop))
    } else if -drop > WALKABLE_PORTAL_MAX_SILL_OFFSET {
        let rise = -drop;
        // Continuous walkable staircases/ramps (~35-50 deg) rise > 0.65m across a 0.8m baseline
        // with zero wall discontinuity. Accept uphill traversal when at least one side sits on a
        // walkable sloped ramp and the portal center confirms continuous intermediate support.
        let sloped = is_walkable_sloped_ramp(near_sample) || is_walkable_sloped_ramp(far_sample);
        if sloped && rise <= MAX_STAIR_PORTAL_RISE {
            let mid = probe_either_cell(
                probe_floor,
                ctx.from_cell_id,
                Some(other_cell_id),
                ctx.portal.center.x,
                ctx.portal.center.y,
                probe_start_z,
            );
            let continuous_mid =
                mid.is_some_and(|m| m.z >= near_sample.z - 0.25 && m.z <= far_sample.z + 0.25);
            if continuous_mid {
                return (PortalTraversalKind::Walk, None);
            }
        }
        (PortalTraversalKind::None, None)
    } else {
        (PortalTraversalKind::Walk, None)
    }
}

/// Normalizes common Unicode punctuation (dashes, curly quotes, ellipsis, NBSP) to plain ASCII
/// so outgoing chat messages render cleanly on servers that decode single-byte wire text as ASCII/UTF-8.
fn normalize_chat_text(text: String) -> String {
    if text.is_ascii() {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\u{2014}' => out.push_str("--"),
            '\u{2013}' | '\u{2212}' => out.push('-'),
            '\u{201C}' | '\u{201D}' => out.push('"'),
            '\u{2018}' | '\u{2019}' => out.push('\''),
            '\u{2026}' => out.push_str("..."),
            '\u{00A0}' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

fn project_contact_state(contact: holtburger_world::ContactState) -> ContactStateView {
    match contact {
        holtburger_world::ContactState::Unknown => ContactStateView::Unknown,
        holtburger_world::ContactState::Airborne => ContactStateView::Airborne,
        holtburger_world::ContactState::Sliding => ContactStateView::Sliding,
        holtburger_world::ContactState::Grounded => ContactStateView::Grounded,
    }
}

fn project_outdoor_coords(
    pos: holtburger_common::position::WorldPosition,
) -> Option<OutdoorCoordsView> {
    if pos.landblock_id.is_null() || pos.is_indoors() {
        return None;
    }
    let coords = pos.to_world_coords();
    match coords {
        holtburger_common::position::WorldCoordinates::Outdoor { lat, lon, alt } => {
            let label = coords.outdoor_label()?;
            Some(OutdoorCoordsView {
                lat,
                lon,
                alt,
                label,
            })
        }
        holtburger_common::position::WorldCoordinates::Indoor { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_common::position::WorldPosition;
    use holtburger_common::properties::InventoryEntryKind;
    use holtburger_protocol::messages::{
        GameEvent, GameEventMessage, GameMessage, InventoryPutObjInContainerEventData,
    };

    #[test]
    fn pending_carried_entity_guids_traverses_nested_packs_and_excludes_hydrated() {
        let mut world = holtburger_world::WorldState::synthetic();
        let player = Guid(0x5000_0001);
        let pack = Guid(0x8000_0010);
        let hydrated = Guid(0x8000_0020);
        let pending_main = Guid(0x8000_0021);
        let pending_nested = Guid(0x8000_0022);
        world.player.guid = player;
        world
            .entities
            .insert(Entity::new(player, "Hero".into(), WorldPosition::default()));
        world
            .entities
            .insert(Entity::new(pack, "Pack".into(), WorldPosition::default()));
        world.entities.insert(Entity::new(
            hydrated,
            "Alembic".into(),
            WorldPosition::default(),
        ));

        let place = |world: &mut holtburger_world::WorldState,
                     item_guid: Guid,
                     container_guid: Guid,
                     container_type: InventoryEntryKind,
                     slot: u32| {
            let msg = GameMessage::GameEvent(Box::new(GameEventMessage {
                target: player,
                sequence: 1,
                event: GameEvent::InventoryPutObjInContainer(Box::new(
                    InventoryPutObjInContainerEventData {
                        item_guid,
                        container_guid,
                        slot,
                        container_type,
                    },
                )),
            }));
            let _ = world.handle_message(&msg);
        };

        place(&mut world, pack, player, InventoryEntryKind::Container, 0);
        place(&mut world, hydrated, player, InventoryEntryKind::Item, 0);
        place(
            &mut world,
            pending_main,
            player,
            InventoryEntryKind::Item,
            1,
        );
        place(
            &mut world,
            pending_nested,
            pack,
            InventoryEntryKind::Item,
            0,
        );

        let pending = pending_carried_entity_guids(&world);
        assert!(pending.contains(&pending_main));
        assert!(pending.contains(&pending_nested));
        assert!(!pending.contains(&hydrated));
        assert!(!pending.contains(&pack));
        assert_eq!(pending.len(), 2);
    }

    #[test]
    fn diff_carried_items_ignores_unchanged_siblings_and_reports_exact_deltas() {
        let pack = Guid(0x5000_0001);
        let mk = |guid: u32, name: &str, wcid: u32, stack: Option<u32>| InventoryItemView {
            guid: Guid(guid),
            name: name.into(),
            wcid: Some(wcid),
            container: pack,
            category: "item".into(),
            stack_count: stack,
            max_stack_size: stack.map(|_| 100),
            use_capability: ItemUseCapabilityView::Targeted,
        };

        let mut before = BTreeMap::new();
        before.insert(Guid(1), mk(1, "Pyreal", 273, Some(1000)));
        before.insert(Guid(2), mk(2, "Brimstone", 753, Some(4)));
        before.insert(Guid(3), mk(3, "Acid Infusion", 5322, Some(1)));

        let mut after = BTreeMap::new();
        after.insert(Guid(1), mk(1, "Pyreal", 273, Some(1000))); // unchanged sibling
        after.insert(Guid(2), mk(2, "Brimstone", 753, Some(3))); // stack decremented
        after.insert(Guid(4), mk(4, "Acid Oil", 5330, Some(1))); // newly spawned
        // Guid(3) consumed/removed

        let (spawned, updated, removed) = diff_carried_items(&before, &after);
        assert_eq!(spawned.len(), 1);
        assert_eq!(spawned[0].guid, Guid(4));
        assert_eq!(spawned[0].container, pack);

        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].guid, Guid(2));
        assert_eq!(updated[0].previous_stack_count, Some(4));
        assert_eq!(updated[0].stack_count, Some(3));

        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].guid, Guid(3));
        assert_eq!(removed[0].name, "Acid Infusion");
        assert_eq!(removed[0].previous_stack_count, Some(1));
    }

    #[test]
    fn project_cell_topology_distinguishes_walkable_doorways_from_windows_ceilings_and_transoms() {
        let room_a = Guid(0x02EF_0393);
        let room_b = Guid(0x02EF_0394);
        let window_room = Guid(0x02EF_0395);
        let ceiling_room = Guid(0x02EF_03C0);
        let transom_room = Guid(0x02EF_03A5);

        let quad = |x0: f32, x1: f32, z0: f32, z1: f32| {
            vec![
                Vector3::new(x0, 10.0, z0),
                Vector3::new(x1, 10.0, z0),
                Vector3::new(x1, 10.0, z1),
                Vector3::new(x0, 10.0, z1),
            ]
        };

        let raw = vec![
            holtburger_world::CellTopology {
                cell_id: room_a,
                origin: Vector3::new(0.0, 0.0, 12.0),
                seen_outside: false,
                visible_cells: vec![room_b, window_room, ceiling_room, transom_room],
                portals: vec![
                    // Standard floor-level doorway (2.4m wide, 3.0m tall, sill at 12.0).
                    holtburger_world::CellPortalTopology {
                        other_cell_id: Some(room_b),
                        is_outdoor: false,
                        center: Vector3::new(1.2, 10.0, 13.5),
                        vertices: quad(0.0, 2.4, 12.0, 15.0),
                    },
                    // Elevated window (+1.0m sill above floor).
                    holtburger_world::CellPortalTopology {
                        other_cell_id: Some(window_room),
                        is_outdoor: false,
                        center: Vector3::new(5.0, 10.0, 14.0),
                        vertices: quad(4.1, 5.9, 13.0, 15.0),
                    },
                    // Horizontal ceiling opening (height = 0.0).
                    holtburger_world::CellPortalTopology {
                        other_cell_id: Some(ceiling_room),
                        is_outdoor: false,
                        center: Vector3::new(0.0, 0.0, 18.0),
                        vertices: vec![
                            Vector3::new(-2.0, -2.0, 18.0),
                            Vector3::new(2.0, -2.0, 18.0),
                            Vector3::new(2.0, 2.0, 18.0),
                            Vector3::new(-2.0, 2.0, 18.0),
                        ],
                    },
                    // High narrow transom sliver (height = 0.4m).
                    holtburger_world::CellPortalTopology {
                        other_cell_id: Some(transom_room),
                        is_outdoor: false,
                        center: Vector3::new(1.2, 10.0, 17.8),
                        vertices: quad(0.0, 2.4, 17.6, 18.0),
                    },
                    // Outdoor doorway exiting a building.
                    holtburger_world::CellPortalTopology {
                        other_cell_id: None,
                        is_outdoor: true,
                        center: Vector3::new(1.2, 0.0, 13.5),
                        vertices: quad(0.0, 2.4, 12.0, 15.0),
                    },
                ],
            },
            holtburger_world::CellTopology {
                cell_id: room_b,
                origin: Vector3::new(0.0, 20.0, 12.0),
                seen_outside: false,
                visible_cells: vec![room_a],
                portals: vec![],
            },
            holtburger_world::CellTopology {
                cell_id: window_room,
                origin: Vector3::new(5.0, 20.0, 12.0),
                seen_outside: false,
                visible_cells: vec![room_a],
                portals: vec![],
            },
        ];

        let projected = project_cell_topology(raw, None);
        let portals = &projected[0].portals;
        assert!(
            portals[0].walkable,
            "floor-level doorway should be walkable"
        );
        assert_eq!(portals[0].traversal, PortalTraversalKind::Walk);
        assert_eq!(portals[0].drop_height, None);
        assert!((portals[0].floor_center.z - 12.15).abs() < 1e-4);
        assert!((portals[0].height - 3.0).abs() < 1e-4);
        assert!((portals[0].width - 2.4).abs() < 1e-4);

        assert!(
            !portals[1].walkable,
            "elevated window (+1.0m sill) must not be walkable"
        );
        assert_eq!(portals[1].traversal, PortalTraversalKind::None);
        assert!(
            !portals[2].walkable,
            "horizontal ceiling hole must not be walkable"
        );
        assert_eq!(portals[2].traversal, PortalTraversalKind::None);
        assert!(
            !portals[3].walkable,
            "0.4m transom sliver must not be walkable"
        );
        assert_eq!(portals[3].traversal, PortalTraversalKind::None);
        assert!(
            portals[4].walkable,
            "outdoor building doorway should be walkable"
        );
        assert_eq!(portals[4].traversal, PortalTraversalKind::Walk);
        assert!(portals[4].other_cell_id.is_none());

        let floor_drop_room = Guid(0x02ef_0117);
        let projected_drop = project_cell_topology(
            vec![
                holtburger_world::CellTopology {
                    cell_id: room_a,
                    origin: Vector3::new(110.0, -80.0, -18.0),
                    seen_outside: false,
                    visible_cells: vec![floor_drop_room],
                    portals: vec![holtburger_world::CellPortalTopology {
                        other_cell_id: Some(floor_drop_room),
                        is_outdoor: false,
                        center: Vector3::new(110.0, -80.0, -18.0),
                        vertices: vec![
                            Vector3::new(115.0, -85.0, -18.0),
                            Vector3::new(115.0, -75.0, -18.0),
                            Vector3::new(105.0, -75.0, -18.0),
                            Vector3::new(105.0, -85.0, -18.0),
                        ],
                    }],
                },
                holtburger_world::CellTopology {
                    cell_id: floor_drop_room,
                    origin: Vector3::new(110.0, -80.0, -24.0),
                    seen_outside: false,
                    visible_cells: vec![room_a],
                    portals: vec![holtburger_world::CellPortalTopology {
                        other_cell_id: Some(room_a),
                        is_outdoor: false,
                        center: Vector3::new(110.0, -80.0, -18.0),
                        vertices: vec![
                            Vector3::new(115.0, -85.0, -18.0),
                            Vector3::new(115.0, -75.0, -18.0),
                            Vector3::new(105.0, -75.0, -18.0),
                            Vector3::new(105.0, -85.0, -18.0),
                        ],
                    }],
                },
            ],
            None,
        );
        assert!(
            !projected_drop[0].portals[0].walkable,
            "6m downward horizontal pit opening requires jumping off edge protection"
        );
        assert_eq!(
            projected_drop[0].portals[0].traversal,
            PortalTraversalKind::Drop
        );
        assert!(
            (projected_drop[0].portals[0].drop_height.unwrap_or(0.0) - 6.0).abs() < 1e-4,
            "dropHeight should report 6.0m"
        );
        assert!(
            !projected_drop[1].portals[0].walkable,
            "upward horizontal ceiling opening 6m overhead must not be walkable"
        );
        assert_eq!(
            projected_drop[1].portals[0].traversal,
            PortalTraversalKind::None
        );
    }

    #[test]
    fn project_cell_topology_classifies_vertical_pit_drops_and_ramps_using_floor_probes() {
        let south_ledge = Guid(0x02ef_0128);
        let air_pit = Guid(0x02ef_0127);
        let ramp_cell = Guid(0x02ef_0121);
        let lower_hall = Guid(0x02ef_0115);

        let pit_portal_verts = vec![
            Vector3::new(105.0, -85.0, -18.0),
            Vector3::new(115.0, -85.0, -18.0),
            Vector3::new(115.0, -85.0, -12.0),
            Vector3::new(105.0, -85.0, -12.0),
        ];
        let ramp_portal_verts = vec![
            Vector3::new(98.0, -95.0, -24.0),
            Vector3::new(102.0, -95.0, -24.0),
            Vector3::new(102.0, -95.0, -21.0),
            Vector3::new(98.0, -95.0, -21.0),
        ];

        let raw = vec![
            holtburger_world::CellTopology {
                cell_id: south_ledge,
                origin: Vector3::new(110.0, -90.0, -18.0),
                seen_outside: false,
                visible_cells: vec![air_pit],
                portals: vec![holtburger_world::CellPortalTopology {
                    other_cell_id: Some(air_pit),
                    is_outdoor: false,
                    center: Vector3::new(110.0, -85.0, -15.0),
                    vertices: pit_portal_verts.clone(),
                }],
            },
            holtburger_world::CellTopology {
                cell_id: air_pit,
                origin: Vector3::new(110.0, -80.0, -18.0),
                seen_outside: false,
                visible_cells: vec![south_ledge],
                portals: vec![holtburger_world::CellPortalTopology {
                    other_cell_id: Some(south_ledge),
                    is_outdoor: false,
                    center: Vector3::new(110.0, -85.0, -15.0),
                    vertices: pit_portal_verts,
                }],
            },
            holtburger_world::CellTopology {
                cell_id: ramp_cell,
                origin: Vector3::new(100.0, -100.0, -18.0),
                seen_outside: false,
                visible_cells: vec![lower_hall],
                portals: vec![holtburger_world::CellPortalTopology {
                    other_cell_id: Some(lower_hall),
                    is_outdoor: false,
                    center: Vector3::new(100.0, -95.0, -22.5),
                    vertices: ramp_portal_verts,
                }],
            },
            holtburger_world::CellTopology {
                cell_id: lower_hall,
                origin: Vector3::new(100.0, -90.0, -24.0),
                seen_outside: false,
                visible_cells: vec![ramp_cell],
                portals: vec![],
            },
        ];

        let projected = project_cell_topology_with_probe(raw, |cell_id, _x, y, _start_z| {
            let z = if cell_id == south_ledge || (y < -85.0 && y > -94.0) {
                -18.0
            } else if cell_id == air_pit {
                -24.0
            } else if cell_id == ramp_cell {
                -23.75
            } else {
                -24.0
            };
            Some(FloorProbeSample {
                z,
                normal_z: 1.0,
                cell_id: Some(cell_id),
            })
        });

        let ledge_to_pit = &projected[0].portals[0];
        assert!(!ledge_to_pit.walkable);
        assert_eq!(ledge_to_pit.traversal, PortalTraversalKind::Drop);
        assert!((ledge_to_pit.drop_height.unwrap_or(0.0) - 6.0).abs() < 1e-4);

        let pit_to_ledge = &projected[1].portals[0];
        assert!(!pit_to_ledge.walkable);
        assert_eq!(pit_to_ledge.traversal, PortalTraversalKind::None);
        assert_eq!(pit_to_ledge.drop_height, None);

        let ramp_to_hall = &projected[2].portals[0];
        assert!(ramp_to_hall.walkable);
        assert_eq!(ramp_to_hall.traversal, PortalTraversalKind::Walk);
        assert_eq!(ramp_to_hall.drop_height, None);
    }

    #[test]
    fn project_cell_topology_classifies_shared_origin_ascending_staircase_portals_as_walkable() {
        // Mirrors the real Mines of Despair underground bunker staircase (`0xC7210100..0xC7210103`),
        // where all cells share `origin.z = 216.0` and a 38.6 deg walkable staircase (`normal_z = 0.781`)
        // crosses vertical, angled (`height = 0.60`), and horizontal (`height = 0.0`) cell portals.
        let bottom = Guid(0xc721_0100);
        let mid_low = Guid(0xc721_0102);
        let mid_high = Guid(0xc721_0101);
        let top = Guid(0xc721_0103);
        let shared_origin = Vector3::new(12.0, 36.0, 216.0);

        let vertical_stair_verts = vec![
            Vector3::new(8.9, 31.5, 210.8),
            Vector3::new(10.9, 31.5, 210.8),
            Vector3::new(10.9, 31.5, 215.2),
            Vector3::new(8.9, 31.5, 215.2),
        ];
        let angled_stair_verts = vec![
            Vector3::new(9.0, 35.0, 215.2),
            Vector3::new(14.5, 35.0, 215.2),
            Vector3::new(14.5, 35.0, 215.8),
            Vector3::new(9.0, 35.0, 215.8),
        ];
        let horizontal_stair_verts = vec![
            Vector3::new(9.0, 35.0, 216.0),
            Vector3::new(14.5, 35.0, 216.0),
            Vector3::new(14.5, 36.0, 216.0),
            Vector3::new(9.0, 36.0, 216.0),
        ];

        let raw = vec![
            holtburger_world::CellTopology {
                cell_id: bottom,
                origin: shared_origin,
                seen_outside: false,
                visible_cells: vec![mid_low],
                portals: vec![holtburger_world::CellPortalTopology {
                    other_cell_id: Some(mid_low),
                    is_outdoor: false,
                    center: Vector3::new(9.9, 31.5, 213.0),
                    vertices: vertical_stair_verts.clone(),
                }],
            },
            holtburger_world::CellTopology {
                cell_id: mid_low,
                origin: shared_origin,
                seen_outside: false,
                visible_cells: vec![bottom, mid_high],
                portals: vec![
                    holtburger_world::CellPortalTopology {
                        other_cell_id: Some(bottom),
                        is_outdoor: false,
                        center: Vector3::new(9.9, 31.5, 213.0),
                        vertices: vertical_stair_verts,
                    },
                    holtburger_world::CellPortalTopology {
                        other_cell_id: Some(mid_high),
                        is_outdoor: false,
                        center: Vector3::new(11.65, 35.06, 215.5),
                        vertices: angled_stair_verts.clone(),
                    },
                ],
            },
            holtburger_world::CellTopology {
                cell_id: mid_high,
                origin: shared_origin,
                seen_outside: false,
                visible_cells: vec![mid_low, top],
                portals: vec![
                    holtburger_world::CellPortalTopology {
                        other_cell_id: Some(mid_low),
                        is_outdoor: false,
                        center: Vector3::new(11.65, 35.06, 215.5),
                        vertices: angled_stair_verts,
                    },
                    holtburger_world::CellPortalTopology {
                        other_cell_id: Some(top),
                        is_outdoor: false,
                        center: Vector3::new(11.65, 35.5, 216.0),
                        vertices: horizontal_stair_verts.clone(),
                    },
                ],
            },
            holtburger_world::CellTopology {
                cell_id: top,
                origin: shared_origin,
                seen_outside: false,
                visible_cells: vec![mid_high],
                portals: vec![holtburger_world::CellPortalTopology {
                    other_cell_id: Some(mid_high),
                    is_outdoor: false,
                    center: Vector3::new(11.65, 35.5, 216.0),
                    vertices: horizontal_stair_verts,
                }],
            },
        ];

        let projected = project_cell_topology_with_probe(raw, |cell_id, _x, y, _start_z| {
            // Smooth 38.6 deg stair ramp rising with +y: z = 210.43 at y=31.1 -> 211.40 at y=31.9 -> 214.15 at y=35.06.
            let z = if y < 31.3 {
                210.43
            } else if y < 31.7 {
                210.92
            } else if y < 33.0 {
                211.40
            } else {
                214.15
            };
            Some(FloorProbeSample {
                z,
                normal_z: 0.781,
                cell_id: Some(cell_id),
            })
        });

        assert_eq!(projected[0].portals[0].traversal, PortalTraversalKind::Walk);
        assert!(projected[0].portals[0].walkable);
        assert_eq!(projected[1].portals[0].traversal, PortalTraversalKind::Walk);
        assert_eq!(projected[1].portals[1].traversal, PortalTraversalKind::Walk);
        assert!(
            (projected[1].portals[1].floor_center.z - (214.15 + PORTAL_FLOOR_CENTER_LIFT)).abs()
                < 1e-3
        );
        assert_eq!(projected[2].portals[0].traversal, PortalTraversalKind::Walk);
        assert_eq!(projected[2].portals[1].traversal, PortalTraversalKind::Walk);
        assert_eq!(projected[3].portals[0].traversal, PortalTraversalKind::Walk);
    }

    #[test]
    fn ray_intersects_vertical_cylinder_detects_blocking_door_and_skips_miss() {
        let door_base = Vector3::new(10.0, 0.0, 0.0);
        let dir_x = Vector3::new(1.0, 0.0, 0.0);
        let hit = ray_intersects_vertical_cylinder(
            Vector3::new(0.0, 0.0, 1.2),
            dir_x,
            20.0,
            door_base,
            DYNAMIC_DOOR_RAY_RADIUS,
            DYNAMIC_DOOR_RAY_HEIGHT,
        );
        let (t, normal) = hit.expect("ray through closed door should hit");
        assert!((t - (10.0 - DYNAMIC_DOOR_RAY_RADIUS)).abs() < 1e-4);
        assert!((normal.x - (-1.0)).abs() < 1e-4);

        // Ray passing above the door height misses cleanly.
        assert!(
            ray_intersects_vertical_cylinder(
                Vector3::new(0.0, 0.0, 5.0),
                dir_x,
                20.0,
                door_base,
                DYNAMIC_DOOR_RAY_RADIUS,
                DYNAMIC_DOOR_RAY_HEIGHT,
            )
            .is_none()
        );
        // Ray stopping before the door misses cleanly.
        assert!(
            ray_intersects_vertical_cylinder(
                Vector3::new(0.0, 0.0, 1.2),
                dir_x,
                5.0,
                door_base,
                DYNAMIC_DOOR_RAY_RADIUS,
                DYNAMIC_DOOR_RAY_HEIGHT,
            )
            .is_none()
        );
    }

    #[test]
    fn normalize_chat_text_converts_unicode_punctuation_to_ascii() {
        assert_eq!(
            normalize_chat_text("Opening portal \u{2014} hop in\u{2026} \u{201C}now\u{201D} \u{2018}ok\u{2019}\u{00A0}\u{2013} go!".into()),
            "Opening portal -- hop in... \"now\" 'ok' - go!"
        );
        assert_eq!(
            normalize_chat_text("Plain ASCII 123".into()),
            "Plain ASCII 123"
        );
    }
}
