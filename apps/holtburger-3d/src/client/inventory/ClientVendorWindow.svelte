<script lang="ts">
	import { presentClientBinding } from "../settings/binding-catalog";
	import type { ClientKeyboardConfiguration } from "../../lib/input/input-contract";
	import type { InputPlatform } from "../../lib/input/input-platform";
	import { onMount, tick } from "svelte";
	import PopupMenu from "../../app/ui/PopupMenu.svelte";
	import { useAppInputPolicy } from "../../lib/input/app-input-policy-context";
	import { useClientInput } from "../session/input-context";
	import { useItemCantrips } from "../widgets/item-cantrips";
	import CantripBorderSpecular from "../widgets/CantripBorderSpecular.svelte";
	import ItemCellVisual from "../widgets/ItemCellVisual.svelte";
	import ItemQueueCell from "../widgets/ItemQueueCell.svelte";
	import UiIcon from "../widgets/UiIcon.svelte";
	import { itemCellPresentation } from "../widgets/item-cell-presentation";
	import { startUiIconDisplay } from "../widgets/ui-icon-display";
	import type { UiIconDisplay } from "../widgets/ui-icon-repository";
	import ClientHudWindow from "../hud/ClientHudWindow.svelte";
	import ClientQuantityDialog from "../hud/ClientQuantityDialog.svelte";
	import ClientVendorCurrencyAmount from "./ClientVendorCurrencyAmount.svelte";
	import ComponentTargetsDialog from "./ComponentTargetsDialog.svelte";
	import ComponentUsageMarker from "./ComponentUsageMarker.svelte";
	import FillIcon from "../../assets/icons/vendor-fill-components.svg?component";
	import DropdownChevron from "../../assets/icons/dropdown-chevron.svg?component";
	import type { ClientSpellServices, ComponentUsage } from "../magic/spells";
	import type { ClientSpellBarBindings } from "../magic/spell-bar-state";
	import { CLIENT_TUNING } from "../settings/tuning";
	import { CLIENT_UI_DEFAULTS } from "../hud/ui-defaults";
	import type {
		ClientHudPlacement,
		ClientHudViewport,
	} from "../hud/hud-layout";
	import type { ClientVendorState, VendorView } from "./vendor-state";

	const itemCantrips = useItemCantrips();

	interface Props {
		/** Accepted keyboard settings keep contextual inspection hints reactive. */
		readonly inputSettings: ClientKeyboardConfiguration;
		readonly displayPlatform: InputPlatform;
		readonly model: ClientVendorState;
		readonly spells: ClientSpellServices | null;
		readonly spellTabs: ClientSpellBarBindings["tabs"];
		readonly placement: ClientHudPlacement;
		readonly viewport: ClientHudViewport;
		readonly onPlacementChange: (placement: ClientHudPlacement) => void;
		readonly onExamineItem: (guid: number) => void;
	}
	const {
		inputSettings,
		displayPlatform,
		model,
		spells,
		spellTabs,
		placement,
		viewport,
		onPlacementChange,
		onExamineItem,
	}: Props = $props();
	const examineShortcut = $derived(
		presentClientBinding(
			inputSettings,
			{ kind: "client", action: "examine" },
			displayPlatform,
		),
	);
	const { keyboard } = useAppInputPolicy();
	const clientInput = useClientInput();
	const pyreals = { wcid: 273, name: "Pyreals" } as const;
	/** Immutable sampled views preserve quantity-request identity across display refreshes. */
	let view = $state.raw<VendorView | null>(null);
	let displays = $state<ReadonlyMap<string, UiIconDisplay>>(new Map());
	let selected = $state<number | null>(null);
	let fillMenu = $state<{ vendor: number; anchor: HTMLButtonElement } | null>(
		null,
	);
	let editor = $state<{ vendor: number; character: number } | null>(null);
	let usage = $state.raw<ComponentUsage>({ byWcid: new Map(), pending: false });
	const vendorId = $derived(view?.vendor);
	const canConfigureFill = $derived(
		view?.hasComponentOffers === true &&
			view.quantityRequest === null &&
			spells !== null,
	);
	const fillOptions = [
		{ action: "configure", label: "Configure…", disabled: false },
	] as const;
	const showsComponentUsage = $derived(
		view?.hasComponentOffers === true || editor !== null,
	);
	const boundSpells = $derived(spellTabs.flat().filter((id) => id !== null));
	$effect(() => {
		if (vendorId === undefined || spells === null || !showsComponentUsage)
			return;
		return spells.observeComponentUsage(boundSpells, (next) => (usage = next));
	});
	$effect(() => {
		if (editor !== null && editor.vendor !== vendorId) editor = null;
		if (
			fillMenu !== null &&
			(fillMenu.vendor !== vendorId || !canConfigureFill)
		)
			fillMenu = null;
	});
	let panel = $state<HTMLDivElement>();
	let refresh: (() => void) | null = null;
	const locked = $derived(
		view !== null && (view.pending || view.phase !== null),
	);
	function act(action: () => void): void {
		action();
		refresh?.();
	}
	function fill(): void {
		act(() => {
			const refusal = model.fillComponents();
			if (refusal !== null) model.reportFailure(refusal);
		});
	}
	function configureTargets(vendor: number): void {
		const character = spells?.session.state().playerGuid;
		if (character != null) editor = { vendor, character };
	}
	function cancelQuantity(item: number): void {
		act(() => model.cancelBuyQuantity());
		void tick().then(() =>
			panel
				?.querySelector<HTMLButtonElement>(`[data-vendor-offer="${item}"]`)
				?.focus(),
		);
	}
	function handleVendorKeydown(event: KeyboardEvent): void {
		const target = event.target instanceof HTMLElement ? event.target : null;
		const queued =
			target?.closest<HTMLButtonElement>("[data-vendor-queued-item]") ?? null;
		const offer =
			target?.closest<HTMLButtonElement>("[data-vendor-offer]") ?? null;
		if (queued !== null && event.key === "Enter") {
			event.preventDefault();
			if (event.repeat || event.isComposing || queued.disabled) return;
			selected = Number(queued.dataset.vendorQueuedItem);
			return;
		}
		if (
			view?.quantityRequest === null &&
			clientInput.shortcut("examine", event)
		) {
			let guid: number | null = null;
			if (offer !== null && !offer.disabled)
				guid = Number(offer.dataset.vendorOffer);
			else if (queued !== null && !queued.disabled)
				guid = Number(queued.dataset.vendorQueuedItem);
			else if (
				offer === null &&
				queued === null &&
				selected !== null &&
				view.queue.some((cell) => cell.sources[0] === selected)
			)
				guid = selected;
			if (guid !== null) {
				event.preventDefault();
				if (!event.repeat && !event.isComposing) onExamineItem(guid);
				return;
			}
		}
		if (offer === null || offer.disabled || event.key !== "Enter") return;
		event.preventDefault();
		if (
			event.repeat ||
			event.isComposing ||
			event.shiftKey ||
			event.ctrlKey ||
			event.altKey ||
			event.metaKey
		)
			return;
		const guid = Number(offer.dataset.vendorOffer);
		act(() => model.queueBuy(guid));
	}
	function presentation(name: string, count: number) {
		return itemCellPresentation({
			label: name,
			count,
			equipped: false,
			structure: null,
			capacity: null,
		});
	}
	function currencyDisplay(
		current: VendorView,
		wcid: number,
	): UiIconDisplay | undefined {
		const key = current.currencyIconKeys.get(wcid);
		return key === undefined ? undefined : displays.get(key);
	}
	onMount(() => {
		const display = startUiIconDisplay({
			repository: model.icons,
			intervalMs: CLIENT_TUNING.inventory.displayIntervalMs,
			read: () => {
				model.reconcileRange();
				return model.read();
			},
			keys: (next) => next?.iconKeys ?? [],
			publish: (next, images) => {
				view = next;
				displays = images;
			},
		});
		refresh = display.refresh;
		return () => {
			refresh = null;
			display.destroy();
		};
	});
</script>

{#if view !== null}
	{@const current = view}
	{@const availableCurrency = current.quote?.currencies.find(
		(currency) => currency.wcid === current.currency.wcid,
	)?.projected}
	{#key current.vendor}
		<ClientHudWindow
			icon="inventory"
			title={current.name}
			{placement}
			{viewport}
			{onPlacementChange}
			minWidth={CLIENT_UI_DEFAULTS.vendor.minSize.width}
			minHeight={CLIENT_UI_DEFAULTS.vendor.minSize.height}
			onClose={() => act(() => model.close())}
		>
			<div
				bind:this={panel}
				class="vendor-panel"
				data-vendor-panel={current.vendor}
				use:keyboard.scope={{
					nativeControls: true,
					keydown: handleVendorKeydown,
				}}
			>
				<div class="vendor-content" inert={current.quantityRequest !== null}>
					<div class="vendor-catalog" data-vendor-catalog={current.vendor}>
						{#each current.sections as section (section.name)}
							<section aria-label={section.name}>
								<h3>{section.name}</h3>
								<div class="vendor-list">
									{#each section.cells as cell (cell.offer.guid)}
										{@const offer = cell.offer}
										{@const cantripTier = itemCantrips.tierFor(offer.guid)}
										{@const usedBy = usage.byWcid.get(offer.wcid)}
										{@const usageId =
											usedBy === undefined
												? undefined
												: `vendor-component-usage-${offer.guid}`}
										{@const price =
											offer.price.kind === "quoted"
												? `${offer.price.amount.toLocaleString()} ${current.currency.name} for ${offer.price.quantity.toLocaleString()}`
												: offer.price.reason}
										{@const unaffordable =
											offer.price.kind === "quoted" &&
											availableCurrency !== undefined &&
											offer.price.amount > availableCurrency}
										{@const label = `${cell.name}\nPrice: ${price}\nStock: ${offer.supply === null ? "unlimited" : offer.supply.toLocaleString()}${unaffordable ? `\nNot enough ${current.currency.name} for this offer.` : ""}\nDouble-click or Enter to ${offer.stackable ? "choose a buying quantity" : "buy"}.\nExamine (${examineShortcut.description}) or right-click to inspect.`}
										<button
											type="button"
											class="vendor-offer-row ui-item-selection"
											data-vendor-offer={offer.guid}
											data-vendor-guid={current.vendor}
											aria-label={label}
											aria-describedby={usageId}
											title=""
											aria-pressed={selected === offer.guid}
											disabled={locked || offer.supply === 0}
											onclick={() => (selected = offer.guid)}
											ondblclick={() => act(() => model.queueBuy(offer.guid))}
											oncontextmenu={(event) => {
												event.preventDefault();
												onExamineItem(offer.guid);
											}}
										>
											<span
												class="offer-icon ui-item-cell"
												data-cantrip-tier={cantripTier}
												data-selected={selected === offer.guid || undefined}
												><UiIcon
													display={displays.get(cell.iconKey)}
												/><CantripBorderSpecular tier={cantripTier} /></span
											>
											<span class="offer-name"
												>{cell.name}{#if offer.stack_count > 1}
													<span class="offer-count"
														>×{offer.stack_count.toLocaleString()}</span
													>
												{/if}{#if usedBy !== undefined}<ComponentUsageMarker
														names={usedBy}
														id={usageId}
													/>{/if}</span
											>
											<span class="offer-price" class:unaffordable>
												{#if offer.price.kind === "quoted"}
													<ClientVendorCurrencyAmount
														name={current.currency.name}
														display={currencyDisplay(
															current,
															current.currency.wcid,
														)}
														amount={offer.price.amount}
													/>
												{:else}Unavailable{/if}
											</span>
											{#if offer.supply !== null || offer.price.kind !== "quoted" || unaffordable}
												<span class="offer-details">
													{#if offer.supply !== null}<span
															>Stock: {offer.supply.toLocaleString()}</span
														>{/if}
													{#if offer.price.kind !== "quoted"}<span
															class="vendor-problem">{offer.price.reason}</span
														>
													{:else if unaffordable}<span class="vendor-problem"
															>Not enough {current.currency.name} for this offer.</span
														>{/if}
												</span>
											{/if}
										</button>
									{/each}
								</div>
							</section>
						{/each}
						{#if current.sections.length === 0}<p>No items for sale.</p>{/if}
					</div>
					<div
						class="vendor-currencies"
						aria-label="Currency balances"
						aria-live="polite"
					>
						<div class="vendor-currency-list">
							{#if current.quote === null}<span
									>{current.problem ?? "Loading balances…"}</span
								>
							{:else}
								{#each current.quote.currencies.filter((currency) => currency.wcid === current.currency.wcid || currency.projected !== currency.current) as currency (currency.wcid)}
									<ClientVendorCurrencyAmount
										name={currency.name}
										display={currencyDisplay(current, currency.wcid)}
										amount={currency.current}
										projected={currency.projected}
									/>
								{/each}
								{#if current.pending}<span>Updating…</span>{/if}
							{/if}
						</div>
					</div>
					<div
						class="vendor-queue"
						data-vendor-queue={current.vendor}
						aria-label="Queued vendor trade"
					>
						{#if current.queue.length === 0}<p class="queue-placeholder">
								Drag items here to buy or sell
							</p>{/if}
						{#each ["buy", "sell"] as side}
							{@const cells = current.queue.filter(
								(cell) => cell.side === side,
							)}
							{@const currency = side === "buy" ? current.currency : pyreals}
							{#if cells.length > 0}
								<section
									class="queue-group"
									class:buy={side === "buy"}
									class:sell={side === "sell"}
								>
									<h3 class="queue-heading">
										{side === "buy" ? "Buying for" : "Selling for"}
										<ClientVendorCurrencyAmount
											name={currency.name}
											display={currencyDisplay(current, currency.wcid)}
											amount={cells.reduce((sum, cell) => sum + cell.total, 0)}
										/>
									</h3>
									<div class="queue-grid">
										{#each cells as cell (cell.key)}
											{@const label = `${cell.name}\nQuantity: ${cell.amount.toLocaleString()}\nTotal: ${cell.total.toLocaleString()} ${currency.name}\nClick to select.\nExamine (${examineShortcut.description}) or right-click to inspect.`}
											<ItemQueueCell
												type="button"
												itemGuid={cell.sources[0]}
												removeLabel={`Remove ${cell.name} from ${side === "buy" ? "buying" : "selling"} queue`}
												removalDisabled={locked}
												onremove={() => act(() => model.remove(cell))}
												data-vendor-queued-item={cell.sources[0]}
												data-vendor-queue-key={cell.key}
												aria-label={label}
												title=""
												data-ui-tooltip={label}
												aria-pressed={selected === cell.sources[0]}
												onclick={() => (selected = cell.sources[0])}
												oncontextmenu={(event) => {
													event.preventDefault();
													onExamineItem(cell.sources[0]);
												}}
											>
												<ItemCellVisual
													display={displays.get(cell.iconKey)}
													presentation={presentation(cell.name, cell.amount)}
												/>
											</ItemQueueCell>
										{/each}
									</div>
								</section>
							{/if}
						{/each}
					</div>
					{#if current.problem !== null && current.quote !== null}<p
							class="vendor-problem"
							role="status"
						>
							{current.problem}
						</p>{/if}
					{#if current.fillFeedback !== null}
						<p class="fill-feedback" role="status">{current.fillFeedback}</p>
					{/if}
					<div class="vendor-footer">
						{#if current.hasComponentOffers}
							<div
								class="fill-controls"
								role="group"
								aria-label="Spell component restocking"
							>
								<button
									class="ui-button fill-action"
									type="button"
									aria-label="Fill Components"
									title="Fill Components"
									disabled={!current.canFill}
									onclick={fill}
								>
									<FillIcon />
								</button>
								<button
									class="ui-button fill-menu-trigger"
									type="button"
									aria-label="Fill Components options"
									title="Fill Components options"
									aria-haspopup="menu"
									aria-expanded={fillMenu?.vendor === current.vendor}
									disabled={!canConfigureFill}
									onclick={(event) => {
										fillMenu =
											fillMenu?.vendor === current.vendor
												? null
												: {
														vendor: current.vendor,
														anchor: event.currentTarget,
													};
									}}
								>
									<DropdownChevron />
								</button>
							</div>
						{/if}
						<button
							class="ui-button"
							type="button"
							disabled={locked || current.queue.length === 0}
							onclick={() => act(() => model.clear())}>Clear</button
						>
						<button
							class="ui-button trade-button"
							type="button"
							disabled={!current.canTrade}
							onclick={() => act(() => model.trade())}
						>
							{current.phase === "selling"
								? "Selling…"
								: current.phase === "buying"
									? "Buying…"
									: "Trade"}
						</button>
					</div>
				</div>
				{#if fillMenu?.vendor === current.vendor && canConfigureFill}
					<PopupMenu
						anchor={fillMenu.anchor}
						label="Fill Components options"
						items={fillOptions}
						onclose={() => (fillMenu = null)}
						onselect={() => configureTargets(current.vendor)}
					/>
				{/if}
				{#if current.quantityRequest !== null}
					{@const request = current.quantityRequest}
					<ClientQuantityDialog
						purpose="buy"
						{request}
						onSubmit={(amount) =>
							act(() => model.confirmBuyQuantity(request.item, amount))}
						onCancel={() => cancelQuantity(request.item)}
					/>
				{:else if editor?.vendor === current.vendor && spells !== null}
					<ComponentTargetsDialog
						character={editor.character}
						session={model.session}
						{spells}
						{usage}
						hasAssignedSpells={boundSpells.length > 0}
						onClose={() => (editor = null)}
					/>
				{/if}
			</div>
		</ClientHudWindow>
	{/key}
{/if}

<style>
	@layer components {
		.vendor-panel {
			position: relative;
			height: 100%;
		}
		.vendor-content {
			display: flex;
			flex-direction: column;
			height: 100%;
			min-height: 0;
			gap: 8px;
		}
		.vendor-catalog {
			flex: 1;
			min-height: 0;
			overflow: auto;
			scrollbar-gutter: stable;
			padding: var(--ui-vendor-inset);
		}
		h3 {
			margin: 0 0 5px;
			font-size: inherit;
		}
		.vendor-catalog section + section {
			margin-top: var(--ui-inventory-section-gap);
		}
		.offer-details {
			grid-column: 2 / -1;
			display: flex;
			flex-wrap: wrap;
			gap: var(--ui-vendor-offer-column-gap);
			color: var(--ui-color-muted);
		}
		.vendor-list {
			display: grid;
			gap: var(--ui-vendor-offer-row-gap);
		}
		.vendor-offer-row {
			--ui-item-selection-outline: none;
			display: grid;
			grid-template-columns:
				var(--ui-vendor-offer-icon-size) minmax(0, 1fr)
				auto;
			align-items: center;
			gap: var(--ui-vendor-offer-column-gap);
			width: 100%;
			min-width: 0;
			padding: var(--ui-vendor-offer-padding);
			border: 1px solid transparent;
			background: var(--ui-vendor-offer-background);
			color: var(--ui-color-text);
			font: inherit;
			text-align: left;
			cursor: pointer;
			user-select: none;
		}
		.vendor-offer-row[aria-pressed="true"] {
			position: relative;
			z-index: 2;
		}
		.vendor-offer-row:hover:not(:disabled) {
			border-color: var(--ui-color-border);
		}
		.vendor-offer-row:disabled {
			color: var(--ui-color-muted);
			cursor: not-allowed;
		}
		.offer-icon {
			display: grid;
			place-items: center;
			box-sizing: border-box;
			width: var(--ui-vendor-offer-icon-size);
			height: var(--ui-vendor-offer-icon-size);
			min-width: 0;
			padding: var(--ui-item-cell-padding);
			overflow: hidden;
		}
		.offer-name {
			min-width: 0;
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
		}
		.offer-count {
			margin-left: 5px;
			color: var(--ui-color-muted);
		}
		.offer-price {
			font-variant-numeric: tabular-nums;
			white-space: nowrap;
		}
		.offer-price.unaffordable {
			color: var(--ui-color-danger);
		}
		.vendor-currencies {
			flex: none;
			overflow-x: auto;
			border-top: 1px solid var(--ui-color-border);
			margin: 0 var(--ui-vendor-inset);
			padding: 8px 0 0;
		}
		.vendor-currency-list {
			display: flex;
			align-items: center;
			justify-content: flex-end;
			gap: 12px;
			width: max-content;
			min-width: 100%;
			white-space: nowrap;
		}
		.vendor-problem {
			color: var(--ui-color-warning);
		}
		.vendor-queue {
			display: flex;
			gap: 6px;
			flex: 0 1 auto;
			max-height: 35%;
			min-height: 48px;
			overflow: auto;
			padding: 0 var(--ui-vendor-inset);
		}
		.queue-placeholder {
			width: 100%;
			margin: 0;
			padding: 12px;
			border: 1px dashed var(--ui-color-border);
			text-align: center;
		}
		.queue-group {
			flex: 1 1 0;
			min-width: 0;
			padding: 5px;
			border: 1px solid;
			border-radius: 3px;
		}
		.queue-heading {
			display: flex;
			align-items: center;
			gap: 4px;
		}
		.buy,
		.buy :global(.item-queue-cell) {
			border-color: var(--ui-vendor-buy-color);
		}
		.sell,
		.sell :global(.item-queue-cell) {
			border-color: var(--ui-vendor-sell-color);
		}
		.queue-grid {
			display: flex;
			flex-wrap: wrap;
			gap: 4px;
		}
		.vendor-footer {
			display: flex;
			justify-content: flex-end;
			gap: 8px;
			flex: none;
			padding: 0 var(--ui-vendor-inset) var(--ui-vendor-inset);
		}
		.fill-controls {
			display: inline-flex;
			margin-inline-end: auto;
		}
		.fill-action {
			inline-size: 2rem;
			padding-inline: 0.35rem;
			border-start-end-radius: 0;
			border-end-end-radius: 0;
		}
		.fill-menu-trigger {
			display: grid;
			place-items: center;
			inline-size: 1.2rem;
			padding-inline: 0;
			border-start-start-radius: 0;
			border-end-start-radius: 0;
			margin-inline-start: -1px;
		}
		.fill-feedback {
			padding-inline: var(--ui-vendor-inset);
		}
		.vendor-problem {
			margin: 0;
		}
		.vendor-queue:global([data-inventory-drop="accepted"]),
		.vendor-catalog:global([data-inventory-drop="accepted"]) {
			outline: 2px solid var(--ui-color-success);
		}
		.vendor-queue:global([data-inventory-drop="rejected"]),
		.vendor-catalog:global([data-inventory-drop="rejected"]) {
			outline: 2px solid var(--ui-color-warning);
		}
	}
</style>
