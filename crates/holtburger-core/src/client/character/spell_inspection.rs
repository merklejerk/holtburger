//! Character-bound spell examination, independent of panel lifetime and membership.

use crate::client::{ClientRuntime, ClientViewEvent};
use holtburger_common::Guid;
use holtburger_world::{
    spell::{MagicSchool, formula, spellbook_range_metres},
    stats::SkillType,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Caller correlation identity and stable spell identity. No casting action is implied.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpellInspectionQuery {
    /// Consumer-owned sequence, echoed even for unavailable results.
    pub sequence: u32,
    /// Requested definition, independent of known spell membership.
    pub spell_id: u32,
}

/// Cold authority context token; a new token retires previous inspection results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpellInspectionContext {
    /// Monotonic token for relevant character inputs within this runtime.
    pub revision: u64,
    /// Character with an accepted initial description, or no baseline yet.
    pub player: Option<Guid>,
}

/// A correlated inspection reply evaluated against exactly one context token.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpellInspectionResult {
    /// Consumer query identity.
    pub sequence: u32,
    /// Stable definition identity.
    pub spell_id: u32,
    /// Context used for evaluation.
    pub context: SpellInspectionContext,
    /// Explicit availability instead of a fabricated range.
    pub outcome: SpellInspectionOutcome,
}

/// Runtime facts are never stored in the static content-reference cache.
#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum SpellInspectionOutcome {
    /// Character description or necessary skill records are not available.
    Pending,
    /// Parsed content has no requested definition.
    Missing,
    /// Retail inspection and ordinary spellbook casting share this distance limit.
    Ready {
        /// Shared retail examination and spellbook casting range.
        range_metres: f32,
        /// Formula can await inventory independently of range readiness.
        formula: SpellFormulaResult,
    },
}

/// Applicable ordered slots, pending character inputs, or a diagnosed formula failure.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SpellFormulaResult {
    /// Required character or inventory facts are still absent.
    Pending,
    /// Ordered retail formula slots, including trailing zeros.
    Ready { components: [u32; 8] },
    /// Source data cannot produce a valid formula.
    Failed { detail: String },
}

/// Formula-only batch for callers that do not need inspection range.
#[derive(Debug, Serialize)]
pub struct SpellFormulaBatch {
    /// Character and revision shared by every result in the batch.
    pub context: SpellInspectionContext,
    /// Formula availability for each requested spell with a known definition.
    pub formulas: BTreeMap<u32, SpellFormulaResult>,
}

/// Semantic inputs whose changes retire character-bound inspection results.
#[derive(Debug, PartialEq, Eq)]
struct InspectionInputs {
    /// Character baseline identity.
    player: Guid,
    /// Ranks and initial bonus for each magic school.
    skills: [Option<(u32, u32)>; 5],
    /// Per-school ownership or augmentation route, with unresolved roster facts explicit.
    foci: [(MagicSchool, Option<bool>); 6],
    /// Legacy account personalization seed or an encoding diagnostic.
    account_hash: Result<u32, String>,
}

/// Retained comparison inputs suppress invalidation from unrelated world events.
#[derive(Debug, Default)]
pub(in crate::client) struct SpellInspectionState {
    revision: u64,
    inputs: Option<InspectionInputs>,
}

fn account_formula_hash(account: &str) -> Result<u32, String> {
    if account.is_empty() {
        return Err("Account identity is unavailable for spell formula.".into());
    }
    let (bytes, _, errors) = encoding_rs::WINDOWS_1252.encode(account);
    if errors || bytes.contains(&0) {
        return Err("Account identity cannot be encoded for spell formula.".into());
    }
    Ok(holtburger_common::legacy_hash::legacy_string_hash(&bytes))
}

impl ClientRuntime {
    pub(in crate::client) fn refresh_spell_inspection_context(&mut self) {
        let inputs = self
            .character
            .described_character
            .filter(|guid| *guid == self.world.player.guid)
            .map(|guid| InspectionInputs {
                player: guid,
                skills: [
                    SkillType::WarMagic,
                    SkillType::LifeMagic,
                    SkillType::ItemEnchantment,
                    SkillType::CreatureEnchantment,
                    SkillType::VoidMagic,
                ]
                .map(|kind| {
                    self.world
                        .player
                        .skills
                        .get(&kind)
                        .map(|skill| (skill.init, skill.ranks))
                }),
                foci: [
                    MagicSchool::WarMagic,
                    MagicSchool::LifeMagic,
                    MagicSchool::ItemEnchantment,
                    MagicSchool::CreatureEnchantment,
                    MagicSchool::VoidMagic,
                    MagicSchool::None,
                ]
                .map(|school| (school, formula::has_foci(&self.world, school))),
                account_hash: account_formula_hash(&self.character_selection.account_name),
            });
        if self.character.spell_inspection.inputs != inputs {
            self.character.spell_inspection.inputs = inputs;
            self.character.spell_inspection.revision += 1;
            self.emit_spell_inspection_context();
        }
    }

    fn spell_inspection_context(&self) -> SpellInspectionContext {
        SpellInspectionContext {
            revision: self.character.spell_inspection.revision,
            player: self
                .character
                .spell_inspection
                .inputs
                .as_ref()
                .map(|inputs| inputs.player),
        }
    }

    pub(in crate::client) fn emit_spell_inspection_context(&self) {
        let _ = self
            .client_view_event_tx
            .send(ClientViewEvent::SpellInspectionContext(
                self.spell_inspection_context(),
            ));
    }

    fn inspect_spell_formula(
        &self,
        spell: &holtburger_world::spell::SpellInfo,
    ) -> SpellFormulaResult {
        let Some(inputs) = &self.character.spell_inspection.inputs else {
            return SpellFormulaResult::Pending;
        };
        let foci = inputs
            .foci
            .iter()
            .find(|(school, _)| *school == spell.school)
            .and_then(|(_, foci)| *foci);
        let result = match foci {
            None => return SpellFormulaResult::Pending,
            Some(true) => Ok(formula::foci(spell.components)),
            Some(false) => match &inputs.account_hash {
                Ok(hash) => formula::customize(spell.components, spell.formula_version, *hash),
                Err(detail) => {
                    return SpellFormulaResult::Failed {
                        detail: detail.clone(),
                    };
                }
            },
        };
        match result {
            Ok(components) => SpellFormulaResult::Ready { components },
            Err(error) => SpellFormulaResult::Failed {
                detail: error.to_string(),
            },
        }
    }

    pub(in crate::client) fn evaluate_spell_inspection_readonly(
        &self,
        spell_id: u32,
    ) -> SpellInspectionOutcome {
        let player = (self.conn.state == crate::client::ClientState::InWorld
            && !self.world.player.guid.is_null())
        .then_some(self.world.player.guid);
        self.evaluate_spell_inspection(player, spell_id)
    }

    fn evaluate_spell_inspection(
        &self,
        player: Option<Guid>,
        spell_id: u32,
    ) -> SpellInspectionOutcome {
        match (player, self.world.spell_catalog.get(spell_id)) {
            (None, _) => SpellInspectionOutcome::Pending,
            (Some(_), None) => SpellInspectionOutcome::Missing,
            (Some(_), Some(spell)) => {
                match spellbook_range_metres(spell, &self.world.player.skills) {
                    Some(range_metres) => SpellInspectionOutcome::Ready {
                        range_metres,
                        formula: self.inspect_spell_formula(spell),
                    },
                    None => SpellInspectionOutcome::Pending,
                }
            }
        }
    }

    pub(in crate::client) fn read_spell_formulas(&self, ids: &[u32]) -> SpellFormulaBatch {
        SpellFormulaBatch {
            context: self.spell_inspection_context(),
            formulas: ids
                .iter()
                .filter_map(|&id| {
                    self.world
                        .spell_catalog
                        .get(id)
                        .map(|spell| (id, self.inspect_spell_formula(spell)))
                })
                .collect(),
        }
    }

    pub(in crate::client) fn query_spell_inspection(&mut self, query: SpellInspectionQuery) {
        self.refresh_spell_inspection_context();
        let context = self.spell_inspection_context();
        let outcome = self.evaluate_spell_inspection(context.player, query.spell_id);
        let _ = self
            .client_view_event_tx
            .send(ClientViewEvent::SpellInspectionResult(
                SpellInspectionResult {
                    sequence: query.sequence,
                    spell_id: query.spell_id,
                    context,
                    outcome,
                },
            ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{ClientState, builder::build_test_client};

    #[test]
    fn context_changes_only_for_relevant_inputs_and_retires_character_baselines() {
        let mut client = build_test_client(ClientState::InWorld);
        let mut events = client.subscribe_client_view_events();
        client.refresh_spell_inspection_context();
        assert!(events.try_recv().is_err());
        client.world.player.guid = Guid(1);
        client.character.described_character = Some(Guid(1));
        client.refresh_spell_inspection_context();
        let initial = client.spell_inspection_context();
        assert_eq!(initial.player, Some(Guid(1)));
        assert!(matches!(
            events.try_recv(),
            Ok(ClientViewEvent::SpellInspectionContext(_))
        ));
        client.refresh_spell_inspection_context();
        assert!(events.try_recv().is_err());
        client.query_spell_inspection(SpellInspectionQuery {
            sequence: 7,
            spell_id: 123,
        });
        assert!(matches!(
            events.try_recv(),
            Ok(ClientViewEvent::SpellInspectionResult(
                SpellInspectionResult {
                    sequence: 7,
                    outcome: SpellInspectionOutcome::Missing,
                    ..
                }
            ))
        ));
        client.character.described_character = None;
        client.refresh_spell_inspection_context();
        assert!(client.spell_inspection_context().revision > initial.revision);
        assert_eq!(client.spell_inspection_context().player, None);
        client.character.described_character = Some(Guid(1));
        client.refresh_spell_inspection_context();
        assert!(client.spell_inspection_context().revision > initial.revision + 1);
    }
}
