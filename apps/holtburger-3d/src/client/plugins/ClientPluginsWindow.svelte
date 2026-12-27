<script lang="ts">
	import type { HudPlacement, HudViewport } from "../../app/hud/hud-geometry";
	import type { PluginsSnapshot } from "../../app/plugins/plugin-manifest-contract";
	import PluginsManagerContent from "../../app/plugins/PluginsManagerContent.svelte";
	import ClientHudWindow from "../hud/ClientHudWindow.svelte";
	import { CLIENT_UI_DEFAULTS } from "../hud/ui-defaults";
	import type { ActivePluginSurface } from "./plugin-ui-store";

	interface Props {
		readonly visible: boolean;
		readonly placement: HudPlacement;
		readonly viewport: HudViewport;
		readonly focusRevision?: number;
		readonly snapshot: PluginsSnapshot | null;
		readonly surfaces: readonly ActivePluginSurface[];
		readonly onClose: () => void;
		readonly onPlacementChange: (placement: HudPlacement) => void;
		readonly onToggleSurface: (key: string) => void;
	}

	const {
		visible,
		placement,
		viewport,
		focusRevision,
		snapshot,
		surfaces,
		onClose,
		onPlacementChange,
		onToggleSurface,
	}: Props = $props();

	const visibilityMap = $derived(
		new Map(surfaces.map((s) => [s.key, s.visible])),
	);
</script>

<ClientHudWindow
	title="Plugins"
	icon="plugins"
	{placement}
	{viewport}
	{focusRevision}
	{visible}
	minWidth={CLIENT_UI_DEFAULTS.plugins.minSize.width}
	minHeight={CLIENT_UI_DEFAULTS.plugins.minSize.height}
	resizable={true}
	{onClose}
	{onPlacementChange}
>
	<div class="client-plugins-body ui-body">
		<PluginsManagerContent
			{visible}
			{snapshot}
			surfaceVisibility={visibilityMap}
			{onToggleSurface}
		/>
	</div>
</ClientHudWindow>

<style>
	@layer components {
		.client-plugins-body {
			display: flex;
			flex-direction: column;
			height: 100%;
			box-sizing: border-box;
			min-height: 0;
			overflow: hidden;
		}
	}
</style>
