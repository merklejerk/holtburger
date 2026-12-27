<script lang="ts">
	import type { Snippet } from "svelte";
	import HudWindow from "../../app/hud/HudWindow.svelte";
	import type { HudPlacement, HudViewport } from "../../app/hud/hud-geometry";
	import ClientHudIcon, {
		type ClientHudIconName,
	} from "./ClientHudIcon.svelte";

	interface Props {
		readonly children: Snippet;
		readonly minHeight: number;
		readonly minWidth: number;
		readonly placement: HudPlacement;
		readonly title: string;
		readonly resizable?: boolean;
		readonly fitContentHeight?: boolean;
		readonly icon: ClientHudIconName;
		/** Optional custom titlebar icon snippet (e.g. theme-tinted plugin SVG glyph). */
		readonly customIcon?: Snippet;
		readonly viewport: HudViewport;
		readonly focusRevision?: number;
		readonly visible?: boolean;
		readonly onClose: () => void;
		readonly onPlacementChange: (placement: HudPlacement) => void;
	}

	const { icon: iconName, customIcon, children, ...rest }: Props = $props();
</script>

<HudWindow {...rest}>
	{#snippet icon()}
		{#if customIcon !== undefined}
			{@render customIcon()}
		{:else}
			<ClientHudIcon name={iconName} />
		{/if}
	{/snippet}
	{@render children()}
</HudWindow>
