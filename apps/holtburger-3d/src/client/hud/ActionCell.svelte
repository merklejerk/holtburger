<script lang="ts">
	import {
		useItemCooldown,
		type ItemCooldownDefinition,
	} from "../widgets/item-cooldowns.svelte";
	import ActionBadgeVisual from "./ActionBadgeVisual.svelte";
	import { loadoutTooltip } from "../inventory/loadout";
	import { chatMacroTooltip } from "./chat-macro";
	import ActionAlternateIcon from "../../assets/icons/action-alternate.svg?component";
	import { useClientInput } from "../session/input-context";
	import { useItemCantrips } from "../widgets/item-cantrips";
	import CantripBorderSpecular from "../widgets/CantripBorderSpecular.svelte";
	import ItemCellVisual from "../widgets/ItemCellVisual.svelte";
	import { itemCellPresentation } from "../widgets/item-cell-presentation";
	import type { ItemStructure } from "../widgets/item-structure";
	import type { ItemCapacity } from "../widgets/item-capacity";
	import type { UiIconDisplay } from "../widgets/ui-icon-repository";
	import { isItemActionContent, type ActionContent } from "./action-bar-state";
	const itemCantrips = useItemCantrips();
	const clientInput = useClientInput();
	interface Props {
		/** Stable bar identity for binding gestures. */
		bar: number;
		/** One of the visible digit addresses 1–9/0. */
		digit: string;
		/** Compact first shortcut, separate from the stable cell address. */
		bindingHint: string | null;
		/** All configured keyboard alternatives in readable form. */
		bindingDescription: string;
		/** Configured modifier for alternate pointer or keyboard activation. */
		alternateModifier: string;
		/** Alternate action available for this item, independent of held modifiers. */
		alternateAction: string | null;
		/** Persistent reference, including temporarily unavailable items. */
		content: ActionContent | null;
		/** Current resolved name, or an unavailable identity label. */
		label: string;
		/** Existing repository artwork with a display lease owned by the collection. */
		display: UiIconDisplay | undefined;
		/** Bound stack quantity; single items have no visible count. */
		count: number | null;
		/** Remaining uses or durability of the bound item. */
		structure: ItemStructure | null;
		/** Known occupancy for a bound container. */
		capacity: ItemCapacity | null;
		/** Bound item's authored reuse group; cooldown never changes binding identity. */
		cooldown: ItemCooldownDefinition | null;
		/** Availability is presentation; activation still revalidates. */
		available: boolean;
		/** Confirmed equipment state controls the overlay and accessible status. */
		equipped: boolean;
		/** Keyboard selection, independent of entity selection. */
		selected: boolean;
		/** Alternate behavior to advertise while this bar owns focus and its modifier is held. */
		alternateLabel: string | null;
		/** Execute content through the collection's session capability. */
		onactivate: (alternate: boolean) => void;
		/** Optional cell-level context menu handler for empty and chat-macro slots. */
		oncontextmenu?: (event: MouseEvent) => void;
	}
	let {
		bar,
		digit,
		bindingHint,
		bindingDescription,
		alternateModifier,
		alternateAction,
		content,
		label,
		display,
		count,
		structure,
		capacity,
		cooldown,
		available,
		equipped,
		selected,
		alternateLabel,
		onactivate,
		oncontextmenu,
	}: Props = $props();
	const anchorName = $derived(`--action-cell-${bar}-${digit}`);
	const cooldownStatus = useItemCooldown(() => cooldown, "tooltip");
	function showAlternateMarker(element: HTMLElement): void {
		// The top layer escapes the bar's scroll clipping; removing the marker closes its popover.
		element.showPopover();
	}
	const presentation = $derived(
		itemCellPresentation({
			label,
			cooldownSeconds: cooldownStatus.seconds,
			count: content === null ? null : count,
			structure: content === null ? null : structure,
			capacity: content === null ? null : capacity,
			equipped: content !== null && equipped,
		}),
	);
	const activeAlternate = $derived(available ? alternateLabel : null);
	const tooltip = $derived(
		[
			`${digit}: ${
				content?.kind === "loadout"
					? loadoutTooltip(content)
					: content?.kind === "chat-macro"
						? chatMacroTooltip(content)
						: presentation.label
			}`,
			`Key (focused bar): ${bindingDescription}`,
			...(alternateAction === null
				? []
				: [`Alternate: ${alternateAction} (${alternateModifier}+click)`]),
		].join("\n"),
	);
	const cantripTier = $derived(
		isItemActionContent(content)
			? itemCantrips.tierFor(content.item)
			: undefined,
	);
</script>

<button
	type="button"
	class="action-cell ui-shortcut-cell ui-item-cell ui-item-selection ui-hud-control"
	data-action-bar={bar}
	data-action-cell={digit}
	style:anchor-name={anchorName}
	data-action-item={isItemActionContent(content) ? content.item : undefined}
	data-cantrip-tier={cantripTier}
	data-empty={content === null}
	data-dimmed={content !== null && !available}
	aria-label={tooltip}
	title=""
	data-ui-tooltip={tooltip}
	aria-pressed={selected}
	{oncontextmenu}
	onclick={(event) => onactivate(clientInput.actionBarAlternate(event))}
>
	{#if content?.kind === "loadout" || content?.kind === "chat-macro"}
		<ActionBadgeVisual kind={content.kind} icon={content.icon} />
	{:else if content !== null}
		<ItemCellVisual
			cooldownAnimation={cooldownStatus.animation}
			{display}
			{presentation}
		/>
	{/if}
	<CantripBorderSpecular tier={cantripTier} />
	{#if activeAlternate !== null}<span
			class="action-alternate"
			popover="manual"
			style:position-anchor={anchorName}
			use:showAlternateMarker
			aria-hidden="true"
		>
			<ActionAlternateIcon />
		</span>{/if}
	{#if bindingHint !== null}<span class="ui-shortcut-hint" aria-hidden="true"
			>{bindingHint}</span
		>{/if}
</button>

<style>
	@layer components {
		.action-alternate {
			position: fixed;
			position-area: top;
			position-try-fallbacks: flip-block;
			position-visibility: anchors-visible;
			inset: auto;
			margin: 0 0 var(--ui-action-alternate-gap);
			padding: 0;
			width: var(--ui-action-alternate-width);
			height: var(--ui-action-alternate-height);
			border: 0;
			overflow: visible;
			background: transparent;
			color: var(--ui-action-alternate-color, var(--ui-color-warning));
			pointer-events: none;
			filter: var(--ui-action-alternate-filter);
		}
		.action-alternate::backdrop {
			display: none;
		}
	}
</style>
