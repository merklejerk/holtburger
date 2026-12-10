//! Player formula semantics over already decoded fixed slots.

use holtburger_dat::file_type::spell_table::component_power_tier;
use std::collections::{BTreeMap, BTreeSet};
use std::num::Wrapping;

/// Retail target mask from the original decoded formula, before customization. require five
/// contiguous components; uses the last contiguous component, and maps its ID through a fixed
/// switch.
pub(super) fn casting_target_type(slots: &[u32; 8]) -> u32 {
    if slots[..5].contains(&0) {
        return 0;
    }
    let count = slots.iter().take_while(|&&id| id != 0).count();
    match slots[count - 1] {
        0x31..=0x38 | 0x3c..=0x3e | 0xbe => 16,
        0x39 => 560015,
        0x3b => 268500992,
        _ => 0,
    }
}

/// Malformed authored formulas cannot become plausible component requirements.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FormulaError {
    #[error("Formula version {version} has a zero divisor")]
    ZeroDivisor { version: u32 },
}

/// Account customization uses the legacy signed-byte hash computed by the caller. Retail; fixed
/// slots preserve short version-3 formulas.
pub fn customize(
    mut slots: [u32; 8],
    version: u32,
    account_hash: u32,
) -> Result<[u32; 8], FormulaError> {
    let c = slots.map(Wrapping);
    let seed = Wrapping(account_hash % 0x13D573);
    let taper = |value: Wrapping<u32>| (value.0 % 12) + 63;
    let divide = |numerator: Wrapping<u32>, denominator: Wrapping<u32>| {
        numerator
            .0
            .checked_div(denominator.0)
            .map(Wrapping)
            .ok_or(FormulaError::ZeroDivisor { version })
    };
    match version {
        1 => {
            let count = slots.iter().filter(|&&id| id != 0).count();
            let herb_index = if count > 5 { 2 } else { 1 };
            let powder_index = herb_index + if count > 6 { 2 } else { 1 };
            let mut scarab = c[0];
            let herb = c[herb_index];
            let powder = c[powder_index];
            let potion = c[powder_index + 1];
            let talisman = c[powder_index + if count > 7 { 3 } else { 2 }];
            if count > 5 {
                if (scarab + herb).0 == 0 {
                    scarab = Wrapping(1);
                }
                slots[1] = taper(scarab + powder + potion + talisman + Wrapping(2) * herb);
            }
            if count > 6 {
                let pair = powder + potion;
                if (scarab + pair).0 == 0 {
                    scarab = Wrapping(1);
                }
                slots[3] = taper(
                    (scarab + herb + talisman + Wrapping(2) * pair) * divide(seed, scarab + pair)?,
                );
            }
            if count > 7 {
                if (talisman + scarab).0 == 0 {
                    scarab = Wrapping(1);
                }
                slots[6] = taper(
                    (scarab + herb + powder + potion + Wrapping(2) * talisman)
                        * divide(seed, talisman + scarab)?,
                );
            }
        }
        2 => {
            slots[3] =
                taper(c[1] + c[2] + c[0] + c[7] + Wrapping(2) * c[0] + Wrapping(2) * c[4] * c[5]);
            slots[6] = taper(
                (c[4] + c[0] * c[2] + c[7] + Wrapping(2) * c[0] * c[2] + Wrapping(2) * c[5])
                    * divide(seed, c[1] * c[7] + Wrapping(2) * c[4])?,
            );
        }
        3 => {
            let [a, b, d, e, f, g] = [
                (0x13D573, 0),
                (0x4AEFD, 1),
                (0x96A7F, 2),
                (0x100A03, 4),
                (0xEB2EF, 5),
                (0x121E7D, 7),
            ]
            .map(|(modulus, index)| Wrapping((Wrapping(account_hash % modulus) + c[index]).0 % 12));
            slots[3] = taper(a + b + d + e + f + d * f + a * b + g * (e + Wrapping(1)));
            slots[6] = taper(
                a + b
                    + d
                    + e
                    + Wrapping(account_hash % 0x65039 % 12)
                    + g * (e * (a * b * d * f + Wrapping(7)) + Wrapping(1))
                    + f
                    + Wrapping(5) * a * b
                    + Wrapping(11) * d * f,
            );
        }
        _ => {}
    }
    Ok(slots)
}

/// Scarabs and chorizite followed by repeated prismatic tapers; strongest retained power
/// component determines taper count.
pub fn foci(slots: [u32; 8]) -> [u32; 8] {
    let mut result = [0; 8];
    let mut length = 0;
    let mut tier = 0;
    for id in slots.into_iter().take_while(|&id| id != 0) {
        if matches!(id, 1..=6 | 110..=112 | 192..=193) {
            result[length] = id;
            length += 1;
            tier = tier.max(component_power_tier(id));
        }
    }
    let tapers = match tier {
        1 => 1,
        2 => 2,
        3 | 4 | 7 => 3,
        5 | 6 | 8 | 9 | 10 => 4,
        _ => 0,
    };
    // RETAIL QUIRK: InqScarabOnlyFormula ignores SetComponent's rejected writes past slot
    // eight. Expanding the formula would change inspected requirements for 23 of 6,266 local
    // spell definitions.
    let end = (length + tapers).min(result.len());
    result[length..end].fill(188);
    result
}

/// Current foci route for a school after the caller establishes player description readiness.
/// Retail MagicPackIsOwned scans the direct pack roster, not recursively nested items; the
/// retail child-container list is at offset 36.
pub fn has_foci(world: &crate::WorldState, school: super::MagicSchool) -> Option<bool> {
    use super::MagicSchool;
    use crate::state::storage::{RosterCoverage, StorageSlot};
    use holtburger_common::properties::PropertyInt;
    let (property, wcid) = match school {
        MagicSchool::CreatureEnchantment => (PropertyInt::AugmentationInfusedCreatureMagic, 15268),
        MagicSchool::ItemEnchantment => (PropertyInt::AugmentationInfusedItemMagic, 15269),
        MagicSchool::LifeMagic => (PropertyInt::AugmentationInfusedLifeMagic, 15270),
        MagicSchool::WarMagic => (PropertyInt::AugmentationInfusedWarMagic, 15271),
        MagicSchool::VoidMagic => (PropertyInt::AugmentationInfusedVoidMagic, 43173),
        MagicSchool::None => return Some(false),
    };
    world.player_properties()?;
    if world
        .player_int_property(property)
        .is_some_and(|value| value > 0)
    {
        return Some(true);
    }
    let mut complete = world.storage_coverage(world.player.guid) == Some(RosterCoverage::Announced);
    for (guid, slot) in world.container_contents(world.player.guid) {
        match slot {
            StorageSlot::Item { .. } => continue,
            StorageSlot::Pending => {
                complete = false;
                continue;
            }
            StorageSlot::Pack { .. } => {}
        }
        match world.entities.get(guid).and_then(|entity| entity.wcid) {
            Some(id) if id == wcid => return Some(true),
            Some(_) => {}
            None => complete = false,
        }
    }
    complete.then_some(false)
}

/// One missing component deficit for an evaluated spell formula.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissingSpellComponent {
    /// Formula component ID from the effective spell formula.
    pub component_id: u32,
    /// Item template WCID mapped to this component.
    pub wcid: u32,
    /// Total units of this template required for one cast.
    pub required: u8,
    /// Units currently carried or equipped by the player.
    pub available: u32,
}

/// Result of checking whether carried/equipped inventory satisfies an effective spell formula.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpellComponentAvailability {
    /// Inventory rosters or component-to-WCID mappings are still incomplete.
    Pending,
    /// Every required component was verified against owned stock (`missing` is empty when ready).
    Evaluated { missing: Vec<MissingSpellComponent> },
}

impl SpellComponentAvailability {
    /// Returns `Some(true)` if all components are owned, `Some(false)` if any are missing, or
    /// `None` when availability cannot be verified yet.
    pub fn has_all(&self) -> Option<bool> {
        match self {
            Self::Pending => None,
            Self::Evaluated { missing } => Some(missing.is_empty()),
        }
    }
}

/// Collects the unique WCIDs required by `slots`, returning `None` if any non-zero slot lacks a WCID.
pub fn required_component_wcids(
    slots: [u32; 8],
    component_wcid: impl Fn(u32) -> Option<u32>,
) -> Option<BTreeSet<u32>> {
    let mut wcids = BTreeSet::new();
    for id in slots.into_iter().filter(|&id| id != 0) {
        wcids.insert(component_wcid(id)?);
    }
    Some(wcids)
}

/// Aggregates non-zero formula slots into per-WCID `(first_component_id, required_units)` totals.
/// Returns `None` if any non-zero slot lacks a WCID mapping.
fn collect_required_by_wcid(
    slots: [u32; 8],
    component_wcid: impl Fn(u32) -> Option<u32>,
) -> Option<BTreeMap<u32, (u32, u8)>> {
    let mut required_by_wcid = BTreeMap::<u32, (u32, u8)>::new();
    for component_id in slots.into_iter().filter(|&id| id != 0) {
        let wcid = component_wcid(component_id)?;
        let entry = required_by_wcid.entry(wcid).or_insert((component_id, 0));
        entry.1 = entry.1.saturating_add(1);
    }
    Some(required_by_wcid)
}

fn missing_components_against_stock(
    required_by_wcid: BTreeMap<u32, (u32, u8)>,
    stock: &BTreeMap<u32, u32>,
) -> Vec<MissingSpellComponent> {
    required_by_wcid
        .into_iter()
        .filter_map(|(wcid, (component_id, required))| {
            let available = stock.get(&wcid).copied().unwrap_or(0);
            (available < u32::from(required)).then_some(MissingSpellComponent {
                component_id,
                wcid,
                required,
                available,
            })
        })
        .collect()
}

/// Verifies an effective formula against a precomputed owned-stock map (`wcid -> total count`).
///
/// Mirrors server casting checks by aggregating per-WCID requirements across all formula slots.
pub fn evaluate_component_availability_with_stock(
    slots: [u32; 8],
    stock: &BTreeMap<u32, u32>,
    component_wcid: impl Fn(u32) -> Option<u32>,
) -> SpellComponentAvailability {
    let Some(required_by_wcid) = collect_required_by_wcid(slots, component_wcid) else {
        return SpellComponentAvailability::Pending;
    };
    SpellComponentAvailability::Evaluated {
        missing: missing_components_against_stock(required_by_wcid, stock),
    }
}

/// Verifies an effective formula against `world`'s carried and equipped inventory.
pub fn evaluate_component_availability(
    world: &crate::WorldState,
    slots: [u32; 8],
    component_wcid: impl Fn(u32) -> Option<u32>,
) -> SpellComponentAvailability {
    if !world.spell_components_required() {
        return SpellComponentAvailability::Evaluated {
            missing: Vec::new(),
        };
    }
    let Some(required_by_wcid) = collect_required_by_wcid(slots, component_wcid) else {
        return SpellComponentAvailability::Pending;
    };
    if required_by_wcid.is_empty() {
        return SpellComponentAvailability::Evaluated {
            missing: Vec::new(),
        };
    }
    let wcids: BTreeSet<u32> = required_by_wcid.keys().copied().collect();
    let Ok(stock) = world.component_stock(&wcids) else {
        return SpellComponentAvailability::Pending;
    };
    SpellComponentAvailability::Evaluated {
        missing: missing_components_against_stock(required_by_wcid, &stock),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{WorldState, entity::Entity, spell::MagicSchool};
    use holtburger_common::{
        Guid,
        properties::{InventoryEntryKind, PropertyInt},
    };

    #[test]
    fn casting_targets_follow_complete_contiguous_formulas() {
        for (component, expected) in (0x31..=0x38)
            .chain(0x3c..=0x3e)
            .chain([0xbe])
            .map(|id| (id, 16))
            .chain([(0x39, 560015), (0x3b, 268500992), (0x3a, 0)])
        {
            for length in 5..=8 {
                let mut slots = [0; 8];
                slots[..length].fill(1);
                slots[length - 1] = component;
                assert_eq!(casting_target_type(&slots), expected);
            }
        }
        assert_eq!(casting_target_type(&[1, 1, 0, 1, 0x31, 0, 0, 0]), 0);
        // Non-contiguous trailing data cannot replace the actual last component.
        assert_eq!(casting_target_type(&[1, 1, 1, 1, 0x39, 0, 0x31, 0]), 560015);
    }

    #[test]
    fn account_versions_match_independent_scalar_fixtures() {
        let authored = [6, 63, 10, 64, 20, 30, 65, 40];
        for (version, hash, expected) in [
            (1, 0, [6, 71, 10, 63, 20, 30, 63, 40]),
            (1, 123456, [6, 71, 10, 63, 20, 30, 65, 40]),
            (2, 0, [6, 63, 10, 74, 20, 30, 63, 40]),
            (3, 0, [6, 63, 10, 66, 20, 30, 66, 40]),
        ] {
            assert_eq!(customize(authored, version, hash).unwrap(), expected);
        }
        assert_eq!(customize(authored, 0, 123456).unwrap(), authored);
        assert_eq!(
            customize([0; 8], 2, 1),
            Err(FormulaError::ZeroDivisor { version: 2 })
        );
    }

    #[test]
    fn foci_preserves_scarabs_chorizite_and_repeated_tapers() {
        assert_eq!(
            foci([1, 111, 112, 10, 20, 30, 40, 0]),
            [1, 111, 112, 188, 188, 188, 188, 0]
        );
        assert_eq!(
            foci([1, 10, 20, 30, 40, 0, 0, 0]),
            [1, 188, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(foci([193; 8]), [193; 8]);
    }

    #[test]
    fn distinguishes_unannounced_unhydrated_owned_and_augmented_foci() {
        let mut world = WorldState::synthetic();
        let player = Guid(1);
        let focus = Guid(2);
        world.seed_local_player_entity(player, "Player", Default::default());
        assert_eq!(has_foci(&world, MagicSchool::WarMagic), None);
        world
            .storage
            .replace_contents(player, &[(focus, InventoryEntryKind::Foci)]);
        assert_eq!(has_foci(&world, MagicSchool::WarMagic), None);
        let mut entity = Entity::new(focus, "Focus".into(), Default::default());
        entity.wcid = Some(15271);
        world.add_entity(entity);
        assert_eq!(has_foci(&world, MagicSchool::WarMagic), Some(true));
        assert_eq!(has_foci(&world, MagicSchool::LifeMagic), Some(false));
        world.storage.replace_contents(player, &[]);
        assert_eq!(has_foci(&world, MagicSchool::WarMagic), Some(false));
        world
            .entities
            .get_mut(player)
            .unwrap()
            .properties
            .ints
            .insert(PropertyInt::AugmentationInfusedWarMagic, 1);
        assert_eq!(has_foci(&world, MagicSchool::WarMagic), Some(true));
    }

    #[test]
    fn evaluates_component_availability_for_pending_missing_and_ready_stock() {
        let mut world = WorldState::synthetic();
        let player = Guid(1);
        let scarab_item = Guid(2);
        let taper_item = Guid(3);
        world.seed_local_player_entity(player, "Player", Default::default());
        let slots = [1, 188, 188, 188, 0, 0, 0, 0];
        let wcid_of = |id| match id {
            1 => Some(753),
            188 => Some(20630),
            _ => None,
        };

        // Pending before carried roster is announced.
        assert_eq!(
            evaluate_component_availability(&world, slots, wcid_of),
            SpellComponentAvailability::Pending
        );

        // Announced with scarab (1) and only 2 tapers (need 3).
        world.storage.replace_contents(
            player,
            &[
                (scarab_item, InventoryEntryKind::Item),
                (taper_item, InventoryEntryKind::Item),
            ],
        );
        let mut scarab = Entity::new(scarab_item, "Lead Scarab".into(), Default::default());
        scarab.wcid = Some(753);
        world.add_entity(scarab);
        let mut tapers = Entity::new(taper_item, "Prismatic Taper".into(), Default::default());
        tapers.wcid = Some(20630);
        tapers.properties.ints.insert(PropertyInt::StackSize, 2);
        world.add_entity(tapers);

        assert_eq!(
            evaluate_component_availability(&world, slots, wcid_of),
            SpellComponentAvailability::Evaluated {
                missing: vec![MissingSpellComponent {
                    component_id: 188,
                    wcid: 20630,
                    required: 3,
                    available: 2,
                }],
            }
        );

        // Increase taper stack to 3 -> all components ready.
        world
            .entities
            .get_mut(taper_item)
            .unwrap()
            .properties
            .ints
            .insert(PropertyInt::StackSize, 3);
        assert_eq!(
            evaluate_component_availability(&world, slots, wcid_of),
            SpellComponentAvailability::Evaluated {
                missing: Vec::new()
            }
        );

        // Unmapped formula component stays Pending instead of fabricating false.
        assert_eq!(
            evaluate_component_availability(&world, [999, 0, 0, 0, 0, 0, 0, 0], wcid_of),
            SpellComponentAvailability::Pending
        );

        // Componentless casting (`SpellComponentsRequired = false`) satisfies all formulas
        // without requiring carried stock.
        world
            .entities
            .get_mut(player)
            .unwrap()
            .properties
            .bools
            .insert(
                holtburger_common::properties::PropertyBool::SpellComponentsRequired,
                false,
            );
        assert!(!world.spell_components_required());
        assert_eq!(
            evaluate_component_availability(&world, [999, 0, 0, 0, 0, 0, 0, 0], wcid_of),
            SpellComponentAvailability::Evaluated {
                missing: Vec::new()
            }
        );
    }
}
