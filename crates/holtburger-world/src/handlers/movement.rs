use crate::WorldEvent;
use crate::entity::{EntityMotionSnapshot, EntityMovementAdmission};
use crate::motion::MotionCommand;
use crate::state::WorldState;
use holtburger_common::Guid;
use holtburger_protocol::messages::GameMessage;

fn publish_entity_motion_update(
    state: &mut WorldState,
    guid: Guid,
    snapshot: EntityMotionSnapshot,
    events: &mut Vec<WorldEvent>,
) {
    if let Some(body_id) = state.update_runtime_body_motion_snapshot_for_guid(guid, Some(snapshot))
    {
        events.push(WorldEvent::RuntimeBodyChanged { body_id });
    }
    events.push(WorldEvent::EntityMotionUpdated {
        guid,
        motion: crate::entity::EntityNetworkMotion::Initialized(snapshot),
    });
}

/// Reports an admitted wire command retail cannot expand before playback silently loses it.
fn report_unsupported_interpreted_commands(
    state: &WorldState,
    guid: Guid,
    snapshot: EntityMotionSnapshot,
) {
    let motion_table_id = state.effective_motion_table_id_for_guid(guid);
    let style = snapshot.current_style.map_or(0, |style| style as u32);
    for (channel, command) in [
        ("forward", snapshot.forward_command),
        ("sidestep", snapshot.sidestep_command),
        ("turn", snapshot.turn_command),
    ] {
        let Some(command) = command else {
            continue;
        };
        if MotionCommand::from_interpreted(command).is_some() {
            continue;
        }
        match motion_table_id {
            Some(motion_table_id) => log::warn!(
                "entity 0x{guid:08X} admitted unsupported interpreted {channel} command 0x{:04X} for motion table 0x{motion_table_id:08X} in style 0x{style:08X}",
                command.raw(),
            ),
            None => log::warn!(
                "entity 0x{guid:08X} admitted unsupported interpreted {channel} command 0x{:04X} with no effective motion table in style 0x{style:08X}",
                command.raw(),
            ),
        }
    }
}

fn report_rejected_motion_commands(
    guid: Guid,
    rejected: impl IntoIterator<Item = crate::entity::EntityMotionCommandRejection>,
) {
    for rejection in rejected {
        log::warn!("entity 0x{guid:08X} rejected motion command: {rejection:?}");
    }
}

pub(crate) fn handle_message(
    state: &mut WorldState,
    message: &GameMessage,
    observed_at: std::time::Instant,
    events: &mut Vec<WorldEvent>,
) -> bool {
    match message {
        GameMessage::UpdatePosition(data) => {
            if data.guid == state.player.guid {
                events.extend(state.set_player_position(data.pos.pos));
                true
            } else {
                state.receive_entity_message(
                    crate::state::entity_dependencies::DeferredEntityMessage::Position(
                        (**data).clone(),
                    ),
                    events,
                );
                true
            }
        }
        GameMessage::PrivateUpdatePosition(data) => {
            state.apply_private_position_update(data.position_type, data.pos, events);
            true
        }
        GameMessage::PublicUpdatePosition(data) => {
            state.apply_public_position_update(data.guid, data.position_type, data.pos, events)
        }
        GameMessage::AutonomousPosition(data) => {
            if data.guid == state.player.guid {
                events.extend(state.apply_player_autonomous_position(data));
                true
            } else {
                state.apply_entity_autonomous_position(data, events)
            }
        }
        GameMessage::UpdateMotion(data) => {
            let guid = data.guid;
            let is_local = guid == state.player.guid && !guid.is_null();
            if is_local && !state.admit_self_motion(data, false, events) {
                return true;
            }
            if is_local && data.is_autonomous {
                // Retail acknowledges timestamps but does not unpack autonomous self movement.
                // ACE's jump broadcast carries an empty interpreted state; installing its
                // NonCombat default would overwrite local stance intent.
                if let Some(entity) = state.entities.get_mut(guid) {
                    entity.acknowledge_local_movement(data);
                }
                return true;
            }
            if is_local {
                events.push(WorldEvent::SelfServerControlledMotion(Box::new(
                    (**data).clone(),
                )));
            }
            let admission = match state.entities.get_mut(guid) {
                Some(entity) if is_local => entity.apply_locally_admitted_movement(data),
                Some(entity) => entity.admit_movement_with_action_policy(data, true),
                None => return false,
            };
            let (snapshot, motion_changed, mut actions, rejected_commands) = match admission {
                EntityMovementAdmission::Rejected
                | EntityMovementAdmission::MovementSequenceAdvanced => return true,
                EntityMovementAdmission::Applied {
                    snapshot,
                    motion_changed,
                    actions,
                    rejected_commands,
                    ..
                } => (snapshot, motion_changed, actions, rejected_commands),
            };

            let is_death = snapshot.indicates_death_motion();
            if is_local && is_death {
                actions.clear();
            }
            let sticky_target = match &data.data {
                holtburger_protocol::messages::MovementTypeData::Invalid(motion) => {
                    motion.sticky_object.filter(|_| !is_local || !is_death)
                }
                _ => None,
            };
            let is_hostile_attack = !is_local
                && state.player.guid != Guid::NULL
                && sticky_target.is_some_and(|target| target != Guid::NULL)
                && actions
                    .iter()
                    .any(|action| action.command.is_hostile_attack_action());
            report_unsupported_interpreted_commands(state, guid, snapshot);
            report_rejected_motion_commands(guid, rejected_commands);
            let playback_changed =
                state.accept_entity_motion(guid, snapshot, actions, sticky_target);

            if motion_changed {
                publish_entity_motion_update(state, guid, snapshot, events);
            } else if playback_changed {
                // The next tick captures its baseline after packet admission, so it cannot
                // discover this edge. A network-motion notification already publishes it above.
                events.push(WorldEvent::EntityMotionPlaybackChanged { guid });
            }

            if is_death {
                state.clear_player_attacker(guid);
                state.update_health_fraction_at(guid, 0.0, observed_at, events);
            } else {
                let targets_player = !is_local
                    && state.player.guid != Guid::NULL
                    && (sticky_target == Some(state.player.guid)
                        || snapshot
                            .directive
                            .and_then(|d| d.target_guid())
                            == Some(state.player.guid));
                if targets_player
                    && (is_hostile_attack
                        || state
                            .client_entity_facts(guid)
                            .ok()
                            .flatten()
                            .is_some_and(|f| f.is_hostile))
                {
                    state.record_player_attacker(guid, observed_at);
                }
                if is_hostile_attack && let Some(entity) = state.entities.get(guid) {
                    events.push(WorldEvent::EntityCombatObserved {
                        guid,
                        instance_sequence: entity.instance_sequence(),
                        observed_at,
                    });
                }
            }

            true
        }
        GameMessage::VectorUpdate(data) => {
            if data.guid == state.player.guid {
                events.extend(state.record_player_server_vectors(data.velocity, data.omega));
                true
            } else {
                let Some(entity) = state.entities.get_mut(data.guid) else {
                    return false;
                };
                if !entity
                    .admit_remote_vector_sequences(data.instance_sequence, data.vector_sequence)
                {
                    return true;
                }
                state.update_entity_velocity(data.guid, data.velocity, data.omega, events)
            }
        }
        _ => false,
    }
}
