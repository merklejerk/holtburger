//! Native-facing failure reporting at app-owned necessary-content boundaries.

use std::sync::mpsc::SyncSender;

use anyhow::{Context, Result};
use holtburger_content::{
    CharacterTitleCatalogError, ContentResourceError, ContentResourceErrorKind,
    ContentSelectionError, ContractCatalogError, MotionContractError,
};
use holtburger_dat::file_type::ClothingBuildObjDescError;
use serde::{Deserialize, Serialize};

use crate::protocol::{PROTOCOL_VERSION, ProtocolError, ProtocolFrame, application_error};

/// Source facts for a rejected asset request; the consuming presentation owns recovery policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceRequestFailure {
    /// Distinguishes absent/pruned content from a record its decoder rejected.
    pub kind: ResourceRequestFailureKind,
    /// Archive namespace owning the failed dependency, including nested dependencies.
    pub namespace: String,
    /// Failed dependency's resource ID, not necessarily the command's root resource.
    pub file_id: u32,
}

/// App-local wire projection of the shared content loader's availability classification.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceRequestFailureKind {
    Missing,
    Pruned,
    Invalid,
}

/// Reject one presentation request without marking the entire installation unusable.
pub fn resource_request_error(error: anyhow::Error) -> ProtocolError {
    let resource = error.chain().find_map(|cause| {
        let resource = cause.downcast_ref::<ContentResourceError>()?;
        Some(ResourceRequestFailure {
            kind: match resource.kind {
                ContentResourceErrorKind::Missing => ResourceRequestFailureKind::Missing,
                ContentResourceErrorKind::Pruned => ResourceRequestFailureKind::Pruned,
                ContentResourceErrorKind::Invalid => ResourceRequestFailureKind::Invalid,
            },
            namespace: resource.namespace.clone(),
            file_id: resource.file_id,
        })
    });
    ProtocolError {
        code: "application_error".to_owned(),
        message: format!("{error:#}"),
        resource,
    }
}

/// Actionable content facts; ordinary application/transport failures never enter this contract.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContentFailure {
    /// A location could not be mounted or discovery found no archives.
    Selection {
        /// Missing content permits bounded discovery; invalid content must stay visible.
        reason: SelectionFailureReason,
        /// Full source diagnostic, including attempted locations when applicable.
        message: String,
    },
    /// A necessary resource could not be read or decoded.
    Resource {
        /// Archive namespace owning the resource ID.
        namespace: String,
        /// Resource ID that could not be loaded.
        file_id: u32,
        /// Selected filesystem source, absent for injected repositories.
        source: Option<String>,
        /// Full cause chain for diagnostics.
        message: String,
    },
    /// Raw records fail a content-owned integrity contract.
    Integrity {
        /// Contract refusal and referenced resource identities.
        message: String,
    },
}

/// Surface-level selection outcome used by native candidate ordering.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionFailureReason {
    /// Location disappeared or discovery exhausted its candidate list.
    Absent,
    /// Directory exists but contains no supported archives.
    Empty,
    /// An existing selection cannot be opened or has ambiguous/invalid archives.
    Invalid,
}

impl ContentFailure {
    /// Classifies retained causes, without parsing formatted error messages.
    pub fn from_error(error: &anyhow::Error) -> Option<Self> {
        Self::classify(error, true)
    }

    fn classify(error: &anyhow::Error, include_missing: bool) -> Option<Self> {
        for cause in error.chain() {
            if let Some(resource) = cause.downcast_ref::<ContentResourceError>() {
                if !include_missing && matches!(resource.kind, ContentResourceErrorKind::Missing) {
                    return None;
                }
                return Some(Self::Resource {
                    namespace: resource.namespace.clone(),
                    file_id: resource.file_id,
                    source: resource.source_description.clone(),
                    message: format!("{error:#}"),
                });
            }
            if let Some(selection) = cause.downcast_ref::<ContentSelectionError>() {
                let reason = match selection {
                    ContentSelectionError::NotDiscovered { .. } => SelectionFailureReason::Absent,
                    ContentSelectionError::Empty { .. } => SelectionFailureReason::Empty,
                    ContentSelectionError::Unavailable { source, .. }
                        if source.kind() == std::io::ErrorKind::NotFound =>
                    {
                        SelectionFailureReason::Absent
                    }
                    _ => SelectionFailureReason::Invalid,
                };
                return Some(Self::Selection {
                    reason,
                    message: format!("{error:#}"),
                });
            }
            if cause.is::<MotionContractError>()
                || cause.is::<CharacterTitleCatalogError>()
                || cause.is::<ContractCatalogError>()
            {
                return Some(Self::Integrity {
                    message: format!("{error:#}"),
                });
            }
            // Clothing's callback contract retains palette identity in its own error type.
            // Invalid user shades and incompatible clothing choices are application errors.
            if let Some(clothing_error) = cause.downcast_ref::<ClothingBuildObjDescError>() {
                let palette_set_id = match clothing_error {
                    ClothingBuildObjDescError::MissingPaletteSet { palette_set_id } => {
                        if !include_missing {
                            return None;
                        }
                        *palette_set_id
                    }
                    ClothingBuildObjDescError::InvalidPaletteSet { palette_set_id, .. } => {
                        *palette_set_id
                    }
                    _ => continue,
                };
                return Some(Self::Resource {
                    namespace: holtburger_dat::EOR_PORTAL_NAMESPACE.to_owned(),
                    file_id: palette_set_id,
                    source: None,
                    message: format!("{error:#}"),
                });
            }
        }
        None
    }
}

/// A stdio reporter in production or an explicitly detached reporter for injected hosts.
#[derive(Clone)]
pub enum ContentFailureReporter {
    /// Fixtures and non-stdio hosts retain errors through their existing result paths.
    Detached,
    /// Dedicated frames bypass renderer-specific world event inventories.
    Stdio(SyncSender<ProtocolFrame>),
}

impl ContentFailureReporter {
    /// Reports only classified content failures; expected optional absence is handled upstream.
    pub fn required<T>(&self, result: Result<T>) -> Result<T> {
        if let Err(error) = &result {
            self.report_error(error, true)?;
        }
        result
    }

    /// Reports installation-level content defects (`Pruned`, `Invalid`, or integrity failures)
    /// while letting server-driven `Missing` DIDs degrade per-entity without poisoning the user's
    /// saved asset location.
    pub fn dynamic_entity<T>(&self, result: Result<T>) -> Result<T> {
        if let Err(error) = &result {
            self.report_error(error, false)?;
        }
        result
    }

    fn report_error(&self, error: &anyhow::Error, include_missing: bool) -> Result<()> {
        if let Some(failure) = ContentFailure::classify(error, include_missing)
            && let Self::Stdio(sender) = self
        {
            sender
                .send(ProtocolFrame::ContentFailed { failure })
                .context("sidecar writer stopped while reporting required content failure")?;
        }
        Ok(())
    }

    /// Keeps the ordinary command rejection while also notifying native persistence.
    pub fn command_error(&self, error: anyhow::Error) -> ProtocolError {
        if let Err(report_error) = self.report_error(&error, true) {
            return application_error(format!("{report_error:#}; original failure: {error:#}"));
        }
        application_error(format!("{error:#}"))
    }

    /// Terminal startup failures are valid before a handshake, with their own version check.
    pub fn startup_frame(error: &anyhow::Error) -> Option<ProtocolFrame> {
        ContentFailure::from_error(error).map(|failure| ProtocolFrame::StartupFailed {
            protocol_version: PROTOCOL_VERSION,
            failure,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_content::ContentRepository;
    use holtburger_dat::{EOR_PORTAL_NAMESPACE, ResourceKey};
    use std::sync::mpsc;

    #[test]
    fn request_errors_preserve_source_classification_and_leave_invariants_unclassified() {
        for kind in [
            ContentResourceErrorKind::Missing,
            ContentResourceErrorKind::Pruned,
            ContentResourceErrorKind::Invalid,
        ] {
            let error = anyhow::Error::new(ContentResourceError {
                kind,
                namespace: "eor/portal".into(),
                file_id: 0x0300055b,
                source_description: None,
                source: anyhow::anyhow!("source detail"),
            })
            .context("motion dependency");
            let response = resource_request_error(error);
            let wire = serde_json::to_value(&response).unwrap();
            assert_eq!(wire["resource"]["kind"], kind.to_string().to_lowercase());
            assert!(response.message.contains("source detail"));
            assert!(response.message.contains("motion dependency"));
        }
        assert!(
            resource_request_error(anyhow::anyhow!("serializer invariant"))
                .resource
                .is_none()
        );
    }

    #[test]
    fn required_resource_failure_notifies_native_without_turning_absence_into_failure() {
        let (sender, receiver) = mpsc::sync_channel(8);
        let reporter = ContentFailureReporter::Stdio(sender);
        assert_eq!(reporter.required::<Option<()>>(Ok(None)).unwrap(), None);
        assert!(receiver.try_recv().is_err());
        let repository = ContentRepository::from_mounts(Vec::new());
        assert!(
            reporter
                .required(
                    repository.read_resource(ResourceKey::new(EOR_PORTAL_NAMESPACE, 0x0100_0001))
                )
                .is_err()
        );
        assert!(matches!(
            receiver.try_recv().unwrap(),
            ProtocolFrame::ContentFailed {
                failure: ContentFailure::Resource {
                    file_id: 0x0100_0001,
                    ..
                }
            }
        ));
    }

    #[test]
    fn application_failures_stay_out_of_asset_recovery() {
        let (sender, receiver) = mpsc::sync_channel(8);
        let reporter = ContentFailureReporter::Stdio(sender);
        assert!(
            reporter
                .required::<()>(Err(anyhow::anyhow!("worker stopped")))
                .is_err()
        );
        assert!(receiver.try_recv().is_err());
        assert!(
            ContentFailureReporter::startup_frame(&anyhow::anyhow!("host configuration invalid"))
                .is_none()
        );
    }

    #[test]
    fn dynamic_entity_ignores_missing_dids_but_escalates_pruned_and_invalid_resources() {
        let (sender, receiver) = mpsc::sync_channel(8);
        let reporter = ContentFailureReporter::Stdio(sender);

        let missing = anyhow::Error::new(ContentResourceError {
            kind: ContentResourceErrorKind::Missing,
            namespace: EOR_PORTAL_NAMESPACE.into(),
            file_id: 0x0200_9999,
            source_description: None,
            source: anyhow::anyhow!("custom server DID absent from EoR DAT"),
        });
        assert!(reporter.dynamic_entity::<()>(Err(missing)).is_err());
        assert!(
            receiver.try_recv().is_err(),
            "missing dynamic-entity DID must not poison saved installation health"
        );

        for (kind, file_id) in [
            (ContentResourceErrorKind::Pruned, 0x0200_0001),
            (ContentResourceErrorKind::Invalid, 0x0200_0002),
        ] {
            let error = anyhow::Error::new(ContentResourceError {
                kind,
                namespace: EOR_PORTAL_NAMESPACE.into(),
                file_id,
                source_description: None,
                source: anyhow::anyhow!("archive defect"),
            });
            assert!(reporter.dynamic_entity::<()>(Err(error)).is_err());
            assert!(matches!(
                receiver.try_recv().unwrap(),
                ProtocolFrame::ContentFailed {
                    failure: ContentFailure::Resource {
                        file_id: reported_id,
                        ..
                    }
                } if reported_id == file_id
            ));
        }
    }
}
