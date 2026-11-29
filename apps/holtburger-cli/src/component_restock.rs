//! Unicast component requests from the TUI event loop to core.

use std::sync::Arc;

use holtburger_common::Guid;
use holtburger_core::client::inventory::component_targets::ComponentTargetChanges;
use holtburger_core::client::vendor_transaction::{
    SpellComponentCatalog, VendorFillOptions, VendorPreviewOutcome,
};
use holtburger_core::{ClientRuntimeHandle, CommandAdmission, CommandRejection};
use holtburger_world::vendor::VendorDraft;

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
    Clear {
        character: Guid,
        result: Result<(), String>,
    },
}

impl ComponentRequest {
    pub async fn execute(
        self,
        runtime: ClientRuntimeHandle,
        catalog: Arc<SpellComponentCatalog>,
    ) -> ComponentReply {
        match self {
            Self::Preview {
                character,
                vendor,
                options,
                ticket,
            } => {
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
            Self::Clear { character } => {
                let result = async {
                    let command = ComponentTargetChanges::Clear
                        .into_command(character, None)
                        .map_err(|error| error.to_string())?;
                    match runtime
                        .send_user_acknowledged(command)
                        .await
                        .map_err(|error| error.to_string())?
                    {
                        CommandAdmission::Accepted { .. } => Ok(()),
                        CommandAdmission::Rejected(
                            CommandRejection::Failed { message }
                            | CommandRejection::Validation { message },
                        ) => Err(message),
                        CommandAdmission::Rejected(CommandRejection::NotInWorld) => {
                            Err("Clearing component targets requires an active character.".into())
                        }
                        CommandAdmission::Rejected(reason) => Err(format!(
                            "Component targets could not be cleared: {reason:?}"
                        )),
                    }
                }
                .await;
                ComponentReply::Clear { character, result }
            }
        }
    }
}
