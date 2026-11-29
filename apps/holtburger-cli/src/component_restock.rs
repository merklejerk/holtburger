//! Unicast component requests from the TUI event loop to core.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use holtburger_common::Guid;
use holtburger_core::client::inventory::component_targets::{
    ComponentTargetChanges, ComponentTargetError, ComponentTargets, MAX_COMPONENT_TARGET,
};
use holtburger_core::client::vendor_transaction::{
    SpellComponentCatalog, VendorFillOptions, VendorPreviewOutcome,
};
use holtburger_core::{ClientRuntimeHandle, CommandAdmission, CommandRejection};
use holtburger_world::vendor::VendorDraft;

use crate::utils::fuzzy_subsequence_match;

/// How the player selected an item template for a target edit.
#[derive(Debug, PartialEq, Eq)]
pub enum ComponentSelector {
    Wcid(u32),
    Name(String),
}

/// Target and display label resolved from the client catalog before confirmation.
#[derive(Debug, Clone)]
pub struct ComponentTargetEdit {
    /// Resolved template used by server target writes.
    wcid: u32,
    /// Requested stock level, with zero removing the target.
    quantity: u32,
    /// Same display name and WCID shown before and after the write.
    label: String,
}

impl ComponentTargetEdit {
    pub fn confirmation_text(&self) -> String {
        if self.quantity == 0 {
            format!("Remove the saved target for {}?", self.label)
        } else {
            format!("Set the target for {} to {}?", self.label, self.quantity)
        }
    }
}

/// One requested operation for the current character.
#[derive(Debug)]
pub enum ComponentRequest {
    Preview {
        character: Guid,
        vendor: Guid,
        options: VendorFillOptions,
        /// TUI-owned identity for discarding stale replies.
        ticket: Arc<()>,
    },
    /// Read live targets and optionally search the static component catalog.
    List {
        character: Guid,
        search: Option<String>,
    },
    /// Resolve a name or WCID. A fuzzy match returns a confirmation instead of writing.
    Set {
        character: Guid,
        selector: ComponentSelector,
        quantity: u32,
        /// Lets the UI discard a confirmation for a superseded lookup.
        ticket: Arc<()>,
    },
    /// Apply the exact edit accepted in the confirmation.
    Apply {
        character: Guid,
        edit: ComponentTargetEdit,
    },
    Clear {
        character: Guid,
    },
}

/// Reply sent back to the TUI event loop, with its original character and request identity.
#[derive(Debug)]
pub enum ComponentReply {
    Preview {
        character: Guid,
        vendor: Guid,
        ticket: Arc<()>,
        result: Result<VendorPreviewOutcome, String>,
    },
    Targets {
        character: Guid,
        /// Completed set request, when this status belongs to a name or WCID lookup.
        completed_edit: Option<Arc<()>>,
        result: Result<Vec<String>, String>,
    },
    ConfirmEdit {
        character: Guid,
        ticket: Arc<()>,
        edit: ComponentTargetEdit,
    },
}

impl ComponentRequest {
    pub async fn execute(
        self,
        runtime: &ClientRuntimeHandle,
        catalog: &Arc<SpellComponentCatalog>,
    ) -> ComponentReply {
        match self {
            Self::Preview {
                character,
                vendor,
                options,
                ticket,
            } => {
                let catalog = Arc::clone(catalog);
                let result = runtime
                    .read(move |context| {
                        if context.world().player.guid != character
                            || context.lifecycle() != holtburger_core::ClientLifecycleState::InWorld
                        {
                            return VendorPreviewOutcome::Rejected {
                                reason: "The character for this restock is no longer active."
                                    .into(),
                            };
                        }
                        context.preview_vendor_trade(
                            VendorDraft {
                                vendor,
                                buys: vec![],
                                sells: vec![],
                            },
                            Some((&catalog, &options)),
                        )
                    })
                    .await
                    .map_err(|error| error.to_string());
                ComponentReply::Preview {
                    character,
                    vendor,
                    ticket,
                    result,
                }
            }
            Self::List { character, search } => {
                let names = component_names(catalog, search.as_deref());
                let searched = search.is_some();
                let matching_templates =
                    searched.then(|| names.keys().copied().collect::<BTreeSet<_>>());
                let result = runtime
                    .read(move |context| {
                        let targets = context
                            .component_targets()
                            .filter(|targets| targets.character == character)?;
                        let templates = matching_templates.unwrap_or_else(|| {
                            targets.targets.iter().map(|&(wcid, _)| wcid).collect()
                        });
                        let stock = if templates.is_empty() {
                            Ok(BTreeMap::new())
                        } else {
                            context.world().component_stock(&templates)
                        };
                        Some((targets, stock))
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|snapshot| {
                        let (targets, stock) = snapshot.ok_or_else(|| {
                            "Listing component targets requires an active character.".to_owned()
                        })?;
                        Ok(list_targets(names, targets, stock, searched))
                    });
                ComponentReply::Targets {
                    character,
                    completed_edit: None,
                    result,
                }
            }
            Self::Set {
                character,
                selector,
                quantity,
                ticket,
            } => {
                let result = match resolve_target(catalog, selector, quantity) {
                    Ok(TargetResolution::Exact(edit)) => {
                        apply_edit(runtime, catalog, character, edit).await
                    }
                    Ok(TargetResolution::Fuzzy(edit)) => {
                        return ComponentReply::ConfirmEdit {
                            character,
                            ticket,
                            edit,
                        };
                    }
                    Ok(TargetResolution::Ambiguous(matches)) => {
                        let mut lines = vec![
                            "Several components match. Use a full name or #WCID to choose one."
                                .into(),
                        ];
                        lines.extend(matches);
                        Ok(lines)
                    }
                    Err(message) => Err(message),
                };
                ComponentReply::Targets {
                    character,
                    completed_edit: Some(ticket),
                    result,
                }
            }
            Self::Apply { character, edit } => ComponentReply::Targets {
                character,
                completed_edit: None,
                result: apply_edit(runtime, catalog, character, edit).await,
            },
            Self::Clear { character } => ComponentReply::Targets {
                character,
                completed_edit: None,
                result: write_targets(runtime, catalog, character, ComponentTargetChanges::Clear)
                    .await
                    .map(|()| vec!["Component targets cleared.".into()]),
            },
        }
    }
}

fn component_label(wcid: u32, name: Option<&str>) -> String {
    match name {
        Some(name) => format!("{name} (#{wcid})"),
        None => format!("Component #{wcid}"),
    }
}

fn component_names<'catalog>(
    catalog: &'catalog SpellComponentCatalog,
    search: Option<&str>,
) -> BTreeMap<u32, &'catalog str> {
    let mut names = BTreeMap::new();
    for definition in catalog.values() {
        if let Some(wcid) = definition.wcid
            && search.is_none_or(|text| fuzzy_subsequence_match(text, &definition.name))
        {
            names.entry(wcid).or_insert(definition.name.as_str());
        }
    }
    names
}

fn list_targets(
    names: BTreeMap<u32, &str>,
    saved: ComponentTargets,
    stock: Result<BTreeMap<u32, u32>, String>,
    searched: bool,
) -> Vec<String> {
    let targets: BTreeMap<_, _> = saved.targets.into_iter().collect();
    let mut rows: Vec<_> = if searched {
        names
            .into_iter()
            .map(|(wcid, name)| (Some(name), wcid))
            .collect()
    } else {
        targets
            .keys()
            .map(|&wcid| (names.get(&wcid).copied(), wcid))
            .collect()
    };
    if rows.is_empty() {
        return vec![if searched {
            "No matching components.".into()
        } else {
            "No saved component targets. Use /fillcomps list <search> to find a component.".into()
        }];
    }
    rows.sort_unstable();
    let mut lines: Vec<_> = rows
        .into_iter()
        .map(|(name, wcid)| {
            let label = component_label(wcid, name);
            let owned = stock.as_ref().map_or_else(
                |_| "—".into(),
                |quantities| {
                    quantities
                        .get(&wcid)
                        .copied()
                        .unwrap_or_default()
                        .to_string()
                },
            );
            let target = match targets.get(&wcid) {
                Some(quantity) => format!("target {quantity}"),
                None => "no saved target".into(),
            };
            format!("{label} — owned {owned} / {target}")
        })
        .collect();
    if let Err(detail) = stock {
        lines.push(format!("Owned counts unavailable. {detail}."));
    }
    lines
}

enum TargetResolution {
    Exact(ComponentTargetEdit),
    Fuzzy(ComponentTargetEdit),
    Ambiguous(Vec<String>),
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum NameMatch {
    Partial,
    FullName,
    Exact,
}

fn resolve_target(
    catalog: &SpellComponentCatalog,
    selector: ComponentSelector,
    quantity: u32,
) -> Result<TargetResolution, String> {
    if quantity > MAX_COMPONENT_TARGET {
        return Err(ComponentTargetError::QuantityOutOfRange.to_string());
    }
    let name = match selector {
        ComponentSelector::Wcid(wcid) => {
            let definition = catalog
                .values()
                .find(|definition| definition.wcid == Some(wcid));
            return Ok(TargetResolution::Exact(ComponentTargetEdit {
                wcid,
                quantity,
                label: component_label(wcid, definition.map(|component| component.name.as_str())),
            }));
        }
        ComponentSelector::Name(name) => name,
    };
    let mut matches = BTreeMap::new();
    let mut best = NameMatch::Partial;
    let words = name.split_whitespace().count();
    for definition in catalog.values() {
        let Some(wcid) = definition.wcid else {
            continue;
        };
        let candidate = definition.name.as_str();
        let rank = if name.eq_ignore_ascii_case(candidate) {
            NameMatch::Exact
        } else if fuzzy_subsequence_match(&name, candidate) {
            // Prefer a whole-name abbreviation over a longer name like "Iron Scarab Pea".
            if candidate.split_whitespace().count() == words {
                NameMatch::FullName
            } else {
                NameMatch::Partial
            }
        } else {
            continue;
        };
        match rank.cmp(&best) {
            std::cmp::Ordering::Less => continue,
            std::cmp::Ordering::Greater => {
                best = rank;
                matches.clear();
            }
            std::cmp::Ordering::Equal => {}
        }
        matches.entry(wcid).or_insert(candidate);
    }
    let Some((wcid, candidate)) = matches.pop_first() else {
        return Err(format!(
            "No purchasable component matches {name:?}. Try /fillcomps list <search>."
        ));
    };
    let label = component_label(wcid, Some(candidate));
    if !matches.is_empty() {
        return Ok(TargetResolution::Ambiguous(
            std::iter::once(label)
                .chain(
                    matches
                        .into_iter()
                        .map(|(wcid, candidate)| component_label(wcid, Some(candidate))),
                )
                .collect(),
        ));
    }
    let edit = ComponentTargetEdit {
        wcid,
        quantity,
        label,
    };
    Ok(if best == NameMatch::Exact {
        TargetResolution::Exact(edit)
    } else {
        TargetResolution::Fuzzy(edit)
    })
}

async fn apply_edit(
    runtime: &ClientRuntimeHandle,
    catalog: &SpellComponentCatalog,
    character: Guid,
    edit: ComponentTargetEdit,
) -> Result<Vec<String>, String> {
    let changes = ComponentTargetChanges::Edit {
        quantities: vec![(edit.wcid, edit.quantity)],
    };
    write_targets(runtime, catalog, character, changes)
        .await
        .map(|()| {
            vec![if edit.quantity == 0 {
                format!("Removed the saved target for {}.", edit.label)
            } else {
                format!("Set the target for {} to {}.", edit.label, edit.quantity)
            }]
        })
}

async fn write_targets(
    runtime: &ClientRuntimeHandle,
    catalog: &SpellComponentCatalog,
    character: Guid,
    changes: ComponentTargetChanges,
) -> Result<(), String> {
    let command = changes
        .into_command(character, Some(catalog))
        .map_err(|error| error.to_string())?;
    match runtime
        .send_user_acknowledged(command)
        .await
        .map_err(|error| error.to_string())?
    {
        CommandAdmission::Accepted { .. } => Ok(()),
        CommandAdmission::Rejected(
            CommandRejection::Failed { message } | CommandRejection::Validation { message },
        ) => Err(message),
        CommandAdmission::Rejected(CommandRejection::NotInWorld) => {
            Err("Editing component targets requires an active character.".into())
        }
        CommandAdmission::Rejected(reason) => {
            Err(format!("Component target edit rejected: {reason:?}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_pending_inventory_preserves_the_saved_target() {
        let character = Guid(1);
        let mut world = holtburger_world::WorldState::synthetic();
        world.seed_local_player_entity(character, "Player", Default::default());
        let saved = ComponentTargets {
            character,
            targets: vec![(689, 200)],
            max_target: MAX_COMPONENT_TARGET,
        };
        let stock = world.component_stock(&[689].into());
        let lines = list_targets(BTreeMap::new(), saved, stock, false);
        assert_eq!(lines[0], "Component #689 — owned — / target 200");
        assert!(lines[1].contains("inventory is still pending"));
    }
}
