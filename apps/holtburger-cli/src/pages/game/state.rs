use holtburger_common::Guid;
use holtburger_core::ClientViewEvent;
use holtburger_core::client::types::ClientCommand;
use holtburger_core::client::types::{ActiveCharacterConfirmation, BusyOperationKind};
use holtburger_live_api::LiveApiEngine;
use holtburger_protocol::messages::combat::CombatMode;
use holtburger_scripting::{ScriptHost, ScriptHostConfig};
use holtburger_world::context::WorldContext;
use holtburger_world::context::WorldContextExt;
use holtburger_world::entity::Entity;
use ratatui::text::Line;
use std::time::{Duration, Instant};

use crate::pages::game::GameData;
use crate::pages::game::layout::LayoutMode;
use crate::pages::game::panels::chat::ChatState;
use crate::pages::game::panels::chat_input::ChatInputState;
use crate::pages::game::panels::dashboard::DashboardState;
use crate::pages::game::panels::logopolis::LogopolisState;
use crate::scripting::ScriptDirectories;
use crate::state::QueuedScriptStartup;
use crate::types::{
    AppAction, AppNotification, AppUiAction, ChatMessageTags, ContextView, DashboardTab,
    FocusedPane, InspectTarget, Interaction, LocalConfirmation, RedrawPriority, UpdateResult,
};
use holtburger_common::properties::WorldObjectExt as _;
use std::collections::{HashMap, HashSet};

#[path = "domains/mod.rs"]
pub(super) mod domains;

#[derive(Default)]
pub struct GameState {
    pub data: GameData,
    pub dashboard: DashboardState,
    pub view: ViewState,
    pub(crate) script: GameScriptState,
    runtime: GamePageRuntimeState,
    pub(super) render_state: GameRenderState,
    pub chat: ChatState,
    pub chat_input: ChatInputState,
}

#[derive(Default)]
pub(crate) struct GameScriptState {
    pub(crate) host: Option<ScriptHost>,
    pub(crate) tick_accumulator: Duration,
    pub(crate) running_source_name: Option<String>,
    pub(crate) queued_script_startup: Option<QueuedScriptStartup>,
    pub(crate) host_config: ScriptHostConfig,
    /// Startup-selected roots retained by this character session.
    pub(crate) directories: ScriptDirectories,
    /// Shared Live API engine backing in-process V8 scripts.
    pub(crate) live_api: Option<LiveApiEngine>,
    /// Localhost Live API HTTP endpoint when `--api` is enabled.
    pub(crate) live_api_endpoint: Option<String>,
    /// Tokio runtime handle used by the dedicated V8 OS thread to await `LiveApiEngine`.
    pub(crate) rt_handle: Option<tokio::runtime::Handle>,
}

pub(crate) const SCRIPT_TICK_INTERVAL: Duration = Duration::from_millis(100);

const INVENTORY_NOTIFICATION_ARM_DELAY: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum InventoryNotificationState {
    #[default]
    Uninitialized,
    QuietUntil(Instant),
    Armed,
}

impl InventoryNotificationState {
    fn is_armed(self) -> bool {
        matches!(self, Self::Armed)
    }

    fn begin_quiet_period(&mut self, now: Instant) {
        *self = Self::QuietUntil(now + INVENTORY_NOTIFICATION_ARM_DELAY);
    }

    fn extend_quiet_period(&mut self, now: Instant) {
        if !self.is_armed() {
            *self = Self::QuietUntil(now + INVENTORY_NOTIFICATION_ARM_DELAY);
        }
    }

    fn sync(&mut self, now: Instant) {
        if matches!(self, Self::QuietUntil(arm_at) if now >= *arm_at) {
            *self = Self::Armed;
        }
    }
}

/// Frontend draft and the latest correlated core evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct SalvagingState {
    pub ust_guid: Guid,
    pub queued_items: Vec<Guid>,
    /// Latest request identity; survives queue edits through a page-wide counter.
    pub sequence: u32,
    /// Only reviewed evaluations can be submitted.
    pub phase: SalvagingPhase,
    /// Per-item assessment progress, retained until the item leaves this draft.
    pub assessments: HashMap<Guid, SalvageAssessment>,
}

/// Loading, review, and dispatch are mutually exclusive frontend states.
#[derive(Debug, Clone, PartialEq)]
pub enum SalvagingPhase {
    /// Waiting for the current draft's core preview.
    Loading,
    /// Latest accepted evaluation, including missing details or rejection.
    Reviewed(holtburger_core::client::salvage::SalvagePreviewEvaluation),
    /// Assessment finished without sufficient salvage evidence; manual assessment or requeuing can retry.
    AssessmentFailed { reason: String },
    /// Guarded submission is awaiting its dispatch receipt.
    Submitting,
}

/// Assessment responses and salvage readiness have separate lifetimes: a successful
/// appraisal can still omit evidence required by the salvage evaluator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SalvageAssessment {
    /// An assessment was requested and has not returned.
    Waiting,
    /// Appraisal returned successfully; core must evaluate the merged evidence.
    Received,
    /// Appraisal returned a concrete failure, shown if core still needs details.
    Failed { reason: String },
}

impl GameState {
    pub(super) fn mark_fellowship_invite_accepted(&mut self) {
        self.runtime.open_party_tab_on_next_fellowship_update = true;
    }

    pub(crate) fn player_entity_is_ready(&self) -> bool {
        self.data
            .player_guid
            .is_some_and(|guid| self.data.entities.contains_key(&guid))
    }

    pub fn new(guid: Guid, name: String, world_name: String) -> Self {
        Self::new_with_account(guid, name, String::new(), world_name)
    }

    pub fn new_with_account(
        guid: Guid,
        name: String,
        account_name: String,
        world_name: String,
    ) -> Self {
        Self {
            data: GameData::new_with_account(guid, name, account_name, world_name),
            dashboard: DashboardState::default(),
            view: ViewState::default(),
            script: GameScriptState::default(),
            runtime: GamePageRuntimeState::default(),
            render_state: GameRenderState::default(),
            chat: ChatState::new(None),
            chat_input: ChatInputState::default(),
        }
    }

    pub fn handle_view_event(&mut self, event: ClientViewEvent) -> UpdateResult {
        let inventory_before = self.data.inventory.clone();
        let mut result = domains::reduce_view_event(self, &event);
        if let Some(notification) =
            inventory_changed_notification(&inventory_before, &self.data.inventory)
        {
            result
                .actions
                .push(AppAction::Notification { notification });
        }
        self.drain_notifications(&mut result);
        result
    }

    pub fn handle_action(&mut self, action: AppAction) -> Option<UpdateResult> {
        let mut result = domains::reduce_action(self, action)?;
        self.drain_notifications(&mut result);
        Some(result)
    }

    pub fn handle_tick(&mut self, elapsed: f64) -> UpdateResult {
        let mut result = domains::reduce_tick(self, elapsed);
        self.sync_script_host_for_tick(elapsed, &mut result);
        self.drain_notifications(&mut result);
        result
    }

    fn drain_notifications(&mut self, result: &mut UpdateResult) {
        let mut pending_notifications = std::collections::VecDeque::new();
        let mut retained_actions = Vec::new();

        for action in result.actions.drain(..) {
            match action {
                AppAction::Notification { notification } => {
                    pending_notifications.push_back(notification)
                }
                other => retained_actions.push(other),
            }
        }

        while let Some(notification) = pending_notifications.pop_front() {
            let mut notification_result = domains::reduce_action(
                self,
                AppAction::Notification {
                    notification: notification.clone(),
                },
            )
            .unwrap_or_default();

            {
                let notification_redraw = notification_result.effective_redraw_priority();
                result.commands.extend(notification_result.commands);
                result.request_redraw(notification_redraw);

                let mut nested_notifications = Vec::new();
                for action in notification_result.actions.drain(..) {
                    match action {
                        AppAction::Notification { notification } => {
                            nested_notifications.push(notification)
                        }
                        other => retained_actions.push(other),
                    }
                }

                for action in nested_notifications.into_iter().rev() {
                    pending_notifications.push_front(action);
                }
            }
        }

        result.actions = retained_actions;
    }
}

fn inventory_changed_notification(
    before: &HashSet<Guid>,
    after: &HashSet<Guid>,
) -> Option<AppNotification> {
    if before == after {
        return None;
    }

    let mut removed: Vec<Guid> = before.difference(after).copied().collect();
    let mut added: Vec<Guid> = after.difference(before).copied().collect();
    removed.sort_unstable();
    added.sort_unstable();

    Some(AppNotification::InventoryChanged { removed, added })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_changed_notification_projects_added_and_removed_items() {
        let before = HashSet::from([Guid(0x5000_0001), Guid(0x5000_0003), Guid(0x5000_0002)]);
        let after = HashSet::from([Guid(0x5000_0002), Guid(0x5000_0004)]);

        assert!(matches!(
            inventory_changed_notification(&before, &after),
            Some(AppNotification::InventoryChanged {
                removed,
                added,
            }) if removed == vec![Guid(0x5000_0001), Guid(0x5000_0003)] && added == vec![Guid(0x5000_0004)]
        ));
    }
}

#[derive(Debug, Clone)]
pub struct ViewState {
    /// Which area of the screen currently has focus.
    pub focused_pane: FocusedPane,
    /// Previous focus, used for returning from modals.
    pub previous_focused_pane: FocusedPane,
    /// Current vertical scroll position of the context panel.
    pub context_scroll_offset: usize,
    /// What information should be displayed in the context panel.
    pub context_view: ContextView,
    /// Latest cold appraisal result retained only for the active context presentation.
    pub object_inspection: Option<holtburger_world::inspection::ObjectInspectionResult>,
    /// Current vendor state (inventory and multipliers) - note: pseudo-client state.
    pub vendor: Option<holtburger_world::vendor::VendorState>,
    /// State of current interaction like vendor transactions.
    pub active_interaction: Option<Interaction>,
    /// Current salvaging queue state when the player is in salvaging mode.
    pub salvaging: Option<SalvagingState>,
    /// Current core-projected confirmation request being surfaced by the game page.
    pub active_confirmation: Option<ActiveCharacterConfirmation>,
    /// Current local confirmation request for client-driven modals.
    pub local_confirmation: Option<LocalConfirmation>,
    /// Current core-projected busy operation for local action sequencing.
    pub active_busy_operation: Option<BusyOperationKind>,
}

#[derive(Clone, Default)]
struct GamePageRuntimeState {
    /// Monotonic correlation across retired salvage drafts.
    salvage_sequence: u32,
    /// At most one appraisal request or scheduled refresh for the visible Assess pane.
    inspection_refresh: Option<domains::object_interaction::InspectionRefresh>,
    last_trade_initiation: Option<(Instant, Guid)>,
    /// The preview granted permission to open a confirmation for the current shop.
    pending_component_fill: Option<std::sync::Arc<()>>,
    /// Identity of the last target lookup allowed to open an edit confirmation.
    component_edit_ticket: Option<std::sync::Arc<()>>,
    open_party_tab_on_next_fellowship_update: bool,
    inventory_notifications: InventoryNotificationState,
    logopolis: Option<LogopolisState>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct LayoutCache {
    pub(super) main_chunks: std::rc::Rc<Vec<ratatui::layout::Rect>>,
    pub(super) dynamic_chunk: ratatui::layout::Rect,
    pub(super) mode: LayoutMode,
}

#[derive(Debug, Clone, Default)]
pub(super) struct GameRenderState {
    context_buffer: Vec<Line<'static>>,
    pub(super) layout_cache: LayoutCache,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            focused_pane: FocusedPane::Dashboard,
            previous_focused_pane: FocusedPane::Dashboard,
            context_scroll_offset: 0,
            context_view: ContextView::Default,
            object_inspection: None,
            vendor: None,
            active_interaction: None,
            salvaging: None,
            active_confirmation: None,
            local_confirmation: None,
            active_busy_operation: None,
        }
    }
}

impl ViewState {
    pub fn new() -> Self {
        Self::default()
    }
}
