<script lang="ts">
	import type {
		PluginBuiltinIcon,
		PluginUiNode,
	} from "../../app/plugins/plugin-ui-contract";
	import PluginIcon from "../../app/plugins/PluginIcon.svelte";
	import { openPluginExternalUrl } from "../../app/plugins/plugins-transport";
	import UiTabPanel from "../../app/ui/UiTabPanel.svelte";
	import UiTabs from "../../app/ui/UiTabs.svelte";
	import ClientHudIcon, {
		type ClientHudIconName,
	} from "../hud/ClientHudIcon.svelte";
	import ClientWaypointText from "../world/ClientWaypointText.svelte";
	import PluginAcIcon from "./PluginAcIcon.svelte";
	import PluginCountdown from "./PluginCountdown.svelte";
	import PluginInputNode from "./PluginInputNode.svelte";
	import PluginNodeRenderer from "./PluginNodeRenderer.svelte";
	import { usePluginRenderContext } from "./plugin-render-context";
	import PluginTable from "./PluginTable.svelte";
	import "./plugin-ui.css";

	interface Props {
		readonly node: PluginUiNode;
		readonly idPrefix: string;
	}

	const { node, idPrefix }: Props = $props();
	const ctx = usePluginRenderContext();

	function toHudIconName(name: PluginBuiltinIcon): ClientHudIconName {
		if (name === "lock") return "locked";
		if (name === "unlock") return "unlocked";
		return name;
	}

	function pluginItemDropListener(
		element: HTMLElement,
		handler: (itemGuid: number) => void,
	): {
		update: (next: (itemGuid: number) => void) => void;
		destroy: () => void;
	} {
		let current = handler;
		const onDropEvent = (event: Event): void => {
			const detail = (event as CustomEvent<{ itemGuid?: unknown }>).detail;
			if (typeof detail?.itemGuid === "number") {
				current(detail.itemGuid);
			}
		};
		element.addEventListener("holtburger-plugin-item-drop", onDropEvent);
		return {
			update(next) {
				current = next;
			},
			destroy() {
				element.removeEventListener("holtburger-plugin-item-drop", onDropEvent);
			},
		};
	}

	function gapPx(gap: string | undefined): string {
		switch (gap) {
			case "none":
				return "0px";
			case "xs":
				return "4px";
			case "md":
				return "12px";
			case "lg":
				return "16px";
			case "sm":
			default:
				return "8px";
		}
	}

	function alignValue(align: string | undefined): string | undefined {
		switch (align) {
			case "start":
				return "flex-start";
			case "end":
				return "flex-end";
			case "center":
			case "stretch":
			case "baseline":
				return align;
			default:
				return undefined;
		}
	}

	function justifyValue(justify: string | undefined): string | undefined {
		switch (justify) {
			case "start":
				return "flex-start";
			case "end":
				return "flex-end";
			case "between":
				return "space-between";
			case "center":
				return "center";
			default:
				return undefined;
		}
	}
</script>

{#if node.kind === "col" || node.kind === "row"}
	<div
		class={node.kind === "col" ? "plugin-col" : "plugin-row"}
		style:gap={gapPx(node.gap)}
		style:align-items={alignValue(node.align)}
		style:justify-content={justifyValue(node.justify)}
		style:flex-wrap={node.wrap ? "wrap" : undefined}
	>
		{#each node.children as child, i (child.key !== undefined ? `k:${child.key}` : `i:${i}`)}
			<PluginNodeRenderer
				node={child}
				idPrefix={`${idPrefix}-${node.kind[0]}${i}`}
			/>
		{/each}
	</div>
{:else if node.kind === "grid"}
	<div
		class="plugin-grid"
		style:grid-template-columns={`repeat(${node.columns}, minmax(0, 1fr))`}
		style:gap={gapPx(node.gap)}
	>
		{#each node.children as child, i (child.key !== undefined ? `k:${child.key}` : `i:${i}`)}
			<PluginNodeRenderer node={child} idPrefix={`${idPrefix}-g${i}`} />
		{/each}
	</div>
{:else if node.kind === "scroll"}
	<div
		class="plugin-scroll"
		style:max-height={node.maxHeight !== undefined
			? `${node.maxHeight}px`
			: undefined}
	>
		{#each node.children as child, i (child.key !== undefined ? `k:${child.key}` : `i:${i}`)}
			<PluginNodeRenderer node={child} idPrefix={`${idPrefix}-s${i}`} />
		{/each}
	</div>
{:else if node.kind === "split"}
	{@const ratio = node.ratio ?? 0.5}
	<div
		class="plugin-split"
		class:plugin-split-vertical={node.direction === "vertical"}
	>
		<div class="plugin-split-pane" style:flex={`${ratio} 1 0`}>
			<PluginNodeRenderer node={node.first} idPrefix={`${idPrefix}-a`} />
		</div>
		<div class="plugin-split-pane" style:flex={`${1 - ratio} 1 0`}>
			<PluginNodeRenderer node={node.second} idPrefix={`${idPrefix}-b`} />
		</div>
	</div>
{:else if node.kind === "divider"}
	<hr class="plugin-divider" />
{:else if node.kind === "tabs"}
	{@const tabItems = node.tabs.map((tab) => ({
		value: tab.id,
		label: tab.label,
		id: `${idPrefix}-tab-${tab.id}`,
		panelId: `${idPrefix}-panel-${tab.id}`,
	}))}
	<div class="plugin-tabs-wrap ui-tabbed-panel">
		<UiTabs
			label="Plugin sections"
			tabs={tabItems}
			selected={node.active}
			onSelect={(value) => {
				if (node.onChange !== undefined) ctx.onAction(node.onChange, value);
			}}
		/>
		{#each node.tabs as tab (tab.id)}
			<UiTabPanel
				id={`${idPrefix}-panel-${tab.id}`}
				labelledBy={`${idPrefix}-tab-${tab.id}`}
				active={node.active === tab.id}
				scroll={false}
			>
				<PluginNodeRenderer
					node={tab.body}
					idPrefix={`${idPrefix}-tb-${tab.id}`}
				/>
			</UiTabPanel>
		{/each}
	</div>
{:else if node.kind === "text"}
	{@const onSelectEntity = ctx.onSelectEntity()}
	{@const onSetWaypoint = ctx.onSetWaypoint()}
	{#if node.externalUrl !== undefined}
		{@const externalUrl = node.externalUrl}
		<button
			type="button"
			class="ui-inline-button"
			class:plugin-text-bold={node.bold}
			class:ui-mono={node.mono}
			title={externalUrl}
			onclick={() =>
				void openPluginExternalUrl(externalUrl).catch((error: unknown) => {
					console.error("Failed to open plugin external URL:", error);
				})}>{node.text}</button
		>
	{:else if node.entityGuid !== undefined && onSelectEntity !== undefined}
		{@const entityGuid = node.entityGuid}
		<button
			type="button"
			class="ui-inline-button"
			class:plugin-text-bold={node.bold}
			class:ui-mono={node.mono}
			onclick={() => onSelectEntity(entityGuid)}>{node.text}</button
		>
	{:else if node.parseCoords && onSetWaypoint !== undefined}
		<span
			class="plugin-text"
			class:plugin-text-bold={node.bold}
			class:ui-mono={node.mono}
			data-tone={node.tone ?? "default"}
		>
			<ClientWaypointText text={node.text} interactive={true} {onSetWaypoint} />
		</span>
	{:else}
		<span
			class="plugin-text"
			class:plugin-text-bold={node.bold}
			class:ui-mono={node.mono}
			data-tone={node.tone ?? "default"}>{node.text}</span
		>
	{/if}
{:else if node.kind === "badge"}
	<span class="plugin-badge" data-tone={node.tone ?? "default"}
		>{node.text}</span
	>
{:else if node.kind === "progress"}
	{@const pct = Math.max(0, Math.min(100, (node.value / node.max) * 100))}
	<div class="plugin-progress" data-tone={node.tone ?? "accent"}>
		{#if node.label !== undefined}
			<div class="plugin-progress-header">
				<span>{node.label}</span>
				<span class="plugin-progress-pct">{pct.toFixed(0)}%</span>
			</div>
		{/if}
		<div class="plugin-progress-track">
			<div
				class="plugin-progress-fill"
				style:width={`${pct.toFixed(1)}%`}
			></div>
		</div>
	</div>
{:else if node.kind === "countdown"}
	<PluginCountdown
		endsAtMs={node.endsAtMs}
		durationMs={node.durationMs}
		label={node.label}
		expiredText={node.expiredText}
		tone={node.tone}
		active={ctx.visible()}
	/>
{:else if node.kind === "ac-icon"}
	<PluginAcIcon
		icons={ctx.icons()}
		spells={ctx.spells()}
		spellId={node.spellId}
		iconId={node.iconId}
		itemType={node.itemType}
		underlayId={node.underlayId}
		overlayId={node.overlayId}
		uiEffects={node.uiEffects}
		size={node.size}
		title={node.title}
	/>
{:else if node.kind === "button"}
	{@const iconOnly = node.icon !== undefined && node.label === undefined}
	{@const accessibleLabel =
		node.label === undefined ? (node.title ?? node.onClick) : undefined}
	<button
		type="button"
		class="ui-button plugin-button"
		class:ui-icon-button={iconOnly}
		class:plugin-button-icon-only={iconOnly}
		data-variant={node.variant ?? "default"}
		title={node.title}
		aria-label={accessibleLabel}
		disabled={node.disabled}
		onclick={() => ctx.onAction(node.onClick, node.payload)}
	>
		{#if node.icon !== undefined}
			{#if node.icon.kind === "builtin"}
				<span class="plugin-button-glyph" aria-hidden="true">
					<ClientHudIcon name={toHudIconName(node.icon.name)} />
				</span>
			{:else if node.icon.kind === "custom"}
				<span class="plugin-button-glyph" aria-hidden="true">
					<PluginIcon
						iconDataUrl={ctx.customIcons()?.[node.icon.name] ?? null}
					/>
				</span>
			{:else}
				<PluginAcIcon
					icons={ctx.icons()}
					spells={ctx.spells()}
					spellId={node.icon.spellId}
					iconId={node.icon.iconId}
					itemType={node.icon.itemType}
					underlayId={node.icon.underlayId}
					overlayId={node.icon.overlayId}
					uiEffects={node.icon.uiEffects}
					size={node.icon.size ?? (iconOnly ? 20 : 16)}
				/>
			{/if}
		{/if}
		{#if node.label !== undefined}
			<span>{node.label}</span>
		{/if}
	</button>
{:else if node.kind === "toggle"}
	<label class="ui-checkbox plugin-toggle">
		<input
			type="checkbox"
			checked={node.checked}
			disabled={node.disabled}
			onchange={(e) => ctx.onAction(node.onChange, e.currentTarget.checked)}
		/>
		<span>{node.label}</span>
	</label>
{:else if node.kind === "select"}
	<label class="plugin-field">
		{#if node.label !== undefined}
			<span class="plugin-field-label">{node.label}</span>
		{/if}
		<select
			class="ui-input plugin-select"
			value={node.value}
			disabled={node.disabled}
			onchange={(e) => ctx.onAction(node.onChange, e.currentTarget.value)}
		>
			{#each node.options as opt (opt.value)}
				<option value={opt.value}>{opt.label}</option>
			{/each}
		</select>
	</label>
{:else if node.kind === "input"}
	<PluginInputNode
		label={node.label}
		value={node.value}
		placeholder={node.placeholder}
		inputKind={node.inputKind}
		disabled={node.disabled}
		onChange={node.onChange}
		onSubmit={node.onSubmit}
		onAction={ctx.onAction}
	/>
{:else if node.kind === "table"}
	{@const onRowClickAction = node.onRowClick}
	<PluginTable
		columns={node.columns}
		rows={node.rows}
		searchable={node.searchable}
		searchPlaceholder={node.searchPlaceholder}
		emptyText={node.emptyText}
		defaultSort={node.defaultSort}
		active={ctx.visible()}
		onRowClick={onRowClickAction !== undefined
			? (rowId) => ctx.onAction(onRowClickAction, rowId)
			: undefined}
		onSelectEntity={ctx.onSelectEntity()}
	/>
{:else if node.kind === "item-drop-slot"}
	{@const onClearAction = node.onClear}
	<div
		class="plugin-item-drop"
		data-plugin-drop-slot={node.onDrop}
		use:pluginItemDropListener={(itemGuid) =>
			ctx.onAction(node.onDrop, { itemGuid })}
	>
		{#if node.label !== undefined}
			<span class="plugin-field-label">{node.label}</span>
		{/if}
		<div class="plugin-item-drop-body">
			{#if node.iconId !== undefined && node.iconId !== null}
				<PluginAcIcon icons={ctx.icons()} iconId={node.iconId} size={28} />
			{/if}
			<span class="plugin-item-drop-text">
				{node.itemName ??
					(node.itemGuid !== undefined && node.itemGuid !== null
						? `Item #${node.itemGuid}`
						: (node.placeholder ?? "Drop item here"))}
			</span>
			{#if node.itemGuid !== undefined && node.itemGuid !== null && onClearAction !== undefined}
				<button
					type="button"
					class="ui-button plugin-item-drop-clear"
					onclick={(e) => {
						e.stopPropagation();
						ctx.onAction(onClearAction);
					}}>Clear</button
				>
			{/if}
		</div>
	</div>
{/if}

<style>
	@layer components {
		.plugin-col {
			display: flex;
			flex-direction: column;
			min-width: 0;
			min-height: 0;
		}
		.plugin-row {
			display: flex;
			flex-direction: row;
			min-width: 0;
		}
		.plugin-grid {
			display: grid;
			min-width: 0;
		}
		.plugin-scroll {
			display: flex;
			flex-direction: column;
			gap: 6px;
			overflow: auto;
			min-height: 0;
			flex: 1 1 auto;
		}
		.plugin-split {
			display: flex;
			flex-direction: row;
			gap: 8px;
			min-height: 0;
			flex: 1 1 auto;
		}
		.plugin-split-vertical {
			flex-direction: column;
		}
		.plugin-split-pane {
			min-width: 0;
			min-height: 0;
			display: flex;
			flex-direction: column;
		}
		.plugin-divider {
			border: none;
			border-top: 1px solid
				color-mix(in srgb, var(--ui-color-border) 60%, transparent);
			margin: 2px 0;
			width: 100%;
		}
		.plugin-tabs-wrap {
			display: flex;
			flex-direction: column;
			flex: 1 1 auto;
			min-height: 0;
		}
		.plugin-text {
			color: var(--ui-color-text);
			overflow-wrap: anywhere;
		}
		.plugin-text[data-tone="muted"] {
			color: var(--ui-color-muted);
		}
		.plugin-text[data-tone="accent"] {
			color: var(--ui-color-accent);
		}
		.plugin-text[data-tone="info"] {
			color: var(--ui-color-info);
		}
		.plugin-text[data-tone="success"] {
			color: var(--ui-color-success);
		}
		.plugin-text[data-tone="warn"] {
			color: var(--ui-color-warning);
		}
		.plugin-text[data-tone="error"] {
			color: var(--ui-color-danger);
		}
		.plugin-text-bold {
			font-weight: 700;
		}
		.plugin-progress {
			display: flex;
			flex-direction: column;
			gap: 3px;
			flex: 1 1 auto;
			min-width: 0;
		}
		.plugin-progress-header {
			display: flex;
			justify-content: space-between;
			gap: 8px;
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
		}
		.plugin-progress-pct {
			font-variant-numeric: tabular-nums;
			color: var(--ui-color-muted);
		}
		.plugin-progress-track {
			height: 7px;
			border-radius: 3px;
			background: color-mix(in srgb, var(--ui-color-border) 45%, transparent);
			overflow: hidden;
		}
		.plugin-progress-fill {
			height: 100%;
			background: var(--ui-color-accent);
		}
		.plugin-progress[data-tone="info"] .plugin-progress-fill {
			background: var(--ui-color-info);
		}
		.plugin-progress[data-tone="success"] .plugin-progress-fill {
			background: var(--ui-color-success);
		}
		.plugin-progress[data-tone="warn"] .plugin-progress-fill {
			background: var(--ui-color-warning);
		}
		.plugin-progress[data-tone="error"] .plugin-progress-fill {
			background: var(--ui-color-danger);
		}
		.plugin-button {
			display: inline-flex;
			align-items: center;
			justify-content: center;
			gap: 5px;
		}
		.plugin-button-icon-only {
			min-width: var(--ui-icon-action-size);
			min-height: var(--ui-icon-action-size);
			padding: var(--ui-icon-action-padding);
			flex: none;
		}
		.plugin-button-glyph {
			display: inline-flex;
			align-items: center;
			justify-content: center;
			width: 1em;
			height: 1em;
			flex: none;
		}
		.plugin-button-icon-only .plugin-button-glyph {
			width: calc(
				var(--ui-icon-action-size) - 2 * var(--ui-icon-action-padding)
			);
			height: calc(
				var(--ui-icon-action-size) - 2 * var(--ui-icon-action-padding)
			);
		}
		.plugin-button-glyph :global(svg),
		.plugin-button-glyph :global(.plugin-mask-icon) {
			width: 100%;
			height: 100%;
		}
		.plugin-button[data-variant="primary"] {
			border-color: var(--ui-color-accent);
			color: var(--ui-color-accent);
		}
		.plugin-button[data-variant="danger"] {
			border-color: var(--ui-color-danger);
			color: var(--ui-color-danger);
		}
		.plugin-button[data-variant="ghost"] {
			background: transparent;
			border-color: transparent;
		}
		.plugin-toggle {
			cursor: pointer;
			user-select: none;
		}
		.plugin-select {
			min-width: 0;
		}
		.plugin-item-drop {
			display: flex;
			flex-direction: column;
			gap: 4px;
			padding: 8px;
			border-radius: 4px;
			border: 1px dashed var(--ui-color-border);
			background: color-mix(in srgb, var(--ui-color-surface) 70%, transparent);
		}
		.plugin-item-drop:global([data-inventory-drop="accepted"]) {
			border-color: var(--ui-color-accent);
			background: color-mix(in srgb, var(--ui-color-accent) 14%, transparent);
		}
		.plugin-item-drop-body {
			display: flex;
			align-items: center;
			gap: 8px;
		}
		.plugin-item-drop-text {
			flex: 1 1 auto;
			min-width: 0;
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
		}
		.plugin-item-drop-clear {
			flex: 0 0 auto;
		}
	}
</style>
