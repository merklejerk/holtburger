<script lang="ts">
	import PluginsIcon from "../../assets/icons/hud-plugins.svg?component";

	interface Props {
		readonly iconDataUrl?: string | null;
	}

	const { iconDataUrl = null }: Props = $props();
</script>

{#if iconDataUrl !== null}
	<span
		class="plugin-mask-icon"
		style:--plugin-icon-url={`url("${iconDataUrl}")`}
		aria-hidden="true"
	></span>
{:else}
	<PluginsIcon />
{/if}

<style>
	@layer components {
		.plugin-mask-icon {
			display: inline-block;
			width: 1em;
			height: 1em;
			flex: none;
			background-color: currentColor;
			mask-image: var(--plugin-icon-url);
			mask-repeat: no-repeat;
			mask-position: center;
			mask-size: contain;
			-webkit-mask-image: var(--plugin-icon-url);
			-webkit-mask-repeat: no-repeat;
			-webkit-mask-position: center;
			-webkit-mask-size: contain;
		}
	}
</style>
