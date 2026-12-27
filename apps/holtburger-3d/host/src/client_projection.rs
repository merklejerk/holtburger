//! Client-specific projection from core view events to the renderer contract.

use std::collections::HashMap;

use holtburger_common::{CharacterOption, Guid, stats::VitalType};
use holtburger_core::client::container_auto_merge::AutoMergeOutcome;
use holtburger_core::client::types::{
    ChatChannelKind, ChatChannelSource, ChatSpeakerKind, ChatTellTarget, CombatFeedback,
    CombatOutcomeContext, ServerTextCombatOutcomeKind,
};
use holtburger_core::errors::{
    format_action_result_message, format_entity_use_feedback, format_weenie_error,
    is_actually_weenie_error,
};
use holtburger_core::{ActionResultReason, BusyOperationKind, BusyOperationResult};
use holtburger_core::{
    ClientApplicationSnapshot, ClientCameraStartReceipt, ClientCameraTick,
    ClientCharacterMotionCapabilities, ClientDynamicScriptCue, ClientDynamicSoundCue,
    ClientExitCause, ClientLifecycleState, ClientViewEvent, DynamicEntityEvent,
    PreciseJumpEvaluation, PreciseJumpEvaluationStatus, PreciseJumpProgress, PreciseJumpTargetView,
    combat_feedback_message,
};
use holtburger_protocol::errors::WeenieError;
use holtburger_protocol::messages::{ChatMessageType, ChatMessageTypeId};
use holtburger_world::book::BookData;
use holtburger_world::stats::Vital;
use serde::{Deserialize, Serialize};

/// Confirmed outgoing combat outcome consumed by h3d's combat effects owner.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientCombatOutcomeKindWire {
    /// Confirmed amount and critical styling, including zero damage.
    Damage { amount: u32, critical_hit: bool },
    /// Explicit defender evasion; not an inferred absence of damage.
    Evaded,
    /// Explicit spell resistance; distinct from physical evasion.
    Resisted,
}

/// Producer identity and attribution accompany one transient outcome.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCombatOutcomeWire {
    /// Generation stamped at core receipt, not transport publication.
    pub world_generation: u64,
    /// Read-only best-effort attribution from the shared combat owner.
    pub attribution: holtburger_core::client::types::CombatOutcomeAttribution,
    /// Narrow presentation payload; complete combat facts remain in core feedback.
    pub outcome: ClientCombatOutcomeKindWire,
}

/// Confirmed incoming spell resisted by the local player; no target attribution applies.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientSelfSpellResistedWire {
    /// Generation stamped at core receipt, not transport publication.
    pub world_generation: u64,
}

/// Reader facts projected from retained world book data; editing metadata stays server-side.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientBookWire {
    /// Server object whose page state this snapshot describes.
    pub guid: Guid,
    /// Actual page entries in server order; capacity is intentionally absent.
    pub pages: Vec<ClientBookPageWire>,
    /// Book-level inscription, separate from individual page text.
    pub inscription: Option<String>,
    /// Book-level scribe signature.
    pub author_name: Option<String>,
}

/// One page, with absent text distinguished from a loaded empty page.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientBookPageWire {
    /// Zero-based page request identity.
    pub index: u32,
    /// Page author as disclosed by the server.
    pub author_name: String,
    /// None means the page needs an explicit text request.
    pub text: Option<String>,
}

impl ClientBookWire {
    fn from_world(guid: Guid, book: &BookData) -> Self {
        Self {
            guid,
            pages: book
                .pages
                .iter()
                .map(|page| ClientBookPageWire {
                    index: page.index,
                    author_name: page.author_name.clone(),
                    text: page.page_text.clone(),
                })
                .collect(),
            inscription: book.inscription.clone(),
            author_name: book.author_name.clone(),
        }
    }
}

/// Full response opens a book; page updates only refresh the open reader.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientBookOpenedWire {
    /// Display title captured from the accepted entity.
    pub name: String,
    /// Complete initial page state for the opened book.
    pub book: ClientBookWire,
}

/// Cold UI stance; unknown is preserved until character facts arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientCombatMode {
    Unknown,
    Peace,
    Melee,
    Missile,
    Magic,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCombatRefillWire {
    pub elapsed_ms: u64,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCombatStatusWire {
    /// Latest processed begin/stop identity, independent of retained attack intent.
    pub processed_intent_sequence: u64,
    pub desired: Option<holtburger_core::ClientCombatEngagement>,
    pub state: holtburger_core::ClientCombatControlState,
    pub refill: Option<ClientCombatRefillWire>,
}

impl From<holtburger_core::ClientCombatStatus> for ClientCombatStatusWire {
    fn from(value: holtburger_core::ClientCombatStatus) -> Self {
        let now = std::time::Instant::now();
        Self {
            processed_intent_sequence: value.processed_intent_sequence,
            desired: value.desired,
            state: value.state,
            refill: value.refill.map(|refill| ClientCombatRefillWire {
                elapsed_ms: now
                    .saturating_duration_since(refill.started_at)
                    .min(refill.duration)
                    .as_millis()
                    .try_into()
                    .expect("combat refill elapsed time must fit the wire contract"),
                duration_ms: refill
                    .duration
                    .as_millis()
                    .try_into()
                    .expect("combat refill duration must fit the wire contract"),
            }),
        }
    }
}

impl From<holtburger_protocol::messages::combat::CombatMode> for ClientCombatMode {
    fn from(mode: holtburger_protocol::messages::combat::CombatMode) -> Self {
        use holtburger_protocol::messages::combat::CombatMode;
        match mode {
            CombatMode::Undef => Self::Unknown,
            CombatMode::NonCombat => Self::Peace,
            CombatMode::Melee => Self::Melee,
            CombatMode::Missile => Self::Missile,
            CombatMode::Magic => Self::Magic,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientVitalKind {
    Health,
    Stamina,
    Mana,
}

/// App-owned presentation class for ephemeral action feedback.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientActionFeedbackTone {
    /// Use/approach progress may yield to an active warning without losing a terminal result.
    Progress,
    Status,
    Warning,
}

/// Human-readable action result; protocol errors stop at the host boundary.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientActionFeedback {
    /// Shared formatted message, including any server-supplied parameter.
    pub message: String,
    /// Presentation class chosen by the app's host projection.
    pub tone: ClientActionFeedbackTone,
    /// Equipment requests affected by this warning; renderer supplies saved names/slot labels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub equipment: Option<Vec<ClientEquipmentBindingWire>>,
}

/// Numeric equipment bindings at the app host boundary; no saved-loadout metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClientEquipmentBindingWire {
    /// Exact owned item identity, or None for an explicit empty-location request.
    pub item: Option<Guid>,
    /// Requested location bits, resolved by shared equipment semantics.
    pub target: u32,
}

impl From<holtburger_core::client::equipment_set::EquipmentBinding> for ClientEquipmentBindingWire {
    fn from(binding: holtburger_core::client::equipment_set::EquipmentBinding) -> Self {
        Self {
            item: binding.item,
            target: binding.target.bits(),
        }
    }
}

/// Recoverable question; the renderer echoes only its opaque receipt when answering.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientConfirmation {
    /// Decimal receipt preserves all u64 bits across JavaScript.
    pub request_id: String,
    /// App-formatted question; protocol-specific confirmation families stay in the host.
    pub text: String,
}

impl From<&holtburger_core::ActiveCharacterConfirmation> for ClientConfirmation {
    fn from(value: &holtburger_core::ActiveCharacterConfirmation) -> Self {
        Self {
            request_id: value.request_id.to_string(),
            text: match value.confirmation_type {
                // ACE's Fellowship.AddFellowshipMember sends only the inviter's name.
                holtburger_common::ConfirmationType::Fellowship => {
                    format!(
                        "{} has invited you to join their party. Accept?",
                        value.text
                    )
                }
                _ => value.text.clone(),
            },
        }
    }
}

/// One local-player vital level, projected without exposing world stat internals.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientVitalWire {
    pub kind: ClientVitalKind,
    pub current: u32,
    pub maximum: u32,
}

/// Preserved semantic server text category; reserved and unknown IDs remain explicit.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum ClientChatCategoryWire {
    Known(ClientChatKnownCategoryWire),
    Unknown { raw: u32 },
}

/// Display categories interpreted at the host boundary, independent of packet shape.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientChatKnownCategoryWire {
    Broadcast,
    AllChannels,
    Speech,
    Tell,
    OutgoingTell,
    System,
    Combat,
    Magic,
    Channel,
    ChannelSend,
    Social,
    SocialSend,
    Emote,
    Advancement,
    Abuse,
    Help,
    Appraisal,
    Spellcasting,
    Allegiance,
    Fellowship,
    WorldBroadcast,
    CombatEnemy,
    CombatSelf,
    Recall,
    Craft,
    Salvaging,
    AdminTell,
}

impl From<ChatMessageTypeId> for ClientChatCategoryWire {
    fn from(value: ChatMessageTypeId) -> Self {
        match value.known() {
            Some(ChatMessageType::Broadcast) => Self::Known(ClientChatKnownCategoryWire::Broadcast),
            Some(ChatMessageType::AllChannels) => {
                Self::Known(ClientChatKnownCategoryWire::AllChannels)
            }
            Some(ChatMessageType::Speech) => Self::Known(ClientChatKnownCategoryWire::Speech),
            Some(ChatMessageType::Tell) => Self::Known(ClientChatKnownCategoryWire::Tell),
            Some(ChatMessageType::OutgoingTell) => {
                Self::Known(ClientChatKnownCategoryWire::OutgoingTell)
            }
            Some(ChatMessageType::System) => Self::Known(ClientChatKnownCategoryWire::System),
            Some(ChatMessageType::Combat) => Self::Known(ClientChatKnownCategoryWire::Combat),
            Some(ChatMessageType::Magic) => Self::Known(ClientChatKnownCategoryWire::Magic),
            Some(ChatMessageType::Channel) => Self::Known(ClientChatKnownCategoryWire::Channel),
            Some(ChatMessageType::ChannelSend) => {
                Self::Known(ClientChatKnownCategoryWire::ChannelSend)
            }
            Some(ChatMessageType::Social) => Self::Known(ClientChatKnownCategoryWire::Social),
            Some(ChatMessageType::SocialSend) => {
                Self::Known(ClientChatKnownCategoryWire::SocialSend)
            }
            Some(ChatMessageType::Emote) => Self::Known(ClientChatKnownCategoryWire::Emote),
            Some(ChatMessageType::Advancement) => {
                Self::Known(ClientChatKnownCategoryWire::Advancement)
            }
            Some(ChatMessageType::Abuse) => Self::Known(ClientChatKnownCategoryWire::Abuse),
            Some(ChatMessageType::Help) => Self::Known(ClientChatKnownCategoryWire::Help),
            Some(ChatMessageType::Appraisal) => Self::Known(ClientChatKnownCategoryWire::Appraisal),
            Some(ChatMessageType::Spellcasting) => {
                Self::Known(ClientChatKnownCategoryWire::Spellcasting)
            }
            Some(ChatMessageType::Allegiance) => {
                Self::Known(ClientChatKnownCategoryWire::Allegiance)
            }
            Some(ChatMessageType::Fellowship) => {
                Self::Known(ClientChatKnownCategoryWire::Fellowship)
            }
            Some(ChatMessageType::WorldBroadcast) => {
                Self::Known(ClientChatKnownCategoryWire::WorldBroadcast)
            }
            Some(ChatMessageType::CombatEnemy) => {
                Self::Known(ClientChatKnownCategoryWire::CombatEnemy)
            }
            Some(ChatMessageType::CombatSelf) => {
                Self::Known(ClientChatKnownCategoryWire::CombatSelf)
            }
            Some(ChatMessageType::Recall) => Self::Known(ClientChatKnownCategoryWire::Recall),
            Some(ChatMessageType::Craft) => Self::Known(ClientChatKnownCategoryWire::Craft),
            Some(ChatMessageType::Salvaging) => Self::Known(ClientChatKnownCategoryWire::Salvaging),
            Some(ChatMessageType::AdminTell) => Self::Known(ClientChatKnownCategoryWire::AdminTell),
            _ => Self::Unknown { raw: value.raw() },
        }
    }
}

/// The numeric identity has a different namespace in each channel transport.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientChatChannelSourceWire {
    /// Legacy channels have no Turbine room or chat-type namespace.
    Legacy { channel_id: u32 },
    /// Unknown room/type values remain available to the history label without guessing meaning.
    Turbine { room_id: u32, type_id: u32 },
}

/// One already-interpreted chat line with variant-specific fields enforced by the wire shape.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientChatMessageWire {
    Speech {
        category: ClientChatCategoryWire,
        sender: String,
        speaker_kind: ChatSpeakerKind,
        message: String,
    },
    Tell {
        category: ClientChatCategoryWire,
        target: Option<ChatTellTarget>,
        sender: String,
        speaker_kind: ChatSpeakerKind,
        message: String,
    },
    Channel {
        channel: ChatChannelKind,
        origin: ClientChatChannelSourceWire,
        sender: String,
        speaker_kind: ChatSpeakerKind,
        message: String,
    },
    Server {
        category: ClientChatCategoryWire,
        message: String,
    },
    System {
        message: String,
    },
    /// A refused chat action stays visible even when conversation filters are disabled.
    Error {
        message: String,
    },
    Combat {
        message: String,
        emphasized: bool,
        /// Typed defender evasion survives formatting for local chat admission.
        self_evasion: bool,
    },
    Emote {
        sender: String,
        speaker_kind: ChatSpeakerKind,
        message: String,
    },
    SoulEmote {
        sender: String,
        speaker_kind: ChatSpeakerKind,
        message: String,
    },
}

/// Renderer-safe lifecycle state. Core's broad state and protocol packet values stop here.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientLifecycleWire {
    Connecting,
    Authenticating,
    CharacterSelection {
        /// Advertised account capacity, including occupied pending-deletion slots.
        max_slots: u32,
        characters: Vec<holtburger_core::ClientCharacterSummary>,
        /// Shared explanation retained after recoverable entry refusal.
        rejection: Option<String>,
    },
    EnteringWorld {
        character_guid: Guid,
    },
    PortalSpace {
        /// Generation shared by the pending world replacement and its renderer products.
        world_generation: u64,
        /// Authority-proven reason for replacing the active scene.
        cause: holtburger_core::ClientWorldActivationCause,
    },
    InWorld,
    /// Character logout retains the authenticated transport.
    LoggingOut,
    Exiting {
        cause: ClientExitCause,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCurrentState {
    /// Character-bound barber interaction and retained local racial effects.
    pub barber: holtburger_core::client::barber::BarberSnapshot,
    /// Recoverable management operation and latest server-confirmed result.
    pub character_management: holtburger_core::client::types::CharacterManagementState,
    /// Latest complete gameplay visual, retained through event-stream recovery.
    pub player_visual_capture: Option<holtburger_core::client::player_visual::PlayerVisualCapture>,
    /// Fellowship replacement baseline, independent of sibling events.
    pub party: Option<crate::client_party::ClientPartySnapshot>,
    /// Last accepted friend list; None until delivery or after retirement.
    pub friends: Option<holtburger_world::state::friends::FriendsState>,
    /// Shared resolved contract facts; None outside a character lifetime.
    pub contracts: Option<holtburger_world::state::contracts::ContractsSnapshot>,
    /// Character-owned ignore facts and basic scope eligibility.
    pub squelch: Option<crate::client_squelch::ClientSquelchSnapshot>,
    /// Partial allegiance facts and bounded refresh progress.
    pub allegiance: crate::client_allegiance::ClientAllegianceSnapshot,
    /// Server-saved character preferences, absent before character description or after retirement.
    pub character_preferences: Option<ClientCharacterPreferences>,
    /// Effective-home and crystal facts recovered atomically with the character.
    pub housing: holtburger_core::client::housing::HousingSnapshot,
    /// Core-derived current permission and lifecycle admission for map teleport.
    pub can_teleport_from_map: bool,
    /// Core-filtered standard recall attempts.
    pub recall_destinations: Vec<holtburger_core::client::recall::RecallDestination>,
    /// Shared transport observation, absent before the first completed interval.
    pub connection: Option<holtburger_core::client::connection::ConnectionSample>,
    /// Server-confirmed P2P offers, atomically recovered with their item descriptions.
    pub trade: holtburger_core::client::trade::TradeSnapshot,
    /// Retained vendor catalog and terms, recovered without implying UI open state.
    pub vendor: Option<crate::client_vendor::ClientVendorSnapshot>,
    /// Complete knowledge, absent until the initial character description.
    pub known_spells: Option<Vec<u32>>,
    /// Shared player enchantment resolution, absent until character description.
    pub enchantments: Option<holtburger_world::enchantments::ResolvedEnchantments>,
    /// Server-confirmed stance for the combat shortcut.
    pub combat_mode: ClientCombatMode,
    /// Shared social-command admission, including accepted server motion stance.
    pub social_motion_ready: bool,
    /// Desired targeted combat and shared repeat lifecycle.
    pub combat: ClientCombatStatusWire,
    /// Non-self recipient retained by the current spell operation until completion or retirement.
    pub spell_cast_target: Option<Guid>,
    /// Accepted local-player entity response override.
    pub entity_collision_disabled: bool,
    /// Whether manual, locally steered, server-directed, or targeted-jump locomotion is active.
    pub local_locomotion_active: bool,
    /// Complete renderer-facing lifecycle level.
    pub lifecycle: ClientLifecycleWire,
    /// Exact local-player identity, absent until the server creates the player object.
    pub local_player_guid: Option<Guid>,
    /// Synchronized server time, absent until a server time-sync arrives.
    pub server_time: Option<f64>,
    /// Monotonic generation invalidating presentation history across discontinuities.
    pub world_generation: u64,
    /// Latest server-provided world name.
    pub world_name: Option<String>,
    /// Current login account identity for the HUD server-label tooltip.
    pub account_name: String,
    /// Current local-player display name.
    pub player_name: Option<String>,
    /// Complete local-player vital replacement level.
    pub vitals: Vec<ClientVitalWire>,
    /// Complete character facts, absent until the active description arrives.
    pub character_sheet: Option<Box<holtburger_core::ClientCharacterSheet>>,
    /// Current jump charge timing, absent until core has complete authority facts.
    pub character_motion: Option<ClientCharacterMotionCapabilitiesWire>,
    /// Pending interaction, recovered with the application snapshot.
    pub active_confirmation: Option<ClientConfirmation>,
    /// Complete focused dynamic-entity replacement level.
    pub dynamic: holtburger_core::DynamicEntitySnapshot,
    /// Complete retained entity/storage baseline for inventory and selection.
    pub entities: holtburger_core::ClientEntitySnapshot,
}

/// Server-backed appearance preferences exposed to the client HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientAppearanceOptions {
    /// Whether server-authored appearance includes equipped headwear.
    pub show_helmet: bool,
    /// Whether server-authored appearance includes the equipped cloak.
    pub show_cloak: bool,
}

impl From<holtburger_core::PlayerCharacterOptions> for ClientAppearanceOptions {
    fn from(options: holtburger_core::PlayerCharacterOptions) -> Self {
        Self {
            show_helmet: options.is_enabled(CharacterOption::ShowYourHelmOrHeadGear),
            show_cloak: options.is_enabled(CharacterOption::ShowYourCloak),
        }
    }
}

/// Unified server-backed character preferences projected once per snapshot or update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCharacterPreferences {
    /// Appearance visibility preferences.
    pub appearance: ClientAppearanceOptions,
    /// Gameplay behavior preferences.
    pub gameplay: crate::client_gameplay::ClientGameplayPreferences,
    /// Fellowship creation and invitation preferences.
    pub party: crate::client_party::ClientPartyPreferences,
    /// Friend visibility preferences.
    pub friends: crate::client_friends::ClientFriendsPreferences,
    /// Allegiance presence notification preferences.
    pub allegiance: crate::client_allegiance::ClientAllegiancePreferences,
}

impl From<holtburger_core::PlayerCharacterOptions> for ClientCharacterPreferences {
    fn from(options: holtburger_core::PlayerCharacterOptions) -> Self {
        Self {
            appearance: options.into(),
            gameplay: options.into(),
            party: options.into(),
            friends: options.into(),
            allegiance: options.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCharacterMotionCapabilitiesWire {
    pub full_charge_duration_ms: u64,
}

impl From<ClientCharacterMotionCapabilities> for ClientCharacterMotionCapabilitiesWire {
    fn from(capabilities: ClientCharacterMotionCapabilities) -> Self {
        Self {
            full_charge_duration_ms: capabilities
                .full_charge_duration
                .as_millis()
                .try_into()
                .expect("character jump charge duration must fit the host wire contract"),
        }
    }
}

/// Projected active automation steering target ready for 3D world marker presentation.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientAutomationSteeringTargetWire {
    MoveTo {
        position: [f32; 3],
        render_scope_key: String,
        arrival_distance: f32,
    },
    Approach {
        guid: Guid,
    },
    Follow {
        guid: Guid,
        settled: bool,
    },
}

/// Projected active automation targeted-jump landing marker.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientAutomationJumpTargetWire {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub render_scope_key: String,
}

/// Active automation movement targets forwarded to h3d's 3D overlay presenter.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientAutomationMovementTargetsWire {
    pub steering: Option<ClientAutomationSteeringTargetWire>,
    pub targeted_jump: Option<ClientAutomationJumpTargetWire>,
}

fn project_automation_movement_targets(
    targets: holtburger_core::ClientLocalMovementTargets,
) -> ClientAutomationMovementTargetsWire {
    use holtburger_core::LocalSteeringGoal;
    use holtburger_core::client::control::ControlSource;

    let project_move_to = |destination: &holtburger_common::position::WorldPosition,
                           arrival_distance: f32| {
        crate::placed_motion_presentation::world_position_to_scene_point(destination)
            .ok()
            .map(
                |(position, render_scope_key)| ClientAutomationSteeringTargetWire::MoveTo {
                    position,
                    render_scope_key,
                    arrival_distance,
                },
            )
    };
    let steering = targets
        .steering
        .filter(|active| active.origin == ControlSource::Automation)
        .and_then(|active| match active.goal {
            LocalSteeringGoal::MoveTo {
                destination,
                arrival_distance,
                ..
            } => project_move_to(&destination, arrival_distance),
            LocalSteeringGoal::FollowPath {
                waypoints,
                arrival_distance,
                ..
            } => waypoints
                .last()
                .and_then(|destination| project_move_to(destination, arrival_distance)),
            LocalSteeringGoal::Approach { target, .. } => {
                Some(ClientAutomationSteeringTargetWire::Approach { guid: target })
            }
            LocalSteeringGoal::Follow { target, .. } => {
                Some(ClientAutomationSteeringTargetWire::Follow {
                    guid: target,
                    settled: active.settled,
                })
            }
            LocalSteeringGoal::FaceHeading { .. } | LocalSteeringGoal::FaceEntity { .. } => None,
        });

    let targeted_jump = targets
        .targeted_jump
        .filter(|active| active.origin == ControlSource::Automation)
        .and_then(|active| {
            let (position, render_scope_key) =
                crate::placed_motion_presentation::world_position_to_scene_point(&active.target)
                    .ok()?;
            let normal =
                crate::placed_motion_presentation::ac_direction_to_scene(active.normal).ok()?;
            Some(ClientAutomationJumpTargetWire {
                position,
                normal,
                render_scope_key,
            })
        });

    ClientAutomationMovementTargetsWire {
        steering,
        targeted_jump,
    }
}

/// Collision target placement in one explicit normalized outdoor anchor frame.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClientPreciseJumpTargetWire {
    pub anchor: Guid,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub committed_cell: Option<Guid>,
}

impl From<PreciseJumpTargetView> for ClientPreciseJumpTargetWire {
    fn from(target: PreciseJumpTargetView) -> Self {
        Self {
            anchor: target.anchor,
            point: vec3_wire(target.point),
            normal: vec3_wire(target.normal),
            committed_cell: target.committed_cell,
        }
    }
}

/// Selected launch feedback followed by independent collision prediction.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "phase",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientPreciseJumpEvaluationWire {
    LaunchResolved {
        camera: holtburger_core::ClientCameraIdentity,
        sequence: u64,
        launch: Box<ClientPreciseJumpLaunchWire>,
    },
    Completed {
        #[serde(flatten)]
        evaluation: ClientPreciseJumpCompletedEvaluationWire,
    },
}

impl From<PreciseJumpProgress> for ClientPreciseJumpEvaluationWire {
    fn from(progress: PreciseJumpProgress) -> Self {
        match progress {
            PreciseJumpProgress::LaunchResolved(progress) => Self::LaunchResolved {
                camera: progress.camera,
                sequence: progress.sequence.0,
                launch: Box::new(progress.launch.into()),
            },
            PreciseJumpProgress::Completed(evaluation) => Self::Completed {
                evaluation: evaluation.into(),
            },
        }
    }
}

/// Compact read-only analytic curve authorized by the collision predictor.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientPreciseJumpTrajectoryWire {
    /// Normalized outdoor coordinate frame containing every coefficient.
    pub anchor: Guid,
    /// Body-reference launch point in anchor-local AC axes.
    pub origin: [f32; 3],
    /// Launch velocity in anchor-local AC axes.
    pub velocity: [f32; 3],
    /// Constant acceleration in anchor-local AC axes.
    pub acceleration: [f32; 3],
    /// Positive analytic curve duration.
    pub duration_seconds: f32,
    /// Gap-free render-domain partition over normalized curve time.
    pub placements: Vec<holtburger_core::PreciseJumpTrajectoryPlacement>,
}

impl From<holtburger_core::PreciseJumpTrajectory> for ClientPreciseJumpTrajectoryWire {
    fn from(trajectory: holtburger_core::PreciseJumpTrajectory) -> Self {
        Self {
            anchor: trajectory.anchor(),
            origin: vec3_wire(trajectory.origin()),
            velocity: vec3_wire(trajectory.velocity()),
            acceleration: vec3_wire(trajectory.acceleration()),
            duration_seconds: trajectory.duration_seconds(),
            placements: trajectory.placements().to_vec(),
        }
    }
}

fn vec3_wire(vector: holtburger_common::Vector3) -> [f32; 3] {
    [vector.x, vector.y, vector.z]
}

/// Exactly the analytic curve consumed by world presentation, classified by intent.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ClientPreciseJumpPreviewCurveWire {
    Desired {
        curve: ClientPreciseJumpTrajectoryWire,
    },
    BelowHeight {
        curve: ClientPreciseJumpTrajectoryWire,
    },
}

/// Analytic preview of the chosen power before expensive collision work.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientPreciseJumpLaunchWire {
    pub target: ClientPreciseJumpTargetWire,
    pub power: f32,
    pub preview: ClientPreciseJumpPreviewCurveWire,
}
impl From<holtburger_core::PreciseJumpLaunchView> for ClientPreciseJumpLaunchWire {
    fn from(launch: holtburger_core::PreciseJumpLaunchView) -> Self {
        Self {
            target: launch.target.into(),
            power: launch.power.get(),
            preview: match launch.preview {
                holtburger_core::PreciseJumpPreviewCurve::Desired(curve) => {
                    ClientPreciseJumpPreviewCurveWire::Desired {
                        curve: curve.into(),
                    }
                }
                holtburger_core::PreciseJumpPreviewCurve::BelowHeight(curve) => {
                    ClientPreciseJumpPreviewCurveWire::BelowHeight {
                        curve: curve.into(),
                    }
                }
            },
        }
    }
}

/// Accepted root-motion leg; adjustments can consume zero physical time.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientPreciseJumpFlightSegmentWire {
    pub start: [f32; 3],
    pub end: [f32; 3],

    pub committed_cell: Option<Guid>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientPreciseJumpFlightOutcomeWire {
    Landed {
        contact_point: [f32; 3],
        normal: [f32; 3],
        committed_cell: Option<Guid>,
        matches_target: bool,
    },
    Incomplete {
        reason: holtburger_core::PreciseJumpPredictionIncompleteReason,
    },
}

/// One selected launch's accepted path and endpoint classification.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientPreciseJumpFlightWire {
    pub anchor: Guid,
    pub segments: Vec<ClientPreciseJumpFlightSegmentWire>,
    pub outcome: ClientPreciseJumpFlightOutcomeWire,
}
impl From<holtburger_core::PreciseJumpFlight> for ClientPreciseJumpFlightWire {
    fn from(flight: holtburger_core::PreciseJumpFlight) -> Self {
        let outcome = match flight.outcome {
            holtburger_core::PreciseJumpFlightOutcome::Landed {
                contact_point,
                normal,
                committed_cell,
                matches_target,
            } => ClientPreciseJumpFlightOutcomeWire::Landed {
                contact_point: vec3_wire(contact_point),
                normal: vec3_wire(normal),
                committed_cell,
                matches_target,
            },
            holtburger_core::PreciseJumpFlightOutcome::Incomplete(reason) => {
                ClientPreciseJumpFlightOutcomeWire::Incomplete { reason }
            }
        };
        Self {
            anchor: flight.anchor,
            segments: flight
                .segments
                .into_iter()
                .map(|s| ClientPreciseJumpFlightSegmentWire {
                    start: vec3_wire(s.start),
                    end: vec3_wire(s.end),

                    committed_cell: s.committed_cell,
                })
                .collect(),
            outcome,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum ClientPreciseJumpResultWire {
    NoSurface,
    Predicted {
        launch: Box<ClientPreciseJumpLaunchWire>,
        flight: ClientPreciseJumpFlightWire,
    },
    PredictionFailed {
        launch: Box<ClientPreciseJumpLaunchWire>,
    },
    Unproven,
    InvalidAim,
    SolverFailed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientPreciseJumpCompletedEvaluationWire {
    pub camera: holtburger_core::ClientCameraIdentity,
    pub sequence: u64,
    #[serde(flatten)]
    pub result: ClientPreciseJumpResultWire,
}
impl From<PreciseJumpEvaluation> for ClientPreciseJumpCompletedEvaluationWire {
    fn from(evaluation: PreciseJumpEvaluation) -> Self {
        let result = match evaluation.status {
            PreciseJumpEvaluationStatus::NoSurface => ClientPreciseJumpResultWire::NoSurface,
            PreciseJumpEvaluationStatus::Predicted { launch, flight } => {
                ClientPreciseJumpResultWire::Predicted {
                    launch: Box::new(launch.into()),
                    flight: flight.into(),
                }
            }
            PreciseJumpEvaluationStatus::PredictionFailed(launch) => {
                ClientPreciseJumpResultWire::PredictionFailed {
                    launch: Box::new(launch.into()),
                }
            }
            PreciseJumpEvaluationStatus::Unproven(_) => ClientPreciseJumpResultWire::Unproven,
            PreciseJumpEvaluationStatus::InvalidAim => ClientPreciseJumpResultWire::InvalidAim,
            PreciseJumpEvaluationStatus::SolverFailed => ClientPreciseJumpResultWire::SolverFailed,
        };
        Self {
            camera: evaluation.camera,
            sequence: evaluation.sequence.0,
            result,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientPresentationDiscontinuity {
    /// Generation that becomes current after this edge.
    pub world_generation: u64,
    /// Authority-classified discontinuity kind.
    pub kind: holtburger_core::ClientPresentationDiscontinuityKind,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientExitRequested {
    /// Typed terminal cause used by the client outcome screen.
    pub cause: ClientExitCause,
    /// Redacted diagnostic suitable for the in-app error surface.
    pub diagnostic: String,
}

/// Narrow event vocabulary emitted by the client host. It is converted into the outer sidecar
/// frame only at the protocol writer, so core `ClientViewEvent` never becomes a wire contract.
#[derive(Debug, Clone)]
pub enum ClientHostEvent {
    /// Cold appearance-editing interaction and local Apply consequences.
    BarberUpdated(holtburger_core::client::barber::BarberSnapshot),
    /// Candidate visual for one exact editor revision.
    BarberPreview(holtburger_core::client::barber::BarberPreviewResult),
    /// Requested historical death locations for frontend-owned chat output.
    DeathLocations(holtburger_core::client::corpse::DeathLocationResult),
    /// Housing replacement level, independent of window-opening policy.
    HousingUpdated(holtburger_core::client::housing::HousingSnapshot),
    /// Accepted full crystal receipt for the active character.
    HousingCrystalReceived(holtburger_core::client::housing::HousingCrystalView),
    /// Coherent character facts after a relevant authoritative mutation.
    CharacterSheetUpdated(Option<Box<holtburger_core::ClientCharacterSheet>>),
    /// Correlated quotes for the active character scope.
    ProgressionEvaluated {
        request_id: u32,
        evaluations: Vec<holtburger_core::ClientProgressionEvaluation>,
    },
    /// Send or local validation feedback; submission is never server success.
    ProgressionFeedback(holtburger_core::ClientProgressionFeedback),
    /// Complete book response that opens the frontend reader.
    BookOpened(ClientBookOpenedWire),
    /// Retained page text update for an already open reader.
    BookUpdated(ClientBookWire),
    /// Server approach response supplies the complete catalog and permits opening the window.
    VendorApproached(crate::client_vendor::ClientVendorSnapshot),
    /// Complete retained vendor stock and terms, independent of window visibility.
    VendorSnapshot(Option<crate::client_vendor::ClientVendorSnapshot>),
    /// Confirmed P2P state; all window policy belongs to the frontend.
    TradeSnapshot(holtburger_core::client::trade::TradeSnapshot),
    /// Correlated shared draft quote.
    HousingPaymentPreview(holtburger_core::client::housing_payment::HousingPreviewResult),
    HousingPaymentFinished(holtburger_core::client::housing_execution::HousingPaymentResult),
    /// Administrative evidence classification, without another toast owner.
    HousingManagementFinished(holtburger_core::client::housing_management::HousingManagementResult),
    /// Terminal receipt identifying which sale sources actually transferred.
    VendorResult(holtburger_core::client::vendor_transaction::VendorTradeResult),
    /// Current operation label while the submitted draft is locked.
    VendorPhase(holtburger_core::client::vendor_transaction::VendorTradePhase),
    /// One world-populated examination outcome; presentation lifetime remains frontend-owned.
    ObjectInspectionResult(holtburger_world::inspection::ObjectInspectionResult),
    /// Captured creature visual facts correlated with the preceding examination result.
    ObjectPreviewResult(holtburger_core::client::object_preview::ObjectPreviewResult),
    /// Character input invalidation for spell inspectors.
    SpellInspectionContext(holtburger_core::client::spell_inspection::SpellInspectionContext),
    /// Correlated character-bound spell facts.
    SpellInspectionResult(holtburger_core::client::spell_inspection::SpellInspectionResult),
    /// Correlated salvage evaluation.
    SalvagePreview(holtburger_core::client::salvage::SalvagePreviewResult),
    /// Correlated salvage dispatch receipt.
    SalvageResult(holtburger_core::client::salvage::SalvageSubmitResult),
    /// Correlated semantic item-use outcome.
    ItemUseResult(holtburger_core::client::item_use::ItemUseResult),
    ItemUseFinished(holtburger_core::client::item_use::ItemUseFinished),
    LockFeedback(holtburger_core::client::lock_feedback::LockFeedback),
    LockedTarget {
        /// Original guarded direct-use receipt identity.
        sequence: u32,
        target: Guid,
        name: String,
    },
    ItemUseTargetResult(holtburger_core::client::item_use::ItemUseTargetResult),
    /// Core-derived inventory preview, correlated with the active gesture.
    InventoryPreview(holtburger_core::client::inventory_plan::InventoryPreviewResult),
    EntityCollisionDisabled(bool),
    MapTeleportCapabilityChanged(bool),
    /// Replacement recall choices derived from disclosed character facts.
    RecallDestinationsChanged(Vec<holtburger_core::client::recall::RecallDestination>),
    CurrentState(Box<ClientCurrentState>),
    /// The receiver lost events and is awaiting the existing application replacement.
    StateResyncing,
    /// Narrow accepted entity/storage changes.
    EntityFactsChanged(holtburger_core::ClientEntityDelta),
    /// Bounded-cadence shared transport observation.
    ConnectionUpdated(holtburger_core::client::connection::ConnectionSample),
    LifecycleChanged(ClientLifecycleWire),
    /// Same retained management value as the current-state baseline.
    CharacterManagementChanged(holtburger_core::client::types::CharacterManagementState),
    /// Same complete visual level as the current-state recovery baseline.
    PlayerVisualCaptureChanged(Option<holtburger_core::client::player_visual::PlayerVisualCapture>),
    CharacterMotionCapabilitiesUpdated(Option<ClientCharacterMotionCapabilitiesWire>),
    CharacterMotionFeedback(holtburger_core::ClientCharacterMotionFeedback),
    /// Server motion admission displaced the local character's independent movement.
    LocalMovementDisplaced,
    /// Active automation steering and targeted-jump markers for 3D world presentation.
    AutomationMovementTargets(ClientAutomationMovementTargetsWire),
    /// Edge-only universal local locomotion activity level for boom camera recentering.
    LocalLocomotionActiveChanged(bool),
    PreciseJumpEvaluation(ClientPreciseJumpEvaluationWire),
    PreciseJumpTransactionFeedback(holtburger_core::PreciseJumpTransactionFeedback),
    EntitySelectionQueryResult(ClientEntitySelectionQueryResultWire),
    LocalPlayerEstablished {
        player_guid: Guid,
    },
    ServerTimeUpdated {
        time: f64,
    },
    WorldNameUpdated {
        name: String,
    },
    PlayerEntered {
        player_guid: Guid,
        name: String,
    },
    /// Shared readiness for social command admission.
    SocialMotionReadyUpdated {
        ready: bool,
    },
    LocalMotionFeedback {
        request_id: u32,
        world_generation: u64,
        outcome: holtburger_world::motion::LocalMotionOutcome,
    },
    CombatModeUpdated {
        mode: ClientCombatMode,
    },
    CombatStatusUpdated(ClientCombatStatusWire),
    /// Complete replacement for the pending spell operation's non-self recipient.
    SpellCastTargetUpdated {
        target: Option<Guid>,
    },
    PlayerSpellsUpdated {
        spell_ids: Vec<u32>,
    },
    PlayerEnchantmentsUpdated(holtburger_world::enchantments::ResolvedEnchantments),
    CharacterPreferencesUpdated(ClientCharacterPreferences),
    /// Partial allegiance publication.
    AllegianceUpdated {
        allegiance: crate::client_allegiance::ClientAllegianceSnapshot,
    },
    /// Retained character-owned ignore publication.
    SquelchUpdated {
        squelch: Option<crate::client_squelch::ClientSquelchSnapshot>,
    },
    /// Complete journal publication with currently aged durations.
    ContractsUpdated {
        /// None outside character lifetime; an empty snapshot is an active empty journal.
        contracts: Option<holtburger_world::state::contracts::ContractsSnapshot>,
    },
    /// Live authoritative membership activity, absent from recovery snapshots.
    ContractMembershipChanged(holtburger_world::state::contracts::ContractMembershipChange),
    /// Retained friend list publication.
    FriendsUpdated {
        friends: Option<holtburger_world::state::friends::FriendsState>,
    },
    PartyUpdated {
        party: Option<crate::client_party::ClientPartySnapshot>,
    },
    PlayerVitalsUpdated {
        vitals: Vec<ClientVitalWire>,
    },
    /// Observed summon end, absent from reconstructible snapshots.
    SummonEnded {
        /// Summon identity captured before eviction.
        guid: Guid,
        /// Exact server incarnation that ended.
        instance_sequence: u16,
        /// Owner used by frontend local-notification policy, independent of owner visibility.
        owner: Guid,
        /// Observed trigger; a tracking removal does not prove death.
        cause: holtburger_world::summon::SummonEndCause,
    },
    /// Proven sticky-targeted hostile attack action or offensive player combat action.
    EntityCombatObserved {
        guid: Guid,
        world_generation: u64,
        instance_sequence: u16,
        observed_at: holtburger_core::DynamicEntityHostTime,
    },
    /// Terminal notice that a client `FactsOnly` appraisal demand settled.
    AppraisalFactsSettled {
        guid: Guid,
    },
    /// Brief server text for app-owned notice presentation.
    TransientString {
        message: String,
    },
    /// Server text retained until the user dismisses its dialog.
    PopupString {
        message: String,
    },
    /// Replacement pending confirmation, including explicit cancellation.
    ConfirmationUpdated {
        confirmation: Option<ClientConfirmation>,
    },
    ActionFeedback(ClientActionFeedback),
    ChatMessage(ClientChatMessageWire),
    /// Adapter expands one confirmed outcome into chat and visual feedback in order.
    CombatFeedback {
        chat: ClientChatMessageWire,
        outcome: ClientCombatOutcomeWire,
    },
    /// Adapter expands one confirmed self-resist into chat and shell feedback in order.
    SelfSpellResistedFeedback {
        chat: ClientChatMessageWire,
        resist: ClientSelfSpellResistedWire,
    },
    DynamicEntity(DynamicEntityEvent),
    DynamicScriptCue(ClientDynamicScriptCue),
    DynamicSoundCue(ClientDynamicSoundCue),
    Camera(ClientCameraTick),
    /// One physics interval, published atomically for coherent character/camera playback.
    PresentationTick {
        /// Entity paths and levels accepted in this physics interval.
        dynamic: Option<holtburger_core::DynamicEntityTickBatch>,
        /// Camera path solved against that same interval, when registered and ready.
        camera: Option<holtburger_core::ClientCameraTick>,
    },
    CameraStarted(ClientCameraStartReceipt),
    PresentationDiscontinuity(ClientPresentationDiscontinuity),
    ExitRequested(ClientExitRequested),
    ApiState(crate::client_api::ClientApiStateWire),
    ApiHud(crate::client_api::ClientApiHudEventWire),
    ApiChatRules(crate::client_api::ClientApiChatRulesEventWire),
    ApiEvent(Box<holtburger_live_api::ApiEventEnvelope>),
}

/// Wire-safe reason for a selection query that cannot mutate frontend selection.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(
    tag = "reason",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientEntitySelectionUnavailableWire {
    StaleCamera,
    CollisionCoordinatorUnavailable,
    MissingCollisionOwner { missing_collision_owner: Guid },
}

/// Narrow correlated selection broad-phase result.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientEntitySelectionQueryResultWire {
    Available {
        sequence: u64,
        static_limit_distance: f32,
        candidate_guids: Vec<Guid>,
    },
    Unavailable {
        sequence: u64,
        #[serde(flatten)]
        reason: ClientEntitySelectionUnavailableWire,
    },
}

impl From<holtburger_core::EntitySelectionQueryResult> for ClientEntitySelectionQueryResultWire {
    fn from(result: holtburger_core::EntitySelectionQueryResult) -> Self {
        let sequence = result.sequence.0;
        match result.outcome {
            holtburger_core::EntitySelectionQueryOutcome::Available {
                static_limit_distance,
                candidate_guids,
            } => Self::Available {
                sequence,
                static_limit_distance,
                candidate_guids,
            },
            holtburger_core::EntitySelectionQueryOutcome::Unavailable(reason) => {
                let reason = match reason {
                    holtburger_core::EntitySelectionQueryUnavailable::StaleCamera => {
                        ClientEntitySelectionUnavailableWire::StaleCamera
                    }
                    holtburger_core::EntitySelectionQueryUnavailable::CollisionCoordinatorUnavailable => {
                        ClientEntitySelectionUnavailableWire::CollisionCoordinatorUnavailable
                    }
                    holtburger_core::EntitySelectionQueryUnavailable::MissingCollisionOwner {
                        owner,
                    } => ClientEntitySelectionUnavailableWire::MissingCollisionOwner {
                        missing_collision_owner: owner,
                    },
                };
                Self::Unavailable { sequence, reason }
            }
        }
    }
}

impl From<&ClientLifecycleState> for ClientLifecycleWire {
    fn from(state: &ClientLifecycleState) -> Self {
        match state {
            ClientLifecycleState::Connecting => Self::Connecting,
            ClientLifecycleState::Authenticating => Self::Authenticating,
            ClientLifecycleState::CharacterSelection {
                characters,
                max_slots,
                rejection,
            } => Self::CharacterSelection {
                rejection: rejection.as_ref().map(ToString::to_string),
                max_slots: *max_slots,
                characters: characters.clone(),
            },
            ClientLifecycleState::EnteringWorld { character_guid } => Self::EnteringWorld {
                character_guid: *character_guid,
            },
            ClientLifecycleState::PortalSpace {
                world_generation,
                cause,
            } => Self::PortalSpace {
                world_generation: *world_generation,
                cause: *cause,
            },
            ClientLifecycleState::InWorld => Self::InWorld,
            ClientLifecycleState::LoggingOut => Self::LoggingOut,
            ClientLifecycleState::Exiting { outcome } => Self::Exiting {
                cause: outcome.cause,
            },
        }
    }
}

impl From<&ClientApplicationSnapshot> for ClientCurrentState {
    fn from(snapshot: &ClientApplicationSnapshot) -> Self {
        Self {
            barber: snapshot.barber.clone(),
            character_management: snapshot.character_management.clone(),
            player_visual_capture: snapshot.player_visual_capture.clone(),
            party: snapshot.fellowship.as_ref().map(|party| {
                crate::client_party::ClientPartySnapshot::project(party, snapshot.local_player_guid)
            }),
            friends: snapshot.friends.clone(),
            contracts: snapshot.contracts.clone(),
            squelch: snapshot.squelch.as_ref().map(Into::into),
            allegiance: (&snapshot.allegiance).into(),
            character_preferences: snapshot.character_options.map(Into::into),
            housing: snapshot.housing.clone(),
            can_teleport_from_map: snapshot.can_teleport_from_map,
            recall_destinations: snapshot.recall_destinations.clone(),
            known_spells: snapshot.known_spells.clone(),
            trade: snapshot.trade.clone(),
            vendor: snapshot.vendor.clone().map(Into::into),
            enchantments: snapshot.enchantments.clone(),
            combat_mode: snapshot.combat_mode.into(),
            social_motion_ready: snapshot.social_motion_ready,
            combat: snapshot.combat.into(),
            spell_cast_target: snapshot.spell_cast_target,
            lifecycle: (&snapshot.lifecycle).into(),
            connection: snapshot.connection,
            entity_collision_disabled: snapshot.entity_collision_disabled,
            local_locomotion_active: snapshot.local_locomotion_active,
            local_player_guid: snapshot.local_player_guid,
            server_time: snapshot.server_time,
            world_generation: snapshot.world_generation,
            world_name: snapshot.world_name.clone(),
            account_name: snapshot.account_name.clone(),
            player_name: snapshot.player_name.clone(),
            vitals: project_vitals(&snapshot.vitals),
            character_sheet: snapshot.character_sheet.clone(),
            character_motion: snapshot.character_motion.map(Into::into),
            active_confirmation: snapshot.active_confirmation.as_ref().map(Into::into),
            dynamic: snapshot.dynamic.clone(),
            entities: snapshot.entities.clone(),
        }
    }
}

/// Projects one broad core event into the renderer-safe client event surface.
pub fn project_client_event(event: ClientViewEvent) -> Option<ClientHostEvent> {
    match event {
        ClientViewEvent::AutoMergeFinished(result) => {
            let (message, tone) = match result.outcome {
                AutoMergeOutcome::Completed { changed: false } => {
                    ("Nothing to merge".into(), ClientActionFeedbackTone::Status)
                }
                AutoMergeOutcome::Completed { changed: true } => (
                    format!("Auto-merge complete: {} slots freed", result.slots_freed),
                    ClientActionFeedbackTone::Status,
                ),
                AutoMergeOutcome::Rejected(reason) => (
                    format!("Could not auto-merge: {reason}"),
                    ClientActionFeedbackTone::Warning,
                ),
                AutoMergeOutcome::Stopped(reason) => (
                    format!(
                        "Auto-merge stopped: {reason}. {} slots freed",
                        result.slots_freed
                    ),
                    ClientActionFeedbackTone::Warning,
                ),
            };
            Some(ClientHostEvent::ActionFeedback(ClientActionFeedback {
                message,
                tone,
                equipment: None,
            }))
        }
        ClientViewEvent::BarberUpdated(snapshot) => Some(ClientHostEvent::BarberUpdated(snapshot)),
        ClientViewEvent::BarberPreview(result) => Some(ClientHostEvent::BarberPreview(result)),
        ClientViewEvent::HousingUpdated(housing) => Some(ClientHostEvent::HousingUpdated(housing)),
        ClientViewEvent::HousingCrystalReceived(crystal) => {
            Some(ClientHostEvent::HousingCrystalReceived(crystal))
        }
        ClientViewEvent::RecallDestinationsChanged(destinations) => {
            Some(ClientHostEvent::RecallDestinationsChanged(destinations))
        }
        ClientViewEvent::MapTeleportCapabilityChanged(allowed) => {
            Some(ClientHostEvent::MapTeleportCapabilityChanged(allowed))
        }
        ClientViewEvent::ProgressionEvaluated {
            request_id,
            evaluations,
        } => Some(ClientHostEvent::ProgressionEvaluated {
            request_id,
            evaluations,
        }),
        ClientViewEvent::ProgressionFeedback(feedback) => {
            Some(ClientHostEvent::ProgressionFeedback(feedback))
        }
        ClientViewEvent::CharacterSheetUpdated(sheet) => {
            Some(ClientHostEvent::CharacterSheetUpdated(sheet))
        }
        ClientViewEvent::EntityBookOpened { guid, name, book } => {
            Some(ClientHostEvent::BookOpened(ClientBookOpenedWire {
                name,
                book: ClientBookWire::from_world(guid, &book),
            }))
        }
        ClientViewEvent::EntityBookUpdated { guid, book } => Some(ClientHostEvent::BookUpdated(
            ClientBookWire::from_world(guid, &book),
        )),
        ClientViewEvent::TradeStateUpdated(snapshot) => {
            Some(ClientHostEvent::TradeSnapshot(snapshot))
        }
        ClientViewEvent::VendorApproached { vendor } => {
            Some(ClientHostEvent::VendorApproached(vendor.into()))
        }
        ClientViewEvent::VendorStateUpdated { vendor } => {
            Some(ClientHostEvent::VendorSnapshot(vendor.map(Into::into)))
        }
        ClientViewEvent::HousingPaymentPreview(result) => {
            Some(ClientHostEvent::HousingPaymentPreview(result))
        }
        ClientViewEvent::HousingManagementFinished(result) => {
            Some(ClientHostEvent::HousingManagementFinished(result))
        }
        ClientViewEvent::HousingPaymentFinished(result) => {
            Some(ClientHostEvent::HousingPaymentFinished(result))
        }
        ClientViewEvent::VendorTradeFinished(result) => Some(ClientHostEvent::VendorResult(result)),
        ClientViewEvent::BusyStateUpdated {
            busy: Some(BusyOperationKind::Buy),
        } => Some(ClientHostEvent::VendorPhase(
            holtburger_core::client::vendor_transaction::VendorTradePhase::Buying,
        )),
        ClientViewEvent::BusyStateUpdated {
            busy: Some(BusyOperationKind::Sell),
        } => Some(ClientHostEvent::VendorPhase(
            holtburger_core::client::vendor_transaction::VendorTradePhase::Selling,
        )),

        ClientViewEvent::ObjectInspectionResult(result) => {
            Some(ClientHostEvent::ObjectInspectionResult(result))
        }
        ClientViewEvent::ObjectPreviewResult(result) => {
            Some(ClientHostEvent::ObjectPreviewResult(result))
        }
        ClientViewEvent::SpellInspectionContext(context) => {
            Some(ClientHostEvent::SpellInspectionContext(context))
        }
        ClientViewEvent::SpellInspectionResult(result) => {
            Some(ClientHostEvent::SpellInspectionResult(result))
        }
        ClientViewEvent::DeathLocations(result) => Some(ClientHostEvent::DeathLocations(result)),
        ClientViewEvent::SalvagePreview(result) => Some(ClientHostEvent::SalvagePreview(result)),
        ClientViewEvent::SalvageSubmitted(result) => Some(ClientHostEvent::SalvageResult(result)),
        ClientViewEvent::ItemUseResult(result) => Some(ClientHostEvent::ItemUseResult(result)),
        ClientViewEvent::ItemUseFinished(result) => Some(ClientHostEvent::ItemUseFinished(result)),
        ClientViewEvent::LockFeedback(feedback) => Some(ClientHostEvent::LockFeedback(feedback)),
        ClientViewEvent::ItemUseTargetResult(result) => {
            Some(ClientHostEvent::ItemUseTargetResult(result))
        }
        ClientViewEvent::InventoryPreview(result) => {
            Some(ClientHostEvent::InventoryPreview(result))
        }
        ClientViewEvent::EntityFactsChanged(delta) => {
            Some(ClientHostEvent::EntityFactsChanged(delta))
        }
        ClientViewEvent::EntityCollisionDisabled(disabled) => {
            Some(ClientHostEvent::EntityCollisionDisabled(disabled))
        }
        ClientViewEvent::ApplicationSnapshot(snapshot) => Some(ClientHostEvent::CurrentState(
            Box::new(snapshot.as_ref().into()),
        )),
        ClientViewEvent::ConnectionUpdated(sample) => {
            Some(ClientHostEvent::ConnectionUpdated(sample))
        }
        ClientViewEvent::LifecycleChanged(lifecycle) => {
            Some(ClientHostEvent::LifecycleChanged((&lifecycle).into()))
        }
        ClientViewEvent::CharacterManagementChanged(state) => {
            Some(ClientHostEvent::CharacterManagementChanged(state))
        }
        ClientViewEvent::PlayerVisualCaptureChanged(capture) => {
            Some(ClientHostEvent::PlayerVisualCaptureChanged(capture))
        }
        ClientViewEvent::CharacterMotionCapabilitiesUpdated { capabilities } => Some(
            ClientHostEvent::CharacterMotionCapabilitiesUpdated(capabilities.map(Into::into)),
        ),
        ClientViewEvent::CharacterMotionFeedback(feedback) => {
            Some(ClientHostEvent::CharacterMotionFeedback(feedback))
        }
        ClientViewEvent::LocalMovementDisplaced => Some(ClientHostEvent::LocalMovementDisplaced),
        ClientViewEvent::LocalMovementTargetsUpdated(targets) => {
            Some(ClientHostEvent::AutomationMovementTargets(
                project_automation_movement_targets(targets),
            ))
        }
        ClientViewEvent::LocalLocomotionActiveChanged(active) => {
            Some(ClientHostEvent::LocalLocomotionActiveChanged(active))
        }
        ClientViewEvent::PreciseJumpEvaluation(evaluation) => {
            Some(ClientHostEvent::PreciseJumpEvaluation(evaluation.into()))
        }
        ClientViewEvent::PreciseJumpTransactionFeedback(feedback) => {
            Some(ClientHostEvent::PreciseJumpTransactionFeedback(feedback))
        }
        ClientViewEvent::EntitySelectionQueryResult(result) => {
            Some(ClientHostEvent::EntitySelectionQueryResult(result.into()))
        }
        ClientViewEvent::LocalPlayerEstablished { player_guid } => {
            Some(ClientHostEvent::LocalPlayerEstablished { player_guid })
        }
        ClientViewEvent::ServerTimeUpdated { time } => {
            Some(ClientHostEvent::ServerTimeUpdated { time })
        }
        ClientViewEvent::WorldNameUpdated(name) => Some(ClientHostEvent::WorldNameUpdated { name }),
        ClientViewEvent::PlayerEntered { guid, name } => Some(ClientHostEvent::PlayerEntered {
            player_guid: guid,
            name,
        }),
        ClientViewEvent::SummonEnded {
            guid,
            instance_sequence,
            owner,
            cause,
        } => Some(ClientHostEvent::SummonEnded {
            guid,
            instance_sequence,
            owner,
            cause,
        }),
        ClientViewEvent::EntityCombatObserved {
            guid,
            world_generation,
            instance_sequence,
            observed_at,
        } => Some(ClientHostEvent::EntityCombatObserved {
            guid,
            world_generation,
            instance_sequence,
            observed_at,
        }),
        ClientViewEvent::AppraisalFactsSettled { guid } => {
            Some(ClientHostEvent::AppraisalFactsSettled { guid })
        }
        ClientViewEvent::SocialMotionReadyUpdated { ready } => {
            Some(ClientHostEvent::SocialMotionReadyUpdated { ready })
        }
        ClientViewEvent::LocalMotionFeedback {
            request_id,
            world_generation,
            outcome,
        } => Some(ClientHostEvent::LocalMotionFeedback {
            request_id,
            world_generation,
            outcome,
        }),
        ClientViewEvent::CombatModeUpdated { mode } => {
            Some(ClientHostEvent::CombatModeUpdated { mode: mode.into() })
        }
        ClientViewEvent::SpellCastTargetUpdated { target } => {
            Some(ClientHostEvent::SpellCastTargetUpdated { target })
        }
        ClientViewEvent::CombatStatusUpdated(status) => {
            Some(ClientHostEvent::CombatStatusUpdated(status.into()))
        }
        ClientViewEvent::PlayerSpellsUpdated { spell_ids } => {
            Some(ClientHostEvent::PlayerSpellsUpdated { spell_ids })
        }
        ClientViewEvent::PlayerEnchantmentsUpdated { resolved } => {
            Some(ClientHostEvent::PlayerEnchantmentsUpdated(resolved))
        }
        ClientViewEvent::AllegianceUpdated(snapshot) => Some(ClientHostEvent::AllegianceUpdated {
            allegiance: (&snapshot).into(),
        }),
        ClientViewEvent::SquelchStateUpdated { squelch } => Some(ClientHostEvent::SquelchUpdated {
            squelch: squelch.as_ref().map(Into::into),
        }),
        ClientViewEvent::ContractsStateUpdated { contracts } => {
            Some(ClientHostEvent::ContractsUpdated { contracts })
        }
        ClientViewEvent::ContractMembershipChanged(change) => {
            Some(ClientHostEvent::ContractMembershipChanged(change))
        }
        ClientViewEvent::FriendsStateUpdated { friends } => {
            Some(ClientHostEvent::FriendsUpdated { friends })
        }
        ClientViewEvent::FellowshipStateUpdated {
            fellowship,
            player_guid,
        } => Some(ClientHostEvent::PartyUpdated {
            party: fellowship
                .as_ref()
                .map(|party| crate::client_party::ClientPartySnapshot::project(party, player_guid)),
        }),
        ClientViewEvent::PlayerOptionsUpdated { options } => {
            Some(ClientHostEvent::CharacterPreferencesUpdated(options.into()))
        }
        ClientViewEvent::PlayerVitalsUpdated { vitals } => {
            Some(ClientHostEvent::PlayerVitalsUpdated {
                vitals: project_vitals(&vitals),
            })
        }
        ClientViewEvent::ActionResult {
            reason:
                ActionResultReason::Locked {
                    target,
                    name,
                    sequence,
                },
            ..
        } => Some(ClientHostEvent::LockedTarget {
            target,
            name,
            sequence,
        }),
        ClientViewEvent::ActionResult { reason, .. } => {
            if let ActionResultReason::Weenie(error, _) = &reason
                && matches!(
                    error,
                    WeenieError::CharacterNotAvailable
                        | WeenieError::MessageBlocked
                        | WeenieError::ThatChannelDoesntExist
                        | WeenieError::YouCantUseThatChannel
                        | WeenieError::YouAreNotOnThatChannel
                        | WeenieError::YouAreNotListeningToChannel
                        | WeenieError::YouDoNotBelongToAFellowship
                        | WeenieError::YouAreNotInAllegiance
                        | WeenieError::YouDoNotHaveAuthorityInAllegiance
                )
            {
                return Some(ClientHostEvent::ChatMessage(ClientChatMessageWire::Error {
                    message: format_action_result_message(&reason),
                }));
            }
            if let ActionResultReason::EquipmentSet { bindings, message } = &reason {
                return Some(ClientHostEvent::ActionFeedback(ClientActionFeedback {
                    message: message.clone(),
                    tone: ClientActionFeedbackTone::Warning,
                    equipment: Some(bindings.iter().copied().map(Into::into).collect()),
                }));
            }
            if let ActionResultReason::Weenie(error, _) = &reason
                && matches!(
                    error,
                    WeenieError::TurbineChatIsEnabled
                        | WeenieError::YouHaveEnteredTheChannel
                        | WeenieError::YouHaveLeftTheChannel
                        | WeenieError::TradeIgnoringRequests
                        | WeenieError::TradeSquelched
                        | WeenieError::TradeMaxDistanceExceeded
                        | WeenieError::TradeAlreadyTrading
                        | WeenieError::TradeBusy
                        | WeenieError::TradeClosed
                        | WeenieError::TradeExpired
                        | WeenieError::TradeItemBeingTraded
                        | WeenieError::TradeNonEmptyContainer
                        | WeenieError::TradeNonCombatMode
                        | WeenieError::TradeIncomplete
                        | WeenieError::TradeStampMismatch
                        | WeenieError::TradeUnopened
                        | WeenieError::TradeEmpty
                        | WeenieError::TradeAlreadyAccepted
                        | WeenieError::TradeOutOfSync
                        | WeenieError::CantDoThatTradeInProgress
                        | WeenieError::TradeComplete
                )
            {
                return Some(ClientHostEvent::ChatMessage(
                    ClientChatMessageWire::System {
                        message: format_action_result_message(&reason),
                    },
                ));
            }
            // Reasonless inventory rollbacks follow separate feedback. Scripted
            // NPC refusals also cancel the transfer while still running the NPC's
            // response and leaving the item with the player. Neither needs a toast.
            if let ActionResultReason::InventoryServerSaveFailed { error, .. } = &reason {
                return (!matches!(error, WeenieError::None | WeenieError::TradeAiRefuseEmote))
                    .then(|| {
                        ClientHostEvent::ActionFeedback(ClientActionFeedback {
                            message: format_weenie_error(*error, None),
                            tone: ClientActionFeedbackTone::Status,
                            equipment: None,
                        })
                    });
            }
            if matches!(reason, ActionResultReason::Weenie(WeenieError::None, _)) {
                return None;
            }
            let tone = match &reason {
                ActionResultReason::Weenie(error, _) if !is_actually_weenie_error(*error) => {
                    ClientActionFeedbackTone::Status
                }
                _ => ClientActionFeedbackTone::Warning,
            };
            Some(ClientHostEvent::ActionFeedback(ClientActionFeedback {
                message: format_action_result_message(&reason),
                tone,
                equipment: None,
            }))
        }
        // Completed errors already arrive through ActionResult; only timeout needs its own notice.
        ClientViewEvent::BusyOperationFinished {
            operation,
            result: BusyOperationResult::TimedOut,
        } => {
            let operation = match operation {
                BusyOperationKind::Use => "Use",
                BusyOperationKind::UseWithTarget => "Use with target",
                BusyOperationKind::SpellCast => "Spell cast",
                BusyOperationKind::Recall => "Recall",
                // Transaction receipts already own the terminal notice, including partial progress.
                BusyOperationKind::Buy
                | BusyOperationKind::Sell
                | BusyOperationKind::HousingPurchase
                | BusyOperationKind::HousingMaintenance
                | BusyOperationKind::HousingManagement => return None,
            };
            Some(ClientHostEvent::ActionFeedback(ClientActionFeedback {
                message: format!("{operation} timed out waiting for the server."),
                tone: ClientActionFeedbackTone::Warning,
                equipment: None,
            }))
        }
        ClientViewEvent::EntityUseFeedback(feedback) => {
            Some(ClientHostEvent::ActionFeedback(ClientActionFeedback {
                message: format_entity_use_feedback(&feedback),
                tone: ClientActionFeedbackTone::Progress,
                equipment: None,
            }))
        }
        ClientViewEvent::ActiveCharacterConfirmationUpdated { confirmation } => {
            Some(ClientHostEvent::ConfirmationUpdated {
                confirmation: confirmation.as_ref().map(Into::into),
            })
        }
        ClientViewEvent::TransientString { message } => {
            Some(ClientHostEvent::TransientString { message })
        }
        ClientViewEvent::PopupString { message } => Some(ClientHostEvent::PopupString { message }),
        ClientViewEvent::ServerMessage {
            message,
            chat_type,
            combat_outcome,
        } => {
            let chat = ClientChatMessageWire::Server {
                message,
                category: chat_type.into(),
            };
            match combat_outcome {
                Some(holtburger_core::client::types::ServerTextCombatOutcome::Outgoing {
                    context,
                    kind,
                }) => {
                    let outcome = match kind {
                        ServerTextCombatOutcomeKind::Damage {
                            amount,
                            critical_hit,
                        } => ClientCombatOutcomeKindWire::Damage {
                            amount,
                            critical_hit,
                        },
                        ServerTextCombatOutcomeKind::Resisted => {
                            ClientCombatOutcomeKindWire::Resisted
                        }
                    };
                    Some(project_chat_with_outcome(chat, Some((context, outcome))))
                }
                Some(
                    holtburger_core::client::types::ServerTextCombatOutcome::SelfSpellResisted {
                        world_generation,
                    },
                ) => Some(ClientHostEvent::SelfSpellResistedFeedback {
                    chat,
                    resist: ClientSelfSpellResistedWire { world_generation },
                }),
                None => Some(ClientHostEvent::ChatMessage(chat)),
            }
        }
        ClientViewEvent::ChatError { message } => {
            Some(ClientHostEvent::ChatMessage(ClientChatMessageWire::Error {
                message,
            }))
        }
        ClientViewEvent::Chat {
            speaker,
            message,
            chat_type,
        } => {
            let (sender, speaker_kind) = speaker.into_name_and_kind();
            Some(ClientHostEvent::ChatMessage(
                ClientChatMessageWire::Speech {
                    category: chat_type.into(),
                    sender,
                    speaker_kind,
                    message,
                },
            ))
        }
        ClientViewEvent::Tell {
            speaker,
            message,
            chat_type,
        } => {
            let target = speaker.tell_target();
            let (sender, speaker_kind) = speaker.into_name_and_kind();
            Some(ClientHostEvent::ChatMessage(ClientChatMessageWire::Tell {
                category: chat_type.into(),
                target,
                sender,
                speaker_kind,
                message,
            }))
        }
        ClientViewEvent::ChannelMessage {
            channel,
            speaker,
            message,
        } => {
            let origin = match channel.source {
                ChatChannelSource::Legacy { channel } => ClientChatChannelSourceWire::Legacy {
                    channel_id: channel.raw(),
                },
                ChatChannelSource::Turbine {
                    room_id, chat_type, ..
                } => ClientChatChannelSourceWire::Turbine {
                    room_id: room_id.raw(),
                    type_id: chat_type.raw(),
                },
            };
            let (sender, speaker_kind) = speaker.into_name_and_kind();
            Some(ClientHostEvent::ChatMessage(
                ClientChatMessageWire::Channel {
                    origin,
                    channel: channel.kind,
                    sender,
                    speaker_kind,
                    message,
                },
            ))
        }
        ClientViewEvent::Emote { speaker, text } => {
            let (sender, speaker_kind) = speaker.into_name_and_kind();
            Some(ClientHostEvent::ChatMessage(ClientChatMessageWire::Emote {
                sender,
                speaker_kind,
                message: text,
            }))
        }
        ClientViewEvent::SoulEmote { speaker, text } => {
            let (sender, speaker_kind) = speaker.into_name_and_kind();
            Some(ClientHostEvent::ChatMessage(
                ClientChatMessageWire::SoulEmote {
                    sender,
                    speaker_kind,
                    message: text,
                },
            ))
        }
        ClientViewEvent::CombatFeedback(feedback) => project_combat_feedback_event(feedback),
        ClientViewEvent::DynamicEntity(event) => Some(ClientHostEvent::DynamicEntity(event)),
        ClientViewEvent::DynamicSoundCue(cue) => Some(ClientHostEvent::DynamicSoundCue(cue)),
        ClientViewEvent::DynamicScriptCue(cue) => Some(ClientHostEvent::DynamicScriptCue(cue)),
        ClientViewEvent::Camera(tick) => Some(ClientHostEvent::Camera(tick)),
        ClientViewEvent::PresentationTick { dynamic, camera } => {
            Some(ClientHostEvent::PresentationTick { dynamic, camera })
        }
        ClientViewEvent::CameraStarted(receipt) => Some(ClientHostEvent::CameraStarted(receipt)),
        ClientViewEvent::PresentationDiscontinuity {
            world_generation,
            kind,
        } => Some(ClientHostEvent::PresentationDiscontinuity(
            ClientPresentationDiscontinuity {
                world_generation,
                kind,
            },
        )),
        _ => None,
    }
}

/// Preserve one projection per core event while the transport adapter handles fan-out.
fn project_combat_feedback_event(feedback: CombatFeedback) -> Option<ClientHostEvent> {
    let chat = project_combat_feedback(&feedback)?;
    let visual = match &feedback {
        CombatFeedback::AttackerNotification {
            context,
            damage,
            critical_hit,
            ..
        } => Some((
            *context,
            ClientCombatOutcomeKindWire::Damage {
                amount: *damage,
                critical_hit: *critical_hit,
            },
        )),
        CombatFeedback::EvasionAttackerNotification { context, .. } => {
            Some((*context, ClientCombatOutcomeKindWire::Evaded))
        }
        _ => None,
    };
    Some(project_chat_with_outcome(chat, visual))
}

/// One shared composite construction keeps generation/attribution intact for both sources.
fn project_chat_with_outcome(
    chat: ClientChatMessageWire,
    visual: Option<(CombatOutcomeContext, ClientCombatOutcomeKindWire)>,
) -> ClientHostEvent {
    match visual {
        Some((context, outcome)) => ClientHostEvent::CombatFeedback {
            chat,
            outcome: ClientCombatOutcomeWire {
                world_generation: context.world_generation,
                attribution: context.attribution,
                outcome,
            },
        },
        None => ClientHostEvent::ChatMessage(chat),
    }
}

/// Projects shared player-facing combat feedback; attack lifecycle edges remain diagnostics only.
fn project_combat_feedback(feedback: &CombatFeedback) -> Option<ClientChatMessageWire> {
    combat_feedback_message(feedback).map(|message| {
        let (message, emphasized) = message.into_text_and_emphasis();
        ClientChatMessageWire::Combat {
            message,
            emphasized,
            self_evasion: matches!(feedback, CombatFeedback::EvasionDefenderNotification { .. }),
        }
    })
}

fn project_vitals(vitals: &HashMap<VitalType, Vital>) -> Vec<ClientVitalWire> {
    [VitalType::Health, VitalType::Stamina, VitalType::Mana]
        .into_iter()
        .filter_map(|kind| {
            let vital = vitals.get(&kind)?;
            Some(ClientVitalWire {
                kind: match kind {
                    VitalType::Health => ClientVitalKind::Health,
                    VitalType::Stamina => ClientVitalKind::Stamina,
                    VitalType::Mana => ClientVitalKind::Mana,
                },
                current: vital.current,
                maximum: vital.buffed_max,
            })
        })
        .collect()
}

/// Converts an explicit task result into a redacted diagnostic without preserving credentials.
pub fn client_exit_requested(
    cause: ClientExitCause,
    diagnostic: impl Into<String>,
) -> ClientHostEvent {
    ClientHostEvent::ExitRequested(ClientExitRequested {
        cause,
        diagnostic: diagnostic.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_event_sink::ClientEventSink;
    use crate::protocol::{ProtocolFrame, StdioEventSink};
    use holtburger_common::legacy_hash::legacy_string_hash;
    use holtburger_common::properties::{
        DamageType, EquipMask, ObjectDescriptionFlag, PropertyBool, PropertyInt, PropertyString,
        WorldObjectPropertyAccessorsMut,
    };
    use holtburger_core::client::types::{ChatChannelInfo, ChatSpeaker};
    use holtburger_dat::file_type::{EnumMapper, StringTable, StringTableData};
    use holtburger_protocol::messages::{
        ChatChannelId, ChatMessageType, TurbineChatChannelId, TurbineChatDispatchType,
        TurbineChatTypeId,
    };

    use holtburger_protocol::messages::combat::AttackConditions;
    use holtburger_protocol::messages::object::types::{CreatureProfile, CreatureProfileFlags};
    use holtburger_world::entity::Entity;
    use holtburger_world::inspection::{
        ArmorCoverage, ArmorCoverageValue, CharacterAllegianceRank, CharacterDetails,
        CreatureRatings, InspectionContext, InspectionSupplement, ObjectInspection,
        ObjectInspectionOutcome, ObjectInspectionResult,
    };

    fn publish_event_json(event: ClientHostEvent) -> serde_json::Value {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        StdioEventSink::new(sender)
            .publish_client_event(event)
            .unwrap();
        let ProtocolFrame::Event { event } = receiver.recv().unwrap() else {
            panic!("expected event frame");
        };
        serde_json::to_value(event).unwrap()
    }

    #[test]
    fn spell_cast_target_projects_replacement_and_terminal_levels() {
        for target in [Some(Guid(42)), None] {
            let projected =
                project_client_event(ClientViewEvent::SpellCastTargetUpdated { target });
            let Some(ClientHostEvent::SpellCastTargetUpdated { target: actual }) = projected else {
                panic!("Spell cast target must survive host projection");
            };
            assert_eq!(actual, target);
            let wire = crate::protocol::HostEvent::ClientSpellCastTargetUpdated { target: actual };
            let value = serde_json::to_value(wire).unwrap();
            assert_eq!(value["event"], "client-spell-cast-target-updated");
            assert_eq!(
                value["payload"]["target"],
                serde_json::to_value(target).unwrap()
            );
        }
    }

    #[test]
    fn npc_tell_projection_retains_reply_identity_and_unknown_category() {
        let projected = project_client_event(ClientViewEvent::Tell {
            speaker: ChatSpeaker::from_guid("Professor".to_string(), Guid(0x8000_0001)),
            message: "Choose a level.".to_string(),
            chat_type: ChatMessageTypeId::from_raw(0x1234),
        });
        let Some(ClientHostEvent::ChatMessage(message)) = projected else {
            panic!("NPC tell must reach chat");
        };
        assert_eq!(
            serde_json::to_value(message).unwrap(),
            serde_json::json!({
                "kind": "tell", "sender": "Professor", "speakerKind": "non-player", "message": "Choose a level.",
                "category": { "raw": 0x1234 }, "target": { "kind": "npc", "guid": 0x8000_0001_u32, "name": "Professor" }
            })
        );
    }

    #[test]
    fn vanished_npc_and_blocked_tell_refusals_reach_durable_history() {
        for error in [
            WeenieError::CharacterNotAvailable,
            WeenieError::MessageBlocked,
        ] {
            let Some(ClientHostEvent::ChatMessage(ClientChatMessageWire::Error { message })) =
                project_client_event(ClientViewEvent::ActionResult {
                    source: holtburger_core::ActionResultSource::Wire,
                    reason: ActionResultReason::Weenie(error, None),
                })
            else {
                panic!("Tell refusal must reach durable history");
            };
            assert_eq!(message, format_weenie_error(error, None));
        }
    }

    #[test]
    fn unknown_channel_projection_preserves_both_numeric_namespaces() {
        for (channel, expected) in [
            (
                ChatChannelInfo::legacy(ChatChannelId::from_raw(0xCAFE)),
                serde_json::json!({"kind":"legacy", "channelId":0xCAFE}),
            ),
            (
                ChatChannelInfo::turbine(
                    TurbineChatChannelId::from_raw(0xCAFE),
                    TurbineChatTypeId::from_raw(0xBEEF),
                    TurbineChatDispatchType::SendToRoomById,
                ),
                serde_json::json!({"kind":"turbine", "roomId":0xCAFE, "typeId":0xBEEF}),
            ),
        ] {
            let Some(ClientHostEvent::ChatMessage(message)) =
                project_client_event(ClientViewEvent::ChannelMessage {
                    channel,
                    speaker: ChatSpeaker::unknown(String::new()),
                    message: "unknown channel".into(),
                })
            else {
                panic!("Unknown channels must remain visible");
            };
            let wire = serde_json::to_value(message).unwrap();
            assert_eq!(wire["channel"], "unknown");
            assert_eq!(wire["sender"], "");
            assert_eq!(wire["origin"], expected);
        }
    }
    #[test]
    fn death_query_projection_preserves_character_cell_and_unavailable_samples() {
        use holtburger_core::client::corpse::{DeathLocationResult, DeathLocations};
        let position = holtburger_common::position::WorldPosition {
            landblock_id: Guid(0xda550100),
            coords: holtburger_common::math::Vector3::new(12.0, 34.0, 56.0),
            rotation: holtburger_common::math::Quaternion::identity(),
        };
        let event = project_client_event(ClientViewEvent::DeathLocations(DeathLocationResult {
            character: Guid(7),
            locations: DeathLocations::Recent {
                positions: vec![Some(position), None],
            },
        }))
        .unwrap();
        let wire = publish_event_json(event);
        assert_eq!(wire["event"], "client-death-locations");
        assert_eq!(wire["payload"]["character"], 7);
        assert_eq!(wire["payload"]["locations"]["kind"], "recent");
        assert_eq!(
            wire["payload"]["locations"]["positions"][0]["landblockId"],
            position.landblock_id.0
        );
        assert_eq!(
            wire["payload"]["locations"]["positions"][0]["coords"]["z"],
            56.0
        );
        assert!(wire["payload"]["locations"]["positions"][1].is_null());
    }

    #[test]
    fn progression_wire_preserves_large_xp_totals_as_decimal_strings() {
        use holtburger_world::progression::{
            ProgressionIntent, ProgressionQuote, ProgressionTargetState, StatTarget,
        };
        use holtburger_world::stats::{AttributeType, CharacterLevelInfo};

        let character = Guid(0x5000_0001);
        let large_xp = 9_007_199_254_740_993_u64;
        let sheet = holtburger_core::ClientCharacterSheet {
            character,
            name: Some("Test Character".into()),
            title: Some("Adventurer".into()),
            title_selection: Some(holtburger_core::ClientCharacterTitleSelection {
                selected_id: 999,
                entries: vec![holtburger_core::ClientCharacterTitle {
                    id: 999,
                    name: None,
                }],
            }),
            maximum_luminance: Some(large_xp),
            level: CharacterLevelInfo {
                current_xp: large_xp,
                unspent_xp: large_xp,
                ..CharacterLevelInfo::default()
            },
            attributes: Vec::new(),
            vitals: Vec::new(),
            skills: Vec::new(),
            armor: 0,
            resistances: Default::default(),
            vitae: 1.0,
            info: holtburger_world::player::CharacterInfo {
                masteries: holtburger_world::player::CharacterMasteries {
                    melee: Some(holtburger_world::player::MeleeMastery::Swords),
                    ranged: Some(holtburger_world::player::RangedMastery::Bows),
                    summoning: Some(holtburger_world::player::SummoningMastery::Naturalist),
                },
                ..Default::default()
            },
            guarded_targets: Vec::new(),
        };
        let projected = serde_json::to_value(&sheet).unwrap();
        assert_eq!(projected["name"], "Test Character");
        assert_eq!(projected["title"], "Adventurer");
        assert_eq!(
            projected["titleSelection"],
            serde_json::json!({ "selectedId": 999, "entries": [{ "id": 999, "name": null }] })
        );
        assert_eq!(projected["maximumLuminance"], large_xp.to_string());
        assert_eq!(projected["level"]["currentXp"], large_xp.to_string());
        assert_eq!(projected["level"]["unspentXp"], large_xp.to_string());
        assert_eq!(
            projected["info"]["masteries"]["summoning"],
            serde_json::json!({ "kind": "naturalist" })
        );

        let quote = holtburger_core::ClientProgressionQuote {
            scope_id: 4,
            quote: ProgressionQuote {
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
                xp_spent: 200,
                credits_spent: 0,
                available_xp: large_xp,
                available_credits: 2,
            },
        };
        let serialized = serde_json::to_value(quote).unwrap();
        assert_eq!(serialized["quote"]["available_xp"], large_xp.to_string());
        assert_eq!(
            serde_json::from_value::<holtburger_core::ClientProgressionQuote>(serialized).unwrap(),
            quote
        );
    }

    #[test]
    fn housing_row_preview_matches_the_browser_wire_fixture() {
        use crate::client_runtime::ClientHostCommand;
        use holtburger_core::client::housing_payment::{
            HousingPreviewOperation, HousingPreviewOutcome, HousingPreviewResult,
        };
        use holtburger_world::housing::{
            HousingRequirement,
            payment::{HousingPaymentItem, HousingPaymentKind, quote_payment},
        };
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../src/client/fixtures/housing-preview-wire.json"
        ))
        .unwrap();
        let command: ClientHostCommand = serde_json::from_value(serde_json::json!({"command":"preview_client_housing_payment", "request":fixture["request"]})).unwrap();
        let ClientHostCommand::PreviewClientHousingPayment { request } = command else {
            panic!("Expected row preview command");
        };
        assert_eq!(
            request.operation,
            HousingPreviewOperation::Fill { wcid: 42 }
        );
        assert_eq!(serde_json::to_value(&request).unwrap(), fixture["request"]);
        let requirements =
            [(273, 13, 0), (42, 4, 1)].map(|(wcid, required, paid)| HousingRequirement {
                wcid,
                required,
                paid,
                remaining: required - paid,
                name: "Payment".into(),
                plural_name: "Payments".into(),
            });
        let facts =
            [(11, 273, 13), (12, 42, 2), (14, 273, 20), (13, 42, 3)].map(|(id, wcid, quantity)| {
                HousingPaymentItem {
                    guid: Guid(id),
                    wcid,
                    quantity,
                    kind: HousingPaymentKind::Item,
                }
            });
        let result = HousingPreviewResult {
            sequence: request.sequence,
            crystal: request.draft.crystal,
            outcome: HousingPreviewOutcome::Ready {
                items: facts.iter().map(|source| source.guid).collect(),
                quote: quote_payment(&requirements, &facts).unwrap(),
                unavailable: vec![],
            },
        };
        let projected =
            project_client_event(ClientViewEvent::HousingPaymentPreview(result)).unwrap();
        assert_eq!(publish_event_json(projected)["payload"], fixture["result"]);
    }

    #[test]
    fn housing_management_intent_and_result_match_the_browser_fixture() {
        use crate::client_runtime::ClientHostCommand;
        use holtburger_core::client::housing_management::{
            HousingManagementAction, HousingManagementOutcome, HousingManagementResult,
        };
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../src/client/fixtures/housing-management-wire.json"
        ))
        .unwrap();
        let command: ClientHostCommand = serde_json::from_value(serde_json::json!({"command": "submit_client_housing_management", "request": fixture["request"]})).unwrap();
        let ClientHostCommand::SubmitClientHousingManagement { request } = command else {
            panic!("expected administrative command")
        };
        assert_eq!(
            request.action,
            HousingManagementAction::Hooks { enabled: false }
        );
        assert_eq!(serde_json::to_value(&request).unwrap(), fixture["request"]);
        let result = HousingManagementResult {
            sequence: request.sequence,
            generation: request.generation,
            outcome: HousingManagementOutcome::Requested,
        };
        let projected =
            project_client_event(ClientViewEvent::HousingManagementFinished(result)).unwrap();
        let wire = publish_event_json(projected);
        assert_eq!(wire["payload"], fixture["result"]);
    }

    #[test]
    fn housing_information_snapshot_matches_the_shared_browser_fixture() {
        use holtburger_core::client::{
            housing::HousingSnapshot,
            housing_queries::{HousingAccessSnapshot, HousingSearchSnapshot},
        };
        use holtburger_world::housing::management::HousingSearchResults;
        let snapshot = HousingSnapshot {
            refreshing: true,
            access: HousingAccessSnapshot {
                refreshing: true,
                ..Default::default()
            },
            search: HousingSearchSnapshot {
                results: Some(HousingSearchResults {
                    house_type: 4,
                    areas: vec![Guid(0x12340001)],
                    total_available: 2,
                }),
                pending_type: Some(1),
            },
            ..Default::default()
        };
        let projected = project_client_event(ClientViewEvent::HousingUpdated(snapshot)).unwrap();
        let wire = publish_event_json(projected);
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../src/client/fixtures/housing-wire.json"))
                .unwrap();
        assert_eq!(wire["payload"], fixture);
    }

    #[test]
    fn book_receipts_project_only_reader_facts_and_keep_open_provenance() {
        let guid = Guid(0x6000_0042);
        let book = holtburger_world::book::BookData {
            pages: vec![holtburger_world::book::BookPage {
                index: 0,
                author_name: "Writer".into(),
                page_text: None,
            }],
            inscription: Some("Signed".into()),
            author_name: Some("Writer".into()),
        };
        let opened = project_client_event(ClientViewEvent::EntityBookOpened {
            guid,
            name: "Journal".into(),
            book: Box::new(book.clone()),
        });
        let Some(ClientHostEvent::BookOpened(opened)) = opened else {
            panic!("full response must open the reader");
        };
        let value = serde_json::to_value(opened).unwrap();
        assert_eq!(value["name"], "Journal");
        assert_eq!(value["book"]["guid"], guid.0);
        assert!(value["book"]["pages"][0]["text"].is_null());
        assert!(value.to_string().find("flags").is_none());

        assert!(matches!(
            project_client_event(ClientViewEvent::EntityBookUpdated {
                guid,
                book: Box::new(book),
            }),
            Some(ClientHostEvent::BookUpdated(_))
        ));
    }

    #[test]
    fn sidecar_contract_payload_matches_browser_fixture() {
        use crate::protocol::encode_frame;
        use holtburger_world::state::contracts::{
            ContractContact, ContractContactRole, ContractDeadline, ContractLocation, ContractRow,
            ContractStatus, ContractsSnapshot,
        };
        use serde_json::Value;
        use std::sync::mpsc;

        let statuses = [
            ContractStatus::Available,
            ContractStatus::InProgress {
                progress: Some("7 Wins".into()),
            },
            ContractStatus::Completed,
            ContractStatus::WaitingToRepeat {
                remaining_seconds: 120.0,
            },
            ContractStatus::InProgress { progress: None },
        ];
        let mut rows: Vec<_> = statuses
            .into_iter()
            .enumerate()
            .map(|(index, status)| {
                let id = index as u32 + 1;
                ContractRow::Resolved {
                    id,
                    name: if id <= 2 {
                        "Same quest".into()
                    } else {
                        format!("Quest {id}")
                    },
                    description: "Authored quest notes.".into(),
                    status,
                    contact: match id {
                        1 => Some(ContractContact {
                            role: ContractContactRole::Start,
                            name: "Fred".into(),
                            location: ContractLocation::Outdoor {
                                latitude: -1.2,
                                longitude: 3.4,
                                position: Box::new(holtburger_common::position::WorldPosition {
                                    landblock_id: Guid(0x80800001),
                                    coords: holtburger_common::Vector3::new(6.0, 12.0, 25.0),
                                    rotation: holtburger_common::Quaternion::identity(),
                                }),
                            },
                        }),
                        2 => Some(ContractContact {
                            role: ContractContactRole::End,
                            name: "Bob".into(),
                            location: ContractLocation::Indoor {
                                cell_id: 0xda550100,
                            },
                        }),
                        _ => None,
                    },
                    area: if id == 2 {
                        ContractLocation::Outdoor {
                            latitude: 0.1,
                            longitude: 0.2,
                            position: Box::new(holtburger_common::position::WorldPosition {
                                landblock_id: Guid(0x8080000a),
                                coords: holtburger_common::Vector3::new(36.0, 42.0, 50.0),
                                rotation: holtburger_common::Quaternion {
                                    w: 0.5,
                                    x: 0.5,
                                    y: 0.5,
                                    z: 0.5,
                                },
                            }),
                        }
                    } else {
                        ContractLocation::Missing
                    },
                    deadline: match id {
                        2 => Some(ContractDeadline::Running {
                            remaining_seconds: 60.0,
                        }),
                        3 => Some(ContractDeadline::Finished),
                        _ => None,
                    },
                }
            })
            .collect();
        rows.push(ContractRow::Unresolved { id: 99 });
        let fixture: Value =
            serde_json::from_str(include_str!("../../src/client/fixtures/contracts.json")).unwrap();
        for (contracts, expected) in [
            (Some(ContractsSnapshot { rows }), fixture),
            (None, serde_json::json!({ "contracts": null })),
        ] {
            let event =
                project_client_event(ClientViewEvent::ContractsStateUpdated { contracts }).unwrap();
            let (sender, receiver) = mpsc::sync_channel(1);
            StdioEventSink::new(sender)
                .publish_client_event(event)
                .unwrap();
            let bytes = encode_frame(&receiver.recv().unwrap()).unwrap();
            let frame: Value = rmp_serde::from_slice(&bytes[4..]).unwrap();
            assert_eq!(frame["event"]["event"], "client-contracts-updated");
            assert_eq!(frame["event"]["payload"], expected);
        }
    }

    #[test]
    fn sidecar_membership_payload_matches_browser_fixture() {
        use crate::protocol::encode_frame;
        use holtburger_world::state::contracts::{
            ContractMembershipChange, ContractMembershipChangeKind,
        };
        use serde_json::Value;
        use std::sync::mpsc;

        let fixture: Vec<Value> = serde_json::from_str(include_str!(
            "../../src/client/fixtures/contract-membership.json"
        ))
        .unwrap();
        for (change, expected) in [
            (
                ContractMembershipChange {
                    kind: ContractMembershipChangeKind::Added,
                    id: 1,
                    name: Some("Same quest".into()),
                },
                fixture[0].clone(),
            ),
            (
                ContractMembershipChange {
                    kind: ContractMembershipChangeKind::Removed,
                    id: 99,
                    name: None,
                },
                fixture[1].clone(),
            ),
        ] {
            let event =
                project_client_event(ClientViewEvent::ContractMembershipChanged(change)).unwrap();
            let (sender, receiver) = mpsc::sync_channel(1);
            StdioEventSink::new(sender)
                .publish_client_event(event)
                .unwrap();
            let bytes = encode_frame(&receiver.recv().unwrap()).unwrap();
            let frame: Value = rmp_serde::from_slice(&bytes[4..]).unwrap();
            assert_eq!(
                frame["event"]["event"],
                "client-contract-membership-changed"
            );
            assert_eq!(frame["event"]["payload"], expected);
        }
    }

    #[test]
    fn appearance_projection_exposes_only_helmet_and_cloak() {
        let options = holtburger_core::PlayerCharacterOptions {
            options1: holtburger_common::CharacterOptions1::USE_CRAFT_SUCCESS_DIALOG,
            options2: holtburger_common::CharacterOptions2::SHOW_HELM,
        };

        assert_eq!(
            ClientAppearanceOptions::from(options),
            ClientAppearanceOptions {
                show_helmet: true,
                show_cloak: false,
            }
        );
    }

    #[test]
    fn item_progression_wire_preserves_large_thresholds_in_both_advancement_states() {
        use holtburger_world::item_progression::{ItemAdvancement, ItemProgression};
        let total_xp = 9_007_199_254_740_993;
        for advancement in [
            ItemAdvancement::Advancing {
                level_start_xp: total_xp - 1,
                next_level_xp: total_xp + 3,
            },
            ItemAdvancement::Maximum {
                max_level_xp: total_xp,
            },
        ] {
            let progression = ItemProgression {
                level: 1,
                max_level: if matches!(advancement, ItemAdvancement::Maximum { .. }) {
                    1
                } else {
                    2
                },
                total_xp,
                advancement,
            };
            let wire = serde_json::to_value(&progression).unwrap();
            assert_eq!(wire["totalXp"], total_xp.to_string());
            match progression.advancement {
                ItemAdvancement::Advancing { .. } => {
                    assert_eq!(
                        wire["advancement"]["levelStartXp"],
                        (total_xp - 1).to_string()
                    );
                    assert_eq!(
                        wire["advancement"]["nextLevelXp"],
                        (total_xp + 3).to_string()
                    );
                }
                ItemAdvancement::Maximum { .. } => {
                    assert_eq!(wire["advancement"]["maxLevelXp"], total_xp.to_string())
                }
            }
            assert_eq!(
                serde_json::from_value::<ItemProgression>(wire).unwrap(),
                progression
            );
        }
    }

    #[test]
    fn object_inspection_variants_match_the_shared_browser_fixture() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../src/client/fixtures/object-inspection-wire.json"
        ))
        .unwrap();
        let item_guid = Guid(0x6000_0001);
        let mut item = Entity::new(
            item_guid,
            "Test Item".into(),
            holtburger_common::position::WorldPosition::default(),
        );
        item.set_int64_prop(
            holtburger_common::properties::PropertyInt64::AugmentationCost,
            9_007_199_254_740_993,
        );
        item.flags = ObjectDescriptionFlag::FOOD;
        item.set_int_prop(PropertyInt::BoosterEnum, 4);
        item.set_int_prop(PropertyInt::BoostValue, 50);
        item.set_int_prop(PropertyInt::SharedCooldown, 213);
        item.set_float_prop(
            holtburger_common::properties::PropertyFloat::CooldownDuration,
            45.0,
        );
        item.set_did_prop(
            holtburger_common::properties::PropertyDataId::Spell,
            Guid(42),
        );
        item.spell_book = vec![43, 42, 0x8000_002A];
        // Appraisal coverage comes from priority, even when the equip slot only says chest.
        item.set_int_prop(
            PropertyInt::ValidLocations,
            holtburger_common::properties::EquipMask::CHEST_ARMOR.bits() as i32,
        );
        item.set_int_prop(PropertyInt::ClothingPriority, 0x8 | 0x400 | 0x1000);
        // Full item appraisal fixture exercises the shared wire additions in both languages.
        for (property, value) in [
            (PropertyInt::EquipmentSetId, 13),
            (PropertyInt::GearCritDamage, 3),
            (PropertyInt::MinLevel, 80),
            (PropertyInt::MaxLevel, 0),
            (PropertyInt::Lifespan, 10800),
            (PropertyInt::RemainingLifespan, 3600),
            (PropertyInt::GemCount, 2),
            (
                PropertyInt::GemType,
                holtburger_common::properties::MaterialType::Ruby as i32,
            ),
            (
                PropertyInt::AppraisalItemSkill,
                holtburger_common::stats::SkillType::Summoning as i32,
            ),
            (PropertyInt::ItemSkillLevelLimit, 570),
            (
                PropertyInt::ItemAttributeLimit,
                holtburger_world::inspection::AttributeType::SelfAttr as i32,
            ),
            (PropertyInt::ItemAttributeLevelLimit, 295),
        ] {
            item.set_int_prop(property, value);
        }
        item.set_bool_prop(PropertyBool::Dyable, true);
        item.set_did_prop(
            holtburger_common::properties::PropertyDataId::ProcSpell,
            Guid(43),
        );
        item.set_string_prop(PropertyString::TinkerName, "Test Tinker".to_owned());

        item.set_string_prop(
            PropertyString::AppraisalPortalDestination,
            "Holtburg (42.1N, 33.6E).".into(),
        );
        item.inspection_supplement = Some(InspectionSupplement {
            portal_restrictions: Some(vec![
                holtburger_world::inspection::PortalRestriction::NoRecallOrTie,
                holtburger_world::inspection::PortalRestriction::NoSummon,
            ]),
            equipment_unenchantable: Some(true),
            ..InspectionSupplement::default()
        });
        item.set_int_prop(PropertyInt::ItemMaxLevel, 5);
        item.set_int_prop(PropertyInt::ItemXpStyle, 2);
        item.set_int64_prop(
            holtburger_common::properties::PropertyInt64::ItemBaseXp,
            100_000_000,
        );
        item.set_int64_prop(
            holtburger_common::properties::PropertyInt64::ItemTotalXp,
            350_000_000,
        );
        let creature_guid = Guid(0x6000_0002);
        let mut creature = Entity::new(
            creature_guid,
            "Test Creature".into(),
            holtburger_common::position::WorldPosition::default(),
        );
        creature.creature_profile = Some(CreatureProfile {
            flags: CreatureProfileFlags::empty(),
            health: 25,
            health_max: 50,
            attributes: None,
            buffs: None,
        });
        let character_guid = Guid(0x6000_0003);
        let mut character = Entity::new(
            character_guid,
            "Drawohan the Gem Seller".into(),
            holtburger_common::position::WorldPosition::default(),
        );
        character.set_string_prop(PropertyString::Template, "Template Fallback".into());
        character.set_int_prop(PropertyInt::CharacterTitleId, 42);
        character.set_int_prop(PropertyInt::CreatureType, 5);
        character.set_int_prop(PropertyInt::Level, 42);
        character.flags = ObjectDescriptionFlag::VENDOR;
        character.creature_profile = Some(CreatureProfile {
            flags: CreatureProfileFlags::empty(),
            health: 100,
            health_max: 100,
            attributes: None,
            buffs: None,
        });
        let enchantable = |level| ArmorCoverageValue {
            level,
            enchantable: true,
        };
        character.inspection_supplement = Some(InspectionSupplement {
            portal_restrictions: None,
            lockpicking: None,
            equipment_unenchantable: None,
            armor_coverage: Some(ArmorCoverage {
                head: enchantable(312),
                chest: enchantable(507),
                abdomen: enchantable(484),
                upper_arm: enchantable(181),
                lower_arm: enchantable(181),
                hand: enchantable(277),
                upper_leg: enchantable(484),
                lower_leg: ArmorCoverageValue {
                    level: 484,
                    enchantable: false,
                },
                foot: enchantable(490),
            }),
            ratings: Some(CreatureRatings {
                damage_rating: Some(5),
                damage_resistance_rating: Some(0),
                critical_rating: Some(-2),
                critical_damage_rating: Some(0),
                ..CreatureRatings::default()
            }),
            max_health_bonus: Some(25),
            character_details: Some(CharacterDetails {
                allegiance_rank: Some(CharacterAllegianceRank {
                    rank: 2,
                    title: Some("Baronet".into()),
                }),
                allegiance_name: Some("Test Allegiance".into()),
                fellowship: Some("Test Fellowship".into()),
                deaths: Some(0),
                titles_earned: Some(7),
                ..CharacterDetails::default()
            }),
        });
        let mapper = EnumMapper {
            id: EnumMapper::FILE_ID,
            base_enum_map: 0,
            numbering: 0,
            entries: [(42, "GemSeller".to_owned())].into_iter().collect(),
        };
        let strings = StringTable {
            id: StringTable::FILE_ID,
            language: 1,
            unknown: 0,
            entries: vec![StringTableData {
                id: legacy_string_hash(b"GemSeller"),
                variable_names: Vec::new(),
                variables: Vec::new(),
                strings: vec!["Gem Seller".to_owned()],
                comments: Vec::new(),
                unknown: 0,
            }],
        };
        let titles = holtburger_content::CharacterTitleCatalog::from_assets(&mapper, &strings)
            .expect("synthetic character title should join");
        let inspection_context = InspectionContext::new(&titles);
        let mut healing_kit = item.clone();
        healing_kit.flags = ObjectDescriptionFlag::HEALER;
        healing_kit.set_float_prop(
            holtburger_common::properties::PropertyFloat::HealkitMod,
            1.3,
        );
        let healing_kit_wire = serde_json::to_value(
            ObjectInspection::from_entity(&healing_kit, inspection_context).unwrap(),
        )
        .unwrap();
        assert_eq!(
            healing_kit_wire["details"]["details"]["useEffect"],
            serde_json::json!({
                "kind": "healing-kit", "skillBonus": 50, "restorationMultiplier": 1.3,
            })
        );
        let mut unsupported_item = item.clone();
        unsupported_item.set_int_prop(PropertyInt::ItemXpStyle, 3);
        let cases = [
            (
                "unavailable",
                ObjectInspectionResult {
                    guid: item_guid,
                    outcome: ObjectInspection::from_entity(&unsupported_item, inspection_context)
                        .into(),
                },
            ),
            (
                "item",
                ObjectInspectionResult {
                    guid: item_guid,
                    outcome: ObjectInspectionOutcome::Ready {
                        inspection: Box::new(
                            ObjectInspection::from_entity(&item, inspection_context).unwrap(),
                        ),
                    },
                },
            ),
            (
                "creature",
                ObjectInspectionResult {
                    guid: creature_guid,
                    outcome: ObjectInspectionOutcome::Ready {
                        inspection: Box::new(
                            ObjectInspection::from_entity(&creature, inspection_context).unwrap(),
                        ),
                    },
                },
            ),
            (
                "character",
                ObjectInspectionResult {
                    guid: character_guid,
                    outcome: ObjectInspectionOutcome::Ready {
                        inspection: Box::new(
                            ObjectInspection::from_entity(&character, inspection_context).unwrap(),
                        ),
                    },
                },
            ),
            (
                "rejected",
                ObjectInspectionResult {
                    guid: item_guid,
                    outcome: ObjectInspectionOutcome::Rejected,
                },
            ),
            (
                "missing",
                ObjectInspectionResult {
                    guid: item_guid,
                    outcome: ObjectInspectionOutcome::Missing,
                },
            ),
        ];

        for (name, result) in cases {
            let projected = project_client_event(ClientViewEvent::ObjectInspectionResult(result))
                .expect("inspection event should cross the host projection");
            let event = publish_event_json(projected);
            assert_eq!(event["event"], "client-object-inspection-result");
            assert_eq!(event["payload"], fixture[name]);
        }
    }

    #[test]
    fn object_preview_variants_match_the_shared_browser_fixture() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../src/client/fixtures/object-preview-wire.json"
        ))
        .unwrap();
        for value in fixture.as_object().unwrap().values() {
            let result: holtburger_core::client::object_preview::ObjectPreviewResult =
                serde_json::from_value(value.clone()).unwrap();
            assert_eq!(
                publish_event_json(ClientHostEvent::ObjectPreviewResult(result)),
                serde_json::json!({
                    "event": "client-object-preview-result",
                    "payload": value,
                })
            );
        }
    }

    #[test]
    fn local_movement_displacement_projects_as_a_payloadless_notification() {
        assert_eq!(
            publish_event_json(
                project_client_event(ClientViewEvent::LocalMovementDisplaced).unwrap()
            ),
            serde_json::json!({
                "event": "client-local-movement-displaced", "payload": null
            })
        );
    }

    #[test]
    fn local_use_reports_progress_without_predicting_server_rejection() {
        use holtburger_world::interaction::EntityUseFeedback;
        for (feedback, expected) in [
            (
                EntityUseFeedback::Using {
                    name: "Chest".into(),
                },
                "Using the Chest",
            ),
            (
                EntityUseFeedback::Using {
                    name: "Door".into(),
                },
                "Using the Door",
            ),
            (
                EntityUseFeedback::Approaching {
                    name: "Drudge".into(),
                },
                "Approaching Drudge",
            ),
        ] {
            let Some(ClientHostEvent::ActionFeedback(result)) =
                project_client_event(ClientViewEvent::EntityUseFeedback(feedback))
            else {
                panic!("Missing use notice");
            };
            assert_eq!(
                serde_json::to_value(result).unwrap(),
                serde_json::json!({
                    "message": expected,
                    "tone": "progress",
                })
            );
        }
    }

    #[test]
    fn server_text_channels_and_confirmation_receipts_survive_host_projection() {
        for (event, name) in [
            (
                ClientViewEvent::TransientString {
                    message: "  Locked!\nTry again.  ".into(),
                },
                "client-transient-string",
            ),
            (
                ClientViewEvent::PopupString {
                    message: "  Locked!\nTry again.  ".into(),
                },
                "client-popup-string",
            ),
        ] {
            assert_eq!(
                publish_event_json(project_client_event(event).unwrap()),
                serde_json::json!({
                    "event": name, "payload": { "message": "  Locked!\nTry again.  " }
                })
            );
        }
        let event = ClientViewEvent::ActiveCharacterConfirmationUpdated {
            confirmation: Some(holtburger_core::ActiveCharacterConfirmation {
                request_id: u64::MAX,
                confirmation_type: holtburger_common::ConfirmationType::YesNo,
                context: 7,
                text: "Proceed?".into(),
            }),
        };
        assert_eq!(
            publish_event_json(project_client_event(event).unwrap()),
            serde_json::json!({
                "event": "client-confirmation-updated", "payload": { "confirmation": { "requestId": u64::MAX.to_string(), "text": "Proceed?" } }
            })
        );
    }

    #[test]
    fn trade_refusals_reach_system_chat() {
        for error in [
            WeenieError::TradeIgnoringRequests,
            WeenieError::TradeNonCombatMode,
            WeenieError::TradeNonEmptyContainer,
            WeenieError::TradeAlreadyTrading,
        ] {
            let event = project_client_event(ClientViewEvent::ActionResult {
                source: holtburger_core::ActionResultSource::Wire,
                reason: ActionResultReason::Weenie(error, None),
            })
            .unwrap();
            assert!(
                matches!(event, ClientHostEvent::ChatMessage(ClientChatMessageWire::System { message }) if !message.is_empty())
            );
        }
    }

    #[test]
    fn combat_status_projects_acknowledgement_independently_of_retained_intent() {
        let status = holtburger_core::ClientCombatStatus {
            processed_intent_sequence: 17,
            ..Default::default()
        };
        let wire = ClientCombatStatusWire::from(status);
        assert_eq!(
            serde_json::to_value(wire).unwrap(),
            serde_json::json!({
                "processedIntentSequence": 17,
                "desired": null,
                "state": "idle",
                "refill": null
            })
        );
    }

    #[test]
    fn action_feedback_preserves_error_parameters_and_severity() {
        for (reason, message, tone) in [
            (
                ActionResultReason::Weenie(WeenieError::YoureTooBusy, None),
                "You're too busy!",
                "warning",
            ),
            (
                ActionResultReason::Weenie(
                    WeenieError::IsTooBusyToAcceptGifts,
                    Some("Drudge".into()),
                ),
                "Drudge is too busy to accept gifts right now.",
                "warning",
            ),
            (
                ActionResultReason::Weenie(
                    WeenieError::AiRefuseItemDuringEmote,
                    Some("Town Crier".into()),
                ),
                "Town Crier is too busy to accept gifts right now.",
                "warning",
            ),
            (
                ActionResultReason::Weenie(WeenieError::ITeleported, None),
                "I teleported.",
                "status",
            ),
        ] {
            let projected = project_client_event(ClientViewEvent::ActionResult {
                source: holtburger_core::ActionResultSource::Wire,
                reason,
            })
            .expect("action feedback must reach the renderer");
            assert_eq!(
                publish_event_json(projected),
                serde_json::json!({
                    "event": "client-action-feedback", "payload": { "message": message, "tone": tone }
                })
            );
        }
    }

    #[test]
    fn equipment_set_feedback_preserves_requested_numeric_targets() {
        let binding = holtburger_core::client::equipment_set::EquipmentBinding {
            item: Some(Guid(91)),
            target: EquipMask::FINGER_WEAR_LEFT,
        };
        let event = project_client_event(ClientViewEvent::ActionResult {
            source: holtburger_core::ActionResultSource::Client,
            reason: ActionResultReason::EquipmentSet {
                bindings: vec![
                    binding,
                    holtburger_core::client::equipment_set::EquipmentBinding {
                        item: None,
                        target: binding.target,
                    },
                ],
                message: "The server rejected the equipment request".into(),
            },
        })
        .unwrap();
        let ClientHostEvent::ActionFeedback(feedback) = event else {
            panic!("Expected equipment feedback");
        };
        let encoded = serde_json::to_value(feedback).unwrap();
        assert_eq!(encoded["tone"], "warning");
        assert_eq!(
            encoded["equipment"],
            serde_json::json!([{ "item": binding.item, "target": binding.target.bits() }, { "item": null, "target": binding.target.bits() }])
        );
    }

    #[test]
    fn channel_membership_acknowledgements_are_system_chat() {
        for error in [
            WeenieError::TurbineChatIsEnabled,
            WeenieError::YouHaveEnteredTheChannel,
            WeenieError::YouHaveLeftTheChannel,
        ] {
            let reason = ActionResultReason::Weenie(error, Some("LFG".into()));
            let message = format_action_result_message(&reason);
            let event = project_client_event(ClientViewEvent::ActionResult {
                source: holtburger_core::ActionResultSource::Wire,
                reason,
            });
            let Some(ClientHostEvent::ChatMessage(ClientChatMessageWire::System {
                message: received,
            })) = event
            else {
                panic!("channel membership must reach chat");
            };
            assert_eq!(received, message);
        }
    }

    #[test]
    fn inventory_refusals_are_plain_status_notices() {
        for error in [WeenieError::AttunedItem, WeenieError::FullInventoryLocation] {
            let Some(ClientHostEvent::ActionFeedback(feedback)) =
                project_client_event(ClientViewEvent::ActionResult {
                    source: holtburger_core::ActionResultSource::Wire,
                    reason: ActionResultReason::InventoryServerSaveFailed {
                        item_guid: Guid(0x4000_0001),
                        error,
                    },
                })
            else {
                panic!("inventory refusal must reach the renderer");
            };
            assert_eq!(feedback.message, format_weenie_error(error, None));
            assert!(matches!(feedback.tone, ClientActionFeedbackTone::Status));
        }
        for error in [WeenieError::None, WeenieError::TradeAiRefuseEmote] {
            assert!(
                project_client_event(ClientViewEvent::ActionResult {
                    source: holtburger_core::ActionResultSource::Wire,
                    reason: ActionResultReason::InventoryServerSaveFailed {
                        item_guid: Guid(0x4000_0001),
                        error,
                    },
                })
                .is_none()
            );
        }
    }

    #[test]
    fn use_timeout_warns_without_duplicating_completed_action_errors() {
        let Some(ClientHostEvent::ActionFeedback(feedback)) =
            project_client_event(ClientViewEvent::BusyOperationFinished {
                operation: BusyOperationKind::Use,
                result: BusyOperationResult::TimedOut,
            })
        else {
            panic!("use timeout must reach the renderer");
        };
        assert_eq!(feedback.message, "Use timed out waiting for the server.");
        assert!(matches!(feedback.tone, ClientActionFeedbackTone::Warning));
        for error in [WeenieError::None, WeenieError::YoureTooBusy] {
            assert!(
                project_client_event(ClientViewEvent::BusyOperationFinished {
                    operation: BusyOperationKind::Use,
                    result: BusyOperationResult::Completed {
                        error,
                        parameter: None
                    },
                })
                .is_none()
            );
        }
    }

    #[test]
    fn transaction_timeouts_leave_feedback_to_their_receipts() {
        for operation in [
            BusyOperationKind::Buy,
            BusyOperationKind::Sell,
            BusyOperationKind::HousingPurchase,
            BusyOperationKind::HousingMaintenance,
            BusyOperationKind::HousingManagement,
        ] {
            assert!(
                project_client_event(ClientViewEvent::BusyOperationFinished {
                    operation,
                    result: BusyOperationResult::TimedOut,
                })
                .is_none()
            );
        }
    }

    #[test]
    fn entity_combat_observed_reaches_the_renderer_with_scope() {
        let projected = project_client_event(ClientViewEvent::EntityCombatObserved {
            guid: Guid(7),
            world_generation: 2,
            instance_sequence: 5,
            observed_at: holtburger_core::DynamicEntityHostTime::new(14.25).unwrap(),
        })
        .expect("combat observation must reach the host");
        assert_eq!(
            publish_event_json(projected),
            serde_json::json!({
                "event": "client-entity-combat-observed",
                "payload": {
                    "guid": 7,
                    "worldGeneration": 2,
                    "instanceSequence": 5,
                    "observedAt": { "seconds": 14.25 }
                }
            })
        );
    }

    #[test]
    fn dynamic_script_cue_retains_generation_and_authored_values() {
        for cue in [
            holtburger_core::ClientDynamicScriptCue {
                guid: Guid(0x5000_0008),
                generation: 17,
                invocation: holtburger_core::ClientDynamicScriptInvocation::TableCue {
                    cue: 7,
                    intensity: 0.625,
                },
            },
            holtburger_core::ClientDynamicScriptCue {
                guid: Guid(0x8014_6D3B),
                generation: 18,
                invocation: holtburger_core::ClientDynamicScriptInvocation::DirectScript {
                    script_id: 0x3300_0F23,
                },
            },
        ] {
            let projected = project_client_event(ClientViewEvent::DynamicScriptCue(cue));

            assert!(matches!(
                projected,
                Some(ClientHostEvent::DynamicScriptCue(projected)) if projected == cue
            ));
        }
    }

    #[test]
    fn selection_projection_keeps_only_correlated_browser_inputs() {
        let projected = project_client_event(ClientViewEvent::EntitySelectionQueryResult(
            holtburger_core::EntitySelectionQueryResult {
                sequence: holtburger_core::EntitySelectionQuerySequence(14),
                outcome: holtburger_core::EntitySelectionQueryOutcome::Available {
                    static_limit_distance: 37.5,
                    candidate_guids: vec![Guid(0x7000_0002), Guid(0x7000_0003)],
                },
            },
        ));
        let Some(ClientHostEvent::EntitySelectionQueryResult(result)) = projected else {
            panic!("selection result should project");
        };
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            serde_json::json!({
                "status": "available",
                "sequence": 14,
                "staticLimitDistance": 37.5,
                "candidateGuids": [0x7000_0002_u32, 0x7000_0003_u32]
            })
        );

        let unavailable = ClientEntitySelectionQueryResultWire::from(
            holtburger_core::EntitySelectionQueryResult {
                sequence: holtburger_core::EntitySelectionQuerySequence(15),
                outcome: holtburger_core::EntitySelectionQueryOutcome::Unavailable(
                    holtburger_core::EntitySelectionQueryUnavailable::MissingCollisionOwner {
                        owner: Guid(0xda55_ffff),
                    },
                ),
            },
        );
        assert_eq!(
            serde_json::to_value(unavailable).unwrap(),
            serde_json::json!({
                "status": "unavailable",
                "sequence": 15,
                "reason": "missing-collision-owner",
                "missingCollisionOwner": 0xda55_ffff_u32,
            })
        );
    }

    #[test]
    fn non_player_speech_identity_survives_host_projection() {
        let projected = project_client_event(ClientViewEvent::Chat {
            speaker: ChatSpeaker::from_guid("Drudge".to_string(), Guid(0x7000_0001)),
            message: "Grrr.".to_string(),
            chat_type: ChatMessageType::Speech.into(),
        });

        let Some(ClientHostEvent::ChatMessage(ClientChatMessageWire::Speech {
            sender,
            speaker_kind,
            message,
            category,
        })) = projected
        else {
            panic!("speech should project to the chat contract");
        };
        assert_eq!(sender, "Drudge");
        assert!(matches!(speaker_kind, ChatSpeakerKind::NonPlayer));
        assert_eq!(message, "Grrr.");
        assert!(matches!(
            category,
            ClientChatCategoryWire::Known(ClientChatKnownCategoryWire::Speech)
        ));
    }

    #[test]
    fn combat_typed_server_message_remains_filterable_combat() {
        let projected = project_client_event(ClientViewEvent::ServerMessage {
            combat_outcome: None,
            message: "You enter combat.".to_string(),
            chat_type: ChatMessageType::Combat.into(),
        });

        let Some(ClientHostEvent::ChatMessage(ClientChatMessageWire::Server { message, category })) =
            projected
        else {
            panic!("combat-typed server text should remain combat");
        };
        assert_eq!(message, "You enter combat.");
        assert!(matches!(
            category,
            ClientChatCategoryWire::Known(ClientChatKnownCategoryWire::Combat)
        ));
    }

    #[test]
    fn defender_evasion_retains_identity_without_parsing_the_message() {
        let event = project_client_event(ClientViewEvent::CombatFeedback(
            CombatFeedback::EvasionDefenderNotification {
                attacker_name: "Drudge".to_string(),
            },
        ));
        let Some(ClientHostEvent::ChatMessage(ClientChatMessageWire::Combat {
            self_evasion,
            message,
            ..
        })) = event
        else {
            panic!("self evasion must project as chat");
        };
        assert!(self_evasion);
        assert_eq!(message, "You evaded Drudge's attack.");
    }

    #[test]
    fn combat_damage_projects_as_a_typed_chat_line() {
        let projected = project_client_event(ClientViewEvent::CombatFeedback(
            CombatFeedback::AttackerNotification {
                context: holtburger_core::client::types::CombatOutcomeContext {
                    world_generation: 0,
                    attribution: holtburger_core::client::types::CombatOutcomeAttribution::Unplaced,
                },
                defender_name: "Drudge".to_string(),
                damage_type: DamageType::SLASH,
                health_percent: 0.25,
                damage: 37,
                critical_hit: true,
                attack_conditions: AttackConditions::RECKLESSNESS | AttackConditions::SNEAK_ATTACK,
            },
        ));

        let Some(ClientHostEvent::CombatFeedback {
            chat:
                ClientChatMessageWire::Combat {
                    message,
                    emphasized,
                    self_evasion,
                },
            outcome,
        }) = projected
        else {
            panic!("combat damage should project to chat and outcome contracts");
        };
        assert_eq!(
            message,
            "You hit Drudge for 37 slashing damage. Critical hit. [Recklessness, Sneak Attack]"
        );
        assert!(emphasized);
        assert!(!self_evasion);
        assert!(matches!(
            outcome.outcome,
            ClientCombatOutcomeKindWire::Damage {
                amount: 37,
                critical_hit: true
            }
        ));
    }

    #[test]
    fn attack_lifecycle_edges_remain_diagnostic_only() {
        assert!(
            project_client_event(ClientViewEvent::CombatFeedback(
                CombatFeedback::AttackCommenced
            ))
            .is_none()
        );
    }
}

#[cfg(test)]
mod salvage_wire_tests {
    use crate::host_event_sink::ClientEventSink;
    use crate::protocol::{HostCommand, InboundFrame, StdioEventSink, encode_frame, read_frame};
    use holtburger_common::{Guid, properties::MaterialType};
    use holtburger_core::ClientViewEvent;
    use holtburger_core::client::salvage::{
        SalvagePreviewEvaluation, SalvagePreviewResult, SalvageSubmitOutcome, SalvageSubmitRequest,
        SalvageSubmitResult,
    };
    use holtburger_world::crafting::salvage::{SalvageCandidate, SalvagePreviewBag};
    use serde_json::Value;
    use std::{io::Cursor, sync::mpsc};

    #[test]
    fn salvage_contract_matches_browser_fixture_and_round_trips_the_revision() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../src/client/fixtures/salvage-wire.json"))
                .unwrap();
        let candidate = SalvageCandidate::Ready {
            material: MaterialType::Steel,
        };
        assert_eq!(
            serde_json::to_value(&candidate).unwrap(),
            fixture["candidate"]
        );
        let preview = SalvagePreviewResult {
            sequence: 9,
            evaluation: SalvagePreviewEvaluation::Ready {
                revision: 1,
                tool: Guid(2),
                bags: vec![SalvagePreviewBag {
                    material_type: MaterialType::Steel,
                    units: 42,
                    workmanship: 7.0,
                }],
            },
        };
        assert_eq!(serde_json::to_value(&preview).unwrap(), fixture["preview"]);
        // Exercise the actual sidecar event framing, not just human-readable serde.
        let event = super::project_client_event(ClientViewEvent::SalvagePreview(preview)).unwrap();
        let (sender, receiver) = mpsc::sync_channel(1);
        StdioEventSink::new(sender)
            .publish_client_event(event)
            .unwrap();
        let bytes = encode_frame(&receiver.recv().unwrap()).unwrap();
        let frame: Value = rmp_serde::from_slice(&bytes[4..]).unwrap();
        assert_eq!(frame["event"]["payload"], fixture["preview"]);
        let bytes = rmp_serde::to_vec_named(&candidate).unwrap();
        let candidate: Value = rmp_serde::from_slice(&bytes).unwrap();
        assert_eq!(candidate, fixture["candidate"]);

        let submit: SalvageSubmitRequest =
            serde_json::from_value(fixture["submit"].clone()).unwrap();
        assert_eq!(submit.revision, 1);
        // HostCommand decodes MessagePack into JSON before deserializing its request.
        let payload = rmp_serde::to_vec_named(&serde_json::json!({
            "kind": "request", "id": 1,
            "command": { "command": "submit_client_salvage", "request": fixture["submit"] }
        }))
        .unwrap();
        let mut bytes = u32::try_from(payload.len()).unwrap().to_le_bytes().to_vec();
        bytes.extend(payload);
        let Some(InboundFrame::Request { command, .. }) =
            read_frame(&mut Cursor::new(bytes)).unwrap()
        else {
            panic!("salvage submission did not decode");
        };
        let HostCommand::Client(crate::client_runtime::ClientHostCommand::SubmitClientSalvage {
            request,
        }) = *command
        else {
            panic!("salvage submission did not decode");
        };
        assert_eq!(request.revision, 1);

        assert_eq!(
            serde_json::to_value(SalvageSubmitResult {
                sequence: 10,
                outcome: SalvageSubmitOutcome::Dispatched
            })
            .unwrap(),
            fixture["result"]
        );
    }
}

#[cfg(test)]
mod barber_contract_tests {
    use holtburger_core::client::barber::{BarberPreviewResult, BarberRequest, BarberSnapshot};

    #[test]
    fn barber_contract_round_trips_browser_fixture_through_host_events() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../src/client/fixtures/barber-wire.json"))
                .unwrap();
        let snapshot: BarberSnapshot = serde_json::from_value(fixture["snapshot"].clone()).unwrap();
        let preview: BarberPreviewResult =
            serde_json::from_value(fixture["preview"].clone()).unwrap();
        let request: BarberRequest = serde_json::from_value(fixture["request"].clone()).unwrap();
        assert_eq!(
            serde_json::to_value(&snapshot).unwrap(),
            fixture["snapshot"]
        );
        assert_eq!(serde_json::to_value(&preview).unwrap(), fixture["preview"]);
        assert_eq!(serde_json::to_value(&request).unwrap(), fixture["request"]);
        let event =
            super::project_client_event(holtburger_core::ClientViewEvent::BarberPreview(preview));
        assert!(matches!(
            event,
            Some(super::ClientHostEvent::BarberPreview(_))
        ));
    }
}

#[cfg(test)]
mod auto_merge_tests {
    use super::*;
    use holtburger_core::client::container_auto_merge::{AutoMergeOutcome, AutoMergeResult};

    #[test]
    fn terminal_results_use_existing_action_feedback_with_honest_progress() {
        for (outcome, slots_freed, message, warning) in [
            (
                AutoMergeOutcome::Completed { changed: false },
                0,
                "Nothing to merge",
                false,
            ),
            (
                AutoMergeOutcome::Completed { changed: true },
                0,
                "Auto-merge complete: 0 slots freed",
                false,
            ),
            (
                AutoMergeOutcome::Completed { changed: true },
                2,
                "Auto-merge complete: 2 slots freed",
                false,
            ),
            (
                AutoMergeOutcome::Rejected("Finish trading".into()),
                0,
                "Could not auto-merge: Finish trading",
                true,
            ),
            (
                AutoMergeOutcome::Stopped("Timed out".into()),
                1,
                "Auto-merge stopped: Timed out. 1 slots freed",
                true,
            ),
        ] {
            let event = project_client_event(ClientViewEvent::AutoMergeFinished(AutoMergeResult {
                slots_freed,
                outcome,
            }))
            .unwrap();
            let ClientHostEvent::ActionFeedback(feedback) = event else {
                panic!("result must use the existing feedback path")
            };
            assert_eq!(feedback.message, message);
            assert_eq!(
                matches!(feedback.tone, ClientActionFeedbackTone::Warning),
                warning
            );
            assert!(feedback.equipment.is_none());
        }
    }
}

#[cfg(test)]
mod automation_movement_target_tests {
    use super::*;

    #[test]
    fn projects_automation_movement_targets_and_filters_turns_and_user_origin() {
        use holtburger_common::position::WorldPosition;
        use holtburger_common::{Quaternion, Vector3};
        use holtburger_core::client::control::ControlSource;
        use holtburger_core::client::movement_types::Gait;
        use holtburger_core::{
            ActiveLocalSteering, ActiveTargetedJumpSnapshot, ClientLocalMovementTargets,
            LocalSteeringGoal,
        };

        let outdoor = WorldPosition::from_outdoor_frame(
            Guid(0x0102_0001),
            Vector3::new(10.0, 20.0, 5.0),
            Quaternion::identity(),
        );
        let indoor = WorldPosition {
            landblock_id: Guid(0x0102_0105),
            coords: Vector3::new(1.0, 2.0, 3.0),
            rotation: Quaternion::identity(),
        };

        let event = project_client_event(ClientViewEvent::LocalMovementTargetsUpdated(
            ClientLocalMovementTargets {
                steering: Some(ActiveLocalSteering {
                    correlation_id: 1,
                    origin: ControlSource::Automation,
                    goal: LocalSteeringGoal::MoveTo {
                        destination: outdoor,
                        arrival_distance: 1.25,
                        gait: Gait::Run,
                        final_heading: None,
                    },
                    settled: false,
                }),
                targeted_jump: Some(ActiveTargetedJumpSnapshot {
                    correlation_id: 2,
                    origin: ControlSource::Automation,
                    target: indoor,
                    normal: Vector3::new(0.0, 1.0, 0.0),
                    power: 0.5,
                }),
            },
        ))
        .unwrap();
        let ClientHostEvent::AutomationMovementTargets(targets) = event else {
            panic!("expected AutomationMovementTargets");
        };
        assert_eq!(
            targets.steering,
            Some(ClientAutomationSteeringTargetWire::MoveTo {
                position: [192.0 + 10.0, 5.0, -(2.0 * 192.0 + 20.0)],
                render_scope_key: "outdoor".into(),
                arrival_distance: 1.25,
            })
        );
        assert_eq!(
            targets.targeted_jump,
            Some(ClientAutomationJumpTargetWire {
                position: [192.0 + 1.0, 3.0, -(2.0 * 192.0 + 2.0)],
                normal: [0.0, 0.0, -1.0],
                render_scope_key: "0x01020105".into(),
            })
        );

        // FaceHeading and user-origin steering/jumps are excluded.
        let filtered = project_client_event(ClientViewEvent::LocalMovementTargetsUpdated(
            ClientLocalMovementTargets {
                steering: Some(ActiveLocalSteering {
                    correlation_id: 3,
                    origin: ControlSource::Automation,
                    goal: LocalSteeringGoal::FaceHeading { heading: 1.0 },
                    settled: false,
                }),
                targeted_jump: Some(ActiveTargetedJumpSnapshot {
                    correlation_id: 4,
                    origin: ControlSource::User,
                    target: outdoor,
                    normal: Vector3::new(0.0, 0.0, 1.0),
                    power: 0.5,
                }),
            },
        ))
        .unwrap();
        assert!(matches!(
            filtered,
            ClientHostEvent::AutomationMovementTargets(ClientAutomationMovementTargetsWire {
                steering: None,
                targeted_jump: None,
            })
        ));
    }

    #[test]
    fn projects_local_locomotion_active_edges() {
        assert!(matches!(
            project_client_event(ClientViewEvent::LocalLocomotionActiveChanged(true)),
            Some(ClientHostEvent::LocalLocomotionActiveChanged(true))
        ));
        assert!(matches!(
            project_client_event(ClientViewEvent::LocalLocomotionActiveChanged(false)),
            Some(ClientHostEvent::LocalLocomotionActiveChanged(false))
        ));
    }
}
