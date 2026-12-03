//! Typed, OpenAPI-documented projections for character sheet, active enchantments, and contracts.
//!
//! Enchantments (`ResolvedEnchantments`), contracts (`ContractsSnapshot`), level info, resistances,
//! and title selections already serialize with the Live API's camelCase / tagged conventions and
//! derive `JsonSchema` directly at their authoritative owners. Only the character-sheet stat and
//! breakdown types (which serialize in snake_case / externally-tagged form for `holtburger-3d`
//! internal IPC) are normalized to camelCase / internally-tagged views here.

use holtburger_common::Guid;
use holtburger_common::stats::{AttributeType, SkillType, TrainingLevel, VitalType};
use holtburger_core::{ClientCharacterSheet, ClientCharacterTitleSelection};
use holtburger_world::enchantments::{
    EnchantmentChannel, EnchantmentKey, EnchantmentOperation, ResolvedEnchantments,
};
use holtburger_world::progression::StatTarget;
use holtburger_world::stat_breakdown::{
    AttributeBreakdown, AttributeFormulaBreakdown, FormulaAttributeInput, ModifierBreakdown,
    ModifierContribution, SkillBonusContribution, SkillBonusSource, SkillBreakdown,
    SkillFormulaBreakdown, StatFinalization, VitalBreakdown,
};
use holtburger_world::state::contracts::ContractsSnapshot;
use holtburger_world::stats::{Attribute, CharacterLevelInfo, Resistances, Skill, Vital};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Active buffs, debuffs, stacking layers, and item cooldowns (`GET /v1/self/enchantments`).
pub type EnchantmentsView = ResolvedEnchantments;

/// Active quest contracts and timers (`SocialView.contracts`).
pub type ContractsView = ContractsSnapshot;

/// One spell category's winning enchantment contribution on a stat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModifierContributionView {
    pub operation: EnchantmentOperation,
    pub channel: EnchantmentChannel,
    pub effective: EnchantmentKey,
    pub overridden: Vec<EnchantmentKey>,
    pub value: f32,
}

impl From<ModifierContribution> for ModifierContributionView {
    fn from(value: ModifierContribution) -> Self {
        Self {
            operation: value.operation,
            channel: value.channel,
            effective: value.effective,
            overridden: value.overridden,
            value: value.value,
        }
    }
}

/// Aggregate enchantment multipliers and additive modifiers applied to a stat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModifierBreakdownView {
    pub contributions: Vec<ModifierContributionView>,
    pub multiplier: f32,
    pub additive: f32,
}

impl From<ModifierBreakdown> for ModifierBreakdownView {
    fn from(value: ModifierBreakdown) -> Self {
        Self {
            contributions: value.contributions.into_iter().map(Into::into).collect(),
            multiplier: value.multiplier,
            additive: value.additive,
        }
    }
}

/// Rounding and floor step applied when computing an effective stat value.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatFinalizationView {
    pub before_rounding: f32,
    pub rounded: f32,
    pub minimum: f32,
    pub result: u32,
}

impl From<StatFinalization> for StatFinalizationView {
    fn from(value: StatFinalization) -> Self {
        Self {
            before_rounding: value.before_rounding,
            rounded: value.rounded,
            minimum: value.minimum,
            result: value.result,
        }
    }
}

/// Primary attribute input to a vital or skill formula.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FormulaAttributeInputView {
    pub attribute: AttributeType,
    pub base: u32,
    pub effective: u32,
    pub modifiers: Vec<ModifierContributionView>,
}

impl From<FormulaAttributeInput> for FormulaAttributeInputView {
    fn from(value: FormulaAttributeInput) -> Self {
        Self {
            attribute: value.attribute,
            base: value.base,
            effective: value.effective,
            modifiers: value.modifiers.into_iter().map(Into::into).collect(),
        }
    }
}

/// Evaluated sum-of-attributes formula contributing to a vital or skill.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AttributeFormulaBreakdownView {
    pub first: FormulaAttributeInputView,
    pub second: Option<FormulaAttributeInputView>,
    pub divisor: u32,
    pub base_before_rounding: f32,
    pub effective_before_rounding: f32,
    pub base_result: u32,
    pub effective_result: u32,
}

impl From<AttributeFormulaBreakdown> for AttributeFormulaBreakdownView {
    fn from(value: AttributeFormulaBreakdown) -> Self {
        Self {
            first: value.first.into(),
            second: value.second.map(Into::into),
            divisor: value.divisor,
            base_before_rounding: value.base_before_rounding,
            effective_before_rounding: value.effective_before_rounding,
            base_result: value.base_result,
            effective_result: value.effective_result,
        }
    }
}

/// Outcome of an authored skill formula evaluation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SkillFormulaBreakdownView {
    Applied {
        formula: AttributeFormulaBreakdownView,
    },
    NoFormula,
    Unusable,
}

impl From<SkillFormulaBreakdown> for SkillFormulaBreakdownView {
    fn from(value: SkillFormulaBreakdown) -> Self {
        match value {
            SkillFormulaBreakdown::Applied(formula) => Self::Applied {
                formula: formula.into(),
            },
            SkillFormulaBreakdown::NoFormula => Self::NoFormula,
            SkillFormulaBreakdown::Unusable => Self::Unusable,
        }
    }
}

/// Source of a server-owned flat bonus on a skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum SkillBonusSourceView {
    AllSkills,
    SkilledMelee,
    SkilledMissile,
    SkilledMagic,
    Enlightenment,
    JackOfAllTrades,
    SpecializedLuminance,
}

impl From<SkillBonusSource> for SkillBonusSourceView {
    fn from(value: SkillBonusSource) -> Self {
        match value {
            SkillBonusSource::AllSkills => Self::AllSkills,
            SkillBonusSource::SkilledMelee => Self::SkilledMelee,
            SkillBonusSource::SkilledMissile => Self::SkilledMissile,
            SkillBonusSource::SkilledMagic => Self::SkilledMagic,
            SkillBonusSource::Enlightenment => Self::Enlightenment,
            SkillBonusSource::JackOfAllTrades => Self::JackOfAllTrades,
            SkillBonusSource::SpecializedLuminance => Self::SpecializedLuminance,
        }
    }
}

/// Nonzero augmentation or enlightenment bonus applied to a skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SkillBonusContributionView {
    pub source: SkillBonusSourceView,
    pub value: u32,
}

impl From<SkillBonusContribution> for SkillBonusContributionView {
    fn from(value: SkillBonusContribution) -> Self {
        Self {
            source: value.source.into(),
            value: value.value,
        }
    }
}

/// Detailed modifier breakdown for an attribute.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AttributeBreakdownView {
    pub modifiers: ModifierBreakdownView,
    pub finalization: StatFinalizationView,
}

impl From<AttributeBreakdown> for AttributeBreakdownView {
    fn from(value: AttributeBreakdown) -> Self {
        Self {
            modifiers: value.modifiers.into(),
            finalization: value.finalization.into(),
        }
    }
}

/// Detailed formula and modifier breakdown for a vital.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VitalBreakdownView {
    pub formula: Option<AttributeFormulaBreakdownView>,
    pub modifiers: ModifierBreakdownView,
    pub finalization: StatFinalizationView,
}

impl From<VitalBreakdown> for VitalBreakdownView {
    fn from(value: VitalBreakdown) -> Self {
        Self {
            formula: value.formula.map(Into::into),
            modifiers: value.modifiers.into(),
            finalization: value.finalization.into(),
        }
    }
}

/// Detailed formula, augmentation, vitae, and modifier breakdown for a skill.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SkillBreakdownView {
    pub formula: SkillFormulaBreakdownView,
    pub base_bonuses: Vec<SkillBonusContributionView>,
    pub current_bonuses: Vec<SkillBonusContributionView>,
    pub vitae: f32,
    pub modifiers: ModifierBreakdownView,
    pub wide_modifiers: Vec<ModifierContributionView>,
    pub wide_additive_rounded: f32,
    pub finalization: StatFinalizationView,
}

impl From<SkillBreakdown> for SkillBreakdownView {
    fn from(value: SkillBreakdown) -> Self {
        Self {
            formula: value.formula.into(),
            base_bonuses: value.base_bonuses.into_iter().map(Into::into).collect(),
            current_bonuses: value.current_bonuses.into_iter().map(Into::into).collect(),
            vitae: value.vitae,
            modifiers: value.modifiers.into(),
            wide_modifiers: value.wide_modifiers.into_iter().map(Into::into).collect(),
            wide_additive_rounded: value.wide_additive_rounded,
            finalization: value.finalization.into(),
        }
    }
}

/// One primary character attribute (`CharacterSheetView.attributes`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CharacterAttributeView {
    pub attr_type: AttributeType,
    pub ranks: u32,
    pub start: u32,
    pub spent_xp: u32,
    pub next_rank_xp: Option<u32>,
    pub base: u32,
    pub current: u32,
    pub breakdown: AttributeBreakdownView,
}

impl From<Attribute> for CharacterAttributeView {
    fn from(value: Attribute) -> Self {
        Self {
            attr_type: value.attr_type,
            ranks: value.ranks,
            start: value.start,
            spent_xp: value.spent_xp,
            next_rank_xp: value.next_rank_xp,
            base: value.base,
            current: value.current,
            breakdown: value.breakdown.into(),
        }
    }
}

/// One character vital pool (`CharacterSheetView.vitals`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CharacterVitalView {
    pub vital_type: VitalType,
    pub ranks: u32,
    pub start: u32,
    pub spent_xp: u32,
    pub next_rank_xp: Option<u32>,
    pub base: u32,
    pub buffed_max: u32,
    pub current: u32,
    pub breakdown: VitalBreakdownView,
}

impl From<Vital> for CharacterVitalView {
    fn from(value: Vital) -> Self {
        Self {
            vital_type: value.vital_type,
            ranks: value.ranks,
            start: value.start,
            spent_xp: value.spent_xp,
            next_rank_xp: value.next_rank_xp,
            base: value.base,
            buffed_max: value.buffed_max,
            current: value.current,
            breakdown: value.breakdown.into(),
        }
    }
}

/// Numeric skill stat record (`CharacterSkillView.stat`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SkillStatView {
    pub skill_type: SkillType,
    pub ranks: u32,
    pub init: u32,
    pub spent_xp: u32,
    pub next_rank_xp: Option<u32>,
    pub base: u32,
    pub current: u32,
    pub training: TrainingLevel,
    pub trained_cost: u32,
    pub specialized_cost: u32,
    pub breakdown: SkillBreakdownView,
}

impl From<Skill> for SkillStatView {
    fn from(value: Skill) -> Self {
        Self {
            skill_type: value.skill_type,
            ranks: value.ranks,
            init: value.init,
            spent_xp: value.spent_xp,
            next_rank_xp: value.next_rank_xp,
            base: value.base,
            current: value.current,
            training: value.training,
            trained_cost: value.trained_cost,
            specialized_cost: value.specialized_cost,
            breakdown: value.breakdown.into(),
        }
    }
}

/// One character skill row (`CharacterSheetView.skills`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CharacterSkillView {
    pub stat: SkillStatView,
    pub description: Option<String>,
    pub available_in_eor: bool,
}

/// Stat target currently awaiting an authoritative progression change (`CharacterSheetView.guardedTargets`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum StatTargetView {
    Attribute { attribute: AttributeType },
    Vital { vital: VitalType },
    Skill { skill: SkillType },
}

impl From<StatTarget> for StatTargetView {
    fn from(value: StatTarget) -> Self {
        match value {
            StatTarget::Attribute(attribute) => Self::Attribute { attribute },
            StatTarget::Vital(vital) => Self::Vital { vital },
            StatTarget::Skill(skill) => Self::Skill { skill },
        }
    }
}

/// Complete character sheet snapshot (`GET /v1/self/sheet`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CharacterSheetView {
    pub character: Guid,
    pub name: Option<String>,
    pub title: Option<String>,
    pub title_selection: Option<ClientCharacterTitleSelection>,
    /// Maximum luminance capacity as a decimal string when known.
    pub maximum_luminance: Option<String>,
    pub level: CharacterLevelInfo,
    pub attributes: Vec<CharacterAttributeView>,
    pub vitals: Vec<CharacterVitalView>,
    pub skills: Vec<CharacterSkillView>,
    pub armor: i32,
    pub resistances: Resistances,
    pub vitae: f32,
    pub info: holtburger_world::player::CharacterInfo,
    pub guarded_targets: Vec<StatTargetView>,
}

pub(crate) fn project_character_sheet(sheet: ClientCharacterSheet) -> CharacterSheetView {
    CharacterSheetView {
        character: sheet.character,
        name: sheet.name,
        title: sheet.title,
        title_selection: sheet.title_selection,
        maximum_luminance: sheet.maximum_luminance.map(|v| v.to_string()),
        level: sheet.level,
        attributes: sheet.attributes.into_iter().map(Into::into).collect(),
        vitals: sheet.vitals.into_iter().map(Into::into).collect(),
        skills: sheet
            .skills
            .into_iter()
            .map(|row| CharacterSkillView {
                stat: row.stat.into(),
                description: row.description,
                available_in_eor: row.available_in_eor,
            })
            .collect(),
        armor: sheet.armor,
        resistances: sheet.resistances,
        vitae: sheet.vitae,
        info: sheet.info,
        guarded_targets: sheet.guarded_targets.into_iter().map(Into::into).collect(),
    }
}
