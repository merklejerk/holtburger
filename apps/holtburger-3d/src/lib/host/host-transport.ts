import type { ClientLocalMotionFeedback } from "../../client/session/host-contract";
import type { ClientLockFeedback } from "../../client/inventory/lock-feedback";
import type {
	SalvagePreviewResult,
	SalvageSubmitResult,
} from "../../client/inventory/salvage-state";
import type { PlayerVisualCapture } from "../../client/character/object-preview-contract";
import type { DeathLocationResult } from "../../client/combat/death-commands";
import type {
	ClientCombatOutcome,
	ClientSelfSpellResisted,
} from "../../client/session/host-contract";
import type { CharacterManagementState } from "../../client/session/host-contract";
import type {
	ContractsSnapshot,
	ContractMembershipChange,
} from "../../client/world/contracts-state";
import type { AllegianceSnapshot } from "../../client/social/allegiance-state";
import type { SquelchSnapshot } from "../../client/social/squelch-state";
import type { FriendsSnapshot } from "../../client/social/friends-state";
import type { PartySnapshot } from "../../client/social/party-state";
import type {
	HousingSnapshot,
	HousingCrystal,
	HousingPreviewResult,
	HousingPaymentResult,
	HousingManagementResult,
} from "../../client/housing/housing-contract";
import type { TradeSnapshot } from "../../client/inventory/trade-state";
import type {
	BarberSnapshot,
	BarberPreview,
} from "../../client/character/barber-state";
import type {
	VendorSnapshot,
	VendorResult,
	VendorPhase,
} from "../../client/inventory/vendor-state";
import type {
	SpellInspectionContext,
	SpellInspectionResult,
} from "../../client/magic/spells";
import type {
	ClientItemUseResult,
	ClientItemUseFinished,
	ClientLockedTarget,
	ClientItemUseTargetResult,
} from "../../client/inventory/item-use-sequence";
import type { ClientInventoryPreviewResult } from "../../client/inventory/inventory-state";
import type { ClientEntityDelta } from "../../client/world/entity-mirror";
import type {
	CharacterSheet,
	ProgressionEvaluation,
	ProgressionFeedback,
} from "../../client/character/character-sheet-contract";
import type { ObjectInspectionResult } from "../../client/inventory/object-inspection-contract";
import type {
	ClientBook,
	ClientBookOpened,
} from "../../client/inventory/book-reader";
import type { ObjectPreviewResult } from "../../client/character/object-preview-contract";
import type { DynamicEntityEvent } from "../game/runtime/dynamic-entity-feed";
import type { ExplorerFixedTickEnvelope } from "../../explorer/world/fixed-tick";
import type { PossessionEventOutcome } from "../../explorer/entities/entity-possession";
import type { HostPhysicalFlyFailure } from "../../explorer/camera/physical-fly-session";
import type { HostPhysicalFlyPath } from "../game/motion/host-physical-fly-path";
import type {
	RecallDestination,
	ClientCurrentState,
	ClientConnectionSample,
	ClientCombatMode,
	ClientCombatStatus,
	ClientDynamicScriptCue,
	ClientDynamicSoundCue,
	ClientExitRequested,
	ClientLifecycle,
	ClientLocalPlayerEstablished,
	ClientPresentationDiscontinuity,
	ClientCameraStartReceipt,
	ClientCameraTick,
	ClientPresentationTick,
	ClientChatMessage,
	ClientPlayerEntered,
	ClientVital,
	ClientActionFeedback,
	ClientServerText,
	ClientConfirmation,
	ClientEntityCombatObserved,
	ClientAppraisalFactsSettled,
	ClientSummonEnded,
	ClientCharacterMotionCapabilities,
	ClientCharacterMotionFeedback,
	ClientCharacterPreferences,
	ClientPreciseJumpEvaluation,
	ClientPreciseJumpTransactionFeedback,
	ClientEntitySelectionQueryResult,
	ClientApiState,
	ClientApiHudEvent,
	ClientAutomationMovementTargets,
} from "../../client/session/host-contract";

/** Bulk content commands sharing one connection-wide admission budget. */
const CONTENT_HOST_COMMAND_NAMES = [
	"load_character_creation_catalog",
	"resolve_character_creation_appearance",
	"resolve_character_creation_stats",
	"load_soul_emotes",
	"open_world_map",
	"read_world_map_tiles",
	"load_active_region_data",
	"load_landblock_source_batch",
	"load_landblock_profile",
	"load_sky_source",
	"load_winter_presentation_source",
	"load_texture_pixels",
	"prepare_ui_icons",
	"load_spell_references",
	"load_spell_components",
	"load_stat_icons",
	"load_animation",
	"load_setup_visual",
	"load_physics_script",
	"load_physics_script_table",
	"load_particle_emitter",
	"load_audio",
	"load_sound_table",
	"load_particle_meshes",
	"load_motion_table_closure",
] as const;

/** Content/status commands implemented by the shared host-content capability. */
const SHARED_HOST_COMMAND_NAMES = [
	"host_status",
	...CONTENT_HOST_COMMAND_NAMES,
] as const;

/** Derive admission policy from the command inventory rather than a second allowlist. */
export function isContentHostCommand(command: HostCommandName): boolean {
	return CONTENT_HOST_COMMAND_NAMES.some((name) => name === command);
}

/** Explorer-only commands; they are not accepted by a client-mode renderer. */
const EXPLORER_HOST_COMMAND_NAMES = [
	"start_physical_fly",
	"set_physical_fly_intent",
	"stop_physical_fly",
	"replace_simulation_interest",
	"start_simulation_interest_session",
	"explorer_catalog_capability",
	"search_explorer_weenies",
	"request_explorer_dynamic_entity_snapshot",
	"explorer_possession_motion_probe",
	"spawn_explorer_entity",
	"despawn_explorer_entity",
	"replace_explorer_entity_physics_state",
	"launch_explorer_entity",
	"relocate_explorer_entity",
	"set_explorer_entity_transform",
	"set_explorer_selected_entity",
	"possess_explorer_entity",
	"set_explorer_possession_intent",
	"queue_explorer_possession_event",
	"start_kinematic_boom",
	"set_kinematic_boom_intent",
	"set_kinematic_boom_clearance",
	"stop_kinematic_boom",
	"reset_explorer_entities",
	"apply_explorer_possession_yaw",
] as const;

/** Client lifecycle and movement commands; startup remains private to Electron main. */
const CLIENT_HOST_COMMAND_NAMES = [
	"client_performance",
	"examine_client_entity",
	"request_client_facts_appraisal",
	"cancel_client_appraisal",
	"read_client_book_page",
	"request_client_current_state",
	"refresh_client_housing",
	"query_client_housing_access",
	"search_client_housing",
	"preview_client_housing_payment",
	"submit_client_housing_payment",
	"submit_client_housing_management",
	"select_client_character",
	"create_client_character",
	"delete_client_character",
	"restore_client_character",
	"replace_client_drive",
	"queue_client_character_motion_event",
	"submit_client_party",
	"submit_client_friends",
	"abandon_client_contract",
	"submit_client_squelch",
	"submit_client_allegiance",
	"set_client_party_updates",
	"query_client_death_locations",
	"manage_client_corpse_consent",
	"set_client_corpse_permission",
	"set_client_corpse_consent",
	"kill_client_character",
	"send_client_chat",
	"teleport_client_to_map_position",
	"recall_client",
	"toggle_client_combat_mode",
	"set_client_combat_mode",
	"set_client_rest_posture",
	"cancel_client_rest_posture",
	"set_client_appearance_option",
	"set_client_gameplay_option",
	"read_client_component_targets",
	"read_client_spell_formulas",
	"set_client_component_targets",
	"cast_client_spell",
	"begin_client_combat_engagement",
	"update_client_combat_profile",
	"stop_client_combat_engagement",
	"query_client_entity_health",
	"preview_client_inventory",
	"preview_client_vendor",
	"submit_client_vendor",
	"submit_client_trade",
	"request_client_barber",
	"submit_client_inventory",
	"auto_merge_client_container",
	"close_client_container",
	"apply_client_equipment_set",
	"preview_client_salvage",
	"submit_client_salvage",
	"submit_client_item_use",
	"query_client_item_use_target",
	"query_client_spell_inspection",
	"evaluate_client_progression",
	"submit_client_progression",
	"set_client_character_title",
	"respond_to_client_confirmation",
	"start_client_camera",
	"set_client_camera_intent",
	"set_client_camera_clearance",
	"set_client_camera_mode",
	"set_client_entity_collision_disabled",
	"set_client_precise_jump_aim",
	"query_client_entity_selection_candidates",
	"commit_client_precise_jump",
	"cancel_client_precise_jump",
	"acknowledge_client_world_reveal",
	"stop_client_camera",
	"report_client_selected_entity",
	"report_client_navigation_waypoint",
	"report_client_hud_bars",
	"report_client_hud_markers_cleared",
	"set_client_api_enabled",
	"set_client_automation_paused",
	"send_client_api_message",
	"submit_client_api_screenshot",
	"logout_client",
	"disconnect_client",
] as const;

/** Client sidecar commands invoked exclusively by Electron Main (never allowlisted for renderer `host:invoke`). */
export const MAIN_ONLY_CLIENT_COMMAND_NAMES = [
	"query_client_live_api",
	"preview_client_live_api",
	"execute_client_live_api_command",
	"poll_client_live_api_events",
	"set_client_live_api_event_stream",
] as const;

/** One privileged client sidecar command invoked exclusively by Electron Main. */
export type MainOnlyHostCommandName =
	(typeof MAIN_ONLY_CLIENT_COMMAND_NAMES)[number];

/** One client-authority command accepted by the app-local host boundary. */
export type ClientHostCommandName = (typeof CLIENT_HOST_COMMAND_NAMES)[number];

/** One command accepted by the app-local host boundary. */
export type HostCommandName =
	| (typeof SHARED_HOST_COMMAND_NAMES)[number]
	| (typeof EXPLORER_HOST_COMMAND_NAMES)[number]
	| ClientHostCommandName;

/** Host compositions supported by the Electron shell and protocol diagnostics. */
export const HOST_MODES = ["explorer", "client"] as const;

/** Composed command inventories used by the renderer allowlist and its contract tests. */
export const MODE_COMMAND_NAMES = {
	explorer: [...SHARED_HOST_COMMAND_NAMES, ...EXPLORER_HOST_COMMAND_NAMES],
	client: [...SHARED_HOST_COMMAND_NAMES, ...CLIENT_HOST_COMMAND_NAMES],
} as const satisfies Record<HostMode, readonly HostCommandName[]>;

/** Complete command inventory; privileged client startup intentionally remains absent. */
export const HOST_COMMAND_NAMES = [
	...SHARED_HOST_COMMAND_NAMES,
	...EXPLORER_HOST_COMMAND_NAMES,
	...CLIENT_HOST_COMMAND_NAMES,
] as const;

/** Shared host events. The first shared content slice is request/response only. */
const SHARED_HOST_EVENT_NAMES = [] as const;

/** Explorer-only events; they are not published by a client-mode host. */
const EXPLORER_HOST_EVENT_NAMES = [
	"explorer-dynamic-entity",
	"explorer-fixed-tick",
	"explorer-possession-event-outcomes",
	"explorer-physical-fly-motion",
	"explorer-physical-fly-failure",
] as const;

/** Client lifecycle, focused presentation, and terminal events. */
const CLIENT_HOST_EVENT_NAMES = [
	"client-object-inspection-result",
	"client-book-opened",
	"client-book-updated",
	"client-object-preview-result",
	"client-current-state",
	"client-inventory-preview",
	"client-vendor-snapshot",
	"client-vendor-approached",
	"client-housing-updated",
	"client-housing-payment-preview",
	"client-housing-payment-finished",
	"client-housing-management-finished",
	"client-housing-crystal-received",
	"client-trade-snapshot",
	"client-barber-updated",
	"client-barber-preview",
	"client-vendor-result",
	"client-vendor-phase",
	"client-salvage-preview",
	"client-salvage-result",
	"client-item-use-result",
	"client-item-use-finished",
	"client-lock-feedback",
	"client-locked-target",
	"client-death-locations",
	"client-item-use-target-result",
	"client-spell-inspection-context",
	"client-spell-inspection-result",
	"client-state-resyncing",
	"client-entity-facts-changed",
	"client-entity-collision-disabled",
	"client-map-teleport-capability-changed",
	"client-recall-destinations-changed",
	"client-lifecycle-changed",
	"client-character-management-changed",
	"client-player-visual-capture-changed",
	"client-connection-updated",
	"client-character-motion-capabilities-updated",
	"client-character-motion-feedback",
	"client-local-movement-displaced",
	"client-precise-jump-evaluation",
	"client-precise-jump-transaction-feedback",
	"client-entity-selection-query-result",
	"client-local-player-established",
	"client-server-time-updated",
	"client-world-name-updated",
	"client-player-entered",
	"client-player-vitals-updated",
	"client-character-sheet-updated",
	"client-progression-evaluated",
	"client-progression-feedback",
	"client-player-spells-updated",
	"client-player-enchantments-updated",
	"client-character-preferences-updated",
	"client-party-updated",
	"client-friends-updated",
	"client-contracts-updated",
	"client-contract-membership-changed",
	"client-squelch-updated",
	"client-allegiance-updated",
	"client-social-motion-ready-updated",
	"client-local-motion-feedback",
	"client-combat-mode-updated",
	"client-combat-status-updated",
	"client-spell-cast-target-updated",
	"client-entity-combat-observed",
	"client-appraisal-facts-settled",
	"client-summon-ended",
	"client-chat-message",
	"client-combat-outcome",
	"client-self-spell-resisted",
	"client-action-feedback",
	"client-transient-string",
	"client-popup-string",
	"client-confirmation-updated",
	"client-dynamic-entity",
	"client-dynamic-script-cue",
	"client-dynamic-sound-cue",
	"client-camera-started",
	"client-camera",
	"client-presentation-tick",
	"client-presentation-discontinuity",
	"client-exit-requested",
	"client-api-state",
	"client-api-hud",
	"client-automation-movement-targets",
	"client-local-locomotion-active-changed",
] as const;

/** Client sidecar events intercepted exclusively in Electron Main (never forwarded to renderer). */
const MAIN_ONLY_CLIENT_EVENT_NAMES = [
	"client-api-chat-rules",
	"client-api-event",
] as const;

const MAIN_ONLY_CLIENT_EVENT_SET: ReadonlySet<string> = new Set(
	MAIN_ONLY_CLIENT_EVENT_NAMES,
);

/** Returns true when a sidecar event is owned exclusively by Electron Main and must never reach the renderer. */
export function isMainOnlyHostEvent(event: HostEventName): boolean {
	return MAIN_ONLY_CLIENT_EVENT_SET.has(event);
}

/** One renderer-visible client-authority event emitted by the app-local host boundary. */
export type ClientHostEventName = (typeof CLIENT_HOST_EVENT_NAMES)[number];

/** One event emitted by the app-local host boundary (including Main-intercepted events). */
export type HostEventName =
	| (typeof SHARED_HOST_EVENT_NAMES)[number]
	| (typeof EXPLORER_HOST_EVENT_NAMES)[number]
	| ClientHostEventName
	| (typeof MAIN_ONLY_CLIENT_EVENT_NAMES)[number];

/** Composed event inventories used by the Electron listener installation and diagnostics. */
export const MODE_EVENT_NAMES = {
	explorer: [...SHARED_HOST_EVENT_NAMES, ...EXPLORER_HOST_EVENT_NAMES],
	client: [
		...SHARED_HOST_EVENT_NAMES,
		...CLIENT_HOST_EVENT_NAMES,
		...MAIN_ONLY_CLIENT_EVENT_NAMES,
	],
} as const satisfies Record<HostMode, readonly HostEventName[]>;

/** Complete event inventory emitted by either mode. */
export const HOST_EVENT_NAMES = [
	...SHARED_HOST_EVENT_NAMES,
	...EXPLORER_HOST_EVENT_NAMES,
	...CLIENT_HOST_EVENT_NAMES,
	...MAIN_ONLY_CLIENT_EVENT_NAMES,
] as const;

/** Host composition selected before the renderer starts issuing requests. */
export type HostMode = "explorer" | "client";

/** Returns the command allowlist for one selected host mode. */
export function hostCommandNamesForMode(
	mode: HostMode,
): readonly HostCommandName[] {
	return MODE_COMMAND_NAMES[mode];
}

/** Returns the event allowlist for one selected host mode. */
export function hostEventNamesForMode(
	mode: HostMode,
): readonly HostEventName[] {
	return MODE_EVENT_NAMES[mode];
}

/** Payload map kept at the shell boundary so listeners cannot silently accept arbitrary events. */
export interface HostEventPayloadMap {
	"client-book-opened": ClientBookOpened;
	"client-book-updated": ClientBook;
	"client-object-inspection-result": ObjectInspectionResult;
	"client-object-preview-result": ObjectPreviewResult;
	"client-inventory-preview": ClientInventoryPreviewResult;
	"client-vendor-snapshot": VendorSnapshot;
	"client-vendor-approached": NonNullable<VendorSnapshot>;
	"client-housing-updated": HousingSnapshot;
	"client-housing-payment-preview": HousingPreviewResult;
	"client-housing-payment-finished": HousingPaymentResult;
	"client-housing-management-finished": HousingManagementResult;
	"client-housing-crystal-received": HousingCrystal;
	"client-trade-snapshot": TradeSnapshot;
	"client-barber-updated": BarberSnapshot;
	"client-barber-preview": BarberPreview;
	"client-vendor-result": VendorResult;
	"client-vendor-phase": VendorPhase;
	"client-salvage-preview": SalvagePreviewResult;
	"client-salvage-result": SalvageSubmitResult;
	"client-item-use-result": ClientItemUseResult;
	"client-item-use-finished": ClientItemUseFinished;
	"client-lock-feedback": ClientLockFeedback;
	"client-locked-target": ClientLockedTarget;
	"client-death-locations": DeathLocationResult;
	"client-item-use-target-result": ClientItemUseTargetResult;
	"client-spell-inspection-context": SpellInspectionContext;
	"client-spell-inspection-result": SpellInspectionResult;
	"explorer-dynamic-entity": DynamicEntityEvent;
	"explorer-fixed-tick": ExplorerFixedTickEnvelope;
	"explorer-possession-event-outcomes": readonly PossessionEventOutcome[];
	"explorer-physical-fly-motion": HostPhysicalFlyPath;
	"explorer-physical-fly-failure": HostPhysicalFlyFailure;
	"client-current-state": ClientCurrentState;
	"client-state-resyncing": null;
	"client-entity-facts-changed": ClientEntityDelta;
	"client-entity-collision-disabled": boolean;
	"client-map-teleport-capability-changed": boolean;
	"client-recall-destinations-changed": RecallDestination[];
	"client-lifecycle-changed": ClientLifecycle;
	"client-character-management-changed": CharacterManagementState;
	"client-player-visual-capture-changed": PlayerVisualCapture | null;
	"client-connection-updated": ClientConnectionSample;
	"client-character-motion-capabilities-updated": ClientCharacterMotionCapabilities | null;
	"client-character-motion-feedback": ClientCharacterMotionFeedback;
	"client-local-movement-displaced": null;
	"client-precise-jump-evaluation": ClientPreciseJumpEvaluation;
	"client-precise-jump-transaction-feedback": ClientPreciseJumpTransactionFeedback;
	"client-entity-selection-query-result": ClientEntitySelectionQueryResult;
	"client-local-player-established": ClientLocalPlayerEstablished;
	"client-server-time-updated": { time: number };
	"client-world-name-updated": { name: string };
	"client-player-entered": ClientPlayerEntered;
	"client-player-spells-updated": { spellIds: number[] };
	"client-player-enchantments-updated": unknown;
	"client-character-preferences-updated": ClientCharacterPreferences;
	"client-friends-updated": { friends: FriendsSnapshot | null };
	"client-contracts-updated": { contracts: ContractsSnapshot | null };
	"client-contract-membership-changed": ContractMembershipChange;
	"client-squelch-updated": { squelch: SquelchSnapshot | null };
	"client-allegiance-updated": { allegiance: AllegianceSnapshot };
	"client-party-updated": {
		party: PartySnapshot | null;
	};
	"client-social-motion-ready-updated": { ready: boolean };
	"client-local-motion-feedback": ClientLocalMotionFeedback;
	"client-combat-mode-updated": { mode: ClientCombatMode };
	"client-combat-status-updated": ClientCombatStatus;
	/** Non-self spell recipient, already resolved by the shared operation owner. */
	"client-spell-cast-target-updated": { target: number | null };
	"client-player-vitals-updated": {
		vitals: ClientVital[];
	};
	"client-character-sheet-updated": CharacterSheet | null;
	"client-progression-evaluated": {
		requestId: number;
		evaluations: ProgressionEvaluation[];
	};
	"client-progression-feedback": ProgressionFeedback;
	"client-chat-message": ClientChatMessage;
	"client-combat-outcome": ClientCombatOutcome;
	"client-self-spell-resisted": ClientSelfSpellResisted;
	"client-action-feedback": ClientActionFeedback;
	"client-transient-string": ClientServerText;
	"client-popup-string": ClientServerText;
	"client-confirmation-updated": {
		readonly confirmation: ClientConfirmation | null;
	};
	"client-entity-combat-observed": ClientEntityCombatObserved;
	"client-appraisal-facts-settled": ClientAppraisalFactsSettled;
	"client-summon-ended": ClientSummonEnded;
	"client-dynamic-entity": DynamicEntityEvent;
	"client-dynamic-script-cue": ClientDynamicScriptCue;
	"client-dynamic-sound-cue": ClientDynamicSoundCue;
	"client-camera-started": ClientCameraStartReceipt;
	"client-camera": ClientCameraTick;
	"client-presentation-tick": ClientPresentationTick;
	"client-presentation-discontinuity": ClientPresentationDiscontinuity;
	"client-exit-requested": ClientExitRequested;
	"client-api-state": ClientApiState;
	"client-api-hud": ClientApiHudEvent;
	"client-automation-movement-targets": ClientAutomationMovementTargets;
	"client-local-locomotion-active-changed": boolean;
}

/** Request values are validated by the host command handlers and remain opaque to the shell. */
export type HostCommandArguments =
	Readonly<Record<string, unknown>> | undefined;

/** One narrow, shell-neutral request/event boundary shared by every frontend capability adapter. */
export interface HostTransport {
	invoke(
		command: HostCommandName,
		args?: HostCommandArguments,
	): Promise<unknown>;
	listen<K extends keyof HostEventPayloadMap>(
		event: K,
		handler: (payload: HostEventPayloadMap[K]) => void,
	): Promise<() => void>;
}
