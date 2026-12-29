use crate::client::camera::{
    ClientCameraClearanceRequest, ClientCameraIdentity, ClientCameraIntentRequest,
    ClientCameraStartRequest,
};
use crate::client::character_motion::SequencedCharacterMotionEvent;
use crate::client::movement_types::PlayerDriveIntent;
use crate::client::precise_jump_runtime::{
    PreciseJumpAimRequest, PreciseJumpCancelRequest, PreciseJumpCommitRequest, PreciseJumpProgress,
    PreciseJumpTransactionFeedback,
};
use crate::client::recall::RecallDestination;
use crate::client::selection_query::{EntitySelectionQueryRequest, EntitySelectionQueryResult};
use holtburger_common::properties::DamageType;
use holtburger_common::{CharacterOption, ConfirmationType, Guid};
use holtburger_protocol::errors::WeenieError;
use holtburger_protocol::messages::combat::{
    AttackConditions, AttackHeight, CombatMode, DamageLocation,
};
use holtburger_protocol::messages::inventory::types::EquipMask;
use holtburger_protocol::messages::{
    CharacterCreateRequestData, CharacterCreateResponseData, CharacterEntry, ChatChannel,
    ChatChannelId, ChatMessageTypeId, SetTurbineChatChannelsEventData, TurbineChatChannel,
    TurbineChatChannelId, TurbineChatDispatchType, TurbineChatType, TurbineChatTypeId,
};
use holtburger_world::FellowshipActivity;
use holtburger_world::SelfMovementKinematics;
use holtburger_world::book::BookData;
use holtburger_world::entity::{Entity, EntityNetworkMotion};
use holtburger_world::player::PlayerCharacterOptions;
use holtburger_world::state::FellowshipState;
use holtburger_world::stats::{Vital, VitalType};
use holtburger_world::vendor::VendorState;
use holtburger_world::{RuntimeBodyResetCause, RuntimeSpatialBodyView, SpatialBodyId};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::{DynamicEntityEvent, DynamicEntitySnapshot};

pub use holtburger_world::WorldEvent;

/// Caller intent for a spellbook cast; normal casting resolves spell semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum SpellCastAim {
    /// Selection captured at submission; self and naturally untargeted spells ignore it.
    Normal { selection: Option<Guid> },
    /// Deliberately cast without an external recipient; self-targeted spells still target the caster.
    Untargeted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum ChatChannelKind {
    Fellowship,
    /// Receive-only fellowship notification, distinct from ordinary party conversation.
    FellowshipBroadcast,
    Allegiance,
    /// Privileged legacy broadcast, distinct from the ordinary Turbine allegiance room.
    AllegianceBroadcast,
    Vassals,
    Patron,
    Monarch,
    CoVassals,
    General,
    Trade,
    Lfg,
    Roleplay,
    Society,
    /// Specific society identities remain observable even when ACE sends generic Society type.
    SocietyCelestialHand,
    SocietyEldrytchWeb,
    SocietyRadiantBlood,
    Olthoi,
    Unknown,
}

/// Sendable channel destinations; notifications and unknown receive IDs cannot be submitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum ChatChannelDestination {
    Fellowship,
    Allegiance,
    AllegianceBroadcast,
    Vassals,
    Patron,
    Monarch,
    CoVassals,
    General,
    Trade,
    Lfg,
    Roleplay,
    Society,
    Olthoi,
}

/// Authoritative speaker category derived from the protocol sender GUID when available.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum ChatSpeakerKind {
    Player,
    NonPlayer,
    Unknown,
}

/// Address carried by a tell intent; NPC identity must survive selection changes and replies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ChatTellTarget {
    /// Player names support long-distance communication through the Tell action.
    Player { name: String },
    /// NPC display name is retained for previews/logging; only the entity ID controls routing.
    Npc { guid: Guid, name: String },
}

/// Producer-resolved addressability; consumers never classify raw sender IDs or strip names.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ChatSpeakerAddress {
    Player(String),
    Npc(Guid),
    Unknown,
}

/// A chat speaker whose display name and known identity category travel together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSpeaker {
    /// Server-authored display name, including any suffix.
    name: String,
    /// The protocol sender's address, resolved once alongside the display name.
    address: ChatSpeakerAddress,
}

impl ChatSpeaker {
    pub fn from_guid(name: String, guid: Guid) -> Self {
        let address = if guid.is_player() {
            // ACE Player_Properties.cs:GetNameWithSuffix and.
            ChatSpeakerAddress::Player(name.trim_end_matches(['^', '&']).to_string())
        } else if guid.is_static_object() || guid.is_dynamic_object() {
            ChatSpeakerAddress::Npc(guid)
        } else {
            ChatSpeakerAddress::Unknown
        };
        Self { name, address }
    }

    pub fn unknown(name: String) -> Self {
        Self {
            name,
            address: ChatSpeakerAddress::Unknown,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn into_name_and_kind(self) -> (String, ChatSpeakerKind) {
        let kind = self.kind();
        (self.name, kind)
    }

    /// Presentation classification follows the already resolved address variant.
    pub fn kind(&self) -> ChatSpeakerKind {
        match self.address {
            ChatSpeakerAddress::Player(_) => ChatSpeakerKind::Player,
            ChatSpeakerAddress::Npc(_) => ChatSpeakerKind::NonPlayer,
            ChatSpeakerAddress::Unknown => ChatSpeakerKind::Unknown,
        }
    }

    /// Structured reply address when the server supplied an identifiable speaker.
    pub fn tell_target(&self) -> Option<ChatTellTarget> {
        match &self.address {
            ChatSpeakerAddress::Player(name) => Some(ChatTellTarget::Player { name: name.clone() }),
            ChatSpeakerAddress::Npc(guid) => Some(ChatTellTarget::Npc {
                guid: *guid,
                name: self.name.clone(),
            }),
            ChatSpeakerAddress::Unknown => None,
        }
    }
}

#[cfg(test)]
mod chat_speaker_tests {
    use super::*;

    #[test]
    fn speaker_kind_uses_authoritative_guid_ranges_without_guessing_unknown_ids() {
        assert_eq!(
            ChatSpeaker::from_guid("Player".to_string(), Guid(0x5000_0001)).kind(),
            ChatSpeakerKind::Player
        );
        assert_eq!(
            ChatSpeaker::from_guid("Drudge".to_string(), Guid(0x7000_0001)).kind(),
            ChatSpeakerKind::NonPlayer
        );
        assert_eq!(
            ChatSpeaker::from_guid("Merchant".to_string(), Guid(0x8000_0001)).kind(),
            ChatSpeakerKind::NonPlayer
        );
        assert_eq!(
            ChatSpeaker::from_guid("Unknown".to_string(), Guid::NULL).kind(),
            ChatSpeakerKind::Unknown
        );
        assert_eq!(
            ChatSpeaker::from_guid("Invalid".to_string(), Guid(1)).kind(),
            ChatSpeakerKind::Unknown
        );
        assert_eq!(
            ChatSpeaker::from_guid("Reserved".to_string(), Guid(0x5000_0000)).kind(),
            ChatSpeakerKind::Unknown
        );
    }

    #[test]
    fn reply_addresses_preserve_npc_identity_and_normalize_only_player_speech_suffixes() {
        for name in ["Player", "+Admin", "Olthoi^", "Olthoi&"] {
            let speaker = ChatSpeaker::from_guid(name.to_string(), Guid(0x5000_0001));
            assert_eq!(speaker.name(), name);
            assert_eq!(
                speaker.tell_target(),
                Some(ChatTellTarget::Player {
                    name: name.trim_end_matches(['^', '&']).to_string(),
                })
            );
        }
        let guid = Guid(0x8000_0001);
        let npc = ChatSpeaker::from_guid("Professor".to_string(), guid);
        assert_eq!(
            npc.tell_target(),
            Some(ChatTellTarget::Npc {
                guid,
                name: "Professor".to_string()
            })
        );
        assert_eq!(
            ChatSpeaker::unknown("Unknown".to_string()).tell_target(),
            None
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChatChannelSource {
    Legacy {
        channel: ChatChannelId,
    },
    Turbine {
        room_id: TurbineChatChannelId,
        chat_type: TurbineChatTypeId,
        dispatch_type: TurbineChatDispatchType,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChatChannelInfo {
    pub kind: ChatChannelKind,
    pub source: ChatChannelSource,
}

impl ChatChannelInfo {
    pub fn legacy(channel: ChatChannelId) -> Self {
        let kind = match channel {
            ChatChannelId::Known(ChatChannel::Fellow) => ChatChannelKind::Fellowship,
            ChatChannelId::Known(ChatChannel::FellowBroadcast) => {
                ChatChannelKind::FellowshipBroadcast
            }
            ChatChannelId::Known(ChatChannel::AllegianceBroadcast) => {
                ChatChannelKind::AllegianceBroadcast
            }
            ChatChannelId::Known(ChatChannel::Vassals) => ChatChannelKind::Vassals,
            ChatChannelId::Known(ChatChannel::Patron) => ChatChannelKind::Patron,
            ChatChannelId::Known(ChatChannel::Monarch) => ChatChannelKind::Monarch,
            ChatChannelId::Known(ChatChannel::CoVassals) => ChatChannelKind::CoVassals,
            _ => ChatChannelKind::Unknown,
        };

        Self {
            kind,
            source: ChatChannelSource::Legacy { channel },
        }
    }

    pub fn turbine(
        room_id: TurbineChatChannelId,
        chat_type: TurbineChatTypeId,
        dispatch_type: TurbineChatDispatchType,
    ) -> Self {
        Self {
            kind: chat_kind_from_turbine(chat_type, room_id),
            source: ChatChannelSource::Turbine {
                room_id,
                chat_type,
                dispatch_type,
            },
        }
    }
}

fn chat_kind_from_turbine(
    chat_type: TurbineChatTypeId,
    room_id: TurbineChatChannelId,
) -> ChatChannelKind {
    match chat_type.known() {
        Some(TurbineChatType::Allegiance) => ChatChannelKind::Allegiance,
        Some(TurbineChatType::General) => ChatChannelKind::General,
        Some(TurbineChatType::Trade) => ChatChannelKind::Trade,
        Some(TurbineChatType::Lfg) => ChatChannelKind::Lfg,
        Some(TurbineChatType::Roleplay) => ChatChannelKind::Roleplay,
        Some(TurbineChatType::SocietyCelHan) => ChatChannelKind::SocietyCelestialHand,
        Some(TurbineChatType::SocietyEldWeb) => ChatChannelKind::SocietyEldrytchWeb,
        Some(TurbineChatType::SocietyRadBlo) => ChatChannelKind::SocietyRadiantBlood,
        Some(TurbineChatType::Society) => society_kind_from_room(room_id),
        Some(TurbineChatType::Olthoi) => ChatChannelKind::Olthoi,
        Some(TurbineChatType::Undef) | None => match room_id.known() {
            Some(TurbineChatChannel::Allegiance) => ChatChannelKind::Allegiance,
            Some(TurbineChatChannel::General) => ChatChannelKind::General,
            Some(TurbineChatChannel::Trade) => ChatChannelKind::Trade,
            Some(TurbineChatChannel::Lfg) => ChatChannelKind::Lfg,
            Some(TurbineChatChannel::Roleplay) => ChatChannelKind::Roleplay,
            Some(TurbineChatChannel::Society)
            | Some(TurbineChatChannel::SocietyCelestialHand)
            | Some(TurbineChatChannel::SocietyEldrytchWeb)
            | Some(TurbineChatChannel::SocietyRadiantBlood) => society_kind_from_room(room_id),
            Some(TurbineChatChannel::Olthoi) => ChatChannelKind::Olthoi,
            None => ChatChannelKind::Unknown,
        },
    }
}

/// Generic Society packets still disclose the actual room in ACE's negotiated assignment.
fn society_kind_from_room(room_id: TurbineChatChannelId) -> ChatChannelKind {
    match room_id.known() {
        Some(TurbineChatChannel::SocietyCelestialHand) => ChatChannelKind::SocietyCelestialHand,
        Some(TurbineChatChannel::SocietyEldrytchWeb) => ChatChannelKind::SocietyEldrytchWeb,
        Some(TurbineChatChannel::SocietyRadiantBlood) => ChatChannelKind::SocietyRadiantBlood,
        _ => ChatChannelKind::Society,
    }
}

#[cfg(test)]
mod chat_channel_tests {
    use super::*;

    #[test]
    fn generic_society_uses_the_received_room_without_hiding_specific_types() {
        for (room, expected) in [
            (
                TurbineChatChannel::SocietyCelestialHand,
                ChatChannelKind::SocietyCelestialHand,
            ),
            (
                TurbineChatChannel::SocietyEldrytchWeb,
                ChatChannelKind::SocietyEldrytchWeb,
            ),
            (
                TurbineChatChannel::SocietyRadiantBlood,
                ChatChannelKind::SocietyRadiantBlood,
            ),
            (TurbineChatChannel::Society, ChatChannelKind::Society),
        ] {
            for chat_type in [TurbineChatType::Society, TurbineChatType::Undef] {
                let info = ChatChannelInfo::turbine(
                    room.into(),
                    chat_type.into(),
                    TurbineChatDispatchType::SendToRoomById,
                );
                assert_eq!(info.kind, expected);
            }
        }
        assert_eq!(
            chat_kind_from_turbine(
                TurbineChatType::SocietyEldWeb.into(),
                TurbineChatChannel::SocietyCelestialHand.into()
            ),
            ChatChannelKind::SocietyEldrytchWeb
        );
        assert_eq!(
            chat_kind_from_turbine(
                TurbineChatType::Society.into(),
                TurbineChatChannelId::from_raw(0xCAFE)
            ),
            ChatChannelKind::Society
        );
    }

    #[test]
    fn broadcasts_and_unknown_channel_namespaces_remain_distinct() {
        assert_eq!(
            ChatChannelInfo::legacy(ChatChannel::FellowBroadcast.into()).kind,
            ChatChannelKind::FellowshipBroadcast
        );
        assert_eq!(
            ChatChannelInfo::legacy(ChatChannel::AllegianceBroadcast.into()).kind,
            ChatChannelKind::AllegianceBroadcast
        );
        let legacy = ChatChannelInfo::legacy(ChatChannelId::from_raw(0xCAFE));
        assert_eq!(legacy.kind, ChatChannelKind::Unknown);
        assert_eq!(
            legacy.source,
            ChatChannelSource::Legacy {
                channel: ChatChannelId::from_raw(0xCAFE)
            }
        );
        let turbine = ChatChannelInfo::turbine(
            TurbineChatChannelId::from_raw(0xCAFE),
            TurbineChatTypeId::from_raw(0xBEEF),
            TurbineChatDispatchType::SendToRoomById,
        );
        assert_eq!(turbine.kind, ChatChannelKind::Unknown);
        assert_eq!(
            turbine.source,
            ChatChannelSource::Turbine {
                room_id: TurbineChatChannelId::from_raw(0xCAFE),
                chat_type: TurbineChatTypeId::from_raw(0xBEEF),
                dispatch_type: TurbineChatDispatchType::SendToRoomById
            }
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetSlot {
    /// Select the main/off hand or left/right jewelry side using current equipment facts.
    PreferredSide {
        /// Prefer off hand when valid, or force right-side jewelry; false uses normal selection.
        alternate: bool,
    },
    EquipMask(EquipMask),
}

impl Default for TargetSlot {
    fn default() -> Self {
        Self::EquipMask(EquipMask::NONE)
    }
}

#[derive(Debug, PartialEq, Clone, Copy, Eq)]
pub enum ActionResultSource {
    Wire,
    State,
    Client,
}

#[derive(Debug, PartialEq, Clone, Eq)]
pub enum ActionResultReason {
    Weenie(WeenieError, Option<String>),
    InventoryServerSaveFailed {
        item_guid: Guid,
        error: WeenieError,
    },
    /// Lossless interpretation of the server character error.
    Character(crate::client::CharacterErrorCode),
    /// Matched lock rejection after direct-use completion; broadcast evidence is best effort.
    Locked {
        /// Completed guarded direct-use identity; admission has already been released.
        sequence: u32,
        /// Captured direct-use identity, never inferred from current selection.
        target: Guid,
        /// Captured label used by shared feedback formatting.
        name: String,
    },
    /// Background container-close confirmation timed out; access remains closed locally.
    ContainerCloseUnconfirmed,
    General(String),
    Transport(String),
    /// Equipment requests affected by a local or attributed server refusal.
    EquipmentSet {
        /// Original item/target pairs consumed by frontend slot-specific feedback.
        bindings: Vec<crate::client::equipment_set::EquipmentBinding>,
        /// Shared explanation; saved names and slot labels remain frontend-owned.
        message: String,
    },
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum ClientState {
    Connected,
    CharacterSelection,
    EnteringWorld,
    InWorld,
    /// Character logout is awaiting the server acknowledgement and refreshed roster.
    LoggingOut,
    Disconnected,
}

/// The small lifecycle vocabulary a client shell can render and reconstruct.
///
/// The broad [`ClientState`] remains the authority-facing API used by the TUI. This value is the
/// deliberate, lossless-enough phase projection used by other shells. Exact local-player identity
/// is an independent session fact because it is established later by the server's `PlayerCreate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientLifecycleState {
    Connecting,
    Authenticating,
    CharacterSelection {
        /// Entry refusal retained until a new entry request or character retirement.
        rejection: Option<crate::client::ConnectionFailure>,
        /// Advertised server capacity; pending deletion entries still occupy roster slots.
        max_slots: u32,
        characters: Vec<ClientCharacterSummary>,
    },
    EnteringWorld {
        character_guid: Guid,
    },
    /// The authority has accepted an initial entry or teleport and is hydrating the destination
    /// behind the 3D application's portal-space presentation. Controls remain withdrawn until
    /// the core activation conjunction sends ACE's `LoginComplete` action.
    PortalSpace {
        /// One generation shared by world, collision, presentation, and handoff currentness.
        world_generation: u64,
        /// Why this replacement destination superseded the previous active scene.
        cause: ClientWorldActivationCause,
    },
    InWorld,
    /// The login connection remains alive while the character leaves the world.
    LoggingOut,
    Exiting {
        /// Terminal explanation and ownership captured before teardown.
        outcome: crate::client::ClientExitOutcome,
    },
}

/// Replacement activation causes proven by the protocol/retail trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum ClientWorldActivationCause {
    InitialEntry,
    Teleport,
}

/// Existing-character identity needed by the first-cut selection screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ClientCharacterSummary {
    /// Server-assigned character identity used for world entry.
    pub guid: Guid,
    /// Server-provided character name.
    pub name: String,
    /// Stable ordinal in the server-provided character list.
    pub slot: u32,
    /// Server deletion timestamp; zero denotes an active character.
    pub delete_time: u32,
}

/// Terminal cause retained for diagnostics and client lifecycle presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientExitCause {
    ExplicitDisconnect,
    ServerDisconnect,
    StartupFailure,
    RuntimeFailure,
    HostShutdown,
}

/// Non-portal presentation edge that invalidates interpolation and camera history.
///
/// Portal replacement is represented by [`ClientLifecycleState::PortalSpace`] and never crosses
/// this event surface. Keeping only the two in-place producers here makes the host contract honest:
/// a consumer may discard presentation history without mistaking it for a destination activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientPresentationDiscontinuityKind {
    ForcedReposition,
    Reset,
}

/// One atomic, core-owned replacement level for client shells.
///
/// Runtime bodies stay in the core value for the existing TUI and authority tests. Desktop
/// adapters deliberately project only local-player identity, the focused dynamic snapshot,
/// lifecycle, time, and generation rather than putting the broad body representation on their wire.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientApplicationSnapshot {
    /// Active barber opening and local Apply consequences, recovered atomically after event loss.
    pub barber: crate::client::barber::BarberSnapshot,
    /// Retained character-management progress/result, recoverable after event loss.
    pub character_management: CharacterManagementState,
    /// Latest complete capture for this character lifetime; partial updates retain it.
    pub player_visual_capture: Option<crate::client::player_visual::PlayerVisualCapture>,
    /// Retained fellowship facts, including vital detail for independent consumers.
    pub fellowship: Option<FellowshipState>,
    /// Retained friend facts; absent until initial delivery or after retirement.
    pub friends: Option<holtburger_world::state::friends::FriendsState>,
    /// Resolved contract journal, with durations aged at snapshot production.
    pub contracts: Option<holtburger_world::state::contracts::ContractsSnapshot>,
    /// Retained replacement-only ignore database.
    pub squelch: Option<holtburger_world::state::squelch::SquelchState>,
    /// Retained partial allegiance facts and outstanding read progress.
    pub allegiance: crate::client::allegiance::AllegianceSnapshot,
    /// Retained housing and pending query state for replacement recovery.
    pub housing: crate::client::housing::HousingSnapshot,
    /// Current character may request map teleport; includes in-world lifecycle admission.
    pub can_teleport_from_map: bool,
    /// Recall choices filtered only by disclosed permanent prerequisites.
    pub recall_destinations: Vec<RecallDestination>,
    /// Latest transport rates and live health; absent before the first interval.
    pub connection: Option<crate::client::connection::ConnectionSample>,
    /// Complete P2P negotiation level recovered with its semantic item records.
    pub trade: crate::client::trade::TradeSnapshot,
    /// Retained vendor catalog and terms, recovered atomically without implying UI open state.
    pub vendor: Option<VendorState>,
    /// None until initial description; an empty collection is a complete empty spellbook.
    pub known_spells: Option<Vec<u32>>,
    /// Shared resolved effects, absent until player description.
    pub enchantments: Option<holtburger_world::enchantments::ResolvedEnchantments>,
    /// None until PlayerDescription establishes the active character's complete option masks.
    pub character_options: Option<PlayerCharacterOptions>,
    /// Server-confirmed stance, undefined before the local player is established.
    pub combat_mode: CombatMode,
    /// Both server mode and accepted motion stance permit a social command.
    pub social_motion_ready: bool,
    /// Shared desired attack and server-repeat lifecycle.
    pub combat: ClientCombatStatus,
    /// Resolved non-self recipient of the pending spell cast, absent for self/untargeted casts.
    pub spell_cast_target: Option<Guid>,
    /// Complete shell-facing lifecycle level.
    pub lifecycle: ClientLifecycleState,
    /// Accepted local-player debug override; never changes server physics flags.
    pub entity_collision_disabled: bool,
    /// Whether manual, locally steered, server-directed, or targeted-jump locomotion is active.
    pub local_locomotion_active: bool,
    /// Exact local-player identity established by the server's `PlayerCreate` message.
    pub local_player_guid: Option<Guid>,
    /// Synchronized server time, absent before the first time-sync event.
    pub server_time: Option<f64>,
    /// Monotonic presentation generation invalidating pre-discontinuity history.
    pub world_generation: u64,
    /// Latest server-provided world name, absent before the server-name message arrives.
    pub world_name: Option<String>,
    /// Login account identity, updated to the exact server spelling when the roster arrives.
    pub account_name: String,
    /// Current local-player display name, absent before its authoritative entity exists.
    pub player_name: Option<String>,
    /// Complete current/max local-player vitals used by client HUDs.
    pub vitals: HashMap<VitalType, Vital>,
    /// Complete progression facts, absent before this character's description.
    pub character_sheet: Option<Box<crate::client::ClientCharacterSheet>>,
    /// Current renderer-consumed jump timing, absent until authoritative capability is complete.
    pub character_motion: Option<ClientCharacterMotionCapabilities>,
    /// Pending server interaction; recoverable independently of world presentation.
    pub active_confirmation: Option<ActiveCharacterConfirmation>,
    /// Complete focused dynamic-entity replacement level.
    pub dynamic: DynamicEntitySnapshot,
    /// Complete retained entity/storage facts for non-rendering consumers.
    pub entities: crate::client::entity_facts::ClientEntitySnapshot,
    /// Broad runtime-body replacement retained for authority-facing clients such as the TUI.
    pub runtime_bodies: Arc<[RuntimeSpatialBodyView]>,
}

mod attack_height_kebab {
    use holtburger_protocol::messages::combat::AttackHeight;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "kebab-case")]
    enum KebabAttackHeight {
        Low,
        Medium,
        High,
    }

    pub fn serialize<S: Serializer>(
        height: &AttackHeight,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match height {
            AttackHeight::Low => KebabAttackHeight::Low,
            AttackHeight::Medium => KebabAttackHeight::Medium,
            AttackHeight::High => KebabAttackHeight::High,
        }
        .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<AttackHeight, D::Error> {
        match KebabAttackHeight::deserialize(deserializer)? {
            KebabAttackHeight::Low => Ok(AttackHeight::Low),
            KebabAttackHeight::Medium => Ok(AttackHeight::Medium),
            KebabAttackHeight::High => Ok(AttackHeight::High),
        }
    }
}

/// Parameters ACE applies to one targeted attack sequence.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ClientAttackProfile {
    Melee {
        /// Requested vertical strike band.
        #[serde(with = "attack_height_kebab")]
        height: AttackHeight,
        /// Requested melee charge in the inclusive zero-to-one range.
        power: f32,
    },
    Missile {
        /// Requested vertical strike band.
        #[serde(with = "attack_height_kebab")]
        height: AttackHeight,
        /// Requested missile accuracy in the inclusive zero-to-one range.
        accuracy: f32,
    },
}

impl ClientAttackProfile {
    /// Combat stance required by this attack family.
    pub const fn combat_mode(self) -> CombatMode {
        match self {
            Self::Melee { .. } => CombatMode::Melee,
            Self::Missile { .. } => CombatMode::Missile,
        }
    }

    /// Validates that control values are finite before normalizing into the legal zero-to-one range.
    pub fn validated(self) -> Result<Self, &'static str> {
        match self {
            Self::Melee { power, .. } if !power.is_finite() => Err("melee power must be finite"),
            Self::Missile { accuracy, .. } if !accuracy.is_finite() => {
                Err("missile accuracy must be finite")
            }
            _ => Ok(self.normalized()),
        }
    }

    /// Normalizes UI input before it reaches protocol messages or timing decisions.
    pub fn normalized(self) -> Self {
        match self {
            Self::Melee { height, power } => Self::Melee {
                height,
                power: power.clamp(0.0, 1.0),
            },
            Self::Missile { height, accuracy } => Self::Missile {
                height,
                accuracy: accuracy.clamp(0.0, 1.0),
            },
        }
    }

    /// Retail's initial request-producing fill scales with the selected control value.
    pub fn initial_charge_fraction(self) -> f32 {
        match self.normalized() {
            Self::Melee { power, .. } => power,
            Self::Missile { accuracy, .. } => accuracy,
        }
    }
}

/// One explicit, frontend-owned target preference retained across recoverable interruptions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCombatEngagement {
    pub target: Guid,
    pub profile: ClientAttackProfile,
}

/// Coarse lifecycle exposed to presentation without leaking reducer bookkeeping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum ClientCombatControlState {
    Idle,
    Charging,
    WaitingForReadiness,
    Active,
    Retiring,
}

/// Event-aligned estimate for a server-owned repeat refill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientCombatRefillEstimate {
    pub started_at: Instant,
    pub duration: Duration,
}

/// Atomic projection of desired combat and the control state that owns wire requests.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClientCombatStatus {
    /// Highest processed begin/stop sequence; superseded requests cannot change intent. Zero is initial.
    pub processed_intent_sequence: u64,
    pub desired: Option<ClientCombatEngagement>,
    pub state: ClientCombatControlState,
    pub refill: Option<ClientCombatRefillEstimate>,
}

impl Default for ClientCombatStatus {
    fn default() -> Self {
        Self {
            processed_intent_sequence: 0,
            desired: None,
            state: ClientCombatControlState::Idle,
            refill: None,
        }
    }
}

/// Renderer-consumed timing facts derived from authoritative character motion state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientCharacterMotionCapabilities {
    /// Current retail full-charge duration; stance changes may replace it during a charge.
    pub full_charge_duration: Duration,
}

/// One ordered character-motion lifecycle outcome projected to the current input owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCharacterMotionFeedback {
    /// Originating renderer sequence, used to ignore feedback for an older optimistic gesture.
    pub sequence: crate::client::character_motion::CharacterMotionSequence,
    /// Authority outcome without exposing the gameplay facts used to reach it.
    pub outcome: ClientCharacterMotionOutcome,
}

/// Renderer-reconstructible character-motion lifecycle outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ClientCharacterMotionOutcome {
    ChargeAccepted,
    ChargeContinues,
    JumpCommitted,
    Reset,
    Rejected {
        reason: ClientCharacterMotionRejection,
    },
}

/// Stable renderer-facing reasons why a jump edge could not proceed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientCharacterMotionRejection {
    ChargeNotActive,
    Airborne,
    Unsupported,
    Overburdened,
    CapabilityUnavailable,
    BodyUnavailable,
    CollisionUnavailable,
    LaunchRejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CharacterManagementOperation {
    Create,
    Delete,
    Restore,
}

/// One uncorrelatable server operation at a time, plus its latest recoverable result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum CharacterManagementState {
    /// No management operation has been submitted in this session.
    Idle,
    /// The exact submitted name is retained until creation is confirmed or rejected.
    Creating {
        /// Submitted name, also used to distinguish a repeated known creation identity.
        name: String,
    },
    /// Deletion awaits its acknowledgment; a subsequent roster supplies deletion metadata.
    Deleting,
    /// Restoration awaits its character response.
    Restoring {
        /// Expected restored identity; a repeated response for another character is stale.
        guid: Guid,
    },
    /// Server-confirmed creation; retained until the next operation.
    Created {
        /// Server-confirmed roster identity.
        guid: Guid,
        /// Server-confirmed display name.
        name: String,
    },
    /// A proven rejection or local send failure permits a deliberate retry.
    Rejected {
        /// Operation whose proven failure permits another submission.
        operation: CharacterManagementOperation,
        /// Human-readable shared failure explanation.
        message: String,
    },
    /// The operation may have succeeded; a fresh session must establish the resulting roster.
    Uncertain {
        /// Explanation of the missing confirmation or identity.
        message: String,
    },
}

impl CharacterManagementState {
    /// Pending operations cannot overlap because the wire has no request identifier.
    pub fn pending_operation(&self) -> Option<CharacterManagementOperation> {
        match self {
            Self::Creating { .. } => Some(CharacterManagementOperation::Create),
            Self::Deleting => Some(CharacterManagementOperation::Delete),
            Self::Restoring { .. } => Some(CharacterManagementOperation::Restore),
            _ => None,
        }
    }

    /// An uncertain result also blocks entry/retry until the session is replaced.
    pub fn blocks_submission(&self) -> bool {
        self.pending_operation().is_some() || matches!(self, Self::Uncertain { .. })
    }
}

/// Best-effort identity correlation for name-only outgoing server feedback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CombatOutcomeAttribution {
    /// Exactly one distinct target in relevant successful attack/cast history matches the name.
    Attributed { target: Guid },
    /// Feedback is confirmed, but relevant history has no unique matching target.
    Unplaced,
}

/// Producer-stamped context travels with outgoing outcomes; consumers never rederive it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CombatOutcomeContext {
    /// World generation in which core received this outcome.
    pub world_generation: u64,
    /// Best-effort correlation computed by the combat attribution owner.
    pub attribution: CombatOutcomeAttribution,
}

/// Confirmed outgoing health damage or explicit resistance interpreted from server text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerTextCombatOutcomeKind {
    /// Server-reported amount; only a leading critical token establishes critical styling.
    Damage { amount: u32, critical_hit: bool },
    /// Explicit outgoing spell resistance, independent of whether it dealt damage.
    Resisted,
}

/// Host-consumed semantic companion to the unchanged server chat message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerTextCombatOutcome {
    /// Confirmed outgoing damage or resistance against another target.
    Outgoing {
        /// Attribution and generation computed once at network receipt.
        context: CombatOutcomeContext,
        /// Confirmed cosmetic facts, independent of attribution availability.
        kind: ServerTextCombatOutcomeKind,
    },
    /// Confirmed incoming spell resisted by the local player.
    SelfSpellResisted {
        /// World generation in which core received this outcome.
        world_generation: u64,
    },
}

/// Resolved semantic outcome of a server `AttackDone` wire event.
///
/// ACE unconditionally sends `WeenieError::ActionCancelled` on every attack-sequence termination
/// (including normal target kills and explicit stops) to reset the retail attack power bar.
/// Core classifies that wire signal once against engagement state and any preceding `WeenieError`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttackDoneOutcome {
    /// Normal attack cycle completed; server auto-repeat continues (`WeenieError::None`).
    RepeatReady,
    /// Attack sequence ended cleanly (explicit stop/retire, target died/unavailable, or idle).
    SequenceEnded,
    /// Recoverable interruption while still desiring an available target; retry scheduled.
    Interrupted { error: WeenieError },
    /// Terminal rejection or retry budget exhausted; engagement returned to `Idle`.
    Failed { error: WeenieError },
}

#[derive(Debug, Clone, PartialEq)]
pub enum CombatFeedback {
    AttackDone {
        outcome: AttackDoneOutcome,
    },
    AttackCommenced,
    AttackerNotification {
        /// Correlation and lifecycle identity for this outgoing outcome.
        context: CombatOutcomeContext,
        defender_name: String,
        damage_type: DamageType,
        health_percent: f64,
        damage: u32,
        critical_hit: bool,
        attack_conditions: AttackConditions,
    },
    DefenderNotification {
        attacker_name: String,
        damage_type: DamageType,
        health_percent: f64,
        damage: u32,
        damage_location: DamageLocation,
        critical_hit: bool,
        attack_conditions: AttackConditions,
    },
    EvasionAttackerNotification {
        /// Correlation and lifecycle identity for this outgoing outcome.
        context: CombatOutcomeContext,
        defender_name: String,
    },
    EvasionDefenderNotification {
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
}

/// One pending server request and the receipt that authorizes answering this occurrence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveCharacterConfirmation {
    /// Process-unique receipt, independent of reusable server type/context pairs.
    pub request_id: u64,
    /// Wire confirmation family required by the response.
    pub confirmation_type: ConfirmationType,
    /// Server-issued context echoed unchanged in the response.
    pub context: u32,
    /// Server-authored question presented to the player.
    pub text: String,
}

impl ActiveCharacterConfirmation {
    /// Receipts survive world resets and cannot collide across runtimes in this process.
    pub(in crate::client) fn received(
        confirmation_type: ConfirmationType,
        context: u32,
        text: String,
    ) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_RECEIPT: AtomicU64 = AtomicU64::new(1);
        let request_id = NEXT_RECEIPT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .expect("confirmation receipt space exhausted");
        Self {
            request_id,
            confirmation_type,
            context,
            text,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum BusyOperationKind {
    Use,
    UseWithTarget,
    SpellCast,
    Buy,
    Sell,
    /// Purchase reconciled from item consumption and matching ownership.
    HousingPurchase,
    /// Maintenance reconciled from item consumption and matching credited progress.
    HousingMaintenance,
    /// Serialized implicit-home administration; abandonment also removes the deed.
    HousingManagement,
    /// Server-channeled recall confirmed by recall broadcast and completed on `PlayerTeleport`.
    Recall,
}

impl BusyOperationKind {
    /// Kebab-case wire/diagnostic label matching this busy operation kind.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Use => "use",
            Self::UseWithTarget => "use-with-target",
            Self::SpellCast => "spell-cast",
            Self::Buy => "buy",
            Self::Sell => "sell",
            Self::HousingPurchase => "housing-purchase",
            Self::HousingMaintenance => "housing-maintenance",
            Self::HousingManagement => "housing-management",
            Self::Recall => "recall",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BusyOperationResult {
    /// Explicit refusal or incomplete vendor receipt, including reasonless wire failures.
    Failed {
        message: String,
    },
    Completed {
        error: WeenieError,
        parameter: Option<String>,
    },
    TimedOut,
}

/// Server effect sound bound to both the source incarnation and world lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientDynamicSoundCue {
    /// Emitting object's authoritative identity.
    pub guid: Guid,
    /// Instance sequence resolved when the source is admitted.
    pub generation: u64,
    /// World discontinuity generation; old-world sounds are never replayed in the next world.
    pub world_generation: u64,
    /// Key in the emitting object's sound table, not an audio asset DID.
    pub sound_id: u32,
    /// Explicit gain supplied by the packet, replacing the table candidate's authored gain.
    pub volume: f32,
}

/// How a transient dynamic script cue identifies its `0x33` PhysicsScript root.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientDynamicScriptInvocation {
    /// Raw retail `PlayScript` cue resolved through the entity's effective table by each domain.
    TableCue { cue: u32, intensity: f32 },
    /// Direct `0x33` PhysicsScript DataID (`PlayScriptId`), played without table resolution.
    DirectScript { script_id: u32 },
}

/// One transient script invocation bound to the exact entity generation that received it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientDynamicScriptCue {
    pub guid: Guid,
    pub generation: u64,
    pub invocation: ClientDynamicScriptInvocation,
}

/// Maximum incoming unknown custom-opcode payload size forwarded to observers (64 KiB).
pub const MAX_CUSTOM_OPCODE_INCOMING_BYTES: usize = 64 * 1024;
/// Maximum outgoing unknown custom-opcode payload size accepted for transmission (16 KiB).
pub const MAX_CUSTOM_OPCODE_OUTGOING_BYTES: usize = 16 * 1024;

/// Wire envelope carrying an incoming unknown / custom-server opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum IncomingCustomOpcodeKind {
    /// Top-level `GameMessage::Unknown(opcode, payload)`.
    Message,
    /// Ordered `0xF7B0` `GameEvent::Unknown(opcode, payload)`.
    GameEvent,
}

/// Wire envelope carrying an outgoing unknown / custom-server opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum OutgoingCustomOpcodeKind {
    /// Top-level `GameMessage::Unknown(opcode, payload)`.
    Message,
    /// Ordered `0xF7B1` `GameAction::Unknown(opcode, payload)`.
    GameAction,
}

impl OutgoingCustomOpcodeKind {
    /// Validates that an outgoing custom opcode is outside retail protocol tables and within the
    /// maximum payload size cap.
    pub fn validate(self, opcode: u32, payload_len: usize) -> Result<(), String> {
        match self {
            Self::Message => {
                if holtburger_protocol::opcodes::GameOpcode::from_repr(opcode).is_some() {
                    return Err(format!(
                        "opcode 0x{opcode:08X} is a known GameOpcode and cannot be sent via custom opcode passthrough"
                    ));
                }
            }
            Self::GameAction => {
                if holtburger_protocol::opcodes::GameActionOpcode::from_repr(opcode).is_some() {
                    return Err(format!(
                        "opcode 0x{opcode:08X} is a known GameActionOpcode and cannot be sent via custom opcode passthrough"
                    ));
                }
            }
        }
        if payload_len > MAX_CUSTOM_OPCODE_OUTGOING_BYTES {
            return Err(format!(
                "custom opcode payload exceeds maximum size of {MAX_CUSTOM_OPCODE_OUTGOING_BYTES} bytes"
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub enum ClientViewEvent {
    /// Incoming non-retail / unmodeled server opcode payload (`GameMessage::Unknown` or
    /// `GameEvent::Unknown`); known retail opcodes are never emitted on this variant.
    CustomOpcode {
        kind: IncomingCustomOpcodeKind,
        opcode: u32,
        payload: Vec<u8>,
    },
    /// Confirmed container-consolidation progress and terminal outcome.
    AutoMergeFinished(crate::client::container_auto_merge::AutoMergeResult),
    /// Target-local server lock evidence, independent of request completion and scene admission.
    LockFeedback(crate::client::lock_feedback::LockFeedback),
    /// Complete cold barber interaction and committed local particle state.
    BarberUpdated(crate::client::barber::BarberSnapshot),
    /// Resolved candidate for the exact frontend draft revision.
    BarberPreview(crate::client::barber::BarberPreviewResult),
    /// Requested historical locations, never a claim about remaining corpses.
    DeathLocations(crate::client::corpse::DeathLocationResult),
    /// Replacement housing facts; this event never requests opening a window.
    HousingUpdated(crate::client::housing::HousingSnapshot),
    /// Full accepted crystal receipt; the frontend owns whether to open its HUD.
    HousingCrystalReceived(crate::client::housing::HousingCrystalView),
    /// Complete current character facts after a relevant authoritative mutation.
    CharacterSheetUpdated(Option<Box<crate::client::ClientCharacterSheet>>),
    /// Batched read-only advancement quotes for one frontend request.
    ProgressionEvaluated {
        request_id: u32,
        evaluations: Vec<crate::client::progression::ClientProgressionEvaluation>,
    },
    /// A local advancement send or rejection; never a server purchase receipt.
    ProgressionFeedback(crate::client::progression::ClientProgressionFeedback),
    /// Character input invalidation for independent spell inspectors.
    SpellInspectionContext(crate::client::spell_inspection::SpellInspectionContext),
    /// Correlated read-only spell inspection result.
    SpellInspectionResult(crate::client::spell_inspection::SpellInspectionResult),
    /// Read-only salvage evaluation for the originating draft.
    SalvagePreview(crate::client::salvage::SalvagePreviewResult),
    /// Correlated local dispatch result, distinct from server processing.
    SalvageSubmitted(crate::client::salvage::SalvageSubmitResult),
    /// Correlated guarded-use evaluation or dispatch result.
    ItemUseResult(crate::client::item_use::ItemUseResult),
    /// Terminal receipt for a guarded individual use.
    ItemUseFinished(crate::client::item_use::ItemUseFinished),
    /// Read-only considered-target compatibility result.
    ItemUseTargetResult(crate::client::item_use::ItemUseTargetResult),
    /// Shared inventory interpretation for one frontend drag target.
    InventoryPreview(crate::client::inventory_plan::InventoryPreviewResult),
    /// Acknowledges the accepted local-player entity response policy.
    EntityCollisionDisabled(bool),
    /// Complete application-level replacement state for a shell remount or receiver recovery.
    ApplicationSnapshot(Box<ClientApplicationSnapshot>),
    /// Accepted semantic record changes, independent of renderer residency.
    EntityFactsChanged(crate::client::entity_facts::ClientEntityDelta),
    /// Complete normalized player visual or character retirement, recoverable in snapshots.
    PlayerVisualCaptureChanged(Option<crate::client::player_visual::PlayerVisualCapture>),
    /// Source-neutral lifecycle projection emitted whenever the authoritative client state changes.
    LifecycleChanged(ClientLifecycleState),
    /// Character permission or lifecycle changed map-teleport admission.
    MapTeleportCapabilityChanged(bool),
    /// Replacement list of recall choices after character facts or lifecycle change.
    RecallDestinationsChanged(Vec<RecallDestination>),
    /// Ordered jump gesture result used only to reconcile optimistic client presentation.
    CharacterMotionFeedback(ClientCharacterMotionFeedback),
    /// Latest correlated precise-jump hover evaluation; older pointer samples are replaceable.
    PreciseJumpEvaluation(PreciseJumpProgress),
    /// Ordered result of an explicit precise-jump commit or cancellation request.
    PreciseJumpTransactionFeedback(PreciseJumpTransactionFeedback),
    /// Correlated broad-phase response for one renderer selection action.
    EntitySelectionQueryResult(EntitySelectionQueryResult),
    /// Replacement timing capability emitted when authoritative stance/completeness changes.
    CharacterMotionCapabilitiesUpdated {
        capabilities: Option<ClientCharacterMotionCapabilities>,
    },
    /// First exact local-player identity established by the server for this world session.
    LocalPlayerEstablished {
        player_guid: Guid,
    },
    StatusUpdate {
        state: ClientState,
    },
    PlayerVitalsUpdated {
        vitals: HashMap<VitalType, Vital>,
    },
    PlayerSpellsUpdated {
        spell_ids: Vec<u32>,
    },
    PlayerOptionsUpdated {
        options: PlayerCharacterOptions,
    },
    PlayerEnchantmentsUpdated {
        resolved: holtburger_world::enchantments::ResolvedEnchantments,
    },
    ActiveCharacterConfirmationUpdated {
        confirmation: Option<ActiveCharacterConfirmation>,
    },
    /// Replacement level derived from the current spell operation, cleared on every terminal path.
    SpellCastTargetUpdated {
        /// Resolved non-self recipient; never inferred from current selection.
        target: Option<Guid>,
    },
    BusyStateUpdated {
        busy: Option<BusyOperationKind>,
    },
    BusyOperationFinished {
        operation: BusyOperationKind,
        result: BusyOperationResult,
    },
    ActionResult {
        source: ActionResultSource,
        reason: ActionResultReason,
    },
    EntitySpawned {
        entity: Box<Entity>,
    },
    EntityReplaced {
        entity: Box<Entity>,
    },
    /// Observed summon end edge, independent of description residency or snapshot recovery.
    SummonEnded {
        /// Identity of the ended summon.
        guid: Guid,
        /// Exact server incarnation that ended.
        instance_sequence: u16,
        /// Owner retained before entity eviction.
        owner: Guid,
        /// Observed end trigger, not a guessed timer expiration.
        cause: holtburger_world::summon::SummonEndCause,
    },
    EntityHealthUpdated {
        guid: Guid,
        world_generation: u64,
        instance_sequence: u16,
        health_fraction: f32,
        observed_at: crate::DynamicEntityHostTime,
    },
    /// Proven sticky-targeted hostile attack action or offensive player combat action.
    EntityCombatObserved {
        guid: Guid,
        world_generation: u64,
        instance_sequence: u16,
        observed_at: crate::DynamicEntityHostTime,
    },
    /// Terminal notice that a client `FactsOnly` appraisal demand settled (ready, rejected, missing, or expired).
    AppraisalFactsSettled {
        guid: Guid,
    },
    /// Full book receipt; a frontend may open its reader.
    EntityBookOpened {
        /// Book object that supplied the full response.
        guid: Guid,
        /// Name captured when world accepted the response.
        name: String,
        /// Full page state for this opening.
        book: Box<BookData>,
    },
    /// Subsequent page text merged into an existing book.
    EntityBookUpdated {
        guid: Guid,
        book: Box<BookData>,
    },
    EntityIdentified {
        entity: Box<Entity>,
    },
    /// Cold appraisal result; intentionally absent from reconstructible client snapshots.
    ObjectInspectionResult(holtburger_world::inspection::ObjectInspectionResult),
    /// Creature visual identity captured independently from appraisal presentation.
    ObjectPreviewResult(crate::client::object_preview::ObjectPreviewResult),
    EntityPropertiesUpdated {
        guid: Guid,
        updates: Vec<holtburger_common::properties::PropertyUpdate>,
    },
    EntityMoved {
        guid: Guid,
        pos: holtburger_common::position::WorldPosition,
    },
    EntityKinematicsUpdated {
        guid: Guid,
        velocity: holtburger_common::math::Vector3,
        omega: holtburger_common::math::Vector3,
    },
    EntityMotionUpdated {
        guid: Guid,
        motion: EntityNetworkMotion,
    },
    RuntimeBodySnapshot {
        bodies: Arc<[RuntimeSpatialBodyView]>,
    },
    RuntimeBodyUpserted {
        body: Box<RuntimeSpatialBodyView>,
    },
    /// Complete runtime-body levels committed by one fixed tick, in stable body order.
    RuntimeBodiesAdvanced {
        bodies: Arc<[RuntimeSpatialBodyView]>,
    },
    RuntimeBodyRemoved {
        body_id: SpatialBodyId,
    },
    RuntimeBodiesReset {
        cause: RuntimeBodyResetCause,
    },
    /// Focused reconstructible entity presentation feed carried inside the broader client surface.
    DynamicEntity(DynamicEntityEvent),
    /// Transient presentation input; intentionally absent from replacement snapshots.
    DynamicScriptCue(ClientDynamicScriptCue),
    /// Transient positional sound; never replayed from application snapshots.
    DynamicSoundCue(ClientDynamicSoundCue),
    /// Cached local feedback for a successfully submitted Use, not its server outcome.
    EntityUseFeedback(holtburger_world::interaction::EntityUseFeedback),
    /// Settled camera placement published during world activation, outside ordinary physics ticks.
    Camera(crate::client::ClientCameraTick),
    /// One physics interval, published atomically for coherent character/camera playback.
    PresentationTick {
        /// Entity paths and levels accepted in this physics interval.
        dynamic: Option<crate::DynamicEntityTickBatch>,
        /// Camera path solved against that same interval, when registered and ready.
        camera: Option<crate::ClientCameraTick>,
    },
    /// Receipt for a newly registered client camera generation.
    CameraStarted(crate::client::ClientCameraStartReceipt),
    PresentationDiscontinuity {
        world_generation: u64,
        kind: ClientPresentationDiscontinuityKind,
    },
    PlayerGroundedUpdated {
        grounded: bool,
    },
    SelfMovementKinematicsUpdated {
        kinematics: Option<SelfMovementKinematics>,
    },
    /// Server motion admission displaced local movement; compatible gestures do not emit this.
    LocalMovementDisplaced,
    ForcedReposition {
        guid: Guid,
        pos: holtburger_common::position::WorldPosition,
        sequence: u16,
    },
    TeleportStarted {
        sequence: u16,
    },
    EntityDespawned {
        guid: Guid,
    },
    ServerTimeUpdated {
        time: f64,
    },
    /// Readiness shared by social command admission and frontend stance automation.
    SocialMotionReadyUpdated {
        /// Both gameplay mode and accepted motion stance permit social commands.
        ready: bool,
    },
    /// Result of a correlated local emote, scoped to its submitting world generation.
    LocalMotionFeedback {
        /// Original caller identity, independent of wire sequence stamps.
        request_id: u32,
        /// Placement lifetime that accepted the request.
        world_generation: u64,
        /// Result supplied by command admission or the playback owner.
        outcome: holtburger_world::motion::LocalMotionOutcome,
    },
    CombatModeUpdated {
        mode: CombatMode,
    },
    /// Replacement level for the shared targeted-attack owner.
    CombatStatusUpdated(ClientCombatStatus),
    /// Server ApproachVendor response; frontends may open the supplied interaction.
    VendorApproached {
        vendor: VendorState,
    },
    /// Retained catalog replacement or retirement, without an instruction to open a window.
    VendorStateUpdated {
        vendor: Option<VendorState>,
    },
    /// Terminal vendor receipt used to retire fulfilled draft sources.
    VendorTradeFinished(crate::client::vendor_transaction::VendorTradeResult),
    /// Server confirmed (or local timeout/no-op retired) closing a world container.
    WorldContainerClosed {
        guid: Guid,
    },
    /// Candidate housing quote; no inventory is transferred or reserved.
    HousingPaymentPreview(crate::client::housing_payment::HousingPreviewResult),
    /// Payment fulfillment or bounded uncertainty, correlated to its local submission.
    HousingPaymentFinished(crate::client::housing_execution::HousingPaymentResult),
    /// Administrative evidence or uncertainty, independent of panel lifetime.
    HousingManagementFinished(crate::client::housing_management::HousingManagementResult),
    /// Shared allegiance facts and bounded refresh progress changed.
    AllegianceUpdated(crate::client::allegiance::AllegianceSnapshot),
    /// Complete ignore replacement, including retirement.
    SquelchStateUpdated {
        /// Current character database.
        squelch: Option<holtburger_world::state::squelch::SquelchState>,
    },
    /// Journal replacement facts after a tracker mutation or lifecycle change.
    ContractsStateUpdated {
        /// None outside character lifetime; active empty is a snapshot with no rows.
        contracts: Option<holtburger_world::state::contracts::ContractsSnapshot>,
    },
    /// Live registry activity; login, recovery, and retirement do not replay it.
    ContractMembershipChanged(holtburger_world::state::contracts::ContractMembershipChange),
    /// Replacement projection of the character-owned friend list.
    FriendsStateUpdated {
        /// None denotes unknown/retired rather than a confirmed empty list.
        friends: Option<holtburger_world::state::friends::FriendsState>,
    },
    FellowshipStateUpdated {
        /// Actor identity captured with the roster for consistent capability projection.
        player_guid: Option<Guid>,
        fellowship: Option<FellowshipState>,
    },
    FellowshipActivity {
        activity: FellowshipActivity,
    },
    /// Confirmed P2P offers plus the shared pending-addition level.
    TradeStateUpdated(crate::client::trade::TradeSnapshot),
    ItemManaResponse {
        target: Guid,
        mana: f32,
        success: u32,
    },
    /// Brief server notice, distinct from ordinary chat.
    TransientString {
        /// Unmodified server-provided text.
        message: String,
    },
    /// Server text requiring explicit presentation dismissal.
    PopupString {
        /// Unmodified server-provided text.
        message: String,
    },
    ServerMessage {
        message: String,
        chat_type: ChatMessageTypeId,
        /// Network-only interpretation consumed by the 3D host; local messages use None.
        combat_outcome: Option<ServerTextCombatOutcome>,
    },
    Chat {
        speaker: ChatSpeaker,
        message: String,
        chat_type: ChatMessageTypeId,
    },
    ChannelMessage {
        channel: ChatChannelInfo,
        speaker: ChatSpeaker,
        message: String,
    },
    Tell {
        speaker: ChatSpeaker,
        message: String,
        /// Server-authored tell category, including administrative or unknown types.
        chat_type: ChatMessageTypeId,
    },
    /// Expected chat refusal, retained by frontends independently of display filters.
    ChatError {
        message: String,
    },
    /// Server signaled `TradeAiRefuseEmote` during an NPC `Give` interaction, releasing the local
    /// drag lock while the NPC's emote script examines (and potentially consumes) the item.
    InventoryItemExamined {
        item_guid: Guid,
    },
    WeenieError {
        error: WeenieError,
        parameter: Option<String>,
    },
    CharacterList(Vec<CharacterEntry>),
    /// Complete management level, also present in application snapshots.
    CharacterManagementChanged(CharacterManagementState),
    CharacterManagementResponse {
        operation: Option<CharacterManagementOperation>,
        response: CharacterCreateResponseData,
    },
    CharacterDeleteResponse,
    CharacterEnterWorldServerReady,
    PlayerEntered {
        guid: Guid,
        name: String,
    },
    WorldNameUpdated(String),
    Emote {
        speaker: ChatSpeaker,
        text: String,
    },
    SoulEmote {
        speaker: ChatSpeaker,
        text: String,
    },
    PingResponse,
    LogMessage(String),
    CombatFeedback(CombatFeedback),
    EntityDebugInfoSnapshot {
        entity: Box<Entity>,
    },
    /// Completed shared transport observation.
    ConnectionUpdated(crate::client::connection::ConnectionSample),
    /// Cold snapshot of currently active core-owned local steering and targeted-jump targets.
    LocalMovementTargetsUpdated(ClientLocalMovementTargets),
    /// Edge-only level reporting whether any local locomotion source is actively driving the player.
    LocalLocomotionActiveChanged(bool),
    /// Terminal completion for a core-owned local steering goal.
    LocalNavigationFinished(crate::client::steering::LocalNavigationFinished),
    /// Terminal completion for a camera-free targeted jump command.
    TargetedJumpFinished(crate::client::targeted_jump::TargetedJumpFinished),
    /// Runtime automation pause state changed by the user.
    AutomationPausedChanged(bool),
}

/// Cold snapshot of currently active core-owned local movement goals.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClientLocalMovementTargets {
    pub steering: Option<crate::client::steering::ActiveLocalSteering>,
    pub targeted_jump: Option<crate::client::targeted_jump::ActiveTargetedJumpSnapshot>,
}

#[derive(Debug, Clone)]
pub enum ClientCommand {
    /// Sends a custom-server opcode payload strictly outside `holtburger-protocol`'s known
    /// opcode tables (`GameOpcode` / `GameActionOpcode`).
    SendCustomOpcode {
        kind: OutgoingCustomOpcodeKind,
        opcode: u32,
        payload: Vec<u8>,
    },
    /// Character-bound barber candidate, submission, or local cancellation.
    Barber(crate::client::barber::BarberRequest),
    /// Apply exact equipment bindings after one confirmed-peace prerequisite when needed.
    ApplyEquipmentSet {
        /// Exact desired equipment assignments.
        bindings: Vec<crate::client::equipment_set::EquipmentBinding>,
        /// Caller-selected destinations for displaced items.
        storage: crate::client::inventory_storage::EquipmentStoragePolicy,
    },
    /// Explicit refresh of the active character/account effective home.
    RefreshHousing,
    /// Read named access records after effective-home initialization completes.
    QueryHousingAccess,
    /// Search available areas by a known HouseType, independently of home ownership.
    SearchHousing {
        house_type: u32,
    },
    /// Read-only character-bound spell examination.
    QuerySpellInspection(crate::client::spell_inspection::SpellInspectionQuery),
    /// Evaluate a proposed salvage draft without sending a game action.
    PreviewSalvage(crate::client::salvage::SalvagePreviewRequest),
    /// Revalidate the exact reviewed batch before dispatch.
    SubmitSalvage(crate::client::salvage::SalvageSubmitRequest),
    /// Evaluate and dispatch only if the expected consequence still matches.
    SubmitItemUse(crate::client::item_use::ItemUseRequest),
    /// Evaluate one considered target without dispatch or busy admission.
    QueryItemUseTarget(crate::client::item_use::ItemUseTargetQuery),
    /// Evaluate the current drag target without issuing inventory mutations.
    PreviewInventory(crate::client::inventory_plan::InventoryPreviewRequest),
    /// Re-evaluate and execute an identity-based inventory gesture.
    SubmitInventory {
        /// Desired interaction, re-evaluated against current state.
        intent: crate::client::inventory_plan::InventoryIntent,
        /// Caller-selected destinations when this interaction removes equipment.
        storage: crate::client::inventory_storage::EquipmentStoragePolicy,
    },
    /// Consolidate direct partial stacks using an explicit frontend timeout policy.
    AutoMergeContainer {
        /// Player root or a directly carried real bag.
        container: Guid,
        /// Finite application-chosen execution budgets.
        policy: crate::client::container_auto_merge::AutoMergePolicy,
    },
    /// Changes only the local player's response to peer entities.
    SetEntityCollisionDisabled(bool),
    Login(String),
    SelectCharacter(Guid),
    CreateCharacter(Box<CharacterCreateRequestData>),
    DeleteCharacter {
        slot: u32,
    },
    RestoreCharacter(Guid),
    /// Ordinary chat text after frontend-owned command parsing.
    Talk(String),
    /// Read death locations without sending a game action.
    QueryDeathLocations(crate::client::corpse::DeathLocationQuery),
    /// Manage permissions received from other corpse owners.
    ManageCorpseConsent(crate::client::corpse::CorpseConsentAction),
    Tell {
        /// Name-addressed player or entity-addressed NPC, independent of current selection.
        target: ChatTellTarget,
        message: String,
    },
    ChannelMessage {
        channel: ChatChannelDestination,
        message: String,
    },
    Emote(String),
    /// Catalog emote; optional caller identity receives authoritative local playback outcomes.
    SoulEmote {
        /// Catalog alias resolved by core.
        token: String,
        /// Caller-scoped correlation, absent for callers that only need ordinary action feedback.
        request_id: Option<u32>,
    },
    /// Attempt one standard recall; ACE decides final acceptance.
    Recall(RecallDestination),
    /// Privileged outdoor map request; ACE supplies destination height and building placement.
    TeleportToMapPosition(holtburger_common::position::WorldPosition),
    /// Fetch a fresh partial allegiance profile.
    QueryAllegiance,
    SwearAllegiance {
        target: Guid,
    },
    Unswear {
        target: Guid,
    },
    Suicide,
    EnterPkLite,
    Ping,
    RequestCurrentApplicationState,
    /// Supplies the presentation-owned first-pure-destination acknowledgement for one
    /// generation. Non-rendering compositions use the immediate adapter and need not send it.
    AcknowledgeClientWorldReveal {
        world_generation: u64,
    },
    /// Gracefully leave the character and retain the authenticated session.
    Logout,
    Disconnect,
    SetFellowshipUpdatesSubscribed {
        enabled: bool,
    },
    /// Reference-counted passive automation demand for live fellowship vital updates.
    SetAutomationFellowshipUpdates {
        active: bool,
    },
    Identify(Guid),
    /// Priority/output-aware object appraisal request routed through shared `AppraisalSystem`.
    RequestAppraisal {
        guid: Guid,
        output: crate::client::appraisal::AppraisalOutputDemand,
        allow_cached_preview: bool,
    },
    /// Cancels a client-initiated appraisal demand so closed UIs do not consume wire slots.
    CancelAppraisal {
        guid: Guid,
        output: crate::client::appraisal::AppraisalOutputDemand,
    },
    /// Request one page for the character that opened the reader.
    ReadBookPage {
        /// Character identity checked before sending the wire action.
        player: Guid,
        /// Book containing the page.
        book: Guid,
        /// Zero-based page identity from the full response.
        page_index: u32,
    },
    QueryHealth(Guid),
    Use {
        /// Entity receiving the direct use request.
        guid: Guid,
        /// Explicit diagnostic override of authored useability; server and busy checks still apply.
        unrestricted: bool,
    },
    DriveSelf(PlayerDriveIntent),
    /// Begins core-owned local steering (MoveTo, Approach, Follow, FaceHeading, FaceEntity).
    StartLocalSteering(crate::client::steering::LocalSteeringRequest),
    /// Cancels any active core-owned local steering operation.
    StopLocalSteering,
    /// Executes a camera-free targeted jump with explicit power and landing settlement.
    JumpTo(crate::client::targeted_jump::TargetedJumpRequest),
    /// Pauses or resumes `ControlSource::Automation` commands; pausing cancels active automation.
    SetAutomationPaused(bool),
    /// Applies one ordered, non-coalescible character-motion lifecycle edge.
    ControlCharacter(SequencedCharacterMotionEvent),
    /// Replaces any queued precise-jump hover sample for the same active camera generation.
    SetPreciseJumpAim(PreciseJumpAimRequest),
    /// Runs one finite portal-aware entity-selection broad phase.
    QueryEntitySelectionCandidates(EntitySelectionQueryRequest),
    /// Requests a fresh authoritative solve for one previously reachable evaluation.
    CommitPreciseJump(PreciseJumpCommitRequest),
    /// Explicitly leaves precise-jump mode without launching.
    CancelPreciseJump(PreciseJumpCancelRequest),
    StartClientCamera(ClientCameraStartRequest),
    SetClientCameraIntent(ClientCameraIntentRequest),
    SetClientCameraClearance(ClientCameraClearanceRequest),
    StopClientCamera(ClientCameraIdentity),
    /// Evaluate multiple advancement intents against one current runtime scope.
    EvaluateProgression {
        request_id: u32,
        intents: Vec<holtburger_world::progression::ProgressionIntent>,
    },
    /// Submit the exact consequence shown by a shared progression evaluation.
    SubmitProgression(crate::client::progression::ClientProgressionQuote),
    /// Quote and submit a progression intent atomically against the current runtime scope.
    SubmitProgressionIntent(holtburger_world::progression::ProgressionIntent),
    /// Execute an optional sale followed by an optional purchase under one busy owner.
    VendorTrade(crate::client::vendor_transaction::VendorTradeRequest),
    /// Evaluate or auto-fill a housing draft without submitting payment.
    PreviewHousingPayment(crate::client::housing_payment::HousingPreviewRequest),
    /// Submit reviewed housing consumption through the shared mutation owner.
    SubmitHousingPayment(crate::client::housing_execution::HousingPaymentRequest),
    /// Reviewed implicit-home administrative request.
    SubmitHousingManagement(crate::client::housing_management::HousingManagementRequest),
    /// Shared P2P negotiation command with explicit session/offer guards.
    Trade(crate::client::trade::TradeRequest),
    CreateParty {
        name: String,
    },
    ShowPartyStatus,
    InviteToParty {
        target: Guid,
    },
    PromotePartyLeader {
        target: Guid,
    },
    LeaveParty,
    /// Add a server-resolved all-channel ignore.
    AddIgnore {
        name: String,
        scope: holtburger_world::state::squelch::SquelchScope,
    },
    /// Remove only the explicit scope from the retained entry.
    RemoveIgnore {
        guid: Guid,
        scope: holtburger_world::state::squelch::SquelchScope,
    },
    /// Add a friend by server-resolved character name.
    AddFriend {
        name: String,
    },
    /// Remove tracking without resetting quest progress.
    AbandonContract {
        /// Stable registry identity.
        id: u32,
    },
    /// Remove a friend by retained identity.
    RemoveFriend {
        guid: Guid,
    },
    /// End the active fellowship; the server restricts this to its leader.
    DisbandParty,
    /// Explicit enrollment policy for the active fellowship.
    SetPartyOpenness {
        open: bool,
    },
    UninviteFromParty {
        target: Guid,
    },
    CloseContainer(Guid),
    UseWithTarget {
        item: Guid,
        target: Guid,
    },
    SalvageItemsWith {
        tool: Guid,
        items: Vec<Guid>,
    },
    /// Submit one spellbook cast with explicit recipient intent.
    CastSpell {
        spell_id: u32,
        aim: SpellCastAim,
    },
    /// Starts or explicitly retargets the shared server-repeat engagement.
    BeginCombatEngagement {
        /// Caller-owned begin/stop identity echoed even when this request is refused.
        intent_sequence: u64,
        target: Guid,
        profile: ClientAttackProfile,
    },
    /// Coalesces controls for the desired engagement without changing its target.
    UpdateCombatProfile(ClientAttackProfile),
    /// Clears desired engagement and retires any server attack sequence.
    StopCombatEngagement {
        /// Caller-owned begin/stop identity; profile-only updates retain the current identity.
        intent_sequence: u64,
    },
    /// Optimistically select a title for the captured character; the server owns eligibility.
    SetCharacterTitle {
        /// Character identity used for lifecycle admission.
        character: Guid,
        /// Requested title ID without client ownership validation.
        title_id: u32,
    },
    SetCharacterOption {
        option: CharacterOption,
        value: bool,
    },
    /// Writes component targets only while the captured character is active.
    SetComponentTargets(crate::client::inventory::component_targets::ComponentTargetUpdate),
    AddPlayerPermission {
        player_name: String,
    },
    RemovePlayerPermission {
        player_name: String,
    },
    RespondToConfirmation {
        /// Receipt of the displayed request; never answer a replacement implicitly.
        request_id: u64,
        accepted: bool,
    },
    /// Toggle peace and the equipped default stance using current authoritative facts.
    /// Silent gameplay posture; core establishes peace before entering a resting pose.
    SetRestPosture(holtburger_world::motion::RestPosture),
    /// Invalidate a posture request still waiting for its prerequisite.
    CancelRestPosture,
    ToggleCombatMode,
    SetCombatMode(CombatMode),
    QueryEntityDebugInfo(Guid),
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurbineChatState {
    pub enabled: bool,
    pub channels: Option<SetTurbineChatChannelsEventData>,
    pub next_context_id: u32,
}

impl Default for TurbineChatState {
    fn default() -> Self {
        Self {
            enabled: false,
            channels: None,
            next_context_id: 1,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RetryState {
    pub active: bool,
    pub next_time: Option<Instant>,
    pub backoff_secs: u64,
    pub attempts: u32,
    pub max_attempts: u32,
}

impl RetryState {
    pub fn new(max_attempts: u32) -> Self {
        Self {
            active: false,
            next_time: None,
            backoff_secs: 5,
            attempts: 0,
            max_attempts,
        }
    }

    pub fn reset(&mut self) {
        self.active = false;
        self.next_time = None;
        self.attempts = 0;
        self.backoff_secs = 5;
    }

    pub fn schedule(&mut self) {
        if !self.active {
            self.active = true;
            self.attempts = 0;
            self.backoff_secs = 5;
            self.next_time = Some(Instant::now() + Duration::from_secs(self.backoff_secs));
        }
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        if self.active && self.next_time.is_some_and(|t| now >= t) {
            if self.attempts >= self.max_attempts {
                self.active = false;
                self.next_time = None;
                false
            } else {
                self.attempts += 1;
                self.backoff_secs = std::cmp::min(self.backoff_secs * 2, 300);
                self.next_time = Some(now + Duration::from_secs(self.backoff_secs));
                true
            }
        } else {
            false
        }
    }
}
