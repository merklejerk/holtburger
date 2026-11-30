<script lang="ts">
	import UiIcon from "../widgets/UiIcon.svelte";
	import type { UiIconDisplay } from "../widgets/ui-icon-repository";

	interface Props {
		/** Vendor payment or sale currency, named in the tooltip and accessible label. */
		readonly name: string;
		/**
		 * Artwork leased by the vendor state, or `null` when no icon exists for this currency.
		 */
		readonly display: UiIconDisplay | null;
		/** Current price, balance, or queue total. */
		readonly amount: number;
		/** Balance after the quoted trade; unchanged balances omit the projection. */
		readonly projected?: number;
		/** Show the ellipsized currency name when no icon exists (e.g. balance bar and queue heading). */
		readonly showNameWhenIconMissing?: boolean;
	}
	const {
		name,
		display,
		amount,
		projected,
		showNameWhenIconMissing = false,
	}: Props = $props();
	const summary = $derived.by(() => {
		const current = amount.toLocaleString();
		if (projected === undefined || projected === amount)
			return { current, change: null, label: `${current} ${name}` };
		const after = projected.toLocaleString();
		const deltaValue = projected - amount;
		const delta = deltaValue.toLocaleString(undefined, {
			signDisplay: "exceptZero",
		});
		return {
			current,
			change: {
				after,
				delta,
				afterNegative: projected < 0,
			},
			label: `${current} to ${after} (${delta}) ${name}`,
		};
	});
</script>

<span
	class="vendor-currency-amount"
	role="img"
	aria-label={summary.label}
	title={name}
>
	{#if display !== null}
		<span class="currency-icon"><UiIcon {display} /></span>
	{/if}
	<span class="currency-amount-text"
		>{summary.current}{#if summary.change !== null}
			→ <span class:negative={summary.change.afterNegative}
				>{summary.change.after}</span
			>
			<span class="currency-delta">({summary.change.delta})</span>{/if}</span
	>
	{#if display === null && showNameWhenIconMissing}
		<span class="currency-name">{name}</span>
	{/if}
</span>

<style>
	@layer components {
		.vendor-currency-amount {
			display: inline-flex;
			align-items: center;
			gap: 4px;
			min-width: 0;
			max-width: 100%;
			white-space: nowrap;
			font-variant-numeric: tabular-nums;
		}
		.currency-amount-text {
			flex: none;
		}
		.currency-name {
			min-width: 0;
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
		}
		.negative {
			color: var(--ui-color-danger);
		}
		.currency-icon {
			container: vendor-currency-art / inline-size;
			width: var(--ui-inventory-currency-icon-size);
			height: var(--ui-inventory-currency-icon-size);
			flex: none;
		}
		.currency-icon :global(.ui-icon) {
			--ui-icon-rendering: var(--ui-inventory-currency-icon-upsample-filter);
		}
		@container vendor-currency-art (width < 32px) {
			.currency-icon :global(.ui-icon) {
				--ui-icon-rendering: var(
					--ui-inventory-currency-icon-downsample-filter
				);
			}
		}
	}
</style>
