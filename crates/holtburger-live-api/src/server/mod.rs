//! Localhost-only `axum` server exposing REST, WebSocket, and auto-generated OpenAPI 3.1.

pub mod discovery;
pub mod ws;

use holtburger_core::client::inventory::component_targets::ComponentTargets;
use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aide::axum::ApiRouter;
use aide::axum::routing::{get_with, post_with};
use aide::openapi::{Info, OpenApi};
use anyhow::{Context, Result};
use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{
    FromRequest, FromRequestParts, Path as AxumPath, Query, Request, State, WebSocketUpgrade,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use holtburger_common::Guid;
use holtburger_core::ClientRuntimeHandle;
use schemars::JsonSchema;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::engine::{
    LiveApiConsumerGuard, LiveApiEngine, LiveApiEngineConfig, snapshot_discovery_metadata,
};
use crate::hooks::{
    ApiError, ApiErrorCode, ClientHudHook, ClientUiHook, HudBarsView, HudChatRulesView,
    HudMarkersView, HudScreenshotRequest, ScreenshotView, StaticReferenceCatalogs,
};
use crate::housing_views::HousingView;
use crate::server::discovery::{DiscoveryFile, DiscoveryRecord, default_instances_dir};
use crate::sheet_views::{CharacterSheetView, EnchantmentsView};
use crate::types::{
    ApiEventTopic, ApiInfo, ApiPreviewRequest, ApiPreviewResponse, CharacterOptionsView,
    CombatView, CommandRequest, CommandResponse, DeathLocationsView, EntityDetail, EntityFilter,
    EntitySummary, EquipmentView, EventsPage, HudStatusView, InventoryView, LIVE_API_VERSION,
    LifecyclePhase, SelectionView, SelfView, SkillDefinitionView, SocialView, SpellComponentView,
    SpellDefinitionView, SpellInclude, SpellListFilter, SpellbookView, TradeView, VendorView,
    WaypointView, WorldCellsView, WsClientFrame, WsServerFrame,
};
use tokio::sync::{broadcast, watch};

/// Transport-only configuration for attaching a localhost HTTP/WS/OpenAPI server to an existing
/// `LiveApiEngine`.
#[derive(Debug, Clone)]
pub struct LiveApiServerBindConfig {
    /// Localhost TCP port (`0` selects an OS-assigned ephemeral port).
    pub port: u16,
    /// Optional explicit directory for PID discovery JSON files (defaults to platform state dir).
    pub discovery_dir: Option<PathBuf>,
    /// Disable writing a discovery file (useful for ephemeral unit tests).
    pub write_discovery: bool,
}

/// Configuration for launching a localhost Live API server alongside a new `LiveApiEngine`.
pub struct LiveApiServerConfig {
    pub client_kind: &'static str,
    /// Localhost TCP port (`0` selects an OS-assigned ephemeral port).
    pub port: u16,
    pub catalogs: Option<StaticReferenceCatalogs>,
    pub ui: Option<Arc<dyn ClientUiHook>>,
    pub hud: Option<Arc<dyn ClientHudHook>>,
    /// Optional explicit directory for PID discovery JSON files (defaults to platform state dir).
    pub discovery_dir: Option<PathBuf>,
    /// Disable writing a discovery file (useful for ephemeral unit tests).
    pub write_discovery: bool,
}

/// Running localhost Live API server handle; dropping cleanly stops HTTP/WS traffic and deletes discovery.
pub struct LiveApiServerHandle {
    addr: SocketAddr,
    engine: LiveApiEngine,
    _consumer_guard: LiveApiConsumerGuard,
    discovery: Option<DiscoveryFile>,
    shutdown_tx: watch::Sender<bool>,
    discovery_task: Option<tokio::task::JoinHandle<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for LiveApiServerHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.discovery_task.take() {
            task.abort();
        }
        if let Some(discovery) = self.discovery.take() {
            discovery.remove();
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl LiveApiServerHandle {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn ws_url(&self) -> String {
        format!("ws://{}/v1/ws", self.addr)
    }

    pub fn engine(&self) -> &LiveApiEngine {
        &self.engine
    }

    pub fn discovery_path(&self) -> Option<&Path> {
        self.discovery.as_ref().map(DiscoveryFile::path)
    }
}

pub(crate) async fn wait_for_shutdown(shutdown_rx: &mut watch::Receiver<bool>) {
    while !*shutdown_rx.borrow_and_update() {
        if shutdown_rx.changed().await.is_err() {
            break;
        }
    }
}

#[derive(Clone)]
struct ServerState {
    engine: LiveApiEngine,
    openapi: Arc<OpenApi>,
    shutdown_rx: watch::Receiver<bool>,
}

/// Attaches a localhost HTTP + WebSocket + OpenAPI 3.1 server strictly on `127.0.0.1` to an
/// already-mounted `LiveApiEngine`. Dropping the returned handle disconnects active WS clients,
/// stops accepting HTTP traffic, and removes the PID discovery file without stopping `engine`.
pub async fn attach_server(
    engine: LiveApiEngine,
    config: LiveApiServerBindConfig,
) -> Result<LiveApiServerHandle> {
    let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), config.port);
    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .with_context(|| format!("failed to bind Live API listener on {bind_addr}"))?;
    let addr = listener.local_addr()?;

    let discovery = if config.write_discovery {
        let dir = match config.discovery_dir {
            Some(dir) => dir,
            None => default_instances_dir()?,
        };
        let base_url = format!("http://{addr}");
        let record = DiscoveryRecord {
            schema_version: 1,
            api_version: Some(LIVE_API_VERSION.into()),
            schema_hash: Some(openapi_schema_hash().to_string()),
            pid: std::process::id(),
            client: engine.client_kind().into(),
            ws_url: format!("ws://{addr}/v1/ws"),
            open_api_url: format!("{base_url}/v1/openapi.json"),
            base_url,
            world: None,
            account: String::new(),
            character: None,
            lifecycle: LifecyclePhase::Connecting,
            started_at_ms: 0,
        };
        Some(DiscoveryFile::create(&dir, record)?)
    } else {
        None
    };

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let discovery_task = discovery.as_ref().map(|file| {
        let file = file.clone();
        let runtime_handle = engine.runtime_handle().clone();
        let mut rx = runtime_handle.subscribe();
        let mut stop_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            let push_snapshot = |file: &DiscoveryFile, meta| {
                let file = file.clone();
                let revision = file.next_revision();
                tokio::task::spawn_blocking(move || file.update_metadata(revision, meta));
            };
            // Hydrate initial discovery metadata asynchronously so callers like h3d can bind the
            // Live API server before spawning the ClientRuntime task without deadlocking.
            tokio::select! {
                () = wait_for_shutdown(&mut stop_rx) => return,
                result = runtime_handle.read(snapshot_discovery_metadata) => {
                    if let Ok(meta) = result {
                        push_snapshot(&file, meta);
                    }
                }
            }
            loop {
                tokio::select! {
                    () = wait_for_shutdown(&mut stop_rx) => break,
                    event = rx.recv() => match event {
                        Ok(event) => {
                            let metadata_edge = matches!(
                                event,
                                holtburger_core::ClientViewEvent::LifecycleChanged(_)
                                    | holtburger_core::ClientViewEvent::WorldNameUpdated(_)
                                    | holtburger_core::ClientViewEvent::PlayerEntered { .. }
                                    | holtburger_core::ClientViewEvent::LocalPlayerEstablished { .. }
                            );
                            if metadata_edge
                                && let Ok(meta) = runtime_handle.read(snapshot_discovery_metadata).await
                            {
                                push_snapshot(&file, meta);
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        })
    });

    let (router, api) = build_api_router_with_openapi();
    let state = ServerState {
        engine: engine.clone(),
        openapi: Arc::new(api),
        shutdown_rx: shutdown_rx.clone(),
    };
    let router = router
        .layer(middleware::from_fn_with_state(
            state.clone(),
            origin_and_host_guard,
        ))
        .with_state(state);

    let mut serve_shutdown_rx = shutdown_rx;
    let task = tokio::spawn(async move {
        let serve = axum::serve(listener, router).with_graceful_shutdown(async move {
            wait_for_shutdown(&mut serve_shutdown_rx).await;
        });
        if let Err(error) = serve.await {
            log::error!("live API server exited with error: {error}");
        }
    });

    let consumer_guard = engine.acquire_automation_consumer();
    Ok(LiveApiServerHandle {
        addr,
        engine,
        _consumer_guard: consumer_guard,
        discovery,
        shutdown_tx,
        discovery_task,
        task: Some(task),
    })
}

/// Starts a new `LiveApiEngine` and binds the localhost HTTP + WebSocket + OpenAPI 3.1 server on
/// `127.0.0.1`.
pub async fn start_server(
    handle: ClientRuntimeHandle,
    config: LiveApiServerConfig,
) -> Result<LiveApiServerHandle> {
    let engine = LiveApiEngine::start(
        handle,
        LiveApiEngineConfig {
            client_kind: config.client_kind,
            catalogs: config.catalogs,
            ui: config.ui,
            hud: config.hud,
        },
    );
    attach_server(
        engine,
        LiveApiServerBindConfig {
            port: config.port,
            discovery_dir: config.discovery_dir,
            write_discovery: config.write_discovery,
        },
    )
    .await
}

/// Builds the authoritative OpenAPI 3.1 contract for the Live API without starting a server.
pub fn build_openapi() -> OpenApi {
    let (_, api) = build_api_router_with_openapi();
    api
}

/// Renders the authoritative OpenAPI 3.1 contract as deterministic pretty-printed JSON.
///
/// Object keys are explicitly sorted so output stays identical whether or not another workspace
/// crate enables `serde_json/preserve_order` during Cargo feature unification.
pub fn render_openapi_json() -> String {
    let api = build_openapi();
    let value = canonicalize_json_value(
        serde_json::to_value(&api).expect("OpenAPI spec serializes to JSON value"),
    );
    let mut json =
        serde_json::to_string_pretty(&value).expect("OpenAPI JSON value serializes to string");
    json.push('\n');
    json
}

/// Deterministic 64-bit FNV-1a hash formatted as 16 lowercase hex characters.
fn fnv1a_64_hex(bytes: &[u8]) -> String {
    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = FNV_OFFSET_BASIS;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    format!("{hash:016x}")
}

/// Returns the cached 16-hex-char fingerprint of the canonicalized OpenAPI 3.1 contract.
///
/// Computed once per process from [`render_openapi_json`]; identical across runs and platforms
/// for the same compiled contract.
pub fn openapi_schema_hash() -> &'static str {
    static SCHEMA_HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SCHEMA_HASH
        .get_or_init(|| fnv1a_64_hex(render_openapi_json().as_bytes()))
        .as_str()
}

fn canonicalize_json_value(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let sorted: std::collections::BTreeMap<String, serde_json::Value> = map
                .into_iter()
                .map(|(k, v)| {
                    let v = canonicalize_json_value(v);
                    let v = match (k.as_str(), v) {
                        // `aide` / `schemars` populate `parameters` and `required` by iterating
                        // `serde_json::Map`, whose order flips under `serde_json/preserve_order`.
                        ("parameters", serde_json::Value::Array(mut items)) => {
                            fn param_key(v: &serde_json::Value) -> (&str, &str) {
                                (
                                    v.get("in").and_then(|s| s.as_str()).unwrap_or(""),
                                    v.get("name").and_then(|s| s.as_str()).unwrap_or(""),
                                )
                            }
                            items.sort_by(|a, b| param_key(a).cmp(&param_key(b)));
                            serde_json::Value::Array(items)
                        }
                        ("required", serde_json::Value::Array(mut items))
                            if items.iter().all(|v| v.is_string()) =>
                        {
                            items.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
                            serde_json::Value::Array(items)
                        }
                        (_, other) => other,
                    };
                    (k, v)
                })
                .collect();
            serde_json::Value::Object(sorted.into_iter().collect())
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(canonicalize_json_value).collect())
        }
        other => other,
    }
}

fn build_api_router_with_openapi() -> (axum::Router<ServerState>, OpenApi) {
    let mut api = OpenApi {
        info: Info {
            title: "Holtburger Live API".into(),
            version: LIVE_API_VERSION.into(),
            description: Some(
                "Localhost automation and inspection API for Holtburger clients (h3d and TUI). \
                 All mutating actions use `POST /v1/command` with a tagged `ApiCommand` union; \
                 WebSocket clients connect to `/v1/ws` using the same schemas."
                    .into(),
            ),
            ..Info::default()
        },
        ..OpenApi::default()
    };
    let router = build_api_router().finish_api(&mut api);
    (router, api)
}

fn build_api_router() -> ApiRouter<ServerState> {
    ApiRouter::new()
        .route("/", axum::routing::get(get_agent_guide))
        .api_route(
            "/v1/info",
            get_with(get_info, |op| {
                op.summary("Get client capabilities and session metadata")
                    .description("Returns API version, client kind, mounted capabilities, lifecycle state, character identity, pause state, and latest event sequence.")
            }),
        )
        .route("/v1/openapi.json", axum::routing::get(get_openapi))
        .api_route(
            "/v1/schemas",
            get_with(get_schema_names, |op| {
                op.summary("List OpenAPI component schema names")
                    .description("Returns the sorted list of schema names available under `GET /v1/schema/{name}`.")
            }),
        )
        .api_route(
            "/v1/schema/{name}",
            get_with(get_schema_by_name, |op| {
                op.summary("Get one OpenAPI component schema by name")
                    .description("Returns the single JSON Schema definition from `components.schemas[name]` (case-insensitive fallback) without downloading the full OpenAPI document.")
            }),
        )
        .api_route(
            "/v1/events",
            get_with(get_events, |op| {
                op.summary("Poll or long-poll semantic events")
                    .description("Returns ordered events with `seq > since`, optionally filtered by comma-separated `topics` and long-polled up to `waitMs` (max 30000ms).")
            }),
        )
        .api_route(
            "/v1/characters",
            get_with(get_characters, |op| {
                op.summary("List selectable characters")
                    .description("Returns characters available during character selection; empty once in-world.")
            }),
        )
        .api_route(
            "/v1/self",
            get_with(get_self, |op| {
                op.summary("Get local player vitals, pose, and status")
                    .description("Returns current local player GUID, name, world position, outdoor map coordinates (when outdoors), heading, health/stamina/mana, pyreals, burden, combat mode, busy operation, confirmation, and navigation status.")
            }),
        )
        .api_route(
            "/v1/self/sheet",
            get_with(get_self_sheet, |op| {
                op.summary("Get full character sheet")
                    .description("Returns level, XP, attributes, vitals breakdown, skills, armor, resistances, vitae, and titles.")
            }),
        )
        .api_route(
            "/v1/self/enchantments",
            get_with(get_self_enchantments, |op| {
                op.summary("Get active enchantments")
                    .description("Returns active buffs, debuffs, and enchantment layers on the local player.")
            }),
        )
        .api_route(
            "/v1/self/spells",
            get_with(get_self_spells, |op| {
                op.summary("Get known spells and cast target")
                    .description("Returns known spell IDs and the active spell cast target GUID.")
            }),
        )
        .api_route(
            "/v1/self/recalls",
            get_with(get_self_recalls, |op| {
                op.summary("List available recall destinations")
            }),
        )
        .api_route(
            "/v1/self/options",
            get_with(get_self_options, |op| {
                op.summary("Get server-stored character options")
                    .description("Returns all server-stored CharacterOption flags (e.g. IgnoreFellowshipRequests, AutoRepeatAttacks).")
            }),
        )
        .api_route(
            "/v1/self/component-targets",
            get_with(get_component_targets, |op| op.summary("Get saved component restock targets")),
        )
        .api_route(
            "/v1/self/death-locations",
            get_with(get_self_death_locations, |op| {
                op.summary("Get recorded death locations")
                    .description("Returns the last outdoor death location and recent death locations.")
            }),
        )
        .api_route(
            "/v1/entities",
            get_with(get_entities, |op| {
                op.summary("List nearby world entities")
                    .description("Returns world entities sorted by ascending `distanceToSelf`, with optional `maxDistance`, `category`, `name`, `wcid`, `container`, and `limit` filters.")
            }),
        )
        .api_route(
            "/v1/entities/{guid}",
            get_with(get_entity_detail, |op| {
                op.summary("Get detailed entity state")
                    .description("Returns summary, facts, combat/armor/weapon profiles, spellbook, and (when `properties=true`) full named WorldObject properties for decimal entity `guid`.")
            }),
        )
        .api_route(
            "/v1/inventory",
            get_with(get_inventory, |op| {
                op.summary("Get inventory containers and currency")
                    .description("Returns pyreals, burden, carried containers with item GUIDs, open world container, and projectile supply.")
            }),
        )
        .api_route(
            "/v1/equipment",
            get_with(get_equipment, |op| {
                op.summary("Get equipped items")
                    .description("Returns items currently equipped on the local player with their raw equip masks and decoded slot names.")
            }),
        )
        .api_route(
            "/v1/combat",
            get_with(get_combat, |op| {
                op.summary("Get combat stance and engagement state")
            }),
        )
        .api_route(
            "/v1/trade",
            get_with(get_trade, |op| {
                op.summary("Get active player-to-player trade state")
            }),
        )
        .api_route(
            "/v1/vendor",
            get_with(get_vendor, |op| {
                op.summary("Get currently open vendor inventory and rates")
            }),
        )
        .api_route(
            "/v1/housing",
            get_with(get_housing, |op| {
                op.summary("Get player housing state, crystal profile, guest access, and search results")
            }),
        )
        .api_route(
            "/v1/social",
            get_with(get_social, |op| {
                op.summary("Get fellowship, allegiance, friends, squelch, and contracts")
            }),
        )
        .api_route(
            "/v1/selection",
            get_with(get_selection, |op| {
                op.summary("Get currently selected entity GUID")
            }),
        )
        .api_route(
            "/v1/hud/waypoint",
            get_with(get_waypoint, |op| {
                op.summary("Get active outdoor navigation waypoint (h3d only)")
                    .description("Returns the active outdoor navigation waypoint shown on h3d's compass, minimap, and world map, or `null` when unset.")
            }),
        )
        .api_route(
            "/v1/hud/markers",
            get_with(get_hud_markers, |op| {
                op.summary("Get active 3D HUD markers (h3d only)")
                    .description("Returns all active non-expired 3D HUD markers mirrored by h3d (with ID, namespace, configured and remaining TTL, projected portal scope keys, and authoritative residency status) plus the maximum marker capacity.")
            }),
        )
        .api_route(
            "/v1/hud/status",
            get_with(get_hud_status, |op| {
                op.summary("Get active persistent API status HUD panel (h3d only)")
                    .description("Returns the active persistent text-only status panel displayed in h3d's HUD, or `null` when cleared/inactive.")
            }),
        )
        .api_route(
            "/v1/hud/bars",
            get_with(get_hud_bars, |op| {
                op.summary("Get configured action bars and spell bar (h3d only)")
                    .description("Returns a read-only snapshot of the active character's configured h3d action bars (item shortcuts, named equipment loadouts, chat macros) and spell bar tabs.")
            }),
        )
        .api_route(
            "/v1/hud/chat-rules",
            get_with(get_hud_chat_rules, |op| {
                op.summary("Get active declarative chat-filter rules (h3d only)")
                    .description("Returns all active non-expired declarative chat-filter rules mirrored by h3d (with ID, namespace, channels, matcher, action, and remaining TTL) plus the maximum rule capacity.")
            }),
        )
        .api_route(
            "/v1/world/cells",
            get_with(get_world_cells, |op| {
                op.summary("Get resident indoor cell-portal topology")
                    .description("Returns the indoor EnvCell connectivity graph (origins, visibility lists, and landblock-space doorway portal polygons/centers) for the player's current landblock or an optional decimal `landblock` ID.")
            }),
        )
        .api_route(
            "/v1/screenshot",
            get_with(get_screenshot, |op| {
                op.summary("Capture a HUD-free 3D viewport screenshot and camera projection (h3d only)")
                    .description("Captures the next WebGL2 3D world frame without 2D HUD overlays and returns `ScreenshotView` JSON containing base64-encoded `image/jpeg` bytes plus frame-atomic AC-space pinhole camera projection (`camera`, or `null` on non-world screens). Optional `maxWidth` and `quality` query parameters.")
            }),
        )
        .api_route(
            "/v1/content/spells",
            get_with(get_content_spells, |op| {
                op.summary("Search static spell catalog")
                    .description("Filter definitions by name, school, known spells, or comma-separated spell IDs. Request `include=effectiveComponents` for the active character's foci-aware formula and resolved item template IDs.")
            }),
        )
        .api_route(
            "/v1/content/spells/{id}",
            get_with(get_content_spell, |op| {
                op.summary("Get a spell definition by ID")
                    .description("Request `include=effectiveComponents` for the active character's resolved ingredients.")
            }),
        )
        .api_route(
            "/v1/content/spell-components",
            get_with(get_content_spell_components, |op| {
                op.summary("List or search the spell component catalog")
                    .description("Maps formula component IDs to names, categories, and item template IDs (WCIDs) for restocking.")
            }),
        )
        .api_route(
            "/v1/content/skills",
            get_with(get_content_skills, |op| {
                op.summary("List static skill definitions")
            }),
        )
        .api_route(
            "/v1/preview",
            post_with(post_preview, |op| {
                op.summary("Evaluate a read-only world preview")
                    .description("Synchronously evaluates item-use eligibility, salvage outcome, vendor trade totals, spell inspection + readiness, outdoor coordinate conversion, static raycasts, or sphere sweeps without mutating world state.")
            }),
        )
        .api_route(
            "/v1/command",
            post_with(post_command, |op| {
                op.summary("Execute a live automation or UI/HUD command")
                    .description("Submits an `ApiCommand` wrapped in `{\"command\": {\"kind\": \"...\", ...}}` with an optional `wait` policy (`accepted` or `settled`). All errors return structured JSON `{\"code\", \"message\"}`.")
            }),
        )
        .api_route(
            "/v1/ws",
            get_with(get_ws, |op| {
                op.summary("Multiplexed WebSocket session for commands, queries, previews, and live event streams")
                    .description("Upgrades to a JSON-frame WebSocket speaking `WsClientFrame` (client -> server) and `WsServerFrame` (server -> client) from `components.schemas`.")
                    .with(|op| {
                        aide::generate::in_context(|ctx| {
                            ctx.schema.subschema_for::<WsClientFrame>();
                            ctx.schema.subschema_for::<WsServerFrame>();
                        });
                        op
                    })
            }),
        )
}

async fn origin_and_host_guard(
    State(state): State<ServerState>,
    req: Request,
    next: Next,
) -> Response {
    if *state.shutdown_rx.borrow() {
        return api_error_response(ApiError::new(
            ApiErrorCode::RuntimeUnavailable,
            "Live API server is shutting down",
        ));
    }

    // Anti-CSWSH: browser tabs always send Origin on cross-origin HTTP/WS requests.
    if req.headers().contains_key(header::ORIGIN) {
        return api_error_response(ApiError::new(
            ApiErrorCode::ForbiddenOrigin,
            "browser Origin headers are rejected by the localhost Live API",
        ));
    }

    // Anti-DNS-rebinding: reject any Host header other than loopback/localhost.
    if !has_loopback_host(req.headers()) {
        return api_error_response(ApiError::new(
            ApiErrorCode::ForbiddenHost,
            "Host header must target 127.0.0.1, localhost, or [::1]",
        ));
    }

    next.run(req).await
}

fn has_loopback_host(headers: &HeaderMap) -> bool {
    let Some(raw_host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let host = raw_host.trim();
    if let Some(rest) = host.strip_prefix("[::1]") {
        return rest.is_empty()
            || rest
                .strip_prefix(':')
                .is_some_and(|port| port.parse::<u16>().is_ok());
    }
    let (hostname, port) = match host.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host, None),
    };
    if let Some(p) = port
        && p.parse::<u16>().is_err()
    {
        return false;
    }
    hostname.eq_ignore_ascii_case("localhost") || hostname == "127.0.0.1"
}

struct ApiJsonError(ApiError);

impl From<ApiError> for ApiJsonError {
    fn from(error: ApiError) -> Self {
        Self(error)
    }
}

impl IntoResponse for ApiJsonError {
    fn into_response(self) -> Response {
        api_error_response(self.0)
    }
}

impl aide::OperationOutput for ApiJsonError {
    type Inner = ApiError;
}

/// JSON request body extractor that formats deserialization rejections as structured `ApiError` JSON.
struct ApiJson<T>(T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiJsonError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(ApiJsonError(ApiError::invalid(format_json_rejection(
                &rejection,
            )))),
        }
    }
}

fn format_json_rejection(rejection: &JsonRejection) -> String {
    rejection.body_text()
}

impl<T: JsonSchema> aide::OperationInput for ApiJson<T> {
    fn operation_input(
        ctx: &mut aide::generate::GenContext,
        operation: &mut aide::openapi::Operation,
    ) {
        Json::<T>::operation_input(ctx, operation);
    }
}

/// Query string extractor that formats deserialization rejections (including unknown parameters)
/// as structured `ApiError` JSON.
struct ApiQueryExtractor<T>(T);

impl<S, T> FromRequestParts<S> for ApiQueryExtractor<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiJsonError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Query::<T>::from_request_parts(parts, state).await {
            Ok(Query(value)) => Ok(Self(value)),
            Err(rejection) => Err(ApiJsonError(ApiError::invalid(format_query_rejection(
                &rejection,
            )))),
        }
    }
}

fn format_query_rejection(rejection: &QueryRejection) -> String {
    rejection.body_text()
}

impl<T: JsonSchema> aide::OperationInput for ApiQueryExtractor<T> {
    fn operation_input(
        ctx: &mut aide::generate::GenContext,
        operation: &mut aide::openapi::Operation,
    ) {
        Query::<T>::operation_input(ctx, operation);
    }
}

fn api_error_response(error: ApiError) -> Response {
    let status = match error.code {
        ApiErrorCode::ForbiddenOrigin | ApiErrorCode::ForbiddenHost => StatusCode::FORBIDDEN,
        ApiErrorCode::NotFound => StatusCode::NOT_FOUND,
        ApiErrorCode::AutomationPaused
        | ApiErrorCode::Busy
        | ApiErrorCode::NotInWorld
        | ApiErrorCode::InvalidLifecycleState => StatusCode::CONFLICT,
        ApiErrorCode::UnsupportedCapability => StatusCode::NOT_IMPLEMENTED,
        ApiErrorCode::InvalidRequest => StatusCode::BAD_REQUEST,
        ApiErrorCode::Timeout => StatusCode::GATEWAY_TIMEOUT,
        ApiErrorCode::RuntimeUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        ApiErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(error)).into_response()
}

type HttpResult<T> = Result<Json<T>, ApiJsonError>;

pub(crate) const AGENT_GUIDE_BODY: &str = include_str!("agent_guide.md");

async fn get_agent_guide(State(state): State<ServerState>) -> impl IntoResponse {
    let header = match state.engine.info().await {
        Ok(info) => {
            let capabilities = if info.capabilities.is_empty() {
                "none".to_string()
            } else {
                info.capabilities
                    .iter()
                    .map(|cap| format!("`{cap}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let mut identity = String::new();
            if let Some(world) = info.world_name.as_deref() {
                identity.push_str(&format!(" | **World**: `{world}`"));
            }
            if let Some(character) = info.character_name.as_deref() {
                identity.push_str(&format!(" | **Character**: `{character}`"));
            }
            let schema_hash = info
                .schema_hash
                .as_deref()
                .unwrap_or_else(|| openapi_schema_hash());
            format!(
                "# Holtburger Live API — Agent Guide\n\n\
                 - **API Version**: `{}` | **Schema Hash**: `{}`\n\
                 - **Client**: `{}` | **Lifecycle**: `{}` | **Paused**: `{}` | **Latest seq**: `{}`{}\n\
                 - **Capabilities**: {}\n\
                 - **Entrypoints**: `GET /v1/info` (live status), `GET /v1/openapi.json` (OpenAPI 3.1 contract), `WS /v1/ws` (multiplexed commands + events)\n\n",
                info.api_version,
                schema_hash,
                info.client,
                info.lifecycle,
                info.automation_paused,
                info.latest_event_seq,
                identity,
                capabilities,
            )
        }
        Err(_) => format!(
            "# Holtburger Live API — Agent Guide\n\n\
             - **API Version**: `{}` | **Schema Hash**: `{}`\n\
             - **Client**: `{}` (runtime currently unavailable)\n\
             - **Entrypoints**: `GET /v1/info`, `GET /v1/openapi.json`, `WS /v1/ws`\n\n",
            LIVE_API_VERSION,
            openapi_schema_hash(),
            state.engine.client_kind(),
        ),
    };

    (
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
        format!("{header}{AGENT_GUIDE_BODY}"),
    )
}

/// Returns the sorted list of component schema names defined in `api`.
pub fn list_openapi_schema_names(api: &OpenApi) -> Vec<String> {
    let mut names: Vec<String> = api
        .components
        .as_ref()
        .map(|components| components.schemas.keys().cloned().collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// Looks up one canonicalized component schema from `api` by exact name (with case-insensitive fallback).
pub fn lookup_openapi_schema(api: &OpenApi, name: &str) -> Option<(String, Value)> {
    let schemas = &api.components.as_ref()?.schemas;
    let (canonical_name, schema) = schemas.get_key_value(name).or_else(|| {
        schemas
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
    })?;
    let value = canonicalize_json_value(serde_json::to_value(schema).ok()?);
    Some((canonical_name.clone(), value))
}

fn if_none_match_matches(headers: &axum::http::HeaderMap, etag: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|raw| raw.split(','))
        .map(str::trim)
        .any(|candidate| {
            candidate == "*"
                || candidate == etag
                || candidate
                    .strip_prefix("W/")
                    .is_some_and(|weak| weak == etag)
        })
}

async fn get_openapi(headers: axum::http::HeaderMap, State(state): State<ServerState>) -> Response {
    let etag = format!("\"{}\"", openapi_schema_hash());
    if if_none_match_matches(&headers, &etag) {
        return (
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, etag),
                (header::CACHE_CONTROL, "no-cache".into()),
            ],
        )
            .into_response();
    }
    (
        StatusCode::OK,
        [
            (header::ETAG, etag),
            (header::CACHE_CONTROL, "no-cache".into()),
        ],
        Json((*state.openapi).clone()),
    )
        .into_response()
}

async fn get_schema_names(State(state): State<ServerState>) -> HttpResult<Vec<String>> {
    Ok(Json(list_openapi_schema_names(&state.openapi)))
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SchemaNamePath {
    /// OpenAPI component schema name (e.g. `ApiCommand`, `EntitySummary`, `CharacterSheetView`).
    name: String,
}

async fn get_schema_by_name(
    State(state): State<ServerState>,
    AxumPath(path): AxumPath<SchemaNamePath>,
) -> HttpResult<Value> {
    let (_, schema) = lookup_openapi_schema(&state.openapi, &path.name).ok_or_else(|| {
        ApiJsonError(ApiError::not_found(format!(
            "schema '{}' not found; see GET /v1/schemas for available schema names",
            path.name
        )))
    })?;
    Ok(Json(schema))
}

async fn get_ws(ws: WebSocketUpgrade, State(state): State<ServerState>) -> Response {
    let shutdown_rx = state.shutdown_rx.clone();
    ws.on_upgrade(move |socket| ws::handle_socket(socket, state.engine, shutdown_rx))
        .into_response()
}

async fn get_info(State(state): State<ServerState>) -> HttpResult<ApiInfo> {
    Ok(Json(state.engine.info().await?))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EventsQuery {
    /// Return events with `seq > since` (default `0`).
    #[serde(default)]
    since: u64,
    /// Optional comma-separated topic names (e.g. `chat,combat,selection,hud,entities_lifecycle`).
    /// Valid topics match `ApiEventTopic`.
    #[serde(default)]
    topics: Option<String>,
    /// Long-poll duration in milliseconds when no matching events are available yet (max `30000`).
    #[serde(default, alias = "wait_ms")]
    wait_ms: u32,
    /// Maximum number of events to return in one page (`1..=500`, default `100`).
    #[serde(default = "default_events_limit")]
    limit: usize,
}

fn default_events_limit() -> usize {
    crate::event_log::DEFAULT_EVENT_POLL_LIMIT
}

async fn get_events(
    State(state): State<ServerState>,
    ApiQueryExtractor(query): ApiQueryExtractor<EventsQuery>,
) -> HttpResult<EventsPage> {
    let parsed_topics: Option<HashSet<ApiEventTopic>> = match query.topics {
        Some(csv) if !csv.trim().is_empty() => {
            let mut set = HashSet::new();
            for part in csv.split(',') {
                let topic = ApiEventTopic::parse_name(part).ok_or_else(|| {
                    ApiJsonError(ApiError::invalid(format!(
                        "unknown event topic '{}'",
                        part.trim()
                    )))
                })?;
                set.insert(topic);
            }
            Some(set)
        }
        _ => None,
    };
    let mut shutdown_rx = state.shutdown_rx.clone();
    let page = tokio::select! {
        () = wait_for_shutdown(&mut shutdown_rx) => {
            return Err(ApiJsonError(ApiError::new(
                ApiErrorCode::RuntimeUnavailable,
                "Live API server is shutting down",
            )));
        }
        page = state.engine.poll_events(
            query.since,
            parsed_topics.as_ref(),
            query.limit,
            query.wait_ms,
        ) => page,
    };
    Ok(Json(page))
}

async fn get_characters(
    State(state): State<ServerState>,
) -> HttpResult<Vec<holtburger_core::ClientCharacterSummary>> {
    Ok(Json(state.engine.characters().await?))
}

async fn get_self(State(state): State<ServerState>) -> HttpResult<SelfView> {
    Ok(Json(state.engine.self_state().await?))
}

async fn get_self_sheet(
    State(state): State<ServerState>,
) -> HttpResult<Option<CharacterSheetView>> {
    Ok(Json(state.engine.character_sheet().await?))
}

async fn get_self_enchantments(
    State(state): State<ServerState>,
) -> HttpResult<Option<EnchantmentsView>> {
    Ok(Json(state.engine.enchantments().await?))
}

async fn get_self_spells(State(state): State<ServerState>) -> HttpResult<SpellbookView> {
    Ok(Json(state.engine.spellbook().await?))
}

async fn get_self_recalls(
    State(state): State<ServerState>,
) -> HttpResult<Vec<holtburger_core::client::recall::RecallDestination>> {
    Ok(Json(state.engine.recalls().await?))
}

async fn get_component_targets(State(state): State<ServerState>) -> HttpResult<ComponentTargets> {
    Ok(Json(state.engine.component_targets().await?))
}

async fn get_self_options(State(state): State<ServerState>) -> HttpResult<CharacterOptionsView> {
    Ok(Json(state.engine.character_options().await?))
}

async fn get_self_death_locations(
    State(state): State<ServerState>,
) -> HttpResult<DeathLocationsView> {
    Ok(Json(state.engine.death_locations().await?))
}

async fn get_entities(
    State(state): State<ServerState>,
    ApiQueryExtractor(filter): ApiQueryExtractor<EntityFilter>,
) -> HttpResult<Vec<EntitySummary>> {
    Ok(Json(state.engine.entities(filter).await?))
}

#[derive(Debug, Deserialize, JsonSchema)]
struct EntityGuidPath {
    /// Decimal entity GUID.
    guid: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EntityDetailQuery {
    /// When `true`, includes full named `WorldObject` property maps.
    #[serde(default)]
    properties: bool,
}

async fn get_entity_detail(
    State(state): State<ServerState>,
    AxumPath(path): AxumPath<EntityGuidPath>,
    ApiQueryExtractor(query): ApiQueryExtractor<EntityDetailQuery>,
) -> HttpResult<EntityDetail> {
    Ok(Json(
        state
            .engine
            .entity_detail(Guid(path.guid), query.properties)
            .await?,
    ))
}

async fn get_inventory(State(state): State<ServerState>) -> HttpResult<InventoryView> {
    Ok(Json(state.engine.inventory().await?))
}

async fn get_equipment(State(state): State<ServerState>) -> HttpResult<EquipmentView> {
    Ok(Json(state.engine.equipment().await?))
}

async fn get_combat(State(state): State<ServerState>) -> HttpResult<CombatView> {
    Ok(Json(state.engine.combat().await?))
}

async fn get_trade(State(state): State<ServerState>) -> HttpResult<TradeView> {
    Ok(Json(state.engine.trade().await?))
}

async fn get_vendor(State(state): State<ServerState>) -> HttpResult<Option<VendorView>> {
    Ok(Json(state.engine.vendor().await?))
}

async fn get_housing(State(state): State<ServerState>) -> HttpResult<HousingView> {
    Ok(Json(state.engine.housing().await?))
}

async fn get_social(State(state): State<ServerState>) -> HttpResult<SocialView> {
    Ok(Json(state.engine.social().await?))
}

async fn get_selection(State(state): State<ServerState>) -> HttpResult<SelectionView> {
    Ok(Json(state.engine.selection().await?))
}

async fn get_waypoint(State(state): State<ServerState>) -> HttpResult<WaypointView> {
    Ok(Json(state.engine.waypoint().await?))
}

async fn get_hud_markers(State(state): State<ServerState>) -> HttpResult<HudMarkersView> {
    Ok(Json(state.engine.hud_markers().await?))
}

async fn get_hud_status(State(state): State<ServerState>) -> HttpResult<HudStatusView> {
    Ok(Json(state.engine.hud_status().await?))
}

async fn get_hud_bars(State(state): State<ServerState>) -> HttpResult<HudBarsView> {
    Ok(Json(state.engine.hud_bars().await?))
}

async fn get_hud_chat_rules(State(state): State<ServerState>) -> HttpResult<HudChatRulesView> {
    Ok(Json(state.engine.hud_chat_rules().await?))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorldCellsQuery {
    /// Optional decimal landblock or EnvCell GUID; defaults to the player's current landblock.
    #[serde(default)]
    landblock: Option<u32>,
}

async fn get_world_cells(
    State(state): State<ServerState>,
    ApiQueryExtractor(query): ApiQueryExtractor<WorldCellsQuery>,
) -> HttpResult<WorldCellsView> {
    Ok(Json(
        state.engine.world_cells(query.landblock.map(Guid)).await?,
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScreenshotQuery {
    /// Maximum image width in pixels (`64..=2560`, default `960`; aspect ratio preserved).
    #[serde(default = "default_screenshot_max_width")]
    max_width: u32,
    /// JPEG quality in `[0.1, 1.0]` (default `0.8`).
    #[serde(default = "default_screenshot_quality")]
    quality: f32,
}

fn default_screenshot_max_width() -> u32 {
    960
}

fn default_screenshot_quality() -> f32 {
    0.8
}

async fn get_screenshot(
    State(state): State<ServerState>,
    ApiQueryExtractor(query): ApiQueryExtractor<ScreenshotQuery>,
) -> HttpResult<ScreenshotView> {
    let max_width = query.max_width.clamp(64, 2560);
    let quality = if query.quality.is_finite() {
        query.quality.clamp(0.1, 1.0)
    } else {
        0.8
    };
    let shot = state
        .engine
        .capture_screenshot(HudScreenshotRequest { max_width, quality })
        .await?;
    Ok(Json(shot))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SpellsQuery {
    /// Case-insensitive substring match on spell name.
    #[serde(default)]
    search: Option<String>,
    /// Case-insensitive substring match on magic school name.
    #[serde(default)]
    school: Option<String>,
    /// When `true`, returns only spells known by the local character.
    #[serde(default)]
    known: bool,
    /// Restrict results to spells for which the character currently carries all effective components.
    #[serde(default, rename = "hasComponents")]
    has_components: bool,
    /// Comma-separated decimal spell IDs.
    ids: Option<String>,
    /// Include the active character's effective ingredients.
    include: Option<SpellInclude>,
}

async fn get_content_spells(
    State(state): State<ServerState>,
    ApiQueryExtractor(query): ApiQueryExtractor<SpellsQuery>,
) -> HttpResult<Vec<SpellDefinitionView>> {
    let ids = query
        .ids
        .map(|ids| {
            if ids.trim().is_empty() {
                return Ok(Vec::new());
            }
            ids.split(',')
                .map(|id| {
                    id.trim().parse().map_err(|_| {
                        ApiError::invalid("ids must be comma-separated decimal spell IDs")
                    })
                })
                .collect::<Result<Vec<u32>, ApiError>>()
        })
        .transpose()?;
    Ok(Json(
        state
            .engine
            .content_spells(SpellListFilter {
                search: query.search,
                school: query.school,
                known: query.known,
                has_components: query.has_components,
                ids,
                include: query.include,
            })
            .await?,
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SpellIdPath {
    /// Decimal spell ID.
    id: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SpellQuery {
    /// Include the active character's effective ingredients.
    include: Option<SpellInclude>,
}

async fn get_content_spell(
    State(state): State<ServerState>,
    AxumPath(path): AxumPath<SpellIdPath>,
    ApiQueryExtractor(query): ApiQueryExtractor<SpellQuery>,
) -> HttpResult<SpellDefinitionView> {
    Ok(Json(
        state.engine.content_spell(path.id, query.include).await?,
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SpellComponentsQuery {
    /// Case-insensitive substring match on component name.
    search: Option<String>,
}

async fn get_content_spell_components(
    State(state): State<ServerState>,
    ApiQueryExtractor(query): ApiQueryExtractor<SpellComponentsQuery>,
) -> HttpResult<Vec<SpellComponentView>> {
    Ok(Json(
        state
            .engine
            .content_spell_components(query.search.as_deref())?,
    ))
}

async fn get_content_skills(
    State(state): State<ServerState>,
) -> HttpResult<Vec<SkillDefinitionView>> {
    Ok(Json(state.engine.content_skills()?))
}

async fn post_preview(
    State(state): State<ServerState>,
    ApiJson(request): ApiJson<ApiPreviewRequest>,
) -> HttpResult<ApiPreviewResponse> {
    Ok(Json(state.engine.preview(request).await?))
}

async fn post_command(
    State(state): State<ServerState>,
    ApiJson(request): ApiJson<CommandRequest>,
) -> HttpResult<CommandResponse> {
    Ok(Json(
        state.engine.execute(request.command, request.wait).await?,
    ))
}
