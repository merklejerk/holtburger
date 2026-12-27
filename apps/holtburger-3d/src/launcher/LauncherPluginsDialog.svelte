<script lang="ts">
	import { onMount } from "svelte";
	import type { PluginsSnapshot } from "../app/plugins/plugin-manifest-contract";
	import PluginsManagerContent from "../app/plugins/PluginsManagerContent.svelte";
	import { subscribePluginsSnapshot } from "../app/plugins/plugins-transport";
	import UiDialog from "../app/ui/UiDialog.svelte";

	interface Props {
		readonly onCancel: () => void;
	}

	const { onCancel }: Props = $props();
	let snapshot = $state.raw<PluginsSnapshot | null>(null);

	onMount(() =>
		subscribePluginsSnapshot((next) => {
			snapshot = next;
		}),
	);
</script>

<UiDialog title="Plugins" className="launcher-plugins-dialog" {onCancel}>
	<div class="launcher-plugins-body">
		<PluginsManagerContent {snapshot} />
	</div>
	<div class="ui-dialog-actions">
		<button type="button" class="ui-button" onclick={onCancel}>Close</button>
	</div>
</UiDialog>

<style>
	@layer components {
		:global(.launcher-plugins-dialog) {
			--ui-dialog-width: 42rem;
		}
		.launcher-plugins-body {
			display: flex;
			flex-direction: column;
			max-height: 60vh;
			min-height: 220px;
		}
	}
</style>
