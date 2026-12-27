//! Public Live API wire contract shared across REST, OpenAPI 3.1, WebSocket, and V8 scripting.

use std::collections::BTreeMap;

use holtburger_common::position::WorldPosition;
use holtburger_common::{Guid, Quaternion, Vector3};
use holtburger_content::spells::SpellComponentCategory;
use holtburger_core::client::inventory::component_targets::ComponentTargetChanges;
use holtburger_core::client::inventory_plan::InventoryIntent;
use holtburger_core::client::movement_types::{Gait, LateralMotion, LongitudinalMotion, Turn};
use holtburger_core::client::recall::RecallDestination;
use holtburger_core::client::steering::{
    LocalNavigationFinished, LocalSteeringRequest, LocalSteeringStatus,
};
use holtburger_core::client::targeted_jump::{
    TargetedJumpFinished, TargetedJumpStatus, TargetedJumpUnreachableReason,
};
use holtburger_core::client::trade::TradeRequest;
use holtburger_core::client::types::{
    BusyOperationKind, ChatChannelDestination, ChatChannelKind, ChatSpeakerKind, ChatTellTarget,
    ClientCharacterSummary, ClientCombatControlState, ClientWorldActivationCause, SpellCastAim,
};
use holtburger_core::client::vendor_transaction::{VendorFillDetails, VendorFillOptions};
use holtburger_world::vendor::{VendorDraft, VendorPurchase};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hooks::{
    ApiError, HudChatRulesUpsertRequest, HudMarkersUpsertRequest, HudPlayCueRequest,
    HudStatusPanel, HudToastRequest, HudWaypointInput, HudWaypointView, UiPrintRequest, WorldPoint,
};
use crate::housing_views::{
    HousingCommandSpec, HousingCrystalInfoView, HousingManagementResultView,
    HousingPaymentPreviewView, HousingPaymentPurposeSpec, HousingPaymentResultView,
    HousingPreviewOperationSpec, HousingQueryOutcome, HousingView,
};
use crate::sheet_views::{
    CharacterTitleOutcome, ContractsView, ProgressionCommandSpec, ProgressionFeedbackView,
    ProgressionOutcome, ProgressionPreview,
};

/// Semantic version of the Live API wire contract under `/v1/...`.
///
/// Versioning policy (no URL path bumps for additive changes):
/// - Bump **minor** (`1.x.0`) when adding routes, commands, previews, events, topics, capabilities,
///   or optional fields.
/// - Bump **patch** (`1.x.y`) for non-structural contract bug fixes or schema documentation updates.
/// - Bump **major** (`2.0.0`) only for breaking wire changes.
///
/// Whenever the wire contract or `agent_guide.md` changes, run `npm run generate:live-api-docs`
/// to regenerate `openapi.json`, `API_REFERENCE.md`, `live-api.d.ts`, and the site reference.
pub const LIVE_API_VERSION: &str = "2.1.0";
/// Hard upper bound for automation `drive-pulse` commands (5 seconds).
pub const MAX_DRIVE_PULSE_MS: u32 = 5_000;
/// Default wait timeout for `wait: settled` commands when `timeoutMs` is omitted (10 seconds).
pub const DEFAULT_WAIT_TIMEOUT_MS: u32 = 10_000;
/// Default wait timeout for `recall` commands when `timeoutMs` is omitted (25 seconds, covering
/// retail's ~15s lifestone/marketplace recall channel plus portal-space transition).
pub const DEFAULT_RECALL_WAIT_TIMEOUT_MS: u32 = 25_000;
/// Hard upper bound for `wait: settled` and long-poll `waitMs` (30 seconds).
pub const MAX_WAIT_TIMEOUT_MS: u32 = 30_000;

/// Coarse client lifecycle phase identifier shared identically across discovery records,
/// `GET /v1/info`, and settlement outcomes (`"in-world"`, `"portal-space"`, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LifecyclePhase {
    Connecting,
    Authenticating,
    CharacterSelection,
    EnteringWorld,
    PortalSpace,
    InWorld,
    LoggingOut,
    Exiting,
}

impl LifecyclePhase {
    /// Kebab-case phase identifier matching serialized JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Authenticating => "authenticating",
            Self::CharacterSelection => "character-selection",
            Self::EnteringWorld => "entering-world",
            Self::PortalSpace => "portal-space",
            Self::InWorld => "in-world",
            Self::LoggingOut => "logging-out",
            Self::Exiting => "exiting",
        }
    }
}

impl std::fmt::Display for LifecyclePhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Detailed client lifecycle state advertised in `ApiInfo.lifecycleDetail` and `lifecycle` events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum LifecyclePhaseView {
    Connecting,
    Authenticating,
    #[serde(rename_all = "camelCase")]
    CharacterSelection {
        max_slots: u32,
        characters: Vec<ClientCharacterSummary>,
        rejection: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    EnteringWorld {
        character_guid: Guid,
    },
    #[serde(rename_all = "camelCase")]
    PortalSpace {
        world_generation: u64,
        cause: ClientWorldActivationCause,
    },
    InWorld,
    LoggingOut,
    #[serde(rename_all = "camelCase")]
    Exiting {
        reason: String,
    },
}

impl LifecyclePhaseView {
    /// Coarse lifecycle phase enum matching the serialized `kind` tag.
    pub const fn phase(&self) -> LifecyclePhase {
        match self {
            Self::Connecting => LifecyclePhase::Connecting,
            Self::Authenticating => LifecyclePhase::Authenticating,
            Self::CharacterSelection { .. } => LifecyclePhase::CharacterSelection,
            Self::EnteringWorld { .. } => LifecyclePhase::EnteringWorld,
            Self::PortalSpace { .. } => LifecyclePhase::PortalSpace,
            Self::InWorld => LifecyclePhase::InWorld,
            Self::LoggingOut => LifecyclePhase::LoggingOut,
            Self::Exiting { .. } => LifecyclePhase::Exiting,
        }
    }
}

/// Top-level metadata returned by `GET /v1/info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiInfo {
    pub api_version: String,
    /// Deterministic 16-hex-char fingerprint of the canonicalized OpenAPI 3.1 contract
    /// (matches `GET /v1/openapi.json`'s `ETag`). Changes automatically whenever any route,
    /// command, preview, event, or schema field changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_hash: Option<String>,
    pub client: String,
    pub capabilities: Vec<String>,
    /// Coarse lifecycle phase string (`"in-world"`, `"portal-space"`, etc.), unified with discovery records.
    pub lifecycle: LifecyclePhase,
    /// Full tagged lifecycle payload carrying phase-specific metadata (e.g. character slots or portal cause).
    pub lifecycle_detail: LifecyclePhaseView,
    pub world_generation: u64,
    pub world_name: Option<String>,
    pub account_name: String,
    pub character_guid: Option<Guid>,
    pub character_name: Option<String>,
    pub automation_paused: bool,
    /// Whether physical dynamic-entity obstruction (doors/creatures) is active for local movement.
    pub entity_collision_enabled: bool,
    pub latest_event_seq: u64,
}

/// Active server confirmation dialog requiring explicit acceptance or denial.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmationView {
    pub request_id: u64,
    pub confirmation_type: holtburger_common::ConfirmationType,
    pub context: u32,
    pub text: String,
}

/// Outdoor AC map coordinates corresponding to an outdoor `WorldPosition`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutdoorCoordsView {
    /// Signed unbiased latitude in degrees (North positive, South negative).
    pub lat: f32,
    /// Signed unbiased longitude in degrees (East positive, West negative).
    pub lon: f32,
    /// Elevation in world meters (`coords.z`).
    pub alt: f32,
    /// Standard AC map notation (e.g. `"42.3N, 15.8E"`).
    pub label: String,
}

/// Physical surface-contact classification for the local player's runtime body (`GET /v1/self`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ContactStateView {
    /// Contact has not been classified yet (for example in reduced `Navigation` mode or before the
    /// first physics solve).
    Unknown,
    /// Player body is currently airborne (jumping or falling).
    Airborne,
    /// Player body is contacting a slope steeper than the walkable threshold and sliding down it.
    Sliding,
    /// Player body is supported on a walkable floor or terrain surface.
    Grounded,
}

/// Current local-player vitals, pose, combat stance, busy state, and economy summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SelfView {
    pub guid: Guid,
    pub name: Option<String>,
    /// Local simulated runtime pose (falls back to server-authoritative pose when absent).
    pub position: Option<WorldPosition>,
    /// Last server-authoritative player position (`Entity::position`).
    pub authoritative_position: Option<WorldPosition>,
    /// Outdoor AC map coordinates when outdoors; `null` indoors or when position is unavailable.
    pub outdoor_coords: Option<OutdoorCoordsView>,
    /// Current facing heading in AC radians (`0 = West`, `PI/2 = North`, `PI = East`,
    /// `3*PI/2 = South`, increasing clockwise).
    pub heading: Option<f32>,
    pub health: u32,
    pub health_max: u32,
    pub stamina: u32,
    pub stamina_max: u32,
    pub mana: u32,
    pub mana_max: u32,
    pub pyreals: Option<u32>,
    pub burden: Option<f32>,
    pub combat_mode: String,
    pub busy: Option<BusyOperationKind>,
    pub confirmation: Option<ConfirmationView>,
    pub spell_cast_target: Option<Guid>,
    /// Whether the server requires carried spell components for casting (`false` when
    /// `PropertyBool::SpellComponentsRequired = false` is replicated for componentless casting).
    pub spell_components_required: bool,
    pub navigation: Option<LocalSteeringStatus>,
    /// Active queued or in-flight targeted jump, if any.
    pub jump: Option<TargetedJumpStatus>,
    /// Whether the local player's physical body is currently airborne.
    pub airborne: bool,
    /// Current surface-contact state (`"grounded"`, `"sliding"`, `"airborne"`, or `"unknown"`).
    /// Useful for distinguishing steep-slope sliding from flat-ground obstacles after `steer` stalls.
    pub contact: ContactStateView,
    pub server_time: Option<f64>,
}

/// Filter parameters for `GET /v1/entities` and `ApiQuery::Entities`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntityFilter {
    /// Maximum distance in meters from the local player.
    #[serde(default)]
    pub max_distance: Option<f32>,
    /// Comma-separated entity categories to include: `player`, `npc`, `vendor`, `monster`,
    /// `weapon`, `apparel`, `container`, `item`, `consumable`, `money`, `key`, `writable`,
    /// `healing_kit`, `mana_stone`, `door`, `portal`, `life_stone`, `chest`, `corpse`, `wand`,
    /// `tool`, `static_object`, `unknown`. Note: puzzle levers, switches, and triggers do not have
    /// a dedicated category and often appear under `door`, `item`, `static_object`, or `unknown`.
    #[serde(default)]
    pub category: Option<String>,
    /// Case-insensitive substring match against the entity name.
    #[serde(default)]
    pub name: Option<String>,
    /// Exact Weenie Class ID (WCID) filter.
    #[serde(default)]
    pub wcid: Option<u32>,
    /// Restrict results to entities directly contained inside this container GUID (e.g. a backpack
    /// or `InventoryView.openWorldContainer`).
    #[serde(default)]
    pub container: Option<Guid>,
    /// Maximum number of nearest entities to return (results are sorted by ascending `distanceToSelf`).
    #[serde(default)]
    pub limit: Option<usize>,
    /// When `true`, attaches derived gameplay `facts` (including `blocksMovement`, `isOpen`, `isLocked`,
    /// `useCapability`) to each returned `EntitySummary`, avoiding N+1 `entity-detail` round-trips.
    #[serde(default)]
    pub include_facts: bool,
    /// When `true`, restricts results to independent world-placed non-projectile entities
    /// (`container == null && wielder == null`, excluding carried/wielded gear, parent-attached
    /// child objects such as monster-held weapons, and in-flight spell/missile projectiles)
    /// before applying `limit`.
    #[serde(default)]
    pub world_only: bool,
}

/// Compact summary row returned by `GET /v1/entities`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EntitySummary {
    pub guid: Guid,
    pub name: String,
    pub wcid: Option<u32>,
    pub category: String,
    pub is_hostile: bool,
    /// True when this living entity's active motion (`stickyTarget` or `MoveToObject` /
    /// `TurnToObject` directive) is currently targeting the local player.
    pub is_targeting_self: bool,
    pub is_dead: bool,
    pub is_vendor: bool,
    /// True when server-authored item properties mark this entity as a rare drop (purple rare
    /// icon underlay `0x06005B0C` in `CreateObject`, or positive `RareId`).
    pub is_rare: bool,
    /// Last server-authoritative entity position (`Entity::position`).
    pub position: WorldPosition,
    /// Simulated/rendered spatial body pose (`SpatialScene`), or `null` when contained, equipped,
    /// or without a registered spatial body.
    pub body_position: Option<WorldPosition>,
    pub distance_to_self: Option<f32>,
    /// Target health fraction in `[0.0, 1.0]`; `null` on remote creatures until selected/targeted
    /// (retail AC only reports creature health on demand).
    pub health_fraction: Option<f32>,
    pub stack_count: Option<u32>,
    pub container: Option<Guid>,
    pub wielder: Option<Guid>,
    /// Non-default visual scale factor (`DefaultScale`), omitted when equal to `1.0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    /// Derived client gameplay facts (populated on `GET /v1/entities` when `includeFacts=true`,
    /// and always populated on `GET /v1/entities/{guid}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<EntityFactsView>,
}

/// Non-retail / custom-server raw property maps keyed by decimal numeric property ID.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UnknownEntityPropertiesView {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ints: BTreeMap<String, i32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub int64s: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub floats: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bools: BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub strings: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dids: BTreeMap<String, Guid>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub iids: BTreeMap<String, Guid>,
}

/// Full raw `WorldObject` property maps keyed by canonical property name.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EntityPropertiesView {
    pub ints: BTreeMap<String, i32>,
    pub int64s: BTreeMap<String, i64>,
    pub floats: BTreeMap<String, f64>,
    pub bools: BTreeMap<String, bool>,
    pub strings: BTreeMap<String, String>,
    pub dids: BTreeMap<String, Guid>,
    pub iids: BTreeMap<String, Guid>,
    /// Custom-server / non-retail properties keyed by decimal numeric property ID; omitted when empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown: Option<UnknownEntityPropertiesView>,
}

pub use holtburger_world::entity_facts::LockToolFacts as LockToolView;
pub use holtburger_world::item_use::ItemUseCapability as ItemUseCapabilityView;

/// Derived client gameplay facts on an entity (`EntityDetail.facts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EntityFactsView {
    pub use_capability: ItemUseCapabilityView,
    /// Lock state when known from appraisal (`PropertyBool::Locked`) or a failed-open lock sound;
    /// `null` before appraisal or an open attempt.
    pub is_locked: Option<bool>,
    /// Lockpicking resistance (`PropertyInt::ResistLockpick`) when the entity is known to be
    /// locked (`isLocked == true`) and appraised; omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_difficulty: Option<i32>,
    /// Open state on doors and containers. On world-placed doors this is derived from live
    /// `!blocksMovement` (since remote lever/timer toggles update `PhysicsState::ETHEREAL` without
    /// re-broadcasting appraised `PropertyBool::Open`); on non-door containers it uses
    /// `PropertyBool::Open` when present.
    pub is_open: Option<bool>,
    /// `true` when the entity is physically solid to dynamic collision; flips to `false` when a
    /// door opens or an object becomes ethereal/hidden.
    pub blocks_movement: bool,
    /// `true` when this world-placed entity has `PhysicsState::REPORT_COLLISIONS` active (not
    /// hidden). Combined with `!blocksMovement` on a non-portal/non-door `static_object`, this
    /// identifies visible server collision-trigger volumes such as lava hotspots (`"Mag-Ma!"`)
    /// and visible pressure plates, distinguishing them from passive decorative props.
    pub reports_collisions: bool,
    pub lock_tool: Option<LockToolView>,
    pub owned_by_player: bool,
    pub can_pick_up: bool,
    pub world_container_content: bool,
    pub can_receive_give: bool,
    pub can_trade: bool,
    pub can_offer_trade: bool,
    pub is_hostile: bool,
    pub is_corpse: bool,
    pub corpse_open: bool,
    pub item_capacity: Option<u32>,
    pub pack_capacity: Option<u32>,
    pub summon_owner: Option<Guid>,
}

/// Decoded weapon combat stats (`EntityDetail.weaponProfile`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WeaponProfileView {
    /// Raw `DamageType` bitmask from the server weapon profile.
    pub damage_type: u32,
    /// Decoded kebab-case `DamageType` flag names (e.g. `["fire"]`, `["slash", "pierce"]`, `["base"]`).
    pub damage_types: Vec<String>,
    pub weapon_time: u32,
    /// Numeric `SkillType` ID from the server weapon profile.
    pub weapon_skill: u32,
    /// Decoded `SkillType` variant name matching `/v1/self/sheet` and appraisal (e.g. `"LightWeapons"`, `"MissileWeapons"`).
    pub weapon_skill_name: Option<String>,
    pub damage: u32,
    pub damage_variance: f64,
    pub damage_mod: f64,
    pub weapon_length: f64,
    pub max_velocity: f64,
    pub weapon_offense: f64,
    pub max_velocity_estimated: u32,
}

/// One page entry inside a book, note, or scroll (`EntityDetail.book.pages`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BookPageView {
    /// Zero-based page index accepted by `read-book-page`.
    pub index: u32,
    pub author_name: String,
    /// Page body text once fetched (`null` when only page metadata has arrived so far).
    pub text: Option<String>,
}

/// Authoritative book, note, or scroll contents populated after opening (`use-entity` / `use-item`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BookView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inscription: Option<String>,
    pub page_count: usize,
    pub pages: Vec<BookPageView>,
}

/// Detailed entity view returned by `GET /v1/entities/{guid}`.
///
/// Flattens [`EntitySummary`] fields (including `guid`, `name`, `position`, and `facts`) directly
/// at the top level alongside appraisal profiles, cached `inspection`, opened `book` contents,
/// and optional raw `properties`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EntityDetail {
    #[serde(flatten)]
    pub summary: EntitySummary,
    /// Full server appraisal inspection view, populated once this entity has received a
    /// successful server appraisal (`request-appraisal`); `null` before appraisal.
    pub inspection: Option<ObjectInspectionView>,
    pub armor_profile: Option<Value>,
    pub creature_profile: Option<Value>,
    pub weapon_profile: Option<WeaponProfileView>,
    pub spell_book: Vec<u32>,
    /// Opened book/note/scroll metadata and fetched pages, populated after opening the object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub book: Option<BookView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<EntityPropertiesView>,
}

/// Agent-friendly summary of one carried item inside a container (`ContainerView.items`),
/// spawned by crafting (`ItemUseOutcome.spawnedItems`), or created by splitting (`InventoryOutcome.createdItem`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InventoryItemView {
    pub guid: Guid,
    pub name: String,
    pub wcid: Option<u32>,
    /// Direct containing inventory/pack GUID.
    pub container: Guid,
    pub category: String,
    pub stack_count: Option<u32>,
    pub max_stack_size: Option<u32>,
    /// True when server-authored item properties mark this item as a rare drop (purple rare
    /// icon underlay `0x06005B0C` in `CreateObject`, or positive `RareId`).
    pub is_rare: bool,
    pub use_capability: ItemUseCapabilityView,
}

/// Carried item whose stack count, name, or container changed during a `use-item` command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InventoryItemDeltaView {
    pub guid: Guid,
    pub name: String,
    pub wcid: Option<u32>,
    pub container: Guid,
    pub previous_stack_count: Option<u32>,
    pub stack_count: Option<u32>,
}

/// Carried item consumed or removed from inventory during a `use-item` command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemovedInventoryItemView {
    pub guid: Guid,
    pub name: String,
    pub wcid: Option<u32>,
    pub container: Guid,
    pub previous_stack_count: Option<u32>,
}

/// Carried container and its direct contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContainerView {
    pub guid: Guid,
    pub name: Option<String>,
    pub item_capacity: Option<u32>,
    pub pack_capacity: Option<u32>,
    pub items: Vec<InventoryItemView>,
    /// Number of server-announced items inside this container whose `CreateObject` descriptions
    /// have not materialized yet (`0` once all container contents are populated).
    pub pending_item_count: usize,
}

pub use holtburger_world::projectile_supply::ProjectileSupply as ProjectileSupplyView;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InventoryView {
    pub pyreals: Option<u32>,
    pub burden: Option<f32>,
    /// Carried containers plus the currently open world container (`openWorldContainer`), if any.
    pub containers: Vec<ContainerView>,
    pub open_world_container: Option<Guid>,
    pub projectile_supply: ProjectileSupplyView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EquippedItemView {
    pub guid: Guid,
    pub name: Option<String>,
    pub equip_mask: u32,
    /// Decoded kebab-case `EquipMask` slot names (e.g. `["melee-weapon"]`, `["caster"]`, `["chest-armor"]`).
    pub slots: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EquipmentView {
    pub items: Vec<EquippedItemView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CombatView {
    pub combat_mode: String,
    pub state: ClientCombatControlState,
    pub target: Option<Guid>,
    pub profile: Option<AttackProfileSpec>,
    /// Living, world-placed hostile entities currently targeting the local player or observed
    /// attacking/damaging the player within the last 15 seconds, sorted closest first.
    #[serde(default)]
    pub recent_attackers: Vec<Guid>,
}

/// One participant's side of an active player-to-player trade window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TradeSideView {
    pub guid: Guid,
    pub accepted: bool,
    pub items: Vec<Guid>,
}

/// Active player-to-player trade negotiation state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TradeSessionView {
    /// Monotonic client revision required by `trade` `add` and `accept` actions.
    pub revision: u32,
    pub initiator_guid: Guid,
    pub partner_guid: Guid,
    pub self_side: TradeSideView,
    pub partner_side: TradeSideView,
}

/// Player-to-player trade snapshot (`GET /v1/trade` and `TradeUpdated` events).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TradeView {
    /// Active trade session, or `null` when no trade window is open.
    pub trade: Option<TradeSessionView>,
    /// Offered item GUIDs still awaiting server acknowledgment.
    pub pending_items: Vec<Guid>,
}

/// Inclusive per-unit value bounds accepted by a vendor when buying from the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VendorValueLimitsView {
    pub minimum: Option<u32>,
    pub maximum: Option<u32>,
}

/// Agent-friendly summary of one item stocked by an open vendor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VendorItemView {
    pub guid: Guid,
    pub name: String,
    pub wcid: u32,
    pub category: String,
    /// Intrinsic per-unit value (pyreals or alternate currency base).
    pub value: u32,
    /// Quoted purchase price for 1 unit under the vendor's buy multiplier, when calculable.
    pub unit_buy_price: Option<u32>,
    pub stack_count: u32,
    pub max_stack_size: Option<u32>,
    /// Remaining vendor supply (`None` means unlimited stock).
    pub vendor_supply: Option<u32>,
}

/// Open vendor inventory and pricing parameters (`GET /v1/vendor` and `VendorUpdated` events).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VendorView {
    pub vendor_guid: Guid,
    pub buy_multiplier: f32,
    pub sell_multiplier: f32,
    pub merchandise_item_types: u32,
    pub value_limits: VendorValueLimitsView,
    pub alternate_currency_wcid: u32,
    pub alternate_currency_amount: u32,
    pub alternate_currency_name: String,
    pub items: Vec<VendorItemView>,
}

/// One active member in the local player's fellowship.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FellowshipMemberView {
    pub guid: Guid,
    pub name: String,
    pub level: u32,
    pub max_health: u32,
    pub max_stamina: u32,
    pub max_mana: u32,
    pub current_health: u32,
    pub current_stamina: u32,
    pub current_mana: u32,
    pub share_loot: bool,
}

/// Active fellowship state (`SocialView.fellowship`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FellowshipView {
    pub name: String,
    pub leader_guid: Option<Guid>,
    pub share_xp: bool,
    pub even_share: bool,
    pub open: bool,
    pub is_locked: bool,
    pub members: Vec<FellowshipMemberView>,
}

/// One member entry in an allegiance hierarchy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AllegianceMemberView {
    pub guid: Guid,
    pub name: String,
    pub title: Option<String>,
    pub rank: u16,
    pub level: Option<u32>,
    pub online: bool,
    pub contributed_xp: u32,
}

/// Resolved allegiance hierarchy profile (`AllegianceView.profile`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AllegianceProfileView {
    pub name: String,
    pub rank: u32,
    pub total_members: u32,
    pub total_descendants: u32,
    pub monarch: Option<AllegianceMemberView>,
    pub patron: Option<AllegianceMemberView>,
    #[serde(rename = "self")]
    pub self_member: Option<AllegianceMemberView>,
    pub direct_vassals: Vec<AllegianceMemberView>,
}

/// Current allegiance snapshot (`SocialView.allegiance`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AllegianceView {
    pub player_guid: Option<Guid>,
    pub refreshing: bool,
    pub can_swear: bool,
    pub profile: Option<AllegianceProfileView>,
}

/// One character entry on the friends list (`SocialView.friends`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FriendView {
    pub guid: Guid,
    pub name: String,
    pub online: bool,
}

/// One squelched character or account record (`SquelchView.characters`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SquelchCharacterView {
    pub guid: Guid,
    pub name: String,
    pub account: bool,
    pub coverage: String,
    pub removal_scope: Option<String>,
}

/// Global squelch filter summary (`SquelchView.globals`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SquelchGlobalView {
    pub name: String,
    pub coverage: String,
}

/// Squelch/ignore database summary (`SocialView.squelch`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SquelchView {
    pub accounts: BTreeMap<String, Guid>,
    pub characters: Vec<SquelchCharacterView>,
    pub globals: SquelchGlobalView,
}

/// Combined social state (`GET /v1/social`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SocialView {
    pub fellowship: Option<FellowshipView>,
    pub allegiance: AllegianceView,
    pub friends: Option<Vec<FriendView>>,
    pub squelch: Option<SquelchView>,
    pub contracts: Option<ContractsView>,
}

/// Currently selected entity in the frontend UI (`GET /v1/selection`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SelectionView {
    /// Selected entity GUID in decimal, or `null` when nothing is selected.
    pub guid: Option<Guid>,
}

/// Active outdoor navigation waypoint in the frontend HUD (`GET /v1/hud/waypoint`, h3d only).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WaypointView {
    /// Active outdoor waypoint, or `null` when no waypoint is set.
    pub waypoint: Option<HudWaypointView>,
}

/// Active persistent API status HUD panel (`GET /v1/hud/status`, h3d only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudStatusView {
    /// Active status panel payload, or `null` when cleared/inactive.
    pub status: Option<HudStatusPanel>,
}

/// Known spells and active cast target (`GET /v1/self/spells`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpellbookView {
    /// Spell IDs known by the local character, or `null` before character login completes.
    pub known_spells: Option<Vec<u32>>,
    /// Current target GUID of an in-progress spell cast, if any.
    pub cast_target: Option<Guid>,
}

/// Server-stored character preference flags (`GET /v1/self/options`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CharacterOptionsView {
    /// Raw `CharacterOptions1` bitmask from `PlayerDescription`.
    pub options1_mask: u32,
    /// Raw `CharacterOptions2` bitmask from `PlayerDescription`.
    pub options2_mask: u32,
    /// Boolean value of every server-stored `CharacterOption` (keys match `set-character-option`).
    pub options: BTreeMap<String, bool>,
}

/// Recorded player death locations (`GET /v1/self/death-locations`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeathLocationsView {
    /// Most recent outdoor death location, if recorded.
    pub last_outdoor: Option<Value>,
    /// Recent death locations in reverse chronological order.
    pub recent: Option<Value>,
}

pub use holtburger_world::PortalTraversalKind;

/// One portal connecting an indoor EnvCell to an adjacent cell or the outdoor surface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CellPortalView {
    /// Target indoor EnvCell GUID in the same landblock, or `null` when `isOutdoor` is `true`.
    pub other_cell_id: Option<Guid>,
    /// True when this doorway exits to the outdoor landblock surface (`otherCellId` is `null`).
    pub is_outdoor: bool,
    /// Geometric centroid of the portal aperture polygon in landblock-local coordinates.
    pub center: Vector3,
    /// Walkable threshold point projected onto the doorway sill (`center.x`, `center.y`, `minZ + 0.15`).
    pub floor_center: Vector3,
    /// Minimum Z elevation among the portal aperture vertices (sill elevation).
    pub min_z: f32,
    /// Vertical height span (`maxZ - minZ`) of the portal aperture in meters.
    pub height: f32,
    /// Maximum horizontal width span of the portal aperture in meters.
    pub width: f32,
    /// True strictly when `traversal == "walk"` (continuous floor within step-up/step-down
    /// tolerance so `steer` can cross without hitting ledge edge protection). Drop-offs (`"drop"`),
    /// windows, transom slivers, and ceiling shafts report `false`.
    pub walkable: bool,
    /// Derived traversal classification (`"walk"`, `"drop"`, `"ledge"`, or `"none"`) combining
    /// aperture dimensions with floor-continuity probing in the resident collision scene.
    pub traversal: PortalTraversalKind,
    /// Downward vertical drop distance in meters when `traversal == "drop"`, allowing callers to
    /// distinguish safe short hops from tall pit drops. Omitted for `"walk"` and `"none"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_height: Option<f32>,
    /// Unit horizontal XY vector `(nx, ny, 0.0)` pointing from the outdoor threshold *into* this
    /// indoor EnvCell when `isOutdoor == true` (allowing callers to step `1.5-3.0m` inside along
    /// `floorCenter + inwardNormal * d` even for thin entrance frames). Omitted for indoor-to-indoor
    /// portals and purely vertical roof shafts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inward_normal: Option<Vector3>,
    /// Ordered doorway polygon corners in landblock-local coordinates.
    pub vertices: Vec<Vector3>,
}

/// One indoor EnvCell's origin, visibility links, and doorway portals (`GET /v1/world/cells`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CellTopologyView {
    pub cell_id: Guid,
    pub origin: Vector3,
    /// Verified walkable interior floor point inside this cell (`null` for floorless air/shaft
    /// cells). Prefer this over `origin` when targeting `indoor-path`, since `origin` can sit
    /// inside solid rock on curved cave elbows, mid-air over pits, or outside thin archways.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floor_point: Option<Vector3>,
    pub seen_outside: bool,
    pub visible_cells: Vec<Guid>,
    pub portals: Vec<CellPortalView>,
}

/// Resident indoor cell-portal graph for a landblock (`GET /v1/world/cells`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorldCellsView {
    /// Normalized landblock owner GUID (`(id & 0xFFFF_0000) | 0xFFFF`).
    pub landblock_id: Guid,
    /// Local player's current indoor EnvCell GUID, or `null` when outdoors or in another landblock.
    pub current_cell_id: Option<Guid>,
    /// True when the local player is currently outdoors.
    pub is_outdoor: bool,
    /// All resident indoor cells in `landblockId` with their doorway portal connections.
    pub cells: Vec<CellTopologyView>,
}

/// World point accepted by `POST /v1/preview` (`kind: "raycast"`).
///
/// Accepts either a rotation-free `WorldPoint` (`{ landblockId, coords }`, such as
/// `ScreenshotCameraView.position`) or a full `WorldPosition` (the optional `rotation` field is
/// accepted and ignored so callers can also pass `self.position` or `entity.position` directly).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RaycastPoint {
    pub landblock_id: Guid,
    pub coords: Vector3,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<Quaternion>,
}

impl RaycastPoint {
    pub fn to_world_position(self) -> WorldPosition {
        WorldPosition {
            landblock_id: self.landblock_id,
            coords: self.coords,
            rotation: self.rotation.unwrap_or_else(Quaternion::identity),
        }
    }
}

impl From<WorldPosition> for RaycastPoint {
    fn from(pos: WorldPosition) -> Self {
        Self {
            landblock_id: pos.landblock_id,
            coords: pos.coords,
            rotation: Some(pos.rotation),
        }
    }
}

impl From<WorldPoint> for RaycastPoint {
    fn from(point: WorldPoint) -> Self {
        Self {
            landblock_id: point.landblock_id,
            coords: point.coords,
            rotation: None,
        }
    }
}

/// One ray segment for batch static collision raycasting (`POST /v1/preview` `raycast`).
///
/// Rays automatically cross indoor EnvCell portals and indoor/outdoor building doorways along
/// `from -> to`. Indoors, set `from.landblockId` to the EnvCell containing `from.coords` (when
/// `from.coords` lies outside `from.landblockId`, placement recovers only if a single resident
/// cell volume contains it).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RaycastSpec {
    /// Start position; defaults to the local player's position + 1.5m eye height when omitted.
    #[serde(default)]
    pub from: Option<RaycastPoint>,
    /// End target position in world coordinates.
    pub to: RaycastPoint,
}

/// Maximum number of rays accepted in a single `POST /v1/preview` `raycast` batch.
pub const MAX_RAYCAST_BATCH: usize = 64;
/// Default player-body sphere radius (meters) used by `sphere-sweep` previews when omitted.
pub const DEFAULT_SPHERE_SWEEP_RADIUS: f32 = 0.35;
/// Maximum explicit `corridorCellIds` or `avoidCellIds` count accepted by `indoor-path` previews.
pub const MAX_INDOOR_PATH_CELL_FILTER_IDS: usize = 256;

/// One circular outdoor hazard/avoidance zone accepted by `POST /v1/preview` (`kind: "outdoor-path"`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutdoorAvoidZoneSpec {
    /// Center outdoor position of the avoidance circle.
    pub position: WorldPosition,
    /// Horizontal exclusion radius in meters (default `4.0`; finite in `[0.5, 128.0]`).
    #[serde(default)]
    pub radius: Option<f32>,
}

pub use holtburger_world::spell::SpellCastingRoute as SpellCastingRouteView;

/// Static spell metadata from `SpellCatalog`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpellDefinitionView {
    pub id: u32,
    pub name: String,
    pub description: String,
    pub school: String,
    pub icon_id: u32,
    pub category: u32,
    pub bitfield: u32,
    /// True when the spell is beneficial (buff/heal/etc.) rather than harmful.
    pub is_beneficial: bool,
    /// Decoded targeting route (`self-target`, `untargeted`, or `selected-target`).
    pub casting_route: SpellCastingRouteView,
    pub base_mana: u32,
    pub base_range_constant: f32,
    pub base_range_mod: f32,
    pub power: u32,
    /// Authored formula component IDs, independent of the current character.
    pub components: Vec<u32>,
    /// Character-specific formula, present when requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_components: Option<CharacterSpellFormulaView>,
    pub duration: Option<f64>,
}

/// Static mapping from a formula component ID to the item template used for restocking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpellComponentView {
    /// ID found in spell formula slots.
    pub component_id: u32,
    /// Absent for formula elements without an item template.
    pub wcid: Option<u32>,
    /// Name from the component table.
    pub name: String,
    /// Restocking category when the component has one.
    pub category: Option<SpellComponentCategory>,
}

/// One effective formula ingredient, grouped by formula component ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpellIngredientView {
    /// ID shared with the raw slots and component catalog.
    pub component_id: u32,
    /// Absent when the component definition is unavailable.
    pub name: Option<String>,
    /// Item template ID for `set-component-targets`, when the catalog maps one.
    pub wcid: Option<u32>,
    /// Number of occurrences in one cast of the spell.
    pub units_per_cast: u8,
}

/// Effective spell formula bound to the character used to evaluate it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CharacterSpellFormulaView {
    /// Character GUID to carry into component target edits, when a character is available.
    pub character: Option<Guid>,
    /// Formula availability and ingredients for this character.
    #[serde(flatten)]
    pub formula: SpellFormulaPreview,
}

/// Optional character-dependent projection of a catalog spell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SpellInclude {
    EffectiveComponents,
}

/// Spell list selectors shared by all Live API transports.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpellListFilter {
    /// Case-insensitive spell name substring.
    pub search: Option<String>,
    /// Case-insensitive magic school substring.
    pub school: Option<String>,
    /// Restrict results to spells known by the active character.
    #[serde(default)]
    pub known: bool,
    /// Restrict results to spells for which the active character currently carries all effective
    /// formula components (accounting for foci, infused augmentations, and prismatic tapers).
    #[serde(default)]
    pub has_components: bool,
    /// Restrict results to these spell IDs.
    pub ids: Option<Vec<u32>>,
    /// Include the active character's effective formula.
    pub include: Option<SpellInclude>,
}

/// Static skill metadata from `SkillTable`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SkillDefinitionView {
    pub id: u32,
    pub name: String,
    pub description: String,
    pub trained_cost: i32,
    pub specialized_cost: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CombatModeSpec {
    Peace,
    Melee,
    Missile,
    Magic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AttackHeightSpec {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum AttackProfileSpec {
    Melee {
        height: AttackHeightSpec,
        /// Swing power fraction in `[0.0, 1.0]`.
        power: f32,
    },
    Missile {
        height: AttackHeightSpec,
        /// Aim accuracy fraction in `[0.0, 1.0]`.
        accuracy: f32,
    },
}

pub use holtburger_world::motion::RestPosture as RestPostureSpec;

/// Outgoing in-game chat action. In h3d clients (including recipients), outdoor coordinates
/// (e.g. `42.3N, 15.8E`) render as clickable waypoints and `[Label](0xHEX)` spans (1..=8
/// case-insensitive hex digits for a non-zero `u32`) render as clickable entity selection tags;
/// other clients display plain text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ChatCommandSpec {
    Say {
        message: String,
    },
    Tell {
        target: ChatTellTarget,
        message: String,
    },
    Channel {
        channel: ChatChannelDestination,
        message: String,
    },
    Emote {
        message: String,
    },
    /// Triggers an animated retail soul emote (e.g. `wave`, `stretch`, `nod`). Requires `peace`
    /// combat mode; rejected with `invalid_request` while in melee/missile/magic stance.
    SoulEmote {
        token: String,
    },
    /// Sends a server chat command over local `Talk` using the server's `@` prefix.
    ///
    /// Accepts `/cmd ...`, `@cmd ...`, or bare `cmd ...` and normalizes to `@cmd ...` so callers
    /// do not have to remember wire-level `@` translation, while `say` remains literal local
    /// speech. Rejects empty or prefix-only strings with `invalid_request`.
    ServerCommand {
        command: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum FellowshipCommandSpec {
    /// Creates a new fellowship. Note: fellowship loot sharing is snapshotted by the server from
    /// the leader's `ShareFellowshipLoot` character option at creation time, so enable it via
    /// `set-character-option` before creating the fellowship.
    Create {
        name: String,
    },
    Invite {
        target: Guid,
    },
    Uninvite {
        target: Guid,
    },
    PromoteLeader {
        target: Guid,
    },
    Leave,
    Disband,
    SetOpen {
        open: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum AllegianceCommandSpec {
    Query,
    Swear { target: Guid },
    Unswear { target: Guid },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum FriendsCommandSpec {
    Add { name: String },
    Remove { guid: Guid },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SquelchCommandSpec {
    Add {
        name: String,
        #[serde(default)]
        scope: holtburger_world::state::squelch::SquelchScope,
    },
    Remove {
        guid: Guid,
        #[serde(default)]
        scope: holtburger_world::state::squelch::SquelchScope,
    },
}

/// Outgoing (`grant`/`revoke`) and incoming (`list-received`/`clear-received`/`remove-received`)
/// corpse-looting consent operations.
///
/// Note: `list-received` asks the server to print incoming permissions as system chat text rather
/// than returning a structured roster packet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CorpseConsentCommandSpec {
    /// Permit `playerName` to loot your corpses.
    #[serde(rename_all = "camelCase")]
    Grant { player_name: String },
    /// Revoke `playerName`'s permission to loot your corpses.
    #[serde(rename_all = "camelCase")]
    Revoke { player_name: String },
    /// Ask the server to print incoming corpse permissions received from other players in system chat.
    ListReceived,
    /// Clear all incoming corpse permissions received from other players.
    ClearReceived,
    /// Discard an incoming corpse permission received from `playerName`.
    #[serde(rename_all = "camelCase")]
    RemoveReceived { player_name: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VendorLineSpec {
    pub item: Guid,
    pub amount: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VendorTradeSpec {
    pub vendor: Guid,
    #[serde(default)]
    pub buys: Vec<VendorLineSpec>,
    /// Owned item GUIDs to sell (whole stacks).
    #[serde(default)]
    pub sells: Vec<Guid>,
}

impl From<VendorTradeSpec> for VendorDraft {
    fn from(spec: VendorTradeSpec) -> Self {
        Self {
            vendor: spec.vendor,
            buys: spec
                .buys
                .into_iter()
                .map(|line| VendorPurchase {
                    item: line.item,
                    amount: line.amount,
                })
                .collect(),
            sells: spec.sells,
        }
    }
}

impl From<VendorDraft> for VendorTradeSpec {
    fn from(draft: VendorDraft) -> Self {
        Self {
            vendor: draft.vendor,
            buys: draft
                .buys
                .into_iter()
                .map(|line| VendorLineSpec {
                    item: line.item,
                    amount: line.amount,
                })
                .collect(),
            sells: draft.sells,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EquipmentBindingSpec {
    /// Item GUID to equip, or `null` to unequip/leave the slot empty.
    pub item: Option<Guid>,
    /// Raw AC `EquipMask` bitflags (copy from `GET /v1/equipment`; for single-item equipping without bitmasks, prefer `inventory` with `target.kind = "equip-preferred"`).
    pub equip_mask: u32,
}

/// Bounded manual drive pulse (auto-expires after `duration_ms`, capped at `MAX_DRIVE_PULSE_MS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DrivePulseSpec {
    #[serde(default)]
    pub gait: Gait,
    #[serde(default)]
    pub longitudinal: Option<LongitudinalMotion>,
    #[serde(default)]
    pub lateral: Option<LateralMotion>,
    #[serde(default)]
    pub turning: Option<Turn>,
    /// Pulse duration in milliseconds (clamped to `[50, 5_000]`).
    pub duration_ms: u32,
}

const fn default_true() -> bool {
    true
}

/// Synchronous read-only world preview requests served by `POST /v1/preview`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ApiPreviewRequest {
    /// Checks client-known targeting bitmasks, ownership, and location eligibility for using
    /// `source` on `target` (plus estimated lockpick success chance when applicable).
    /// Note: Asheron's Call crafting recipes are server-authoritative, so `eligible: true` does
    /// not confirm that a crafting recipe exists for the pair.
    #[serde(rename_all = "camelCase")]
    ItemUseTarget { source: Guid, target: Guid },
    /// Previews salvaging `items` with `tool` (or the first carried Ust if omitted).
    #[serde(rename_all = "camelCase")]
    Salvage {
        #[serde(default)]
        tool: Option<Guid>,
        items: Vec<Guid>,
    },
    /// Previews a vendor buy/sell transaction against the currently open vendor.
    #[serde(rename_all = "camelCase")]
    Vendor {
        #[serde(flatten)]
        trade: VendorTradeSpec,
        /// Top up the draft from the active character's saved component targets.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fill: Option<VendorFillOptions>,
    },
    /// Evaluates castability, components, mana cost, and range for `spellId`.
    #[serde(rename_all = "camelCase")]
    SpellInspection { spell_id: u32 },
    /// Evaluates one or more character progression intents (`raise`, `raise-max`, `train`) against
    /// current XP, skill credits, rank caps, and in-flight target guards (up to 64 intents per batch).
    #[serde(rename_all = "camelCase")]
    Progression {
        intents: Vec<ProgressionCommandSpec>,
    },
    /// Previews the exact consequence and legality of an `inventory` intent without mutating inventory.
    #[serde(rename_all = "camelCase")]
    Inventory {
        #[serde(flatten)]
        intent: InventoryIntent,
    },
    /// Quotes or auto-fills carried pyreals/trade notes/items for a housing crystal purchase or maintenance payment.
    #[serde(rename_all = "camelCase")]
    HousingPayment {
        crystal: Guid,
        purpose: HousingPaymentPurposeSpec,
        #[serde(default)]
        items: Vec<Guid>,
        #[serde(default)]
        operation: HousingPreviewOperationSpec,
    },
    /// Casts up to 64 finite rays against static world geometry (terrain, dungeon shells, and in
    /// h3d static objects such as stairs/pillars/rocks). Set `includeDynamicDoors: true` to also
    /// test occlusion against solid closed dynamic doors (`category == door && blocksMovement`).
    #[serde(rename_all = "camelCase")]
    Raycast {
        rays: Vec<RaycastSpec>,
        /// When `true`, also tests ray occlusion against solid closed dynamic doors.
        #[serde(default)]
        include_dynamic_doors: bool,
    },
    /// Sweeps a static-collision sphere from `from` to `to`.
    ///
    /// Note: `WorldPosition.coords.z` is feet/ground elevation. Passing raw ground positions
    /// without lifting `z` (or setting `heightOffset`) will immediately clip the ground or curbs.
    /// Pass `heightOffset` (e.g. `0.9`) to lift both endpoints uniformly above feet elevation.
    /// When `heightOffset` is omitted, an omitted `from` defaults to the player's feet `+ 0.5m`
    /// while explicit `from` and `to` are swept at their exact `coords.z`.
    #[serde(rename_all = "camelCase")]
    SphereSweep {
        /// Sweep start position (defaults to the local player's position).
        #[serde(default)]
        from: Option<WorldPosition>,
        /// Sweep target position.
        to: WorldPosition,
        /// Sphere radius in meters (default `0.35`; must be finite and in `(0.01, 5.0]`).
        #[serde(default)]
        radius: Option<f32>,
        /// Optional vertical offset in meters added to both `from.coords.z` and `to.coords.z`
        /// (must be finite and in `[-5.0, 10.0]`). Overrides the default `+0.5m` lift on an
        /// omitted `from` so both endpoints share the exact same lift above feet elevation.
        #[serde(default)]
        height_offset: Option<f32>,
    },
    /// Computes a collision-free, receding-horizon outdoor route from `from` to any outdoor
    /// destination `to` (10m to 8.2km away), returning `WorldPosition[]` waypoints ready for
    /// `steer` (`kind: "follow-path"`).
    ///
    /// - **Near field (resident `CollisionScene`)**: runs 3D sphere-swept A* and string-pulling
    ///   over exact terrain, bridges/ramps, and static colliders (trees, rocks, fences, walls) so
    ///   narrow tree trunks and gates can never slip between samples.
    /// - **Far field (beyond resident landblocks, or peninsula detours leaving the window)**: when
    ///   capability `"content.macro-terrain"` is available, runs native-24m A* directly over static
    ///   `cell.dat` / navigation heightmaps (zero downsampling aliasing) to pick a verified
    ///   collision-free carrot near the resident frontier, returning `reachedGoal: false` and
    ///   `macroRemainingDistance` so the caller simply re-queries as new landblocks stream in.
    #[serde(rename_all = "camelCase")]
    OutdoorPath {
        /// Start outdoor position (defaults to the local player's position). Must be outdoor.
        #[serde(default)]
        from: Option<WorldPosition>,
        /// Target outdoor position anywhere on Dereth within `8192m`. Must be outdoor.
        to: WorldPosition,
        /// Optional circular hazard/mob avoidance zones (`0..=64`) honored by the resident solver.
        #[serde(default)]
        avoid_positions: Option<Vec<OutdoorAvoidZoneSpec>>,
        /// Horizontal capsule clearance radius in meters from tree trunks, rocks, fences, and
        /// walls (default `0.55`; finite in `[0.25, 1.5]`).
        #[serde(default)]
        clearance_radius: Option<f32>,
        /// Optional planar arrival tolerance in meters around `to` inside the resident collision
        /// window (default `0.0`; finite in `[0.0, 16.0]`). When `> 0.0`, succeeds upon reaching
        /// any walkable non-avoid point within `arrivalRadius` of `to` without a closed door
        /// between that point and `to` — useful for solid outdoor props/POIs.
        #[serde(default)]
        arrival_radius: Option<f32>,
        /// Planar A* lattice spacing in meters inside the resident window (default `2.0`; finite
        /// in `[1.0, 4.0]`). Every step and chord runs 3D sphere sweeps regardless of spacing.
        #[serde(default)]
        spacing: Option<f32>,
        /// Minimum upward terrain/deck normal Z considered walkable (default retail `0.66417414`;
        /// finite in `(0.0, 1.0]`). Use a stricter margin such as `0.72` to stay clear of cliff rims.
        #[serde(default)]
        min_slope_normal_z: Option<f32>,
        /// When `true` (default), treats currently visible/retained solid closed dynamic outdoor
        /// doors/gates in `WorldState` as obstacles (routing around them when open detours exist,
        /// or returning `blockedByDoor` + ~1.5m approach prefix for walled keeps/fortresses).
        #[serde(default = "default_true")]
        include_dynamic_doors: bool,
        /// When `true` (default), avoids currently visible/retained non-target outdoor world
        /// portal trigger zones (portals containing `to` are automatically exempted so routing
        /// into an intended outdoor portal still succeeds).
        #[serde(default = "default_true")]
        avoid_portals: bool,
    },
    /// Computes a collision-free, drop-preserving, string-pulled indoor route between two indoor
    /// positions in the same dungeon landblock over the resident BSP collision scene.
    ///
    /// Handles multi-cell indoor geometry (T-staircases, curved spiral stairwells, central
    /// pillars, stacked bridges over pits, and thin doorway vestibules) without 2.5D heightmap
    /// overlap. Returns `WorldPosition[]` waypoints ready for `steer` (`kind: "follow-path"`).
    ///
    /// When `includeDynamicDoors` is `true` (default), blocks on currently visible/retained solid
    /// closed door entities in `WorldState` (unseen doors beyond PVS are discovered on approach):
    /// if all routes are blocked by a known closed door, returns `reachable: false`,
    /// `blockedByDoor`, and prefix `waypoints` stopping ~1.5m in front of that door.
    #[serde(rename_all = "camelCase")]
    IndoorPath {
        /// Start indoor position (defaults to the local player's position). Must be indoor.
        #[serde(default)]
        from: Option<WorldPosition>,
        /// Target indoor position in the same dungeon landblock. Must be indoor.
        to: WorldPosition,
        /// Optional indoor EnvCell GUID corridor (`1..=256`, same landblock) constraining search.
        /// Auto-expanded by 1 portal hop so multi-cell staircase wings are not clipped.
        /// When omitted, expands lazily across the resident dungeon landblock.
        #[serde(default)]
        corridor_cell_ids: Option<Vec<Guid>>,
        /// Optional indoor EnvCell GUIDs (`0..=256`, same landblock) to exclude from routing.
        #[serde(default)]
        avoid_cell_ids: Option<Vec<Guid>>,
        /// Maximum downward step/drop height in meters admitted per step (default `1.5`, retail
        /// grounded step-down; finite in `[0.5, 48.0]`). Drops `> 1.5m` are never string-pulled
        /// across open air and emit explicit lip -> landing waypoint pairs.
        #[serde(default)]
        max_drop_height: Option<f32>,
        /// Horizontal grid sample spacing in meters (default `0.75`; finite in `[0.4, 1.5]`).
        #[serde(default)]
        spacing: Option<f32>,
        /// Horizontal capsule clearance radius in meters from walls, pillars, and balustrades
        /// (default `0.45`; finite in `[0.25, 1.0]`).
        #[serde(default)]
        clearance_radius: Option<f32>,
        /// Optional planar arrival tolerance in meters around `to` (default `0.0`; finite in
        /// `[0.0, 16.0]`). When `> 0.0`, succeeds upon reaching any walkable, non-avoid floor
        /// node on the same level within `arrivalRadius` of `to` without a closed door between
        /// that node and `to` — useful for targeting solid indoor props, chests, pedestals, or
        /// NPCs.
        #[serde(default)]
        arrival_radius: Option<f32>,
        /// When `true` (default), treats currently visible/retained solid closed dynamic door
        /// entities in `WorldState` as obstacles (unseen doors beyond PVS are discovered on
        /// approach).
        #[serde(default = "default_true")]
        include_dynamic_doors: bool,
        /// When `true` (default), avoids currently visible/retained non-target world portal
        /// trigger zones in the same dungeon landblock (portals containing `to` are automatically
        /// exempted so routing into an intended portal alcove still succeeds).
        #[serde(default = "default_true")]
        avoid_portals: bool,
    },
    /// Converts between printed AC outdoor map coordinates (e.g. `"42.3N, 15.8E"`) and a
    /// `WorldPosition`, sampling exact terrain `z` when the target landblock is resident.
    /// Provide exactly one of `coords` or `position`.
    #[serde(rename_all = "camelCase")]
    OutdoorCoords {
        /// Printed AC outdoor map coordinates (e.g. `"42.3N, 15.8E"` or `"12.5S 8.2W"`).
        #[serde(default)]
        coords: Option<String>,
        /// Outdoor `WorldPosition` to convert to AC map coordinates.
        #[serde(default)]
        position: Option<WorldPosition>,
    },
    /// Simulates a collision-backed targeted jump to `target` (auto-solving power when omitted).
    #[serde(rename_all = "camelCase")]
    JumpTo {
        /// Optional hypothetical grounded takeoff position (defaults to the local player's live
        /// pose). Enables verifying multi-hop ledge-to-ledge jump chains before taking the first jump.
        #[serde(default)]
        from: Option<WorldPosition>,
        /// Target surface position (outdoor or indoor cell `WorldPosition`).
        target: WorldPosition,
        /// Optional walkable surface normal (e.g. from `raycast`); defaults to `(0, 0, 1)`.
        #[serde(default)]
        normal: Option<Vector3>,
        /// Optional explicit jump power in `[0.001, 1.0]`; when omitted, auto-solves the lowest verified arc.
        #[serde(default)]
        power: Option<f32>,
        /// When `true`, returns sampled `WorldPosition` points along the collision-simulated trajectory.
        #[serde(default)]
        include_trajectory: bool,
    },
    /// Extracts clearance-verified walkable static surfaces (indoor BSP ledges, bridges, pillars,
    /// outdoor wall tops/battlements) directly from resident 3D collision geometry.
    ///
    /// Clusters connected coplanar upward-facing faces (`normal.z >= 0.664`) into distinct landing
    /// pads and optionally evaluates `jump-to` reachability using the character's current Jump skill.
    #[serde(rename_all = "camelCase")]
    WalkableSurfaces {
        /// Reference origin for radial/vertical windowing and distance sorting (defaults to the
        /// local player's current position).
        #[serde(default)]
        center: Option<WorldPosition>,
        /// Optional indoor EnvCell GUIDs (`1..=64`, same landblock as `center`) to scan directly
        /// (for example, all cells in a vertical shaft). When omitted, scans resident geometry
        /// within `radius` around `center`.
        #[serde(default)]
        cell_ids: Option<Vec<Guid>>,
        /// Planar search radius in meters when `cellIds` is omitted (default `15.0`; finite in
        /// `[1.0, 48.0]`).
        #[serde(default)]
        radius: Option<f32>,
        /// Optional minimum Z offset relative to `center.coords.z` (meters).
        #[serde(default)]
        min_z_offset: Option<f32>,
        /// Optional maximum Z offset relative to `center.coords.z` (meters).
        #[serde(default)]
        max_z_offset: Option<f32>,
        /// Horizontal standing clearance radius in meters verified above each pad (default `0.35`;
        /// finite in `[0.15, 1.0]`).
        #[serde(default)]
        clearance_radius: Option<f32>,
        /// Maximum clustered pads returned, sorted by ascending 3D distance from `center`
        /// (default `64`; `1..=256`).
        #[serde(default)]
        limit: Option<usize>,
        /// When `true`, pre-filters pads by ballistic jump range and runs the collision-backed
        /// `jump-to` solver from `from` (defaults to the player's current pose) to populate `jump`.
        #[serde(default)]
        check_jump_reachable: bool,
        /// Optional hypothetical grounded takeoff position used when `checkJumpReachable: true`
        /// (defaults to the local player's live pose).
        #[serde(default)]
        from: Option<WorldPosition>,
    },
}

/// Result of `ApiPreviewRequest::ItemUseTarget`.
///
/// Reflects client-side targeting bitmask, ownership, and location checks (plus lockpick chance).
/// Because Asheron's Call crafting recipes are server-authoritative, `eligible: true` means the
/// client permits sending `use-item` — not that a crafting recipe exists for the pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ItemUseTargetPreview {
    pub eligible: bool,
    /// Client-side reason why targeting is rejected when `eligible == false`; omitted when eligible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub lockpick_success_percent: Option<f64>,
}

/// One estimated salvage bag produced by `ApiPreviewRequest::Salvage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SalvagePreviewBagView {
    pub material_type: String,
    pub units: u32,
    pub workmanship: f64,
}

/// Result of `ApiPreviewRequest::Salvage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SalvagePreview {
    Ready {
        tool: Guid,
        bags: Vec<SalvagePreviewBagView>,
    },
    PendingDetails {
        tool: Guid,
        items: Vec<Guid>,
    },
    Rejected {
        reason: String,
    },
}

/// Quoted single buy or sell line inside `VendorDraftQuoteView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VendorLineQuoteView {
    pub item: Guid,
    pub amount: u32,
    pub total: u32,
    pub merge_key: Option<u32>,
}

/// Projected balance of one currency affected by a vendor trade draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VendorCurrencyQuoteView {
    pub wcid: u32,
    pub name: String,
    pub current: u32,
    pub projected: i64,
}

/// Complete price and affordability breakdown for a valid vendor trade draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VendorDraftQuoteView {
    pub buys: Vec<VendorLineQuoteView>,
    pub sells: Vec<VendorLineQuoteView>,
    pub currencies: Vec<VendorCurrencyQuoteView>,
    pub affordable: bool,
}

/// Proposed additions and any remaining limits on the fill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VendorFillView {
    /// Exact vendor-trade payload after adding available components.
    pub draft: VendorTradeSpec,
    #[serde(flatten)]
    pub details: VendorFillDetails,
}

/// Evaluation verdict for `VendorPreviewView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum VendorPreviewOutcomeView {
    Ready {
        quote: VendorDraftQuoteView,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fill: Option<VendorFillView>,
    },
    Rejected {
        reason: String,
    },
}

/// Result of `ApiPreviewRequest::Vendor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VendorPreviewView {
    pub sequence: u32,
    pub vendor: Guid,
    pub outcome: VendorPreviewOutcomeView,
}

/// One ray result within `RaycastPreview`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RaycastHitView {
    /// `true` when the ray intersected static geometry or a blocking dynamic door before reaching `to`.
    pub hit: bool,
    /// Hit distance from `from` in meters, or `null` on miss.
    pub distance: Option<f32>,
    /// Normalized world position of the first hit (`landblockId` set to the hit indoor EnvCell or
    /// outdoor cell, ready to pass into markers/pathing), or `null` on miss.
    pub position: Option<WorldPosition>,
    /// Unit surface normal at the hit point in AC coordinates (`+Z` up), or `null` on miss.
    pub normal: Option<holtburger_common::math::Vector3>,
    /// Populated with the occluding door's GUID when `includeDynamicDoors: true` hit a closed door.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_guid: Option<Guid>,
    /// `true` when part of the ray crossed an unloaded/uncovered landblock.
    pub uncovered: bool,
}

/// Result of `ApiPreviewRequest::Raycast`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RaycastPreview {
    pub results: Vec<RaycastHitView>,
}

/// Result of `ApiPreviewRequest::SphereSweep`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SphereSweepPreview {
    pub blocked: bool,
    pub anchor: Guid,
    pub fraction: f32,
    pub point: holtburger_common::math::Vector3,
    pub normal: Option<holtburger_common::math::Vector3>,
    pub uncovered: bool,
}

/// Result of `ApiPreviewRequest::OutdoorCoords`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutdoorCoordsPreview {
    /// Canonical outdoor `WorldPosition` (on `coords -> position` conversion, `coords.z` is sampled
    /// from resident terrain when `terrainResident` is `true`, otherwise `0.0`; on `position -> coords`,
    /// preserves the caller's `coords.z`).
    pub position: WorldPosition,
    /// Equivalent AC outdoor map coordinates (`lat`, `lon`, `alt`, and printed `label`).
    pub outdoor_coords: OutdoorCoordsView,
    /// `true` when `coords` was resolved against resident terrain and `position.coords.z` was sampled.
    pub terrain_resident: bool,
}

/// Formula availability inside `SpellInspectionPreview::Ready`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SpellFormulaPreview {
    Pending,
    Ready {
        /// Ordered effective formula slots as component IDs, including trailing zeros.
        components: [u32; 8],
        /// Resolved ingredients when a component catalog is available.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ingredients: Option<Vec<SpellIngredientView>>,
    },
    Failed {
        detail: String,
    },
}

/// One missing spell component deficit reported inside `SpellCastReadinessView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MissingSpellComponentView {
    /// Formula component ID from the effective spell formula.
    pub component_id: u32,
    /// Component name from the static catalog, when available.
    pub name: Option<String>,
    /// Item template WCID required in carried or equipped inventory.
    pub wcid: u32,
    /// Units required for a single cast.
    pub required: u8,
    /// Units currently carried or equipped.
    pub available: u32,
}

/// Live character prerequisites for casting an inspected spell right now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpellCastReadinessView {
    /// Whether the character knows this spell (`null` before spellbook login state arrives).
    pub known: Option<bool>,
    /// Whether a casting implement (`EquipMask::CASTER`) is currently equipped.
    pub has_caster_equipped: bool,
    /// Whether the character is currently in `"magic"` combat mode.
    pub in_magic_mode: bool,
    /// Whether current mana is at least the spell's `baseMana` (`null` if spell metadata is absent).
    pub sufficient_mana: Option<bool>,
    /// Whether carried/equipped inventory satisfies every component in the effective formula
    /// (accounting for foci, infused-school augmentations, and prismatic tapers; `null` while
    /// formula, component catalog, or inventory rosters are pending).
    pub has_components: Option<bool>,
    /// Missing component deficits when `hasComponents` is `false`; omitted when all required
    /// components are present or readiness is pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_components: Option<Vec<MissingSpellComponentView>>,
}

/// Result of `ApiPreviewRequest::SpellInspection`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum SpellInspectionPreview {
    Pending,
    Missing,
    Ready {
        range_metres: f32,
        formula: SpellFormulaPreview,
        readiness: SpellCastReadinessView,
    },
}

/// Result of `ApiPreviewRequest::JumpTo`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct JumpToPreview {
    /// `true` iff a collision-verified arc lands on the requested target surface.
    pub reachable: bool,
    /// Selected or auto-solved jump power (`null` if pre-flight validation failed).
    pub power: Option<f32>,
    /// Predicted first-impact touchdown surface position (not the final post-slide resting
    /// position; the character may coast slightly forward on touchdown under ground friction),
    /// or the closest diagnostic landing when `reachable == false`.
    pub landed_position: Option<WorldPosition>,
    /// Maximum body Z altitude reached along the predicted trajectory (useful under low ceilings).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apex_z: Option<f32>,
    /// Predicted flight duration in milliseconds for the selected or best attempt.
    pub flight_duration_ms: Option<u32>,
    /// Structured reason when `reachable == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<TargetedJumpUnreachableReason>,
    /// Number of collision rollouts performed (`0` on pre-flight rejection, `1` for explicit power, `1..=10` for auto-solve).
    pub attempts: u8,
    /// Sampled `WorldPosition` points along the collision-simulated physics trajectory, present
    /// when `includeTrajectory: true` was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trajectory: Option<Vec<WorldPosition>>,
}

pub use holtburger_world::OutdoorPathFailureReason;

/// Result of `ApiPreviewRequest::OutdoorPath`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutdoorPathPreview {
    /// `true` when a collision-free route (full to `to`, or receding-horizon leg toward `to`) exists.
    pub reachable: bool,
    /// `true` when `waypoints` reach the requested `to` destination (or within `arrivalRadius`);
    /// `false` when `to` lies outside the resident collision window (or requires an out-of-window
    /// detour) and `waypoints` advance to a receding-horizon carrot near the resident frontier,
    /// or when `reachable` is `false`.
    pub reached_goal: bool,
    /// Ordered, string-pulled outdoor `WorldPosition` waypoints ready for `steer`
    /// (`kind: "follow-path"`), capped at `128`. When `blockedByDoor` is set, contains the
    /// walkable approach prefix stopping ~1.5m in front of that door. When `reachable` is `false`
    /// due to `goal-unreachable` or `node-budget-exceeded` for a resident target, contains the
    /// closest reachable frontier prefix if near-field search progressed toward `to`.
    pub waypoints: Vec<WorldPosition>,
    /// Total 3D polyline length of `waypoints` from `from` in meters.
    pub total_distance: f32,
    /// Remaining estimated macro corridor distance (meters) from the final waypoint to `to` when
    /// `reachedGoal` is `false` and macro terrain routing ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macro_remaining_distance: Option<f32>,
    /// Present when `includeDynamicDoors: true` and all routes are blocked by a currently visible/
    /// retained solid closed outdoor door or fortress gate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by_door: Option<Guid>,
    /// Present when `reachable` is `false`, identifying why no route was returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<OutdoorPathFailureReason>,
}

pub use holtburger_world::IndoorPathFailureReason;

/// Result of `ApiPreviewRequest::IndoorPath`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndoorPathPreview {
    /// `true` when a complete collision-free route from `from` to `to` exists without hitting a
    /// currently visible/retained solid closed door.
    pub reachable: bool,
    /// Ordered, string-pulled `WorldPosition` waypoints ready for `steer` (`kind: "follow-path"`),
    /// capped at `128`. When `blockedByDoor` is set, contains the walkable prefix stopping ~1.5m
    /// in front of that door (empty if already within ~1.5m).
    pub waypoints: Vec<WorldPosition>,
    /// Distinct indoor EnvCell GUIDs traversed by `waypoints` in travel order.
    pub visited_cell_ids: Vec<Guid>,
    /// Total 3D polyline length of `waypoints` from `from` in meters.
    pub total_distance: f32,
    /// Present when `includeDynamicDoors: true` and all routes are blocked by a currently visible/
    /// retained solid closed door.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by_door: Option<Guid>,
    /// Present when `waypoints` includes one or more drop edges (`> 1.5m`), listing 0-based
    /// indices of each pre-drop lip waypoint (whose immediate successor is the post-drop landing).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drop_waypoint_indices: Vec<usize>,
    /// Present when `reachable` is `false`, identifying why no route was returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<IndoorPathFailureReason>,
}

/// Jump-reachability summary attached to a `WalkableSurfaceView` when `checkJumpReachable: true`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WalkableSurfaceJumpView {
    /// `true` iff a collision-verified jump arc lands on this pad.
    pub reachable: bool,
    /// Lowest verified jump power in `[0.001, 1.0]` when reachable.
    pub power: Option<f32>,
    /// Predicted touchdown surface position (when verified or a close miss was simulated).
    pub landed_position: Option<WorldPosition>,
    /// Maximum body Z altitude reached along the simulated arc.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apex_z: Option<f32>,
    /// Structured reason when `reachable == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<TargetedJumpUnreachableReason>,
}

/// One clearance-verified walkable landing pad returned by `ApiPreviewRequest::WalkableSurfaces`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WalkableSurfaceView {
    /// Representative clearance-verified standing point on the pad (ready for `jump-to`).
    pub position: WorldPosition,
    /// Average unit upward surface normal (`normal.z >= 0.664`, ready for `jump-to`).
    pub normal: Vector3,
    /// Approximate planar (XY) area of the clustered pad in square meters.
    pub area: f32,
    /// Minimum AABB corner of the pad in `position.landblockId`'s landblock coordinate frame.
    pub bounds_min: Vector3,
    /// Maximum AABB corner of the pad in `position.landblockId`'s landblock coordinate frame.
    pub bounds_max: Vector3,
    /// Jump reachability from `from` (or current pose), populated when `checkJumpReachable: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump: Option<WalkableSurfaceJumpView>,
}

/// Result of `ApiPreviewRequest::WalkableSurfaces`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WalkableSurfacesPreview {
    /// Clustered landing pads sorted by ascending 3D distance from `center`.
    pub surfaces: Vec<WalkableSurfaceView>,
    /// `true` when more valid pads were discovered than `limit`.
    pub truncated: bool,
}

/// Result of `ApiPreviewRequest::Inventory` (normalized from core's `InventoryPreview`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum InventoryPreviewView {
    /// Maximum split quantity currently allowed by free inventory capacity.
    Split { max_amount: u32 },
    /// Self-drop or whole-stack split requires no server command.
    Noop,
    /// Exact quantity that fits into the destination stack.
    Merge { amount: u32 },
    /// Positional container move or unequip.
    Move,
    /// Ground drop (including unequipping first if needed).
    Drop,
    /// Whole-stack give to a world recipient.
    Give,
    /// Equip action listing any currently equipped item GUIDs that would be displaced.
    Equip { displaced: Vec<Guid> },
    /// Pack swap exchanging two carried container positions.
    Swap,
    /// Current state or rules prohibit this inventory intent.
    Rejected { reason: String },
}

impl From<holtburger_core::client::inventory_plan::InventoryPreview> for InventoryPreviewView {
    fn from(value: holtburger_core::client::inventory_plan::InventoryPreview) -> Self {
        use holtburger_core::client::inventory_plan::InventoryPreview as Core;
        match value {
            Core::Split { max_amount } => Self::Split { max_amount },
            Core::Noop => Self::Noop,
            Core::Merge { amount } => Self::Merge { amount },
            Core::Move => Self::Move,
            Core::Drop => Self::Drop,
            Core::Give => Self::Give,
            Core::Equip { displaced } => Self::Equip { displaced },
            Core::Swap => Self::Swap,
            Core::Rejected { reason } => Self::Rejected { reason },
        }
    }
}

/// Discriminated union of responses returned by `POST /v1/preview` and WS `preview` requests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ApiPreviewResponse {
    ItemUseTarget(ItemUseTargetPreview),
    Salvage { outcome: SalvagePreview },
    Vendor(VendorPreviewView),
    SpellInspection { outcome: SpellInspectionPreview },
    Progression(ProgressionPreview),
    Inventory { outcome: InventoryPreviewView },
    HousingPayment { outcome: HousingPaymentPreviewView },
    Raycast(RaycastPreview),
    SphereSweep(SphereSweepPreview),
    OutdoorPath(OutdoorPathPreview),
    IndoorPath(IndoorPathPreview),
    OutdoorCoords(OutdoorCoordsPreview),
    JumpTo(JumpToPreview),
    WalkableSurfaces(WalkableSurfacesPreview),
}

/// Optional waiting behavior for `POST /v1/command` and WS `command` frames.
///
/// Commands with async runtime/server settlement under `until = "settled"` are `select-character`,
/// `logout`, `recall`, `set-combat-mode`, `inventory`, `apply-equipment-set`, `auto-merge-container`,
/// `close-container`, `use-entity`, `use-item`, `request-appraisal`, `steer` (`move-to`/
/// `follow-path`/`approach`/`face-heading`/`face-entity`), `jump-to`, `cast-spell`, and
/// `vendor-trade`; other commands return `settled: false` immediately upon admission
/// (`outcome: null`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WaitPolicy {
    #[serde(default)]
    pub until: WaitUntil,
    /// Optional timeout in milliseconds when `until = "settled"` (capped at `30_000`). When
    /// omitted, defaults to `25_000` for `recall` and teleport `cast-spell`s (whose channel /
    /// portal transition can take ~16-19s) and `10_000` for all other commands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u32>,
}

impl WaitPolicy {
    /// Resolves the effective settlement wait budget in milliseconds for a command.
    pub const fn effective_timeout_ms(self, default_ms: u32) -> u32 {
        let requested = match self.timeout_ms {
            Some(ms) => ms,
            None => default_ms,
        };
        if requested > MAX_WAIT_TIMEOUT_MS {
            MAX_WAIT_TIMEOUT_MS
        } else {
            requested
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WaitUntil {
    #[default]
    Accepted,
    Settled,
}

/// Parameters for the `cast-spell` command (`ApiCommand::CastSpell`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CastSpellCommand {
    pub spell_id: u32,
    pub aim: SpellCastAim,
}

pub use holtburger_core::{
    IncomingCustomOpcodeKind as IncomingCustomOpcodeEnvelope,
    OutgoingCustomOpcodeKind as OutgoingCustomOpcodeEnvelope,
};

/// Unified mutation command accepted by `POST /v1/command`, `WS /v1/ws`, TUI V8 scripting, and
/// `holtburger-3d` plugins.
///
/// Flat commands carry their fields directly alongside `"kind"`. Sub-domain command unions
/// (`chat`, `fellowship`, `allegiance`, `friends`, `squelch`, `corpse-consent`, `trade`)
/// nest their tagged sub-command under `"action"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ApiCommand {
    // --- Session & Confirmations ---
    /// Enters the world with the character matching `guid` from character selection.
    #[serde(rename_all = "camelCase")]
    SelectCharacter { guid: Guid },
    /// Logs the current character out to character selection.
    Logout,
    /// Accepts or declines an active server confirmation dialog.
    #[serde(rename_all = "camelCase")]
    RespondConfirmation { request_id: u64, accepted: bool },

    // --- Chat & Social ---
    /// Sends a say, tell, channel message, emote, or soul emote (`action.kind`).
    /// In h3d clients (including recipients), outdoor coordinates (`42.3N, 15.8E`) become clickable
    /// waypoints and `[Label](0xHEX)` becomes a clickable entity tag (plain text elsewhere).
    Chat { action: ChatCommandSpec },
    /// Manages fellowship creation, invites, leadership, openness, or leaving (`action.kind`).
    Fellowship { action: FellowshipCommandSpec },
    /// Queries allegiance info or swears/unswears allegiance (`action.kind`).
    Allegiance { action: AllegianceCommandSpec },
    /// Adds or removes a friend (`action.kind`).
    Friends { action: FriendsCommandSpec },
    /// Adds or removes a squelch entry (`action.kind`).
    Squelch { action: SquelchCommandSpec },
    /// Manages outgoing (`grant`/`revoke`) and incoming (`list-received`/`clear-received`/
    /// `remove-received`) corpse-looting consent permissions (`action.kind`).
    CorpseConsent { action: CorpseConsentCommandSpec },
    /// Spends XP to raise an attribute, vital, or trained/specialized skill, or spends skill
    /// credits to train a skill (`action.kind`).
    Progression { action: ProgressionCommandSpec },
    /// Sets the active character's displayed title by `titleId` (see `titleSelection` on `GET /v1/self/sheet`).
    #[serde(rename_all = "camelCase")]
    SetCharacterTitle { title_id: u32 },
    /// Forcibly kills the active character to return to their lifestone (`GameAction::Suicide`).
    Suicide,
    /// Opts the active character into PK-Lite status (`GameAction::EnterPkLite`).
    EnterPkLite,
    /// Abandons an active quest contract by contract ID.
    #[serde(rename_all = "camelCase")]
    AbandonContract { id: u32 },
    /// Edits or clears saved restock targets for the named active character.
    /// Update or clear saved stock targets using the character GUID and item template WCIDs.
    SetComponentTargets {
        character: Guid,
        changes: ComponentTargetChanges,
    },
    /// Updates one server-stored character preference flag (e.g. `IgnoreFellowshipRequests`, `AutoRepeatAttacks`).
    #[serde(rename_all = "camelCase")]
    SetCharacterOption {
        option: holtburger_common::CharacterOption,
        value: bool,
    },

    // --- Combat & Magic ---
    /// Switches combat stance (`peace`, `melee`, `missile`, `magic`).
    #[serde(rename_all = "camelCase")]
    SetCombatMode { mode: CombatModeSpec },
    /// Begins attacking `target` with the specified melee or missile `profile` (requires `melee` or `missile` combat mode).
    #[serde(rename_all = "camelCase")]
    BeginCombat {
        target: Guid,
        profile: AttackProfileSpec,
    },
    /// Updates the active melee/missile attack height and power/accuracy profile.
    #[serde(rename_all = "camelCase")]
    UpdateCombatProfile { profile: AttackProfileSpec },
    /// Stops the current combat engagement.
    StopCombat,
    /// Casts `spellId` with `aim` (requires `magic` combat mode and a casting implement; use
    /// `POST /v1/preview` `spell-inspection` to verify readiness, components, mana, and range).
    /// Pass targeted spell recipients via `aim: { "kind": "normal", "selection": <guid> }`; when
    /// `aim.selection` is omitted (`null`), falls back to the frontend's active `set-selection`
    /// target when `ui.selection` is available.
    /// With `wait.until = "settled"`, settles when spell invocation completes
    /// (`busy-operation-finished`); projectile flight, damage, and kill notifications arrive
    /// asynchronously via `entities_health` and `combat` events.
    CastSpell(CastSpellCommand),
    /// Changes resting posture (`standing`, `crouching`, `sitting`, `lying`).
    #[serde(rename_all = "camelCase")]
    SetRestPosture { posture: RestPostureSpec },
    /// Cancels the current resting posture and stands up.
    CancelRestPosture,
    /// Initiates a recall to the specified `destination`.
    ///
    /// With `wait.until = "settled"`, settles once the recall completes its `portal-space` ->
    /// `in-world` teleport (`outcome.kind == "lifecycle"`, `rejection == null`) or fails with a
    /// server `ErrorNotice` (e.g. `"You have moved too far."` / `"You're too busy!"`, `rejection`
    /// non-null). Retail lifestone/marketplace channels take ~15s before teleport (~16-19s total),
    /// so omitting `timeoutMs` defaults to `25_000` ms (do not pass a shorter timeout like
    /// `15_000` ms unless you intentionally want early timeout).
    #[serde(rename_all = "camelCase")]
    Recall { destination: RecallDestination },

    // --- World Interaction & Appraisal ---
    /// Uses a world entity (door, portal, chest, NPC, corpse, etc.).
    #[serde(rename_all = "camelCase")]
    UseEntity {
        guid: Guid,
        /// When `true`, bypasses local client-side `useCapability` pre-checks and sends the use
        /// packet anyway (the game server still enforces actual rules).
        #[serde(default)]
        unrestricted: bool,
    },
    /// Requests server appraisal of `guid` (`factsOnly: true` refreshes background facts only).
    #[serde(rename_all = "camelCase")]
    RequestAppraisal {
        guid: Guid,
        /// When true, fetches background facts only without inspector output.
        #[serde(default)]
        facts_only: bool,
    },
    /// Requests a fresh health fraction update for creature `guid`.
    #[serde(rename_all = "camelCase")]
    QueryHealth { guid: Guid },
    /// Reads page `pageIndex` (0-based) from book `book`.
    #[serde(rename_all = "camelCase")]
    ReadBookPage { book: Guid, page_index: u32 },

    // --- Crafting & Salvage ---
    /// Uses carried item `source`, optionally targeting `target` (e.g. healing kit, mana stone, lockpick).
    #[serde(rename_all = "camelCase")]
    UseItem {
        source: Guid,
        #[serde(default)]
        target: Option<Guid>,
    },
    /// Salvages `items` using `tool` (or the first carried Ust when `tool` is omitted; use `POST /v1/preview` `salvage` first to check eligibility and pending appraisals).
    #[serde(rename_all = "camelCase")]
    Salvage {
        /// Optional explicit Ust GUID; discovers the first carried Ust when omitted.
        #[serde(default)]
        tool: Option<Guid>,
        items: Vec<Guid>,
    },

    // --- Inventory & Equipment ---
    /// Performs an inventory mutation (pickup, move, equip, unequip, split, stack, drop, give) on `item` toward `target`.
    #[serde(rename_all = "camelCase")]
    Inventory {
        #[serde(flatten)]
        intent: InventoryIntent,
    },
    /// Equips or clears a batch of equipment slots atomically.
    #[serde(rename_all = "camelCase")]
    ApplyEquipmentSet { bindings: Vec<EquipmentBindingSpec> },
    /// Automatically merges matching stackable items inside `container`.
    #[serde(rename_all = "camelCase")]
    AutoMergeContainer { container: Guid },
    /// Closes an open world container (chest/corpse).
    #[serde(rename_all = "camelCase")]
    CloseContainer { guid: Guid },

    // --- Trade & Vendor ---
    /// Performs a player-to-player trade action (`action.kind`).
    #[serde(rename_all = "camelCase")]
    Trade { action: TradeRequest },
    /// Executes a buy/sell transaction against the open `vendor`.
    #[serde(rename_all = "camelCase")]
    VendorTrade {
        #[serde(flatten)]
        trade: VendorTradeSpec,
    },
    /// Queries, searches, pays for, or administers player housing (`action.kind`).
    Housing { action: HousingCommandSpec },

    // --- Shared Physics-Safe Steering & Bounded Drive ---
    /// Starts physics-safe local steering toward a goal (entity, point, or heading).
    #[serde(rename_all = "camelCase")]
    Steer {
        #[serde(flatten)]
        request: LocalSteeringRequest,
    },
    /// Immediately stops all active movement, including local steering, manual drive pulses,
    /// server-directed `MoveToObject` / autonomous approaches, sticky targets, and targeted jumps.
    StopMovement,
    /// Applies a bounded manual movement pulse that auto-expires after `durationMs`.
    #[serde(rename_all = "camelCase")]
    DrivePulse {
        #[serde(flatten)]
        pulse: DrivePulseSpec,
    },
    /// Immediately turns the character to face an explicit AC `heading` (radians; `0 = West`,
    /// `PI/2 = North`, `PI = East`, `3*PI/2 = South`, clockwise), a visible entity `target` GUID,
    /// or a `targetPosition`. Supply exactly one of `heading`, `target`, or `targetPosition`.
    #[serde(rename_all = "camelCase")]
    SnapFacing {
        /// Explicit AC heading in radians (`0 = West`, `PI/2 = North`, clockwise).
        #[serde(default)]
        heading: Option<f32>,
        /// Visible entity GUID to turn toward.
        #[serde(default)]
        target: Option<Guid>,
        /// World position to turn toward.
        #[serde(default)]
        target_position: Option<WorldPosition>,
    },
    /// Performs a retail-legal targeted jump to `target` (preserving current heading; indoor
    /// `landblockId` may be any resident cell or normalized landblock). When `power` is omitted,
    /// core auto-solves the lowest collision-verified arc and returns `accepted: false`,
    /// `outcome: rejected-unreachable` if unreachable. Sending `jump-to` while airborne returns
    /// `accepted: false`, `outcome: rejected-airborne` without interrupting an active jump. With
    /// `wait.until = "settled"`, waits for grounded touchdown, launch rejection, or interruption.
    #[serde(rename_all = "camelCase")]
    JumpTo {
        /// Target surface position (outdoor or indoor cell `WorldPosition`).
        target: WorldPosition,
        /// Optional walkable surface normal (e.g. from `raycast`); defaults to `(0, 0, 1)`.
        #[serde(default)]
        normal: Option<Vector3>,
        /// Optional explicit jump power in `[0.001, 1.0]`; auto-solved when omitted.
        #[serde(default)]
        power: Option<f32>,
    },

    // --- Frontend Hooks (`ui.*` / `h3d.hud`) ---
    /// Selects entity `guid` in the frontend UI, or clears selection when `null`.
    #[serde(rename_all = "camelCase")]
    SetSelection { guid: Option<Guid> },
    /// Prints a local-only styled message to the client's chat/log window.
    /// In h3d, outdoor coordinates (`42.3N, 15.8E`) become clickable waypoints and `[Label](0xHEX)`
    /// becomes a clickable entity tag (plain text in TUI).
    #[serde(rename_all = "camelCase")]
    UiPrint {
        #[serde(flatten)]
        request: UiPrintRequest,
    },
    /// Displays a transient HUD toast notification (h3d only).
    #[serde(rename_all = "camelCase")]
    HudToast {
        #[serde(flatten)]
        request: HudToastRequest,
    },
    /// Upserts keyed 3D world-space overlay markers (rings, polylines, or entity callouts) with TTL (h3d only).
    #[serde(rename_all = "camelCase")]
    HudUpsertMarkers {
        #[serde(flatten)]
        request: HudMarkersUpsertRequest,
    },
    /// Clears active 3D HUD markers (all markers when `namespace` is omitted/null) (h3d only).
    #[serde(rename_all = "camelCase")]
    HudClearMarkers {
        #[serde(default)]
        namespace: Option<String>,
    },
    /// Sets the active outdoor navigation waypoint on h3d's compass, minimap, and world map, or
    /// clears it when `waypoint` is `null` or omitted (h3d only).
    #[serde(rename_all = "camelCase")]
    HudSetWaypoint {
        #[serde(default)]
        waypoint: Option<HudWaypointInput>,
    },
    /// Sets the persistent text-only API status HUD panel in h3d, or clears and hides it when
    /// `content` is `null` or omitted (h3d only).
    #[serde(rename_all = "camelCase")]
    HudSetStatus {
        /// Optional single-line heading shown in the status panel header.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Basic markdown body (`**bold**`, `*italic*`, `__underline__`, `~~strikethrough~~`,
        /// `- ` bullets, `- [ ] ` / `- [x] ` checkboxes, `1. ` lists). Omit or pass `null` to clear
        /// and hide the panel.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
    },
    /// Plays a non-diegetic synthesized UI attention chime in h3d (respects mute and rate-limiting).
    #[serde(rename_all = "camelCase")]
    HudPlayCue {
        #[serde(flatten)]
        request: HudPlayCueRequest,
    },
    /// Upserts keyed declarative chat-filter rules evaluated locally in h3d (UI display only).
    #[serde(rename_all = "camelCase")]
    HudUpsertChatRules {
        #[serde(flatten)]
        request: HudChatRulesUpsertRequest,
    },
    /// Clears active declarative chat-filter rules (all rules when `namespace` is omitted/null) (h3d only).
    #[serde(rename_all = "camelCase")]
    HudClearChatRules {
        #[serde(default)]
        namespace: Option<String>,
    },
    /// Sends a custom-server opcode payload strictly outside `holtburger-protocol`'s known opcode
    /// tables (`GameOpcode` / `GameActionOpcode`). Known retail opcodes are rejected.
    #[serde(rename_all = "camelCase")]
    SendCustomOpcode {
        envelope: OutgoingCustomOpcodeEnvelope,
        opcode: u32,
        data_base64: String,
    },
}

/// Request envelope for `POST /v1/command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandRequest {
    pub command: ApiCommand,
    #[serde(default)]
    pub wait: WaitPolicy,
}

/// Settlement outcome of a busy operation (`use-entity`, `cast-spell`, `recall`, `salvage`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BusyOperationOutcome {
    pub operation: BusyOperationKind,
    pub succeeded: bool,
    pub error: Option<String>,
    /// Protocol refusal variant name when the server rejected the operation with a `WeenieError`
    /// (for example `"YouMustCompleteQuestToUsePortal"` or `"YoureTooBusy"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weenie_error: Option<String>,
    pub timed_out: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teleported: Option<bool>,
    /// Present when `use-entity` targeted a closed world container (chest or corpse): `true` if the
    /// container opened (`InventoryView.openWorldContainer == guid`), `false` if the server refused
    /// or did not open it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_container: Option<bool>,
    /// Present and `true` when `use-entity` failed because the target door or container is locked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,
    /// Server system/portal messages observed while this busy operation was in flight.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<String>,
}

/// Subject classification of a flattened `ObjectInspectionView`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum InspectionSubjectKind {
    Item,
    Creature,
}

/// Flattened object appraisal payload returned on `request-appraisal` / `AppraisalCompleted`.
///
/// Unlike internal `ObjectInspection` (which double-nests `details.details`), this surface places
/// `kind` alongside a single `details` object and enriches `weapon.damageTypes` and
/// `artwork.itemTypes` with decoded kebab-case flag names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ObjectInspectionView {
    pub guid: Guid,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<u32>,
    pub kind: InspectionSubjectKind,
    pub details: Value,
}

/// Settlement outcome of `request-appraisal`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppraisalOutcome {
    pub guid: Guid,
    pub facts_only: bool,
    pub status: AppraisalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspection: Option<ObjectInspectionView>,
}

/// Terminal `UseDone` status for a guarded `use-item` command.
///
/// Note: in Asheron's Call, crafting recipe mismatches and failed skill rolls complete with
/// `weenieError: null` and communicate their result via crafting chat messages and item spawns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ItemUseCompletionView {
    /// Server returned `UseDone`.
    Completed {
        /// Protocol refusal variant name when `UseDone` carried a non-`None` `WeenieError`; omitted when `None`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        weenie_error: Option<String>,
        /// Human-readable error message when `weenieError` is present; omitted otherwise.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_message: Option<String>,
    },
    /// Timed out waiting for `UseDone`; server outcome remains unknown.
    TimedOut,
    /// Local operation ownership was retired without a completion.
    Aborted,
}

/// Settlement outcome of `use-item` when `wait.until = "settled"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ItemUseOutcome {
    pub sequence: u32,
    pub completion: ItemUseCompletionView,
    /// Crafting, salvaging, and system messages observed while this `use-item` was in flight.
    #[serde(default)]
    pub messages: Vec<String>,
    /// Carried items newly added to inventory during this `use-item` (after draining any
    /// `CreateObject` packets trailing `UseDone` on `SmartboxQueue`).
    #[serde(default)]
    pub spawned_items: Vec<InventoryItemView>,
    /// Carried items whose stack count, name, or container actually changed during this `use-item`
    /// (excluding untouched siblings whose container slot index merely shifted).
    #[serde(default)]
    pub updated_items: Vec<InventoryItemDeltaView>,
    /// Carried items consumed or removed from inventory during this `use-item`.
    #[serde(default)]
    pub removed_items: Vec<RemovedInventoryItemView>,
}

/// Typed dispatch outcome emitted by `ApiEvent::SalvageSubmitted`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum SalvageSubmitOutcomeView {
    Rejected { reason: String },
    Changed { evaluation: SalvagePreview },
    Dispatched,
}

/// Phase at which a vendor trade failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum VendorTradePhaseView {
    Selling,
    Buying,
}

/// Terminal phase verdict on `VendorTradeResultView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum VendorTradeOutcomeView {
    Completed,
    Failed {
        phase: VendorTradePhaseView,
        message: String,
    },
}

/// Typed settlement result of `vendor-trade` / `ApiEvent::VendorTradeFinished`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VendorTradeResultView {
    pub sequence: u32,
    pub vendor: Guid,
    pub sold: Vec<Guid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sale_issue: Option<String>,
    pub outcome: VendorTradeOutcomeView,
}

/// Terminal status of `auto-merge-container` / `ApiEvent::AutoMergeFinished`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AutoMergeStatus {
    Completed,
    Rejected,
    Stopped,
}

/// Settlement outcome of `auto-merge-container`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoMergeOutcome {
    pub status: AutoMergeStatus,
    pub slots_freed: u32,
    /// Present when `status == "completed"`; distinguishes a no-op from transfers freeing zero slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<bool>,
    /// Present when `status` is `"rejected"` or `"stopped"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Surviving stacks whose quantity changed during this merge (`settled` command response).
    #[serde(default)]
    pub updated_items: Vec<InventoryItemDeltaView>,
    /// Merged source stacks removed from inventory during this merge (`settled` command response).
    #[serde(default)]
    pub removed_items: Vec<RemovedInventoryItemView>,
}

/// Settlement outcome of `select-character` or `logout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleOutcome {
    pub lifecycle: LifecyclePhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection: Option<String>,
}

/// Settlement outcome of `set-combat-mode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CombatModeOutcome {
    /// Confirmed server combat mode (`"peace"`, `"melee"`, `"missile"`, or `"magic"`).
    pub mode: String,
    /// `true` when the confirmed mode matches the requested mode (`false` if the server fell back to `"peace"`).
    pub matched: bool,
}

/// Settlement outcome of `inventory` moves/equips/drops/pickups/splits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InventoryOutcome {
    pub item: Guid,
    /// `"updated"`, `"despawned"`, `"already-in-target"`, or `"rejected"`.
    pub settled_by: String,
    /// Remaining stack count on `item` after a `split`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_stack_count: Option<u32>,
    /// Newly created stack summary (including container GUID and stack count) when `inventory` performed a `split`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_item: Option<InventoryItemView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Settlement outcome of `apply-equipment-set`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EquipmentSetOutcome {
    /// `"applied"`, `"already-equipped"`, or `"rejected"`.
    pub settled_by: String,
    /// Number of requested bindings satisfied in live equipment state when settled.
    pub satisfied: usize,
    /// Total number of requested bindings.
    pub total: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Settlement outcome of `close-container`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CloseContainerOutcome {
    pub guid: Guid,
    /// `"closed"`, `"already-closed"`, or `"aborted"`.
    pub settled_by: String,
}

/// Settlement outcome of `read-book-page`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BookPageOutcome {
    pub book: Guid,
    pub page_index: u32,
    pub author_name: String,
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Discriminated settlement outcome carried by `CommandResponse.outcome` when `wait.until = "settled"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CommandOutcome {
    Busy(BusyOperationOutcome),
    Appraisal(AppraisalOutcome),
    BookPage(BookPageOutcome),
    Progression(ProgressionOutcome),
    CharacterTitle(CharacterTitleOutcome),
    ItemUse(ItemUseOutcome),
    VendorTrade(VendorTradeResultView),
    HousingPayment(HousingPaymentResultView),
    HousingManagement(HousingManagementResultView),
    HousingQuery(HousingQueryOutcome),
    AutoMerge(AutoMergeOutcome),
    CloseContainer(CloseContainerOutcome),
    Navigation(LocalNavigationFinished),
    Jump(TargetedJumpFinished),
    Lifecycle(LifecycleOutcome),
    CombatMode(CombatModeOutcome),
    Inventory(InventoryOutcome),
    EquipmentSet(EquipmentSetOutcome),
}

/// Response returned by `POST /v1/command` and WS `command` requests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommandResponse {
    pub accepted: bool,
    pub correlation_id: Option<u64>,
    pub settled: bool,
    pub timed_out: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<CommandOutcome>,
    pub latest_event_seq: u64,
}

/// Unified read query enum shared by WebSocket (`WS /v1/ws`) and V8 scripting (`op_query`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ApiQuery {
    Info,
    Characters,
    SelfState,
    CharacterSheet,
    Enchantments,
    Spellbook,
    Recalls,
    CharacterOptions,
    ComponentTargets,
    DeathLocations,
    #[serde(rename_all = "camelCase")]
    Entities {
        #[serde(default)]
        filter: EntityFilter,
    },
    #[serde(rename_all = "camelCase")]
    EntityDetail {
        guid: Guid,
        #[serde(default)]
        include_properties: bool,
    },
    Inventory,
    Equipment,
    Combat,
    Trade,
    Vendor,
    Housing,
    Social,
    Selection,
    Waypoint,
    HudMarkers,
    HudStatus,
    HudBars,
    HudChatRules,
    #[serde(rename_all = "camelCase")]
    WorldCells {
        #[serde(default)]
        landblock: Option<Guid>,
    },
    #[serde(rename_all = "camelCase")]
    ContentSpells {
        #[serde(flatten)]
        filter: SpellListFilter,
    },
    #[serde(rename_all = "camelCase")]
    ContentSpell {
        id: u32,
        #[serde(default)]
        include: Option<SpellInclude>,
    },
    ContentSpellComponents {
        #[serde(default)]
        search: Option<String>,
    },
    ContentSkills,
}

/// Subscription topics for `GET /v1/events` and `WS /v1/ws`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApiEventTopic {
    Lifecycle,
    Busy,
    Confirmations,
    Errors,
    Vitals,
    Enchantments,
    Spellbook,
    CharacterSheet,
    EntitiesLifecycle,
    EntitiesFacts,
    EntitiesHealth,
    Appraisal,
    Books,
    Combat,
    Magic,
    Crafting,
    Inventory,
    Trade,
    Vendor,
    Housing,
    Chat,
    Social,
    Movement,
    Selection,
    Hud,
    Audio,
    Automation,
    CustomOpcodes,
}

impl ApiEventTopic {
    pub fn parse_name(name: &str) -> Option<Self> {
        let normalized = name.trim().replace('.', "_");
        Self::deserialize(
            serde::de::value::StrDeserializer::<serde::de::value::Error>::new(&normalized),
        )
        .ok()
    }
}

/// Speaker identity attached to chat/tell/emote events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventSpeaker {
    pub name: String,
    pub kind: ChatSpeakerKind,
    pub reply_target: Option<ChatTellTarget>,
}

/// Typed combat feedback payload emitted by `ApiEvent::CombatFeedback`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum CombatFeedbackDetail {
    AttackDone {
        error: String,
        ok: bool,
    },
    AttackCommenced,
    AttackerNotification {
        defender_name: String,
        damage_type: String,
        health_percent: f64,
        damage: u32,
        critical_hit: bool,
    },
    DefenderNotification {
        attacker_name: String,
        damage_type: String,
        health_percent: f64,
        damage: u32,
        damage_location: String,
        critical_hit: bool,
    },
    EvasionAttacker {
        defender_name: String,
    },
    EvasionDefender {
        attacker_name: String,
    },
    VictimNotification {
        death_message: String,
    },
    KillerNotification {
        death_message: String,
    },
    PlayerKilled {
        death_message: String,
        victim_id: Guid,
        killer_id: Guid,
    },
    /// Confirmed outgoing spell/periodic damage reported via server combat text.
    SpellDamage {
        amount: u32,
        critical_hit: bool,
        message: String,
    },
    /// Confirmed outgoing or incoming spell resistance reported via server combat text.
    SpellResisted {
        self_resisted: bool,
        message: String,
    },
}

/// Flattened outcome status of an appraisal (`request-appraisal` / `AppraisalCompleted`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AppraisalStatus {
    /// Facts-only appraisal settled without requesting full object inspection.
    FactsOnly,
    /// Full object inspection snapshot is attached in `inspection`.
    Ready,
    /// Server rejected the appraisal request.
    Rejected,
    /// Target entity or vendor item no longer resolves.
    Missing,
    /// Disclosed facts could not be interpreted (details in `reason`).
    Unavailable,
}

/// Semantic event payload stored in the `seq`-indexed ring buffer and pushed to subscribers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ApiEvent {
    LifecycleChanged {
        lifecycle: LifecyclePhaseView,
    },
    #[serde(rename_all = "camelCase")]
    BusyStateChanged {
        busy: Option<BusyOperationKind>,
    },
    #[serde(rename_all = "camelCase")]
    BusyOperationFinished {
        operation: BusyOperationKind,
        succeeded: bool,
        error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        weenie_error: Option<String>,
        timed_out: bool,
    },
    #[serde(rename_all = "camelCase")]
    ConfirmationChanged {
        confirmation: Option<ConfirmationView>,
    },
    #[serde(rename_all = "camelCase")]
    ErrorNotice {
        source: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        weenie_error: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    WorldContainerClosed {
        guid: Guid,
    },
    VitalsUpdated,
    EnchantmentsUpdated,
    #[serde(rename_all = "camelCase")]
    SpellbookUpdated {
        spell_ids: Vec<u32>,
    },
    CharacterSheetUpdated,
    /// Local progression dispatch or rejection feedback emitted on `character_sheet`.
    #[serde(rename_all = "camelCase")]
    ProgressionFeedback {
        feedback: ProgressionFeedbackView,
    },
    #[serde(rename_all = "camelCase")]
    EntitySpawned {
        guid: Guid,
        name: String,
        wcid: Option<u32>,
    },
    #[serde(rename_all = "camelCase")]
    EntityDespawned {
        guid: Guid,
    },
    #[serde(rename_all = "camelCase")]
    EntityFactsChanged {
        upserted: Vec<Guid>,
        removed: Vec<Guid>,
    },
    #[serde(rename_all = "camelCase")]
    EntityHealthUpdated {
        guid: Guid,
        health_fraction: f32,
    },
    #[serde(rename_all = "camelCase")]
    AppraisalCompleted {
        guid: Guid,
        facts_only: bool,
        status: AppraisalStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inspection: Option<ObjectInspectionView>,
    },
    #[serde(rename_all = "camelCase")]
    CombatModeUpdated {
        mode: String,
    },
    #[serde(rename_all = "camelCase")]
    CombatFeedback {
        detail: CombatFeedbackDetail,
    },
    #[serde(rename_all = "camelCase")]
    CombatStatusUpdated {
        state: ClientCombatControlState,
        target: Option<Guid>,
    },
    #[serde(rename_all = "camelCase")]
    SpellCastTargetUpdated {
        target: Option<Guid>,
    },
    #[serde(rename_all = "camelCase")]
    ItemUseFinished {
        sequence: u32,
        outcome: ItemUseCompletionView,
    },
    #[serde(rename_all = "camelCase")]
    SalvageSubmitted {
        sequence: u32,
        outcome: SalvageSubmitOutcomeView,
    },
    #[serde(rename_all = "camelCase")]
    AutoMergeFinished {
        outcome: AutoMergeOutcome,
    },
    #[serde(rename_all = "camelCase")]
    TradeUpdated {
        trade: TradeView,
    },
    #[serde(rename_all = "camelCase")]
    VendorUpdated {
        vendor: Option<VendorView>,
    },
    #[serde(rename_all = "camelCase")]
    VendorTradeFinished {
        result: VendorTradeResultView,
    },
    /// Authoritative effective-home, crystal, access, or search snapshot update.
    #[serde(rename_all = "camelCase")]
    HousingUpdated {
        housing: Box<HousingView>,
    },
    /// Accepted housing crystal profile received after using a nearby house crystal.
    #[serde(rename_all = "camelCase")]
    HousingCrystalOpened {
        crystal: HousingCrystalInfoView,
    },
    /// Terminal receipt for a `housing` `pay` submission.
    #[serde(rename_all = "camelCase")]
    HousingPaymentFinished {
        result: HousingPaymentResultView,
    },
    /// Terminal receipt for a `housing` `manage` submission.
    #[serde(rename_all = "camelCase")]
    HousingManagementFinished {
        result: HousingManagementResultView,
    },
    #[serde(rename_all = "camelCase")]
    Chat {
        channel: String,
        speaker: Option<EventSpeaker>,
        message: String,
        /// Raw retail/custom `ChatMessageType` numeric ID when originating from a typed server
        /// text message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_type_id: Option<u32>,
    },
    #[serde(rename_all = "camelCase")]
    Tell {
        speaker: EventSpeaker,
        message: String,
    },
    #[serde(rename_all = "camelCase")]
    ChannelMessage {
        channel: ChatChannelKind,
        speaker: EventSpeaker,
        message: String,
    },
    #[serde(rename_all = "camelCase")]
    SocialUpdated {
        section: String,
    },
    #[serde(rename_all = "camelCase")]
    NavigationFinished {
        finished: LocalNavigationFinished,
    },
    #[serde(rename_all = "camelCase")]
    JumpFinished {
        finished: TargetedJumpFinished,
    },
    #[serde(rename_all = "camelCase")]
    TeleportStarted {
        sequence: u16,
    },
    #[serde(rename_all = "camelCase")]
    ForcedReposition {
        guid: Guid,
        position: WorldPosition,
    },
    #[serde(rename_all = "camelCase")]
    SelectionChanged {
        guid: Option<Guid>,
    },
    /// Emitted on `hud` when h3d's active outdoor navigation waypoint changes or is cleared.
    #[serde(rename_all = "camelCase")]
    WaypointChanged {
        waypoint: Option<HudWaypointView>,
    },
    /// Emitted on `hud` when h3d's persistent API status HUD panel changes or is cleared.
    #[serde(rename_all = "camelCase")]
    StatusChanged {
        status: Option<HudStatusPanel>,
    },
    #[serde(rename_all = "camelCase")]
    AutomationPausedChanged {
        paused: bool,
    },
    /// Local message sent by the user to Live API clients via `/api say` or `/bot`.
    #[serde(rename_all = "camelCase")]
    UserMessage {
        text: String,
    },
    /// Full book/note metadata received after opening a readable object (`use-entity` / `use-item`).
    #[serde(rename_all = "camelCase")]
    BookOpened {
        guid: Guid,
        name: String,
        book: BookView,
    },
    /// Updated book state after a `read-book-page` response merged page text.
    #[serde(rename_all = "camelCase")]
    BookPageUpdated {
        guid: Guid,
        book: BookView,
    },
    /// Observed end of an active player summon (death or server removal).
    #[serde(rename_all = "camelCase")]
    SummonEnded {
        guid: Guid,
        owner: Guid,
        cause: holtburger_world::summon::SummonEndCause,
    },
    /// Server-triggered sound cue bound to an emitting object (keyed by retail `SoundType`,
    /// e.g. `TriggerActivated = 156` / `0x9C` for pressure plates and switches).
    #[serde(rename_all = "camelCase")]
    SoundCue {
        guid: Guid,
        sound_id: u32,
        volume: f32,
    },
    /// Incoming non-retail / unmodeled server opcode payload (`GameMessage::Unknown` or
    /// `GameEvent::Unknown`) emitted on `custom_opcodes`. Known retail opcodes are never emitted.
    #[serde(rename_all = "camelCase")]
    CustomOpcode {
        envelope: IncomingCustomOpcodeEnvelope,
        opcode: u32,
        data_base64: String,
    },
}

/// Ordered event envelope returned by `GET /v1/events` and pushed on `WS /v1/ws`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiEventEnvelope {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub topic: ApiEventTopic,
    pub event: ApiEvent,
}

/// Cursor-paginated response from `GET /v1/events`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EventsPage {
    pub events: Vec<ApiEventEnvelope>,
    pub next_seq: u64,
    /// Non-null when events older than the requested `since` cursor were evicted from the ring buffer.
    pub dropped_before: Option<u64>,
}

/// Opt-in live-only motion sample pushed over WebSocket when `includeMotionHz` is enabled.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MotionEventFrame {
    pub guid: Guid,
    pub position: WorldPosition,
    pub timestamp_ms: u64,
}

/// Client-to-server WebSocket message (`WS /v1/ws`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WsClientFrame {
    #[serde(rename_all = "camelCase")]
    Query { id: u64, query: ApiQuery },
    #[serde(rename_all = "camelCase")]
    Preview { id: u64, preview: ApiPreviewRequest },
    #[serde(rename_all = "camelCase")]
    Command {
        id: u64,
        command: ApiCommand,
        #[serde(default)]
        wait: WaitPolicy,
    },
    #[serde(rename_all = "camelCase")]
    Subscribe {
        id: u64,
        /// Empty subscribes to all semantic topics.
        #[serde(default)]
        topics: Vec<ApiEventTopic>,
        /// Optional starting sequence cursor for catch-up replay from the ring buffer.
        #[serde(default)]
        since: Option<u64>,
        /// Optional live throttled motion feed rate in Hz (1..=15); never stored in the ring buffer.
        #[serde(default)]
        include_motion_hz: Option<u8>,
    },
}

/// Server-to-client WebSocket message (`WS /v1/ws`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WsServerFrame {
    /// Reply correlated to a client `query`, `preview`, `command`, or `subscribe` frame.
    /// `result` matches the corresponding REST response shape, or `{ "subscribed": [...],
    /// "latestEventSeq": u64, "nextSeq": u64, "replayed": usize, "droppedBefore": u64 | null }`
    /// for `subscribe`.
    #[serde(rename_all = "camelCase")]
    Response { id: u64, result: Value },
    #[serde(rename_all = "camelCase")]
    Error { id: u64, error: ApiError },
    #[serde(rename_all = "camelCase")]
    Event { envelope: ApiEventEnvelope },
    #[serde(rename_all = "camelCase")]
    Motion { motion: MotionEventFrame },
}

/// Converts a `snake_case` JSON key into `camelCase`; leaves PascalCase and ALL_CAPS keys intact.
fn snake_to_camel_key(key: &str) -> String {
    if !key.contains('_') || !key.bytes().any(|b| b.is_ascii_lowercase()) {
        return key.to_string();
    }
    let mut out = String::with_capacity(key.len());
    let mut capitalize_next = false;
    for ch in key.chars() {
        if ch == '_' {
            capitalize_next = !out.is_empty();
        } else if capitalize_next {
            out.push(ch.to_ascii_uppercase());
            capitalize_next = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// Recursively normalizes `snake_case` object keys to `camelCase` for internal world/protocol blobs.
pub(crate) fn camelize_json(value: Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.into_iter().map(camelize_json).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (snake_to_camel_key(&k), camelize_json(v)))
                .collect(),
        ),
        other => other,
    }
}

/// Serializes an internal world/protocol value to JSON with `camelCase` object keys.
pub(crate) fn to_camel_json<T: Serialize>(value: T) -> Option<Value> {
    serde_json::to_value(value).ok().map(camelize_json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn camelize_json_converts_snake_case_and_preserves_pascal_and_caps() {
        let input = json!({
            "attr_type": "Strength",
            "nested_items": [{ "merge_key": 1, "alreadyCamel": true, "ItemType": 4, "ALL_CAPS": 9 }],
        });
        let actual = camelize_json(input);
        assert_eq!(
            actual,
            json!({
                "attrType": "Strength",
                "nestedItems": [{ "mergeKey": 1, "alreadyCamel": true, "ItemType": 4, "ALL_CAPS": 9 }],
            })
        );
    }

    #[test]
    fn raycast_spec_accepts_world_point_and_world_position_and_rejects_unknown_fields() {
        let from_point: RaycastSpec = serde_json::from_value(json!({
            "from": { "landblockId": 0x8802_02acu32, "coords": { "x": 1.0, "y": 2.0, "z": 3.0 } },
            "to": { "landblockId": 0x8802_02acu32, "coords": { "x": 4.0, "y": 5.0, "z": 6.0 } },
        }))
        .expect("rotation-free WorldPoint must deserialize into RaycastSpec");
        assert_eq!(
            from_point.from.unwrap().to_world_position().rotation,
            Quaternion::identity()
        );

        let from_position: RaycastSpec = serde_json::from_value(json!({
            "from": {
                "landblockId": 0x8802_02acu32,
                "coords": { "x": 1.0, "y": 2.0, "z": 3.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
            "to": {
                "landblockId": 0x8802_02acu32,
                "coords": { "x": 4.0, "y": 5.0, "z": 6.0 },
                "rotation": { "w": 1.0, "x": 0.0, "y": 0.0, "z": 0.0 }
            },
        }))
        .expect("full WorldPosition must deserialize into RaycastSpec");
        assert!(from_position.from.unwrap().rotation.is_some());

        let unknown_field = serde_json::from_value::<RaycastSpec>(json!({
            "from": {
                "landblockId": 0x8802_02acu32,
                "coords": { "x": 1.0, "y": 2.0, "z": 3.0 },
                "bogus": true
            },
            "to": { "landblockId": 0x8802_02acu32, "coords": { "x": 4.0, "y": 5.0, "z": 6.0 } },
        }));
        assert!(unknown_field.is_err());
    }
}
