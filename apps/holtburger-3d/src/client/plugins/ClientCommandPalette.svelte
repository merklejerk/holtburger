<script lang="ts">
	import { tick } from "svelte";
	import UiDialog from "../../app/ui/UiDialog.svelte";
	import PluginIcon from "../../app/plugins/PluginIcon.svelte";
	import type { PluginsSnapshot } from "../../app/plugins/plugin-manifest-contract";
	import {
		dispatchPluginAction,
		formatPluginActionError,
		openPluginDevTools,
		reloadPlugin,
	} from "../../app/plugins/plugins-transport";
	import {
		buildCommandPaletteItems,
		filterCommandPaletteItems,
		type CommandPaletteItem,
		type CommandPalettePanelId,
	} from "./command-palette";
	import type { ActivePluginSurface } from "./plugin-ui-store";

	interface Props {
		readonly open: boolean;
		readonly snapshot: PluginsSnapshot | null;
		readonly surfaces: readonly ActivePluginSurface[];
		readonly hasNearby?: boolean;
		readonly isToggleShortcut?: (event: KeyboardEvent) => boolean;
		readonly onNotice?: (message: string) => void;
		readonly onClose: () => void;
		readonly onTogglePanel: (panelId: CommandPalettePanelId) => void;
		readonly onToggleSurface: (surfaceKey: string) => void;
	}

	const {
		open,
		snapshot,
		surfaces,
		hasNearby = true,
		isToggleShortcut,
		onNotice,
		onClose,
		onTogglePanel,
		onToggleSurface,
	}: Props = $props();

	let query = $state("");
	let selectedIndex = $state(0);
	let listEl = $state<HTMLDivElement | null>(null);

	const allItems = $derived(
		buildCommandPaletteItems(snapshot, surfaces, { hasNearby }),
	);
	const filteredItems = $derived(filterCommandPaletteItems(allItems, query));
	const effectiveIndex = $derived(
		filteredItems.length === 0
			? 0
			: Math.min(selectedIndex, filteredItems.length - 1),
	);

	$effect(() => {
		if (open) {
			query = "";
			selectedIndex = 0;
		}
	});

	function scrollActiveIntoView(): void {
		void tick().then(() => {
			listEl
				?.querySelector<HTMLElement>('[aria-selected="true"]')
				?.scrollIntoView({ block: "nearest" });
		});
	}

	function runAsyncAction(promise: Promise<unknown>): void {
		void promise.catch((error: unknown) => {
			const message = formatPluginActionError(error);
			if (onNotice !== undefined) {
				onNotice(message);
			} else {
				console.error("Command palette action failed:", error);
			}
		});
	}

	function executeItem(item: CommandPaletteItem): void {
		onClose();
		switch (item.action.kind) {
			case "panel":
				onTogglePanel(item.action.panelId);
				return;
			case "surface":
				onToggleSurface(item.action.surfaceKey);
				return;
			case "plugin-action":
				runAsyncAction(
					dispatchPluginAction(item.action.pluginId, item.action.actionId),
				);
				return;
			case "plugin-reload":
				runAsyncAction(reloadPlugin(item.action.pluginId));
				return;
			case "plugin-devtools":
				runAsyncAction(openPluginDevTools());
				return;
		}
	}

	function handleKeydown(event: KeyboardEvent): void {
		if (!event.isComposing && isToggleShortcut?.(event)) {
			event.preventDefault();
			if (!event.repeat) onClose();
			return;
		}
		if (event.key === "ArrowDown") {
			event.preventDefault();
			if (filteredItems.length > 0) {
				selectedIndex = (effectiveIndex + 1) % filteredItems.length;
				scrollActiveIntoView();
			}
		} else if (event.key === "ArrowUp") {
			event.preventDefault();
			if (filteredItems.length > 0) {
				selectedIndex =
					(effectiveIndex - 1 + filteredItems.length) % filteredItems.length;
				scrollActiveIntoView();
			}
		} else if (event.key === "Enter") {
			event.preventDefault();
			const target = filteredItems[effectiveIndex];
			if (target !== undefined) executeItem(target);
		}
	}
</script>

{#if open}
	<UiDialog
		title="Command Palette"
		className="plugin-command-palette-dialog"
		initialFocus=".plugin-palette-input"
		onCancel={onClose}
	>
		<div class="plugin-palette" role="presentation" onkeydown={handleKeydown}>
			<input
				type="text"
				class="ui-input plugin-palette-input"
				placeholder="Jump to panel, plugin window, or action… (↑/↓, Enter)"
				bind:value={query}
			/>
			<div
				bind:this={listEl}
				class="plugin-palette-list"
				role="listbox"
				aria-label="Commands"
			>
				{#if filteredItems.length === 0}
					<div class="plugin-palette-empty">
						No matching panels or plugin actions.
					</div>
				{:else}
					{#each filteredItems as item, idx (item.id)}
						<button
							type="button"
							role="option"
							aria-selected={idx === effectiveIndex}
							class="plugin-palette-item"
							class:plugin-palette-item-active={idx === effectiveIndex}
							onmouseenter={() => (selectedIndex = idx)}
							onclick={() => executeItem(item)}
						>
							<span class="plugin-palette-leading">
								{#if item.action.kind !== "panel"}
									<span class="plugin-palette-icon">
										<PluginIcon iconDataUrl={item.iconDataUrl ?? null} />
									</span>
								{/if}
								<span class="plugin-palette-main">
									<span class="plugin-palette-label">{item.label}</span>
									<span class="plugin-palette-detail">{item.detail}</span>
								</span>
							</span>
							<span class="plugin-palette-cat">{item.category}</span>
						</button>
					{/each}
				{/if}
			</div>
		</div>
	</UiDialog>
{/if}

<style>
	@layer components {
		:global(.plugin-command-palette-dialog) {
			width: min(520px, 92vw);
		}
		.plugin-palette {
			display: flex;
			flex-direction: column;
			gap: 8px;
		}
		.plugin-palette-input {
			width: 100%;
		}
		.plugin-palette-list {
			display: flex;
			flex-direction: column;
			gap: 2px;
			max-height: 320px;
			overflow: auto;
		}
		.plugin-palette-item {
			display: flex;
			align-items: center;
			justify-content: space-between;
			gap: 10px;
			width: 100%;
			padding: 7px 10px;
			border: 1px solid transparent;
			border-radius: 4px;
			background: transparent;
			color: var(--ui-color-text);
			text-align: left;
			cursor: pointer;
		}
		.plugin-palette-item-active,
		.plugin-palette-item:hover {
			background: color-mix(in srgb, var(--ui-color-accent) 16%, transparent);
			border-color: var(--ui-color-accent);
		}
		.plugin-palette-leading {
			display: flex;
			align-items: center;
			gap: 8px;
			min-width: 0;
		}
		.plugin-palette-icon {
			display: inline-flex;
			align-items: center;
			justify-content: center;
			width: 1.15em;
			height: 1.15em;
			color: var(--ui-color-accent);
			flex: none;
		}
		.plugin-palette-icon :global(svg) {
			width: 100%;
			height: 100%;
		}
		.plugin-palette-main {
			display: flex;
			flex-direction: column;
			min-width: 0;
		}
		.plugin-palette-label {
			font-weight: 600;
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
		}
		.plugin-palette-detail {
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
			color: var(--ui-color-muted);
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
		}
		.plugin-palette-cat {
			flex: 0 0 auto;
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
			color: var(--ui-color-accent);
			padding: 1px 6px;
			border-radius: 999px;
			border: 1px solid var(--ui-color-border);
		}
		.plugin-palette-empty {
			padding: 16px 8px;
			text-align: center;
			color: var(--ui-color-muted);
		}
	}
</style>
