<script lang="ts">
	import { useAppInputPolicy } from "../../lib/input/app-input-policy-context";
	import { useClientInput } from "../session/input-context";
	import ItemCellVisual from "../widgets/ItemCellVisual.svelte";
	import ItemQueueCell from "../widgets/ItemQueueCell.svelte";
	import UiIcon from "../widgets/UiIcon.svelte";
	import { itemCellPresentation } from "../widgets/item-cell-presentation";
	import { startUiIconDisplay } from "../widgets/ui-icon-display";
	import type { UiIconDisplay } from "../widgets/ui-icon-repository";
	import {
		formatSalvageMaterialName,
		salvageBagIconSpec,
		sortSalvageOutputBags,
		type ClientSalvageState,
		type SalvageEvaluation,
		type SalvagePreviewBag,
		type SalvageView,
	} from "./salvage-state";
	import type { ClientInventoryState } from "./inventory-state";
	import { CLIENT_TUNING } from "../settings/tuning";

	interface Props {
		readonly model: ClientSalvageState;
		readonly inventory: ClientInventoryState;
		readonly visible: boolean;
		readonly selectedGuid: number | null;
		readonly onSelectItem: (guid: number) => void;
		readonly onExamineItem: (guid: number) => void;
	}
	const {
		model,
		inventory,
		visible,
		selectedGuid,
		onSelectItem,
		onExamineItem,
	}: Props = $props();
	const { keyboard } = useAppInputPolicy();
	const input = useClientInput();
	let view = $state<SalvageView | null>(null);
	let items = $state<ReturnType<ClientInventoryState["readItems"]> | null>(
		null,
	);
	let outputBags = $state<readonly SalvagePreviewBag[]>([]);
	let bagIconKeys = $state<ReadonlyMap<string, string>>(new Map());
	let displays = $state<ReadonlyMap<string, UiIconDisplay>>(new Map());
	let refresh: (() => void) | null = null;
	$effect(() => {
		if (!visible) {
			view = null;
			items = null;
			outputBags = [];
			bagIconKeys = new Map();
			return;
		}
		const bagIconOwner = inventory.icons.createOwner("persistent");
		let retainedBagKeys = new Set<string>();
		let lastEvaluation: SalvageEvaluation | null = null;
		let lastInventoryItems:
			ReturnType<ClientInventoryState["readItems"]>["items"] | null = null;
		let cachedOutputBags: readonly SalvagePreviewBag[] = [];
		let cachedBagIconKeys: ReadonlyMap<string, string> = new Map();
		const display = startUiIconDisplay({
			repository: inventory.icons,
			intervalMs: CLIENT_TUNING.inventory.displayIntervalMs,
			read: () => {
				const draft = model.read();
				const nextItems = inventory.readItems();
				const evaluation = draft?.evaluation ?? null;
				if (evaluation !== lastEvaluation) {
					cachedOutputBags =
						evaluation?.kind === "ready"
							? sortSalvageOutputBags(evaluation.bags)
							: [];
				}
				if (
					evaluation !== lastEvaluation ||
					nextItems.items !== lastInventoryItems
				) {
					lastEvaluation = evaluation;
					lastInventoryItems = nextItems.items;
					const nextBagIconKeys = new Map<string, string>();
					const nextRetained = new Set<string>();
					for (const bag of cachedOutputBags) {
						if (nextBagIconKeys.has(bag.materialType)) continue;
						const spec = salvageBagIconSpec(
							bag.materialType,
							nextItems.items.values(),
						);
						if (spec === null) continue;
						const key = inventory.icons.retain(bagIconOwner, spec);
						nextBagIconKeys.set(bag.materialType, key);
						nextRetained.add(key);
					}
					for (const key of retainedBagKeys) {
						if (!nextRetained.has(key))
							inventory.icons.release(bagIconOwner, key);
					}
					retainedBagKeys = nextRetained;
					cachedBagIconKeys = nextBagIconKeys;
				}
				return {
					draft,
					items: nextItems,
					outputBags: cachedOutputBags,
					bagIconKeys: cachedBagIconKeys,
				};
			},
			keys: (snapshot) => [
				...(snapshot.draft?.items ?? []).flatMap((guid) => {
					const key = snapshot.items.iconKeys.get(guid);
					return key === undefined ? [] : [key];
				}),
				...snapshot.bagIconKeys.values(),
			],
			publish: (snapshot, images) => {
				view = snapshot.draft;
				items = snapshot.items;
				outputBags = snapshot.outputBags;
				bagIconKeys = snapshot.bagIconKeys;
				displays = images;
			},
		});
		refresh = display.refresh;
		return () => {
			refresh = null;
			display.destroy();
			inventory.icons.releaseOwner(bagIconOwner);
		};
	});
	function act(action: () => void): void {
		action();
		refresh?.();
	}
	function keydown(event: KeyboardEvent): void {
		if (!input.shortcut("examine", event)) return;
		const target =
			event.target instanceof Element
				? event.target.closest<HTMLElement>("[data-salvage-item]")
				: null;
		const item =
			target === null ? selectedGuid : Number(target.dataset.salvageItem);
		if (item === null || !view?.items.includes(item)) return;
		event.preventDefault();
		if (!event.repeat && !event.isComposing) onExamineItem(item);
	}
</script>

{#if view !== null}
	<div
		class="salvage-panel ui-body"
		data-salvage-panel
		use:keyboard.scope={{ nativeControls: true, keydown }}
	>
		<section class="salvage-input" aria-label="Items to salvage">
			<h3 class="ui-section-heading">Items to salvage</h3>
			<div
				class="salvage-queue"
				class:empty={view.items.length === 0}
				data-salvage-queue
				aria-label="Queued salvage items"
				aria-busy={view.pending}
			>
				{#if view.items.length === 0}<p class="queue-placeholder ui-muted">
						Drag items here to salvage
					</p>{/if}
				{#each view.items as guid (guid)}
					{@const item = items?.items.get(guid)}
					{@const description =
						item?.description.kind === "known" ? item.description : null}
					{@const name = description?.name ?? "Loading item"}
					{@const iconKey = items?.iconKeys.get(guid)}
					{@const presentation = itemCellPresentation({
						label: name,
						count: description?.stackCount ?? null,
						equipped: false,
						structure: description?.structure ?? null,
						capacity: null,
					})}
					{@const needsDetails =
						view.evaluation.kind === "pending-details" &&
						view.evaluation.items.includes(guid)}
					{@const failure = view.appraisalFailures.find(
						(failure) => failure.guid === guid,
					)}
					{@const label = `${presentation.label}\n${failure !== undefined ? `${failure.reason}\nUse Retry to load salvage details.` : needsDetails ? "Loading salvage details automatically." : "Right-click or Examine to inspect.\nDrag out of the queue to remove."}`}
					<ItemQueueCell
						type="button"
						itemGuid={guid}
						removeLabel={`Remove ${name} from salvage queue`}
						removalDisabled={view.locked}
						onremove={() => act(() => model.remove(guid))}
						data-salvage-item={guid}
						data-salvage-pending-details={needsDetails}
						aria-pressed={selectedGuid === guid}
						aria-label={label}
						title=""
						data-ui-tooltip={label}
						onclick={() => onSelectItem(guid)}
						ondblclick={() => onExamineItem(guid)}
						oncontextmenu={(event) => {
							event.preventDefault();
							onExamineItem(guid);
						}}
					>
						<ItemCellVisual
							display={iconKey === undefined
								? undefined
								: displays.get(iconKey)}
							{presentation}
						/>
						{#if needsDetails}<span
								class="salvage-details ui-hud-group"
								aria-hidden="true">{failure === undefined ? "…" : "!"}</span
							>{/if}
					</ItemQueueCell>
				{/each}
			</div>
		</section>
		<section class="salvage-output" aria-label="Estimated salvage output">
			<h3 class="ui-section-heading">Estimated output</h3>
			<div class="salvage-output-content">
				{#if view.pending}<p role="status">Updating estimate…</p>
				{:else if view.evaluation.kind === "pending-details"}
					{#if view.appraisalFailures.length === 0}
						<p role="status">Calculating salvage output…</p>
					{:else}
						<div class="salvage-appraisal-failures" role="status">
							{#each view.appraisalFailures as failure (failure.guid)}
								{@const item = items?.items.get(failure.guid)}
								{@const name =
									item?.description.kind === "known"
										? item.description.name
										: "Queued item"}
								<p>{name}: {failure.reason}</p>
							{/each}
							<button
								type="button"
								class="ui-button"
								aria-label="Retry salvage appraisal"
								disabled={view.locked}
								onclick={() => act(() => model.retryDetails())}>Retry</button
							>
						</div>
					{/if}
				{:else if view.evaluation.kind === "rejected"}<p role="status">
						{view.evaluation.reason}
					</p>
				{:else if view.evaluation.bags.length === 0}<p>No items queued.</p>
				{:else}
					<table>
						<thead
							><tr><th>Material</th><th>Units</th><th>Workmanship</th></tr
							></thead
						>
						<tbody
							>{#each outputBags as bag}
								{@const bagIconKey = bagIconKeys.get(bag.materialType)}
								<tr
									><td
										><span class="salvage-material"
											>{#if bagIconKey !== undefined}<span
													class="salvage-bag-icon"
													aria-hidden="true"
													><UiIcon display={displays.get(bagIconKey)} /></span
												>{/if}<span
												>{formatSalvageMaterialName(bag.materialType)}</span
											></span
										></td
									><td class="salvage-numeric">{bag.units}</td><td
										class="salvage-numeric">{bag.workmanship.toFixed(2)}</td
									></tr
								>{/each}</tbody
						>
					</table>
				{/if}
			</div>
		</section>
		<footer class="salvage-actions">
			{#if view.problem !== null}<p role="status">{view.problem}</p>{/if}
			<div class="salvage-footer">
				<button
					type="button"
					class="ui-button"
					disabled={view.locked || view.items.length === 0}
					onclick={() => act(() => model.clear())}>Clear</button
				>
				<button
					type="button"
					class="ui-button"
					disabled={!view.canSalvage}
					onclick={() => act(() => model.confirm())}
				>
					{view.locked && model.question() === null ? "Submitting…" : "Salvage"}
				</button>
			</div>
		</footer>
	</div>
{/if}

<style>
	@layer components {
		.salvage-panel {
			display: flex;
			flex-direction: column;
			gap: 14px;
			height: 100%;
			min-height: 0;
		}
		p {
			margin: 0;
		}
		.salvage-input {
			display: flex;
			flex-direction: column;
			flex: 1;
			min-height: 64px;
		}
		.salvage-queue {
			display: flex;
			flex-wrap: wrap;
			align-content: start;
			gap: 4px;
			min-height: 0;
			overflow: auto;
			padding: 4px;
			flex: 1;
		}
		.salvage-queue.empty {
			align-content: center;
			justify-content: center;
		}
		.queue-placeholder {
			text-align: center;
		}

		.salvage-details {
			position: absolute;
			left: 2px;
			bottom: 2px;
			padding: 0 3px;
			font-weight: bold;
		}
		.salvage-output {
			display: flex;
			flex-direction: column;
			flex: 0 1 auto;
			min-height: 0;
			max-height: 40%;
		}
		.salvage-output-content {
			overflow: auto;
			padding-inline: 4px;
		}
		.salvage-actions {
			display: flex;
			flex-direction: column;
			flex: none;
			gap: 8px;
		}

		.salvage-appraisal-failures {
			display: grid;
			justify-items: start;
			gap: 8px;
		}
		.salvage-output table {
			width: 100%;
			text-align: left;
		}
		.salvage-output th,
		.salvage-output td {
			padding: 3px;
			vertical-align: middle;
		}
		.salvage-material {
			display: inline-flex;
			align-items: center;
			gap: 6px;
		}
		.salvage-bag-icon {
			container: salvage-bag-art / inline-size;
			width: var(--ui-salvage-output-icon-size);
			height: var(--ui-salvage-output-icon-size);
			flex: none;
		}
		.salvage-bag-icon :global(.ui-icon) {
			--ui-icon-rendering: var(--ui-salvage-output-icon-upsample-filter);
		}
		@container salvage-bag-art (width < 32px) {
			.salvage-bag-icon :global(.ui-icon) {
				--ui-icon-rendering: var(--ui-salvage-output-icon-downsample-filter);
			}
		}
		.salvage-numeric {
			font-variant-numeric: tabular-nums;
		}
		.salvage-footer {
			display: flex;
			justify-content: flex-end;
			gap: 8px;
		}
		.salvage-queue:global([data-inventory-drop="accepted"]) {
			outline: 2px solid var(--ui-color-success);
		}
		.salvage-queue:global([data-inventory-drop="rejected"]) {
			outline: 2px solid var(--ui-color-warning);
		}
	}
</style>
