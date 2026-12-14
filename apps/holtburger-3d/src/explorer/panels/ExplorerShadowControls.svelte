<script lang="ts">
	import {
		hasEntityPssmShadowMode,
		hasStaticWorldShadowMode,
		MAX_OUTDOOR_SHADOW_SELECTED_ROOTS,
		type IndoorGroundingSettings,
		type OutdoorDirectionalShadowSettings,
		type OutdoorPssmSettings,
		type OutdoorShadowCasterBudget,
		type OutdoorShadowProjectionSettings,
		type OutdoorStaticShadowSettings,
		type ShadowSettings,
	} from "../../lib/game/renderer/shadows/shadow-policy";
	import ExplorerControlGroup from "./ExplorerControlGroup.svelte";

	interface Props {
		/** Complete validated shadow policy presented by the Explorer. */
		readonly settings: ShadowSettings;
		/** Replace the complete policy so interdependent fields cross the runtime atomically. */
		readonly updateSettings: (settings: ShadowSettings) => void;
	}

	let { settings, updateSettings }: Props = $props();

	const staticWorldReachSummary = $derived.by(() => {
		const sw = settings.staticWorld;
		const nearHalf = sw.nearRingDiameter * 0.5;
		const farHalf = sw.farRingDiameter * 0.5;
		const nearDrift = nearHalf * sw.hysteresisFraction;
		const farDrift = farHalf * sw.hysteresisFraction;
		const nearReach = nearHalf - nearDrift;
		const farReach = farHalf - farDrift;
		const fadeStart = farReach * (1 - sw.outerFadeFraction);
		const fmt = (value: number) =>
			Number.isInteger(value) ? `${value}` : value.toFixed(1);
		return `Near: ${fmt(nearReach)}m reach (${fmt(nearDrift)}m drift) · Far: ${fmt(farReach)}m reach (${fmt(farDrift)}m drift, fades ${fmt(fadeStart)}–${fmt(farReach)}m)`;
	});

	function numberValue(event: Event): number {
		return Number(
			(event.currentTarget as HTMLInputElement | HTMLSelectElement).value,
		);
	}

	function clampCasterFadePair<
		T extends {
			casterFadeStartMeters: number;
			casterFadeEndMeters: number;
		},
	>(next: T, field: string): T {
		if (
			field === "casterFadeStartMeters" &&
			next.casterFadeStartMeters >= next.casterFadeEndMeters
		) {
			next.casterFadeEndMeters = next.casterFadeStartMeters + 0.5;
		} else if (
			field === "casterFadeEndMeters" &&
			next.casterFadeEndMeters <= next.casterFadeStartMeters
		) {
			next.casterFadeStartMeters = Math.max(0, next.casterFadeEndMeters - 0.5);
		}
		return next;
	}

	function updatePssm(field: keyof OutdoorPssmSettings, event: Event): void {
		const value = numberValue(event);
		if (!Number.isFinite(value)) return;
		const next = clampCasterFadePair(
			{ ...settings.pssm, [field]: value },
			field,
		);
		updateSettings({
			...settings,
			pssm: next,
		});
	}

	function updateGrounding(
		field: keyof IndoorGroundingSettings,
		event: Event,
	): void {
		updateSettings({
			...settings,
			indoorGrounding: {
				...settings.indoorGrounding,
				[field]: numberValue(event),
			},
		});
	}

	function updateProjection(
		field: keyof OutdoorShadowProjectionSettings,
		event: Event,
	): void {
		updateSettings({
			...settings,
			projection: { ...settings.projection, [field]: numberValue(event) },
		});
	}

	function updateCasterBudget(
		field: keyof OutdoorShadowCasterBudget,
		event: Event,
	): void {
		updateSettings({
			...settings,
			casterBudget: { ...settings.casterBudget, [field]: numberValue(event) },
		});
	}

	function updateStaticWorld(
		field: keyof OutdoorStaticShadowSettings,
		event: Event,
	): void {
		const value = numberValue(event);
		if (!Number.isFinite(value)) return;
		const next = clampCasterFadePair(
			{ ...settings.staticWorld, [field]: value },
			field,
		);
		if (
			field === "nearRingDiameter" &&
			next.nearRingDiameter >= next.farRingDiameter
		) {
			next.farRingDiameter = next.nearRingDiameter + 16;
		} else if (
			field === "farRingDiameter" &&
			next.farRingDiameter <= next.nearRingDiameter
		) {
			next.nearRingDiameter = Math.max(16, next.farRingDiameter - 16);
		}
		updateSettings({
			...settings,
			staticWorld: next,
		});
	}

	function updateOutdoorDirectional(
		field: keyof OutdoorDirectionalShadowSettings,
		event: Event,
	): void {
		updateSettings({
			...settings,
			outdoorDirectional: {
				...settings.outdoorDirectional,
				[field]: numberValue(event),
			},
		});
	}
</script>

{#if hasStaticWorldShadowMode(settings.mode)}
	<ExplorerControlGroup title="Static World Shadows">
		<p class="shadow-summary">{staticWorldReachSummary}</p>
		<div class="shadow-grid">
			<label class="ui-label">
				<span>Map resolution</span>
				<select
					class="ui-input"
					value={settings.staticWorld.mapResolution}
					onchange={(event) => updateStaticWorld("mapResolution", event)}
				>
					{#each [256, 512, 1024, 2048] as resolution}
						<option value={resolution}>{resolution}px</option>
					{/each}
				</select>
			</label>
			<label class="ui-label"
				><span>Near ring diameter</span><input
					class="ui-input"
					min="16"
					max={Math.max(16, settings.staticWorld.farRingDiameter - 8)}
					step="8"
					type="number"
					value={settings.staticWorld.nearRingDiameter}
					onchange={(event) => updateStaticWorld("nearRingDiameter", event)}
				/></label
			>
			<label class="ui-label"
				><span>Far ring diameter</span><input
					class="ui-input"
					min={settings.staticWorld.nearRingDiameter + 8}
					max="2048"
					step="16"
					type="number"
					value={settings.staticWorld.farRingDiameter}
					onchange={(event) => updateStaticWorld("farRingDiameter", event)}
				/></label
			>
			<label class="ui-label"
				><span>Hysteresis fraction</span><input
					class="ui-input"
					min="0.05"
					max="0.45"
					step="0.01"
					type="number"
					value={settings.staticWorld.hysteresisFraction}
					onchange={(event) => updateStaticWorld("hysteresisFraction", event)}
				/></label
			>
			<label class="ui-label"
				><span>Ring blend fraction</span><input
					class="ui-input"
					min="0"
					max="0.5"
					step="0.01"
					type="number"
					value={settings.staticWorld.ringTransitionFraction}
					onchange={(event) =>
						updateStaticWorld("ringTransitionFraction", event)}
				/></label
			>
			<label class="ui-label"
				><span>Outer fade fraction</span><input
					class="ui-input"
					min="0.05"
					max="0.5"
					step="0.01"
					type="number"
					value={settings.staticWorld.outerFadeFraction}
					onchange={(event) => updateStaticWorld("outerFadeFraction", event)}
				/></label
			>
			<label class="ui-label"
				><span>Softness (texels)</span><input
					class="ui-input"
					min="0"
					max="6"
					step="0.25"
					type="number"
					value={settings.staticWorld.filterRadiusTexels}
					onchange={(event) => updateStaticWorld("filterRadiusTexels", event)}
				/></label
			>
			<label class="ui-label"
				><span>Caster fade start (m)</span><input
					class="ui-input"
					min="0"
					max={Math.max(0, settings.staticWorld.casterFadeEndMeters - 0.5)}
					step="0.5"
					type="number"
					value={settings.staticWorld.casterFadeStartMeters}
					onchange={(event) =>
						updateStaticWorld("casterFadeStartMeters", event)}
				/></label
			>
			<label class="ui-label"
				><span>Caster fade end (m)</span><input
					class="ui-input"
					min={settings.staticWorld.casterFadeStartMeters + 0.5}
					max="512"
					step="1"
					type="number"
					value={settings.staticWorld.casterFadeEndMeters}
					onchange={(event) => updateStaticWorld("casterFadeEndMeters", event)}
				/></label
			>
			<label class="ui-label"
				><span>Caster fade floor</span><input
					class="ui-input"
					min="0"
					max="1"
					step="0.05"
					type="number"
					value={settings.staticWorld.casterFadeFloor}
					onchange={(event) => updateStaticWorld("casterFadeFloor", event)}
				/></label
			>
			<label class="ui-label"
				><span>Strength</span><input
					class="ui-input"
					min="0"
					max="1"
					step="0.01"
					type="number"
					value={settings.staticWorld.strength}
					onchange={(event) => updateStaticWorld("strength", event)}
				/></label
			>
			<label class="ui-label"
				><span>Foliage alpha cutoff</span><input
					class="ui-input"
					min="0.05"
					max="1"
					step="0.05"
					type="number"
					value={settings.staticWorld.foliageAlphaCutoff}
					onchange={(event) => updateStaticWorld("foliageAlphaCutoff", event)}
				/></label
			>
			<label class="ui-label"
				><span>Receiver depth bias</span><input
					class="ui-input"
					min="0"
					max="0.05"
					step="0.0001"
					type="number"
					value={settings.staticWorld.receiverDepthBias}
					onchange={(event) => updateStaticWorld("receiverDepthBias", event)}
				/></label
			>
			<label class="ui-label"
				><span>Normal offset bias</span><input
					class="ui-input"
					min="0"
					max="4"
					step="0.01"
					type="number"
					value={settings.staticWorld.normalOffsetBias}
					onchange={(event) => updateStaticWorld("normalOffsetBias", event)}
				/></label
			>
			<label class="ui-label"
				><span>Caster slope bias</span><input
					class="ui-input"
					min="0"
					max="8"
					step="0.1"
					type="number"
					value={settings.staticWorld.casterPolygonOffsetFactor}
					onchange={(event) =>
						updateStaticWorld("casterPolygonOffsetFactor", event)}
				/></label
			>
			<label class="ui-label"
				><span>Caster unit bias</span><input
					class="ui-input"
					min="0"
					max="16"
					step="0.1"
					type="number"
					value={settings.staticWorld.casterPolygonOffsetUnits}
					onchange={(event) =>
						updateStaticWorld("casterPolygonOffsetUnits", event)}
				/></label
			>
		</div>
	</ExplorerControlGroup>
{/if}

{#if hasEntityPssmShadowMode(settings.mode)}
	<ExplorerControlGroup title="Outdoor PSSM">
		<div class="shadow-grid">
			<label class="ui-label"
				><span>Selected roots (N)</span><input
					class="ui-input"
					min="1"
					max={MAX_OUTDOOR_SHADOW_SELECTED_ROOTS}
					step="1"
					type="number"
					value={settings.casterBudget.maximumSelectedRoots}
					onchange={(event) =>
						updateCasterBudget("maximumSelectedRoots", event)}
				/></label
			>
			<label class="ui-label"
				><span>Mapped roots (M)</span><input
					class="ui-input"
					min="0"
					max={settings.casterBudget.maximumSelectedRoots}
					step="1"
					type="number"
					value={settings.casterBudget.maximumMappedRoots}
					onchange={(event) => updateCasterBudget("maximumMappedRoots", event)}
				/></label
			>
			<label class="ui-label">
				<span>Cascades</span>
				<select
					class="ui-input"
					value={settings.pssm.cascadeCount}
					onchange={(event) => updatePssm("cascadeCount", event)}
				>
					{#each [1, 2] as count}
						<option value={count}>{count}</option>
					{/each}
				</select>
			</label>
			<label class="ui-label">
				<span>Map resolution</span>
				<select
					class="ui-input"
					value={settings.pssm.mapResolution}
					onchange={(event) => updatePssm("mapResolution", event)}
				>
					{#each [256, 512, 1024, 2048] as resolution}
						<option value={resolution}>{resolution}px</option>
					{/each}
				</select>
			</label>
			<label class="ui-label"
				><span>Maximum distance</span><input
					class="ui-input"
					min="1"
					max="2048"
					step="1"
					type="number"
					value={settings.pssm.maximumDistance}
					onchange={(event) => updatePssm("maximumDistance", event)}
				/></label
			>
			<label class="ui-label"
				><span>Split lambda</span><input
					class="ui-input"
					min="0"
					max="1"
					step="0.01"
					type="number"
					value={settings.pssm.splitLambda}
					onchange={(event) => updatePssm("splitLambda", event)}
				/></label
			>
			<label class="ui-label"
				><span>Blend fraction</span><input
					class="ui-input"
					min="0"
					max="0.5"
					step="0.01"
					type="number"
					value={settings.pssm.transitionFraction}
					onchange={(event) => updatePssm("transitionFraction", event)}
				/></label
			>
			<label class="ui-label"
				><span>Outer fade fraction</span><input
					class="ui-input"
					min="0"
					max="0.5"
					step="0.01"
					type="number"
					value={settings.pssm.outerFadeFraction}
					onchange={(event) => updatePssm("outerFadeFraction", event)}
				/></label
			>
			<label class="ui-label"
				><span>Softness (texels)</span><input
					class="ui-input"
					min="0"
					max="6"
					step="0.25"
					type="number"
					value={settings.pssm.filterRadiusTexels}
					onchange={(event) => updatePssm("filterRadiusTexels", event)}
				/></label
			>
			<label class="ui-label"
				><span>Caster fade start (m)</span><input
					class="ui-input"
					min="0"
					max={Math.max(0, settings.pssm.casterFadeEndMeters - 0.5)}
					step="0.5"
					type="number"
					value={settings.pssm.casterFadeStartMeters}
					onchange={(event) => updatePssm("casterFadeStartMeters", event)}
				/></label
			>
			<label class="ui-label"
				><span>Caster fade end (m)</span><input
					class="ui-input"
					min={settings.pssm.casterFadeStartMeters + 0.5}
					max="512"
					step="1"
					type="number"
					value={settings.pssm.casterFadeEndMeters}
					onchange={(event) => updatePssm("casterFadeEndMeters", event)}
				/></label
			>
			<label class="ui-label"
				><span>Caster fade floor</span><input
					class="ui-input"
					min="0"
					max="1"
					step="0.05"
					type="number"
					value={settings.pssm.casterFadeFloor}
					onchange={(event) => updatePssm("casterFadeFloor", event)}
				/></label
			>
			<label class="ui-label"
				><span>Strength</span><input
					class="ui-input"
					min="0"
					max="1"
					step="0.01"
					type="number"
					value={settings.pssm.strength}
					onchange={(event) => updatePssm("strength", event)}
				/></label
			>
			<label class="ui-label"
				><span>Receiver depth bias</span><input
					class="ui-input"
					min="0"
					max="0.05"
					step="0.0001"
					type="number"
					value={settings.pssm.receiverDepthBias}
					onchange={(event) => updatePssm("receiverDepthBias", event)}
				/></label
			>
			<label class="ui-label"
				><span>Normal offset bias</span><input
					class="ui-input"
					min="0"
					max="4"
					step="0.01"
					type="number"
					value={settings.pssm.normalOffsetBias}
					onchange={(event) => updatePssm("normalOffsetBias", event)}
				/></label
			>
			<label class="ui-label"
				><span>Caster slope bias</span><input
					class="ui-input"
					min="0"
					max="8"
					step="0.1"
					type="number"
					value={settings.pssm.casterPolygonOffsetFactor}
					onchange={(event) => updatePssm("casterPolygonOffsetFactor", event)}
				/></label
			>
			<label class="ui-label"
				><span>Caster unit bias</span><input
					class="ui-input"
					min="0"
					max="16"
					step="0.1"
					type="number"
					value={settings.pssm.casterPolygonOffsetUnits}
					onchange={(event) => updatePssm("casterPolygonOffsetUnits", event)}
				/></label
			>
		</div>
	</ExplorerControlGroup>
{/if}

{#if settings.mode !== "none"}
	<ExplorerControlGroup title="Outdoor projection">
		<div class="shadow-grid">
			<label class="ui-label"
				><span>Minimum light elevation</span><input
					class="ui-input"
					min="0"
					max="90"
					step="1"
					type="number"
					value={settings.projection.minimumLightElevationDegrees}
					onchange={(event) =>
						updateProjection("minimumLightElevationDegrees", event)}
				/></label
			>
			<label class="ui-label"
				><span>Maximum caster height</span><input
					class="ui-input"
					min="0.1"
					max="64"
					step="0.1"
					type="number"
					value={settings.projection.maximumCasterHeight}
					onchange={(event) => updateProjection("maximumCasterHeight", event)}
				/></label
			>
			<label class="ui-label"
				><span>Maximum cast length</span><input
					class="ui-input"
					min="0.1"
					max="512"
					step="1"
					type="number"
					value={settings.projection.maximumCastLength}
					onchange={(event) => updateProjection("maximumCastLength", event)}
				/></label
			>
		</div>
	</ExplorerControlGroup>

	<ExplorerControlGroup title="Outdoor analytic shadows">
		<div class="shadow-grid">
			<label class="ui-label"
				><span>Strength</span><input
					class="ui-input"
					min="0"
					max="1"
					step="0.01"
					type="number"
					value={settings.outdoorDirectional.strength}
					onchange={(event) => updateOutdoorDirectional("strength", event)}
				/></label
			>
			<label class="ui-label"
				><span>Radius scale</span><input
					class="ui-input"
					min="0.1"
					max="4"
					step="0.05"
					type="number"
					value={settings.outdoorDirectional.radiusScale}
					onchange={(event) => updateOutdoorDirectional("radiusScale", event)}
				/></label
			>
			<label class="ui-label"
				><span>Softness</span><input
					class="ui-input"
					min="0.01"
					max="1"
					step="0.01"
					type="number"
					value={settings.outdoorDirectional.softness}
					onchange={(event) => updateOutdoorDirectional("softness", event)}
				/></label
			>
			<label class="ui-label"
				><span>Maximum receiver drop</span><input
					class="ui-input"
					min="0.01"
					max="16"
					step="0.05"
					type="number"
					value={settings.outdoorDirectional.maximumReceiverDrop}
					onchange={(event) =>
						updateOutdoorDirectional("maximumReceiverDrop", event)}
				/></label
			>
			<label class="ui-label"
				><span>Minimum up-facing</span><input
					class="ui-input"
					min="0"
					max={settings.outdoorDirectional.fullStrengthUpFacing - 0.01}
					step="0.01"
					type="number"
					value={settings.outdoorDirectional.minimumUpFacing}
					onchange={(event) =>
						updateOutdoorDirectional("minimumUpFacing", event)}
				/></label
			>
			<label class="ui-label"
				><span>Full-strength up-facing</span><input
					class="ui-input"
					min={settings.outdoorDirectional.minimumUpFacing + 0.01}
					max="1"
					step="0.01"
					type="number"
					value={settings.outdoorDirectional.fullStrengthUpFacing}
					onchange={(event) =>
						updateOutdoorDirectional("fullStrengthUpFacing", event)}
				/></label
			>
			<label class="ui-label"
				><span>Contact bias</span><input
					class="ui-input"
					min="0"
					max="1"
					step="0.01"
					type="number"
					value={settings.outdoorDirectional.contactBias}
					onchange={(event) => updateOutdoorDirectional("contactBias", event)}
				/></label
			>
			<label class="ui-label"
				><span>Tail strength</span><input
					class="ui-input"
					min="0"
					max="1"
					step="0.01"
					type="number"
					value={settings.outdoorDirectional.tailStrength}
					onchange={(event) => updateOutdoorDirectional("tailStrength", event)}
				/></label
			>
		</div>
	</ExplorerControlGroup>

	<ExplorerControlGroup title="Indoor grounding">
		<div class="shadow-grid">
			<label class="ui-label"
				><span>Strength</span><input
					class="ui-input"
					min="0"
					max="1"
					step="0.01"
					type="number"
					value={settings.indoorGrounding.strength}
					onchange={(event) => updateGrounding("strength", event)}
				/></label
			>
			<label class="ui-label"
				><span>Radius scale</span><input
					class="ui-input"
					min="0.1"
					max="4"
					step="0.05"
					type="number"
					value={settings.indoorGrounding.radiusScale}
					onchange={(event) => updateGrounding("radiusScale", event)}
				/></label
			>
			<label class="ui-label"
				><span>Softness</span><input
					class="ui-input"
					min="0.01"
					max="1"
					step="0.01"
					type="number"
					value={settings.indoorGrounding.softness}
					onchange={(event) => updateGrounding("softness", event)}
				/></label
			>
			<label class="ui-label"
				><span>Drop spread</span><input
					class="ui-input"
					min="0"
					max="2"
					step="0.05"
					type="number"
					value={settings.indoorGrounding.dropSpread}
					onchange={(event) => updateGrounding("dropSpread", event)}
				/></label
			>
			<label class="ui-label"
				><span>Maximum drop</span><input
					class="ui-input"
					min="0.01"
					max="16"
					step="0.05"
					type="number"
					value={settings.indoorGrounding.maximumDrop}
					onchange={(event) => updateGrounding("maximumDrop", event)}
				/></label
			>
			<label class="ui-label"
				><span>Minimum up-facing</span><input
					class="ui-input"
					min="0"
					max={settings.indoorGrounding.fullStrengthUpFacing - 0.01}
					step="0.01"
					type="number"
					value={settings.indoorGrounding.minimumUpFacing}
					onchange={(event) => updateGrounding("minimumUpFacing", event)}
				/></label
			>
			<label class="ui-label"
				><span>Full-strength up-facing</span><input
					class="ui-input"
					min={settings.indoorGrounding.minimumUpFacing + 0.01}
					max="1"
					step="0.01"
					type="number"
					value={settings.indoorGrounding.fullStrengthUpFacing}
					onchange={(event) => updateGrounding("fullStrengthUpFacing", event)}
				/></label
			>
			<label class="ui-label"
				><span>Contact bias</span><input
					class="ui-input"
					min="0"
					max="1"
					step="0.01"
					type="number"
					value={settings.indoorGrounding.contactBias}
					onchange={(event) => updateGrounding("contactBias", event)}
				/></label
			>
		</div>
	</ExplorerControlGroup>
{/if}

<style>
	@layer components {
		.shadow-summary {
			color: var(--ui-text-muted);
			font-size: var(--ui-font-xs, 0.72rem);
			line-height: 1.35;
			margin: 0 0 0.45rem;
		}

		.shadow-grid {
			display: grid;
			gap: 0.45rem;
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}

		.shadow-grid input,
		.shadow-grid select {
			box-sizing: border-box;
			min-width: 0;
			width: 100%;
		}
	}
</style>
