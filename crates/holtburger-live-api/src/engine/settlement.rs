//! Command submission, semantic event-stream settlement, and carried-item diffing.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use holtburger_common::Guid;
use holtburger_common::properties::{EquipMask, ObjectDescriptionFlag, WorldObjectExt as _};
use holtburger_core::client::inventory_plan::InventoryTarget;
use holtburger_core::{BusyOperationKind, ClientCommand, CommandAdmission};
use holtburger_world::context::WorldContextExt as _;
use holtburger_world::entity_classification::{EntityClass, classify_entity};
use holtburger_world::entity_facts::{EntityStorageLocation, StorageCoverage};
use holtburger_world::progression::{ProgressionTargetState, StatTarget};
use holtburger_world::state::storage::{PackEntryKind, StorageLocation, StorageSlot};
use tokio::sync::broadcast;

use super::projections::{
    build_inventory_item_view, combat_mode_spec_to_core, count_satisfied_equipment_bindings,
    format_combat_mode,
};
use super::{
    LiveApiEngine, accepted_unsettled, map_rejection, settled_response, timed_out_response,
};
use crate::event_log::project_lifecycle;
use crate::hooks::{ApiError, ApiResult};
use crate::housing_views::{
    HousingManagementOutcomeView, HousingManagementResultView, HousingPaymentOutcomeView,
    HousingPaymentResultView, HousingQueryOutcome,
};
use crate::sheet_views::{CharacterTitleOutcome, ProgressionFeedbackView, ProgressionOutcome};
use crate::types::{
    ApiCommand, ApiEvent, ApiEventEnvelope, AppraisalOutcome, BookPageOutcome,
    BusyOperationOutcome, CloseContainerOutcome, CombatModeOutcome, CommandOutcome,
    CommandResponse, DEFAULT_RECALL_WAIT_TIMEOUT_MS, DEFAULT_WAIT_TIMEOUT_MS, EquipmentBindingSpec,
    EquipmentSetOutcome, InventoryItemDeltaView, InventoryItemView, InventoryOutcome,
    ItemUseCompletionView, ItemUseOutcome, LifecycleOutcome, LifecyclePhase, LifecyclePhaseView,
    RemovedInventoryItemView, WaitPolicy, WaitUntil,
};

const PENDING_SPAWN_DRAIN_CAP: Duration = Duration::from_millis(750);
const WORLD_CONTAINER_SPAWN_DRAIN_CAP: Duration = Duration::from_millis(1_500);
const VENDOR_OPEN_DRAIN_CAP: Duration = Duration::from_millis(2_500);
const DOOR_OPEN_DRAIN_CAP: Duration = Duration::from_millis(600);
const DOOR_OPEN_POLL_INTERVAL: Duration = Duration::from_millis(25);
const PORTAL_USE_DRAIN_CAP: Duration = Duration::from_millis(400);
const RECALL_LIFECYCLE_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Mutually exclusive post-`UseDone` world transition expected for a `use-entity` command.
///
/// All creatures (NPCs, vendors, monsters, players) carry `ItemsCapacity` and therefore report
/// `StorageCoverage::Container`. Vendors are classified first for `drain_vendor_open`; non-vendor
/// creatures return `None` so interacting with talking/quest NPCs is never treated as a failed
/// world-container open. Non-creature entities qualify as `WorldContainer` only when they are
/// corpses or container-classified / `OPENABLE` storage objects (chests, quest containers, ground
/// packs).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum UseEntityExpectation {
    #[default]
    None,
    Vendor,
    Portal,
    WorldContainer,
    Door,
}

/// Slot-index-free item placement shared between `WorldState` and `ClientEntityFacts` snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemPlacement {
    World,
    Contained { parent: Guid },
    Equipped { mask: Option<EquipMask> },
}

/// Authoritative item placement and stack state captured before/after an `Inventory` command so
/// unrelated `EntityFactsChanged` upserts (sibling slot shifts, concurrent appraisals, vendor/trade
/// flag toggles) never settle a command before the server confirms or rejects the requested change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InventoryItemSnapshot {
    placement: ItemPlacement,
    owned_by_player: bool,
    stack_count: Option<u32>,
}

impl InventoryItemSnapshot {
    fn from_world(world: &holtburger_world::WorldState, item: Guid) -> Self {
        let placement = match world.storage_location(item) {
            None => ItemPlacement::World,
            Some(StorageLocation::Contained { parent, .. }) => ItemPlacement::Contained { parent },
            Some(StorageLocation::Equipped { mask, .. }) => ItemPlacement::Equipped { mask },
        };
        Self {
            placement,
            owned_by_player: world.is_owned_by_player(item),
            stack_count: world
                .entities
                .get(item)
                .and_then(|entity| entity.is_stackable().then(|| entity.stack_size())),
        }
    }

    fn from_facts(facts: &holtburger_world::entity_facts::ClientEntityFacts) -> Self {
        let placement = match facts.location {
            EntityStorageLocation::None => ItemPlacement::World,
            EntityStorageLocation::Contained { parent_guid, .. } => ItemPlacement::Contained {
                parent: parent_guid,
            },
            EntityStorageLocation::Equipped { mask, .. } => ItemPlacement::Equipped {
                mask: mask.map(EquipMask::from_bits_truncate),
            },
        };
        let stack_count = match facts.description {
            holtburger_world::entity_facts::EntityDescription::Known { stack_count, .. } => {
                stack_count
            }
            _ => None,
        };
        Self {
            placement,
            owned_by_player: facts.owned_by_player,
            stack_count,
        }
    }
}

fn inventory_target_settled(
    target: InventoryTarget,
    before: &InventoryItemSnapshot,
    after: &InventoryItemSnapshot,
) -> bool {
    let stack_changed = before.stack_count != after.stack_count;
    match target {
        InventoryTarget::EquipPreferred { .. } => {
            (matches!(after.placement, ItemPlacement::Equipped { mask: Some(_) })
                && after.placement != before.placement)
                || stack_changed
        }
        InventoryTarget::Equipment { mask } => {
            let requested = EquipMask::from_bits_truncate(mask);
            (matches!(
                after.placement,
                ItemPlacement::Equipped { mask: Some(actual) } if actual.intersects(requested)
            ) && after.placement != before.placement)
                || stack_changed
        }
        InventoryTarget::Unequip => {
            matches!(after.placement, ItemPlacement::Contained { .. })
                && after.placement != before.placement
        }
        InventoryTarget::Pickup { .. } => {
            if before.owned_by_player {
                after.placement != before.placement || stack_changed
            } else {
                after.owned_by_player || stack_changed
            }
        }
        InventoryTarget::Container { guid } => {
            (matches!(after.placement, ItemPlacement::Contained { parent } if parent == guid)
                && after.placement != before.placement)
                || stack_changed
        }
        InventoryTarget::Item { .. } | InventoryTarget::Pack { .. } => {
            after.placement != before.placement || stack_changed
        }
        InventoryTarget::Stack { .. } | InventoryTarget::Split { .. } => stack_changed,
        InventoryTarget::Ground => {
            !after.owned_by_player && after.placement == ItemPlacement::World
        }
        InventoryTarget::Give { .. } => !after.owned_by_player || stack_changed,
    }
}

/// Pre-dispatch snapshot captured once from the live runtime before a settled command runs.
#[derive(Default)]
struct PreSettlementSnapshot {
    pre_existing_pending: HashSet<Guid>,
    before_carried: BTreeMap<Guid, InventoryItemView>,
    before_inventory_item: Option<InventoryItemSnapshot>,
    split_source_wcid: Option<u32>,
    use_entity_expectation: UseEntityExpectation,
    before_entity_locked: bool,
    expect_item_use_vendor: Option<Guid>,
    before_world_generation: u64,
    cast_spell_expects_teleport: bool,
    close_container_already_closed: bool,
}

fn is_vendor_from(
    entity_class: Option<EntityClass>,
    facts: Option<&holtburger_world::entity_facts::ClientEntityFacts>,
) -> bool {
    entity_class == Some(EntityClass::Vendor)
        || facts
            .and_then(|facts| facts.nearby.as_ref())
            .is_some_and(|nearby| nearby.vendor)
}

fn is_vendor_entity(world: &holtburger_world::WorldState, guid: Guid) -> bool {
    let entity_class = world.get_visible_entity(guid).map(classify_entity);
    let facts = world.client_entity_facts(guid).ok().flatten();
    is_vendor_from(entity_class, facts.as_ref())
}

fn classify_use_entity_expectation(
    world: &holtburger_world::WorldState,
    guid: Guid,
) -> UseEntityExpectation {
    let entity = world.get_visible_entity(guid);
    let entity_class = entity.map(classify_entity);
    let facts = world.client_entity_facts(guid).ok().flatten();
    if is_vendor_from(entity_class, facts.as_ref()) {
        return UseEntityExpectation::Vendor;
    }
    if entity_class.is_some_and(|c| c.is_creature()) {
        return UseEntityExpectation::None;
    }
    if entity_class == Some(EntityClass::Portal) {
        return UseEntityExpectation::Portal;
    }
    let is_container_object = entity.is_some_and(|e| {
        matches!(
            entity_class,
            Some(EntityClass::Chest | EntityClass::Container | EntityClass::Corpse)
        ) || e.flags.contains(ObjectDescriptionFlag::OPENABLE)
    });
    let expect_world_container = world.world_container().root() != Some(guid)
        && facts.is_some_and(|facts| {
            matches!(facts.location, EntityStorageLocation::None)
                && (facts.corpse.is_some()
                    || (is_container_object
                        && matches!(facts.storage, StorageCoverage::Container { .. })))
        });
    if expect_world_container {
        return UseEntityExpectation::WorldContainer;
    }
    if entity.is_some_and(|entity| entity.live_world_door_is_open() == Some(false)) {
        return UseEntityExpectation::Door;
    }
    UseEntityExpectation::None
}

impl LiveApiEngine {
    pub(super) async fn submit_and_wait_core_command(
        &self,
        core_cmd: ClientCommand,
        waiter_kind: Option<SettlementMatcher>,
        wait: WaitPolicy,
    ) -> ApiResult<CommandResponse> {
        let needs_spawn_drain = wait.until == WaitUntil::Settled
            && matches!(
                waiter_kind,
                Some(
                    SettlementMatcher::ItemUse { .. }
                        | SettlementMatcher::Inventory {
                            target: InventoryTarget::Split { .. },
                            ..
                        }
                )
            );
        let inventory_item = match waiter_kind {
            Some(SettlementMatcher::Inventory { item, .. }) if wait.until == WaitUntil::Settled => {
                Some(item)
            }
            _ => None,
        };
        let needs_carried_diff = needs_spawn_drain
            || (wait.until == WaitUntil::Settled
                && matches!(waiter_kind, Some(SettlementMatcher::AutoMerge)));
        let use_entity_guid = match waiter_kind {
            Some(SettlementMatcher::UseEntity { guid }) if wait.until == WaitUntil::Settled => {
                Some(guid)
            }
            _ => None,
        };
        let item_use_vendor_guid = match waiter_kind {
            Some(SettlementMatcher::ItemUse {
                target_vendor: Some(guid),
            }) if wait.until == WaitUntil::Settled => Some(guid),
            _ => None,
        };
        let is_recall = wait.until == WaitUntil::Settled
            && matches!(waiter_kind, Some(SettlementMatcher::Recall { .. }));
        let cast_spell_id = match waiter_kind {
            Some(SettlementMatcher::CastSpell { spell_id, .. })
                if wait.until == WaitUntil::Settled =>
            {
                Some(spell_id)
            }
            _ => None,
        };
        let close_container_guid = match waiter_kind {
            Some(SettlementMatcher::CloseContainer { guid, .. })
                if wait.until == WaitUntil::Settled =>
            {
                Some(guid)
            }
            _ => None,
        };
        let needs_trace =
            needs_spawn_drain || use_entity_guid.is_some() || item_use_vendor_guid.is_some();
        let split_source = match waiter_kind {
            Some(SettlementMatcher::Inventory {
                item,
                target: InventoryTarget::Split { .. },
                ..
            }) => Some(item),
            _ => None,
        };
        let pre = if needs_carried_diff
            || inventory_item.is_some()
            || use_entity_guid.is_some()
            || item_use_vendor_guid.is_some()
            || is_recall
            || cast_spell_id.is_some()
            || close_container_guid.is_some()
        {
            self.read_runtime(move |ctx| {
                let world = ctx.world();
                PreSettlementSnapshot {
                    pre_existing_pending: if needs_spawn_drain {
                        pending_carried_entity_guids(world)
                    } else {
                        HashSet::new()
                    },
                    before_carried: if needs_carried_diff {
                        snapshot_carried_items(world)
                    } else {
                        BTreeMap::new()
                    },
                    before_inventory_item: inventory_item
                        .map(|guid| InventoryItemSnapshot::from_world(world, guid)),
                    split_source_wcid: split_source
                        .and_then(|guid| world.get_visible_entity(guid))
                        .and_then(|entity| entity.wcid),
                    use_entity_expectation: use_entity_guid
                        .map_or(UseEntityExpectation::None, |guid| {
                            classify_use_entity_expectation(world, guid)
                        }),
                    before_entity_locked: use_entity_guid.is_some_and(|guid| {
                        world
                            .client_entity_facts(guid)
                            .ok()
                            .flatten()
                            .is_some_and(|facts| facts.is_locked == Some(true))
                    }),
                    expect_item_use_vendor: item_use_vendor_guid
                        .filter(|&guid| is_vendor_entity(world, guid)),
                    before_world_generation: ctx.world_generation(),
                    cast_spell_expects_teleport: cast_spell_id.is_some_and(|spell_id| {
                        world
                            .spell_catalog
                            .spells
                            .get(&spell_id)
                            .is_some_and(holtburger_world::spell::SpellInfo::is_teleport_spell)
                    }),
                    close_container_already_closed: close_container_guid.is_some_and(|guid| {
                        world.world_container().root() != Some(guid)
                            && !ctx.is_world_container_closing(guid)
                    }),
                }
            })
            .await?
        } else {
            PreSettlementSnapshot::default()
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
            return Ok(accepted_unsettled(
                correlation_id,
                self.inner.event_log.latest_seq(),
            ));
        }

        let mut matcher = waiter_kind.expect("checked is_some above");
        match &mut matcher {
            SettlementMatcher::CastSpell {
                expects_teleport, ..
            } => *expects_teleport = pre.cast_spell_expects_teleport,
            SettlementMatcher::CloseContainer { already_closed, .. } => {
                *already_closed = pre.close_container_already_closed;
            }
            _ => {}
        }
        let awaits_portal_arrival = is_recall || pre.cast_spell_expects_teleport;
        let default_timeout_ms = if awaits_portal_arrival {
            DEFAULT_RECALL_WAIT_TIMEOUT_MS
        } else {
            DEFAULT_WAIT_TIMEOUT_MS
        };
        let timeout =
            Duration::from_millis(u64::from(wait.effective_timeout_ms(default_timeout_ms)));
        let deadline = tokio::time::Instant::now() + timeout;
        let rx = live_rx.as_mut().expect("subscribed before send");
        let mut trace = SettlementTrace::default();

        loop {
            let now = tokio::time::Instant::now();
            if let Some(outcome) = matcher.poll_secondary_deadline(now) {
                return Ok(settled_response(
                    correlation_id,
                    outcome,
                    self.inner.event_log.latest_seq(),
                ));
            }
            if now >= deadline {
                return Ok(timed_out_response(
                    correlation_id,
                    self.inner.event_log.latest_seq(),
                ));
            }
            let remaining = matcher
                .effective_deadline(deadline)
                .saturating_duration_since(now);
            let step_timeout = if awaits_portal_arrival {
                remaining.min(RECALL_LIFECYCLE_POLL_INTERVAL)
            } else {
                remaining
            };
            match tokio::time::timeout(step_timeout, rx.recv()).await {
                Ok(Ok(envelope)) => {
                    if matcher.observe_intermediate(&envelope.event, tokio::time::Instant::now()) {
                        continue;
                    }
                    if let (
                        SettlementMatcher::Progression {
                            target,
                            before_state,
                            xp_spent,
                            credits_spent,
                        },
                        ApiEvent::CharacterSheetUpdated,
                    ) = (&matcher, &envelope.event)
                    {
                        let target = *target;
                        let before = *before_state;
                        let after = self
                            .read_runtime(move |ctx| ctx.world().progression_target_state(target))
                            .await?;
                        if let Some(after) = after
                            && after != before
                        {
                            let actual_xp_spent = if after.training != before.training {
                                *xp_spent
                            } else {
                                after.spent_xp.saturating_sub(before.spent_xp)
                            };
                            return Ok(settled_response(
                                correlation_id,
                                CommandOutcome::Progression(ProgressionOutcome {
                                    target: target.into(),
                                    succeeded: true,
                                    previous_ranks: before.ranks,
                                    resulting_ranks: after.ranks,
                                    training: after.training,
                                    xp_spent: actual_xp_spent,
                                    credits_spent: *credits_spent,
                                    error: None,
                                }),
                                envelope.seq,
                            ));
                        }
                        continue;
                    }
                    if let (
                        SettlementMatcher::Inventory { item, target, .. },
                        ApiEvent::EntityFactsChanged { upserted, removed },
                    ) = (&matcher, &envelope.event)
                        && upserted.contains(item)
                        && !removed.contains(item)
                        && let Some(before) = pre.before_inventory_item
                    {
                        let item_guid = *item;
                        let after = match self.inner.event_log.latest_entity_facts(item_guid) {
                            Some(facts) => InventoryItemSnapshot::from_facts(&facts),
                            None => {
                                self.read_runtime(move |ctx| {
                                    InventoryItemSnapshot::from_world(ctx.world(), item_guid)
                                })
                                .await?
                            }
                        };
                        if !inventory_target_settled(*target, &before, &after) {
                            continue;
                        }
                    }
                    if let Some(mut outcome) =
                        match_settlement(&mut matcher, correlation_id, &envelope)
                    {
                        let mut latest_seq = envelope.seq;
                        match (&matcher, &mut outcome) {
                            (
                                SettlementMatcher::ItemUse { .. },
                                CommandOutcome::ItemUse(item_use),
                            ) => {
                                if let Some(vendor_guid) = pre.expect_item_use_vendor
                                    && matches!(
                                        item_use.completion,
                                        ItemUseCompletionView::Completed {
                                            weenie_error: None,
                                            ..
                                        }
                                    )
                                {
                                    latest_seq = self
                                        .drain_vendor_open(
                                            rx,
                                            deadline,
                                            vendor_guid,
                                            &mut trace,
                                            latest_seq,
                                        )
                                        .await?;
                                } else {
                                    latest_seq = self
                                        .drain_pending_carried_spawns(
                                            rx,
                                            deadline,
                                            &pre.pre_existing_pending,
                                            &mut trace,
                                            latest_seq,
                                        )
                                        .await?;
                                }
                                self.finalize_item_use_outcome(
                                    item_use,
                                    &pre.before_carried,
                                    &trace,
                                )
                                .await?;
                            }
                            (
                                SettlementMatcher::Inventory {
                                    item,
                                    target: InventoryTarget::Split { .. },
                                    ..
                                },
                                CommandOutcome::Inventory(inv),
                            ) if inv.settled_by == "updated" => {
                                latest_seq = self
                                    .drain_pending_carried_spawns(
                                        rx,
                                        deadline,
                                        &pre.pre_existing_pending,
                                        &mut trace,
                                        latest_seq,
                                    )
                                    .await?;
                                let (source_stack, created) = self
                                    .resolve_split_outcome(
                                        *item,
                                        pre.split_source_wcid,
                                        &pre.before_carried,
                                        &trace,
                                    )
                                    .await?;
                                inv.source_stack_count = source_stack;
                                inv.created_item = created;
                            }
                            (
                                SettlementMatcher::Inventory { .. },
                                CommandOutcome::Inventory(inv),
                            ) if inv.settled_by == "updated" => {
                                latest_seq = self
                                    .drain_pending_equipment_change(
                                        rx, deadline, &mut trace, latest_seq,
                                    )
                                    .await?;
                            }
                            (
                                SettlementMatcher::AutoMerge,
                                CommandOutcome::AutoMerge(auto_merge),
                            ) => {
                                let after_carried = self
                                    .read_runtime(|ctx| snapshot_carried_items(ctx.world()))
                                    .await?;
                                let (_, updated, removed) =
                                    diff_carried_items(&pre.before_carried, &after_carried);
                                auto_merge.updated_items = updated;
                                auto_merge.removed_items = removed;
                            }
                            (SettlementMatcher::UseEntity { guid }, CommandOutcome::Busy(busy)) => {
                                drain_buffered_events(rx, &mut trace, &mut latest_seq);
                                let target_guid = *guid;
                                if pre.use_entity_expectation
                                    == UseEntityExpectation::WorldContainer
                                {
                                    let opened = self
                                        .read_runtime(move |ctx| {
                                            ctx.world().world_container().root()
                                                == Some(target_guid)
                                        })
                                        .await?;
                                    busy.opened_container = Some(opened);
                                    if opened {
                                        latest_seq = self
                                            .drain_pending_world_container_spawns(
                                                rx,
                                                deadline,
                                                target_guid,
                                                &mut trace,
                                                latest_seq,
                                            )
                                            .await?;
                                    }
                                }
                                if !busy.timed_out
                                    && busy.teleported != Some(true)
                                    && busy.opened_container != Some(true)
                                {
                                    let (after_locked, is_pickable_lock) = self
                                        .read_runtime(move |ctx| {
                                            let world = ctx.world();
                                            let locked = world
                                                .client_entity_facts(target_guid)
                                                .ok()
                                                .flatten()
                                                .and_then(|facts| facts.is_locked);
                                            let pickable =
                                                world.get_visible_entity(target_guid).is_none_or(
                                                    |entity| {
                                                        holtburger_core::client::lock_feedback::is_pickable_lock_wcid(
                                                            entity.wcid,
                                                        )
                                                    },
                                                );
                                            (locked, pickable)
                                        })
                                        .await?;
                                    apply_use_entity_lock_outcome(
                                        target_guid,
                                        busy,
                                        &trace,
                                        pre.before_entity_locked,
                                        after_locked,
                                        is_pickable_lock,
                                    );
                                }
                                match pre.use_entity_expectation {
                                    UseEntityExpectation::WorldContainer => {
                                        if busy.opened_container == Some(false) && busy.succeeded {
                                            busy.succeeded = false;
                                            busy.error =
                                                trace.messages.last().cloned().or_else(|| {
                                                    Some("world container did not open".into())
                                                });
                                        }
                                    }
                                    UseEntityExpectation::Door => {
                                        if busy.succeeded
                                            && !pre.before_entity_locked
                                            && busy.locked != Some(true)
                                            && busy.teleported != Some(true)
                                        {
                                            latest_seq = self
                                                .drain_door_open(
                                                    rx,
                                                    deadline,
                                                    target_guid,
                                                    &mut trace,
                                                    latest_seq,
                                                )
                                                .await?;
                                        }
                                    }
                                    UseEntityExpectation::Vendor => {
                                        if busy.succeeded {
                                            latest_seq = self
                                                .drain_vendor_open(
                                                    rx,
                                                    deadline,
                                                    target_guid,
                                                    &mut trace,
                                                    latest_seq,
                                                )
                                                .await?;
                                        }
                                    }
                                    UseEntityExpectation::Portal => {
                                        if busy.succeeded
                                            && busy.teleported != Some(true)
                                            && !trace.has_portal_use_signal()
                                        {
                                            latest_seq = self
                                                .drain_portal_use_result(
                                                    rx, deadline, &mut trace, latest_seq,
                                                )
                                                .await?;
                                        }
                                        apply_use_entity_portal_outcome(busy, &trace);
                                    }
                                    UseEntityExpectation::None => {}
                                }
                                if !busy.succeeded
                                    && busy.weenie_error.is_none()
                                    && let Some(err) = trace.last_wire_error()
                                    && busy.error.as_deref() == Some(err.message.as_str())
                                {
                                    busy.weenie_error = err.weenie_error.clone();
                                }
                                busy.messages = trace.messages.clone();
                                if pre.use_entity_expectation == UseEntityExpectation::Portal {
                                    busy.messages.extend(trace.magic_messages.iter().cloned());
                                }
                            }
                            (
                                SettlementMatcher::EquipmentSet { bindings },
                                CommandOutcome::EquipmentSet(eq),
                            ) => {
                                let bindings = bindings.clone();
                                eq.satisfied = self
                                    .read_runtime(move |ctx| {
                                        count_satisfied_equipment_bindings(ctx.world(), &bindings)
                                    })
                                    .await?;
                            }
                            _ => {}
                        }
                        return Ok(settled_response(correlation_id, outcome, latest_seq));
                    }
                    if needs_trace {
                        trace.observe(&envelope.event);
                    }
                    if let Some(outcome) = self
                        .try_poll_fallback_settlement(
                            &matcher,
                            Some(&envelope.event),
                            pre.before_world_generation,
                        )
                        .await?
                    {
                        return Ok(settled_response(correlation_id, outcome, envelope.seq));
                    }
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                    if let Some(outcome) = self
                        .try_poll_fallback_settlement(&matcher, None, pre.before_world_generation)
                        .await?
                    {
                        return Ok(settled_response(
                            correlation_id,
                            outcome,
                            self.inner.event_log.latest_seq(),
                        ));
                    }
                    continue;
                }
                Err(_) if awaits_portal_arrival && tokio::time::Instant::now() < deadline => {
                    if let Some(outcome) = self
                        .poll_portal_arrival(&matcher, pre.before_world_generation)
                        .await?
                    {
                        return Ok(settled_response(
                            correlation_id,
                            outcome,
                            self.inner.event_log.latest_seq(),
                        ));
                    }
                    continue;
                }
                Err(_) => {
                    if let Some(outcome) =
                        matcher.poll_secondary_deadline(tokio::time::Instant::now())
                    {
                        return Ok(settled_response(
                            correlation_id,
                            outcome,
                            self.inner.event_log.latest_seq(),
                        ));
                    }
                    return Ok(timed_out_response(
                        correlation_id,
                        self.inner.event_log.latest_seq(),
                    ));
                }
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    return Ok(timed_out_response(
                        correlation_id,
                        self.inner.event_log.latest_seq(),
                    ));
                }
            }
        }
    }

    /// Polls authoritative world/lifecycle state for commands whose settlement can succeed
    /// across broadcast lag or without a single terminal event (`ApplyEquipmentSet` and `Recall`).
    async fn try_poll_fallback_settlement(
        &self,
        matcher: &SettlementMatcher,
        trigger: Option<&ApiEvent>,
        before_world_generation: u64,
    ) -> ApiResult<Option<CommandOutcome>> {
        match matcher {
            SettlementMatcher::EquipmentSet { bindings }
                if trigger.is_none_or(|ev| {
                    matches!(
                        ev,
                        ApiEvent::EntityFactsChanged { .. } | ApiEvent::EntityDespawned { .. }
                    )
                }) =>
            {
                let bindings_clone = bindings.clone();
                let satisfied = self
                    .read_runtime(move |ctx| {
                        count_satisfied_equipment_bindings(ctx.world(), &bindings_clone)
                    })
                    .await?;
                if satisfied == bindings.len() {
                    return Ok(Some(CommandOutcome::EquipmentSet(EquipmentSetOutcome {
                        settled_by: "applied".into(),
                        satisfied,
                        total: bindings.len(),
                        error: None,
                    })));
                }
                Ok(None)
            }
            // If `PortalSpace` was dropped by broadcast lag, a subsequent `InWorld` lifecycle
            // event (or lagged poll) with an incremented world generation still proves portal
            // arrival for both `recall` and teleport `cast-spell`.
            SettlementMatcher::Recall { .. }
            | SettlementMatcher::CastSpell {
                expects_teleport: true,
                ..
            } if trigger.is_none_or(|ev| {
                matches!(
                    ev,
                    ApiEvent::LifecycleChanged {
                        lifecycle: LifecyclePhaseView::InWorld,
                    }
                )
            }) =>
            {
                self.poll_portal_arrival(matcher, before_world_generation)
                    .await
            }
            SettlementMatcher::CloseContainer {
                guid,
                already_closed,
            } if trigger.is_none() => {
                let target_guid = *guid;
                let closed = self
                    .read_runtime(move |ctx| {
                        ctx.world().world_container().root() != Some(target_guid)
                            && !ctx.is_world_container_closing(target_guid)
                    })
                    .await?;
                if closed {
                    Ok(Some(close_container_outcome(target_guid, *already_closed)))
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }

    async fn read_new_pending_carried_guids(
        &self,
        pre_existing_pending: &HashSet<Guid>,
    ) -> ApiResult<HashSet<Guid>> {
        let pre_existing = pre_existing_pending.clone();
        self.read_runtime(move |ctx| {
            pending_carried_entity_guids(ctx.world())
                .into_iter()
                .filter(|guid| !pre_existing.contains(guid))
                .collect()
        })
        .await
    }

    /// Waits briefly for carried items already placed on `UIQueue` (`InventoryPutObjInContainer`)
    /// whose `CreateObject` arrives on `SmartboxQueue` right after `UseDone` or `SetStackSize`.
    async fn drain_pending_carried_spawns(
        &self,
        rx: &mut broadcast::Receiver<ApiEventEnvelope>,
        command_deadline: tokio::time::Instant,
        pre_existing_pending: &HashSet<Guid>,
        trace: &mut SettlementTrace,
        latest_seq: u64,
    ) -> ApiResult<u64> {
        self.drain_pending_entity_spawns(
            rx,
            command_deadline,
            PENDING_SPAWN_DRAIN_CAP,
            trace,
            latest_seq,
            || self.read_new_pending_carried_guids(pre_existing_pending),
        )
        .await
    }

    /// Waits briefly after `ViewContents`/`UseDone` for newly opened world-container items
    /// (corpses/chests) whose `CreateObject` packets arrive on `SmartboxQueue` right after the
    /// container roster.
    async fn drain_pending_world_container_spawns(
        &self,
        rx: &mut broadcast::Receiver<ApiEventEnvelope>,
        command_deadline: tokio::time::Instant,
        container_guid: Guid,
        trace: &mut SettlementTrace,
        latest_seq: u64,
    ) -> ApiResult<u64> {
        self.drain_pending_entity_spawns(
            rx,
            command_deadline,
            WORLD_CONTAINER_SPAWN_DRAIN_CAP,
            trace,
            latest_seq,
            || {
                self.read_runtime(move |ctx| {
                    pending_container_entity_guids(ctx.world(), container_guid)
                })
            },
        )
        .await
    }

    async fn drain_pending_entity_spawns<F, Fut>(
        &self,
        rx: &mut broadcast::Receiver<ApiEventEnvelope>,
        command_deadline: tokio::time::Instant,
        cap: Duration,
        trace: &mut SettlementTrace,
        mut latest_seq: u64,
        fetch_pending: F,
    ) -> ApiResult<u64>
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = ApiResult<HashSet<Guid>>>,
    {
        drain_buffered_events(rx, trace, &mut latest_seq);
        let mut pending = fetch_pending().await?;
        // Catch any EntitySpawned/Chat emitted while the world read was executing.
        drain_buffered_events(rx, trace, &mut latest_seq);

        for guid in &trace.spawned_guids {
            pending.remove(guid);
        }
        for guid in &trace.despawned_guids {
            pending.remove(guid);
        }
        if pending.is_empty() {
            return Ok(latest_seq);
        }

        let drain_deadline = command_deadline.min(tokio::time::Instant::now() + cap);
        DrainContext {
            rx,
            deadline: drain_deadline,
            trace,
            latest_seq: &mut latest_seq,
        }
        .until(
            &mut pending,
            |pending, event, _| {
                if let ApiEvent::EntitySpawned { guid, .. } | ApiEvent::EntityDespawned { guid } =
                    event
                {
                    pending.remove(guid);
                }
                pending.is_empty()
            },
            fetch_pending,
            |pending, refreshed| {
                *pending = refreshed;
                pending.is_empty()
            },
        )
        .await?;
        Ok(latest_seq)
    }

    /// Polls `done` while draining broadcast events until `done` returns `true`, a command-aborting
    /// error arrives, or `command_deadline.min(now + cap)` elapses.
    async fn drain_until_runtime<F, Fut>(
        &self,
        rx: &mut broadcast::Receiver<ApiEventEnvelope>,
        command_deadline: tokio::time::Instant,
        (cap, poll_interval): (Duration, Duration),
        trace: &mut SettlementTrace,
        mut latest_seq: u64,
        done: F,
    ) -> ApiResult<u64>
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = ApiResult<bool>>,
    {
        drain_buffered_events(rx, trace, &mut latest_seq);
        if done().await? {
            return Ok(latest_seq);
        }
        let drain_deadline = command_deadline.min(tokio::time::Instant::now() + cap);
        loop {
            let now = tokio::time::Instant::now();
            if now >= drain_deadline {
                break;
            }
            let wait_for = drain_deadline
                .saturating_duration_since(now)
                .min(poll_interval);
            match tokio::time::timeout(wait_for, rx.recv()).await {
                Ok(Ok(env)) => {
                    latest_seq = latest_seq.max(env.seq);
                    trace.observe(&env.event);
                    if matches!(
                        &env.event,
                        ApiEvent::ErrorNotice { source, .. }
                            if is_command_aborting_error_source(source)
                    ) {
                        break;
                    }
                }
                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                Ok(Err(broadcast::error::RecvError::Lagged(_))) | Err(_) => {}
            }
            if done().await? {
                break;
            }
        }
        Ok(latest_seq)
    }

    /// Waits for a weapon swap's post-wield combat-mode resumption (`EquipmentStage::ResumeCombat`)
    /// to finish so callers immediately issuing `use-item` or combat commands do not hit
    /// `equipment-change` busy rejection or race a deferred server combat-mode transition.
    async fn drain_pending_equipment_change(
        &self,
        rx: &mut broadcast::Receiver<ApiEventEnvelope>,
        command_deadline: tokio::time::Instant,
        trace: &mut SettlementTrace,
        latest_seq: u64,
    ) -> ApiResult<u64> {
        const EQUIPMENT_RESUME_DRAIN_CAP: Duration = Duration::from_secs(4);
        const EQUIPMENT_RESUME_POLL_INTERVAL: Duration = Duration::from_millis(50);
        self.drain_until_runtime(
            rx,
            command_deadline,
            (EQUIPMENT_RESUME_DRAIN_CAP, EQUIPMENT_RESUME_POLL_INTERVAL),
            trace,
            latest_seq,
            || self.read_runtime(|ctx| !ctx.equipment_change_pending()),
        )
        .await
    }

    /// Waits briefly after `UseDone` for a world door's landblock-broadcast `SetState(ETHEREAL)`
    /// (or authored open hook) to clear solid collision so immediate `GET /v1/entities` and
    /// `path` queries see the door as open.
    async fn drain_door_open(
        &self,
        rx: &mut broadcast::Receiver<ApiEventEnvelope>,
        command_deadline: tokio::time::Instant,
        door_guid: Guid,
        trace: &mut SettlementTrace,
        latest_seq: u64,
    ) -> ApiResult<u64> {
        self.drain_until_runtime(
            rx,
            command_deadline,
            (DOOR_OPEN_DRAIN_CAP, DOOR_OPEN_POLL_INTERVAL),
            trace,
            latest_seq,
            || {
                self.read_runtime(move |ctx| {
                    ctx.world()
                        .get_visible_entity(door_guid)
                        .is_some_and(|entity| entity.live_world_door_is_open() == Some(true))
                })
            },
        )
        .await
    }

    /// Waits briefly after `UseDone` for `VendorInfo` (`VendorUpdated`) to populate `GET /v1/vendor`.
    async fn drain_vendor_open(
        &self,
        rx: &mut broadcast::Receiver<ApiEventEnvelope>,
        command_deadline: tokio::time::Instant,
        vendor_guid: Guid,
        trace: &mut SettlementTrace,
        mut latest_seq: u64,
    ) -> ApiResult<u64> {
        drain_buffered_events(rx, trace, &mut latest_seq);
        if trace.vendor_updated_guid == Some(vendor_guid) {
            return Ok(latest_seq);
        }
        let drain_deadline =
            command_deadline.min(tokio::time::Instant::now() + VENDOR_OPEN_DRAIN_CAP);
        let mut unit = ();
        DrainContext {
            rx,
            deadline: drain_deadline,
            trace,
            latest_seq: &mut latest_seq,
        }
        .until(
            &mut unit,
            |_, event, trace| {
                trace.vendor_updated_guid == Some(vendor_guid)
                    || matches!(
                        event,
                        ApiEvent::ErrorNotice { source, .. }
                            if is_command_aborting_error_source(source)
                    )
            },
            || {
                self.read_runtime(move |ctx| {
                    ctx.world()
                        .vendor
                        .as_ref()
                        .is_some_and(|v| v.vendor_guid == vendor_guid)
                })
            },
            |_, loaded| loaded,
        )
        .await?;
        Ok(latest_seq)
    }

    /// Waits briefly after `UseDone` on a portal for either `PortalSpace` (async cross-landblock
    /// teleport) or a trailing wire/chat refusal notice.
    async fn drain_portal_use_result(
        &self,
        rx: &mut broadcast::Receiver<ApiEventEnvelope>,
        command_deadline: tokio::time::Instant,
        trace: &mut SettlementTrace,
        mut latest_seq: u64,
    ) -> ApiResult<u64> {
        drain_buffered_events(rx, trace, &mut latest_seq);
        if trace.has_portal_use_signal() {
            return Ok(latest_seq);
        }
        let drain_deadline =
            command_deadline.min(tokio::time::Instant::now() + PORTAL_USE_DRAIN_CAP);
        let mut lagged_in_portal_space = false;
        DrainContext {
            rx,
            deadline: drain_deadline,
            trace,
            latest_seq: &mut latest_seq,
        }
        .until(
            &mut lagged_in_portal_space,
            |_, _, trace| trace.has_portal_use_signal(),
            || {
                self.read_runtime(|ctx| {
                    matches!(
                        project_lifecycle(&ctx.lifecycle()),
                        LifecyclePhaseView::PortalSpace { .. }
                    )
                })
            },
            |lagged, in_portal_space| {
                *lagged = in_portal_space;
                in_portal_space
            },
        )
        .await?;
        if lagged_in_portal_space {
            trace.portal_space_entered = true;
        }
        Ok(latest_seq)
    }

    /// Checks live runtime `world_generation` and `lifecycle` so `recall` and teleport
    /// `cast-spell` still settle cleanly even if a busy town portal arrival lags the event stream.
    async fn poll_portal_arrival(
        &self,
        matcher: &SettlementMatcher,
        before_world_generation: u64,
    ) -> ApiResult<Option<CommandOutcome>> {
        let is_spell = matches!(matcher, SettlementMatcher::CastSpell { .. });
        self.read_runtime(move |ctx| {
            let lifecycle = project_lifecycle(&ctx.lifecycle());
            match lifecycle {
                LifecyclePhaseView::InWorld
                    if ctx.world_generation() != before_world_generation =>
                {
                    if is_spell {
                        Some(CommandOutcome::Busy(busy_outcome(
                            BusyOperationKind::SpellCast,
                            true,
                            None,
                            None,
                            false,
                            Some(true),
                        )))
                    } else {
                        Some(CommandOutcome::Lifecycle(LifecycleOutcome {
                            lifecycle: LifecyclePhase::InWorld,
                            rejection: None,
                        }))
                    }
                }
                LifecyclePhaseView::LoggingOut
                | LifecyclePhaseView::CharacterSelection { .. }
                | LifecyclePhaseView::Exiting { .. } => {
                    if is_spell {
                        Some(CommandOutcome::Busy(busy_outcome(
                            BusyOperationKind::SpellCast,
                            false,
                            Some("spell teleport aborted by lifecycle transition".into()),
                            None,
                            false,
                            None,
                        )))
                    } else {
                        Some(CommandOutcome::Lifecycle(LifecycleOutcome {
                            lifecycle: lifecycle.phase(),
                            rejection: Some("recall aborted by lifecycle transition".into()),
                        }))
                    }
                }
                _ => None,
            }
        })
        .await
    }

    async fn finalize_item_use_outcome(
        &self,
        outcome: &mut ItemUseOutcome,
        before_carried: &BTreeMap<Guid, InventoryItemView>,
        trace: &SettlementTrace,
    ) -> ApiResult<()> {
        let after_carried = self
            .read_runtime(|ctx| snapshot_carried_items(ctx.world()))
            .await?;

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
            .read_runtime(|ctx| snapshot_carried_items(ctx.world()))
            .await?;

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
}

fn drain_buffered_events(
    rx: &mut broadcast::Receiver<ApiEventEnvelope>,
    trace: &mut SettlementTrace,
    latest_seq: &mut u64,
) {
    while let Ok(env) = rx.try_recv() {
        *latest_seq = (*latest_seq).max(env.seq);
        trace.observe(&env.event);
    }
}

struct DrainContext<'a> {
    rx: &'a mut broadcast::Receiver<ApiEventEnvelope>,
    deadline: tokio::time::Instant,
    trace: &'a mut SettlementTrace,
    latest_seq: &'a mut u64,
}

impl DrainContext<'_> {
    /// Drains live events into `trace` until `on_event` signals completion, `on_lagged` +
    /// `apply_lagged` report completion after a broadcast lag, the channel closes, or `deadline`
    /// expires.
    async fn until<S, R, Fut>(
        &mut self,
        state: &mut S,
        mut on_event: impl FnMut(&mut S, &ApiEvent, &SettlementTrace) -> bool,
        mut on_lagged: impl FnMut() -> Fut,
        mut apply_lagged: impl FnMut(&mut S, R) -> bool,
    ) -> ApiResult<()>
    where
        Fut: std::future::Future<Output = ApiResult<R>>,
    {
        loop {
            let now = tokio::time::Instant::now();
            if now >= self.deadline {
                break;
            }
            let remaining = self.deadline.saturating_duration_since(now);
            match tokio::time::timeout(remaining, self.rx.recv()).await {
                Ok(Ok(env)) => {
                    *self.latest_seq = (*self.latest_seq).max(env.seq);
                    self.trace.observe(&env.event);
                    if on_event(state, &env.event, self.trace) {
                        break;
                    }
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                    let refreshed = on_lagged().await?;
                    if apply_lagged(state, refreshed) {
                        break;
                    }
                }
                Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => break,
            }
        }
        Ok(())
    }
}

struct ObservedErrorNotice {
    source: String,
    message: String,
    weenie_error: Option<String>,
}

#[derive(Default)]
struct SettlementTrace {
    messages: Vec<String>,
    magic_messages: Vec<String>,
    error_notices: Vec<ObservedErrorNotice>,
    locked_sound_guids: HashSet<Guid>,
    spawned_guids: Vec<Guid>,
    despawned_guids: Vec<Guid>,
    vendor_updated_guid: Option<Guid>,
    portal_space_entered: bool,
}

impl SettlementTrace {
    fn last_wire_error(&self) -> Option<&ObservedErrorNotice> {
        self.error_notices
            .iter()
            .rev()
            .find(|notice| matches!(notice.source.as_str(), "wire" | "weenie"))
    }

    fn has_portal_use_signal(&self) -> bool {
        self.portal_space_entered
            || self.last_wire_error().is_some()
            || !self.messages.is_empty()
            || !self.magic_messages.is_empty()
    }

    fn observe(&mut self, event: &ApiEvent) {
        match event {
            ApiEvent::Chat {
                channel,
                speaker: None,
                message,
                ..
            } if matches!(channel.as_str(), "craft" | "salvaging" | "system") => {
                self.messages.push(message.clone());
            }
            ApiEvent::Chat {
                channel,
                speaker: None,
                message,
                ..
            } if channel == "magic" => {
                self.magic_messages.push(message.clone());
            }
            ApiEvent::ErrorNotice {
                source,
                message,
                weenie_error,
                ..
            } => {
                self.error_notices.push(ObservedErrorNotice {
                    source: source.clone(),
                    message: message.clone(),
                    weenie_error: weenie_error.clone(),
                });
            }
            ApiEvent::LifecycleChanged {
                lifecycle: LifecyclePhaseView::PortalSpace { .. },
            } => {
                self.portal_space_entered = true;
            }
            ApiEvent::SoundCue { guid, sound_id, .. }
                if *sound_id
                    == holtburger_core::client::lock_feedback::OPEN_FAIL_DUE_TO_LOCK_SOUND =>
            {
                self.locked_sound_guids.insert(*guid);
            }
            ApiEvent::EntitySpawned { guid, .. } if !self.spawned_guids.contains(guid) => {
                self.spawned_guids.push(*guid);
            }
            ApiEvent::EntityDespawned { guid } if !self.despawned_guids.contains(guid) => {
                self.despawned_guids.push(*guid);
            }
            ApiEvent::VendorUpdated {
                vendor: Some(vendor),
            } => {
                self.vendor_updated_guid = Some(vendor.vendor_guid);
            }
            _ => {}
        }
    }
}

fn is_lock_rejection_message(message: &str) -> bool {
    message.to_ascii_lowercase().contains("is locked")
}

/// Promotes observed portal transitions or portal rejections (detached `WeenieError` / wire
/// `ErrorNotice` / server system or magic notice) onto `BusyOperationOutcome` for `use-entity`.
fn apply_use_entity_portal_outcome(busy: &mut BusyOperationOutcome, trace: &SettlementTrace) {
    if trace.portal_space_entered {
        busy.teleported = Some(true);
        return;
    }
    if busy.teleported == Some(true) || busy.timed_out {
        return;
    }
    if let Some(err) = trace.last_wire_error() {
        if busy.succeeded {
            busy.succeeded = false;
            busy.error = Some(err.message.clone());
            busy.weenie_error = err
                .weenie_error
                .clone()
                .or_else(|| busy.weenie_error.take());
        } else if busy.weenie_error.is_none() {
            busy.weenie_error = err.weenie_error.clone();
        }
        return;
    }
    if busy.succeeded
        && let Some(msg) = trace
            .magic_messages
            .last()
            .or_else(|| trace.messages.last())
    {
        busy.succeeded = false;
        busy.error = Some(msg.clone());
    }
}

/// Promotes observed lock rejections (`OpenFailDueToLock` sound cue, newly observed lock fact,
/// or a server/client `"is locked"` notice) onto `BusyOperationOutcome.locked` for `use-entity`.
fn apply_use_entity_lock_outcome(
    target_guid: Guid,
    busy: &mut BusyOperationOutcome,
    trace: &SettlementTrace,
    before_locked: bool,
    after_locked: Option<bool>,
    is_pickable_lock: bool,
) {
    let lock_notice = busy
        .error
        .as_deref()
        .filter(|msg| is_lock_rejection_message(msg))
        .or_else(|| {
            trace
                .error_notices
                .iter()
                .rev()
                .map(|notice| notice.message.as_str())
                .find(|msg| is_lock_rejection_message(msg))
        })
        .or_else(|| {
            trace
                .messages
                .iter()
                .rev()
                .map(String::as_str)
                .find(|msg| is_lock_rejection_message(msg))
        })
        .map(str::to_owned);
    let sound_locked = is_pickable_lock
        && after_locked != Some(false)
        && trace.locked_sound_guids.contains(&target_guid);
    let newly_observed_locked = !before_locked && after_locked == Some(true);
    if sound_locked || newly_observed_locked || lock_notice.is_some() {
        busy.locked = Some(true);
        busy.succeeded = false;
        busy.error = lock_notice
            .or_else(|| busy.error.take())
            .or_else(|| Some("target is locked".into()));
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
    pending_container_entity_guids(world, world.player.guid)
}

fn pending_container_entity_guids(
    world: &holtburger_world::WorldState,
    root: Guid,
) -> HashSet<Guid> {
    if root.is_null() {
        return HashSet::new();
    }
    let mut pending = HashSet::new();
    let mut visited = HashSet::from([root]);
    let mut queue = vec![root];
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

fn close_container_outcome(guid: Guid, already_closed: bool) -> CommandOutcome {
    CommandOutcome::CloseContainer(CloseContainerOutcome {
        guid,
        settled_by: if already_closed {
            "already-closed"
        } else {
            "closed"
        }
        .into(),
    })
}

fn busy_outcome(
    operation: BusyOperationKind,
    succeeded: bool,
    error: Option<String>,
    weenie_error: Option<String>,
    timed_out: bool,
    teleported: Option<bool>,
) -> BusyOperationOutcome {
    BusyOperationOutcome {
        operation,
        succeeded,
        error,
        weenie_error,
        timed_out,
        teleported,
        opened_container: None,
        locked: None,
        messages: Vec::new(),
    }
}

pub(super) enum SettlementMatcher {
    CastSpell {
        spell_id: u32,
        expects_teleport: bool,
        entered_portal_space: bool,
        cast_finished: bool,
    },
    UseEntity {
        guid: Guid,
    },
    CloseContainer {
        guid: Guid,
        already_closed: bool,
    },
    ItemUse {
        target_vendor: Option<Guid>,
    },
    Appraisal {
        guid: Guid,
        facts_only: bool,
    },
    ReadBookPage {
        book: Guid,
        page_index: u32,
    },
    Progression {
        target: StatTarget,
        before_state: ProgressionTargetState,
        xp_spent: u32,
        credits_spent: u32,
    },
    SetCharacterTitle {
        title_id: u32,
    },
    HousingRefresh,
    HousingAccess,
    HousingSearch {
        house_type: u32,
    },
    HousingPayment {
        sequence: u32,
    },
    HousingManagement {
        sequence: u32,
    },
    Navigation,
    Jump,
    VendorTrade,
    CombatMode {
        expected: &'static str,
    },
    Inventory {
        item: Guid,
        target: InventoryTarget,
        examined_deadline: Option<tokio::time::Instant>,
    },
    EquipmentSet {
        bindings: Vec<EquipmentBindingSpec>,
    },
    AutoMerge,
    SelectCharacter,
    Logout,
    /// Two-stage recall settlement: waits for `PortalSpace` then `InWorld` arrival (or an early
    /// `ErrorNotice` / lifecycle abort).
    Recall {
        entered_portal_space: bool,
    },
}

const POST_EXAMINE_WAIT: Duration = Duration::from_millis(2_500);

impl SettlementMatcher {
    fn effective_deadline(&self, deadline: tokio::time::Instant) -> tokio::time::Instant {
        match self {
            Self::Inventory {
                examined_deadline: Some(ex_deadline),
                ..
            } => deadline.min(*ex_deadline),
            _ => deadline,
        }
    }

    fn poll_secondary_deadline(&self, now: tokio::time::Instant) -> Option<CommandOutcome> {
        match self {
            Self::Inventory {
                item,
                examined_deadline: Some(ex_deadline),
                ..
            } if now >= *ex_deadline => Some(CommandOutcome::Inventory(InventoryOutcome {
                item: *item,
                settled_by: "examined".into(),
                source_stack_count: None,
                created_item: None,
                error: None,
            })),
            _ => None,
        }
    }

    fn observe_intermediate(&mut self, event: &ApiEvent, now: tokio::time::Instant) -> bool {
        if let (
            Self::Inventory {
                item,
                target: InventoryTarget::Give { .. },
                examined_deadline,
            },
            ApiEvent::InventoryItemExamined { item: examined },
        ) = (self, event)
            && examined == item
        {
            *examined_deadline = Some(now + POST_EXAMINE_WAIT);
            return true;
        }
        false
    }
}

/// Returns `true` for error notices that can abort a settled command (excluding chat errors and
/// background container-close timeout warnings).
fn is_command_aborting_error_source(source: &str) -> bool {
    !matches!(source, "chat" | "container")
}

pub(super) fn settlement_matcher(command: &ApiCommand) -> Option<SettlementMatcher> {
    match command {
        ApiCommand::CastSpell(cmd) => Some(SettlementMatcher::CastSpell {
            spell_id: cmd.spell_id,
            expects_teleport: false,
            entered_portal_space: false,
            cast_finished: false,
        }),
        ApiCommand::UseEntity { guid, .. } => Some(SettlementMatcher::UseEntity { guid: *guid }),
        ApiCommand::CloseContainer { guid } => Some(SettlementMatcher::CloseContainer {
            guid: *guid,
            already_closed: false,
        }),
        ApiCommand::UseItem { source, target } => Some(SettlementMatcher::ItemUse {
            target_vendor: target.is_none().then_some(*source),
        }),
        ApiCommand::RequestAppraisal { guid, facts_only } => Some(SettlementMatcher::Appraisal {
            guid: *guid,
            facts_only: *facts_only,
        }),
        ApiCommand::ReadBookPage { book, page_index } => Some(SettlementMatcher::ReadBookPage {
            book: *book,
            page_index: *page_index,
        }),
        ApiCommand::SetCharacterTitle { title_id } => Some(SettlementMatcher::SetCharacterTitle {
            title_id: *title_id,
        }),
        // Continuous `Follow` never emits `LocalNavigationFinished` on arrival, so do not wait.
        ApiCommand::Steer(request)
            if !matches!(
                request.goal,
                holtburger_core::client::steering::LocalSteeringGoal::Follow { .. }
            ) =>
        {
            Some(SettlementMatcher::Navigation)
        }
        ApiCommand::VendorTrade(_) => Some(SettlementMatcher::VendorTrade),
        ApiCommand::SetCombatMode { mode } => Some(SettlementMatcher::CombatMode {
            expected: format_combat_mode(combat_mode_spec_to_core(*mode)),
        }),
        ApiCommand::Inventory(intent) => Some(SettlementMatcher::Inventory {
            item: intent.item,
            target: intent.target,
            examined_deadline: None,
        }),
        ApiCommand::ApplyEquipmentSet { bindings } => Some(SettlementMatcher::EquipmentSet {
            bindings: bindings.clone(),
        }),
        ApiCommand::AutoMergeContainer { .. } => Some(SettlementMatcher::AutoMerge),
        ApiCommand::SelectCharacter { .. } => Some(SettlementMatcher::SelectCharacter),
        ApiCommand::Logout => Some(SettlementMatcher::Logout),
        ApiCommand::Recall { .. } => Some(SettlementMatcher::Recall {
            entered_portal_space: false,
        }),
        _ => None,
    }
}

fn match_settlement(
    matcher: &mut SettlementMatcher,
    correlation_id: Option<u64>,
    envelope: &ApiEventEnvelope,
) -> Option<CommandOutcome> {
    match (matcher, &envelope.event) {
        (
            SettlementMatcher::CastSpell {
                expects_teleport,
                entered_portal_space,
                cast_finished,
                ..
            },
            event,
        ) => match event {
            ApiEvent::BusyOperationFinished {
                operation: BusyOperationKind::SpellCast,
                succeeded,
                error,
                weenie_error,
                timed_out,
            } => {
                if *expects_teleport && *succeeded && !*entered_portal_space {
                    *cast_finished = true;
                    return None;
                }
                Some(CommandOutcome::Busy(busy_outcome(
                    BusyOperationKind::SpellCast,
                    *succeeded,
                    error.clone(),
                    weenie_error.clone(),
                    *timed_out,
                    None,
                )))
            }
            ApiEvent::ErrorNotice {
                source,
                message,
                weenie_error,
                ..
            } if source == "client" => Some(CommandOutcome::Busy(busy_outcome(
                BusyOperationKind::SpellCast,
                false,
                Some(message.clone()),
                weenie_error.clone(),
                false,
                None,
            ))),
            ApiEvent::ErrorNotice {
                source,
                message,
                weenie_error,
                ..
            } if *expects_teleport
                && *cast_finished
                && !*entered_portal_space
                && is_command_aborting_error_source(source)
                && weenie_error.is_some() =>
            {
                Some(CommandOutcome::Busy(busy_outcome(
                    BusyOperationKind::SpellCast,
                    false,
                    Some(message.clone()),
                    weenie_error.clone(),
                    false,
                    None,
                )))
            }
            ApiEvent::LifecycleChanged {
                lifecycle: LifecyclePhaseView::PortalSpace { .. },
            } => {
                if *expects_teleport {
                    *entered_portal_space = true;
                    None
                } else {
                    Some(CommandOutcome::Busy(busy_outcome(
                        BusyOperationKind::SpellCast,
                        false,
                        Some("operation interrupted by portal transition".into()),
                        None,
                        false,
                        Some(true),
                    )))
                }
            }
            ApiEvent::LifecycleChanged {
                lifecycle: LifecyclePhaseView::InWorld,
            } if *expects_teleport && *entered_portal_space => {
                Some(CommandOutcome::Busy(busy_outcome(
                    BusyOperationKind::SpellCast,
                    true,
                    None,
                    None,
                    false,
                    Some(true),
                )))
            }
            ApiEvent::LifecycleChanged {
                lifecycle:
                    LifecyclePhaseView::LoggingOut
                    | LifecyclePhaseView::CharacterSelection { .. }
                    | LifecyclePhaseView::Exiting { .. },
            } => Some(CommandOutcome::Busy(busy_outcome(
                BusyOperationKind::SpellCast,
                false,
                Some(
                    if *entered_portal_space {
                        "spell teleport aborted during portal transition"
                    } else {
                        "operation aborted by lifecycle transition"
                    }
                    .into(),
                ),
                None,
                false,
                (*entered_portal_space).then_some(true),
            ))),
            _ => None,
        },
        (SettlementMatcher::UseEntity { .. }, event) => match event {
            ApiEvent::BusyOperationFinished {
                operation: BusyOperationKind::Use,
                succeeded,
                error,
                weenie_error,
                timed_out,
            } => Some(CommandOutcome::Busy(busy_outcome(
                BusyOperationKind::Use,
                *succeeded,
                error.clone(),
                weenie_error.clone(),
                *timed_out,
                None,
            ))),
            ApiEvent::LifecycleChanged {
                lifecycle: LifecyclePhaseView::PortalSpace { .. },
            } => Some(CommandOutcome::Busy(busy_outcome(
                BusyOperationKind::Use,
                true,
                None,
                None,
                false,
                Some(true),
            ))),
            ApiEvent::LifecycleChanged {
                lifecycle:
                    LifecyclePhaseView::LoggingOut
                    | LifecyclePhaseView::CharacterSelection { .. }
                    | LifecyclePhaseView::Exiting { .. },
            } => Some(CommandOutcome::Busy(busy_outcome(
                BusyOperationKind::Use,
                false,
                Some("operation aborted by lifecycle transition".into()),
                None,
                false,
                None,
            ))),
            _ => None,
        },
        (
            SettlementMatcher::CloseContainer {
                guid,
                already_closed,
            },
            ApiEvent::WorldContainerClosed { guid: event_guid },
        ) if event_guid == guid => Some(close_container_outcome(*guid, *already_closed)),
        (
            SettlementMatcher::CloseContainer { guid, .. },
            ApiEvent::LifecycleChanged {
                lifecycle:
                    LifecyclePhaseView::PortalSpace { .. }
                    | LifecyclePhaseView::LoggingOut
                    | LifecyclePhaseView::CharacterSelection { .. }
                    | LifecyclePhaseView::Exiting { .. },
            },
        ) => Some(CommandOutcome::CloseContainer(CloseContainerOutcome {
            guid: *guid,
            settled_by: "aborted".into(),
        })),
        (SettlementMatcher::ItemUse { .. }, ApiEvent::ItemUseFinished { sequence, outcome })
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
        (
            SettlementMatcher::ReadBookPage { book, page_index },
            ApiEvent::BookPageUpdated {
                guid: event_guid,
                book: book_view,
            },
        ) if event_guid == book => book_view
            .pages
            .iter()
            .find(|page| page.index == *page_index && page.text.is_some())
            .map(|page| {
                CommandOutcome::BookPage(BookPageOutcome {
                    book: *book,
                    page_index: *page_index,
                    author_name: page.author_name.clone(),
                    text: page.text.clone(),
                    error: None,
                })
            }),
        (
            SettlementMatcher::ReadBookPage { book, page_index },
            ApiEvent::ErrorNotice {
                source, message, ..
            },
        ) if is_command_aborting_error_source(source) => {
            Some(CommandOutcome::BookPage(BookPageOutcome {
                book: *book,
                page_index: *page_index,
                author_name: String::new(),
                text: None,
                error: Some(message.clone()),
            }))
        }
        (
            SettlementMatcher::Progression {
                target,
                before_state,
                ..
            },
            ApiEvent::ProgressionFeedback { feedback },
        ) => match feedback {
            ProgressionFeedbackView::Rejected { intent, reason }
                if holtburger_world::progression::ProgressionIntent::from(*intent).target()
                    == *target =>
            {
                Some(CommandOutcome::Progression(ProgressionOutcome {
                    target: (*target).into(),
                    succeeded: false,
                    previous_ranks: before_state.ranks,
                    resulting_ranks: before_state.ranks,
                    training: before_state.training,
                    xp_spent: 0,
                    credits_spent: 0,
                    error: Some(reason.clone()),
                }))
            }
            ProgressionFeedbackView::DispatchFailed { intent, message }
                if holtburger_world::progression::ProgressionIntent::from(*intent).target()
                    == *target =>
            {
                Some(CommandOutcome::Progression(ProgressionOutcome {
                    target: (*target).into(),
                    succeeded: false,
                    previous_ranks: before_state.ranks,
                    resulting_ranks: before_state.ranks,
                    training: before_state.training,
                    xp_spent: 0,
                    credits_spent: 0,
                    error: Some(message.clone()),
                }))
            }
            _ => None,
        },
        (
            SettlementMatcher::Progression {
                target,
                before_state,
                ..
            },
            ApiEvent::ErrorNotice {
                source, message, ..
            },
        ) if is_command_aborting_error_source(source) => {
            Some(CommandOutcome::Progression(ProgressionOutcome {
                target: (*target).into(),
                succeeded: false,
                previous_ranks: before_state.ranks,
                resulting_ranks: before_state.ranks,
                training: before_state.training,
                xp_spent: 0,
                credits_spent: 0,
                error: Some(message.clone()),
            }))
        }
        (SettlementMatcher::SetCharacterTitle { title_id }, ApiEvent::CharacterSheetUpdated) => {
            Some(CommandOutcome::CharacterTitle(CharacterTitleOutcome {
                title_id: *title_id,
                succeeded: true,
                error: None,
            }))
        }
        (
            SettlementMatcher::SetCharacterTitle { title_id },
            ApiEvent::ErrorNotice {
                source, message, ..
            },
        ) if is_command_aborting_error_source(source) => {
            Some(CommandOutcome::CharacterTitle(CharacterTitleOutcome {
                title_id: *title_id,
                succeeded: false,
                error: Some(message.clone()),
            }))
        }
        (SettlementMatcher::HousingRefresh, ApiEvent::HousingUpdated { housing })
            if !housing.refreshing =>
        {
            Some(CommandOutcome::HousingQuery(HousingQueryOutcome {
                succeeded: true,
                housing: Some(housing.clone()),
                error: None,
            }))
        }
        (SettlementMatcher::HousingAccess, ApiEvent::HousingUpdated { housing })
            if !housing.access.refreshing =>
        {
            Some(CommandOutcome::HousingQuery(HousingQueryOutcome {
                succeeded: true,
                housing: Some(housing.clone()),
                error: None,
            }))
        }
        (SettlementMatcher::HousingSearch { house_type }, ApiEvent::HousingUpdated { housing })
            if housing.search.pending_type.is_none()
                && housing
                    .search
                    .results
                    .as_ref()
                    .is_some_and(|r| r.house_type == *house_type) =>
        {
            Some(CommandOutcome::HousingQuery(HousingQueryOutcome {
                succeeded: true,
                housing: Some(housing.clone()),
                error: None,
            }))
        }
        (
            SettlementMatcher::HousingRefresh
            | SettlementMatcher::HousingAccess
            | SettlementMatcher::HousingSearch { .. },
            ApiEvent::ErrorNotice {
                source, message, ..
            },
        ) if is_command_aborting_error_source(source) => {
            Some(CommandOutcome::HousingQuery(HousingQueryOutcome {
                succeeded: false,
                housing: None,
                error: Some(message.clone()),
            }))
        }
        (
            SettlementMatcher::HousingPayment { sequence },
            ApiEvent::HousingPaymentFinished { result },
        ) if result.sequence == *sequence => Some(CommandOutcome::HousingPayment(result.clone())),
        (
            SettlementMatcher::HousingPayment { sequence },
            ApiEvent::LifecycleChanged {
                lifecycle:
                    LifecyclePhaseView::LoggingOut
                    | LifecyclePhaseView::CharacterSelection { .. }
                    | LifecyclePhaseView::Exiting { .. },
            },
        ) => Some(CommandOutcome::HousingPayment(HousingPaymentResultView {
            sequence: *sequence,
            crystal: Guid::NULL,
            outcome: HousingPaymentOutcomeView::Unresolved {
                reason: "housing payment interrupted by lifecycle transition".into(),
            },
        })),
        (
            SettlementMatcher::HousingManagement { sequence },
            ApiEvent::HousingManagementFinished { result },
        ) if result.sequence == *sequence => {
            Some(CommandOutcome::HousingManagement(result.clone()))
        }
        (
            SettlementMatcher::HousingManagement { sequence },
            ApiEvent::LifecycleChanged {
                lifecycle:
                    LifecyclePhaseView::LoggingOut
                    | LifecyclePhaseView::CharacterSelection { .. }
                    | LifecyclePhaseView::Exiting { .. },
            },
        ) => Some(CommandOutcome::HousingManagement(
            HousingManagementResultView {
                sequence: *sequence,
                generation: 0,
                outcome: HousingManagementOutcomeView::Unresolved {
                    reason: "housing management interrupted by lifecycle transition".into(),
                },
            },
        )),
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
            let settled_by = if removed.contains(item) {
                "despawned"
            } else {
                "updated"
            };
            Some(CommandOutcome::Inventory(InventoryOutcome {
                item: *item,
                settled_by: settled_by.into(),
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
        (
            SettlementMatcher::Inventory { item, .. },
            ApiEvent::ErrorNotice {
                source,
                message,
                item_guid,
                ..
            },
        ) if is_command_aborting_error_source(source)
            && (*item_guid == Some(*item)
                || (item_guid.is_none() && !matches!(source.as_str(), "wire" | "weenie"))) =>
        {
            Some(CommandOutcome::Inventory(InventoryOutcome {
                item: *item,
                settled_by: "rejected".into(),
                source_stack_count: None,
                created_item: None,
                error: Some(message.clone()),
            }))
        }
        (
            SettlementMatcher::EquipmentSet { bindings },
            ApiEvent::ErrorNotice {
                source, message, ..
            },
        ) if is_command_aborting_error_source(source) => {
            Some(CommandOutcome::EquipmentSet(EquipmentSetOutcome {
                settled_by: "rejected".into(),
                satisfied: 0,
                total: bindings.len(),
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
        (
            SettlementMatcher::Recall {
                entered_portal_space,
            },
            ApiEvent::LifecycleChanged {
                lifecycle: LifecyclePhaseView::PortalSpace { .. },
            },
        ) => {
            *entered_portal_space = true;
            None
        }
        (
            SettlementMatcher::Recall {
                entered_portal_space: true,
            },
            ApiEvent::LifecycleChanged {
                lifecycle: lifecycle @ LifecyclePhaseView::InWorld,
            },
        ) => Some(CommandOutcome::Lifecycle(LifecycleOutcome {
            lifecycle: lifecycle.phase(),
            rejection: None,
        })),
        (
            SettlementMatcher::Recall {
                entered_portal_space: false,
            },
            ApiEvent::BusyOperationFinished {
                operation: BusyOperationKind::Recall,
                succeeded: false,
                error,
                ..
            },
        ) => Some(CommandOutcome::Lifecycle(LifecycleOutcome {
            lifecycle: LifecyclePhase::InWorld,
            rejection: error.clone().or_else(|| Some("recall failed".into())),
        })),
        (
            SettlementMatcher::Recall {
                entered_portal_space,
            },
            ApiEvent::LifecycleChanged {
                lifecycle:
                    lifecycle @ (LifecyclePhaseView::LoggingOut
                    | LifecyclePhaseView::CharacterSelection { .. }
                    | LifecyclePhaseView::Exiting { .. }),
            },
        ) => Some(CommandOutcome::Lifecycle(LifecycleOutcome {
            lifecycle: lifecycle.phase(),
            rejection: Some(if *entered_portal_space {
                "recall aborted during portal transition".into()
            } else {
                "recall aborted by lifecycle transition".into()
            }),
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ItemUseCapabilityView;
    use holtburger_common::position::WorldPosition;
    use holtburger_common::properties::InventoryEntryKind;
    use holtburger_protocol::messages::{
        GameEvent, GameEventMessage, GameMessage, InventoryPutObjInContainerEventData,
    };
    use holtburger_world::entity::Entity;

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
            slot_kind: crate::types::InventorySlotKind::Item,
            category: "item".into(),
            stack_count: stack,
            max_stack_size: stack.map(|_| 100),
            is_rare: false,
            use_capability: ItemUseCapabilityView::Targeted,
        };

        let mut before = BTreeMap::new();
        before.insert(Guid(1), mk(1, "Pyreal", 273, Some(1000)));
        before.insert(Guid(2), mk(2, "Brimstone", 753, Some(4)));
        before.insert(Guid(3), mk(3, "Acid Infusion", 5322, Some(1)));

        let mut after = BTreeMap::new();
        after.insert(Guid(1), mk(1, "Pyreal", 273, Some(1000)));
        after.insert(Guid(2), mk(2, "Brimstone", 753, Some(3)));
        after.insert(Guid(4), mk(4, "Acid Oil", 5330, Some(1)));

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
    fn inventory_settlement_reports_despawned_on_removed_entity_facts() {
        let item = Guid(0x8000_0042);
        let mut matcher = SettlementMatcher::Inventory {
            item,
            target: InventoryTarget::Pickup { container: None },
            examined_deadline: None,
        };
        let removed_env = ApiEventEnvelope {
            seq: 1,
            timestamp_ms: 0,
            topic: crate::types::ApiEventTopic::EntitiesFacts,
            event: ApiEvent::EntityFactsChanged {
                upserted: Vec::new(),
                removed: vec![item],
            },
        };
        match match_settlement(&mut matcher, None, &removed_env) {
            Some(CommandOutcome::Inventory(inv)) => {
                assert_eq!(inv.item, item);
                assert_eq!(inv.settled_by, "despawned");
            }
            other => panic!("expected despawned inventory outcome, got {other:?}"),
        }

        let updated_env = ApiEventEnvelope {
            seq: 2,
            timestamp_ms: 0,
            topic: crate::types::ApiEventTopic::EntitiesFacts,
            event: ApiEvent::EntityFactsChanged {
                upserted: vec![item],
                removed: Vec::new(),
            },
        };
        match match_settlement(&mut matcher, None, &updated_env) {
            Some(CommandOutcome::Inventory(inv)) => {
                assert_eq!(inv.item, item);
                assert_eq!(inv.settled_by, "updated");
            }
            other => panic!("expected updated inventory outcome, got {other:?}"),
        }
    }

    #[test]
    fn wait_policy_resolves_command_defaults_and_caps_explicit_timeouts() {
        let omitted = WaitPolicy {
            until: WaitUntil::Settled,
            timeout_ms: None,
        };
        assert_eq!(
            omitted.effective_timeout_ms(DEFAULT_WAIT_TIMEOUT_MS),
            DEFAULT_WAIT_TIMEOUT_MS
        );
        assert_eq!(
            omitted.effective_timeout_ms(DEFAULT_RECALL_WAIT_TIMEOUT_MS),
            DEFAULT_RECALL_WAIT_TIMEOUT_MS
        );

        let explicit = WaitPolicy {
            until: WaitUntil::Settled,
            timeout_ms: Some(15_000),
        };
        assert_eq!(
            explicit.effective_timeout_ms(DEFAULT_RECALL_WAIT_TIMEOUT_MS),
            15_000
        );

        let capped = WaitPolicy {
            until: WaitUntil::Settled,
            timeout_ms: Some(crate::types::MAX_WAIT_TIMEOUT_MS + 10_000),
        };
        assert_eq!(
            capped.effective_timeout_ms(DEFAULT_WAIT_TIMEOUT_MS),
            crate::types::MAX_WAIT_TIMEOUT_MS
        );
    }

    #[test]
    fn pending_container_entity_guids_tracks_unmaterialized_world_container_contents() {
        use holtburger_common::position::WorldPosition;
        use holtburger_common::properties::InventoryEntryKind;
        use holtburger_protocol::messages::{
            GameEvent, GameEventMessage, GameMessage, ViewContentsEventData, ViewContentsEventItem,
        };
        use holtburger_world::entity::Entity;

        let mut world = holtburger_world::WorldState::synthetic();
        let player = Guid(0x5000_0001);
        let corpse = Guid(0x8008_0001);
        let ready = Guid(0x8008_0002);
        let pending = Guid(0x8008_0003);
        world.player.guid = player;
        world.entities.insert(Entity::new(
            corpse,
            "Corpse".into(),
            WorldPosition::default(),
        ));
        world
            .entities
            .insert(Entity::new(ready, "Key".into(), WorldPosition::default()));

        world.handle_message(&GameMessage::GameEvent(Box::new(GameEventMessage {
            target: player,
            sequence: 1,
            event: GameEvent::ViewContents(Box::new(ViewContentsEventData {
                container: corpse,
                items: vec![
                    ViewContentsEventItem {
                        guid: ready,
                        container_type: InventoryEntryKind::Item,
                    },
                    ViewContentsEventItem {
                        guid: pending,
                        container_type: InventoryEntryKind::Item,
                    },
                ],
            })),
        })));

        assert_eq!(
            pending_container_entity_guids(&world, corpse),
            HashSet::from([pending])
        );

        world
            .entities
            .insert(Entity::new(pending, "Gem".into(), WorldPosition::default()));
        assert!(pending_container_entity_guids(&world, corpse).is_empty());
    }

    #[test]
    fn cast_spell_settlement_fails_fast_on_client_error_notice() {
        let mut matcher = SettlementMatcher::CastSpell {
            spell_id: 1,
            expects_teleport: false,
            entered_portal_space: false,
            cast_finished: false,
        };
        let envelope = ApiEventEnvelope {
            seq: 1,
            timestamp_ms: 0,
            topic: crate::types::ApiEventTopic::Errors,
            event: ApiEvent::ErrorNotice {
                source: "client".into(),
                message: "Select a target before casting this spell.".into(),
                weenie_error: None,
                item_guid: None,
            },
        };
        let outcome = match_settlement(&mut matcher, None, &envelope);
        match outcome {
            Some(CommandOutcome::Busy(busy)) => {
                assert_eq!(busy.operation, BusyOperationKind::SpellCast);
                assert!(!busy.succeeded);
                assert!(!busy.timed_out);
                assert_eq!(
                    busy.error.as_deref(),
                    Some("Select a target before casting this spell.")
                );
            }
            other => panic!("expected failed SpellCast Busy outcome, got {other:?}"),
        }
    }

    #[test]
    fn classify_use_entity_expectation_distinguishes_vendors_npcs_and_world_containers() {
        use holtburger_common::properties::{ItemType, ObjectDescriptionFlag, PropertyInt};

        let mut world = holtburger_world::WorldState::synthetic();
        let vendor_guid = Guid(0x77F9_0002);
        let npc_guid = Guid(0x8000_0CBE);
        let chest_guid = Guid(0x77F9_0010);
        let locked_chest_guid = Guid(0x77F9_0011);
        let slumlord_guid = Guid(0x77F9_0012);

        let mut vendor = Entity::new(
            vendor_guid,
            "Archmage Asaina al-Arqis".into(),
            WorldPosition::default(),
        );
        vendor.flags = ObjectDescriptionFlag::VENDOR | ObjectDescriptionFlag::OPENABLE;
        vendor
            .properties
            .ints
            .insert(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        vendor
            .properties
            .ints
            .insert(PropertyInt::ItemsCapacity, 102);
        world.entities.insert(vendor);

        // Talking/quest NPCs (e.g. Facility Hub Warden) carry `ItemsCapacity` as creatures,
        // so they must never be mistaken for world containers.
        let mut npc = Entity::new(npc_guid, "Warden".into(), WorldPosition::default());
        npc.flags = ObjectDescriptionFlag::STUCK;
        npc.properties
            .ints
            .insert(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        npc.properties.ints.insert(PropertyInt::ItemsCapacity, 102);
        world.entities.insert(npc);

        let mut chest = Entity::new(chest_guid, "Chest".into(), WorldPosition::default());
        chest.flags = ObjectDescriptionFlag::OPENABLE;
        chest
            .properties
            .ints
            .insert(PropertyInt::ItemsCapacity, 102);
        world.entities.insert(chest);

        // Locked chests may omit `OPENABLE` while still advertising `ItemType::CONTAINER`.
        let mut locked_chest = Entity::new(
            locked_chest_guid,
            "Locked Chest".into(),
            WorldPosition::default(),
        );
        locked_chest.flags = ObjectDescriptionFlag::STUCK | ObjectDescriptionFlag::ATTACKABLE;
        locked_chest
            .properties
            .ints
            .insert(PropertyInt::ItemType, ItemType::CONTAINER.bits() as i32);
        locked_chest
            .properties
            .ints
            .insert(PropertyInt::ItemsCapacity, 102);
        world.entities.insert(locked_chest);

        // Non-container world objects carrying `ItemsCapacity` (e.g. housing slumlords) do not
        // open a world container UI on use.
        let mut slumlord = Entity::new(slumlord_guid, "Cottage".into(), WorldPosition::default());
        slumlord.flags = ObjectDescriptionFlag::STUCK;
        slumlord
            .properties
            .ints
            .insert(PropertyInt::ItemType, ItemType::MISC.bits() as i32);
        slumlord
            .properties
            .ints
            .insert(PropertyInt::ItemsCapacity, 10);
        world.entities.insert(slumlord);

        assert_eq!(
            classify_use_entity_expectation(&world, vendor_guid),
            UseEntityExpectation::Vendor
        );
        assert_eq!(
            classify_use_entity_expectation(&world, npc_guid),
            UseEntityExpectation::None
        );
        assert_eq!(
            classify_use_entity_expectation(&world, chest_guid),
            UseEntityExpectation::WorldContainer
        );
        assert_eq!(
            classify_use_entity_expectation(&world, locked_chest_guid),
            UseEntityExpectation::WorldContainer
        );
        assert_eq!(
            classify_use_entity_expectation(&world, slumlord_guid),
            UseEntityExpectation::None
        );

        let portal_guid = Guid(0x77F9_0013);
        let mut portal = Entity::new(portal_guid, "Mite Maze".into(), WorldPosition::default());
        portal.flags = ObjectDescriptionFlag::PORTAL;
        world.entities.insert(portal);
        assert_eq!(
            classify_use_entity_expectation(&world, portal_guid),
            UseEntityExpectation::Portal
        );
    }

    #[test]
    fn teleport_and_non_teleport_cast_spell_settlement_match_lifecycle_expectations() {
        let env = |event: ApiEvent| ApiEventEnvelope {
            seq: 1,
            timestamp_ms: 0,
            topic: crate::types::ApiEventTopic::Lifecycle,
            event,
        };

        // 1. PortalSending (immediate teleport before UseDone) settles on InWorld with succeeded: true.
        let mut sending = SettlementMatcher::CastSpell {
            spell_id: 5175,
            expects_teleport: true,
            entered_portal_space: false,
            cast_finished: false,
        };
        assert!(
            match_settlement(
                &mut sending,
                None,
                &env(ApiEvent::LifecycleChanged {
                    lifecycle: LifecyclePhaseView::PortalSpace {
                        world_generation: 2,
                        cause: holtburger_core::ClientWorldActivationCause::Teleport,
                    },
                }),
            )
            .is_none()
        );
        match match_settlement(
            &mut sending,
            None,
            &env(ApiEvent::LifecycleChanged {
                lifecycle: LifecyclePhaseView::InWorld,
            }),
        ) {
            Some(CommandOutcome::Busy(busy)) => {
                assert!(busy.succeeded);
                assert_eq!(busy.teleported, Some(true));
                assert_eq!(busy.error, None);
            }
            other => panic!("expected succeeded teleport Busy outcome, got {other:?}"),
        }

        // 2. PortalRecall (UseDone arrives 2s before PortalSpace) waits through PortalSpace -> InWorld.
        let mut recall = SettlementMatcher::CastSpell {
            spell_id: 2645,
            expects_teleport: true,
            entered_portal_space: false,
            cast_finished: false,
        };
        assert!(
            match_settlement(
                &mut recall,
                None,
                &env(ApiEvent::BusyOperationFinished {
                    operation: BusyOperationKind::SpellCast,
                    succeeded: true,
                    error: None,
                    weenie_error: None,
                    timed_out: false,
                }),
            )
            .is_none()
        );
        assert!(
            match_settlement(
                &mut recall,
                None,
                &env(ApiEvent::LifecycleChanged {
                    lifecycle: LifecyclePhaseView::PortalSpace {
                        world_generation: 2,
                        cause: holtburger_core::ClientWorldActivationCause::Teleport,
                    },
                }),
            )
            .is_none()
        );
        match match_settlement(
            &mut recall,
            None,
            &env(ApiEvent::LifecycleChanged {
                lifecycle: LifecyclePhaseView::InWorld,
            }),
        ) {
            Some(CommandOutcome::Busy(busy)) => {
                assert!(busy.succeeded);
                assert_eq!(busy.teleported, Some(true));
            }
            other => panic!("expected succeeded PortalRecall Busy outcome, got {other:?}"),
        }

        // 3. Failed PortalRecall (e.g. unlinked portal) fails fast with weenie_error.
        let mut failed_recall = SettlementMatcher::CastSpell {
            spell_id: 2645,
            expects_teleport: true,
            entered_portal_space: false,
            cast_finished: false,
        };
        match match_settlement(
            &mut failed_recall,
            None,
            &env(ApiEvent::BusyOperationFinished {
                operation: BusyOperationKind::SpellCast,
                succeeded: false,
                error: Some("You must link to a portal to recall it!".into()),
                weenie_error: Some("YouMustLinkToPortalToRecall".into()),
                timed_out: false,
            }),
        ) {
            Some(CommandOutcome::Busy(busy)) => {
                assert!(!busy.succeeded);
                assert_eq!(
                    busy.weenie_error.as_deref(),
                    Some("YouMustLinkToPortalToRecall")
                );
                assert_eq!(busy.teleported, None);
            }
            other => panic!("expected failed PortalRecall Busy outcome, got {other:?}"),
        }

        // 4. Non-teleport spell interrupted by PortalSpace still reports failure.
        let mut combat_spell = SettlementMatcher::CastSpell {
            spell_id: 26,
            expects_teleport: false,
            entered_portal_space: false,
            cast_finished: false,
        };
        match match_settlement(
            &mut combat_spell,
            None,
            &env(ApiEvent::LifecycleChanged {
                lifecycle: LifecyclePhaseView::PortalSpace {
                    world_generation: 2,
                    cause: holtburger_core::ClientWorldActivationCause::Teleport,
                },
            }),
        ) {
            Some(CommandOutcome::Busy(busy)) => {
                assert!(!busy.succeeded);
                assert_eq!(
                    busy.error.as_deref(),
                    Some("operation interrupted by portal transition")
                );
                assert_eq!(busy.teleported, Some(true));
            }
            other => panic!("expected interrupted non-teleport Busy outcome, got {other:?}"),
        }
    }

    #[test]
    fn unrelated_container_close_or_other_item_error_does_not_reject_inventory_settlement() {
        let item = Guid(0x8000_0042);
        let other_item = Guid(0x8000_0099);
        let mut matcher = SettlementMatcher::Inventory {
            item,
            target: InventoryTarget::Pickup { container: None },
            examined_deadline: None,
        };
        let container_close_err = ApiEventEnvelope {
            seq: 1,
            timestamp_ms: 0,
            topic: crate::types::ApiEventTopic::Errors,
            event: ApiEvent::ErrorNotice {
                source: "container".into(),
                message: "Container close was not confirmed. Access remains closed; you may try using the container again.".into(),
                weenie_error: None,
                item_guid: None,
            },
        };
        assert!(match_settlement(&mut matcher, None, &container_close_err).is_none());

        // Container-close timeout notices must not be misclassified as wire errors in SettlementTrace.
        let mut trace = SettlementTrace::default();
        trace.observe(&container_close_err.event);
        assert!(trace.last_wire_error().is_none());

        // Non-Give inventory commands must ignore InventoryItemExamined; Give arms POST_EXAMINE_WAIT.
        let now = tokio::time::Instant::now();
        let examined_ev = ApiEvent::InventoryItemExamined { item };
        assert!(!matcher.observe_intermediate(&examined_ev, now));
        assert!(
            matcher
                .poll_secondary_deadline(now + POST_EXAMINE_WAIT)
                .is_none()
        );

        let mut give_matcher = SettlementMatcher::Inventory {
            item,
            target: InventoryTarget::Give {
                guid: Guid(0x7000_0001),
            },
            examined_deadline: None,
        };
        assert!(give_matcher.observe_intermediate(&examined_ev, now));
        assert!(give_matcher.poll_secondary_deadline(now).is_none());
        match give_matcher.poll_secondary_deadline(now + POST_EXAMINE_WAIT) {
            Some(CommandOutcome::Inventory(inv)) => {
                assert_eq!(inv.item, item);
                assert_eq!(inv.settled_by, "examined");
            }
            other => panic!("expected examined Inventory outcome, got {other:?}"),
        }

        let other_item_err = ApiEventEnvelope {
            seq: 2,
            timestamp_ms: 0,
            topic: crate::types::ApiEventTopic::Errors,
            event: ApiEvent::ErrorNotice {
                source: "wire".into(),
                message:
                    "Inventory save failed for 0x80000099: You have solved this quest too recently."
                        .into(),
                weenie_error: Some("YouHaveSolvedThisQuestTooRecently".into()),
                item_guid: Some(other_item),
            },
        };
        assert!(match_settlement(&mut matcher, None, &other_item_err).is_none());

        let matching_item_err = ApiEventEnvelope {
            seq: 3,
            timestamp_ms: 0,
            topic: crate::types::ApiEventTopic::Errors,
            event: ApiEvent::ErrorNotice {
                source: "wire".into(),
                message:
                    "Inventory save failed for 0x80000042: You have solved this quest too recently."
                        .into(),
                weenie_error: Some("YouHaveSolvedThisQuestTooRecently".into()),
                item_guid: Some(item),
            },
        };
        match match_settlement(&mut matcher, None, &matching_item_err) {
            Some(CommandOutcome::Inventory(inv)) => {
                assert_eq!(inv.item, item);
                assert_eq!(inv.settled_by, "rejected");
            }
            other => panic!("expected rejected Inventory outcome, got {other:?}"),
        }
    }

    #[test]
    fn concurrent_inventory_pickups_do_not_misattribute_uncorrelated_too_busy_notice() {
        let item_a = Guid(0x8000_0001);
        let item_b = Guid(0x8000_0002);
        let mut waiter_a = SettlementMatcher::Inventory {
            item: item_a,
            target: InventoryTarget::Pickup { container: None },
            examined_deadline: None,
        };
        let mut waiter_b = SettlementMatcher::Inventory {
            item: item_b,
            target: InventoryTarget::Pickup { container: None },
            examined_deadline: None,
        };

        // Packet 1 from server when pickup B collides with in-flight pickup A:
        // uncorrelated `WeenieError(YoureTooBusy)` with `item_guid: None`.
        let uncorrelated_busy = ApiEventEnvelope {
            seq: 1,
            timestamp_ms: 0,
            topic: crate::types::ApiEventTopic::Errors,
            event: ApiEvent::ErrorNotice {
                source: "wire".into(),
                message: "You're too busy!".into(),
                weenie_error: Some("YoureTooBusy".into()),
                item_guid: None,
            },
        };
        assert!(match_settlement(&mut waiter_a, None, &uncorrelated_busy).is_none());
        assert!(match_settlement(&mut waiter_b, None, &uncorrelated_busy).is_none());

        // Packet 2: item-scoped `InventoryServerSaveFailed` for item B enriched with YoureTooBusy.
        let scoped_busy_b = ApiEventEnvelope {
            seq: 2,
            timestamp_ms: 1,
            topic: crate::types::ApiEventTopic::Errors,
            event: ApiEvent::ErrorNotice {
                source: "wire".into(),
                message: "Inventory save failed for 0x80000002: You're too busy!".into(),
                weenie_error: Some("YoureTooBusy".into()),
                item_guid: Some(item_b),
            },
        };
        assert!(match_settlement(&mut waiter_a, None, &scoped_busy_b).is_none());
        match match_settlement(&mut waiter_b, None, &scoped_busy_b) {
            Some(CommandOutcome::Inventory(inv)) => {
                assert_eq!(inv.item, item_b);
                assert_eq!(inv.settled_by, "rejected");
                assert!(
                    inv.error
                        .as_deref()
                        .is_some_and(|e| e.contains("You're too busy!")),
                    "expected busy reason on item B rejection, got {:?}",
                    inv.error
                );
            }
            other => panic!("expected rejected Inventory outcome for item B, got {other:?}"),
        }

        // Packet 3: item A actually moved cleanly into inventory.
        let moved_a = ApiEventEnvelope {
            seq: 3,
            timestamp_ms: 2,
            topic: crate::types::ApiEventTopic::EntitiesFacts,
            event: ApiEvent::EntityFactsChanged {
                upserted: vec![item_a],
                removed: vec![],
            },
        };
        match match_settlement(&mut waiter_a, None, &moved_a) {
            Some(CommandOutcome::Inventory(inv)) => {
                assert_eq!(inv.item, item_a);
                assert_eq!(inv.settled_by, "updated");
                assert_eq!(inv.error, None);
            }
            other => panic!("expected updated Inventory outcome for item A, got {other:?}"),
        }
    }

    #[test]
    fn inventory_target_settled_rejects_sibling_slot_shifts_and_handles_multislot_and_facts() {
        let pack = Guid(0x5000_0001);
        let alt_pack = Guid(0x5000_0002);
        let item_guid = Guid(0x810b_d960);

        let make_facts = |location: EntityStorageLocation, owned: bool| {
            let mut world = holtburger_world::WorldState::synthetic();
            world.player.guid = pack;
            world.entities.insert(holtburger_world::entity::Entity::new(
                pack,
                "Hero".into(),
                holtburger_common::position::WorldPosition::default(),
            ));
            world.entities.insert(holtburger_world::entity::Entity::new(
                item_guid,
                "Hauberk".into(),
                holtburger_common::position::WorldPosition::default(),
            ));
            let mut facts = world.client_entity_facts(item_guid).unwrap().unwrap();
            facts.location = location;
            facts.owned_by_player = owned;
            facts
        };

        let before_in_pack = InventoryItemSnapshot::from_facts(&make_facts(
            EntityStorageLocation::Contained {
                parent_guid: pack,
                slot: StorageSlot::Item { index: 2 },
            },
            true,
        ));
        let after_shifted = InventoryItemSnapshot::from_facts(&make_facts(
            EntityStorageLocation::Contained {
                parent_guid: pack,
                slot: StorageSlot::Item { index: 3 },
            },
            true,
        ));
        let after_wielded = InventoryItemSnapshot::from_facts(&make_facts(
            EntityStorageLocation::Equipped {
                wearer_guid: pack,
                mask: Some(
                    (EquipMask::CHEST_ARMOR
                        | EquipMask::ABDOMEN_ARMOR
                        | EquipMask::UPPER_ARM_ARMOR)
                        .bits(),
                ),
            },
            true,
        ));

        // Same-pack sibling slot shifts are invisible to slot-index-free placement, so they never
        // prematurely settle EquipPreferred, Equipment, Container, or Item moves.
        assert_eq!(before_in_pack, after_shifted);
        assert!(!inventory_target_settled(
            InventoryTarget::EquipPreferred { alternate: false },
            &before_in_pack,
            &after_shifted,
        ));
        assert!(!inventory_target_settled(
            InventoryTarget::Item { guid: alt_pack },
            &before_in_pack,
            &after_shifted,
        ));
        assert!(inventory_target_settled(
            InventoryTarget::EquipPreferred { alternate: false },
            &before_in_pack,
            &after_wielded,
        ));

        // Equipment(single slot bit) settles when multi-slot armor equips with a superset mask,
        // while rejecting unchanged pack items and zero masks.
        assert!(!inventory_target_settled(
            InventoryTarget::Equipment {
                mask: EquipMask::CHEST_ARMOR.bits(),
            },
            &before_in_pack,
            &after_shifted,
        ));
        assert!(!inventory_target_settled(
            InventoryTarget::Equipment { mask: 0 },
            &before_in_pack,
            &after_wielded,
        ));
        assert!(inventory_target_settled(
            InventoryTarget::Equipment {
                mask: EquipMask::CHEST_ARMOR.bits(),
            },
            &before_in_pack,
            &after_wielded,
        ));

        // Unequip and Ground transitions work cleanly from ClientEntityFacts alone.
        assert!(inventory_target_settled(
            InventoryTarget::Unequip,
            &after_wielded,
            &before_in_pack,
        ));
        let on_ground =
            InventoryItemSnapshot::from_facts(&make_facts(EntityStorageLocation::None, false));
        assert!(inventory_target_settled(
            InventoryTarget::Ground,
            &before_in_pack,
            &on_ground,
        ));
        assert!(!inventory_target_settled(
            InventoryTarget::Pickup { container: None },
            &on_ground,
            &on_ground,
        ));
        assert!(inventory_target_settled(
            InventoryTarget::Pickup { container: None },
            &on_ground,
            &before_in_pack,
        ));

        // Container transfer must land in the target container, not a sibling shift in the old pack.
        assert!(!inventory_target_settled(
            InventoryTarget::Container { guid: alt_pack },
            &before_in_pack,
            &after_shifted,
        ));
        let after_in_alt = InventoryItemSnapshot::from_facts(&make_facts(
            EntityStorageLocation::Contained {
                parent_guid: alt_pack,
                slot: StorageSlot::Item { index: 0 },
            },
            true,
        ));
        assert!(inventory_target_settled(
            InventoryTarget::Container { guid: alt_pack },
            &before_in_pack,
            &after_in_alt,
        ));
    }
}
