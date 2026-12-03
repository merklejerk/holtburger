//! Authoritative character-information facts derived from player properties and attributes.
//!
//! Covers masteries, luminance and standard augmentations, character history/milestones,
//! fake skills, and qualitative endurance tiers surfaced by retail's character information sheet.

use std::borrow::Cow;

use holtburger_common::properties::PropertyInt;
use serde::{Deserialize, Serialize};

use crate::stats::AttributeType;

/// Default chess rank reported when the server omits `PropertyInt::ChessRank`.
pub const DEFAULT_CHESS_RANK: i32 = 1400;

/// Maximum ranks attributed to the base tier of split luminance augmentations before overflow
/// ranks are reported under the corresponding specialized tier.
pub const LUMINANCE_BASE_AUGMENTATION_CAP: u32 = 5;

/// Retail `Strength + Endurance` upper bounds for qualitative resistance tiers.
pub const ENDURANCE_RESISTANCE_THRESHOLDS: [u32; 5] = [200, 260, 320, 380, 440];

/// Retail `Strength + 2 * Endurance` upper bounds for qualitative regeneration tiers.
pub const ENDURANCE_REGENERATION_THRESHOLDS: [u32; 5] = [200, 346, 470, 580, 690];

/// Melee weapon mastery reported via `PropertyInt::MeleeMastery`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MeleeMastery {
    UnarmedWeapons,
    Swords,
    Axes,
    Maces,
    Spears,
    Daggers,
    Staves,
    TwoHandedWeapons,
    Unknown { id: i32 },
}

impl MeleeMastery {
    /// Decodes a `PropertyInt::MeleeMastery` value. Non-positive values indicate no mastery.
    pub fn from_property(value: i32) -> Option<Self> {
        if value <= 0 {
            return None;
        }
        Some(match value {
            1 => Self::UnarmedWeapons,
            2 => Self::Swords,
            3 => Self::Axes,
            4 => Self::Maces,
            5 => Self::Spears,
            6 => Self::Daggers,
            7 => Self::Staves,
            11 => Self::TwoHandedWeapons,
            id => Self::Unknown { id },
        })
    }

    pub fn label(self) -> Cow<'static, str> {
        match self {
            Self::UnarmedWeapons => Cow::Borrowed("Unarmed Weapons"),
            Self::Swords => Cow::Borrowed("Swords"),
            Self::Axes => Cow::Borrowed("Axes"),
            Self::Maces => Cow::Borrowed("Maces"),
            Self::Spears => Cow::Borrowed("Spears"),
            Self::Daggers => Cow::Borrowed("Daggers"),
            Self::Staves => Cow::Borrowed("Staves"),
            Self::TwoHandedWeapons => Cow::Borrowed("Two Handed Weapons"),
            Self::Unknown { id } => Cow::Owned(format!("Unknown ({id})")),
        }
    }
}

/// Ranged/magic mastery reported via `PropertyInt::RangedMastery`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RangedMastery {
    Bows,
    Crossbows,
    ThrownWeapons,
    MagicalSpells,
    Unknown { id: i32 },
}

impl RangedMastery {
    /// Decodes a `PropertyInt::RangedMastery` value. Non-positive values indicate no mastery.
    pub fn from_property(value: i32) -> Option<Self> {
        if value <= 0 {
            return None;
        }
        Some(match value {
            8 => Self::Bows,
            9 => Self::Crossbows,
            10 => Self::ThrownWeapons,
            12 => Self::MagicalSpells,
            id => Self::Unknown { id },
        })
    }

    pub fn label(self) -> Cow<'static, str> {
        match self {
            Self::Bows => Cow::Borrowed("Bows"),
            Self::Crossbows => Cow::Borrowed("Crossbows"),
            Self::ThrownWeapons => Cow::Borrowed("Thrown Weapons"),
            Self::MagicalSpells => Cow::Borrowed("Magical Spells"),
            Self::Unknown { id } => Cow::Owned(format!("Unknown ({id})")),
        }
    }
}

/// Summoning specialty reported via `PropertyInt::SummoningMastery`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SummoningMastery {
    Primalist,
    Necromancer,
    Naturalist,
    Unknown { id: i32 },
}

impl SummoningMastery {
    /// Decodes a `PropertyInt::SummoningMastery` value. Non-positive values indicate no specialty.
    pub fn from_property(value: i32) -> Option<Self> {
        if value <= 0 {
            return None;
        }
        Some(match value {
            1 => Self::Primalist,
            2 => Self::Necromancer,
            3 => Self::Naturalist,
            id => Self::Unknown { id },
        })
    }

    pub fn label(self) -> Cow<'static, str> {
        match self {
            Self::Primalist => Cow::Borrowed("Primalist"),
            Self::Necromancer => Cow::Borrowed("Necromancer"),
            Self::Naturalist => Cow::Borrowed("Naturalist"),
            Self::Unknown { id } => Cow::Owned(format!("Unknown ({id})")),
        }
    }
}

/// Character mastery slots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CharacterMasteries {
    pub melee: Option<MeleeMastery>,
    pub ranged: Option<RangedMastery>,
    pub summoning: Option<SummoningMastery>,
}

/// Luminance augmentation tracks surfaced on the retail character info sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum LuminanceAugmentationKind {
    BaseDamage,
    SpecDamage,
    BaseDamageReduction,
    SpecDamageReduction,
    BaseCritDamage,
    SpecCritDamage,
    BaseCritReduction,
    SpecCritReduction,
    SurgeChance,
    ItemManaUsage,
    ItemManaGain,
    Healing,
    SkilledCraft,
    SkilledSpec,
    AllSkills,
}

impl LuminanceAugmentationKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::BaseDamage => "Damage Rating",
            Self::SpecDamage => "Specialized Damage Rating",
            Self::BaseDamageReduction => "Damage Reduction Rating",
            Self::SpecDamageReduction => "Specialized Damage Reduction Rating",
            Self::BaseCritDamage => "Critical Damage Rating",
            Self::SpecCritDamage => "Specialized Critical Damage Rating",
            Self::BaseCritReduction => "Critical Damage Reduction Rating",
            Self::SpecCritReduction => "Specialized Critical Damage Reduction Rating",
            Self::SurgeChance => "Aetheria Surge Chance",
            Self::ItemManaUsage => "Item Mana Usage",
            Self::ItemManaGain => "Item Mana Gain",
            Self::Healing => "Healing Rating",
            Self::SkilledCraft => "Crafting Skill Credits",
            Self::SkilledSpec => "Specialized Skill Credits",
            Self::AllSkills => "All Skills",
        }
    }
}

/// One active luminance augmentation track and its rank count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct LuminanceAugmentationEntry {
    pub kind: LuminanceAugmentationKind,
    pub count: u32,
}

/// Standard augmentation tracks surfaced on the retail character info sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum StandardAugmentationKind {
    InnateStrength,
    InnateEndurance,
    InnateCoordination,
    InnateQuickness,
    InnateFocus,
    InnateSelf,
    ResistanceSlash,
    ResistancePierce,
    ResistanceBlunt,
    ResistanceAcid,
    ResistanceNether,
    ResistanceFire,
    ResistanceFrost,
    ResistanceLightning,
    SpecializeSalvaging,
    SpecializeItemTinkering,
    SpecializeArmorTinkering,
    SpecializeMagicItemTinkering,
    SpecializeWeaponTinkering,
    SpecializeGearcraft,
    ExtraPackSlot,
    IncreasedCarryingCapacity,
    LessDeathItemLoss,
    SpellsRemainPastDeath,
    CriticalDefense,
    BonusXp,
    BonusSalvage,
    BonusImbueChance,
    FasterRegen,
    IncreasedSpellDuration,
    InfusedCreatureMagic,
    InfusedItemMagic,
    InfusedLifeMagic,
    InfusedWarMagic,
    InfusedVoidMagic,
    SkilledMelee,
    SkilledMissile,
    SkilledMagic,
    DamageBonus,
    DamageReduction,
    CriticalExpertise,
    CriticalPower,
    JackOfAllTrades,
}

impl StandardAugmentationKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::InnateStrength => "Innate Strength",
            Self::InnateEndurance => "Innate Endurance",
            Self::InnateCoordination => "Innate Coordination",
            Self::InnateQuickness => "Innate Quickness",
            Self::InnateFocus => "Innate Focus",
            Self::InnateSelf => "Innate Self",
            Self::ResistanceSlash => "Slash Resistance",
            Self::ResistancePierce => "Pierce Resistance",
            Self::ResistanceBlunt => "Bludgeon Resistance",
            Self::ResistanceAcid => "Acid Resistance",
            Self::ResistanceNether => "Nether Resistance",
            Self::ResistanceFire => "Fire Resistance",
            Self::ResistanceFrost => "Cold Resistance",
            Self::ResistanceLightning => "Electric Resistance",
            Self::SpecializeSalvaging => "Specialize Salvaging",
            Self::SpecializeItemTinkering => "Specialize Item Tinkering",
            Self::SpecializeArmorTinkering => "Specialize Armor Tinkering",
            Self::SpecializeMagicItemTinkering => "Specialize Magic Item Tinkering",
            Self::SpecializeWeaponTinkering => "Specialize Weapon Tinkering",
            Self::SpecializeGearcraft => "Specialize Gearcraft",
            Self::ExtraPackSlot => "Extra Pack Slot",
            Self::IncreasedCarryingCapacity => "Increased Carrying Capacity",
            Self::LessDeathItemLoss => "Less Death Item Loss",
            Self::SpellsRemainPastDeath => "Spells Remain Past Death",
            Self::CriticalDefense => "Critical Defense",
            Self::BonusXp => "Bonus XP",
            Self::BonusSalvage => "Bonus Salvage",
            Self::BonusImbueChance => "Bonus Imbue Chance",
            Self::FasterRegen => "Faster Regeneration",
            Self::IncreasedSpellDuration => "Increased Spell Duration",
            Self::InfusedCreatureMagic => "Infused Creature Magic",
            Self::InfusedItemMagic => "Infused Item Magic",
            Self::InfusedLifeMagic => "Infused Life Magic",
            Self::InfusedWarMagic => "Infused War Magic",
            Self::InfusedVoidMagic => "Infused Void Magic",
            Self::SkilledMelee => "Skilled Melee",
            Self::SkilledMissile => "Skilled Missile",
            Self::SkilledMagic => "Skilled Magic",
            Self::DamageBonus => "Damage Bonus",
            Self::DamageReduction => "Damage Reduction",
            Self::CriticalExpertise => "Critical Expertise",
            Self::CriticalPower => "Critical Power",
            Self::JackOfAllTrades => "Jack of All Trades",
        }
    }
}

/// One active standard augmentation track and its rank count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct StandardAugmentationEntry {
    pub kind: StandardAugmentationKind,
    pub count: u32,
}

/// Qualitative endurance tier shown on the retail character info sheet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum EnduranceTier {
    #[default]
    None,
    Poor,
    Mediocre,
    Hardy,
    Resilient,
    Indomitable,
}

impl EnduranceTier {
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Poor => "Poor",
            Self::Mediocre => "Mediocre",
            Self::Hardy => "Hardy",
            Self::Resilient => "Resilient",
            Self::Indomitable => "Indomitable",
        }
    }

    fn from_score(score: u32, thresholds: [u32; 5]) -> Self {
        if score <= thresholds[0] {
            Self::None
        } else if score <= thresholds[1] {
            Self::Poor
        } else if score <= thresholds[2] {
            Self::Mediocre
        } else if score <= thresholds[3] {
            Self::Hardy
        } else if score <= thresholds[4] {
            Self::Resilient
        } else {
            Self::Indomitable
        }
    }
}

/// Qualitative resistance and regeneration tiers derived from current Strength and Endurance.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct EnduranceRating {
    pub resistance: EnduranceTier,
    pub regeneration: EnduranceTier,
}

impl EnduranceRating {
    /// Retail behavior derives resistance from `Strength + Endurance` and regeneration from
    /// `Strength + 2 * Endurance` using current buffed attribute totals.
    pub fn from_attributes(strength: u32, endurance: u32) -> Self {
        let resistance_score = strength.saturating_add(endurance);
        let regeneration_score = strength.saturating_add(endurance.saturating_mul(2));
        Self {
            resistance: EnduranceTier::from_score(
                resistance_score,
                ENDURANCE_RESISTANCE_THRESHOLDS,
            ),
            regeneration: EnduranceTier::from_score(
                regeneration_score,
                ENDURANCE_REGENERATION_THRESHOLDS,
            ),
        }
    }
}

/// Complete character-information facts for the active player.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CharacterInfo {
    pub masteries: CharacterMasteries,
    pub luminance_augmentations: Vec<LuminanceAugmentationEntry>,
    pub augmentations: Vec<StandardAugmentationEntry>,
    /// Unix timestamp (seconds) when the character was created, when reported by the server.
    pub creation_timestamp: Option<u32>,
    /// Total played age in seconds, when reported by the server.
    pub age_seconds: Option<u32>,
    /// Total recorded character deaths.
    pub deaths: u32,
    /// Enlightenment rank count.
    pub enlightenment: u32,
    /// Qualitative resistance and regeneration ratings derived from Strength and Endurance.
    pub endurance: EnduranceRating,
    /// Chess rating (`PropertyInt::ChessRank`, defaulting to `DEFAULT_CHESS_RANK`).
    pub chess_rank: i32,
    /// Legacy fishing skill (`PropertyInt::FakeFishingSkill`).
    pub fishing_skill: i32,
}

impl Default for CharacterInfo {
    fn default() -> Self {
        Self {
            masteries: CharacterMasteries::default(),
            luminance_augmentations: Vec::new(),
            augmentations: Vec::new(),
            creation_timestamp: None,
            age_seconds: None,
            deaths: 0,
            enlightenment: 0,
            endurance: EnduranceRating::default(),
            chess_rank: DEFAULT_CHESS_RANK,
            fishing_skill: 0,
        }
    }
}

const SPLIT_LUMINANCE_AUGMENTATIONS: &[(
    PropertyInt,
    LuminanceAugmentationKind,
    LuminanceAugmentationKind,
)] = &[
    (
        PropertyInt::LumAugDamageRating,
        LuminanceAugmentationKind::BaseDamage,
        LuminanceAugmentationKind::SpecDamage,
    ),
    (
        PropertyInt::LumAugDamageReductionRating,
        LuminanceAugmentationKind::BaseDamageReduction,
        LuminanceAugmentationKind::SpecDamageReduction,
    ),
    (
        PropertyInt::LumAugCritDamageRating,
        LuminanceAugmentationKind::BaseCritDamage,
        LuminanceAugmentationKind::SpecCritDamage,
    ),
    (
        PropertyInt::LumAugCritReductionRating,
        LuminanceAugmentationKind::BaseCritReduction,
        LuminanceAugmentationKind::SpecCritReduction,
    ),
];

const SINGLE_LUMINANCE_AUGMENTATIONS: &[(PropertyInt, LuminanceAugmentationKind)] = &[
    (
        PropertyInt::LumAugSurgeChanceRating,
        LuminanceAugmentationKind::SurgeChance,
    ),
    (
        PropertyInt::LumAugItemManaUsage,
        LuminanceAugmentationKind::ItemManaUsage,
    ),
    (
        PropertyInt::LumAugItemManaGain,
        LuminanceAugmentationKind::ItemManaGain,
    ),
    (
        PropertyInt::LumAugHealingRating,
        LuminanceAugmentationKind::Healing,
    ),
    (
        PropertyInt::LumAugSkilledCraft,
        LuminanceAugmentationKind::SkilledCraft,
    ),
    (
        PropertyInt::LumAugSkilledSpec,
        LuminanceAugmentationKind::SkilledSpec,
    ),
    (
        PropertyInt::LumAugAllSkills,
        LuminanceAugmentationKind::AllSkills,
    ),
];

const STANDARD_AUGMENTATIONS: &[(PropertyInt, StandardAugmentationKind)] = &[
    (
        PropertyInt::AugmentationInnateStrength,
        StandardAugmentationKind::InnateStrength,
    ),
    (
        PropertyInt::AugmentationInnateEndurance,
        StandardAugmentationKind::InnateEndurance,
    ),
    (
        PropertyInt::AugmentationInnateCoordination,
        StandardAugmentationKind::InnateCoordination,
    ),
    (
        PropertyInt::AugmentationInnateQuickness,
        StandardAugmentationKind::InnateQuickness,
    ),
    (
        PropertyInt::AugmentationInnateFocus,
        StandardAugmentationKind::InnateFocus,
    ),
    (
        PropertyInt::AugmentationInnateSelf,
        StandardAugmentationKind::InnateSelf,
    ),
    (
        PropertyInt::AugmentationResistanceSlash,
        StandardAugmentationKind::ResistanceSlash,
    ),
    (
        PropertyInt::AugmentationResistancePierce,
        StandardAugmentationKind::ResistancePierce,
    ),
    (
        PropertyInt::AugmentationResistanceBlunt,
        StandardAugmentationKind::ResistanceBlunt,
    ),
    (
        PropertyInt::AugmentationResistanceAcid,
        StandardAugmentationKind::ResistanceAcid,
    ),
    (
        PropertyInt::AugmentationResistanceNether,
        StandardAugmentationKind::ResistanceNether,
    ),
    (
        PropertyInt::AugmentationResistanceFire,
        StandardAugmentationKind::ResistanceFire,
    ),
    (
        PropertyInt::AugmentationResistanceFrost,
        StandardAugmentationKind::ResistanceFrost,
    ),
    (
        PropertyInt::AugmentationResistanceLightning,
        StandardAugmentationKind::ResistanceLightning,
    ),
    (
        PropertyInt::AugmentationSpecializeSalvaging,
        StandardAugmentationKind::SpecializeSalvaging,
    ),
    (
        PropertyInt::AugmentationSpecializeItemTinkering,
        StandardAugmentationKind::SpecializeItemTinkering,
    ),
    (
        PropertyInt::AugmentationSpecializeArmorTinkering,
        StandardAugmentationKind::SpecializeArmorTinkering,
    ),
    (
        PropertyInt::AugmentationSpecializeMagicItemTinkering,
        StandardAugmentationKind::SpecializeMagicItemTinkering,
    ),
    (
        PropertyInt::AugmentationSpecializeWeaponTinkering,
        StandardAugmentationKind::SpecializeWeaponTinkering,
    ),
    (
        PropertyInt::AugmentationSpecializeGearcraft,
        StandardAugmentationKind::SpecializeGearcraft,
    ),
    (
        PropertyInt::AugmentationExtraPackSlot,
        StandardAugmentationKind::ExtraPackSlot,
    ),
    (
        PropertyInt::AugmentationIncreasedCarryingCapacity,
        StandardAugmentationKind::IncreasedCarryingCapacity,
    ),
    (
        PropertyInt::AugmentationLessDeathItemLoss,
        StandardAugmentationKind::LessDeathItemLoss,
    ),
    (
        PropertyInt::AugmentationSpellsRemainPastDeath,
        StandardAugmentationKind::SpellsRemainPastDeath,
    ),
    (
        PropertyInt::AugmentationCriticalDefense,
        StandardAugmentationKind::CriticalDefense,
    ),
    (
        PropertyInt::AugmentationBonusXp,
        StandardAugmentationKind::BonusXp,
    ),
    (
        PropertyInt::AugmentationBonusSalvage,
        StandardAugmentationKind::BonusSalvage,
    ),
    (
        PropertyInt::AugmentationBonusImbueChance,
        StandardAugmentationKind::BonusImbueChance,
    ),
    (
        PropertyInt::AugmentationFasterRegen,
        StandardAugmentationKind::FasterRegen,
    ),
    (
        PropertyInt::AugmentationIncreasedSpellDuration,
        StandardAugmentationKind::IncreasedSpellDuration,
    ),
    (
        PropertyInt::AugmentationInfusedCreatureMagic,
        StandardAugmentationKind::InfusedCreatureMagic,
    ),
    (
        PropertyInt::AugmentationInfusedItemMagic,
        StandardAugmentationKind::InfusedItemMagic,
    ),
    (
        PropertyInt::AugmentationInfusedLifeMagic,
        StandardAugmentationKind::InfusedLifeMagic,
    ),
    (
        PropertyInt::AugmentationInfusedWarMagic,
        StandardAugmentationKind::InfusedWarMagic,
    ),
    (
        PropertyInt::AugmentationInfusedVoidMagic,
        StandardAugmentationKind::InfusedVoidMagic,
    ),
    (
        PropertyInt::AugmentationSkilledMelee,
        StandardAugmentationKind::SkilledMelee,
    ),
    (
        PropertyInt::AugmentationSkilledMissile,
        StandardAugmentationKind::SkilledMissile,
    ),
    (
        PropertyInt::AugmentationSkilledMagic,
        StandardAugmentationKind::SkilledMagic,
    ),
    (
        PropertyInt::AugmentationDamageBonus,
        StandardAugmentationKind::DamageBonus,
    ),
    (
        PropertyInt::AugmentationDamageReduction,
        StandardAugmentationKind::DamageReduction,
    ),
    (
        PropertyInt::AugmentationCriticalExpertise,
        StandardAugmentationKind::CriticalExpertise,
    ),
    (
        PropertyInt::AugmentationCriticalPower,
        StandardAugmentationKind::CriticalPower,
    ),
    (
        PropertyInt::AugmentationJackOfAllTrades,
        StandardAugmentationKind::JackOfAllTrades,
    ),
];

/// Returns true when updating `property` on the active player can change [`CharacterInfo`].
///
/// Shares the exact property tables used by [`build_character_info`] so sheet invalidation
/// cannot drift from projection.
pub fn is_character_info_property_int(property: PropertyInt) -> bool {
    matches!(
        property,
        PropertyInt::MeleeMastery
            | PropertyInt::RangedMastery
            | PropertyInt::SummoningMastery
            | PropertyInt::CreationTimestamp
            | PropertyInt::Age
            | PropertyInt::NumDeaths
            | PropertyInt::Enlightenment
            | PropertyInt::ChessRank
            | PropertyInt::FakeFishingSkill
    ) || SPLIT_LUMINANCE_AUGMENTATIONS
        .iter()
        .any(|(prop, _, _)| *prop == property)
        || SINGLE_LUMINANCE_AUGMENTATIONS
            .iter()
            .any(|(prop, _)| *prop == property)
        || STANDARD_AUGMENTATIONS
            .iter()
            .any(|(prop, _)| *prop == property)
}

/// Builds authoritative [`CharacterInfo`] from a player property getter and current attributes.
pub(crate) fn build_character_info(
    int_prop: impl Fn(PropertyInt) -> Option<i32>,
    strength: u32,
    endurance: u32,
) -> CharacterInfo {
    let positive_u32 = |prop: PropertyInt| -> Option<u32> {
        int_prop(prop).and_then(|value| u32::try_from(value).ok().filter(|&v| v > 0))
    };

    let masteries = CharacterMasteries {
        melee: int_prop(PropertyInt::MeleeMastery).and_then(MeleeMastery::from_property),
        ranged: int_prop(PropertyInt::RangedMastery).and_then(RangedMastery::from_property),
        summoning: int_prop(PropertyInt::SummoningMastery)
            .and_then(SummoningMastery::from_property),
    };

    let mut luminance_augmentations = Vec::new();
    for &(prop, base_kind, spec_kind) in SPLIT_LUMINANCE_AUGMENTATIONS {
        if let Some(total) = positive_u32(prop) {
            let base = total.min(LUMINANCE_BASE_AUGMENTATION_CAP);
            luminance_augmentations.push(LuminanceAugmentationEntry {
                kind: base_kind,
                count: base,
            });
            if let Some(spec) = total
                .checked_sub(LUMINANCE_BASE_AUGMENTATION_CAP)
                .filter(|&v| v > 0)
            {
                luminance_augmentations.push(LuminanceAugmentationEntry {
                    kind: spec_kind,
                    count: spec,
                });
            }
        }
    }
    for &(prop, kind) in SINGLE_LUMINANCE_AUGMENTATIONS {
        if let Some(count) = positive_u32(prop) {
            luminance_augmentations.push(LuminanceAugmentationEntry { kind, count });
        }
    }

    let mut augmentations = Vec::new();
    for &(prop, kind) in STANDARD_AUGMENTATIONS {
        if let Some(count) = positive_u32(prop) {
            augmentations.push(StandardAugmentationEntry { kind, count });
        }
    }

    CharacterInfo {
        masteries,
        luminance_augmentations,
        augmentations,
        creation_timestamp: positive_u32(PropertyInt::CreationTimestamp),
        age_seconds: positive_u32(PropertyInt::Age),
        deaths: positive_u32(PropertyInt::NumDeaths).unwrap_or(0),
        enlightenment: positive_u32(PropertyInt::Enlightenment).unwrap_or(0),
        endurance: EnduranceRating::from_attributes(strength, endurance),
        chess_rank: int_prop(PropertyInt::ChessRank).unwrap_or(DEFAULT_CHESS_RANK),
        fishing_skill: int_prop(PropertyInt::FakeFishingSkill).unwrap_or(0),
    }
}

/// Extracts current buffed Strength and Endurance from a player's attribute map.
pub(crate) fn current_strength_and_endurance(
    attributes: &std::collections::HashMap<AttributeType, crate::stats::Attribute>,
) -> (u32, u32) {
    let strength = attributes
        .get(&AttributeType::StrengthAttr)
        .map_or(0, |attr| attr.current);
    let endurance = attributes
        .get(&AttributeType::EnduranceAttr)
        .map_or(0, |attr| attr.current);
    (strength, endurance)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masteries_decode_known_and_unknown_positive_values() {
        assert_eq!(MeleeMastery::from_property(0), None);
        assert_eq!(MeleeMastery::from_property(-1), None);
        assert_eq!(MeleeMastery::from_property(2), Some(MeleeMastery::Swords));
        assert_eq!(
            MeleeMastery::from_property(11),
            Some(MeleeMastery::TwoHandedWeapons)
        );
        assert_eq!(
            MeleeMastery::from_property(99),
            Some(MeleeMastery::Unknown { id: 99 })
        );

        assert_eq!(RangedMastery::from_property(8), Some(RangedMastery::Bows));
        assert_eq!(
            RangedMastery::from_property(12),
            Some(RangedMastery::MagicalSpells)
        );
        assert_eq!(
            RangedMastery::from_property(42),
            Some(RangedMastery::Unknown { id: 42 })
        );

        assert_eq!(SummoningMastery::from_property(0), None);
        assert_eq!(
            SummoningMastery::from_property(1),
            Some(SummoningMastery::Primalist)
        );
        assert_eq!(
            SummoningMastery::from_property(2),
            Some(SummoningMastery::Necromancer)
        );
        assert_eq!(
            SummoningMastery::from_property(3),
            Some(SummoningMastery::Naturalist)
        );
        assert_eq!(
            SummoningMastery::from_property(7),
            Some(SummoningMastery::Unknown { id: 7 })
        );
    }

    #[test]
    fn luminance_augmentations_split_base_and_spec_at_cap() {
        let props = [
            (
                PropertyInt::LumAugDamageRating,
                (LUMINANCE_BASE_AUGMENTATION_CAP + 3) as i32,
            ),
            (
                PropertyInt::LumAugDamageReductionRating,
                LUMINANCE_BASE_AUGMENTATION_CAP as i32,
            ),
            (PropertyInt::LumAugAllSkills, 2),
        ];

        let info = build_character_info(
            |prop| {
                props
                    .iter()
                    .find_map(|&(key, value)| (key == prop).then_some(value))
            },
            100,
            100,
        );
        assert_eq!(
            info.luminance_augmentations,
            vec![
                LuminanceAugmentationEntry {
                    kind: LuminanceAugmentationKind::BaseDamage,
                    count: LUMINANCE_BASE_AUGMENTATION_CAP,
                },
                LuminanceAugmentationEntry {
                    kind: LuminanceAugmentationKind::SpecDamage,
                    count: 3,
                },
                LuminanceAugmentationEntry {
                    kind: LuminanceAugmentationKind::BaseDamageReduction,
                    count: LUMINANCE_BASE_AUGMENTATION_CAP,
                },
                LuminanceAugmentationEntry {
                    kind: LuminanceAugmentationKind::AllSkills,
                    count: 2,
                },
            ]
        );
    }

    #[test]
    fn endurance_tiers_follow_retail_boundaries() {
        let [r0, r1, r2, r3, r4] = ENDURANCE_RESISTANCE_THRESHOLDS;
        assert_eq!(
            EnduranceRating::from_attributes(r0, 0).resistance,
            EnduranceTier::None
        );
        assert_eq!(
            EnduranceRating::from_attributes(r0 + 1, 0).resistance,
            EnduranceTier::Poor
        );
        assert_eq!(
            EnduranceRating::from_attributes(r1 + 1, 0).resistance,
            EnduranceTier::Mediocre
        );
        assert_eq!(
            EnduranceRating::from_attributes(r2 + 1, 0).resistance,
            EnduranceTier::Hardy
        );
        assert_eq!(
            EnduranceRating::from_attributes(r3 + 1, 0).resistance,
            EnduranceTier::Resilient
        );
        assert_eq!(
            EnduranceRating::from_attributes(r4 + 1, 0).resistance,
            EnduranceTier::Indomitable
        );

        let [g0, _, _, _, g4] = ENDURANCE_REGENERATION_THRESHOLDS;
        assert_eq!(
            EnduranceRating::from_attributes(g0, 0).regeneration,
            EnduranceTier::None
        );
        assert_eq!(
            EnduranceRating::from_attributes(g4 + 1, 0).regeneration,
            EnduranceTier::Indomitable
        );
    }

    #[test]
    fn defaults_and_invalidation_predicate_cover_all_character_info_properties() {
        let empty = build_character_info(|_| None, 0, 0);
        assert_eq!(empty.chess_rank, DEFAULT_CHESS_RANK);
        assert_eq!(empty.fishing_skill, 0);
        assert_eq!(empty.deaths, 0);
        assert_eq!(empty.enlightenment, 0);
        assert!(empty.luminance_augmentations.is_empty());
        assert!(empty.augmentations.is_empty());

        assert!(is_character_info_property_int(
            PropertyInt::SummoningMastery
        ));
        assert!(is_character_info_property_int(
            PropertyInt::LumAugDamageRating
        ));
        assert!(is_character_info_property_int(
            PropertyInt::AugmentationJackOfAllTrades
        ));
        assert!(!is_character_info_property_int(PropertyInt::EncumbranceVal));
    }
}
