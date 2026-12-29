//! Optional frontend hooks and static reference providers mounted onto `LiveApiEngine`.
//!
//! Capabilities advertised by `LiveApiEngine` are derived directly from which hooks and catalogs
//! are mounted, preventing capability drift or unimplemented stubs across h3d and TUI.

use std::sync::Arc;

use holtburger_common::position::{WorldCoordinates, WorldPosition, parse_printed_outdoor_coords};
use holtburger_common::{Guid, Quaternion, Vector3};
use holtburger_core::client::vendor_transaction::SpellComponentCatalog;
use holtburger_dat::file_type::SkillTable;
use holtburger_world::spell::SpellCatalog;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Structured API error returned by `LiveApiEngine`, REST routes, WebSocket responses, and V8 ops.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, thiserror::Error)]
#[serde(rename_all = "camelCase")]
#[error("{code}: {message}")]
pub struct ApiError {
    pub code: ApiErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApiErrorCode {
    ForbiddenOrigin,
    ForbiddenHost,
    AutomationPaused,
    UnsupportedCapability,
    NotInWorld,
    InvalidLifecycleState,
    NotFound,
    Busy,
    InvalidRequest,
    Timeout,
    RuntimeUnavailable,
    Internal,
}

impl std::fmt::Display for ApiErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = match self {
            Self::ForbiddenOrigin => "forbidden_origin",
            Self::ForbiddenHost => "forbidden_host",
            Self::AutomationPaused => "automation_paused",
            Self::UnsupportedCapability => "unsupported_capability",
            Self::NotInWorld => "not_in_world",
            Self::InvalidLifecycleState => "invalid_lifecycle_state",
            Self::NotFound => "not_found",
            Self::Busy => "busy",
            Self::InvalidRequest => "invalid_request",
            Self::Timeout => "timeout",
            Self::RuntimeUnavailable => "runtime_unavailable",
            Self::Internal => "internal",
        };
        f.write_str(label)
    }
}

impl ApiError {
    pub fn new(code: ApiErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn unsupported(capability: &str) -> Self {
        Self::new(
            ApiErrorCode::UnsupportedCapability,
            format!("client does not support capability '{capability}'"),
        )
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ApiErrorCode::InvalidRequest, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ApiErrorCode::NotFound, message)
    }

    pub fn runtime(message: impl Into<String>) -> Self {
        Self::new(ApiErrorCode::RuntimeUnavailable, message)
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

/// Local UI chat/log print styling (never transmitted to the game server).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum UiPrintStyle {
    #[default]
    Info,
    Warn,
    Error,
    System,
    Combat,
    Magic,
    Trade,
}

/// Request to print a local-only message to the client's chat or log window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UiPrintRequest {
    /// Message text to display. In h3d, outdoor coordinates (e.g. `42.3N, 15.8E`) become clickable
    /// waypoint links and `[Label](0xHEX)` spans (1..=8 case-insensitive hex digits for a non-zero
    /// `u32`) become clickable entity selection tags.
    pub message: String,
    #[serde(default)]
    pub style: UiPrintStyle,
}

/// Toast severity level for 3D HUD notifications.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum HudToastLevel {
    #[default]
    Info,
    Success,
    Warn,
    Error,
}

/// Request to display a transient HUD toast notification in h3d.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HudToastRequest {
    pub message: String,
    #[serde(default)]
    pub level: HudToastLevel,
    /// Optional synthesized UI attention chime to play alongside this toast.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue: Option<HudAudioCue>,
}

/// Maximum Unicode scalar value length for a single-line entity callout label.
pub const MAX_MARKER_LABEL_CHARS: usize = 48;
/// Maximum number of concurrently retained Live API 3D markers before oldest entries are evicted.
pub const MAX_API_MARKERS: usize = 128;
/// Default auto-expiration TTL for 3D HUD markers when `ttlMs` is omitted (60 seconds).
pub const DEFAULT_MARKER_TTL_MS: u32 = 60_000;
/// Minimum finite TTL accepted for 3D HUD markers (250 ms).
pub const MIN_MARKER_TTL_MS: u32 = 250;
/// Maximum finite TTL accepted for 3D HUD markers (1 hour); pass `ttlMs: null` for persistent markers.
pub const MAX_MARKER_TTL_MS: u32 = 3_600_000;
/// Maximum ring radius in meters accepted for ground ring markers.
pub const MAX_RING_RADIUS_M: f32 = 25.0;
/// Default stroke width in drawing pixels for polyline markers.
pub const DEFAULT_POLYLINE_LINE_WIDTH: f32 = 3.0;
/// Minimum stroke width in drawing pixels for polyline markers.
pub const MIN_POLYLINE_LINE_WIDTH: f32 = 1.0;
/// Maximum stroke width in drawing pixels for polyline markers.
pub const MAX_POLYLINE_LINE_WIDTH: f32 = 24.0;
/// Maximum Unicode scalar value length for a single-line navigation waypoint label.
pub const MAX_WAYPOINT_LABEL_CHARS: usize = 64;
/// Maximum Unicode scalar value length for the persistent API status HUD title.
pub const MAX_STATUS_TITLE_CHARS: usize = 64;
/// Maximum Unicode scalar value length for the persistent API status HUD markdown content.
pub const MAX_STATUS_CONTENT_CHARS: usize = 4_096;

/// Persistent text-only status panel displayed in h3d's HUD (`hud-set-status`, `GET /v1/hud/status`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudStatusPanel {
    /// Optional single-line heading shown in the status panel header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Basic markdown body supporting bold (`**text**`), italic (`*text*`), underline (`__text__`),
    /// strikethrough (`~~text~~`), bullet lists (`- ` / `* `), task checkboxes (`- [ ] ` / `- [x] `),
    /// and numbered lists (`1. `).
    pub content: String,
}

/// Validates and normalizes `hud-set-status` inputs into an active `HudStatusPanel` or `None` to
/// clear the panel.
pub fn normalize_status_panel(
    title: Option<&str>,
    content: Option<&str>,
) -> ApiResult<Option<HudStatusPanel>> {
    let normalized_title = sanitize_single_line_label(title, MAX_STATUS_TITLE_CHARS, "title")?;
    let Some(raw_content) = content else {
        if normalized_title.is_some() {
            return Err(ApiError::invalid(
                "hud-set-status `content` is required when `title` is set; omit both to clear",
            ));
        }
        return Ok(None);
    };
    let normalized_content = raw_content.replace("\r\n", "\n").replace('\r', "\n");
    if normalized_content.trim().is_empty() {
        return Err(ApiError::invalid(
            "hud-set-status `content` must not be empty; omit or pass null to clear",
        ));
    }
    if normalized_content
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(ApiError::invalid(
            "hud-set-status `content` must not contain control characters other than newline/tab",
        ));
    }
    if normalized_content.chars().count() > MAX_STATUS_CONTENT_CHARS {
        return Err(ApiError::invalid(format!(
            "hud-set-status `content` exceeds maximum length of {MAX_STATUS_CONTENT_CHARS} characters"
        )));
    }
    Ok(Some(HudStatusPanel {
        title: normalized_title,
        content: normalized_content,
    }))
}

/// Rotation-free Asheron's Call world point (`landblockId` + local `coords`).
///
/// Used by API surfaces where orientation has no meaning (e.g. ground ring centers and polyline
/// vertices). Indoors, `landblockId` is an EnvCell GUID (`0xXXXX0100..=0xXXXXFFFE`); outdoors, it
/// is an outdoor landblock/cell GUID.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorldPoint {
    pub landblock_id: Guid,
    pub coords: Vector3,
}

impl WorldPoint {
    /// Promotes this point to a `WorldPosition` with an identity rotation quaternion.
    pub fn to_world_position(self) -> WorldPosition {
        WorldPosition {
            landblock_id: self.landblock_id,
            coords: self.coords,
            rotation: Quaternion::identity(),
        }
    }
}

impl From<WorldPosition> for WorldPoint {
    fn from(position: WorldPosition) -> Self {
        Self {
            landblock_id: position.landblock_id,
            coords: position.coords,
        }
    }
}

/// World-space 3D overlay primitive rendered via existing h3d WebGL2 overlay passes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "shape", rename_all = "kebab-case", deny_unknown_fields)]
pub enum HudMarkerGeometry {
    /// Ground ring anchored at a rotation-free AC `WorldPoint`.
    #[serde(rename_all = "camelCase")]
    Ring {
        position: WorldPoint,
        /// Outer radius in meters (`(0.0, 25.0]`, default `1.25`).
        #[serde(default = "default_ring_radius")]
        radius: f32,
        #[serde(default)]
        spin: bool,
        /// Optional radial band width in meters (`(0.0, radius]`; defaults to `28%` of `radius`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line_width: Option<f32>,
        /// Whether scene geometry occludes this ring (`true` by default; `false` draws over walls/floors within the active portal domain).
        #[serde(default = "default_true")]
        depth_test: bool,
    },
    /// 3D polyline connecting ordered rotation-free AC `WorldPoint` vertices.
    #[serde(rename_all = "camelCase")]
    Polyline {
        points: Vec<WorldPoint>,
        /// Ribbon stroke width in drawing pixels (`1.0..=24.0`, default `3.0`).
        #[serde(default = "default_polyline_line_width")]
        line_width: f32,
        /// Whether scene geometry occludes this polyline (`true` by default; `false` draws over walls/floors within the active portal domain).
        #[serde(default = "default_true")]
        depth_test: bool,
    },
    /// Entity-anchored callout tracking a dynamic world object by GUID.
    #[serde(rename_all = "camelCase")]
    Entity {
        guid: Guid,
        /// Optional short static badge tag rendered on the nameplate (max 48 chars, single line).
        #[serde(default)]
        label: Option<String>,
        /// Draw a colored 3D hollow cylinder beacon around the entity (default `true`).
        #[serde(default = "default_true")]
        beacon: bool,
        /// Render the nameplate through walls/indoor portals via overlay occlusion (default `true`).
        #[serde(default = "default_true")]
        through_wall: bool,
    },
}

fn default_true() -> bool {
    true
}

fn default_ring_radius() -> f32 {
    1.25
}

fn default_polyline_line_width() -> f32 {
    DEFAULT_POLYLINE_LINE_WIDTH
}

fn default_marker_color() -> [f32; 4] {
    [0.2, 0.85, 1.0, 0.9]
}

fn default_marker_ttl_ms() -> Option<u32> {
    Some(DEFAULT_MARKER_TTL_MS)
}

/// Active outdoor navigation waypoint mirrored from h3d's navigation waypoint owner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudWaypointView {
    /// Signed unbiased AC latitude in degrees (matches `OutdoorCoordsView.lat`).
    pub lat: f32,
    /// Signed unbiased AC longitude in degrees (matches `OutdoorCoordsView.lon`).
    pub lon: f32,
    /// Standard AC map notation (e.g. `"42.3N, 15.8E"`).
    pub coords: String,
    /// Display label shown in HUD and tooltips (custom label when set, otherwise `coords`).
    pub label: String,
    /// Normalized outdoor `WorldPosition` (`coords.z` is `0.0` when created from map coordinates).
    pub position: WorldPosition,
}

impl HudWaypointView {
    /// Builds a canonical outdoor `HudWaypointView` from a normalized outdoor `WorldPosition`,
    /// defaulting `label` to the formatted AC map coordinates when `custom_label` is `None`.
    pub fn from_outdoor_position(
        position: WorldPosition,
        custom_label: Option<String>,
    ) -> Option<Self> {
        let world_coords = position.to_world_coords();
        match world_coords {
            WorldCoordinates::Outdoor { lat, lon, .. } => {
                let coords = world_coords.outdoor_label()?;
                let label = custom_label.unwrap_or_else(|| coords.clone());
                Some(Self {
                    lat,
                    lon,
                    coords,
                    label,
                    position,
                })
            }
            WorldCoordinates::Indoor { .. } => None,
        }
    }
}

/// Outdoor waypoint destination input for `hud-set-waypoint`.
/// Provide exactly one of printed `coords` (e.g. `"42.3N, 15.8E"`) or outdoor `position`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HudWaypointInput {
    /// Printed AC outdoor map coordinates (e.g. `"42.3N, 15.8E"` or `"12.5S 8.2W"`).
    #[serde(default)]
    pub coords: Option<String>,
    /// Outdoor `WorldPosition` to target.
    #[serde(default)]
    pub position: Option<WorldPosition>,
    /// Optional short display label (max 64 chars, single line); defaults to formatted AC coords.
    #[serde(default)]
    pub label: Option<String>,
}

/// Semantic non-diegetic UI attention chime identifier for `hud-play-cue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum HudAudioCue {
    Info,
    Success,
    Warn,
    Error,
    Alert,
}

/// Request to play a synthesized UI attention cue in h3d.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HudPlayCueRequest {
    pub cue: HudAudioCue,
}

/// Validates that all four RGBA channels are finite and within `[0.0, 1.0]`.
pub fn validate_marker_color(color: [f32; 4]) -> ApiResult<[f32; 4]> {
    for channel in color {
        if !channel.is_finite() || !(0.0..=1.0).contains(&channel) {
            return Err(ApiError::invalid(
                "marker color channels must be finite and within [0.0, 1.0]",
            ));
        }
    }
    Ok(color)
}

/// Trims an optional label, normalizing empty strings to `None` and rejecting control characters
/// or lengths exceeding `max_chars` Unicode scalar values.
pub fn sanitize_single_line_label(
    raw: Option<&str>,
    max_chars: usize,
    field_name: &str,
) -> ApiResult<Option<String>> {
    let Some(text) = raw else {
        return Ok(None);
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ApiError::invalid(format!(
            "{field_name} must be a single line without control characters"
        )));
    }
    if trimmed.chars().count() > max_chars {
        return Err(ApiError::invalid(format!(
            "{field_name} exceeds maximum length of {max_chars} characters"
        )));
    }
    Ok(Some(trimmed.to_string()))
}

/// Parses either printed outdoor coordinates (`"42.3N, 15.8E"`) or a finite outdoor
/// `WorldPosition` into a normalized outdoor `WorldPosition`.
pub fn parse_outdoor_coords_or_position(
    coords: Option<&str>,
    position: Option<WorldPosition>,
    context: &str,
) -> ApiResult<WorldPosition> {
    match (coords, position) {
        (Some(text), None) => {
            let (lat, lon) = parse_printed_outdoor_coords(text).ok_or_else(|| {
                ApiError::invalid(format!(
                    "invalid outdoor coordinates '{text}'; expected format like '42.3N, 15.8E'"
                ))
            })?;
            WorldPosition::from_outdoor_degrees(lat, lon, 0.0).ok_or_else(|| {
                ApiError::invalid(format!(
                    "outdoor coordinates '{text}' are outside Dereth bounds"
                ))
            })
        }
        (None, Some(pos)) => {
            if !pos.coords.x.is_finite() || !pos.coords.y.is_finite() || !pos.coords.z.is_finite() {
                return Err(ApiError::invalid(format!(
                    "{context} `position` coordinates must be finite"
                )));
            }
            Ok(pos
                .normalize_outdoor_landblock_frame()
                .map_err(|_| {
                    ApiError::invalid(format!(
                        "{context} `position` must be a valid outdoor WorldPosition"
                    ))
                })?
                .normalize_outdoor_cell())
        }
        _ => Err(ApiError::invalid(format!(
            "{context} requires exactly one of `coords` or `position`"
        ))),
    }
}

/// Resolves a `HudWaypointInput` (either printed `coords` or outdoor `position`) into a canonical
/// `HudWaypointView` including its normalized outdoor `WorldPosition`.
pub fn resolve_waypoint_input(input: &HudWaypointInput) -> ApiResult<HudWaypointView> {
    let custom_label =
        sanitize_single_line_label(input.label.as_deref(), MAX_WAYPOINT_LABEL_CHARS, "label")?;
    let pos =
        parse_outdoor_coords_or_position(input.coords.as_deref(), input.position, "waypoint")?;
    HudWaypointView::from_outdoor_position(pos, custom_label).ok_or_else(|| {
        ApiError::invalid(
            "waypoints require an outdoor position within Dereth bounds (indoor cells are unsupported)",
        )
    })
}

/// Validates and trims an optional HUD resource namespace (when present, must not be empty or
/// whitespace-only).
pub fn normalize_hud_namespace(
    namespace: Option<String>,
    resource: &str,
) -> ApiResult<Option<String>> {
    let Some(ns) = namespace else {
        return Ok(None);
    };
    let trimmed = ns.trim();
    if trimmed.is_empty() {
        return Err(ApiError::invalid(format!(
            "{resource} `namespace` must not be empty when provided"
        )));
    }
    Ok(Some(trimmed.to_string()))
}

/// Validates and trims an optional marker namespace (when present, must not be empty or whitespace-only).
pub fn normalize_marker_namespace(namespace: Option<String>) -> ApiResult<Option<String>> {
    normalize_hud_namespace(namespace, "marker")
}

/// One keyed 3D HUD marker with an optional automatic expiration TTL.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HudMarkerSpec {
    /// Stable identifier within `namespace`; upserting the same ID replaces the marker in place.
    pub id: String,
    /// Optional logical group (e.g. `"nav"`, `"combat"`) used for targeted clearing.
    #[serde(default)]
    pub namespace: Option<String>,
    /// Linear RGBA color components in `[0.0, 1.0]`.
    #[serde(default = "default_marker_color")]
    pub color: [f32; 4],
    /// Auto-expiration duration in milliseconds (`250..=3_600_000`, default `60_000` when omitted),
    /// or `null` to persist until explicitly cleared, evicted by the 128-marker cap, or disconnected.
    #[serde(default = "default_marker_ttl_ms")]
    pub ttl_ms: Option<u32>,
    pub geometry: HudMarkerGeometry,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HudMarkersUpsertRequest {
    pub markers: Vec<HudMarkerSpec>,
}

/// One active 3D HUD marker returned by `GET /v1/hud/markers` and `ApiQuery::HudMarkers`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudMarkerView {
    pub id: String,
    pub namespace: Option<String>,
    pub color: [f32; 4],
    /// Configured TTL in milliseconds, or `null` when persistent.
    pub ttl_ms: Option<u32>,
    /// Remaining duration before expiration in milliseconds, or `null` when persistent.
    pub remaining_ttl_ms: Option<u32>,
    /// Unique renderer portal scope key(s) projected for spatial markers in first-seen order
    /// (`"outdoor"` or `"0xXXXXXXXX"`), empty for entity-anchored markers.
    pub render_scopes: Vec<String>,
    /// Whether the referenced entity GUID (for `entity`) or indoor EnvCell(s) (for indoor
    /// `ring`/`polyline`) are currently tracked/resident in authoritative world state (`true` for
    /// outdoor spatial markers).
    pub resident: bool,
    pub geometry: HudMarkerGeometry,
}

/// Read-only snapshot of active 3D HUD markers (`GET /v1/hud/markers`, h3d only).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudMarkersView {
    /// Maximum concurrently retained markers before oldest entries are evicted.
    pub capacity: usize,
    /// Active non-expired markers in ascending revision order (oldest first).
    pub markers: Vec<HudMarkerView>,
}

/// Validates that a `WorldPoint` has finite coordinates.
fn validate_world_point(point: &WorldPoint, context: &str) -> ApiResult<()> {
    if !point.coords.x.is_finite() || !point.coords.y.is_finite() || !point.coords.z.is_finite() {
        return Err(ApiError::invalid(format!(
            "{context} coordinates must be finite"
        )));
    }
    Ok(())
}

/// Validates and normalizes a single marker spec (non-empty trimmed ID, optional trimmed
/// namespace, finite `[0, 1]` RGBA color, valid TTL, sanitized entity label, and geometry bounds).
pub fn normalize_marker_spec(mut marker: HudMarkerSpec) -> ApiResult<HudMarkerSpec> {
    if marker.id.trim().is_empty() {
        return Err(ApiError::invalid("marker `id` must not be empty"));
    }
    marker.namespace = normalize_marker_namespace(marker.namespace)?;
    validate_marker_color(marker.color)?;
    if let Some(ttl_ms) = marker.ttl_ms
        && !(MIN_MARKER_TTL_MS..=MAX_MARKER_TTL_MS).contains(&ttl_ms)
    {
        return Err(ApiError::invalid(format!(
            "marker `ttlMs` must be within [{MIN_MARKER_TTL_MS}, {MAX_MARKER_TTL_MS}] or null for persistent"
        )));
    }
    match &mut marker.geometry {
        HudMarkerGeometry::Ring {
            position,
            radius,
            line_width,
            ..
        } => {
            validate_world_point(position, "ring marker `position`")?;
            if !radius.is_finite() || *radius <= 0.0 || *radius > MAX_RING_RADIUS_M {
                return Err(ApiError::invalid(format!(
                    "ring marker `radius` must be finite and within (0.0, {MAX_RING_RADIUS_M}] meters"
                )));
            }
            if let Some(width) = *line_width
                && (!width.is_finite() || width <= 0.0 || width > *radius)
            {
                return Err(ApiError::invalid(
                    "ring marker `lineWidth` must be finite and within (0.0, radius] meters",
                ));
            }
        }
        HudMarkerGeometry::Polyline {
            points, line_width, ..
        } => {
            if points.len() < 2 {
                return Err(ApiError::invalid(
                    "polyline marker requires at least 2 points",
                ));
            }
            for point in points.iter() {
                validate_world_point(point, "polyline marker point")?;
            }
            if !line_width.is_finite()
                || !(MIN_POLYLINE_LINE_WIDTH..=MAX_POLYLINE_LINE_WIDTH).contains(line_width)
            {
                return Err(ApiError::invalid(format!(
                    "polyline marker `lineWidth` must be finite and within [{MIN_POLYLINE_LINE_WIDTH}, {MAX_POLYLINE_LINE_WIDTH}] pixels"
                )));
            }
        }
        HudMarkerGeometry::Entity { guid, label, .. } => {
            if guid.is_null() {
                return Err(ApiError::invalid("entity marker `guid` must be non-zero"));
            }
            *label = sanitize_single_line_label(label.as_deref(), MAX_MARKER_LABEL_CHARS, "label")?;
        }
    }
    Ok(marker)
}

/// Validates and normalizes all markers in an upsert batch.
pub fn normalize_markers_request(
    req: HudMarkersUpsertRequest,
) -> ApiResult<HudMarkersUpsertRequest> {
    let markers = req
        .markers
        .into_iter()
        .map(normalize_marker_spec)
        .collect::<ApiResult<Vec<_>>>()?;
    Ok(HudMarkersUpsertRequest { markers })
}

/// Request to capture a HUD-free 3D viewport screenshot from h3d's WebGL2 canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HudScreenshotRequest {
    /// Maximum output width in pixels (aspect ratio preserved; clamped to `[64, 2560]`).
    pub max_width: u32,
    /// JPEG encoding quality in `[0.1, 1.0]`.
    pub quality: f32,
}

/// AC-space pinhole camera projection matching the exact frame captured by `GET /v1/screenshot`.
///
/// To unproject a 0-indexed pixel `(u, v)` (top-left origin, pixel center `(u + 0.5, v + 0.5)`)
/// into a unit ray direction in AC world axes (`+X` east, `+Y` north, `+Z` up):
/// - `ndcX = ((u + 0.5) / width) * 2.0 - 1.0`
/// - `ndcY = 1.0 - ((v + 0.5) / height) * 2.0`
/// - `tanHalfFov = tan(fovYDeg * PI / 360.0)`
/// - `dir = normalize(forward + right * (ndcX * tanHalfFov * aspect) + up * (ndcY * tanHalfFov))`
///
/// Pass `position` directly as `from` and `{ landblockId: position.landblockId, coords: position.coords + dir * maxDistance }`
/// as `to` in `POST /v1/preview` (`kind: "raycast"`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScreenshotCameraView {
    /// Encoded image width in pixels (after `maxWidth` scaling).
    pub width: u32,
    /// Encoded image height in pixels (after `maxWidth` scaling).
    pub height: u32,
    /// Camera eye position in AC world space (`landblockId` is the eye's indoor EnvCell when
    /// indoors, or the outdoor landblock owner `0xXXXXFFFF` when outdoors).
    pub position: WorldPoint,
    /// Unit camera forward axis in AC world space (`+X` east, `+Y` north, `+Z` up).
    pub forward: Vector3,
    /// Unit camera right axis in AC world space.
    pub right: Vector3,
    /// Unit camera up axis in AC world space.
    pub up: Vector3,
    /// Vertical field of view in degrees.
    pub fov_y_deg: f32,
    /// Exact renderer projection aspect ratio (`renderWidth / renderHeight`), preserved even if
    /// `maxWidth` rounding introduces sub-pixel aspect drift between `width` and `height`.
    pub aspect: f32,
    /// Near clip plane distance in meters.
    pub near: f32,
    /// Far clip plane distance in meters.
    pub far: f32,
}

impl ScreenshotCameraView {
    /// Returns true when every dimension, coordinate, basis axis, and clip parameter is finite
    /// and geometrically valid.
    pub fn is_valid(&self) -> bool {
        let finite_vec = |v: Vector3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
        let unit_vec = |v: Vector3| {
            if !finite_vec(v) {
                return false;
            }
            let len_sq = v.x * v.x + v.y * v.y + v.z * v.z;
            (len_sq - 1.0).abs() < 1e-2
        };
        self.width > 0
            && self.height > 0
            && !self.position.landblock_id.is_null()
            && finite_vec(self.position.coords)
            && unit_vec(self.forward)
            && unit_vec(self.right)
            && unit_vec(self.up)
            && self.fov_y_deg.is_finite()
            && self.fov_y_deg > 0.0
            && self.fov_y_deg < 180.0
            && self.aspect.is_finite()
            && self.aspect > 0.0
            && self.near.is_finite()
            && self.near > 0.0
            && self.far.is_finite()
            && self.far > self.near
    }
}

/// Encoded HUD-free 3D viewport screenshot and frame-atomic camera projection (`GET /v1/screenshot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotView {
    /// MIME type of the encoded image (e.g. `"image/jpeg"`).
    pub content_type: String,
    /// Standard base64-encoded image bytes.
    pub data_base64: String,
    /// Frame-atomic AC-space camera projection for the rendered world frame, or `null` when
    /// captured on a non-world screen (such as character selection).
    pub camera: Option<ScreenshotCameraView>,
}

/// Activation mode of an inventory-backed action-bar item shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum HudItemActionMode {
    /// Toggles wearing/wielding the bound equipment item.
    Equipment,
    /// Uses the bound item directly without a secondary target.
    Direct,
    /// Uses the bound item against a target (e.g., mana stone, healing kit, lockpick).
    Targeted,
}

/// One slot row inside a saved action-bar equipment loadout.
///
/// Uses the same `item` and `equipMask` field names as `EquipmentBindingSpec` so callers can pass
/// `bindings` directly to `apply-equipment-set`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudLoadoutBinding {
    /// Exact item GUID to equip in this slot, or `null` to explicitly clear/unequip the slot.
    pub item: Option<Guid>,
    /// Raw AC `EquipMask` bitflags for this equipment row.
    pub equip_mask: u32,
    /// Decoded kebab-case `EquipMask` slot names (e.g. `["melee-weapon"]`, `["chest-armor"]`).
    #[serde(default)]
    pub slots: Vec<String>,
    /// Captured item label when `item` is present, or `null` for an unequip row.
    #[serde(default)]
    pub name: Option<String>,
}

/// Discriminated content of one occupied h3d action-bar cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum HudActionBarCellContent {
    /// Curated inventory-backed item shortcut.
    Item {
        mode: HudItemActionMode,
        #[serde(rename = "itemGuid")]
        item_guid: Guid,
        /// Resolved live entity name when currently present in `WorldState`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Named equipment loadout snapshot (`bindings` can be passed straight to `apply-equipment-set`).
    Loadout {
        name: String,
        bindings: Vec<HudLoadoutBinding>,
    },
    /// Named multi-line chat / slash-command macro.
    ChatMacro { name: String, lines: Vec<String> },
}

/// One occupied cell inside an h3d action bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudActionBarCell {
    /// Zero-based slot index within the bar (`0..=9`; `0` is key `1`, `9` is key `0`).
    pub slot: u8,
    pub content: HudActionBarCellContent,
}

/// One configured h3d action bar containing its occupied cells in slot order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudActionBar {
    /// Stable 1-based bar identity from h3d.
    pub id: u32,
    /// Zero-based display order index (`0` = primary bar 1).
    pub index: u8,
    pub cells: Vec<HudActionBarCell>,
}

/// One occupied spell slot inside an h3d spell-bar tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudSpellBarSlot {
    /// Zero-based slot index within the tab (`0..=9` are keyboard-bound; `>= 10` overflow).
    pub slot: u16,
    pub spell_id: u32,
    /// Resolved spell name from the spell catalog when loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// One spell-bar tab containing its occupied spell slots in slot order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudSpellBarTab {
    /// Zero-based tab index (`0..=9`).
    pub tab: u8,
    pub slots: Vec<HudSpellBarSlot>,
}

/// Read-only snapshot of h3d's configured spell bar.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudSpellBar {
    /// Active zero-based spell-bar tab index (`0..=9`).
    pub selected_tab: u8,
    /// Tabs containing at least one bound spell, in ascending tab order.
    pub tabs: Vec<HudSpellBarTab>,
}

/// Combined read-only snapshot of h3d's configured action bars and spell bar (`GET /v1/hud/bars`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudBarsView {
    pub action_bars: Vec<HudActionBar>,
    pub spell_bar: HudSpellBar,
}

/// Maximum number of concurrently retained declarative chat-filter rules before oldest entries
/// are evicted.
pub const MAX_API_CHAT_RULES: usize = 64;
const MAX_CHAT_RULE_PATTERN_CHARS: usize = 512;
const MAX_CHAT_RULE_PREFIX_CHARS: usize = 32;
const MIN_CHAT_RULE_TTL_MS: u32 = 250;
const MAX_CHAT_RULE_TTL_MS: u32 = 3_600_000;
const MIN_CHAT_BLOCK_IDLE_TIMEOUT_MS: u32 = 100;
const MAX_CHAT_BLOCK_IDLE_TIMEOUT_MS: u32 = 30_000;
const MAX_CHAT_BLOCK_LINES: u32 = 2_000;

/// UI presentation action applied by a declarative chat-filter rule (never hides the underlying
/// chat event from `LiveApiEngine` or other subscribers).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum HudChatRuleAction {
    /// Suppress matching line(s) from h3d's chat window only.
    Eat,
    /// Prepend a display prefix to matching line(s) in h3d's chat window.
    #[serde(rename_all = "camelCase")]
    Style { prefix: String },
}

/// Matching mode of a declarative chat-filter rule evaluated locally in h3d.
///
/// Patterns are validated with linear-time regular expression syntax (no lookaround or
/// backreferences).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum HudChatRuleMatch {
    /// Match individual incoming chat lines against a regular expression.
    #[serde(rename_all = "camelCase")]
    Line { pattern: String },
    /// Match a multi-line burst beginning with `startPattern` and ending on `endPattern`,
    /// `idleTimeoutMs` of silence on matching channels, or `maxLines`.
    #[serde(rename_all = "camelCase")]
    Block {
        start_pattern: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_pattern: Option<String>,
        /// Silence window in milliseconds (`100..=30_000`) after which the active block closes.
        idle_timeout_ms: u32,
        /// Optional maximum lines captured per block (`1..=2_000`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_lines: Option<u32>,
    },
}

/// One keyed declarative chat-filter rule (`hud-upsert-chat-rules`, `GET /v1/hud/chat-rules`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HudChatRuleSpec {
    /// Stable identifier within `namespace`; upserting the same ID replaces the rule in place.
    pub id: String,
    /// Optional logical group (e.g. `"oracle"`, `"spam"`) used for targeted clearing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// Optional lowercase channel names to match (empty matches all inbound chat channels).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<String>,
    /// Line or multi-line block matcher evaluated locally in h3d.
    #[serde(rename = "match")]
    pub matcher: HudChatRuleMatch,
    /// UI presentation action applied when the rule matches.
    pub action: HudChatRuleAction,
    /// Optional auto-expiration TTL in milliseconds (`250..=3_600_000`), or `null` / omitted for
    /// persistent rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HudChatRulesUpsertRequest {
    pub rules: Vec<HudChatRuleSpec>,
}

/// One active declarative chat-filter rule returned by `GET /v1/hud/chat-rules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudChatRuleView {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<String>,
    #[serde(rename = "match")]
    pub matcher: HudChatRuleMatch,
    pub action: HudChatRuleAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_ttl_ms: Option<u32>,
}

/// Read-only snapshot of active declarative chat-filter rules (`GET /v1/hud/chat-rules`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HudChatRulesView {
    /// Maximum concurrently retained chat-filter rules before oldest entries are evicted.
    pub capacity: usize,
    /// Active non-expired rules in ascending revision order (oldest first).
    pub rules: Vec<HudChatRuleView>,
}

fn validate_chat_rule_pattern(raw: &str, field_name: &str) -> ApiResult<String> {
    if raw.trim().is_empty() {
        return Err(ApiError::invalid(format!(
            "chat rule `{field_name}` must not be empty"
        )));
    }
    if raw.chars().any(char::is_control) {
        return Err(ApiError::invalid(format!(
            "chat rule `{field_name}` must not contain control characters"
        )));
    }
    if raw.chars().count() > MAX_CHAT_RULE_PATTERN_CHARS {
        return Err(ApiError::invalid(format!(
            "chat rule `{field_name}` exceeds maximum length of {MAX_CHAT_RULE_PATTERN_CHARS} characters"
        )));
    }
    if let Err(err) = regex::Regex::new(raw) {
        return Err(ApiError::invalid(format!(
            "chat rule `{field_name}` is not a valid regular expression: {err}"
        )));
    }
    Ok(raw.to_string())
}

/// Validates and normalizes a single declarative chat-filter rule.
fn normalize_chat_rule_spec(mut rule: HudChatRuleSpec) -> ApiResult<HudChatRuleSpec> {
    let trimmed_id = rule.id.trim();
    if trimmed_id.is_empty() {
        return Err(ApiError::invalid("chat rule `id` must not be empty"));
    }
    rule.id = trimmed_id.to_string();
    rule.namespace = normalize_hud_namespace(rule.namespace, "chat rule")?;
    let mut normalized_channels = Vec::with_capacity(rule.channels.len());
    for channel in rule.channels {
        let trimmed = channel.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            return Err(ApiError::invalid(
                "chat rule `channels` entries must not be empty",
            ));
        }
        if !normalized_channels.contains(&trimmed) {
            normalized_channels.push(trimmed);
        }
    }
    rule.channels = normalized_channels;
    if let Some(ttl_ms) = rule.ttl_ms
        && !(MIN_CHAT_RULE_TTL_MS..=MAX_CHAT_RULE_TTL_MS).contains(&ttl_ms)
    {
        return Err(ApiError::invalid(format!(
            "chat rule `ttlMs` must be within [{MIN_CHAT_RULE_TTL_MS}, {MAX_CHAT_RULE_TTL_MS}] or null for persistent"
        )));
    }
    match &mut rule.matcher {
        HudChatRuleMatch::Line { pattern } => {
            *pattern = validate_chat_rule_pattern(pattern, "pattern")?;
        }
        HudChatRuleMatch::Block {
            start_pattern,
            end_pattern,
            idle_timeout_ms,
            max_lines,
        } => {
            *start_pattern = validate_chat_rule_pattern(start_pattern, "startPattern")?;
            if let Some(end) = end_pattern.as_mut() {
                *end = validate_chat_rule_pattern(end, "endPattern")?;
            }
            if !(MIN_CHAT_BLOCK_IDLE_TIMEOUT_MS..=MAX_CHAT_BLOCK_IDLE_TIMEOUT_MS)
                .contains(idle_timeout_ms)
            {
                return Err(ApiError::invalid(format!(
                    "chat rule `idleTimeoutMs` must be within [{MIN_CHAT_BLOCK_IDLE_TIMEOUT_MS}, {MAX_CHAT_BLOCK_IDLE_TIMEOUT_MS}]"
                )));
            }
            if let Some(limit) = *max_lines
                && !(1..=MAX_CHAT_BLOCK_LINES).contains(&limit)
            {
                return Err(ApiError::invalid(format!(
                    "chat rule `maxLines` must be within [1, {MAX_CHAT_BLOCK_LINES}]"
                )));
            }
        }
    }
    if let HudChatRuleAction::Style { prefix } = &mut rule.action {
        let Some(clean) = sanitize_single_line_label(
            Some(prefix.as_str()),
            MAX_CHAT_RULE_PREFIX_CHARS,
            "prefix",
        )?
        else {
            return Err(ApiError::invalid(
                "chat rule `style` action requires a non-empty `prefix`",
            ));
        };
        *prefix = clean;
    }
    Ok(rule)
}

/// Validates and normalizes a batch of declarative chat-filter rules.
pub fn normalize_chat_rules_request(
    req: HudChatRulesUpsertRequest,
) -> ApiResult<HudChatRulesUpsertRequest> {
    let rules = req
        .rules
        .into_iter()
        .map(normalize_chat_rule_spec)
        .collect::<ApiResult<Vec<_>>>()?;
    Ok(HudChatRulesUpsertRequest { rules })
}

/// Shared frontend hook implemented by both h3d and TUI (`ui.selection`, `ui.print`).
#[async_trait::async_trait]
pub trait ClientUiHook: Send + Sync {
    async fn get_selection(&self) -> ApiResult<Option<Guid>>;
    async fn set_selection(&self, guid: Option<Guid>) -> ApiResult<()>;
    async fn print(&self, req: UiPrintRequest) -> ApiResult<()>;
}

/// 3D HUD hook registered exclusively by h3d (`h3d.hud`); never stubbed by TUI.
#[async_trait::async_trait]
pub trait ClientHudHook: Send + Sync {
    async fn toast(&self, req: HudToastRequest) -> ApiResult<()>;
    async fn get_markers(&self) -> ApiResult<HudMarkersView>;
    async fn upsert_markers(&self, req: HudMarkersUpsertRequest) -> ApiResult<()>;
    async fn clear_markers(&self, namespace: Option<String>) -> ApiResult<()>;
    async fn get_waypoint(&self) -> ApiResult<Option<HudWaypointView>>;
    async fn set_waypoint(
        &self,
        waypoint: Option<HudWaypointInput>,
    ) -> ApiResult<Option<HudWaypointView>>;
    async fn get_status(&self) -> ApiResult<Option<HudStatusPanel>>;
    async fn set_status(&self, status: Option<HudStatusPanel>) -> ApiResult<()>;
    async fn get_bars(&self) -> ApiResult<HudBarsView>;
    async fn get_chat_rules(&self) -> ApiResult<HudChatRulesView>;
    async fn upsert_chat_rules(&self, req: HudChatRulesUpsertRequest) -> ApiResult<()>;
    async fn clear_chat_rules(&self, namespace: Option<String>) -> ApiResult<()>;
    async fn play_cue(&self, req: HudPlayCueRequest) -> ApiResult<()>;
    async fn capture_screenshot(&self, req: HudScreenshotRequest) -> ApiResult<ScreenshotView>;
}

/// Static reference catalogs already loaded by both h3d and TUI.
#[derive(Clone)]
pub struct StaticReferenceCatalogs {
    pub spells: Arc<SpellCatalog>,
    pub skills: Arc<SkillTable>,
    /// Retail component definitions for vendor restocking.
    pub spell_components: Arc<SpellComponentCatalog>,
    /// Optional static outdoor terrain source backing receding-horizon `path` macro
    /// routing beyond the resident 3x3 collision scene.
    pub terrain: Option<Arc<dyn holtburger_content::StaticTerrainSource>>,
}
