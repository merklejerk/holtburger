/*
 * Generated from crates/holtburger-live-api/openapi.json (API v3.2.0).
 * Do not edit by hand; run `npm run generate:live-api-docs`.
 */

/** The direct stat/property heading affected by a modifier. */
export type AffectedStat = {
	key: number;
	kind: "attribute";
} | {
	key: number;
	kind: "vital";
} | {
	key: number;
	kind: "skill";
} | {
	key: ResistanceStat;
	kind: "resistance";
} | {
	key: number;
	kind: "intProperty";
} | {
	key: number;
	kind: "floatProperty";
} | {
	kind: "armor";
} | {
	kind: "damage";
} | {
	kind: "damageVariance";
} | {
	key: [number, number];
	kind: "other";
};

export type AllegianceCommandSpec = {
	kind: "query";
} | {
	kind: "swear";
	target: Guid;
} | {
	kind: "unswear";
	target: Guid;
};

/** One member entry in an allegiance hierarchy. */
export interface AllegianceMemberView {
	contributedXp: number;
	guid: Guid;
	level?: number | null;
	name: string;
	online: boolean;
	rank: number;
	title?: string | null;
}

/** Resolved allegiance hierarchy profile (`AllegianceView.profile`). */
export interface AllegianceProfileView {
	directVassals: AllegianceMemberView[];
	monarch?: AllegianceMemberView | null;
	name: string;
	patron?: AllegianceMemberView | null;
	rank: number;
	self?: AllegianceMemberView | null;
	totalDescendants: number;
	totalMembers: number;
}

/** Current allegiance snapshot (`SocialView.allegiance`). */
export interface AllegianceView {
	canSwear: boolean;
	playerGuid?: Guid | null;
	profile?: AllegianceProfileView | null;
	refreshing: boolean;
}

/** Unified mutation command accepted by `POST /v1/command`, `WS /v1/ws`, TUI V8 scripting, and `holtburger-3d` plugins. Flat commands carry their fields directly alongside `"kind"`. Sub-domain command unions (`chat`, `fellowship`, `allegiance`, `friends`, `squelch`, `corpse-consent`, `trade`) nest their tagged sub-command under `"action"`. */
export type ApiCommand = {
	guid: Guid;
	kind: "select-character";
} | {
	kind: "logout";
} | {
	accepted: boolean;
	kind: "respond-confirmation";
	requestId: number;
} | {
	action: ChatCommandSpec;
	kind: "chat";
} | {
	action: FellowshipCommandSpec;
	kind: "fellowship";
} | {
	action: AllegianceCommandSpec;
	kind: "allegiance";
} | {
	action: FriendsCommandSpec;
	kind: "friends";
} | {
	action: SquelchCommandSpec;
	kind: "squelch";
} | {
	action: CorpseConsentCommandSpec;
	kind: "corpse-consent";
} | {
	action: ProgressionCommandSpec;
	kind: "progression";
} | {
	kind: "set-character-title";
	titleId: number;
} | {
	kind: "suicide";
} | {
	kind: "enter-pk-lite";
} | {
	id: number;
	kind: "abandon-contract";
} | {
	changes: ComponentTargetChanges;
	character: Guid;
	kind: "set-component-targets";
} | {
	kind: "set-character-option";
	option: CharacterOption;
	value: boolean;
} | {
	kind: "set-combat-mode";
	mode: CombatModeSpec;
} | {
	kind: "begin-combat";
	profile: AttackProfileSpec;
	target: Guid;
} | {
	kind: "update-combat-profile";
	profile: AttackProfileSpec;
} | {
	kind: "stop-combat";
} | {
	aim: SpellCastAim;
	kind: "cast-spell";
	spellId: number;
} | {
	kind: "set-rest-posture";
	posture: RestPosture;
} | {
	kind: "cancel-rest-posture";
} | {
	destination: RecallDestination;
	kind: "recall";
} | {
	guid: Guid;
	kind: "use-entity";
	/** When `true`, bypasses local client-side `useCapability` pre-checks and sends the use packet anyway (the game server still enforces actual rules). */
	unrestricted?: boolean;
} | {
	/** When true, fetches background facts only without inspector output. */
	factsOnly?: boolean;
	guid: Guid;
	kind: "request-appraisal";
} | {
	guid: Guid;
	kind: "query-health";
} | {
	book: Guid;
	kind: "read-book-page";
	pageIndex: number;
} | {
	kind: "use-item";
	source: Guid;
	target?: Guid | null;
} | {
	items: Guid[];
	kind: "salvage";
	/** Optional explicit Ust GUID; discovers the first carried Ust when omitted. */
	tool?: Guid | null;
} | {
	/** Source identity; container transfers also accept accessible external contents. */
	item: Guid;
	kind: "inventory";
	/** User-selected target identity or equipment location. */
	target: InventoryTarget;
} | {
	bindings: EquipmentBindingSpec[];
	kind: "apply-equipment-set";
} | {
	container: Guid;
	kind: "auto-merge-container";
} | {
	guid: Guid;
	kind: "close-container";
} | {
	action: TradeRequest;
	kind: "trade";
} | {
	buys?: VendorLineSpec[];
	kind: "vendor-trade";
	/** Owned item GUIDs to sell (whole stacks). */
	sells?: Guid[];
	vendor: Guid;
} | {
	action: HousingCommandSpec;
	kind: "housing";
} | {
	goal: LocalSteeringGoal;
	kind: "steer";
	/** Optional overall safety timeout in milliseconds. */
	maxDurationMs?: number | null;
	/** Fail with `Stuck` if distance fails to decrease by >= 0.15m within this window. */
	stuckTimeoutMs?: number;
} | {
	kind: "stop-movement";
} | {
	/** Pulse duration in milliseconds (clamped to `[50, 5_000]`). */
	durationMs: number;
	gait?: Gait;
	kind: "drive-pulse";
	lateral?: LateralMotion | null;
	longitudinal?: LongitudinalMotion | null;
	turning?: Turn | null;
} | {
	/** Explicit AC heading in radians (`0 = West`, `PI/2 = North`, clockwise). */
	heading?: number | null;
	kind: "snap-facing";
	/** Visible entity GUID to turn toward. */
	target?: Guid | null;
	/** World position to turn toward. */
	targetPosition?: WorldPosition | null;
} | {
	/** Optional decoupled horizontal launch speed in m/s (from `JumpToPreview.horizontalSpeedOverride`). Requires explicit `power` to be set. */
	horizontalSpeedOverride?: number | null;
	kind: "jump-to";
	/** Optional walkable surface normal (e.g. from `raycast`); defaults to `(0, 0, 1)`. */
	normal?: Vector3 | null;
	/** Optional explicit jump power in `[0.001, 1.0]`; auto-solved when omitted. */
	power?: number | null;
	/** Target surface position (outdoor or indoor cell `WorldPosition`). */
	target: WorldPosition;
} | {
	guid?: Guid | null;
	kind: "set-selection";
} | {
	kind: "ui-print";
	/** Message text to display. In h3d, outdoor coordinates (e.g. `42.3N, 15.8E`) become clickable waypoint links and `[Label](0xHEX)` spans (1..=8 case-insensitive hex digits for a non-zero `u32`) become clickable entity selection tags. */
	message: string;
	style?: UiPrintStyle;
} | {
	/** Optional synthesized UI attention chime to play alongside this toast. */
	cue?: HudAudioCue | null;
	kind: "hud-toast";
	level?: HudToastLevel;
	message: string;
} | {
	kind: "hud-upsert-markers";
	markers: HudMarkerSpec[];
} | {
	kind: "hud-clear-markers";
	namespace?: string | null;
} | {
	kind: "hud-set-waypoint";
	waypoint?: HudWaypointInput | null;
} | {
	/** Basic markdown body (`**bold**`, `*italic*`, `__underline__`, `~~strikethrough~~`, `- ` bullets, `- [ ] ` / `- [x] ` checkboxes, `1. ` lists). Omit or pass `null` to clear and hide the panel. */
	content?: string | null;
	kind: "hud-set-status";
	/** Optional single-line heading shown in the status panel header. */
	title?: string | null;
} | {
	cue: HudAudioCue;
	kind: "hud-play-cue";
} | {
	kind: "hud-upsert-chat-rules";
	rules: HudChatRuleSpec[];
} | {
	kind: "hud-clear-chat-rules";
	namespace?: string | null;
} | {
	dataBase64: string;
	envelope: OutgoingCustomOpcodeKind;
	kind: "send-custom-opcode";
	opcode: number;
};

/** Structured API error returned by `LiveApiEngine`, REST routes, WebSocket responses, and V8 ops. */
export interface ApiError {
	code: ApiErrorCode;
	message: string;
}

export type ApiErrorCode = "forbidden_origin" | "forbidden_host" | "automation_paused" | "unsupported_capability" | "not_in_world" | "invalid_lifecycle_state" | "not_found" | "busy" | "invalid_request" | "timeout" | "runtime_unavailable" | "internal";

/** Semantic event payload stored in the `seq`-indexed ring buffer and pushed to subscribers. */
export type ApiEvent = {
	kind: "lifecycle-changed";
	lifecycle: LifecyclePhaseView;
} | {
	busy?: BusyOperationKind | null;
	kind: "busy-state-changed";
} | {
	error?: string | null;
	kind: "busy-operation-finished";
	operation: BusyOperationKind;
	succeeded: boolean;
	timedOut: boolean;
	weenieError?: string | null;
} | {
	confirmation?: ConfirmationView | null;
	kind: "confirmation-changed";
} | {
	/** Associated item GUID when the error originated from `InventoryServerSaveFailed`. */
	itemGuid?: Guid | null;
	kind: "error-notice";
	message: string;
	/** Origin of the error notice: `"wire"`, `"weenie"`, `"client"`, `"container"`, or `"chat"`. */
	source: string;
	weenieError?: string | null;
} | {
	item: Guid;
	kind: "inventory-item-examined";
} | {
	guid: Guid;
	kind: "world-container-closed";
} | {
	kind: "vitals-updated";
} | {
	kind: "enchantments-updated";
} | {
	kind: "spellbook-updated";
	spellIds: number[];
} | {
	kind: "character-sheet-updated";
} | {
	feedback: ProgressionFeedbackView;
	kind: "progression-feedback";
} | {
	guid: Guid;
	kind: "entity-spawned";
	name: string;
	wcid?: number | null;
} | {
	guid: Guid;
	kind: "entity-despawned";
} | {
	kind: "entity-facts-changed";
	removed: Guid[];
	upserted: Guid[];
} | {
	guid: Guid;
	healthFraction: number;
	kind: "entity-health-updated";
} | {
	factsOnly: boolean;
	guid: Guid;
	inspection?: ObjectInspectionView | null;
	kind: "appraisal-completed";
	reason?: string | null;
	status: AppraisalStatus;
} | {
	kind: "combat-mode-updated";
	mode: string;
} | {
	detail: CombatFeedbackDetail;
	kind: "combat-feedback";
} | {
	kind: "combat-status-updated";
	state: ClientCombatControlState;
	target?: Guid | null;
} | {
	kind: "spell-cast-target-updated";
	target?: Guid | null;
} | {
	kind: "item-use-finished";
	outcome: ItemUseCompletionView;
	sequence: number;
} | {
	kind: "salvage-submitted";
	outcome: SalvageSubmitOutcomeView;
	sequence: number;
} | {
	kind: "auto-merge-finished";
	outcome: AutoMergeOutcome;
} | {
	kind: "trade-updated";
	trade: TradeView;
} | {
	kind: "vendor-updated";
	vendor?: VendorView | null;
} | {
	kind: "vendor-trade-finished";
	result: VendorTradeResultView;
} | {
	housing: HousingView;
	kind: "housing-updated";
} | {
	crystal: HousingCrystalView;
	kind: "housing-crystal-opened";
} | {
	kind: "housing-payment-finished";
	result: HousingPaymentResultView;
} | {
	kind: "housing-management-finished";
	result: HousingManagementResult;
} | {
	channel: string;
	/** Raw retail/custom `ChatMessageType` numeric ID when originating from a typed server text message. */
	chatTypeId?: number | null;
	kind: "chat";
	message: string;
	speaker?: EventSpeaker | null;
} | {
	kind: "tell";
	message: string;
	speaker: EventSpeaker;
} | {
	channel: ChatChannelKind;
	kind: "channel-message";
	message: string;
	speaker: EventSpeaker;
} | {
	kind: "social-updated";
	section: string;
} | {
	finished: LocalNavigationFinished;
	kind: "navigation-finished";
} | {
	finished: TargetedJumpFinished;
	kind: "jump-finished";
} | {
	kind: "teleport-started";
	sequence: number;
} | {
	guid: Guid;
	kind: "forced-reposition";
	position: WorldPosition;
} | {
	guid?: Guid | null;
	kind: "selection-changed";
} | {
	kind: "waypoint-changed";
	waypoint?: HudWaypointView | null;
} | {
	kind: "status-changed";
	status?: HudStatusPanel | null;
} | {
	kind: "automation-paused-changed";
	paused: boolean;
} | {
	kind: "user-message";
	text: string;
} | {
	book: BookView;
	guid: Guid;
	kind: "book-opened";
	name: string;
} | {
	book: BookView;
	guid: Guid;
	kind: "book-page-updated";
} | {
	cause: SummonEndCause;
	guid: Guid;
	kind: "summon-ended";
	owner: Guid;
} | {
	guid: Guid;
	kind: "sound-cue";
	soundId: number;
	volume: number;
} | {
	dataBase64: string;
	envelope: IncomingCustomOpcodeKind;
	kind: "custom-opcode";
	opcode: number;
};

/** Ordered event envelope returned by `GET /v1/events` and pushed on `WS /v1/ws`. */
export interface ApiEventEnvelope {
	event: ApiEvent;
	seq: number;
	timestampMs: number;
	topic: ApiEventTopic;
}

/** Subscription topics for `GET /v1/events` and `WS /v1/ws`. */
export type ApiEventTopic = "lifecycle" | "busy" | "confirmations" | "errors" | "vitals" | "enchantments" | "spellbook" | "character_sheet" | "entities_lifecycle" | "entities_facts" | "entities_health" | "appraisal" | "books" | "combat" | "magic" | "crafting" | "inventory" | "trade" | "vendor" | "housing" | "chat" | "social" | "movement" | "selection" | "hud" | "audio" | "automation" | "custom_opcodes";

/** Top-level metadata returned by `GET /v1/info`. */
export interface ApiInfo {
	accountName: string;
	apiVersion: string;
	automationPaused: boolean;
	capabilities: string[];
	characterGuid?: Guid | null;
	characterName?: string | null;
	client: string;
	/** Whether physical dynamic-entity obstruction (doors/creatures) is active for local movement. */
	entityCollisionEnabled: boolean;
	latestEventSeq: number;
	/** Coarse lifecycle phase string (`"in-world"`, `"portal-space"`, etc.), unified with discovery records. */
	lifecycle: LifecyclePhase;
	/** Full tagged lifecycle payload carrying phase-specific metadata (e.g. character slots or portal cause). */
	lifecycleDetail: LifecyclePhaseView;
	/** Core movement composition policy (`"physical"` for 3D swept collision/jumps, `"navigation"` for reduced point-containment noclip). */
	movementPolicy: MovementPolicyView;
	/** Deterministic 16-hex-char fingerprint of the canonicalized OpenAPI 3.1 contract (matches `GET /v1/openapi.json`'s `ETag`). Changes automatically whenever any route, command, preview, event, or schema field changes. */
	schemaHash?: string | null;
	worldGeneration: number;
	worldName?: string | null;
}

/** Synchronous read-only world preview requests served by `POST /v1/preview`. */
export type ApiPreviewRequest = {
	kind: "item-use-target";
	source: Guid;
	target: Guid;
} | {
	items: Guid[];
	kind: "salvage";
	tool?: Guid | null;
} | {
	buys?: VendorLineSpec[];
	/** Top up the draft from the active character's saved component targets. */
	fill?: VendorFillOptions | null;
	kind: "vendor";
	/** Owned item GUIDs to sell (whole stacks). */
	sells?: Guid[];
	vendor: Guid;
} | {
	kind: "spell-inspection";
	spellId: number;
} | {
	intents: ProgressionCommandSpec[];
	kind: "progression";
} | {
	/** Source identity; container transfers also accept accessible external contents. */
	item: Guid;
	kind: "inventory";
	/** User-selected target identity or equipment location. */
	target: InventoryTarget;
} | {
	crystal: Guid;
	items?: Guid[];
	kind: "housing-payment";
	operation?: HousingPreviewOperation;
	purpose: HousingPaymentPurpose;
} | {
	/** When `true`, also tests ray occlusion against solid closed dynamic doors. */
	includeDynamicDoors?: boolean;
	kind: "raycast";
	rays: RaycastSpec[];
} | {
	/** Sweep start position (defaults to the local player's position). */
	from?: WorldPosition | null;
	/** Optional vertical offset in meters added to both `from.coords.z` and `to.coords.z` (must be finite and in `[-5.0, 10.0]`). Overrides the default `+0.5m` lift on an omitted `from` so both endpoints share the exact same lift above feet elevation. */
	heightOffset?: number | null;
	kind: "sphere-sweep";
	/** Sphere radius in meters (default `0.35`; must be finite and in `(0.01, 5.0]`). */
	radius?: number | null;
	/** Sweep target position. */
	to: WorldPosition;
} | {
	/** When `true` (default `false`), an outdoor caller targeting an indoor entity may stop at an exterior walkable point within `arrivalRadius` when the target cell (or a 1–2 hop portal neighbor) exposes an exterior service window with clear chest-height static LOS. */
	allowWindowReach?: boolean;
	/** Optional horizontal arrival tolerance in meters around `to` (default `1.0`; finite in `[0.0, 8.0]`) — useful for behind-counter vendors or solid props/chests. */
	arrivalRadius?: number | null;
	/** Optional indoor EnvCell GUIDs (`0..=256`) to exclude from indoor routing. */
	avoidCellIds?: Guid[] | null;
	/** When `true` (default), avoids currently visible/retained non-target world portal trigger zones (portals covering `to` are automatically exempted). */
	avoidPortals?: boolean;
	/** Optional circular hazard/mob avoidance zones (`0..=64`) applied at query time. */
	avoidPositions?: PathAvoidZoneSpec[] | null;
	/** Optional indoor EnvCell GUID corridor (`1..=256`) constraining indoor search. */
	corridorCellIds?: Guid[] | null;
	/** Start position (defaults to the local player's position). May be indoor or outdoor. */
	from?: WorldPosition | null;
	/** When `true` (default), treats currently visible/retained solid closed dynamic doors as obstacles (routing around open detours first, or reporting `blockedByDoor` when all routes pass through a closed door). */
	includeDynamicDoors?: boolean;
	kind: "path";
	/** Maximum vertical drop (meters) allowed across authored indoor drop portals (default `0.0`, walkable-only; finite in `[0.0, 12.0]`). */
	maxDropHeight?: number | null;
	/** Minimum upward walkable surface normal Z (default retail `0.66417414`; finite in `(0.0, 1.0]`). */
	minSlopeNormalZ?: number | null;
	/** Target position anywhere in the resident scene or outdoors within `8192m`. */
	to: WorldPosition;
} | {
	/** Printed AC outdoor map coordinates (e.g. `"42.3N, 15.8E"` or `"12.5S 8.2W"`). */
	coords?: string | null;
	kind: "outdoor-coords";
	/** Outdoor `WorldPosition` to convert to AC map coordinates. */
	position?: WorldPosition | null;
} | {
	/** Optional hypothetical grounded takeoff position (defaults to the local player's live pose). Enables verifying multi-hop ledge-to-ledge jump chains before taking the first jump. */
	from?: WorldPosition | null;
	/** When `true`, returns sampled `WorldPosition` points along the collision-simulated trajectory. */
	includeTrajectory?: boolean;
	kind: "jump-to";
	/** Optional walkable surface normal (e.g. from `raycast`); defaults to `(0, 0, 1)`. */
	normal?: Vector3 | null;
	/** Optional explicit jump power in `[0.001, 1.0]`; when omitted, auto-solves the lowest verified arc. */
	power?: number | null;
	/** Target surface position (outdoor or indoor cell `WorldPosition`). */
	target: WorldPosition;
} | {
	/** Optional indoor EnvCell GUIDs (`1..=64`, same landblock as `center`) to scan directly (for example, all cells in a vertical shaft). When omitted, scans resident geometry within `radius` around `center`. */
	cellIds?: Guid[] | null;
	/** Reference origin for radial/vertical windowing and distance sorting (defaults to the local player's current position). */
	center?: WorldPosition | null;
	/** When `true`, pre-filters pads by ballistic jump range and runs the collision-backed `jump-to` solver from `from` (defaults to the player's current pose) to populate `jump`. */
	checkJumpReachable?: boolean;
	/** Horizontal standing clearance radius in meters verified above each pad (default `0.35`; finite in `[0.15, 1.0]`). */
	clearanceRadius?: number | null;
	/** Optional hypothetical grounded takeoff position used when `checkJumpReachable: true` (defaults to the local player's live pose). */
	from?: WorldPosition | null;
	kind: "walkable-surfaces";
	/** Maximum clustered pads returned, sorted by ascending 3D distance from `center` (default `64`; `1..=256`). */
	limit?: number | null;
	/** Optional maximum Z offset relative to `center.coords.z` (meters). */
	maxZOffset?: number | null;
	/** Optional minimum Z offset relative to `center.coords.z` (meters). */
	minZOffset?: number | null;
	/** Planar search radius in meters when `cellIds` is omitted (default `15.0`; finite in `[1.0, 48.0]`). */
	radius?: number | null;
};

/** Discriminated union of responses returned by `POST /v1/preview` and WS `preview` requests. */
export type ApiPreviewResponse = {
	kind: "item-use-target";
} & ItemUseTargetPreview | {
	kind: "salvage";
	outcome: SalvagePreview;
} | {
	kind: "vendor";
} & VendorPreviewView | {
	kind: "spell-inspection";
	outcome: SpellInspectionPreview;
} | {
	kind: "progression";
} & ProgressionPreview | {
	kind: "inventory";
	outcome: InventoryPreviewView;
} | {
	kind: "housing-payment";
	outcome: HousingPreviewOutcome;
} | {
	kind: "raycast";
} & RaycastPreview | {
	kind: "sphere-sweep";
} & SphereSweepPreview | {
	kind: "path";
} & PathPreview | {
	kind: "outdoor-coords";
} & OutdoorCoordsPreview | {
	kind: "jump-to";
} & JumpToPreview | {
	kind: "walkable-surfaces";
} & WalkableSurfacesPreview;

/** Unified read query enum shared by WebSocket (`WS /v1/ws`) and V8 scripting (`op_query`). */
export type ApiQuery = {
	kind: "info";
} | {
	kind: "characters";
} | {
	kind: "self-state";
} | {
	kind: "character-sheet";
} | {
	kind: "enchantments";
} | {
	kind: "spellbook";
} | {
	kind: "recalls";
} | {
	kind: "character-options";
} | {
	kind: "component-targets";
} | {
	kind: "death-locations";
} | {
	filter?: EntityFilter;
	kind: "entities";
} | {
	guid: Guid;
	includeProperties?: boolean;
	kind: "entity-detail";
} | {
	kind: "inventory";
} | {
	kind: "equipment";
} | {
	kind: "combat";
} | {
	kind: "trade";
} | {
	kind: "vendor";
} | {
	kind: "housing";
} | {
	kind: "social";
} | {
	kind: "selection";
} | {
	kind: "waypoint";
} | {
	kind: "hud-markers";
} | {
	kind: "hud-status";
} | {
	kind: "hud-bars";
} | {
	kind: "hud-chat-rules";
} | {
	kind: "world-cells";
	landblock?: Guid | null;
} | {
	/** Restrict results to spells for which the active character currently carries all effective formula components (accounting for foci, infused augmentations, and prismatic tapers). */
	hasComponents?: boolean;
	/** Restrict results to these spell IDs. */
	ids?: number[] | null;
	/** Include the active character's effective formula. */
	include?: SpellInclude | null;
	kind: "content-spells";
	/** Restrict results to spells known by the active character. */
	known?: boolean;
	/** Case-insensitive magic school substring. */
	school?: string | null;
	/** Case-insensitive spell name substring. */
	search?: string | null;
} | {
	id: number;
	include?: SpellInclude | null;
	kind: "content-spell";
} | {
	kind: "content-spell-components";
	search?: string | null;
} | {
	kind: "content-skills";
};

/** Settlement outcome of `request-appraisal`. */
export interface AppraisalOutcome {
	factsOnly: boolean;
	guid: Guid;
	inspection?: ObjectInspectionView | null;
	reason?: string | null;
	status: AppraisalStatus;
}

/** Flattened outcome status of an appraisal (`request-appraisal` / `AppraisalCompleted`). */
export type AppraisalStatus = "facts-only" | "ready" | "rejected" | "missing" | "unavailable";

/** Resolved semantic classification of a server `AttackDone` event. */
export type AttackDoneOutcomeView = "repeat-ready" | "sequence-ended" | "interrupted" | "failed";

export type AttackHeightSpec = "low" | "medium" | "high";

export type AttackProfileSpec = {
	height: AttackHeightSpec;
	kind: "melee";
	/** Swing power fraction in `[0.0, 1.0]`. */
	power: number;
} | {
	/** Aim accuracy fraction in `[0.0, 1.0]`. */
	accuracy: number;
	height: AttackHeightSpec;
	kind: "missile";
};

/** Detailed modifier breakdown for an attribute. */
export interface AttributeBreakdownView {
	finalization: StatFinalizationView;
	modifiers: ModifierBreakdownView;
}

/** Evaluated sum-of-attributes formula contributing to a vital or skill. */
export interface AttributeFormulaBreakdownView {
	baseBeforeRounding: number;
	baseResult: number;
	divisor: number;
	effectiveBeforeRounding: number;
	effectiveResult: number;
	first: FormulaAttributeInputView;
	second?: FormulaAttributeInputView | null;
}

export type AttributeType = "StrengthAttr" | "EnduranceAttr" | "QuicknessAttr" | "CoordinationAttr" | "FocusAttr" | "SelfAttr";

/** Settlement outcome of `auto-merge-container`. */
export interface AutoMergeOutcome {
	/** Present when `status == "completed"`; distinguishes a no-op from transfers freeing zero slots. */
	changed?: boolean | null;
	/** Present when `status` is `"rejected"` or `"stopped"`. */
	reason?: string | null;
	/** Merged source stacks removed from inventory during this merge (`settled` command response). */
	removedItems?: RemovedInventoryItemView[];
	slotsFreed: number;
	status: AutoMergeStatus;
	/** Surviving stacks whose quantity changed during this merge (`settled` command response). */
	updatedItems?: InventoryItemDeltaView[];
}

/** Terminal status of `auto-merge-container` / `ApiEvent::AutoMergeFinished`. */
export type AutoMergeStatus = "completed" | "rejected" | "stopped";

/** Settlement outcome of `read-book-page`. */
export interface BookPageOutcome {
	authorName: string;
	book: Guid;
	error?: string | null;
	pageIndex: number;
	text?: string | null;
}

/** One page entry inside a book, note, or scroll (`EntityDetail.book.pages`). */
export interface BookPageView {
	authorName: string;
	/** Zero-based page index accepted by `read-book-page`. */
	index: number;
	/** Page body text once fetched (`null` when only page metadata has arrived so far). */
	text?: string | null;
}

/** Authoritative book, note, or scroll contents populated after opening (`use-entity` / `use-item`). */
export interface BookView {
	authorName?: string | null;
	inscription?: string | null;
	pageCount: number;
	pages: BookPageView[];
}

export type BusyOperationKind = "use" | "use-with-target" | "spell-cast" | "buy" | "sell" | "housing-purchase" | "housing-maintenance" | "housing-management" | "recall";

/** Settlement outcome of a busy operation (`use-entity`, `cast-spell`, `recall`, `salvage`, etc.). */
export interface BusyOperationOutcome {
	error?: string | null;
	/** Present and `true` when `use-entity` failed because the target door or container is locked. */
	locked?: boolean | null;
	/** Server system/portal messages observed while this busy operation was in flight. */
	messages?: string[];
	/** Present when `use-entity` targeted a closed world container (chest or corpse): `true` if the container opened (`InventoryView.openWorldContainer == guid`), `false` if the server refused or did not open it. */
	openedContainer?: boolean | null;
	operation: BusyOperationKind;
	succeeded: boolean;
	teleported?: boolean | null;
	timedOut: boolean;
	/** Protocol refusal variant name when the server rejected the operation with a `WeenieError` (for example `"YouMustCompleteQuestToUsePortal"` or `"YoureTooBusy"`). */
	weenieError?: string | null;
}

/** One portal connecting an indoor EnvCell to an adjacent cell or the outdoor surface. */
export interface CellPortalView {
	/** Geometric centroid of the portal aperture polygon in landblock-local coordinates. */
	center: Vector3;
	/** Downward vertical drop distance in meters when `traversal == "drop"`, allowing callers to distinguish safe short hops from tall pit drops. Omitted for `"walk"` and `"none"`. */
	dropHeight?: number | null;
	/** Walkable threshold point projected onto the doorway sill (`center.x`, `center.y`, `minZ + 0.15`). */
	floorCenter: Vector3;
	/** Vertical height span (`maxZ - minZ`) of the portal aperture in meters. */
	height: number;
	/** Unit horizontal XY vector `(nx, ny, 0.0)` pointing from the outdoor threshold *into* this indoor EnvCell when `isOutdoor == true` (allowing callers to step `1.5-3.0m` inside along `floorCenter + inwardNormal * d` even for thin entrance frames). Omitted for indoor-to-indoor portals and purely vertical roof shafts. */
	inwardNormal?: Vector3 | null;
	/** True when this doorway exits to the outdoor landblock surface (`otherCellId` is `null`). */
	isOutdoor: boolean;
	/** Minimum Z elevation among the portal aperture vertices (sill elevation). */
	minZ: number;
	/** Target indoor EnvCell GUID in the same landblock, or `null` when `isOutdoor` is `true`. */
	otherCellId?: Guid | null;
	/** Derived traversal classification (`"walk"`, `"drop"`, `"ledge"`, or `"none"`) combining aperture dimensions with floor-continuity probing in the resident collision scene. */
	traversal: PortalTraversalKind;
	/** Ordered doorway polygon corners in landblock-local coordinates. */
	vertices: Vector3[];
	/** True strictly when `traversal == "walk"` (continuous floor within step-up/step-down tolerance so `steer` can cross without hitting ledge edge protection). Drop-offs (`"drop"`), windows, transom slivers, and ceiling shafts report `false`. */
	walkable: boolean;
	/** Maximum horizontal width span of the portal aperture in meters. */
	width: number;
}

/** One indoor EnvCell's origin, visibility links, and doorway portals (`GET /v1/world/cells`). */
export interface CellTopologyView {
	cellId: Guid;
	/** Verified walkable interior floor point inside this cell (`null` for floorless air/shaft cells). Prefer this over `origin` when targeting `path`, since `origin` can sit inside solid rock on curved cave elbows, mid-air over pits, or outside thin archways. */
	floorPoint?: Vector3 | null;
	origin: Vector3;
	portals: CellPortalView[];
	seenOutside: boolean;
	visibleCells: Guid[];
}

/** One primary character attribute (`CharacterSheetView.attributes`). */
export interface CharacterAttributeView {
	attrType: AttributeType;
	base: number;
	breakdown: AttributeBreakdownView;
	current: number;
	/** Maximum XP ranks allowed by the portal XP table (190 in vanilla EoR). */
	maxRanks: number;
	/** Cumulative total XP required to reach `ranks + 1` (subtract `spentXp` for remaining XP), or `null` at cap. */
	nextRankXp?: number | null;
	ranks: number;
	spentXp: number;
	start: number;
}

/** Complete character-information facts for the active player. */
export interface CharacterInfo {
	/** Total played age in seconds, when reported by the server. */
	ageSeconds?: number | null;
	augmentations: StandardAugmentationEntry[];
	/** Chess rating (`PropertyInt::ChessRank`, defaulting to `DEFAULT_CHESS_RANK`). */
	chessRank: number;
	/** Unix timestamp (seconds) when the character was created, when reported by the server. */
	creationTimestamp?: number | null;
	/** Total recorded character deaths. */
	deaths: number;
	/** Qualitative resistance and regeneration ratings derived from Strength and Endurance. */
	endurance: EnduranceRating;
	/** Enlightenment rank count. */
	enlightenment: number;
	/** Legacy fishing skill (`PropertyInt::FakeFishingSkill`). */
	fishingSkill: number;
	luminanceAugmentations: LuminanceAugmentationEntry[];
	masteries: CharacterMasteries;
}

export interface CharacterLevelInfo {
	availableLuminance: string;
	currentXp: string;
	level: number;
	nextLevelXp: string;
	unspentSkillPoints: number;
	unspentXp: string;
	xpForNextLevel: string;
	xpIntoLevel: string;
}

/** Character mastery slots. */
export interface CharacterMasteries {
	melee?: MeleeMastery | null;
	ranged?: RangedMastery | null;
	summoning?: SummoningMastery | null;
}

export type CharacterOption = "AutoRepeatAttacks" | "IgnoreAllegianceRequests" | "IgnoreFellowshipRequests" | "IgnoreAllTradeRequests" | "DisableMostWeatherEffects" | "AlwaysDaylightOutdoors" | "LetOtherPlayersGiveYouItems" | "KeepCombatTargetsInView" | "Display3dTooltips" | "AttemptToDeceiveOtherPlayers" | "RunAsDefaultMovement" | "StayInChatModeAfterSendingMessage" | "AdvancedCombatInterface" | "AutoTarget" | "VividTargetingIndicator" | "ShareFellowshipExpAndLuminance" | "AcceptCorpseLootingPermissions" | "ShareFellowshipLoot" | "AutomaticallyAcceptFellowshipRequests" | "SideBySideVitals" | "ShowCoordinatesByTheRadar" | "DisplaySpellDurations" | "DisableHouseRestrictionEffects" | "DragItemToPlayerOpensTrade" | "ShowAllegianceLogons" | "UseChargeAttack" | "UseCraftingChanceOfSuccessDialog" | "ListenToAllegianceChat" | "AllowOthersToSeeYourDateOfBirth" | "AllowOthersToSeeYourAge" | "AllowOthersToSeeYourChessRank" | "AllowOthersToSeeYourFishingSkill" | "AllowOthersToSeeYourNumberOfDeaths" | "DisplayTimestamps" | "SalvageMultipleMaterialsAtOnce" | "ListenToGeneralChat" | "ListenToTradeChat" | "ListenToLFGChat" | "ListenToRoleplayChat" | "AppearOffline" | "AllowOthersToSeeYourNumberOfTitles" | "UseMainPackAsDefaultForPickingUpItems" | "LeadMissileTargets" | "UseFastMissiles" | "FilterLanguage" | "ConfirmUseOfRareGems" | "ListenToSocietyChat" | "ShowYourHelmOrHeadGear" | "DisableDistanceFog" | "UseMouseTurning" | "ShowYourCloak" | "LockUI" | "ListenToPKDeathMessages" | "CharacterOptions1Default" | "CharacterOptions2Default";

/** Server-stored character preference flags (`GET /v1/self/options`). */
export interface CharacterOptionsView {
	/** Boolean value of every server-stored `CharacterOption` (keys match `set-character-option`). */
	options: Record<string, boolean>;
	/** Raw `CharacterOptions1` bitmask from `PlayerDescription`. */
	options1Mask: number;
	/** Raw `CharacterOptions2` bitmask from `PlayerDescription`. */
	options2Mask: number;
}

/** Complete character sheet snapshot (`GET /v1/self/sheet`). */
export interface CharacterSheetView {
	armor: number;
	attributes: CharacterAttributeView[];
	character: Guid;
	guardedTargets: StatTargetView[];
	info: CharacterInfo;
	level: CharacterLevelInfo;
	/** Maximum luminance capacity as a decimal string when known. */
	maximumLuminance?: string | null;
	name?: string | null;
	resistances: Resistances;
	skills: CharacterSkillView[];
	title?: string | null;
	titleSelection?: ClientCharacterTitleSelection | null;
	vitae: number;
	vitals: CharacterVitalView[];
}

/** One character skill row (`CharacterSheetView.skills`). */
export interface CharacterSkillView {
	availableInEor: boolean;
	description?: string | null;
	stat: SkillStatView;
}

/** Effective spell formula bound to the character used to evaluate it. */
export type CharacterSpellFormulaView = {
	/** Character GUID to carry into component target edits, when a character is available. */
	character?: Guid | null;
} & ({
	kind: "pending";
} | {
	/** Ordered effective formula slots as component IDs, including trailing zeros. */
	components: number[];
	/** Resolved ingredients when a component catalog is available. */
	ingredients?: SpellIngredientView[] | null;
	kind: "ready";
} | {
	detail: string;
	kind: "failed";
});

/** Settlement outcome of `set-character-title`. */
export interface CharacterTitleOutcome {
	error?: string | null;
	succeeded: boolean;
	titleId: number;
}

/** One character vital pool (`CharacterSheetView.vitals`). */
export interface CharacterVitalView {
	base: number;
	breakdown: VitalBreakdownView;
	buffedMax: number;
	current: number;
	/** Maximum XP ranks allowed by the portal XP table (196 in vanilla EoR). */
	maxRanks: number;
	/** Cumulative total XP required to reach `ranks + 1` (subtract `spentXp` for remaining XP), or `null` at cap. */
	nextRankXp?: number | null;
	ranks: number;
	spentXp: number;
	start: number;
	vitalType: VitalType;
}

/** Sendable channel destinations; notifications and unknown receive IDs cannot be submitted. */
export type ChatChannelDestination = "fellowship" | "allegiance" | "allegiance-broadcast" | "vassals" | "patron" | "monarch" | "co-vassals" | "general" | "trade" | "lfg" | "roleplay" | "society" | "olthoi";

export type ChatChannelKind = "fellowship" | "allegiance" | "vassals" | "patron" | "monarch" | "co-vassals" | "general" | "trade" | "lfg" | "roleplay" | "society" | "society-eldrytch-web" | "society-radiant-blood" | "olthoi" | "unknown" | "fellowship-broadcast" | "allegiance-broadcast" | "society-celestial-hand";

/** Outgoing in-game chat action. In h3d clients (including recipients), outdoor coordinates (e.g. `42.3N, 15.8E`) render as clickable waypoints and `[Label](0xHEX)` spans (1..=8 case-insensitive hex digits for a non-zero `u32`) render as clickable entity selection tags; other clients display plain text. */
export type ChatCommandSpec = {
	kind: "say";
	message: string;
} | {
	kind: "tell";
	message: string;
	target: ChatTellTarget;
} | {
	channel: ChatChannelDestination;
	kind: "channel";
	message: string;
} | {
	kind: "emote";
	message: string;
} | {
	kind: "soul-emote";
	token: string;
} | {
	command: string;
	kind: "server-command";
};

/** Authoritative speaker category derived from the protocol sender GUID when available. */
export type ChatSpeakerKind = "player" | "non-player" | "unknown";

/** Address carried by a tell intent; NPC identity must survive selection changes and replies. */
export type ChatTellTarget = {
	kind: "player";
	name: string;
} | {
	guid: Guid;
	kind: "npc";
	name: string;
};

/** Existing-character identity needed by the first-cut selection screen. */
export interface ClientCharacterSummary {
	/** Server deletion timestamp; zero denotes an active character. */
	deleteTime: number;
	/** Server-assigned character identity used for world entry. */
	guid: Guid;
	/** Server-provided character name. */
	name: string;
	/** Stable ordinal in the server-provided character list. */
	slot: number;
}

/** One earned title with optional localized content; unknown IDs remain selectable. */
export interface ClientCharacterTitle {
	/** Server-reported title identity. */
	id: number;
	/** Localized name, absent when content does not resolve this ID. */
	name?: string | null;
}

/** Complete title-selection facts, absent until the initial registry is received. */
export interface ClientCharacterTitleSelection {
	/** Earned title entries, with presentation ordering left to the frontend. */
	entries: ClientCharacterTitle[];
	/** Current server selection or optimistic selection; zero denotes none. */
	selectedId: number;
}

/** Coarse lifecycle exposed to presentation without leaking reducer bookkeeping. */
export type ClientCombatControlState = "idle" | "charging" | "waiting-for-readiness" | "active" | "retiring";

/** Replacement activation causes proven by the protocol/retail trace. */
export type ClientWorldActivationCause = "initial-entry" | "teleport";

/** Settlement outcome of `close-container`. */
export interface CloseContainerOutcome {
	guid: Guid;
	/** `"closed"`, `"already-closed"`, or `"aborted"`. */
	settledBy: string;
}

/** Typed combat feedback payload emitted by `ApiEvent::CombatFeedback`. */
export type CombatFeedbackDetail = {
	/** Resolved `WeenieError` name when `outcome` is `interrupted` or `failed`; `null` on clean completions. */
	error?: string | null;
	kind: "attack-done";
	/** True for `repeat-ready` and `sequence-ended`; false only for genuine interruptions/failures. */
	ok: boolean;
	/** Semantic outcome normalized by core from ACE's wire `AttackDone` + preceding errors. */
	outcome: AttackDoneOutcomeView;
} | {
	kind: "attack-commenced";
} | {
	criticalHit: boolean;
	damage: number;
	damageType: string;
	defenderName: string;
	healthPercent: number;
	kind: "attacker-notification";
} | {
	attackerName: string;
	criticalHit: boolean;
	damage: number;
	damageLocation: string;
	damageType: string;
	healthPercent: number;
	kind: "defender-notification";
} | {
	defenderName: string;
	kind: "evasion-attacker";
} | {
	attackerName: string;
	kind: "evasion-defender";
} | {
	deathMessage: string;
	kind: "victim-notification";
} | {
	deathMessage: string;
	kind: "killer-notification";
} | {
	deathMessage: string;
	killerId: Guid;
	kind: "player-killed";
	victimId: Guid;
} | {
	amount: number;
	criticalHit: boolean;
	kind: "spell-damage";
	message: string;
} | {
	kind: "spell-resisted";
	message: string;
	selfResisted: boolean;
};

/** Settlement outcome of `set-combat-mode`. */
export interface CombatModeOutcome {
	/** `true` when the confirmed mode matches the requested mode (`false` if the server fell back to `"peace"`). */
	matched: boolean;
	/** Confirmed server combat mode (`"peace"`, `"melee"`, `"missile"`, or `"magic"`). */
	mode: string;
}

export type CombatModeSpec = "peace" | "melee" | "missile" | "magic";

export interface CombatView {
	combatMode: string;
	profile?: AttackProfileSpec | null;
	/** Living, world-placed hostile entities currently targeting the local player or observed attacking/damaging the player within the last 15 seconds, sorted closest first. */
	recentAttackers?: Guid[];
	state: ClientCombatControlState;
	target?: Guid | null;
}

/** Discriminated settlement outcome carried by `CommandResponse.outcome` when `wait.until = "settled"`. */
export type CommandOutcome = {
	kind: "busy";
} & BusyOperationOutcome | {
	kind: "appraisal";
} & AppraisalOutcome | {
	kind: "book-page";
} & BookPageOutcome | {
	kind: "progression";
} & ProgressionOutcome | {
	kind: "character-title";
} & CharacterTitleOutcome | {
	kind: "item-use";
} & ItemUseOutcome | {
	kind: "vendor-trade";
} & VendorTradeResultView | {
	kind: "housing-payment";
} & HousingPaymentResultView | {
	kind: "housing-management";
} & HousingManagementResult | {
	kind: "housing-query";
} & HousingQueryOutcome | {
	kind: "auto-merge";
} & AutoMergeOutcome | {
	kind: "close-container";
} & CloseContainerOutcome | {
	kind: "navigation";
} & LocalNavigationFinished | {
	kind: "jump";
} & TargetedJumpFinished | {
	kind: "lifecycle";
} & LifecycleOutcome | {
	kind: "combat-mode";
} & CombatModeOutcome | {
	kind: "inventory";
} & InventoryOutcome | {
	kind: "equipment-set";
} & EquipmentSetOutcome;

/** Request envelope for `POST /v1/command`. */
export interface CommandRequest {
	command: ApiCommand;
	wait?: WaitPolicy;
}

/** Response returned by `POST /v1/command` and WS `command` requests. */
export interface CommandResponse {
	accepted: boolean;
	correlationId?: number | null;
	latestEventSeq: number;
	outcome?: CommandOutcome | null;
	settled: boolean;
	timedOut: boolean;
}

/** Components that still need stock after the fill. */
export interface ComponentShortfall {
	/** Display name, or the item template ID if the definition is unresolved. */
	name: string;
	/** Additional units needed to reach the target. */
	quantity: number;
}

/** Target edits for a character's spell component buyer. */
export type ComponentTargetChanges = {
	kind: "edit";
	quantities: [number, number][];
} | {
	kind: "clear";
};

/** Saved targets for the active character, independent of vendor and catalog availability. */
export interface ComponentTargets {
	character: Guid;
	maxTarget: number;
	/** Item template and restock quantity pairs. */
	targets: [number, number][];
}

export type ConfirmationType = "Undefined" | "SwearAllegiance" | "AlterSkill" | "AlterAttribute" | "Fellowship" | "CraftInteraction" | "Augmentation" | "YesNo";

/** Active server confirmation dialog requiring explicit acceptance or denial. */
export interface ConfirmationView {
	confirmationType: ConfirmationType;
	context: number;
	requestId: number;
	text: string;
}

/** Physical surface-contact classification for the local player's runtime body (`GET /v1/self`). */
export type ContactStateView = "unknown" | "airborne" | "sliding" | "grounded";

/** Carried container and its direct contents. */
export interface ContainerView {
	guid: Guid;
	itemCapacity?: number | null;
	items: InventoryItemView[];
	name?: string | null;
	packCapacity?: number | null;
	/** Number of server-announced items inside this container whose `CreateObject` descriptions have not materialized yet (`0` once all container contents are populated). */
	pendingItemCount: number;
	/** Occupied ordinary-item slots (`slotKind: "item"`), matching `itemCapacity` (e.g. `102` in `Pack0`), including any announced items whose `CreateObject` has not arrived yet. */
	usedItemSlots: number;
	/** Occupied pack slots (`slotKind: "container"` or `"foci"`, i.e. side packs and Spell Foci), matching `packCapacity` (e.g. `7` in `Pack0`). */
	usedPackSlots: number;
}

/** Selected contact and destination kept together. */
export interface ContractContact {
	/** Selected contact's location. */
	location: ContractLocation;
	/** Authored NPC name. */
	name: string;
	/** Starting/ending authored role. */
	role: ContractContactRole;
}

/** Authored role of the selected contact, rather than an inferred quest objective. */
export type ContractContactRole = "start" | "end";

/** Deadline semantics independent of completion/status. */
export type ContractDeadline = {
	kind: "finished";
} | {
	kind: "running";
	/** Positive seconds remaining. */
	remainingSeconds: number;
};

/** Destination classification with retail journal labels and lossless outdoor placement. */
export type ContractLocation = {
	kind: "missing";
} | {
	/** Preserve the identity without guessing an entrance. */
	cellId: number;
	kind: "indoor";
} | {
	kind: "outdoor";
	/** Degrees north; negative values are south. */
	latitude: number;
	/** Degrees east; negative values are west. */
	longitude: number;
	/** Original cell, local origin, and orientation for consumers such as the map. Indirection keeps the resolved/unresolved row union compact without changing serialization. */
	position: WorldPosition;
};

/** Resolved journal facts or an explicit content lookup failure for one identity. */
export type ContractRow = {
	/** Authored quest-area destination. */
	area: ContractLocation;
	/** Selected authored contact, absent only when both names are empty. */
	contact?: ContractContact | null;
	/** Absent when no deadline flag exists. */
	deadline?: ContractDeadline | null;
	/** Authored quest notes. */
	description: string;
	/** Stable identity, never the name. */
	id: number;
	kind: "resolved";
	/** Authored display name. */
	name: string;
	/** Server stage interpreted with static repeat/progress facts. */
	status: ContractStatus;
} | {
	/** Identity whose definition was not supplied by client content. */
	id: number;
	kind: "unresolved";
};

/** Shared quest state, with counter text and repeat semantics already interpreted. */
export type ContractStatus = {
	kind: "available";
} | {
	kind: "inProgress";
	/** Authored counter text, absent when no counter format applies. */
	progress?: string | null;
} | {
	kind: "completed";
} | {
	kind: "waitingToRepeat";
	/** Remaining seconds at snapshot production. */
	remainingSeconds: number;
};

/** One coherent shared read model, sampled without periodic core publication. */
export interface ContractsSnapshot {
	/** Every retained identity, including unresolved content. */
	rows: ContractRow[];
}

/** Identifies whether a command originated from direct human interaction or automation. */
export type ControlSource = "user" | "automation";

/** Outgoing (`grant`/`revoke`) and incoming (`list-received`/`clear-received`/`remove-received`) corpse-looting consent operations. Note: `list-received` asks the server to print incoming permissions as system chat text rather than returning a structured roster packet. */
export type CorpseConsentCommandSpec = {
	kind: "grant";
	playerName: string;
} | {
	kind: "revoke";
	playerName: string;
} | {
	kind: "list-received";
} | {
	kind: "clear-received";
} | {
	kind: "remove-received";
	playerName: string;
};

/** Recorded player death locations (`GET /v1/self/death-locations`). */
export interface DeathLocationsView {
	/** Most recent outdoor death location, if recorded. */
	lastOutdoor?: unknown;
	/** Recent death locations in reverse chronological order. */
	recent?: unknown;
}

/** Independent server query that contributes beneath an affected-stat heading. Attack/defense-wide skill effects are added after the ordinary skill query. */
export type EnchantmentChannel = "ordinary" | "attackSkills" | "defenseSkills";

/** Identity used by update and removal packets; layer is not stacking priority. */
export interface EnchantmentKey {
	layer: number;
	spellId: number;
}

/** Classification of an ordinary effect; item group cooldowns have their own contract. */
export type EnchantmentKind = "beneficial" | "harmful" | "vitae";

/** One independently effective category in one affected-stat/operation context. */
export interface EnchantmentLayerGroup {
	affectedStat: AffectedStat;
	/** Distinguishes independent queries beneath the same stat and category. */
	channel: EnchantmentChannel;
	effective: EnchantmentKey;
	operation: EnchantmentOperation;
	overridden: EnchantmentKey[];
	spellCategory: number;
	/** Authoritative display label formatted by world for all client views. */
	statLabel: string;
}

/** Server resolves additive and multiplicative modifiers in separate query contexts. */
export type EnchantmentOperation = "additive" | "multiplicative" | "other";

/** Qualitative resistance and regeneration tiers derived from current Strength and Endurance. */
export interface EnduranceRating {
	regeneration: EnduranceTier;
	resistance: EnduranceTier;
}

/** Qualitative endurance tier shown on the retail character info sheet. */
export type EnduranceTier = "none" | "poor" | "mediocre" | "hardy" | "resilient" | "indomitable";

/** Detailed entity view returned by `GET /v1/entities/{guid}`. Flattens [`EntitySummary`] fields (including `guid`, `name`, `position`, and `facts`) directly at the top level alongside appraisal profiles, cached `inspection`, opened `book` contents, and optional raw `properties`. */
export interface EntityDetail {
	armorProfile?: unknown;
	/** Simulated/rendered spatial body pose (`SpatialScene`), or `null` when contained, equipped, or without a registered spatial body. */
	bodyPosition?: WorldPosition | null;
	/** Opened book/note/scroll metadata and fetched pages, populated after opening the object. */
	book?: BookView | null;
	category: string;
	container?: Guid | null;
	creatureProfile?: unknown;
	distanceToSelf?: number | null;
	/** Derived client gameplay facts (populated on `GET /v1/entities` when `includeFacts=true`, and always populated on `GET /v1/entities/{guid}`). */
	facts?: EntityFactsView | null;
	guid: Guid;
	/** Target health fraction in `[0.0, 1.0]`; `null` on remote creatures until selected/targeted (retail AC only reports creature health on demand). */
	healthFraction?: number | null;
	/** Full server appraisal inspection view, populated once this entity has received a successful server appraisal (`request-appraisal`); `null` before appraisal. */
	inspection?: ObjectInspectionView | null;
	isDead: boolean;
	isHostile: boolean;
	/** True when server-authored item properties mark this entity as a rare drop (purple rare icon underlay `0x06005B0C` in `CreateObject`, or positive `RareId`). */
	isRare: boolean;
	/** True when this living entity's active motion (`stickyTarget` or `MoveToObject` / `TurnToObject` directive) is currently targeting the local player. */
	isTargetingSelf: boolean;
	isVendor: boolean;
	name: string;
	/** Last server-authoritative entity position (`Entity::position`). */
	position: WorldPosition;
	properties?: EntityPropertiesView | null;
	/** Non-default visual scale factor (`DefaultScale`), omitted when equal to `1.0`. */
	scale?: number | null;
	spellBook: number[];
	stackCount?: number | null;
	wcid?: number | null;
	weaponProfile?: WeaponProfileView | null;
	wielder?: Guid | null;
}

export interface EntityDetailQuery {
	/** When `true`, includes full named `WorldObject` property maps. */
	properties?: boolean;
}

/** Derived client gameplay facts on an entity (`EntityDetail.facts`). */
export interface EntityFactsView {
	/** `true` when the entity is physically solid to dynamic collision; flips to `false` when a door opens or an object becomes ethereal/hidden. */
	blocksMovement: boolean;
	canOfferTrade: boolean;
	canPickUp: boolean;
	canReceiveGive: boolean;
	canTrade: boolean;
	corpseOpen: boolean;
	isCorpse: boolean;
	isHostile: boolean;
	/** Lock state when known from appraisal (`PropertyBool::Locked`) or a failed-open lock sound; `null` before appraisal or an open attempt. */
	isLocked?: boolean | null;
	/** Open state on doors and containers. On world-placed doors this is derived from live `!blocksMovement` (since remote lever/timer toggles update `PhysicsState::ETHEREAL` without re-broadcasting appraised `PropertyBool::Open`); on non-door containers it uses `PropertyBool::Open` when present. */
	isOpen?: boolean | null;
	itemCapacity?: number | null;
	/** Lockpicking resistance (`PropertyInt::ResistLockpick`) when the entity is known to be locked (`isLocked == true`) and appraised; omitted otherwise. */
	lockDifficulty?: number | null;
	lockTool?: LockToolFacts | null;
	ownedByPlayer: boolean;
	packCapacity?: number | null;
	/** `true` when this world-placed entity has `PhysicsState::REPORT_COLLISIONS` active (not hidden). Combined with `!blocksMovement` on a non-portal/non-door `static_object`, this identifies visible server collision-trigger volumes such as lava hotspots (`"Mag-Ma!"`) and visible pressure plates, distinguishing them from passive decorative props. */
	reportsCollisions: boolean;
	summonOwner?: Guid | null;
	useCapability: ItemUseCapability;
	worldContainerContent: boolean;
}

/** Filter parameters for `GET /v1/entities` and `ApiQuery::Entities`. */
export interface EntityFilter {
	/** Comma-separated entity categories to include: `player`, `npc`, `vendor`, `monster`, `weapon`, `apparel`, `container`, `item`, `consumable`, `money`, `key`, `writable`, `healing_kit`, `mana_stone`, `door`, `portal`, `life_stone`, `chest`, `corpse`, `wand`, `tool`, `static_object`, `unknown`. Note: puzzle levers, switches, and triggers do not have a dedicated category and often appear under `door`, `item`, `static_object`, or `unknown`. */
	category?: string | null;
	/** Restrict results to entities directly contained inside this container GUID (e.g. a backpack or `InventoryView.openWorldContainer`). */
	container?: Guid | null;
	/** When `true`, attaches derived gameplay `facts` (including `blocksMovement`, `isOpen`, `isLocked`, `useCapability`) to each returned `EntitySummary`, avoiding N+1 `entity-detail` round-trips. */
	includeFacts?: boolean;
	/** Maximum number of nearest entities to return (results are sorted by ascending `distanceToSelf`). */
	limit?: number | null;
	/** Maximum distance in meters from the local player. */
	maxDistance?: number | null;
	/** Case-insensitive substring match against the entity name. */
	name?: string | null;
	/** Exact Weenie Class ID (WCID) filter. */
	wcid?: number | null;
	/** When `true`, restricts results to independent world-placed non-projectile entities (`container == null && wielder == null`, excluding carried/wielded gear, parent-attached child objects such as monster-held weapons, and in-flight spell/missile projectiles) before applying `limit`. */
	worldOnly?: boolean;
}

export interface EntityGuidPath {
	/** Decimal entity GUID. */
	guid: number;
}

/** Full raw `WorldObject` property maps keyed by canonical property name. */
export interface EntityPropertiesView {
	bools: Record<string, boolean>;
	dids: Record<string, Guid>;
	floats: Record<string, number>;
	iids: Record<string, Guid>;
	int64s: Record<string, number>;
	ints: Record<string, number>;
	strings: Record<string, string>;
	/** Custom-server / non-retail properties keyed by decimal numeric property ID; omitted when empty. */
	unknown?: UnknownEntityPropertiesView | null;
}

/** Compact summary row returned by `GET /v1/entities`. */
export interface EntitySummary {
	/** Simulated/rendered spatial body pose (`SpatialScene`), or `null` when contained, equipped, or without a registered spatial body. */
	bodyPosition?: WorldPosition | null;
	category: string;
	container?: Guid | null;
	distanceToSelf?: number | null;
	/** Derived client gameplay facts (populated on `GET /v1/entities` when `includeFacts=true`, and always populated on `GET /v1/entities/{guid}`). */
	facts?: EntityFactsView | null;
	guid: Guid;
	/** Target health fraction in `[0.0, 1.0]`; `null` on remote creatures until selected/targeted (retail AC only reports creature health on demand). */
	healthFraction?: number | null;
	isDead: boolean;
	isHostile: boolean;
	/** True when server-authored item properties mark this entity as a rare drop (purple rare icon underlay `0x06005B0C` in `CreateObject`, or positive `RareId`). */
	isRare: boolean;
	/** True when this living entity's active motion (`stickyTarget` or `MoveToObject` / `TurnToObject` directive) is currently targeting the local player. */
	isTargetingSelf: boolean;
	isVendor: boolean;
	name: string;
	/** Last server-authoritative entity position (`Entity::position`). */
	position: WorldPosition;
	/** Non-default visual scale factor (`DefaultScale`), omitted when equal to `1.0`. */
	scale?: number | null;
	stackCount?: number | null;
	wcid?: number | null;
	wielder?: Guid | null;
}

/** Intentionally omits `deny_unknown_fields` because `HudLoadoutBinding` (`GET /v1/hud/bars`) carries extra display fields (`slots`, `name`) that callers are documented to pass straight through into `apply-equipment-set`. Both `item` and `equipMask` are required with no defaults. */
export interface EquipmentBindingSpec {
	/** Raw AC `EquipMask` bitflags (copy from `GET /v1/equipment`; for single-item equipping without bitmasks, prefer `inventory` with `target.kind = "equip-preferred"`). */
	equipMask: number;
	/** Item GUID to equip, or `null` to unequip/leave the slot empty. */
	item?: Guid | null;
}

/** Settlement outcome of `apply-equipment-set`. */
export interface EquipmentSetOutcome {
	error?: string | null;
	/** Number of requested bindings satisfied in live equipment state when settled. */
	satisfied: number;
	/** `"applied"`, `"already-equipped"`, or `"rejected"`. */
	settledBy: string;
	/** Total number of requested bindings. */
	total: number;
}

export interface EquipmentView {
	items: EquippedItemView[];
}

export interface EquippedItemView {
	equipMask: number;
	guid: Guid;
	name?: string | null;
	/** Decoded kebab-case `EquipMask` slot names (e.g. `["melee-weapon"]`, `["caster"]`, `["chest-armor"]`). */
	slots: string[];
}

/** Speaker identity attached to chat/tell/emote events. */
export interface EventSpeaker {
	kind: ChatSpeakerKind;
	name: string;
	replyTarget?: ChatTellTarget | null;
}

/** Cursor-paginated response from `GET /v1/events`. */
export interface EventsPage {
	/** Non-null when events older than the requested `since` cursor were evicted from the ring buffer. */
	droppedBefore?: number | null;
	events: ApiEventEnvelope[];
	nextSeq: number;
}

export interface EventsQuery {
	/** Maximum number of events to return in one page (`1..=500`, default `100`). */
	limit?: number;
	/** Return events with `seq > since` (default `0`). */
	since?: number;
	/** Optional comma-separated topic names (e.g. `chat,combat,selection,hud,entities_lifecycle`). Valid topics match `ApiEventTopic`. */
	topics?: string | null;
	/** Long-poll duration in milliseconds when no matching events are available yet (max `30000`). */
	waitMs?: number;
}

export type FellowshipCommandSpec = {
	kind: "create";
	name: string;
} | {
	kind: "invite";
	target: Guid;
} | {
	kind: "uninvite";
	target: Guid;
} | {
	kind: "promote-leader";
	target: Guid;
} | {
	kind: "leave";
} | {
	kind: "disband";
} | {
	kind: "set-open";
	open: boolean;
};

/** One active member in the local player's fellowship. */
export interface FellowshipMemberView {
	currentHealth: number;
	currentMana: number;
	currentStamina: number;
	guid: Guid;
	level: number;
	maxHealth: number;
	maxMana: number;
	maxStamina: number;
	name: string;
	shareLoot: boolean;
}

/** Active fellowship state (`SocialView.fellowship`). */
export interface FellowshipView {
	evenShare: boolean;
	isLocked: boolean;
	leaderGuid?: Guid | null;
	members: FellowshipMemberView[];
	name: string;
	open: boolean;
	shareXp: boolean;
}

/** Primary attribute input to a vital or skill formula. */
export interface FormulaAttributeInputView {
	attribute: AttributeType;
	base: number;
	effective: number;
	modifiers: ModifierContributionView[];
}

/** Primary category of obstruction found ahead of a grounded actor along a heading. */
export type ForwardObstructionKind = "steep-slope" | "closed-door" | "entity" | "water" | "static-obstacle" | "edge-drop" | "unknown";

/** One character entry on the friends list (`SocialView.friends`). */
export interface FriendView {
	guid: Guid;
	name: string;
	online: boolean;
}

export type FriendsCommandSpec = {
	kind: "add";
	name: string;
} | {
	guid: Guid;
	kind: "remove";
};

export type Gait = "walk" | "run";

/** One selected server timer per group, sampled at the enclosing snapshot's receipt clock. */
export interface GroupCooldown {
	/** ACE encodes the shared group in the low fifteen bits of the cooldown spell ID. */
	groupId: number;
	/** Seconds left at snapshot time; zero remains harmless until server removal arrives. */
	remainingSeconds: number;
}

export type Guid = number;

/** Effective-home query knowledge. Unqueried is distinct from an authoritative absence. */
export type HomeKnowledge = {
	kind: "unqueried";
} | {
	kind: "none";
} | {
	/** Current authoritative home data and derived maintenance facts. */
	home: HousingHome;
	kind: "owned";
};

/** Retained permission facts do not establish which account character may administer them. */
export interface HousingAccessRecords {
	/** Absent when an older wire format did not disclose allegiance rules. */
	allegiance?: HousingAllegianceAccess | null;
	/** Named guest entries; hash bucket metadata has no game permission meaning. */
	guests: HousingGuestAccess[];
	/** Public entry, distinct from storage permission. */
	publicEntry: boolean;
	/** Account roommates, excluding the owner; absent when not disclosed by that wire version. */
	roommates?: Guid[] | null;
}

/** Access replacement state is independent of tab lifetime and query dispatch. */
export interface HousingAccessSnapshot {
	/** Local effective-home epoch guards administrative requests against stale reviewed facts. */
	generation: number;
	/** Last accepted records, absent until queried or after home invalidation. */
	records?: HousingAccessRecords | null;
	/** Covers initialization, scheduled delays, and outstanding permission replies. */
	refreshing: boolean;
}

/** Versioned HAR provides these facts; legacy records leave the whole disclosure absent. */
export interface HousingAllegianceAccess {
	/** Storage permission also implies entry, per server access flag construction. */
	entryAllowed: boolean;
	/** Server-disclosed monarch; this is not the effective-home owner. */
	monarch: Guid;
	/** Allegiance storage permission is explicitly disclosed. */
	storageAllowed: boolean;
}

/** Housing sub-commands accepted by `ApiCommand::Housing`. */
export type HousingCommandSpec = {
	kind: "refresh";
} | {
	kind: "query-access";
} | {
	houseType: number;
	kind: "search";
} | {
	crystal: Guid;
	items?: Guid[];
	kind: "pay";
	purpose: HousingPaymentPurpose;
} | {
	kind: "manage";
	operation: HousingManagementActionSpec;
};

/** One crystal's authoritative profile; account relationship is classified in core. */
export interface HousingCrystal {
	/** Whether the server allows transactions at this dwelling. */
	active: boolean;
	/** Validated purchase requirements with derived remaining amounts. */
	buy: HousingRequirement[];
	/** Crystal object used for wire payment actions. */
	crystal: Guid;
	/** Authored dwelling ID, distinct from the crystal object identity. */
	dwellingId: number;
	/** Raw house type, retaining unknown values. */
	houseType: number;
	/** Maintenance exemption disclosed by the crystal profile. */
	maintenanceFree: boolean;
	/** All maintenance requirements have been credited in this accepted profile. */
	maintenancePaid: boolean;
	/** Maximum purchase allegiance rank; -1 is unbounded. */
	maxAllegianceRank: number;
	/** Maximum purchase level; -1 is the wire's unbounded sentinel. */
	maxLevel: number;
	/** Minimum purchase allegiance rank; -1 is unbounded. */
	minAllegianceRank: number;
	/** Minimum purchase level; -1 is the wire's unbounded sentinel. */
	minLevel: number;
	/** Owning character, or Guid::NULL when available. */
	owner: Guid;
	/** Display name of the owner, without inferring account identity. */
	ownerName: string;
	/** Validated maintenance requirements with derived remaining amounts. */
	rent: HousingRequirement[];
	/** Whether purchase requires a monarch. */
	requiresMonarch: boolean;
}

/** Crystal facts with the core-owned account relationship already resolved. */
export interface HousingCrystalView {
	/** Accepted authoritative profile and payment requirements. */
	crystal: HousingCrystal;
	/** Account relationship, independent of server-specific action eligibility. */
	ownership: HousingOwnership;
}

/** Named entry permission and optional storage grant, independent of nearby occupants. */
export interface HousingGuestAccess {
	/** Permitted character, not the house owner. */
	character: Guid;
	/** Server-provided name accepted by guest/storage/boot actions. */
	name: string;
	/** This named guest can also use storage. */
	storageAllowed: boolean;
}

/** Own-home information; the wire contract does not disclose its owner or dwelling ID. */
export interface HousingHome {
	/** Known landscape purchase date; ACE does not set apartment purchase dates. */
	boughtAt?: number | null;
	/** Historical purchase requirements. */
	buy: HousingRequirement[];
	/** Raw house type, retaining unknown types without inventing maintenance rules. */
	houseType: number;
	/** Maintenance exemption disclosed by the effective-home query. */
	maintenanceFree: boolean;
	/** True when every maintenance requirement has been satisfied. */
	maintenancePaid: boolean;
	/** Known maintenance timing, absent for unknown house types. */
	period?: HousingMaintenancePeriod | null;
	/** Exact home position, also retained for apartments without map presentation. */
	position: WorldPosition;
	/** Current-period maintenance requirements. */
	rent: HousingRequirement[];
}

/** Current maintenance interval and next deadline, calculated at the world boundary. */
export interface HousingMaintenancePeriod {
	/** End of the current period, in Unix seconds. */
	end: number;
	/** Next due date; no date is due while maintenance is explicitly free. */
	nextDue?: number | null;
	/** Beginning of the server's current period, in Unix seconds. */
	start: number;
}

/** Administrative action targeting the active character's effective home (`housing` `manage`). */
export type HousingManagementActionSpec = {
	kind: "add-guest";
	name: string;
} | {
	kind: "remove-guest";
	name: string;
} | {
	allowed: boolean;
	kind: "storage";
	name: string;
} | {
	enabled: boolean;
	kind: "public-entry";
} | {
	enabled: boolean;
	kind: "allegiance-entry";
} | {
	enabled: boolean;
	kind: "allegiance-storage";
} | {
	kind: "remove-all-guests";
} | {
	kind: "add-all-storage";
} | {
	kind: "remove-all-storage";
} | {
	kind: "boot-guest";
	name: string;
} | {
	kind: "boot-everyone";
} | {
	enabled: boolean;
	kind: "hooks";
} | {
	kind: "abandon";
};

/** Distinguish confirmed abandonment from dispatched requests and local uncertainty. */
export type HousingManagementOutcome = {
	kind: "confirmed";
} | {
	kind: "requested";
} | {
	kind: "rejected";
	/** One admission or server refusal reason. */
	reason: string;
} | {
	kind: "unresolved";
	/** Missing/contradictory evidence that prevents confirmation. */
	reason: string;
};

/** Terminal outcome stays correlated independently of panel lifetime. */
export interface HousingManagementResult {
	/** Matches its reviewed home epoch. */
	generation: number;
	/** Exact terminal evidence classification. */
	outcome: HousingManagementOutcome;
	/** Matches the submitted local sequence. */
	sequence: number;
}

/** Relationship to a crystal owner; this does not grant management permissions. */
export type HousingOwnership = "available" | "character" | "account" | "other";

/** One physical source consumed for a quoted requirement. */
export interface HousingPaymentConsumption {
	/** Inventory object whose stack will be consumed or split. */
	item: Guid;
	/** Expected number of physical items consumed from that object. */
	quantity: number;
	/** Value consumed; denomination rounding may exceed the credited contribution. */
	value: number;
}

/** Requirement-specific consumption and shortfall, in server requirement order. */
export interface HousingPaymentLine {
	/** Physical sources in ACE's consumption order. */
	consumption: HousingPaymentConsumption[];
	/** Contribution credited toward the outstanding requirement. */
	credited: number;
	/** Already-paid progress plus this draft's effective contribution, for compact progress UI. */
	effectivePaid: number;
	/** Consumed value exceeding credited value, including rounded-up trade notes. */
	excess: number;
	/** Remaining amount after this draft's contribution. */
	shortfall: number;
	/** All selected matching GUIDs in draft order, including sources not consumed. Requirement-row editing uses these identities rather than consumption amounts. */
	sources: Guid[];
	/** Requirement template; names and totals come from accepted housing facts. */
	wcid: number;
}

/** Authoritative fulfillment differs from local dispatch and ordinary UseDone. */
export type HousingPaymentOutcome = {
	kind: "completed";
} | {
	kind: "partial";
	/** Feedback describing incomplete evidence. */
	reason: string;
} | {
	kind: "rejected";
	/** Specific refusal shown through existing feedback. */
	reason: string;
} | {
	kind: "unresolved";
	/** Explain uncertainty without claiming the server cancelled. */
	reason: string;
};

/** Which accepted crystal requirements the draft contributes toward. */
export type HousingPaymentPurpose = "purchase" | "maintenance";

/** Shared quote read by draft presentation and submission admission. */
export interface HousingPaymentQuote {
	/** True when this draft covers every outstanding requirement. */
	complete: boolean;
	/** True when this draft would contribute at least one required item/value. */
	contributes: boolean;
	/** One result per requirement, including already-paid requirements. */
	lines: HousingPaymentLine[];
}

/** Correlated settlement receipt for `housing` `pay` (`ApiEvent::HousingPaymentFinished`), redacting core's internal UI toast-ownership flag. */
export interface HousingPaymentResultView {
	crystal: Guid;
	outcome: HousingPaymentOutcome;
	sequence: number;
}

/** Active in-flight housing administrative request (`HousingView.pendingManagement`). */
export interface HousingPendingManagementView {
	generation: number;
	operation: HousingManagementActionSpec;
	sequence: number;
}

/** Replacement-state admission survives HUD dismissal and subscriber recovery. */
export interface HousingPendingPayment {
	/** Interaction owning the submitted payment. */
	crystal: Guid;
	/** Submitted action shown while inventory mutation remains locked. */
	purpose: HousingPaymentPurpose;
	/** Correlation retained when a frontend replaces its local draft state. */
	sequence: number;
}

/** Draft editing is evaluated against current inventory and requirement facts. */
export type HousingPreviewOperation = {
	kind: "quote";
} | {
	/** Actual carried inventory source, never a template identifier. */
	item: Guid;
	kind: "add";
	/** Requirement template in the draft's accepted purchase/maintenance purpose. */
	wcid: number;
} | {
	kind: "fill";
	/** Requirement template to fill without changing other rows. */
	wcid: number;
};

/** Selected objects and accounting, or a specific evaluation refusal. */
export type HousingPreviewOutcome = {
	/** Existing IDs plus auto-filled IDs; no inventory transfer occurs. */
	items: Guid[];
	kind: "ready";
	/** World-owned consumption, contribution, excess, and shortfall. */
	quote: HousingPaymentQuote;
	/** Auto-fill exclusions, such as missing descriptions, shown in draft feedback. */
	unavailable: string[];
} | {
	kind: "rejected";
	/** User-facing refusal, never parsed back into execution state. */
	reason: string;
};

/** Settlement outcome of `housing` `refresh`, `query-access`, or `search`. */
export interface HousingQueryOutcome {
	error?: string | null;
	housing?: HousingView | null;
	succeeded: boolean;
}

/** Validated requirement and its single authoritative remaining-payment calculation. */
export interface HousingRequirement {
	/** Singular display name disclosed by the server. */
	name: string;
	/** Amount the server has credited, including contributions by other players. */
	paid: number;
	/** Plural display name disclosed by the server. */
	pluralName: string;
	/** Outstanding amount, capped at zero when the server credits excess payment. */
	remaining: number;
	/** Total amount required for this period or purchase. */
	required: number;
	/** Required item template; pyreal requirements can accept trade notes. */
	wcid: number;
}

/** Available locations describe areas; the server's total counts individual houses. */
export interface HousingSearchResults {
	/** Distinct location cells in server order, never precise crystal identities. */
	areas: Guid[];
	/** Raw searched HouseType, including unsupported future types as retained knowledge. */
	houseType: number;
	/** Number of available houses, independent of area count. */
	totalAvailable: number;
}

/** Search results and pending type survive subscriber replacement without a window replay. */
export interface HousingSearchSnapshot {
	/** Current query type, distinct from the retained result's type. */
	pendingType?: number | null;
	/** Most recently accepted areas with their explicitly disclosed house type. */
	results?: HousingSearchResults | null;
}

/** Complete housing snapshot returned by `GET /v1/housing` and `ApiEvent::HousingUpdated`. */
export interface HousingView {
	access: HousingAccessSnapshot;
	crystal?: HousingCrystalView | null;
	home: HomeKnowledge;
	pendingManagement?: HousingPendingManagementView | null;
	pendingPayment?: HousingPendingPayment | null;
	refreshing: boolean;
	search: HousingSearchSnapshot;
}

/** One configured h3d action bar containing its occupied cells in slot order. */
export interface HudActionBar {
	cells: HudActionBarCell[];
	/** Stable 1-based bar identity from h3d. */
	id: number;
	/** Zero-based display order index (`0` = primary bar 1). */
	index: number;
}

/** One occupied cell inside an h3d action bar. */
export interface HudActionBarCell {
	content: HudActionBarCellContent;
	/** Zero-based slot index within the bar (`0..=9`; `0` is key `1`, `9` is key `0`). */
	slot: number;
}

/** Discriminated content of one occupied h3d action-bar cell. */
export type HudActionBarCellContent = {
	itemGuid: Guid;
	kind: "item";
	mode: HudItemActionMode;
	/** Resolved live entity name when currently present in `WorldState`. */
	name?: string | null;
} | {
	bindings: HudLoadoutBinding[];
	kind: "loadout";
	name: string;
} | {
	kind: "chat-macro";
	lines: string[];
	name: string;
};

/** Semantic non-diegetic UI attention chime identifier for `hud-play-cue`. */
export type HudAudioCue = "info" | "success" | "warn" | "error" | "alert";

/** Combined read-only snapshot of h3d's configured action bars and spell bar (`GET /v1/hud/bars`). */
export interface HudBarsView {
	actionBars: HudActionBar[];
	spellBar: HudSpellBar;
}

/** UI presentation action applied by a declarative chat-filter rule (never hides the underlying chat event from `LiveApiEngine` or other subscribers). */
export type HudChatRuleAction = {
	kind: "eat";
} | {
	kind: "style";
	prefix: string;
};

/** Matching mode of a declarative chat-filter rule evaluated locally in h3d. Patterns are validated with linear-time regular expression syntax (no lookaround or backreferences). */
export type HudChatRuleMatch = {
	kind: "line";
	pattern: string;
} | {
	endPattern?: string | null;
	/** Silence window in milliseconds (`100..=30_000`) after which the active block closes. */
	idleTimeoutMs: number;
	kind: "block";
	/** Optional maximum lines captured per block (`1..=2_000`). */
	maxLines?: number | null;
	startPattern: string;
};

/** One keyed declarative chat-filter rule (`hud-upsert-chat-rules`, `GET /v1/hud/chat-rules`). */
export interface HudChatRuleSpec {
	/** UI presentation action applied when the rule matches. */
	action: HudChatRuleAction;
	/** Optional lowercase channel names to match (empty matches all inbound chat channels). */
	channels?: string[];
	/** Stable identifier within `namespace`; upserting the same ID replaces the rule in place. */
	id: string;
	/** Line or multi-line block matcher evaluated locally in h3d. */
	match: HudChatRuleMatch;
	/** Optional logical group (e.g. `"oracle"`, `"spam"`) used for targeted clearing. */
	namespace?: string | null;
	/** Optional auto-expiration TTL in milliseconds (`250..=3_600_000`), or `null` / omitted for persistent rules. */
	ttlMs?: number | null;
}

/** One active declarative chat-filter rule returned by `GET /v1/hud/chat-rules`. */
export interface HudChatRuleView {
	action: HudChatRuleAction;
	channels?: string[];
	id: string;
	match: HudChatRuleMatch;
	namespace?: string | null;
	remainingTtlMs?: number | null;
	ttlMs?: number | null;
}

/** Read-only snapshot of active declarative chat-filter rules (`GET /v1/hud/chat-rules`). */
export interface HudChatRulesView {
	/** Maximum concurrently retained chat-filter rules before oldest entries are evicted. */
	capacity: number;
	/** Active non-expired rules in ascending revision order (oldest first). */
	rules: HudChatRuleView[];
}

/** Activation mode of an inventory-backed action-bar item shortcut. */
export type HudItemActionMode = "equipment" | "direct" | "targeted";

/** One slot row inside a saved action-bar equipment loadout. Uses the same `item` and `equipMask` field names as `EquipmentBindingSpec` so callers can pass `bindings` directly to `apply-equipment-set`. */
export interface HudLoadoutBinding {
	/** Raw AC `EquipMask` bitflags for this equipment row. */
	equipMask: number;
	/** Exact item GUID to equip in this slot, or `null` to explicitly clear/unequip the slot. */
	item?: Guid | null;
	/** Captured item label when `item` is present, or `null` for an unequip row. */
	name?: string | null;
	/** Decoded kebab-case `EquipMask` slot names (e.g. `["melee-weapon"]`, `["chest-armor"]`). */
	slots?: string[];
}

/** World-space 3D overlay primitive rendered via existing h3d WebGL2 overlay passes. */
export type HudMarkerGeometry = {
	/** Whether scene geometry occludes this ring (`true` by default; `false` draws over walls/floors within the active portal domain). */
	depthTest?: boolean;
	/** Optional radial band width in meters (`(0.0, radius]`; defaults to `28%` of `radius`). */
	lineWidth?: number | null;
	position: WorldPoint;
	/** Outer radius in meters (`(0.0, 25.0]`, default `1.25`). */
	radius?: number;
	shape: "ring";
	spin?: boolean;
} | {
	/** Whether scene geometry occludes this polyline (`true` by default; `false` draws over walls/floors within the active portal domain). */
	depthTest?: boolean;
	/** Ribbon stroke width in drawing pixels (`1.0..=24.0`, default `3.0`). */
	lineWidth?: number;
	points: WorldPoint[];
	shape: "polyline";
} | {
	/** Draw a colored 3D hollow cylinder beacon around the entity (default `true`). */
	beacon?: boolean;
	guid: Guid;
	/** Optional short static badge tag rendered on the nameplate (max 48 chars, single line). */
	label?: string | null;
	shape: "entity";
	/** Render the nameplate through walls/indoor portals via overlay occlusion (default `true`). */
	throughWall?: boolean;
};

/** One keyed 3D HUD marker with an optional automatic expiration TTL. */
export interface HudMarkerSpec {
	/** Linear RGBA color components in `[0.0, 1.0]`. */
	color?: number[];
	geometry: HudMarkerGeometry;
	/** Stable identifier within `namespace`; upserting the same ID replaces the marker in place. */
	id: string;
	/** Optional logical group (e.g. `"nav"`, `"combat"`) used for targeted clearing. */
	namespace?: string | null;
	/** Auto-expiration duration in milliseconds (`250..=3_600_000`, default `60_000` when omitted), or `null` to persist until explicitly cleared, evicted by the 128-marker cap, or disconnected. */
	ttlMs?: number | null;
}

/** One active 3D HUD marker returned by `GET /v1/hud/markers` and `ApiQuery::HudMarkers`. */
export interface HudMarkerView {
	color: number[];
	geometry: HudMarkerGeometry;
	id: string;
	namespace?: string | null;
	/** Remaining duration before expiration in milliseconds, or `null` when persistent. */
	remainingTtlMs?: number | null;
	/** Unique renderer portal scope key(s) projected for spatial markers in first-seen order (`"outdoor"` or `"0xXXXXXXXX"`), empty for entity-anchored markers. */
	renderScopes: string[];
	/** Whether the referenced entity GUID (for `entity`) or indoor EnvCell(s) (for indoor `ring`/`polyline`) are currently tracked/resident in authoritative world state (`true` for outdoor spatial markers). */
	resident: boolean;
	/** Configured TTL in milliseconds, or `null` when persistent. */
	ttlMs?: number | null;
}

/** Read-only snapshot of active 3D HUD markers (`GET /v1/hud/markers`, h3d only). */
export interface HudMarkersView {
	/** Maximum concurrently retained markers before oldest entries are evicted. */
	capacity: number;
	/** Active non-expired markers in ascending revision order (oldest first). */
	markers: HudMarkerView[];
}

/** Read-only snapshot of h3d's configured spell bar. */
export interface HudSpellBar {
	/** Active zero-based spell-bar tab index (`0..=9`). */
	selectedTab: number;
	/** Tabs containing at least one bound spell, in ascending tab order. */
	tabs: HudSpellBarTab[];
}

/** One occupied spell slot inside an h3d spell-bar tab. */
export interface HudSpellBarSlot {
	/** Resolved spell name from the spell catalog when loaded. */
	name?: string | null;
	/** Zero-based slot index within the tab (`0..=9` are keyboard-bound; `>= 10` overflow). */
	slot: number;
	spellId: number;
}

/** One spell-bar tab containing its occupied spell slots in slot order. */
export interface HudSpellBarTab {
	slots: HudSpellBarSlot[];
	/** Zero-based tab index (`0..=9`). */
	tab: number;
}

/** Persistent text-only status panel displayed in h3d's HUD (`hud-set-status`, `GET /v1/hud/status`). */
export interface HudStatusPanel {
	/** Basic markdown body supporting bold (`**text**`), italic (`*text*`), underline (`__text__`), strikethrough (`~~text~~`), bullet lists (`- ` / `* `), task checkboxes (`- [ ] ` / `- [x] `), and numbered lists (`1. `). */
	content: string;
	/** Optional single-line heading shown in the status panel header. */
	title?: string | null;
}

/** Active persistent API status HUD panel (`GET /v1/hud/status`, h3d only). */
export interface HudStatusView {
	/** Active status panel payload, or `null` when cleared/inactive. */
	status?: HudStatusPanel | null;
}

/** Toast severity level for 3D HUD notifications. */
export type HudToastLevel = "info" | "success" | "warn" | "error";

/** Outdoor waypoint destination input for `hud-set-waypoint`. Provide exactly one of printed `coords` (e.g. `"42.3N, 15.8E"`) or outdoor `position`. */
export interface HudWaypointInput {
	/** Printed AC outdoor map coordinates (e.g. `"42.3N, 15.8E"` or `"12.5S 8.2W"`). */
	coords?: string | null;
	/** Optional short display label (max 64 chars, single line); defaults to formatted AC coords. */
	label?: string | null;
	/** Outdoor `WorldPosition` to target. */
	position?: WorldPosition | null;
}

/** Active outdoor navigation waypoint mirrored from h3d's navigation waypoint owner. */
export interface HudWaypointView {
	/** Standard AC map notation (e.g. `"42.3N, 15.8E"`). */
	coords: string;
	/** Display label shown in HUD and tooltips (custom label when set, otherwise `coords`). */
	label: string;
	/** Signed unbiased AC latitude in degrees (matches `OutdoorCoordsView.lat`). */
	lat: number;
	/** Signed unbiased AC longitude in degrees (matches `OutdoorCoordsView.lon`). */
	lon: number;
	/** Normalized outdoor `WorldPosition` (`coords.z` is `0.0` when created from map coordinates). */
	position: WorldPosition;
}

/** Wire envelope carrying an incoming unknown / custom-server opcode. */
export type IncomingCustomOpcodeKind = "message" | "game-event";

/** Subject classification of a flattened `ObjectInspectionView`. */
export type InspectionSubjectKind = "item" | "creature";

/** Carried item whose stack count, name, or container changed during a `use-item` command. */
export interface InventoryItemDeltaView {
	container: Guid;
	guid: Guid;
	name: string;
	previousStackCount?: number | null;
	stackCount?: number | null;
	wcid?: number | null;
}

/** Agent-friendly summary of one carried item inside a container (`ContainerView.items`), spawned by crafting (`ItemUseOutcome.spawnedItems`), or created by splitting (`InventoryOutcome.createdItem`). */
export interface InventoryItemView {
	category: string;
	/** Direct containing inventory/pack GUID. */
	container: Guid;
	guid: Guid;
	/** True when server-authored item properties mark this item as a rare drop (purple rare icon underlay `0x06005B0C` in `CreateObject`, or positive `RareId`). */
	isRare: boolean;
	maxStackSize?: number | null;
	name: string;
	/** Server-classified slot domain (`item`, `container`, `foci`, or `pending`). */
	slotKind: InventorySlotKind;
	stackCount?: number | null;
	useCapability: ItemUseCapability;
	wcid?: number | null;
}

/** Settlement outcome of `inventory` moves/equips/drops/pickups/splits. */
export interface InventoryOutcome {
	/** Newly created stack summary (including container GUID and stack count) when `inventory` performed a `split`. */
	createdItem?: InventoryItemView | null;
	error?: string | null;
	item: Guid;
	/** `"updated"`, `"despawned"`, `"already-in-target"`, `"examined"`, or `"rejected"`. */
	settledBy: string;
	/** Remaining stack count on `item` after a `split`. */
	sourceStackCount?: number | null;
}

/** Result of `ApiPreviewRequest::Inventory` (normalized from core's `InventoryPreview`). */
export type InventoryPreviewView = {
	kind: "split";
	maxAmount: number;
} | {
	kind: "noop";
} | {
	amount: number;
	kind: "merge";
} | {
	kind: "move";
} | {
	kind: "drop";
} | {
	kind: "give";
} | {
	displaced: Guid[];
	kind: "equip";
} | {
	kind: "swap";
} | {
	kind: "rejected";
	reason: string;
};

/** Server-classified inventory slot domain occupied by a contained item. Distinguishes ordinary items (`item`) from pack-slot occupants (`container` and `foci`) so clients compute `Pack0` item vs pack capacity without guessing from item names. */
export type InventorySlotKind = "item" | "container" | "foci" | "pending";

/** Identity-based destination; no frontend array positions cross this boundary. */
export type InventoryTarget = {
	kind: "unequip";
} | {
	/** Optional carried-container preference from scripting; allocation may use other packs. */
	container?: Guid | null;
	kind: "pickup";
} | {
	kind: "ground";
} | {
	guid: Guid;
	kind: "give";
} | {
	amount: number;
	container?: Guid | null;
	kind: "split";
} | {
	guid: Guid;
	kind: "item";
} | {
	amount?: number | null;
	guid: Guid;
	kind: "stack";
} | {
	guid: Guid;
	kind: "container";
} | {
	kind: "equipment";
	mask: number;
} | {
	alternate?: boolean;
	kind: "equip-preferred";
} | {
	guid: Guid;
	kind: "pack";
};

export interface InventoryView {
	burden?: number | null;
	/** Carried containers plus the currently open world container (`openWorldContainer`), if any. */
	containers: ContainerView[];
	openWorldContainer?: Guid | null;
	projectileSupply: ProjectileSupply;
	pyreals?: number | null;
}

/** Authored use shape, independent of the current target and character busy state. */
export type ItemUseCapability = "unavailable" | "unsupported" | "direct" | "salvage-tool" | "targeted";

/** Terminal `UseDone` status for a guarded `use-item` command. Note: in Asheron's Call, crafting recipe mismatches and failed skill rolls complete with `weenieError: null` and communicate their result via crafting chat messages and item spawns. */
export type ItemUseCompletionView = {
	/** Human-readable error message when `weenieError` is present; omitted otherwise. */
	errorMessage?: string | null;
	kind: "completed";
	/** Protocol refusal variant name when `UseDone` carried a non-`None` `WeenieError`; omitted when `None`. */
	weenieError?: string | null;
} | {
	kind: "rejected";
	reason: string;
} | {
	kind: "timed-out";
} | {
	kind: "aborted";
};

/** Settlement outcome of `use-item` when `wait.until = "settled"`. */
export interface ItemUseOutcome {
	completion: ItemUseCompletionView;
	/** Crafting, salvaging, and system messages observed while this `use-item` was in flight. */
	messages?: string[];
	/** Carried items consumed or removed from inventory during this `use-item`. */
	removedItems?: RemovedInventoryItemView[];
	sequence: number;
	/** Carried items newly added to inventory during this `use-item` (after draining any `CreateObject` packets trailing `UseDone` on `SmartboxQueue`). */
	spawnedItems?: InventoryItemView[];
	/** Carried items whose stack count, name, or container actually changed during this `use-item` (excluding untouched siblings whose container slot index merely shifted). */
	updatedItems?: InventoryItemDeltaView[];
}

/** Result of `ApiPreviewRequest::ItemUseTarget`. Reflects client-side targeting bitmask, ownership, and location checks (plus lockpick chance). Because Asheron's Call crafting recipes are server-authoritative, `eligible: true` means the client permits sending `use-item` — not that a crafting recipe exists for the pair. */
export interface ItemUseTargetPreview {
	eligible: boolean;
	lockpickSuccessPercent?: number | null;
	/** Client-side reason why targeting is rejected when `eligible == false`; omitted when eligible. */
	reason?: string | null;
}

/** Result of `ApiPreviewRequest::JumpTo`. */
export interface JumpToPreview {
	/** Maximum body Z altitude reached along the predicted trajectory (useful under low ceilings). */
	apexZ?: number | null;
	/** Number of collision rollouts performed (`0` on pre-flight rejection, `1` for explicit power, `1..=17` for auto-solve). */
	attempts: number;
	/** Predicted flight duration in milliseconds for the selected or best attempt. */
	flightDurationMs?: number | null;
	/** Optional decoupled horizontal launch speed in m/s selected by auto-solve on deep downward drops (e.g. under low doorway lintels). Pass back alongside `power` on `jump-to` to replay the exact previewed trajectory. */
	horizontalSpeedOverride?: number | null;
	/** Predicted first-impact touchdown surface position (not the final post-slide resting position; the character may coast slightly forward on touchdown under ground friction), or the closest diagnostic landing when `reachable == false`. */
	landedPosition?: WorldPosition | null;
	/** Selected or auto-solved jump power (`null` if pre-flight validation failed). */
	power?: number | null;
	/** `true` iff a collision-verified arc lands on the requested target surface. */
	reachable: boolean;
	/** Structured reason when `reachable == false`. */
	reason?: TargetedJumpUnreachableReason | null;
	/** Sampled `WorldPosition` points along the collision-simulated physics trajectory, present when `includeTrajectory: true` was requested. */
	trajectory?: WorldPosition[] | null;
}

/** Signed character motion perpendicular to the facing axis. */
export type LateralMotion = "left" | "right";

/** Settlement outcome of `select-character` or `logout`. */
export interface LifecycleOutcome {
	lifecycle: LifecyclePhase;
	rejection?: string | null;
}

/** Coarse client lifecycle phase identifier shared identically across discovery records, `GET /v1/info`, and settlement outcomes (`"in-world"`, `"portal-space"`, etc.). */
export type LifecyclePhase = "connecting" | "authenticating" | "character-selection" | "entering-world" | "portal-space" | "in-world" | "logging-out" | "exiting";

/** Detailed client lifecycle state advertised in `ApiInfo.lifecycleDetail` and `lifecycle` events. */
export type LifecyclePhaseView = {
	kind: "connecting";
} | {
	kind: "authenticating";
} | {
	characters: ClientCharacterSummary[];
	kind: "character-selection";
	maxSlots: number;
	rejection?: string | null;
} | {
	characterGuid: Guid;
	kind: "entering-world";
} | {
	cause: ClientWorldActivationCause;
	kind: "portal-space";
	worldGeneration: number;
} | {
	kind: "in-world";
} | {
	kind: "logging-out";
} | {
	kind: "exiting";
	reason: string;
};

/** Event payload published when local steering concludes. */
export interface LocalNavigationFinished {
	correlationId: number;
	/** Cold-path `navigation`-policy stall diagnosis populated when `outcome` is `stuck` or `timed-out` under reduced point-containment movement; omitted otherwise. */
	navigationDetail?: NavigationStallDetail | null;
	outcome: LocalNavigationOutcome;
	/** Cold-path obstruction diagnosis populated when `outcome` is `stuck` and a collision scene is available; omitted for all other outcomes. */
	stuckDetail?: LocalNavigationStuckDetail | null;
}

/** Terminal outcome emitted once when a local steering operation ends. */
export type LocalNavigationOutcome = "arrived" | "stuck" | "target-lost" | "timed-out" | "cancelled" | "superseded" | "interrupted-by-user" | "interrupted-by-server" | "teleported";

/** Cold-path obstruction diagnosis attached to `LocalNavigationFinished` on `Stuck`. */
export interface LocalNavigationStuckDetail {
	/** Solid entity obstructing forward travel (e.g. closed door or blocking creature), when applicable. */
	blockingEntity?: Guid | null;
	/** Outward surface normal of the obstructing geometry or slope, when available. */
	normal?: Vector3 | null;
	/** Primary obstruction category along the player's attempted heading. */
	reason: ForwardObstructionKind;
}

/** High-level local steering goal executed through `MovementSystem`. */
export type LocalSteeringGoal = {
	arrivalDistance?: number;
	/** Target world position. Indoors, set `landblockId` to the target room's `cellId` from `GET /v1/world/cells`. Outdoors, steering follows streaming terrain even if `coords.z` is `0.0` (e.g. from `outdoor-coords` when `terrainResident` is `false`), and range, stuck-progress, and arrival distance are measured horizontally in XY. */
	destination: WorldPosition;
	finalHeading?: number | null;
	gait?: Gait;
	kind: "move-to";
} | {
	arrivalDistance?: number;
	finalHeading?: number | null;
	gait?: Gait;
	kind: "follow-path";
	waypointRadius?: number;
	waypoints: WorldPosition[];
} | {
	arrivalDistance?: number | null;
	gait?: Gait;
	kind: "approach";
	target: Guid;
} | {
	followDistance?: number;
	gait?: Gait;
	kind: "follow";
	target: Guid;
} | {
	heading: number;
	kind: "face-heading";
} | {
	kind: "face-entity";
	target: Guid;
};

/** Read-only snapshot of the currently active local steering operation. */
export interface LocalSteeringStatus {
	correlationId: number;
	goal: LocalSteeringGoal;
	origin: ControlSource;
	/** Current distance to the active waypoint/goal when measurable. */
	remainingDistance?: number | null;
	/** True when `Follow` is currently settled within range and awaiting target movement. */
	settled: boolean;
	/** Total waypoint count when `goal` is `follow-path`; omitted otherwise. */
	waypointCount?: number | null;
	/** Zero-based active waypoint index when `goal` is `follow-path`; omitted otherwise. */
	waypointIndex?: number | null;
}

/** Public tool classification and authored template knowledge for targeted lock interactions. */
export type LockToolFacts = {
	kind: "key";
} | {
	bonus?: number | null;
	kind: "lockpick";
};

/** Signed character motion along the facing axis. */
export type LongitudinalMotion = "forward" | "backward";

/** One active luminance augmentation track and its rank count. */
export interface LuminanceAugmentationEntry {
	count: number;
	kind: LuminanceAugmentationKind;
}

/** Luminance augmentation tracks surfaced on the retail character info sheet. */
export type LuminanceAugmentationKind = "baseDamage" | "specDamage" | "baseDamageReduction" | "specDamageReduction" | "baseCritDamage" | "specCritDamage" | "baseCritReduction" | "specCritReduction" | "surgeChance" | "itemManaUsage" | "itemManaGain" | "healing" | "skilledCraft" | "skilledSpec" | "allSkills";

/** Melee weapon mastery reported via `PropertyInt::MeleeMastery`. */
export type MeleeMastery = {
	kind: "unarmedWeapons";
} | {
	kind: "swords";
} | {
	kind: "axes";
} | {
	kind: "maces";
} | {
	kind: "spears";
} | {
	kind: "daggers";
} | {
	kind: "staves";
} | {
	kind: "twoHandedWeapons";
} | {
	id: number;
	kind: "unknown";
};

/** One missing spell component deficit reported inside `SpellCastReadinessView`. */
export interface MissingSpellComponentView {
	/** Units currently carried or equipped. */
	available: number;
	/** Formula component ID from the effective spell formula. */
	componentId: number;
	/** Component name from the static catalog, when available. */
	name?: string | null;
	/** Units required for a single cast. */
	required: number;
	/** Item template WCID required in carried or equipped inventory. */
	wcid: number;
}

/** Aggregate enchantment multipliers and additive modifiers applied to a stat. */
export interface ModifierBreakdownView {
	additive: number;
	contributions: ModifierContributionView[];
	multiplier: number;
}

/** One spell category's winning enchantment contribution on a stat. */
export interface ModifierContributionView {
	channel: EnchantmentChannel;
	effective: EnchantmentKey;
	operation: EnchantmentOperation;
	overridden: EnchantmentKey[];
	value: number;
}

/** Opt-in live-only motion sample pushed over WebSocket when `includeMotionHz` is enabled. */
export interface MotionEventFrame {
	guid: Guid;
	position: WorldPosition;
	timestampMs: number;
}

/** Core movement composition policy advertised by `GET /v1/info`. */
export type MovementPolicyView = "physical" | "navigation";

/** Cold-path stall diagnosis attached to `LocalNavigationFinished` when `navigation`-policy steering ends in `Stuck` or `TimedOut`. */
export interface NavigationStallDetail {
	/** Last uncommitted interpolation sample when different from the last committed pose. */
	candidatePosition?: WorldPosition | null;
	/** True while uncommitted interpolation remained outside any valid cell volume. */
	inVoid: boolean;
	/** Missing landblock owner when unloaded collision coverage blocked progress. */
	unavailableOwner?: Guid | null;
}

/** Flattened object appraisal payload returned on `request-appraisal` / `AppraisalCompleted`. Unlike internal `ObjectInspection` (which double-nests `details.details`), this surface places `kind` alongside a single `details` object and enriches `weapon.damageTypes` and `artwork.itemTypes` with decoded kebab-case flag names. */
export interface ObjectInspectionView {
	description?: string | null;
	details: unknown;
	guid: Guid;
	kind: InspectionSubjectKind;
	level?: number | null;
	name: string;
}

/** Result of `ApiPreviewRequest::OutdoorCoords`. */
export interface OutdoorCoordsPreview {
	/** Equivalent AC outdoor map coordinates (`lat`, `lon`, `alt`, and printed `label`). */
	outdoorCoords: OutdoorCoordsView;
	/** Canonical outdoor `WorldPosition` (on `coords -> position` conversion, `coords.z` is sampled from resident terrain when `terrainResident` is `true`, or from the static terrain catalog when non-resident, falling back to `0.0` only if no terrain source is available; on `position -> coords`, preserves the caller's `coords.z`). */
	position: WorldPosition;
	/** `true` when `coords` was resolved against resident terrain (`false` when sampled from the static terrain catalog or unavailable). */
	terrainResident: boolean;
}

/** Outdoor AC map coordinates corresponding to an outdoor `WorldPosition`. */
export interface OutdoorCoordsView {
	/** Elevation in world meters (`coords.z`). */
	alt: number;
	/** Standard AC map notation (e.g. `"42.3N, 15.8E"`). */
	label: string;
	/** Signed unbiased latitude in degrees (North positive, South negative). */
	lat: number;
	/** Signed unbiased longitude in degrees (East positive, West negative). */
	lon: number;
}

/** Wire envelope carrying an outgoing unknown / custom-server opcode. */
export type OutgoingCustomOpcodeKind = "message" | "game-action";

/** One circular hazard/avoidance zone accepted by `POST /v1/preview` (`kind: "path"`). */
export interface PathAvoidZoneSpec {
	/** Center of the avoid zone (indoor or outdoor `WorldPosition`). */
	position: WorldPosition;
	/** Horizontal exclusion radius in meters (default `3.0`; finite in `[0.5, 25.0]`). */
	radius?: number | null;
}

/** Structured diagnostic reason returned when [`PathResult::reachable`] is `false`. */
export type PathFailureReason = "start-off-mesh" | "goal-off-mesh" | "blocked-by-door" | "node-budget-exceeded" | "goal-unreachable";

/** Result of unified `ApiPreviewRequest::Path`. */
export interface PathPreview {
	/** Present when `includeDynamicDoors: true` and all routes are blocked by a currently visible/ retained solid closed dynamic door. */
	blockedByDoor?: Guid | null;
	/** Indices into `waypoints` where the path steps across a directed vertical drop portal. */
	dropWaypointIndices?: number[];
	/** Present when `reachable` is `false`, identifying why no route was returned. */
	failureReason?: PathFailureReason | null;
	/** Remaining estimated macro distance (meters) from the final waypoint to `to` when `reachedGoal` is `false` and macro terrain routing ran. */
	macroRemainingDistance?: number | null;
	/** `true` when a traversable route (full to `to`, or receding-horizon leg toward a far-field outdoor target) exists without hitting a currently visible/retained solid closed door. */
	reachable: boolean;
	/** `true` when `waypoints` reach `to` (or within `arrivalRadius`); `false` when returning a receding-horizon resident frontier prefix toward a non-resident outdoor target, or when `reachable` is `false`. */
	reachedGoal: boolean;
	/** Total 3D polyline length of `waypoints` from `from` in meters. */
	totalDistance: number;
	/** Ordered, funnel-smoothed 3D `WorldPosition` waypoints ready for `steer` (`kind: "follow-path"`), capped at `128`. Each waypoint carries its exact owning `landblockId` (indoor `EnvCell` ID indoors, normalized outdoor cell ID outdoors). */
	waypoints: WorldPosition[];
}

/** How a grounded actor can traverse an indoor cell portal. */
export type PortalTraversalKind = "walk" | "drop" | "ledge" | "none";

/** Character advancement intent accepted by `POST /v1/command` (`progression`) and `POST /v1/preview` (`progression`). */
export type ProgressionCommandSpec = {
	kind: "raise";
	ranks?: number;
	target: StatTargetView;
} | {
	kind: "raise-max";
	target: StatTargetView;
} | {
	kind: "train";
	skill: SkillType;
};

/** One quoted intent row returned by `ApiPreviewRequest::Progression`. */
export interface ProgressionEvaluationView {
	intent: ProgressionCommandSpec;
	outcome: ProgressionQuoteOutcomeView;
}

/** Local progression dispatch/rejection feedback emitted on `character_sheet`. */
export type ProgressionFeedbackView = {
	kind: "submitted";
	target: StatTargetView;
} | {
	intent: ProgressionCommandSpec;
	kind: "rejected";
	reason: string;
} | {
	intent: ProgressionCommandSpec;
	kind: "dispatch-failed";
	message: string;
};

/** Settlement outcome of a `progression` command (`raise`, `raise-max`, or `train`). */
export interface ProgressionOutcome {
	creditsSpent: number;
	error?: string | null;
	previousRanks: number;
	resultingRanks: number;
	succeeded: boolean;
	target: StatTargetView;
	training?: TrainingLevel | null;
	xpSpent: number;
}

/** Batched dry-run progression quote response (`POST /v1/preview` `progression`). */
export interface ProgressionPreview {
	evaluations: ProgressionEvaluationView[];
}

/** Evaluation outcome for one intent in `ProgressionPreview`. */
export type ProgressionQuoteOutcomeView = {
	availableCredits: number;
	/** Current available experience as a decimal string. */
	availableXp: string;
	creditsSpent: number;
	kind: "available";
	resultingRanks: number;
	xpSpent: number;
} | {
	kind: "unavailable";
	reason: ProgressionUnavailableView;
};

/** Typed reason a progression intent cannot currently be executed. */
export type ProgressionUnavailableView = {
	kind: "character-not-ready";
} | {
	kind: "awaiting-target-update";
} | {
	kind: "character-unavailable";
} | {
	kind: "target-unavailable";
} | {
	kind: "not-trainable";
} | {
	kind: "already-trained";
} | {
	kind: "skill-not-trained";
} | {
	kind: "invalid-rank-count";
} | {
	kind: "rank-cap";
} | {
	/** Available experience as a decimal string. */
	available: string;
	kind: "insufficient-xp";
	required: number;
} | {
	available: number;
	kind: "insufficient-credits";
	required: number;
} | {
	kind: "inconsistent-experience";
};

/** Reusable missile supply, independent of combat controls and HUD formatting. */
export type ProjectileSupply = {
	/** Core may appraise this source to establish its consumption policy. */
	appraisal?: Guid | null;
	kind: "pending";
} | {
	kind: "not-applicable";
} | {
	/** Quantity of the equipped ammunition or thrown weapon, excluding reserves. */
	count: number;
	kind: "finite";
} | {
	kind: "unlimited";
};

export interface Quaternion {
	w: number;
	x: number;
	y: number;
	z: number;
}

/** Ranged/magic mastery reported via `PropertyInt::RangedMastery`. */
export type RangedMastery = {
	kind: "bows";
} | {
	kind: "crossbows";
} | {
	kind: "thrownWeapons";
} | {
	kind: "magicalSpells";
} | {
	id: number;
	kind: "unknown";
};

/** One ray result within `RaycastPreview`. */
export interface RaycastHitView {
	/** Hit distance from `from` in meters, or `null` on miss. */
	distance?: number | null;
	/** Populated with the occluding door's GUID when `includeDynamicDoors: true` hit a closed door. */
	entityGuid?: Guid | null;
	/** `true` when the ray intersected static geometry or a blocking dynamic door before reaching `to`. */
	hit: boolean;
	/** Unit surface normal at the hit point in AC coordinates (`+Z` up), or `null` on miss. */
	normal?: Vector3 | null;
	/** Normalized world position of the first hit (`landblockId` set to the hit indoor EnvCell or outdoor cell, ready to pass into markers/pathing), or `null` on miss. */
	position?: WorldPosition | null;
	/** Actual starting pose when it differed from the caller's request — either because `from: null` was clamped below a low ceiling/lintel/sloped wall, or because an explicit indoor `from` fell outside `from.landblockId` into outdoors or another cell. Omitted on normal rays. */
	resolvedOrigin?: WorldPosition | null;
	/** `true` when part of the ray crossed an unloaded/uncovered landblock. */
	uncovered: boolean;
}

/** World point accepted by `POST /v1/preview` (`kind: "raycast"`). Accepts either a rotation-free `WorldPoint` (`{ landblockId, coords }`, such as `ScreenshotCameraView.position`) or a full `WorldPosition` (the optional `rotation` field is accepted and ignored so callers can also pass `self.position` or `entity.position` directly). */
export interface RaycastPoint {
	coords: Vector3;
	landblockId: Guid;
	rotation?: Quaternion | null;
}

/** Result of `ApiPreviewRequest::Raycast`. */
export interface RaycastPreview {
	results: RaycastHitView[];
}

/** One ray segment for batch static collision raycasting (`POST /v1/preview` `raycast`). Rays automatically cross indoor EnvCell portals and indoor/outdoor building doorways along `from -> to`. Indoors, set `from.landblockId` to the EnvCell containing `from.coords` (when `from.coords` lies outside `from.landblockId`, placement recovers only if a single resident cell volume contains it). */
export interface RaycastSpec {
	/** Start position; defaults to the local player's position + 1.5m eye height when omitted. */
	from?: RaycastPoint | null;
	/** End target position in world coordinates. */
	to: RaycastPoint;
}

/** Built-in travel actions; spell casting and privileged map teleport are separate behaviors. */
export type RecallDestination = "lifestone" | "marketplace" | "house" | "allegiance-housing" | "allegiance-hometown" | "pk-arena" | "pk-lite-arena";

/** Carried item consumed or removed from inventory during a `use-item` command. */
export interface RemovedInventoryItemView {
	container: Guid;
	guid: Guid;
	name: string;
	previousStackCount?: number | null;
	wcid?: number | null;
}

/** Elemental or physical damage resistance stat affected by enchantments. */
export type ResistanceStat = "slash" | "pierce" | "bludgeon" | "fire" | "cold" | "acid" | "electric" | "nether";

export interface Resistances {
	acid: number;
	bludgeon: number;
	cold: number;
	electric: number;
	fire: number;
	nether: number;
	pierce: number;
	slash: number;
}

/** One record retained exactly once even if several affected-stat groups refer to it. */
export interface ResolvedEnchantment {
	key: EnchantmentKey;
	kind: EnchantmentKind;
	powerLevel: number;
	remainingSeconds?: number | null;
	spellCategory: number;
	statModKey: number;
	statModType: number;
	statModValue: number;
}

/** Reusable semantic snapshot; frontends choose filters and display order. */
export interface ResolvedEnchantments {
	/** Unique item reuse groups, separate from ordinary spell presentation and stacking. */
	cooldowns: GroupCooldown[];
	groups: EnchantmentLayerGroup[];
	instances: ResolvedEnchantment[];
}

/** Gameplay resting postures, distinct from similarly named social animations. */
export type RestPosture = "standing" | "crouching" | "sitting" | "lying";

/** Result of `ApiPreviewRequest::Salvage`. */
export type SalvagePreview = {
	bags: SalvagePreviewBagView[];
	kind: "ready";
	tool: Guid;
} | {
	items: Guid[];
	kind: "pending-details";
	tool: Guid;
} | {
	kind: "rejected";
	reason: string;
};

/** One estimated salvage bag produced by `ApiPreviewRequest::Salvage`. */
export interface SalvagePreviewBagView {
	materialType: string;
	units: number;
	workmanship: number;
}

/** Typed dispatch outcome emitted by `ApiEvent::SalvageSubmitted`. */
export type SalvageSubmitOutcomeView = {
	kind: "rejected";
	reason: string;
} | {
	evaluation: SalvagePreview;
	kind: "changed";
} | {
	kind: "dispatched";
};

export interface SchemaNamePath {
	/** OpenAPI component schema name (e.g. `ApiCommand`, `EntitySummary`, `CharacterSheetView`). */
	name: string;
}

/** AC-space pinhole camera projection matching the exact frame captured by `GET /v1/screenshot`. To unproject a 0-indexed pixel `(u, v)` (top-left origin, pixel center `(u + 0.5, v + 0.5)`) into a unit ray direction in AC world axes (`+X` east, `+Y` north, `+Z` up): - `ndcX = ((u + 0.5) / width) * 2.0 - 1.0` - `ndcY = 1.0 - ((v + 0.5) / height) * 2.0` - `tanHalfFov = tan(fovYDeg * PI / 360.0)` - `dir = normalize(forward + right * (ndcX * tanHalfFov * aspect) + up * (ndcY * tanHalfFov))` Pass `position` directly as `from` and `{ landblockId: position.landblockId, coords: position.coords + dir * maxDistance }` as `to` in `POST /v1/preview` (`kind: "raycast"`). */
export interface ScreenshotCameraView {
	/** Exact renderer projection aspect ratio (`renderWidth / renderHeight`), preserved even if `maxWidth` rounding introduces sub-pixel aspect drift between `width` and `height`. */
	aspect: number;
	/** Far clip plane distance in meters. */
	far: number;
	/** Unit camera forward axis in AC world space (`+X` east, `+Y` north, `+Z` up). */
	forward: Vector3;
	/** Vertical field of view in degrees. */
	fovYDeg: number;
	/** Encoded image height in pixels (after `maxWidth` scaling). */
	height: number;
	/** Near clip plane distance in meters. */
	near: number;
	/** Camera eye position in AC world space (`landblockId` is the eye's indoor EnvCell when indoors, or the outdoor landblock owner `0xXXXXFFFF` when outdoors). */
	position: WorldPoint;
	/** Unit camera right axis in AC world space. */
	right: Vector3;
	/** Unit camera up axis in AC world space. */
	up: Vector3;
	/** Encoded image width in pixels (after `maxWidth` scaling). */
	width: number;
}

export interface ScreenshotQuery {
	/** Maximum image width in pixels (`64..=2560`, default `960`; aspect ratio preserved). */
	maxWidth?: number;
	/** JPEG quality in `[0.1, 1.0]` (default `0.8`). */
	quality?: number;
}

/** Encoded HUD-free 3D viewport screenshot and frame-atomic camera projection (`GET /v1/screenshot`). */
export interface ScreenshotView {
	/** Frame-atomic AC-space camera projection for the rendered world frame, or `null` when captured on a non-world screen (such as character selection). */
	camera?: ScreenshotCameraView | null;
	/** MIME type of the encoded image (e.g. `"image/jpeg"`). */
	contentType: string;
	/** Standard base64-encoded image bytes. */
	dataBase64: string;
}

/** Currently selected entity in the frontend UI (`GET /v1/selection`). */
export interface SelectionView {
	/** Selected entity GUID in decimal, or `null` when nothing is selected. */
	guid?: Guid | null;
}

/** Current local-player vitals, pose, combat stance, busy state, and economy summary. */
export interface SelfView {
	/** Whether the local player's physical body is currently airborne. */
	airborne: boolean;
	/** Last server-authoritative player position (`Entity::position`). */
	authoritativePosition?: WorldPosition | null;
	burden?: number | null;
	busy?: BusyOperationKind | null;
	combatMode: string;
	confirmation?: ConfirmationView | null;
	/** Current surface-contact state (`"grounded"`, `"sliding"`, `"airborne"`, or `"unknown"`). Useful for distinguishing steep-slope sliding from flat-ground obstacles after `steer` stalls. */
	contact: ContactStateView;
	guid: Guid;
	/** Current facing heading in AC radians (`0 = West`, `PI/2 = North`, `PI = East`, `3*PI/2 = South`, increasing clockwise). */
	heading?: number | null;
	health: number;
	healthMax: number;
	/** Active queued or in-flight targeted jump, if any. */
	jump?: TargetedJumpStatus | null;
	mana: number;
	manaMax: number;
	name?: string | null;
	navigation?: LocalSteeringStatus | null;
	/** Outdoor AC map coordinates when outdoors; `null` indoors or when position is unavailable. */
	outdoorCoords?: OutdoorCoordsView | null;
	/** Local simulated runtime pose (falls back to server-authoritative pose when absent). */
	position?: WorldPosition | null;
	pyreals?: number | null;
	serverTime?: number | null;
	spellCastTarget?: Guid | null;
	/** Whether the server requires carried spell components for casting (`false` when `PropertyBool::SpellComponentsRequired = false` is replicated for componentless casting). */
	spellComponentsRequired: boolean;
	stamina: number;
	staminaMax: number;
}

/** Nonzero augmentation or enlightenment bonus applied to a skill. */
export interface SkillBonusContributionView {
	source: SkillBonusSourceView;
	value: number;
}

/** Source of a server-owned flat bonus on a skill. */
export type SkillBonusSourceView = "allSkills" | "skilledMelee" | "skilledMissile" | "skilledMagic" | "enlightenment" | "jackOfAllTrades" | "specializedLuminance";

/** Detailed formula, augmentation, vitae, and modifier breakdown for a skill. */
export interface SkillBreakdownView {
	baseBonuses: SkillBonusContributionView[];
	currentBonuses: SkillBonusContributionView[];
	finalization: StatFinalizationView;
	formula: SkillFormulaBreakdownView;
	modifiers: ModifierBreakdownView;
	vitae: number;
	wideAdditiveRounded: number;
	wideModifiers: ModifierContributionView[];
}

/** Static skill metadata from `SkillTable` with retail EoR credit costs. */
export interface SkillDefinitionView {
	description: string;
	id: number;
	name: string;
	/** Skill credit cost to upgrade from Trained to Specialized. */
	specializedCost: number;
	/** Skill credit cost to train from Untrained to Trained (`0` for always-trained skills such as `ArcaneLore`, `Jump`, `Run`, `Loyalty`, `MagicDefense`, and `Salvaging`). */
	trainedCost: number;
}

/** Outcome of an authored skill formula evaluation. */
export type SkillFormulaBreakdownView = {
	formula: AttributeFormulaBreakdownView;
	kind: "applied";
} | {
	kind: "no-formula";
} | {
	kind: "unusable";
};

/** Numeric skill stat record (`CharacterSkillView.stat`). */
export interface SkillStatView {
	base: number;
	breakdown: SkillBreakdownView;
	current: number;
	init: number;
	/** Maximum XP ranks allowed for the current training level (0 untrained/unusable, 208 trained, 226 specialized). */
	maxRanks: number;
	/** Cumulative total XP required to reach `ranks + 1` (subtract `spentXp` for remaining XP), or `null` when untrained/unusable or at cap. */
	nextRankXp?: number | null;
	ranks: number;
	skillType: SkillType;
	/** Skill credit cost to upgrade from Trained to Specialized. */
	specializedCost: number;
	spentXp: number;
	/** Skill credit cost to train from Untrained to Trained (`0` for always-trained skills such as `ArcaneLore`, `Jump`, `Run`, `Loyalty`, `MagicDefense`, and `Salvaging`). */
	trainedCost: number;
	training: TrainingLevel;
}

export type SkillType = "Axe" | "Bow" | "Crossbow" | "Dagger" | "Mace" | "MeleeDefense" | "MissileDefense" | "Sling" | "Spear" | "Staff" | "Sword" | "ThrownWeapon" | "UnarmedCombat" | "ArcaneLore" | "MagicDefense" | "ManaConversion" | "Spellcraft" | "ItemTinkering" | "AssessPerson" | "Deception" | "Healing" | "Jump" | "Lockpick" | "Run" | "Awareness" | "ArmsAndArmorRepair" | "AssessCreature" | "WeaponTinkering" | "ArmorTinkering" | "MagicItemTinkering" | "CreatureEnchantment" | "ItemEnchantment" | "LifeMagic" | "WarMagic" | "Leadership" | "Loyalty" | "Fletching" | "Alchemy" | "Cooking" | "Salvaging" | "TwoHandedCombat" | "Gearcraft" | "VoidMagic" | "HeavyWeapons" | "LightWeapons" | "FinesseWeapons" | "MissileWeapons" | "Shield" | "DualWield" | "Recklessness" | "SneakAttack" | "DirtyFighting" | "Challenge" | "Summoning";

/** Combined social state (`GET /v1/social`). */
export interface SocialView {
	allegiance: AllegianceView;
	contracts?: ContractsSnapshot | null;
	fellowship?: FellowshipView | null;
	friends?: FriendView[] | null;
	squelch?: SquelchView | null;
}

/** Caller intent for a spellbook cast; normal casting resolves spell semantics. */
export type SpellCastAim = {
	kind: "normal";
	selection?: Guid | null;
} | {
	kind: "untargeted";
};

/** Live character prerequisites for casting an inspected spell right now. */
export interface SpellCastReadinessView {
	/** Whether a casting implement (`EquipMask::CASTER`) is currently equipped. */
	hasCasterEquipped: boolean;
	/** Whether carried/equipped inventory satisfies every component in the effective formula (accounting for foci, infused-school augmentations, and prismatic tapers; `null` while formula, component catalog, or inventory rosters are pending). */
	hasComponents?: boolean | null;
	/** Whether the character is currently in `"magic"` combat mode. */
	inMagicMode: boolean;
	/** Whether the character knows this spell (`null` before spellbook login state arrives). */
	known?: boolean | null;
	/** Missing component deficits when `hasComponents` is `false`; omitted when all required components are present or readiness is pending. */
	missingComponents?: MissingSpellComponentView[] | null;
	/** Whether current mana is at least the spell's `baseMana` (`null` if spell metadata is absent). */
	sufficientMana?: boolean | null;
}

/** Recipient source for an ordinary spellbook cast, independent of UI selection. */
export type SpellCastingRoute = "self-target" | "untargeted" | "selected-target";

/** Retail spell component categories used for the component buyer's category filter. */
export type SpellComponentCategory = "scarab" | "herb" | "powder" | "potion" | "talisman" | "taper" | "pea";

/** Static mapping from a formula component ID to the item template used for restocking. */
export interface SpellComponentView {
	/** Restocking category when the component has one. */
	category?: SpellComponentCategory | null;
	/** ID found in spell formula slots. */
	componentId: number;
	/** Name from the component table. */
	name: string;
	/** Absent for formula elements without an item template. */
	wcid?: number | null;
}

export interface SpellComponentsQuery {
	/** Case-insensitive substring match on component name. */
	search?: string | null;
}

/** Static spell metadata from `SpellCatalog`. */
export interface SpellDefinitionView {
	baseMana: number;
	baseRangeConstant: number;
	baseRangeMod: number;
	bitfield: number;
	/** Decoded targeting route (`self-target`, `untargeted`, or `selected-target`). */
	castingRoute: SpellCastingRoute;
	category: number;
	/** Authored formula component IDs, independent of the current character. */
	components: number[];
	description: string;
	duration?: number | null;
	/** Character-specific formula, present when requested. */
	effectiveComponents?: CharacterSpellFormulaView | null;
	iconId: number;
	id: number;
	/** True when the spell is beneficial (buff/heal/etc.) rather than harmful. */
	isBeneficial: boolean;
	name: string;
	power: number;
	school: string;
}

/** Formula availability inside `SpellInspectionPreview::Ready`. */
export type SpellFormulaPreview = {
	kind: "pending";
} | {
	/** Ordered effective formula slots as component IDs, including trailing zeros. */
	components: number[];
	/** Resolved ingredients when a component catalog is available. */
	ingredients?: SpellIngredientView[] | null;
	kind: "ready";
} | {
	detail: string;
	kind: "failed";
};

export interface SpellIdPath {
	/** Decimal spell ID. */
	id: number;
}

/** Optional character-dependent projection of a catalog spell. */
export type SpellInclude = "effectiveComponents";

/** One effective formula ingredient, grouped by formula component ID. */
export interface SpellIngredientView {
	/** ID shared with the raw slots and component catalog. */
	componentId: number;
	/** Absent when the component definition is unavailable. */
	name?: string | null;
	/** Number of occurrences in one cast of the spell. */
	unitsPerCast: number;
	/** Item template ID for `set-component-targets`, when the catalog maps one. */
	wcid?: number | null;
}

/** Result of `ApiPreviewRequest::SpellInspection`. */
export type SpellInspectionPreview = {
	kind: "pending";
} | {
	kind: "missing";
} | {
	formula: SpellFormulaPreview;
	kind: "ready";
	rangeMetres: number;
	readiness: SpellCastReadinessView;
};

export interface SpellQuery {
	/** Include the active character's effective ingredients. */
	include?: SpellInclude | null;
}

/** Known spells and active cast target (`GET /v1/self/spells`). */
export interface SpellbookView {
	/** Current target GUID of an in-progress spell cast, if any. */
	castTarget?: Guid | null;
	/** Spell IDs known by the local character, or `null` before character login completes. */
	knownSpells?: number[] | null;
}

export interface SpellsQuery {
	/** Restrict results to spells for which the character currently carries all effective components. */
	hasComponents?: boolean;
	/** Comma-separated decimal spell IDs. */
	ids?: string | null;
	/** Include the active character's effective ingredients. */
	include?: SpellInclude | null;
	/** When `true`, returns only spells known by the local character. */
	known?: boolean;
	/** Case-insensitive substring match on magic school name. */
	school?: string | null;
	/** Case-insensitive substring match on spell name. */
	search?: string | null;
}

/** Result of `ApiPreviewRequest::SphereSweep`. */
export interface SphereSweepPreview {
	anchor: Guid;
	blocked: boolean;
	fraction: number;
	normal?: Vector3 | null;
	point: Vector3;
	uncovered: boolean;
}

/** One squelched character or account record (`SquelchView.characters`). */
export interface SquelchCharacterView {
	account: boolean;
	coverage: string;
	guid: Guid;
	name: string;
	removalScope?: string | null;
}

export type SquelchCommandSpec = {
	kind: "add";
	name: string;
	scope?: SquelchScope;
} | {
	guid: Guid;
	kind: "remove";
	scope?: SquelchScope;
};

/** Global squelch filter summary (`SquelchView.globals`). */
export interface SquelchGlobalView {
	coverage: string;
	name: string;
}

/** Target scope; the owning player's list always belongs to one character. */
export type SquelchScope = "account" | "character";

/** Squelch/ignore database summary (`SocialView.squelch`). */
export interface SquelchView {
	accounts: Record<string, Guid>;
	characters: SquelchCharacterView[];
	globals: SquelchGlobalView;
}

/** One active standard augmentation track and its rank count. */
export interface StandardAugmentationEntry {
	count: number;
	kind: StandardAugmentationKind;
}

/** Standard augmentation tracks surfaced on the retail character info sheet. */
export type StandardAugmentationKind = "innateStrength" | "innateEndurance" | "innateCoordination" | "innateQuickness" | "innateFocus" | "innateSelf" | "resistanceSlash" | "resistancePierce" | "resistanceBlunt" | "resistanceAcid" | "resistanceNether" | "resistanceFire" | "resistanceFrost" | "resistanceLightning" | "specializeSalvaging" | "specializeItemTinkering" | "specializeArmorTinkering" | "specializeMagicItemTinkering" | "specializeWeaponTinkering" | "specializeGearcraft" | "extraPackSlot" | "increasedCarryingCapacity" | "lessDeathItemLoss" | "spellsRemainPastDeath" | "criticalDefense" | "bonusXp" | "bonusSalvage" | "bonusImbueChance" | "fasterRegen" | "increasedSpellDuration" | "infusedCreatureMagic" | "infusedItemMagic" | "infusedLifeMagic" | "infusedWarMagic" | "infusedVoidMagic" | "skilledMelee" | "skilledMissile" | "skilledMagic" | "damageBonus" | "damageReduction" | "criticalExpertise" | "criticalPower" | "jackOfAllTrades";

/** Rounding and floor step applied when computing an effective stat value. */
export interface StatFinalizationView {
	beforeRounding: number;
	minimum: number;
	result: number;
	rounded: number;
}

/** Stat target currently awaiting an authoritative progression change (`CharacterSheetView.guardedTargets`). */
export type StatTargetView = {
	attribute: AttributeType;
	kind: "attribute";
} | {
	kind: "vital";
	vital: VitalType;
} | {
	kind: "skill";
	skill: SkillType;
};

/** Observed reasons a summon stopped participating; removal does not prove death. */
export type SummonEndCause = "death" | "server-removal";

/** Summoning specialty reported via `PropertyInt::SummoningMastery`. */
export type SummoningMastery = {
	kind: "primalist";
} | {
	kind: "necromancer";
} | {
	kind: "naturalist";
} | {
	id: number;
	kind: "unknown";
};

/** Terminal outcome emitted on `jump-finished` (for admitted jumps) or returned inline on pre-flight rejections (`correlation_id: None`, no event emitted). */
export interface TargetedJumpFinished {
	/** Core-minted correlation ID for admitted jumps (`None` for pre-flight rejections). */
	correlationId?: number | null;
	/** Whether touchdown was within support-sphere tolerance of the requested target. */
	matchedTarget: boolean;
	origin: ControlSource;
	outcome: TargetedJumpOutcome;
	/** Actual player position when the jump settled or was rejected. */
	position?: WorldPosition | null;
	/** Power actually committed (`None` if rejected before takeoff). */
	power?: number | null;
	/** Diagnostic predicted first-impact landing point when `outcome == RejectedUnreachable`. */
	predictedLanding?: WorldPosition | null;
	/** Structured reachability reason when `outcome == RejectedUnreachable`. */
	unreachableReason?: TargetedJumpUnreachableReason | null;
}

/** Terminal outcome of an admitted or pre-flight-rejected targeted jump command. */
export type TargetedJumpOutcome = "landed" | "rejected-unreachable" | "rejected-airborne" | "rejected-unsupported" | "rejected-overburdened" | "rejected-launch" | "interrupted-by-user" | "cancelled" | "superseded" | "teleported" | "timed-out";

/** Active targeted jump snapshot exposed on `SelfView` while a jump is queued or in-flight. */
export interface TargetedJumpStatus {
	correlationId: number;
	power: number;
	target: WorldPosition;
}

/** Structured reason why a targeted jump preview or auto-solve could not reach its target. */
export type TargetedJumpUnreachableReason = "airborne" | "out-of-range" | "insufficient-power" | "blocked" | "non-walkable-target" | "collision-unavailable" | "flight-horizon-exhausted" | "body-unavailable" | "invalid-target";

/** A negotiation command captures its partner; additions and acceptance also capture the displayed offer. */
export type TradeRequest = {
	kind: "open";
	partner: Guid;
} | {
	/** Whole sources selected by the frontend, deduplicated during admission. */
	items: Guid[];
	kind: "add";
	/** Negotiation identity captured by the gesture. */
	partner: Guid;
	/** Exact displayed offer, checked before any additions are sent. */
	revision: number;
} | {
	kind: "accept";
	partner: Guid;
	revision: number;
} | {
	kind: "withdraw";
	partner: Guid;
} | {
	kind: "reset";
	partner: Guid;
} | {
	kind: "close";
	partner: Guid;
};

/** Active player-to-player trade negotiation state. */
export interface TradeSessionView {
	initiatorGuid: Guid;
	partnerGuid: Guid;
	partnerSide: TradeSideView;
	/** Monotonic client revision required by `trade` `add` and `accept` actions. */
	revision: number;
	selfSide: TradeSideView;
}

/** One participant's side of an active player-to-player trade window. */
export interface TradeSideView {
	accepted: boolean;
	guid: Guid;
	items: Guid[];
}

/** Player-to-player trade snapshot (`GET /v1/trade` and `TradeUpdated` events). */
export interface TradeView {
	/** Offered item GUIDs still awaiting server acknowledgment. */
	pendingItems: Guid[];
	/** Active trade session, or `null` when no trade window is open. */
	trade?: TradeSessionView | null;
}

export type TrainingLevel = "Unusable" | "Untrained" | "Trained" | "Specialized";

export type Turn = "left" | "right";

/** Local UI chat/log print styling (never transmitted to the game server). */
export type UiPrintStyle = "info" | "warn" | "error" | "system" | "combat" | "magic" | "trade";

/** Non-retail / custom-server raw property maps keyed by decimal numeric property ID. */
export interface UnknownEntityPropertiesView {
	bools?: Record<string, boolean>;
	dids?: Record<string, Guid>;
	floats?: Record<string, number>;
	iids?: Record<string, Guid>;
	int64s?: Record<string, number>;
	ints?: Record<string, number>;
	strings?: Record<string, string>;
}

export interface Vector3 {
	x: number;
	y: number;
	z: number;
}

/** Projected balance of one currency affected by a vendor trade draft. */
export interface VendorCurrencyQuoteView {
	current: number;
	name: string;
	projected: number;
	wcid: number;
}

/** Complete price and affordability breakdown for a valid vendor trade draft. */
export interface VendorDraftQuoteView {
	affordable: boolean;
	buys: VendorLineQuoteView[];
	currencies: VendorCurrencyQuoteView[];
	sells: VendorLineQuoteView[];
}

/** User-selected restrictions for a component fill. */
export interface VendorFillOptions {
	/** Ceiling on the additional cost of this fill, in pyreals. */
	budget?: number | null;
	/** If set, fill only this retail category. */
	category?: SpellComponentCategory | null;
}

/** Proposed additions and any remaining limits on the fill. */
export interface VendorFillView {
	/** The next component's purchase would have exceeded the additional budget. */
	budgetReached: boolean;
	/** Exact vendor-trade payload after adding available components. */
	draft: VendorTradeSpec;
	/** Unavailable quantities for evaluated targets. */
	shortfalls: ComponentShortfall[];
}

/** Agent-friendly summary of one item stocked by an open vendor. */
export interface VendorItemView {
	category: string;
	guid: Guid;
	maxStackSize?: number | null;
	name: string;
	stackCount: number;
	/** Quoted purchase price for 1 unit under the vendor's buy multiplier, when calculable. */
	unitBuyPrice?: number | null;
	/** Intrinsic per-unit value (pyreals or alternate currency base). */
	value: number;
	/** Remaining vendor supply (`None` means unlimited stock). */
	vendorSupply?: number | null;
	wcid: number;
}

/** Quoted single buy or sell line inside `VendorDraftQuoteView`. */
export interface VendorLineQuoteView {
	amount: number;
	item: Guid;
	mergeKey?: number | null;
	total: number;
}

export interface VendorLineSpec {
	amount: number;
	item: Guid;
}

/** Evaluation verdict for `VendorPreviewView`. */
export type VendorPreviewOutcomeView = {
	fill?: VendorFillView | null;
	kind: "ready";
	quote: VendorDraftQuoteView;
} | {
	kind: "rejected";
	reason: string;
};

/** Result of `ApiPreviewRequest::Vendor`. */
export interface VendorPreviewView {
	outcome: VendorPreviewOutcomeView;
	sequence: number;
	vendor: Guid;
}

/** Terminal phase verdict on `VendorTradeResultView`. */
export type VendorTradeOutcomeView = {
	kind: "completed";
} | {
	kind: "failed";
	message: string;
	phase: VendorTradePhaseView;
};

/** Phase at which a vendor trade failed. */
export type VendorTradePhaseView = "selling" | "buying";

/** Typed settlement result of `vendor-trade` / `ApiEvent::VendorTradeFinished`. */
export interface VendorTradeResultView {
	outcome: VendorTradeOutcomeView;
	saleIssue?: string | null;
	sequence: number;
	sold: Guid[];
	vendor: Guid;
}

export interface VendorTradeSpec {
	buys?: VendorLineSpec[];
	/** Owned item GUIDs to sell (whole stacks). */
	sells?: Guid[];
	vendor: Guid;
}

/** Inclusive per-unit value bounds accepted by a vendor when buying from the player. */
export interface VendorValueLimitsView {
	maximum?: number | null;
	minimum?: number | null;
}

/** Open vendor inventory and pricing parameters (`GET /v1/vendor` and `VendorUpdated` events). */
export interface VendorView {
	alternateCurrencyAmount: number;
	alternateCurrencyName: string;
	alternateCurrencyWcid: number;
	buyMultiplier: number;
	items: VendorItemView[];
	merchandiseItemTypes: number;
	sellMultiplier: number;
	valueLimits: VendorValueLimitsView;
	vendorGuid: Guid;
}

/** Detailed formula, vitae, and modifier breakdown for a vital. */
export interface VitalBreakdownView {
	finalization: StatFinalizationView;
	formula?: AttributeFormulaBreakdownView | null;
	modifiers: ModifierBreakdownView;
	vitae: number;
}

export type VitalType = "Health" | "Stamina" | "Mana";

/** Optional waiting behavior for `POST /v1/command` and WS `command` frames. Commands with async runtime/server settlement under `until = "settled"` are `select-character`, `logout`, `recall`, `set-combat-mode`, `inventory`, `apply-equipment-set`, `auto-merge-container`, `close-container`, `use-entity`, `use-item`, `request-appraisal`, `steer` (`move-to`/ `follow-path`/`approach`/`face-heading`/`face-entity`), `jump-to`, `cast-spell`, and `vendor-trade`; other commands return `settled: false` immediately upon admission (`outcome: null`). */
export interface WaitPolicy {
	/** Optional timeout in milliseconds when `until = "settled"` (capped at `30_000`). When omitted, defaults to `25_000` for `recall` and teleport `cast-spell`s (whose channel / portal transition can take ~16-19s) and `10_000` for all other commands. */
	timeoutMs?: number | null;
	until?: WaitUntil;
}

export type WaitUntil = "accepted" | "settled";

/** Jump-reachability summary attached to a `WalkableSurfaceView` when `checkJumpReachable: true`. */
export interface WalkableSurfaceJumpView {
	/** Maximum body Z altitude reached along the simulated arc. */
	apexZ?: number | null;
	/** Predicted touchdown surface position (when verified or a close miss was simulated). */
	landedPosition?: WorldPosition | null;
	/** Lowest verified jump power in `[0.001, 1.0]` when reachable. */
	power?: number | null;
	/** `true` iff a collision-verified jump arc lands on this pad. */
	reachable: boolean;
	/** Structured reason when `reachable == false`. */
	reason?: TargetedJumpUnreachableReason | null;
}

/** One clearance-verified walkable landing pad returned by `ApiPreviewRequest::WalkableSurfaces`. */
export interface WalkableSurfaceView {
	/** Approximate planar (XY) area of the clustered pad in square meters. */
	area: number;
	/** Maximum AABB corner of the pad in `position.landblockId`'s landblock coordinate frame. */
	boundsMax: Vector3;
	/** Minimum AABB corner of the pad in `position.landblockId`'s landblock coordinate frame. */
	boundsMin: Vector3;
	/** Jump reachability from `from` (or current pose), populated when `checkJumpReachable: true`. */
	jump?: WalkableSurfaceJumpView | null;
	/** Average unit upward surface normal (`normal.z >= 0.664`, ready for `jump-to`). */
	normal: Vector3;
	/** Representative clearance-verified standing point on the pad (ready for `jump-to`). */
	position: WorldPosition;
}

/** Result of `ApiPreviewRequest::WalkableSurfaces`. */
export interface WalkableSurfacesPreview {
	/** Clustered landing pads sorted by ascending 3D distance from `center`. */
	surfaces: WalkableSurfaceView[];
	/** `true` when more valid pads were discovered than `limit`. */
	truncated: boolean;
}

/** Active outdoor navigation waypoint in the frontend HUD (`GET /v1/hud/waypoint`, h3d only). */
export interface WaypointView {
	/** Active outdoor waypoint, or `null` when no waypoint is set. */
	waypoint?: HudWaypointView | null;
}

/** Decoded weapon combat stats (`EntityDetail.weaponProfile`). */
export interface WeaponProfileView {
	damage: number;
	damageMod: number;
	/** Raw `DamageType` bitmask from the server weapon profile. */
	damageType: number;
	/** Decoded kebab-case `DamageType` flag names (e.g. `["fire"]`, `["slash", "pierce"]`, `["base"]`). */
	damageTypes: string[];
	damageVariance: number;
	maxVelocity: number;
	maxVelocityEstimated: number;
	weaponLength: number;
	weaponOffense: number;
	/** Numeric `SkillType` ID from the server weapon profile. */
	weaponSkill: number;
	/** Decoded `SkillType` variant name matching `/v1/self/sheet` and appraisal (e.g. `"LightWeapons"`, `"MissileWeapons"`). */
	weaponSkillName?: string | null;
	weaponTime: number;
}

export interface WorldCellsQuery {
	/** Optional decimal landblock or EnvCell GUID; defaults to the player's current landblock. */
	landblock?: number | null;
}

/** Resident indoor cell-portal graph for a landblock (`GET /v1/world/cells`). */
export interface WorldCellsView {
	/** All resident indoor cells in `landblockId` with their doorway portal connections. */
	cells: CellTopologyView[];
	/** Local player's current indoor EnvCell GUID, or `null` when outdoors or in another landblock. */
	currentCellId?: Guid | null;
	/** True when the local player is currently outdoors. */
	isOutdoor: boolean;
	/** Normalized landblock owner GUID (`(id & 0xFFFF_0000) | 0xFFFF`). */
	landblockId: Guid;
}

/** Rotation-free Asheron's Call world point (`landblockId` + local `coords`). Used by API surfaces where orientation has no meaning (e.g. ground ring centers and polyline vertices). Indoors, `landblockId` is an EnvCell GUID (`0xXXXX0100..=0xXXXXFFFE`); outdoors, it is an outdoor landblock/cell GUID. */
export interface WorldPoint {
	coords: Vector3;
	landblockId: Guid;
}

export interface WorldPosition {
	coords: Vector3;
	landblockId: Guid;
	rotation?: Quaternion;
}

/** Client-to-server WebSocket message (`WS /v1/ws`). */
export type WsClientFrame = {
	id: number;
	kind: "query";
	query: ApiQuery;
} | {
	id: number;
	kind: "preview";
	preview: ApiPreviewRequest;
} | {
	command: ApiCommand;
	id: number;
	kind: "command";
	wait?: WaitPolicy;
} | {
	id: number;
	/** Optional live throttled motion feed rate in Hz (1..=15); never stored in the ring buffer. */
	includeMotionHz?: number | null;
	kind: "subscribe";
	/** Optional starting sequence cursor for catch-up replay from the ring buffer. */
	since?: number | null;
	/** Empty subscribes to all semantic topics. */
	topics?: ApiEventTopic[];
};

/** Server-to-client WebSocket message (`WS /v1/ws`). */
export type WsServerFrame = {
	id: number;
	kind: "response";
	result: unknown;
} | {
	error: ApiError;
	id: number;
	kind: "error";
} | {
	envelope: ApiEventEnvelope;
	kind: "event";
} | {
	kind: "motion";
	motion: MotionEventFrame;
};
