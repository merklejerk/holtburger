<script lang="ts">
	import ClientHudIcon from "./ClientHudIcon.svelte";
	import type { ActionBadgeIcon } from "./action-badge";

	interface Props {
		/** Base silhouette distinguishing custom action families. */
		readonly kind: "loadout" | "chat-macro";
		/** Personal emoji badge over the base silhouette. */
		readonly icon: ActionBadgeIcon;
	}
	const { kind, icon }: Props = $props();
</script>

<span class="action-badge-visual" data-drag-artwork aria-hidden="true">
	<ClientHudIcon name={kind} />
	<span class="action-badge-emoji">{icon}</span>
</span>

<style>
	@layer components {
		.action-badge-visual {
			position: relative;
			display: block;
			width: 100%;
			height: 100%;
			container-type: inline-size;
			color: var(--ui-color-text);
			pointer-events: none;
		}
		.action-badge-emoji {
			position: absolute;
			right: 0;
			bottom: 0;
			display: grid;
			place-items: center;
			width: 72%;
			height: 72%;
			background: radial-gradient(
				ellipse closest-side,
				color-mix(
						in srgb,
						var(--ui-action-badge-background-color)
							var(--ui-action-badge-background-opacity),
						transparent
					)
					0%,
				color-mix(
						in srgb,
						var(--ui-action-badge-background-color)
							calc(var(--ui-action-badge-background-opacity) * 0.75),
						transparent
					)
					65%,
				transparent 100%
			);
			font-size: 64cqw;
			line-height: 1;
		}
	}
</style>
