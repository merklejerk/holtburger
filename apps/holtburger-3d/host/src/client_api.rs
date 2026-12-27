//! `holtburger-3d` Live API frontend hooks (`h3d.selection`, `h3d.hud`) and wire projections.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine as _;
use holtburger_common::Guid;
use holtburger_common::position::{MAP_DEGREE_ORIGIN, METERS_PER_MAP_DEGREE, WorldPosition};
use holtburger_live_api::hooks::{
    ApiError, ApiErrorCode, ApiResult, ClientHudHook, ClientUiHook, HudAudioCue, HudBarsView,
    HudChatRuleSpec, HudChatRuleView, HudChatRulesUpsertRequest, HudChatRulesView,
    HudMarkerGeometry, HudMarkerSpec, HudMarkerView, HudMarkersUpsertRequest, HudMarkersView,
    HudPlayCueRequest, HudScreenshotRequest, HudStatusPanel, HudToastLevel, HudToastRequest,
    HudWaypointInput, HudWaypointView, MAX_API_CHAT_RULES, MAX_API_MARKERS,
    MAX_WAYPOINT_LABEL_CHARS, ScreenshotCameraView, ScreenshotView, UiPrintRequest, UiPrintStyle,
    normalize_marker_spec, resolve_waypoint_input, sanitize_single_line_label,
};
use serde::Serialize;
use tokio::sync::oneshot;

use crate::client_projection::ClientHostEvent;
use crate::host_event_sink::ClientEventSink;
use crate::placed_motion_presentation::world_position_to_scene_point;

/// Live API status summary forwarded to the h3d HUD pill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientApiStateWire {
    pub active: bool,
    pub paused: bool,
    pub endpoint: Option<String>,
}

/// Projected outdoor navigation waypoint forwarded to the renderer's waypoint owner.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientApiWaypointWire {
    pub scene_x: f32,
    pub scene_z: f32,
    pub coords: String,
    pub label: String,
}

/// Projected 3D world marker ready for `WebGL2WorldMarkerPass`, `WebGL2WorldTrajectoryPass`,
/// or entity overlay callouts.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientApiWorldMarkerWire {
    Ring {
        id: String,
        namespace: Option<String>,
        position: [f32; 3],
        render_scope_key: String,
        radius: f32,
        spin: bool,
        line_width: Option<f32>,
        depth_test: bool,
        color: [f32; 4],
        ttl_ms: Option<u32>,
    },
    Polyline {
        id: String,
        namespace: Option<String>,
        points: Vec<[f32; 3]>,
        render_scope_keys: Vec<String>,
        line_width: f32,
        depth_test: bool,
        color: [f32; 4],
        ttl_ms: Option<u32>,
    },
    Entity {
        id: String,
        namespace: Option<String>,
        guid: Guid,
        label: Option<String>,
        beacon: bool,
        through_wall: bool,
        color: [f32; 4],
        ttl_ms: Option<u32>,
    },
}

/// Frontend HUD and selection commands emitted by the Live API hooks toward the renderer.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientApiHudEventWire {
    SelectEntity {
        guid: Option<Guid>,
    },
    Print {
        message: String,
        style: UiPrintStyle,
    },
    Toast {
        message: String,
        level: HudToastLevel,
    },
    UpsertMarkers {
        markers: Vec<ClientApiWorldMarkerWire>,
    },
    ClearMarkers {
        namespace: Option<String>,
    },
    SetWaypoint {
        waypoint: Option<ClientApiWaypointWire>,
    },
    SetStatus {
        status: Option<HudStatusPanel>,
    },
    PlayCue {
        cue: HudAudioCue,
    },
    CaptureScreenshot {
        request_id: String,
        max_width: u32,
        quality: f32,
    },
}

/// Declarative chat-filter rule updates emitted by `H3dHudHook` toward Electron Main's
/// chat-filter broker (distinct from renderer-only `ClientApiHudEventWire`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ClientApiChatRulesEventWire {
    Upsert { rules: Vec<HudChatRuleSpec> },
    Clear { namespace: Option<String> },
}

/// Correlates one-shot `GET /v1/screenshot` requests with renderer canvas capture replies.
#[derive(Clone, Default)]
pub struct H3dScreenshotBroker {
    next_id: Arc<AtomicU64>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<ApiResult<ScreenshotView>>>>>,
}

impl H3dScreenshotBroker {
    fn register(&self) -> (u64, oneshot::Receiver<ApiResult<ScreenshotView>>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .expect("screenshot broker mutex poisoned")
            .insert(id, tx);
        (id, rx)
    }

    fn cancel(&self, id: u64) {
        self.pending
            .lock()
            .expect("screenshot broker mutex poisoned")
            .remove(&id);
    }

    /// Immediately fails every in-flight screenshot request (called on disconnect/shutdown).
    pub fn cancel_all(&self) {
        self.pending
            .lock()
            .expect("screenshot broker mutex poisoned")
            .clear();
    }

    /// Completes a pending screenshot request from renderer IPC (base64 payload, optional camera
    /// projection, or error string).
    pub fn resolve(
        &self,
        request_id: &str,
        content_type: Option<String>,
        base64_data: Option<String>,
        camera: Option<ScreenshotCameraView>,
        error: Option<String>,
    ) {
        let Ok(id) = request_id.parse::<u64>() else {
            return;
        };
        let tx = self
            .pending
            .lock()
            .expect("screenshot broker mutex poisoned")
            .remove(&id);
        let Some(tx) = tx else {
            return;
        };
        let outcome = if let Some(message) = error {
            Err(ApiError::runtime(message))
        } else if camera.as_ref().is_some_and(|cam| !cam.is_valid()) {
            Err(ApiError::runtime(
                "screenshot reply contained invalid camera projection metadata",
            ))
        } else {
            match (content_type, base64_data) {
                (Some(ct), Some(b64)) => base64::engine::general_purpose::STANDARD
                    .decode(&b64)
                    .map(|_| ScreenshotView {
                        content_type: ct,
                        data_base64: b64,
                        camera,
                    })
                    .map_err(|e| ApiError::runtime(format!("invalid screenshot base64: {e}"))),
                _ => Err(ApiError::runtime("screenshot reply missing image data")),
            }
        };
        let _ = tx.send(outcome);
    }
}

#[derive(Clone)]
struct TtlEntry<T> {
    id: String,
    namespace: Option<String>,
    expires_at: Option<Instant>,
    value: T,
}

/// Bounded FIFO list of `(id, namespace)`-keyed items with optional per-entry TTL expiration.
struct TtlKeyedList<T> {
    entries: Vec<TtlEntry<T>>,
    capacity: usize,
}

impl<T> TtlKeyedList<T> {
    fn new(capacity: usize) -> Self {
        Self {
            entries: Vec::new(),
            capacity,
        }
    }

    fn prune(&mut self, now: Instant) {
        self.entries
            .retain(|entry| entry.expires_at.is_none_or(|exp| exp > now));
    }

    fn upsert(
        &mut self,
        id: String,
        namespace: Option<String>,
        ttl_ms: Option<u32>,
        value: T,
        now: Instant,
    ) {
        self.entries
            .retain(|entry| entry.id != id || entry.namespace != namespace);
        let expires_at = ttl_ms.map(|ms| now + Duration::from_millis(u64::from(ms)));
        self.entries.push(TtlEntry {
            id,
            namespace,
            expires_at,
            value,
        });
        while self.entries.len() > self.capacity {
            self.entries.remove(0);
        }
    }

    fn clear_namespace(&mut self, namespace: Option<&str>) -> bool {
        let before = self.entries.len();
        match namespace {
            None => self.entries.clear(),
            Some(ns) => self
                .entries
                .retain(|entry| entry.namespace.as_deref() != Some(ns)),
        }
        self.entries.len() != before
    }

    fn iter_live(&self, now: Instant) -> impl Iterator<Item = (&T, Option<u32>)> {
        self.entries
            .iter()
            .filter(move |entry| entry.expires_at.is_none_or(|exp| exp > now))
            .map(move |entry| {
                let remaining_ttl_ms = entry.expires_at.map(|exp| {
                    exp.saturating_duration_since(now)
                        .as_millis()
                        .min(u128::from(u32::MAX)) as u32
                });
                (&entry.value, remaining_ttl_ms)
            })
    }
}

#[derive(Clone)]
struct MirroredMarker {
    spec: HudMarkerSpec,
    render_scopes: Vec<String>,
}

struct FrontendMirrorInner {
    selection: Option<Guid>,
    waypoint: Option<HudWaypointView>,
    status: Option<HudStatusPanel>,
    bars: HudBarsView,
    /// Active 3D HUD markers in ascending revision order (oldest first), capped at `MAX_API_MARKERS`.
    markers: TtlKeyedList<MirroredMarker>,
    /// Active declarative chat-filter rules in ascending revision order (oldest first),
    /// capped at `MAX_API_CHAT_RULES`.
    chat_rules: TtlKeyedList<HudChatRuleSpec>,
}

impl Default for FrontendMirrorInner {
    fn default() -> Self {
        Self {
            selection: None,
            waypoint: None,
            status: None,
            bars: HudBarsView::default(),
            markers: TtlKeyedList::new(MAX_API_MARKERS),
            chat_rules: TtlKeyedList::new(MAX_API_CHAT_RULES),
        }
    }
}

/// Session-scoped mirror of renderer-owned UI state (`selection`, outdoor `waypoint`, persistent
/// API `status` panel, active 3D HUD `markers`, and configured action/spell `bars`) synchronized
/// between the h3d renderer and `LiveApiEngine`.
#[derive(Clone, Default)]
pub struct H3dFrontendMirror {
    inner: Arc<Mutex<FrontendMirrorInner>>,
}

impl H3dFrontendMirror {
    pub fn get_selection(&self) -> Option<Guid> {
        self.inner
            .lock()
            .expect("frontend mirror mutex poisoned")
            .selection
    }

    pub fn set_selection(&self, guid: Option<Guid>) -> bool {
        let mut guard = self.inner.lock().expect("frontend mirror mutex poisoned");
        if guard.selection == guid {
            return false;
        }
        guard.selection = guid;
        true
    }

    pub fn get_waypoint(&self) -> Option<HudWaypointView> {
        self.inner
            .lock()
            .expect("frontend mirror mutex poisoned")
            .waypoint
            .clone()
    }

    pub fn set_waypoint(&self, waypoint: Option<HudWaypointView>) -> bool {
        let mut guard = self.inner.lock().expect("frontend mirror mutex poisoned");
        if guard.waypoint == waypoint {
            return false;
        }
        guard.waypoint = waypoint;
        true
    }

    pub fn get_status(&self) -> Option<HudStatusPanel> {
        self.inner
            .lock()
            .expect("frontend mirror mutex poisoned")
            .status
            .clone()
    }

    pub fn set_status(&self, status: Option<HudStatusPanel>) {
        self.inner
            .lock()
            .expect("frontend mirror mutex poisoned")
            .status = status;
    }

    pub fn get_bars(&self) -> HudBarsView {
        self.inner
            .lock()
            .expect("frontend mirror mutex poisoned")
            .bars
            .clone()
    }

    pub fn set_bars(&self, bars: HudBarsView) {
        self.inner
            .lock()
            .expect("frontend mirror mutex poisoned")
            .bars = bars;
    }

    pub fn upsert_markers(&self, incoming: Vec<(HudMarkerSpec, Vec<String>)>, now: Instant) {
        if incoming.is_empty() {
            return;
        }
        let mut guard = self.inner.lock().expect("frontend mirror mutex poisoned");
        guard.markers.prune(now);
        for (spec, render_scopes) in incoming {
            guard.markers.upsert(
                spec.id.clone(),
                spec.namespace.clone(),
                spec.ttl_ms,
                MirroredMarker {
                    spec,
                    render_scopes,
                },
                now,
            );
        }
    }

    pub fn clear_markers(&self, namespace: Option<&str>) {
        self.inner
            .lock()
            .expect("frontend mirror mutex poisoned")
            .markers
            .clear_namespace(namespace);
    }

    pub fn get_markers(&self, now: Instant) -> HudMarkersView {
        let guard = self.inner.lock().expect("frontend mirror mutex poisoned");
        let markers = guard
            .markers
            .iter_live(now)
            .map(|(entry, remaining_ttl_ms)| HudMarkerView {
                id: entry.spec.id.clone(),
                namespace: entry.spec.namespace.clone(),
                color: entry.spec.color,
                ttl_ms: entry.spec.ttl_ms,
                remaining_ttl_ms,
                render_scopes: entry.render_scopes.clone(),
                // Populated authoritatively by `LiveApiEngine::hud_markers` from WorldState/CollisionScene.
                resident: false,
                geometry: entry.spec.geometry.clone(),
            })
            .collect();
        HudMarkersView {
            capacity: MAX_API_MARKERS,
            markers,
        }
    }

    pub fn upsert_chat_rules(&self, incoming: Vec<HudChatRuleSpec>, now: Instant) {
        if incoming.is_empty() {
            return;
        }
        let mut guard = self.inner.lock().expect("frontend mirror mutex poisoned");
        guard.chat_rules.prune(now);
        for spec in incoming {
            guard.chat_rules.upsert(
                spec.id.clone(),
                spec.namespace.clone(),
                spec.ttl_ms,
                spec,
                now,
            );
        }
    }

    pub fn clear_chat_rules(&self, namespace: Option<&str>) {
        self.inner
            .lock()
            .expect("frontend mirror mutex poisoned")
            .chat_rules
            .clear_namespace(namespace);
    }

    pub fn get_chat_rules(&self, now: Instant) -> HudChatRulesView {
        let guard = self.inner.lock().expect("frontend mirror mutex poisoned");
        let rules = guard
            .chat_rules
            .iter_live(now)
            .map(|(spec, remaining_ttl_ms)| HudChatRuleView {
                id: spec.id.clone(),
                namespace: spec.namespace.clone(),
                channels: spec.channels.clone(),
                matcher: spec.matcher.clone(),
                action: spec.action.clone(),
                ttl_ms: spec.ttl_ms,
                remaining_ttl_ms,
            })
            .collect();
        HudChatRulesView {
            capacity: MAX_API_CHAT_RULES,
            rules,
        }
    }

    /// Clears all mirrored session state symmetrically on disconnect or shutdown.
    /// Returns `true` when non-empty chat rules were cleared so callers can notify Main's broker.
    pub fn clear(&self) -> bool {
        let mut guard = self.inner.lock().expect("frontend mirror mutex poisoned");
        guard.selection = None;
        guard.waypoint = None;
        guard.status = None;
        guard.bars = HudBarsView::default();
        guard.markers.clear_namespace(None);
        guard.chat_rules.clear_namespace(None)
    }
}

/// Converts a renderer-reported outdoor `SceneMapPoint` (`scene_x`, `scene_z`) and display label
/// into a canonical `HudWaypointView`.
pub fn waypoint_from_scene_point(
    scene_x: f32,
    scene_z: f32,
    label: &str,
) -> Option<HudWaypointView> {
    if !scene_x.is_finite() || !scene_z.is_finite() {
        return None;
    }
    let lon = (scene_x / METERS_PER_MAP_DEGREE) - MAP_DEGREE_ORIGIN;
    let lat = (-scene_z / METERS_PER_MAP_DEGREE) - MAP_DEGREE_ORIGIN;
    let pos = WorldPosition::from_outdoor_degrees(lat, lon, 0.0)?;
    let custom_label = sanitize_single_line_label(Some(label), MAX_WAYPOINT_LABEL_CHARS, "label")
        .ok()
        .flatten();
    HudWaypointView::from_outdoor_position(pos, custom_label)
}

/// `ClientUiHook` implementation bridging `ui.selection` and `ui.print` to h3d's renderer.
pub struct H3dUiHook {
    mirror: H3dFrontendMirror,
    event_sink: Arc<dyn ClientEventSink>,
}

impl H3dUiHook {
    pub fn new(mirror: H3dFrontendMirror, event_sink: Arc<dyn ClientEventSink>) -> Self {
        Self { mirror, event_sink }
    }
}

#[async_trait]
impl ClientUiHook for H3dUiHook {
    async fn get_selection(&self) -> ApiResult<Option<Guid>> {
        Ok(self.mirror.get_selection())
    }

    async fn set_selection(&self, guid: Option<Guid>) -> ApiResult<()> {
        self.event_sink
            .publish_client_event(ClientHostEvent::ApiHud(
                ClientApiHudEventWire::SelectEntity { guid },
            ))
            .map_err(|e| ApiError::runtime(e.to_string()))?;
        self.mirror.set_selection(guid);
        Ok(())
    }

    async fn print(&self, req: UiPrintRequest) -> ApiResult<()> {
        self.event_sink
            .publish_client_event(ClientHostEvent::ApiHud(ClientApiHudEventWire::Print {
                message: req.message,
                style: req.style,
            }))
            .map_err(|e| ApiError::runtime(e.to_string()))
    }
}

/// `ClientHudHook` implementation bridging `h3d.hud` (toasts, 3D markers, waypoints, audio cues,
/// and screenshots) to h3d.
pub struct H3dHudHook {
    mirror: H3dFrontendMirror,
    event_sink: Arc<dyn ClientEventSink>,
    screenshots: H3dScreenshotBroker,
}

impl H3dHudHook {
    pub fn new(
        mirror: H3dFrontendMirror,
        event_sink: Arc<dyn ClientEventSink>,
        screenshots: H3dScreenshotBroker,
    ) -> Self {
        Self {
            mirror,
            event_sink,
            screenshots,
        }
    }
}

#[async_trait]
impl ClientHudHook for H3dHudHook {
    async fn toast(&self, req: HudToastRequest) -> ApiResult<()> {
        self.event_sink
            .publish_client_event(ClientHostEvent::ApiHud(ClientApiHudEventWire::Toast {
                message: req.message,
                level: req.level,
            }))
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    async fn get_markers(&self) -> ApiResult<HudMarkersView> {
        Ok(self.mirror.get_markers(Instant::now()))
    }

    async fn upsert_markers(&self, req: HudMarkersUpsertRequest) -> ApiResult<()> {
        let mut projected = Vec::with_capacity(req.markers.len());
        let mut mirrored = Vec::with_capacity(req.markers.len());
        for marker in req.markers {
            let (wire, normalized_spec, render_scopes) = project_world_marker_with_meta(marker)?;
            projected.push(wire);
            mirrored.push((normalized_spec, render_scopes));
        }
        self.event_sink
            .publish_client_event(ClientHostEvent::ApiHud(
                ClientApiHudEventWire::UpsertMarkers { markers: projected },
            ))
            .map_err(|e| ApiError::runtime(e.to_string()))?;
        self.mirror.upsert_markers(mirrored, Instant::now());
        Ok(())
    }

    async fn clear_markers(&self, namespace: Option<String>) -> ApiResult<()> {
        self.event_sink
            .publish_client_event(ClientHostEvent::ApiHud(
                ClientApiHudEventWire::ClearMarkers {
                    namespace: namespace.clone(),
                },
            ))
            .map_err(|e| ApiError::runtime(e.to_string()))?;
        self.mirror.clear_markers(namespace.as_deref());
        Ok(())
    }

    async fn get_waypoint(&self) -> ApiResult<Option<HudWaypointView>> {
        Ok(self.mirror.get_waypoint())
    }

    async fn set_waypoint(
        &self,
        waypoint: Option<HudWaypointInput>,
    ) -> ApiResult<Option<HudWaypointView>> {
        let (view, wire) = match waypoint {
            Some(input) => {
                let view = resolve_waypoint_input(&input)?;
                let (scene_pos, _) = world_position_to_scene_point(&view.position)
                    .map_err(|e| ApiError::invalid(e.to_string()))?;
                let wire = ClientApiWaypointWire {
                    scene_x: scene_pos[0],
                    scene_z: scene_pos[2],
                    coords: view.coords.clone(),
                    label: view.label.clone(),
                };
                (Some(view), Some(wire))
            }
            None => (None, None),
        };
        self.event_sink
            .publish_client_event(ClientHostEvent::ApiHud(
                ClientApiHudEventWire::SetWaypoint { waypoint: wire },
            ))
            .map_err(|e| ApiError::runtime(e.to_string()))?;
        self.mirror.set_waypoint(view.clone());
        Ok(view)
    }

    async fn get_status(&self) -> ApiResult<Option<HudStatusPanel>> {
        Ok(self.mirror.get_status())
    }

    async fn set_status(&self, status: Option<HudStatusPanel>) -> ApiResult<()> {
        self.event_sink
            .publish_client_event(ClientHostEvent::ApiHud(ClientApiHudEventWire::SetStatus {
                status: status.clone(),
            }))
            .map_err(|e| ApiError::runtime(e.to_string()))?;
        self.mirror.set_status(status);
        Ok(())
    }

    async fn get_bars(&self) -> ApiResult<HudBarsView> {
        Ok(self.mirror.get_bars())
    }

    async fn get_chat_rules(&self) -> ApiResult<HudChatRulesView> {
        Ok(self.mirror.get_chat_rules(Instant::now()))
    }

    async fn upsert_chat_rules(&self, req: HudChatRulesUpsertRequest) -> ApiResult<()> {
        if req.rules.is_empty() {
            return Ok(());
        }
        self.event_sink
            .publish_client_event(ClientHostEvent::ApiChatRules(
                ClientApiChatRulesEventWire::Upsert {
                    rules: req.rules.clone(),
                },
            ))
            .map_err(|e| ApiError::runtime(e.to_string()))?;
        self.mirror.upsert_chat_rules(req.rules, Instant::now());
        Ok(())
    }

    async fn clear_chat_rules(&self, namespace: Option<String>) -> ApiResult<()> {
        self.event_sink
            .publish_client_event(ClientHostEvent::ApiChatRules(
                ClientApiChatRulesEventWire::Clear {
                    namespace: namespace.clone(),
                },
            ))
            .map_err(|e| ApiError::runtime(e.to_string()))?;
        self.mirror.clear_chat_rules(namespace.as_deref());
        Ok(())
    }

    async fn play_cue(&self, req: HudPlayCueRequest) -> ApiResult<()> {
        self.event_sink
            .publish_client_event(ClientHostEvent::ApiHud(ClientApiHudEventWire::PlayCue {
                cue: req.cue,
            }))
            .map_err(|e| ApiError::runtime(e.to_string()))
    }

    async fn capture_screenshot(&self, req: HudScreenshotRequest) -> ApiResult<ScreenshotView> {
        struct CancelGuard {
            broker: H3dScreenshotBroker,
            id: u64,
        }
        impl Drop for CancelGuard {
            fn drop(&mut self) {
                self.broker.cancel(self.id);
            }
        }

        let (id, rx) = self.screenshots.register();
        let _guard = CancelGuard {
            broker: self.screenshots.clone(),
            id,
        };
        self.event_sink
            .publish_client_event(ClientHostEvent::ApiHud(
                ClientApiHudEventWire::CaptureScreenshot {
                    request_id: id.to_string(),
                    max_width: req.max_width,
                    quality: req.quality,
                },
            ))
            .map_err(|err| ApiError::runtime(err.to_string()))?;
        match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(ApiError::runtime("screenshot request cancelled")),
            Err(_) => Err(ApiError::new(
                ApiErrorCode::Timeout,
                "renderer did not deliver screenshot within 5s",
            )),
        }
    }
}

pub fn project_world_marker(marker: HudMarkerSpec) -> ApiResult<ClientApiWorldMarkerWire> {
    project_world_marker_with_meta(marker).map(|(wire, _, _)| wire)
}

fn project_world_marker_with_meta(
    marker: HudMarkerSpec,
) -> ApiResult<(ClientApiWorldMarkerWire, HudMarkerSpec, Vec<String>)> {
    let marker = normalize_marker_spec(marker)?;
    let color = marker.color;
    let ttl_ms = marker.ttl_ms;
    match &marker.geometry {
        HudMarkerGeometry::Ring {
            position,
            radius,
            spin,
            line_width,
            depth_test,
        } => {
            let (scene_pos, render_scope_key) =
                world_position_to_scene_point(&position.to_world_position())
                    .map_err(|e| ApiError::invalid(e.to_string()))?;
            let scopes = vec![render_scope_key.clone()];
            let wire = ClientApiWorldMarkerWire::Ring {
                id: marker.id.clone(),
                namespace: marker.namespace.clone(),
                position: scene_pos,
                render_scope_key,
                radius: *radius,
                spin: *spin,
                line_width: *line_width,
                depth_test: *depth_test,
                color,
                ttl_ms,
            };
            Ok((wire, marker, scopes))
        }
        HudMarkerGeometry::Polyline {
            points,
            line_width,
            depth_test,
        } => {
            let mut scene_points = Vec::with_capacity(points.len());
            let mut scopes = Vec::with_capacity(points.len());
            let mut unique_scopes = Vec::new();
            for point in points.iter() {
                let (scene_pos, scope) = world_position_to_scene_point(&point.to_world_position())
                    .map_err(|e| ApiError::invalid(e.to_string()))?;
                if !unique_scopes.contains(&scope) {
                    unique_scopes.push(scope.clone());
                }
                scene_points.push(scene_pos);
                scopes.push(scope);
            }
            let wire = ClientApiWorldMarkerWire::Polyline {
                id: marker.id.clone(),
                namespace: marker.namespace.clone(),
                points: scene_points,
                render_scope_keys: scopes,
                line_width: *line_width,
                depth_test: *depth_test,
                color,
                ttl_ms,
            };
            Ok((wire, marker, unique_scopes))
        }
        HudMarkerGeometry::Entity {
            guid,
            label,
            beacon,
            through_wall,
        } => {
            let wire = ClientApiWorldMarkerWire::Entity {
                id: marker.id.clone(),
                namespace: marker.namespace.clone(),
                guid: *guid,
                label: label.clone(),
                beacon: *beacon,
                through_wall: *through_wall,
                color,
                ttl_ms,
            };
            Ok((wire, marker, Vec::new()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use holtburger_common::position::WorldPosition;
    use holtburger_common::{Quaternion, Vector3};
    use holtburger_live_api::hooks::WorldPoint;

    #[derive(Default)]
    struct CaptureSink {
        events: Mutex<Vec<ClientHostEvent>>,
    }

    impl ClientEventSink for CaptureSink {
        fn publish_client_event(&self, event: ClientHostEvent) -> anyhow::Result<()> {
            self.events.lock().unwrap().push(event);
            Ok(())
        }
    }

    #[tokio::test]
    async fn frontend_mirror_markers_waypoints_and_cues_round_trip() {
        let sink = Arc::new(CaptureSink::default());
        let mirror = H3dFrontendMirror::default();
        let ui = H3dUiHook::new(mirror.clone(), sink.clone());
        let hud = H3dHudHook::new(mirror.clone(), sink.clone(), H3dScreenshotBroker::default());

        assert_eq!(ui.get_selection().await.unwrap(), None);
        assert!(mirror.set_selection(Some(Guid(0x8000_0010))));
        assert_eq!(ui.get_selection().await.unwrap(), Some(Guid(0x8000_0010)));

        ui.set_selection(Some(Guid(0x8000_0020))).await.unwrap();
        assert_eq!(mirror.get_selection(), Some(Guid(0x8000_0020)));

        // Outdoor WorldPosition -> canonical scene coordinates + "outdoor" scope.
        let outdoor = WorldPosition::from_outdoor_frame(
            Guid(0x0102_0001),
            Vector3::new(10.0, 20.0, 5.0),
            Quaternion::identity(),
        );
        // Interior cell (>= 0x0100) -> hex renderScopeKey.
        let interior = WorldPosition {
            landblock_id: Guid(0x0102_0105),
            coords: Vector3::new(1.0, 2.0, 3.0),
            rotation: Quaternion::identity(),
        };

        hud.upsert_markers(HudMarkersUpsertRequest {
            markers: vec![
                HudMarkerSpec {
                    id: "r1".into(),
                    namespace: Some("bot".into()),
                    color: [0.2, 0.9, 0.3, 1.0],
                    ttl_ms: None,
                    geometry: HudMarkerGeometry::Ring {
                        position: WorldPoint::from(outdoor),
                        radius: 1.5,
                        spin: false,
                        line_width: Some(0.5),
                        depth_test: false,
                    },
                },
                HudMarkerSpec {
                    id: "p1".into(),
                    namespace: Some("bot".into()),
                    color: [0.1, 0.5, 1.0, 0.8],
                    ttl_ms: Some(5_000),
                    geometry: HudMarkerGeometry::Polyline {
                        points: vec![
                            WorldPoint::from(outdoor),
                            WorldPoint::from(interior),
                            WorldPoint::from(interior),
                        ],
                        line_width: 6.0,
                        depth_test: false,
                    },
                },
                HudMarkerSpec {
                    id: "e1".into(),
                    namespace: Some("combat".into()),
                    color: [1.0, 0.25, 0.2, 0.95],
                    ttl_ms: Some(10_000),
                    geometry: HudMarkerGeometry::Entity {
                        guid: Guid(0x8000_0099),
                        label: Some("  Kill 1st  ".into()),
                        beacon: true,
                        through_wall: false,
                    },
                },
            ],
        })
        .await
        .unwrap();

        let mirrored = hud.get_markers().await.unwrap();
        assert_eq!(mirrored.capacity, MAX_API_MARKERS);
        assert_eq!(mirrored.markers.len(), 3);
        assert_eq!(mirrored.markers[0].ttl_ms, None);
        assert_eq!(mirrored.markers[0].remaining_ttl_ms, None);
        assert_eq!(mirrored.markers[0].render_scopes, vec!["outdoor"]);
        assert_eq!(
            mirrored.markers[1].render_scopes,
            vec!["outdoor", "0x01020105"]
        );
        assert!(mirrored.markers[2].remaining_ttl_ms.is_some());

        // Reject out-of-range RGBA and null entity GUID before reaching renderer.
        assert!(
            project_world_marker(HudMarkerSpec {
                id: "bad-color".into(),
                namespace: None,
                color: [1.2, 0.0, 0.0, 1.0],
                ttl_ms: Some(5_000),
                geometry: HudMarkerGeometry::Entity {
                    guid: Guid(0x8000_0099),
                    label: None,
                    beacon: true,
                    through_wall: true,
                },
            })
            .is_err()
        );
        assert!(
            project_world_marker(HudMarkerSpec {
                id: "null-guid".into(),
                namespace: None,
                color: [1.0, 0.0, 0.0, 1.0],
                ttl_ms: Some(5_000),
                geometry: HudMarkerGeometry::Entity {
                    guid: Guid(0),
                    label: None,
                    beacon: true,
                    through_wall: true,
                },
            })
            .is_err()
        );

        // Waypoint set, readback, round-trip scene conversion, clear, and mirror.clear().
        let wp = hud
            .set_waypoint(Some(HudWaypointInput {
                coords: Some("42.3N, 15.8E".into()),
                position: None,
                label: Some("Holtburg".into()),
            }))
            .await
            .unwrap()
            .expect("waypoint set");
        assert_eq!(wp.coords, "42.3N, 15.8E");
        assert_eq!(wp.label, "Holtburg");
        assert_eq!(hud.get_waypoint().await.unwrap(), Some(wp.clone()));

        // Indoor waypoint is rejected.
        assert!(
            hud.set_waypoint(Some(HudWaypointInput {
                coords: None,
                position: Some(interior),
                label: None,
            }))
            .await
            .is_err()
        );

        hud.play_cue(HudPlayCueRequest {
            cue: HudAudioCue::Alert,
        })
        .await
        .unwrap();

        let status = HudStatusPanel {
            title: Some("Quest Tracker".into()),
            content: "**Current:** Area 2\n- Pull lever".into(),
        };
        hud.set_status(Some(status.clone())).await.unwrap();
        assert_eq!(hud.get_status().await.unwrap(), Some(status.clone()));

        let sample_bars = HudBarsView {
            action_bars: Vec::new(),
            spell_bar: holtburger_live_api::HudSpellBar {
                selected_tab: 3,
                tabs: Vec::new(),
            },
        };
        mirror.set_bars(sample_bars.clone());
        assert_eq!(hud.get_bars().await.unwrap(), sample_bars);

        let events = sink.events.lock().unwrap();
        assert_eq!(events.len(), 5);
        match &events[1] {
            ClientHostEvent::ApiHud(ClientApiHudEventWire::UpsertMarkers { markers }) => {
                assert_eq!(markers.len(), 3);
                match &markers[0] {
                    ClientApiWorldMarkerWire::Ring {
                        position,
                        render_scope_key,
                        ..
                    } => {
                        assert_eq!(render_scope_key, "outdoor");
                        assert_eq!(*position, [192.0 + 10.0, 5.0, -(2.0 * 192.0 + 20.0)]);
                    }
                    other => panic!("expected ring, got {other:?}"),
                }
                match &markers[1] {
                    ClientApiWorldMarkerWire::Polyline {
                        render_scope_keys, ..
                    } => {
                        assert_eq!(render_scope_keys, &["outdoor", "0x01020105", "0x01020105"]);
                    }
                    other => panic!("expected polyline, got {other:?}"),
                }
                match &markers[2] {
                    ClientApiWorldMarkerWire::Entity {
                        guid,
                        label,
                        beacon,
                        through_wall,
                        ..
                    } => {
                        assert_eq!(*guid, Guid(0x8000_0099));
                        assert_eq!(label.as_deref(), Some("Kill 1st"));
                        assert!(*beacon);
                        assert!(!*through_wall);
                    }
                    other => panic!("expected entity, got {other:?}"),
                }
            }
            other => panic!("expected UpsertMarkers, got {other:?}"),
        }
        match &events[2] {
            ClientHostEvent::ApiHud(ClientApiHudEventWire::SetWaypoint {
                waypoint: Some(wire),
            }) => {
                let round_tripped =
                    waypoint_from_scene_point(wire.scene_x, wire.scene_z, &wire.label)
                        .expect("round trip scene point");
                assert_eq!(round_tripped.coords, "42.3N, 15.8E");
                assert_eq!(round_tripped.label, "Holtburg");
            }
            other => panic!("expected SetWaypoint, got {other:?}"),
        }
        assert!(matches!(
            &events[3],
            ClientHostEvent::ApiHud(ClientApiHudEventWire::PlayCue {
                cue: HudAudioCue::Alert
            })
        ));
        assert!(matches!(
            &events[4],
            ClientHostEvent::ApiHud(ClientApiHudEventWire::SetStatus { status: Some(s) })
                if s.title.as_deref() == Some("Quest Tracker")
        ));
        drop(events);

        mirror.clear();
        assert_eq!(mirror.get_selection(), None);
        assert_eq!(mirror.get_waypoint(), None);
        assert_eq!(mirror.get_status(), None);
        assert_eq!(mirror.get_bars(), HudBarsView::default());
        assert!(mirror.get_markers(Instant::now()).markers.is_empty());
    }

    #[tokio::test]
    async fn screenshot_broker_round_trips_camera_metadata_and_rejects_invalid_camera() {
        let broker = H3dScreenshotBroker::default();
        let valid_camera = ScreenshotCameraView {
            width: 960,
            height: 540,
            position: WorldPoint {
                landblock_id: Guid(0x8802_02ac),
                coords: Vector3::new(224.0, -16.5, 2.25),
            },
            forward: Vector3::new(0.0, 1.0, 0.0),
            right: Vector3::new(1.0, 0.0, 0.0),
            up: Vector3::new(0.0, 0.0, 1.0),
            fov_y_deg: 60.0,
            aspect: 16.0 / 9.0,
            near: 0.1,
            far: 1500.0,
        };

        let (id, rx) = broker.register();
        broker.resolve(
            &id.to_string(),
            Some("image/jpeg".into()),
            Some("/9j/2Q==".into()),
            Some(valid_camera),
            None,
        );
        let view = rx.await.unwrap().expect("valid screenshot should resolve");
        assert_eq!(view.content_type, "image/jpeg");
        assert_eq!(view.data_base64, "/9j/2Q==");
        assert_eq!(view.camera, Some(valid_camera));

        let (bad_id, bad_rx) = broker.register();
        let mut invalid_camera = valid_camera;
        invalid_camera.fov_y_deg = f32::NAN;
        broker.resolve(
            &bad_id.to_string(),
            Some("image/jpeg".into()),
            Some("/9j/2Q==".into()),
            Some(invalid_camera),
            None,
        );
        let err = bad_rx
            .await
            .unwrap()
            .expect_err("NaN camera metadata must be rejected");
        assert_eq!(err.code, ApiErrorCode::RuntimeUnavailable);

        let (unnorm_id, unnorm_rx) = broker.register();
        let mut unnormalized_camera = valid_camera;
        unnormalized_camera.forward = Vector3::new(0.0, 2.0, 0.0);
        broker.resolve(
            &unnorm_id.to_string(),
            Some("image/jpeg".into()),
            Some("/9j/2Q==".into()),
            Some(unnormalized_camera),
            None,
        );
        let unnorm_err = unnorm_rx
            .await
            .unwrap()
            .expect_err("non-unit camera basis must be rejected");
        assert_eq!(unnorm_err.code, ApiErrorCode::RuntimeUnavailable);
    }

    #[tokio::test]
    async fn h3d_hud_hook_mirrors_and_emits_declarative_chat_rules() {
        let mirror = H3dFrontendMirror::default();
        let sink = Arc::new(CaptureSink::default());
        let screenshots = H3dScreenshotBroker::default();
        let hud = H3dHudHook::new(mirror.clone(), sink.clone(), screenshots);

        let normalized =
            holtburger_live_api::normalize_chat_rules_request(HudChatRulesUpsertRequest {
                rules: vec![HudChatRuleSpec {
                    id: "myquests".into(),
                    namespace: Some("oracle".into()),
                    channels: vec!["Broadcast".into()],
                    matcher: holtburger_live_api::HudChatRuleMatch::Line {
                        pattern: "^[a-z0-9_]+ - \\d+ solves".into(),
                    },
                    action: holtburger_live_api::HudChatRuleAction::Eat,
                    ttl_ms: Some(2_500),
                }],
            })
            .unwrap();
        hud.upsert_chat_rules(normalized).await.unwrap();

        let snapshot = hud.get_chat_rules().await.unwrap();
        assert_eq!(snapshot.capacity, MAX_API_CHAT_RULES);
        assert_eq!(snapshot.rules.len(), 1);
        assert_eq!(snapshot.rules[0].channels, vec!["broadcast"]);
        assert!(snapshot.rules[0].remaining_ttl_ms.is_some());

        hud.clear_chat_rules(Some("oracle".into())).await.unwrap();
        assert!(hud.get_chat_rules().await.unwrap().rules.is_empty());

        let events = sink.events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert!(matches!(
            &events[0],
            ClientHostEvent::ApiChatRules(ClientApiChatRulesEventWire::Upsert { rules })
                if rules.len() == 1 && rules[0].id == "myquests"
        ));
        assert!(matches!(
            &events[1],
            ClientHostEvent::ApiChatRules(ClientApiChatRulesEventWire::Clear { namespace })
                if namespace.as_deref() == Some("oracle")
        ));
    }
}
