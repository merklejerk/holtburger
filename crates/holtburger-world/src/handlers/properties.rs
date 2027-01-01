use crate::WorldEvent;
use crate::state::WorldState;
use holtburger_common::properties::{PropertyInstanceId, PropertyInt, PropertyUpdate};
use holtburger_protocol::messages::{GameMessage, UpdatePropertyInstanceId};

fn handle_instance_id_update<const PUBLIC: bool>(
    state: &mut WorldState,
    data: &UpdatePropertyInstanceId<PUBLIC>,
    events: &mut Vec<WorldEvent>,
) -> bool {
    let prop = PropertyInstanceId::from_repr(data.property);
    let target_guid = state.resolve_property_target_guid(data.guid);
    if matches!(
        prop,
        Some(PropertyInstanceId::Container | PropertyInstanceId::Wielder)
    ) && state.storage.owned_by(target_guid, state.player.guid)
    {
        // Retail behavior is to ignore Container/Wielder IID updates on player-owned items;
        // authoritative inventory/equipment events own those transitions. This prevents an eager
        // pre-drop Container=NULL update from ghosting an item when the server later rejects the
        // drop with InventoryServerSaveFailed.
        return true;
    }
    let update = PropertyUpdate::try_from_raw_iid(data.property, data.value);
    let target_guid = state.apply_property_update_to_target(target_guid, &update);
    if !PUBLIC && target_guid == state.player.guid {
        state.player.property_retention.observe(&update);
    }
    if let Some(prop) = prop {
        state.apply_instance_id_side_effect(target_guid, prop, data.value, events);
    }
    events.push(WorldEvent::PropertiesUpdated {
        guid: target_guid,
        updates: vec![update],
    });
    true
}

pub(crate) fn handle_message(
    state: &mut WorldState,
    message: &GameMessage,
    events: &mut Vec<WorldEvent>,
) -> bool {
    match message {
        GameMessage::SetStackSize(data) => {
            let guid = data.object_guid;
            if let Some(entity) = state.entities.get_mut(guid) {
                entity.set_property(PropertyUpdate::Int(
                    PropertyInt::StackSize,
                    data.stack_size as i32,
                ));
                entity.set_property(PropertyUpdate::Int(PropertyInt::Value, data.value as i32));
                events.push(WorldEvent::PropertiesUpdated {
                    guid,
                    updates: vec![
                        PropertyUpdate::Int(PropertyInt::StackSize, data.stack_size as i32),
                        PropertyUpdate::Int(PropertyInt::Value, data.value as i32),
                    ],
                });
                true
            } else {
                false
            }
        }
        GameMessage::PrivateUpdatePropertyInt(data) => {
            let update = PropertyUpdate::try_from_raw_int(data.property, data.value);
            let target_guid = state.apply_property_update_to_target(data.guid, &update);
            if target_guid == state.player.guid {
                state.player.property_retention.observe(&update);
                if data.property == PropertyInt::CombatMode as u32 {
                    events.push(WorldEvent::CombatModeUpdated(state.player_combat_mode()));
                }
                state.emit_player_derived_stats(events);
            }
            events.push(WorldEvent::PropertiesUpdated {
                guid: target_guid,
                updates: vec![update],
            });
            true
        }
        GameMessage::PublicUpdatePropertyInt(data) => {
            let update = PropertyUpdate::try_from_raw_int(data.property, data.value);
            let target_guid = state.apply_property_update_to_target(data.guid, &update);
            if target_guid == state.player.guid {
                if data.property == PropertyInt::CombatMode as u32 {
                    events.push(WorldEvent::CombatModeUpdated(state.player_combat_mode()));
                }
                state.emit_player_derived_stats(events);
            }
            events.push(WorldEvent::PropertiesUpdated {
                guid: target_guid,
                updates: vec![update],
            });
            true
        }
        GameMessage::PrivateUpdatePropertyInt64(data) => {
            let update = PropertyUpdate::try_from_raw_int64(data.property, data.value);
            let target_guid = state.apply_property_update_to_target(data.guid, &update);
            if target_guid == state.player.guid {
                state.player.property_retention.observe(&update);
            }
            events.push(WorldEvent::PropertiesUpdated {
                guid: target_guid,
                updates: vec![update],
            });
            true
        }
        GameMessage::PublicUpdatePropertyInt64(data) => {
            let update = PropertyUpdate::try_from_raw_int64(data.property, data.value);
            let target_guid = state.apply_property_update_to_target(data.guid, &update);
            events.push(WorldEvent::PropertiesUpdated {
                guid: target_guid,
                updates: vec![update],
            });
            true
        }
        GameMessage::PrivateUpdatePropertyBool(data) => {
            let update = PropertyUpdate::try_from_raw_bool(data.property, data.value);
            let target_guid = state.apply_property_update_to_target(data.guid, &update);
            if target_guid == state.player.guid {
                state.player.property_retention.observe(&update);
            }
            events.push(WorldEvent::PropertiesUpdated {
                guid: target_guid,
                updates: vec![update],
            });
            true
        }
        GameMessage::PublicUpdatePropertyBool(data) => {
            let update = PropertyUpdate::try_from_raw_bool(data.property, data.value);
            let target_guid = state.apply_property_update_to_target(data.guid, &update);
            events.push(WorldEvent::PropertiesUpdated {
                guid: target_guid,
                updates: vec![update],
            });
            true
        }
        GameMessage::PrivateUpdatePropertyFloat(data) => {
            let update = PropertyUpdate::try_from_raw_float(data.property, data.value);
            let target_guid = state.apply_property_update_to_target(data.guid, &update);
            if target_guid == state.player.guid {
                state.player.property_retention.observe(&update);
                state.emit_player_derived_stats(events);
            }
            events.push(WorldEvent::PropertiesUpdated {
                guid: target_guid,
                updates: vec![update],
            });
            true
        }
        GameMessage::PublicUpdatePropertyFloat(data) => {
            let update = PropertyUpdate::try_from_raw_float(data.property, data.value);
            let target_guid = state.apply_property_update_to_target(data.guid, &update);
            if target_guid == state.player.guid {
                state.emit_player_derived_stats(events);
            }
            events.push(WorldEvent::PropertiesUpdated {
                guid: target_guid,
                updates: vec![update],
            });
            true
        }
        GameMessage::PrivateUpdatePropertyString(data) => {
            let update = PropertyUpdate::try_from_raw_string(data.property, data.value.clone());
            let target_guid = state.apply_property_update_to_target(data.guid, &update);
            if target_guid == state.player.guid {
                state.player.property_retention.observe(&update);
            }
            events.push(WorldEvent::PropertiesUpdated {
                guid: target_guid,
                updates: vec![update],
            });
            true
        }
        GameMessage::PublicUpdatePropertyString(data) => {
            let update = PropertyUpdate::try_from_raw_string(data.property, data.value.clone());
            let target_guid = state.apply_property_update_to_target(data.guid, &update);
            events.push(WorldEvent::PropertiesUpdated {
                guid: target_guid,
                updates: vec![update],
            });
            true
        }
        GameMessage::PrivateUpdatePropertyDataId(data) => {
            let update = PropertyUpdate::try_from_raw_did(data.property, data.value);
            let target_guid = state.apply_property_update_to_target(data.guid, &update);
            if target_guid == state.player.guid {
                state.player.property_retention.observe(&update);
            }
            events.push(WorldEvent::PropertiesUpdated {
                guid: target_guid,
                updates: vec![update],
            });
            true
        }
        GameMessage::PublicUpdatePropertyDataId(data) => {
            let update = PropertyUpdate::try_from_raw_did(data.property, data.value);
            let target_guid = state.apply_property_update_to_target(data.guid, &update);
            events.push(WorldEvent::PropertiesUpdated {
                guid: target_guid,
                updates: vec![update],
            });
            true
        }
        GameMessage::PrivateUpdatePropertyInstanceId(data) => {
            handle_instance_id_update(state, data, events)
        }
        GameMessage::PublicUpdatePropertyInstanceId(data) => {
            handle_instance_id_update(state, data, events)
        }
        _ => false,
    }
}
