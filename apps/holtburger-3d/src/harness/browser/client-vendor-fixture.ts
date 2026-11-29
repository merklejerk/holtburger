import { CLIENT_TUNING } from "../../client/settings/tuning";
import type { ClientEntityFacts } from "../../client/world/entity-mirror";
import { entityFacts } from "../../client/world/entity-mirror.test-support";
import {
	vendorDraftSchema,
	type VendorPreview,
	type VendorCategory,
	type VendorQuote,
	type VendorSnapshot,
} from "../../client/inventory/vendor-state";

/** Synthetic vendor session data for the interactive UI showcase. */
export function createVendorFixture(options: {
	readonly emit: (event: string, payload: unknown) => void;
	readonly baseline: () => void;
}) {
	const { emit, baseline } = options;
	const vendor = 5000;
	const offer = (
		guid: number,
		name: string,
		item_type: number,
		category: VendorCategory,
		stack_count: number,
	) => ({
		guid,
		wcid: guid,
		name,
		item_type,
		category,
		stack_count,
		stackable: stack_count > 1,
		supply: null,
		icon: {
			base: 0x06001000 + guid,
			overlay: null,
			underlay: null,
			uiEffects: 0,
		},
		price: {
			kind: "quoted" as const,
			amount: 10 * stack_count,
			quantity: stack_count,
		},
		equipment_cantrip:
			item_type === 1 ? ({ kind: "unappraised" } as const) : null,
	});
	const snapshot: VendorSnapshot = {
		vendor,
		currency: { wcid: 38234, name: "Trade Tokens" },
		offers: [
			offer(7001, "Lead Scarabs", 0x1000, "spell-components", 10),
			{ ...offer(7002, "Steel Sword", 1, "weapons", 1), supply: 1 },
			{
				...offer(7003, "Garnet of Excess", 0x800, "gems", 1),
				price: { kind: "quoted", amount: 600, quantity: 1 },
			},
			...Array.from({ length: 36 }, (_, i) =>
				offer(7100 + i, `Garnet ${i + 1}`, 0x800, "gems", 1),
			),
		],
	};
	function named(
		guid: number,
		name: string,
		overrides: Partial<ClientEntityFacts>,
	): ClientEntityFacts {
		const facts = entityFacts(guid, overrides);
		if (facts.description.kind !== "known")
			throw new Error("Expected known fixture description");
		return {
			...facts,
			description: {
				...facts.description,
				name,
				itemType: 0x1000,
				stackCount: 80,
				icon: { ...facts.description.icon, base: 0x06001000 + guid },
			},
		};
	}
	const sources = [6001, 6002, 6003].map((guid, index) =>
		named(guid, index === 2 ? "Retained Scarabs" : "Lead Scarabs", {
			ownedByPlayer: true,
			vendorSale: { vendor, accepted: index !== 2 },
			location: {
				kind: "contained",
				parentGuid: 1,
				slot: { kind: "item", index },
			},
		}),
	);
	const currencies: VendorQuote["currencies"] = [
		{ wcid: 38234, name: "Trade Tokens", current: 500, projected: 400 },
		{ wcid: 273, name: "Pyreals", current: 3000, projected: 10000 },
	];
	return {
		settle: () =>
			new Promise<void>((resolve) =>
				window.setTimeout(
					resolve,
					CLIENT_TUNING.inventory.displayIntervalMs * 2,
				),
			),
		begin() {
			baseline();
			emit("client-entity-facts-changed", {
				projectileSupply: null,
				player: null,
				worldContainer: null,
				upserts: [named(vendor, "Festival Merchant", {}), ...sources],
				removed: [],
			});
			emit("client-vendor-approached", snapshot);
		},
		preview(request: unknown, fill: unknown): VendorPreview {
			const draft = vendorDraftSchema.parse(request);
			if (fill !== undefined || draft.buys.length > 0 || draft.sells.length > 0)
				return {
					kind: "rejected",
					reason: "The showcase only quotes the opening vendor draft.",
				};
			return {
				kind: "ready",
				draft,
				quote: { buys: [], sells: [], currencies, affordable: true },
			};
		},
	};
}
