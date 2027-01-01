//! Pure projection and validation helpers converting world/core state to Live API wire views.

use std::collections::BTreeMap;

use holtburger_common::Guid;
use holtburger_common::position::{WorldCoordinates, WorldPosition};
use holtburger_common::properties::{
    EquipMask, PropertyBool, PropertyFloat, PropertyInt, WorldObjectExt as _,
    WorldObjectPropertyAccessors as _,
};
use holtburger_content::spells::SpellComponentCatalog;
use holtburger_core::client::inventory_storage::EquipmentStoragePolicy;
use holtburger_core::client::spell_inspection::{SpellFormulaResult, SpellInspectionOutcome};
use holtburger_core::client::types::ClientAttackProfile;
use holtburger_protocol::messages::combat::{AttackHeight, CombatMode};
use holtburger_world::context::WorldContext as _;
use holtburger_world::entity::Entity;
use holtburger_world::entity_facts::{
    ClientEntityFacts, CorpseState, EntityDescription, EntityStorageLocation, StorageCoverage,
};
use holtburger_world::item_use::ItemUseCapability;
use holtburger_world::spell::SpellExtrasInfo;
use holtburger_world::state::allegiance::AllegianceMember;
use holtburger_world::state::storage::{PackEntryKind, StorageSlot};

use crate::event_log::decode_damage_types;
use crate::hooks::{ApiError, ApiResult};
use crate::types::{
    AllegianceMemberView, AllegianceProfileView, AllegianceView, AttackHeightSpec,
    AttackProfileSpec, CombatModeSpec, ContactStateView, EntityFactsView, EntityPropertiesView,
    EntitySummary, EquipmentBindingSpec, FellowshipMemberView, FellowshipView, FriendView,
    InventoryItemView, InventorySlotKind, ItemUseCapabilityView, OutdoorCoordsView,
    SpellCastReadinessView, SpellDefinitionView, SpellFormulaPreview, SpellIngredientView,
    SpellInspectionPreview, SquelchCharacterView, SquelchGlobalView, SquelchView,
    UnknownEntityPropertiesView, WeaponProfileView,
};

pub(crate) fn format_combat_mode(mode: CombatMode) -> &'static str {
    match mode {
        CombatMode::NonCombat => "peace",
        CombatMode::Melee => "melee",
        CombatMode::Missile => "missile",
        CombatMode::Magic => "magic",
        CombatMode::Undef => "undef",
    }
}

pub(super) fn combat_mode_spec_to_core(mode: CombatModeSpec) -> CombatMode {
    match mode {
        CombatModeSpec::Peace => CombatMode::NonCombat,
        CombatModeSpec::Melee => CombatMode::Melee,
        CombatModeSpec::Missile => CombatMode::Missile,
        CombatModeSpec::Magic => CombatMode::Magic,
    }
}

pub(super) fn project_weapon_profile(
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

pub(super) fn into_core_attack_profile(spec: AttackProfileSpec) -> ApiResult<ClientAttackProfile> {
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

pub(super) fn from_core_attack_profile(profile: ClientAttackProfile) -> AttackProfileSpec {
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

pub(super) fn entity_body_pose(
    world: &holtburger_world::WorldState,
    guid: Guid,
) -> Option<WorldPosition> {
    world
        .runtime_body_id_for_guid(guid)
        .and_then(|body_id| world.scene.body(body_id))
        .map(|body| body.pose)
}

pub(super) fn build_entity_summary(
    entity: &Entity,
    facts: Option<&ClientEntityFacts>,
    self_pos: Option<WorldPosition>,
    body_position: Option<WorldPosition>,
    is_targeting_self: bool,
) -> EntitySummary {
    let class = holtburger_world::entity_classification::classify_entity(entity);
    let category = class.as_str().to_string();
    let is_vendor = class == holtburger_world::entity_classification::EntityClass::Vendor
        || facts
            .and_then(|f| f.nearby.as_ref())
            .is_some_and(|n| n.vendor);
    let is_hostile = facts.is_some_and(|f| f.is_hostile);
    let is_dead = entity.is_dead();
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
    let distance_to_self = is_world_placed
        .then(|| {
            self_pos.and_then(|p| {
                // Distant landblocks (> 2 blocks away, e.g., a stale prior dungeon or pre-sync
                // portal-transition entity) share no meaningful Euclidean distance with self.
                p.in_local_neighborhood(&entity.position)
                    .then(|| p.distance_to(&entity.position))
            })
        })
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
        is_targeting_self,
        is_dead,
        is_vendor,
        is_rare: entity.is_rare(),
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

fn map_display_keys<K: std::fmt::Display, V: Clone>(src: &BTreeMap<K, V>) -> BTreeMap<String, V> {
    src.iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

fn map_debug_keys<'a, K: std::fmt::Debug + 'a, V: Clone + 'a>(
    src: impl Iterator<Item = (&'a K, &'a V)>,
) -> BTreeMap<String, V> {
    src.map(|(k, v)| (format!("{k:?}"), v.clone())).collect()
}

pub(super) fn extract_entity_properties(entity: &Entity) -> EntityPropertiesView {
    let props = &entity.properties;
    let unknown = (!props.unknown.is_empty()).then(|| UnknownEntityPropertiesView {
        ints: map_display_keys(&props.unknown.ints),
        int64s: map_display_keys(&props.unknown.int64s),
        floats: map_display_keys(&props.unknown.floats),
        bools: map_display_keys(&props.unknown.bools),
        strings: map_display_keys(&props.unknown.strings),
        dids: map_display_keys(&props.unknown.dids),
        iids: map_display_keys(&props.unknown.iids),
    });
    EntityPropertiesView {
        ints: map_debug_keys(props.ints.iter()),
        int64s: map_debug_keys(props.int64s.iter()),
        floats: map_debug_keys(props.floats.iter()),
        bools: map_debug_keys(props.bools.iter()),
        strings: map_debug_keys(props.strings.iter()),
        dids: map_debug_keys(props.dids.iter()),
        iids: map_debug_keys(props.iids.iter()),
        unknown,
    }
}

pub(super) fn spell_view(
    id: u32,
    info: &holtburger_world::spell::SpellInfo,
) -> SpellDefinitionView {
    let duration = match &info.extras {
        SpellExtrasInfo::Enchantment { duration, .. } => Some(*duration),
        _ => None,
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
        casting_route: info.casting_route(),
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
        Some(EntityDescription::Known { use_capability, .. }) => *use_capability,
        None | Some(EntityDescription::Pending) => ItemUseCapability::Unavailable,
    }
}

fn project_slot_kind(slot: StorageSlot) -> InventorySlotKind {
    match slot {
        StorageSlot::Item { .. } => InventorySlotKind::Item,
        StorageSlot::Pack {
            kind: PackEntryKind::Container,
            ..
        } => InventorySlotKind::Container,
        StorageSlot::Pack {
            kind: PackEntryKind::Foci,
            ..
        } => InventorySlotKind::Foci,
        StorageSlot::Pending => InventorySlotKind::Pending,
    }
}

pub(super) fn build_inventory_item_view(
    entity: &Entity,
    container: Guid,
    facts: Option<&ClientEntityFacts>,
) -> InventoryItemView {
    let class = holtburger_world::entity_classification::classify_entity(entity);
    let category = class.as_str().to_string();
    let stack_count = facts
        .and_then(|f| match &f.description {
            EntityDescription::Known { stack_count, .. } => *stack_count,
            EntityDescription::Pending => None,
        })
        .or_else(|| entity.is_stackable().then(|| entity.stack_size()));
    let slot_kind = match facts.map(|f| f.location) {
        Some(EntityStorageLocation::Contained { slot, .. }) => project_slot_kind(slot),
        _ => InventorySlotKind::Pending,
    };
    InventoryItemView {
        guid: entity.guid,
        name: entity.name().to_string(),
        wcid: entity.wcid,
        container,
        slot_kind,
        category,
        stack_count,
        max_stack_size: entity.max_stack_size(),
        is_rare: entity.is_rare(),
        use_capability: project_use_capability(facts),
    }
}

pub(super) fn project_entity_facts(entity: &Entity, facts: &ClientEntityFacts) -> EntityFactsView {
    let use_capability = project_use_capability(Some(facts));
    let lock_tool = facts.lock_tool;
    let (item_capacity, pack_capacity) = match facts.storage {
        StorageCoverage::Container {
            item_capacity,
            pack_capacity,
            ..
        } => (item_capacity, pack_capacity),
        StorageCoverage::NotEstablished => (None, None),
    };
    let (is_corpse, corpse_open) = match &facts.corpse {
        Some(CorpseState::Opened) => (true, true),
        Some(CorpseState::Unopened) => (true, false),
        None => (false, false),
    };
    let is_world_placed = matches!(facts.location, EntityStorageLocation::None)
        && !entity.position.landblock_id.is_null();
    let blocks_movement = is_world_placed && entity.is_solid_non_missile();
    let reports_collisions = is_world_placed && entity.physics.effective().reporting.enabled;
    let is_open = is_world_placed
        .then(|| entity.live_world_door_is_open())
        .flatten()
        .or_else(|| entity.get_bool_prop_opt(PropertyBool::Open));
    let lock_difficulty = (facts.is_locked == Some(true))
        .then(|| entity.get_int_prop(PropertyInt::ResistLockpick))
        .flatten();
    EntityFactsView {
        use_capability,
        is_locked: facts.is_locked,
        lock_difficulty,
        is_open,
        blocks_movement,
        reports_collisions,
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

pub(super) fn project_spell_inspection(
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

pub(super) fn project_spell_formula(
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

pub(super) fn project_fellowship(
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

pub(super) fn project_friends(
    friends: &holtburger_world::state::friends::FriendsState,
) -> Vec<FriendView> {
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

pub(super) fn validate_equipment_set_bindings(bindings: &[EquipmentBindingSpec]) -> ApiResult<()> {
    if bindings.is_empty() {
        return Err(ApiError::invalid(
            "apply-equipment-set requires at least one binding",
        ));
    }
    for (idx, binding) in bindings.iter().enumerate() {
        if EquipMask::from_bits_truncate(binding.equip_mask).is_empty() {
            return Err(ApiError::invalid(format!(
                "equipment binding at index {idx} has empty or unknown equipMask ({})",
                binding.equip_mask
            )));
        }
    }
    Ok(())
}

pub(super) fn count_satisfied_equipment_bindings(
    world: &holtburger_world::WorldState,
    bindings: &[EquipmentBindingSpec],
) -> usize {
    bindings
        .iter()
        .filter(|binding| {
            let target = EquipMask::from_bits_truncate(binding.equip_mask);
            match binding.item {
                Some(guid) => world
                    .equipment_mask(guid)
                    .is_some_and(|mask| mask.intersects(target)),
                None => !world
                    .player_equipment()
                    .any(|(_, mask)| mask.intersects(target)),
            }
        })
        .count()
}

pub(super) fn equip_mask_slot_names(mask: EquipMask) -> Vec<String> {
    mask.iter_names()
        .map(|(name, _)| name.to_ascii_lowercase().replace('_', "-"))
        .collect()
}

pub(super) fn default_equipment_storage_policy(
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

pub(super) fn project_allegiance(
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

pub(super) fn project_squelch(
    squelch: &holtburger_world::state::squelch::SquelchState,
) -> SquelchView {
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

/// Normalizes common Unicode punctuation (dashes, curly quotes, ellipsis, NBSP) to plain ASCII
/// so outgoing chat messages render cleanly on servers that decode single-byte wire text as ASCII/UTF-8.
pub(super) fn normalize_chat_text(text: String) -> String {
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

pub(super) fn project_contact_state(contact: holtburger_world::ContactState) -> ContactStateView {
    match contact {
        holtburger_world::ContactState::Unknown => ContactStateView::Unknown,
        holtburger_world::ContactState::Airborne => ContactStateView::Airborne,
        holtburger_world::ContactState::Sliding => ContactStateView::Sliding,
        holtburger_world::ContactState::Grounded => ContactStateView::Grounded,
    }
}

pub(super) fn project_outdoor_coords(pos: WorldPosition) -> Option<OutdoorCoordsView> {
    if pos.landblock_id.is_null() || pos.is_indoors() {
        return None;
    }
    let coords = pos.to_world_coords();
    match coords {
        WorldCoordinates::Outdoor { lat, lon, alt } => {
            let label = coords.outdoor_label()?;
            Some(OutdoorCoordsView {
                lat,
                lon,
                alt,
                label,
            })
        }
        WorldCoordinates::Indoor { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_chat_text_converts_unicode_punctuation_to_ascii() {
        assert_eq!(
            normalize_chat_text(
                "Opening portal \u{2014} hop in\u{2026} \u{201C}now\u{201D} \u{2018}ok\u{2019}\u{00A0}\u{2013} go!"
                    .into()
            ),
            "Opening portal -- hop in... \"now\" 'ok' - go!"
        );
        assert_eq!(
            normalize_chat_text("Plain ASCII 123".into()),
            "Plain ASCII 123"
        );
    }

    #[test]
    fn project_slot_kind_distinguishes_item_container_foci_and_pending() {
        assert_eq!(
            project_slot_kind(StorageSlot::Item { index: 0 }),
            InventorySlotKind::Item
        );
        assert_eq!(
            project_slot_kind(StorageSlot::Pack {
                index: 0,
                kind: PackEntryKind::Container,
            }),
            InventorySlotKind::Container
        );
        assert_eq!(
            project_slot_kind(StorageSlot::Pack {
                index: 1,
                kind: PackEntryKind::Foci,
            }),
            InventorySlotKind::Foci
        );
        assert_eq!(
            project_slot_kind(StorageSlot::Pending),
            InventorySlotKind::Pending
        );
    }
}
