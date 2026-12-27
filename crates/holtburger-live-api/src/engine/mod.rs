//! Transport-free Live API engine shared by REST, WebSocket, TUI V8 scripting, and `holtburger-3d` plugins.

mod commands;
mod previews;
mod projections;
mod queries;
mod settlement;

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use holtburger_common::Guid;
use holtburger_common::position::WorldPosition;
#[cfg(feature = "server")]
use holtburger_common::properties::WorldObjectExt as _;
use holtburger_core::client::control::ClientReadContext;
use holtburger_core::{
    ClientRuntimeHandle, CommandRejection, JumpExtent, TargetedJumpTarget, solve_targeted_jump,
};
use serde_json::Value;
use tokio::sync::broadcast;

#[cfg(feature = "server")]
use crate::event_log::project_lifecycle;
use crate::event_log::{EventLog, ingest_client_view_event};
use crate::hooks::{
    ApiError, ApiErrorCode, ApiResult, ClientHudHook, ClientUiHook, HudStatusPanel,
    HudWaypointView, StaticReferenceCatalogs,
};
use crate::types::{
    ApiEvent, ApiEventEnvelope, ApiEventTopic, CommandOutcome, CommandResponse, EventsPage,
    LifecyclePhase,
};

pub(crate) use projections::format_combat_mode;

/// Live metadata snapshot pushed whenever lifecycle, world, or character changes (e.g., for discovery).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryMetadataSnapshot {
    pub lifecycle: LifecyclePhase,
    pub world: Option<String>,
    pub account: String,
    pub character: Option<String>,
}

pub(super) const SPELL_COMPONENTS_CAPABILITY: &str = "content.spell-components";
const MACRO_TERRAIN_CAPABILITY: &str = "content.macro-terrain";

/// Configuration for building a `LiveApiEngine`.
pub struct LiveApiEngineConfig {
    pub client_kind: &'static str,
    pub catalogs: Option<StaticReferenceCatalogs>,
    pub ui: Option<Arc<dyn ClientUiHook>>,
    pub hud: Option<Arc<dyn ClientHudHook>>,
}

/// Transport-neutral Live API core shared by REST, WebSocket, TUI V8 scripting, and `holtburger-3d` plugins.
#[derive(Clone)]
pub struct LiveApiEngine {
    inner: Arc<LiveApiEngineInner>,
}

/// RAII lease marking one active automation consumer (localhost HTTP/WS server, V8 script, or
/// running plugin stream) on a `LiveApiEngine`.
///
/// Server fellowship vital updates are enabled only while at least one consumer lease is alive.
pub struct LiveApiConsumerGuard {
    engine: LiveApiEngine,
}

impl Drop for LiveApiConsumerGuard {
    fn drop(&mut self) {
        let mut count = self
            .engine
            .inner
            .active_consumers
            .lock()
            .expect("live_api active_consumers mutex poisoned");
        *count = count.saturating_sub(1);
        if *count == 0 {
            self.engine
                .inner
                .handle
                .set_automation_fellowship_updates(false);
        }
    }
}

struct LiveApiEngineInner {
    client_kind: &'static str,
    started_at: std::time::Instant,
    handle: ClientRuntimeHandle,
    event_log: EventLog,
    catalogs: Option<StaticReferenceCatalogs>,
    ui: Option<Arc<dyn ClientUiHook>>,
    hud: Option<Arc<dyn ClientHudHook>>,
    next_request_seq: AtomicU32,
    active_consumers: Mutex<u32>,
    pump_task: tokio::task::JoinHandle<()>,
}

impl Drop for LiveApiEngineInner {
    fn drop(&mut self) {
        self.pump_task.abort();
        self.handle.set_automation_fellowship_updates(false);
    }
}

/// Snapshots current lifecycle/world/character metadata for PID discovery files.
#[cfg(feature = "server")]
pub(crate) fn snapshot_discovery_metadata(
    ctx: &ClientReadContext<'_>,
) -> DiscoveryMetadataSnapshot {
    DiscoveryMetadataSnapshot {
        lifecycle: project_lifecycle(&ctx.lifecycle()).phase(),
        world: ctx.world_name().map(str::to_string),
        account: ctx.account_name().to_string(),
        character: ctx.world().player_entity().map(|e| e.name().to_string()),
    }
}

impl LiveApiEngine {
    /// Creates a new `LiveApiEngine` and starts its background `ClientViewEvent` ingestion task.
    pub fn start(handle: ClientRuntimeHandle, config: LiveApiEngineConfig) -> Self {
        let event_log = EventLog::new();
        let mut rx = handle.subscribe();
        let pump_log = event_log.clone();

        let task = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => ingest_client_view_event(&pump_log, &event),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        Self {
            inner: Arc::new(LiveApiEngineInner {
                client_kind: config.client_kind,
                started_at: std::time::Instant::now(),
                handle,
                event_log,
                catalogs: config.catalogs,
                ui: config.ui,
                hud: config.hud,
                next_request_seq: AtomicU32::new(1),
                active_consumers: Mutex::new(0),
                pump_task: task,
            }),
        }
    }

    /// Acquires an active automation-consumer lease, enabling server fellowship vital streaming
    /// while at least one consumer (HTTP/WS server, V8 script, or running plugin stream) is active.
    pub fn acquire_automation_consumer(&self) -> LiveApiConsumerGuard {
        let mut count = self
            .inner
            .active_consumers
            .lock()
            .expect("live_api active_consumers mutex poisoned");
        if *count == 0 {
            self.inner.handle.set_automation_fellowship_updates(true);
        }
        *count += 1;
        drop(count);
        LiveApiConsumerGuard {
            engine: self.clone(),
        }
    }

    pub fn client_kind(&self) -> &'static str {
        self.inner.client_kind
    }

    pub fn runtime_handle(&self) -> &ClientRuntimeHandle {
        &self.inner.handle
    }

    pub fn event_log(&self) -> &EventLog {
        &self.inner.event_log
    }

    /// Emits a `selection` event into the semantic log when the frontend's selected entity changes.
    pub fn notify_selection_changed(&self, guid: Option<Guid>) {
        self.inner.event_log.push(
            ApiEventTopic::Selection,
            ApiEvent::SelectionChanged { guid },
        );
    }

    /// Emits a `hud` event into the semantic log when the frontend's outdoor navigation waypoint changes.
    pub fn notify_waypoint_changed(&self, waypoint: Option<HudWaypointView>) {
        self.inner
            .event_log
            .push(ApiEventTopic::Hud, ApiEvent::WaypointChanged { waypoint });
    }

    /// Emits a `hud` event into the semantic log when the persistent API status HUD panel changes.
    pub fn notify_status_changed(&self, status: Option<HudStatusPanel>) {
        self.inner
            .event_log
            .push(ApiEventTopic::Hud, ApiEvent::StatusChanged { status });
    }

    /// Emits a local `user-message` event on `automation` for `/api say` and `/bot`.
    pub fn emit_user_message(&self, text: String) -> ApiEventEnvelope {
        self.inner
            .event_log
            .push(ApiEventTopic::Automation, ApiEvent::UserMessage { text })
    }

    /// Computes capabilities directly from mounted hooks and catalogs (impossible to drift).
    pub fn capabilities(&self) -> Vec<String> {
        let mut caps = vec![
            "core.session".into(),
            "core.self".into(),
            "core.progression".into(),
            "core.world".into(),
            "core.books".into(),
            "core.inventory".into(),
            "core.combat".into(),
            "core.magic".into(),
            "core.crafting".into(),
            "core.trade".into(),
            "core.housing".into(),
            "core.social".into(),
            "core.movement".into(),
        ];
        if let Some(catalogs) = self.inner.catalogs.as_ref() {
            caps.push("content.spells".into());
            caps.push("content.skills".into());
            caps.push(SPELL_COMPONENTS_CAPABILITY.into());
            if catalogs.terrain.is_some() {
                caps.push(MACRO_TERRAIN_CAPABILITY.into());
            }
        }
        if self.inner.ui.is_some() {
            caps.push("ui.selection".into());
            caps.push("ui.print".into());
        }
        if self.inner.hud.is_some() {
            caps.push("h3d.hud".into());
        }
        caps
    }

    pub(super) fn next_seq(&self) -> u32 {
        self.inner.next_request_seq.fetch_add(1, Ordering::Relaxed)
    }

    pub async fn poll_events(
        &self,
        since: u64,
        topics: Option<&HashSet<ApiEventTopic>>,
        limit: usize,
        wait_ms: u32,
    ) -> EventsPage {
        self.inner
            .event_log
            .poll(since, topics, limit, wait_ms)
            .await
    }

    pub(super) async fn read_runtime<T: Send + 'static>(
        &self,
        f: impl FnOnce(&ClientReadContext<'_>) -> T + Send + 'static,
    ) -> ApiResult<T> {
        self.inner
            .handle
            .read(f)
            .await
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    pub(super) fn require_ui(&self, capability: &'static str) -> ApiResult<&Arc<dyn ClientUiHook>> {
        self.inner
            .ui
            .as_ref()
            .ok_or_else(|| ApiError::unsupported(capability))
    }

    pub(super) fn require_hud(&self) -> ApiResult<&Arc<dyn ClientHudHook>> {
        self.inner
            .hud
            .as_ref()
            .ok_or_else(|| ApiError::unsupported("h3d.hud"))
    }
}

pub(super) fn immediate_accepted(latest_event_seq: u64) -> CommandResponse {
    CommandResponse {
        accepted: true,
        correlation_id: None,
        settled: true,
        timed_out: false,
        outcome: None,
        latest_event_seq,
    }
}

pub(super) fn accepted_unsettled(
    correlation_id: Option<u64>,
    latest_event_seq: u64,
) -> CommandResponse {
    CommandResponse {
        accepted: true,
        correlation_id,
        settled: false,
        timed_out: false,
        outcome: None,
        latest_event_seq,
    }
}

pub(super) fn settled_response(
    correlation_id: Option<u64>,
    outcome: CommandOutcome,
    latest_event_seq: u64,
) -> CommandResponse {
    CommandResponse {
        accepted: true,
        correlation_id,
        settled: true,
        timed_out: false,
        outcome: Some(outcome),
        latest_event_seq,
    }
}

pub(super) fn timed_out_response(
    correlation_id: Option<u64>,
    latest_event_seq: u64,
) -> CommandResponse {
    CommandResponse {
        accepted: true,
        correlation_id,
        settled: false,
        timed_out: true,
        outcome: None,
        latest_event_seq,
    }
}

pub(super) fn validate_finite_range(value: f32, min: f32, max: f32, label: &str) -> ApiResult<f32> {
    if !value.is_finite() || !(min..=max).contains(&value) {
        return Err(ApiError::invalid(format!(
            "{label} must be finite and in [{min}, {max}]"
        )));
    }
    Ok(value)
}

pub(super) fn validate_finite_half_open_range(
    value: f32,
    min_exclusive: f32,
    max_inclusive: f32,
    label: &str,
) -> ApiResult<f32> {
    if !value.is_finite() || value <= min_exclusive || value > max_inclusive {
        return Err(ApiError::invalid(format!(
            "{label} must be finite and in ({min_exclusive}, {max_inclusive}]"
        )));
    }
    Ok(value)
}

pub(super) fn map_rejection(rejection: CommandRejection) -> ApiError {
    match rejection {
        CommandRejection::AutomationPaused => ApiError::new(
            ApiErrorCode::AutomationPaused,
            "automation is paused by the user",
        ),
        CommandRejection::NotInWorld => ApiError::new(
            ApiErrorCode::NotInWorld,
            "character is not currently in the world",
        ),
        CommandRejection::InvalidLifecycleState { expected } => ApiError::new(
            ApiErrorCode::InvalidLifecycleState,
            format!("invalid lifecycle state; expected {expected}"),
        ),
        CommandRejection::Busy { active } => ApiError::new(
            ApiErrorCode::Busy,
            format!("character is busy ({active:?})"),
        ),
        CommandRejection::Validation { message } => ApiError::invalid(message),
        CommandRejection::Failed { message } => ApiError::new(ApiErrorCode::Internal, message),
    }
}

pub(super) fn local_player_pose(world: &holtburger_world::WorldState) -> Option<WorldPosition> {
    world
        .local_player_runtime_pose()
        .or_else(|| world.player_entity().map(|e| e.position))
}

pub(super) async fn run_targeted_jump_solver(
    snapshot: holtburger_core::TargetedJumpSnapshot,
    target: TargetedJumpTarget,
    power: Option<JumpExtent>,
    include_trajectory: bool,
) -> ApiResult<holtburger_core::TargetedJumpSolution> {
    tokio::task::spawn_blocking(move || {
        let cancelled = AtomicBool::new(false);
        solve_targeted_jump(&snapshot, target, power, include_trajectory, &cancelled)
    })
    .await
    .map_err(|e| ApiError::runtime(format!("targeted jump solver panicked: {e}")))?
    .map_err(|e| ApiError::runtime(format!("targeted jump solver failed: {e}")))
}

pub(super) fn validate_optional_jump_power(power: Option<f32>) -> ApiResult<Option<JumpExtent>> {
    match power {
        Some(value) => JumpExtent::new(value).map(Some).map_err(|_| {
            ApiError::invalid("jump-to `power` must be finite and within [0.001, 1.0]")
        }),
        None => Ok(None),
    }
}

pub(super) fn spatial_anchor_and_cell(landblock_id: Guid) -> (Guid, Option<Guid>) {
    let anchor = Guid((landblock_id.0 & 0xffff_0000) | 0xffff);
    let cell = WorldPosition::is_indoor_cell_id(landblock_id).then_some(landblock_id);
    (anchor, cell)
}

pub(super) fn to_json<T: serde::Serialize>(value: T) -> ApiResult<Value> {
    serde_json::to_value(value).map_err(|e| ApiError::new(ApiErrorCode::Internal, e.to_string()))
}
