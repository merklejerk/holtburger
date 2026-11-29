//! Character-scoped restock targets shared by the desktop client, TUI, and Live API.

use std::collections::BTreeMap;

use holtburger_common::Guid;
use holtburger_content::spells::SpellComponentCatalog;
use serde::{Deserialize, Serialize};

use crate::ClientCommand;

/// Largest target accepted by the retail component buyer.
pub const MAX_COMPONENT_TARGET: u32 = 5000;

/// Saved targets for the active character, independent of vendor and catalog availability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ComponentTargets {
    pub character: Guid,
    /// Item template and restock quantity pairs.
    pub targets: Vec<(u32, u32)>,
    pub max_target: u32,
}

/// Target edits for a character's spell component buyer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ComponentTargetChanges {
    /// Set the listed (item template, quantity) pairs. A zero removes that target.
    Edit { quantities: Vec<(u32, u32)> },
    /// Remove the targets currently known to core for this character.
    Clear,
}

#[derive(Debug, thiserror::Error)]
pub enum ComponentTargetError {
    #[error("Spell component catalog is unavailable.")]
    CatalogUnavailable,
    #[error("A component target requires a positive item template ID.")]
    InvalidTemplate,
    #[error("Unknown spell component item template {0}.")]
    UnknownTemplate(u32),
    #[error("Component targets must be at most {MAX_COMPONENT_TARGET}.")]
    QuantityOutOfRange,
    #[error("Each component target can only be edited once per request.")]
    DuplicateTemplate,
}

/// Validated edits, bound to a character before enqueueing the write.
#[derive(Debug, Clone)]
pub struct ComponentTargetUpdate {
    pub(in crate::client) character: Guid,
    /// None clears the character's targets as they exist when the command executes.
    pub(in crate::client) edits: Option<BTreeMap<u32, u32>>,
}

impl ComponentTargetChanges {
    /// Removing targets only needs the saved character state.
    pub fn requires_catalog(&self) -> bool {
        matches!(self, Self::Edit { quantities } if quantities.iter().any(|&(_, quantity)| quantity != 0))
    }

    /// Validate the entire change before any game action can be sent.
    pub fn into_command(
        self,
        character: Guid,
        catalog: Option<&SpellComponentCatalog>,
    ) -> Result<ClientCommand, ComponentTargetError> {
        let edits = match self {
            Self::Clear => None,
            Self::Edit { quantities } => {
                let mut edits = BTreeMap::new();
                for (wcid, quantity) in quantities {
                    if wcid == 0 {
                        return Err(ComponentTargetError::InvalidTemplate);
                    }
                    if quantity > MAX_COMPONENT_TARGET {
                        return Err(ComponentTargetError::QuantityOutOfRange);
                    }
                    if quantity != 0
                        && !catalog
                            .ok_or(ComponentTargetError::CatalogUnavailable)?
                            .values()
                            .any(|component| component.wcid == Some(wcid))
                    {
                        return Err(ComponentTargetError::UnknownTemplate(wcid));
                    }
                    if edits.insert(wcid, quantity).is_some() {
                        return Err(ComponentTargetError::DuplicateTemplate);
                    }
                }
                Some(edits)
            }
        };
        Ok(ClientCommand::SetComponentTargets(ComponentTargetUpdate {
            character,
            edits,
        }))
    }
}
