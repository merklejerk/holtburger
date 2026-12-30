<script lang="ts">
	import { observeEntityAlertColors } from "../app/theme/entity-alert-theme";
	import { observeEntitySelectionColors } from "../app/theme/entity-selection-theme";
	import {
		retainRendererFailure,
		retainStartupFailure,
	} from "../app/desktop/app-failure-report";
	import { ClientSummonPresentation } from "./combat/summon-presentation";
	import { clientNativePerformance } from "../app/performance/native-performance";
	import { PerformanceSession } from "../app/performance/performance-session";
	import {
		statArtworkServices,
		type StatArtworkServices,
	} from "./character/stat-artwork";
	import { type InputPlatform } from "../lib/input/input-platform";

	import { applyUiScale } from "../app/theme/ui-scale";
	import UiTooltipHost from "../app/ui/UiTooltipHost.svelte";
	import {
		ClientRestPostureController,
		REST_POSTURE_LABELS,
		handleRestPostureKeydown,
	} from "./combat/rest-posture-controller";
	import { formatError } from "../lib/format-error";
	import { webGL2UploadErrorChecksEnabled } from "../lib/game/webgl/diagnostics";
	import { clientMinimapLandmark } from "./hud/minimap-policy";
	import { returnToLauncher as navigateToLauncher } from "../app/desktop/launcher-navigation";
	import type {
		ClientGameplayOption,
		ClientGameplayPreferences,
	} from "./session/host-contract";
	import type {
		UiThemeSelection,
		UiThemeSettings,
	} from "../app/theme/ui-theme-selection";
	import { bindClientAudioForeground } from "../app/desktop/audio-foreground";
	import ClientMusicControls from "./settings/ClientMusicControls.svelte";
	import { ClientTitleMusic, titleMusicUrl } from "./pregame/title-music";
	import DisplayConfirmation from "../app/settings/DisplayConfirmation.svelte";
	import ClientPregameSettings from "./pregame/ClientPregameSettings.svelte";
	import { choosePregameLocation } from "./pregame/pregame-tuning";
	import PowerIcon from "../assets/icons/hud-power.svg?component";
	import { provideItemCooldowns } from "./widgets/item-cooldowns.svelte";
	import "./client-canvas.css";
	import { persistPlayerVisualCapture } from "./character/visual-capture";
	import type { ClientVisualCacheTransport } from "./character/visual-cache-transport";
	import { FacingInputDispatch as ClientFacingInputDispatch } from "../lib/game/controls/facing-input-dispatch";
	import type { ClientMouseMovementInput } from "./session/viewport-mouse-controller";
	import { loadSoulEmotes } from "./social/soul-emotes";
	import { ClientEmoteController } from "./social/emote-controller";
	import type { SceneInterestMembership } from "../lib/game/runtime/render-scene-interest-controller";
	import { createPresentationFrameLoop } from "../app/performance/presentation-frame-loop";
	import { sceneMapPoint } from "../lib/game/map/map-coordinates";
	import type { MapWaypointTarget } from "../lib/game/map/map-waypoint";
	import { ClientApiCuePlayer } from "./hud/api-cue-player";
	import { sampleScreenshotCamera } from "../lib/game/selection/presented-camera-ray";
	import type { PrimaryCameraView } from "../lib/game/runtime/types";
	import {
		EMPTY_HUD_BARS_REPORT,
		projectHudBarsReport,
	} from "./hud/api-bars-report";
	import { ClientNavigationWaypointOwner } from "./world/navigation-waypoint";
	import { runClientAssetsCommand } from "./session/assets-command";
	import { runClientVersionCommand } from "./session/version-command";
	import { isLogopolisCommand } from "./hud/logopolis";
	import { runClientLocationCommand } from "./session/location-command";
	import { runClientApiCommand } from "./session/api-command";
	import { runClientScanCommand } from "./session/scan-command";
	import { runClientCopyEntityCommand } from "./session/copy-entity-command";
	import {
		isSelectedWorldEntityTaggable,
		runClientTagCommand,
		tagSelectedEntity,
		untagSelectedEntity,
	} from "./session/tag-command";
	import { ClientEntityTags, type EntityTagColors } from "./world/entity-tags";
	import { ClientDeathCommands } from "./combat/death-commands";
	import { runRecallCommand } from "./session/recall-command";
	import { runClientHelpCommand } from "./session/command-help";
	import {
		pluginCommandDefinitions,
		runClientPluginCommand,
	} from "./plugins/plugin-commands";
	import type { PluginsSnapshot } from "../app/plugins/plugin-manifest-contract";
	import {
		dispatchPluginAction,
		dispatchPluginSlashCommand,
		reloadPlugin,
		subscribePluginsSnapshot,
	} from "../app/plugins/plugins-transport";
	import { compactInputHint } from "../lib/input/input-presentation";
	import { presentPartyHud } from "./social/party-hud";
	import { observeCombatEffectsAppearance } from "./combat/combat-effects-appearance";
	import {
		observeSummonLeashColors,
		type ClientSummonLeashColors,
	} from "./combat/summon-leash-appearance";
	import type { CombatEffectsAppearance } from "../lib/game/systems/combat-effects-system";
	import { ClientPartyState } from "./social/party-state";
	import { runClientPartyCommand } from "./social/party-commands";
	import { ClientHousingManagementState } from "./housing/housing-management-state";
	import {
		emptyHousing,
		type HousingSnapshot,
	} from "./housing/housing-contract";
	import { ClientVendorState } from "./inventory/vendor-state";
	import { parseFillComponents } from "./inventory/component-targets";
	import { sampleEntityDistanceMeters } from "./world/entity-distance";
	import { ClientHouseCrystalState } from "./housing/house-crystal-state";
	import { ClientWorldContainerPanelState } from "./inventory/world-container-panel-state";
	import {
		cycleSpellTab,
		initialSpellBarBindings,
		swapSpellTabs,
		type ClientSpellBarState,
	} from "./magic/spell-bar-state";
	import type {
		CombatBreakpointIndex,
		CombatHeightIndex,
		ClientInputConfiguration,
		InputDigitIndex,
	} from "../lib/input/input-contract";
	import { handleCombatBarKeydown } from "./combat/combat-bar-input";
	import { handleSpellBarKeydown } from "./magic/spell-bar-input";
	import {
		COMBAT_BREAKPOINTS,
		COMBAT_HEIGHTS,
	} from "./combat/combat-bar-state";
	import { SpellReferences } from "./magic/spell-references";
	import { ClientSpellState, type ClientSpellServices } from "./magic/spells";
	import { ClientBarberState } from "./character/barber-state";
	import { ClientTradeState } from "./inventory/trade-state";
	import { ClientItemInteractions } from "./inventory/item-interactions";
	import { ClientLocksState } from "./inventory/locks-state";
	import { ClientSalvageState } from "./inventory/salvage-state";
	import { ClientInventoryState } from "./inventory/inventory-state";
	import {
		ClientBookReader,
		type ClientBookReaderState,
	} from "./inventory/book-reader";
	import { findWieldedCasterSpell } from "./inventory/inventory-equipment";
	import { browserUiIconRepository } from "./widgets/ui-icon-repository";
	import { prepareUiIcons } from "./widgets/ui-icon-source";
	import {
		clientSelectedEntity,
		type ClientSelectedEntity,
	} from "./world/selected-entity";
	import { z } from "zod";
	import ClientMessageDialog from "./hud/ClientMessageDialog.svelte";
	import HudToastOverlay from "../app/hud/HudToastOverlay.svelte";
	import { ClientContractNotifications } from "./world/contract-notifications";
	import { ClientDialogs, type ClientDialogPresentation } from "./hud/dialogs";
	import { useAppInputPolicy } from "../lib/input/app-input-policy-context";
	import type { EscapeContextHandle } from "../lib/input/keyboard-input-policy";
	import { AppInput } from "../lib/input/app-input";
	import { provideClientInput } from "./session/input-context";
	import { provideItemCantrips } from "./widgets/item-cantrips";
	import { ClientEquipmentAppraisals } from "./inventory/equipment-appraisals";
	import type { ClientEquipmentCacheTransport } from "./inventory/equipment-cache-transport";
	import {
		clientInputConfiguration,
		clientInputSettingsSchema,
		clientKeyboardSettingsEqual,
	} from "./settings/input-settings";
	import { onMount, untrack } from "svelte";
	import {
		createFrameRateSampler,
		type FrameRates,
		type FrameRateSampler,
	} from "../app/performance/frame-rate-sampler";

	import {
		CharacterInputController,
		type CharacterDrive,
		type CharacterDriveIntent,
		type CharacterInputEdge,
	} from "../lib/game/controls/character-input-controller";
	import {
		CLIENT_TUNING,
		CLIENT_NEARBY_TUNING,
		CLIENT_WAYPOINT_NEAR_RADIUS_METERS,
	} from "./settings/tuning";
	import { recordSentChat } from "./social/chat-input-history";
	import {
		createElectronHostTransport,
		startElectronClient,
		registerElectronClientClose,
		requestElectronClientClose,
	} from "../lib/host/electron-host-transport";
	import type { HostTransport } from "../lib/host/host-transport";
	import {
		ClientLifecycleSession,
		hostClientLifecycleTransport,
		type ClientLifecycleSessionEvent,
		type ClientTimedEnchantments,
	} from "./session/lifecycle-session";
	import {
		ClientGameplayPresentation,
		type ClientGameplayPresentationCameraController,
		type ClientGameplayPresentationDiagnostics,
		type ClientGameplayPresentationStatus,
	} from "./session/gameplay-presentation";
	import { StandardClientObjectPreviewService } from "./character/object-preview-service";
	import { HostPresentationAssets } from "../lib/game/runtime/host-presentation-assets";
	import { ClientPresentationRoot } from "./session/presentation-root";

	import { GamePresentationOwner } from "../lib/game/runtime/game-presentation-owner";
	import {
		completePresentationOperations,
		PresentationTeardownStack,
	} from "../lib/game/runtime/presentation-teardown";
	import { clientDebugEnabled } from "./hud/debug";
	import ClientCharacterSelect from "./pregame/ClientCharacterSelect.svelte";
	import ClientLoadingPage from "./pregame/ClientLoadingPage.svelte";
	import DisconnectIcon from "../assets/icons/pregame-disconnect.svg?component";
	import RetryIcon from "../assets/icons/hud-reset.svg?component";
	import {
		loadCharacterCreationCatalog,
		resolveCharacterCreationAppearance,
		resolveCharacterCreationStats,
	} from "./pregame/character-creation";
	import type { CharacterCreationServices } from "./pregame/character-creation";
	import {
		ClientSelectedEntityTracking,
		type ClientSelectedEntityDisplay,
		EMPTY_CLIENT_SELECTED_DISPLAY,
	} from "./world/selected-entity-tracking";
	import { pulseSpellBarCell } from "./magic/spell-bar-feedback";
	import ClientGameplayView from "./session/ClientGameplayView.svelte";
	import type {
		ClientGameplayCharacterSurface,
		ClientGameplayCombatMagicSurface,
		ClientGameplayInventorySurface,
		ClientGameplaySettingsSurface,
		ClientGameplayShellSurface,
		ClientGameplaySocialSurface,
		ClientGameplayWorldSurface,
	} from "./session/gameplay-surfaces";
	import { hostWorldMapSource } from "../lib/assets/world-map-source";
	import type { MinimapFrame } from "../app/minimap/frame";
	import type {
		RecallDestination,
		CharacterManagementState,
		ClientCombatMode,
		ClientMapPosition,
		ClientAttackProfile,
		ClientCombatStatus,
		ClientCharacterMotionCapabilities,
		ClientCharacterMotionEventRequest,
		ClientCharacterMotionRejection,
		ClientAppearanceOption,
		ClientAppearanceOptions,
		ClientDriveRequest,
		ClientVital,
		ClientApiState,
		ClientApiStatusPanel,
		ClientApiHudEvent,
	} from "./session/host-contract";
	import {
		clientChatShouldSuppress,
		type ClientChatEntry,
		type ClientChatLine,
	} from "./social/chat-policy";
	import { ClientChatComposer } from "./social/chat-composer.svelte";
	import {
		isClearChatCommand,
		resolveChatCompose,
		selectedChatRecipient,
		serverCommandRequest,
		type ChatSendDestination,
	} from "./social/chat-compose";
	import {
		expandChatTemplates,
		resolveChatTemplateEntity,
		type ChatTemplateContext,
	} from "./social/chat-templates";
	import type { ChatMacroActionContent } from "./hud/chat-macro";
	import { presentClientBinding } from "./settings/binding-catalog";
	import type { FrameSettings } from "../lib/game/renderer/renderer";
	import {
		resolveTextureFilteringPolicy,
		type TextureFilteringCapabilities,
	} from "../lib/game/renderer/webgl2/texture-filtering-policy";
	import type {
		ClientCameraSettings,
		ClientCharacterSettings,
		ClientAudioSettings,
		ClientGraphicsSettings,
		ClientNameplateSettings,
		ClientUiSettings,
		ClientUserSettings,
	} from "./settings/settings-contract";
	import {
		clientAudioSettingsSchema,
		clientCameraSettingsSchema,
		clientGraphicsSettingsSchema,
		clientNameplateSettingsSchema,
		clientUiSettingsSchema,
	} from "./settings/settings-contract";
	import type { ClientUserSettingsPatch } from "./settings/settings-sections";
	import {
		clientClockFormatSchema,
		clientEnvironmentOverridesSchema,
		type ClientEnvironmentOverrides,
	} from "./settings/environment-settings";
	import type { ClientWeatherPreset } from "./settings/environment";
	import type { ClientHudLayout, ClientHudPlacement } from "./hud/hud-layout";
	import type { ClientFontFamily } from "./settings/settings-defaults";
	import {
		clientSceneInterestRadii,
		frameSettingsWithGraphics,
	} from "./settings/settings-policy";
	import {
		ClientCharacterSettingsOwner,
		type ClientCharacterSettingsState,
	} from "./settings/character-settings-owner";
	import type { ClientSettingsTransport } from "./settings/settings-transport";
	import { SettingsPersistence } from "../app/settings/settings-persistence";
	import {
		ClientAppLifecycle,
		initialClientAppLifecycleState,
		clientAppPage,
	} from "./client-app-lifecycle";
	import { ClientInputArbiter } from "./session/input-arbiter";
	import { ClientPreciseJumpSession } from "./combat/precise-jump-session";
	import { ClientNearby } from "./world/nearby";
	import { ClientEntitySelection } from "./world/entity-selection";
	import { ClientPointerSelectionController } from "./world/pointer-selection-controller";
	import { resolveClientSpellCastAim } from "./magic/spell-casting";
	import { ClientCycleSelectionController } from "./world/cycle-selection-controller";
	import {
		sampleCycleCandidates,
		type CycleCandidate,
		type CycleSelectionPresentationFrame,
	} from "./combat/target-acquisition";
	import { ClientSelectionInput } from "./session/selection-input";
	import {
		HUD_TOAST_DURATION_MS as CLIENT_TOAST_DURATION_MS,
		HudToastCenter as ClientToastCenter,
		type HudToast as ClientToast,
	} from "../app/hud/toast-center";
	import type { ClientTargetIndicatorFrame } from "./combat/target-indicator";
	import {
		ClientInspection,
		type ClientInspectionState,
	} from "./inventory/inspection";

	interface Props {
		/** Startup platform shared by input defaults and displayed key labels. */
		readonly platform: InputPlatform;
		/** Canonical startup selection; injected diagnostic hosts can lack filesystem provenance. */
		readonly contentLocation: string | null;
		/** Already initialized once by bootstrap; this shell owns subsequent retirement. */
		readonly themeSelection: UiThemeSelection;
		readonly initialUserSettings: ClientUserSettings;
		/** Bootstrap settings issue captured before the app's toast owner exists. */
		readonly initialSettingsIssue: string | null;
		readonly settingsTransport: ClientSettingsTransport;
		readonly visualCacheTransport: ClientVisualCacheTransport;
		readonly equipmentCacheTransport: ClientEquipmentCacheTransport;
	}

	const {
		platform,
		contentLocation,
		themeSelection,
		initialUserSettings,
		initialSettingsIssue,
		settingsTransport,
		visualCacheTransport,
		equipmentCacheTransport,
	}: Props = $props();
	// Bootstrap completes before mount; later prop replacement cannot own live settings lifetime.
	const startupThemeSelection = untrack(() => themeSelection);
	const startupPlatform = untrack(() => platform);
	const startupUserSettings = untrack(() => initialUserSettings);
	const startupSettingsIssue = untrack(() => initialSettingsIssue);
	const startupSettingsTransport = untrack(() => settingsTransport);
	const startupVisualCacheTransport = untrack(() => visualCacheTransport);
	const startupEquipmentCacheTransport = untrack(() => equipmentCacheTransport);
	/** Capture staging must cross IPC before native close seals cache admission. */
	const pendingVisualCaptures = new Set<Promise<void>>();

	let userSettings = $state.raw<ClientUserSettings>(startupUserSettings);
	const clientInput = provideClientInput(
		new AppInput(
			clientInputConfiguration(startupUserSettings.input, startupPlatform),
		),
	);
	let equipmentCantripRevision = $state(0);
	let equipmentCantripsOwner: ClientEquipmentAppraisals | null = null;
	provideItemCantrips({
		tierFor(guid) {
			void equipmentCantripRevision;
			return equipmentCantripsOwner?.tierFor(guid);
		},
	});

	let entityCollisionDisabled = $state(false);
	/** Cold core admission consumed by the World panel's click gesture. */
	let canTeleportFromMap = $state(false);
	/** Core-filtered standard recall attempts, replaced after event loss. */
	let recallDestinations = $state<readonly RecallDestination[]>([]);
	let appState = $state.raw(initialClientAppLifecycleState());
	const lifecycle = $derived(appState.phase);
	const appLifecycle = new ClientAppLifecycle({
		session: () => session,
		stopInput: async () => {
			inputGate.cancel("reset");
			await inputDispatch;
		},
		retireGameplay: async () => {
			await presentationRoot?.retireGameplay();
		},
		warn: (message) => toastCenter.publish({ message, tone: "warning" }),
		onChange: (state) => {
			appState = state;
		},
	});
	/** Cold authority-owned character-management admission and recoverable feedback. */
	let characterManagement = $state.raw<CharacterManagementState>({
		kind: "idle",
	});
	const debugEnabled = clientDebugEnabled(window.location.search);
	let deathCommands: ClientDeathCommands | null = null;
	let emoteController: ClientEmoteController | null = null;
	let postureController: ClientRestPostureController | null = null;
	let session = $state<ClientLifecycleSession | null>(null);
	let suppressWaypointReport = false;
	const navigationWaypoint = new ClientNavigationWaypointOwner(
		CLIENT_WAYPOINT_NEAR_RADIUS_METERS,
		(target) => {
			if (suppressWaypointReport) return;
			const activeSession = session;
			if (activeSession === null) return;
			void activeSession
				.reportNavigationWaypoint(
					target === null
						? null
						: {
								sceneX: target.position.x,
								sceneZ: target.position.z,
								label: target.label,
							},
				)
				.catch(() => undefined);
		},
	);
	const emptySpellBarBindings = initialSpellBarBindings();
	let selectedSpellTab = $state<InputDigitIndex>(0);
	let characterSettings = $state.raw<ClientCharacterSettingsState>({
		kind: "absent",
	});
	/** Cold configuration shared by keyboard dispatch and the mounted HUD. */
	const spellBar = $derived<ClientSpellBarState>({
		selected: selectedSpellTab,
		tabs:
			characterSettings.kind === "ready"
				? characterSettings.settings.spellBarBindings.tabs
				: emptySpellBarBindings.tabs,
	});
	let lastReportedHudBarsSession: ClientLifecycleSession | null = null;
	let lastReportedHudBarsJson: string | null = null;
	$effect(() => {
		const activeSession = session;
		if (activeSession === null) {
			lastReportedHudBarsSession = null;
			lastReportedHudBarsJson = null;
			return;
		}
		const report =
			characterSettings.kind === "ready"
				? projectHudBarsReport(characterSettings.settings.actionBars, spellBar)
				: EMPTY_HUD_BARS_REPORT;
		const serialized = JSON.stringify(report);
		if (
			lastReportedHudBarsSession === activeSession &&
			lastReportedHudBarsJson === serialized
		) {
			return;
		}
		lastReportedHudBarsSession = activeSession;
		lastReportedHudBarsJson = serialized;
		void activeSession.reportHudBars(report).catch(() => undefined);
	});
	let hudMode = $state<"runtime" | "layout">("runtime");
	/** Session-local 2D HUD hide toggle (`/hideui` or `toggleHud` shortcut). */
	let hudHidden = $state(false);
	/** Session-local automated cinematic camera mode (`toggleCinematicCamera` shortcut). */
	let cinematicCamera = $state(false);
	/** Cinematic mode owns its contextual Escape exit ahead of the system power menu. */
	let cinematicEscapeContext: EscapeContextHandle | null = null;
	/** Temporary HUD visibility; never persisted to layout settings. */
	let uiShowcase = $state(false);
	function retireCinematicEscapeContext(): void {
		cinematicEscapeContext?.release();
		cinematicEscapeContext = null;
	}
	function cinematicCameraExitInstruction(): string {
		return userSettings.input.client.toggleCinematicCamera.length > 0
			? `press ${presentClientBinding(userSettings.input, { kind: "client", action: "toggleCinematicCamera" }, startupPlatform).description} or Esc to exit.`
			: "press Esc to exit.";
	}
	function setCinematicCamera(enabled: boolean): void {
		if (cinematicCamera === enabled) return;
		cinematicCamera = enabled;
		gameplayPresentation?.setCinematicMode(enabled);
		if (enabled) {
			inputArbiter?.cancelPrecise();
			retireCinematicEscapeContext();
			cinematicEscapeContext = keyboard.bindEscapeContext(() =>
				setCinematicCamera(false),
			);
			toastCenter.publish({
				message: `Cinematic camera enabled — ${cinematicCameraExitInstruction()}`,
				tone: "status",
			});
		} else {
			retireCinematicEscapeContext();
		}
	}
	function remindCinematicCameraBlocked(): void {
		if (!cinematicCamera) return;
		const message = `Camera locked in cinematic mode — ${cinematicCameraExitInstruction()}`;
		// Avoid re-popping the toast animation on repeated wheel ticks while already visible.
		if (toastCenter.snapshot()?.message === message) return;
		toastCenter.publish({ message, tone: "status" });
	}
	function setHudHidden(hidden: boolean): void {
		if (hudHidden === hidden) return;
		hudHidden = hidden;
		if (hidden) {
			hudMode = "runtime";
			uiShowcase = false;
			itemInteractions?.cancel();
			const restoreHint =
				userSettings.input.client.toggleHud.length > 0
					? `Press ${presentClientBinding(userSettings.input, { kind: "client", action: "toggleHud" }, startupPlatform).description} (or Esc) to reveal the UI.`
					: "Press Esc to reveal the UI.";
			toastCenter.publish({ message: restoreHint, tone: "status" });
		}
	}
	/** One acquisition composition shared by Tab input and the passive Smart Nameplates preview. */
	function sampleTargetCandidates(
		owner: ClientLifecycleSession,
		frame: CycleSelectionPresentationFrame,
	): readonly CycleCandidate[] | null {
		return sampleCycleCandidates(
			owner.entities,
			owner.mirror,
			frame,
			CLIENT_TUNING.entitySelection.cycle,
			userSettings.input,
			{
				combatMode: owner.state().combatMode,
				partyMembers: new Set(
					owner.partySnapshot()?.members.map((member) => member.guid) ?? [],
				),
			},
		);
	}
	function selectSpellTab(selected: InputDigitIndex): void {
		selectedSpellTab = selected;
	}
	function changeSpellBar(value: ClientSpellBarState): void {
		selectedSpellTab = value.selected;
		if (
			characterSettings.kind === "ready" &&
			value.tabs !== characterSettings.settings.spellBarBindings.tabs
		)
			changeCharacterSettings("spellBarBindings", { tabs: value.tabs });
	}
	function swapSpellBarTabs(
		source: InputDigitIndex,
		target: InputDigitIndex,
	): void {
		const current = spellBar;
		const swapped = swapSpellTabs(current, source, target);
		if (swapped === current) return;
		changeSpellBar(swapped);
		toastCenter.publish({
			message: `Swapped spell tabs ${(source + 1) % 10} and ${(target + 1) % 10}.`,
			tone: "status",
		});
	}
	function activateSpellCell(slot: number): void {
		if (!spellBarEnabled) return;
		const id = spellBar.tabs[spellBar.selected][slot];
		if (id !== null && session?.state().knownSpells?.includes(id)) {
			if (interactionRoot !== null)
				pulseSpellBarCell(interactionRoot, { tab: spellBar.selected, slot });
			void castSpell(id);
		}
	}
	function activateCasterSpell(): void {
		if (!spellBarEnabled || inventory === null || itemInteractions === null)
			return;
		const caster = findWieldedCasterSpell(inventory.readItems().items.values());
		if (caster !== null) {
			if (interactionRoot !== null) pulseSpellBarCell(interactionRoot, null);
			itemInteractions.castWieldedSpell(caster.item);
		}
	}
	let spells = $state<ClientSpellServices | null>(null);
	let enchantments = $state.raw<ClientTimedEnchantments | null>(null);
	const itemCooldowns = provideItemCooldowns();
	$effect(() => {
		itemCooldowns.replace(
			enchantments === null
				? null
				: {
						cooldowns: enchantments.resolved.cooldowns,
						receivedAtMs: enchantments.receivedAtMs,
					},
		);
	});
	/** Event-driven stance consumed by combat controls and spell shortcuts. */
	let combatMode = $state<ClientCombatMode>("unknown");
	let combatStatus = $state<ClientCombatStatus>({
		desired: null,
		state: "idle",
		processedIntentSequence: 0,
		refill: null,
	});
	/** Cold cast-target and lock events wake indicators whose frame loops are asleep. */
	let spellCastTarget = $state<number | null>(null);
	let lockFeedbackWakeRevision = $state(0);
	/** Accepted profile selections, including repeated selections of the current value. */
	let combatProfileSelectionRevision = $state(0);
	const defaultCombatControls: ClientCharacterSettings["combatControls"] = {
		melee: { height: "medium", power: 0.5 },
		missile: { height: "medium", accuracy: 0.5 },
	};
	const combatControls = $derived(
		characterSettings.kind === "ready"
			? characterSettings.settings.combatControls
			: defaultCombatControls,
	);
	function persistCombatProfile(profile: ClientAttackProfile): boolean {
		if (characterSettings.kind !== "ready") return false;
		const controls =
			profile.kind === "melee"
				? {
						...combatControls,
						melee: { height: profile.height, power: profile.power },
					}
				: {
						...combatControls,
						missile: { height: profile.height, accuracy: profile.accuracy },
					};
		changeCharacterSettings("combatControls", controls);
		return true;
	}
	function selectCombatProfile(profile: ClientAttackProfile): void {
		if (!persistCombatProfile(profile)) return;
		postureController?.cancel();
		emoteController?.cancel();
		combatProfileSelectionRevision += 1;
		if (selectedEntityGuid === null && combatStatus.desired !== null) {
			void session?.updateCombatProfile(profile).catch(reportCommandFailure);
			return;
		}
		beginCombatEngagement(profile);
	}
	function selectCombatBreakpoint(index: CombatBreakpointIndex): void {
		const value = COMBAT_BREAKPOINTS[index];
		if (combatMode === "melee")
			selectCombatProfile({
				kind: "melee",
				...combatControls.melee,
				power: value,
			});
		else if (combatMode === "missile")
			selectCombatProfile({
				kind: "missile",
				...combatControls.missile,
				accuracy: value,
			});
	}
	function selectCombatHeight(index: CombatHeightIndex): void {
		const height = COMBAT_HEIGHTS[index];
		if (combatMode === "melee")
			selectCombatProfile({
				kind: "melee",
				...combatControls.melee,
				height,
			});
		else if (combatMode === "missile")
			selectCombatProfile({
				kind: "missile",
				...combatControls.missile,
				height,
			});
	}
	function beginCombatEngagement(profile: ClientAttackProfile): void {
		const currentSession = session;
		if (
			currentSession === null ||
			lifecycle.kind !== "in-world" ||
			characterSettings.kind !== "ready"
		)
			return;
		const target = selectedEntityGuid;
		if (target === null) {
			toastCenter.publish({
				message: "Select a target before attacking.",
				tone: "warning",
			});
			return;
		}
		// Selection is sampled only for this explicit begin; core retains the engaged target.
		postureController?.cancel();
		emoteController?.cancel();
		retireCombatEscapeContext();
		const sequence = nextCombatIntentSequence();
		const context = keyboard.bindEscapeContext(stopCombat);
		combatEscapeContext = { sequence, context };
		void currentSession
			.beginCombatEngagement(target, profile, sequence)
			.catch((error: unknown) => {
				// A failed older begin must not retire a newer engagement's cancellation.
				if (combatEscapeContext?.context === context)
					retireCombatEscapeContext();
				reportCommandFailure(error);
			});
	}
	function stopCombat(): void {
		retireCombatEscapeContext();
		void session
			?.stopCombatEngagement(nextCombatIntentSequence())
			.catch(reportCommandFailure);
	}
	const spellBarEnabled = $derived(
		characterSettings.kind === "ready" &&
			lifecycle.kind === "in-world" &&
			combatMode === "magic" &&
			hudMode === "runtime",
	);

	let salvage = $state<ClientSalvageState | null>(null);
	let locks = $state<ClientLocksState | null>(null);
	$effect(() => {
		if (!userSettings.ui.useUnlockHelper) locks?.close();
	});
	let inventory = $state<ClientInventoryState | null>(null);
	let vendor = $state<ClientVendorState | null>(null);
	let houseCrystal = $state<ClientHouseCrystalState | null>(null);
	let housingManagement = $state<ClientHousingManagementState | null>(null);
	let party = $state<ClientPartyState | null>(null);
	let partyHudPresent = $state(false);
	let housing = $state<HousingSnapshot>(emptyHousing());
	let barber = $state<ClientBarberState | null>(null);
	let trade = $state<ClientTradeState | null>(null);
	let worldContainer = $state<ClientWorldContainerPanelState | null>(null);
	let hostTransport = $state<HostTransport | null>(null);
	const worldMapSource = $derived(
		hostTransport === null ? null : hostWorldMapSource(hostTransport),
	);
	function reportCommandFailure(error: unknown): void {
		appLifecycle.fail("command", formatError(error));
	}
	async function setGameplayOption(
		option: ClientGameplayOption,
		enabled: boolean,
	): Promise<void> {
		if (session === null)
			throw new Error("Gameplay settings require an active session.");
		await session.setGameplayOption(option, enabled);
	}
	let gameplayPreferences = $state<ClientGameplayPreferences | null>(null);
	async function setAppearanceOption(
		option: ClientAppearanceOption,
		enabled: boolean,
	): Promise<void> {
		const owner = session;
		if (owner === null) return;
		try {
			await owner.setAppearanceOption(option, enabled);
		} catch (error) {
			toastCenter.publish({ message: formatError(error), tone: "warning" });
		}
	}
	let playerName = $state<string | null>(null);
	let worldName = $state<string | null>(null);
	/** Cold session identity consumed by the HUD tooltip after snapshot delivery. */
	let accountName = $state<string | null>(null);
	let vitals = $state<readonly ClientVital[]>([]);
	let appearanceOptions = $state<ClientAppearanceOptions | null>(null);
	let characterMotion = $state<ClientCharacterMotionCapabilities | null>(null);
	let activeJumpBeginSequence = $state<number | null>(null);
	let toast = $state<ClientToast | null>(null);
	let apiState = $state<ClientApiState | null>(null);
	let apiStatus = $state.raw<ClientApiStatusPanel | null>(null);
	let apiPausePending = $state(false);
	let apiAudioMuted = $state(false);
	let suppressSelectionReport = false;
	const pendingScreenshotRequests: Array<{
		requestId: string;
		maxWidth: number;
		quality: number;
	}> = [];
	let dialogPresentation = $state<ClientDialogPresentation | null>(null);
	let dialogs: ClientDialogs | null = null;
	let chatMessages = $state<readonly ClientChatLine[]>([]);
	/** Sent input survives world-view remounts until this client document retires. */
	let sentChatHistory = $state<readonly string[]>([]);
	const chatComposer = new ClientChatComposer({
		recentEmotes: startupUserSettings.recentEmotes,
		onRecentEmotesChange: (ids) => changeUserSection("recentEmotes", ids),
	});
	let chatCharacterGuid: number | null = null;
	let nextChatMessageId = 1;
	const MAXIMUM_CHAT_LINES = 250;
	let canvasElement = $state<HTMLCanvasElement | null>(null);
	let interactionRoot = $state<HTMLElement | null>(null);
	let presentationRoot =
		$state.raw<ClientPresentationRoot<GamePresentationOwner> | null>(null);
	const page = $derived(
		clientAppPage(appState, { worldName, playerName }, retryPregameScene),
	);
	const pregameSelection = $derived(
		page.kind === "selection" ? page.selection : null,
	);
	let audioForeground = true;
	let titleMusic = $state.raw<ClientTitleMusic | null>(null);
	let apiCuePlayer = $state.raw<ClientApiCuePlayer | null>(null);
	let pluginsSnapshot = $state.raw<PluginsSnapshot | null>(null);
	onMount(() => {
		const unsubPlugins = subscribePluginsSnapshot((snap) => {
			pluginsSnapshot = snap;
		});
		const music = new ClientTitleMusic(titleMusicUrl, (error) =>
			console.warn("Optional title music unavailable:", error),
		);
		const cuePlayer = new ClientApiCuePlayer({
			initialSettings: userSettings.audio,
			initialForeground: audioForeground,
		});
		cuePlayer.setApiMuted(apiAudioMuted);
		const unbindForeground = bindClientAudioForeground((foreground) => {
			audioForeground = foreground;
			music.setForeground(foreground);
			cuePlayer.setForeground(foreground);
			presentationRoot?.setForeground(foreground);
		}, window);
		titleMusic = music;
		apiCuePlayer = cuePlayer;
		return () => {
			unsubPlugins();
			unbindForeground();
			music.destroy();
			titleMusic = null;
			cuePlayer.destroy();
			apiCuePlayer = null;
		};
	});
	$effect(() => {
		titleMusic?.setActive(pregameSelection !== null);
	});
	$effect(() => {
		titleMusic?.setSettings(userSettings.audio);
		apiCuePlayer?.setAudioSettings(userSettings.audio);
	});
	$effect(() => {
		apiCuePlayer?.setApiMuted(apiAudioMuted);
	});
	const pregameScene = $derived(
		presentationRoot === null || canvasElement === null
			? null
			: {
					canvas: canvasElement,
					characters: presentationRoot.pregameCharacters,
				},
	);

	function retryPregameScene(): void {
		appLifecycle.acceptScene({ kind: "loading" }, false);
		void presentationRoot?.retry();
	}

	/** View-owned inventory modal entry used by gameplay shortcuts. */
	let gameplayView = $state<ClientGameplayView | null>(null);
	let cameraController =
		$state<ClientGameplayPresentationCameraController | null>(null);
	/** Imperative presentation source sampled by the radar on its own bounded cadence. */
	let gameplayPresentation: ClientGameplayPresentation | null = null;
	/** Cold content catalog and validation issue consumed by Settings. */
	let weatherPresets = $state<readonly ClientWeatherPreset[]>([]);
	let environmentIssue = $state<string | null>(null);
	let presentationAssets: HostPresentationAssets | null = null;
	const presentationRootRetirements = new Set<Promise<void>>();
	/** Permanent close admission prevents effects from constructing replacement owners. */
	let compositionClosing = $state(false);
	/** The mounted composition owns one retirement, shared by preparation and unmount. */
	let retireClientComposition: (() => Promise<void>) | null = null;

	const startClientFrameLoop = createPresentationFrameLoop(() =>
		untrack(() => userSettings.graphics.backgroundFrameRateLimit),
	);

	const objectPreviewService = new StandardClientObjectPreviewService({
		startFrameLoop: startClientFrameLoop,
		resolveResources: () => {
			const assets = presentationAssets;
			if (assets === null)
				throw new Error(
					"Presentation content is not available before client startup.",
				);
			return assets.resources();
		},
		onError: (error) => {
			console.error(error);
			if (presentationAssets !== null)
				appLifecycle.fail("command", formatError(error));
		},
	});

	const statArtwork: StatArtworkServices = {
		load: () => {
			if (hostTransport === null)
				throw new Error("Stat artwork content is unavailable");
			return statArtworkServices(hostTransport).load();
		},
		prepare: (requests) => {
			if (hostTransport === null)
				throw new Error("Stat artwork content is unavailable");
			return prepareUiIcons(hostTransport, requests);
		},
	};
	const creationServices: CharacterCreationServices = {
		statArtwork,
		loadCatalog: async () => {
			const transport = hostTransport;
			if (transport === null)
				throw new Error("Character creation content is unavailable.");
			return loadCharacterCreationCatalog(transport);
		},
		resolveStats: async (request) => {
			const transport = hostTransport;
			if (transport === null)
				throw new Error("Character creation content is unavailable.");
			return resolveCharacterCreationStats(transport, request);
		},
		resolveAppearance: async (request) => {
			const transport = hostTransport;
			if (transport === null)
				throw new Error("Character creation content is unavailable.");
			return resolveCharacterCreationAppearance(transport, request);
		},
		submit: async (draft) => {
			const current = session;
			if (current === null)
				throw new Error("Character creation session is unavailable.");
			await current.createCharacter(draft);
		},
	};

	let frameRateSampler: FrameRateSampler | null = null;

	let performanceSession: PerformanceSession | null = null;
	function readPerformanceSession(): PerformanceSession | null {
		return performanceSession;
	}
	type ClientPerformanceWindow = Window & {
		__holtburgerPerformance?: {
			start(): Promise<void>;
			readClientDiagnostics(): ReturnType<typeof readDiagnostics>;
			reset(): Promise<void>;
			stop(): Promise<void>;
			snapshot(): Promise<ReturnType<PerformanceSession["snapshot"]>>;
		};
	};

	const toastCenter = new ClientToastCenter({
		durationMs: CLIENT_TOAST_DURATION_MS,
		scheduler: {
			cancel: (handle) => window.clearTimeout(handle),
			schedule: (callback, delayMs) => window.setTimeout(callback, delayMs),
		},
	});
	const contractNotifications = new ClientContractNotifications({
		publish: (message) => toastCenter.publish({ message, tone: "status" }),
		batchMs: CLIENT_TUNING.journal.membershipToastBatchMs,
		scheduler: {
			cancel: (handle) => window.clearTimeout(handle),
			schedule: (callback, delayMs) => window.setTimeout(callback, delayMs),
		},
	});
	if (startupSettingsIssue !== null)
		toastCenter.publish({
			message: `Settings issue: ${startupSettingsIssue}`,
			tone: "warning",
		});
	const userSettingsPersistence =
		new SettingsPersistence<ClientUserSettingsPatch>({
			delayMs: 250,
			save: (patch) => startupSettingsTransport.saveUserPatch(patch),
			merge: (pending, next) => ({
				...(pending.sections !== undefined || next.sections !== undefined
					? { sections: { ...pending.sections, ...next.sections } }
					: {}),
				...(pending.hudPlacements !== undefined ||
				next.hudPlacements !== undefined
					? {
							hudPlacements: {
								...pending.hudPlacements,
								...next.hudPlacements,
							},
						}
					: {}),
			}),
			report: (error) =>
				toastCenter.publish({
					message: `Settings could not be saved: ${formatError(error)}`,
					tone: "warning",
				}),
		});
	const characterSettingsOwner = new ClientCharacterSettingsOwner({
		transport: startupSettingsTransport,
		publish: (state) => {
			characterSettings = state;
			syncPackAffinities();
			nearby?.acceptSettings(state);
			if (state.kind !== "ready") selectedSpellTab = 0;
		},
		loadFailed: (error) =>
			appLifecycle.fail(
				"command",
				`Character settings could not be loaded: ${formatError(error)}`,
			),
		repaired: (reasons) =>
			toastCenter.publish({
				message: `Character settings: ${reasons.join("; ")}`,
				tone: "warning",
			}),
		saveFailed: (error) =>
			toastCenter.publish({
				message: `Character settings could not be saved: ${formatError(error)}`,
				tone: "warning",
			}),
		saveDelayMs: 250,
	});
	function changeUserSection<
		Key extends keyof Omit<ClientUserSettings, "hudLayout">,
	>(key: Key, value: ClientUserSettings[Key]): void {
		if (appState.operation === "quit") return;
		userSettings = { ...userSettings, [key]: value };
		userSettingsPersistence.publish({ sections: { [key]: value } });
	}
	function changeHudPlacement(
		surface: keyof ClientHudLayout,
		placement: ClientHudPlacement,
	): void {
		if (appState.operation === "quit") return;
		userSettings = {
			...userSettings,
			hudLayout: { ...userSettings.hudLayout, [surface]: placement },
		};
		userSettingsPersistence.publish({
			hudPlacements: { [surface]: placement },
		});
	}
	function resetHudLayout(layout: ClientHudLayout): void {
		if (appState.operation === "quit") return;
		userSettings = {
			...userSettings,
			hudLayout: layout,
			pluginSurfaces: {},
			hudOrder: [],
		};
		userSettingsPersistence.publish({
			hudPlacements: layout,
			sections: { pluginSurfaces: {}, hudOrder: [] },
		});
	}
	// Cold appearance snapshot seeds replacement presentations; updates never recreate their owners.
	let combatAppearance: CombatEffectsAppearance | null = null;
	let summonLeashColors: ClientSummonLeashColors | null = null;
	let entityTagColors: EntityTagColors | null = null;
	function observeSummonLeashAppearance(element: HTMLElement) {
		return observeSummonLeashColors(element, (colors) => {
			summonLeashColors = colors;
			gameplayPresentation?.setSummonLeashColors(colors);
		});
	}
	function observeCombatAppearance(element: HTMLElement) {
		return observeCombatEffectsAppearance(
			element,
			(appearance) => {
				combatAppearance = appearance;
				gameplayPresentation?.setCombatEffectsAppearance(appearance);
			},
			() => gameplayPresentation?.refreshCombatEffectsFontAtlas(),
			(error) =>
				toastCenter.publish({ message: error.message, tone: "warning" }),
		);
	}

	const theme: UiThemeSettings = {
		owner: startupThemeSelection,
		async select(id) {
			if (await startupThemeSelection.select(id))
				changeUi({ ...userSettings.ui, themeId: id });
		},
	};
	function changeUi(ui: ClientUiSettings): void {
		changeUserSection("ui", clientUiSettingsSchema.parse(ui));
	}
	function changeEnvironmentOverrides(
		overrides: ClientEnvironmentOverrides,
	): void {
		const accepted = clientEnvironmentOverridesSchema.parse(overrides);
		changeUserSection("environmentOverrides", accepted);
		gameplayPresentation?.setEnvironmentOverrides(accepted);
	}
	function changeInput(input: ClientInputConfiguration): void {
		const accepted = clientInputSettingsSchema.parse(input);
		if (!clientKeyboardSettingsEqual(userSettings.input, accepted)) {
			gameplayView?.cancelMouseInput();
			keyboard.cancel();
			characterInput.replaceBindings(accepted.character);
			inputArbiter?.replacePowerBindings(accepted.preciseJump);
			clientInput.replaceConfiguration(
				clientInputConfiguration(accepted, startupPlatform),
			);
		}
		changeUserSection("input", accepted);
		gameplayPresentation?.invalidateImmediateOverlayPreview();
	}
	/** CSS family lists applied at the client root, separate from theme-owned defaults. */
	const CLIENT_FONT_FAMILY_CSS: Readonly<
		Record<Exclude<ClientFontFamily, "theme">, string>
	> = {
		sans: "Arimo, sans-serif",
		serif: "Gelasio, serif",
		mono: "Cousine, monospace",
	};
	function fontCss(family: ClientFontFamily): string | undefined {
		return family === "theme" ? undefined : CLIENT_FONT_FAMILY_CSS[family];
	}
	function changeCharacterSettings<Key extends keyof ClientCharacterSettings>(
		key: Key,
		value: ClientCharacterSettings[Key],
	): void {
		characterSettingsOwner.change(key, value);
	}

	function syncPackAffinities(): void {
		const next = session?.packAffinities.acceptSettings(
			characterSettingsOwner.state(),
		);
		if (next !== null && next !== undefined)
			characterSettingsOwner.change("packAffinities", next);
	}

	function acceptCharacterName(characterGuid: number, name: string): void {
		characterSettingsOwner.acceptName(characterGuid, name);
	}
	function retireCharacterSettings(): void {
		characterSettingsOwner.retire();
	}
	function acceptCharacterGuid(characterGuid: number | null): void {
		if (characterGuid !== null && characterGuid !== chatCharacterGuid) {
			chatComposer.reset();
			chatCharacterGuid = characterGuid;
			chatComposer.inParty =
				session !== null && session.partySnapshot() !== null;
		}
		characterSettingsOwner.acceptGuid(characterGuid);
		syncPackAffinities();
	}

	function retireChatCharacter(): void {
		chatComposer.reset();
		chatCharacterGuid = null;
	}

	function refreshSelectedChatRecipient(): void {
		const guid = entitySelection?.selectedGuid() ?? null;
		const read = session?.entities.read();
		const record =
			guid !== null && read?.kind === "current"
				? read.level.entities.get(guid)
				: undefined;
		chatComposer.setSelection(selectedChatRecipient(guid, record));
	}
	onMount(() => {
		const prepareResources = async () => {
			compositionClosing = true;
			titleMusic?.destroy();
			const themeRetirement = startupThemeSelection.retire();
			characterSettingsOwner.retire();
			// Withdrawal runs synchronously before flush takes its final producer snapshot.
			const retirements =
				retireClientComposition === null ? [] : [retireClientComposition()];
			const results = await Promise.allSettled([
				...retirements,
				themeRetirement,
				userSettingsPersistence.flush(),
				characterSettingsOwner.flush(),
				...pendingVisualCaptures,
			]);
			const errors = results.filter(
				(result): result is PromiseRejectedResult =>
					result.status === "rejected",
			);
			if (errors.length)
				throw new AggregateError(
					errors.map((result) => result.reason),
					"Client resource preparation failed.",
				);
		};
		const unregister = registerElectronClientClose(async () => {
			try {
				await appLifecycle.prepareClose(prepareResources);
				return { kind: "prepared" };
			} catch (error) {
				return { kind: "failed", diagnostic: formatError(error) };
			}
		});
		return () => {
			unregister();
			// Native retirement has already awaited this operation; unmount joins the same owner.
			void appLifecycle
				.prepareClose(prepareResources)
				.catch((error) => console.error(error));
		};
	});

	const pregameLocation = choosePregameLocation();
	function observeSelectionTheme(element: HTMLElement) {
		return observeEntitySelectionColors(element, (colors) => {
			frameSettings = {
				...frameSettings,
				entitySelectionOutline: {
					...frameSettings.entitySelectionOutline,
					colors,
				},
			};
			presentationRoot?.setFrameSettings(frameSettings);
		});
	}
	function observeAlertTheme(element: HTMLElement) {
		const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
		const resolvedShimmer = (): number =>
			reducedMotion.matches
				? 0
				: CLIENT_TUNING.frameSettings.entityBeacons.shimmerCyclesPerSecond;
		const syncShimmer = (): void => {
			const shimmerCyclesPerSecond = resolvedShimmer();
			if (
				frameSettings.entityBeacons.shimmerCyclesPerSecond ===
				shimmerCyclesPerSecond
			)
				return;
			frameSettings = {
				...frameSettings,
				entityBeacons: {
					...frameSettings.entityBeacons,
					shimmerCyclesPerSecond,
				},
			};
			presentationRoot?.setFrameSettings(frameSettings);
		};
		const observer = observeEntityAlertColors(element, (colors) => {
			entityTagColors = {
				crestColor: colors.tagCrestColor,
				beaconColor: colors.tagBeaconColor,
			};
			gameplayPresentation?.setEntityTagColors(entityTagColors);
			frameSettings = {
				...frameSettings,
				nameplates: {
					...frameSettings.nameplates,
					appearance: {
						...frameSettings.nameplates.appearance,
						alertCrestColor: colors.crestColor,
					},
				},
				entityBeacons: {
					...frameSettings.entityBeacons,
					color: colors.beaconColor,
					sparkleColor: colors.sparkleColor,
					shimmerCyclesPerSecond: resolvedShimmer(),
				},
			};
			presentationRoot?.setFrameSettings(frameSettings);
		});
		reducedMotion.addEventListener("change", syncShimmer);
		return {
			destroy() {
				reducedMotion.removeEventListener("change", syncShimmer);
				observer.destroy();
			},
		};
	}

	// Controls replace this cold policy snapshot; frame-hot consumers must receive plain objects.
	let frameSettings = $state.raw<FrameSettings>(
		frameSettingsWithGraphics(
			CLIENT_TUNING.frameSettings,
			startupUserSettings.graphics,
		),
	);
	let textureFilteringCapabilities =
		$state.raw<TextureFilteringCapabilities | null>(null);
	function applyFrameGraphics(graphics: ClientGraphicsSettings): void {
		const effective =
			textureFilteringCapabilities === null
				? graphics
				: {
						...graphics,
						textureFiltering: resolveTextureFilteringPolicy(
							graphics.textureFiltering,
							textureFilteringCapabilities,
						),
					};
		frameSettings = frameSettingsWithGraphics(frameSettings, effective);
		presentationRoot?.setFrameSettings(frameSettings);
	}
	function changeAudio(audio: ClientAudioSettings): void {
		const accepted = clientAudioSettingsSchema.parse(audio);
		changeUserSection("audio", accepted);
		presentationRoot?.setAudioSettings(accepted);
	}
	function changeNameplates(nameplates: ClientNameplateSettings): void {
		const accepted = clientNameplateSettingsSchema.parse(nameplates);
		if (accepted.mode === userSettings.nameplates.mode) return;
		changeUserSection("nameplates", accepted);
		gameplayPresentation?.setNameplateMode(accepted.mode);
	}
	const reducedMotionQuery = window.matchMedia(
		"(prefers-reduced-motion: reduce)",
	);
	let reducedMotion = reducedMotionQuery.matches;
	function effectiveIdleOrbitDelayMs(camera: ClientCameraSettings): number {
		return reducedMotion ? 0 : camera.idleOrbitDelaySeconds * 1_000;
	}
	onMount(() => {
		const sync = (): void => {
			reducedMotion = reducedMotionQuery.matches;
			gameplayPresentation?.setIdleOrbitDelayMs(
				effectiveIdleOrbitDelayMs(userSettings.camera),
				performance.now(),
				{ immediate: reducedMotion },
			);
		};
		reducedMotionQuery.addEventListener("change", sync);
		return () => reducedMotionQuery.removeEventListener("change", sync);
	});
	function changeCamera(camera: ClientCameraSettings): void {
		const accepted = clientCameraSettingsSchema.parse(camera);
		if (
			accepted.idleOrbitDelaySeconds ===
			userSettings.camera.idleOrbitDelaySeconds
		)
			return;
		changeUserSection("camera", accepted);
		gameplayPresentation?.setIdleOrbitDelayMs(
			effectiveIdleOrbitDelayMs(accepted),
			performance.now(),
		);
	}
	function changeGraphics(graphics: ClientGraphicsSettings): void {
		const accepted = clientGraphicsSettingsSchema.parse(graphics);
		const previous = userSettings.graphics;
		if (
			Object.keys(accepted).every(
				(key) =>
					accepted[key as keyof ClientGraphicsSettings] ===
					previous[key as keyof ClientGraphicsSettings],
			)
		)
			return;
		changeUserSection("graphics", accepted);
		if (accepted.viewDistance !== previous.viewDistance)
			gameplayPresentation?.setSceneInterestRadii(
				clientSceneInterestRadii(accepted.viewDistance),
			);
		if (accepted.verticalFovDegrees !== previous.verticalFovDegrees)
			gameplayPresentation?.setFieldOfView(accepted.verticalFovDegrees);
		if (accepted.winterMode !== previous.winterMode)
			presentationRoot?.setWinterMode(accepted.winterMode);
		applyFrameGraphics(accepted);
	}
	let inputController: CharacterInputController | null = null;
	const { viewport: inputGate, keyboard } = useAppInputPolicy();
	/** Explicit attack intent owns cancellation; passive status updates can only retire it. */
	let combatEscapeContext: {
		/** Begin request whose eventual idle status may retire this registration. */
		readonly sequence: number;
		/** Input-policy lease; rejection of another request cannot release it. */
		readonly context: EscapeContextHandle;
	} | null = null;
	/** Monotonic across character transitions; old acknowledgements must never reuse an identity. */
	let combatIntentSequence = 0;
	function nextCombatIntentSequence(): number {
		const next = combatIntentSequence + 1;
		if (!Number.isSafeInteger(next))
			throw new Error("Combat intent sequence exhausted");
		combatIntentSequence = next;
		return next;
	}
	/** Precise-jump entry owns registration; completion, cancellation and teardown retire it. */
	let preciseEscapeContext: EscapeContextHandle | null = null;
	function retireCombatEscapeContext(): void {
		combatEscapeContext?.context.release();
		combatEscapeContext = null;
	}
	function acceptCombatStatus(status: ClientCombatStatus): void {
		combatStatus = status;
		combatIntentSequence = Math.max(
			combatIntentSequence,
			status.processedIntentSequence,
		);
		if (
			status.desired === null &&
			status.processedIntentSequence === combatEscapeContext?.sequence
		)
			retireCombatEscapeContext();
	}
	let facingInput: ClientFacingInputDispatch | null = null;
	const mouseMovement: ClientMouseMovementInput = {
		onForward: (source, down) => {
			if (down) locks?.cancel();
			inputArbiter?.applyForward(source, down);
		},
		onTurn: (delta) => {
			if (delta !== 0) locks?.cancel();
			facingInput?.add(delta);
		},
		onCancelTurn: () => facingInput?.cancel(),
		onError: (message) => toastCenter.publish({ message, tone: "warning" }),
	};
	let inputArbiter: ClientInputArbiter | null = null;
	const characterInput = clientInput.characterContext((action, pressed) => {
		if (
			action === "jump" &&
			characterMotion === null &&
			!inputArbiter?.preciseActive
		)
			return;
		if (pressed) locks?.cancel();
		inputArbiter?.applyAction(action, pressed);
	});

	$effect(() => {
		if (!gameplayInputEnabled) return untrack(() => inputGate.block());
	});
	let preciseJumpSession: ClientPreciseJumpSession | null = null;
	let nearby = $state.raw<ClientNearby | null>(null);
	let entityTags: ClientEntityTags | null = null;
	/** Presentation-owned demand, retained across ordinary Nearby window changes. */
	let nearbySceneMembership: SceneInterestMembership | null = null;
	/** Cold owner identity is passed to the inspection cell; selection updates keep their own subscription. */
	let entitySelection = $state.raw<ClientEntitySelection | null>(null);
	let pointerSelection: ClientPointerSelectionController | null = null;
	let selectionInput: ClientSelectionInput | null = null;
	let itemInteractions = $state<ClientItemInteractions | null>(null);
	let selectedEntityTracking: ClientSelectedEntityTracking | null = null;
	let selectedEntityGuid = $state<number | null>(null);
	let inspectionOwner: ClientInspection | null = null;
	let inspection = $state<ClientInspectionState>({ kind: "idle" });
	let bookReaderOwner: ClientBookReader | null = null;
	let bookReader = $state<ClientBookReaderState>({ kind: "idle" });
	/** Session-local diagnostic policy; each use captures the current value. */
	let unrestrictedUse = $state(false);
	/** A targeting click consumes its entire native double-click sequence. */
	let viewportTargetSequenceConsumed = false;
	let hoveredEntityGuid = $state<number | null>(null);
	let preciseJumpActive = $state(false);
	let inputDispatch: Promise<void> = Promise.resolve();
	const usesGameplayPresentation = $derived(
		appState.admission.mode === "gameplay",
	);
	const gameplayInputEnabled = $derived(appState.admission.gameplayInput);

	function queueCharacterMotionEdge(
		currentSession: ClientLifecycleSession,
		edge: CharacterInputEdge,
		active: () => boolean,
	): void {
		if (edge.kind === "reset") {
			facingInput?.cancel();
		}
		if (edge.kind !== "reset") {
			postureController?.forget();
			facingInput?.flush();
			cameraController?.noteWorldActivity(performance.now());
		}
		if (edge.kind === "begin-jump") {
			activeJumpBeginSequence = edge.sequence;
		} else {
			activeJumpBeginSequence = null;
		}
		const request: ClientCharacterMotionEventRequest =
			edge.kind === "reset"
				? edge
				: {
						...edge,
						drive: {
							gait: edge.drive.gait,
							longitudinal: edge.drive.longitudinal,
							lateral: edge.drive.lateral,
							turning: edge.drive.turn,
						},
					};
		inputDispatch = inputDispatch
			.then(() => currentSession.queueCharacterMotionEvent(request))
			.catch((error: unknown) => {
				if (active()) appLifecycle.fail("command", formatError(error));
			});
	}

	function jumpRejectionText(reason: ClientCharacterMotionRejection): string {
		switch (reason) {
			case "airborne":
				return "You are already airborne.";
			case "unsupported":
				return "You need stable ground to jump.";
			case "overburdened":
				return "You are carrying too much to jump.";
			case "capability-unavailable":
			case "body-unavailable":
			case "collision-unavailable":
				return "Jump is not ready yet.";
			case "charge-not-active":
				return "The jump charge is no longer active.";
			case "launch-rejected":
				return "The jump could not be launched.";
		}
	}

	function replaceClientDrive(
		currentSession: ClientLifecycleSession,
		drive: CharacterDrive,
		intent: CharacterDriveIntent,
		active: () => boolean,
	): void {
		if (
			intent === "acquire" ||
			drive.longitudinal !== null ||
			drive.lateral !== null ||
			drive.turn !== null
		)
			postureController?.forget();
		facingInput?.flush();
		const request: ClientDriveRequest =
			intent === "release"
				? { kind: "release" }
				: {
						kind: intent,
						drive: {
							gait: drive.gait,
							longitudinal: drive.longitudinal,
							lateral: drive.lateral,
							turning: drive.turn,
						},
					};
		inputDispatch = inputDispatch
			.then(() => currentSession.replaceDrive(request))
			.catch((error: unknown) => {
				if (active()) appLifecycle.fail("command", formatError(error));
			});
	}

	function receive(event: ClientLifecycleSessionEvent): void {
		const staging = persistPlayerVisualCapture(
			event,
			startupVisualCacheTransport,
			(message) => toastCenter.publish({ message, tone: "warning" }),
		);
		if (staging !== null) {
			pendingVisualCaptures.add(staging);
			void staging.then(
				() => pendingVisualCaptures.delete(staging),
				() => pendingVisualCaptures.delete(staging),
			);
		}
		contractNotifications.receive(event);
		switch (event.type) {
			case "camera-error":
				appLifecycle.fail("command", event.message);
				return;
			case "character-management":
				characterManagement = event.state;
				return;

			case "entities":
				syncPackAffinities();
				refreshSelectedChatRecipient();
				return;
			case "party-presence":
				chatComposer.inParty = event.inParty;
				partyHudPresent = event.hudPresent;
				return;
			case "party-updates-failed":
				toastCenter.publish({ message: event.message, tone: "warning" });
				return;
			case "housing-updated":
				housing = event.housing;
				return;
			case "entity-collision-disabled":
				entityCollisionDisabled = event.disabled;
				return;
			case "recall-destinations":
				recallDestinations = event.destinations;
				return;
			case "map-teleport-capability":
				canTeleportFromMap = event.allowed;
				return;
			case "combat-mode":
				combatMode = event.mode;
				return;
			case "combat":
				acceptCombatStatus(event.status);
				return;
			case "spell-cast-target":
				spellCastTarget = event.target;
				return;
			case "character-preferences":
				appearanceOptions = event.preferences.appearance;
				gameplayPreferences = event.preferences.gameplay;
				return;
			case "current-state":
				characterManagement = event.state.characterManagement;
				if (
					event.state.lifecycle.kind === "character-selection" ||
					event.state.lifecycle.kind === "exiting"
				) {
					retireChatCharacter();
					apiStatus = null;
				}
				navigationWaypoint.acceptCurrentState(event.state);
				housing = event.state.housing;
				canTeleportFromMap = event.state.canTeleportFromMap;
				recallDestinations = event.state.recallDestinations;
				enchantments = session?.state().enchantments ?? null;
				acceptCharacterGuid(event.state.localPlayerGuid);
				chatComposer.inParty = event.state.party !== null;
				refreshSelectedChatRecipient();
				combatMode = event.state.combatMode;
				acceptCombatStatus(event.state.combat);
				spellCastTarget = event.state.spellCastTarget;
				appearanceOptions =
					event.state.characterPreferences?.appearance ?? null;
				gameplayPreferences =
					event.state.characterPreferences?.gameplay ?? null;
				entityCollisionDisabled = event.state.entityCollisionDisabled;
				if (event.state.lifecycle.kind !== "in-world") {
					retireCombatEscapeContext();
					inputGate.cancel("reset");
				}
				playerName = event.state.playerName;
				if (
					event.state.localPlayerGuid !== null &&
					event.state.playerName !== null
				)
					acceptCharacterName(
						event.state.localPlayerGuid,
						event.state.playerName,
					);
				worldName = event.state.worldName;
				accountName = event.state.accountName;
				vitals = event.state.vitals;
				characterMotion = event.state.characterMotion;
				if (characterMotion !== null)
					inputController?.setFullChargeDurationMs(
						characterMotion.fullChargeDurationMs,
					);
				appLifecycle.acceptAuthority(
					event.state.lifecycle,
					event.state.localPlayerGuid,
				);
				return;
			case "resyncing":
				canTeleportFromMap = false;
				recallDestinations = [];
				enchantments = null;
				appearanceOptions = null;
				gameplayPreferences = null;
				return;
			case "lifecycle":
				if (
					event.lifecycle.kind === "character-selection" ||
					event.lifecycle.kind === "exiting"
				) {
					retireChatCharacter();
				}
				navigationWaypoint.acceptLifecycle(event.lifecycle);
				if (event.lifecycle.kind !== "in-world") {
					canTeleportFromMap = false;
					recallDestinations = [];
				}
				enchantments = session?.state().enchantments ?? null;
				appearanceOptions =
					session?.state().characterPreferences?.appearance ?? null;
				gameplayPreferences =
					session?.state().characterPreferences?.gameplay ?? null;
				if (event.lifecycle.kind !== "in-world") {
					retireCombatEscapeContext();
					inputGate.cancel("reset");
				}
				if (
					event.lifecycle.kind === "entering-world" ||
					event.lifecycle.kind === "character-selection"
				) {
					retireCharacterSettings();
					apiStatus = null;
				}
				appLifecycle.acceptAuthority(
					event.lifecycle,
					session?.state().playerGuid ?? null,
				);
				return;
			case "character-motion-capabilities":
				characterMotion = event.capabilities;
				if (event.capabilities !== null)
					inputController?.setFullChargeDurationMs(
						event.capabilities.fullChargeDurationMs,
					);
				return;
			case "transient-string":
				toastCenter.publish({ message: event.message, tone: "status" });
				return;
			case "action-feedback":
				toastCenter.publish(event.feedback);
				return;
			case "character-motion-feedback":
				if (event.feedback.outcome.kind === "rejected") {
					inputController?.rejectBegin(event.feedback.sequence);
					if (activeJumpBeginSequence === event.feedback.sequence)
						activeJumpBeginSequence = null;
					toastCenter.publish({
						message: jumpRejectionText(event.feedback.outcome.reason),
						tone: "warning",
					});
				}
				return;
			case "precise-jump-transaction-feedback":
				if (event.feedback.outcome.kind === "rejected") {
					toastCenter.publish({
						message:
							event.feedback.outcome.reason === "airborne" ||
							event.feedback.outcome.reason === "unsupported" ||
							event.feedback.outcome.reason === "overburdened"
								? jumpRejectionText(event.feedback.outcome.reason)
								: `Precise jump rejected (${event.feedback.outcome.reason}).`,
						tone: "warning",
					});
				}
				return;
			case "local-movement-displaced":
				inputArbiter?.cancelAutoRun();
				return;
			case "world-name":
				worldName = event.name;
				return;
			case "local-player-established":
				acceptCharacterGuid(event.identity.playerGuid);
				navigationWaypoint.acceptCharacter(event.identity.playerGuid);
				return;
			case "player-entered":
				if (event.player.playerGuid === session?.state().playerGuid) {
					playerName = event.player.name;
					acceptCharacterName(event.player.playerGuid, event.player.name);
				}
				return;
			case "vitals":
				vitals = event.vitals;
				return;
			case "enchantments":
				enchantments = event.enchantments;
				return;
			case "chat": {
				chatComposer.accept(event.message);
				appendChatLine(event.message);
				return;
			}
			case "exit-requested":
				retireChatCharacter();
				navigationWaypoint.acceptCharacter(null);
				rejectPendingScreenshots("Client session ended.");
				apiState = null;
				apiStatus = null;
				apiPausePending = false;
				apiAudioMuted = false;
				inputGate.cancel("reset");
				appLifecycle.acceptExit(event.exit);
				return;
			case "presentation-discontinuity":
				inputGate.cancel("reset");
				return;
			case "api-state":
				if (event.state.active) {
					apiState = event.state;
				} else {
					apiState = null;
				}
				return;
			case "api-hud":
				handleApiHudEvent(event.hud);
				return;
			default:
				return;
		}
	}

	function handleApiHudEvent(hud: ClientApiHudEvent): void {
		switch (hud.kind) {
			case "select-entity": {
				suppressSelectionReport = true;
				try {
					entitySelection?.select(hud.guid);
				} finally {
					suppressSelectionReport = false;
				}
				return;
			}
			case "print": {
				const tone =
					hud.style === "error"
						? "error"
						: hud.style === "warn"
							? "warning"
							: hud.style === "combat"
								? "combat"
								: hud.style === "magic"
									? "magic"
									: hud.style === "trade"
										? "trade"
										: "system";
				appendChatLine({
					kind: "local-notice",
					tone,
					...(hud.style === "combat" ? { filterTag: "combat" as const } : {}),
					message: hud.message,
				});
				return;
			}
			case "toast":
				toastCenter.publish({
					message: hud.message,
					tone:
						hud.level === "error"
							? "error"
							: hud.level === "warn"
								? "warning"
								: hud.level === "success"
									? "success"
									: "status",
				});
				return;
			case "upsert-markers":
				gameplayPresentation?.upsertApiWorldMarkers(
					hud.markers,
					performance.now(),
				);
				return;
			case "clear-markers":
				gameplayPresentation?.clearApiWorldMarkers(
					hud.namespace,
					performance.now(),
				);
				return;
			case "set-waypoint": {
				suppressWaypointReport = true;
				try {
					if (hud.waypoint === null) {
						navigationWaypoint.clear();
					} else {
						navigationWaypoint.set(
							{
								position: sceneMapPoint(
									hud.waypoint.sceneX,
									hud.waypoint.sceneZ,
								),
								label: hud.waypoint.label,
							},
							() => {},
						);
					}
				} catch {
					// Character may have logged out concurrently with an in-flight API event.
				} finally {
					suppressWaypointReport = false;
				}
				return;
			}
			case "set-status":
				apiStatus = hud.status;
				return;
			case "play-cue":
				apiCuePlayer?.play(hud.cue);
				return;
			case "capture-screenshot":
				if (presentationRoot === null) {
					submitApiScreenshotReply(session, {
						requestId: hud.requestId,
						error: "3D viewport is not currently mounted",
					});
					return;
				}
				pendingScreenshotRequests.push({
					requestId: hud.requestId,
					maxWidth: hud.maxWidth,
					quality: hud.quality,
				});
				return;
		}
	}

	function submitApiScreenshotReply(
		activeSession: ClientLifecycleSession | null,
		reply: Parameters<ClientLifecycleSession["submitApiScreenshot"]>[0],
	): void {
		if (activeSession === null) return;
		void activeSession.submitApiScreenshot(reply).catch(() => undefined);
	}

	function rejectPendingScreenshots(reason: string): void {
		if (pendingScreenshotRequests.length === 0) return;
		const batch = pendingScreenshotRequests.splice(0);
		const activeSession = session;
		for (const req of batch) {
			submitApiScreenshotReply(activeSession, {
				requestId: req.requestId,
				error: reason,
			});
		}
	}

	function drainPendingScreenshots(
		canvas: HTMLCanvasElement,
		primaryView: PrimaryCameraView | null,
	): void {
		if (pendingScreenshotRequests.length === 0) return;
		const batch = pendingScreenshotRequests.splice(0);
		const activeSession = session;
		if (activeSession === null) return;
		for (const req of batch) {
			try {
				if (canvas.width <= 0 || canvas.height <= 0) {
					submitApiScreenshotReply(activeSession, {
						requestId: req.requestId,
						error: "3D viewport canvas has zero size",
					});
					continue;
				}
				const scale = Math.min(1, req.maxWidth / canvas.width);
				const outWidth = Math.max(1, Math.round(canvas.width * scale));
				const outHeight = Math.max(1, Math.round(canvas.height * scale));
				const offscreen = document.createElement("canvas");
				offscreen.width = outWidth;
				offscreen.height = outHeight;
				const ctx2d = offscreen.getContext("2d");
				if (ctx2d === null) {
					submitApiScreenshotReply(activeSession, {
						requestId: req.requestId,
						error: "2D canvas context unavailable for screenshot encoding",
					});
					continue;
				}
				ctx2d.drawImage(canvas, 0, 0, outWidth, outHeight);
				const dataUrl = offscreen.toDataURL("image/jpeg", req.quality);
				const comma = dataUrl.indexOf(",");
				if (comma < 0) {
					submitApiScreenshotReply(activeSession, {
						requestId: req.requestId,
						error: "failed to encode JPEG screenshot",
					});
					continue;
				}
				const camera =
					primaryView === null
						? null
						: sampleScreenshotCamera(primaryView, outWidth, outHeight);
				submitApiScreenshotReply(activeSession, {
					requestId: req.requestId,
					contentType: "image/jpeg",
					base64Data: dataUrl.slice(comma + 1),
					camera,
				});
			} catch (error) {
				submitApiScreenshotReply(activeSession, {
					requestId: req.requestId,
					error: formatError(error),
				});
			}
		}
	}

	async function setAutomationPaused(paused: boolean): Promise<void> {
		if (session === null || apiPausePending) return;
		apiPausePending = true;
		try {
			await session.setAutomationPaused(paused);
		} finally {
			apiPausePending = false;
		}
	}

	async function toggleAutomationPaused(): Promise<void> {
		if (session === null || apiState === null || apiPausePending) return;
		try {
			await setAutomationPaused(!apiState.paused);
		} catch (error) {
			toastCenter.publish({ message: formatError(error), tone: "warning" });
		}
	}

	function appendChatLine(message: ClientChatEntry): void {
		if (clientChatShouldSuppress(userSettings.chatSuppression, message)) return;
		const line: ClientChatLine = {
			...message,
			id: nextChatMessageId++,
			receivedAt: new Date(),
			generation: chatComposer.generation,
		};
		chatMessages = [...chatMessages, line].slice(-MAXIMUM_CHAT_LINES);
	}

	function appendChatError(error: unknown): void {
		appendChatLine({ kind: "error", message: formatError(error) });
	}

	function chooseCharacter(guid: number): void {
		appLifecycle.select(guid);
	}
	async function enterWorld(): Promise<void> {
		await appLifecycle.enter();
	}
	async function returnToMainMenu(): Promise<void> {
		await appLifecycle.returnToSelection();
	}
	async function returnToLauncher(): Promise<void> {
		// Reuse the lifecycle owner's page diagnostic rather than reconstructing a second error summary.
		const details =
			page.kind === "loading" && page.content.kind !== "pending"
				? page.content.details
				: null;
		titleMusic?.setActive(false);
		await navigateToLauncher(details);
	}
	async function disconnect(): Promise<void> {
		await appLifecycle.disconnect();
		await returnToLauncher();
	}

	async function castSpell(spellId: number): Promise<void> {
		const currentSession = session;
		if (currentSession === null) return;
		postureController?.cancel();
		emoteController?.cancel();
		const selection = entitySelection?.selectedGuid() ?? null;
		try {
			const reference =
				selection === null && spells !== null
					? await spells.reference(spellId)
					: null;
			const details = reference?.kind === "known" ? reference.details : null;
			await currentSession.castSpell(
				spellId,
				resolveClientSpellCastAim(details, selection),
			);
		} catch (error) {
			toastCenter.publish({ message: formatError(error), tone: "warning" });
		}
	}

	async function toggleCombatMode(): Promise<void> {
		if (session === null || lifecycle.kind !== "in-world") return;
		postureController?.cancel();
		emoteController?.cancel();
		try {
			await session.toggleCombatMode();
		} catch (error) {
			toastCenter.publish({ message: formatError(error), tone: "warning" });
		}
	}

	/** Present accepted waypoint activation through the status surface and World window. */
	function notifyWaypoint(target: MapWaypointTarget): void {
		toastCenter.publish({
			message: `Waypoint set: ${target.label}.`,
			tone: "status",
		});
		gameplayView?.revealWaypoint(target);
	}

	/** Explicit launches remain cold UI events; the board owns its run lifetime. */
	let logopolisLaunchRevision = $state(0);
	$effect(() => {
		if (lifecycle.kind !== "in-world") {
			logopolisLaunchRevision = 0;
			uiShowcase = false;
			hudHidden = false;
		}
		if (lifecycle.kind !== "in-world" && lifecycle.kind !== "portal-space") {
			if (cinematicCamera) setCinematicCamera(false);
		}
	});

	function readChatTemplateContext(): ChatTemplateContext {
		const entities = session?.entities.read() ?? { kind: "pending" as const };
		const state = session?.state() ?? null;
		return {
			selected: resolveChatTemplateEntity(
				entitySelection?.selectedGuid() ?? null,
				entities,
			),
			combatTarget: resolveChatTemplateEntity(
				state?.combat.desired?.target ?? null,
				entities,
			),
			self: resolveChatTemplateEntity(
				state?.playerGuid ?? null,
				entities,
				state?.playerName ?? null,
			),
		};
	}

	function createTagExecutionContext(
		currentSession: ClientLifecycleSession,
		currentTags: ClientEntityTags,
	) {
		return {
			readSelected: readSelectedEntity,
			inParty: () => chatComposer.inParty,
			tags: currentTags,
			sendFellowshipChat: (text: string) =>
				currentSession.sendChat({
					kind: "channel",
					channel: "fellowship",
					message: text,
				}),
			notify: (notice: string) =>
				toastCenter.publish({ message: notice, tone: "warning" }),
		};
	}

	async function executeChatLine(
		rawMessage: string,
		options: {
			readonly destination: ChatSendDestination;
			readonly recordHistory: boolean;
		},
	): Promise<void> {
		if (options.recordHistory) {
			sentChatHistory = recordSentChat(
				sentChatHistory,
				rawMessage,
				CLIENT_TUNING.chat.sentHistoryLimit,
			);
		}
		refreshSelectedChatRecipient();
		const message = expandChatTemplates(rawMessage, readChatTemplateContext());
		const resolution = resolveChatCompose(message, {
			destination: options.destination,
			reply: chatComposer.reply,
			retell: chatComposer.retell,
			selection: chatComposer.selection,
			emotes: chatComposer.emotes,
		});
		if (resolution.kind === "error") throw new Error(resolution.message);
		if (resolution.kind === "send" || resolution.kind === "sequence") {
			const currentSession = session;
			const emotes = emoteController;
			if (currentSession === null)
				throw new Error("Chat session is unavailable.");
			if (emotes === null) throw new Error("Emote controller is unavailable.");
			const requests =
				resolution.kind === "send"
					? ([resolution.request] as const)
					: resolution.requests;
			if (requests.some((request) => request.kind === "soul-emote"))
				postureController?.cancel();
			await emotes.sendAll(requests, chatComposer);
			return;
		}
		if (isLogopolisCommand(message)) {
			logopolisLaunchRevision += 1;
			return;
		}
		if (/^[/@]ui-showcase$/i.test(message.trim())) {
			uiShowcase = !uiShowcase;
			if (uiShowcase) {
				hudMode = "runtime";
				hudHidden = false;
			}
			return;
		}
		if (/^[/@]hideui$/i.test(message.trim())) {
			setHudHidden(!hudHidden);
			return;
		}
		if (/^[/@]fps$/i.test(message.trim())) {
			changeUi({ ...userSettings.ui, showFps: !userSettings.ui.showFps });
			return;
		}
		if (isClearChatCommand(message)) {
			chatMessages = [];
			return;
		}
		if (
			runClientHelpCommand(
				message,
				appendChatLine,
				pluginCommandDefinitions(pluginsSnapshot),
			)
		)
			return;
		if (runClientVersionCommand(message, appendChatLine)) return;
		if (
			runClientAssetsCommand(
				message,
				contentLocation,
				appendChatLine,
				async () => {
					if (presentationRoot === null)
						throw new Error("World presentation is unavailable.");
					await presentationRoot.retry();
				},
			)
		)
			return;
		const currentSession = session;
		if (currentSession === null)
			throw new Error("Chat session is unavailable.");
		const fill = parseFillComponents(message);
		if (fill !== null) {
			if (fill.kind === "error") throw new Error(fill.message);
			if (fill.kind === "clear") {
				const character = currentSession.state().playerGuid;
				if (character === null)
					throw new Error("Component targets require an active character.");
				await currentSession.setComponentTargets(character, { kind: "clear" });
				if (
					session === currentSession &&
					currentSession.state().playerGuid === character
				)
					toastCenter.publish({
						message: "Component targets cleared.",
						tone: "success",
					});
			} else {
				const refusal = vendor?.fillComponents(fill.options);
				if (refusal !== null)
					throw new Error(
						refusal ?? "Fill Components requires an open vendor.",
					);
			}
			return;
		}
		if (deathCommands === null)
			throw new Error("Command session is unavailable.");
		const generation = chatComposer.generation;
		const handled =
			(await runClientApiCommand(
				message,
				() => apiState,
				setAutomationPaused,
				(text) => currentSession.sendApiMessage(text),
				appendChatLine,
				undefined,
				{
					clearOverlays: () => {
						const removed =
							gameplayPresentation?.clearApiWorldMarkers(
								null,
								performance.now(),
							) ?? false;
						void currentSession
							.reportHudMarkersCleared()
							.catch(() => undefined);
						return removed;
					},
					isAudioMuted: () => apiAudioMuted,
					setAudioMuted: (muted) => {
						apiAudioMuted = muted;
					},
				},
				(enabled, port) => currentSession.setApiEnabled(enabled, port),
			)) ||
			runClientScanCommand(
				message,
				() => {
					if (nearby === null)
						throw new Error("Nearby entities are unavailable.");
					return nearby.read().rows;
				},
				(guid) => {
					if (entitySelection === null)
						throw new Error("Entity selection is unavailable.");
					return entitySelection.selectKnownEntity(guid);
				},
				appendChatLine,
			) ||
			(await runClientCopyEntityCommand(
				message,
				readSelectedEntity,
				(notice) => {
					// Clipboard completion can outlive the character/session that requested it.
					if (chatComposer.generation === generation) appendChatLine(notice);
				},
			)) ||
			(entityTags !== null &&
				(await runClientTagCommand(
					message,
					createTagExecutionContext(currentSession, entityTags),
				))) ||
			(party !== null &&
				runClientPartyCommand(message, {
					inWorld: currentSession.state().lifecycle?.kind === "in-world",
					playerName: currentSession.state().playerName,
					party,
					readSelected: readSelectedEntity,
					readEntities: () => currentSession.entities.read(),
					readOnlineFriends: () => currentSession.friends.onlineMembers(),
					readAllegianceProfile: () =>
						currentSession.allegiance.read().snapshot?.profile ?? null,
				})) ||
			(await deathCommands.run(message)) ||
			(await runRecallCommand(message, (destination) =>
				currentSession.recall(destination),
			)) ||
			navigationWaypoint.runCommand(
				message,
				() => readMinimapFrame().waypoint,
				appendChatLine,
				notifyWaypoint,
			) ||
			(await runClientLocationCommand(
				message,
				() => {
					if (gameplayPresentation === null)
						throw new Error("World presentation is unavailable.");
					return gameplayPresentation.readLocationReport();
				},
				appendChatLine,
			)) ||
			(await runClientPluginCommand(message, {
				readSnapshot: () => pluginsSnapshot,
				reloadPlugin,
				dispatchAction: dispatchPluginAction,
				dispatchSlashCommand: dispatchPluginSlashCommand,
				appendChat: appendChatLine,
			}));
		if (!handled) {
			if (session !== currentSession || chatComposer.generation !== generation)
				throw new Error("Chat session changed before command dispatch.");
			await currentSession.sendChat(serverCommandRequest(message));
		}
	}

	async function sendChat(message: string): Promise<void> {
		await executeChatLine(message, {
			destination: chatComposer.destination,
			recordHistory: true,
		});
	}

	function runChatMacro(macro: ChatMacroActionContent): void {
		const currentSession = session;
		const generation = chatComposer.generation;
		void (async () => {
			for (const line of macro.lines) {
				if (
					session !== currentSession ||
					chatComposer.generation !== generation
				)
					return;
				try {
					await executeChatLine(line, {
						destination: { kind: "speech" },
						recordHistory: false,
					});
				} catch (error) {
					if (
						session === currentSession &&
						chatComposer.generation === generation
					)
						appendChatError(formatError(error));
				}
			}
		})();
	}

	async function recall(destination: RecallDestination): Promise<void> {
		try {
			if (session === null) throw new Error("Client session unavailable.");
			await session.recall(destination);
		} catch (error) {
			toastCenter.publish({ message: formatError(error), tone: "warning" });
		}
	}

	async function teleportToMapPosition(
		position: ClientMapPosition,
	): Promise<void> {
		try {
			if (session === null) throw new Error("Client session unavailable.");
			await session.teleportToMapPosition(position);
		} catch (error) {
			toastCenter.publish({ message: formatError(error), tone: "warning" });
		}
	}

	/** Keyboard and button activation capture the same selection before starting the request. */
	function examineSelectedEntity(): void {
		const guid = entitySelection?.selectedGuid() ?? null;
		if (guid === null) return;
		void inspectionOwner?.examine(guid);
	}

	/** Inspect the explicit HUD identity without changing the gameplay selection. */
	function examineItem(guid: number): void {
		void inspectionOwner?.examine(guid);
	}

	const jumpPowerKeys: readonly [string, string] = $derived.by(() => {
		const input = userSettings.input.preciseJump;
		return [
			compactInputHint(input.increasePower, startupPlatform) ?? "—",
			compactInputHint(input.decreasePower, startupPlatform) ?? "—",
		];
	});

	function handleGameKeydown(event: KeyboardEvent): void {
		if (event.defaultPrevented) return;
		if (preciseJumpActive && !event.isComposing) {
			if (
				inputArbiter?.applyPowerKey(event, true) ||
				characterInput.apply(event, true)
			) {
				event.preventDefault();
				return;
			}
		}
		if (
			handleCombatBarKeydown(
				clientInput,
				event,
				(combatMode === "melee" || combatMode === "missile") &&
					characterSettings.kind === "ready" &&
					lifecycle.kind === "in-world" &&
					hudMode === "runtime",
				selectCombatBreakpoint,
				selectCombatHeight,
			)
		)
			return;
		if (
			handleSpellBarKeydown(
				clientInput,
				event,
				spellBarEnabled,
				selectSpellTab,
				activateSpellCell,
				activateCasterSpell,
				(direction) => selectSpellTab(cycleSpellTab(spellBar, direction)),
			)
		)
			return;
		if (
			clientInput.shortcut("toggleAutoRun", event) &&
			!event.isComposing &&
			inputArbiter !== null
		) {
			event.preventDefault();
			locks?.cancel();
			if (!event.repeat) inputArbiter.toggleAutoRun();
			return;
		}
		if (
			handleRestPostureKeydown(clientInput, event, () => {
				locks?.cancel();
				inputArbiter?.reset();
				emoteController?.cancel();
				// Flush preceding movement releases without delaying ownership of this key edge.
				const posture = postureController;
				if (posture !== null)
					inputDispatch = posture
						.cycle(inputDispatch)
						.catch(reportCommandFailure);
			})
		)
			return;
		if (clientInput.shortcut("toggleCombat", event) && !event.isComposing) {
			event.preventDefault();
			if (!event.repeat) void toggleCombatMode();
			return;
		}
		if (clientInput.shortcut("cancel", event) && cinematicCamera) {
			event.preventDefault();
			if (!event.repeat) setCinematicCamera(false);
			return;
		}
		if (clientInput.shortcut("cancel", event) && itemInteractions?.cancel()) {
			event.preventDefault();
			return;
		}
		if (clientInput.shortcut("give", event) && !event.isComposing) {
			event.preventDefault();
			if (!event.repeat) itemInteractions?.giveSelected();
			return;
		}
		if (clientInput.shortcut("drop", event) && !event.isComposing) {
			event.preventDefault();
			if (!event.repeat) itemInteractions?.dropSelected();
			return;
		}
		if (clientInput.shortcut("examine", event) && !event.isComposing) {
			event.preventDefault();
			if (!event.repeat) examineSelectedEntity();
			return;
		}
		if (clientInput.shortcut("splitStack", event) && !event.isComposing) {
			event.preventDefault();
			if (!event.repeat && canvasElement !== null)
				gameplayView?.splitSelectedEntity(canvasElement);
			return;
		}
		if (selectionInput?.keydown(event, performance.now())) return;
		if (clientInput.shortcut("preciseJump", event) && inputArbiter !== null) {
			event.preventDefault();
			if (!event.repeat) enterPreciseJump();
			return;
		}
		if (clientInput.shortcut("interact", event) && !event.isComposing) {
			event.preventDefault();
			if (!event.repeat) itemInteractions?.interactSelected(unrestrictedUse);
			return;
		}
		if (inputArbiter !== null && characterInput.apply(event, true))
			event.preventDefault();
	}

	function handleGameKeyup(event: KeyboardEvent): void {
		selectionInput?.keyup(event, performance.now());
		// A movement press may predate precise mode, so release both owners.
		const powerReleased = inputArbiter?.applyPowerKey(event, false) ?? false;
		if (characterInput.apply(event, false) || powerReleased)
			event.preventDefault();
	}

	function aimPreciseJump(clientX: number, clientY: number): void {
		const ray = gameplayPresentation?.samplePreciseJumpRay(clientX, clientY);
		if (ray !== null && ray !== undefined) preciseJumpSession?.aim(ray);
	}

	function activatePreciseJump(): void {
		inputArbiter?.activatePointer();
	}

	function enterPreciseJump(): void {
		if (cinematicCamera) return;
		const arbiter = inputArbiter;
		if (arbiter === null) return;
		itemInteractions?.cancel();
		if (!arbiter.enterPrecise()) preciseEscapeContext?.promote();
	}

	function presentationStatusText(
		status: ClientGameplayPresentationStatus,
	): string {
		switch (status.kind) {
			case "starting":
				return "Loading the world…";
			case "awaiting-snapshot":
				return "Waiting for the server…";
			case "loading-player":
				return "Loading your character…";
			case "loading-activation":
				return "Loading the world…";
			case "ready":
				return "World ready";
			case "error":
				return status.diagnostic ?? "World presentation failed.";
			case "stopped":
				return "World presentation stopped.";
		}
	}

	const EMPTY_TRACKED_GUIDS: ReadonlySet<number> = new Set();
	function readMinimapFrame(): MinimapFrame {
		const frame = gameplayPresentation?.readMinimapFrame() ?? {
			surfaceMapEligible: false,
			waypoint: null,
			cameraFovRadians: 0,
			cameraHeadingRadians: 0,
			presentedEntities: () => [],
			selectedGuid: selectedEntityGuid,
			source: null,
			subject: null,
		};
		const entities = session?.entities.read();
		const facts = entities?.kind === "current" ? entities.level.entities : null;
		const player =
			frame.subject?.kind === "controlled-entity"
				? facts?.get(frame.subject.guid)
				: undefined;
		const playerName =
			player?.description.kind === "known" ? player.description.name : null;
		return {
			...frame,
			landmarkCategory: (guid) =>
				clientMinimapLandmark(facts?.get(guid), playerName),
			landmarkRevision:
				entities?.kind === "current" ? entities.level.revision : 0,
			trackedGuids: nearby?.trackedGuids() ?? EMPTY_TRACKED_GUIDS,
			waypoint: navigationWaypoint.read(
				frame,
				lifecycle.kind === "in-world" &&
					session !== null &&
					!session.mirror.isAwaitingSnapshot() &&
					gameplayPresentation?.status().kind === "ready",
			),
		};
	}

	function readSelectedEntity(): ClientSelectedEntity | null {
		return session === null
			? null
			: clientSelectedEntity(
					entitySelection?.selectedGuid() ?? null,
					session.entities.read(),
					session.mirror.entities(),
				);
	}

	function readDiagnostics(): ClientGameplayPresentationDiagnostics | null {
		return gameplayPresentation?.readDiagnostics() ?? null;
	}

	function readFrameRates(): FrameRates | null {
		return frameRateSampler?.readFrameRates() ?? null;
	}

	function readLockFeedbackFrames() {
		return gameplayPresentation?.readLockFeedbackFrames() ?? [];
	}
	function hasActiveLockFeedback(): boolean {
		return gameplayPresentation?.hasActiveLockFeedback() ?? false;
	}
	function readCombatTargetFrame() {
		return gameplayPresentation?.readCombatTargetFrame() ?? null;
	}
	function readTargetIndicatorFrame(): ClientTargetIndicatorFrame | null {
		return gameplayPresentation?.readTargetIndicatorFrame() ?? null;
	}

	function readSelectedEntityDisplay(): ClientSelectedEntityDisplay {
		return (
			selectedEntityTracking?.display(unrestrictedUse) ??
			EMPTY_CLIENT_SELECTED_DISPLAY
		);
	}

	async function setEntityCollisionDisabled(disabled: boolean): Promise<void> {
		try {
			if (session === null) throw new Error("Client session unavailable.");
			await session.setEntityCollisionDisabled(disabled);
		} catch (error) {
			toastCenter.publish({ message: String(error), tone: "warning" });
		}
	}

	function setShowRetailHiddenGeometry(visible: boolean): void {
		frameSettings = { ...frameSettings, showRetailHiddenGeometry: visible };
		presentationRoot?.setFrameSettings(frameSettings);
	}

	/** World resources follow app/content identity; gameplay only borrows them. */
	$effect(() => {
		const currentSession = session;
		const currentTransport = hostTransport;
		const currentAssets = presentationAssets;
		const canvas = canvasElement;
		if (
			compositionClosing ||
			currentSession === null ||
			currentTransport === null ||
			currentAssets === null ||
			canvas === null
		)
			return;
		appLifecycle.acceptScene({ kind: "loading" }, false);
		let cancelled = false;
		let lastStatus: ClientGameplayPresentationStatus | null = null;
		let lastErrorMessage: string | null = null;
		let unsubscribeContentFailures: (() => void) | null = null;
		const reportPresentationError = (error: unknown): void => {
			if (cancelled) return;
			// Electron's console relay otherwise keeps the logger location and loses the throw site.
			console.error(
				error instanceof Error ? (error.stack ?? error.message) : error,
			);
			const message = formatError(error);
			if (message === lastErrorMessage) return;
			lastErrorMessage = message;
			appendChatError(error);
		};
		const reportPresentationStatus = (
			nextStatus: ClientGameplayPresentationStatus,
		): void => {
			if (
				nextStatus.kind === lastStatus?.kind &&
				nextStatus.diagnostic === lastStatus.diagnostic
			) {
				return;
			}
			lastStatus = nextStatus;
			if (nextStatus.kind === "error") {
				reportPresentationError(
					nextStatus.diagnostic ?? "World presentation failed.",
				);
				return;
			}
			lastErrorMessage = null;
			if (nextStatus.kind === "stopped") return;
			toastCenter.publish({
				message: presentationStatusText(nextStatus),
				tone: "status",
			});
		};

		let ownedGameplay: ClientGameplayPresentation | null = null;
		const clearGameplay = () => {
			if (gameplayPresentation !== ownedGameplay) return;
			ownedGameplay = null;
			gameplayPresentation = null;
			cameraController = null;
			nearbySceneMembership = null;
			nearby?.setSceneMembership(null);
			weatherPresets = [];
			environmentIssue = null;
		};
		const root = new ClientPresentationRoot({
			canvas,
			pregameLocation,
			build: async (signal) => {
				try {
					return await GamePresentationOwner.build({
						onRendererFailure: retainRendererFailure,
						checkWebGLUploadErrors: webGL2UploadErrorChecksEnabled(
							window.location.search,
						),
						canvas,
						hostTransport: currentTransport,
						presentationResources: await currentAssets.resources(),
						signal,
						frameSettings: untrack(() => frameSettings),
						portalWarpDriveTuning: CLIENT_TUNING.portalTransition.visual,
						audioTuning: CLIENT_TUNING.audio,
					});
				} catch (error) {
					if (!signal.aborted) retainStartupFailure(error);
					throw error;
				}
			},
			createGameplay: (resources) => {
				const presentation = new ClientGameplayPresentation({
					canvas,
					resources,
					session: currentSession,
					nameplateMode: untrack(() => userSettings.nameplates.mode),
					idleOrbitDelayMs: effectiveIdleOrbitDelayMs(
						untrack(() => userSettings.camera),
					),
					trackedAlertGuids: () =>
						nearby?.trackedGuids() ?? EMPTY_TRACKED_GUIDS,
					sampleImmediateTargetCandidates: (frame) =>
						sampleTargetCandidates(currentSession, frame),
					onError: reportPresentationError,
					onLockFeedback: () => {
						if (!cancelled) lockFeedbackWakeRevision += 1;
					},
					onSceneMembership: (source) => {
						if (cancelled) return;
						nearbySceneMembership = source;
						nearby?.setSceneMembership(source);
					},
					onWeatherPresets: (presets) => {
						if (!cancelled) weatherPresets = presets;
					},
					onEnvironmentIssue: (issue) => {
						if (cancelled || issue === environmentIssue) return;
						environmentIssue = issue;
						if (issue !== null)
							toastCenter.publish({ message: issue, tone: "warning" });
					},
					onDayIndex: (dayIndex) => {
						if (!cancelled) presentationRoot?.setDerethDayIndex(dayIndex);
					},
				});
				// Cold preferences seed each gameplay adapter; edits use the live setters above.
				presentation.setEnvironmentOverrides(
					untrack(() => userSettings.environmentOverrides),
				);
				presentation.setSceneInterestRadii(
					clientSceneInterestRadii(
						untrack(() => userSettings.graphics.viewDistance),
					),
				);
				presentation.setFieldOfView(
					untrack(() => userSettings.graphics.verticalFovDegrees),
				);
				if (combatAppearance !== null)
					presentation.setCombatEffectsAppearance(combatAppearance);
				if (summonLeashColors !== null)
					presentation.setSummonLeashColors(summonLeashColors);
				if (entityTagColors !== null)
					presentation.setEntityTagColors(entityTagColors);
				if (entityTags !== null)
					presentation.setEntityTags(entityTags.snapshot());
				ownedGameplay = presentation;
				gameplayPresentation = presentation;
				// One readiness event closes recovery-before-driver races; draft events do not own the root.
				untrack(() => barber?.refreshPresentation());
				cameraController = presentation.camera;
				presentation.setSelectedEntityGuid(untrack(() => selectedEntityGuid));
				presentation.setHoveredEntityGuid(
					untrack(() => pointerSelection?.hoveredGuid() ?? null),
				);
				if (preciseJumpSession !== null)
					presentation.setPreciseJumpPresentation(
						preciseJumpSession.snapshot(),
					);
				return presentation;
			},
			onGameplayRetired: clearGameplay,
			onReady: (owner) => {
				if (cancelled) return;
				unsubscribeContentFailures?.();
				unsubscribeContentFailures = owner.runtime.subscribeContentFailures(
					(error) => {
						// The content owner already logged the original warning and deduplicated it.
						if (!cancelled) appendChatError(error);
					},
				);
				performanceSession?.retire();
				performanceSession = new PerformanceSession({
					mode: "client",
					runtime: owner.runtime,
					canvas,
					native: {
						kind: "available",
						source: clientNativePerformance(currentTransport),
					},
					readGraphics: () => frameSettings,
					readDevice: () => owner.device.getDiagnosticIdentity(),
					readFrameRates,
				});
				textureFilteringCapabilities = owner.textureFilteringCapabilities;
				root.setForeground(audioForeground);
				root.setAudioSettings(userSettings.audio);
				root.setWinterMode(userSettings.graphics.winterMode);
				applyFrameGraphics(userSettings.graphics);
			},
			onError: reportPresentationError,
		});
		presentationRoot = root;
		const sampler = createFrameRateSampler(
			CLIENT_TUNING.diagnostics.frameMetricsEmaWindowMs,
		);
		frameRateSampler = sampler;
		let previousFrameTime: number | null = null;
		function requirePerformanceSession(): PerformanceSession {
			if (!performanceSession)
				throw new Error("Client presentation is unavailable.");
			return performanceSession;
		}
		const performanceProbe = {
			readClientDiagnostics: readDiagnostics,
			start: () => requirePerformanceSession().start(),
			reset: () => requirePerformanceSession().reset(),
			stop: () => requirePerformanceSession().stop(),
			snapshot: async () => {
				const capture = requirePerformanceSession();
				await capture.refresh();
				return capture.snapshot();
			},
		};
		(window as ClientPerformanceWindow).__holtburgerPerformance =
			performanceProbe;
		const stopFrameLoop = startClientFrameLoop(
			(animationFrameTimeMs) => {
				if (cancelled) return;
				// Sample the monotonic clock once so camera, dynamic placements, and IPC receipt
				// timestamps share one time domain independently of compositor BeginFrame lag.
				const startedAtMs = performance.now();
				const elapsedSeconds =
					previousFrameTime === null
						? 0
						: Math.max(0, startedAtMs - previousFrameTime) / 1000;
				previousFrameTime = startedAtMs;
				if (usesGameplayPresentation)
					preciseJumpSession?.adjustHeldPower(
						inputArbiter?.precisePowerDirection ?? 0,
						elapsedSeconds,
					);
				const result = root.frame(startedAtMs);
				if (
					(result.kind === "gameplay" && result.frame.rendered) ||
					(result.kind === "pregame" && result.rendered)
				) {
					drainPendingScreenshots(
						canvas,
						result.kind === "gameplay" ? result.frame.renderedView : null,
					);
				} else if (result.kind === "failed") {
					rejectPendingScreenshots(result.message);
				}
				const workMs = performance.now() - startedAtMs;
				performanceSession?.recordFrame(workMs);
				sampler.recordFrame({
					animationFrameTimeMs,
					startedAtMs,
					workMs,
				});
				if (result.kind === "gameplay")
					reportPresentationStatus(result.frame.status);
				appLifecycle.acceptPresentation(result);
			},
			() => 0,
		);
		return () => {
			cancelled = true;
			stopFrameLoop();
			rejectPendingScreenshots("3D presentation unmounted.");
			performanceSession?.retire();
			unsubscribeContentFailures?.();
			appLifecycle.acceptScene({ kind: "stopped" }, false);
			const retirement = root.destroy();
			presentationRootRetirements.add(retirement);
			void retirement.then(
				() => presentationRootRetirements.delete(retirement),
				(error) => {
					presentationRootRetirements.delete(retirement);
					console.error(error);
				},
			);
			if (presentationRoot === root) presentationRoot = null;
			if (frameRateSampler === sampler) frameRateSampler = null;
			const performanceWindow = window as ClientPerformanceWindow;
			if (performanceWindow.__holtburgerPerformance === performanceProbe)
				delete performanceWindow.__holtburgerPerformance;
		};
	});

	/** Cold mode changes choose inputs without becoming resource-lifetime dependencies. */
	$effect(() => {
		void presentationRoot?.setMode(appState.admission.mode);
	});

	/** Owns one browser-to-host movement controller per active world-input lifetime. */
	$effect(() => {
		const currentSession = session;
		const shouldOwnInput = gameplayInputEnabled;
		if (currentSession === null || !shouldOwnInput) {
			inputController?.releaseOwnership();
			inputController = null;
			return;
		}

		let cancelled = false;
		const isActive = (): boolean => !cancelled && session === currentSession;
		const facing = new ClientFacingInputDispatch((deltaRadians, current) => {
			postureController?.forget();
			inputDispatch = inputDispatch
				.then(async () => {
					if (isActive() && current())
						await currentSession.replaceDrive({
							kind: "rotate-facing",
							deltaRadians,
						});
				})
				.catch((error: unknown) => {
					if (isActive()) appLifecycle.fail("command", formatError(error));
				});
			return inputDispatch;
		});
		facingInput = facing;
		const initialCharacterMotion = untrack(() => characterMotion);
		const controller = new CharacterInputController({
			// Jump remains gated until authority supplies capability; movement can start earlier.
			fullChargeDurationMs:
				initialCharacterMotion?.fullChargeDurationMs ?? 1000,
			now: () => performance.now(),
			onDrive: (drive, intent) =>
				replaceClientDrive(currentSession, drive, intent, isActive),
			onEdge: (edge) =>
				queueCharacterMotionEdge(currentSession, edge, isActive),
		});
		inputController = controller;
		const arbiter = new ClientInputArbiter({
			// Read accepted settings without making remaps own the controller lifetime.
			powerBindings: untrack(() => userSettings.input.preciseJump),
			ordinary: controller,
			onEnter: () => {
				selectionInput?.cancel();
				preciseJumpSession?.enter();
				preciseEscapeContext?.release();
				preciseEscapeContext = keyboard.bindEscapeContext(() => {
					preciseEscapeContext = null;
					selectionInput?.cancel();
					arbiter.cancelPrecise();
				});
				toastCenter.publish({
					message: "Precise jump enabled",
					tone: "status",
				});
			},
			onActivate: () => preciseJumpSession?.activate(),
			onCancel: () => {
				preciseEscapeContext?.release();
				preciseEscapeContext = null;
				preciseJumpSession?.cancel();
			},
			onAutoRunChanged: (enabled) => {
				if (enabled) stopCombat();
				toastCenter.publish({
					message: enabled ? "AutoRun ON" : "AutoRun OFF",
					tone: "status",
				});
			},
		});
		inputArbiter = arbiter;

		return () => {
			cancelled = true;
			facing.cancel();
			if (facingInput === facing) facingInput = null;
			activeJumpBeginSequence = null;
			preciseEscapeContext?.release();
			preciseEscapeContext = null;
			inputGate.cancel("reset");
			controller.releaseOwnership();
			if (inputArbiter === arbiter) inputArbiter = null;
			if (inputController === controller) inputController = null;
		};
	});

	onMount(() =>
		keyboard.bindGame({
			keydown: handleGameKeydown,
			keyup: handleGameKeyup,
			cancel: (reason) => {
				gameplayView?.cancelMouseInput();
				itemInteractions?.cancelTargeting();
				selectionInput?.cancel();
				characterInput.reset();
				if (reason === "release-held") inputArbiter?.releaseHeldActions();
				else inputArbiter?.reset();
			},
		}),
	);

	onMount(() => {
		let disposed = false;
		const unsubscribeVisualCacheFailure =
			startupVisualCacheTransport.listenFailures((message) =>
				toastCenter.publish({ message, tone: "warning" }),
			);
		const unsubscribeEquipmentCacheFailure =
			startupEquipmentCacheTransport.listenFailures((message) =>
				toastCenter.publish({ message, tone: "warning" }),
			);
		const unsubscribeToast = toastCenter.subscribe((next) => (toast = next));
		const transport = createElectronHostTransport();
		const assets = new HostPresentationAssets(transport);
		presentationAssets = assets;
		hostTransport = transport;
		void loadSoulEmotes(transport)
			.then((catalog) => {
				if (!disposed) chatComposer.setEmotes(catalog);
			})
			.catch((error: unknown) => {
				if (!disposed)
					appLifecycle.fail(
						"command",
						`Soul-emote catalog could not be loaded: ${formatError(error)}`,
					);
			});
		const owner = new ClientLifecycleSession(
			hostClientLifecycleTransport(transport),
		);
		session = owner;
		const equipmentCantrips = new ClientEquipmentAppraisals(
			owner,
			startupEquipmentCacheTransport,
			() => {
				if (!disposed && equipmentCantripsOwner === equipmentCantrips) {
					equipmentCantripRevision += 1;
				}
			},
		);
		equipmentCantripsOwner = equipmentCantrips;
		const emoteOwner = new ClientEmoteController(owner, keyboard, (error) =>
			toastCenter.publish({ message: formatError(error), tone: "warning" }),
		);
		emoteController = emoteOwner;
		const postureOwner = new ClientRestPostureController(
			owner,
			keyboard,
			reportCommandFailure,
			(posture) =>
				toastCenter.publish({
					message: REST_POSTURE_LABELS[posture],
					tone: "status",
				}),
		);
		postureController = postureOwner;
		chatComposer.reset();
		chatCharacterGuid = null;
		partyHudPresent = owner.partyHudPresent();
		chatComposer.inParty = owner.partySnapshot() !== null;
		const sessionInspection = new ClientInspection(owner, (message) =>
			toastCenter.publish({ message, tone: "warning" }),
		);
		inspectionOwner = sessionInspection;
		const readerOwner = new ClientBookReader(owner);
		bookReaderOwner = readerOwner;
		const unsubscribeReader = readerOwner.subscribe(
			(value) => (bookReader = value),
		);
		const unsubscribeInspection = sessionInspection.subscribe(
			(value) => (inspection = value),
		);
		const icons = browserUiIconRepository((requests) =>
			prepareUiIcons(transport, requests),
		);
		const nearbyOwner = new ClientNearby({
			session: owner,
			now: () => Date.now(),
			timing: CLIENT_NEARBY_TUNING,
			appendChat: appendChatLine,
			saveRules: (rules) =>
				characterSettingsOwner.change("entityAlerts", rules),
		});
		nearbyOwner.setSceneMembership(nearbySceneMembership);
		nearby = nearbyOwner;
		nearbyOwner.acceptSettings(characterSettingsOwner.state());
		const entityTagsOwner = new ClientEntityTags(owner);
		entityTags = entityTagsOwner;
		const unsubscribeEntityTags = entityTagsOwner.subscribe((tags) => {
			gameplayPresentation?.setEntityTags(tags);
		});
		const inventoryOwner = new ClientInventoryState(owner, icons, (message) =>
			toastCenter.publish({ message, tone: "warning" }),
		);
		inventory = inventoryOwner;
		const containerOwner = new ClientWorldContainerPanelState(
			owner,
			icons,
			(message) => toastCenter.publish({ message, tone: "warning" }),
		);
		worldContainer = containerOwner;
		const spellReferences = new SpellReferences(transport);
		const vendorOwner = new ClientVendorState(
			owner,
			icons,
			(message) => toastCenter.publish({ message, tone: "warning" }),
			(vendorGuid) =>
				sampleEntityDistanceMeters(owner.entities, owner.mirror, vendorGuid),
			() => spellReferences.components(),
			(closedOffers) => entitySelection?.clearIfSelected(closedOffers),
		);
		vendor = vendorOwner;
		const houseCrystalOwner = new ClientHouseCrystalState(
			owner,
			icons,
			(message) => toastCenter.publish({ message, tone: "warning" }),
			(crystal) =>
				sampleEntityDistanceMeters(owner.entities, owner.mirror, crystal),
			() => {
				vendorOwner.close();
				const read = owner.entities.read();
				if (
					read.kind === "current" &&
					read.level.worldContainer.kind === "open"
				)
					containerOwner.close(read.level.worldContainer.root);
			},
		);
		houseCrystal = houseCrystalOwner;
		const housingManagementOwner = new ClientHousingManagementState(
			owner,
			(message) => toastCenter.publish({ message, tone: "warning" }),
		);
		housingManagement = housingManagementOwner;
		const partyOwner = new ClientPartyState(
			owner,
			(message) => toastCenter.publish({ message, tone: "warning" }),
			(message) => toastCenter.publish({ message, tone: "status" }),
		);
		party = partyOwner;
		const barberOwner = new ClientBarberState(
			owner,
			async (preview) => {
				if (gameplayPresentation === null) {
					if (preview !== null)
						throw new Error("Gameplay presentation is unavailable.");
					return;
				}
				await gameplayPresentation.setBarberPreview(preview);
			},
			appendChatError,
		);
		barber = barberOwner;
		const summonOwner = new ClientSummonPresentation(
			owner,
			(message) => {
				appendChatLine({
					kind: "local-notice",
					tone: "combat",
					filterTag: "combat",
					message,
				});
				toastCenter.publish({ message, tone: "status" });
			},
			appendChatError,
		);
		const tradeOwner = new ClientTradeState(owner, icons, appendChatError);
		trade = tradeOwner;
		const spellState = new ClientSpellState(owner, spellReferences, icons);
		spells = spellState;
		const deathOwner = new ClientDeathCommands(owner, appendChatLine);
		deathCommands = deathOwner;
		const dialogOwner = new ClientDialogs(owner);
		const unbindDeathDialogs = dialogOwner.bindLocal(deathOwner);
		dialogs = dialogOwner;
		const unbindHousingDialogs = dialogOwner.bindLocal(housingManagementOwner);
		const unbindPartyDialogs = dialogOwner.bindLocal(partyOwner);
		const unbindContractDialogs = dialogOwner.bindLocal(owner.contracts);
		const unsubscribeDialogs = dialogOwner.subscribe(
			(value) => (dialogPresentation = value),
		);
		const unsubscribe = owner.subscribe(receive);
		const precise = new ClientPreciseJumpSession(owner, (error) => {
			appLifecycle.fail("command", formatError(error));
		});
		preciseJumpSession = precise;
		const selection = new ClientEntitySelection({
			lifecycle: owner,
			presentation: () => gameplayPresentation,
		});
		entitySelection = selection;
		// Focus/modal cancellation must retire pending picks even if input resumes before their reply.
		const detachSelectionGate = inputGate.attach(() => {
			selection.beginAcquisition("external");
		});
		const pointer = new ClientPointerSelectionController({
			selection,
			lifecycle: owner,
			presentation: () => gameplayPresentation,
			onSelectionSubmissionFailed: appendChatError,
		});
		pointerSelection = pointer;
		const cycle = new ClientCycleSelectionController({
			selection,
			sample: () =>
				gameplayPresentation?.withCycleSelectionFrame((frame) =>
					sampleTargetCandidates(owner, frame),
				) ?? null,
		});
		const input = new ClientSelectionInput({
			keyboard,
			input: clientInput,
			selection,
			cycle,
			holdDelayMs: CLIENT_TUNING.entitySelection.holdDelayMs,
		});
		selectionInput = input;
		const interactions = new ClientSelectedEntityTracking({
			selection,
			lifecycle: owner,
			onFailure: appendChatError,
		});
		selectedEntityTracking = interactions;
		const salvageOwner = new ClientSalvageState(
			owner,
			(message) => toastCenter.publish({ message, tone: "status" }),
			() => {
				itemInteractions?.cancelTargeting();
				gameplayView?.showInventory();
			},
		);
		salvage = salvageOwner;
		const unbindSalvage = dialogOwner.bindLocal(salvageOwner);
		const items = new ClientItemInteractions({
			beginSalvage: (tool) => salvageOwner.openTool(tool),
			beginTrade: (partner) => tradeOwner.open(partner),
			session: owner,
			selection,
			reportNotice: (message) =>
				toastCenter.publish({ message, tone: "status" }),
			reportFailure: (message) =>
				toastCenter.publish({ message, tone: "warning" }),
			beginAcquisition: () => {
				// A newer tool-targeting intent supersedes any pending viewport action.
				locks?.cancel();
				selection.beginAcquisition("external");
				inputArbiter?.cancelPrecise();
				keyboard.returnToGame();
			},
		});
		const locksOwner = new ClientLocksState(
			owner,
			keyboard,
			() => {
				items.cancel();
				inputArbiter?.cancelPrecise();
			},
			(message, tone) => toastCenter.publish({ message, tone }),
			() => ({
				enabled: userSettings.ui.useUnlockHelper,
				autoUseKeys: userSettings.lockInteractions.autoUseKeys,
			}),
			(message) => appendChatLine({ kind: "system", message }),
			selection,
		);
		locks = locksOwner;
		itemInteractions = items;
		const unbindItems = dialogOwner.bindLocal(items);
		unrestrictedUse = false;
		const unsubscribeSelection = selection.subscribe((guid) => {
			selectedEntityGuid = guid;
			refreshSelectedChatRecipient();
			gameplayPresentation?.setSelectedEntityGuid(guid);
			if (!suppressSelectionReport) {
				void owner.reportSelectedEntity(guid).catch(() => undefined);
			}
		});
		const unsubscribeHover = pointer.subscribeHovered((guid) => {
			hoveredEntityGuid = guid;
			gameplayPresentation?.setHoveredEntityGuid(guid);
		});
		const unsubscribePrecise = precise.subscribe((snapshot) => {
			if (preciseJumpActive !== snapshot.active)
				preciseJumpActive = snapshot.active;
			gameplayPresentation?.setPreciseJumpPresentation(snapshot);
			if (!snapshot.active) {
				preciseEscapeContext?.release();
				preciseEscapeContext = null;
				inputArbiter?.deactivate();
			}
		});
		void appLifecycle.start(() =>
			owner.start({ startAuthority: startElectronClient }),
		);

		let completion: Promise<void> | null = null;
		const retireComposition = (): Promise<void> => {
			if (completion !== null) return completion;
			disposed = true;
			unsubscribeVisualCacheFailure();
			unsubscribeEquipmentCacheFailure();
			presentationAssets = null;
			if (presentationRoot !== null) {
				const retirement = presentationRoot.destroy();
				presentationRootRetirements.add(retirement);
			}
			const retirement = new PresentationTeardownStack();
			retirement.add("presentation-assets", () => assets.destroy());
			retirement.add("presentation-roots", async () => {
				const results = await Promise.allSettled([
					...presentationRootRetirements,
				]);
				const failures = results.filter(
					(result): result is PromiseRejectedResult =>
						result.status === "rejected",
				);
				if (failures.length > 0)
					throw new AggregateError(
						failures.map((result) => result.reason),
						"Presentation root retirement failed.",
					);
			});
			retirement.add("object-previews", () => objectPreviewService.destroy());
			// Include synchronous controller cleanup in the same retained failure outcome.
			retirement.add("barber-editor", () => barberOwner.destroy());
			retirement.add("client-controllers", () => {
				// Preserve synchronous withdrawal and release order; one failure cannot skip another owner.
				try {
					completePresentationOperations(
						[
							() => postureOwner.destroy(),
							() => emoteOwner.destroy(),
							() => spellState.destroy(),
							() => equipmentCantrips.destroy(),
							() => retireCombatEscapeContext(),
							() => retireCinematicEscapeContext(),
							() => spellReferences.dispose(),
							() => retireCharacterSettings(),
							() => navigationWaypoint.acceptCharacter(null),
							() => nearbyOwner.destroy(),
							() => unsubscribeEntityTags(),
							() => entityTagsOwner.destroy(),
							() => unbindSalvage(),
							() => locksOwner.destroy(),
							() => salvageOwner.destroy(),
							() => inventoryOwner.destroy(),
							() => containerOwner.destroy(),
							() => tradeOwner.destroy(),
							() => vendorOwner.destroy(),
							() => partyOwner.destroy(),
							() => unbindPartyDialogs(),
							() => unbindContractDialogs(),
							() => housingManagementOwner.destroy(),
							() => houseCrystalOwner.destroy(),
							() => icons.dispose(),
							() => unbindHousingDialogs(),
							() => unbindItems(),
							() => items.destroy(),
							() => unbindDeathDialogs(),
							() => deathOwner.destroy(),
							() => summonOwner.destroy(),
							() => dialogOwner.destroy(),
							() => unsubscribeDialogs(),
							() => unsubscribeToast(),
							() => unsubscribeInspection(),
							() => unsubscribeReader(),
							() => readerOwner.destroy(),
							() => sessionInspection.destroy(),
							() => contractNotifications.reset(),
							() => toastCenter.destroy(),
							() => unsubscribePrecise(),
							() => unsubscribeSelection(),
							() => pointer.clearViewportHover(),
							() => unsubscribeHover(),
							() => interactions.destroy(),
							() => input.destroy(),
							() => cycle.destroy(),
							() => detachSelectionGate(),
							() => pointer.destroy(),
							() => selection.destroy(),
							() => precise.destroy(),
							() => unsubscribe(),
							() => owner.stop(),
							() => chatComposer.reset(),
						],
						"Client controller retirement failed.",
					);
				} finally {
					// Withdraw shell references even when a controller could not finish releasing its resources.
					if (postureController === postureOwner) postureController = null;
					if (emoteController === emoteOwner) emoteController = null;
					if (equipmentCantripsOwner === equipmentCantrips)
						equipmentCantripsOwner = null;
					spells = null;
					nearby = null;
					if (entityTags === entityTagsOwner) entityTags = null;
					locks = null;
					salvage = null;
					barber = null;
					trade = null;
					party = null;
					housingManagement = null;
					houseCrystal = null;
					vendor = null;
					worldContainer = null;
					inventory = null;
					itemInteractions = null;
					deathCommands = null;
					dialogs = null;
					if (bookReaderOwner === readerOwner) bookReaderOwner = null;
					bookReader = { kind: "idle" };
					if (inspectionOwner === sessionInspection) inspectionOwner = null;
					inspection = { kind: "idle" };
					if (selectedEntityTracking === interactions)
						selectedEntityTracking = null;
					if (selectionInput === input) selectionInput = null;
					if (pointerSelection === pointer) pointerSelection = null;
					if (entitySelection === selection) entitySelection = null;
					if (preciseJumpSession === precise) preciseJumpSession = null;
					enchantments = null;
					rejectPendingScreenshots("Client composition retired.");
					apiState = null;
					apiStatus = null;
					apiPausePending = false;
					apiAudioMuted = false;
					session = null;
					chatCharacterGuid = null;
					housing = emptyHousing();
					canTeleportFromMap = false;
					recallDestinations = [];
					hostTransport = null;
				}
			});
			completion = retirement.close();
			return completion;
		};
		retireClientComposition = retireComposition;
		return () => {
			void retireComposition().catch((error: unknown) => console.error(error));
		};
	});

	const gameplayShell: ClientGameplayShellSurface = {
		platform: startupPlatform,
		get canvasElement() {
			if (canvasElement === null) {
				throw new Error("Gameplay shell requires a mounted canvas element.");
			}
			return canvasElement;
		},
		get interactionRoot() {
			if (interactionRoot === null) {
				throw new Error("Gameplay shell requires a mounted interaction root.");
			}
			return interactionRoot;
		},
		get hudMode() {
			return hudMode;
		},
		get hudHidden() {
			return hudHidden;
		},
		onHudHiddenChange: setHudHidden,
		get cinematicCamera() {
			return cinematicCamera;
		},
		onCinematicCameraChange: setCinematicCamera,
		onCinematicCameraBlocked: remindCinematicCameraBlocked,
		get uiShowcase() {
			return uiShowcase;
		},
		onHudModeChange(mode) {
			hudMode = mode;
		},
		debugEnabled,
		get canReturnToMenu() {
			return appState.admission.canReturn;
		},
		get canDisconnect() {
			return appState.admission.canDisconnect;
		},
		onReturnToMainMenu() {
			void returnToMainMenu();
		},
		onDisconnect() {
			void disconnect();
		},
		readPerformanceSession,
		readDiagnostics,
		readFrameRates,
		get entityCollisionDisabled() {
			return entityCollisionDisabled;
		},
		onEntityCollisionDisabledChange: setEntityCollisionDisabled,
		get unrestrictedUse() {
			return unrestrictedUse;
		},
		onUnrestrictedUseChange(enabled) {
			unrestrictedUse = enabled;
		},
		get showRetailHiddenGeometry() {
			return frameSettings.showRetailHiddenGeometry;
		},
		onShowRetailHiddenGeometryChange: setShowRetailHiddenGeometry,
		get logopolisLaunchRevision() {
			return logopolisLaunchRevision;
		},
		get toast() {
			return toast;
		},
		get apiStatus() {
			return apiStatus;
		},
		get pluginsSnapshot() {
			return pluginsSnapshot;
		},
	};

	const gameplaySettings: ClientGameplaySettingsSurface = {
		get hudLayout() {
			return userSettings.hudLayout;
		},
		onHudPlacementChange: changeHudPlacement,
		onHudReset: resetHudLayout,
		get spellBarShape() {
			return userSettings.spellBarShape;
		},
		onSpellBarShapeChange(value) {
			changeUserSection("spellBarShape", value);
		},
		get minimapViewDiameters() {
			return userSettings.minimapViewDiameters;
		},
		onMinimapViewDiametersChange(value) {
			changeUserSection("minimapViewDiameters", value);
		},
		get audio() {
			return userSettings.audio;
		},
		onAudioChange: changeAudio,
		get graphics() {
			return userSettings.graphics;
		},
		onGraphicsChange: changeGraphics,
		get textureFilteringCapabilities() {
			return textureFilteringCapabilities;
		},
		theme,
		get ui() {
			return userSettings.ui;
		},
		onUiChange: changeUi,
		get nameplates() {
			return userSettings.nameplates;
		},
		onNameplatesChange: changeNameplates,
		get input() {
			return userSettings.input;
		},
		onInputChange: changeInput,
		get lockInteractions() {
			return userSettings.lockInteractions;
		},
		onLockInteractionsChange(settings) {
			changeUserSection("lockInteractions", settings);
		},
		get camera() {
			return userSettings.camera;
		},
		onCameraChange: changeCamera,
		get chatSuppression() {
			return userSettings.chatSuppression;
		},
		onChatSuppressionChange(settings) {
			changeUserSection("chatSuppression", settings);
		},
		get chatChannelFilters() {
			return userSettings.chatChannelFilters;
		},
		onChatChannelFiltersChange(value) {
			changeUserSection("chatChannelFilters", value);
		},
		get chatFilters() {
			return userSettings.chatFilters;
		},
		onChatFiltersChange(value) {
			changeUserSection("chatFilters", value);
		},
		get chatTimestamps() {
			return userSettings.chatTimestamps;
		},
		onChatTimestampsChange(value) {
			changeUserSection("chatTimestamps", value);
		},
		get clockFormat() {
			return userSettings.clockFormat;
		},
		onClockFormatChange(format) {
			changeUserSection("clockFormat", clientClockFormatSchema.parse(format));
		},
		get environmentOverrides() {
			return userSettings.environmentOverrides;
		},
		onEnvironmentOverridesChange: changeEnvironmentOverrides,
		get weatherPresets() {
			return weatherPresets;
		},
		get environmentIssue() {
			return environmentIssue;
		},
		readServerEnvironment() {
			return gameplayPresentation?.readServerEnvironment() ?? null;
		},
		get inspectionPreviewHeight() {
			return userSettings.inspection.previewHeight;
		},
		onInspectionPreviewHeightChange(previewHeight) {
			changeUserSection("inspection", { previewHeight });
		},
		get pluginSurfaces() {
			return userSettings.pluginSurfaces;
		},
		onPluginSurfacesChange(surfaces) {
			changeUserSection("pluginSurfaces", surfaces);
		},
		get hudOrder() {
			return userSettings.hudOrder;
		},
		onHudOrderChange(order) {
			changeUserSection("hudOrder", order);
		},
	};

	const gameplayCharacter: ClientGameplayCharacterSurface = {
		get characterGuid() {
			return characterSettings.kind === "absent"
				? null
				: characterSettings.characterGuid;
		},
		get playerName() {
			return playerName;
		},
		get worldName() {
			return worldName;
		},
		get accountName() {
			return accountName;
		},
		readConnection() {
			return session?.connectionSample() ?? null;
		},
		get liveApi() {
			if (apiState === null || !apiState.active) return null;
			return {
				state: apiState,
				pausePending: apiPausePending,
				audioMuted: apiAudioMuted,
				onTogglePaused: () => {
					void toggleAutomationPaused();
				},
				onToggleAudioMuted: () => {
					apiAudioMuted = !apiAudioMuted;
				},
				onClearOverlays: () => {
					gameplayPresentation?.clearApiWorldMarkers(null, performance.now());
					void session?.reportHudMarkersCleared().catch(() => undefined);
				},
			};
		},
		get vitals() {
			return vitals;
		},
		get vitalWarningsEnabled() {
			return lifecycle.kind === "in-world";
		},
		get characterSheet() {
			return session?.characterSheet ?? null;
		},
		statArtwork,
		get enchantments() {
			return enchantments;
		},
		get appearanceOptions() {
			return appearanceOptions;
		},
		onAppearanceOptionChange: setAppearanceOption,
		get gameplayPreferences() {
			return gameplayPreferences;
		},
		get gameplayEnabled() {
			return lifecycle.kind === "in-world";
		},
		onGameplayOptionChange: setGameplayOption,
		get jumpChargeActive() {
			return activeJumpBeginSequence !== null;
		},
		readJumpExtent() {
			return preciseJumpActive
				? (preciseJumpSession?.power() ??
						CLIENT_TUNING.preciseJump.initialPower)
				: (inputController?.chargeExtent() ?? 0);
		},
		get jumpPowerKeys() {
			return jumpPowerKeys;
		},
		get preciseJumpActive() {
			return preciseJumpActive;
		},
		onPreciseJumpAim: aimPreciseJump,
		onPreciseJumpPowerAdjust(steps) {
			preciseJumpSession?.adjustPower(steps);
		},
		onPreciseJumpPowerSet(power) {
			preciseJumpSession?.setPower(power);
		},
		onPreciseJumpActivate: activatePreciseJump,
	};

	const gameplayInventory: ClientGameplayInventorySurface = {
		get inventory() {
			return inventory;
		},
		get itemSession() {
			return session;
		},
		get itemInteractions() {
			return itemInteractions;
		},
		get actionBars() {
			return characterSettings.kind === "ready"
				? characterSettings.settings.actionBars
				: null;
		},
		onActionBarsChange(bars) {
			if (characterSettings.kind === "ready")
				changeCharacterSettings("actionBars", bars);
		},
		get worldContainer() {
			return worldContainer;
		},
		get vendor() {
			return vendor;
		},
		get houseCrystal() {
			return houseCrystal;
		},
		get salvage() {
			return salvage;
		},
		get locks() {
			return locks;
		},
		get barber() {
			return barber;
		},
		get trade() {
			return trade;
		},
		onSelectContentsItem(guid, mode) {
			entitySelection?.selectContentsItem(guid, mode);
		},
		onPickInventoryTarget(x, y, destination) {
			if (pointerSelection === null)
				destination.commit({
					kind: "unavailable",
					reason: "World picking is unavailable.",
				});
			else pointerSelection.acquireTarget(x, y, destination);
		},
		onInventoryNotice(message) {
			toastCenter.publish({ message, tone: "status" });
		},
	};

	const gameplayCombatMagic: ClientGameplayCombatMagicSurface = {
		get combatMode() {
			return combatMode;
		},
		get combatStatus() {
			return combatStatus;
		},
		get combatControls() {
			return combatControls;
		},
		get combatProfileSelectionRevision() {
			return combatProfileSelectionRevision;
		},
		onCombatProfileSelect: selectCombatProfile,
		onStopCombat: stopCombat,
		get combatEnabled() {
			return lifecycle.kind === "in-world";
		},
		onToggleCombat() {
			void toggleCombatMode();
		},
		get spells() {
			return spells;
		},
		get spellBar() {
			return spellBar;
		},
		onSpellBarChange: changeSpellBar,
		onSwapSpellTabs: swapSpellBarTabs,
		get spellBarEnabled() {
			return spellBarEnabled;
		},
		onSelectSpellTab: selectSpellTab,
		onActivateSpellCell: activateSpellCell,
		onActivateCasterSpell: activateCasterSpell,
		onCastSpell(spellId) {
			void castSpell(spellId);
		},
		get spellCastTarget() {
			return spellCastTarget;
		},
		readCombatTargetFrame,
		readLockFeedbackFrames,
		hasActiveLockFeedback,
		get lockFeedbackWakeRevision() {
			return lockFeedbackWakeRevision;
		},
	};

	const gameplayWorld: ClientGameplayWorldSurface = {
		get cameraController() {
			return lifecycle.kind === "in-world" ? cameraController : null;
		},
		mouseMovement,
		readMinimapFrame,
		onCoordinatesCopied() {
			toastCenter.publish({
				message: "Coordinates copied to clipboard.",
				tone: "status",
			});
		},
		onSetWaypoint(target) {
			navigationWaypoint.set(target, notifyWaypoint);
		},
		onClearWaypoint() {
			navigationWaypoint.clear();
		},
		get nearby() {
			return nearby;
		},
		get selectedEntityGuid() {
			return selectedEntityGuid;
		},
		get hoveredEntityGuid() {
			return hoveredEntityGuid;
		},
		readSelectedEntity,
		readSelectedEntityDisplay,
		readTargetIndicatorFrame,
		onViewportSelect(clientX, clientY, interact) {
			if (!interact) viewportTargetSequenceConsumed = false;
			else if (viewportTargetSequenceConsumed) return;
			const state = itemInteractions?.snapshot();
			if (state?.kind === "acquiring") {
				viewportTargetSequenceConsumed = true;
				const current = itemInteractions;
				pointerSelection?.acquireTarget(clientX, clientY, {
					isCurrent: () => {
						const latest = current?.snapshot();
						return (
							latest?.kind === "acquiring" &&
							latest.generation === state.generation
						);
					},
					commit: (result) => {
						if (result.kind === "unavailable")
							toastCenter.publish({ message: result.reason, tone: "status" });
						else
							current?.target(
								result.kind === "entity" ? result.guid : null,
								state.generation,
							);
					},
				});
			} else if (interact) {
				pointerSelection?.acquireViewportPoint(clientX, clientY, (guid) =>
					itemInteractions?.interactIfPossible(guid, unrestrictedUse),
				);
			} else pointerSelection?.acquireViewportPoint(clientX, clientY);
		},
		onViewportExamine(clientX, clientY) {
			const pointer = pointerSelection;
			if (pointer === null) return;
			pointer.acquireTarget(clientX, clientY, {
				isCurrent: () => pointerSelection === pointer,
				commit: (result) => {
					if (result.kind === "entity")
						void inspectionOwner?.examine(result.guid);
					else if (result.kind === "unavailable")
						toastCenter.publish({ message: result.reason, tone: "warning" });
				},
			});
		},
		onViewportHover(clientX, clientY) {
			pointerSelection?.acquireViewportHover(clientX, clientY);
		},
		onViewportHoverClear() {
			pointerSelection?.clearViewportHover();
		},
		onMaintainEntitySelection() {
			entitySelection?.maintainSelection();
		},
		onSelectEntity(guid) {
			entitySelection?.select(guid);
		},
		onSelectKnownEntity(guid) {
			return entitySelection?.selectKnownEntity(guid) === true;
		},
		onInteractEntity() {
			itemInteractions?.interactSelected(unrestrictedUse);
		},
		readCanTagEntity() {
			return (
				entityTags !== null &&
				isSelectedWorldEntityTaggable(readSelectedEntity())
			);
		},
		readIsEntityTagged(guid) {
			return entityTags?.has(guid) === true;
		},
		onTagSelectedEntity() {
			const currentSession = session;
			const currentTags = entityTags;
			if (currentSession === null || currentTags === null) return;
			void tagSelectedEntity(
				createTagExecutionContext(currentSession, currentTags),
			).catch((error) => {
				toastCenter.publish({ message: formatError(error), tone: "warning" });
			});
		},
		onUntagSelectedEntity() {
			const currentSession = session;
			const currentTags = entityTags;
			if (currentSession === null || currentTags === null) return;
			void untagSelectedEntity(
				createTagExecutionContext(currentSession, currentTags),
			).catch((error) => {
				toastCenter.publish({ message: formatError(error), tone: "warning" });
			});
		},
		get inspection() {
			return inspection;
		},
		get inspectionItemSelection() {
			return entitySelection;
		},
		objectPreviewService,
		onExamineEntity: examineSelectedEntity,
		onExamineItem: examineItem,
		onExamineSpell(spellId) {
			inspectionOwner?.examineSpell(spellId);
		},
		onCloseInspection() {
			inspectionOwner?.close();
		},
		get bookReader() {
			return bookReader;
		},
		onCloseBook() {
			bookReaderOwner?.close();
		},
		onRetryBook() {
			bookReaderOwner?.retry();
		},
		get worldMapSource() {
			return worldMapSource;
		},
		get housing() {
			return housing;
		},
		get housingManagement() {
			return housingManagement;
		},
		async onRefreshHousing() {
			if (session === null) return;
			try {
				await session.refreshHousing();
			} catch (error) {
				toastCenter.publish({ message: formatError(error), tone: "warning" });
			}
		},
		async onSearchHousing(houseType) {
			if (session === null) return;
			try {
				await session.searchHousing(houseType);
			} catch (error) {
				toastCenter.publish({ message: formatError(error), tone: "warning" });
			}
		},
		get canTeleportFromMap() {
			return canTeleportFromMap;
		},
		get recallDestinations() {
			return recallDestinations;
		},
		onRecall: recall,
		onTeleportToMapPosition: teleportToMapPosition,
	};

	const gameplaySocial: ClientGameplaySocialSurface = {
		get chatMessages() {
			return chatMessages;
		},
		chatComposer,
		get sentChatHistory() {
			return sentChatHistory;
		},
		onSendChat: sendChat,
		onRunChatMacro: runChatMacro,
		onSendChatError: appendChatError,
		onChatNotice(message) {
			toastCenter.publish({ message, tone: "warning" });
		},
		get emotesEnabled() {
			return gameplayInputEnabled;
		},
		get party() {
			return party;
		},
		get partyHudPresent() {
			return partyHudPresent;
		},
		readPartyHudDisplay() {
			return session === null
				? null
				: presentPartyHud(session.partySnapshot(), session.state().playerGuid);
		},
		onPartyHudDemand(enabled) {
			session?.setPartyUpdateDemand("hud", enabled);
		},
		onSelectPartyMember(guid) {
			entitySelection?.selectKnownEntity(guid);
		},
		get friends() {
			return session?.friends ?? null;
		},
		get contracts() {
			return session?.contracts ?? null;
		},
		get squelch() {
			return session?.squelch ?? null;
		},
		get allegiance() {
			return session?.allegiance ?? null;
		},
		readCanSetCorpsePermission() {
			return session?.state().lifecycle?.kind === "in-world";
		},
		onCorpsePermission(name, granted) {
			const current = session;
			if (current === null || current.state().lifecycle?.kind !== "in-world")
				return;
			void current.setCorpsePermission(name, granted).catch((error: unknown) =>
				toastCenter.publish({
					message: formatError(error),
					tone: "warning",
				}),
			);
		},
		onSocialNotice(message) {
			toastCenter.publish({ message, tone: "warning" });
		},
	};
</script>

<div
	bind:this={interactionRoot}
	class="client-appearance-scope ui-theme"
	use:observeCombatAppearance
	use:observeSummonLeashAppearance
	use:observeSelectionTheme
	use:observeAlertTheme
	style:--ui-text-scale={userSettings.ui.textScale}
	style:--ui-scale={userSettings.ui.uiScale}
	style:--ui-hud-window-opacity={userSettings.ui.hudWindowOpacity}
	style:--ui-hud-overlay-opacity={userSettings.ui.hudOverlayOpacity}
	style:--ui-font-body={fontCss(userSettings.ui.fonts.body)}
	style:--ui-font-heading={fontCss(userSettings.ui.fonts.heading)}
	style:--ui-font-mono={fontCss(userSettings.ui.fonts.mono)}
>
	{#if interactionRoot !== null}<UiTooltipHost root={interactionRoot} />{/if}
	<div class="client-overlay-ui" use:applyUiScale={userSettings.ui.uiScale}>
		<DisplayConfirmation />
		<!-- A mounted dialog receives a non-null item until teardown, including nested snippets. -->
		{#each dialogPresentation === null ? [] : [dialogPresentation] as presentation}
			<ClientMessageDialog
				{presentation}
				onDismiss={(id) => dialogs?.dismissPopup(id)}
				onRespond={(id, accepted, suppress) => {
					void dialogs?.respond(id, accepted, suppress);
				}}
			/>
		{/each}
	</div>
	<canvas
		bind:this={canvasElement}
		class="client-canvas"
		class:gameplay={usesGameplayPresentation}
		aria-label={usesGameplayPresentation ? "Game world" : "Pre-game backdrop"}
		tabindex="-1"
		data-game-viewport={usesGameplayPresentation ? true : undefined}
		style:visibility={appState.admission.canvasVisible ? "visible" : "hidden"}
	></canvas>
	{#if pregameSelection !== null}
		<div class="pregame-notices" use:applyUiScale={userSettings.ui.uiScale}>
			<HudToastOverlay {toast} persistentMessage={null} />
		</div>
	{/if}

	{#if page.kind === "gameplay" && canvasElement !== null && interactionRoot !== null}
		<ClientGameplayView
			bind:this={gameplayView}
			shell={gameplayShell}
			settings={gameplaySettings}
			character={gameplayCharacter}
			inventory={gameplayInventory}
			combatMagic={gameplayCombatMagic}
			world={gameplayWorld}
			social={gameplaySocial}
		/>
	{:else}
		<div class="client-pregame-ui" use:applyUiScale={userSettings.ui.uiScale}>
			{#if pregameSelection !== null}
				{#each [pregameSelection] as selection}
					<ClientCharacterSelect
						state={selection}
						entryPending={appState.operation === "enter"}
						management={characterManagement}
						creation={creationServices}
						characterActions={{
							delete: async (guid) => {
								if (session === null)
									throw new Error("Character session is unavailable.");
								await session.deleteCharacter(guid);
							},
							restore: async (guid) => {
								if (session === null)
									throw new Error("Character session is unavailable.");
								await session.restoreCharacter(guid);
							},
						}}
						scene={pregameScene}
						visualCache={startupVisualCacheTransport}
						onChoose={chooseCharacter}
						onEnter={enterWorld}
						onDisconnect={disconnect}
					>
						{#snippet musicControls()}
							<ClientMusicControls
								audio={userSettings.audio}
								onAudioChange={changeAudio}
							/>
						{/snippet}
						{#snippet settings()}
							<ClientPregameSettings
								{theme}
								graphics={userSettings.graphics}
								audio={userSettings.audio}
								ui={userSettings.ui}
								{textureFilteringCapabilities}
								onGraphicsChange={changeGraphics}
								onAudioChange={changeAudio}
								onUiChange={changeUi}
							/>
						{/snippet}
					</ClientCharacterSelect>
				{/each}
			{:else if page.kind === "loading"}
				<ClientLoadingPage state={page.content} {contentLocation} {toast}>
					{#snippet footer()}
						{#if page.content.kind !== "ended"}
							<button
								class="pregame-action pregame-quiet ui-button"
								type="button"
								disabled={session === null || !appState.admission.canDisconnect}
								onclick={() => void disconnect()}
							>
								<span class="pregame-icon" aria-hidden="true"
									><DisconnectIcon /></span
								>
								Disconnect</button
							>
						{/if}
					{/snippet}
					{#snippet actions()}
						{#if page.content.kind === "ended" || page.content.kind === "failed"}
							{#if window.holtburgerLauncher?.enabled !== false}
								<button
									class="pregame-primary pregame-action ui-button"
									type="button"
									onclick={() => void returnToLauncher().catch(console.error)}
									>Back to launcher</button
								>
							{/if}
							<button
								class="pregame-primary pregame-action ui-button"
								type="button"
								onclick={() =>
									void requestElectronClientClose().catch(console.error)}
								><span class="pregame-icon" aria-hidden="true"
									><PowerIcon /></span
								><span>Quit application</span></button
							>
						{/if}
						{#if page.content.kind === "failed" && page.content.retry !== null}
							<button
								class="pregame-action ui-button"
								type="button"
								onclick={page.content.retry}
							>
								<span class="pregame-icon" aria-hidden="true"
									><RetryIcon /></span
								>
								Try again</button
							>
						{/if}
					{/snippet}
				</ClientLoadingPage>
			{/if}
		</div>
	{/if}
</div>

<style>
	@layer components {
		.client-overlay-ui,
		.client-pregame-ui {
			position: fixed;
			inset: 0;
			pointer-events: none;
		}
		.client-overlay-ui > :global(*),
		.client-pregame-ui > :global(*) {
			pointer-events: auto;
		}
		.client-appearance-scope {
			display: contents;
		}
		.pregame-notices {
			position: fixed;
			inset: 24px 24px auto auto;
			z-index: 2;
			width: min(420px, calc(var(--ui-viewport-width) - 48px));
			pointer-events: none;
		}
	}
</style>
