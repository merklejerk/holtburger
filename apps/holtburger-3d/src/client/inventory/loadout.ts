import { z } from "zod";
import {
	ACTION_BADGE_ICONS,
	actionBadgeIconSchema,
	type ActionBadgeIcon,
} from "../hud/action-badge.js";
import type { ActionCellAddress } from "../hud/action-bar-state.js";
import { EQUIPMENT_SLOTS, inventoryEquipment } from "./inventory-equipment.js";
import type { ClientEntityRead } from "../world/entity-mirror.js";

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
