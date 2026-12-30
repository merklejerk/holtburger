//! Client-only host composition.

pub mod commands;
pub mod dispatch;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use anyhow::{Result, bail};
use holtburger_core::ClientCommand;
use holtburger_core::client::inventory_storage::{InventoryInsertion, InventoryPlacementPolicy};
use holtburger_live_api::engine::{LiveApiEngine, LiveApiEngineConfig};
use holtburger_live_api::hooks::StaticReferenceCatalogs;
use holtburger_live_api::server::{LiveApiServerBindConfig, LiveApiServerHandle, attach_server};
use holtburger_world::spell::SpellCatalog;

use crate::client_api::{
    ClientApiStateWire, H3dFrontendMirror, H3dHudHook, H3dScreenshotBroker, H3dUiHook,
    waypoint_from_scene_point,
};
use crate::client_host::run_client_task;
use crate::client_projection::{ClientHostEvent, client_exit_requested};
use crate::host_event_sink::ClientEventSink;
use crate::host_mode::ClientLaunchConfiguration;
use crate::shared_host_content::SharedHostContent;

pub use commands::{
    ClientAppearanceOption, ClientCameraIdentityRequest, ClientChatRequest,
    ClientEntitySelectionQueryRequest, ClientHostCommand, ClientMapPosition,
    ClientNavigationWaypointReport, ClientPreciseJumpAimRequest, ClientPreciseJumpCommitRequest,
    RequestedCombatMode,
};
pub use dispatch::dispatch_client;

pub(super) struct ClientHostState {
    pub(super) started: bool,
    pub(super) accepting: bool,
    handle: Option<holtburger_core::ClientRuntimeHandle>,
    /// Direct orbit/projection endpoint, independent of the world command queue.
    camera_input: Option<holtburger_core::ClientCameraInputHandle>,
    pub(super) task: Option<tokio::task::JoinHandle<()>>,
    shutdown_requested: Arc<std::sync::atomic::AtomicBool>,
    /// Optional localhost HTTP/WS server handle attached to `live_api_engine`.
    pub(super) live_api: Arc<std::sync::Mutex<Option<LiveApiServerHandle>>>,
    /// Default bind port used by `/api on` when no explicit port is provided (`0` = ephemeral).
    live_api_default_port: u16,
}

/// Reply returned by `SetClientLiveApiEventStream` describing the sidecar event stream state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveApiEventStreamState {
    pub enabled: bool,
    pub latest_event_seq: u64,
}

/// Active internal event-stream task paired with its `LiveApiEngine` consumer lease.
struct ActiveLiveApiEventStream {
    task: tokio::task::JoinHandle<()>,
    _consumer_guard: holtburger_live_api::LiveApiConsumerGuard,
}

impl Drop for ActiveLiveApiEventStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn retire_live_api_resources(
    event_stream: &std::sync::Mutex<Option<ActiveLiveApiEventStream>>,
    live_api: &std::sync::Mutex<Option<LiveApiServerHandle>>,
    live_api_engine: &std::sync::Mutex<Option<LiveApiEngine>>,
    frontend_mirror: &H3dFrontendMirror,
    screenshots: &H3dScreenshotBroker,
) {
    let stream = event_stream
        .lock()
        .expect("live_api_event_stream mutex poisoned")
        .take();
    let server = live_api.lock().expect("live_api mutex poisoned").take();
    let engine = live_api_engine
        .lock()
        .expect("live_api_engine mutex poisoned")
        .take();
    frontend_mirror.clear();
    screenshots.cancel_all();
    drop(stream);
    drop(server);
    drop(engine);
}

/// Client composition root. Its supervisor owns authority and forwarding for one launch.
pub struct ClientHostRuntime {
    /// Diagnostic ownership follows this one client authority attempt.
    pub(super) performance: crate::client_performance::ClientPerformance,
    /// Static-content discovery and reusable content service shared with Explorer.
    pub content: SharedHostContent,
    event_sink: Arc<dyn ClientEventSink>,
    /// Session-scoped frontend mirror accessed without contending on `state`.
    frontend_mirror: H3dFrontendMirror,
    /// Screenshot broker accessed without contending on `state`.
    screenshots: H3dScreenshotBroker,
    /// Always-mounted transport-free Live API engine shared across the localhost server and
    /// internal extensions (such as the Electron plugin host).
    live_api_engine: Arc<std::sync::Mutex<Option<LiveApiEngine>>>,
    /// Optional background task forwarding live `ApiEventEnvelope` frames over the sidecar pipe.
    live_api_event_stream: Arc<std::sync::Mutex<Option<ActiveLiveApiEventStream>>>,
    /// Serializes `set_api_enabled` across async listener bind/teardown and `ApiState` publication.
    api_lifecycle: tokio::sync::Mutex<()>,
    pub(super) state: tokio::sync::Mutex<ClientHostState>,
    /// Retained cancellation permit also covers disconnect before socket construction finishes.
    stop_startup: tokio::sync::Notify,
}

impl ClientHostRuntime {
    /// Composes the client shell without constructing any Explorer authority or scheduler.
    pub fn from_content(content: SharedHostContent, event_sink: Arc<dyn ClientEventSink>) -> Self {
        Self {
            performance: Default::default(),
            content,
            event_sink,
            frontend_mirror: H3dFrontendMirror::default(),
            screenshots: H3dScreenshotBroker::default(),
            live_api_engine: Arc::new(std::sync::Mutex::new(None)),
            live_api_event_stream: Arc::new(std::sync::Mutex::new(None)),
            api_lifecycle: tokio::sync::Mutex::new(()),
            stop_startup: tokio::sync::Notify::new(),
            state: tokio::sync::Mutex::new(ClientHostState {
                started: false,
                accepting: true,
                handle: None,
                camera_input: None,
                task: None,
                shutdown_requested: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                live_api: Arc::new(std::sync::Mutex::new(None)),
                live_api_default_port: 0,
            }),
        }
    }

    /// Connects and starts the one private client attempt. A second launch is rejected rather than
    /// replacing a potentially active task.
    pub async fn start(&self, startup: ClientLaunchConfiguration) -> Result<()> {
        let shutdown_requested = {
            let mut state = self.state.lock().await;
            if state.started {
                bail!("client startup has already been supplied");
            }
            if !state.accepting {
                bail!("client startup is unavailable after session retirement");
            }
            state.started = true;
            Arc::clone(&state.shutdown_requested)
        };

        let content = self.content.client_world_bootstrap().and_then(|bootstrap| {
            let spell_components = self.content.spell_components()?;
            Ok((bootstrap, spell_components))
        });
        let (bootstrap, spell_components) = match self.content.failures.required(content) {
            Ok(content) => content,
            Err(error) => {
                let _ = self.event_sink.publish_client_event(client_exit_requested(
                    holtburger_core::ClientExitCause::StartupFailure,
                    format!("{error:#}"),
                ));
                return Err(error);
            }
        };

        let physical_source = Arc::new(
            crate::reporting_content_source::ReportingContentSource::new(
                holtburger_core::ContentClientPhysicsSource::new(
                    Arc::clone(&self.content.service),
                    Arc::clone(&self.content.repository),
                ),
                self.content.failures.clone(),
            ),
        );
        let mut builder = holtburger_core::ClientRuntimeBuilder::new(startup.account.clone())
            .runtime_profile(self.performance.authority.clone())
            .inventory_placement(InventoryPlacementPolicy {
                automatic: InventoryInsertion::Prepend,
                split_after_source: true,
            })
            .server(startup.host.clone(), startup.port)
            .world_bootstrap(Arc::clone(&bootstrap))
            .barber_source(Arc::new(
                holtburger_core::client::barber::ContentClientBarberSource::new(Arc::clone(
                    &self.content.repository,
                )),
            ))
            .require_external_world_reveal()
            .physical_movement_source(physical_source.clone(), physical_source.clone())
            .dynamic_script_source(Arc::new(
                crate::reporting_content_source::ReportingContentSource::new(
                    holtburger_core::ContentClientDynamicScriptSource::new(Arc::clone(
                        &self.content.service,
                    )),
                    self.content.failures.clone(),
                ),
            ))
            .selection_envelope_source(Arc::new(
                crate::reporting_content_source::ReportingContentSource::new(
                    holtburger_core::ContentClientSelectionEnvelopeSource::new(Arc::clone(
                        &self.content.service,
                    )),
                    self.content.failures.clone(),
                ),
            ));
        if let Some(distance) = startup.melee_max_chase_distance {
            builder = builder.combat_tuning(holtburger_core::ClientCombatTuning::new(distance)?);
        }
        if let Some(appraisal) = startup.appraisal_tuning {
            builder = builder
                .appraisal_tuning(holtburger_core::ClientAppraisalTuning::try_from(appraisal)?);
        }
        let connection = tokio::select! {
            result = builder.connect() => result,
            () = self.stop_startup.notified() => {
                self.event_sink.publish_client_event(client_exit_requested(
                    holtburger_core::ClientExitCause::ExplicitDisconnect,
                    "Disconnected during startup.",
                ))?;
                bail!("Client startup was cancelled.");
            }
        };
        let mut client = match connection {
            Ok(client) => client,
            Err(error) => {
                let _ = self.event_sink.publish_client_event(client_exit_requested(
                    holtburger_core::ClientExitCause::StartupFailure,
                    format!("{error:#}"),
                ));
                return Err(error);
            }
        };

        // Subscribe before either startup command is queued so no status, snapshot, or login
        // transition can be lost between core construction and task publication.
        let handle = client.create_handle();
        let events = handle.subscribe();
        let camera_input = client.camera_input_handle();
        let catalogs = StaticReferenceCatalogs {
            spells: Arc::new(SpellCatalog::from(bootstrap.spell_table.as_ref().clone())),
            skills: Arc::clone(&bootstrap.skill_table),
            spell_components,
            terrain: Some(Arc::clone(&self.content.service)
                as Arc<dyn holtburger_content::StaticTerrainSource>),
        };
        let live_api_engine = LiveApiEngine::start(
            handle.clone(),
            LiveApiEngineConfig {
                client_kind: "h3d",
                catalogs: Some(catalogs),
                ui: Some(Arc::new(H3dUiHook::new(
                    self.frontend_mirror.clone(),
                    Arc::clone(&self.event_sink),
                ))),
                hud: Some(Arc::new(H3dHudHook::new(
                    self.frontend_mirror.clone(),
                    Arc::clone(&self.event_sink),
                    self.screenshots.clone(),
                ))),
            },
        );
        let live_api_default_port = startup.live_api.map_or(0, |cfg| cfg.port);
        let live_api_server = if let Some(api_cfg) = startup.live_api.filter(|cfg| cfg.enabled) {
            let server = match attach_server(
                live_api_engine.clone(),
                LiveApiServerBindConfig {
                    port: api_cfg.port,
                    discovery_dir: None,
                    write_discovery: true,
                },
            )
            .await
            {
                Ok(server) => server,
                Err(error) => {
                    drop(live_api_engine);
                    self.event_sink.publish_client_event(client_exit_requested(
                        holtburger_core::ClientExitCause::StartupFailure,
                        format!("{error:#}"),
                    ))?;
                    return Err(error);
                }
            };
            Some(server)
        } else {
            None
        };
        let initial_api_state = live_api_server.as_ref().map(|server| ClientApiStateWire {
            active: true,
            paused: handle.is_automation_paused(),
            endpoint: Some(server.base_url()),
        });
        {
            let mut state = self.state.lock().await;
            if !state.accepting {
                drop(live_api_server);
                drop(live_api_engine);
                self.event_sink.publish_client_event(client_exit_requested(
                    holtburger_core::ClientExitCause::ExplicitDisconnect,
                    "Disconnected during startup.",
                ))?;
                bail!("Client startup was cancelled.");
            }
            // Construct the authority future only after the last startup suspension point.
            // Holding it across the lock wait embeds the full client loop in startup state.
            let supervisor = run_client_task(
                client,
                events,
                handle.clone(),
                Arc::clone(&self.event_sink),
                shutdown_requested,
                self.performance.clone(),
                self.frontend_mirror.clone(),
            );
            state.live_api_default_port = live_api_default_port;
            *self
                .live_api_engine
                .lock()
                .expect("live_api_engine mutex poisoned") = Some(live_api_engine);
            if let Some(server) = live_api_server {
                *state.live_api.lock().expect("live_api mutex poisoned") = Some(server);
            }
            let cleanup_live_api = Arc::clone(&state.live_api);
            let cleanup_live_api_engine = Arc::clone(&self.live_api_engine);
            let cleanup_live_api_stream = Arc::clone(&self.live_api_event_stream);
            let cleanup_frontend_mirror = self.frontend_mirror.clone();
            let cleanup_screenshots = self.screenshots.clone();
            state.task = Some(tokio::spawn(async move {
                if let Err(error) = supervisor.await {
                    log::error!("client supervisor stopped: {error:#}");
                }
                // Retire the Live API listener, engine, internal event stream, discovery file,
                // mirrored HUD state, and pending screenshots even when the game session ends
                // naturally via server disconnect rather than explicit retire.
                retire_live_api_resources(
                    &cleanup_live_api_stream,
                    &cleanup_live_api,
                    &cleanup_live_api_engine,
                    &cleanup_frontend_mirror,
                    &cleanup_screenshots,
                );
            }));
            state.handle = Some(handle.clone());
            state.camera_input = Some(camera_input);
        }
        if let Some(api_state) = initial_api_state {
            let _ = self
                .event_sink
                .publish_client_event(ClientHostEvent::ApiState(api_state));
        }

        handle
            .send_user(ClientCommand::RequestCurrentApplicationState)
            .map_err(|_| anyhow::anyhow!("client task stopped before current-state request"))?;
        // Move, rather than clone, the password into the one login command. No host state retains
        // the credential after this send succeeds.
        handle
            .send_user(ClientCommand::Login(startup.password))
            .map_err(|_| anyhow::anyhow!("client task stopped before login request"))?;
        Ok(())
    }

    pub(super) async fn send_command(&self, command: ClientCommand) -> Result<()> {
        let state = self.state.lock().await;
        if !state.accepting {
            bail!("client host is shutting down");
        }
        let handle = state
            .handle
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("client has not been started"))?;
        handle
            .send_user(command)
            .map_err(|_| anyhow::anyhow!("client task is no longer accepting commands"))
    }

    /// Holds the runtime handle across a correlated command or read, without locking the host.
    pub(super) async fn running_handle(&self) -> Result<holtburger_core::ClientRuntimeHandle> {
        let state = self.state.lock().await;
        anyhow::ensure!(state.accepting, "client host is shutting down");
        state
            .handle
            .clone()
            .ok_or_else(|| anyhow::anyhow!("client has not been started"))
    }

    pub async fn request_current_state(&self) -> Result<()> {
        let api_state = {
            let state = self.state.lock().await;
            let live_api = state.live_api.lock().expect("live_api mutex poisoned");
            live_api.as_ref().map(|server| ClientApiStateWire {
                active: true,
                paused: state
                    .handle
                    .as_ref()
                    .is_some_and(holtburger_core::ClientRuntimeHandle::is_automation_paused),
                endpoint: Some(server.base_url()),
            })
        };
        if let Some(api_state) = api_state {
            let _ = self
                .event_sink
                .publish_client_event(ClientHostEvent::ApiState(api_state));
        }
        self.send_command(ClientCommand::RequestCurrentApplicationState)
            .await
    }

    /// Mirrors renderer target selection into `H3dFrontendMirror` and the Live API event log.
    pub fn report_selected_entity(&self, guid: Option<holtburger_common::Guid>) {
        if self.frontend_mirror.set_selection(guid)
            && let Some(engine) = self
                .live_api_engine
                .lock()
                .expect("live_api_engine mutex poisoned")
                .as_ref()
        {
            engine.notify_selection_changed(guid);
        }
    }

    /// Mirrors renderer outdoor navigation waypoint into `H3dFrontendMirror` and the Live API event log.
    pub fn report_navigation_waypoint(&self, waypoint: Option<ClientNavigationWaypointReport>) {
        let projected =
            waypoint.and_then(|wp| waypoint_from_scene_point(wp.scene_x, wp.scene_z, &wp.label));
        if self.frontend_mirror.set_waypoint(projected.clone())
            && let Some(engine) = self
                .live_api_engine
                .lock()
                .expect("live_api_engine mutex poisoned")
                .as_ref()
        {
            engine.notify_waypoint_changed(projected);
        }
    }

    /// Mirrors configured frontend action bars and spell bar into `H3dFrontendMirror`.
    pub fn report_hud_bars(&self, bars: holtburger_live_api::HudBarsView) {
        self.frontend_mirror.set_bars(bars);
    }

    /// Mirrors a user-initiated local overlay clear (`/api clear` or HUD pill) into `H3dFrontendMirror`.
    pub fn report_hud_markers_cleared(&self) {
        self.frontend_mirror.clear_markers(None);
    }

    /// Completes a pending Live API `GET /v1/screenshot` request from the renderer.
    pub fn submit_api_screenshot(
        &self,
        request_id: &str,
        content_type: Option<String>,
        base64_data: Option<String>,
        camera: Option<holtburger_live_api::ScreenshotCameraView>,
        error: Option<String>,
    ) {
        self.screenshots
            .resolve(request_id, content_type, base64_data, camera, error);
    }

    fn require_live_api_engine(&self) -> holtburger_live_api::ApiResult<LiveApiEngine> {
        self.live_api_engine
            .lock()
            .expect("live_api_engine mutex poisoned")
            .clone()
            .ok_or_else(|| {
                holtburger_live_api::ApiError::runtime(
                    "Live API engine is unavailable (client session is not active)",
                )
            })
    }

    /// Returns the always-mounted session `LiveApiEngine` (independent of the localhost HTTP/WS
    /// listener).
    pub(super) fn live_api_engine(
        &self,
    ) -> holtburger_live_api::ApiResult<holtburger_live_api::LiveApiEngine> {
        self.require_live_api_engine()
    }

    /// Polls semantic `LiveApiEngine` events since a cursor over the internal sidecar pipe.
    pub async fn poll_live_api_events(
        &self,
        since: u64,
        topics: Option<Vec<holtburger_live_api::ApiEventTopic>>,
        limit: Option<usize>,
    ) -> holtburger_live_api::ApiResult<holtburger_live_api::EventsPage> {
        let engine = self.require_live_api_engine()?;
        let topic_set = topics.map(|list| list.into_iter().collect());
        let capped_limit = limit
            .unwrap_or(holtburger_live_api::DEFAULT_EVENT_POLL_LIMIT)
            .clamp(1, holtburger_live_api::MAX_EVENT_POLL_LIMIT);
        Ok(engine
            .poll_events(since, topic_set.as_ref(), capped_limit, 0)
            .await)
    }

    /// Starts or stops live `ClientHostEvent::ApiEvent` forwarding over the sidecar pipe.
    pub fn set_live_api_event_stream(
        &self,
        enabled: bool,
    ) -> holtburger_live_api::ApiResult<LiveApiEventStreamState> {
        let engine = self.require_live_api_engine()?;
        let mut guard = self
            .live_api_event_stream
            .lock()
            .expect("live_api_event_stream mutex poisoned");
        let latest_event_seq = engine.event_log().latest_seq();
        if !enabled {
            let _ = guard.take();
            return Ok(LiveApiEventStreamState {
                enabled: false,
                latest_event_seq,
            });
        }
        let already_running = guard
            .as_ref()
            .is_some_and(|stream| !stream.task.is_finished());
        if !already_running {
            let mut rx = engine.event_log().subscribe_live();
            let sink = Arc::clone(&self.event_sink);
            let consumer_guard = engine.acquire_automation_consumer();
            let task = tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(envelope) => {
                            if sink
                                .publish_client_event(ClientHostEvent::ApiEvent(Box::new(envelope)))
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                            log::warn!("internal Live API event stream lagged by {skipped} events");
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
            *guard = Some(ActiveLiveApiEventStream {
                task,
                _consumer_guard: consumer_guard,
            });
        }
        Ok(LiveApiEventStreamState {
            enabled: true,
            latest_event_seq,
        })
    }

    /// Enables or disables the localhost Live API HTTP/WS server for the current session without
    /// altering persisted settings or stopping the always-mounted `LiveApiEngine`.
    pub async fn set_api_enabled(
        &self,
        enabled: bool,
        port: Option<u16>,
    ) -> Result<ClientApiStateWire> {
        if let Some(0) = port {
            bail!("Port must be an integer between 1 and 65535.");
        }
        let _api_lifecycle = self.api_lifecycle.lock().await;
        if enabled {
            let (engine, handle, default_port) = {
                let state = self.state.lock().await;
                if !state.accepting {
                    bail!("client host is shutting down");
                }
                let handle = state
                    .handle
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("client has not been started"))?;
                if let Some(existing) = state
                    .live_api
                    .lock()
                    .expect("live_api mutex poisoned")
                    .as_ref()
                {
                    if let Some(requested) = port
                        && requested != existing.addr().port()
                    {
                        bail!(
                            "Live API is already active ({}). Run /api off first to change ports.",
                            existing.base_url()
                        );
                    }
                    return Ok(ClientApiStateWire {
                        active: true,
                        paused: handle.is_automation_paused(),
                        endpoint: Some(existing.base_url()),
                    });
                }
                let engine = self
                    .live_api_engine
                    .lock()
                    .expect("live_api_engine mutex poisoned")
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("Live API engine is unavailable"))?;
                (engine, handle, state.live_api_default_port)
            };

            let server = attach_server(
                engine,
                LiveApiServerBindConfig {
                    port: port.unwrap_or(default_port),
                    discovery_dir: None,
                    write_discovery: true,
                },
            )
            .await?;

            let api_state = {
                let state = self.state.lock().await;
                if !state.accepting {
                    drop(server);
                    bail!("client host is shutting down");
                }
                let mut guard = state.live_api.lock().expect("live_api mutex poisoned");
                let endpoint = server.base_url();
                *guard = Some(server);
                ClientApiStateWire {
                    active: true,
                    paused: handle.is_automation_paused(),
                    endpoint: Some(endpoint),
                }
            };
            let _ = self
                .event_sink
                .publish_client_event(ClientHostEvent::ApiState(api_state.clone()));
            Ok(api_state)
        } else {
            let (live_api, api_state) = {
                let state = self.state.lock().await;
                if !state.accepting {
                    bail!("client host is shutting down");
                }
                let paused = state
                    .handle
                    .as_ref()
                    .is_some_and(holtburger_core::ClientRuntimeHandle::is_automation_paused);
                let live_api = state
                    .live_api
                    .lock()
                    .expect("live_api mutex poisoned")
                    .take();
                (
                    live_api,
                    ClientApiStateWire {
                        active: false,
                        paused,
                        endpoint: None,
                    },
                )
            };
            drop(live_api);
            let _ = self
                .event_sink
                .publish_client_event(ClientHostEvent::ApiState(api_state.clone()));
            Ok(api_state)
        }
    }

    /// Pauses or resumes Live API automation, immediately cancelling active automation actions.
    pub async fn set_automation_paused(&self, paused: bool) -> Result<()> {
        let (handle, api_state) = {
            let state = self.state.lock().await;
            if !state.accepting {
                bail!("client host is shutting down");
            }
            let handle = state
                .handle
                .clone()
                .ok_or_else(|| anyhow::anyhow!("client has not been started"))?;
            let api_state = state
                .live_api
                .lock()
                .expect("live_api mutex poisoned")
                .as_ref()
                .map(|server| ClientApiStateWire {
                    active: true,
                    paused,
                    endpoint: Some(server.base_url()),
                });
            (handle, api_state)
        };
        handle
            .set_automation_paused(paused)
            .map_err(|_| anyhow::anyhow!("client task is no longer accepting commands"))?;
        if let Some(api_state) = api_state {
            let _ = self
                .event_sink
                .publish_client_event(ClientHostEvent::ApiState(api_state));
        }
        Ok(())
    }

    /// Emits a local user message into the external Live API `automation` event stream.
    pub async fn send_api_message(&self, text: String) -> Result<()> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            bail!("message text must not be empty");
        }
        let engine = {
            let state = self.state.lock().await;
            if !state.accepting {
                bail!("client host is shutting down");
            }
            state
                .live_api
                .lock()
                .expect("live_api mutex poisoned")
                .as_ref()
                .map(|server| server.engine().clone())
                .ok_or_else(|| anyhow::anyhow!("Live API is not active"))?
        };
        engine.emit_user_message(trimmed.to_string());
        Ok(())
    }

    pub async fn select_character(&self, guid: holtburger_common::Guid) -> Result<()> {
        self.send_command(ClientCommand::SelectCharacter(guid))
            .await
    }

    pub async fn logout(&self) -> Result<()> {
        self.send_command(ClientCommand::Logout).await
    }

    pub async fn replace_drive(
        &self,
        request: crate::client_host::ClientDriveRequest,
    ) -> Result<()> {
        if let crate::client_host::ClientDriveRequest::RotateFacing { delta_radians } = &request {
            anyhow::ensure!(
                delta_radians.is_finite(),
                "Facing displacement must be finite."
            );
        }
        self.send_command(ClientCommand::DriveSelf(request.into_intent()))
            .await
    }

    pub async fn queue_character_motion_event(
        &self,
        request: crate::client_host::ClientCharacterMotionEventRequest,
    ) -> Result<()> {
        self.send_command(ClientCommand::ControlCharacter(request.into_event()?))
            .await
    }

    async fn camera_input(&self) -> Result<holtburger_core::ClientCameraInputHandle> {
        let state = self.state.lock().await;
        if !state.accepting {
            bail!("client host is shutting down");
        }
        state
            .camera_input
            .clone()
            .ok_or_else(|| anyhow::anyhow!("client has not been started"))
    }

    pub async fn start_camera(
        &self,
        request: holtburger_core::ClientCameraStartRequest,
    ) -> Result<()> {
        self.send_command(ClientCommand::StartClientCamera(request))
            .await
            .map(|_| ())
    }

    pub async fn set_camera_intent(
        &self,
        request: holtburger_core::ClientCameraIntentRequest,
    ) -> Result<()> {
        self.camera_input().await?.set_intent(request).map(|_| ())
    }

    pub async fn set_camera_clearance(
        &self,
        request: holtburger_core::ClientCameraClearanceRequest,
    ) -> Result<()> {
        self.camera_input()
            .await?
            .set_clearance(request)
            .map(|_| ())
    }

    pub async fn set_camera_mode(
        &self,
        request: holtburger_core::ClientCameraModeRequest,
    ) -> Result<()> {
        self.camera_input().await?.set_mode(request).map(|_| ())
    }

    pub async fn acknowledge_world_reveal(&self, world_generation: u64) -> Result<()> {
        self.send_command(ClientCommand::AcknowledgeClientWorldReveal { world_generation })
            .await
    }

    pub async fn set_precise_jump_aim(&self, request: ClientPreciseJumpAimRequest) -> Result<()> {
        self.send_command(ClientCommand::SetPreciseJumpAim(request.into_core()?))
            .await
    }

    pub async fn query_entity_selection_candidates(
        &self,
        request: ClientEntitySelectionQueryRequest,
    ) -> Result<()> {
        self.send_command(ClientCommand::QueryEntitySelectionCandidates(
            request.into_core()?,
        ))
        .await
    }

    pub async fn commit_precise_jump(&self, request: ClientPreciseJumpCommitRequest) -> Result<()> {
        self.send_command(ClientCommand::CommitPreciseJump(request.into_core()?))
            .await
    }

    pub async fn cancel_precise_jump(
        &self,
        request: holtburger_core::PreciseJumpCancelRequest,
    ) -> Result<()> {
        self.send_command(ClientCommand::CancelPreciseJump(request))
            .await
    }

    pub async fn stop_camera(&self, identity: holtburger_core::ClientCameraIdentity) -> Result<()> {
        self.send_command(ClientCommand::StopClientCamera(identity))
            .await
            .map(|_| ())
    }

    pub async fn disconnect(&self) -> Result<()> {
        self.retire(false).await
    }

    /// Enqueue one validated chat intent; this does not acknowledge server delivery.
    pub async fn send_chat(&self, request: ClientChatRequest) -> Result<()> {
        self.send_command(request.into_command()?).await
    }

    /// Application shutdown shares bounded authority retirement with explicit disconnect.
    pub async fn shutdown(&self) {
        if let Err(error) = self.retire(true).await {
            log::error!("client shutdown failed: {error:#}");
        }
    }

    async fn retire(&self, host_shutdown: bool) -> Result<()> {
        let (handle, task, live_api) = {
            let mut state = self.state.lock().await;
            state.accepting = false;
            state
                .shutdown_requested
                .store(host_shutdown, std::sync::atomic::Ordering::Release);
            state.camera_input = None;
            (
                state.handle.take(),
                state.task.take(),
                Arc::clone(&state.live_api),
            )
        };
        retire_live_api_resources(
            &self.live_api_event_stream,
            &live_api,
            &self.live_api_engine,
            &self.frontend_mirror,
            &self.screenshots,
        );
        self.stop_startup.notify_one();
        if let Some(handle) = handle {
            // A closed channel already means the authority finished; still join its forwarder.
            let _ = handle.send_user(ClientCommand::Disconnect);
        }
        if let Some(mut task) = task {
            match tokio::time::timeout(std::time::Duration::from_secs(2), &mut task).await {
                Ok(result) => result?,
                Err(_) => {
                    task.abort();
                    match task.await {
                        Err(error) if error.is_cancelled() => {}
                        result => result?,
                    }
                    self.event_sink.publish_client_event(client_exit_requested(
                        if host_shutdown {
                            holtburger_core::ClientExitCause::HostShutdown
                        } else {
                            holtburger_core::ClientExitCause::ExplicitDisconnect
                        },
                        "Disconnected; local session stopped after the shutdown deadline.",
                    ))?;
                }
            }
        }
        Ok(())
    }
}
