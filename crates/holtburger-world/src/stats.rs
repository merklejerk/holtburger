pub use holtburger_common::stats::{AttributeType, SkillType, TrainingLevel, VitalType};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Attribute {
    pub attr_type: AttributeType,
    pub ranks: u32,
    /// Maximum XP ranks allowed by the portal XP table (190 in vanilla EoR).
    pub max_ranks: u32,
    pub start: u32,
    pub spent_xp: u32,
    /// Cumulative total XP required to reach `ranks + 1`, or `None` at `max_ranks`.
    pub next_rank_xp: Option<u32>,
    pub base: u32,
    pub current: u32,
    /// Inputs and direct modifiers used to calculate `current`.
    pub breakdown: crate::stat_breakdown::AttributeBreakdown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Vital {
    pub vital_type: VitalType,
    pub ranks: u32,
    /// Maximum XP ranks allowed by the portal XP table (196 in vanilla EoR).
    pub max_ranks: u32,
    pub start: u32,
    pub spent_xp: u32,
    /// Cumulative total XP required to reach `ranks + 1`, or `None` at `max_ranks`.
    pub next_rank_xp: Option<u32>,
    pub base: u32,       // Max Vital (unbuffed)
    pub buffed_max: u32, // Max Vital (including enchantments)
    pub current: u32,    // Current pool
    /// Inputs and effects used to calculate `base` and `buffed_max`.
    pub breakdown: crate::stat_breakdown::VitalBreakdown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Skill {
    pub skill_type: SkillType,
    pub ranks: u32,
    /// Maximum XP ranks allowed for this skill's current training level (0 when untrained/unusable,
    /// 208 when trained, 226 when specialized in vanilla EoR).
    pub max_ranks: u32,
    pub init: u32,
    pub spent_xp: u32,
    /// Cumulative total XP required to reach `ranks + 1`, or `None` when untrained/unusable or at `max_ranks`.
    pub next_rank_xp: Option<u32>,
    pub base: u32,
    pub current: u32,
    pub training: TrainingLevel,
    /// The cost to train this skill from Untrained to Trained.
    pub trained_cost: u32,
    /// The cost to train this skill from Trained to Specialized.
    pub specialized_cost: u32,
    /// Inputs and effects used to calculate `base` and `current`.
    pub breakdown: crate::stat_breakdown::SkillBreakdown,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Resistances {
    pub slash: f32,
    pub pierce: f32,
    pub bludgeon: f32,
    pub fire: f32,
    pub cold: f32,
    pub acid: f32,
    pub electric: f32,
    pub nether: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CharacterLevelInfo {
    pub level: u32,
    #[serde(with = "crate::progression::decimal_u64")]
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub current_xp: u64,
    #[serde(with = "crate::progression::decimal_u64")]
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub unspent_xp: u64,
    pub unspent_skill_points: u32,
    #[serde(with = "crate::progression::decimal_u64")]
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub available_luminance: u64,
    #[serde(with = "crate::progression::decimal_u64")]
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub next_level_xp: u64,
    #[serde(with = "crate::progression::decimal_u64")]
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub xp_into_level: u64,
    #[serde(with = "crate::progression::decimal_u64")]
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub xp_for_next_level: u64,
}
