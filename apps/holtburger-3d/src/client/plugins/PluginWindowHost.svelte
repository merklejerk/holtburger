<script lang="ts">
	import type { HudPlacement, HudViewport } from "../../app/hud/hud-geometry";
	import { pluginHudLayerId } from "../../app/hud/hud-panel-order";
	import HudPanel from "../../app/hud/HudPanel.svelte";
	import PluginIcon from "../../app/plugins/PluginIcon.svelte";
	import { dispatchPluginUiEvent } from "../../app/plugins/plugins-transport";
	import ClientHudWindow from "../hud/ClientHudWindow.svelte";
	import type { ClientSpellServices } from "../magic/spells";
	import type { UiIconRepository } from "../widgets/ui-icon-repository";
	import type { MapWaypointTarget } from "../../lib/game/map/map-waypoint";
	import type { ActivePluginSurface } from "./plugin-ui-store";
	import PluginSurfaceTree from "./PluginSurfaceTree.svelte";

	interface Props {
		readonly surfaces: readonly ActivePluginSurface[];
		readonly editable: boolean;
		readonly viewport: HudViewport;
		readonly icons: UiIconRepository | null;
		readonly spells?: ClientSpellServices | null;
		/** Optional map of pluginId -> base64 SVG data URL for theme-tinted titlebar icons. */
		readonly pluginIcons?: ReadonlyMap<string, string | null>;
		/** Optional map of pluginId -> named custom SVG data URLs declared in `manifest.icons`. */
		readonly pluginCustomIcons?: ReadonlyMap<
			string,
			Readonly<Record<string, string>>
		>;
		readonly onPlacementChange: (key: string, placement: HudPlacement) => void;
		readonly onCloseWindow: (key: string) => void;
		readonly onSelectEntity?: (guid: number) => void;
		readonly onSetWaypoint?: (target: MapWaypointTarget) => void;
	}

	const {
		surfaces,
		editable,
		viewport,
		icons,
		spells = null,
		pluginIcons,
		pluginCustomIcons,
		onPlacementChange,
		onCloseWindow,
		onSelectEntity,
		onSetWaypoint,
	}: Props = $props();

	function handleAction(
		pluginId: string,
		surfaceId: string,
		action: string,
		payload?: unknown,
	): void {
		void dispatchPluginUiEvent({ pluginId, surfaceId, action, payload }).catch(
			(error: unknown) => {
				console.error("Failed to dispatch plugin UI event:", error);
			},
		);
	}
</script>

{#each surfaces as surface (surface.key)}
	{@const spec = surface.spec}
	{@const customIcons = pluginCustomIcons?.get(surface.pluginId)}
	{#if spec.mode === "overlay"}
		{#if surface.visible || editable}
			<HudPanel
				label={spec.title}
				layerId={pluginHudLayerId(surface.key)}
				placement={surface.placement}
				{editable}
				minWidth={spec.minWidth ?? 140}
				minHeight={spec.minHeight ?? 48}
				resizable={spec.resizable ?? true}
				contentHitTesting={spec.clickThrough ? "descendants" : "surface"}
				{viewport}
				onPlacementChange={(placement) =>
					onPlacementChange(surface.key, placement)}
			>
				<section
					class="plugin-overlay-shell ui-hud-overlay-scrim"
					class:plugin-overlay-clickthrough={spec.clickThrough === true}
					aria-label={spec.title}
				>
					<header class="plugin-overlay-header ui-readout">
						<span class="plugin-overlay-title">{spec.title}</span>
					</header>
					<div class="plugin-overlay-body">
						<PluginSurfaceTree
							node={spec.tree}
							visible={surface.visible || editable}
							{icons}
							{spells}
							{customIcons}
							idPrefix={surface.key}
							onAction={(action, payload) =>
								handleAction(surface.pluginId, spec.surfaceId, action, payload)}
							{onSelectEntity}
							{onSetWaypoint}
						/>
					</div>
				</section>
			</HudPanel>
		{/if}
	{:else}
		{@const pluginIconUrl = pluginIcons?.get(surface.pluginId) ?? null}
		<ClientHudWindow
			title={spec.title}
			icon="plugins"
			placement={surface.placement}
			minWidth={spec.minWidth ?? 260}
			minHeight={spec.minHeight ?? 180}
			resizable={spec.resizable ?? true}
			visible={surface.visible}
			{viewport}
			onClose={() => onCloseWindow(surface.key)}
			onPlacementChange={(placement) =>
				onPlacementChange(surface.key, placement)}
		>
			{#snippet customIcon()}
				<PluginIcon iconDataUrl={pluginIconUrl} />
			{/snippet}
			<div class="plugin-window-body ui-body">
				<PluginSurfaceTree
					node={spec.tree}
					visible={surface.visible}
					{icons}
					{spells}
					{customIcons}
					idPrefix={surface.key}
					onAction={(action, payload) =>
						handleAction(surface.pluginId, spec.surfaceId, action, payload)}
					{onSelectEntity}
					{onSetWaypoint}
				/>
			</div>
		</ClientHudWindow>
	{/if}
{/each}

<style>
	@layer components {
		.plugin-overlay-shell {
			display: flex;
			flex-direction: column;
			width: 100%;
			height: 100%;
			min-height: 0;
			overflow: hidden;
			color: var(--ui-color-text);
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
			text-shadow: 0 1px 2px var(--ui-color-shadow);
		}
		.plugin-overlay-clickthrough {
			pointer-events: none;
		}
		/* Hybrid click-through: background clicks hit the 3D world while embedded controls stay clickable. */
		.plugin-overlay-clickthrough
			:global(
				:is(
					button,
					input,
					select,
					label,
					[role="button"],
					.ui-tab,
					.ui-inline-tag[role="button"]
				)
			) {
			pointer-events: auto;
		}
		.plugin-overlay-header {
			flex: 0 0 auto;
			padding: 4px 12px;
		}
		.plugin-overlay-title {
			color: var(--ui-color-accent);
			font-family: var(--ui-font-heading);
			font-weight: 700;
			white-space: nowrap;
			overflow: hidden;
			text-overflow: ellipsis;
			display: block;
		}
		.plugin-overlay-body {
			flex: 1 1 auto;
			min-height: 0;
			overflow: auto;
			padding: 6px 12px;
			display: flex;
			flex-direction: column;
			gap: 6px;
		}
		.plugin-window-body {
			display: flex;
			flex-direction: column;
			height: 100%;
			box-sizing: border-box;
			min-height: 0;
			gap: 8px;
			overflow: auto;
		}
	}
</style>
