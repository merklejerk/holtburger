use crate::WorldEvent;
use crate::player::mutations::{SkillUpdateParams, VitalUpdateParams};
use crate::spatial::RuntimeBodyResetCause;
use crate::state::WorldState;
use holtburger_protocol::messages::*;

pub(crate) fn handle_message(
    state: &mut WorldState,
    message: &GameMessage,
    events: &mut Vec<WorldEvent>,
) -> bool {
    match message {
        GameMessage::ObjectCreate(data) | GameMessage::UpdateObject(data) => {
            if data.public_weenie_desc.guid == state.player.guid
                && state.player.guid != holtburger_common::Guid::NULL
                && let Some(pos) = data.pos
            {
                state.sync_player_position(pos);
            }
            false
        }
        GameMessage::UpdatePosition(data) => {
            if data.guid == state.player.guid && state.player.guid != holtburger_common::Guid::NULL
            {
                let known_teleport_sequence = state.player.teleport_sequence;
                let known_force_position_sequence = state.player.force_position_sequence;
                let accepted = state.player.apply_position_from_server(&data.pos, events);
                if accepted {
                    if holtburger_common::sequence::is_newer_u16(
                        data.pos.teleport_sequence,
                        known_teleport_sequence,
                    ) {
                        state.retire_local_player_motion_epoch(events);
                    }
                    events.push(WorldEvent::SelfUpdatePosition {
                        position: data.pos.pos,
                        known_teleport_sequence,
                        known_force_position_sequence,
                        teleport_sequence: data.pos.teleport_sequence,
                        force_position_sequence: data.pos.force_position_sequence,
                    });
                }
                return true;
            }
            false
        }
        GameMessage::PrivateUpdatePosition(_) | GameMessage::PublicUpdatePosition(_) => false,
        GameMessage::VectorUpdate(data) => {
            if data.guid == state.player.guid && state.player.guid != holtburger_common::Guid::NULL
            {
                if !state
                    .player
                    .admit_server_vector_sequences(data.instance_sequence, data.vector_sequence)
                {
                    return true;
                }
                events.extend(state.record_player_server_vectors(data.velocity, data.omega));
                return true;
            }
            false
        }
        GameMessage::PlayerTeleport(data) => {
            if holtburger_common::sequence::is_newer_u16(
                state.player.teleport_sequence,
                data.teleport_sequence,
            ) || state.player_is_dead()
                && state.player.teleport_sequence == data.teleport_sequence
            {
                return true;
            }
            state.close_world_container();
            state.clear_recent_player_attackers();
            state.player.set_teleport_sequence(data.teleport_sequence);
            events
                .extend(state.suspend_runtime_bodies(RuntimeBodyResetCause::TeleportOrWorldReset));
            events.push(WorldEvent::TeleportStarted {
                sequence: data.teleport_sequence,
            });
            true
        }
        GameMessage::PrivateUpdateAttribute(data) => {
            apply_attribute_update(state, data, events);
            true
        }
        GameMessage::PublicUpdateAttribute(data) => {
            apply_attribute_update(state, data, events);
            true
        }
        GameMessage::PrivateUpdateSkill(data) => {
            apply_skill_update(state, data, events);
            true
        }
        GameMessage::PublicUpdateSkill(data) => {
            apply_skill_update(state, data, events);
            true
        }
        GameMessage::PrivateUpdateVital(data) => {
            apply_vital_update(state, data, events);
            true
        }
        GameMessage::PublicUpdateVital(data) => {
            apply_vital_update(state, data, events);
            true
        }
        GameMessage::PrivateUpdateVitalCurrent(data) => {
            let UpdateVitalCurrent { vital, current, .. } = &**data;
            state.player.update_vital_current(*vital, *current, events);
            if crate::stats::VitalType::from_id(*vital) == Some(crate::stats::VitalType::Health) {
                state.sync_local_player_entity_health(std::time::Instant::now(), events);
            }
            true
        }
        GameMessage::GameEvent(_) => false,
        _ => false,
    }
}

pub(crate) fn handle_event(
    state: &mut WorldState,
    event: &GameEventMessage,
    observed_at: std::time::Instant,
    events: &mut Vec<WorldEvent>,
) -> bool {
    match &event.event {
        GameEvent::CharacterTitle(data) => {
            if event.target == state.player.guid
                && state.player.guid != holtburger_common::Guid::NULL
            {
                state.player.character_titles = Some(data.title_ids.iter().copied().collect());
                events.push(state.set_player_character_title(data.selected_id));
                events.push(WorldEvent::PlayerTitlesUpdated);
            }
            true
        }
        GameEvent::UpdateTitle(data) => {
            if event.target == state.player.guid
                && state.player.guid != holtburger_common::Guid::NULL
            {
                // A grant before the initial table does not claim a complete registry.
                if let Some(titles) = &mut state.player.character_titles {
                    titles.insert(data.title_id);
                }
                if data.set_as_display {
                    events.push(state.set_player_character_title(data.title_id));
                }
                events.push(WorldEvent::PlayerTitlesUpdated);
            }
            true
        }
        GameEvent::PlayerDescription(data) => {
            if data.guid != state.player.guid {
                state.close_world_container();
            }
            state.player.hydrate_from_player_description(
                data,
                &state.xp_table,
                &state.skill_table,
                &state.secondary_attribute_table,
                events,
            );
            // The entity's properties carry augmentation inputs. Install them before the
            // first derived-stat publication so the initial sheet matches later refreshes.
            state.apply_player_description_world_state(data);
            state.emit_player_derived_stats(events);
            state.emit_player_info(events);
            true
        }
        GameEvent::MagicUpdateEnchantment(_)
        | GameEvent::MagicUpdateMultipleEnchantments(_)
        | GameEvent::MagicRemoveEnchantment(_)
        | GameEvent::MagicDispelEnchantment(_)
        | GameEvent::MagicRemoveMultipleEnchantments(_)
        | GameEvent::MagicDispelMultipleEnchantments(_)
        | GameEvent::MagicPurgeEnchantments(_)
        | GameEvent::MagicPurgeBadEnchantments(_) => {
            handle_enchantment_event(state, &event.event, events)
        }
        GameEvent::MagicUpdateSpell(data) => {
            state.player.add_spell(data.spell_id as u32, events);
            true
        }
        GameEvent::MagicRemoveSpell(data) => {
            state.player.remove_spell(data.spell_id as u32, events);
            true
        }
        GameEvent::UpdateHealth(data) => {
            state.update_health_fraction_at(data.target, data.health, observed_at, events)
        }
        _ => false,
    }
}

fn handle_enchantment_event(
    state: &mut WorldState,
    event: &GameEvent,
    events: &mut Vec<WorldEvent>,
) -> bool {
    let handled = match event {
        GameEvent::MagicUpdateEnchantment(data) => {
            state
                .player
                .upsert_enchantment(data.target, data.enchantment, events)
        }
        GameEvent::MagicUpdateMultipleEnchantments(data) => state
            .player
            .upsert_multiple_enchantments(data.target, &data.enchantments, events),
        GameEvent::MagicRemoveEnchantment(data) => {
            state
                .player
                .remove_enchantment(data.target, data.spell_id, data.layer, events)
        }
        GameEvent::MagicDispelEnchantment(data) => {
            state
                .player
                .remove_enchantment(data.target, data.spell_id, data.layer, events)
        }
        GameEvent::MagicRemoveMultipleEnchantments(data) => state
            .player
            .remove_multiple_enchantments(data.target, &data.spells, events),
        GameEvent::MagicDispelMultipleEnchantments(data) => state
            .player
            .remove_multiple_enchantments(data.target, &data.spells, events),
        GameEvent::MagicPurgeEnchantments(data) => {
            state.player.purge_enchantments(data.target, false, events)
        }
        GameEvent::MagicPurgeBadEnchantments(data) => {
            state.player.purge_enchantments(data.target, true, events)
        }
        _ => return false,
    };
    if handled {
        state.emit_player_derived_stats(events);
    }
    handled
}

fn apply_attribute_update<const PUBLIC: bool>(
    state: &mut WorldState,
    data: &UpdateAttribute<PUBLIC>,
    events: &mut Vec<WorldEvent>,
) {
    state.player.update_attribute(
        data.attribute,
        data.ranks,
        data.start,
        data.xp,
        &state.xp_table,
    );
    state.emit_player_derived_stats(events);
}

fn apply_skill_update<const PUBLIC: bool>(
    state: &mut WorldState,
    data: &UpdateSkill<PUBLIC>,
    events: &mut Vec<WorldEvent>,
) {
    let augmentations = state.player_skill_augmentations();
    let vitae = state.player_vitae();
    state.player.update_skill(SkillUpdateParams {
        skill_id: data.skill,
        ranks: data.ranks,
        status: data.status,
        init: data.init,
        xp: data.xp,
        xp_table: &state.xp_table,
        calculation: crate::player::stats_calc::SkillCalculationContext {
            table: &state.skill_table,
            augmentations,
            vitae,
        },
    });
    state.emit_player_derived_stats(events);
}

fn apply_vital_update<const PUBLIC: bool>(
    state: &mut WorldState,
    data: &UpdateVital<PUBLIC>,
    events: &mut Vec<WorldEvent>,
) {
    let modifiers = state.player_vital_modifiers();
    state.player.update_vital(VitalUpdateParams {
        vital_id: data.vital,
        ranks: data.ranks,
        start: data.start,
        current: data.current,
        xp: data.xp,
        xp_table: &state.xp_table,
        calculation: modifiers.with_table(&state.secondary_attribute_table),
    });
    state.emit_player_derived_stats(events);
}
