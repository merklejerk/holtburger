import { z } from "zod";
import {
	ACTION_BADGE_ICONS,
	actionBadgeIconSchema,
	type ActionBadgeIcon,
} from "../hud/action-badge.js";
import type { ItemCellLoadoutMarker } from "../widgets/item-cell-presentation.js";
import type {
	ActionCellAddress,
	ClientActionBar,
} from "../hud/action-bar-state.js";
import { EQUIPMENT_SLOTS, inventoryEquipment } from "./inventory-equipment.js";
import type {
	ClientEntityFacts,
	ClientEntityRead,
} from "../world/entity-mirror.js";

/** Existing equipment-row identity; apparel requests still equip full item coverage. */
export type EquipmentSlotMask = (typeof EQUIPMENT_SLOTS)[number]["mask"];

const slotMaskSchema = z.custom<EquipmentSlotMask>(
	(mask) => EQUIPMENT_SLOTS.some((slot) => slot.mask === mask),
	{ message: "Unknown equipment slot" },
);

/** Occupied and explicitly empty bindings cannot have inconsistent item/name pairs. */
const loadoutBindingSchema = z.union([
	z
		.object({
			/** Saved equipment row; repeated apparel GUIDs retain distinct display rows. */
			slot: slotMaskSchema,
			/** Exact instance, never substituted by name or template. */
			item: z.number().int().positive().max(0xffff_ffff),
			/** Captured label remains available when inventory no longer contains the item. */
			name: z.string().trim().min(1),
		})
		.strict()
		.readonly(),
	z
		.object({
			/** Checked empty rows explicitly request whole-item removal at this slot. */
			slot: slotMaskSchema,
			/** Null is an unequip request, distinct from an omitted row. */
			item: z.null(),
			/** Empty requests have no captured item identity or label. */
			name: z.null(),
		})
		.strict()
		.readonly(),
]);
export type LoadoutBinding = z.infer<typeof loadoutBindingSchema>;

/** Inline character action-cell equipment snapshot; no separate library identity. */
export const loadoutActionContentSchema = z
	.object({
		/** Discriminates saved loadouts from ordinary item and chat-macro actions. */
		kind: z.literal("loadout"),
		/** Optional custom label; blank names display the standard Loadout label. */
		name: z.string().trim(),
		/** Selected emoji; existing saved loadouts receive the initial star choice. */
		icon: actionBadgeIconSchema.default(ACTION_BADGE_ICONS[0]),
		/** Sparse equipment snapshot submitted in the captured equipment-row order. */
		bindings: z
			.array(loadoutBindingSchema)
			.min(1)
			.max(EQUIPMENT_SLOTS.length)
			.refine(
				(bindings) =>
					new Set(bindings.map((binding) => binding.slot)).size ===
					bindings.length,
				{ message: "Loadout slots must be unique" },
			)
			.readonly(),
	})
	.strict()
	.readonly();
export type LoadoutActionContent = z.infer<typeof loadoutActionContentSchema>;

/** Capture is explicit about hydration rather than presenting unknown slots as empty. */
export type LoadoutCapture =
	| { readonly kind: "ready"; readonly bindings: readonly LoadoutBinding[] }
	| { readonly kind: "unavailable"; readonly reason: string };

/** One opening draft carries its initial state so saved-bar changes never reset active edits. */
export interface LoadoutDraft {
	/** Bound destination cell updated on Save, or null when opened from Inventory for drag binding. */
	readonly target: ActionCellAddress | null;
	/** Distinguishes creating a new loadout from editing an existing bound cell. */
	readonly mode: "create" | "edit";
	/** Original saved content when editing an existing action cell; null in create mode. */
	readonly saved: LoadoutActionContent | null;
	readonly name: string;
	readonly icon: ActionBadgeIcon;
	/** Full equipment-row candidates shown in the grid. */
	readonly bindings: readonly LoadoutBinding[];
	/** Initially checked slot masks. */
	readonly included: readonly EquipmentSlotMask[];
}

/** Build a creation draft from a confirmed equipment capture, checking all occupied slots. */
export function createLoadoutDraft(
	bindings: readonly LoadoutBinding[],
	icon: ActionBadgeIcon,
	target: ActionCellAddress | null,
): LoadoutDraft {
	return {
		target,
		mode: "create",
		saved: null,
		name: "",
		icon,
		bindings,
		included: bindings
			.filter((binding) => binding.item !== null)
			.map((binding) => binding.slot),
	};
}

/**
 * Merge a saved sparse loadout with optional current equipped gear for unchecked slots.
 * Saved slots always keep their original binding; unchecked slots inherit current equipment when available.
 */
export function editLoadoutBindings(
	saved: readonly LoadoutBinding[],
	current: readonly LoadoutBinding[] | null,
): readonly LoadoutBinding[] {
	const savedBySlot = new Map(saved.map((binding) => [binding.slot, binding]));
	const currentBySlot = new Map(
		(current ?? []).map((binding) => [binding.slot, binding]),
	);
	return EQUIPMENT_SLOTS.map(
		(slot) =>
			savedBySlot.get(slot.mask) ??
			currentBySlot.get(slot.mask) ?? {
				slot: slot.mask,
				item: null,
				name: null,
			},
	);
}

/** Build an in-place edit draft preserving saved slots while surfacing current gear for unchecked rows. */
export function editLoadoutDraft(
	target: ActionCellAddress,
	saved: LoadoutActionContent,
	current: readonly LoadoutBinding[] | null,
): LoadoutDraft {
	return {
		target,
		mode: "edit",
		saved,
		name: saved.name,
		icon: saved.icon,
		bindings: editLoadoutBindings(saved.bindings, current),
		included: saved.bindings.map((binding) => binding.slot),
	};
}

/** Capture one confirmed equipment snapshot; a draft never follows subsequent equipment updates. */
export function captureLoadout(read: ClientEntityRead): LoadoutCapture {
	if (read.kind !== "current")
		return { kind: "unavailable", reason: "Equipment facts are unavailable." };
	const equipment = inventoryEquipment(read.level);
	if (equipment.pending)
		return {
			kind: "unavailable",
			reason: "Waiting for confirmed equipment locations.",
		};
	const bindings: LoadoutBinding[] = [];
	for (const { slot, item } of equipment.rows) {
		if (item === null) {
			bindings.push({ slot: slot.mask, item: null, name: null });
			continue;
		}
		if (
			item.description.kind !== "known" ||
			item.description.name.trim().length === 0
		)
			return {
				kind: "unavailable",
				reason: "Waiting for equipped item names.",
			};
		bindings.push({
			slot: slot.mask,
			item: item.guid,
			name: item.description.name,
		});
	}
	return { kind: "ready", bindings };
}

/** Naming is optional; the standard label is shared by cells, tooltips, and drag feedback. */
export function loadoutLabel(content: LoadoutActionContent): string {
	return content.name.length === 0 ? "Loadout" : content.name;
}

/** Friendly snapshot presentation is independent of current inventory availability. */
export function loadoutTooltip(content: LoadoutActionContent): string {
	return [
		content.name.length === 0 ? "Loadout" : `Loadout "${content.name}"`,
		...content.bindings.map(
			(binding) =>
				`${equipmentSlotLabel(binding.slot)}: ${binding.item === null ? "Empty" : binding.name}`,
		),
	].join("\n");
}

/** Slot vocabulary belongs to this app, never to shared equipment execution. */
export function equipmentSlotLabel(mask: number): string {
	const slot = EQUIPMENT_SLOTS.find((candidate) => candidate.mask === mask);
	if (slot === undefined) throw new Error(`Unknown equipment slot ${mask}`);
	return slot.label;
}

/** Semantic equality for dirty-state detection between a saved loadout and an active edit draft. */
export function loadoutContentEquals(
	a: LoadoutActionContent,
	b: LoadoutActionContent,
): boolean {
	if (
		a.name !== b.name ||
		a.icon !== b.icon ||
		a.bindings.length !== b.bindings.length
	) {
		return false;
	}
	return a.bindings.every((binding, index) => {
		const other = b.bindings[index];
		return (
			other !== undefined &&
			binding.slot === other.slot &&
			binding.item === other.item &&
			binding.name === other.name
		);
	});
}

/**
 * Overwrite only the specified slot masks with freshly captured equipment.
 * Preserves non-selected slots while clearing stale sibling rows of displaced multi-slot
 * items or moved single-slot items so partial recapture cannot leave ConflictingTargets.
 */
export function mergeRecapturedBindings(
	current: readonly LoadoutBinding[],
	fresh: readonly LoadoutBinding[],
	slots: ReadonlySet<EquipmentSlotMask>,
): readonly LoadoutBinding[] {
	if (slots.size === 0) return current;
	const freshBySlot = new Map(fresh.map((binding) => [binding.slot, binding]));
	const displacedGuids = new Set<number>();
	const incomingGuids = new Set<number>();
	for (const binding of current) {
		if (!slots.has(binding.slot)) continue;
		const next = freshBySlot.get(binding.slot) ?? binding;
		if (binding.item !== null && binding.item !== next.item) {
			displacedGuids.add(binding.item);
		}
		if (next.item !== null) {
			incomingGuids.add(next.item);
		}
	}
	return current.map((binding) => {
		if (slots.has(binding.slot)) {
			return freshBySlot.get(binding.slot) ?? binding;
		}
		if (binding.item === null) return binding;
		const freshHere = freshBySlot.get(binding.slot);
		// Clear displaced multi-slot remnants and prior locations of moved single-slot items,
		// while preserving legitimate multi-slot siblings that fresh still wears in both slots.
		if (
			displacedGuids.has(binding.item) ||
			(incomingGuids.has(binding.item) && freshHere?.item !== binding.item)
		) {
			return { slot: binding.slot, item: null, name: null };
		}
		return binding;
	});
}

type AssignableLoadoutItem = ClientEntityFacts & {
	readonly ownedByPlayer: true;
	readonly description: Extract<
		ClientEntityFacts["description"],
		{ kind: "known" }
	> & {
		readonly equipLocations: number;
	};
};

/** True when a player-owned item has a known name and can occupy the target equipment slot. */
export function canAssignLoadoutSlot(
	item: ClientEntityFacts | undefined,
	slot: EquipmentSlotMask,
): item is AssignableLoadoutItem {
	return (
		item !== undefined &&
		item.ownedByPlayer &&
		item.description.kind === "known" &&
		item.description.name.trim().length > 0 &&
		item.description.equipLocations !== null &&
		(item.description.equipLocations & slot) !== 0
	);
}

/** Immutable draft snapshot for drag assignment. */
export interface LoadoutDraftSelection {
	readonly bindings: readonly LoadoutBinding[];
	readonly included: ReadonlySet<EquipmentSlotMask>;
}

/**
 * Assign an item to a loadout slot and include the affected slot(s).
 * Multi-slot armor and clothing expand across their full covered slots to match captureLoadout;
 * displaced multi-slot items and prior placements of the same GUID are cleared to avoid conflicts.
 */
export function assignLoadoutSlot(
	draft: LoadoutDraftSelection,
	slotMask: EquipmentSlotMask,
	item: ClientEntityFacts,
): LoadoutDraftSelection {
	if (!canAssignLoadoutSlot(item, slotMask)) return draft;
	const targetSlot = EQUIPMENT_SLOTS.find(
		(candidate) => candidate.mask === slotMask,
	);
	if (targetSlot === undefined) return draft;
	const locations = item.description.equipLocations;
	const targetMasks = new Set<EquipmentSlotMask>(
		targetSlot.group === "armor" || targetSlot.group === "clothing"
			? EQUIPMENT_SLOTS.filter(
					(candidate) =>
						(candidate.group === "armor" || candidate.group === "clothing") &&
						(locations & candidate.mask) !== 0,
				).map((candidate) => candidate.mask)
			: [slotMask],
	);
	// Clearing displaced multi-slot armor prevents partial-footprint ConflictingTargets on apply.
	const displacedGuids = new Set<number>();
	for (const binding of draft.bindings) {
		if (
			targetMasks.has(binding.slot) &&
			binding.item !== null &&
			binding.item !== item.guid
		) {
			displacedGuids.add(binding.item);
		}
	}
	const itemName = item.description.name;
	const bindings: LoadoutBinding[] = draft.bindings.map((binding) => {
		if (targetMasks.has(binding.slot)) {
			return { slot: binding.slot, item: item.guid, name: itemName };
		}
		if (
			binding.item !== null &&
			(binding.item === item.guid || displacedGuids.has(binding.item))
		) {
			return { slot: binding.slot, item: null, name: null };
		}
		return binding;
	});
	const included = new Set(draft.included);
	for (const mask of targetMasks) included.add(mask);
	return { bindings, included };
}

/**
 * Clear one slot back to Empty (unequip).
 * Clearing any row of a multi-slot item clears all rows sharing that GUID to stay apply-safe.
 */
export function clearLoadoutSlot(
	bindings: readonly LoadoutBinding[],
	slotMask: EquipmentSlotMask,
): readonly LoadoutBinding[] {
	const existing = bindings.find((binding) => binding.slot === slotMask);
	if (existing === undefined || existing.item === null) return bindings;
	const clearedGuid = existing.item;
	return bindings.map((binding) =>
		binding.item === clearedGuid
			? { slot: binding.slot, item: null, name: null }
			: binding,
	);
}

/** Collect every saved loadout referencing each item GUID across all character action bars. */
export function savedLoadoutNamesByItem(
	bars: readonly ClientActionBar[] | null,
): ReadonlyMap<number, readonly string[]> {
	if (bars === null) return new Map();
	const namesByItem = new Map<number, string[]>();
	for (const bar of bars) {
		for (const content of bar.slots) {
			if (content?.kind !== "loadout") continue;
			const label = loadoutLabel(content);
			for (const binding of content.bindings) {
				if (binding.item === null) continue;
				const list = namesByItem.get(binding.item);
				if (list === undefined) {
					namesByItem.set(binding.item, [label]);
				} else if (!list.includes(label)) {
					list.push(label);
				}
			}
		}
	}
	return namesByItem;
}

/** Combine saved action-bar loadout references with the open draft's included item GUIDs. */
export function resolveItemLoadoutAssignments(
	savedNames: ReadonlyMap<number, readonly string[]>,
	activeDraftItems: ReadonlySet<number>,
): ReadonlyMap<number, ItemCellLoadoutMarker> {
	if (savedNames.size === 0 && activeDraftItems.size === 0) return new Map();
	const result = new Map<number, ItemCellLoadoutMarker>();
	for (const [guid, names] of savedNames) {
		result.set(guid, {
			savedNames: names,
			inActiveDraft: activeDraftItems.has(guid),
		});
	}
	for (const guid of activeDraftItems) {
		if (!result.has(guid)) {
			result.set(guid, { savedNames: [], inActiveDraft: true });
		}
	}
	return result;
}
