pub mod character_info;
pub mod movement;
pub mod mutations;
pub(crate) mod property_retention;
pub mod stats_calc;
pub mod types;

pub use character_info::{
    CharacterInfo, CharacterMasteries, DEFAULT_CHESS_RANK, ENDURANCE_REGENERATION_THRESHOLDS,
    ENDURANCE_RESISTANCE_THRESHOLDS, EnduranceRating, EnduranceTier,
    LUMINANCE_BASE_AUGMENTATION_CAP, LuminanceAugmentationEntry, LuminanceAugmentationKind,
    MeleeMastery, RangedMastery, StandardAugmentationEntry, StandardAugmentationKind,
    SummoningMastery, is_character_info_property_int,
};
pub use types::{PlayerCharacterOptions, PlayerState, SkillBase, VitalBase};

#[cfg(test)]
pub(crate) use crate::stats;
#[cfg(test)]
pub(crate) use holtburger_common::Guid;
#[cfg(test)]
pub(crate) use holtburger_protocol::messages::magic::Enchantment;

#[cfg(test)]
mod tests;
