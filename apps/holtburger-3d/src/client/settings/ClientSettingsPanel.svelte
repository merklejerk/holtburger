<script lang="ts">
	import { type InputPlatform } from "../../lib/input/input-platform";

	import type {
		ClientCameraSettings,
		ClientChatSuppressionSettings,
		ClientLockInteractionSettings,
	} from "./settings-contract";
	import ClientGameplaySettingsControls from "./ClientGameplaySettingsControls.svelte";
	import type {
		ClientGameplayOption,
		ClientGameplayPreferences,
	} from "../session/host-contract";
	import UiRange from "../../app/ui/UiRange.svelte";
	import type { UiThemeSettings } from "../../app/theme/ui-theme-selection";
	import {
		readClientBinding,
		replaceClientBinding,
	} from "../../lib/input/client-keyboard-bindings";

	import GraphicsSettingsControls from "../../app/settings/GraphicsSettingsControls.svelte";
	import AudioSettingsControls from "../../app/settings/AudioSettingsControls.svelte";
	import AppearanceSettingsControls from "../../app/settings/AppearanceSettingsControls.svelte";
	import "../../app/settings/settings-controls.css";
	import UiTabs from "../../app/ui/UiTabs.svelte";
	import UiTabPanel from "../../app/ui/UiTabPanel.svelte";
	import ClientEnvironmentSettings from "./ClientEnvironmentSettings.svelte";
	import type {
		ClientClockFormat,
		ClientEnvironmentOverrides,
	} from "./environment-settings";
	import type { ClientWeatherPreset } from "./environment";
	import { onMount } from "svelte";
	import ClientBindingDialog from "../../app/settings/BindingDialog.svelte";
	import BindingRow from "../../app/settings/BindingRow.svelte";
	import {
		CLIENT_BINDING_GROUPS,
		captureClientBinding,
		clientBindingsOverlap,
		conflictingClientBindings,
		replaceConflictingClientBindings,
		type ClientBindingRow,
	} from "./binding-catalog";
	import {
		createClientInputDefaults,
		createClientKeyboardDefaults,
	} from "./input-settings";
	import { type TextureFilteringCapabilities } from "../../lib/game/renderer/webgl2/texture-filtering-policy";
	import type {
		ClientAudioSettings,
		ClientGraphicsSettings,
		ClientNameplateSettings,
		ClientUiSettings,
	} from "./settings-contract";
	import {
		CLIENT_CAMERA_DEFAULTS,
		CLIENT_HUD_OVERLAY_OPACITY,
		CLIENT_IDLE_CAMERA_ORBIT_DELAY_SECONDS,
		CLIENT_VITAL_WARNING_PERCENT,
		CLIENT_VITAL_WARNING_KINDS,
	} from "./settings-defaults";
	import { useAppInputPolicy } from "../../lib/input/app-input-policy-context";
	import type {
		ClientInputConfiguration,
		InputKeyEvent,
		KeyBinding,
	} from "../../lib/input/input-contract";
	import {
		formatInputPill,
		modifierName,
	} from "../../lib/input/input-presentation";

	export type SettingsTab = "graphics" | "audio" | "ui" | "input" | "gameplay";
	interface Props {
		/** Local chat admission preferences, independent of server character options. */
		readonly chatSuppression: ClientChatSuppressionSettings;
		/** Local persisted policy for key automation and chooser presentation. */
		readonly lockInteractions: ClientLockInteractionSettings;
		/** Persist local lock policy through the settings owner. */
		readonly onLockInteractionsChange: (
			settings: ClientLockInteractionSettings,
		) => void;
		readonly onChatSuppressionChange: (
			settings: ClientChatSuppressionSettings,
		) => void;
		/** Local gameplay camera preferences. */
		readonly camera: ClientCameraSettings;
		readonly onCameraChange: (settings: ClientCameraSettings) => void;
		/** Server-saved gameplay choices and current character admission. */
		readonly gameplayPreferences: ClientGameplayPreferences | null;
		readonly gameplayEnabled: boolean;
		readonly onGameplayOptionChange: (
			option: ClientGameplayOption,
			enabled: boolean,
		) => Promise<void>;
		/** User-scoped audio mix and mute preferences. */
		readonly audio: ClientAudioSettings;
		readonly onAudioChange: (audio: ClientAudioSettings) => void;
		readonly graphics: ClientGraphicsSettings;
		/** Shared selection owner and settings commit used by both appearance surfaces. */
		readonly theme: UiThemeSettings;
		readonly ui: ClientUiSettings;
		/** User-owned environment presentation choices and cold content catalog. */
		readonly clockFormat: ClientClockFormat;
		readonly environmentOverrides: ClientEnvironmentOverrides;
		readonly weatherPresets: readonly ClientWeatherPreset[];
		readonly environmentIssue: string | null;
		readonly onClockFormatChange: (format: ClientClockFormat) => void;
		readonly onEnvironmentOverridesChange: (
			overrides: ClientEnvironmentOverrides,
		) => void;
		readonly input: ClientInputConfiguration;
		readonly displayPlatform: InputPlatform;
		readonly textureFilteringCapabilities: TextureFilteringCapabilities | null;
		readonly nameplates: ClientNameplateSettings;
		readonly selectedTab: SettingsTab;
		readonly onSelectTab: (tab: SettingsTab) => void;
		readonly onGraphicsChange: (graphics: ClientGraphicsSettings) => void;
		readonly onNameplatesChange: (nameplates: ClientNameplateSettings) => void;
		readonly onUiChange: (ui: ClientUiSettings) => void;
		readonly onInputChange: (input: ClientInputConfiguration) => void;
		readonly canResetHudPlacements: boolean;
		readonly onResetHudPlacements: () => void;
	}
	let {
		lockInteractions,
		onLockInteractionsChange,
		camera,
		onCameraChange,
		chatSuppression,
		onChatSuppressionChange,
		gameplayPreferences,
		gameplayEnabled,
		onGameplayOptionChange,
		audio,
		onAudioChange,
		graphics,
		theme,
		ui,
		clockFormat,
		environmentOverrides,
		weatherPresets,
		environmentIssue,
		onClockFormatChange,
		onEnvironmentOverridesChange,
		input,
		displayPlatform,
		textureFilteringCapabilities,
		nameplates,
		selectedTab,
		onSelectTab,
		onGraphicsChange,
		onNameplatesChange,
		onUiChange,
		onInputChange,
		canResetHudPlacements,
		onResetHudPlacements,
	}: Props = $props();
	const { keyboard } = useAppInputPolicy();
	type Capture = {
		readonly kind: "capture";
		readonly row: ClientBindingRow;
		readonly source: HTMLButtonElement;
		/** Modifier-only capture completes on release using its press-time event. */
		readonly modifier: {
			readonly binding: KeyBinding;
			readonly witness: InputKeyEvent;
		} | null;
	};
	type Conflict = {
		readonly kind: "conflict";
		readonly row: ClientBindingRow;
		readonly source: HTMLButtonElement;
		readonly bindings: readonly KeyBinding[];
		readonly rows: readonly ClientBindingRow[];
		/** The captured event proves mixed key/code overlap during replacement. */
		readonly witness: InputKeyEvent | null;
	};
	let bindingDialog = $state<Capture | Conflict | null>(null);
	onMount(() => {
		const cancel = () => (bindingDialog = null);
		window.addEventListener("blur", cancel);
		return () => window.removeEventListener("blur", cancel);
	});
	function closeBindingDialog(): void {
		const source = bindingDialog?.source;
		bindingDialog = null;
		requestAnimationFrame(() => {
			if (source?.isConnected) source.focus({ preventScroll: true });
		});
	}
	function captureWitness(event: KeyboardEvent): InputKeyEvent {
		return {
			key: event.key,
			code: event.code,
			shiftKey: event.shiftKey,
			ctrlKey: event.ctrlKey,
			altKey: event.altKey,
			metaKey: event.metaKey,
		};
	}
	function proposeBindings(
		row: ClientBindingRow,
		bindings: readonly KeyBinding[],
		witness: InputKeyEvent | null,
		source: HTMLButtonElement,
	): void {
		const proposal = replaceClientBinding(input, row.reference, bindings);
		const rows = [
			...new Set(
				bindings.flatMap((binding) =>
					conflictingClientBindings(proposal, row, binding, witness),
				),
			),
		];
		if (rows.length > 0) {
			bindingDialog = {
				kind: "conflict",
				row,
				source,
				bindings,
				rows,
				witness,
			};
			return;
		}
		onInputChange({ ...input, ...proposal });
		if (bindingDialog !== null) closeBindingDialog();
	}
	function addBinding(
		row: ClientBindingRow,
		binding: KeyBinding,
		witness: InputKeyEvent,
	): void {
		if (bindingDialog?.kind !== "capture") return;
		if (
			readClientBinding(input, row.reference).some((existing) =>
				clientBindingsOverlap(existing, binding, witness),
			)
		) {
			closeBindingDialog();
			return;
		}
		proposeBindings(
			row,
			[...readClientBinding(input, row.reference), binding],
			witness,
			bindingDialog.source,
		);
	}
	function handleDialogKeydown(event: KeyboardEvent): void {
		if (bindingDialog === null) return;
		if (bindingDialog.kind === "conflict") {
			if (event.key === "Escape") {
				event.preventDefault();
				closeBindingDialog();
			}
			return;
		}
		event.preventDefault();
		if (event.repeat) return;
		if (event.key === "Escape") {
			closeBindingDialog();
			return;
		}
		const witness = captureWitness(event);
		const binding = captureClientBinding(witness);
		if (["Shift", "Control", "Alt", "Meta"].includes(event.key)) {
			bindingDialog = {
				...bindingDialog,
				modifier: { binding, witness },
			};
			return;
		}
		addBinding(bindingDialog.row, binding, witness);
	}
	function handleDialogKeyup(event: KeyboardEvent): void {
		if (bindingDialog?.kind !== "capture") return;
		event.preventDefault();
		if (bindingDialog.modifier?.binding.key !== event.key) return;
		addBinding(
			bindingDialog.row,
			bindingDialog.modifier.binding,
			bindingDialog.modifier.witness,
		);
	}
	function startCapture(
		row: ClientBindingRow,
		button: HTMLButtonElement,
	): void {
		bindingDialog = { kind: "capture", row, source: button, modifier: null };
	}
	function clearBinding(
		row: ClientBindingRow,
		index: number,
		source: HTMLButtonElement,
	): void {
		proposeBindings(
			row,
			readClientBinding(input, row.reference).filter(
				(_, position) => position !== index,
			),
			null,
			source,
		);
	}
	function restoreBinding(
		row: ClientBindingRow,
		source: HTMLButtonElement,
	): void {
		proposeBindings(
			row,
			readClientBinding(
				createClientKeyboardDefaults(displayPlatform),
				row.reference,
			),
			null,
			source,
		);
	}
	function conflictingBindingPills(candidate: Conflict): string[] {
		return candidate.bindings
			.filter((binding) =>
				candidate.rows.some((row) =>
					readClientBinding(input, row.reference).some((other) =>
						clientBindingsOverlap(binding, other, candidate.witness),
					),
				),
			)
			.map((binding) => formatInputPill(binding, displayPlatform));
	}
	function replaceDialogConflict(): void {
		if (bindingDialog?.kind !== "conflict") return;
		onInputChange({
			...input,
			...replaceConflictingClientBindings(
				input,
				bindingDialog.row,
				bindingDialog.bindings,
				bindingDialog.rows,
				bindingDialog.witness,
			),
		});
		closeBindingDialog();
	}
	const tabs = (
		[
			{ value: "graphics", label: "Graphics" },
			{ value: "audio", label: "Audio" },
			{ value: "ui", label: "UI" },
			{ value: "input", label: "Input" },
			{ value: "gameplay", label: "Gameplay" },
		] as const
	).map((tab) => ({
		...tab,
		id: `settings-tab-${tab.value}`,
		panelId: `settings-section-${tab.value}`,
	}));
</script>

<section class="settings-panel ui-body" aria-label="Client settings">
	<div
		class="ui-tabbed-panel"
		inert={bindingDialog !== null}
		use:keyboard.scope={{
			nativeControls: true,
			keydown: () => {},
		}}
	>
		<UiTabs
			label="Settings sections"
			{tabs}
			selected={selectedTab}
			onSelect={onSelectTab}
		/>
		<UiTabPanel
			id="settings-section-gameplay"
			labelledBy="settings-tab-gameplay"
			active={selectedTab === "gameplay"}
		>
			<div class="settings-section">
				<details class="ui-disclosure ui-disclosure-section" open>
					<summary>Chat</summary>
					<div class="settings-section ui-disclosure-body">
						<label class="ui-checkbox">
							<input
								type="checkbox"
								checked={chatSuppression.hideSelfEvasionsAndResists}
								onchange={(event) =>
									onChatSuppressionChange({
										...chatSuppression,
										hideSelfEvasionsAndResists: event.currentTarget.checked,
									})}
							/>
							Hide self evasions/resists
						</label>
						<label class="ui-checkbox">
							<input
								type="checkbox"
								checked={chatSuppression.hideSpellIncantations}
								onchange={(event) =>
									onChatSuppressionChange({
										...chatSuppression,
										hideSpellIncantations: event.currentTarget.checked,
									})}
							/>
							Hide spell incantations
						</label>
					</div>
				</details>
				<details class="ui-disclosure ui-disclosure-section" open>
					<summary>Locks</summary>
					<div class="settings-section ui-disclosure-body">
						<label class="ui-checkbox">
							<input
								type="checkbox"
								checked={lockInteractions.autoUseKeys}
								onchange={(event) =>
									onLockInteractionsChange({
										autoUseKeys: event.currentTarget.checked,
									})}
							/>
							Automatically try inventory keys
						</label>
					</div>
				</details>
				<ClientGameplaySettingsControls
					preferences={gameplayPreferences}
					enabled={gameplayEnabled}
					onChange={onGameplayOptionChange}
				/>
			</div>
		</UiTabPanel>
		<UiTabPanel
			id="settings-section-graphics"
			labelledBy="settings-tab-graphics"
			active={selectedTab === "graphics"}
		>
			<div class="settings-section">
				<GraphicsSettingsControls
					{graphics}
					{textureFilteringCapabilities}
					{onGraphicsChange}
				/>
			</div>
		</UiTabPanel>
		<UiTabPanel
			id="settings-section-audio"
			labelledBy="settings-tab-audio"
			active={selectedTab === "audio"}
		>
			<div class="settings-section">
				<AudioSettingsControls {audio} {onAudioChange} />
			</div>
		</UiTabPanel>
		<UiTabPanel
			id="settings-section-ui"
			labelledBy="settings-tab-ui"
			active={selectedTab === "ui"}
		>
			<div class="settings-section">
				<details class="ui-disclosure ui-disclosure-section" open>
					<summary>Display</summary>
					<div class="settings-section ui-disclosure-body">
						<label
							>Nameplate mode
							<select
								value={nameplates.mode}
								onchange={(event) =>
									onNameplatesChange({
										mode: event.currentTarget
											.value as ClientNameplateSettings["mode"],
									})}
							>
								<option value="minimal">Minimal</option>
								<option value="smart">Smart</option>
								<option value="always">Always</option>
							</select>
						</label>
						<label class="ui-checkbox"
							><input
								type="checkbox"
								checked={ui.showHelpLabels}
								onchange={(event) =>
									onUiChange({
										...ui,
										showHelpLabels: event.currentTarget.checked,
									})}
							/> Show help labels</label
						>
						<label class="ui-checkbox"
							><input
								type="checkbox"
								checked={ui.useUnlockHelper}
								onchange={(event) =>
									onUiChange({
										...ui,
										useUnlockHelper: event.currentTarget.checked,
									})}
							/> Use unlock helper</label
						>
						<label class="ui-checkbox"
							><input
								type="checkbox"
								checked={ui.showFps}
								onchange={(event) =>
									onUiChange({ ...ui, showFps: event.currentTarget.checked })}
							/> Show FPS</label
						>
						<label class="ui-checkbox"
							><input
								type="checkbox"
								checked={ui.minimapNorthUp}
								onchange={(event) =>
									onUiChange({
										...ui,
										minimapNorthUp: event.currentTarget.checked,
									})}
							/> Lock minimap north-up</label
						>
					</div>
				</details>
				<details class="ui-disclosure ui-disclosure-section" open>
					<summary>Time and weather</summary>
					<div class="settings-section ui-disclosure-body">
						<ClientEnvironmentSettings
							{clockFormat}
							overrides={environmentOverrides}
							presets={weatherPresets}
							issue={environmentIssue}
							{onClockFormatChange}
							onOverridesChange={onEnvironmentOverridesChange}
						/>
					</div>
				</details>
				<AppearanceSettingsControls
					{theme}
					{ui}
					{onUiChange}
					hudOverlayOpacity={{
						value: ui.hudOverlayOpacity,
						minimum: CLIENT_HUD_OVERLAY_OPACITY.minimum,
						maximum: CLIENT_HUD_OVERLAY_OPACITY.maximum,
						step: CLIENT_HUD_OVERLAY_OPACITY.step,
						onChange: (hudOverlayOpacity) =>
							onUiChange({ ...ui, hudOverlayOpacity }),
					}}
				/>
				<details class="ui-disclosure ui-disclosure-section" open>
					<summary>Vital warnings</summary>
					<div class="settings-section ui-disclosure-body">
						{#each CLIENT_VITAL_WARNING_KINDS as vital}
							<label
								>{vital.label} threshold: {ui.vitalWarningThresholds[
									vital.kind
								]}%
								<UiRange
									aria-label={`${vital.label} warning threshold`}
									min={CLIENT_VITAL_WARNING_PERCENT.minimum}
									max={CLIENT_VITAL_WARNING_PERCENT.maximum}
									step={CLIENT_VITAL_WARNING_PERCENT.step}
									value={ui.vitalWarningThresholds[vital.kind]}
									oninput={(event) =>
										onUiChange({
											...ui,
											vitalWarningThresholds: {
												...ui.vitalWarningThresholds,
												[vital.kind]: event.currentTarget.valueAsNumber,
											},
										})}
								/>
							</label>
						{/each}
					</div>
				</details>

				<details class="ui-disclosure ui-disclosure-section" open>
					<summary>HUD layout</summary>
					<div class="settings-section ui-disclosure-body">
						<button
							type="button"
							class="ui-button"
							disabled={!canResetHudPlacements}
							onclick={onResetHudPlacements}>Reset HUD placements</button
						>
					</div>
				</details>
			</div>
		</UiTabPanel>
		<UiTabPanel
			id="settings-section-input"
			labelledBy="settings-tab-input"
			active={selectedTab === "input"}
		>
			<div class="settings-section">
				<button
					type="button"
					class="ui-button"
					onclick={() => {
						onInputChange(createClientInputDefaults(displayPlatform));
						onCameraChange({ ...CLIENT_CAMERA_DEFAULTS });
					}}>Restore default input settings</button
				>
				{#each CLIENT_BINDING_GROUPS as group}
					<details class="ui-disclosure ui-disclosure-section">
						<summary>{group.title}</summary>
						<div class="settings-section ui-disclosure-body">
							{#if group.title === "Movement"}
								<label class="ui-checkbox"
									><input
										type="checkbox"
										checked={input.mouseMovement}
										onchange={(event) =>
											onInputChange({
												...input,
												mouseMovement: event.currentTarget.checked,
											})}
									/>Use mouse movement/steering</label
								>
								<fieldset class="ui-fieldset ui-fieldset-section">
									<legend>Mouse steering (right drag)</legend>
									<div class="ui-fieldset-body">
										<label class="ui-checkbox"
											><input
												type="checkbox"
												checked={input.invertSteeringHorizontal}
												onchange={(event) =>
													onInputChange({
														...input,
														invertSteeringHorizontal:
															event.currentTarget.checked,
													})}
											/>Invert turning direction</label
										>
										<label class="ui-checkbox"
											><input
												type="checkbox"
												checked={input.invertSteeringVertical}
												onchange={(event) =>
													onInputChange({
														...input,
														invertSteeringVertical: event.currentTarget.checked,
													})}
											/>Invert camera tilt</label
										>
									</div>
								</fieldset>
							{:else if group.title === "Camera"}
								<label
									>Idle orbit timeout: {camera.idleOrbitDelaySeconds === 0
										? "Off"
										: `${camera.idleOrbitDelaySeconds}s`}
									<UiRange
										aria-label="Idle orbit timeout"
										min={CLIENT_IDLE_CAMERA_ORBIT_DELAY_SECONDS.minimum}
										max={CLIENT_IDLE_CAMERA_ORBIT_DELAY_SECONDS.maximum}
										step={CLIENT_IDLE_CAMERA_ORBIT_DELAY_SECONDS.step}
										value={camera.idleOrbitDelaySeconds}
										oninput={(event) =>
											onCameraChange({
												idleOrbitDelaySeconds:
													event.currentTarget.valueAsNumber,
											})}
									/>
								</label>
								<fieldset class="ui-fieldset ui-fieldset-section">
									<legend>Camera rotation (left drag)</legend>
									<div class="ui-fieldset-body">
										<label class="ui-checkbox"
											><input
												type="checkbox"
												checked={input.invertCameraHorizontal}
												onchange={(event) =>
													onInputChange({
														...input,
														invertCameraHorizontal: event.currentTarget.checked,
													})}
											/>Invert horizontal axis</label
										>
										<label class="ui-checkbox"
											><input
												type="checkbox"
												checked={input.invertCameraVertical}
												onchange={(event) =>
													onInputChange({
														...input,
														invertCameraVertical: event.currentTarget.checked,
													})}
											/>Invert vertical axis</label
										>
									</div>
								</fieldset>
							{:else if group.title === "Targeting"}
								<fieldset class="ui-fieldset ui-fieldset-section">
									<legend>Smart tab targeting</legend>
									<div class="ui-fieldset-body">
										<label class="ui-checkbox"
											><input
												type="checkbox"
												name="targetOnlyInView"
												checked={input.targetOnlyInView}
												onchange={(event) =>
													onInputChange({
														...input,
														targetOnlyInView: event.currentTarget.checked,
													})}
											/>Only select targets in view</label
										>
										<label class="ui-checkbox"
											><input
												type="checkbox"
												name="smartTabHostileOnly"
												checked={input.smartTabHostileOnly}
												onchange={(event) =>
													onInputChange({
														...input,
														smartTabHostileOnly: event.currentTarget.checked,
													})}
											/>Only cycle hostile creatures</label
										>
									</div>
								</fieldset>
							{:else if group.title === "Action bars"}
								<label
									>Alternate action modifier
									<select
										value={input.actionBars.alternate}
										onchange={(event) =>
											onInputChange({
												...input,
												actionBars: {
													...input.actionBars,
													alternate: event.currentTarget
														.value as ClientInputConfiguration["actionBars"]["alternate"],
												},
											})}
									>
										<option value="shift"
											>{modifierName("shift", displayPlatform)}</option
										><option value="ctrl"
											>{modifierName("ctrl", displayPlatform)}</option
										><option value="alt"
											>{modifierName("alt", displayPlatform)}</option
										><option value="meta"
											>{modifierName("meta", displayPlatform)}</option
										>
									</select>
								</label>
							{/if}
							<div>
								{#each group.rows as row (row.id)}
									<BindingRow
										label={row.label}
										bindings={readClientBinding(input, row.reference)}
										platform={displayPlatform}
										onRemove={(index, source) =>
											clearBinding(row, index, source)}
										onAdd={(source) => startCapture(row, source)}
										onReset={(source) => restoreBinding(row, source)}
									/>
								{/each}
							</div>
						</div>
					</details>
				{/each}
			</div>
		</UiTabPanel>
	</div>
	{#if bindingDialog !== null}
		<ClientBindingDialog
			action={bindingDialog.row.label}
			conflict={bindingDialog.kind === "conflict"
				? {
						bindings: conflictingBindingPills(bindingDialog),
						actions: bindingDialog.rows.map((row) => row.label).join(", "),
					}
				: null}
			onKeydown={handleDialogKeydown}
			onKeyup={handleDialogKeyup}
			onReplace={replaceDialogConflict}
			onCancel={closeBindingDialog}
		/>
	{/if}
</section>

<style>
	@layer components {
		.settings-panel {
			position: relative;
			height: 100%;
			overflow: auto;
		}
		.settings-panel > .ui-tabbed-panel {
			/* Extreme scales can leave less room than the tabs need. Keep a usable body
			 * and let the outer settings surface scroll instead of collapsing it to zero. */
			grid-template-rows: auto minmax(3em, 1fr);
		}
	}
</style>
