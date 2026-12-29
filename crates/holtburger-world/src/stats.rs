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

/// Retail `SkillTable` sentinel cost threshold for unavailable specialization (e.g. Salvaging and
/// Tinkering skills use `999` or `999 + trained_cost` so they cannot be specialized normally).
const UNAVAILABLE_SPECIALIZATION_COST: u32 = 999;

/// Derives `(trained_cost, specialized_upgrade_cost)` for one skill from `SkillTable`.
///
/// Retail `SkillTable` stores `specialized_cost` as the cumulative Untrained -> Specialized total
/// (with `>= 999` as an unavailable sentinel) and retains a legacy `4 / 6` entry for `ArcaneLore`
/// even though retail grants all always-trained skills (`ArcaneLore`, `Jump`, `Loyalty`,
/// `MagicDefense`, `Run`, `Salvaging`) for `0` credits and charges `specialized_cost - trained_cost`
/// (`2` credits for `ArcaneLore`) to specialize from Trained.
pub fn effective_skill_credit_costs(
    skill_type: Option<SkillType>,
    base: &holtburger_dat::file_type::skill_table::SkillBase,
) -> (u32, u32) {
    let raw_trained = u32::try_from(base.trained_cost).unwrap_or(0);
    let raw_spec_total = u32::try_from(base.specialized_cost).unwrap_or(0);
    let specialized_upgrade = if raw_spec_total >= UNAVAILABLE_SPECIALIZATION_COST {
        raw_spec_total
            .saturating_sub(raw_trained)
            .max(UNAVAILABLE_SPECIALIZATION_COST)
    } else {
        raw_spec_total.saturating_sub(raw_trained)
    };
    let trained = if skill_type.is_some_and(|skill| skill.is_always_trained()) {
        0
    } else {
        raw_trained
    };
    (trained, specialized_upgrade)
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
