<script lang="ts">
	import type {
		PluginTableCellValue,
		PluginTableColumn,
		PluginTableRow,
	} from "../../app/plugins/plugin-ui-contract";
	import { openPluginExternalUrl } from "../../app/plugins/plugins-transport";
	import PluginCountdown from "./PluginCountdown.svelte";
	import "./plugin-ui.css";

	interface Props {
		readonly columns: readonly PluginTableColumn[];
		readonly rows: readonly PluginTableRow[];
		readonly searchable?: boolean;
		readonly searchPlaceholder?: string;
		readonly emptyText?: string;
		readonly defaultSort?: {
			readonly key: string;
			readonly direction: "asc" | "desc";
		};
		readonly active?: boolean;
		readonly onRowClick?: (rowId: string) => void;
		readonly onSelectEntity?: (guid: number) => void;
	}

	const {
		columns,
		rows,
		searchable = false,
		searchPlaceholder = "Filter rows…",
		emptyText = "No matching entries.",
		defaultSort,
		active = true,
		onRowClick,
		onSelectEntity,
	}: Props = $props();

	let searchQuery = $state("");
	let userSortKey = $state<string | null>(null);
	let userSortDir = $state<"asc" | "desc" | null>(null);

	const sortKey = $derived(userSortKey ?? defaultSort?.key ?? null);
	const sortDir = $derived(userSortDir ?? defaultSort?.direction ?? "asc");

	function cellSortPrimitive(
		value: PluginTableCellValue | undefined,
	): string | number {
		if (value === undefined || value === null) return "";
		if (typeof value === "number") return value;
		if (typeof value === "boolean") return value ? 1 : 0;
		if (typeof value === "string") return value.toLowerCase();
		if (value.endsAtMs !== undefined) return value.endsAtMs;
		return value.text.toLowerCase();
	}

	function cellSearchText(value: PluginTableCellValue | undefined): string {
		if (value === undefined || value === null) return "";
		if (typeof value === "object") return value.text;
		return String(value);
	}

	function toggleSort(column: PluginTableColumn): void {
		if (!column.sortable) return;
		if (sortKey === column.key) {
			userSortKey = column.key;
			userSortDir = sortDir === "asc" ? "desc" : "asc";
		} else {
			userSortKey = column.key;
			userSortDir = "asc";
		}
	}

	const visibleRows = $derived.by(() => {
		const needle = searchQuery.trim().toLowerCase();
		let list =
			needle === ""
				? rows.slice()
				: rows.filter((row) =>
						columns.some((col) =>
							cellSearchText(row.cells[col.key]).toLowerCase().includes(needle),
						),
					);
		if (sortKey !== null) {
			const key = sortKey;
			const factor = sortDir === "asc" ? 1 : -1;
			list.sort((a, b) => {
				const va = cellSortPrimitive(a.cells[key]);
				const vb = cellSortPrimitive(b.cells[key]);
				if (typeof va === "number" && typeof vb === "number") {
					return (va - vb) * factor;
				}
				return String(va).localeCompare(String(vb)) * factor;
			});
		}
		return list;
	});
</script>

<div class="plugin-table-wrap">
	{#if searchable}
		<div class="plugin-table-search">
			<input
				class="ui-input plugin-table-search-input"
				type="search"
				bind:value={searchQuery}
				placeholder={searchPlaceholder}
				aria-label={searchPlaceholder}
			/>
			<span class="plugin-table-count">{visibleRows.length}/{rows.length}</span>
		</div>
	{/if}
	<div class="plugin-table-scroll">
		<table class="plugin-table">
			<thead>
				<tr>
					{#each columns as col (col.key)}
						<th
							style:width={col.width !== undefined
								? `${col.width}px`
								: undefined}
							style:text-align={col.align ?? "left"}
						>
							{#if col.sortable}
								<button
									type="button"
									class="plugin-table-sort"
									onclick={() => toggleSort(col)}
								>
									<span>{col.label}</span>
									{#if sortKey === col.key}
										<span
											class="plugin-table-sort-indicator"
											aria-hidden="true"
										>
											{sortDir === "asc" ? "▲" : "▼"}
										</span>
									{/if}
								</button>
							{:else}
								{col.label}
							{/if}
						</th>
					{/each}
				</tr>
			</thead>
			<tbody>
				{#if visibleRows.length === 0}
					<tr>
						<td class="plugin-table-empty" colspan={columns.length}
							>{emptyText}</td
						>
					</tr>
				{:else}
					{#each visibleRows as row (row.id)}
						<tr
							class:plugin-table-row-clickable={onRowClick !== undefined}
							onclick={() => onRowClick?.(row.id)}
						>
							{#each columns as col (col.key)}
								{@const cell = row.cells[col.key]}
								<td style:text-align={col.align ?? "left"}>
									{#if cell === undefined || cell === null}
										<span class="plugin-cell-muted">—</span>
									{:else if typeof cell === "object"}
										{#if cell.endsAtMs !== undefined}
											<PluginCountdown
												endsAtMs={cell.endsAtMs}
												tone={cell.tone}
												compact
												{active}
											/>
										{:else if cell.externalUrl !== undefined}
											{@const externalUrl = cell.externalUrl}
											<button
												type="button"
												class="ui-inline-button"
												title={externalUrl}
												onclick={(e) => {
													e.stopPropagation();
													void openPluginExternalUrl(externalUrl).catch(
														(error: unknown) => {
															console.error(
																"Failed to open plugin external URL:",
																error,
															);
														},
													);
												}}>{cell.text}</button
											>
										{:else if cell.entityGuid !== undefined && onSelectEntity !== undefined}
											{@const entityGuid = cell.entityGuid}
											<button
												type="button"
												class="ui-inline-button"
												onclick={(e) => {
													e.stopPropagation();
													onSelectEntity(entityGuid);
												}}>{cell.text}</button
											>
										{:else if col.kind === "badge"}
											<span
												class="plugin-badge"
												data-tone={cell.tone ?? "default"}>{cell.text}</span
											>
										{:else}
											<span
												class="plugin-cell-text"
												data-tone={cell.tone ?? "default"}>{cell.text}</span
											>
										{/if}
									{:else if col.kind === "countdown" && typeof cell === "number"}
										<PluginCountdown endsAtMs={cell} compact {active} />
									{:else if col.kind === "badge"}
										<span class="plugin-badge" data-tone="default"
											>{String(cell)}</span
										>
									{:else}
										{String(cell)}
									{/if}
								</td>
							{/each}
						</tr>
					{/each}
				{/if}
			</tbody>
		</table>
	</div>
</div>

<style>
	@layer components {
		.plugin-table-wrap {
			display: flex;
			flex-direction: column;
			gap: 6px;
			min-height: 0;
			flex: 1 1 auto;
		}
		.plugin-table-search {
			display: flex;
			align-items: center;
			gap: 8px;
		}
		.plugin-table-search-input {
			flex: 1 1 auto;
			min-width: 0;
		}
		.plugin-table-count {
			color: var(--ui-color-muted);
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
			font-variant-numeric: tabular-nums;
			white-space: nowrap;
		}
		.plugin-table-scroll {
			flex: 1 1 auto;
			min-height: 0;
			overflow: auto;
			border: 1px solid
				color-mix(in srgb, var(--ui-color-border) 55%, transparent);
			border-radius: 4px;
		}
		.plugin-table {
			width: 100%;
			border-collapse: collapse;
			font-size: calc(var(--ui-font-size-micro) * var(--ui-text-scale));
		}
		.plugin-table thead th {
			position: sticky;
			top: 0;
			background: var(--ui-color-well);
			border-bottom: 1px solid var(--ui-color-border);
			padding: 5px 8px;
			font-weight: 600;
			color: var(--ui-color-muted);
			z-index: 1;
		}
		.plugin-table tbody td {
			padding: 4px 8px;
			border-bottom: 1px solid
				color-mix(in srgb, var(--ui-color-border) 30%, transparent);
			vertical-align: middle;
		}
		.plugin-table-row-clickable {
			cursor: pointer;
		}
		.plugin-table-row-clickable:hover {
			background: color-mix(in srgb, var(--ui-color-accent) 12%, transparent);
		}
		.plugin-table-sort {
			background: none;
			border: none;
			color: inherit;
			font: inherit;
			padding: 0;
			cursor: pointer;
			display: inline-flex;
			align-items: center;
			gap: 4px;
		}
		.plugin-table-sort-indicator {
			color: var(--ui-color-accent);
			font-size: 0.75em;
		}
		.plugin-table-empty {
			text-align: center;
			padding: 16px 8px;
			color: var(--ui-color-muted);
		}
		.plugin-cell-muted {
			color: var(--ui-color-muted);
		}
		.plugin-cell-text[data-tone="info"] {
			color: var(--ui-color-info);
		}
		.plugin-cell-text[data-tone="success"] {
			color: var(--ui-color-success);
		}
		.plugin-cell-text[data-tone="warn"] {
			color: var(--ui-color-warning);
		}
		.plugin-cell-text[data-tone="error"] {
			color: var(--ui-color-danger);
		}
		.plugin-cell-text[data-tone="accent"] {
			color: var(--ui-color-accent);
		}
		.plugin-cell-text[data-tone="muted"] {
			color: var(--ui-color-muted);
		}
	}
</style>
