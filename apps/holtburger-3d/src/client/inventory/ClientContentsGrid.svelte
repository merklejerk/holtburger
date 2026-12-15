<script lang="ts">
	import ItemGridCell from "../widgets/ItemGridCell.svelte";
	import type { ItemCapacity } from "../widgets/item-capacity";
	import type { ItemCellLoadoutMarker } from "../widgets/item-cell-presentation";
	import type { UiIconDisplay } from "../widgets/ui-icon-repository";
	import type { ClientEntityFacts } from "../world/entity-mirror";
	import type { ClientContentsSection } from "./container-contents";
	interface Props {
		/** Grouped contents; this renderer owns no access or gesture policy. */
		readonly sections: readonly ClientContentsSection[];
		readonly pending: boolean;
		readonly selectedGuid: number | null;
		readonly capacities: ReadonlyMap<number, ItemCapacity>;
		readonly iconFor: (guid: number) => UiIconDisplay | undefined;
		readonly onSelectItem: (guid: number) => void;
		/** Consumer-owned quantity action hint, evaluated from the prepared item facts. */
		readonly quantityActionHint?: (item: ClientEntityFacts) => string | null;
		/** Player inventory supplies Main Pack; external roots keep their own name. */
		readonly rootLabel: string | null;
		/** Optional contextual dimming, owned by the inventory panel. */
		readonly dimItem?: (item: ClientEntityFacts) => boolean;
		/** Optional loadout badge metadata owned by the inventory panel. */
		readonly loadoutFor?: (guid: number) => ItemCellLoadoutMarker | null;
		/** Optional item hover identity for inventory-owned equipment affordances. */
		readonly onHoverItem?: (guid: number | null) => void;
		/** Inventory supplies the same context action for headers and pack-strip cells. */
		readonly onContainerContextMenu?: (event: MouseEvent, guid: number) => void;
		/** Explicit pack pickup appears only for external contents. */
		readonly onTakePack?: (guid: number) => void;
	}
	const {
		sections,
		pending,
		selectedGuid,
		capacities,
		iconFor,
		onSelectItem,
		quantityActionHint,
		rootLabel,
		dimItem,
		loadoutFor,
		onHoverItem,
		onContainerContextMenu,
		onTakePack,
	}: Props = $props();
	function itemName(item: ClientEntityFacts): string {
		return item.description.kind === "known"
			? item.description.name
			: "Loading item…";
	}
</script>

{#snippet cells(items: readonly ClientEntityFacts[])}
	<div class="contents-grid ui-item-grid">
		{#each items as item (item.guid)}
			<ItemGridCell
				itemGuid={item.guid}
				cooldown={item.description.kind === "known"
					? item.description.cooldown
					: null}
				display={iconFor(item.guid)}
				equipped={item.location.kind === "equipped"}
				loadout={loadoutFor?.(item.guid) ?? null}
				capacity={capacities.get(item.guid)}
				label={itemName(item)}
				quantityActionHint={quantityActionHint?.(item)}
				structure={item.description.kind === "known"
					? item.description.structure
					: null}
				count={item.description.kind === "known"
					? item.description.stackCount
					: null}
				selected={selectedGuid === item.guid}
				dimmed={dimItem?.(item) ?? false}
				disabled={pending || item.description.kind === "pending"}
				onselect={() => onSelectItem(item.guid)}
				onHoverChange={(hovered) => onHoverItem?.(hovered ? item.guid : null)}
			></ItemGridCell>
		{/each}
	</div>
{/snippet}

{#if pending}<p role="status">Updating contents…</p>{/if}
{#each sections as section (section.container.guid)}
	<section
		data-container-guid={section.container.guid}
		aria-label={section.rootSection && rootLabel !== null
			? rootLabel
			: itemName(section.container)}
	>
		<h3>
			<button
				type="button"
				class="contents-header ui-item-selection ui-hud-control"
				data-item-guid={section.container.guid}
				aria-pressed={selectedGuid === section.container.guid}
				disabled={pending || section.container.description.kind === "pending"}
				oncontextmenu={onContainerContextMenu === undefined
					? undefined
					: (event) => onContainerContextMenu(event, section.container.guid)}
				onclick={() => onSelectItem(section.container.guid)}
			>
				{section.rootSection && rootLabel !== null
					? rootLabel
					: itemName(section.container)}
				({section.items.length} / {section.container.storage.kind ===
				"container"
					? (section.container.storage.itemCapacity ?? "?")
					: "?"})
			</button>
			{#if !section.rootSection && onTakePack !== undefined}
				<button
					type="button"
					class="ui-button"
					disabled={pending || !section.container.canPickUp}
					onclick={() => onTakePack(section.container.guid)}>Take pack</button
				>
			{/if}
		</h3>
		{@render cells(section.items)}
		{#if section.packs.length > 0}
			<h4>Pack slots</h4>
			{@render cells(section.packs)}
		{/if}
		{#if section.unslotted.length > 0}
			<h4>Awaiting placement</h4>
			{@render cells(section.unslotted)}
		{/if}
		{#if section.container.storage.kind === "not-established" || section.container.storage.roster === "awaiting"}
			<p>Loading contents…</p>
		{:else if section.items.length + section.packs.length + section.unslotted.length === 0}
			<p>Empty</p>
		{/if}
	</section>
{/each}

<style>
	@layer components {
		section {
			flex: 0 0 auto;
		}
		/* The last pack owns the remaining pane area, including below its Empty label. */
		section:last-child {
			flex-grow: 1;
		}
		section + section {
			padding-top: var(--ui-inventory-section-gap);
		}
		h3,
		h4,
		p {
			margin: 0 0 8px;
		}
		h4,
		p {
			font-size: calc(var(--ui-font-size-body) * var(--ui-text-scale));
		}
		.contents-grid {
			margin-bottom: 8px;
		}
		.contents-header {
			width: 100%;
			text-align: left;
			overflow-wrap: anywhere;
		}
	}
</style>
