<script lang="ts">
	import ActionBadgeVisual from "./ActionBadgeVisual.svelte";
	import PopupMenu from "../../app/ui/PopupMenu.svelte";
	import DropdownChevron from "../../assets/icons/dropdown-chevron.svg?component";
	import { ACTION_BADGE_ICONS, type ActionBadgeIcon } from "./action-badge";
	import type { ActionContent } from "./action-bar-state";
	import type { ClientItemDrag } from "../inventory/item-drag";

	interface Props {
		/** Base silhouette shared with the action cell visual. */
		readonly kind: "loadout" | "chat-macro";
		/** Draft icon, owned by the editor or builder. */
		readonly icon: ActionBadgeIcon;
		/** Accessible label for the badge picker button. */
		readonly ariaLabel: string;
		/** Accessible label for the emoji grid popup menu. */
		readonly menuLabel: string;
		/** Tooltip text describing selection and optional drag-to-bind behavior. */
		readonly tooltip: string;
		/** Optional valid action content that can be dragged onto an action cell. */
		readonly content?: ActionContent | null;
		/** Shared gesture owner distinguishing placement drags from selector clicks. */
		readonly owner?: ClientItemDrag | null;
		/** Closing the retained window dismisses its transient picker. */
		readonly visible: boolean;
		/** Replace the draft's selected emoji. */
		readonly onIconChange: (icon: ActionBadgeIcon) => void;
		/** Optional callback fired after a successful drag placement onto an action cell. */
		readonly onPlaced?: () => void;
	}
	const {
		kind,
		icon,
		ariaLabel,
		menuLabel,
		tooltip,
		content = null,
		owner = null,
		visible,
		onIconChange,
		onPlaced,
	}: Props = $props();
	let open = $state(false);
	let button = $state<HTMLButtonElement>();
	const choices = ACTION_BADGE_ICONS.map((choice) => ({
		action: choice,
		label: choice,
		disabled: false,
	}));
	$effect(() => {
		if (!visible) open = false;
	});
	function register(node: HTMLButtonElement, drag: ClientItemDrag | null) {
		// Read the current draft without making draft edits own the gesture registration's lifetime.
		let dispose = drag?.registerBindingSource(
			node,
			() => content,
			() => onPlaced?.(),
		);
		return {
			update(next: ClientItemDrag | null) {
				dispose?.();
				dispose = next?.registerBindingSource(
					node,
					() => content,
					() => onPlaced?.(),
				);
			},
			destroy() {
				dispose?.();
			},
		};
	}
</script>

<button
	type="button"
	class="ui-shortcut-cell ui-hud-control action-badge-dropdown"
	bind:this={button}
	use:register={owner}
	aria-label={ariaLabel}
	aria-haspopup="menu"
	aria-expanded={open}
	title=""
	data-ui-tooltip={tooltip}
	onclick={() => (open = !open)}
>
	<span
		class="icon-preview"
		data-drag-preview
		data-draggable={content !== null && owner !== null}
		><ActionBadgeVisual {kind} {icon} /></span
	>
	<span class="icon-disclosure"><DropdownChevron /></span>
</button>
{#if open && button}
	<PopupMenu
		anchor={button}
		label={menuLabel}
		items={choices}
		layout="grid"
		onclose={() => (open = false)}
		onselect={onIconChange}
	/>
{/if}

<style>
	@layer components {
		/* This modifier owns geometry over shared cell defaults, regardless of stylesheet order. */
		.ui-shortcut-cell.action-badge-dropdown {
			display: flex;
			padding: 0;
			width: auto;
			height: var(--ui-item-cell-min-size);
			flex-shrink: 0;
		}
		.icon-preview {
			width: var(--ui-item-cell-min-size);
			height: 100%;
		}
		.icon-preview[data-draggable="true"] {
			cursor: grab;
		}
		.icon-disclosure {
			display: grid;
			place-items: center;
			width: 1.2rem;
			border-left: 1px solid var(--ui-color-border);
			cursor: pointer;
		}
	}
</style>
