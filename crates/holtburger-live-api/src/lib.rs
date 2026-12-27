//! Shared Live Automation API engine and localhost REST/WebSocket/OpenAPI 3.1 server.

#[cfg(feature = "server")]
pub mod cli;
pub mod engine;
pub mod event_log;
pub mod hooks;
pub mod housing_views;
#[cfg(feature = "server")]
pub mod server;
pub mod sheet_views;
pub mod types;

#[cfg(feature = "server")]
pub use cli::{
    ApiCliCommand, ParsedApiCli, format_api_cli_help, parse_api_cli_args,
    render_default_api_cli_command,
};

pub use engine::{
    DiscoveryMetadataSnapshot, LiveApiConsumerGuard, LiveApiEngine, LiveApiEngineConfig,
};
pub use event_log::{DEFAULT_EVENT_POLL_LIMIT, EVENT_LOG_CAPACITY, EventLog, MAX_EVENT_POLL_LIMIT};
pub use hooks::{
    ApiError, ApiErrorCode, ApiResult, ClientHudHook, ClientUiHook, DEFAULT_MARKER_TTL_MS,
    DEFAULT_POLYLINE_LINE_WIDTH, HudActionBar, HudActionBarCell, HudActionBarCellContent,
    HudAudioCue, HudBarsView, HudChatRuleAction, HudChatRuleMatch, HudChatRuleSpec,
    HudChatRuleView, HudChatRulesUpsertRequest, HudChatRulesView, HudItemActionMode,
    HudLoadoutBinding, HudMarkerGeometry, HudMarkerSpec, HudMarkerView, HudMarkersUpsertRequest,
    HudMarkersView, HudPlayCueRequest, HudScreenshotRequest, HudSpellBar, HudSpellBarSlot,
    HudSpellBarTab, HudStatusPanel, HudToastLevel, HudToastRequest, HudWaypointInput,
    HudWaypointView, MAX_API_CHAT_RULES, MAX_API_MARKERS, MAX_MARKER_LABEL_CHARS,
    MAX_MARKER_TTL_MS, MAX_POLYLINE_LINE_WIDTH, MAX_RING_RADIUS_M, MAX_STATUS_CONTENT_CHARS,
    MAX_STATUS_TITLE_CHARS, MAX_WAYPOINT_LABEL_CHARS, MIN_MARKER_TTL_MS, MIN_POLYLINE_LINE_WIDTH,
    ScreenshotCameraView, ScreenshotView, StaticReferenceCatalogs, UiPrintRequest, UiPrintStyle,
    WorldPoint, normalize_chat_rules_request, normalize_hud_namespace, normalize_marker_namespace,
    normalize_marker_spec, normalize_markers_request, normalize_status_panel,
    resolve_waypoint_input, sanitize_single_line_label, validate_marker_color,
};
pub use housing_views::{
    HomeKnowledgeView, HousingAccessView, HousingCommandSpec, HousingCrystalInfoView,
    HousingManagementActionSpec, HousingManagementOutcomeView, HousingManagementResultView,
    HousingOwnership, HousingPaymentOutcomeView, HousingPaymentPreviewView,
    HousingPaymentPurposeSpec, HousingPaymentResultView, HousingPendingManagementView,
    HousingPendingPaymentView, HousingPreviewOperationSpec, HousingQueryOutcome, HousingSearchView,
    HousingView,
};
#[cfg(feature = "server")]
pub use server::discovery::{DiscoveryFile, DiscoveryRecord, default_instances_dir};
#[cfg(feature = "server")]
pub use server::{
    LiveApiServerBindConfig, LiveApiServerConfig, LiveApiServerHandle, attach_server,
    build_openapi, openapi_schema_hash, render_openapi_json, start_server,
};
pub use sheet_views::{
    CharacterSheetView, CharacterTitleOutcome, ContractsView, EnchantmentsView,
    MAX_PROGRESSION_PREVIEW_INTENTS, ProgressionCommandSpec, ProgressionEvaluationView,
    ProgressionFeedbackView, ProgressionOutcome, ProgressionPreview, ProgressionQuoteOutcomeView,
    ProgressionUnavailableView, StatTargetView,
};
pub use types::{
    ApiCommand, ApiEvent, ApiEventEnvelope, ApiEventTopic, ApiInfo, ApiPreviewRequest,
    ApiPreviewResponse, ApiQuery, AutoMergeOutcome, AutoMergeStatus, BookPageOutcome, BookPageView,
    BookView, CastSpellCommand, CellPortalView, CellTopologyView, CloseContainerOutcome,
    CommandRequest, CommandResponse, ContactStateView, DEFAULT_RECALL_WAIT_TIMEOUT_MS,
    DEFAULT_WAIT_TIMEOUT_MS, EntityDetail, EntityFilter, EntityPropertiesView, EntitySummary,
    EquipmentBindingSpec, EquipmentSetOutcome, EquipmentView, EventsPage, HudStatusView,
    IncomingCustomOpcodeEnvelope, IndoorPathFailureReason, IndoorPathPreview,
    InspectionSubjectKind, InventoryItemDeltaView, InventoryItemView, InventoryPreviewView,
    InventoryView, ItemUseCompletionView, ItemUseOutcome, JumpToPreview, LIVE_API_VERSION,
    LifecyclePhase, LifecyclePhaseView, MAX_DRIVE_PULSE_MS, MAX_WAIT_TIMEOUT_MS, MotionEventFrame,
    ObjectInspectionView, OutdoorAvoidZoneSpec, OutdoorCoordsView, OutdoorPathFailureReason,
    OutdoorPathPreview, OutgoingCustomOpcodeEnvelope, PortalTraversalKind, ProjectileSupplyView,
    RaycastPoint, RemovedInventoryItemView, SelfView, SkillDefinitionView, SocialView,
    SpellDefinitionView, UnknownEntityPropertiesView, VendorPreviewView, VendorTradeResultView,
    WaitPolicy, WaitUntil, WaypointView, WorldCellsView, WsClientFrame, WsServerFrame,
};
