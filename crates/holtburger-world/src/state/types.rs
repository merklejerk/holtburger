use crate::motion::MotionRuntimeRegistry;
use holtburger_common::Guid;
use holtburger_common::properties::{
    EnchantmentTypeFlags, EquipMask, PropertyBool, PropertyFloat, PropertyInt, PropertyInt64,
    PropertyString, WorldObjectExt as _, WorldObjectPropertyAccessors,
    WorldObjectPropertyAccessorsMut,
};
use holtburger_content::{CharacterTitleCatalog, MotionSequenceCatalog, SoulEmoteCatalog};
use holtburger_dat::file_type::{SecondaryAttributeTable, SkillTable, XpTable};
use holtburger_protocol::messages::GameMessage;
use holtburger_protocol::messages::combat::CombatMode;
use std::sync::Arc;

use crate::entity::{Entity, EntityManager};
use crate::player::PlayerState;
use crate::spatial::SpatialScene;
use crate::spell::{SpellCatalog, SpellInfo};
use crate::state::entity_dependencies::ScenePlacementScope;
use crate::state::fellowship::FellowshipState;
use crate::state::liveness::EntityLifecycleStore;
use crate::state::self_movement::SelfMovementCapabilities;
use crate::state::trade::TradeState;
use crate::stats;
use crate::vendor::VendorState;
use crate::{WorldBootstrap, WorldEvent};

pub struct ServerTimeSync {
    pub server_time: f64,
    pub local_time: std::time::Instant,
}

/// Multi-reader cursor across entity descriptions, runtime bodies, motion runtimes,
/// local-player identity, and the active motion-sequence catalog.
#[derive(Clone)]
pub struct WorldObservationCursor {
    entities: crate::dirty_log::DirtyGuidCursor,
    scene: crate::dirty_log::DirtyGuidCursor,
    motion: crate::dirty_log::DirtyGuidCursor,
    player_guid: Guid,
    motion_sequences: Arc<MotionSequenceCatalog>,
}

/// Incremental observation diff between a [`WorldObservationCursor`] and current [`WorldState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorldObservationChanges {
    /// None of the observed world domains changed since the cursor was captured.
    UpToDate,
    /// Bounded per-domain deltas since the cursor was captured.
    Delta {
        entities: Vec<crate::dirty_log::DirtyGuidEntry>,
        scene: Vec<crate::dirty_log::DirtyGuidEntry>,
        motion: Vec<crate::dirty_log::DirtyGuidEntry>,
    },
    /// At least one domain overflowed, reset, or switched player/catalog identity.
    FullResync {
        /// Scene-specific delta when available so simulation-step callers can still validate
        /// pose-change invariants even when non-scene domains triggered a full resync.
        scene_delta: Option<Vec<crate::dirty_log::DirtyGuidEntry>>,
    },
}

/// The authoritative state of the game world.
///
/// `WorldState` owns entity/spatial/trade/vendor state plus the invariants that tie those systems
/// together. Protocol routing itself lives in `crate::handlers`; `WorldState::handle_message()` is
/// just the stable facade used by callers such as `holtburger-core`.
///
/// NOTE: The player `Entity` is the authoritative holder of player world/object state.
/// `self.player` only owns local-player/session overlays such as sequencing, stat caches,
/// enchantments and related derived-state bookkeeping; storage relationships belong
/// to WorldState.
/// Live local runtime motion is world-owned through `SpatialScene`, which composes
/// shared body-sampling state without exposing it as an app-facing projection surface.
///
/// !!! CRITICAL !!!
/// Use `set_player_*` and related authoritative world mutation helpers for server-confirmed
/// player updates and reconciliation. Use the runtime-body helpers for routine local simulation.
/// Hand-writing to `self.entities` or scene body state directly will break the
/// authority/runtime split and is not allowed.
pub struct WorldState {
    pub entities: EntityManager,
    pub player: PlayerState,
    /// Accepted containment/equipment declarations, independent of descriptions.
    pub(crate) storage: super::storage::StorageState,
    pub server_time: Option<ServerTimeSync>,
    pub xp_table: Arc<XpTable>,
    pub skill_table: Arc<SkillTable>,
    /// Static authored inputs for calculating local-player vital maximums.
    pub secondary_attribute_table: Arc<SecondaryAttributeTable>,
    pub spell_catalog: Arc<SpellCatalog>,
    /// Localized static character titles consumed by inspection construction.
    pub character_titles: Arc<CharacterTitleCatalog>,
    /// Immutable contract definitions used by shared tracker interpretation.
    pub contract_catalog: Arc<holtburger_content::ContractCatalog>,
    pub soul_emote_catalog: Arc<SoulEmoteCatalog>,
    pub(crate) motion_sequences: Arc<MotionSequenceCatalog>,
    /// Immutable setup cylinders for interaction queries without a physical-body dependency.
    pub setup_dimensions: Arc<holtburger_content::SetupDimensionCatalog>,
    /// Authored-motion playback for every entity this client simulates.
    ///
    /// Advanced once per tick by `advance_authored_motion`; the solver basis reads the result
    /// rather than producing it.
    pub motion_runtimes: MotionRuntimeRegistry,
    pub scene: SpatialScene,
    /// Retained character housing, independent of local scene residency.
    pub housing: crate::housing::HousingState,
    pub vendor: Option<VendorState>,
    pub fellowship: Option<FellowshipState>,
    /// Last accepted friend list; None until initial delivery or after character retirement.
    pub friends: Option<super::friends::FriendsState>,
    /// Character journal; active entry initializes an empty registry.
    pub contracts: Option<super::contracts::ContractsState>,
    /// Character-owned ignore DB; initialized empty at entry and retired on exit.
    pub squelch: Option<super::squelch::SquelchState>,
    /// Last received partial allegiance profile for this character.
    pub allegiance: Option<super::allegiance::AllegianceState>,
    pub trade: Option<TradeState>,
    /// Last published trade revision, retained across negotiations with the same partner.
    pub(crate) trade_revision: u32,
    /// Confirmed external storage access; roster receipt does not mutate this state.
    pub(crate) world_container: super::WorldContainerState,
    /// Deferred entity messages, attachment admission and scene transition history.
    pub(crate) entity_dependencies: super::entity_dependencies::EntityDependencies,
    pub(crate) entity_lifecycle: EntityLifecycleStore,
    pub(crate) last_visibility_fingerprint:
        Option<super::liveness::VisibilityMaintenanceFingerprint>,
    pub(crate) self_movement_capabilities_override: Option<SelfMovementCapabilities>,
    /// Hostile entities observed targeting or damaging the local player, mapped to last-seen time.
    pub(crate) recent_player_attackers: std::collections::HashMap<Guid, std::time::Instant>,
}

/// Rolling window for retaining recent hostile attackers targeting or damaging the local player.
pub const RECENT_PLAYER_ATTACKER_TTL: std::time::Duration = std::time::Duration::from_secs(15);

impl WorldState {
    pub fn player_entity(&self) -> Option<&Entity> {
        let guid = self.player.guid;
        (guid != Guid::NULL)
            .then(|| self.entities.get(guid))
            .flatten()
    }

    pub fn player_entity_mut(&mut self) -> Option<&mut Entity> {
        let guid = self.player.guid;
        (guid != Guid::NULL)
            .then(|| self.entities.get_mut(guid))
            .flatten()
    }

    pub fn player_position(&self) -> Option<holtburger_common::position::WorldPosition> {
        self.player_entity().map(|entity| entity.position)
    }

    /// Whether a living remote entity's current motion (`sticky_target` or active `MoveToObject` /
    /// `TurnToObject` directive) is targeting the local player.
    pub fn entity_is_targeting_player(&self, guid: Guid) -> bool {
        self.entity_is_targeting_player_at(guid, std::time::Instant::now())
    }

    pub fn entity_is_targeting_player_at(&self, guid: Guid, now: std::time::Instant) -> bool {
        let player_guid = self.player.guid;
        if player_guid.is_null() || guid == player_guid {
            return false;
        }
        let Some(entity) = self.entities.get(guid) else {
            return false;
        };
        if entity.is_dead() {
            return false;
        }
        let player_pos = self
            .local_player_runtime_pose()
            .or_else(|| self.player_position());
        if !Self::entity_in_local_neighborhood(player_pos, entity) {
            return false;
        }
        self.motion_runtimes
            .get(guid)
            .and_then(|rt| rt.sticky_target())
            == Some(player_guid)
            || entity
                .wire_sticky_target
                .is_some_and(|(target, observed_at)| {
                    target == player_guid
                        && now.saturating_duration_since(observed_at) <= RECENT_PLAYER_ATTACKER_TTL
                })
    }

    /// Records `guid` as observed locked (e.g. after receiving `OpenFailDueToLock`).
    pub fn mark_entity_observed_locked(&mut self, guid: Guid) {
        if let Some(entity) = self.entities.get_mut(guid) {
            entity.observed_locked = true;
        }
    }

    /// Updates the wire-admitted sticky/directive target for `guid` independently of motion-table
    /// residency, stamped with the current observation instant so stale entries expire.
    pub(crate) fn set_entity_sticky_target(&mut self, guid: Guid, target: Option<Guid>) {
        if let Some(entity) = self.entities.get_mut(guid) {
            let now = std::time::Instant::now();
            entity.wire_sticky_target = target
                .filter(|target| !target.is_null())
                .map(|target| (target, now));
        }
    }

    /// Cancels both the motion runtime's sticky target and the entity's wire sticky target.
    pub(crate) fn cancel_entity_sticky_target(&mut self, guid: Guid) {
        self.motion_runtimes.cancel_sticky_target(guid);
        self.set_entity_sticky_target(guid, None);
    }

    /// Records `guid` as an active/recent attacker of the local player at `observed_at`.
    pub fn record_player_attacker(&mut self, guid: Guid, observed_at: std::time::Instant) {
        if guid.is_null() || guid == self.player.guid {
            return;
        }
        self.recent_player_attackers.insert(guid, observed_at);
    }

    /// Clears `guid` from recent attackers (e.g. when the creature dies).
    pub fn clear_player_attacker(&mut self, guid: Guid) {
        self.recent_player_attackers.remove(&guid);
        self.set_entity_sticky_target(guid, None);
    }

    /// Clears all recent player attackers and stale wire/runtime sticky targets referencing the
    /// local player (e.g. when teleporting across dungeons or portal space).
    pub(crate) fn clear_recent_player_attackers(&mut self) {
        self.recent_player_attackers.clear();
        let player_guid = self.player.guid;
        if player_guid.is_null() {
            return;
        }
        let stale_guids: Vec<Guid> = self
            .entities
            .iter()
            .filter_map(|entity| {
                (entity
                    .wire_sticky_target
                    .is_some_and(|(target, _)| target == player_guid)
                    || self
                        .motion_runtimes
                        .get(entity.guid)
                        .and_then(|rt| rt.sticky_target())
                        == Some(player_guid))
                .then_some(entity.guid)
            })
            .collect();
        for guid in stale_guids {
            self.cancel_entity_sticky_target(guid);
        }
    }

    /// Whether `entity` lies within the local Euclidean neighborhood of `player_pos`, rejecting
    /// un-evicted entities left behind from a previous dungeon or portal.
    fn entity_in_local_neighborhood(
        player_pos: Option<holtburger_common::position::WorldPosition>,
        entity: &Entity,
    ) -> bool {
        player_pos.is_none_or(|pos| pos.in_local_neighborhood(&entity.position))
    }

    /// Iterates living, world-placed hostile entities currently visible to the local player
    /// within the local landblock neighborhood.
    fn iter_living_visible_hostiles(&self) -> impl Iterator<Item = &Entity> {
        let player_guid = self.player.guid;
        let player_pos = self
            .local_player_runtime_pose()
            .or_else(|| self.player_position());
        self.iter_visible_entities().filter(move |entity| {
            if entity.guid == player_guid
                || entity.is_dead()
                || !Self::entity_in_local_neighborhood(player_pos, entity)
            {
                return false;
            }
            let Ok(Some(facts)) = self.client_entity_facts(entity.guid) else {
                return false;
            };
            facts.is_hostile
                && matches!(
                    facts.location,
                    crate::entity_facts::EntityStorageLocation::None
                )
        })
    }

    /// Attributes a name-only defender combat notification (`DamageTaken` / `Evasion`) to a
    /// nearby living hostile entity when unambiguous (unique match, already targeting self, or
    /// within melee reach), avoiding false pulls on idle packs sharing the same name.
    pub fn record_player_attacker_by_name(
        &mut self,
        attacker_name: &str,
        observed_at: std::time::Instant,
    ) {
        let trimmed = attacker_name.trim();
        if trimmed.is_empty() || self.player.guid.is_null() {
            return;
        }
        let player_pos = self
            .local_player_runtime_pose()
            .or_else(|| self.player_position());
        let candidates: Vec<(Guid, f32, bool)> = self
            .iter_living_visible_hostiles()
            .filter(|entity| entity.name().eq_ignore_ascii_case(trimmed))
            .filter_map(|entity| {
                let dist = player_pos
                    .map(|p| p.distance_to(&entity.position))
                    .unwrap_or(f32::MAX);
                (dist <= 45.0).then(|| {
                    (
                        entity.guid,
                        dist,
                        self.entity_is_targeting_player(entity.guid),
                    )
                })
            })
            .collect();
        if candidates.is_empty() {
            return;
        }
        if candidates.len() == 1 {
            self.record_player_attacker(candidates[0].0, observed_at);
            return;
        }
        // Multiple living hostiles share the name: only record those already targeting self or
        // directly in melee reach (<= 5.0m) so idle distant packs are never pulled.
        let mut matched_any = false;
        for &(guid, _, targeting) in &candidates {
            if targeting {
                self.record_player_attacker(guid, observed_at);
                matched_any = true;
            }
        }
        if !matched_any
            && let Some(&(guid, dist, _)) = candidates
                .iter()
                .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)))
            && dist <= 5.0
        {
            self.record_player_attacker(guid, observed_at);
        }
    }

    /// Returns living, world-placed hostile entities currently targeting the local player or
    /// observed attacking/damaging the player within `RECENT_PLAYER_ATTACKER_TTL`, sorted closest
    /// first.
    pub fn recent_player_attackers(&self, now: std::time::Instant) -> Vec<Guid> {
        if self.player.guid.is_null() {
            return Vec::new();
        }
        let player_pos = self
            .local_player_runtime_pose()
            .or_else(|| self.player_position());
        let mut threats: Vec<(Guid, f32)> = self
            .iter_living_visible_hostiles()
            .filter_map(|entity| {
                let recent = self
                    .recent_player_attackers
                    .get(&entity.guid)
                    .is_some_and(|&seen| {
                        now.saturating_duration_since(seen) <= RECENT_PLAYER_ATTACKER_TTL
                    });
                (recent || self.entity_is_targeting_player_at(entity.guid, now)).then(|| {
                    let dist = player_pos
                        .map(|p| p.distance_to(&entity.position))
                        .unwrap_or(f32::MAX);
                    (entity.guid, dist)
                })
            })
            .collect();
        threats.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        threats.into_iter().map(|(guid, _)| guid).collect()
    }

    pub fn player_landblock(&self) -> Option<Guid> {
        self.player_position()
            .map(|position| position.landblock_id)
            .filter(|landblock| *landblock != Guid::NULL)
    }

    pub fn player_properties(
        &self,
    ) -> Option<&holtburger_common::properties::WorldObjectProperties> {
        self.player_entity().map(|entity| &entity.properties)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn seed_local_player_entity(
        &mut self,
        guid: Guid,
        name: impl Into<String>,
        position: holtburger_common::position::WorldPosition,
    ) {
        self.player.guid = guid;
        self.add_entity(Entity::new(guid, name.into(), position));
    }

    pub fn player_bool_property(&self, property: PropertyBool) -> Option<bool> {
        self.player_properties()
            .and_then(|properties| properties.get_bool_prop_opt(property))
    }

    /// Whether the server requires carried spell components for the active character.
    ///
    /// Defaults to `true`; becomes `false` when the server replicates
    /// `PropertyBool::SpellComponentsRequired = false` (via server-wide override or character flag).
    pub fn spell_components_required(&self) -> bool {
        self.player_bool_property(PropertyBool::SpellComponentsRequired)
            .unwrap_or(true)
    }

    pub fn player_int_property(&self, property: PropertyInt) -> Option<i32> {
        self.player_properties()
            .and_then(|properties| properties.get_int_prop(property))
    }

    pub fn player_int64_property(&self, property: PropertyInt64) -> Option<i64> {
        self.player_properties()
            .and_then(|properties| properties.get_int64_prop(property))
    }

    pub fn player_float_property(&self, property: PropertyFloat) -> Option<f64> {
        self.player_properties()
            .and_then(|properties| properties.get_float_prop(property))
    }

    pub fn player_string_property(&self, property: PropertyString) -> Option<&str> {
        self.player_properties()
            .and_then(|properties| properties.get_string_prop(property))
    }

    pub fn player_level(&self) -> u32 {
        self.player_int_property(PropertyInt::Level).unwrap_or(0) as u32
    }

    pub fn player_total_experience(&self) -> u64 {
        self.player_int64_property(PropertyInt64::TotalExperience)
            .unwrap_or(0) as u64
    }

    pub fn player_available_experience(&self) -> u64 {
        self.player_int64_property(PropertyInt64::AvailableExperience)
            .unwrap_or(0) as u64
    }

    pub fn player_unspent_skill_points(&self) -> u32 {
        self.player_int_property(PropertyInt::AvailableSkillCredits)
            .unwrap_or(0) as u32
    }

    pub fn player_available_luminance(&self) -> u64 {
        self.player_int64_property(PropertyInt64::AvailableLuminance)
            .unwrap_or(0) as u64
    }

    /// Effective stance: login starts in peace until an explicit server update replaces it.
    pub fn player_combat_mode(&self) -> CombatMode {
        // Retail initializes NONCOMBAT in retail begin. ACE initializes Creature.CombatMode
        // separately from the property dictionary (Creature.cs:91), so PlayerDescription need
        // not contain PropertyInt::CombatMode.
        let value = self
            .player_int_property(PropertyInt::CombatMode)
            .unwrap_or(CombatMode::NonCombat as i32);
        CombatMode::from_repr(value as u32).unwrap_or(CombatMode::NonCombat)
    }

    pub fn player_name(&self) -> &str {
        self.player_string_property(PropertyString::Name)
            .unwrap_or("Unknown")
    }

    pub fn player_armor(&self) -> i32 {
        let base_armor = self
            .player_int_property(PropertyInt::ArmorLevel)
            .unwrap_or(0);
        i32::max(
            -400,
            crate::magic::get_enchanted_armor(base_armor, &self.player.enchantments),
        )
    }

    pub fn player_vitae(&self) -> f32 {
        self.player.vitae()
    }

    /// Read vital calculation modifiers (`GearMaxHealth`, `Enlightenment`, `vitae`) from the
    /// authoritative player state without borrowing `secondary_attribute_table`.
    pub(crate) fn player_vital_modifiers(&self) -> crate::player::stats_calc::VitalModifiers {
        let value = |property| self.player_int_property(property).unwrap_or(0).max(0) as u32;
        crate::player::stats_calc::VitalModifiers {
            gear_max_health: value(PropertyInt::GearMaxHealth),
            enlightenment: value(PropertyInt::Enlightenment),
            vitae: self.player_vitae(),
        }
    }

    /// Read bonuses from the same authoritative player entity used for all other properties.
    pub(crate) fn player_skill_augmentations(
        &self,
    ) -> crate::player::stats_calc::SkillAugmentations {
        use crate::player::stats_calc::SkillAugmentations;

        let value = |property| self.player_int_property(property).unwrap_or(0).max(0) as u32;
        SkillAugmentations {
            all_skills: value(PropertyInt::LumAugAllSkills),
            skilled_melee: value(PropertyInt::AugmentationSkilledMelee),
            skilled_missile: value(PropertyInt::AugmentationSkilledMissile),
            skilled_magic: value(PropertyInt::AugmentationSkilledMagic),
            enlightenment: value(PropertyInt::Enlightenment),
            jack_of_all_trades: value(PropertyInt::AugmentationJackOfAllTrades),
            specialized_luminance: value(PropertyInt::LumAugSkilledSpec),
        }
    }

    fn player_resistance_augmentation(&self, prop: PropertyFloat) -> i32 {
        let augmentation_prop = match prop {
            PropertyFloat::ResistSlash => PropertyInt::AugmentationResistanceSlash,
            PropertyFloat::ResistPierce => PropertyInt::AugmentationResistancePierce,
            PropertyFloat::ResistBludgeon => PropertyInt::AugmentationResistanceBlunt,
            PropertyFloat::ResistFire => PropertyInt::AugmentationResistanceFire,
            PropertyFloat::ResistCold => PropertyInt::AugmentationResistanceFrost,
            PropertyFloat::ResistAcid => PropertyInt::AugmentationResistanceAcid,
            PropertyFloat::ResistElectric => PropertyInt::AugmentationResistanceLightning,
            PropertyFloat::ResistNether => PropertyInt::AugmentationResistanceNether,
            _ => return 0,
        };

        self.player_int_property(augmentation_prop).unwrap_or(0)
    }

    pub fn player_resistance_current(&self, prop: PropertyFloat) -> f32 {
        let base = self.player_float_property(prop).unwrap_or(1.0) as f32;
        let strength_base = self
            .player
            .get_attribute_base(crate::stats::AttributeType::StrengthAttr);
        let endurance_base = self
            .player
            .get_attribute_base(crate::stats::AttributeType::EnduranceAttr);
        let augmentation_resistance = self.player_resistance_augmentation(prop);

        crate::magic::get_player_enchanted_resistance(
            base,
            &self.player.enchantments,
            prop as u32,
            strength_base,
            endurance_base,
            augmentation_resistance,
        )
    }

    pub fn player_resistances(&self) -> stats::Resistances {
        stats::Resistances {
            slash: self.player_resistance_current(PropertyFloat::ResistSlash),
            pierce: self.player_resistance_current(PropertyFloat::ResistPierce),
            bludgeon: self.player_resistance_current(PropertyFloat::ResistBludgeon),
            fire: self.player_resistance_current(PropertyFloat::ResistFire),
            cold: self.player_resistance_current(PropertyFloat::ResistCold),
            acid: self.player_resistance_current(PropertyFloat::ResistAcid),
            electric: self.player_resistance_current(PropertyFloat::ResistElectric),
            nether: self.player_resistance_current(PropertyFloat::ResistNether),
        }
    }

    /// Returns authoritative character-information facts for the active player.
    pub fn player_character_info(&self) -> crate::player::CharacterInfo {
        let (strength, endurance) =
            crate::player::character_info::current_strength_and_endurance(&self.player.attributes);
        crate::player::character_info::build_character_info(
            |prop| self.player_int_property(prop),
            strength,
            endurance,
        )
    }

    /// Synchronizes the local player entity's cached `health` fraction with the authoritative
    /// Health vital so `Entity::is_dead()`, `EntityFactsCache`, and entity projections reflect
    /// live HP after respawn or healing instead of staying pinned to a stale death-epoch `0.0`.
    pub(crate) fn sync_local_player_entity_health(
        &mut self,
        observed_at: std::time::Instant,
        events: &mut Vec<WorldEvent>,
    ) {
        let guid = self.player.guid;
        if guid.is_null() {
            return;
        }
        let Some(health_vital) = self.player.vitals.get(&crate::stats::VitalType::Health) else {
            return;
        };
        let fraction = if health_vital.buffed_max > 0 {
            (health_vital.current as f32 / health_vital.buffed_max as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if self.player_is_dead() && fraction > 0.0 {
            return;
        }
        // After a death teleport clears death motion, leave `entity.health` unset until the
        // server's respawn vital update restores HP above 0 rather than writing `0.0` back.
        if !self.player_is_dead() && fraction <= 0.0 {
            if let Some(entity) = self.entities.get_mut(guid)
                && entity.health.is_some_and(|h| h.fraction <= 0.0)
            {
                entity.health = None;
                let physics_state = entity.physics.effective().semantic;
                events.push(WorldEvent::EntityStateUpdated {
                    guid,
                    physics_state,
                });
            }
            return;
        }
        if let Some(entity) = self.entities.get_mut(guid) {
            let changed = entity
                .health
                .is_none_or(|prev| prev.fraction.to_bits() != fraction.to_bits());
            entity.health = Some(crate::entity::HealthObservation {
                fraction,
                observed_at,
            });
            if changed {
                events.push(WorldEvent::EntityHealthUpdated {
                    guid,
                    instance_sequence: entity.instance_sequence(),
                    health_fraction: fraction,
                    observed_at,
                });
            }
        }
    }

    pub(crate) fn emit_player_derived_stats(&mut self, events: &mut Vec<WorldEvent>) {
        let augmentations = self.player_skill_augmentations();
        let vital_modifiers = self.player_vital_modifiers();
        self.player.refresh_cached_derived_stat_inputs(
            crate::player::stats_calc::SkillCalculationContext {
                table: &self.skill_table,
                augmentations,
                vitae: vital_modifiers.vitae,
            },
            vital_modifiers.with_table(&self.secondary_attribute_table),
        );
        self.sync_local_player_entity_health(std::time::Instant::now(), events);

        let current = crate::player::types::LastSentStats {
            attributes: self.player.attribute_snapshot(),
            vitals: self.player.vital_snapshot(),
            skills: self.player.skill_snapshot(),
            resistances: self.player_resistances(),
            armor: self.player_armor(),
            vitae: self.player_vitae(),
        };

        if self.player.last_emitted_derived_stats.as_ref() == Some(&current) {
            return;
        }

        self.player.last_emitted_derived_stats = Some(current);
        events.push(WorldEvent::DerivedStatsUpdated);
    }

    /// Stable public entry point for applying a decoded game message to world state.
    ///
    /// Feature handlers own the orchestration order; this method preserves the external API while
    /// keeping routing separate from the state model itself.
    pub fn handle_message(&mut self, msg: &GameMessage) -> Vec<WorldEvent> {
        self.handle_message_at(msg, std::time::Instant::now())
    }

    /// Applies one decoded game message using an explicit monotonic observation instant.
    pub fn handle_message_at(
        &mut self,
        msg: &GameMessage,
        observed_at: std::time::Instant,
    ) -> Vec<WorldEvent> {
        self.expire_missing_entity_dependencies();
        self.seed_scene_placements();
        let previous_player = self.player.guid;
        let mut events = Vec::new();
        crate::handlers::handle_message_at(self, msg, observed_at, &mut events);
        if self
            .world_container
            .root()
            .is_some_and(|root| self.storage_location(root).is_some())
        {
            self.close_world_container();
        }
        self.prepare_deferred_entity_messages(&mut events);
        let mutations = self.entities.take_mutations();
        let scope = if previous_player == self.player.guid {
            ScenePlacementScope::ChangedEntities(mutations)
        } else {
            self.entity_dependencies.last_reconciled_player_guid = self.player.guid;
            ScenePlacementScope::All
        };
        self.reconcile_scene_placements(&mut events, scope);
        events
    }

    pub fn set_server_time_sync(
        &mut self,
        server_time: f64,
        local_time: std::time::Instant,
    ) -> Vec<WorldEvent> {
        let summons: Vec<_> = self
            .entities
            .iter()
            .filter(|entity| entity.summon_owner().is_some())
            .map(|entity| entity.guid)
            .collect();
        for guid in summons {
            if let Some(entity) = self.entities.get_mut(guid) {
                entity.rebase_summon_lifetime(server_time, local_time);
            }
        }
        self.server_time = Some(ServerTimeSync {
            server_time,
            local_time,
        });
        vec![WorldEvent::ServerTimeUpdate(server_time)]
    }

    pub fn get_level_info(&self) -> stats::CharacterLevelInfo {
        let table = &self.xp_table;
        let level = self.player_level();
        let total_xp = self.player_total_experience();
        let unspent_xp = self.player_available_experience();

        let level_idx = level as usize;
        let next_level_idx = level_idx + 1;

        if next_level_idx >= table.character_level_xp_list.len() {
            // Already max level
            let level_xp = *table.character_level_xp_list.get(level_idx).unwrap_or(&0);
            return stats::CharacterLevelInfo {
                level,
                current_xp: total_xp,
                unspent_xp,
                unspent_skill_points: self.player_unspent_skill_points(),
                available_luminance: self.player_available_luminance(),
                next_level_xp: level_xp,
                xp_into_level: total_xp.saturating_sub(level_xp),
                xp_for_next_level: 0,
            };
        }

        let level_xp = table.character_level_xp_list[level_idx];
        let next_level_xp = table.character_level_xp_list[next_level_idx];

        stats::CharacterLevelInfo {
            level,
            current_xp: total_xp,
            unspent_xp,
            unspent_skill_points: self.player_unspent_skill_points(),
            available_luminance: self.player_available_luminance(),
            next_level_xp,
            xp_into_level: total_xp.saturating_sub(level_xp),
            xp_for_next_level: next_level_xp.saturating_sub(level_xp),
        }
    }

    pub fn resolve_spell_name(&self, spell_id: u32) -> Option<String> {
        self.spell_catalog
            .resolve_name(spell_id)
            .map(str::to_string)
    }

    pub fn resolve_spell_info(&self, spell_id: u32) -> Option<SpellInfo> {
        self.spell_catalog.get(spell_id).cloned()
    }

    pub fn get_player_enchanted_int(&self, key: PropertyInt) -> i32 {
        let base = self
            .player_entity()
            .and_then(|e| e.get_int_prop(key))
            .unwrap_or(0);

        if key == PropertyInt::ArmorLevel {
            crate::magic::get_enchanted_armor(base, &self.player.enchantments)
        } else {
            let mult = crate::magic::get_enchantment_multiplier(
                &self.player.enchantments,
                EnchantmentTypeFlags::INT.bits(),
                key as u32,
            );
            let add = crate::magic::get_enchantment_additive(
                &self.player.enchantments,
                EnchantmentTypeFlags::INT.bits(),
                key as u32,
            );
            ((base as f32 * mult) + add).round() as i32
        }
    }

    pub fn get_player_enchanted_float(&self, key: PropertyFloat) -> f32 {
        if matches!(
            key,
            PropertyFloat::ResistSlash
                | PropertyFloat::ResistPierce
                | PropertyFloat::ResistBludgeon
                | PropertyFloat::ResistFire
                | PropertyFloat::ResistCold
                | PropertyFloat::ResistAcid
                | PropertyFloat::ResistElectric
                | PropertyFloat::ResistNether
        ) {
            return self.player_resistance_current(key);
        }

        let base = self
            .player_entity()
            .and_then(|e| e.get_float_prop(key))
            .map(|f| f as f32)
            .unwrap_or(1.0);

        crate::magic::get_enchanted_resistance(base, &self.player.enchantments, key as u32)
    }

    /// Retire all character-owned runtime data while preserving content and server time.
    pub fn retire_character(&mut self) {
        self.entities = EntityManager::new();
        self.player = PlayerState {
            enchantments: crate::enchantments::PlayerEnchantments::with_rules(
                crate::enchantments::EnchantmentRules::from_catalog(&self.spell_catalog),
            ),
            ..PlayerState::new()
        };
        self.storage = Default::default();
        self.motion_runtimes = MotionRuntimeRegistry::new();
        self.scene = SpatialScene::new();
        self.housing = Default::default();
        self.vendor = None;
        self.fellowship = None;
        self.friends = None;
        self.contracts = None;
        self.squelch = None;
        self.allegiance = None;
        self.trade = None;
        self.trade_revision = 0;
        self.world_container = super::WorldContainerState::Closed;
        self.entity_dependencies = Default::default();
        self.entity_lifecycle = Default::default();
        self.last_visibility_fingerprint = None;
        self.self_movement_capabilities_override = None;
        self.recent_player_attackers.clear();
    }

    pub fn new(bootstrap: Arc<WorldBootstrap>) -> Self {
        Self {
            entities: EntityManager::new(),
            player: PlayerState {
                enchantments: crate::enchantments::PlayerEnchantments::with_rules(
                    crate::enchantments::EnchantmentRules::from_catalog(&bootstrap.spell_catalog()),
                ),
                ..PlayerState::new()
            },
            storage: super::storage::StorageState::default(),
            server_time: None,
            xp_table: Arc::clone(&bootstrap.xp_table),
            skill_table: Arc::clone(&bootstrap.skill_table),
            secondary_attribute_table: Arc::clone(&bootstrap.secondary_attribute_table),
            spell_catalog: bootstrap.spell_catalog(),
            character_titles: Arc::clone(&bootstrap.character_titles),
            contract_catalog: Arc::clone(&bootstrap.contracts),
            soul_emote_catalog: Arc::clone(&bootstrap.soul_emote_catalog),
            motion_sequences: Arc::clone(&bootstrap.motion_sequences),
            setup_dimensions: Arc::clone(&bootstrap.setup_dimensions),
            motion_runtimes: MotionRuntimeRegistry::new(),
            scene: SpatialScene::new(),
            housing: crate::housing::HousingState::default(),
            vendor: None,
            fellowship: None,
            friends: None,
            contracts: None,
            squelch: None,
            allegiance: None,
            trade: None,
            trade_revision: 0,
            world_container: super::WorldContainerState::Closed,
            entity_dependencies: super::entity_dependencies::EntityDependencies::default(),
            entity_lifecycle: EntityLifecycleStore::default(),
            last_visibility_fingerprint: None,
            self_movement_capabilities_override: None,
            recent_player_attackers: std::collections::HashMap::new(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn synthetic() -> Self {
        Self::new(Arc::new(WorldBootstrap::synthetic()))
    }

    /// Returns the active motion-sequence catalog.
    pub fn motion_sequences(&self) -> &Arc<MotionSequenceCatalog> {
        &self.motion_sequences
    }

    /// Replaces the motion-sequence catalog and invalidates motion observation cursors.
    pub fn set_motion_sequences(&mut self, motion_sequences: MotionSequenceCatalog) {
        self.motion_sequences = Arc::new(motion_sequences);
        self.motion_runtimes.mark_all_observations_dirty();
    }

    /// Captures a multi-domain observation cursor at the current world revisions and identities.
    pub fn observation_cursor(&self) -> WorldObservationCursor {
        WorldObservationCursor {
            entities: self.entities.mutation_cursor(),
            scene: self.scene.body_observation_cursor(),
            motion: self.motion_runtimes.observation_cursor(),
            player_guid: self.player.guid,
            motion_sequences: Arc::clone(&self.motion_sequences),
        }
    }

    /// Computes incremental observation deltas since `cursor`, or `FullResync` on lineage/overflow.
    pub fn observation_changes_since(
        &self,
        cursor: &WorldObservationCursor,
    ) -> WorldObservationChanges {
        use crate::dirty_log::GuidChanges;

        let motion_catalog_unchanged =
            Arc::ptr_eq(&cursor.motion_sequences, &self.motion_sequences);
        let player_unchanged = cursor.player_guid == self.player.guid;
        let entity_changes = self.entities.mutation_log_since(cursor.entities);
        let scene_changes = self.scene.body_observation_changes_since(cursor.scene);
        let motion_changes = self
            .motion_runtimes
            .observation_changes_since(cursor.motion);

        if motion_catalog_unchanged
            && player_unchanged
            && entity_changes == GuidChanges::UpToDate
            && scene_changes == GuidChanges::UpToDate
            && motion_changes == GuidChanges::UpToDate
        {
            return WorldObservationChanges::UpToDate;
        }

        if !motion_catalog_unchanged
            || !player_unchanged
            || entity_changes == GuidChanges::FullResync
            || scene_changes == GuidChanges::FullResync
            || motion_changes == GuidChanges::FullResync
        {
            let scene_delta = match scene_changes {
                GuidChanges::Delta(entries) => Some(entries),
                GuidChanges::UpToDate => Some(Vec::new()),
                GuidChanges::FullResync => None,
            };
            return WorldObservationChanges::FullResync { scene_delta };
        }

        let unpack = |changes: GuidChanges| match changes {
            GuidChanges::UpToDate => Vec::new(),
            GuidChanges::Delta(entries) => entries,
            GuidChanges::FullResync => unreachable!("handled full resync above"),
        };
        WorldObservationChanges::Delta {
            entities: unpack(entity_changes),
            scene: unpack(scene_changes),
            motion: unpack(motion_changes),
        }
    }

    pub fn current_server_time(&self) -> f64 {
        match &self.server_time {
            Some(sync) => {
                let elapsed = sync.local_time.elapsed().as_secs_f64();
                sync.server_time + elapsed
            }
            None => {
                // Fallback to wall clock if no sync yet
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs_f64()
            }
        }
    }

    pub fn add_entity(&mut self, entity: Entity) {
        let guid = entity.guid;
        let pos = entity.position;
        let velocity = entity.velocity;
        let omega = entity.omega;

        self.entities.insert(entity);
        self.initialize_authoritative_body(guid, pos, velocity, omega);
    }

    pub fn remove_entity<G: Into<Guid> + Copy>(&mut self, guid: G) -> Option<Entity> {
        let guid = guid.into();
        let deletion_already_retired_storage = self.current_instance_delete_requested(guid);
        if let Some(entity) = self.entities.remove(guid) {
            self.retire_entity_dependency_endpoint(guid, entity.instance_sequence());
            self.motion_runtimes.forget(guid);
            self.recent_player_attackers.remove(&guid);
            self.retire_authoritative_body_for_guid(guid);
            self.entity_lifecycle.clear(guid);
            // Accepted deletion already retired the old relationships. Later declarations must
            // survive eviction of that description and await their own hydration.
            if !deletion_already_retired_storage {
                self.retire_entity_storage(guid);
            }
            // Pending links live only as long as the entities at either end of them.
            self.entity_dependencies.announcements.remove(&guid);
            self.entity_dependencies
                .announcements
                .retain(|_, link| link.parent != guid);

            let dependent_guids: Vec<_> = self
                .entities
                .iter()
                .filter(|dependent| {
                    dependent.container_id() == Some(guid)
                        || dependent.wielder_id() == Some(guid)
                        || dependent
                            .attachment()
                            .is_some_and(|attachment| attachment.parent == guid)
                })
                .map(|dependent| dependent.guid)
                .collect();

            for dependent_guid in dependent_guids {
                let mut detached = false;
                let mut detached_wielder = false;

                if let Some(dependent) = self.entities.get_mut(dependent_guid) {
                    if dependent.container_id() == Some(guid) {
                        dependent.set_container_id(None);
                        detached = true;
                    }

                    if dependent.wielder_id() == Some(guid) {
                        dependent.set_wielder_id(None);
                        dependent.set_int_prop(
                            PropertyInt::CurrentWieldedLocation,
                            EquipMask::NONE.bits() as i32,
                        );
                        detached = true;
                        detached_wielder = true;
                    }

                    if dependent
                        .attachment()
                        .is_some_and(|attachment| attachment.parent == guid)
                    {
                        dependent.set_attachment(None);
                        detached = true;
                    }
                }

                if detached_wielder {
                    let _ = self.clear_entity_world_presence(dependent_guid);
                }

                if detached {
                    self.retire_authoritative_body_for_guid(dependent_guid);

                    let _ = self
                        .mark_entity_immediately_eligible_for_pruning_if_unretained(dependent_guid);
                }
            }

            Some(entity)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod targeting_ttl_tests {
    use super::*;
    use crate::entity::Entity;
    use holtburger_common::position::WorldPosition;
    use holtburger_common::properties::{ItemType, ObjectDescriptionFlag, PropertyInt};
    use std::time::{Duration, Instant};

    #[test]
    fn wire_sticky_target_expires_with_recent_player_attacker_ttl() {
        let mut world = WorldState::synthetic();
        let player = Guid(0x5000_0001);
        let mob = Guid(0x7000_0002);
        let pos = WorldPosition {
            landblock_id: Guid(0x5050_0001),
            ..WorldPosition::default()
        };
        world.seed_local_player_entity(player, "Hero", pos);

        let t0 = Instant::now();
        let mut entity = Entity::new(mob, "Drudge".into(), pos);
        entity.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        entity.flags = ObjectDescriptionFlag::ATTACKABLE;
        entity.wire_sticky_target = Some((player, t0));
        world.add_entity(entity);

        assert!(world.entity_is_targeting_player_at(mob, t0));
        assert_eq!(world.recent_player_attackers(t0), vec![mob]);

        let expired = t0 + RECENT_PLAYER_ATTACKER_TTL + Duration::from_secs(1);
        assert!(!world.entity_is_targeting_player_at(mob, expired));
        assert!(world.recent_player_attackers(expired).is_empty());
    }

    #[test]
    fn player_teleport_clears_recent_attackers_and_excludes_distant_dungeon_mobs() {
        let mut world = WorldState::synthetic();
        let player = Guid(0x5000_0013);
        let mob = Guid(0x8000_415E);
        let dungeon_pos = WorldPosition {
            landblock_id: Guid(0x0284_021C),
            ..WorldPosition::default()
        };
        let hub_pos = WorldPosition {
            landblock_id: Guid(0x8A02_0212),
            ..WorldPosition::default()
        };
        world.seed_local_player_entity(player, "Hero", dungeon_pos);

        let t0 = Instant::now();
        let mut entity = Entity::new(mob, "Olthoi Harvester".into(), dungeon_pos);
        entity.set_int_prop(PropertyInt::ItemType, ItemType::CREATURE.bits() as i32);
        entity.flags = ObjectDescriptionFlag::ATTACKABLE;
        entity.wire_sticky_target = Some((player, t0));
        world.add_entity(entity);
        world.record_player_attacker(mob, t0);
        assert_eq!(world.recent_player_attackers(t0), vec![mob]);

        // Teleporting to another dungeon clears recent attackers and stale sticky targets.
        world.handle_message(&holtburger_protocol::messages::GameMessage::PlayerTeleport(
            Box::new(holtburger_protocol::messages::PlayerTeleportData {
                teleport_sequence: 1,
            }),
        ));
        assert!(world.recent_player_attackers(t0).is_empty());

        // Even if a late packet re-tags an un-evicted mob in the prior dungeon after arrival,
        // local neighborhood filtering keeps it out of both `entity_is_targeting_player_at` and
        // `recent_player_attackers`.
        world.sync_player_position(hub_pos);
        world.entities.get_mut(mob).unwrap().wire_sticky_target = Some((player, t0));
        world.record_player_attacker(mob, t0);
        assert!(!world.entity_is_targeting_player_at(mob, t0));
        assert!(world.recent_player_attackers(t0).is_empty());
    }
}
