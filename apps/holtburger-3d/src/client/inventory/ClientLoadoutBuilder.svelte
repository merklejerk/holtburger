<script lang="ts">
	import { onMount } from "svelte";
	import ActionBadgeDropdown from "../hud/ActionBadgeDropdown.svelte";
	import ClientHudIcon from "../hud/ClientHudIcon.svelte";
	import ClientHudWindow from "../hud/ClientHudWindow.svelte";
	import EquipmentSlotIcon from "./EquipmentSlotIcon.svelte";
	import CantripBorderSpecular from "../widgets/CantripBorderSpecular.svelte";
	import ItemCellVisual from "../widgets/ItemCellVisual.svelte";
	import { itemCellPresentation } from "../widgets/item-cell-presentation";
	import { startUiIconDisplay } from "../widgets/ui-icon-display";
	import type { UiIconDisplay } from "../widgets/ui-icon-repository";
	import type { ClientInventoryState } from "./inventory-state";
	import { EQUIPMENT_SLOTS_BY_GROUP } from "./inventory-equipment";
	import {
		ACTION_BADGE_ICONS,
		type ActionBadgeIcon,
	} from "../hud/action-badge";
	import type { ActionCellAddress } from "../hud/action-bar-state";
	import {
		assignLoadoutSlot,
		canAssignLoadoutSlot,
		clearLoadoutSlot,
		loadoutActionContentSchema,
		loadoutContentEquals,
		loadoutTooltip,
		mergeRecapturedBindings,
		type LoadoutActionContent,
		type LoadoutBinding,
		type LoadoutCapture,
		type LoadoutDraft,
		type EquipmentSlotMask,
	} from "./loadout";
	import type { ClientItemDrag } from "./item-drag";
	import { useItemCantrips } from "../widgets/item-cantrips";
	import type {
		ClientHudPlacement,
		ClientHudViewport,
	} from "../hud/hud-layout";
	import {
		CLIENT_LOADOUT_BUILDER_TUNING,
		CLIENT_TUNING,
	} from "../settings/tuning";
	import { useAppInputPolicy } from "../../lib/input/app-input-policy-context";

	const EMPTY_DRAFT_ITEMS: ReadonlySet<number> = new Set();
	const itemCantrips = useItemCantrips();

	interface Props {
		/** Opening draft; null hides the retained window and discards unplaced edits. */
		capture: LoadoutDraft | null;
		/** Session icon repository; only current draft item identities acquire display leases. */
		inventory: ClientInventoryState;
		/** Existing gesture owner handles action-cell drag placement and cancellation. */
		owner: ClientItemDrag | null;
		/** Existing HUD viewport constrains this retained window. */
		viewport: ClientHudViewport;
		/** Bind or update the validated loadout on its target action cell and close. */
		onSave: (target: ActionCellAddress, content: LoadoutActionContent) => void;
		/** Capture a fresh snapshot of currently equipped gear on user request. */
		onRecapture: () => LoadoutCapture;
		/** Close or successful placement discards unsaved edits. */
		onClose: () => void;
		/** Publishes item GUIDs currently assigned to included slots while open. */
		onDraftItemsChange?: (items: ReadonlySet<number>) => void;
	}
	let {
		capture,
		inventory,
		owner,
		viewport,
		onSave,
		onRecapture,
		onClose,
		onDraftItemsChange,
	}: Props = $props();
	const { keyboard } = useAppInputPolicy();
	let scrollContainer = $state<HTMLDivElement | null>(null);
	let name = $state("");
	let icon = $state<ActionBadgeIcon>(ACTION_BADGE_ICONS[0]);
	let bindings = $state<readonly LoadoutBinding[]>([]);
	let included = $state<ReadonlySet<EquipmentSlotMask>>(new Set());
	let recaptureNotice = $state<string | null>(null);
	let displays = $state<ReadonlyMap<number, UiIconDisplay>>(new Map());
	let presentItems = $state<ReadonlySet<number>>(new Set());
	let placement = $state<ClientHudPlacement>({
		horizontal: { alignment: "center", offset: 0 },
		vertical: { alignment: "center", offset: 0 },
		preferredWidth: CLIENT_LOADOUT_BUILDER_TUNING.width,
		preferredHeight: CLIENT_LOADOUT_BUILDER_TUNING.height,
	});
	$effect(() => {
		recaptureNotice = null;
		if (capture === null) {
			name = "";
			bindings = [];
			included = new Set();
			return;
		}
		name = capture.name;
		icon = capture.icon;
		bindings = capture.bindings;
		included = new Set(capture.included);
	});
	$effect(() => {
		const activeBindings = capture === null ? null : bindings;
		displays = new Map();
		presentItems = new Set();
		if (activeBindings === null) return;
		const snapshot = inventory.readItems();
		const present = new Set<number>();
		const keys = new Map(
			activeBindings.flatMap((binding) => {
				if (binding.item === null) return [];
				if (snapshot.items.has(binding.item)) present.add(binding.item);
				const key = snapshot.iconKeys.get(binding.item);
				return key === undefined ? [] : [[binding.item, key] as const];
			}),
		);
		presentItems = present;
		const display = startUiIconDisplay({
			repository: inventory.icons,
			intervalMs: CLIENT_TUNING.inventory.displayIntervalMs,
			read: () => activeBindings,
			keys: () => keys.values(),
			publish: (_, images) => {
				displays = new Map(
					[...keys].flatMap(([item, key]) => {
						const image = images.get(key);
						return image === undefined ? [] : [[item, image] as const];
					}),
				);
			},
		});
		return () => display.destroy();
	});
	const content = $derived.by(() => {
		const parsed = loadoutActionContentSchema.safeParse({
			kind: "loadout",
			name,
			icon,
			bindings: bindings.filter((binding) => included.has(binding.slot)),
		});
		return parsed.success ? parsed.data : null;
	});
	const hasChanges = $derived(
		capture !== null &&
			content !== null &&
			(capture.saved === null || !loadoutContentEquals(content, capture.saved)),
	);
	$effect(() => {
		if (capture === null) {
			onDraftItemsChange?.(EMPTY_DRAFT_ITEMS);
			return;
		}
		const active = new Set<number>();
		for (const binding of bindings) {
			if (binding.item !== null && included.has(binding.slot)) {
				active.add(binding.item);
			}
		}
		onDraftItemsChange?.(active);
	});
	onMount(() => () => onDraftItemsChange?.(EMPTY_DRAFT_ITEMS));
	$effect(() => {
		if (owner === null || capture === null || scrollContainer === null) return;
		return owner.registerLoadoutDropTarget(scrollContainer, {
			accepts: (slot, itemGuid) =>
				canAssignLoadoutSlot(inventory.readItem(itemGuid), slot),
			assign: (slot, itemGuid) => {
				const item = inventory.readItem(itemGuid);
				if (item === undefined) return;
				const next = assignLoadoutSlot({ bindings, included }, slot, item);
				bindings = next.bindings;
				included = next.included;
				recaptureNotice = null;
			},
		});
	});
	function toggle(slot: EquipmentSlotMask, checked: boolean) {
		const next = new Set(included);
		if (checked) next.add(slot);
		else next.delete(slot);
		included = next;
	}
	function toggleGroup(
		slots: readonly { readonly mask: EquipmentSlotMask }[],
		checked: boolean,
	) {
		const next = new Set(included);
		for (const slot of slots) {
			if (checked) next.add(slot.mask);
			else next.delete(slot.mask);
		}
		included = next;
	}
	function recaptureSlots(slots: ReadonlySet<EquipmentSlotMask>) {
		if (slots.size === 0) return;
		const fresh = onRecapture();
		if (fresh.kind === "unavailable") {
			recaptureNotice = fresh.reason;
			return;
		}
		recaptureNotice = null;
		bindings = mergeRecapturedBindings(bindings, fresh.bindings, slots);
	}
	function clearSlot(slot: EquipmentSlotMask) {
		bindings = clearLoadoutSlot(bindings, slot);
	}
	function submit(event: SubmitEvent) {
		event.preventDefault();
		if (
			capture === null ||
			capture.target === null ||
			content === null ||
			!hasChanges
		)
			return;
		onSave(capture.target, content);
	}
</script>

<ClientHudWindow
	title={capture?.mode === "edit" ? "Edit loadout" : "Create loadout"}
	icon="loadout"
	{placement}
	{viewport}
	visible={capture !== null}
	{onClose}
	minWidth={CLIENT_LOADOUT_BUILDER_TUNING.minimumWidth}
	minHeight={CLIENT_LOADOUT_BUILDER_TUNING.minimumHeight}
	onPlacementChange={(next) => (placement = next)}
>
	<form
		class="loadout-builder ui-body"
		data-loadout-builder
		onsubmit={submit}
		use:keyboard.scope={{ nativeControls: true, keydown: () => false }}
	>
		<div class="loadout-scroll" data-loadout-scroll bind:this={scrollContainer}>
			{#each EQUIPMENT_SLOTS_BY_GROUP as group (group.id)}
				{@const includedCount = group.slots.filter((slot) =>
					included.has(slot.mask),
				).length}
				{@const allIncluded = includedCount === group.slots.length}
				{@const someIncluded = includedCount > 0 && !allIncluded}
				<section
					class="loadout-group"
					data-loadout-group={group.id}
					aria-label={group.label}
				>
					<div class="loadout-group-header">
						<label class="ui-checkbox loadout-group-toggle">
							<input
								type="checkbox"
								checked={allIncluded}
								indeterminate={someIncluded}
								aria-label={`Include all ${group.label}`}
								onchange={() => toggleGroup(group.slots, !allIncluded)}
							/>
							<span>{group.label}</span>
						</label>
						<div class="loadout-group-tools">
							<button
								type="button"
								class="ui-button ui-icon-button loadout-group-recapture"
								aria-label={`Recapture ${group.label}`}
								title={`Recapture ${group.label} from equipped`}
								onclick={() =>
									recaptureSlots(new Set(group.slots.map((slot) => slot.mask)))}
							>
								<ClientHudIcon name="download" />
							</button>
							<span class="ui-muted loadout-group-count"
								>{includedCount}/{group.slots.length}</span
							>
						</div>
					</div>
					<div class="loadout-slots ui-item-grid">
						{#each group.slots as slot (slot.mask)}
							{@const binding = bindings.find(
								(candidate) => candidate.slot === slot.mask,
							)}
							{@const isIncluded = included.has(slot.mask)}
							{@const hasItem = binding?.item != null}
							{@const missing =
								binding?.item != null && !presentItems.has(binding.item)}
							{@const label = `${slot.label}\n${
								binding?.item == null
									? "Empty (unequip)"
									: missing
										? `${binding.name} (not in inventory)`
										: binding.name
							}`}
							{@const cantripTier = itemCantrips.tierFor(binding?.item ?? null)}
							<div class="loadout-slot" data-included={isIncluded}>
								<div class="loadout-slot-heading" title={slot.label}>
									<EquipmentSlotIcon {slot} /><input
										type="checkbox"
										aria-label={`Include ${slot.label}`}
										checked={isIncluded}
										onchange={(event) =>
											toggle(slot.mask, event.currentTarget.checked)}
									/>
								</div>
								<button
									type="button"
									class="ui-item-cell ui-hud-control loadout-item-cell"
									data-loadout-slot={slot.mask}
									data-item-guid={binding?.item ?? undefined}
									data-empty={!hasItem}
									data-included={isIncluded}
									data-missing={missing}
									data-cantrip-tier={cantripTier}
									title=""
									data-ui-tooltip={label}
									aria-label={label}
									onclick={() => toggle(slot.mask, !isIncluded)}
								>
									{#if binding !== undefined && binding.item !== null && !missing}
										<ItemCellVisual
											display={displays.get(binding.item)}
											presentation={itemCellPresentation({
												label,
												count: null,
												structure: null,
												capacity: null,
												equipped: false,
											})}
										/>
									{:else}<EquipmentSlotIcon {slot} />{/if}
									<CantripBorderSpecular tier={cantripTier} />
								</button>
								<div class="loadout-slot-actions">
									<button
										type="button"
										class="ui-icon-button loadout-slot-action"
										aria-label={`Recapture ${slot.label}`}
										title={`Recapture ${slot.label} from equipped`}
										onclick={() => recaptureSlots(new Set([slot.mask]))}
									>
										<ClientHudIcon name="download" />
									</button>
									{#if hasItem}
										<button
											type="button"
											class="ui-icon-button loadout-slot-action loadout-slot-clear"
											aria-label={`Clear ${slot.label}`}
											title={`Clear ${slot.label} to empty`}
											onclick={() => clearSlot(slot.mask)}
										>
											<ClientHudIcon name="remove" />
										</button>
									{/if}
								</div>
							</div>
						{/each}
					</div>
				</section>
			{/each}
		</div>
		<div class="loadout-footer">
			<div class="loadout-result">
				<div class="loadout-result-details">
					<input
						class="ui-input"
						aria-label="Loadout name"
						placeholder="Loadout name (optional)"
						bind:value={name}
					/>
					{#if capture?.target === null}
						<span>Drag the icon onto an action cell to save.</span>
					{/if}
				</div>
				<ActionBadgeDropdown
					kind="loadout"
					{icon}
					ariaLabel="Choose loadout badge"
					menuLabel="Loadout badge"
					tooltip={`Click to choose a badge. ${
						content === null
							? "Include at least one slot to drag or save."
							: `${capture?.target === null ? "Drag to an action cell to save." : "Drag to an action cell to bind, or click Save."}\n${loadoutTooltip(content)}`
					}`}
					{content}
					{owner}
					visible={capture !== null}
					onIconChange={(choice) => (icon = choice)}
					onPlaced={onClose}
				/>
			</div>
			{#if recaptureNotice !== null}
				<p class="loadout-notice" role="status">{recaptureNotice}</p>
			{/if}
			<div class="ui-action-row loadout-actions">
				<button
					type="button"
					class="ui-button ui-icon-button loadout-recapture-all"
					aria-label="Recapture equipped"
					disabled={included.size === 0}
					title="Recapture checked slots from currently equipped gear"
					onclick={() => recaptureSlots(included)}
				>
					<ClientHudIcon name="download" />
				</button>
				{#if capture?.target !== null}
					<div class="loadout-actions-end">
						<button type="button" class="ui-button" onclick={onClose}
							>Cancel</button
						>
						<button type="submit" class="ui-button" disabled={!hasChanges}
							>Save</button
						>
					</div>
				{/if}
			</div>
		</div>
	</form>
</ClientHudWindow>

<style>
	@layer components {
		.loadout-builder {
			height: 100%;
			box-sizing: border-box;
			display: grid;
			grid-template-rows: minmax(0, 1fr) auto;
			gap: 0.6rem;
			min-height: 0;
			min-width: 0;
		}
		.loadout-scroll {
			min-height: 0;
			overflow: auto;
			display: flex;
			flex-direction: column;
			gap: 0.75rem;
		}
		.loadout-group {
			display: flex;
			flex-direction: column;
			gap: var(--ui-fieldset-heading-gap);
		}
		.loadout-group-header {
			display: flex;
			align-items: center;
			justify-content: space-between;
			gap: 0.5rem;
			padding-bottom: var(--ui-fieldset-heading-padding-bottom);
			border-bottom: var(
				--ui-fieldset-heading-border,
				1px solid color-mix(in srgb, var(--ui-color-border) 55%, transparent)
			);
		}
		.loadout-group-toggle {
			font-family: var(--ui-font-heading);
			font-size: var(--ui-fieldset-heading-font-size);
			font-weight: var(--ui-fieldset-heading-font-weight);
			color: var(--ui-fieldset-heading-color, var(--ui-color-accent));
			cursor: pointer;
		}
		.loadout-group-tools {
			display: flex;
			align-items: center;
			gap: 0.35rem;
		}
		.loadout-group-recapture {
			width: 20px;
			height: 20px;
			padding: 2px;
		}
		.loadout-group-recapture :global(svg) {
			display: block;
			width: 100%;
			height: 100%;
		}
		.loadout-group-count {
			font-size: calc(var(--ui-font-size-caption) * var(--ui-text-scale));
		}
		.loadout-slots {
			column-gap: calc(2 * var(--ui-item-grid-gap));
			row-gap: calc(2 * var(--ui-item-grid-gap));
		}
		.loadout-slot {
			min-width: 0;
			display: flex;
			flex-direction: column;
			gap: 0.15rem;
			align-items: center;
		}
		.loadout-slot-heading {
			display: flex;
			width: 100%;
			align-items: center;
			justify-content: space-between;
		}
		.loadout-item-cell {
			position: relative;
			width: 100%;
			aspect-ratio: 1;
			padding: var(--ui-item-cell-padding);
			overflow: hidden;
			transition: opacity 120ms var(--ui-easing);
		}
		@media (prefers-reduced-motion: reduce) {
			.loadout-item-cell {
				transition: none;
			}
		}
		.loadout-item-cell:focus-visible {
			outline: 2px solid var(--ui-color-focus);
			outline-offset: -2px;
		}
		.loadout-item-cell:global([data-inventory-drop="accepted"]) {
			outline: 2px solid var(--ui-color-accent);
			outline-offset: -2px;
		}
		.loadout-item-cell:global([data-inventory-drop="rejected"]) {
			outline: 2px solid var(--ui-color-danger);
			outline-offset: -2px;
		}
		.loadout-item-cell[data-included="true"]:where(
				[data-empty="true"],
				:not([data-cantrip-tier])
			) {
			border: 1px solid var(--ui-color-accent);
		}
		.loadout-item-cell[data-included="false"]:not(
				:global([data-inventory-dimmed="false"])
			) {
			opacity: var(--ui-item-dimmed-opacity, 0.4);
			filter: grayscale(0.55);
		}
		.loadout-item-cell[data-included="false"]:not(
				:global([data-inventory-dimmed])
			):hover {
			opacity: min(1, calc(var(--ui-item-dimmed-opacity, 0.4) + 0.3));
		}
		.loadout-item-cell:global([data-inventory-dimmed="false"]) {
			opacity: 1;
			filter: none;
		}
		.loadout-item-cell[data-included="true"][data-missing="true"] {
			border: 1px dashed var(--ui-color-warning);
			color: var(--ui-color-warning);
		}
		.loadout-slot-actions {
			display: flex;
			width: 100%;
			min-height: 18px;
			align-items: center;
			justify-content: space-between;
			gap: 2px;
		}
		.loadout-slot-action {
			display: inline-grid;
			place-items: center;
			width: 18px;
			height: 18px;
			padding: 2px;
			border: 1px solid transparent;
			border-radius: var(--ui-radius-control);
			background: transparent;
			color: var(--ui-color-muted);
			cursor: pointer;
			opacity: 0;
			pointer-events: none;
			transition:
				opacity 120ms var(--ui-easing),
				color 120ms var(--ui-easing),
				border-color 120ms var(--ui-easing);
		}
		@media (prefers-reduced-motion: reduce) {
			.loadout-slot-action {
				transition: none;
			}
		}
		.loadout-slot-action :global(svg) {
			display: block;
			width: 12px;
			height: 12px;
		}
		.loadout-slot:hover .loadout-slot-action,
		.loadout-slot:focus-within .loadout-slot-action {
			opacity: 1;
			pointer-events: auto;
		}
		.loadout-slot-clear {
			margin-left: auto;
		}
		.loadout-slot-action:hover,
		.loadout-slot-action:focus-visible {
			color: var(--ui-color-highlight);
			border-color: color-mix(in srgb, var(--ui-color-border) 70%, transparent);
		}
		.loadout-slot-action:focus-visible {
			outline: 2px solid var(--ui-color-focus);
			outline-offset: -1px;
		}
		.loadout-footer {
			display: flex;
			flex-direction: column;
			gap: 0.5rem;
		}
		.loadout-result {
			display: flex;
			justify-content: flex-end;
			align-items: center;
			gap: 0.6rem;
		}
		.loadout-result-details {
			min-width: 0;
			flex: 1 1 auto;
			display: flex;
			flex-direction: column;
			gap: 0.3rem;
		}
		.loadout-result-details input {
			min-width: 0;
			width: 100%;
		}
		.loadout-result-details span {
			text-align: right;
			font-size: calc(var(--ui-font-size-caption) * var(--ui-text-scale));
		}
		.loadout-notice {
			margin: 0;
			color: var(--ui-color-warning);
			font-size: calc(var(--ui-font-size-caption) * var(--ui-text-scale));
		}
		.loadout-actions {
			justify-content: space-between;
			align-items: center;
		}
		.loadout-recapture-all {
			flex: none;
			width: var(--ui-icon-action-size);
			height: var(--ui-icon-action-size);
			padding: var(--ui-icon-action-padding);
		}
		.loadout-recapture-all :global(svg) {
			display: block;
			width: 100%;
			height: 100%;
		}
		.loadout-actions-end {
			display: flex;
			gap: 0.5rem;
		}
	}
</style>
