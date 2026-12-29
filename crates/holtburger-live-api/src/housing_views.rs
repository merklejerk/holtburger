//! Typed Live API housing boundary views, commands, and settlement outcomes.
//!
//! Authoritative housing data types (`HomeKnowledge`, `HousingCrystalView`, `HousingAccessSnapshot`,
//! `HousingSearchSnapshot`, `HousingPaymentPurpose`, `HousingPreviewOperation`,
//! `HousingPreviewOutcome`, `HousingPaymentOutcome`, `HousingManagementOutcome`,
//! `HousingManagementResult`) already serialize with the Live API's camelCase / single-word tag
//! conventions and derive `JsonSchema` directly at their owners. This module defines only the
//! genuine boundary types that normalize multi-word IPC tags to `kebab-case`, redact UI-only flags
//! (`notify`), or compose the Live API's command/settlement unions.

use holtburger_common::Guid;
use holtburger_core::client::housing::{HousingCrystalView, HousingSnapshot};
use holtburger_core::client::housing_execution::{
    HousingPaymentOutcome, HousingPaymentResult, HousingPendingPayment,
};
use holtburger_core::client::housing_management::{
    HousingManagementAction, HousingPendingManagement,
};
use holtburger_core::client::housing_payment::HousingPaymentPurpose;
use holtburger_core::client::housing_queries::{HousingAccessSnapshot, HousingSearchSnapshot};
use holtburger_world::housing::HomeKnowledge;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use holtburger_core::client::housing::{
    HousingCrystalView as HousingCrystalInfoView, HousingOwnership,
};
pub use holtburger_core::client::housing_execution::{
    HousingPaymentOutcome as HousingPaymentOutcomeView,
    HousingPendingPayment as HousingPendingPaymentView,
};
pub use holtburger_core::client::housing_management::{
    HousingManagementOutcome as HousingManagementOutcomeView,
    HousingManagementResult as HousingManagementResultView,
};
pub use holtburger_core::client::housing_payment::{
    HousingPaymentPurpose as HousingPaymentPurposeSpec,
    HousingPreviewOperation as HousingPreviewOperationSpec,
    HousingPreviewOutcome as HousingPaymentPreviewView,
};
pub use holtburger_core::client::housing_queries::{
    HousingAccessSnapshot as HousingAccessView, HousingSearchSnapshot as HousingSearchView,
};
pub use holtburger_world::housing::HomeKnowledge as HomeKnowledgeView;

/// Administrative action targeting the active character's effective home (`housing` `manage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum HousingManagementActionSpec {
    AddGuest { name: String },
    RemoveGuest { name: String },
    Storage { name: String, allowed: bool },
    PublicEntry { enabled: bool },
    AllegianceEntry { enabled: bool },
    AllegianceStorage { enabled: bool },
    RemoveAllGuests,
    AddAllStorage,
    RemoveAllStorage,
    BootGuest { name: String },
    BootEveryone,
    Hooks { enabled: bool },
    Abandon,
}

impl From<HousingManagementActionSpec> for HousingManagementAction {
    fn from(value: HousingManagementActionSpec) -> Self {
        match value {
            HousingManagementActionSpec::AddGuest { name } => Self::AddGuest { name },
            HousingManagementActionSpec::RemoveGuest { name } => Self::RemoveGuest { name },
            HousingManagementActionSpec::Storage { name, allowed } => {
                Self::Storage { name, allowed }
            }
            HousingManagementActionSpec::PublicEntry { enabled } => Self::PublicEntry { enabled },
            HousingManagementActionSpec::AllegianceEntry { enabled } => {
                Self::AllegianceEntry { enabled }
            }
            HousingManagementActionSpec::AllegianceStorage { enabled } => {
                Self::AllegianceStorage { enabled }
            }
            HousingManagementActionSpec::RemoveAllGuests => Self::RemoveAllGuests,
            HousingManagementActionSpec::AddAllStorage => Self::AddAllStorage,
            HousingManagementActionSpec::RemoveAllStorage => Self::RemoveAllStorage,
            HousingManagementActionSpec::BootGuest { name } => Self::BootGuest { name },
            HousingManagementActionSpec::BootEveryone => Self::BootEveryone,
            HousingManagementActionSpec::Hooks { enabled } => Self::Hooks { enabled },
            HousingManagementActionSpec::Abandon => Self::Abandon,
        }
    }
}

impl From<&HousingManagementAction> for HousingManagementActionSpec {
    fn from(value: &HousingManagementAction) -> Self {
        match value {
            HousingManagementAction::AddGuest { name } => Self::AddGuest { name: name.clone() },
            HousingManagementAction::RemoveGuest { name } => {
                Self::RemoveGuest { name: name.clone() }
            }
            HousingManagementAction::Storage { name, allowed } => Self::Storage {
                name: name.clone(),
                allowed: *allowed,
            },
            HousingManagementAction::PublicEntry { enabled } => {
                Self::PublicEntry { enabled: *enabled }
            }
            HousingManagementAction::AllegianceEntry { enabled } => {
                Self::AllegianceEntry { enabled: *enabled }
            }
            HousingManagementAction::AllegianceStorage { enabled } => {
                Self::AllegianceStorage { enabled: *enabled }
            }
            HousingManagementAction::RemoveAllGuests => Self::RemoveAllGuests,
            HousingManagementAction::AddAllStorage => Self::AddAllStorage,
            HousingManagementAction::RemoveAllStorage => Self::RemoveAllStorage,
            HousingManagementAction::BootGuest { name } => Self::BootGuest { name: name.clone() },
            HousingManagementAction::BootEveryone => Self::BootEveryone,
            HousingManagementAction::Hooks { enabled } => Self::Hooks { enabled: *enabled },
            HousingManagementAction::Abandon => Self::Abandon,
        }
    }
}

/// Active in-flight housing administrative request (`HousingView.pendingManagement`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HousingPendingManagementView {
    pub sequence: u32,
    pub generation: u64,
    pub operation: HousingManagementActionSpec,
}

impl From<&HousingPendingManagement> for HousingPendingManagementView {
    fn from(value: &HousingPendingManagement) -> Self {
        Self {
            sequence: value.sequence,
            generation: value.generation,
            operation: (&value.action).into(),
        }
    }
}

/// Complete housing snapshot returned by `GET /v1/housing` and `ApiEvent::HousingUpdated`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HousingView {
    pub home: HomeKnowledge,
    pub refreshing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crystal: Option<HousingCrystalView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_payment: Option<HousingPendingPayment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_management: Option<HousingPendingManagementView>,
    pub access: HousingAccessSnapshot,
    pub search: HousingSearchSnapshot,
}

impl From<&HousingSnapshot> for HousingView {
    fn from(value: &HousingSnapshot) -> Self {
        Self {
            home: value.home.clone(),
            refreshing: value.refreshing,
            crystal: value.crystal.clone(),
            pending_payment: value.pending_payment.clone(),
            pending_management: value.pending_management.as_ref().map(Into::into),
            access: value.access.clone(),
            search: value.search.clone(),
        }
    }
}

/// Housing sub-commands accepted by `ApiCommand::Housing`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum HousingCommandSpec {
    /// Queries the server for the active character/account's effective home.
    Refresh,
    /// Requests the full guest/storage permission roster for the effective home.
    QueryAccess,
    /// Searches available housing areas by `houseType` (`1=cottage`, `2=villa`, `3=mansion`, `4=apartment`).
    Search { house_type: u32 },
    /// Submits a purchase or maintenance payment to an open nearby house `crystal` using carried `items`.
    Pay {
        crystal: Guid,
        purpose: HousingPaymentPurpose,
        #[serde(default)]
        items: Vec<Guid>,
    },
    /// Executes an administrative operation on the effective home (guests, storage, entry, boot, hooks, abandon).
    Manage {
        operation: HousingManagementActionSpec,
    },
}

/// Correlated settlement receipt for `housing` `pay` (`ApiEvent::HousingPaymentFinished`),
/// redacting core's internal UI toast-ownership flag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HousingPaymentResultView {
    pub sequence: u32,
    pub crystal: Guid,
    pub outcome: HousingPaymentOutcome,
}

impl From<&HousingPaymentResult> for HousingPaymentResultView {
    fn from(value: &HousingPaymentResult) -> Self {
        Self {
            sequence: value.sequence,
            crystal: value.crystal,
            outcome: value.outcome.clone(),
        }
    }
}

/// Settlement outcome of `housing` `refresh`, `query-access`, or `search`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HousingQueryOutcome {
    pub succeeded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub housing: Option<Box<HousingView>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
