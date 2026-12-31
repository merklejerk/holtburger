//! Bounded `seq`-indexed semantic event ring buffer with cursor long-polling and separate live motion feed.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use holtburger_common::Guid;
use holtburger_common::properties::{DamageType, ItemType, WorldObjectExt as _};
use holtburger_core::ClientViewEvent;
use holtburger_core::client::container_auto_merge::{
    AutoMergeOutcome as CoreAutoMergeOutcome, AutoMergeResult,
};
use holtburger_core::client::item_use::ItemUseCompletion;
use holtburger_core::client::salvage::{SalvagePreviewEvaluation, SalvageSubmitOutcome};
use holtburger_core::client::types::{
    BusyOperationResult, ChatSpeaker, ClientLifecycleState, CombatFeedback,
    ServerTextCombatOutcome, ServerTextCombatOutcomeKind,
};
use holtburger_core::client::vendor_transaction::{
    VendorPreviewOutcome, VendorTradeOutcome, VendorTradePhase, VendorTradeResult,
};
use holtburger_protocol::messages::ChatMessageType;
use holtburger_world::crafting::salvage::{SalvageEvaluation, SalvagePreviewBag};
use holtburger_world::entity_facts::{ClientEntityFacts, EntityStorageLocation};
use holtburger_world::inspection::{ObjectInspection, ObjectInspectionDetails};
use holtburger_world::state::storage::StorageSlot;
use holtburger_world::vendor::VendorDraftQuote;
use tokio::sync::{Notify, broadcast};

use crate::types::{
    ApiEvent, ApiEventEnvelope, ApiEventTopic, AppraisalStatus, AttackDoneOutcomeView,
    AutoMergeOutcome, AutoMergeStatus, BookPageView, BookView, CombatFeedbackDetail,
    ConfirmationView, EventSpeaker, EventsPage, InspectionSubjectKind, ItemUseCompletionView,
    LifecyclePhaseView, MAX_WAIT_TIMEOUT_MS, MotionEventFrame, ObjectInspectionView,
    SalvagePreview, SalvagePreviewBagView, SalvageSubmitOutcomeView, TradeSessionView,
    TradeSideView, TradeView, VendorCurrencyQuoteView, VendorDraftQuoteView, VendorFillView,
    VendorItemView, VendorLineQuoteView, VendorPreviewOutcomeView, VendorPreviewView,
    VendorTradeOutcomeView, VendorTradePhaseView, VendorTradeResultView, VendorValueLimitsView,
    VendorView, to_camel_json,
};

pub const EVENT_LOG_CAPACITY: usize = 2_048;
/// Default maximum number of events returned per poll page when `limit` is omitted.
pub const DEFAULT_EVENT_POLL_LIMIT: usize = 100;
/// Hard upper bound on events returned per poll page.
pub const MAX_EVENT_POLL_LIMIT: usize = 500;
const MOTION_CHANNEL_CAPACITY: usize = 256;
/// Pairing window between a server inventory `WeenieError`/`WeenieErrorWithString` and an
/// immediately following reasonless `InventoryServerSaveFailed(item_guid, WeenieError::None)`.
const INVENTORY_WEENIE_PAIR_TTL: Duration = Duration::from_millis(500);

/// Returns `true` for wire `WeenieError` variants that servers emit immediately before a
/// reasonless `InventoryServerSaveFailed(item_guid, WeenieError::None)`.
fn is_inventory_paired_weenie_error(error: holtburger_protocol::errors::WeenieError) -> bool {
    use holtburger_protocol::errors::WeenieError;
    matches!(
        error,
        WeenieError::YoureTooBusy
            | WeenieError::IsTooBusyToAcceptGifts
            | WeenieError::Stuck
            | WeenieError::IsNotAcceptingGiftsRightNow
            | WeenieError::InvalidInventoryLocation
            | WeenieError::NotAllTheItemsAreAvailable
            | WeenieError::TradeAiDoesntWant
            | WeenieError::TheIsCurrentlyInUse
    )
}

struct RingState {
    next_seq: u64,
    dropped_before: Option<u64>,
    buffer: VecDeque<ApiEventEnvelope>,
    /// Last emitted health fraction per entity GUID to suppress redundant unchanged poll events.
    last_health: HashMap<Guid, u32>,
    /// Slot-index-normalized entity facts used to suppress pure container-slot-shift churn.
    last_facts: HashMap<Guid, ClientEntityFacts>,
    /// Entities currently live on the Live API surface (spawned / present in entity facts).
    live_entities: HashSet<Guid>,
    /// Entities already emitted as `EntityDespawned` upon immediate semantic removal
    /// (`InventoryRemoveObject` -> `EntityFactsChanged { removed }`), so the delayed
    /// `ACE_DESTRUCTION_TIMEOUT_SECS` retention-cache eviction does not emit a stale duplicate.
    /// Entries self-evict when the prune timer fires `EntityDespawned` (or on portal/logout reset).
    semantically_removed: HashSet<Guid>,
    /// Most recent inventory-paired wire `WeenieError` and its formatted message, consumed by an
    /// immediately following reasonless `InventoryServerSaveFailed(item_guid, WeenieError::None)`
    /// and cleared on `TransientString`, any `InventoryServerSaveFailed`, or lifecycle reset.
    recent_inventory_weenie: Option<(holtburger_protocol::errors::WeenieError, String, Instant)>,
}

/// Zeroes UI container slot indices so sibling slot-0 shifts do not emit spurious Live API fact updates.
fn normalize_facts_for_live_api(record: &ClientEntityFacts) -> ClientEntityFacts {
    let mut normalized = record.clone();
    if let EntityStorageLocation::Contained { slot, .. } = &mut normalized.location {
        match slot {
            StorageSlot::Item { index } => *index = 0,
            StorageSlot::Pack { index, .. } => *index = 0,
            StorageSlot::Pending => {}
        }
    }
    normalized
}

/// Thread-safe semantic event store supporting both REST cursor long-polling and live WS fan-out.
#[derive(Clone)]
pub struct EventLog {
    state: Arc<Mutex<RingState>>,
    notify: Arc<Notify>,
    live_tx: broadcast::Sender<ApiEventEnvelope>,
    motion_tx: broadcast::Sender<MotionEventFrame>,
}

impl Default for EventLog {
    fn default() -> Self {
        Self::new()
    }
}

impl EventLog {
    pub fn new() -> Self {
        let (live_tx, _) = broadcast::channel(EVENT_LOG_CAPACITY);
        let (motion_tx, _) = broadcast::channel(MOTION_CHANNEL_CAPACITY);
        Self {
            state: Arc::new(Mutex::new(RingState {
                next_seq: 1,
                dropped_before: None,
                buffer: VecDeque::with_capacity(EVENT_LOG_CAPACITY),
                last_health: HashMap::new(),
                last_facts: HashMap::new(),
                live_entities: HashSet::new(),
                semantically_removed: HashSet::new(),
                recent_inventory_weenie: None,
            })),
            notify: Arc::new(Notify::new()),
            live_tx,
            motion_tx,
        }
    }

    pub fn latest_seq(&self) -> u64 {
        let guard = self.state.lock().expect("event log mutex poisoned");
        guard.next_seq.saturating_sub(1)
    }

    pub fn push(&self, topic: ApiEventTopic, event: ApiEvent) -> ApiEventEnvelope {
        let envelope = {
            let mut guard = self.state.lock().expect("event log mutex poisoned");
            let seq = guard.next_seq;
            guard.next_seq = guard.next_seq.saturating_add(1);
            let envelope = ApiEventEnvelope {
                seq,
                timestamp_ms: unix_timestamp_ms(),
                topic,
                event,
            };
            if guard.buffer.len() >= EVENT_LOG_CAPACITY
                && let Some(evicted) = guard.buffer.pop_front()
            {
                guard.dropped_before = Some(evicted.seq.saturating_add(1));
            }
            guard.buffer.push_back(envelope.clone());
            envelope
        };
        let _ = self.live_tx.send(envelope.clone());
        self.notify.notify_waiters();
        envelope
    }

    /// Emits `EntityHealthUpdated` only when `health_fraction` actually changed for `guid`.
    pub fn push_health_if_changed(&self, guid: Guid, health_fraction: f32) {
        let bits = health_fraction.to_bits();
        {
            let mut guard = self.state.lock().expect("event log mutex poisoned");
            if guard.last_health.insert(guid, bits) == Some(bits) {
                return;
            }
        }
        self.push(
            ApiEventTopic::EntitiesHealth,
            ApiEvent::EntityHealthUpdated {
                guid,
                health_fraction,
            },
        );
    }

    /// Records an entity spawn/replacement, resetting cached health and semantic-removal tracking.
    fn note_entity_spawned(&self, guid: Guid) {
        let mut guard = self.state.lock().expect("event log mutex poisoned");
        guard.last_health.remove(&guid);
        guard.semantically_removed.remove(&guid);
        guard.live_entities.insert(guid);
    }

    /// Returns `true` when `EntityDespawned` should be emitted now (suppressing delayed retention
    /// cache eviction for items already semantically removed via `InventoryRemoveObject`).
    fn take_wire_despawn_emission(&self, guid: Guid) -> bool {
        let mut guard = self.state.lock().expect("event log mutex poisoned");
        guard.last_health.remove(&guid);
        guard.last_facts.remove(&guid);
        guard.live_entities.remove(&guid);
        !guard.semantically_removed.remove(&guid)
    }

    /// Filters `EntityFactsChanged` upserts to drop pure container slot-index shifts and returns
    /// `(changed_upserts, immediate_semantic_despawns)`.
    fn filter_entity_facts_delta(
        &self,
        upserts: &[ClientEntityFacts],
        removed: &[Guid],
    ) -> (Vec<Guid>, Vec<Guid>) {
        let mut guard = self.state.lock().expect("event log mutex poisoned");
        let mut changed_upserts = Vec::new();
        for record in upserts {
            let guid = record.guid;
            guard.semantically_removed.remove(&guid);
            guard.live_entities.insert(guid);
            let normalized = normalize_facts_for_live_api(record);
            if guard.last_facts.get(&guid) != Some(&normalized) {
                guard.last_facts.insert(guid, normalized);
                changed_upserts.push(guid);
            }
        }
        let mut immediate_despawns = Vec::new();
        for &guid in removed {
            guard.last_health.remove(&guid);
            guard.last_facts.remove(&guid);
            if guard.live_entities.remove(&guid) {
                guard.semantically_removed.insert(guid);
                immediate_despawns.push(guid);
            }
        }
        (changed_upserts, immediate_despawns)
    }

    pub fn push_motion(
        &self,
        guid: holtburger_common::Guid,
        position: holtburger_common::position::WorldPosition,
    ) {
        if self.motion_tx.receiver_count() == 0 {
            return;
        }
        let _ = self.motion_tx.send(MotionEventFrame {
            guid,
            position,
            timestamp_ms: unix_timestamp_ms(),
        });
    }

    pub fn subscribe_live(&self) -> broadcast::Receiver<ApiEventEnvelope> {
        self.live_tx.subscribe()
    }

    /// Returns the most recently observed normalized entity facts for `guid`, if cached.
    pub(crate) fn latest_entity_facts(&self, guid: Guid) -> Option<ClientEntityFacts> {
        self.state
            .lock()
            .expect("event log mutex poisoned")
            .last_facts
            .get(&guid)
            .cloned()
    }

    /// Clears transient entity caches. When `retain_owned` is `true` (same-character teleport),
    /// carried/equipped entries are preserved in `last_facts` and `live_entities` to match
    /// `EntityFactsPublication` so post-teleport sibling slot shifts remain suppressed.
    fn clear_entity_caches(&self, retain_owned: bool) {
        let mut guard = self.state.lock().expect("event log mutex poisoned");
        let state = &mut *guard;
        state.last_health.clear();
        state.semantically_removed.clear();
        state.recent_inventory_weenie = None;
        if retain_owned {
            state.last_facts.retain(|_, record| record.owned_by_player);
            state
                .live_entities
                .retain(|guid| state.last_facts.contains_key(guid));
        } else {
            state.last_facts.clear();
            state.live_entities.clear();
        }
    }

    fn record_inventory_weenie(
        &self,
        error: holtburger_protocol::errors::WeenieError,
        message: String,
    ) {
        if is_inventory_paired_weenie_error(error) {
            let mut guard = self.state.lock().expect("event log mutex poisoned");
            guard.recent_inventory_weenie = Some((error, message, Instant::now()));
        }
    }

    fn clear_inventory_weenie(&self) {
        let mut guard = self.state.lock().expect("event log mutex poisoned");
        guard.recent_inventory_weenie = None;
    }

    fn take_recent_inventory_weenie(
        &self,
    ) -> Option<(holtburger_protocol::errors::WeenieError, String)> {
        let mut guard = self.state.lock().expect("event log mutex poisoned");
        let (error, message, recorded_at) = guard.recent_inventory_weenie.take()?;
        (Instant::now().duration_since(recorded_at) <= INVENTORY_WEENIE_PAIR_TTL)
            .then_some((error, message))
    }

    pub fn subscribe_motion(&self) -> broadcast::Receiver<MotionEventFrame> {
        self.motion_tx.subscribe()
    }

    /// Reads events with `seq > since`, optionally long-polling up to `wait_ms` when none match.
    pub async fn poll(
        &self,
        since: u64,
        topics: Option<&HashSet<ApiEventTopic>>,
        limit: usize,
        wait_ms: u32,
    ) -> EventsPage {
        let limit = limit.clamp(1, MAX_EVENT_POLL_LIMIT);
        let wait_ms = wait_ms.min(MAX_WAIT_TIMEOUT_MS);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(u64::from(wait_ms));

        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            // Register in Notify's waiter list BEFORE reading so concurrent pushes cannot miss wakeup.
            notified.as_mut().enable();
            let page = self.read_since(since, topics, limit);
            if !page.events.is_empty() || wait_ms == 0 {
                return page;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return page;
            }
            let remaining = deadline.saturating_duration_since(now);
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return self.read_since(since, topics, limit);
            }
        }
    }

    /// Non-blocking snapshot of matching events with `seq > since`.
    pub fn read_since(
        &self,
        since: u64,
        topics: Option<&HashSet<ApiEventTopic>>,
        limit: usize,
    ) -> EventsPage {
        let guard = self.state.lock().expect("event log mutex poisoned");
        let dropped_before = guard
            .dropped_before
            .filter(|&dropped| since > 0 && since.saturating_add(1) < dropped);
        let mut events = Vec::new();
        let mut next_seq = since;

        for env in &guard.buffer {
            if env.seq <= since {
                continue;
            }
            if topics.is_some_and(|filter| !filter.is_empty() && !filter.contains(&env.topic)) {
                next_seq = env.seq;
                continue;
            }
            next_seq = env.seq;
            events.push(env.clone());
            if events.len() >= limit {
                break;
            }
        }
        if events.is_empty() {
            next_seq = guard.next_seq.saturating_sub(1).max(since);
        }

        EventsPage {
            events,
            next_seq,
            dropped_before,
        }
    }
}

pub fn unix_timestamp_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub fn project_lifecycle(state: &ClientLifecycleState) -> LifecyclePhaseView {
    match state {
        ClientLifecycleState::Connecting => LifecyclePhaseView::Connecting,
        ClientLifecycleState::Authenticating => LifecyclePhaseView::Authenticating,
        ClientLifecycleState::CharacterSelection {
            rejection,
            max_slots,
            characters,
        } => LifecyclePhaseView::CharacterSelection {
            max_slots: *max_slots,
            characters: characters.clone(),
            rejection: rejection.as_ref().map(ToString::to_string),
        },
        ClientLifecycleState::EnteringWorld { character_guid } => {
            LifecyclePhaseView::EnteringWorld {
                character_guid: *character_guid,
            }
        }
        ClientLifecycleState::PortalSpace {
            world_generation,
            cause,
        } => LifecyclePhaseView::PortalSpace {
            world_generation: *world_generation,
            cause: *cause,
        },
        ClientLifecycleState::InWorld => LifecyclePhaseView::InWorld,
        ClientLifecycleState::LoggingOut => LifecyclePhaseView::LoggingOut,
        ClientLifecycleState::Exiting { outcome } => LifecyclePhaseView::Exiting {
            reason: outcome.diagnostic(),
        },
    }
}

pub fn project_confirmation(
    confirmation: &holtburger_core::ActiveCharacterConfirmation,
) -> ConfirmationView {
    ConfirmationView {
        request_id: confirmation.request_id,
        confirmation_type: confirmation.confirmation_type,
        context: confirmation.context,
        text: confirmation.text.clone(),
    }
}

fn project_speaker(speaker: &ChatSpeaker) -> EventSpeaker {
    EventSpeaker {
        name: speaker.name().to_string(),
        kind: speaker.kind(),
        reply_target: speaker.tell_target(),
    }
}

fn project_combat_feedback(feedback: &CombatFeedback) -> CombatFeedbackDetail {
    match feedback {
        CombatFeedback::AttackDone { outcome } => match outcome {
            holtburger_core::AttackDoneOutcome::RepeatReady => CombatFeedbackDetail::AttackDone {
                outcome: AttackDoneOutcomeView::RepeatReady,
                error: None,
                ok: true,
            },
            holtburger_core::AttackDoneOutcome::SequenceEnded => CombatFeedbackDetail::AttackDone {
                outcome: AttackDoneOutcomeView::SequenceEnded,
                error: None,
                ok: true,
            },
            holtburger_core::AttackDoneOutcome::Interrupted { error } => {
                CombatFeedbackDetail::AttackDone {
                    outcome: AttackDoneOutcomeView::Interrupted,
                    error: Some(format!("{error:?}")),
                    ok: false,
                }
            }
            holtburger_core::AttackDoneOutcome::Failed { error } => {
                CombatFeedbackDetail::AttackDone {
                    outcome: AttackDoneOutcomeView::Failed,
                    error: Some(format!("{error:?}")),
                    ok: false,
                }
            }
        },
        CombatFeedback::AttackCommenced => CombatFeedbackDetail::AttackCommenced,
        CombatFeedback::AttackerNotification {
            defender_name,
            damage_type,
            health_percent,
            damage,
            critical_hit,
            ..
        } => CombatFeedbackDetail::AttackerNotification {
            defender_name: defender_name.clone(),
            damage_type: format!("{damage_type:?}"),
            health_percent: *health_percent,
            damage: *damage,
            critical_hit: *critical_hit,
        },
        CombatFeedback::DefenderNotification {
            attacker_name,
            damage_type,
            health_percent,
            damage,
            damage_location,
            critical_hit,
            ..
        } => CombatFeedbackDetail::DefenderNotification {
            attacker_name: attacker_name.clone(),
            damage_type: format!("{damage_type:?}"),
            health_percent: *health_percent,
            damage: *damage,
            damage_location: format!("{damage_location:?}"),
            critical_hit: *critical_hit,
        },
        CombatFeedback::EvasionAttackerNotification { defender_name, .. } => {
            CombatFeedbackDetail::EvasionAttacker {
                defender_name: defender_name.clone(),
            }
        }
        CombatFeedback::EvasionDefenderNotification { attacker_name } => {
            CombatFeedbackDetail::EvasionDefender {
                attacker_name: attacker_name.clone(),
            }
        }
        CombatFeedback::VictimNotification { death_message } => {
            CombatFeedbackDetail::VictimNotification {
                death_message: death_message.clone(),
            }
        }
        CombatFeedback::KillerNotification { death_message } => {
            CombatFeedbackDetail::KillerNotification {
                death_message: death_message.clone(),
            }
        }
        CombatFeedback::PlayerKilled {
            death_message,
            victim_id,
            killer_id,
        } => CombatFeedbackDetail::PlayerKilled {
            death_message: death_message.clone(),
            victim_id: *victim_id,
            killer_id: *killer_id,
        },
    }
}

/// Projects core's player-to-player trade snapshot into the typed `camelCase` Live API view.
pub(crate) fn project_trade(snapshot: &holtburger_core::client::trade::TradeSnapshot) -> TradeView {
    TradeView {
        trade: snapshot.trade.as_ref().map(|t| TradeSessionView {
            revision: t.revision,
            initiator_guid: t.initiator_guid,
            partner_guid: t.partner_guid,
            self_side: TradeSideView {
                guid: t.self_side.guid,
                accepted: t.self_side.accepted,
                items: t.self_side.items.clone(),
            },
            partner_side: TradeSideView {
                guid: t.partner_side.guid,
                accepted: t.partner_side.accepted,
                items: t.partner_side.items.clone(),
            },
        }),
        pending_items: snapshot.pending_items.clone(),
    }
}

/// Projects world's open vendor state into the typed `camelCase` Live API view.
pub(crate) fn project_vendor(vendor: &holtburger_world::vendor::VendorState) -> VendorView {
    VendorView {
        vendor_guid: vendor.vendor_guid,
        buy_multiplier: vendor.buy_multiplier,
        sell_multiplier: vendor.sell_multiplier,
        merchandise_item_types: vendor.merchandise_item_types,
        value_limits: VendorValueLimitsView {
            minimum: vendor.value_limits.minimum,
            maximum: vendor.value_limits.maximum,
        },
        alternate_currency_wcid: vendor.alternate_currency_wcid,
        alternate_currency_amount: vendor.alternate_currency_amount,
        alternate_currency_name: vendor.alternate_currency_name.clone(),
        items: vendor
            .items
            .iter()
            .map(|item| {
                let category = serde_json::to_value(item.category())
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_else(|| "other".into());
                VendorItemView {
                    guid: item.guid,
                    name: item.name().to_string(),
                    wcid: item.wcid,
                    category,
                    value: item.item_value(),
                    unit_buy_price: vendor.purchase_price(item, 1).ok(),
                    stack_count: item.stack_size(),
                    max_stack_size: item.max_stack_size(),
                    vendor_supply: item.vendor_supply,
                }
            })
            .collect(),
    }
}

pub(crate) fn decode_damage_types(bits: u32) -> Vec<String> {
    DamageType::from_bits_truncate(bits)
        .iter_names()
        .map(|(name, _)| name.to_ascii_lowercase().replace('_', "-"))
        .collect()
}

pub(crate) fn decode_item_types(bits: u32) -> Vec<String> {
    ItemType::from_bits_truncate(bits)
        .iter_names()
        .map(|(name, _)| name.to_ascii_lowercase().replace('_', "-"))
        .collect()
}

pub(crate) fn project_object_inspection(inspection: &ObjectInspection) -> ObjectInspectionView {
    let (kind, mut details) = match &inspection.details {
        ObjectInspectionDetails::Item(item) => {
            let mut value = to_camel_json(item).unwrap_or(serde_json::Value::Null);
            if let Some(root) = value.as_object_mut() {
                if let Some(weapon_info) = &item.weapon
                    && let Some(weapon_obj) = root.get_mut("weapon").and_then(|v| v.as_object_mut())
                {
                    weapon_obj.insert(
                        "damageTypes".into(),
                        serde_json::json!(decode_damage_types(weapon_info.damage_type.bits())),
                    );
                }
                if let Some(artwork_obj) = root.get_mut("artwork").and_then(|v| v.as_object_mut()) {
                    artwork_obj.insert(
                        "itemTypes".into(),
                        serde_json::json!(decode_item_types(item.artwork.item_type)),
                    );
                }
            }
            (InspectionSubjectKind::Item, value)
        }
        ObjectInspectionDetails::Creature(creature) => (
            InspectionSubjectKind::Creature,
            to_camel_json(creature).unwrap_or(serde_json::Value::Null),
        ),
    };
    if details.is_null() {
        details = serde_json::json!({});
    }
    ObjectInspectionView {
        guid: inspection.guid,
        name: inspection.name.clone(),
        description: inspection.description.clone(),
        level: inspection.level,
        kind,
        details,
    }
}

pub(crate) fn project_item_use_completion(completion: &ItemUseCompletion) -> ItemUseCompletionView {
    match completion {
        ItemUseCompletion::Completed { error, message } => {
            if *error == holtburger_protocol::errors::WeenieError::None {
                ItemUseCompletionView::Completed {
                    weenie_error: None,
                    error_message: None,
                }
            } else {
                ItemUseCompletionView::Completed {
                    weenie_error: Some(format!("{error:?}")),
                    error_message: Some(message.clone()),
                }
            }
        }
        ItemUseCompletion::TimedOut => ItemUseCompletionView::TimedOut,
        ItemUseCompletion::Aborted => ItemUseCompletionView::Aborted,
    }
}

fn project_salvage_bags(bags: &[SalvagePreviewBag]) -> Vec<SalvagePreviewBagView> {
    bags.iter()
        .map(|bag| SalvagePreviewBagView {
            material_type: bag.material_type.to_string(),
            units: bag.units,
            workmanship: bag.workmanship,
        })
        .collect()
}

pub(crate) fn project_salvage_evaluation(eval: &SalvageEvaluation) -> SalvagePreview {
    match eval {
        SalvageEvaluation::Ready { review, bags } => SalvagePreview::Ready {
            tool: review.tool.guid,
            bags: project_salvage_bags(bags),
        },
        SalvageEvaluation::PendingDetails { tool, items } => SalvagePreview::PendingDetails {
            tool: tool.guid,
            items: items.clone(),
        },
        SalvageEvaluation::Rejected { reason } => SalvagePreview::Rejected {
            reason: reason.clone(),
        },
    }
}

fn project_salvage_preview_evaluation(eval: &SalvagePreviewEvaluation) -> SalvagePreview {
    match eval {
        SalvagePreviewEvaluation::Ready { tool, bags, .. } => SalvagePreview::Ready {
            tool: *tool,
            bags: project_salvage_bags(bags),
        },
        SalvagePreviewEvaluation::PendingDetails { tool, items } => {
            SalvagePreview::PendingDetails {
                tool: *tool,
                items: items.clone(),
            }
        }
        SalvagePreviewEvaluation::Rejected { reason } => SalvagePreview::Rejected {
            reason: reason.clone(),
        },
    }
}

fn project_salvage_submit_outcome(outcome: &SalvageSubmitOutcome) -> SalvageSubmitOutcomeView {
    match outcome {
        SalvageSubmitOutcome::Rejected { reason } => SalvageSubmitOutcomeView::Rejected {
            reason: reason.clone(),
        },
        SalvageSubmitOutcome::Changed { evaluation } => SalvageSubmitOutcomeView::Changed {
            evaluation: project_salvage_preview_evaluation(evaluation),
        },
        SalvageSubmitOutcome::Dispatched => SalvageSubmitOutcomeView::Dispatched,
    }
}

fn project_vendor_draft_quote(quote: &VendorDraftQuote) -> VendorDraftQuoteView {
    VendorDraftQuoteView {
        buys: quote
            .buys
            .iter()
            .map(|line| VendorLineQuoteView {
                item: line.item,
                amount: line.amount,
                total: line.total,
                merge_key: line.merge_key,
            })
            .collect(),
        sells: quote
            .sells
            .iter()
            .map(|line| VendorLineQuoteView {
                item: line.item,
                amount: line.amount,
                total: line.total,
                merge_key: line.merge_key,
            })
            .collect(),
        currencies: quote
            .currencies
            .iter()
            .map(|c| VendorCurrencyQuoteView {
                wcid: c.wcid,
                name: c.name.clone(),
                current: c.current,
                projected: c.projected,
            })
            .collect(),
        affordable: quote.affordable,
    }
}

pub(crate) fn project_vendor_preview_result(
    vendor: Guid,
    outcome: VendorPreviewOutcome,
) -> VendorPreviewView {
    VendorPreviewView {
        // The v1 response has always used 0 because the reply already identifies the request.
        sequence: 0,
        vendor,
        outcome: match outcome {
            VendorPreviewOutcome::Ready { draft, quote, fill } => VendorPreviewOutcomeView::Ready {
                quote: project_vendor_draft_quote(&quote),
                fill: fill.map(|details| VendorFillView {
                    draft: draft.into(),
                    details,
                }),
            },
            VendorPreviewOutcome::Rejected { reason } => {
                VendorPreviewOutcomeView::Rejected { reason }
            }
        },
    }
}

pub(crate) fn project_vendor_trade_result(result: &VendorTradeResult) -> VendorTradeResultView {
    VendorTradeResultView {
        sequence: result.sequence,
        vendor: result.vendor,
        sold: result.sold.clone(),
        sale_issue: result.sale_issue.clone(),
        outcome: match &result.outcome {
            VendorTradeOutcome::Completed => VendorTradeOutcomeView::Completed,
            VendorTradeOutcome::Failed { phase, message } => VendorTradeOutcomeView::Failed {
                phase: match phase {
                    VendorTradePhase::Selling => VendorTradePhaseView::Selling,
                    VendorTradePhase::Buying => VendorTradePhaseView::Buying,
                },
                message: message.clone(),
            },
        },
    }
}

pub(crate) fn project_auto_merge_result(result: &AutoMergeResult) -> AutoMergeOutcome {
    match &result.outcome {
        CoreAutoMergeOutcome::Completed { changed } => AutoMergeOutcome {
            status: AutoMergeStatus::Completed,
            slots_freed: result.slots_freed,
            changed: Some(*changed),
            reason: None,
            updated_items: Vec::new(),
            removed_items: Vec::new(),
        },
        CoreAutoMergeOutcome::Rejected(reason) => AutoMergeOutcome {
            status: AutoMergeStatus::Rejected,
            slots_freed: result.slots_freed,
            changed: None,
            reason: Some(reason.clone()),
            updated_items: Vec::new(),
            removed_items: Vec::new(),
        },
        CoreAutoMergeOutcome::Stopped(reason) => AutoMergeOutcome {
            status: AutoMergeStatus::Stopped,
            slots_freed: result.slots_freed,
            changed: None,
            reason: Some(reason.clone()),
            updated_items: Vec::new(),
            removed_items: Vec::new(),
        },
    }
}

pub(crate) fn project_book(book: &holtburger_world::book::BookData) -> BookView {
    BookView {
        author_name: book.author_name.clone(),
        inscription: book.inscription.clone(),
        page_count: book.pages.len(),
        pages: book
            .pages
            .iter()
            .map(|page| BookPageView {
                index: page.index,
                author_name: page.author_name.clone(),
                text: page.page_text.clone(),
            })
            .collect(),
    }
}

/// Projects a `ClientViewEvent` into the semantic ring buffer or live motion feed.
pub fn ingest_client_view_event(log: &EventLog, event: &ClientViewEvent) {
    match event {
        ClientViewEvent::EntityMoved { guid, pos } => {
            log.push_motion(*guid, *pos);
        }
        ClientViewEvent::LifecycleChanged(lifecycle) => {
            match lifecycle {
                ClientLifecycleState::PortalSpace {
                    cause: holtburger_core::ClientWorldActivationCause::Teleport,
                    ..
                } => {
                    log.clear_entity_caches(true);
                }
                ClientLifecycleState::PortalSpace {
                    cause: holtburger_core::ClientWorldActivationCause::InitialEntry,
                    ..
                }
                | ClientLifecycleState::LoggingOut
                | ClientLifecycleState::CharacterSelection { .. }
                | ClientLifecycleState::Exiting { .. } => {
                    log.clear_entity_caches(false);
                }
                _ => {}
            }
            log.push(
                ApiEventTopic::Lifecycle,
                ApiEvent::LifecycleChanged {
                    lifecycle: project_lifecycle(lifecycle),
                },
            );
        }
        ClientViewEvent::BusyStateUpdated { busy } => {
            log.push(
                ApiEventTopic::Busy,
                ApiEvent::BusyStateChanged { busy: *busy },
            );
        }
        ClientViewEvent::BusyOperationFinished { operation, result } => {
            let (succeeded, error, weenie_error, timed_out) = match result {
                BusyOperationResult::Completed { error, parameter } => {
                    let ok = *error == holtburger_protocol::errors::WeenieError::None;
                    let msg = (!ok).then(|| {
                        holtburger_core::errors::format_weenie_error(*error, parameter.as_deref())
                    });
                    let code = (!ok).then(|| format!("{error:?}"));
                    (ok, msg, code, false)
                }
                BusyOperationResult::Failed { message } => {
                    (false, Some(message.clone()), None, false)
                }
                BusyOperationResult::TimedOut => (false, Some("timed out".into()), None, true),
            };
            log.push(
                ApiEventTopic::Busy,
                ApiEvent::BusyOperationFinished {
                    operation: *operation,
                    succeeded,
                    error,
                    weenie_error,
                    timed_out,
                },
            );
        }
        ClientViewEvent::ActiveCharacterConfirmationUpdated { confirmation } => {
            log.push(
                ApiEventTopic::Confirmations,
                ApiEvent::ConfirmationChanged {
                    confirmation: confirmation.as_ref().map(project_confirmation),
                },
            );
        }
        ClientViewEvent::InventoryItemExamined { item_guid } => {
            log.push(
                ApiEventTopic::Inventory,
                ApiEvent::InventoryItemExamined { item: *item_guid },
            );
        }
        ClientViewEvent::WeenieError { error, parameter } => {
            if *error != holtburger_protocol::errors::WeenieError::None
                && !holtburger_core::errors::is_actually_weenie_error(*error)
            {
                return;
            }
            let message =
                holtburger_core::errors::format_weenie_error(*error, parameter.as_deref());
            log.record_inventory_weenie(*error, message.clone());
            log.push(
                ApiEventTopic::Errors,
                ApiEvent::ErrorNotice {
                    source: "weenie".into(),
                    message,
                    weenie_error: (*error != holtburger_protocol::errors::WeenieError::None)
                        .then(|| format!("{error:?}")),
                    item_guid: None,
                },
            );
        }
        ClientViewEvent::ActionResult { source, reason } => {
            let protocol_error = match reason {
                holtburger_core::ActionResultReason::Weenie(error, _)
                | holtburger_core::ActionResultReason::InventoryServerSaveFailed {
                    error, ..
                } => Some(*error),
                _ => None,
            };
            if let Some(error) = protocol_error
                && error != holtburger_protocol::errors::WeenieError::None
                && !holtburger_core::errors::is_actually_weenie_error(error)
            {
                return;
            }
            if let holtburger_core::ActionResultReason::Weenie(error, parameter) = reason {
                let formatted =
                    holtburger_core::errors::format_weenie_error(*error, parameter.as_deref());
                log.record_inventory_weenie(*error, formatted);
            }
            let (mut weenie_error, mut message) = (
                protocol_error
                    .filter(|error| *error != holtburger_protocol::errors::WeenieError::None)
                    .map(|error| format!("{error:?}")),
                holtburger_core::errors::format_action_result_message(reason),
            );
            let mut item_guid = None;
            let error_source = match reason {
                holtburger_core::ActionResultReason::ContainerCloseUnconfirmed => {
                    "container".into()
                }
                holtburger_core::ActionResultReason::InventoryServerSaveFailed {
                    item_guid: raw_guid,
                    error,
                } => {
                    if *error == holtburger_protocol::errors::WeenieError::None {
                        if let Some((paired_err, paired_msg)) = log.take_recent_inventory_weenie() {
                            weenie_error = Some(format!("{paired_err:?}"));
                            message =
                                format!("Inventory save failed for {:?}: {paired_msg}", raw_guid);
                        }
                    } else {
                        log.clear_inventory_weenie();
                    }
                    if raw_guid.is_null() {
                        // Distinguish unattributed `InventoryServerSaveFailed(Guid::NULL)` (e.g.
                        // quest-timer rejection after the fallback FIFO expired) from uncorrelated
                        // wire `WeenieError` notices so `SettlementMatcher::Inventory` still settles.
                        "inventory".into()
                    } else {
                        item_guid = Some(*raw_guid);
                        format!("{source:?}").to_lowercase()
                    }
                }
                _ => format!("{source:?}").to_lowercase(),
            };
            log.push(
                ApiEventTopic::Errors,
                ApiEvent::ErrorNotice {
                    source: error_source,
                    message,
                    weenie_error,
                    item_guid,
                },
            );
        }
        ClientViewEvent::ChatError { message } => {
            log.push(
                ApiEventTopic::Errors,
                ApiEvent::ErrorNotice {
                    source: "chat".into(),
                    message: message.clone(),
                    weenie_error: None,
                    item_guid: None,
                },
            );
        }
        ClientViewEvent::PlayerVitalsUpdated { .. } => {
            log.push(ApiEventTopic::Vitals, ApiEvent::VitalsUpdated);
        }
        ClientViewEvent::PlayerEnchantmentsUpdated { .. } => {
            log.push(ApiEventTopic::Enchantments, ApiEvent::EnchantmentsUpdated);
        }
        ClientViewEvent::PlayerSpellsUpdated { spell_ids } => {
            log.push(
                ApiEventTopic::Spellbook,
                ApiEvent::SpellbookUpdated {
                    spell_ids: spell_ids.clone(),
                },
            );
        }
        ClientViewEvent::CharacterSheetUpdated(_) => {
            log.push(
                ApiEventTopic::CharacterSheet,
                ApiEvent::CharacterSheetUpdated,
            );
        }
        ClientViewEvent::ProgressionFeedback(feedback) => {
            log.push(
                ApiEventTopic::CharacterSheet,
                ApiEvent::ProgressionFeedback {
                    feedback: feedback.into(),
                },
            );
        }
        ClientViewEvent::EntitySpawned { entity } | ClientViewEvent::EntityReplaced { entity } => {
            log.note_entity_spawned(entity.guid);
            log.push(
                ApiEventTopic::EntitiesLifecycle,
                ApiEvent::EntitySpawned {
                    guid: entity.guid,
                    name: entity.name().to_string(),
                    wcid: entity.wcid,
                },
            );
        }
        ClientViewEvent::EntityDespawned { guid } => {
            if log.take_wire_despawn_emission(*guid) {
                log.push(
                    ApiEventTopic::EntitiesLifecycle,
                    ApiEvent::EntityDespawned { guid: *guid },
                );
            }
        }
        ClientViewEvent::EntityFactsChanged(delta) => {
            let (upserted, immediate_despawns) =
                log.filter_entity_facts_delta(&delta.upserts, &delta.removed);
            for guid in immediate_despawns {
                log.push(
                    ApiEventTopic::EntitiesLifecycle,
                    ApiEvent::EntityDespawned { guid },
                );
            }
            let removed = delta.removed.clone();
            if !upserted.is_empty() || !removed.is_empty() {
                log.push(
                    ApiEventTopic::EntitiesFacts,
                    ApiEvent::EntityFactsChanged { upserted, removed },
                );
            }
        }
        ClientViewEvent::EntityHealthUpdated {
            guid,
            health_fraction,
            ..
        } => {
            log.push_health_if_changed(*guid, *health_fraction);
        }
        ClientViewEvent::AppraisalFactsSettled { guid } => {
            log.push(
                ApiEventTopic::Appraisal,
                ApiEvent::AppraisalCompleted {
                    guid: *guid,
                    facts_only: true,
                    status: AppraisalStatus::FactsOnly,
                    reason: None,
                    inspection: None,
                },
            );
        }
        ClientViewEvent::ObjectInspectionResult(result) => {
            let (status, reason, inspection) = match &result.outcome {
                holtburger_world::inspection::ObjectInspectionOutcome::Ready { inspection } => (
                    AppraisalStatus::Ready,
                    None,
                    Some(project_object_inspection(inspection)),
                ),
                holtburger_world::inspection::ObjectInspectionOutcome::Rejected => {
                    (AppraisalStatus::Rejected, None, None)
                }
                holtburger_world::inspection::ObjectInspectionOutcome::Missing => {
                    (AppraisalStatus::Missing, None, None)
                }
                holtburger_world::inspection::ObjectInspectionOutcome::Unavailable { reason } => {
                    (AppraisalStatus::Unavailable, Some(reason.clone()), None)
                }
            };
            log.push(
                ApiEventTopic::Appraisal,
                ApiEvent::AppraisalCompleted {
                    guid: result.guid,
                    facts_only: false,
                    status,
                    reason,
                    inspection,
                },
            );
        }
        ClientViewEvent::CombatFeedback(feedback) => {
            log.push(
                ApiEventTopic::Combat,
                ApiEvent::CombatFeedback {
                    detail: project_combat_feedback(feedback),
                },
            );
        }
        ClientViewEvent::CombatModeUpdated { mode } => {
            log.push(
                ApiEventTopic::Combat,
                ApiEvent::CombatModeUpdated {
                    mode: crate::engine::format_combat_mode(*mode).into(),
                },
            );
        }
        ClientViewEvent::CombatStatusUpdated(status) => {
            log.push(
                ApiEventTopic::Combat,
                ApiEvent::CombatStatusUpdated {
                    state: status.state,
                    target: status.desired.map(|d| d.target),
                },
            );
        }
        ClientViewEvent::SpellCastTargetUpdated { target } => {
            log.push(
                ApiEventTopic::Magic,
                ApiEvent::SpellCastTargetUpdated { target: *target },
            );
        }
        ClientViewEvent::ItemUseFinished(finished) => {
            log.push(
                ApiEventTopic::Crafting,
                ApiEvent::ItemUseFinished {
                    sequence: finished.sequence,
                    outcome: project_item_use_completion(&finished.outcome),
                },
            );
        }
        ClientViewEvent::SalvageSubmitted(submitted) => {
            log.push(
                ApiEventTopic::Crafting,
                ApiEvent::SalvageSubmitted {
                    sequence: submitted.sequence,
                    outcome: project_salvage_submit_outcome(&submitted.outcome),
                },
            );
        }
        ClientViewEvent::AutoMergeFinished(result) => {
            log.push(
                ApiEventTopic::Inventory,
                ApiEvent::AutoMergeFinished {
                    outcome: project_auto_merge_result(result),
                },
            );
        }
        ClientViewEvent::TradeStateUpdated(trade) => {
            log.push(
                ApiEventTopic::Trade,
                ApiEvent::TradeUpdated {
                    trade: project_trade(trade),
                },
            );
        }
        ClientViewEvent::VendorApproached { vendor } => {
            log.push(
                ApiEventTopic::Vendor,
                ApiEvent::VendorUpdated {
                    vendor: Some(project_vendor(vendor)),
                },
            );
        }
        ClientViewEvent::VendorStateUpdated { vendor } => {
            log.push(
                ApiEventTopic::Vendor,
                ApiEvent::VendorUpdated {
                    vendor: vendor.as_ref().map(project_vendor),
                },
            );
        }
        ClientViewEvent::VendorTradeFinished(result) => {
            log.push(
                ApiEventTopic::Vendor,
                ApiEvent::VendorTradeFinished {
                    result: project_vendor_trade_result(result),
                },
            );
        }
        ClientViewEvent::HousingUpdated(snapshot) => {
            log.push(
                ApiEventTopic::Housing,
                ApiEvent::HousingUpdated {
                    housing: Box::new(snapshot.into()),
                },
            );
        }
        ClientViewEvent::HousingCrystalReceived(crystal) => {
            log.push(
                ApiEventTopic::Housing,
                ApiEvent::HousingCrystalOpened {
                    crystal: crystal.clone(),
                },
            );
        }
        ClientViewEvent::HousingPaymentFinished(result) => {
            log.push(
                ApiEventTopic::Housing,
                ApiEvent::HousingPaymentFinished {
                    result: result.into(),
                },
            );
        }
        ClientViewEvent::HousingManagementFinished(result) => {
            log.push(
                ApiEventTopic::Housing,
                ApiEvent::HousingManagementFinished {
                    result: result.clone(),
                },
            );
        }
        ClientViewEvent::WorldContainerClosed { guid } => {
            log.push(
                ApiEventTopic::Inventory,
                ApiEvent::WorldContainerClosed { guid: *guid },
            );
        }
        ClientViewEvent::Chat {
            speaker, message, ..
        } => {
            log.push(
                ApiEventTopic::Chat,
                ApiEvent::Chat {
                    channel: "say".into(),
                    speaker: Some(project_speaker(speaker)),
                    message: message.clone(),
                    chat_type_id: None,
                },
            );
        }
        ClientViewEvent::Tell {
            speaker, message, ..
        } => {
            log.push(
                ApiEventTopic::Chat,
                ApiEvent::Tell {
                    speaker: project_speaker(speaker),
                    message: message.clone(),
                },
            );
        }
        ClientViewEvent::ChannelMessage {
            channel,
            speaker,
            message,
        } => {
            log.push(
                ApiEventTopic::Chat,
                ApiEvent::ChannelMessage {
                    channel: channel.kind,
                    speaker: project_speaker(speaker),
                    message: message.clone(),
                },
            );
        }
        ClientViewEvent::Emote { speaker, text } => {
            log.push(
                ApiEventTopic::Chat,
                ApiEvent::Chat {
                    channel: "emote".into(),
                    speaker: Some(project_speaker(speaker)),
                    message: text.clone(),
                    chat_type_id: None,
                },
            );
        }
        ClientViewEvent::SoulEmote { speaker, text } => {
            log.push(
                ApiEventTopic::Chat,
                ApiEvent::Chat {
                    channel: "soul-emote".into(),
                    speaker: Some(project_speaker(speaker)),
                    message: text.clone(),
                    chat_type_id: None,
                },
            );
        }
        ClientViewEvent::ServerMessage {
            message,
            chat_type,
            combat_outcome,
        } => {
            let channel = match chat_type.known() {
                Some(ChatMessageType::Craft) => "craft",
                Some(ChatMessageType::Salvaging) => "salvaging",
                Some(
                    ChatMessageType::Combat
                    | ChatMessageType::CombatEnemy
                    | ChatMessageType::CombatSelf,
                ) => "combat",
                Some(ChatMessageType::Magic | ChatMessageType::Spellcasting) => "magic",
                Some(ChatMessageType::Advancement) => "advancement",
                Some(ChatMessageType::Appraisal) => "appraisal",
                Some(ChatMessageType::Recall) => "recall",
                _ => "system",
            };
            log.push(
                ApiEventTopic::Chat,
                ApiEvent::Chat {
                    channel: channel.into(),
                    speaker: None,
                    message: message.clone(),
                    chat_type_id: Some(chat_type.raw()),
                },
            );
            if let Some(outcome) = combat_outcome {
                let detail = match outcome {
                    ServerTextCombatOutcome::Outgoing {
                        kind:
                            ServerTextCombatOutcomeKind::Damage {
                                amount,
                                critical_hit,
                            },
                        ..
                    } => CombatFeedbackDetail::SpellDamage {
                        amount: *amount,
                        critical_hit: *critical_hit,
                        message: message.clone(),
                    },
                    ServerTextCombatOutcome::Outgoing {
                        kind: ServerTextCombatOutcomeKind::Resisted,
                        ..
                    } => CombatFeedbackDetail::SpellResisted {
                        self_resisted: false,
                        message: message.clone(),
                    },
                    ServerTextCombatOutcome::SelfSpellResisted { .. } => {
                        CombatFeedbackDetail::SpellResisted {
                            self_resisted: true,
                            message: message.clone(),
                        }
                    }
                };
                log.push(ApiEventTopic::Combat, ApiEvent::CombatFeedback { detail });
            }
        }
        ClientViewEvent::TransientString { message } => {
            // Servers emit `CommunicationTransientString` right before reasonless
            // `InventoryServerSaveFailed(item, None)` on encumbered/not-found paths; clear any
            // older paired `WeenieError` so it is never misattributed to the next failure.
            log.clear_inventory_weenie();
            log.push(
                ApiEventTopic::Chat,
                ApiEvent::Chat {
                    channel: "system".into(),
                    speaker: None,
                    message: message.clone(),
                    chat_type_id: None,
                },
            );
        }
        ClientViewEvent::PopupString { message } => {
            log.push(
                ApiEventTopic::Chat,
                ApiEvent::Chat {
                    channel: "system".into(),
                    speaker: None,
                    message: message.clone(),
                    chat_type_id: None,
                },
            );
        }
        ClientViewEvent::FellowshipStateUpdated { .. } => {
            log.push(
                ApiEventTopic::Social,
                ApiEvent::SocialUpdated {
                    section: "fellowship".into(),
                },
            );
        }
        ClientViewEvent::AllegianceUpdated(_) => {
            log.push(
                ApiEventTopic::Social,
                ApiEvent::SocialUpdated {
                    section: "allegiance".into(),
                },
            );
        }
        ClientViewEvent::FriendsStateUpdated { .. } => {
            log.push(
                ApiEventTopic::Social,
                ApiEvent::SocialUpdated {
                    section: "friends".into(),
                },
            );
        }
        ClientViewEvent::SquelchStateUpdated { .. } => {
            log.push(
                ApiEventTopic::Social,
                ApiEvent::SocialUpdated {
                    section: "squelch".into(),
                },
            );
        }
        ClientViewEvent::ContractsStateUpdated { .. } => {
            log.push(
                ApiEventTopic::Social,
                ApiEvent::SocialUpdated {
                    section: "contracts".into(),
                },
            );
        }
        ClientViewEvent::LocalNavigationFinished(finished) => {
            log.push(
                ApiEventTopic::Movement,
                ApiEvent::NavigationFinished {
                    finished: *finished,
                },
            );
        }
        ClientViewEvent::TargetedJumpFinished(finished) => {
            log.push(
                ApiEventTopic::Movement,
                ApiEvent::JumpFinished {
                    finished: *finished,
                },
            );
        }
        ClientViewEvent::TeleportStarted { sequence } => {
            log.push(
                ApiEventTopic::Movement,
                ApiEvent::TeleportStarted {
                    sequence: *sequence,
                },
            );
        }
        ClientViewEvent::ForcedReposition { guid, pos, .. } => {
            log.push(
                ApiEventTopic::Movement,
                ApiEvent::ForcedReposition {
                    guid: *guid,
                    position: *pos,
                },
            );
        }
        ClientViewEvent::AutomationPausedChanged(paused) => {
            log.push(
                ApiEventTopic::Automation,
                ApiEvent::AutomationPausedChanged { paused: *paused },
            );
        }
        ClientViewEvent::EntityBookOpened { guid, name, book } => {
            log.push(
                ApiEventTopic::Books,
                ApiEvent::BookOpened {
                    guid: *guid,
                    name: name.clone(),
                    book: project_book(book),
                },
            );
        }
        ClientViewEvent::EntityBookUpdated { guid, book } => {
            log.push(
                ApiEventTopic::Books,
                ApiEvent::BookPageUpdated {
                    guid: *guid,
                    book: project_book(book),
                },
            );
        }
        ClientViewEvent::SummonEnded {
            guid, owner, cause, ..
        } => {
            log.push(
                ApiEventTopic::Magic,
                ApiEvent::SummonEnded {
                    guid: *guid,
                    owner: *owner,
                    cause: *cause,
                },
            );
        }
        ClientViewEvent::DynamicSoundCue(cue) => {
            log.push(
                ApiEventTopic::Audio,
                ApiEvent::SoundCue {
                    guid: cue.guid,
                    sound_id: cue.sound_id,
                    volume: cue.volume,
                },
            );
        }
        ClientViewEvent::CustomOpcode {
            kind,
            opcode,
            payload,
        } => {
            log.push(
                ApiEventTopic::CustomOpcodes,
                ApiEvent::CustomOpcode {
                    envelope: *kind,
                    opcode: *opcode,
                    data_base64: base64::engine::general_purpose::STANDARD.encode(payload),
                },
            );
        }
        ClientViewEvent::ItemUseResult(result) => match &result.outcome {
            holtburger_core::client::item_use::ItemUseOutcome::Rejected { reason } => {
                log.push(
                    ApiEventTopic::Busy,
                    ApiEvent::ItemUseFinished {
                        sequence: result.sequence,
                        outcome: ItemUseCompletionView::Rejected {
                            reason: reason.clone(),
                        },
                    },
                );
            }
            holtburger_core::client::item_use::ItemUseOutcome::ConsequenceChanged { .. } => {
                log.push(
                    ApiEventTopic::Busy,
                    ApiEvent::ItemUseFinished {
                        sequence: result.sequence,
                        outcome: ItemUseCompletionView::Rejected {
                            reason: "Item use consequence changed before dispatch.".into(),
                        },
                    },
                );
            }
            holtburger_core::client::item_use::ItemUseOutcome::Executed => {}
        },
        // Presentation-only, internal, or snapshot-redundant events intentionally not projected
        // onto the Live API semantic ring buffer. Exhaustive matching guarantees newly added
        // `ClientViewEvent` variants force a conscious projection decision at compile time.
        ClientViewEvent::LockFeedback(_)
        | ClientViewEvent::BarberUpdated(_)
        | ClientViewEvent::BarberPreview(_)
        | ClientViewEvent::DeathLocations(_)
        | ClientViewEvent::HousingPaymentPreview(_)
        | ClientViewEvent::ProgressionEvaluated { .. }
        | ClientViewEvent::SpellInspectionContext(_)
        | ClientViewEvent::SpellInspectionResult(_)
        | ClientViewEvent::SalvagePreview(_)
        | ClientViewEvent::ItemUseTargetResult(_)
        | ClientViewEvent::InventoryPreview(_)
        | ClientViewEvent::EntityCollisionDisabled(_)
        | ClientViewEvent::ApplicationSnapshot(_)
        | ClientViewEvent::PlayerVisualCaptureChanged(_)
        | ClientViewEvent::MapTeleportCapabilityChanged(_)
        | ClientViewEvent::RecallDestinationsChanged(_)
        | ClientViewEvent::CharacterMotionFeedback(_)
        | ClientViewEvent::PreciseJumpEvaluation(_)
        | ClientViewEvent::PreciseJumpTransactionFeedback(_)
        | ClientViewEvent::EntitySelectionQueryResult(_)
        | ClientViewEvent::CharacterMotionCapabilitiesUpdated { .. }
        | ClientViewEvent::LocalPlayerEstablished { .. }
        | ClientViewEvent::StatusUpdate { .. }
        | ClientViewEvent::PlayerOptionsUpdated { .. }
        | ClientViewEvent::EntityCombatObserved { .. }
        | ClientViewEvent::EntityIdentified { .. }
        | ClientViewEvent::ObjectPreviewResult(_)
        | ClientViewEvent::EntityPropertiesUpdated { .. }
        | ClientViewEvent::EntityKinematicsUpdated { .. }
        | ClientViewEvent::EntityMotionUpdated { .. }
        | ClientViewEvent::RuntimeBodySnapshot { .. }
        | ClientViewEvent::RuntimeBodyUpserted { .. }
        | ClientViewEvent::RuntimeBodiesAdvanced { .. }
        | ClientViewEvent::RuntimeBodyRemoved { .. }
        | ClientViewEvent::RuntimeBodiesReset { .. }
        | ClientViewEvent::DynamicEntity(_)
        | ClientViewEvent::DynamicScriptCue(_)
        | ClientViewEvent::EntityUseFeedback(_)
        | ClientViewEvent::Camera(_)
        | ClientViewEvent::PresentationTick { .. }
        | ClientViewEvent::CameraStarted(_)
        | ClientViewEvent::PresentationDiscontinuity { .. }
        | ClientViewEvent::PlayerGroundedUpdated { .. }
        | ClientViewEvent::SelfMovementKinematicsUpdated { .. }
        | ClientViewEvent::LocalMovementDisplaced
        | ClientViewEvent::ServerTimeUpdated { .. }
        | ClientViewEvent::SocialMotionReadyUpdated { .. }
        | ClientViewEvent::LocalMotionFeedback { .. }
        | ClientViewEvent::ContractMembershipChanged(_)
        | ClientViewEvent::FellowshipActivity { .. }
        | ClientViewEvent::ItemManaResponse { .. }
        | ClientViewEvent::CharacterList(_)
        | ClientViewEvent::CharacterManagementChanged(_)
        | ClientViewEvent::CharacterManagementResponse { .. }
        | ClientViewEvent::CharacterDeleteResponse
        | ClientViewEvent::CharacterEnterWorldServerReady
        | ClientViewEvent::PlayerEntered { .. }
        | ClientViewEvent::WorldNameUpdated(_)
        | ClientViewEvent::PingResponse
        | ClientViewEvent::LogMessage(_)
        | ClientViewEvent::EntityDebugInfoSnapshot { .. }
        | ClientViewEvent::ConnectionUpdated(_)
        | ClientViewEvent::LocalMovementTargetsUpdated(_)
        | ClientViewEvent::LocalLocomotionActiveChanged(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_common::position::WorldPosition;
    use holtburger_core::client::entity_facts::ClientEntityDelta;
    use holtburger_world::entity::Entity;

    fn make_contained_facts(guid: Guid, parent: Guid, slot_index: u32) -> ClientEntityFacts {
        let mut world = holtburger_world::WorldState::synthetic();
        world.player.guid = parent;
        world
            .entities
            .insert(Entity::new(parent, "Hero".into(), WorldPosition::default()));
        world
            .entities
            .insert(Entity::new(guid, "Item".into(), WorldPosition::default()));
        let mut facts = world.client_entity_facts(guid).unwrap().unwrap();
        facts.owned_by_player = true;
        facts.location = EntityStorageLocation::Contained {
            parent_guid: parent,
            slot: StorageSlot::Item { index: slot_index },
        };
        facts
    }

    #[test]
    fn slot_index_shift_suppresses_facts_churn_and_semantic_removal_dedupes_delayed_despawn() {
        let log = EventLog::new();
        let player = Guid(0x5000_0001);
        let item = Guid(0x8000_0010);
        let sibling = Guid(0x8000_0011);

        ingest_client_view_event(
            &log,
            &ClientViewEvent::EntitySpawned {
                entity: Box::new(Entity::new(
                    item,
                    "Acid Infusion".into(),
                    WorldPosition::default(),
                )),
            },
        );
        ingest_client_view_event(
            &log,
            &ClientViewEvent::EntityFactsChanged(ClientEntityDelta {
                projectile_supply: None,
                player: None,
                world_container: None,
                upserts: vec![
                    make_contained_facts(item, player, 0),
                    make_contained_facts(sibling, player, 1),
                ],
                removed: Vec::new(),
            }),
        );

        let seq_before_shift = log.latest_seq();
        // Pure slot index shift (1 -> 2) on sibling emits zero Live API events.
        ingest_client_view_event(
            &log,
            &ClientViewEvent::EntityFactsChanged(ClientEntityDelta {
                projectile_supply: None,
                player: None,
                world_container: None,
                upserts: vec![make_contained_facts(sibling, player, 2)],
                removed: Vec::new(),
            }),
        );
        assert!(log.read_since(seq_before_shift, None, 10).events.is_empty());

        // Immediate semantic removal emits EntityDespawned once right away.
        let seq_before_remove = log.latest_seq();
        ingest_client_view_event(
            &log,
            &ClientViewEvent::EntityFactsChanged(ClientEntityDelta {
                projectile_supply: None,
                player: None,
                world_container: None,
                upserts: Vec::new(),
                removed: vec![item],
            }),
        );
        let removed_events = log.read_since(seq_before_remove, None, 10).events;
        assert!(removed_events.iter().any(|env| matches!(
            env.event,
            ApiEvent::EntityDespawned { guid } if guid == item
        )));

        // Delayed 25s wire retention eviction must NOT emit a duplicate EntityDespawned.
        let seq_before_delayed = log.latest_seq();
        ingest_client_view_event(&log, &ClientViewEvent::EntityDespawned { guid: item });
        assert!(
            log.read_since(seq_before_delayed, None, 10)
                .events
                .is_empty(),
            "delayed cache eviction after semantic removal must be suppressed"
        );
    }

    #[test]
    fn dynamic_sound_cue_ingests_on_audio_topic() {
        let log = EventLog::new();
        let emitter = Guid(0x8000_5555);
        ingest_client_view_event(
            &log,
            &ClientViewEvent::DynamicSoundCue(holtburger_core::ClientDynamicSoundCue {
                guid: emitter,
                generation: 1,
                world_generation: 3,
                sound_id: 0x9C,
                volume: 1.0,
            }),
        );
        let audio_topics = std::collections::HashSet::from([ApiEventTopic::Audio]);
        let page = log.read_since(0, Some(&audio_topics), 10);
        assert_eq!(page.events.len(), 1);
        assert_eq!(page.events[0].topic, ApiEventTopic::Audio);
        assert_eq!(
            page.events[0].event,
            ApiEvent::SoundCue {
                guid: emitter,
                sound_id: 0x9C,
                volume: 1.0,
            }
        );
    }

    #[test]
    fn server_message_projects_chat_type_id_and_spell_combat_outcomes() {
        let log = EventLog::new();
        let magic_type = ChatMessageType::Magic as u32;
        ingest_client_view_event(
            &log,
            &ClientViewEvent::ServerMessage {
                message: "You resist the spell cast by Hollow Minion.".into(),
                chat_type: magic_type.into(),
                combat_outcome: Some(ServerTextCombatOutcome::SelfSpellResisted {
                    world_generation: 1,
                }),
            },
        );
        let page = log.read_since(0, None, 10);
        assert_eq!(page.events.len(), 2);
        assert_eq!(
            page.events[0].event,
            ApiEvent::Chat {
                channel: "magic".into(),
                speaker: None,
                message: "You resist the spell cast by Hollow Minion.".into(),
                chat_type_id: Some(magic_type),
            }
        );
        assert_eq!(
            page.events[1].event,
            ApiEvent::CombatFeedback {
                detail: CombatFeedbackDetail::SpellResisted {
                    self_resisted: true,
                    message: "You resist the spell cast by Hollow Minion.".into(),
                },
            }
        );
    }

    #[test]
    fn inventory_save_failed_filters_refuse_emote_and_populates_structured_fields() {
        let log = EventLog::new();
        let item = Guid(0x8000_1234);

        // TradeAiRefuseEmote is filtered as non-error; InventoryItemExamined projects on Inventory.
        ingest_client_view_event(
            &log,
            &ClientViewEvent::ActionResult {
                source: holtburger_core::ActionResultSource::Wire,
                reason: holtburger_core::ActionResultReason::InventoryServerSaveFailed {
                    item_guid: item,
                    error: holtburger_protocol::errors::WeenieError::TradeAiRefuseEmote,
                },
            },
        );
        assert_eq!(log.read_since(0, None, 10).events.len(), 0);

        ingest_client_view_event(
            &log,
            &ClientViewEvent::InventoryItemExamined { item_guid: item },
        );
        ingest_client_view_event(
            &log,
            &ClientViewEvent::ActionResult {
                source: holtburger_core::ActionResultSource::Wire,
                reason: holtburger_core::ActionResultReason::InventoryServerSaveFailed {
                    item_guid: item,
                    error:
                        holtburger_protocol::errors::WeenieError::YouHaveSolvedThisQuestTooRecently,
                },
            },
        );
        ingest_client_view_event(
            &log,
            &ClientViewEvent::ItemUseResult(holtburger_core::client::item_use::ItemUseResult {
                sequence: 7,
                outcome: holtburger_core::client::item_use::ItemUseOutcome::Rejected {
                    reason: "An inventory change is still pending.".into(),
                },
            }),
        );

        let page = log.read_since(0, None, 10);
        assert_eq!(page.events.len(), 3);
        assert_eq!(
            page.events[0].event,
            ApiEvent::InventoryItemExamined { item }
        );
        assert_eq!(
            page.events[1].event,
            ApiEvent::ErrorNotice {
                source: "wire".into(),
                message:
                    "Inventory save failed for 0x80001234: You have solved this quest too recently."
                        .into(),
                weenie_error: Some("YouHaveSolvedThisQuestTooRecently".into()),
                item_guid: Some(item),
            }
        );
        assert_eq!(
            page.events[2].event,
            ApiEvent::ItemUseFinished {
                sequence: 7,
                outcome: ItemUseCompletionView::Rejected {
                    reason: "An inventory change is still pending.".into(),
                },
            }
        );
    }

    #[test]
    fn inventory_save_failed_pairs_only_inventory_weenie_errors_and_tags_null_guid() {
        use holtburger_core::{ActionResultReason, ActionResultSource};
        use holtburger_protocol::errors::WeenieError;

        let log = EventLog::new();
        let item_a = Guid(0x8000_0001);
        let item_b = Guid(0x8000_0002);
        let item_c = Guid(0x8000_0003);
        let item_d = Guid(0x8000_0004);

        // 1. WeenieError(YoureTooBusy) pairs with immediately following reasonless save failure.
        ingest_client_view_event(
            &log,
            &ClientViewEvent::ActionResult {
                source: ActionResultSource::Wire,
                reason: ActionResultReason::Weenie(WeenieError::YoureTooBusy, None),
            },
        );
        ingest_client_view_event(
            &log,
            &ClientViewEvent::ActionResult {
                source: ActionResultSource::Wire,
                reason: ActionResultReason::InventoryServerSaveFailed {
                    item_guid: item_a,
                    error: WeenieError::None,
                },
            },
        );

        // 2. Parameterized WeenieErrorWithString (TradeAiDoesntWant) preserves formatted message.
        ingest_client_view_event(
            &log,
            &ClientViewEvent::ActionResult {
                source: ActionResultSource::Wire,
                reason: ActionResultReason::Weenie(
                    WeenieError::TradeAiDoesntWant,
                    Some("Archmage".into()),
                ),
            },
        );
        ingest_client_view_event(
            &log,
            &ClientViewEvent::ActionResult {
                source: ActionResultSource::Wire,
                reason: ActionResultReason::InventoryServerSaveFailed {
                    item_guid: item_b,
                    error: WeenieError::None,
                },
            },
        );

        // 3. Unrelated WeenieError (YourSpellFizzled) must NOT be stolen by save failure.
        ingest_client_view_event(
            &log,
            &ClientViewEvent::ActionResult {
                source: ActionResultSource::Wire,
                reason: ActionResultReason::Weenie(WeenieError::YourSpellFizzled, None),
            },
        );
        ingest_client_view_event(
            &log,
            &ClientViewEvent::ActionResult {
                source: ActionResultSource::Wire,
                reason: ActionResultReason::InventoryServerSaveFailed {
                    item_guid: item_c,
                    error: WeenieError::None,
                },
            },
        );

        // 4. TransientString clears any stale busy error before a reasonless save failure.
        ingest_client_view_event(
            &log,
            &ClientViewEvent::ActionResult {
                source: ActionResultSource::Wire,
                reason: ActionResultReason::Weenie(WeenieError::YoureTooBusy, None),
            },
        );
        ingest_client_view_event(
            &log,
            &ClientViewEvent::TransientString {
                message: "Source item not found!".into(),
            },
        );
        ingest_client_view_event(
            &log,
            &ClientViewEvent::ActionResult {
                source: ActionResultSource::Wire,
                reason: ActionResultReason::InventoryServerSaveFailed {
                    item_guid: item_d,
                    error: WeenieError::None,
                },
            },
        );

        // 5. Guid::NULL save failure tags `source: "inventory"` so SettlementMatcher still settles.
        ingest_client_view_event(
            &log,
            &ClientViewEvent::ActionResult {
                source: ActionResultSource::Wire,
                reason: ActionResultReason::InventoryServerSaveFailed {
                    item_guid: Guid::NULL,
                    error: WeenieError::YouHaveSolvedThisQuestTooRecently,
                },
            },
        );

        let errors: Vec<_> = log
            .read_since(0, None, 20)
            .events
            .into_iter()
            .filter_map(|env| match env.event {
                ApiEvent::ErrorNotice {
                    source,
                    message,
                    weenie_error,
                    item_guid,
                } => Some((source, message, weenie_error, item_guid)),
                _ => None,
            })
            .collect();

        // Check item_a paired YoureTooBusy.
        let err_a = errors.iter().find(|e| e.3 == Some(item_a)).unwrap();
        assert_eq!(err_a.0, "wire");
        assert_eq!(err_a.2.as_deref(), Some("YoureTooBusy"));
        assert!(err_a.1.contains("You're too busy!"));

        // Check item_b paired parameterized TradeAiDoesntWant.
        let err_b = errors.iter().find(|e| e.3 == Some(item_b)).unwrap();
        assert_eq!(err_b.2.as_deref(), Some("TradeAiDoesntWant"));
        assert!(err_b.1.contains("Archmage"), "got: {}", err_b.1);

        // Check item_c did NOT steal YourSpellFizzled.
        let err_c = errors.iter().find(|e| e.3 == Some(item_c)).unwrap();
        assert_eq!(err_c.2, None);

        // Check item_d did NOT steal stale YoureTooBusy after TransientString.
        let err_d = errors.iter().find(|e| e.3 == Some(item_d)).unwrap();
        assert_eq!(err_d.2, None);

        // Check Guid::NULL save failure uses `source: "inventory"` with `item_guid: None`.
        let err_null = errors.iter().find(|e| e.0 == "inventory").unwrap();
        assert_eq!(err_null.3, None);
        assert_eq!(
            err_null.2.as_deref(),
            Some("YouHaveSolvedThisQuestTooRecently")
        );
    }

    #[test]
    fn portal_space_preserves_owned_last_facts_so_sibling_slot_shift_stays_suppressed() {
        let log = EventLog::new();
        let pack = Guid(0x5000_0001);
        let boots = Guid(0x810b_d960);
        let world_npc = Guid(0x7000_0001);

        let mut npc_facts = make_contained_facts(world_npc, pack, 0);
        npc_facts.owned_by_player = false;
        npc_facts.location = EntityStorageLocation::None;

        ingest_client_view_event(
            &log,
            &ClientViewEvent::EntityFactsChanged(ClientEntityDelta {
                projectile_supply: None,
                player: None,
                world_container: None,
                upserts: vec![make_contained_facts(boots, pack, 2), npc_facts.clone()],
                removed: Vec::new(),
            }),
        );
        ingest_client_view_event(
            &log,
            &ClientViewEvent::LifecycleChanged(ClientLifecycleState::PortalSpace {
                world_generation: 2,
                cause: holtburger_core::ClientWorldActivationCause::Teleport,
            }),
        );
        let seq_after_portal = log.latest_seq();

        // Sibling prepend shifts carried boots from slot 2 -> 3 after portal arrival: must be
        // suppressed as a pure slot-index shift rather than emitting a spurious upsert.
        ingest_client_view_event(
            &log,
            &ClientViewEvent::EntityFactsChanged(ClientEntityDelta {
                projectile_supply: None,
                player: None,
                world_container: None,
                upserts: vec![make_contained_facts(boots, pack, 3)],
                removed: Vec::new(),
            }),
        );
        let events_after_shift = log.read_since(seq_after_portal, None, 10).events;
        assert!(
            events_after_shift.is_empty(),
            "post-portal slot shift on owned item must not emit EntityFactsChanged, got: {events_after_shift:?}"
        );

        // Non-owned world NPC was cleared on PortalSpace, so re-observing it still emits.
        ingest_client_view_event(
            &log,
            &ClientViewEvent::EntityFactsChanged(ClientEntityDelta {
                projectile_supply: None,
                player: None,
                world_container: None,
                upserts: vec![npc_facts],
                removed: Vec::new(),
            }),
        );
        let events_after_npc = log.read_since(seq_after_portal, None, 10).events;
        assert_eq!(events_after_npc.len(), 1);

        // InitialEntry begins a fresh character session, so owned entries must be cleared.
        ingest_client_view_event(
            &log,
            &ClientViewEvent::LifecycleChanged(ClientLifecycleState::PortalSpace {
                world_generation: 3,
                cause: holtburger_core::ClientWorldActivationCause::InitialEntry,
            }),
        );
        assert!(log.latest_entity_facts(boots).is_none());
    }
}
